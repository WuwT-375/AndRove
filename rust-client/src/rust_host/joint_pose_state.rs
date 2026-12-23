//! Keep registration baselines per VM and applied motor targets on affected nodes.
use super::*;

pub(super) const MOTOR: &str = "__RoveMotorPoseState";
pub(super) const RECEIVED: &str = "__RoveJointReceivedPose";
pub(super) const SPEEDS: [(&str, &str, &str); 2] = [
    ("AssemblyLinearVelocity", "Velocity", "__RoveJointLinear"),
    ("AssemblyAngularVelocity", "RotVelocity", "__RoveJointAngular"),
];

fn speed_slot(key: &str) -> Option<&'static str> {
    match key {
        "AssemblyLinearVelocity" | "Velocity" => Some(SPEEDS[0].2),
        "AssemblyAngularVelocity" | "RotVelocity" => Some(SPEEDS[1].2),
        _ => None,
    }
}
#[derive(Default)]
pub(super) struct State {
    pub motors: HashSet<String>,
    pub active: HashMap<String, (String, String)>,
    pub pending: HashSet<String, foldhash::fast::RandomState>,
    pub sockets: HashSet<String>,
    pub topology: (u64, usize),
    pub dirty: bool,
    pub inputs: solver::Inputs,
    #[cfg(test)]
    pub activation_scans: usize,
}
struct Entry {
    world: Weak<RefCell<world::World>>,
    state: Rc<RefCell<State>>,
}
#[derive(Clone, Default)]
struct Registry(Rc<RefCell<HashMap<usize, Entry>>>);

pub(super) fn state(lua: &Lua, ctx: &WorldRef) -> mlua::Result<Rc<RefCell<State>>> {
    let registry = if let Some(r) = lua.app_data_ref::<Registry>() {
        r.clone()
    } else {
        let r = Registry::default();
        lua.set_app_data(r.clone());
        r
    };
    let token = Rc::as_ptr(ctx) as usize;
    if let Some(entry) = registry.0.borrow().get(&token) {
        if entry.world.upgrade().is_some_and(|w| Rc::ptr_eq(&w, ctx)) {
            return Ok(entry.state.clone());
        }
    }
    registry
        .0
        .borrow_mut()
        .retain(|_, v| v.world.strong_count() > 0);
    if registry.0.borrow().len() >= 32 {
        return Err(err("joint pose world limit exceeded"));
    }
    let graph = Graph::build(ctx, Scope::Rigid)?;
    let mut value = State {
        topology: Graph::topology_mark(ctx),
        ..State::default()
    };
    for e in &graph.edges {
        if matches!(e.class.as_str(), "Motor" | "Motor6D") && e.active
            && world::stored_property(ctx, &e.id, "MaxVelocity").and_then(|v| v.as_f64()).is_some_and(|n| n > 0.)
        {
            value.motors.insert(e.id.clone());
        }
        if registers_pose(e) {
            value
                .active
                .insert(e.id.clone(), (e.a.clone().unwrap(), e.b.clone().unwrap()));
        }
        if motor_state(ctx, &e.id).is_some_and(|v| v["pending"] == true) {
            value.pending.insert(e.id.clone());
        }
    }
    let value = Rc::new(RefCell::new(value));
    registry.0.borrow_mut().insert(
        token,
        Entry {
            world: Rc::downgrade(ctx),
            state: value.clone(),
        },
    );
    Ok(value)
}
pub(super) fn motor_state(ctx: &WorldRef, id: &str) -> Option<Json> {
    // Read without expanding: this runs for every joint when the joint
    // graph is first built, and untouched received joints have no state.
    world::local_data(&ctx.borrow(), id)?.properties.get(MOTOR).cloned()
}

/// One field of a joint's motor state, copying only that field.
pub(super) fn motor_field(ctx: &WorldRef, id: &str, field: &str) -> Option<Json> {
    world::local_data(&ctx.borrow(), id)?.properties.get(MOTOR)?.get(field).cloned()
}

pub(crate) fn remember_received_motor(
    node: &mut world::Node,
    fields: &serde_json::Map<String, Json>,
    sequence: u64,
    keeps_local_pose: bool,
) {
    if matches!(node.class_name.as_str(), "Motor6D" | "AnimationConstraint") && fields.contains_key("Transform") {
        let applied = node
            .properties
            .get(MOTOR)
            .and_then(|v| v.get("applied"))
            .cloned()
            .or_else(|| world::node_property(node, "Transform"))
            .unwrap_or(Json::Null);
        node.properties.insert(
            MOTOR.into(),
            json!({"applied":applied,"pending":true,"source":sequence}),
        );
    }
    // A pose-only packet must not discard the previous assembly speeds.
    // Decode only when replacing an inferred member velocity.
    if node.data.is_some() && SPEEDS.iter().any(|&(_, _, slot)| node.properties.local(slot).is_some()) {
        let motion = fields.get("ReplicationPV").filter(|_| !keeps_local_pose)
            .and_then(|pv| world::motion_row(pv.clone(), sequence).ok());
        for (key, alias, slot) in SPEEDS {
            if fields.contains_key(key) || fields.contains_key(alias)
                || motion.as_ref().is_some_and(|row| row.contains_key(key))
            {
                node.properties.remove(slot);
            }
        }
    }
    // Both packed and standalone motion records derive a CFrame from
    // a position-bearing PV. Velocity-only records leave the pose intact.
    let received_frame = !keeps_local_pose && fields.get("ReplicationPV").is_some_and(|pv|
        pv.get("position").is_some() || pv.get("$cframe").and_then(|cf| cf.get("position")).is_some());
    if fields.contains_key("CFrame") || received_frame {
        node.properties.remove(RECEIVED);
    } else if fields.contains_key("Position") || fields.contains_key("Orientation") || fields.contains_key("Rotation") {
        // A solved part may be far from its original snapshot. Preserve
        // the other component, and publish all aliases at the new revision.
        if let Some(previous) = received_property_ref(node, "CFrame") {
            let merged = merge_pose_components(previous, fields);
            if let Ok(pose) = merged {
                let values: serde_json::Map<_, _> = part_fields(&pose).into_iter()
                    .map(|(key, value)| (key.to_owned(), value)).collect();
                node.properties.insert(RECEIVED.into(), json!({"sequence":sequence,"fields":values}));
            } else {
                // Do not hide invalid received components behind the old frame.
                node.properties.remove(RECEIVED);
            }
        }
    }
}

fn merge_pose_components(previous: &Json, fields: &serde_json::Map<String, Json>) -> mlua::Result<CFrameValue> {
    use crate::rust_host::geometry;
    let mut pose = cframe_from_json(previous)?;
    if let Some(position) = fields.get("Position") {
        pose.position = geometry::motion_vector(position, "Position")?;
    }
    for key in ["Orientation", "Rotation"] {
        if let Some(value) = fields.get(key) {
            pose.rotation = geometry::part_angle_rotation(value, key)?;
            break;
        }
    }
    Ok(pose)
}

pub(crate) fn received_property(node: &world::Node, key: &str) -> Option<Json> {
    received_property_ref(node, key).cloned()
}

pub(crate) fn received_property_ref<'a>(data: &'a world::NodeData, key: &str) -> Option<&'a Json> {
    if let Some(slot) = speed_slot(key) {
        return data.properties.local(slot)?.get(1);
    }
    data.properties.get(RECEIVED)?.get("fields")?.get(key)
}
pub(crate) fn received_revision(node: &world::NodeData, key: &str) -> Option<u64> {
    if let Some(slot) = speed_slot(key) {
        return node.properties.local(slot)?.get(0)?.as_u64();
    }
    received_property_ref(node, key)?;
    node.properties.get(RECEIVED)?["sequence"].as_u64()
}
pub(crate) fn preserve_received(
    node: &world::Node,
    properties: &mut serde_json::Map<String, Json>,
) {
    if let Some(fields) = node
        .properties
        .get(RECEIVED)
        .and_then(|v| v["fields"].as_object())
    {
        for (key, value) in fields {
            if !node.local_overrides.contains_key(key) {
                properties.insert(key.clone(), value.clone());
            }
        }
    }
    properties.remove(RECEIVED);
    for (key, alias, slot) in SPEEDS {
        if let Some(speed) = properties.remove(slot).and_then(|mut row| row.get_mut(1).map(Json::take)) {
            for name in [key, alias] {
                if !node.local_overrides.contains_key(name) {
                    properties.insert(name.into(), speed.clone());
                }
            }
        }
    }
}
pub(super) fn socket_change(ctx: &WorldRef, id: &str, key: &str) -> bool {
    if !matches!(key, "CFrame" | "Transform" | "Parent" | "Position" | "Rotation"
        | "Orientation" | "Axis" | "SecondaryAxis") {
        return false;
    }
    let w = ctx.borrow();
    let socket = matches!(w.nodes.class_name(id), Some("Attachment" | "Bone"));
    if !socket && key != "Parent" {
        return false;
    }
    // Reparenting an intermediate container can change the socket's
    // offset without changing either endpoint part. The reverse index
    // filters unrelated containers when poses flush.
    w.nodes.class_count(&["AnimationConstraint", "RigidConstraint"]) != 0
        && (socket || (!world::is_a(ctx, id, "BasePart")
            && !crate::rust_host::joint_graph::leaf_instance(&w, id)))
}

pub(crate) fn changed(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<()> {
    if matches!(key, "DesiredAngle" | "MaxVelocity" | "CurrentAngle")
        && matches!(ctx.borrow().nodes.class_name(id), Some("Motor" | "Motor6D"))
    {
        let state = state(lua, ctx)?;
        let mut s = state.borrow_mut();
        if key == "CurrentAngle" {
            s.pending.insert(id.into());
        }
        s.motors.insert(id.into());
        return Ok(());
    }
    // A bone or socket can move without any change to the joint's Transform.
    // Resolve its dependents at flush time, after any same-frame rig edits.
    if matches!(key, "CFrame" | "Transform" | "Parent") && socket_change(ctx, id, key) {
        state(lua, ctx)?.borrow_mut().sockets.insert(id.into());
        if key != "Parent" {
            return Ok(());
        }
    }
    if !matches!(
        key,
        "Parent" | "Anchored" | "Enabled" | "Part0" | "Part1" | "Transform"
            | "Attachment0" | "Attachment1" | "IsKinematic"
    ) {
        return Ok(());
    }
    if matches!(key, "Attachment0" | "Attachment1" | "IsKinematic")
        && !ctx.borrow().nodes.class_name(id).is_some_and(crate::rust_host::joint_graph::socket_joint)
    {
        return Ok(());
    }
    let s = state(lua, ctx)?;
    let mut s = s.borrow_mut();
    if key == "Transform" {
        if !s.pending.contains(id) && motor_field(ctx, id, "pending") == Some(Json::Bool(true)) {
            s.pending.insert(id.into());
        }
    } else if key == "Parent" {
        if s.active.is_empty() {
            s.dirty = true;
            return Ok(());
        }
        // Joints moved with this subtree: walk up from each active joint and
        // its parts (a handful) instead of collecting every descendant,
        // which rebuilt a child index on each reparent.
        // Joints in one model share their ancestors, so each walk records its answer for
        // every instance it passed and later walks stop at the first known one.
        let world = ctx.borrow();
        // A leaf-class subtree (GUI, effects, values...) holds no joint and no part, so
        // no active joint moved with it. UI reparents are frequent, and each one walked
        // the ancestry of every active joint.
        if crate::rust_host::joint_graph::leaf_instance(&world, id) {
            drop(world);
            s.dirty = true;
            return Ok(());
        }
        // A subtree smaller than the active joints is cheaper to list (from the shared
        // child index) than walking up from every joint and part; a destroyed instance is
        // in neither list once `activations` runs, so the outcome is the same.
        let limit = s.active.len().saturating_mul(3);
        if let Some(nodes) = crate::rust_host::world::indexed_subtree(&world, id, limit)
            .filter(|nodes| nodes.len() <= limit)
        {
            let mut moved: HashSet<&str> = nodes.iter().map(String::as_str).collect();
            moved.insert(id);
            s.active.retain(|joint, (a, b)| {
                !moved.contains(joint.as_str()) && !moved.contains(a.as_str()) && !moved.contains(b.as_str())
            });
            drop(world);
            s.dirty = true;
            return Ok(());
        }
        let mut known: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
        let mut in_subtree = |node: &str| {
            if node == id {
                return true;
            }
            if let Some(&answer) = known.get(node) {
                return answer;
            }
            let mut path = Vec::new();
            let mut answer = false;
            for n in world::live_attachment_path(&world, node) {
                if n == id {
                    answer = true;
                    break;
                }
                if let Some(&seen) = known.get(n) {
                    answer = seen;
                    break;
                }
                path.push(n);
            }
            for n in path {
                known.insert(n.to_owned(), answer);
            }
            answer
        };
        s.active.retain(|joint, (a, b)| !in_subtree(joint) && !in_subtree(a) && !in_subtree(b));
        drop(world);
        s.dirty = true;
    } else if key == "Anchored" && world::is_a(ctx, id, "BasePart") {
        s.dirty = true;
    } else if crate::rust_host::joint_graph::is_joint(ctx, id) {
        s.active.remove(id);
        s.dirty = true;
    }
    Ok(())
}
pub(super) fn activations(s: &mut State, graph: &Graph) -> HashSet<String> {
    #[cfg(test)]
    {
        s.activation_scans += 1;
    }
    // A topology edit can leave all active pairs intact. Compare before
    // rebuilding the map and cloning every id.
    let mut pending = HashSet::new();
    let mut ids = std::collections::HashSet::<&str, foldhash::fast::RandomState>::with_capacity_and_hasher(
        s.active.len(),
        Default::default(),
    );
    for edge in &graph.edges {
        if registers_pose(edge) {
            let same = s.active.get(&edge.id).is_some_and(|(a, b)| {
                edge.a.as_ref() == Some(a) && edge.b.as_ref() == Some(b)
            });
            if !same {
                pending.insert(edge.id.clone());
            }
            ids.insert(&edge.id);
        }
    }
    if pending.is_empty() && ids.len() == s.active.len() {
        s.dirty = false;
        return pending;
    }
    pending.clear();
    let mut active = HashMap::new();
    for edge in &graph.edges {
        if registers_pose(edge) {
            let pair = (edge.a.clone().unwrap(), edge.b.clone().unwrap());
            if s.active.get(&edge.id) != Some(&pair) {
                if matches!(edge.class.as_str(), "Motor" | "Motor6D") {
                    s.motors.insert(edge.id.clone());
                }
                pending.insert(edge.id.clone());
            }
            active.insert(edge.id.clone(), pair);
        }
    }
    s.active = active;
    s.dirty = false;
    pending
}
pub(super) fn finish(
    ctx: &WorldRef,
    state: &Rc<RefCell<State>>,
    ids: &HashSet<String, impl std::hash::BuildHasher>,
    success: bool,
) {
    let mut w = ctx.borrow_mut();
    let mut state = state.borrow_mut();
    for id in ids {
        if !state.pending.is_empty() {
            state.pending.remove(id);
        }
        // This private marker can only exist on a local record. Clearing it
        // does not change the rig's hierarchy, references or part geometry.
        w.nodes.edit_animation_if(id, |d| d.properties.contains_key(MOTOR), |node| {
            if success {
                node.properties.discard(MOTOR);
            } else if let Some(value) = node.properties.get_mut(MOTOR) {
                value["pending"] = json!(false);
            }
        });
    }
}
