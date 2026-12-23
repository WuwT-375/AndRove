//! Bounded local-object journal merging between isolated Actor VMs and their
//! shared root World. This only transfers mutations produced by the Rust
//! Instance bindings; it has no network or packet path.

use super::world::{self, WorldRef};
use mlua::{Lua, ObjectLike, Result, Value};
use serde_json::{json, Value as Json};
use std::collections::{HashMap, HashSet};

const MAX_ROWS: usize = 4096;
const MAX_JOURNAL_BYTES: usize = 1024 * 1024;

#[derive(Default, Debug)]
pub struct MergeReport {
    pub applied: usize,
    pub conflicts: Vec<String>,
    pub(crate) first_conflict: Option<usize>,
    pub(crate) mutation_cursors: Vec<usize>,
}

fn error(message: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(message.into())
}

fn mutation_rows(ctx: &WorldRef) -> usize {
    ctx.borrow()
        .effects
        .get("mutations")
        .and_then(Json::as_array)
        .map_or(0, Vec::len)
}

fn tag_new_root_mutations(ctx: &WorldRef, from: usize, actor_id: &str) -> Result<()> {
    let mut world = ctx.borrow_mut();
    let Some(Json::Array(rows)) = world.effects.get_mut("mutations") else {
        return Ok(());
    };
    for row in rows.iter_mut().skip(from) {
        if !row.is_object() {
            return Err(error("root mutation journal contains a non-object row"));
        }
        row["actor_origin"] = json!(actor_id);
    }
    Ok(())
}

fn source_node_matches(actor_world: &WorldRef, root_world: &WorldRef, id: &str, retiring: bool) -> bool {
    let actor = actor_world.borrow();
    let root = root_world.borrow();
    let Some(actor_node) = actor.nodes.get(id) else {
        return false;
    };
    let Some(root_node) = root.nodes.get(id) else {
        return false;
    };
    actor_node.class_name == root_node.class_name
        && (!actor_node.destroyed || retiring)
        && !root_node.destroyed
        && actor_node.server_owned == root_node.server_owned
}

fn base_revision(row: &Json) -> Result<u64> {
    row.get("_base_local_revision")
        .and_then(Json::as_u64)
        .ok_or_else(|| error("Actor mutation is missing its local revision fence"))
}

fn revision_matches(root_world: &WorldRef, id: &str, base: u64) -> bool {
    root_world
        .borrow()
        .nodes
        .get(id)
        .is_some_and(|node| !node.destroyed && node.local_revision == base)
}

// Replicated hierarchy edits do not advance the local revision counter.
fn parent_changed(root: &WorldRef, id: &str, row: &Json) -> bool {
    row.get("_base_parent").is_some_and(|base| {
        root.borrow().nodes.parent_str(id).flatten().as_deref() != base.as_str()
    })
}

fn translate_revision_fences(row: &mut Json, revisions: &HashMap<(String, u64), u64>) {
    if row.get("kind").and_then(Json::as_str) == Some("model_scale") {
        if let Some(reads) = row.get_mut("reads").and_then(Json::as_array_mut) {
            for read in reads {
                if let (Some(id), Some(base)) = (read["id"].as_str(), read["revision"].as_u64()) {
                    if let Some(actual) = revisions.get(&(id.to_owned(), base)) {
                        read["revision"] = json!(actual);
                    }
                }
            }
        }
    }
    if let (Some(id), Some(base)) = (
        row.get("id").and_then(Json::as_str),
        row.get("_base_local_revision").and_then(Json::as_u64),
    ) {
        if let Some(revision) = revisions.get(&(id.to_owned(), base)) {
            row["_base_local_revision"] = json!(revision);
        }
    }
    if let Some(bases) = row.get_mut("_base_local_revisions").and_then(Json::as_object_mut) {
        for (id, base) in bases {
            if let Some(revision) = base.as_u64().and_then(|base| revisions.get(&(id.clone(), base))) {
                *base = json!(revision);
            }
        }
    }
    if let Some(writes) = row.get_mut("writes").and_then(Json::as_array_mut) {
        for write in writes { translate_revision_fences(write, revisions); }
    }
}

// A rejected result is not a valid base even if the root independently
// assigned the same number. Test worker IDs before translating any fences.
fn depends_on_rejected(row: &Json, rejected: &HashMap<String, HashSet<u64>>) -> bool {
    let stale = |id: &str, revision: &Json| {
        revision.as_u64().is_some_and(|n| rejected.get(id).is_some_and(|set| set.contains(&n)))
    };
    row["id"].as_str().is_some_and(|id| stale(id, &row["_base_local_revision"]))
        || row["writes"].as_array().is_some_and(|writes| writes.iter().any(|w| {
            w["id"].as_str().is_some_and(|id| stale(id, &w["_base_local_revision"]))
        }))
        || row["_base_local_revisions"].as_object().is_some_and(|bases| {
            bases.iter().any(|(id, n)| stale(id, n))
        })
        || (row["kind"] == "model_scale" && row["reads"].as_array().is_some_and(|reads| {
            reads.iter().any(|r| r["id"].as_str().is_some_and(|id| stale(id, &r["revision"])))
        }))
}

fn remember_rejected(row: &Json, rejected: &mut HashMap<String, HashSet<u64>>) {
    // Destroy has no result revision. Still restore every tombstone from
    // root, including when a rejected dependency skipped the whole row.
    if row["kind"] == "destroy" {
        for id in row["ids"].as_array().into_iter().flatten().filter_map(Json::as_str) {
            rejected.entry(id.to_owned()).or_default();
        }
    }
    for write in std::iter::once(row).chain(row["writes"].as_array().into_iter().flatten()) {
        if let (Some(id), Some(n)) = (write["id"].as_str(), write["_result_local_revision"].as_u64()) {
            rejected.entry(id.to_owned()).or_default().insert(n);
        }
    }
    if let Some(results) = row["_batch_results"].as_object() {
        for (id, n) in results {
            if let Some(n) = n.as_u64() {
                rejected.entry(id.clone()).or_default().insert(n);
            }
        }
    }
}

fn clear_stale_override(actor_world: &WorldRef, id: &str, property: &str) {
    if let Some(node) = actor_world.borrow_mut().nodes.get_mut(id) {
        node.local_overrides.remove(property);
    }
}

fn set_property(lua: &Lua, root_world: &WorldRef, actor_id: &str, row: &Json) -> Result<()> {
    let id = row
        .get("id")
        .and_then(Json::as_str)
        .ok_or_else(|| error("Actor set mutation needs an Instance ID"))?;
    let property = row
        .get("property")
        .or_else(|| row.get("key"))
        .and_then(Json::as_str)
        .ok_or_else(|| error("Actor set mutation needs a property name"))?;
    let payload = row
        .get("value")
        .ok_or_else(|| error("Actor set mutation needs a value"))?;
    let target = world::instance(lua, root_world, id)?;
    let Value::UserData(target) = target else {
        return Err(error("Actor set mutation target is unavailable"));
    };
    let value = world::value_from_json(lua, root_world, payload)?;
    let cursor = mutation_rows(root_world);
    if !super::material_service::replay_override(lua, root_world, id, property, row)? {
        target.set(property, value)?;
    }
    tag_new_root_mutations(root_world, cursor, actor_id)
}

fn set_attribute(lua: &Lua, root_world: &WorldRef, actor_id: &str, row: &Json) -> Result<()> {
    let id = row
        .get("id")
        .and_then(Json::as_str)
        .ok_or_else(|| error("Actor attribute mutation needs an Instance ID"))?;
    let name = row
        .get("name")
        .and_then(Json::as_str)
        .ok_or_else(|| error("Actor attribute mutation needs a name"))?;
    let payload = row
        .get("value")
        .ok_or_else(|| error("Actor attribute mutation needs a value"))?;
    let target = world::instance(lua, root_world, id)?;
    let Value::UserData(target) = target else {
        return Err(error("Actor attribute mutation target is unavailable"));
    };
    let value = world::value_from_json(lua, root_world, payload)?;
    let cursor = mutation_rows(root_world);
    target.call_method::<()>("SetAttribute", (name, value))?;
    tag_new_root_mutations(root_world, cursor, actor_id)
}

fn set_tags(lua: &Lua, root_world: &WorldRef, actor_id: &str, row: &Json) -> Result<()> {
    let id = row
        .get("id")
        .and_then(Json::as_str)
        .ok_or_else(|| error("Actor tag mutation needs an Instance ID"))?;
    let desired = row
        .get("tags")
        .and_then(Json::as_array)
        .ok_or_else(|| error("Actor tag mutation needs a tag list"))?
        .iter()
        .map(|tag| {
            tag.as_str()
                .map(ToOwned::to_owned)
                .ok_or_else(|| error("Actor tag list contains a non-string value"))
        })
        .collect::<Result<Vec<_>>>()?;
    if desired.len() > 256 {
        return Err(error("Actor tag list exceeds the 256 tag limit"));
    }
    let service_id = root_world
        .borrow()
        .services
        .get("CollectionService")
        .cloned()
        .ok_or_else(|| error("CollectionService is unavailable in this World"))?;
    let service = world::instance(lua, root_world, &service_id)?;
    let Value::UserData(service) = service else {
        return Err(error("CollectionService handle is unavailable"));
    };
    let target = world::instance(lua, root_world, id)?;
    let existing = root_world
        .borrow()
        .nodes
        .get(id)
        .filter(|node| node.collection_tags_known && !node.destroyed)
        .map(|node| node.collection_tags.clone())
        .ok_or_else(|| error("Actor tag target has unknown tag state"))?;
    let mut desired = desired;
    desired.sort();
    desired.dedup();
    let cursor = mutation_rows(root_world);
    for tag in existing.iter().filter(|tag| !desired.contains(tag)) {
        service.call_method::<()>("RemoveTag", (target.clone(), tag.as_str()))?;
    }
    for tag in desired.iter().filter(|tag| !existing.contains(tag)) {
        service.call_method::<()>("AddTag", (target.clone(), tag.as_str()))?;
    }
    tag_new_root_mutations(root_world, cursor, actor_id)
}

fn destroy(lua: &Lua, root_world: &WorldRef, actor_id: &str, row: &Json) -> Result<()> {
    let ids = row
        .get("ids")
        .and_then(Json::as_array)
        .ok_or_else(|| error("Actor destroy mutation needs an ID list"))?;
    let revisions = row
        .get("_base_local_revisions")
        .and_then(Json::as_object)
        .ok_or_else(|| error("Actor destroy mutation is missing revision fences"))?;
    if ids.len() > 100_000 {
        return Err(error("Actor destroy mutation exceeds the instance limit"));
    }
    let mut remaining = HashSet::with_capacity(ids.len());
    for value in ids {
        let id = value
            .as_str()
            .ok_or_else(|| error("Actor destroy mutation has an invalid ID"))?;
        let base = revisions
            .get(id)
            .and_then(Json::as_u64)
            .ok_or_else(|| error("Actor destroy mutation has an invalid revision fence"))?;
        if !revision_matches(root_world, id, base) {
            return Err(error(format!("stale Actor destroy mutation for {id}")));
        }
        if !remaining.insert(id) {
            return Err(error("Actor destroy mutation has a duplicate ID"));
        }
    }
    // destroy_with_journal emits one subtree, root first. Never promote a
    // child moved out by replication to a second destruction target.
    let root = ids.first().and_then(Json::as_str)
        .ok_or_else(|| error("Actor destroy mutation needs a root"))?;
    if parent_changed(root_world, root, row) {
        return Err(error(format!("stale Actor destroy mutation for {root}: parent changed")));
    }
    {
        let world = root_world.borrow();
        let mut pending = vec![root];
        remaining.remove(root);
        while let Some(id) = pending.pop() {
            for child in world.live_children(id) {
                let Some(recorded) = remaining.take(child.as_str()) else {
                    return Err(error(format!("stale Actor destroy mutation for {id}: children changed")));
                };
                pending.push(recorded);
            }
        }
        if !remaining.is_empty() {
            return Err(error(format!("stale Actor destroy mutation for {root}: descendants moved")));
        }
    }
    let cursor = mutation_rows(root_world);
    world::destroy_instance(lua, root_world, root)?;
    tag_new_root_mutations(root_world, cursor, actor_id)
}

/// Apply one Actor VM's internal Instance journal in order. Invalid rows fail
/// explicitly; revision conflicts are reported and the stale local override is
/// discarded before the Actor fork is refreshed.
pub fn merge_actor_journal(
    lua: &Lua,
    root_world: &WorldRef,
    actor_world: &WorldRef,
    actor_id: &str,
    journal: &[Json],
) -> Result<MergeReport> {
    merge_actor_journal_traced(lua,root_world,actor_world,actor_id,journal,false)
}
pub(crate) fn merge_actor_journal_traced(
    lua: &Lua, root_world: &WorldRef, actor_world: &WorldRef,
    actor_id: &str, journal: &[Json], trace: bool,
) -> Result<MergeReport> {
    let _intent_guard=super::movement::suppress_replayed_intents(lua);
    if journal.len() > MAX_ROWS {
        return Err(error("Actor shadow journal exceeds the 4096 row limit"));
    }
    if !crate::json_bounds::array_within(journal, MAX_JOURNAL_BYTES) {
        return Err(error("Actor shadow journal exceeds the 1 MiB limit"));
    }
    let mut report = MergeReport::default();
    // A final snapshot may already contain a tombstone for an earlier create
    // or write. Permit that source only when a later destroy row carries its
    // actual final revision; the root still checks every normal write fence.
    let mut retirements = HashMap::new();
    for (index, row) in journal.iter().enumerate().filter(|(_, row)| row["kind"] == "destroy") {
        for id in row["ids"].as_array().into_iter().flatten().filter_map(Json::as_str) {
            if actor_world.borrow().nodes.get(id).is_some_and(|node| {
                node.destroyed && row["_base_local_revisions"][id].as_u64() == Some(node.local_revision)
            }) {
                retirements.insert(id.to_owned(), index);
            }
        }
    }
    // Forks allocate revision numbers independently. Translate only revisions
    // produced by writes this journal has already committed successfully; an
    // unrelated root write still fails the ordinary optimistic fence.
    let mut revisions = HashMap::<(String, u64), u64>::new();
    let mut rejected = HashMap::new();
    for (index, row) in journal.iter().enumerate() {
        if trace {report.mutation_cursors.push(mutation_rows(root_world));}
        if !rejected.is_empty() && depends_on_rejected(row, &rejected) {
            remember_rejected(row, &mut rejected);
            report.first_conflict.get_or_insert(index);
            report.conflicts.push(format!("{}:rejected_dependency", row["kind"].as_str().unwrap_or("mutation")));
            continue;
        }
        let retiring = |id: &str| retirements.get(id).is_some_and(|last| *last > index);
        let mut translated;
        let row = if revisions.is_empty() {
            row
        } else {
            translated = row.clone();
            translate_revision_fences(&mut translated, &revisions);
            &translated
        };
        let applied_before = report.applied;
        let kind = row
            .get("kind")
            .and_then(Json::as_str)
            .ok_or_else(|| error("Actor shadow row needs a kind"))?;
        match kind {
            "create" => {
                let node = row
                    .get("node")
                    .ok_or_else(|| error("Actor create row needs a node record"))?;
                let pending_destroy = node["id"].as_str().is_some_and(retiring);
                world::apply_actor_create_for_replay(lua, root_world, actor_world, actor_id, node, pending_destroy)?;
                report.applied += 1;
            }
            "set" => {
                let id = row
                    .get("id")
                    .and_then(Json::as_str)
                    .ok_or_else(|| error("Actor set row needs an ID"))?;
                let property = row
                    .get("property")
                    .or_else(|| row.get("key"))
                    .and_then(Json::as_str)
                    .ok_or_else(|| error("Actor set row needs a property"))?;
                let base = base_revision(row)?;
                // Moving or deleting the destination does not bump the child's
                // revision. Recheck the live hierarchy before calling the setter.
                let invalid_parent = property == "Parent"
                    && row["value"]["$ref"].as_str().is_some_and(|parent| {
                        !root_world.borrow().nodes.is_live(parent)
                            || world::is_inside(root_world, parent, id)
                    });
                if !source_node_matches(actor_world, root_world, id, retiring(id))
                    || !revision_matches(root_world, id, base)
                    || invalid_parent
                    || (property == "Parent" && parent_changed(root_world, id, row))
                    // Compare the effective property, including wire aliases
                    // and alternate encodings of enums and CFrames.
                    || row.get("_base_physics_input").is_some_and(|base| {
                        let root = root_world.borrow();
                        let current = world::get_property_from_world(&root, id, property).unwrap_or(Json::Null);
                        let class = root.nodes.class_name(id).unwrap_or_default();
                        !super::property_events::member_equal(class, property, base, &current)
                            || row["value"]["$ref"].as_str()
                                .is_some_and(|target| !root.nodes.is_live(target))
                    })
                {
                    clear_stale_override(actor_world, id, property);
                    report.first_conflict.get_or_insert(index);
                    report.conflicts.push(format!("set:{id}.{property}"));
                    remember_rejected(row, &mut rejected);
                    continue;
                }
                set_property(lua, root_world, actor_id, row)?;
                report.applied += 1;
            }
            "apply_mesh" | "substitute_geometry" => {
                let id = row["id"].as_str().ok_or_else(|| error("Actor mesh needs a target"))?;
                let source = row["source"].as_str().ok_or_else(|| error("Actor mesh needs a source"))?;
                let input = row["_base_local_revisions"][source].as_u64()
                    .ok_or_else(|| error("Actor mesh needs a source revision"))?;
                let cursor = mutation_rows(root_world);
                let changes = if revision_matches(root_world, id, base_revision(row)?)
                    && revision_matches(root_world, source, input)
                    && source_node_matches(actor_world, root_world, id, retiring(id))
                    && source_node_matches(actor_world, root_world, source, retiring(source))
                {
                    if kind == "substitute_geometry" {
                        super::editable::replay_substitution(root_world, id, source, &row["fields"])?
                    } else {
                        super::geometry::apply_mesh::replay(root_world, id, source, &row["fields"])?
                    }
                } else {
                    None
                };
                if let Some(changes) = changes {
                    tag_new_root_mutations(root_world, cursor, actor_id)?;
                    super::geometry::apply_mesh::notify(lua, root_world, id, changes)?;
                    report.applied += 1;
                } else {
                    report.first_conflict.get_or_insert(index);
                    report.conflicts.push(format!("{kind}:{id}"));
                }
            }
            "pose_batch" => {
                let list = row
                    .get("writes")
                    .and_then(Json::as_array)
                    .filter(|v| !v.is_empty() && v.len() <= 4096)
                    .ok_or_else(|| error("Actor pose batch needs bounded writes"))?;
                let cframe_only = row
                    .get("cframe_only")
                    .and_then(Json::as_bool)
                    .ok_or_else(|| error("Actor pose batch needs an event mode"))?;
                let mut writes = Vec::new();
                let mut conflict = false;
                for record in list {
                    let id = record
                        .get("id")
                        .and_then(Json::as_str)
                        .ok_or_else(|| error("Actor pose target needs an ID"))?;
                    let fields = record
                        .get("fields")
                        .and_then(Json::as_object)
                        .ok_or_else(|| error("Actor pose fields are missing"))?;
                    let base = base_revision(record)?;
                    conflict |= !source_node_matches(actor_world, root_world, id, retiring(id))
                        || !revision_matches(root_world, id, base);
                    writes.push(world::PoseWrite {
                        id: id.into(),
                        fields: fields.clone(),
                    });
                }
                if let Some(root) = row.get("move_root") {
                    let id = root.as_str().ok_or_else(|| error("Actor move needs a root ID"))?;
                    let operation = <world::ModelMove as serde::Deserialize>::deserialize(&row["operation"])
                        .map_err(|_| error("Actor move needs a valid operation"))?;
                    let digest = row.get("pose_digest").and_then(Json::as_str)
                        .ok_or_else(|| error("Actor move needs its original pose digest"))?;
                    conflict = conflict || !super::movement::move_members_match(
                        root_world, id, operation, &writes, digest,
                    );
                }
                if conflict {
                    for write in writes {
                        for key in write.fields.keys() {
                            clear_stale_override(actor_world, &write.id, key);
                        }
                    }
                    report.first_conflict.get_or_insert(index);
                    report.conflicts.push("pose_batch:stale_target".into());
                    remember_rejected(row, &mut rejected);
                    continue;
                }
                let cursor = mutation_rows(root_world);
                let changes = world::apply_pose_batch(root_world, writes, cframe_only)?;
                // Map only revisions actually committed, before callbacks can
                // modify a target again. Never translate a rejected batch.
                for record in list {
                    let Some(result) = record["_result_local_revision"].as_u64() else { continue };
                    let id = record["id"].as_str().unwrap();
                    if let Some(actual) = root_world.borrow().nodes.local_revision(id) {
                        if result != actual {
                            revisions.insert((id.to_owned(), result), actual);
                            if let Some(node) = actor_world.borrow_mut().nodes.get_mut(id) {
                                if node.local_revision == result { node.local_revision = actual; }
                            }
                        }
                    }
                }
                tag_new_root_mutations(root_world, cursor, actor_id)?;
                world::pose_events(lua, root_world, changes)?;
                report.applied += 1;
            }
            "curve_keys" => {
                let cursor = mutation_rows(root_world);
                if super::curves::replay(lua, root_world, actor_world, row)? {
                    tag_new_root_mutations(root_world, cursor, actor_id)?;
                    report.applied += 1;
                } else {
                    report.first_conflict.get_or_insert(index);
                    report.conflicts.push("curve_keys:stale_input".into());
                }
            }
            "model_scale" => {
                let cursor = mutation_rows(root_world);
                if super::movement::replay_scale(lua, root_world, actor_world, row, &mut revisions)? {
                    tag_new_root_mutations(root_world, cursor, actor_id)?;
                    report.applied += 1;
                } else {
                    report.first_conflict.get_or_insert(index);
                    report.conflicts.push("model_scale:stale_target".into());
                }
            }
            "bulk_move" => {
                let cursor = mutation_rows(root_world);
                if super::movement::replay_bulk_move(lua, root_world, actor_world, row, &mut revisions)? {
                    tag_new_root_mutations(root_world, cursor, actor_id)?;
                    report.applied += 1;
                } else {
                    report.first_conflict.get_or_insert(index);
                    report.conflicts.push("bulk_move:stale_input".into());
                }
            }
            "attachment_pose" => {
                let cursor = mutation_rows(root_world);
                if super::movement::replay_attachment_pose(lua, root_world, actor_world, row)? {
                    tag_new_root_mutations(root_world, cursor, actor_id)?;
                    report.applied += 1;
                } else {
                    report.first_conflict.get_or_insert(index);
                    report.conflicts.push("attachment_pose:stale_input".into());
                }
            }
            "joint_offset" | "joint_target" | "joint_flush" | "joint_rebase"
            | "joint_animation" => {
                let cursor = mutation_rows(root_world);
                let before = root_world.borrow().local_revision_stamp();
                if super::movement::replay_joint_pose(lua, root_world, actor_world, row)? {
                    // A motor may drive several limbs. Only translate revisions
                    // for objects actually written by both solvers: a checkpoint
                    // can produce a different set after root motion.
                    if let Some(results) = row.get("_batch_results").and_then(Json::as_object) {
                        let root = root_world.borrow();
                        let mut worker = actor_world.borrow_mut();
                        for (id, result) in results {
                            let Some(result) = result.as_u64() else { continue };
                            let Some(actual) = root.nodes.local_revision(id) else { continue };
                            if actual > before && actual != result {
                                revisions.insert((id.clone(), result), actual);
                                if worker.nodes.local_revision(id) == Some(result) {
                                    if let Some(node) = worker.nodes.get_mut(id) {
                                        node.local_revision = actual;
                                    }
                                }
                            }
                        }
                    }
                    tag_new_root_mutations(root_world, cursor, actor_id)?;
                    report.applied += 1;
                } else {
                    report.first_conflict.get_or_insert(index);
                    report.conflicts.push(format!("{kind}:stale_input"));
                }
            }
            "attribute" => {
                let id = row
                    .get("id")
                    .and_then(Json::as_str)
                    .ok_or_else(|| error("Actor attribute row needs an ID"))?;
                let base = base_revision(row)?;
                if !source_node_matches(actor_world, root_world, id, retiring(id))
                    || !revision_matches(root_world, id, base)
                {
                    report.first_conflict.get_or_insert(index);
                    report.conflicts.push(format!("attribute:{id}"));
                    remember_rejected(row, &mut rejected);
                    continue;
                }
                set_attribute(lua, root_world, actor_id, row)?;
                report.applied += 1;
            }
            "set_tags" => {
                let id = row
                    .get("id")
                    .and_then(Json::as_str)
                    .ok_or_else(|| error("Actor tag row needs an ID"))?;
                let base = base_revision(row)?;
                if !source_node_matches(actor_world, root_world, id, retiring(id))
                    || !revision_matches(root_world, id, base)
                {
                    report.first_conflict.get_or_insert(index);
                    report.conflicts.push(format!("tags:{id}"));
                    remember_rejected(row, &mut rejected);
                    continue;
                }
                set_tags(lua, root_world, actor_id, row)?;
                report.applied += 1;
            }
            "destroy" => match destroy(lua, root_world, actor_id, row) {
                Ok(()) => report.applied += 1,
                Err(mlua::Error::RuntimeError(message))
                    if message.starts_with("stale Actor destroy mutation") =>
                {
                    report.first_conflict.get_or_insert(index);
                    report.conflicts.push(message);
                }
                Err(error) => return Err(error),
            },
            _ => {
                return Err(error(format!(
                    "unsupported Actor shadow mutation kind {kind}"
                )))
            }
        }
        if report.applied == applied_before {
            remember_rejected(row, &mut rejected);
        } else {
            if let (Some(id), Some(result)) = (
                row.get("id").and_then(Json::as_str),
                row.get("_result_local_revision").and_then(Json::as_u64),
            ) {
                if let Some(actual) = root_world.borrow().nodes.get(id).map(|node| node.local_revision) {
                    if actual != result { revisions.insert((id.to_owned(), result), actual); }
                    // If this is the fork's final write to this node, adopt the
                    // accepted root fence before refreshing its local overlays.
                    if let Some(node) = actor_world.borrow_mut().nodes.get_mut(id) {
                        if node.local_revision == result { node.local_revision = actual; }
                    }
                }
            }
        }
    }
    if trace {report.mutation_cursors.push(mutation_rows(root_world));}
    // Root remains authoritative after conflicts. This also clears any stale
    // Actor-local property overlay rejected by a revision fence.
    {
        let root = root_world.borrow();
        let mut worker = actor_world.borrow_mut();
        for id in rejected.keys() {
            if root.nodes.contains_key(id) && !worker.nodes.same_entry(id, &root.nodes) {
                worker.nodes.adopt_entry(id, &root.nodes);
            }
        }
        worker.sync_actor_fork(&root);
    }
    Ok(report)
}

/// Refresh a peer Actor fork and deliver normal local Instance events for the
/// committed journal. External event queues are deliberately not merged here.
pub fn sync_peer(
    lua: &Lua,
    peer_world: &WorldRef,
    root_world: &WorldRef,
    journal: &[Json],
) -> Result<()> {
    world::sync_actor_fork_with_lua(lua, peer_world, root_world, journal)
}

/// Remove internal revision fences before a status row reaches the session
/// response. Root mutations retain actor_origin as their public ownership tag.
pub fn strip_internal_fields(status: &mut Json) {
    let actor_origin = status.get("actor_id").cloned().unwrap_or(Json::Null);
    fn strip_fences(row: &mut Json) {
        if let Some(object) = row.as_object_mut() {
            object.remove("_base_local_revision");
            object.remove("_base_parent");
            object.remove("_base_physics_input");
            object.remove("_base_local_revisions");
            object.remove("_result_local_revision");
            object.remove("_batch_results");
        }
    }
    for path in ["/mutations", "/world_effects/mutations"] {
        let Some(rows) = status.pointer_mut(path).and_then(Json::as_array_mut) else { continue };
        for row in rows {
            world::expand_create_row(row);
            strip_fences(row);
            if row["kind"] == "pose_batch" {
                if let Some(writes) = row.get_mut("writes").and_then(Json::as_array_mut) {
                    writes.iter_mut().for_each(strip_fences);
                }
            }
            if let Some(object) = row.as_object_mut() {
                object.insert("actor_origin".into(), actor_origin.clone());
            }
        }
    }
}

#[cfg(test)]
#[path = "actor_shadow_tests.rs"]
mod tests;
