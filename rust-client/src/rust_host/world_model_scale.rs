//! The scaling planner validates geometry before this bounded, atomic commit.
use super::*;
use std::io::{self, Write};

struct Budget {
    used: usize,
    limit: usize,
}
impl Write for Budget {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.used = self.used.saturating_add(bytes.len());
        if self.used > self.limit {
            return Err(io::Error::other("scale mutation byte limit exceeded"));
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn clone_row(node: &Node, baseline: Json, curve: Json) -> Json {
    let mut record = json!({"id":node.id,"class_name":node.class_name,"name":node.name,
        "parent":node.parent,"attributes":node.attributes,
        "attributes_known":node.attributes_known,"collection_tags":node.collection_tags,
        "collection_tags_known":node.collection_tags_known,"property_revisions":super::revisions_to_json(&node.revisions),
        "destroyed":false,"server_owned":false});
    // Clones of local instances share constructor defaults; see write_row_properties.
    super::write_row_properties(record.as_object_mut().unwrap(), &node.properties);
    if !baseline.is_null() {
        record["model_scale_baseline"] = baseline;
    }
    if !curve.is_null() {
        record["curve_state"] = curve;
    }
    // Move the owned record into the row. Passing it through json! as
    // an expression would serialize every property tree a second time.
    let mut row = json!({"kind":"create"});
    row["node"] = record;
    row
}
pub(super) fn check_actor_clone_journal(
    ctx: &WorldRef,
    nodes: &[Node],
    state: &super::super::movement::ScaleState,
    curves: &super::super::curves::CurveState,
) -> mlua::Result<()> {
    if !uses_actor_namespace(ctx) {
        return Ok(());
    }
    let error = |_| mlua::Error::RuntimeError("Actor clone journal budget exceeded".into());
    let world = ctx.borrow();
    let existing = match world.effects.get("mutations") {
        None => None,
        Some(Json::Array(rows)) => Some(rows),
        _ => return Err(error(())),
    };
    if existing.map_or(0, Vec::len) + nodes.len() > 4096 {
        return Err(error(()));
    }
    // Count the enclosing brackets and all separators once. Stream new
    // records individually so large clones need only one temporary row.
    let existing = existing.map_or(&[][..], Vec::as_slice);
    let mut budget = Budget {
        used: 2 + (existing.len() + nodes.len()).saturating_sub(1),
        limit: 1024 * 1024,
    };
    for row in existing {
        serde_json::to_writer(&mut budget, row).map_err(|_| error(()))?;
    }
    for node in nodes {
        let row = clone_row(node,state.baseline(&node.id),curves.record(&node.id));
        serde_json::to_writer(&mut budget, &row).map_err(|_| error(()))?;
    }
    Ok(())
}

fn batch_fits(actor: bool, existing: Option<&Vec<Json>>, rows: &[Json]) -> bool {
    if actor {
        crate::json_bounds::appended_within(existing.map_or(&[], Vec::as_slice), rows, 1024 * 1024)
    } else {
        crate::json_bounds::array_within(rows, 8 * 1024 * 1024)
    }
}

/// Commit all validated ApplyMesh fields together. In particular, no
/// Changed observer can see the new asset with the old collision data.
pub(crate) fn commit_mesh(
    ctx: &WorldRef,
    id: &str,
    fields: JsonMap<String, Json>,
) -> mlua::Result<()> {
    commit_mesh_from(ctx, id, fields, None)
}

#[derive(Clone, Copy)]
pub(crate) enum MeshSource<'a> {
    Mesh(&'a str),
    Solid(&'a str),
}

pub(crate) fn commit_mesh_from(
    ctx: &WorldRef,
    id: &str,
    fields: JsonMap<String, Json>,
    source: Option<MeshSource<'_>>,
) -> mlua::Result<()> {
    let error = || mlua::Error::RuntimeError("ApplyMesh mutation budget exceeded".into());
    let mut w = ctx.borrow_mut();
    let actor = w.local_namespace.starts_with("local:actor:");
    let existing = match w.effects.get("mutations") {
        None => None,
        Some(Json::Array(rows)) => Some(rows),
        _ => return Err(error()),
    };
    let transfer = source.filter(|_| actor);
    let count = if transfer.is_some() { 1 } else { fields.len() };
    if existing.map_or(0, Vec::len) + count > if actor { 4096 } else { 16_384 } {
        return Err(error());
    }
    let mut revision = w.local_revision;
    let mut base = w.nodes.local_revision(id).unwrap_or_default();
    let mut rows = Vec::with_capacity(count);
    for (key, value) in &fields {
        revision = revision.wrapping_add(1).max(1);
        if transfer.is_some() { continue; }
        let mut row = json!({"kind":"set", "id":id, "property":key, "value":value});
        if actor {
            row["_base_local_revision"] = json!(base);
            row["_result_local_revision"] = json!(revision);
            base = revision;
        }
        rows.push(row);
    }
    if let Some(source) = transfer {
        let (kind, source) = match source {
            MeshSource::Mesh(id) => ("apply_mesh", id),
            MeshSource::Solid(id) => ("substitute_geometry", id),
        };
        let input = w.nodes.local_revision(source).ok_or_else(error)?;
        rows.push(json!({
            "kind":kind, "id":id, "source":source, "fields":fields,
            "_base_local_revision":base, "_result_local_revision":revision,
            "_base_local_revisions":{(source):input}
        }));
    }
    if !batch_fits(actor, existing, &rows) {
        return Err(error());
    }
    let data = if fields.keys().all(|key| visual_part_property(key)) {
        w.nodes.visual_data_mut(id)
    } else {
        w.nodes.data_mut(id)
    }.ok_or_else(|| mlua::Error::RuntimeError("Missing MeshPart".into()))?;
    for (key, value) in fields {
        data.local_overrides.insert(key, value);
    }
    data.local_revision = revision;
    if transfer.is_some() {
        for (key, value) in rows[0]["fields"].as_object().unwrap() {
            w.assets.bind(id, key, value);
        }
    } else {
        for row in &rows {
            let key = row["property"].as_str().unwrap();
            w.assets.bind(id, key, &row["value"]);
        }
    }
    w.local_revision = revision;
    w.effects.entry("mutations").or_insert_with(|| Json::Array(vec![]))
        .as_array_mut().unwrap().extend(rows);
    Ok(())
}

pub(crate) fn apply_scale_batch(
    ctx: &WorldRef,
    writes: &[PoseWrite],
    state: super::super::movement::ScaleState,
    command: Option<Json>,
) -> mlua::Result<Vec<(String, String)>> {
    let error = |s: &str| mlua::Error::RuntimeError(s.into());
    let mut w = ctx.borrow_mut();
    let actor = w.local_namespace.starts_with("local:actor:");
    if actor != command.is_some() {
        return Err(error("invalid scale transaction destination"));
    }
    let mut changes = Vec::new();
    let mut rows = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for write in writes {
        if !seen.insert(&write.id) {
            return Err(error("duplicate scale target"));
        }
        let entry = w.nodes.entry(&write.id)
            .filter(|entry| !entry.destroyed())
            .ok_or_else(|| error("scale target is unavailable"))?;
        for (key, value) in &write.fields {
            if get_property_from_entry(&w, &write.id, key, entry).as_ref().ok() != Some(value) {
                changes.push((write.id.clone(), key.clone()));
            }
            if !actor {
                rows.push(json!({"kind":"set","id":write.id,"property":key,"value":value}));
            }
        }
    }
    if let Some(command) = command {
        rows.push(command);
    }
    let existing = match w.effects.get("mutations") {
        None => None,
        Some(Json::Array(rows)) => Some(rows),
        _ => return Err(error("invalid scale mutation journal")),
    };
    if rows.len() + existing.map_or(0, Vec::len) > if actor { 4096 } else { 16384 } {
        return Err(error("scale mutation row limit exceeded"));
    }
    if !batch_fits(actor, existing, &rows) {
        return Err(error("scale mutation byte limit exceeded"));
    }
    // No callbacks or fallible operations between the first and final write.
    let mut revision = w.local_revision;
    for write in writes {
        // One invalidation per target, including shape changes for spatial
        // queries. Actor replay still counts each property revision.
        let data = w.nodes.data_mut(&write.id).unwrap();
        for (key, value) in &write.fields {
            revision = revision.wrapping_add(1).max(1);
            data.local_overrides.insert_ref(key, value);
        }
        data.local_revision = revision;
    }
    w.local_revision = revision;
    w.scale_state = state;
    w.effects
        .entry("mutations")
        .or_insert_with(|| Json::Array(vec![]))
        .as_array_mut()
        .unwrap()
        .extend(rows);
    Ok(changes)
}
