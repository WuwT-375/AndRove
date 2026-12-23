//! World-space point velocity and BasePart impulse methods.
use super::*;

pub(in crate::rust_host) fn motion_vector(value: &Json, label: &str) -> mlua::Result<[f64; 3]> {
    let raw = value
        .get("$vector3")
        .and_then(Json::as_array)
        .filter(|v| v.len() == 3)
        .ok_or_else(|| err(format!("{label} is unavailable")))?;
    let mut out = [0.; 3];
    for (index, component) in raw.iter().enumerate() {
        out[index] = component
            .as_f64()
            .filter(|v| v.is_finite() && v.abs() <= f32::MAX as f64)
            .ok_or_else(|| err(format!("{label} must be a finite Vector3")))?;
    }
    Ok(out)
}

fn finite_vector_arg(value: Option<&Value>, label: &str) -> mlua::Result<[f64; 3]> {
    let Some(Value::Vector(v)) = value else {
        return Err(err(format!("{label} requires a finite Vector3")));
    };
    let out = [v.x() as f64, v.y() as f64, v.z() as f64];
    if out.iter().any(|c| !c.is_finite()) {
        return Err(err(format!("{label} requires a finite Vector3")));
    }
    Ok(out)
}

fn resolve_impulse_assembly(
    ctx: &WorldRef,
    id: &str,
    label: &str,
) -> mlua::Result<(String, Vec<String>, bool)> {
    if !ctx.borrow().nodes.is_live(id) || !world::is_a(ctx, id, "BasePart") {
        return Err(err(format!("{label} requires a live BasePart")));
    }
    let mut members = mass_assembly_members(ctx, id).unwrap_or_default();
    for part in members.iter().map(String::as_str).chain(std::iter::once(id)) {
        if world::get_property(ctx, part, "Anchored")
            .ok()
            .and_then(|v| v.as_bool())
            == Some(true)
        {
            return Ok((id.to_owned(), members, true));
        }
    }
    let root = mass_assembly_root(ctx, &members, id).unwrap_or_else(|_| id.to_owned());
    // connected(id) omits the caller, but inertia adds the root separately.
    if let Some(slot) = members.iter_mut().find(|part| **part == root) {
        *slot = id.to_owned();
    }
    Ok((root, members, false))
}

fn impulse_mass(ctx: &WorldRef, part: &str) -> f64 {
    part_mass_properties::read(ctx, part)
        .ok()
        .or_else(|| world::get_property(ctx, part, "Mass").ok()
            .and_then(|v| v.as_f64()).filter(|m| m.is_finite() && *m > 0.))
        .unwrap_or_else(|| {
            let s = part_mass_properties::size(ctx, part).unwrap_or([4., 1., 2.]);
            (s[0] * s[1] * s[2] * 0.7).max(1e-4)
        })
}

fn impulse_contributors<'a>(
    ctx: &'a WorldRef, source: &'a str, members: &'a [String],
) -> impl Iterator<Item = &'a str> {
    members.iter().map(String::as_str).filter(move |part| {
        world::get_property(ctx, part, "Massless").ok().and_then(|v| v.as_bool()) != Some(true)
    }).chain(std::iter::once(source))
}

fn effective_assembly_mass(ctx: &WorldRef, source: &str, members: &[String]) -> Option<f64> {
    if let Ok(val) = mass_value_for_members(ctx, source, "AssemblyMass", members) {
        if val.get("$number").and_then(Json::as_str) == Some("inf") {
            return None;
        }
        if let Some(m) = val.as_f64().filter(|m| m.is_finite() && *m > 0.) {
            return Some(m);
        }
    }
    // A partial snapshot can lack material or shape for just one member.
    // Use the same per-part fallback as inertia, not just the root's mass.
    let total: f64 = impulse_contributors(ctx, source, members)
        .map(|part| impulse_mass(ctx, part)).sum();
    (total.is_finite() && total > 0.).then_some(total)
}

fn impulse_inertia(
    ctx: &WorldRef,
    source: &str,
    members: &[String],
) -> mlua::Result<Option<assembly_inertia::Inertia>> {
    let mut combined = assembly_inertia::Accumulator::default();
    for part in impulse_contributors(ctx, source, members) {
        let mass = impulse_mass(ctx, part);
        if mass <= 0.0 {
            continue;
        }
        let s = part_mass_properties::size(ctx, part)
            .ok()
            .filter(|s| s.iter().all(|v| v.is_finite() && *v > 0.0))
            .unwrap_or([4.0, 1.0, 2.0]);
        let shape = part_mass_properties::shape(ctx, part).unwrap_or(1);
        let (pos, rot) = mass_frame(ctx, part, true)
            .ok()
            .map(|f| (f.position, f.rotation))
            .unwrap_or_else(|| {
                let position = world::get_property(ctx, part, "Position")
                    .and_then(|v| motion_vector(&v, "Position"))
                    .unwrap_or([0.; 3]);
                (position, [1., 0., 0., 0., 1., 0., 0., 0., 1.])
            });
        combined.add((ctx, part), mass, s, shape, pos, rot)?;
    }
    Ok(combined.finish().ok())
}

/// A received part's assembly motion. The server sends motion through physics
/// replication, so a part it never sent any for is at rest (or, welded, moves
/// with its assembly's root), as a script read of the property reports.
fn received_motion(ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<serde_json::Value> {
    match world::get_property(ctx, id, key) {
        Ok(value) => Ok(value),
        Err(error) if error.to_string().contains("unavailable in snapshot") => Ok(
            super::missing_member_speed(ctx, id, key)
                .unwrap_or_else(|| serde_json::json!({"$vector3":[0, 0, 0]})),
        ),
        Err(error) => Err(error),
    }
}

pub(crate) fn current_motion_or_zero(ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<[f64; 3]> {
    match world::get_property(ctx, id, key) {
        Ok(val) => motion_vector(&val, key),
        Err(_) => Ok([0.0; 3]),
    }
}

fn apply_impulse(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    linear_impulse(lua, ctx, id, args, false)
}

fn apply_specific_impulse(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    if !world::is_a(ctx, id, "SkateboardPlatform") {
        return Err(err("ApplySpecificImpulse requires a SkateboardPlatform"));
    }
    linear_impulse(lua, ctx, id, args, true)
}

fn linear_impulse(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue, specific: bool) -> mlua::Result<MultiValue> {
    let method = if specific { "ApplySpecificImpulse" } else { "ApplyImpulse" };
    if args.len() != 1 {
        return Err(err(format!("{method} expects one Vector3")));
    }
    let impulse = finite_vector_arg(args.front(), method)?;
    let (source, members, anchored) = resolve_impulse_assembly(ctx, id, method)?;
    if anchored {
        return Ok(MultiValue::new());
    }
    // Specific impulse is already a world-space velocity increment.
    let mass = if specific {
        1.0
    } else if let Some(mass) = effective_assembly_mass(ctx, &source, &members) {
        mass
    } else {
        return Ok(MultiValue::new());
    };
    let current = current_motion_or_zero(ctx, &source, "AssemblyLinearVelocity")?;
    let next = [
        current[0] + impulse[0] / mass,
        current[1] + impulse[1] / mass,
        current[2] + impulse[2] / mass,
    ];
    if next.iter().any(|v| !v.is_finite() || v.abs() > 1.0e6) {
        return Err(err(format!("{method} resulting velocity exceeds supported range")));
    }
    crate::rust_host::movement::set_linear_velocity_vec(lua, ctx, &source, next)?;
    Ok(MultiValue::new())
}

fn apply_angular_impulse(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    if args.len() != 1 {
        return Err(err("ApplyAngularImpulse expects one Vector3"));
    }
    let impulse = finite_vector_arg(args.front(), "ApplyAngularImpulse")?;
    let (source, members, anchored) = resolve_impulse_assembly(ctx, id, "ApplyAngularImpulse")?;
    if anchored {
        return Ok(MultiValue::new());
    }
    let current = current_motion_or_zero(ctx, &source, "AssemblyAngularVelocity")?;
    let Some(inertia) = impulse_inertia(ctx, &source, &members)? else {
        return Ok(MultiValue::new());
    };
    let delta = assembly_inertia::solve(inertia.tensor, impulse)?;
    let next = [
        current[0] + delta[0],
        current[1] + delta[1],
        current[2] + delta[2],
    ];
    if next.iter().any(|v| !v.is_finite() || v.abs() > f32::MAX as f64) {
        return Err(err(
            "ApplyAngularImpulse resulting angular velocity exceeds finite Vector3 range",
        ));
    }
    world::set_assembly_velocity(
        lua,
        ctx,
        &source,
        "AssemblyAngularVelocity",
        json!({"$vector3": next}),
    )?;
    Ok(MultiValue::new())
}

fn apply_impulse_at_position(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    if args.len() != 2 {
        return Err(err("ApplyImpulseAtPosition expects impulse and position Vector3s"));
    }
    let impulse = finite_vector_arg(args.get(0), "ApplyImpulseAtPosition")?;
    let position = finite_vector_arg(args.get(1), "ApplyImpulseAtPosition")?;
    impulse_at(lua,ctx,id,impulse,position)
}

pub(super) fn impulse_at(lua:&Lua,ctx:&WorldRef,id:&str,impulse:[f64;3],position:[f64;3]) -> mlua::Result<MultiValue> {
    let (source, members, anchored) = resolve_impulse_assembly(ctx, id, "ApplyImpulseAtPosition")?;
    if anchored {
        return Ok(MultiValue::new());
    }
    let Some(mass) = effective_assembly_mass(ctx, &source, &members) else {
        return Ok(MultiValue::new());
    };
    let current_lin = current_motion_or_zero(ctx, &source, "AssemblyLinearVelocity")?;
    let current_ang = current_motion_or_zero(ctx, &source, "AssemblyAngularVelocity")?;
    let inertia = impulse_inertia(ctx, &source, &members)?;
    let r = assembly_lever_arm(ctx, &source, &members, position)
        .unwrap_or_else(|_| inertia.as_ref().map_or([0.;3], |body| sub3(position,body.center)));
    let torque_impulse = [
        r[1] * impulse[2] - r[2] * impulse[1],
        r[2] * impulse[0] - r[0] * impulse[2],
        r[0] * impulse[1] - r[1] * impulse[0],
    ];
    let delta_ang = match inertia {
        Some(body) => assembly_inertia::solve(body.tensor, torque_impulse)?,
        None => [0.; 3],
    };
    let next_lin = [
        current_lin[0] + impulse[0] / mass,
        current_lin[1] + impulse[1] / mass,
        current_lin[2] + impulse[2] / mass,
    ];
    let next_ang = [
        current_ang[0] + delta_ang[0],
        current_ang[1] + delta_ang[1],
        current_ang[2] + delta_ang[2],
    ];
    if next_lin.iter().any(|v| !v.is_finite() || v.abs() > 1.0e6)
        || next_ang
            .iter()
            .any(|v| !v.is_finite() || v.abs() > f32::MAX as f64)
    {
        return Err(err(
            "ApplyImpulseAtPosition resulting velocity exceeds supported range",
        ));
    }
    crate::rust_host::movement::set_linear_velocity_vec(lua, ctx, &source, next_lin)?;
    world::set_assembly_velocity(
        lua,
        ctx,
        &source,
        "AssemblyAngularVelocity",
        json!({"$vector3": next_ang}),
    )?;
    Ok(MultiValue::new())
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn point_velocity(linear: [f64; 3], angular: [f64; 3], r: [f64; 3]) -> [f64; 3] {
    add3(linear, cross3(angular, r))
}

use assembly_inertia::MotionCenter;

fn motion_center(ctx: &WorldRef, id: &str) -> Option<MotionCenter> {
    let origin = mass_frame(ctx, id, false).map(|f| f.position).unwrap_or_default();
    let offset = center_from_pivot(ctx, id, origin)?;
    Some(MotionCenter { origin, offset })
}

struct IncomingBody {
    massless_root: Option<String>,
    mass: f64,
    center: MotionCenter,
    linear: [f64; 3],
    spin: [f64; 3],
}

pub(crate) struct JoinMotion(Option<[IncomingBody; 2]>);

// A pinned body takes its motion from the anchor, never from the incoming
// body's momentum. Only copy into components controlled entirely by this host.
fn pinned_motion(ctx: &WorldRef, root: String, members: &[String]) -> Option<(String, [f64; 3], [f64; 3])> {
    if !part_mass_properties::anchored(ctx, &root).ok()?
        || ctx.borrow().nodes.server_owned(&root) != Some(false)
        || members.iter().any(|p| ctx.borrow().nodes.server_owned(p) != Some(false))
    {
        return None;
    }
    let linear = current_motion_or_zero(ctx, &root, "AssemblyLinearVelocity").ok()?;
    let angular = current_motion_or_zero(ctx, &root, "AssemblyAngularVelocity").ok()?;
    Some((root, linear, angular))
}

impl JoinMotion {
    pub(crate) fn capture(
        ctx: &WorldRef,
        joint: &str,
        key: &str,
        value: &Json,
        split: Option<&SplitMotion>,
    ) -> Option<Self> {
        use crate::rust_host::joint_graph;
        if value.is_null() || value == &Json::Bool(false) {
            return None;
        }
        let [a, b] = joint_graph::pending_endpoints(&ctx.borrow(), joint, key, value)?;
        if a == b
            || [&a, &b]
                .iter()
                .any(|id| ctx.borrow().nodes.server_owned(id) != Some(false))
        {
            return None;
        }
        // No inertia work when creating stationary models.
        if !moving(ctx,&a) && !moving(ctx,&b) {
            return None;
        }
        let graph = joint_graph::Graph::build(ctx, joint_graph::Scope::Rigid).ok()?;
        let rewire = graph.edge(joint).is_some_and(|e| e.active && e.rigid);
        if rewire && !matches!(key, "Part0" | "Part1" | "Attachment0" | "Attachment1") {
            return None;
        }
        let component = |id: &str, other: &str| {
            let members = if rewire {
                graph.without_joint(id, joint).ok()?
            } else {
                graph.connected(id, true).ok()?
            };
            if members
                .iter()
                .any(|p| p == other || ctx.borrow().nodes.server_owned(p) != Some(false))
            {
                return None;
            }
            let root = mass_assembly_root(ctx, &members, id).ok()?;
            Some((members, root))
        };
        let left = component(&a, &b)?;
        let right = component(&b, &a)?;
        if part_mass_properties::anchored(ctx, &left.1).ok()?
            || part_mass_properties::anchored(ctx, &right.1).ok()?
        {
            return Some(Self(None));
        }
        let body = |id: &str, (members, root): (Vec<String>, String)| {
            let (mass, inertia) = assembly_inertia::component(ctx, id, &members, &root).ok()?;
            // A direct endpoint swap has no intermediate property write.
            // Sample the old velocity field at the fragment's own center.
            let (linear, angular) = if let Some(old) = split.filter(|old| old.parts.contains(id)) {
                (
                    point_velocity(old.linear, old.angular, inertia.center.delta(old.center)),
                    old.angular,
                )
            } else {
                (
                    current_motion_or_zero(ctx, &root, "AssemblyLinearVelocity").ok()?,
                    current_motion_or_zero(ctx, &root, "AssemblyAngularVelocity").ok()?,
                )
            };
            let massless_root = world::get_property(ctx, &root, "Massless")
                .ok()?
                .as_bool()?
                .then_some(root);
            Some(IncomingBody {
                massless_root,
                mass,
                center: inertia.center,
                linear,
                spin: assembly_inertia::multiply(inertia.tensor, angular),
            })
        };
        Some(Self(Some([body(&a, left)?, body(&b, right)?])))
    }

    fn resolve(self, ctx: &WorldRef, joint: &str) -> Option<(String, [f64; 3], [f64; 3])> {
        use crate::rust_host::joint_graph::{Graph, Scope};
        let graph = Graph::build(ctx, Scope::Rigid).ok()?;
        let edge = graph.edge(joint)?;
        if !edge.active || !edge.rigid {
            return None;
        }
        let id = edge.a.as_deref()?;
        let members = graph.connected(id, true).ok()?;
        let root = mass_assembly_root(ctx, &members, id).ok()?;
        match self.0 {
            Some(bodies) => Self::combine(ctx, id, &members, root, bodies),
            None => pinned_motion(ctx, root, &members),
        }
    }

    fn combine(
        ctx: &WorldRef,
        id: &str,
        members: &[String],
        root: String,
        bodies: impl IntoIterator<Item = IncomingBody>,
    ) -> Option<(String, [f64; 3], [f64; 3])> {
        let (mass, combined) = assembly_inertia::component(ctx, id, members, &root).ok()?;
        let mut p = [0.; 3];
        let mut l = [0.; 3];
        for body in bodies {
            // A massless root contributes inertia only while it remains root.
            if body.massless_root.as_ref().is_some_and(|id| id != &root) {
                continue;
            }
            let momentum = scale3(body.linear, body.mass);
            p = add3(p, momentum);
            // Intrinsic spin plus orbital angular momentum about the new center.
            let r = body.center.delta(combined.center);
            l = add3(l, add3(body.spin, cross3(r, momentum)));
        }
        let linear = scale3(p, 1. / mass);
        let angular = assembly_inertia::solve(combined.tensor, l).ok()?;
        if linear
            .iter()
            .chain(&angular)
            .any(|v| !v.is_finite() || v.abs() > f32::MAX as f64)
        {
            return None;
        }
        Some((root, linear, angular))
    }

    pub(crate) fn apply(self, lua: &Lua, ctx: &WorldRef, joint: &str) -> mlua::Result<()> {
        Self::publish(lua, ctx, self.resolve(ctx, joint))
    }

    fn publish(
        lua: &Lua,
        ctx: &WorldRef,
        motion: Option<(String, [f64; 3], [f64; 3])>,
    ) -> mlua::Result<()> {
        if let Some((root, linear, angular)) = motion {
            world::set_assembly_velocity(
                lua,
                ctx,
                &root,
                "AssemblyLinearVelocity",
                json!({"$vector3":linear}),
            )?;
            world::set_assembly_velocity(
                lua,
                ctx,
                &root,
                "AssemblyAngularVelocity",
                json!({"$vector3":angular}),
            )?;
        }
        Ok(())
    }
}

/// Capture the old rigid velocity field before an active link disappears.
/// The new centers cannot be computed until the joint graph has refreshed.
pub(crate) struct SplitMotion {
    parts: std::collections::BTreeSet<String>,
    was_anchored: bool,
    center: MotionCenter,
    linear: [f64; 3],
    angular: [f64; 3],
}

struct RigEdit(String);

impl SplitMotion {
    // Appearance edits temporarily split and rejoin the same moving character.
    // Do not treat a newly installed body part as a stationary incoming body.
    pub(crate) fn during_rig_edit(
        lua: &Lua,
        ctx: &WorldRef,
        humanoid: &str,
        edit: impl FnOnce() -> mlua::Result<()>,
    ) -> mlua::Result<()> {
        // An appearance update can issue several AddAccessory calls. Sample
        // before the first removal and restore only after the final weld.
        if lua.app_data_ref::<RigEdit>().is_some_and(|scope| scope.0 == humanoid) {
            return edit();
        }
        let root_part = || world::get_property(ctx, humanoid, "RootPart")
            .ok().and_then(|v| world::ref_id(&v));
        let before = root_part().and_then(|id| {
            let model = ctx.borrow().nodes.live_parent(humanoid)?;
            // The first BuildRigFromAttachments can start with a moving
            // root that has no rigid links yet. Its velocity field still
            // defines how the newly attached limbs should move.
            let motion = Self::sample(ctx, &id, &[], true)?;
            if motion.parts.len() == 1 && motion.linear == [0.; 3] && motion.angular == [0.; 3] {
                return None;
            }
            if motion.was_anchored || !motion.parts.iter().all(|p| world::is_inside(ctx, p, &model)) {
                return None;
            }
            Some((motion, model))
        });
        let previous = lua.set_app_data(RigEdit(humanoid.to_owned()));
        let result = edit();
        lua.remove_app_data::<RigEdit>();
        if let Some(previous) = previous {
            lua.set_app_data(previous);
        }
        result?;
        let Some((motion, model)) = before else { return Ok(()) };
        let Some(id) = root_part() else { return Ok(()) };
        let Ok(members) = mass_assembly_members(ctx, &id) else { return Ok(()) };
        // Never transfer motion into an unrelated, pinned or replicated assembly.
        if !members.iter().chain([&id]).any(|p| motion.parts.contains(p))
            || members.iter().chain([&id]).any(|p| {
                ctx.borrow().nodes.server_owned(p) != Some(false)
                    || !world::is_inside(ctx, p, &model)
            })
        {
            return Ok(());
        }
        let Ok(root) = mass_assembly_root(ctx, &members, &id) else { return Ok(()) };
        if part_mass_properties::anchored(ctx, &root).ok() != Some(false) {
            return Ok(());
        }
        motion.sync_motion(lua, ctx, &root, &id, &members)
    }

    // Only the component containing the edited part changes its anchor.
    // A previously blocked weld can become active when one anchor is removed.
    pub(crate) fn anchor_changed(
        lua: &Lua, ctx: &WorldRef, id: &str, old: Option<Self>,
    ) -> mlua::Result<()> {
        let members = mass_assembly_members(ctx, id)?;
        let root = mass_assembly_root(ctx, &members, id)?;
        if part_mass_properties::anchored(ctx, &root)? {
            if root != id {
                return JoinMotion::publish(lua, ctx, pinned_motion(ctx, root, &members));
            }
        } else {
            crate::rust_host::frame_phases::local_physics::wake_released(lua, ctx, &root);
        }
        let Some(old) = old else { return Ok(()) };
        if members.iter().any(|p| !old.parts.contains(p)) {
            return Ok(());
        }
        old.sync_motion(lua, ctx, &root, id, &members)
    }

    fn sync_motion(
        &self, lua: &Lua, ctx: &WorldRef, root: &str, id: &str, members: &[String],
    ) -> mlua::Result<()> {
        let linear = if self.angular == [0.; 3] {
            self.linear
        } else {
            let Some(center) = motion_center(ctx, root) else { return Ok(()) };
            point_velocity(self.linear, self.angular, center.delta(self.center))
        };
        for (key, velocity) in [
            ("AssemblyLinearVelocity", linear),
            ("AssemblyAngularVelocity", self.angular),
        ] {
            if velocity.iter().all(|x| x.is_finite() && x.abs() <= f32::MAX as f64)
                && std::iter::once(id).chain(members.iter().map(String::as_str)).any(|part|
                    current_motion_or_zero(ctx, part, key).ok() != Some(velocity))
            {
                world::set_assembly_velocity(lua, ctx, root, key, json!({"$vector3":velocity}))?;
            }
        }
        Ok(())
    }

    pub(crate) fn capture(ctx: &WorldRef, joint: &str, prior: &[Self]) -> Option<Self> {
        use crate::rust_host::joint_graph::{Graph, Scope};
        let graph = Graph::build(ctx, Scope::Rigid).ok()?;
        let edge = graph.edge(joint)?;
        if !edge.active || !edge.rigid {
            return None;
        }
        let id = edge.a.as_deref()?;
        Self::from_part(ctx, id, prior)
    }

    pub(crate) fn from_part(ctx: &WorldRef, id: &str, prior: &[Self]) -> Option<Self> {
        Self::sample(ctx, id, prior, false)
    }

    fn sample(ctx: &WorldRef, id: &str, prior: &[Self], include_resting: bool) -> Option<Self> {
        if ctx.borrow().nodes.server_owned(id) != Some(false)
            || prior.iter().any(|motion| motion.parts.contains(id))
        {
            return None;
        }
        let members = mass_assembly_members(ctx, id).ok()?;
        if members.is_empty() && !include_resting {
            return None;
        }
        if members
            .iter()
            .any(|p| ctx.borrow().nodes.server_owned(p) != Some(false))
        {
            return None;
        }
        let root = mass_assembly_root(ctx, &members, id).ok()?;
        let angular = current_motion_or_zero(ctx, &root, "AssemblyAngularVelocity").ok()?;
        let was_anchored = part_mass_properties::anchored(ctx, &root).ok()?;
        let linear = current_motion_or_zero(ctx, &root, "AssemblyLinearVelocity").ok()?;
        // A resting split still needs a contact pass, but only rotation
        // needs a center to transfer momentum to the new fragments.
        let center = if angular == [0.; 3] { MotionCenter::default() } else { motion_center(ctx, &root)? };
        let parts = members
            .into_iter()
            .chain(std::iter::once(id.to_owned()))
            .collect();
        Some(Self {
            parts,
            was_anchored,
            center,
            linear,
            angular,
        })
    }

    pub(crate) fn apply(mut self, lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
        let original_count = self.parts.len();
        while let Some(id) = self.parts.pop_first() {
            if !ctx.borrow().nodes.is_live(&id) {
                continue;
            }
            let Ok(members) = mass_assembly_members(ctx, &id) else {
                continue;
            };
            // A redundant link may take over, or a rewired part may have
            // joined a different assembly. Never overwrite a merged body.
            let mut subset = true;
            for p in &members {
                subset &= self.parts.remove(p);
            }
            if !subset || members.len() + 1 == original_count {
                continue;
            }
            let Ok(root) = mass_assembly_root(ctx, &members, &id) else { continue };
            if part_mass_properties::anchored(ctx, &root).ok() != Some(false) {
                continue;
            }
            crate::rust_host::frame_phases::local_physics::wake_released(lua, ctx, &root);
            if self.was_anchored {
                self.sync_motion(lua, ctx, &root, &id, &members)?;
                continue;
            }
            if self.angular == [0.; 3] { continue; }
            let Some(center) = motion_center(ctx, &id) else {
                continue;
            };
            let v = point_velocity(self.linear, self.angular, center.delta(self.center));
            if v != self.linear
                && v.iter()
                    .all(|x| x.is_finite() && x.abs() <= f32::MAX as f64)
            {
                world::set_assembly_velocity(
                    lua,
                    ctx,
                    &id,
                    "AssemblyLinearVelocity",
                    json!({"$vector3":v}),
                )?;
            }
        }
        Ok(())
    }
}

fn moving(ctx: &WorldRef, id: &str) -> bool {
    ["AssemblyLinearVelocity", "AssemblyAngularVelocity"]
        .iter()
        .any(|key| {
            world::local_fields(&ctx.borrow(), id)
                .and_then(|f| f.vector_or_raw(key))
                .is_some_and(|v| v != Ok([0.; 3]))
        })
}

/// A single parent edit may simultaneously detach and attach many
/// rigid links. Intersect the old and new components to count each piece once.
pub(crate) struct ParentMotion {
    releases: Vec<SplitMotion>,
    bodies: Vec<(usize, SplitMotion)>,
    pending: std::collections::BTreeMap<String, usize>,
}

impl ParentMotion {
    pub(crate) fn capture(ctx: &WorldRef, id: &str, parent: &Json) -> Option<Self> {
        use crate::rust_host::joint_graph::{self, Graph, Scope};
        let socket = matches!(
            ctx.borrow().nodes.class_name(id),
            Some("Attachment" | "Bone")
        );
        let container_changed = if !socket {
            let w = ctx.borrow();
            if joint_graph::leaf_instance(&w, id)
                || w.nodes.static_class_count(joint_graph::RIGID_CLASSES) == 0
            {
                return None;
            }
            drop(w);
            let old = joint_graph::container(ctx, id, true).ok()?;
            let new = match world::ref_id(parent) {
                Some(p) => joint_graph::container(ctx, &p, true).ok()?,
                None => None,
            };
            old != new
        } else {
            false
        };
        // A folder can move a socket between parts without changing worlds.
        // It can also carry other joints, so sample both sets together.
        let check_sockets = ctx.borrow().nodes
            .class_count(&["RigidConstraint", "AnimationConstraint"]) != 0
            && (socket || !world::is_a(ctx, id, "BasePart"));
        if !container_changed && !check_sockets {
            return None;
        }
        let graph = Graph::build(ctx, Scope::Rigid).ok()?;
        let mut parts = if container_changed {
            graph.parent_motion_parts(ctx, id)
        } else {
            std::collections::BTreeSet::new()
        };
        let mut joints = std::collections::HashSet::<String>::new();
        if check_sockets {
            graph.socket_targets(ctx, &[id.to_owned()].into(), &mut joints, false);
            joints.retain(|joint| ctx.borrow().nodes.server_owned(joint) == Some(false));
        }
        if joints.is_empty() {
            return if parts.is_empty() { None } else { Self::sample(ctx, parts) };
        }
        for joint in joints {
            let edge = graph.edge(&joint)?;
            parts.extend(edge.a.iter().chain(&edge.b).cloned());
        }
        if let Some(id) = world::ref_id(parent) {
            let w = ctx.borrow();
            for p in world::live_attachment_path(&w, &id) {
                if world::is_a(ctx, p, "BasePart") {
                    parts.insert(p.to_owned());
                    break;
                }
                if w.nodes.class_name(p).is_some_and(joint_graph::attachment_boundary) {
                    break;
                }
            }
        }
        Self::sample(ctx, parts)
    }

    fn sample(ctx: &WorldRef, mut parts: std::collections::BTreeSet<String>) -> Option<Self> {
        let transfer = parts.iter().any(|p| moving(ctx, p));
        if !transfer {
            // Stationary groups need only a release check. Walk each rigid
            // component once, even when moving a whole model of welds.
            use crate::rust_host::joint_graph::{Graph, Scope};
            let graph = Graph::build(ctx, Scope::Rigid).ok()?;
            let mut visited = std::collections::HashSet::default();
            let mut representatives = std::collections::BTreeSet::new();
            let mut members = Vec::new();
            for p in &parts {
                if visited.contains(p.as_str()) { continue; }
                if graph.connected_into(p, &mut visited, &mut members).is_err() { continue; }
                if members.is_empty() { continue; }
                representatives.insert(p.clone());
            }
            parts = representatives;
        }
        let mut releases = Vec::new();
        let mut bodies = Vec::new();
        let mut pending = std::collections::BTreeMap::new();
        while let Some(p) = parts.pop_first() {
            if let Some(mut body) = SplitMotion::sample(ctx, &p, &[], transfer) {
                for member in &body.parts {
                    parts.remove(member);
                }
                // Parent edits can split stationary bodies without editing
                // the weld. No momentum merge is needed in this case.
                if !transfer || body.was_anchored {
                    if body.parts.len() > 1 {
                        releases.push(body);
                    }
                    continue;
                }
                let ids = std::mem::take(&mut body.parts);
                let len = ids.len();
                pending.extend(ids.into_iter().map(|id| (id, bodies.len())));
                bodies.push((len, body));
            }
        }
        (!releases.is_empty() || !pending.is_empty()).then_some(Self { releases, bodies, pending })
    }

    fn resolve(
        &mut self,
        ctx: &WorldRef,
        id: &str,
        members: &[String],
        source: usize,
    ) -> Option<(String, [f64; 3], [f64; 3])> {
        let mut groups = std::collections::BTreeMap::new();
        groups.insert(source, vec![id]);
        let mut complete = true;
        for p in members {
            if let Some(idx) = self.pending.remove(p) {
                groups.entry(idx).or_default().push(p.as_str());
            } else {
                complete = false;
            }
        }
        // Anchored sources are tracked separately from the free bodies.
        if !complete {
            let root = mass_assembly_root(ctx, members, id).ok()?;
            return pinned_motion(ctx, root, members);
        }
        if groups.len() == 1 && self.bodies[source].0 == members.len() + 1 {
            return None;
        }
        let mut incoming = Vec::new();
        for (idx, group) in groups {
            let old = &self.bodies[idx].1;
            let (first, others) = group.split_first()?;
            let rest: Vec<_> = others.iter().map(|p| p.to_string()).collect();
            let root = mass_assembly_root(ctx, &rest, first).ok()?;
            let (mass, inertia) = assembly_inertia::component(ctx, first, &rest, &root).ok()?;
            let massless_root = world::get_property(ctx, &root, "Massless")
                .ok()?
                .as_bool()?
                .then_some(root);
            incoming.push(IncomingBody {
                massless_root,
                mass,
                center: inertia.center,
                linear: point_velocity(old.linear, old.angular, inertia.center.delta(old.center)),
                spin: assembly_inertia::multiply(inertia.tensor, old.angular),
            });
        }
        let root = mass_assembly_root(ctx, members, id).ok()?;
        JoinMotion::combine(ctx, id, members, root, incoming)
    }

    pub(crate) fn apply(mut self, lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
        for body in self.releases.drain(..) {
            body.apply(lua, ctx)?;
        }
        while let Some((id, source)) = self.pending.pop_first() {
            let Ok(members) = mass_assembly_members(ctx, &id) else {
                continue;
            };
            JoinMotion::publish(lua, ctx, self.resolve(ctx, &id, &members, source))?;
        }
        Ok(())
    }
}

fn at_position(_lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    if !ctx.borrow().nodes.is_live(id) || !world::is_a(ctx, id, "BasePart") {
        return Err(err("GetVelocityAtPosition requires a live BasePart"));
    }
    let Some(Value::Vector(position)) = args.front() else {
        return Err(err("GetVelocityAtPosition requires a finite Vector3"));
    };
    let position = [
        position.x() as f64,
        position.y() as f64,
        position.z() as f64,
    ];
    if position.iter().any(|v| !v.is_finite()) {
        return Err(err("GetVelocityAtPosition requires a finite Vector3"));
    }
    Ok(MultiValue::from_vec(vec![velocity_at(ctx, id, position)?]))
}

fn velocity_at(ctx: &WorldRef, id: &str, position: [f64; 3]) -> mlua::Result<Value> {
    let [x, y, z] = velocity_at_point(ctx, id, position)?;
    Ok(Value::Vector(Vector::new(x as f32, y as f32, z as f32)))
}

pub(crate) fn velocity_at_point(ctx: &WorldRef, id: &str, position: [f64; 3]) -> mlua::Result<[f64; 3]> {
    // Received members carry their assembly observations. Locally created rigid
    // members use the same root selection as the existing assembly mass APIs.
    let received = ctx.borrow().nodes.server_owned(id) == Some(true);
    let root;
    let mut members = Vec::new();
    let source = if received {
        id
    } else {
        members = mass_assembly_members(ctx, id)?;
        root = mass_assembly_root(ctx, &members, id)?;
        // The walk omitted the caller. Reuse it for the root's center
        // without counting the root twice or dropping the caller.
        &root
    };
    let read = |key: &str| if received {
        received_motion(ctx, source, key)
    } else {
        world::get_property(ctx, source, key)
    };
    let mut linear = motion_vector(&read("AssemblyLinearVelocity")?, "AssemblyLinearVelocity")?;
    let angular = motion_vector(&read("AssemblyAngularVelocity")?, "AssemblyAngularVelocity")?;
    if angular.iter().any(|v| *v != 0.) {
        if received {
            members = mass_assembly_members(ctx, source)?;
        } else if source != id {
            if let Some(slot) = members.iter_mut().find(|part| *part == source) {
                slot.clear();
                slot.push_str(id);
            }
        }
        linear = point_velocity(linear, angular, assembly_lever_arm(ctx,source,&members,position)?);
    }
    if linear
        .iter()
        .any(|v| !v.is_finite() || v.abs() > f32::MAX as f64)
    {
        return Err(err("point velocity exceeds finite Vector3 range"));
    }
    Ok(linear)
}

fn legacy_get(_: &Lua, ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<Option<Value>> {
    if ctx.borrow().nodes.server_owned(id) != Some(false) {
        // PV normalization mirrors the center velocity into Velocity.
        // A spinning part moves at the speed of its own origin instead.
        // Preserve independent legacy reports and incomplete snapshots.
        let field = if key == "RotVelocity" { "AssemblyAngularVelocity" } else { "AssemblyLinearVelocity" };
        let report = world::get_property(ctx, id, key).ok().filter(|_| {
            let w = ctx.borrow();
            world::local_data(&w, id).is_some_and(|d| d.local_overrides.contains_key(key))
                || world::property_revision_in(&w, id, key) >= world::property_revision_in(&w, id, field)
        });
        if key == "RotVelocity" || current_motion_or_zero(ctx, id, "AssemblyAngularVelocity")? == [0.; 3] {
            if report.is_some() { return Ok(None); }
            let Ok(value) = world::get_property(ctx, id, field) else { return Ok(None); };
            let [x,y,z] = motion_vector(&value, field)?;
            return Ok(Some(Value::Vector(Vector::new(x as f32, y as f32, z as f32))));
        }
        let Ok(linear) = world::get_property(ctx, id, "AssemblyLinearVelocity") else {
            return Ok(None);
        };
        if report.is_some_and(|v| !world::attribute_value_eq(&v, &linear)) {
            return Ok(None);
        }
        let Ok(frame) = current_part_frame(&ctx.borrow(), id, false) else {
            return Ok(None);
        };
        return Ok(velocity_at(ctx, id, frame.position).ok());
    }
    let angular = current_motion_or_zero(ctx, id, "AssemblyAngularVelocity")?;
    // Local writes and solver updates mirror assembly motion onto members.
    // Only a spinning assembly needs a center of mass and a point transform.
    if key == "RotVelocity" || angular == [0.; 3] {
        let [x, y, z] = if key == "RotVelocity" {
            angular
        } else {
            current_motion_or_zero(ctx, id, "AssemblyLinearVelocity")?
        };
        return Ok(Some(Value::Vector(Vector::new(x as f32, y as f32, z as f32))));
    }
    let pos = motion_vector(&world::get_property(ctx, id, "Position")?, "Position")?;
    velocity_at(ctx, id, pos).map(Some)
}

fn legacy_set(lua: &Lua, ctx: &WorldRef, id: &str, key: &str, value: Value) -> mlua::Result<bool> {
    if ctx.borrow().nodes.server_owned(id) != Some(false) || !world::is_a(ctx, id, "BasePart") {
        return Ok(false);
    }
    let velocity = finite_vector_arg(Some(&value), key)?;
    let field = if key == "RotVelocity" {
        "AssemblyAngularVelocity"
    } else {
        "AssemblyLinearVelocity"
    };
    world::set_assembly_velocity(lua, ctx, id, field, json!({"$vector3": velocity}))?;
    Ok(true)
}

pub(super) fn install(ctx: &WorldRef) {
    for key in ["Velocity", "RotVelocity"] {
        world::register_class_keyed_getter(ctx, "BasePart", key, legacy_get);
        world::register_keyed_setter(ctx, key, legacy_set);
    }
    world::register_method(ctx, "BasePart", "GetVelocityAtPosition", at_position);
    world::register_method(ctx, "BasePart", "ApplyImpulse", apply_impulse);
    world::register_method(ctx, "SkateboardPlatform", "ApplySpecificImpulse", apply_specific_impulse);
    world::register_method(ctx, "BasePart", "ApplyAngularImpulse", apply_angular_impulse);
    world::register_method(
        ctx,
        "BasePart",
        "ApplyImpulseAtPosition",
        apply_impulse_at_position,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;
    #[test]
    fn received_point_query_keeps_unrelated_shared_parts_lazy() {
        let mut nodes = vec![
            json!({"id":"game","class_name":"DataModel","name":"game"}),
            json!({"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"}),
            json!({"id":"p","class_name":"Part","name":"Part","parent":"ws","properties":{
                "AssemblyLinearVelocity":{"$vector3":[1,2,3]},"AssemblyAngularVelocity":{"$vector3":[0,0,2]},"AssemblyCenterOfMass":{"$vector3":[0,0,0]}
            }}),
        ];
        for i in 0..1000 {
            nodes.push(json!({"id":format!("untouched{i}"),"class_name":"Part","name":"Part","parent":"ws"}));
        }
        let store =
            WorldStore::from_snapshot(&json!({"version":1,"sequence":0,"nodes":nodes})).unwrap();
        let schema = Schema {
            version: 3,
            flags: 0,
            enums: vec![],
            classes: vec![],
            properties: vec![],
            events: vec![],
            strings: vec![],
            names: vec![],
            lr_types: vec![],
            parent_property_id: 0,
            decoded_bytes: 0,
        };
        let view = SharedWorldView::projected(
            store.view(),
            ProjectionContext::new(&schema, HashMap::new()).unwrap(),
        );
        let ctx = Rc::new(RefCell::new(
            world::World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[]}), Some(&view))
                .unwrap(),
        ));
        let result = at_position(
            &Lua::new(),
            &ctx,
            "p",
            MultiValue::from_vec(vec![Value::Vector(Vector::new(2., 0., 0.))]),
        )
        .unwrap();
        let Value::Vector(v) = result.front().unwrap() else {
            panic!("expected Vector3")
        };
        assert_eq!([v.x(), v.y(), v.z()], [1., 6., 3.]);
        let world = ctx.borrow();
        for i in 0..1000 {
            assert!(world.nodes.peek(&format!("untouched{i}")).is_none());
        }
        assert!(world.effects.get("mutations").is_none());
    }

    #[test]
    fn incomplete_welded_impulses_share_mass_and_center() {
        let part = |id: &str, x: f64, priority: i32| json!({
            "id":id,"class_name":"Part","name":id,"parent":"ws","properties":{
                "Size":{"$vector3":[2,2,2]}, "RootPriority":priority,
                "Anchored":false, "Massless":false,
                "CFrame":{"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
                "AssemblyLinearVelocity":{"$vector3":[0,0,0]},
                "AssemblyAngularVelocity":{"$vector3":[0,0,0]}
            }
        });
        let mut root = part("root", 0., 10);
        root["properties"]["Mass"] = json!(11.2);
        let mut tip = part("tip", 6., 0);
        tip["properties"].as_object_mut().unwrap().remove("CFrame");
        tip["properties"]["Position"] = json!({"$vector3":[6,0,0]});
        let snapshot = json!({"version":1,"sequence":0,"nodes":[
            {"id":"game","class_name":"DataModel"},
            {"id":"ws","class_name":"Workspace","parent":"game"},
            root, tip,
            {"id":"w","class_name":"WeldConstraint","parent":"ws","properties":{
                "Part0":{"$ref":"root"},"Part1":{"$ref":"tip"},"Enabled":true}}
        ]});
        let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&snapshot, None).unwrap()));
        let lua = Lua::new();
        crate::rust_host::signals::install(&lua, &ctx).unwrap();
        world::install(&lua, &ctx).unwrap();
        crate::rust_host::movement::install(&lua, &ctx).unwrap();
        let (source, members, pinned) = resolve_impulse_assembly(&ctx, "tip", "test").unwrap();
        assert!(!pinned);
        assert_eq!(source, "root");
        assert_eq!(members, ["tip"]);
        assert!(mass_value_for_members(&ctx, &source, "AssemblyMass", &members).is_err());
        // Root mass 11.2, estimated tip mass 5.6: center lies at x=2.
        impulse_at(&lua, &ctx, "tip", [0.,16.8,0.], [2.,0.,0.]).unwrap();
        let v = current_motion_or_zero(&ctx, "root", "AssemblyLinearVelocity").unwrap();
        let w = current_motion_or_zero(&ctx, "root", "AssemblyAngularVelocity").unwrap();
        assert!((v[1]-1.).abs() < 1e-6, "{v:?}");
        assert!(w[2].abs() < 1e-6, "{w:?}");
        // Izz = 16.8 * 2/3 + 11.2 * 2² + 5.6 * 4² = 145.6.
        impulse_at(&lua, &ctx, "root", [0.,36.4,0.], [6.,0.,0.]).unwrap();
        let w = current_motion_or_zero(&ctx, "root", "AssemblyAngularVelocity").unwrap();
        assert!((w[2]-1.).abs() < 1e-6, "{w:?}");
    }

    #[test]
    fn apply_impulse_methods_update_velocities_and_queue_local_character_intent() {
        let snapshot = json!({
            "version": 1,
            "sequence": 10,
            "local_player": "player",
            "services": {"Workspace": "ws", "Players": "players"},
            "nodes": [
                {"id": "game", "class_name": "DataModel", "name": "game"},
                {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {"Gravity": 196.2}},
                {"id": "players", "class_name": "Players", "name": "Players", "parent": "game"},
                {"id": "player", "class_name": "Player", "name": "LocalPlayer", "parent": "players", "properties": {"Character": {"$ref": "char"}}},
                {"id": "char", "class_name": "Model", "name": "Character", "parent": "ws", "properties": {"PrimaryPart": {"$ref": "root"}}},
                {"id": "hum", "class_name": "Humanoid", "name": "Humanoid", "parent": "char", "properties": {"Health": 100, "MaxHealth": 100}},
                {"id": "root", "class_name": "Part", "name": "HumanoidRootPart", "parent": "char", "properties": {
                    "Anchored": false,
                    "Massless": false,
                    "Size": {"$vector3": [2.0, 2.0, 1.0]},
                    "Shape": {"$enum": {"type": "PartType", "value": 1}},
                    "CustomPhysicalProperties": {"$physical_properties": [2.5, 0.3, 0.5, 1.0, 1.0]},
                    "CFrame": {"$cframe": {"position": [0.0, 5.0, 0.0], "rotation": [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]}},
                    "AssemblyLinearVelocity": {"$vector3": [0.0, 0.0, 0.0]},
                    "AssemblyAngularVelocity": {"$vector3": [0.0, 0.0, 0.0]}
                }},
                {"id": "box", "class_name": "Part", "name": "Box", "parent": "ws", "properties": {
                    "Anchored": false,
                    "Massless": false,
                    "Size": {"$vector3": [2.0, 2.0, 2.0]},
                    "Shape": {"$enum": {"type": "PartType", "value": 1}},
                    "CustomPhysicalProperties": {"$physical_properties": [1.0, 0.3, 0.5, 1.0, 1.0]},
                    "CFrame": {"$cframe": {"position": [10.0, 5.0, 0.0], "rotation": [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]}},
                    "AssemblyLinearVelocity": {"$vector3": [0.0, 0.0, 0.0]},
                    "AssemblyAngularVelocity": {"$vector3": [0.0, 0.0, 0.0]}
                }},
                {"id": "wall", "class_name": "Part", "name": "Wall", "parent": "ws", "properties": {
                    "Anchored": true,
                    "Size": {"$vector3": [4.0, 4.0, 4.0]},
                    "CFrame": {"$cframe": {"position": [20.0, 2.0, 0.0], "rotation": [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]}},
                    "AssemblyLinearVelocity": {"$vector3": [0.0, 0.0, 0.0]},
                    "AssemblyAngularVelocity": {"$vector3": [0.0, 0.0, 0.0]}
                }}
            ]
        });
        let lua = Lua::new();
        let ctx = Rc::new(RefCell::new(
            world::World::from_snapshot(&snapshot, None).unwrap(),
        ));
        crate::rust_host::signals::install(&lua, &ctx).unwrap();
        world::install(&lua, &ctx).unwrap();
        crate::rust_host::numeric::install(&lua).unwrap();
        crate::rust_host::enums::install(&lua).unwrap();
        crate::rust_host::cframe::install(&lua).unwrap();
        crate::rust_host::geometry::install(&lua, &ctx).unwrap();
        crate::rust_host::movement::install(&lua, &ctx).unwrap();

        // root mass = 2 * 2 * 1 * 2.5 = 10 -> ApplyImpulse(0, 50, 0) => dv = (0, 5, 0) + character intent!
        lua.load(
            r#"
            local root = game:GetService("Players").LocalPlayer.Character.HumanoidRootPart
            root:ApplyImpulse(Vector3.new(0, 50, 0))
            assert(root.AssemblyLinearVelocity == Vector3.new(0, 5, 0))

            -- box mass = 2 * 2 * 2 * 1.0 = 8; I_zz = 8 * (4 + 4) / 12 = 16/3
            local box = workspace.Box
            box:ApplyAngularImpulse(Vector3.new(0, 0, 16))
            assert(math.abs(box.AssemblyAngularVelocity.Z - 3.0) < 1e-4)

            -- ApplyImpulseAtPosition off-center (+1 on X with +8 Y impulse => +8 Z torque => +1.5 Z spin, +1 Y linear)
            box:ApplyImpulseAtPosition(Vector3.new(0, 8, 0), Vector3.new(11, 5, 0))
            assert(math.abs(box.AssemblyLinearVelocity.Y - 1.0) < 1e-4)
            assert(math.abs(box.AssemblyAngularVelocity.Z - 4.5) < 1e-4)

            -- Anchored part is a clean no-op
            workspace.Wall:ApplyImpulse(Vector3.new(100, 100, 100))
            workspace.Wall:ApplyAngularImpulse(Vector3.new(100, 100, 100))
            assert(workspace.Wall.AssemblyLinearVelocity == Vector3.zero)
            assert(workspace.Wall.AssemblyAngularVelocity == Vector3.zero)
            "#,
        )
        .exec()
        .unwrap();

        let intents = ctx.borrow().effects["movement_intents"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(intents.len(), 1);
        assert_eq!(intents[0]["kind"], "AssemblyLinearVelocity");
        assert_eq!(intents[0]["root_id"], "root");
        assert_eq!(intents[0]["vector"], json!([0.0, 5.0, 0.0]));
    }
}
