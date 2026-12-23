//! World-space loads from the last solver substep, keyed by constraint.
use super::*;

pub(super) type Readings = [(Binding, Sample)];

// Snapshot body indices at bind time, before callbacks can reparent a
// socket. Only published samples retain shared part IDs beyond the step.
pub(super) struct Binding {
    pub id: Arc<str>,
    pub first: usize,
    pub second: Option<usize>,
    pub sockets: [Option<Arc<str>>; 2],
}

// Only published readings need an owner, not every substep's scratch slot.
pub(super) struct Reading {
    pub mass: f64,
    pub gravity: f64,
    pub root: Arc<str>,
    pub first: Arc<str>,
    pub second: Option<Arc<str>>,
    pub sockets: [Option<Arc<str>>; 2],
    pub sample: Sample,
}

impl Reading {
    pub(super) fn matches(&self, ctx: &world::WorldRef, id: &str) -> bool {
        let w = ctx.borrow();
        // Switching modes can change the participating bodies without
        // changing either socket property. A load belongs to the binding
        // that produced it, not to the newly selected reference.
        let Some(class) = w.nodes.class_name(id) else { return false };
        // Kinematic animation links leave the force solver entirely.
        if class == "AnimationConstraint" && !animation::Drive::enabled(ctx, id) {
            return false;
        }
        if joint_graph::single_endpoint(&w, id, class)
            .is_ok_and(|single| single != self.second.is_none())
        {
            return false;
        }
        let bound = |key, part: &str, socket: Option<&str>| {
            read_ref(ctx, id, key).is_some_and(|att| {
                socket == Some(att.as_str())
                    && attachment_owner(&w, &att, |_| {}).as_deref() == Some(part)
                    && in_world_root(&w, part, &self.root)
            })
        };
        in_world_root(&w, id, &self.root)
            && bound("Attachment0", &self.first, self.sockets[0].as_deref())
            && self.second.as_deref().is_none_or(|part| bound("Attachment1", part, self.sockets[1].as_deref()))
    }
}

#[derive(Default)]
pub(super) struct Sample {
    pub applied: bool,
    pub fixed_reaction: bool,
    // Static endpoints can be real anchors or excluded reference bodies.
    // Only the former receive a reportable load in a filtered step.
    pub excluded: [bool; 2],
    force: [f64; 3],
    other_force: [f64; 3],
    torque: [f64; 3],
    reaction: bool,
    pub other_torque: [f64; 3],
}

impl Sample {
    // Solver passes balance fixed reactions at the socket. Shift their
    // sum to the assembly center once, matching dynamic momentum readings.
    pub fn finish_support(&mut self, ctx: &world::WorldRef, joint: &MechanicalConstraintSpec,
                          binding: &Binding, parts: &[Arc<str>], time: f64) {
        if !self.reaction || matches!(joint.kind, ConstraintKind::Line(line) if line.centered) {
            return;
        }
        for (side, ep) in [&joint.ep0, &joint.ep1].into_iter().enumerate() {
            let ConstraintEndpoint::Static { world_pos, .. } = ep else { continue };
            if self.excluded[side] { continue; }
            let (index, force, torque) = if side == 0 {
                (binding.first, self.force, &mut self.torque)
            } else {
                let Some(index) = binding.second else { continue };
                (index, self.other_force, &mut self.other_torque)
            };
            if force == [0.; 3] { continue; }
            let part = &parts[index];
            let Some(mut offset) = geometry::center_from_pivot(ctx, part, *world_pos) else { continue };
            if time > 0. && ctx.borrow().nodes.class_name(part) != Some("Terrain") {
                let linear = read_vec3_prop(ctx, part, "AssemblyLinearVelocity").unwrap_or_default();
                offset = add3(offset, scale3(linear, time));
            }
            *torque = add3(*torque, cross3(force, offset));
        }
    }

    pub fn record(&mut self, force: [f64; 3], torque: [f64; 3], reaction: bool) {
        self.applied = true;
        self.force = force;
        self.other_force = scale3(force, -1.);
        self.torque = torque;
        self.reaction = reaction || self.fixed_reaction;
        self.other_torque = scale3(torque, -1.);
    }
}

// Observe one solver operation, not the whole frame: contacts, gravity and
// other joints may all change the same bodies between passes.
pub(super) fn solve<T>(
    sample: Option<&mut Sample>,
    joint: &MechanicalConstraintSpec,
    bodies: &mut [SimulatedAssembly],
    h: f64,
    operation: impl FnOnce(&mut [SimulatedAssembly]) -> T,
) -> T {
    let Some(sample) = sample else {
        return operation(bodies);
    };
    let endpoints = [&joint.ep0, &joint.ep1];
    let before = endpoints.map(|ep| {
        ep.body().map(|i| {
            let b = &bodies[i];
            (i, b.lin_vel, b.ang_vel)
        })
    });
    let result = operation(bodies);
    let mut forces = [[0.; 3]; 2];
    let mut torques = [[0.; 3]; 2];
    for (n, old) in before.into_iter().enumerate() {
        if let Some((i, v, w)) = old {
            let b = &bodies[i];
            forces[n] = scale3(sub3(b.lin_vel, v), b.mass / h);
            torques[n] = scale3(b.momentum(sub3(b.ang_vel, w)), 1. / h);
        }
    }
    let reaction = joint.reacts();
    if reaction {
        // A fixed endpoint receives no velocity update. Balance the dynamic
        // body's wrench about the fixed attachment, including its lever arm.
        for n in 0..2 {
            if let ConstraintEndpoint::Static { world_pos, .. } = endpoints[n] {
                if let Some((i, _, _)) = before[1 - n] {
                    forces[n] = scale3(forces[1 - n], -1.);
                    torques[n] = sub3(
                        cross3(sub3(bodies[i].center(), *world_pos), forces[n]),
                        torques[1 - n],
                    );
                }
            }
        }
    }
    sample.applied = true;
    sample.reaction = reaction;
    sample.force = add3(sample.force, forces[0]);
    sample.other_force = add3(sample.other_force, forces[1]);
    sample.torque = add3(sample.torque, torques[0]);
    sample.other_torque = add3(sample.other_torque, torques[1]);
    result
}

// A rigid connection can be removed again before either a read or a step.
// Check the joined topology while it still exists, before change callbacks.
pub(crate) fn rigid_joined(lua: &Lua, ctx: &world::WorldRef) {
    let Some(state) = lua.app_data_ref::<LocalPhysicsRef>() else { return };
    let Ok(mut st) = state.0.try_borrow_mut() else { return };
    if st.may_have_pair_loads && st.world_uid == ctx.borrow().uid {
        retire_internal(ctx, &mut st);
    }
}

pub(crate) fn container_joined(lua: &Lua, ctx: &world::WorldRef, id: &str) {
    let Some(state) = lua.app_data_ref::<LocalPhysicsRef>() else { return };
    let Ok(mut st) = state.0.try_borrow_mut() else { return };
    {
        let w = ctx.borrow();
        if !st.may_have_pair_loads || st.loads.is_empty() || st.world_uid != w.uid || !w.has_live_children(id)
            || w.nodes.static_class_count(joint_graph::RIGID_CLASSES) == 0
            || joint_graph::leaf_instance(&w, id)
        {
            return;
        }
    }
    // Capturing parent motion may have cached the detached graph. Refresh
    // before ancestry callbacks can remove the entire subtree again.
    joint_graph::invalidate_id(ctx, id);
    retire_internal(ctx, &mut st);
}

// Welding endpoints can invalidate a sample without changing either
// attachment or its parent. Remove it permanently, even on a filtered
// step: breaking the weld later cannot restore the old reaction.
pub(super) fn retire_internal(ctx: &world::WorldRef, state: &mut LocalPhysicsState) {
    if state.loads.is_empty() {
        state.load_topology = None;
        state.may_have_pair_loads = false;
        return;
    }
    if !state.may_have_pair_loads { return; }
    let topology = joint_graph::Graph::topology_mark(ctx);
    if state.load_topology == Some(topology) { return; }
    #[cfg(test)]
    { state.load_topology_scans += 1; }
    let pins = WakePins::default();
    let mut retained_pair = false;
    state.loads.retain(|id, reading| {
        let Some(other) = reading.second.as_deref() else { return true };
        // These drives only use the other attachment as a coordinate frame.
        if matches!(ctx.borrow().nodes.class_name(id),Some("VectorForce" | "Torque")) {
            return true;
        }
        let keep = !pins.same_body(ctx,&reading.first,other);
        retained_pair |= keep;
        keep
    });
    state.may_have_pair_loads = retained_pair;
    trim_samples(&mut state.loads);
    state.load_topology = Some(topology);
}

// Walk back through edits on the current ancestry. A moved folder can
// switch the owning part or simulation without changing the socket ID.
fn kept_ancestor(
    w: &world::World,
    edits: &HashMap<&str, Vec<(usize, Option<&str>)>>,
    start: &str,
    owner: &str,
    boundary: fn(&str) -> bool,
) -> bool {
    let mut before = usize::MAX;
    loop {
        let mut current = std::borrow::Cow::Borrowed(start);
        let mut latest = None;
        let mut found = false;
        for _ in 0..w.nodes.len().min(100_000) {
            if current == owner {
                found = true;
                break;
            }
            let Some(class) = w.nodes.live_class_name(&current) else { return false };
            if boundary(class) { return false; }
            let parent = if let Some(history) = edits.get(current.as_ref()) {
                let split = history.partition_point(|(index, _)| *index < before);
                if split > 0 {
                    latest = latest.max(Some(history[split - 1].0));
                }
                history.get(split).map(|(_, old)| *old)
            } else { None };
            current = match parent {
                Some(Some(id)) => std::borrow::Cow::Borrowed(id),
                Some(None) => return false,
                None => match w.nodes.live_parent_str(&current) {
                    Some(id) => id,
                    _ => return false,
                },
            };
        }
        if !found { return false; }
        let Some(index) = latest else { return true };
        before = index;
    }
}

// Replay binding edits only after commit. Comparing the final graph alone
// misses a detach/rebind or disable/enable pair in the same receipt.
pub(in crate::rust_host) fn received_bindings(lua: &Lua, ctx: &world::WorldRef, actions: &[Json], previous: u64,
    hierarchy: &crate::rust_host::hierarchy_events::Receipt) {
    use super::super::character_touch;
    let w = ctx.borrow();
    character_touch::received_movers(lua, w.uid, actions, previous, hierarchy);
    let state = lua.app_data_ref::<LocalPhysicsRef>();
    let mut local = state.as_ref().and_then(|state| state.0.try_borrow_mut().ok())
        .filter(|st| st.world_uid == w.uid &&
            !(st.loads.is_empty() && st.positions.is_empty() && st.active_touches.is_empty()
                && st.pending_departures.is_empty() && st.manual_samples.is_empty()));
    let character = character_touch::has_contacts(lua, w.uid);
    if local.is_none() && !character { return; }
    // The committed hierarchy may already contain replacements with the
    // same IDs and parents. Samples belong to the destroyed instances.
    let removed: HashSet<_> = hierarchy.destroyed_ids().collect();
    if !removed.is_empty() {
        if character {
            character_touch::forget_destroyed(lua, w.uid, |id| removed.contains(id));
        }
        if let Some(st) = local.as_deref_mut() {
            // Never send a departure for an old contact to a new instance.
            st.pending_departures.retain(|(a,b)| !removed.contains(a.as_str()) && !removed.contains(b.as_str()));
            st.active_touches.retain(|root, sample| {
                if removed.contains(root.as_str()) { return false; }
                sample.pairs.retain(|(a,b)| !removed.contains(a.as_ref()) && !removed.contains(b.as_ref()));
                sample.boundary_hits.retain(|pair| sample.pairs.contains(pair));
                sample.controller_contacts.retain(|c| !removed.contains(c.root.as_ref()) && !removed.contains(c.surface.as_ref()));
                !sample.pairs.is_empty()
            });
            st.manual_samples.retain(|id, r| !removed.contains(id.as_str())
                && !removed.contains(r.scene.as_str()) && !removed.contains(r.support.as_str()));
            trim_samples(&mut st.manual_samples);
            let gone = |id: &Arc<str>| removed.contains(id.as_ref());
            st.loads.retain(|id, r| {
                !gone(id) && !gone(&r.root) && !gone(&r.first)
                    && !r.second.as_ref().is_some_and(gone)
                    && !r.sockets.iter().flatten().any(gone)
            });
            st.positions.retain(|id, r| !removed.contains(id.as_str()) && !gone(&r.root) && !gone(&r.part));
            trim_samples(&mut st.positions);
            trim_samples(&mut st.loads);
        }
    }
    {
        let mut edits = HashMap::<_, Vec<_>>::new();
        for (index, id, old) in hierarchy.parent_edits() {
            if matches!(actions[index]["kind"].as_str(), Some("set" | "set_property")) {
                edits.entry(id).or_default().push((index, old));
            }
        }
        if !edits.is_empty() {
            for history in edits.values_mut() {
                history.sort_unstable_by_key(|entry| entry.0);
            }
            let stayed_in_world = |id: &str, root: &str| {
                kept_ancestor(&w, &edits, id, root, |class| matches!(class, "Workspace" | "WorldModel"))
            };
            // Retire contacts before hierarchy callbacks can query them.
            // Queue TouchEnded for the same phase as a local reparent.
            if character || local.as_ref().is_some_and(|st| !st.active_touches.is_empty()) {
                // If no edited node has children in the final tree, an
                // unchanged endpoint cannot have an edited ancestor.
                let containers = edits.keys().any(|id| w.has_live_children(id));
                if containers || edits.keys().any(|id| w.nodes.class_name(id)
                    .is_some_and(|class| world::class_is_a_pub(class, "BasePart")))
                {
                    let member = |part: &str, root: &str| {
                        (!containers && !edits.contains_key(part)) || stayed_in_world(part, root)
                    };
                    if character {
                        if let Some(root) = w.services.get("Workspace") {
                            character_touch::retain_contacts(lua, w.uid, |part| member(part, root));
                        }
                    }
                    if let Some(LocalPhysicsState { active_touches, pending_departures, .. }) = local.as_deref_mut() {
                        active_touches.retain(|root, sample| {
                            retain_contacts(lua, &w, sample, pending_departures, |part| member(part, root))
                        });
                    }
                }
            }
            let Some(st) = local.as_deref_mut() else { return };
            st.loads.retain(|id, reading| {
                stayed_in_world(id, &reading.root) &&
                    reading.sockets.iter().zip([Some(&reading.first), reading.second.as_ref()])
                        .all(|(socket, part)| part.is_none_or(|part| {
                            stayed_in_world(part, &reading.root) && socket.as_ref().is_none_or(|socket|
                                kept_ancestor(&w, &edits, socket, part, joint_graph::attachment_boundary))
                        }))
            });
            st.positions.retain(|id, record| {
                if edits.contains_key(id.as_str()) || !stayed_in_world(&record.part, &record.root) {
                    return record.retain_displaced();
                }
                true
            });
            trim_samples(&mut st.positions);
        }
    }
    let Some(mut st) = local else { return };
    for row in actions {
        if st.loads.is_empty() && st.positions.is_empty() { break; }
        let Some(id) = row["id"].as_str() else { continue };
        let LocalPhysicsState { loads, positions, .. } = &mut *st;
        let reading = loads.get_mut(id);
        let position = positions.get_mut(id);
        if reading.is_none() && position.is_none() { continue; }
        if row["sequence"].as_u64().unwrap_or(0) <= previous
            || !matches!(row["kind"].as_str(), Some("set" | "set_property")) { continue; }
        let single = row["property"].as_str().or_else(|| row["key"].as_str());
        let field = |key: &str| {
            if single == Some(key) { row.get("value") } else { row["fields"].get(key) }
        };
        // A goal can move away and back between samples. Match the getter's
        // public-name precedence on ties, including projected world updates.
        if let Some(record) = position {
            if let Some(value) = field("Position").or_else(|| field("position")) {
                if record.goal.is_some() && parse_vec3_any(Some(value)) != record.goal {
                    record.goal = None;
                }
            }
        }
        let Some(reading) = reading else { continue };
        let displaced = |side: usize, key| reading.sockets[side].as_deref().is_some_and(|socket| {
            field(key).is_some_and(|v| v.as_str().or_else(|| v["$ref"].as_str()) != Some(socket))
        });
        let class = w.nodes.class_name(id).unwrap_or_default();
        let number = |v: &Json| v.as_i64().or_else(|| v["$enum"]["value"].as_i64());
        let switched = match class {
            "AnimationConstraint" => field("IsKinematic") == Some(&Json::Bool(true)),
            "LinearVelocity" | "AngularVelocity" | "VectorForce" | "Torque" =>
                field("RelativeTo").and_then(number).is_some_and(|v| (v == 1) != reading.second.is_some()),
            "AlignPosition" | "AlignOrientation" =>
                field("Mode").and_then(number).is_some_and(|v| (v != 0) != reading.second.is_some()),
            _ => false,
        };
        if field("Enabled") == Some(&Json::Bool(false)) || switched
            || displaced(0, "Attachment0") || displaced(1, "Attachment1")
        {
            st.loads.remove(id);
        } else if match class {
            "LinearVelocity" | "AlignPosition" | "LineForce" => field("ReactionForceEnabled"),
            "AngularVelocity" | "AlignOrientation" => field("ReactionTorqueEnabled"),
            _ => None,
        } == Some(&Json::Bool(false)) {
            reading.sample.reaction = false;
        }
    }
    trim_samples(&mut st.loads);
}

// Invalidate on the write, not just when queried: a script can restore
// the original binding before the next read or solver step.
pub(crate) fn binding_changed(lua: &Lua, ctx: &world::WorldRef, id: &str, key: &str) {
    let Some(state) = lua.app_data_ref::<LocalPhysicsRef>() else { return };
    let Ok(mut st) = state.0.try_borrow_mut() else { return };
    if st.world_uid != ctx.borrow().uid { return; }
    let Some(reading) = st.loads.get_mut(id) else { return };
    match key {
        "ReactionForceEnabled" | "ReactionTorqueEnabled" => {
            if ctx.borrow().nodes.class_name(id).is_some_and(|c| !receives_reaction(ctx, id, c)) {
                reading.sample.reaction = false;
            }
        }
        "Enabled" if read_bool(ctx, id, "Enabled") == Some(false) => {
            st.loads.remove(id);
        }
        _ if !reading.matches(ctx, id) => {
            st.loads.remove(id);
        }
        _ => {}
    }
    trim_samples(&mut st.loads);
}

fn read(
    lua: &Lua,
    ctx: &world::WorldRef,
    id: &str,
    args: MultiValue,
    torque: bool,
) -> mlua::Result<MultiValue> {
    let second = match args.front() {
        Some(Value::Integer(0) | Value::Number(0.)) => false,
        Some(Value::Integer(1) | Value::Number(1.)) => true,
        _ => return Err(err("constraint bodyId must be 0 or 1")),
    };
    if !matches!(
        ctx.borrow().nodes.class_name(id),
        Some(
            "VectorForce"
                | "Torque"
                | "AlignPosition"
                | "AlignOrientation"
                | "LinearVelocity"
                | "AngularVelocity"
        )
    ) && !ctx
        .borrow()
        .nodes
        .class_name(id)
        .is_some_and(|c| MECHANICAL_CONSTRAINT_CLASSES.contains(&c))
    {
        return Err(err("constraint does not expose solver loads"));
    }
    let state = ensure_state(lua);
    let mut st = state.borrow_mut();
    if st.world_uid == ctx.borrow().uid {
        retire_internal(ctx,&mut st);
    }
    let value = st
        .loads
        .get(id)
        .filter(|reading| reading.matches(ctx, id))
        .map(|reading| &reading.sample)
        .filter(|s| {
            st.world_uid == ctx.borrow().uid
                && !s.excluded[usize::from(second)]
                && (!second || (s.reaction && ctx.borrow().nodes.class_name(id)
                    .is_some_and(|class| receives_reaction(ctx, id, class))))
                && read_bool(ctx, id, "Enabled") != Some(false)
        })
        .map_or([0.; 3], |s| match (torque, second) {
            (true, true) => s.other_torque,
            (true, false) => s.torque,
            (false, true) => s.other_force,
            (false, false) => s.force,
        });
    let [x, y, z] = value.map(|v| v as f32);
    Ok(MultiValue::from_vec(vec![Value::Vector(
        mlua::Vector::new(x, y, z),
    )]))
}

pub(super) fn install(ctx: &world::WorldRef) {
    world::register_method(ctx, "Constraint", "GetDebugAppliedForce", |l, c, i, a| {
        read(l, c, i, a, false)
    });
    world::register_method(ctx, "Constraint", "GetDebugAppliedTorque", |l, c, i, a| {
        read(l, c, i, a, true)
    });
}
