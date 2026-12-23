//! Solve a complete receipt before callbacks, without authoring outbound edits.
use super::*;

#[derive(Default)]
pub(crate) struct Registration {
    poses: HashMap<String, (String, String)>,
    old_endpoints: HashSet<String>,
}
fn topology_key(key: &str) -> bool {
    matches!(key, "Parent" | "Anchored" | "Enabled" | "Part0" | "Part1"
        | "Attachment0" | "Attachment1" | "IsKinematic")
}
fn keys(action: &Json) -> Vec<&str> {
    let mut keys = action["fields"]
        .as_object()
        .map(|f| f.keys().map(String::as_str).collect::<Vec<_>>())
        .unwrap_or_default();
    keys.extend(
        action
            .get("property")
            .or_else(|| action.get("key"))
            .and_then(Json::as_str),
    );
    keys
}
pub(crate) fn before_received(
    lua: &Lua,
    ctx: &WorldRef,
    actions: &[Json],
    start: u64,
) -> mlua::Result<Registration> {
    state(lua, ctx)?;
    let actions = actions
        .iter()
        .filter(|a| a["sequence"].as_u64().unwrap_or(0) > start)
        .collect::<Vec<_>>();
    if !actions.iter().any(|a| {
        matches!(a["kind"].as_str(), Some("create" | "remove" | "destroy"))
            || keys(a).into_iter().any(|key| topology_key(key) || matches!(key, "Part0Internal" | "Part1Internal"))
    }) {
        return Ok(Registration::default());
    }
    let graph = Graph::build(ctx, Scope::Rigid)?;
    let mut previous = graph
        .edges
        .iter()
        .filter(|e| registers_pose(e))
        .map(|e| (e.id.clone(), (e.a.clone().unwrap(), e.b.clone().unwrap())))
        .collect::<HashMap<_, _>>();
    let mut old_endpoints = HashSet::new();
    let mut old_sockets = HashSet::new();
    for action in actions {
        let id = action["id"].as_str().unwrap_or("");
        let keys = keys(action);
        // A removed or retargeted weld no longer exposes both sides of
        // the split in the committed graph. Save only affected endpoints.
        if matches!(action["kind"].as_str(), Some("destroy" | "remove" | "create"))
            || keys.iter().any(|key| topology_key(key) || matches!(*key, "Part0Internal" | "Part1Internal"))
        {
            for joint in action["id"].as_str().or_else(|| action["node"]["id"].as_str()).into_iter()
                .chain(action["ids"].as_array().into_iter().flatten().filter_map(Json::as_str))
            {
                // A create with an existing ID replaces the old node in place.
                // New IDs have no old assembly to detach.
                if action["kind"] == "create" && ctx.borrow().nodes.class_name(joint).is_none() {
                    continue;
                }
                if keys.contains(&"Parent") || matches!(action["kind"].as_str(), Some("destroy" | "remove" | "create")) {
                    // The row can name a folder above a joint or either part.
                    if state::socket_change(ctx, joint, "Parent") {
                        old_sockets.insert(joint.to_owned());
                    }
                    graph.visit_parent_joints(ctx, joint, |edge| {
                        if edge.active {
                            // Re-register even if a replacement or leave/reenter
                            // pair preserves the final endpoint IDs.
                            previous.remove(&edge.id);
                            old_endpoints.extend(edge.a.iter().chain(&edge.b).cloned());
                        }
                    });
                } else if let Some(edge) = graph.edge(joint).filter(|edge| edge.rigid && edge.active) {
                    old_endpoints.extend(edge.a.iter().chain(&edge.b).cloned());
                }
            }
        }
        if keys
            .iter()
            .any(|k| topology_key(k) && *k != "Parent" && *k != "Anchored")
        {
            previous.remove(id);
        }
    }
    // An attachment can disappear without moving either part or the constraint.
    if !old_sockets.is_empty() {
        let mut joints = HashSet::new();
        graph.add_socket_targets(ctx, &old_sockets, &mut joints);
        for edge in joints.iter().filter_map(|id| graph.edge(id)) {
            previous.remove(&edge.id);
            old_endpoints.extend(edge.a.iter().chain(&edge.b).cloned());
        }
    }
    Ok(Registration { poses: previous, old_endpoints })
}

pub(crate) fn received(
    lua: &Lua,
    ctx: &WorldRef,
    actions: &[Json],
    start: u64,
    previous: Registration,
) -> mlua::Result<()> {
    let mut edits = Edits::new();
    let mut authoritative = HashSet::new();
    let mut speeds = HashMap::<String, [bool; 2]>::new();
    let mut rewired = HashSet::new();
    let mut reranked = previous.old_endpoints;
    let mut changed_paths = HashSet::new();
    let mut sockets = HashSet::new();
    let mut created = Vec::new();
    let mut topology = false;
    for action in actions {
        if action["sequence"].as_u64().unwrap_or(0) <= start {
            continue;
        }
        let id = action["id"]
            .as_str()
            .or_else(|| action.get("node").and_then(|v| v.get("id")).and_then(Json::as_str))
            .unwrap_or("");
        match action["kind"].as_str().unwrap_or("") {
            "create" => {
                // Orphans received earlier, or children created in this batch, may hang
                // under it: the whole subtree must be leaves.
                if !(action
                    .get("node").and_then(|v| v.get("class_name"))
                    .and_then(Json::as_str)
                    .is_some_and(crate::rust_host::joint_graph::leaf_class)
                    && crate::rust_host::joint_graph::leaf_instance(&ctx.borrow(), id))
                {
                    // A late endpoint, attachment or ancestor can activate a
                    // previously received joint without a write to that joint.
                    changed_paths.insert(id.to_owned());
                    topology = true;
                }
                created.push(id.to_owned());
            }
            "remove" | "destroy" => {
                // The subtree is detached by now; the world checked it before applying.
                if ctx.borrow().received_removal_topology {
                    topology = true;
                }
            }
            "set" | "set_property" => {
                for key in keys(action) {
                    // These fields participate in geometry::root_score even
                    // when no joint or motion property changed in this batch.
                    if matches!(key, "Anchored" | "Massless" | "RootPriority" | "Size" | "Name")
                        && world::is_a(ctx, id, "BasePart")
                    {
                        reranked.insert(id.to_owned());
                    }
                    if (topology_key(key) || matches!(key, "Part0Internal" | "Part1Internal"))
                        && ctx.borrow().nodes.class_name(id).is_some_and(crate::rust_host::joint_graph::rigid_class)
                    {
                        rewired.insert(id.to_owned());
                    }
                    if matches!(key, "DesiredAngle" | "MaxVelocity" | "CurrentAngle") {
                        state::changed(lua, ctx, id, key)?;
                    }
                    // Component updates are authoritative too. Resolve the
                    // combined frame after the entire batch, so unrelated
                    // hinge movement cannot overwrite an explicit child pose.
                    // Only a committed motion frame can drive a weld. The
                    // world ignores stray PVs for locally simulated parts.
                    if matches!(key, "ReplicationPV" | "AssemblyLinearVelocity" | "AssemblyAngularVelocity" | "Velocity" | "RotVelocity")
                        && world::is_a(ctx, id, "BasePart")
                    {
                        let w = ctx.borrow();
                        for (i, (name, alias, _)) in state::SPEEDS.into_iter().enumerate() {
                            let source = if key == alias { alias } else { name };
                            if (key == "ReplicationPV" || key == source)
                                && world::property_revision_in(&w, id, source) == action["sequence"].as_u64()
                            {
                                // Record the component, not the last spelling visited.
                                // A single packet can supply distinct point and assembly speeds.
                                speeds.entry(id.to_owned()).or_default()[i] = true;
                            }
                        }
                    }
                    let motion = key == "ReplicationPV"
                        && world::property_revision_in(&ctx.borrow(), id, "CFrame") == action["sequence"].as_u64();
                    if (motion || matches!(key, "CFrame" | "Position" | "Orientation" | "Rotation"))
                        && world::is_a(ctx, id, "BasePart")
                    {
                        authoritative.insert(id.into());
                    } else if state::socket_change(ctx, id, key) {
                        sockets.insert(id.to_owned());
                    }
                    if (key == "Transform" && drives_pose(ctx, id))
                        || (matches!(key, "C0" | "C1") && joint(ctx, id)) {
                        edits.entry(id.into()).or_default();
                    }
                    if topology_key(key)
                        && !(key == "Parent"
                            && (ctx.borrow().nodes.class_name(id).is_none()
                                || crate::rust_host::joint_graph::leaf_instance(&ctx.borrow(), id)))
                    {
                        if key == "Parent" { changed_paths.insert(id.to_owned()); }
                        topology = true;
                    }
                }
            }
            _ => {}
        }
    }
    if !changed_paths.is_empty() {
        let graph = Graph::build(ctx, Scope::Rigid)?;
        graph.add_socket_targets(ctx, &changed_paths, &mut rewired);
        for id in &changed_paths {
            graph.visit_parent_joints(ctx, id, |edge| {
                if edge.active { rewired.insert(edge.id.clone()); }
            });
        }
    }
    follow_moved_roots(lua, ctx, &mut authoritative, &mut created, &speeds, &rewired, &reranked)?;
    if edits.is_empty() && !topology && sockets.is_empty() {
        return Ok(());
    }
    let state = state(lua, ctx)?;
    let graph = Graph::build(ctx, Scope::Rigid)?;
    // Socket poses in this receipt are received inputs, not script writes.
    // Solve them in the same batch as explicit part poses so those poses win.
    if !sockets.is_empty() {
        let mut joints = HashSet::new();
        graph.add_socket_targets(ctx, &sockets, &mut joints);
        let mut local = state.borrow_mut();
        for id in &sockets {
            local.sockets.remove(id);
        }
        for id in joints {
            edits.entry(id).or_default();
        }
    }
    register_created_poses(ctx, &graph, &mut authoritative, &mut created);
    if topology {
        state.borrow_mut().dirty = true;
        for edge in &graph.edges {
            if registers_pose(edge) {
                let pair = (edge.a.clone().unwrap(), edge.b.clone().unwrap());
                if previous.poses.get(&edge.id) != Some(&pair) {
                    edits.entry(edge.id.clone()).or_default();
                }
            }
        }
    }
    let ids = edits.keys().cloned().collect::<HashSet<_>>();
    let consumed: HashSet<String> = ids
        .iter()
        .filter(|id| motor_state(ctx, id).is_some_and(|v| v["source"].as_u64().unwrap_or(0) > 0))
        .cloned()
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let result = (|| {
        let prepared = solver::prepare(ctx, &graph, &edits, Transforms::Received, &authoritative)?;
        let mut changes = Vec::new();
        for write in &prepared.writes {
            for (key, value) in &write.fields {
                if !world::get_property(ctx, &write.id, key)
                    .is_ok_and(|old| world::attribute_value_eq(&old, value))
                {
                    changes.push((write.id.clone(), key.clone()));
                }
            }
        }
        {
            let mut w = ctx.borrow_mut();
            let sequence = w.sequence;
            // prepare validated all frames and nodes; nothing fallible remains.
            for write in prepared.writes {
                store_received(&mut w, write, sequence);
            }
        }
        finish(ctx, &state, &consumed, true);
        ack_edges(&state, &graph, &ids);
        world::pose_events(lua, ctx, changes)
    })();
    if let Err(error) = result {
        finish(ctx, &state, &consumed, false);
        ack_edges(&state, &graph, &ids);
        report(ctx, &ids, error);
    }
    Ok(())
}

fn register_created_poses(ctx: &WorldRef, graph: &Graph, moved: &mut HashSet<String>, created: &mut Vec<String>) {
    // Unconnected received parts can stay cold in the shared world store.
    for id in created.drain(..) {
        if graph.incident.contains_key(&id) && world::get_property(ctx, &id, "CFrame").is_ok() {
            moved.insert(id);
        }
    }
}

fn anchored(ctx: &WorldRef, id: &str) -> bool {
    world::get_property(ctx, id, "Anchored").ok().and_then(|v| v.as_bool()) == Some(true)
}

/// Where a joint holds Part1 relative to Part0 (`Part1 = Part0 * offset`): a
/// WeldConstraint's CFrame0 (the offset taken when it was welded), or a
/// Weld's C0 * C1:Inverse() (Motor6D with its Transform).
fn joint_offset(ctx: &WorldRef, edge: &crate::rust_host::joint_graph::Edge) -> mlua::Result<Frame> {
    if edge.class == "WeldConstraint" {
        return frame(ctx, &edge.id, "CFrame0");
    }
    solver::relative(ctx, &edge.id, &edge.class, &serde_json::Map::new(), Transforms::Received)
}

/// The server moved anchored parts by setting their CFrame; on Roblox that
/// moves the part's whole assembly, so the unanchored parts welded to it come
/// along (checked on a Roblox server: a leaf welded by a WeldConstraint or a
/// Weld to an anchored hinge turns with it when the hinge's CFrame is set).
/// The server replicates only the part it moved, so the client places the
/// others from their joints. weird strict dad opens a door by turning its
/// anchored hinge; the door leaf stayed shut and blocked the doorway.
/// Parts with their own pose in the same receipt, and anchored parts, stay
/// where they were put.
fn follow_moved_roots(
    lua: &Lua, ctx: &WorldRef, moved: &mut HashSet<String>, created: &mut Vec<String>,
    speeds: &HashMap<String, [bool; 2]>,
    rewired: &HashSet<String>,
    reranked: &HashSet<String>,
) -> mlua::Result<()> {
    if moved.is_empty() && speeds.is_empty() && rewired.is_empty() && reranked.is_empty() {
        return Ok(());
    }
    let graph = Graph::build(ctx, Scope::Rigid)?;
    let mut roots = Vec::new();
    let mut covered = HashSet::default();
    let mut members = Vec::new();
    // Walk newly joined components first, so the shared covered set
    // doesn't suppress a speed refresh when the pose also changed.
    let joined = rewired.iter().filter_map(|key| {
        let edge = graph.edge(key)?;
        if !edge.active || !edge.rigid { return None; }
        edge.a.as_ref().map(|id| (id, true))
    });
    let reported = moved.iter().chain(speeds.keys().filter(|id| !moved.contains(*id)));
    let refreshes = joined.chain(reranked.iter().map(|id| (id, true)));
    for (id, refresh) in refreshes.chain(reported.map(|id| (id, false))) {
        if !graph.incident.contains_key(id) { continue; }
        if anchored(ctx, id) {
            if !refresh && moved.contains(id) { roots.push(id.clone()); }
            // A pinned conveyor can drive velocity without moving its pose.
            // Keep the cheap pose-only path for anchored doors and platforms.
            if !refresh && !speeds.contains_key(id) { continue; }
        }
        // Free assemblies can receive just their root physics frame. Rank
        // each connected group once, even if many members were reported.
        // A correction to a non-root member must not reposition its root.
        if covered.contains(id.as_str())
            || graph.connected_into(id, &mut covered, &mut members).is_err()
            || members.is_empty()
        {
            continue;
        }
        if let Ok(root) = crate::rust_host::geometry::mass_assembly_root(ctx, &members, id) {
            let pinned = anchored(ctx, &root);
            if refresh || speeds.contains_key(&root) {
                let reported = speeds.get(&root).copied().unwrap_or_default();
                // connected_into omits the starting part. It can be a child
                // with only one velocity explicitly supplied in this batch.
                let values = [0, 1].map(|i| {
                    if !reported[i] && !refresh { return None; }
                    world::get_property_from_world(&ctx.borrow(), &root, state::SPEEDS[i].0).ok()
                });
                let mut w = ctx.borrow_mut();
                let sequence = w.sequence;
                for member in members.iter().copied().chain(std::iter::once(id.as_str())) {
                    if member == root || w.simulates_locally(member) { continue; }
                    let explicit = speeds.get(member);
                    for (i, value) in values.iter().enumerate() {
                        if explicit.is_some_and(|s| s[i]) { continue; }
                        // Rewiring alone supersedes inferred values, not
                        // independent observations of an individual part.
                        let slot = state::SPEEDS[i].2;
                        if !reported[i] && (!refresh || world::local_data(&w, member)
                            .and_then(|data| data.properties.local(slot)).is_none()) {
                            continue;
                        }
                        // An inferred speed moves nothing a cache keeps:
                        // record it like a pose, not a general edit.
                        if let Some(node) = w.nodes.pose_data_mut(member) {
                            if let Some(value) = value {
                                node.properties.insert(slot.into(), json!([sequence, value]));
                            } else {
                                node.properties.remove(slot);
                            }
                        }
                    }
                }
            }
            // Anchored poses are queued directly above, even if the
            // component was already visited through a rewired joint.
            if !pinned && moved.contains(&root) { roots.push(root); }
        }
    }
    if roots.is_empty() { return Ok(()); }
    // Creation protects a supplied pose, but does not itself move an
    // existing assembly. Register only after selecting moving roots.
    register_created_poses(ctx, &graph, moved, created);
    let mut posed = HashMap::new();
    let mut queue = VecDeque::new();
    for root in roots {
        if let Ok(pose) = frame(ctx, &root, "CFrame") {
            posed.insert(root.clone(), pose);
            queue.push_back(root);
        }
    }
    let mut writes = Vec::new();
    while let Some(parent) = queue.pop_front() {
        for index in graph.incident.get(&parent).into_iter().flatten() {
            let edge = &graph.edges[*index];
            if !edge.active || !edge.rigid {
                continue;
            }
            let (Some(a), Some(b)) = (edge.a.as_deref(), edge.b.as_deref()) else {
                continue;
            };
            let child = if a == parent { b } else { a };
            if posed.contains_key(child) || anchored(ctx, child) {
                continue;
            }
            // A server pose overrides the incoming joint, not the rest of
            // its branch. Continue from that pose even if the incoming weld
            // has no stored offset. Never infer an incomplete server pose.
            if moved.contains(child) {
                if let Ok(pose) = frame(ctx, child, "CFrame") {
                    posed.insert(child.to_owned(), pose);
                    queue.push_back(child.to_owned());
                }
                continue;
            }
            let Ok(offset) = joint_offset(ctx, edge) else {
                continue;
            };
            let offset = if a == parent { offset } else { offset.inv() };
            let next = posed[&parent].mul(offset)?;
            if writes.len() >= LIMIT {
                break;
            }
            if let Some(write) = solver::part_write(ctx, child, next) {
                writes.push(write);
            }
            posed.insert(child.to_owned(), next);
            queue.push_back(child.to_owned());
        }
    }
    if writes.is_empty() {
        return Ok(());
    }
    let mut changes = Vec::new();
    for write in &writes {
        for (key, value) in &write.fields {
            if !world::get_property(ctx, &write.id, key).is_ok_and(|old| world::attribute_value_eq(&old, value)) {
                changes.push((write.id.clone(), key.clone()));
            }
        }
    }
    {
        let mut w = ctx.borrow_mut();
        let sequence = w.sequence;
        for write in writes {
            store_received(&mut w, write, sequence);
        }
    }
    world::pose_events(lua, ctx, changes)
}

/// Record a received pose on its node. A part's frame alone (CFrame and its
/// Position/Orientation/Rotation aliases) is a pose write, like an animated
/// part's: it leaves the hierarchy, class and shape caches valid, and raycasts
/// re-pose the part instead of rebuilding it for every character every frame.
fn store_received(w: &mut world::World, write: world::PoseWrite, sequence: u64) {
    let frame_only = !write.fields.is_empty()
        && write.fields.keys().all(|key| matches!(key.as_str(), "CFrame" | "Position" | "Orientation" | "Rotation"))
        && w.nodes.class_name(&write.id).is_some_and(|class| world::class_is_a(class, "BasePart"));
    let data = if frame_only {
        w.nodes.pose_data_mut(&write.id)
    } else {
        w.nodes.get_mut(&write.id).map(|node| &mut **node)
    };
    let Some(data) = data else { return };
    for key in write.fields.keys() {
        data.local_overrides.remove(key);
    }
    data.properties.insert(
        state::RECEIVED.into(),
        json!({"sequence":sequence,"fields":write.fields}),
    );
}
