//! Joint offsets move a rooted branch; motor targets wait for the simulation phase.
use super::*;
use crate::rust_host::joint_graph::{Graph, Scope};

#[path = "joint_animation.rs"]
mod animation;
#[path = "joint_pose_received.rs"]
mod received;
#[path = "joint_pose_replay.rs"]
mod replay;
#[path = "joint_pose_solver.rs"]
mod solver;
#[path = "joint_pose_state.rs"]
mod state;
pub(crate) use animation::apply as animate;
pub(crate) use received::{before_received, received};
pub(crate) use replay::replay;
use solver::{Edits, Prepared, Transforms};
use state::{activations, finish, motor_state, state, MOTOR};
pub(crate) use state::{preserve_received, received_property, received_property_ref, received_revision, remember_received_motor};

/// Keep the cached connectivity graph aligned with script and received
/// topology edits. Position/CFrame updates deliberately do not invalidate it.
pub(crate) fn changed(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<()> {
    if matches!(
        key,
        "Parent"
            | "Anchored"
            | "Enabled"
            | "Part0"
            | "Part1"
            | "Attachment0"
            | "Attachment1"
            | "Mode"
            | "RelativeTo"
            | "IsKinematic"
    ) {
        // A GUI or effect subtree holds no part or joint (see `leaf_instance`).
        crate::rust_host::joint_graph::invalidate_unless_leaf(ctx, id);
    }
    state::changed(lua, ctx, id, key)
}

const LIMIT: usize = 4096;

// These targets share a frame batch. Only Motor6D has writable C0/C1;
// AnimationConstraint uses live sockets and only drives a kinematic link.
fn animated(ctx: &WorldRef, id: &str) -> bool {
    matches!(ctx.borrow().nodes.class_name(id), Some("Motor6D" | "AnimationConstraint"))
}
// A constraint has no writable C0/C1 to rebase, but unlike a WeldConstraint
// it does have a target that must take effect when it becomes kinematic.
fn registers_pose(edge: &crate::rust_host::joint_graph::Edge) -> bool {
    edge.active && edge.rigid && edge.class != "WeldConstraint"
}
fn drives_pose(ctx: &WorldRef, id: &str) -> bool {
    let w = ctx.borrow();
    match w.nodes.class_name(id) {
        Some("RigidConstraint") => true,
        Some("AnimationConstraint") => world::get_property_from_world(&w, id, "IsKinematic")
            .is_ok_and(|v| v == Json::Bool(true)),
        Some(class) => !crate::rust_host::joint_graph::offset_joint(class)
            && crate::rust_host::joint_graph::rigid_class(class),
        None => false,
    }
}

fn joint(ctx: &WorldRef, id: &str) -> bool {
    ctx.borrow().nodes.get(id).is_some_and(|n| {
        !crate::rust_host::joint_graph::offset_joint(&n.class_name)
            && crate::rust_host::joint_graph::rigid_class(&n.class_name)
    })
}
fn ack_edges(state: &Rc<RefCell<state::State>>, graph: &Graph, ids: &HashSet<String>) {
    let mut state = state.borrow_mut();
    for edge in ids.iter().filter_map(|id| graph.edge(id)) {
        if registers_pose(edge) {
            state.active.insert(
                edge.id.clone(),
                (edge.a.clone().unwrap(), edge.b.clone().unwrap()),
            );
        } else {
            state.active.remove(&edge.id);
        }
    }
}
/// Roblox (checked on a server): C0, C1 and Transform writes on a destroyed
/// joint succeed and read back; nothing is attached any more, so the value is
/// just kept (Blox Fruits animates joints it has already destroyed).
fn store_detached_joint(ctx: &WorldRef, id: &str, key: &str, value: Frame) -> mlua::Result<bool> {
    {
        let world = ctx.borrow();
        if world.nodes.is_live(id) || !world.nodes.contains_key(id) {
            return Ok(false);
        }
    }
    world::set_engine_property(ctx, id, key, value.json(), None)?;
    Ok(true)
}
fn offset(lua: &Lua, ctx: &WorldRef, id: &str, key: &str, target: Frame) -> mlua::Result<()> {
    if store_detached_joint(ctx, id, key, target)? {
        return Ok(());
    }
    live(ctx, id)?;
    if frame(ctx, id, key).is_ok_and(|old| old == target) {
        return Ok(());
    }
    let graph = Graph::build(ctx, Scope::Rigid)?;
    let fields = serde_json::Map::from_iter([(key.into(), target.json())]);
    let edits = Edits::from([(id.into(), fields.clone())]);
    let mut prepared = solver::prepare(ctx, &graph, &edits, Transforms::Applied, &HashSet::new())?;
    let mut affected = prepared.members.clone();
    affected.push(id.into());
    let command = if world::uses_actor_namespace(ctx) {
        Some(
            json!({"kind":"joint_offset","id":id,"key":key,"target":target.json(),
            "fingerprint":solver::fingerprint(ctx,&graph,&[id.into()],&prepared.members,true)?,"affected":affected}),
        )
    } else {
        None
    };
    prepared.writes.push(world::PoseWrite {
        id: id.into(),
        fields,
    });
    let changes = world::apply_pose_command(ctx, prepared.writes, false, command)?;
    ack_edges(&state(lua, ctx)?, &graph, &HashSet::from([id.into()]));
    world::pose_events(lua, ctx, changes)
}
fn target(lua: &Lua, ctx: &WorldRef, id: &str, target: Frame) -> mlua::Result<()> {
    if store_detached_joint(ctx, id, "Transform", target)? {
        return Ok(());
    }
    live(ctx, id)?;
    let state = state(lua, ctx)?;
    if state.borrow().pending.len() >= LIMIT && !state.borrow().pending.contains(id) {
        return Err(err("motor target batch exceeds 4096 joints"));
    }
    let prior = motor_state(ctx, id);
    let old = world::get_property(ctx, id, "Transform").unwrap_or(Json::Null);
    if prior.is_none() && Frame::decode(&old).is_ok_and(|cf| cf == target) {
        return Ok(());
    }
    let applied = prior
        .as_ref()
        .and_then(|v| v.get("applied"))
        .cloned()
        .unwrap_or(old);
    let command = if world::uses_actor_namespace(ctx) {
        let graph = Graph::build(ctx, Scope::Rigid)?;
        Some(
            json!({"kind":"joint_target","id":id,"target":target.json(),"affected":[id],
            "fingerprint":solver::fingerprint(ctx,&graph,&[id.into()],&[],false)?}),
        )
    } else {
        None
    };
    let changes = world::apply_pose_command(
        ctx,
        [world::PoseWrite {
            id: id.into(),
            fields: serde_json::Map::from_iter([("Transform".into(), target.json())]),
        }],
        false,
        command,
    )?;
    ctx.borrow_mut()
        .nodes
        .animation_data_mut(id)
        .unwrap()
        .properties
        .insert(
            MOTOR.into(),
            json!({"applied":applied,"pending":true,"source":0}),
        );
    state.borrow_mut().pending.insert(id.into());
    world::pose_events(lua, ctx, changes)
}
fn set(lua: &Lua, ctx: &WorldRef, id: &str, key: &str, value: Value) -> mlua::Result<bool> {
    // Roblox (checked) takes a NaN or infinite C0/C1/Transform without error;
    // the joint keeps its last usable offset here.
    if let Ok(cf) = cframe_arg(&value) {
        if cf.position.iter().chain(cf.rotation.iter()).any(|v| !v.is_finite() || v.abs() > f32::MAX as f64)
            && (key == "Transform" || joint(ctx, id))
        {
            return Ok(true);
        }
    }
    if key == "Transform" {
        if !animated(ctx, id) {
            return Ok(false);
        }
        target(lua, ctx, id, Frame::from_cf(&cframe_arg(&value)?)?)?;
    } else {
        if !joint(ctx, id) {
            return Ok(false);
        }
        offset(lua, ctx, id, key, Frame::from_cf(&cframe_arg(&value)?)?)?;
    }
    Ok(true)
}
fn report(ctx: &WorldRef, ids: &HashSet<String, impl std::hash::BuildHasher>, error: mlua::Error) {
    let mut ids = ids.iter().cloned().collect::<Vec<_>>();
    ids.sort();
    let mut w = ctx.borrow_mut();
    let rows = w
        .effects
        .entry("joint_pose_errors")
        .or_insert_with(|| json!([]));
    if let Some(rows) = rows.as_array_mut() {
        if rows.len() >= 128 {
            rows.remove(0);
        }
        rows.push(json!({"operation":"joint_pose_batch","joints":ids,"error":error.to_string()}));
    }
}
fn batch(
    ctx: &WorldRef,
    graph: &Rc<Graph>,
    ids: &HashSet<String, impl std::hash::BuildHasher>,
    inputs: &mut solver::Inputs,
    numeric: bool,
) -> mlua::Result<Prepared> {
    inputs.refresh(ctx);
    solver::prepare_targets(ctx, graph, ids, inputs, numeric)
}
pub(crate) fn advance_motors(
    lua: &Lua,
    ctx: &WorldRef,
    dt: f64,
    root: Option<&str>,
    filter: Option<&HashSet<String>>,
) -> mlua::Result<()> {
    if dt <= 0. || !dt.is_finite() || world::uses_actor_namespace(ctx) {
        return Ok(());
    }
    let state = state(lua, ctx)?;
    if !state.borrow().dirty && state.borrow().motors.is_empty() {
        return Ok(());
    }
    let graph = Graph::build(ctx, Scope::Rigid)?;
    // Reconnect before advancing, so enabling a paused joint takes effect
    // on this step and shares the same pose batch as all other edits.
    {
        let mut s = state.borrow_mut();
        if s.dirty {
            let activated = activations(&mut s, &graph);
            s.pending.extend(activated);
            s.topology = Graph::topology_mark(ctx);
        }
    }
    let mut updates = Vec::new();
    // Reverse the membership check: walk each selected component once,
    // instead of allocating an owned list of its parts for every motor.
    let selected = std::cell::OnceCell::new();
    state.borrow_mut().motors.retain(|id| {
        let Some(edge) = graph.edge(id).filter(|edge| edge.active) else { return false };
        let Some(part) = edge.a.as_deref() else { return false };
        if let Some(parts) = filter {
            if !parts.contains(part) && !selected.get_or_init(|| {
                graph.selected_rigid_parts(parts.iter().map(String::as_str))
            }).contains(part) {
                return true;
            }
        }
        let number = |field| world::get_property(ctx, id, field).ok()
            .and_then(|v| v.as_f64()).filter(|x| x.is_finite()).unwrap_or(0.);
        let speed = number("MaxVelocity");
        if speed <= 0. { return false; }
        let current = number("CurrentAngle");
        let target = number("DesiredAngle");
        if current == target { return false; }
        let Some(container) = crate::rust_host::joint_graph::world_root(ctx, part) else { return false };
        if !root.map_or_else(|| ctx.borrow().nodes.class_name(&container) == Some("Workspace"),
            |root| root == container) {
            return true;
        }
        let travel = speed * 60. * dt;
        let next = target.clamp(current - travel, current + travel);
        updates.push((id.clone(), next));
        next != target
    });
    updates.sort_unstable_by(|a,b| a.0.cmp(&b.0));
    for (id, next) in updates {
        world::set_engine_property(ctx, &id, "CurrentAngle", json!(next), None)?;
        state.borrow_mut().pending.insert(id.clone());
        world::emit_named_change(lua, ctx, &id, "CurrentAngle", "property:CurrentAngle")?;
    }
    Ok(())
}

pub(crate) fn flush(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    flush_batch(lua, ctx, None)
}

pub(crate) fn flush_step(
    lua: &Lua,
    ctx: &WorldRef,
    root: &str,
    filter: Option<&HashSet<String>>,
) -> mlua::Result<()> {
    if filter.is_some_and(HashSet::is_empty) {
        return Ok(());
    }
    flush_batch(lua, ctx, Some((root, filter)))
}

fn flush_batch(
    lua: &Lua,
    ctx: &WorldRef,
    step: Option<(&str, Option<&HashSet<String>>)>,
) -> mlua::Result<()> {
    let state = state(lua, ctx)?;
    {
        let s = state.borrow();
        if !s.dirty && s.pending.is_empty() && s.sockets.is_empty() {
            return Ok(());
        }
    }
    let graph = Graph::build(ctx, Scope::Rigid)?;
    let ids = {
        let mut s = state.borrow_mut();
        // No callback runs while solving. Move the pending IDs into this
        // batch; any work enqueued by notifications belongs to the next one.
        let mut ids = std::mem::take(&mut s.pending);
        // Poses alone cannot activate a joint. Use the graph cache's own
        // inputs to also catch changes made outside this VM's event stream.
        let topology = Graph::topology_mark(ctx);
        if s.dirty || s.topology != topology {
            ids.extend(activations(&mut s, &graph));
            s.topology = topology;
        }
        if !s.sockets.is_empty() {
            graph.add_socket_targets(ctx, &s.sockets, &mut ids);
            s.sockets.clear();
        }
        if let Some((root, filter)) = step {
            // Preserve deferred targets and their applied-pose markers. A
            // detached joint has no branch to move and can finish normally.
            let selected = std::cell::OnceCell::new();
            s.pending.extend(ids.extract_if(|id| {
                let Some(edge) = graph.edge(id).filter(|edge| registers_pose(edge)) else {
                    return false;
                };
                let Some(part) = edge.a.as_deref() else { return false };
                if let Some(parts) = filter {
                    if !parts.contains(part) && !selected.get_or_init(|| {
                        graph.selected_rigid_parts(parts.iter().map(String::as_str))
                    }).contains(part) {
                        return true;
                    }
                }
                crate::rust_host::joint_graph::world_root(ctx, part).as_deref() != Some(root)
            }));
        }
        ids
    };
    if ids.is_empty() {
        return Ok(());
    }
    let result = (|| {
        let numeric = ctx.borrow().numeric_poses();
        let prepared = batch(ctx, &graph, &ids, &mut state.borrow_mut().inputs, numeric)?;
        let command = if world::uses_actor_namespace(ctx) {
            let mut keys = ids.iter().cloned().collect::<Vec<_>>();
            keys.sort();
            let mut affected = prepared.members.clone();
            affected.extend(keys.iter().cloned());
            Some(
                json!({"kind":"joint_flush","joints":keys,"affected":affected,
                "fingerprint":solver::fingerprint(ctx,&graph,&keys,&[],false)?}),
            )
        } else {
            None
        };
        let changes = if numeric {
            world::apply_simulated_parts(lua, ctx, prepared.frames)?
        } else {
            world::apply_pose_command(ctx, prepared.writes, false, command)?
        };
        finish(ctx, &state, &ids, true);
        world::pose_events(lua, ctx, changes)
    })();
    if let Err(error) = result {
        finish(ctx, &state, &ids, false);
        report(ctx, &ids, error);
    }
    let mut state = state.borrow_mut();
    if state.pending.is_empty() && ids.capacity() <= LIMIT * 2 {
        let mut ids = ids;
        ids.clear();
        state.pending = ids;
    }
    Ok(())
}

#[cfg(test)]
fn pose_test_world() -> mlua::Result<(Lua, WorldRef)> {
    let lua = Lua::new();
    let snapshot = json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}}
    ]});
    let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&snapshot, None).unwrap()));
    crate::rust_host::install_bindings(&lua, &ctx)?;
    Ok((lua, ctx))
}

#[test]
fn deep_joint_container_reparent_invalidates_only_moved_joint() -> mlua::Result<()> {
    let (lua, ctx) = pose_test_world()?;
    lua.load(r#"
        container = Instance.new("Folder", workspace)
        destination = Instance.new("Folder", workspace)
        local parent = container
        for i = 1, 270 do parent = Instance.new("Folder", parent) end
        for _, target in {parent, workspace} do
            local j = Instance.new("Motor6D", target)
            j.Part0 = Instance.new("Part", workspace)
            j.Part1 = Instance.new("Part", workspace)
        end
    "#).exec()?;
    flush(&lua, &ctx)?;
    let current = state(&lua, &ctx)?;
    assert_eq!(current.borrow().active.len(), 2);
    lua.load("container.Parent = destination").exec()?;
    assert_eq!(current.borrow().active.len(), 1);
    flush(&lua, &ctx)?;
    assert_eq!(current.borrow().active.len(), 2);
    Ok(())
}

#[test]
fn animation_frames_skip_stable_activation_scans_but_still_see_topology_changes() -> mlua::Result<()> {
    let (lua, ctx) = pose_test_world()?;
    lua.load(r#"
        a, b = Instance.new("Part", workspace), Instance.new("Part", workspace)
        a.Anchored = true
        for i = 1, 64 do
            local child = Instance.new("Part", workspace)
            local w = Instance.new("Weld", child)
            w.Part0, w.Part1 = Instance.new("Part", workspace), child
        end
        j = Instance.new("Motor6D", b)
        j.Part0, j.Part1 = a, b
    "#).exec()?;
    flush(&lua, &ctx)?;
    let current = state(&lua, &ctx)?;
    let baseline = current.borrow().activation_scans;
    let move_joint = lua.load("local i = ...; j.Transform = CFrame.new(i,0,0)").into_function()?;
    for frame in 1..=32 {
        move_joint.call::<()>(frame)?;
        flush(&lua, &ctx)?;
    }
    lua.load("assert(b.Position.X == 32)").exec()?;
    assert_eq!(current.borrow().activation_scans - baseline, 0);
    lua.load("j.Enabled = false").exec()?;
    flush(&lua, &ctx)?;
    move_joint.call::<()>(44)?;
    flush(&lua, &ctx)?;
    lua.load("assert(b.Position.X == 32); j.Enabled = true").exec()?;
    flush(&lua, &ctx)?;
    lua.load("assert(b.Position.X == 44)").exec()?;
    assert_eq!(current.borrow().activation_scans - baseline, 2);
    Ok(())
}

/// The parts a Position/Orientation write on the assembly root `id` carries:
/// everything rigidly joined beyond each rigid socket connection on it.
fn carried_by_socket_constraints(ctx: &WorldRef, graph: &Graph, id: &str) -> mlua::Result<Vec<String>> {
    let mut carried = Vec::new();
    let mut seen = HashSet::from([id.to_owned()]);
    let mut queue = VecDeque::new();
    let kinematic = |edge: &crate::rust_host::joint_graph::Edge| {
        crate::rust_host::joint_graph::socket_joint(&edge.class) && edge.active && edge.rigid
    };
    if !graph.incident.get(id).into_iter().flatten().any(|index| kinematic(&graph.edges[*index]))
        || graph.root(ctx, id)?.as_deref() != Some(id)
    {
        return Ok(carried);
    }
    for index in graph.incident.get(id).into_iter().flatten() {
        let edge = &graph.edges[*index];
        if kinematic(edge) {
            if let Some(b) = [&edge.a, &edge.b].into_iter().flatten().find(|p| p.as_str() != id) {
                if seen.insert(b.clone()) {
                    queue.push_back(b.clone());
                }
            }
        }
    }
    while let Some(part) = queue.pop_front() {
        if carried.len() >= LIMIT {
            return Err(err("joint rebase exceeds 4096 parts"));
        }
        let anchored = world::get_property(ctx, &part, "Anchored").ok().and_then(|v| v.as_bool()) != Some(false);
        if !anchored {
            carried.push(part.clone());
        }
        for index in graph.incident.get(&part).into_iter().flatten() {
            let edge = &graph.edges[*index];
            if !edge.active || !edge.rigid {
                continue;
            }
            for other in edge.a.iter().chain(edge.b.iter()) {
                if seen.insert(other.clone()) {
                    queue.push_back(other.clone());
                }
            }
        }
    }
    Ok(carried)
}
/// Position/angle setters move one part and rebase its incident offsets.
pub(crate) fn rebase(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    target: &CFrameValue,
) -> mlua::Result<bool> {
    let graph = Graph::build(ctx, Scope::Rigid)?;
    let next = Frame::from_cf(target)?;
    let mut writes = Vec::new();
    if let Some(write) = solver::part_write(ctx, id, next) {
        writes.push(write);
    } else {
        return Ok(true);
    }
    let mut ids = Vec::new();
    let mut members = HashSet::from([id.to_owned()]);
    // Parts held to the assembly root by rigid socket constraints keep
    // their place relative to it, so moving the root carries them (and what is
    // joined to them) instead of rebasing (Roblox, checked on a server:
    // HumanoidRootPart.Position on an R15 rig with the avatar joint upgrade
    // moves the whole body; a Weld to the root is rebased and its part stays;
    // UpperTorso.Position, not the root, moves only the UpperTorso).
    let carried = carried_by_socket_constraints(ctx, &graph, id)?;
    if !carried.is_empty() {
        let relocate = next.move_from(frame(ctx, id, "CFrame")?)?;
        for part in &carried {
            if let Some(write) = solver::part_write(ctx, part, relocate(frame(ctx, part, "CFrame")?)?) {
                writes.push(write);
            }
            members.insert(part.clone());
        }
    }
    let mut rebase = None;
    for index in graph.incident.get(id).into_iter().flatten() {
        let edge = &graph.edges[*index];
        if let Some(error) = &edge.error {
            return Err(err(format!("joint rebase unavailable: {error}")));
        }
        if !edge.active || crate::rust_host::joint_graph::offset_joint(&edge.class) {
            continue;
        }
        // A joint between the part and a part it carries keeps its offset.
        if edge.a.iter().chain(edge.b.iter()).any(|p| carried.contains(p)) {
            continue;
        }
        let key = if edge.a.as_deref() == Some(id) {
            "C0"
        } else {
            "C1"
        };
        let change = match rebase {
            Some(change) => change,
            None => *rebase.insert(next.to_local()(frame(ctx, id, "CFrame")?)?),
        };
        let offset = change.mul(frame(ctx, &edge.id, key)?)?;
        writes.push(world::PoseWrite {
            id: edge.id.clone(),
            fields: serde_json::Map::from_iter([(key.into(), offset.json())]),
        });
        ids.push(edge.id.clone());
        members.extend(edge.a.iter().cloned());
        members.extend(edge.b.iter().cloned());
    }
    let members = members.into_iter().collect::<Vec<_>>();
    let command = if world::uses_actor_namespace(ctx) {
        let affected = writes.iter().map(|w| w.id.clone()).collect::<Vec<_>>();
        Some(
            json!({"kind":"joint_rebase","id":id,"target":next.json(),"joints":ids,"members":members,"affected":affected,
            "fingerprint":solver::fingerprint(ctx,&graph,&ids,&members,true)?}),
        )
    } else {
        None
    };
    let movement = character_transform::prepare_batch(lua, ctx, &writes)?;
    let changes = world::apply_pose_command(ctx, writes, false, command)?;
    for movement in movement { queue_intent(lua, ctx, movement)?; }
    world::pose_events(lua, ctx, changes)?;
    Ok(true)
}
pub(crate) fn install(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    // Existing received poses are authoritative. Only later registrations snap.
    state(lua, ctx)?;
    for key in ["C0", "C1", "Transform"] {
        world::register_keyed_setter(ctx, key, set);
    }
    Ok(())
}
