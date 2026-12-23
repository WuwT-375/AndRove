//! Commit an authored transform as one local transaction, before any callback.
use super::*;
pub(crate) const EXPLICIT_PIVOT: &str = "__RoveWorldPivotSet";

#[derive(Clone)]
pub(crate) struct PoseWrite {
    pub id: String,
    pub fields: JsonMap<String, Json>,
}

pub(super) fn preserve_pivot_mode(node: &Node, properties: &mut JsonMap<String, Json>) {
    if !class_chain(&node.class_name).iter().any(|c| c == "Model") {
        return;
    }
    if node.local_overrides.contains_key("WorldPivot")
        || properties.get(EXPLICIT_PIVOT).and_then(Json::as_bool) == Some(true)
        || (node.server_owned
            && !node.projected.as_ref().is_some_and(|p| {
                p.origin("WorldPivot")
                    .ok()
                    .flatten()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .as_deref()
                    == Some("class_default")
            }))
    {
        properties.insert(EXPLICIT_PIVOT.into(), json!(true));
    }
}

/// A CFrame-valued pose field holding NaN, infinity or a missing component.
fn non_finite_cframe(key: &str, value: &Json) -> bool {
    if !matches!(key, "CFrame" | "CoordinateFrame" | "WorldPivot" | "Transform" | "C0" | "C1") {
        return false;
    }
    let Some(cf) = value.get("$cframe") else { return false };
    [("position", 3), ("rotation", 9)].iter().any(|(name, count)| {
        match cf.get(*name).and_then(Json::as_array) {
            // Compact rotations need decoding during validation. Don't drop
            // a valid Transform or silently filter a malformed selector.
            None => *name == "position",
            Some(v) => v.len() != *count
                || v.iter().any(|n| n.as_f64().is_none_or(|f| !f.is_finite() || f.abs() > f32::MAX as f64)),
        }
    })
}

pub(super) fn pose_matches(node: &Node, key: &str, value: &Json) -> bool {
    node.local_overrides.pose_matches(key, value).unwrap_or_else(|| {
        node_property(node, key).is_some_and(|old| super::super::property_events::property_equal(key, &old, value))
    })
}

pub(crate) fn apply_pose_batch(
    ctx: &WorldRef,
    writes: impl AsMut<[PoseWrite]>,
    cframe_only: bool,
) -> mlua::Result<Vec<(String, String)>> {
    apply_pose_command(ctx, writes, cframe_only, None)
}

/// Consume the prepared Vec or fixed array. Root writes transfer their
/// values directly to the pending journal, even if a later check rejects
/// the batch. Nothing in the world changes until all checks succeed.
pub(crate) fn apply_pose_command(
    ctx: &WorldRef,
    mut writes: impl AsMut<[PoseWrite]>,
    cframe_only: bool,
    command: Option<Json>,
) -> mlua::Result<Vec<(String, String)>> {
    commit_pose(ctx, writes.as_mut(), cframe_only, command, None)
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum ModelMove {
    Pivot,
    SetWorldPivot,
    Translate,
    Primary(String),
    MoveTo([f64; 3]),
}

pub(crate) fn apply_model_pose(
    ctx: &WorldRef,
    mut writes: Vec<PoseWrite>,
    root: &str,
    digest: Option<String>,
    operation: ModelMove,
) -> mlua::Result<Vec<(String, String)>> {
    let cframe_only = matches!(operation, ModelMove::Pivot);
    commit_pose(ctx, &mut writes, cframe_only, None, digest.map(|d| (root, d, operation)))
}

fn commit_pose(
    ctx: &WorldRef,
    writes: &mut [PoseWrite],
    cframe_only: bool,
    command: Option<Json>,
    model_move: Option<(&str, String, ModelMove)>,
) -> mlua::Result<Vec<(String, String)>> {
    let error = |s: &str| mlua::Error::RuntimeError(s.into());
    // Roblox takes a NaN or infinite CFrame write without error (the object
    // just goes nowhere useful; Arsenal's viewmodel does this every frame).
    // Such a field can't be represented here, so it's left out of the batch
    // and the rest of the batch still applies.
    let mut filtered: Vec<PoseWrite>;
    let writes = if writes.iter().any(|w| w.fields.iter().any(|(k, v)| non_finite_cframe(k, v))) {
        filtered = writes
            .iter()
            .filter_map(|w| {
                let fields: JsonMap<String, Json> = w
                    .fields
                    .iter()
                    .filter(|(k, v)| !non_finite_cframe(k, v))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                (!fields.is_empty()).then(|| PoseWrite { id: w.id.clone(), fields })
            })
            .collect();
        if filtered.is_empty() {
            return Ok(Vec::new());
        }
        &mut filtered[..]
    } else {
        writes
    };
    let mut world = ctx.borrow_mut();
    let actor = world.local_namespace.starts_with("local:actor:");
    if actor && writes.len() > 4096 {
        return Err(error("Actor pose target limit exceeded"));
    }
    let (max_rows, max_bytes) = if actor {
        (4096, 1024 * 1024)
    } else {
        (16_384, 8 * 1024 * 1024)
    };
    let mut seen = std::collections::HashSet::<&String, foldhash::fast::RandomState>::default();
    let mut changed = Vec::with_capacity(writes.len());
    let mut rows = if actor {
        Vec::new()
    } else {
        Vec::with_capacity(writes.iter().map(|w| w.fields.len()).sum::<usize>().min(max_rows))
    };
    let mut actor_writes = Vec::new();
    let mut actor_revision = world.local_revision;
    let joint = actor && command.as_ref().and_then(|c| c["kind"].as_str())
        .is_some_and(|kind| kind.starts_with("joint_"));
    let mut joint_results = JsonMap::new();
    let mut has_attachments = false;
    let multiple = writes.len() > 1;
    if multiple {
        seen.reserve(writes.len());
    }
    for write in writes.iter_mut() {
        if multiple && !seen.insert(&write.id) {
            return Err(error("duplicate pose batch target"));
        }
        // A second pose usually replaces existing overrides. Read the header
        // and compare those fields in place; expanding an overlay would copy
        // the entire previous transform and any private motor data.
        let entry = world.nodes.entry(&write.id)
            .ok_or_else(|| error("pose batch target is unavailable"))?;
        {
            if entry.destroyed() {
                return Err(error("pose batch target is unavailable"));
            }
            if write.fields.is_empty() || write.fields.len() > 6 {
                return Err(error("invalid pose batch fields"));
            }
            let class = entry.class_name();
            let chain = class_chain(class);
            let overlay = entry.overlay_data();
            let model = chain.iter().any(|c| c == "Model");
            let part = chain.iter().any(|c| c == "BasePart");
            let camera = chain.iter().any(|c| c == "Camera");
            let attachment = chain.iter().any(|c| c == "Attachment");
            has_attachments |= attachment;
            for (key, value) in &mut write.fields {
                if !matches!(
                    key.as_str(),
                    "CFrame"
                        | "Position"
                        | "Orientation"
                        | "Rotation"
                        | "Axis"
                        | "SecondaryAxis"
                        | "Transform"
                        | "C0"
                        | "C1"
                        | "CoordinateFrame"
                        | "WorldPivot"
                        | "FieldOfView"
                        | "DiagonalFieldOfView"
                        | "MaxAxisFieldOfView"
                        | "FieldOfViewMode"
                        | EXPLICIT_PIVOT
                ) {
                    return Err(error("invalid pose batch property"));
                }
                let allowed = match key.as_str() {
                    "WorldPivot" | EXPLICIT_PIVOT => model,
                    "CFrame" => part || camera || attachment || class == "NavigationGenerator",
                    "Axis" | "SecondaryAxis" => attachment,
                    "Transform" => matches!(class, "Bone" | "Motor6D" | "AnimationConstraint"),
                    "C0" | "C1" => {
                        !super::super::joint_graph::offset_joint(class)
                            && super::super::joint_graph::rigid_class(class)
                    }
                    "CoordinateFrame"
                    | "FieldOfView"
                    | "DiagonalFieldOfView"
                    | "MaxAxisFieldOfView"
                    | "FieldOfViewMode" => camera,
                    _ => part || attachment,
                };
                if !allowed {
                    return Err(error("pose field does not match its target class"));
                }
                if key == EXPLICIT_PIVOT {
                    if value != &json!(true) {
                        return Err(error("invalid explicit pivot state"));
                    }
                } else if key == "FieldOfViewMode" {
                    if value.get("$enum").and_then(|v| v.get("type")).and_then(Json::as_str) != Some("FieldOfViewMode")
                        || value
                            .get("$enum").and_then(|v| v.get("value"))
                            .and_then(Json::as_i64)
                            .is_none_or(|n| !(0..=2).contains(&n))
                    {
                        return Err(error("invalid camera field-of-view mode"));
                    }
                } else if matches!(
                    key.as_str(),
                    "FieldOfView" | "DiagonalFieldOfView" | "MaxAxisFieldOfView"
                ) {
                    if value
                        .as_f64()
                        .is_none_or(|n| !n.is_finite() || n <= 0. || n >= 180.)
                    {
                        return Err(error("invalid camera field of view"));
                    }
                } else if matches!(
                    key.as_str(),
                    "CFrame" | "CoordinateFrame" | "WorldPivot" | "Transform" | "C0" | "C1"
                ) {
                    let cf = value
                        .get_mut("$cframe")
                        .ok_or_else(|| error("pose field requires a CFrame"))?;
                    if !cf.get("rotation").is_some_and(Json::is_array) {
                        let position_only = attachment && key == "CFrame"
                            && cf.get("rotation").is_none() && cf.get("rotation_id").is_none()
                            && cf.get("packed_rotation").is_none();
                        if !position_only {
                            let rotation = cf.as_object().and_then(crate::rust_host::cframe::wire_rotation)
                                .ok_or_else(|| error(&format!("pose field {key} requires a complete finite CFrame")))?;
                            let fields = cf.as_object_mut().unwrap();
                            fields.remove("rotation_id");
                            fields.remove("packed_rotation");
                            fields.insert("rotation".into(), json!(rotation));
                        }
                    }
                } else if value
                    .get("$vector3")
                    .and_then(Json::as_array)
                    .is_none_or(|v| {
                        v.len() != 3
                            || v.iter().any(|n| {
                                n.as_f64()
                                    .is_none_or(|f| !f.is_finite() || f.abs() > f32::MAX as f64)
                            })
                    })
                {
                    return Err(error("pose field requires a finite Vector3"));
                }
                if key != EXPLICIT_PIVOT
                    && !(cframe_only && matches!(key.as_str(), "Position" | "Orientation" | "Rotation"))
                    && !overlay.and_then(|data| data.local_overrides.pose_matches(key, value))
                        .unwrap_or_else(|| entry.with_node(|node| pose_matches(node, key, value)))
                {
                    changed.push((write.id.clone(), key.clone()));
                }
                if !actor {
                    // Built directly: `json!` would copy `value` through a serializer.
                    let mut row = JsonMap::with_capacity(4 + usize::from(cframe_only));
                    row.insert("id".into(), Json::String(write.id.clone()));
                    row.insert("kind".into(), Json::String("set".into()));
                    row.insert("property".into(), Json::String(key.clone()));
                    row.insert("value".into(), value.take());
                    if cframe_only {
                        row.insert("_pivot_cframe_only".into(), Json::Bool(true));
                    }
                    rows.push(Json::Object(row));
                }
            }
            if actor && (command.is_none() || joint) {
                // Match the per-field revision allocation in the commit loop.
                // Later worker writes may depend on any member of this batch.
                for _ in &write.fields {
                    actor_revision = actor_revision.wrapping_add(1).max(1);
                }
                if joint {
                    joint_results.insert(write.id.clone(), json!(actor_revision));
                    continue;
                }
                actor_writes.push(json!({
                    "id":write.id, "fields":write.fields,
                    "_base_local_revision":entry.local_revision(),
                    "_result_local_revision":actor_revision,
                }));
            }
        }
    }
    if actor && (!writes.is_empty() || command.is_some()) {
        let mut command = command;
        if let Some(row) = command.as_mut().filter(|_| joint) {
            // A stationary root or animation guard can supply a rejected
            // input even when the solver never writes its pose.
            let mut bases = JsonMap::new();
            for key in ["affected", "members", "joints", "guards"] {
                for id in row[key].as_array().into_iter().flatten().filter_map(Json::as_str) {
                    if !bases.contains_key(id) {
                        if let Some(revision) = world.nodes.local_revision(id) {
                            bases.insert(id.to_owned(), json!(revision));
                        }
                    }
                }
            }
            row["_base_local_revisions"] = Json::Object(bases);
            row["_batch_results"] = Json::Object(joint_results);
        }
        rows.push(command.unwrap_or_else(|| {
            let mut row = json!({"kind":"pose_batch","writes":actor_writes,"cframe_only":cframe_only});
            if let Some((root, digest, operation)) = model_move {
                row["pose_digest"] = Json::String(digest);
                row["move_root"] = json!(root);
                row["operation"] = json!(operation);
            }
            row
        }));
    }
    let existing = match world.effects.get("mutations") {
        None => None,
        Some(Json::Array(rows)) => Some(rows),
        _ => return Err(error("invalid pending mutation journal")),
    };
    let pending = existing.map_or(0, Vec::len) + rows.len();
    if pending > max_rows {
        // Roblox has no per-frame limit on moves. The journal empties when the
        // frame ends, so past the soft limit the running script is paused at
        // its next interrupt point (as its time budget would) and carries on
        // next frame; only far past it, or in an Actor, does the write fail.
        if actor || pending > max_rows * 4 {
            return Err(error("pose mutation row limit exceeded"));
        }
        super::super::scheduler::request_preemption();
    }
    // Only Actors have an aggregate transfer limit. Root batches are
    // independent to avoid quadratic frame updates.
    // Cheaper still for a plain pose batch: every value was validated above
    // (a CFrame is 12 finite numbers, at most 24 characters each), so a row
    // is at most its id and key plus 1 KiB. Only the Actor command row,
    // whose size is not bounded this way, needs the walk below.
    let quick = (!actor).then(|| {
        writes
            .iter()
            .flat_map(|w| w.fields.keys().map(move |k| w.id.len() + k.len() + 1024))
            .fold(2usize, usize::saturating_add)
    });
    let prior = if actor { existing.map_or(&[][..], Vec::as_slice) } else { &[] };
    if quick.is_none_or(|q| q > max_bytes)
        && !crate::json_bounds::appended_within(prior, &rows, max_bytes)
    {
        return Err(error("pose mutation byte limit exceeded"));
    }
    // No fallible operation remains before every local field is committed.
    let mut revision = world.local_revision;
    // One row per field in exactly the iteration order above. Actor
    // commands instead have one row for the batch and keep their fields.
    let mut journal = rows.iter();
    for write in writes {
        // The target is unique in this transaction. Detach and invalidate
        // once, but preserve one revision and journal row per field.
        // Socket offsets are inputs to the next solve, unlike part
        // motion and Bone.Transform, which is read fresh each time.
        let socket = has_attachments && world.nodes.class_name(&write.id)
            .is_some_and(|class| class_is_a(class, "Attachment"));
        let data = if socket {
            world.nodes.data_mut(&write.id)
        } else {
            world.nodes.pose_data_mut(&write.id)
        }.unwrap();
        for (key, value) in &write.fields {
            let value = if actor {
                value
            } else {
                let row = journal.next().unwrap();
                debug_assert_eq!(row["property"], key.as_str());
                debug_assert_eq!(row["id"], write.id);
                &row["value"]
            };
            revision = revision.wrapping_add(1).max(1);
            data.local_overrides.insert_ref(key, value);
        }
        data.local_revision = revision;
    }
    world.local_revision = revision;
    world
        .effects
        .entry("mutations")
        .or_insert_with(|| Json::Array(vec![]))
        .as_array_mut()
        .unwrap()
        .extend(rows);
    Ok(changed)
}

pub(crate) fn pose_events(
    lua: &Lua,
    ctx: &WorldRef,
    changes: Vec<(String, String)>,
) -> mlua::Result<()> {
    live_collections::refresh(lua, ctx)?;
    for (id, key) in changes {
        emit_property_changed_direct(lua, ctx, &id, &key)?;
    }
    refresh_derived_properties(lua)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn setup() -> WorldRef {
        Rc::new(RefCell::new(
            World::from_snapshot(
                &json!({"version":1,"sequence":1,"nodes":[
                    {"id":"part","class_name":"Part","name":"Part","parent":null,"properties":{
                        "CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}
                    }}
                ]}),
                None,
            )
            .unwrap(),
        ))
    }
    fn write(id: &str) -> PoseWrite {
        PoseWrite {
            id: id.into(),
            fields: [(
                "CFrame".into(),
                json!({"$cframe":{"position":[10,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}),
            )]
            .into_iter()
            .collect(),
        }
    }
    #[test]
    fn one_target_keeps_an_ordered_journal_and_one_revision_per_field() {
        let ctx = setup();
        ctx.borrow_mut().local_revision = u64::MAX - 1;
        let mut p = write("part");
        p.fields.insert("Position".into(), json!({"$vector3":[10.,0.,0.]}));
        p.fields.insert("Orientation".into(), json!({"$vector3":[0.,0.,0.]}));
        p.fields.insert("Rotation".into(), json!({"$vector3":[0.,0.,0.]}));
        let changes = apply_pose_batch(&ctx, [p.clone()], true).unwrap();
        assert_eq!(changes, vec![("part".into(), "CFrame".into())]);
        {
            let w = ctx.borrow();
            assert_eq!(w.local_revision, 3);
            let node = &w.nodes["part"];
            assert_eq!(node.local_revision, 3);
            let rows = w.effects["mutations"].as_array().unwrap();
            assert_eq!(rows.len(), 4);
            for ((key, value), row) in p.fields.iter().zip(rows) {
                assert_eq!(node.local_overrides.get(key), Some(value));
                assert_eq!(row["property"], key.as_str());
                assert_eq!(&row["value"], value);
                assert_eq!(row["_pivot_cframe_only"], true);
            }
        }
        assert!(apply_pose_batch(&ctx, [p.clone(), p], false).is_err());
        assert_eq!(ctx.borrow().local_revision, 3);
    }

    #[test]
    fn transferred_fields_keep_their_storage_order_and_owner() {
        let ctx = setup();
        let mut other = ctx.borrow().nodes["part"].clone();
        other.id = "other".into();
        ctx.borrow_mut().nodes.insert(other.id.clone(), other);
        let mut first = write("part");
        let values = first.fields["CFrame"]["$cframe"]["rotation"].as_array().unwrap().as_ptr();
        first.fields.insert("Position".into(), json!({"$vector3":[10.,0.,0.]}));
        let mut next = write("other");
        next.fields["CFrame"]["$cframe"]["position"] = json!([32.,43.,54.]);
        apply_pose_batch(&ctx, [first, next], false).unwrap();
        let w = ctx.borrow();
        let rows = w.effects["mutations"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["value"]["$cframe"]["rotation"].as_array().unwrap().as_ptr(), values);
        for (row, (id, key)) in rows.iter().zip([
            ("part", "CFrame"),
            ("part", "Position"),
            ("other", "CFrame"),
        ]) {
            assert_eq!(row["id"], id);
            assert_eq!(row["property"], key);
            assert_eq!(w.nodes[id].local_overrides.get(key), Some(&row["value"]));
        }
        assert_eq!(rows[2]["value"]["$cframe"]["position"], json!([32.,43.,54.]));
    }

    #[test]
    fn filtered_pose_preserves_other_fields_in_root_and_actor_commands() {
        let ctx = setup();
        let fork = Rc::new(RefCell::new(ctx.borrow().fork_for_actor("actor")));
        for (w, actor) in [(&ctx, false), (&fork, true)] {
            let mut p = write("part");
            p.fields["CFrame"]["$cframe"]["rotation"] = json!([1., 0., 0.]);
            let position = json!({"$vector3":[11.,2.,3.]});
            p.fields.insert("Position".into(), position.clone());
            let changed = apply_pose_batch(w, [p], false).unwrap();
            assert_eq!(changed, vec![("part".to_string(), "Position".to_string())]);
            let world = w.borrow();
            let fields = &world.nodes["part"].local_overrides;
            assert_eq!(fields.get("Position"), Some(&position));
            assert!(!fields.contains_key("CFrame"));
            let rows = world.effects["mutations"].as_array().unwrap();
            assert_eq!(rows.len(), 1);
            if actor {
                assert_eq!(rows[0]["writes"][0]["fields"], json!({"Position": position}));
            } else {
                assert_eq!(rows[0]["property"], "Position");
                assert_eq!(rows[0]["value"], position);
            }
        }
    }

    #[test]
    fn compact_pose_batch_preserves_rotations_and_rejects_invalid_endpoints_atomically() {
        let ctx = Rc::new(RefCell::new(World::from_snapshot(
            &json!({"version":1,"sequence":1,"nodes":[
                {"id":"part","class_name":"Part","name":"Part","properties":{}},
                {"id":"bone","class_name":"Bone","name":"Bone","parent":"part","properties":{}}
            ]}), None,
        ).unwrap()));
        let mut part = write("part");
        part.fields["CFrame"]["$cframe"] = json!({"position":[1,2,3],"rotation_id":3});
        let mut bone = PoseWrite {
            id: "bone".into(),
            fields: [("Transform".into(), json!({"$cframe":{
                "position":[0,1,0],"rotation":"000000000000"
            }}))].into_iter().collect(),
        };
        let changes = apply_pose_batch(&ctx, [part, bone.clone()], false).unwrap();
        assert_eq!(changes.len(), 2);
        let revision = ctx.borrow().local_revision;
        let part_frame = get_property(&ctx, "part", "CFrame").unwrap();
        let bone_frame = get_property(&ctx, "bone", "Transform").unwrap();
        let rotation = |v: &Json| crate::rust_host::movement::cframe_from_json(v).unwrap().rotation;
        assert_eq!(rotation(&part_frame), [1.,0.,0.,0.,0.,-1.,0.,1.,0.]);
        assert_eq!(rotation(&bone_frame), [1.,0.,0.,0.,-1.,0.,0.,0.,-1.]);
        for bad in [json!({"rotation_id":99}), json!({"rotation":1}),
                    json!({"rotation_id":0,"packed_rotation":"bad"})] {
            let mut raw = bad;
            raw["position"] = json!([1,2,3]);
            bone.fields["Transform"]["$cframe"] = raw;
            assert!(apply_pose_batch(&ctx, [write("part"), bone.clone()], false).is_err());
            assert_eq!(ctx.borrow().local_revision, revision);
            assert_eq!(get_property(&ctx, "part", "CFrame").unwrap(), part_frame);
            assert_eq!(get_property(&ctx, "bone", "Transform").unwrap(), bone_frame);
        }
    }

    #[test]
    fn missing_or_malformed_rotation_is_not_a_part_pose() {
        let ctx = setup();
        for v in [json!({"position":[0.,0.,0.]}), json!({"position":[0.,0.,0.],"rotation":null})] {
            let mut p = write("part");
            p.fields["CFrame"]["$cframe"] = v;
            assert!(apply_pose_batch(&ctx, [p], false).is_err());
        }
        assert!(ctx.borrow().effects.get("mutations").is_none());
    }

    #[test]
    fn bad_later_target_does_not_commit_the_first_pose() {
        let w = setup();
        assert!(apply_pose_batch(&w, [write("part"), write("missing")], true).is_err());
        assert!(w.borrow().nodes["part"].local_overrides.is_empty());
        assert!(w.borrow().effects.get("mutations").is_none());
    }
    #[test]
    fn invalid_or_full_pending_journal_rejects_before_writing() {
        for journal in [json!("invalid"), Json::Array(vec![json!({}); 65_536])] {
            let w = setup();
            w.borrow_mut()
                .effects
                .insert("mutations".into(), journal.clone());
            assert!(apply_pose_batch(&w, [write("part")], true).is_err());
            assert!(w.borrow().nodes["part"].local_overrides.is_empty());
            assert_eq!(w.borrow().effects["mutations"], journal);
        }
    }
    #[test]
    fn root_journal_past_its_soft_limit_still_takes_moves() {
        // Roblox has no per-frame move limit: past 16384 rows the script is
        // paused for the frame instead of failing (see apply_pose_command).
        let w = setup();
        w.borrow_mut()
            .effects
            .insert("mutations".into(), Json::Array(vec![json!({}); 16_384]));
        assert!(apply_pose_batch(&w, [write("part")], true).is_ok());
        assert!(!w.borrow().nodes["part"].local_overrides.is_empty());
    }
    #[test]
    fn actor_pose_append_accepts_exact_transfer_limit_and_rejects_one_more_byte() {
        let root = setup();
        let fork = || Rc::new(RefCell::new(root.borrow().fork_for_actor("actor")));
        let probe = fork();
        apply_pose_batch(&probe, [write("part")], true).unwrap();
        let size = crate::json_bounds::encoded_len(&probe.borrow().effects["mutations"]);
        // Prepending a string adds its quotes and one comma.
        let limit = 1024 * 1024;
        for extra in [0, 1] {
            let actor = fork();
            let padding = "x".repeat(limit - size - 3 + extra);
            actor.borrow_mut().effects.insert("mutations".into(), json!([padding]));
            let result = apply_pose_batch(&actor, [write("part")], true);
            let world = actor.borrow();
            if extra == 0 {
                result.unwrap();
                assert_eq!(crate::json_bounds::encoded_len(&world.effects["mutations"]), limit);
            } else {
                assert!(result.unwrap_err().to_string().contains("byte limit"));
                assert_eq!(world.effects["mutations"].as_array().unwrap().len(), 1);
                assert!(world.nodes["part"].local_overrides.is_empty());
            }
        }
    }

    #[test]
    fn actor_aggregate_byte_limit_rejects_before_writing() {
        let root = setup();
        let w = Rc::new(RefCell::new(root.borrow().fork_for_actor("actor")));
        w.borrow_mut()
            .effects
            .insert("mutations".into(), json!(["x".repeat(1024 * 1024)]));
        let error = apply_pose_batch(&w, [write("part")], true)
            .unwrap_err()
            .to_string();
        assert!(error.contains("byte limit"), "{error}");
        assert!(w.borrow().nodes["part"].local_overrides.is_empty());
    }

    #[test]
    fn actor_replay_target_limit_rejects_a_large_valid_batch_before_writing() {
        let root = setup();
        let w = Rc::new(RefCell::new(root.borrow().fork_for_actor("actor")));
        let original = w.borrow().nodes["part"].clone();
        let writes = (0..4097)
            .map(|i| {
                let id = format!("part:{i}");
                let mut node = original.clone();
                node.id = id.clone();
                w.borrow_mut().nodes.insert(id.clone(), node);
                write(&id)
            })
            .collect::<Vec<_>>();
        let error = apply_pose_batch(&w, writes.clone(), true).unwrap_err().to_string();
        assert!(error.contains("target limit"), "{error}");
        assert!(writes
            .iter()
            .all(|write| w.borrow().nodes[&write.id].local_overrides.is_empty()));
        assert!(w.borrow().effects.get("mutations").is_none());
    }
}
