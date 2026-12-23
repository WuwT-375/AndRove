//! Forward current local-character root velocity and body-mover edits to the prediction owner.
use super::*;
use crate::rust_host::frame_phases::local_physics::SpinRow;
use std::{cell::RefCell, collections::HashMap};

/// Whether `id` is, or sits inside, a model directly under Workspace that is named like
/// the local player (their character), without resolving `Player.Character`.
pub(super) fn touches_local_character(ctx: &WorldRef, id: &str) -> bool {
    let world = ctx.borrow();
    let Some(player) = world.snapshot.get("local_player").and_then(Json::as_str) else {
        return false;
    };
    let Some(name) = world.nodes.header_name(player) else {
        return false;
    };
    let mut current = Some(id.to_owned());
    for _ in 0..64 {
        let Some(node) = current else { return false };
        if world.nodes.header_name(&node).is_some_and(|n| n.as_ref() == name.as_ref()) {
            return true;
        }
        current = world.nodes.live_parent(&node);
    }
    true
}

pub(super) fn local_root(ctx: &WorldRef) -> Option<(String, String, String)> {
    find_root(ctx, None)
}

pub(super) fn character_root_of_model(ctx: &WorldRef, character: &str) -> Option<String> {
    let children = world::children(ctx, character);
    let valid_root = |id: &str| {
        is_basepart(ctx, id) && ctx.borrow().nodes.live_parent(id).as_deref() == Some(character)
    };
    children
        .iter()
        .find(|child| world::is_a(ctx, child, "Humanoid"))
        .and_then(|humanoid| property(ctx, humanoid, "RootPart").ok())
        .and_then(|value| value["$ref"].as_str().map(str::to_owned))
        .filter(|id| valid_root(id))
        .or_else(|| {
            property(ctx, character, "PrimaryPart")
                .ok()
                .and_then(|v| v["$ref"].as_str().map(str::to_owned))
                .filter(|id| valid_root(id))
        })
        .or_else(|| {
            for candidate_name in ["HumanoidRootPart", "Torso", "UpperTorso"] {
                if let Some(found) = children.iter().find(|child| {
                    valid_root(child)
                        && ctx
                            .borrow()
                            .nodes
                            .header_name(child)
                            .is_some_and(|n| n.as_ref() == candidate_name)
                }) {
                    return Some(found.clone());
                }
            }
            None
        })
}

fn find_root(ctx: &WorldRef, candidate: Option<&str>) -> Option<(String, String, String)> {
    let player = ctx
        .borrow()
        .snapshot
        .get("local_player")?
        .as_str()?
        .to_owned();
    let character = property(ctx, &player, "Character").ok()?["$ref"]
        .as_str()?
        .to_owned();
    if candidate
        .is_some_and(|id| ctx.borrow().nodes.live_parent(id).as_deref() != Some(&character))
    {
        return None;
    }
    let root = character_root_of_model(ctx, &character)?;
    Some((player, character, root))
}

pub(super) fn binding(ctx: &WorldRef, id: &str) -> Option<(String, String)> {
    let (player, character, root) = find_root(ctx, Some(id))?;
    (root == id).then_some((player, character))
}

/// If `id` is the root part of a non-local `Player.Character`, returns that `Character` Model ID.
pub(super) fn remote_character_for_root(ctx: &WorldRef, id: &str) -> Option<String> {
    let parent = ctx.borrow().nodes.live_parent(id)?;
    if !world::is_a(ctx, &parent, "Model") {
        return None;
    }
    let local_player = ctx
        .borrow()
        .snapshot
        .get("local_player")
        .and_then(Json::as_str)
        .map(str::to_owned);
    let is_remote_player_char = {
        let w = ctx.borrow();
        w.nodes.class_ids("Player").iter().any(|pid| {
            local_player.as_deref() != Some(pid.as_str())
                && w.nodes.is_live(pid)
                && w.nodes
                    .with_node(pid, |player_node| {
                        world::node_property(player_node, "Character")
                            .and_then(|v| v.get("$ref").and_then(Json::as_str).map(str::to_owned))
                    })
                    .flatten()
                    .as_deref()
                    == Some(parent.as_str())
        })
    };
    if !is_remote_player_char {
        return None;
    }
    (character_root_of_model(ctx, &parent).as_deref() == Some(id)).then_some(parent)
}

pub(super) fn set_vec(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    velocity: [f64; 3],
) -> mlua::Result<()> {
    let target = binding(ctx, id);
    if target.is_some() {
        validate_intent_queue(lua, ctx)?;
    }
    world::set_assembly_velocity(
        lua,
        ctx,
        id,
        "AssemblyLinearVelocity",
        json!({"$vector3":velocity}),
    )?;
    if let Some((player, character)) = target {
        queue_intent(
            lua,
            ctx,
            json!({
                "kind": "AssemblyLinearVelocity",
                "instance_id": id,
                "root_id": id,
                "player_id": player,
                "character_id": character,
                "vector": velocity,
            }),
        )?;
    }
    Ok(())
}

pub(super) fn set_angular(lua: &Lua, ctx: &WorldRef, id: &str, value: Value) -> mlua::Result<bool> {
    if !is_basepart(ctx, id) {
        return Ok(false);
    }
    let Value::Vector(v) = value else {
        return Err(err("AssemblyAngularVelocity expects a Vector3"));
    };
    let velocity = [v.x(), v.y(), v.z()];
    if !velocity.iter().all(|n| n.is_finite()) {
        return Err(err("AssemblyAngularVelocity expects a finite Vector3"));
    }
    world::set_assembly_velocity(lua, ctx, id, "AssemblyAngularVelocity", json!({"$vector3":velocity}))?;
    Ok(true)
}

pub(super) fn set(lua: &Lua, ctx: &WorldRef, id: &str, value: Value) -> mlua::Result<bool> {
    if !is_basepart(ctx, id) {
        return Ok(false);
    }
    let velocity = vector(&value, "AssemblyLinearVelocity")?;
    set_vec(lua, ctx, id, velocity)?;
    Ok(true)
}

use crate::humanoid_motion::{MoverAxes, MoverLimit};
type MoverTarget = ([f64; 3], MoverAxes);

// Preserve the existing priority for conflicts, but let lower-priority
// drives constrain the remaining degrees of freedom. All axes are unit
// world vectors. No per-mover matrix or iteration buffer is needed.
fn combine_mover(current: Option<MoverTarget>, next: MoverTarget) -> MoverTarget {
    use MoverAxes::*;
    let Some((v, axes)) = current else { return next };
    let (w, other) = next;
    let dot = |a: [f64;3], b: [f64;3]| a[0]*b[0] + a[1]*b[1] + a[2]*b[2];
    let add = |a: [f64;3], b: [f64;3], k: f64| std::array::from_fn(|i| a[i] + k*b[i]);
    let delta = add(w, v, -1.);
    const EPS: f64 = 1e-6;
    let candidate = match (axes, other) {
        (Full, _) => return (v, axes),
        (_, Full) => (axes.apply(w, v), Full),
        (Line(a), Line(b)) => {
            let free = add(b, a, -dot(a, b));
            let norm = dot(free, free);
            if norm < EPS*EPS { return (v, axes); }
            let normal = [a[1]*b[2]-a[2]*b[1], a[2]*b[0]-a[0]*b[2], a[0]*b[1]-a[1]*b[0]];
            let Some(plane) = Plane(normal).normalized() else { return (v, axes) };
            (add(v, free, dot(delta, b)/norm), plane)
        }
        (Line(a), Plane(n)) => {
            let alignment = dot(a, n);
            if alignment.abs() < EPS {
                // The line lies in the plane. Keep the normal free.
                (axes.apply(w, v), Plane(n))
            } else {
                (add(w, n, -dot(delta, a)/alignment), Full)
            }
        }
        (Plane(n), _) => {
            // Along the sole free direction n, solve the remaining
            // projected target in least squares, including skew planes.
            let projected = other.apply([0.;3], n);
            let norm = dot(projected, projected);
            if norm < EPS*EPS { return (v, axes); }
            (add(v, n, dot(delta, projected)/norm), Full)
        }
    };
    if candidate.0.iter().all(|x| x.is_finite() && x.abs() <= 1e6) {
        candidate
    } else {
        (v, axes)
    }
}

#[test]
fn character_mover_composition_respects_oblique_and_conflicting_targets() {
    use MoverAxes::*;
    let x = ([3.,0.,0.], Line([1.,0.,0.]));
    let diagonal = ([5.,5.,0.], Line([1.,1.,0.]).normalized().unwrap());
    let xy = combine_mover(Some(x), diagonal);
    assert_eq!(xy.1, Plane([0.,0.,1.]));
    assert!((xy.0[0]-3.).abs() < 1e-9 && (xy.0[1]-7.).abs() < 1e-9);
    assert_eq!(combine_mover(Some(x), ([8.,0.,0.], x.1)), x);
    let yz = ([0.,2.,8.], Plane([1.,0.,0.]));
    for (first, second) in [(x,yz),(yz,x)] {
        assert_eq!(combine_mover(Some(first),second), ([3.,2.,8.],Full));
    }
    let plane = ([3.,7.,0.], Plane([0.,0.,1.]));
    assert_eq!(combine_mover(Some(plane), yz), ([3.,7.,8.],Full));
    assert_eq!(combine_mover(Some(x), ([9.,7.,0.],plane.1)), plane);
    assert_eq!(combine_mover(Some(plane), ([9.,0.,8.],Full)), ([3.,7.,8.],Full));
}

#[derive(Clone, Default)]
struct MoverState(Rc<RefCell<HashMap<usize, (String, Option<LimitedTarget>, f64, Option<SpinCommand>)>>>);
#[derive(Default, PartialEq)]
struct SpinCommand {
    locks_yaw: bool,
    target: [f64; 3],
    cost: Option<[[f64; 3]; 3]>,
    // For multiple drives, cost is the unscaled inertia tensor and each
    // row has its own torque budget. None encodes unlimited torque.
    group: Vec<SpinRow>,
}
type LimitedTarget = (MoverTarget, Option<crate::humanoid_motion::MoverLimit>);

pub(in crate::rust_host) fn compose_drive(previous: Option<LimitedTarget>, next: LimitedTarget) -> LimitedTarget {
    let (target, limit) = previous.unzip();
    let combined = combine_mover(target, next.0);
    (combined, merge_limit(target, limit.flatten(), next.0, next.1, combined))
}

// Maximum acceleration a drive can supply along a unit direction, without
// spending any budget on a higher priority direction.
fn axis_cap(limit: Option<MoverLimit>, axis: [f64;3]) -> Option<f64> {
    match limit? {
        MoverLimit::Magnitude(a) => Some(a),
        MoverLimit::Axes { basis, caps, .. } => basis.into_iter().zip(caps)
            .filter_map(|(b, cap)| {
                let projection = (b[0]*axis[0]+b[1]*axis[1]+b[2]*axis[2]).abs();
                let cap = cap?;
                (projection > 1e-6 && cap > 0.).then(|| cap / projection)
            }).reduce(f64::min),
        MoverLimit::PlaneAndLine { .. } => unreachable!("a full drive ends composition"),
    }
}

fn axis_gain(limit: Option<MoverLimit>, axis: [f64;3]) -> f64 {
    let Some(MoverLimit::Axes { basis, gains: Some(gains), .. }) = limit else { return 0. };
    basis.into_iter().zip(gains).map(|(b, g)| {
        let projection = b[0]*axis[0]+b[1]*axis[1]+b[2]*axis[2];
        g * projection * projection
    }).sum()
}

fn merge_limit(previous: Option<MoverTarget>, old: Option<MoverLimit>,
    next: MoverTarget, new: Option<MoverLimit>, result: MoverTarget) -> Option<MoverLimit> {
    use MoverAxes::*;
    let Some(first) = previous else { return new };
    if first == result || (old.is_none() && new.is_none()) { return old; }
    let cross = |a: [f64;3], b: [f64;3]| [
        a[1]*b[2]-a[2]*b[1], a[2]*b[0]-a[0]*b[2], a[0]*b[1]-a[1]*b[0]
    ];
    let projected_cap = |axis| {
        let projected = next.1.apply([0.;3],axis);
        let length = projected[0].hypot(projected[1]).hypot(projected[2]);
        if length < 1e-6 { return Some(0.); }
        axis_cap(new, projected.map(|v| v/length)).map(|cap| cap*length)
    };
    // Two independent lines span a plane. The first keeps its direction,
    // the second uses the remaining tangent.
    if let (Line(a), Plane(n)) = (first.1, result.1) {
        let b = cross(n, a);
        let gains = [axis_gain(old,a),axis_gain(new,b),0.];
        return Some(MoverLimit::Axes { basis: [a,b,n],
            gains: (gains != [0.;3]).then_some(gains),
            caps: [axis_cap(old,a), projected_cap(b), Some(0.)] });
    }
    let (normal, plane, line) = match first.1 {
        Plane(n) => (n, old, projected_cap(n)),
        Line(a) => (a, new, axis_cap(old,a)),
        Full => return old,
    };
    let gain = axis_gain(if matches!(first.1, Plane(_)) { new } else { old }, normal);
    if let Some(MoverLimit::Magnitude(cap)) = plane {
        return Some(MoverLimit::PlaneAndLine { normal, plane: cap, line, line_gain: (gain > 0.).then_some(gain) });
    }
    // Choose the strongest in-plane basis vector to avoid a near-zero
    // projection when one of the original axes is parallel to the normal.
    let source = match plane {
        Some(MoverLimit::Axes { basis, .. }) => basis,
        _ => [[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]],
    };
    let length = |v: [f64;3]| v[0]*v[0]+v[1]*v[1]+v[2]*v[2];
    let b = source.map(|v| cross(normal, v)).into_iter()
        .max_by(|a,b| length(*a).total_cmp(&length(*b)))?;
    let Line(b) = Line(b).normalized()? else { return None };
    let a = cross(b,normal);
    let gains = [axis_gain(plane,a),axis_gain(plane,b),gain];
    Some(MoverLimit::Axes { basis: [a,b,normal],
        gains: (gains != [0.;3]).then_some(gains),
        caps: [axis_cap(plane,a),axis_cap(plane,b),line] })
}

// Only competing movers need ordering. Cache their distance from the start
// of the receipt list; unrelated appends and hash-table growth leave it valid.
#[derive(Default)]
struct MoverOrder {
    world: std::rc::Weak<RefCell<world::World>>,
    epoch: u64,
    ranks: HashMap<String, usize>,
}

impl MoverOrder {
    fn sort(&mut self, ctx: &WorldRef, ids: &mut [String]) {
        if ids.len() < 2 { return; }
        let w = ctx.borrow();
        if !self.world.ptr_eq(&Rc::downgrade(ctx)) || self.epoch != w.order_epoch {
            self.ranks.clear();
            self.world = Rc::downgrade(ctx);
            self.epoch = w.order_epoch;
        }
        if ids.iter().any(|id| !self.ranks.contains_key(id)) {
            self.ranks.retain(|id, _| w.nodes.is_live(id));
            let mut missing: std::collections::HashSet<_> = ids.iter()
                .filter(|id| !self.ranks.contains_key(*id)).map(String::as_str).collect();
            for (offset, id) in w.header_order().rev().enumerate() {
                if missing.remove(id) {
                    self.ranks.insert(id.to_owned(), w.order_len() - offset - 1);
                    if missing.is_empty() { break; }
                }
            }
        }
        ids.sort_unstable_by_key(|id| self.ranks.get(id).copied());
    }
}

fn json_positive_scalar(v: &Json) -> bool {
    if let Some(n) = v.as_f64() {
        return n > 0.0;
    }
    v.get("$number").and_then(Json::as_str) == Some("inf")
}

fn body_velocity_axes(v: &Json) -> Option<MoverAxes> {
    let [x, y, z] = v.get("$vector3")?.as_array()?.as_slice() else { return None };
    MoverAxes::world_axes([x, y, z].map(json_positive_scalar))
}

fn json_finite_vec3(v: &Json) -> Option<[f64; 3]> {
    let arr = v.get("$vector3").and_then(Json::as_array)?;
    if arr.len() != 3 {
        return None;
    }
    let mut out = [0.0; 3];
    for (dst, item) in out.iter_mut().zip(arr) {
        let n = item.as_f64()?;
        if !n.is_finite() || n.abs() >= 1.0e9 {
            return None;
        }
        *dst = n;
    }
    Some(out)
}

fn mover_part(ctx: &WorldRef, id: &str) -> Option<String> {
    let attachment = world::get_property(ctx, id, "Attachment0").ok()?;
    crate::rust_host::frame_phases::local_physics::resolve_attachment_part(
        ctx, attachment.get("$ref")?.as_str()?,
    )
}

// A parent is not a physical connection. Share one lazy rigid-component
// snapshot across all drives, then discard it before the next edit.
struct CharacterAssembly<'a> {
    ctx: &'a WorldRef,
    root: &'a str,
    members: std::cell::OnceCell<Option<Vec<String>>>,
    mass: std::cell::OnceCell<Option<f64>>,
}

impl CharacterAssembly<'_> {
    fn parts(&self) -> Option<&[String]> {
        self.members.get_or_init(|| crate::rust_host::geometry::mass_assembly_members(
            self.ctx, self.root).ok()).as_deref()
    }

    fn contains(&self, part: &str) -> bool {
        part == self.root || self.parts().is_some_and(|parts| parts.iter().any(|p| p == part))
    }

    fn mass(&self) -> Option<f64> {
        *self.mass.get_or_init(|| crate::rust_host::geometry::mass_value_for_members(
            self.ctx, self.root, "AssemblyMass", self.parts()?).ok()?.as_f64()
            .filter(|m| *m > 0.))
    }
}

fn active_character_mover_velocity(
    lua: &Lua,
    ctx: &WorldRef,
    assembly: &CharacterAssembly<'_>,
) -> Option<LimitedTarget> {
    {
        let w = ctx.borrow();
        // Usually there are none: the per-class "first live" cache survives
        // unrelated world changes, unlike the member lists.
        if w.nodes.class_count(&["BodyVelocity"]) == 0
            && w.nodes.class_count(&["LinearVelocity"]) == 0
        {
            return None;
        }
    }
    // Only movers whose part belongs to the character can apply. Find them from the
    // unordered per-class index, then order only competing local candidates.
    let (bv_ids, lv_ids) = {
        let (bv_all, lv_all) = {
            let w = ctx.borrow();
            (
                w.nodes.class_ids_unordered(&["BodyVelocity"]),
                w.nodes.class_ids_unordered(&["LinearVelocity"]),
            )
        };
        let live_parent = |id: &str| {
            let w = ctx.borrow();
            w.nodes.is_live(id).then(|| w.nodes.live_parent(id)).flatten()
        };
        let mut bv_near: Vec<String> = bv_all
            .into_iter()
            .filter(|id| live_parent(id).is_some_and(|part| assembly.contains(&part)))
            .collect();
        let mut lv_near: Vec<String> = lv_all
            .into_iter()
            .filter(|id| {
                live_parent(id).is_some() && mover_part(ctx, id)
                    .is_some_and(|part| assembly.contains(&part))
            })
            .collect();
        if bv_near.len() > 1 || lv_near.len() > 1 {
            let mut order = lua.app_data_mut::<MoverOrder>()?;
            order.sort(ctx, &mut bv_near);
            order.sort(ctx, &mut lv_near);
        }
        (bv_near, lv_near)
    };

    let mut combined = None;
    let mut max_accel = None;
    // Check LinearVelocity constraints first (newest wins).
    // Like all Roblox constraints, LinearVelocity is inactive while Parent is nil.
    for id in lv_ids.iter().rev() {
        if ctx.borrow().nodes.live_parent(id).is_none()
            || world::get_property(ctx, id, "Enabled").ok().and_then(|v| v.as_bool()) == Some(false)
        {
            continue;
        }
        let Some(part) = mover_part(ctx, id) else { continue };
        if let Some((velocity, limit)) = crate::rust_host::frame_phases::local_physics::character_target(
            ctx, id, &part, |other| assembly.contains(other), || assembly.mass(),
        ) {
            let target = combine_mover(combined, velocity);
            max_accel = merge_limit(combined, max_accel, velocity, limit, target);
            combined = Some(target);
            if target.1 == MoverAxes::Full { return Some((target, max_accel)); }
        }
    }

    // Check classic BodyVelocity movers (newest wins).
    for id in bv_ids.iter().rev() {
        // Match the local solver: a disabled legacy servo must not mask
        // an older drive on the same axis or suppress walking.
        let p = world::get_property(ctx, id, "P").ok().and_then(|v| v.as_f64()).unwrap_or(1250.);
        if p <= 0. {
            continue;
        }
        let Ok(force) = world::get_property(ctx, id, "MaxForce") else { continue };
        let Some(axes) = body_velocity_axes(&force) else { continue };
        let limit = assembly.mass()
            .map(|mass| MoverLimit::Axes {
                gains: Some(std::array::from_fn(|i| {
                    if json_positive_scalar(&force["$vector3"][i]) { p/mass } else { 0. }
                })),
                basis: [[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]],
                caps: std::array::from_fn(|i| {
                    let value = &force["$vector3"][i];
                    if !json_positive_scalar(value) { return Some(0.); }
                    value.as_f64().map(|f| f/mass).filter(|a| a.is_finite())
                }),
            });
        let vel = world::get_property(ctx, id, "Velocity")
            .ok()
            .and_then(|v| json_finite_vec3(&v))
            .unwrap_or_default();
        let target = combine_mover(combined, (axes.apply([0.; 3], vel), axes));
        max_accel = merge_limit(combined, max_accel, (vel, axes), limit, target);
        combined = Some(target);
        if target.1 == MoverAxes::Full { return Some((target, max_accel)); }
    }

    combined.map(|target| (target, max_accel))
}

fn vertical_accel(ctx: &WorldRef, assembly: &CharacterAssembly<'_>) -> f64 {
    let center = std::cell::OnceCell::new();
    let center_of_mass = || *center.get_or_init(|| crate::rust_host::geometry::assembly_center_for_members(
        ctx, assembly.root, assembly.parts()?));
    let mut lift = crate::rust_host::frame_phases::local_physics::VerticalLift::default();
    for class in ["BodyForce", "VectorForce", "BodyThrust", "Torque"] {
        let ids = {
            let w = ctx.borrow();
            if w.nodes.class_count(&[class]) == 0 { continue; }
            w.nodes.class_ids_unordered(&[class])
        };
        for id in ids {
            let belongs = |part: &str| assembly.contains(part);
            crate::rust_host::frame_phases::local_physics::accumulate_character_load(
                &mut lift, ctx, &id, class, belongs, center_of_mass,
            );
        }
    }
    let force = lift.force();
    if force == 0. { return 0.; }
    assembly.mass()
        .map(|m| force / m).filter(|a| a.is_finite() && a.abs() <= 1e6).unwrap_or(0.)
}

const ANGULAR_CLASSES: [&str; 4] = ["AngularVelocity", "BodyAngularVelocity", "AlignOrientation", "BodyGyro"];

fn spin_command(ctx: &WorldRef, assembly: &CharacterAssembly<'_>) -> Option<SpinCommand> {
    let mut locks_yaw = false;
    let mut first = None;
    let mut group = Vec::new();
    for class in ANGULAR_CLASSES {
        let ids = {
            let w = ctx.borrow();
            if w.nodes.class_count(&[class]) == 0 { continue; }
            w.nodes.class_ids_unordered(&[class])
        };
        for id in ids {
            let Some((locks, target)) = crate::rust_host::frame_phases::local_physics::character_spin_drive(
                ctx, &id, class, assembly.root, |part| assembly.contains(part),
            ) else { continue };
            locks_yaw |= locks;
            let Some(row) = target else {
                if locks { return Some(SpinCommand { locks_yaw: true, ..Default::default() }); }
                continue;
            };
            if let Some(initial) = &first {
                if group.is_empty() { group.push(SpinRow::clone(initial)); }
                group.push(row);
            } else { first = Some(row); }
        }
    }
    let first = first?;
    let (target, cap) = match first {
        SpinRow::Constraint(target, cap) => (target, cap),
        _ => {
            if group.is_empty() { group.push(first); }
            let target = match group[0] {
                SpinRow::Relative { resolved, .. } | SpinRow::Local { resolved, .. } => resolved,
                _ => [0.;3],
            };
            (target, None)
        }
    };
    // A single unlimited velocity constraint imposes its rate directly,
    // even when the replicated assembly has no mass data yet.
    let direct = matches!(group.as_slice(), [SpinRow::Local { torque: None, .. }]);
    let scale = if group.is_empty() || direct { cap } else { Some(1.) };
    let cost = if let Some(max) = scale {
        let Some(tensor) = assembly.parts().and_then(|parts|
            crate::rust_host::frame_phases::local_physics::motor_cost(ctx, assembly.root, parts, max))
        else { return locks_yaw.then(|| SpinCommand { locks_yaw, ..Default::default() }); };
        Some(tensor)
    } else { None };
    Some(SpinCommand { locks_yaw, target, cost, group })
}

pub(super) fn sync_movers(lua: &Lua, ctx: &WorldRef, strict_queue: bool) -> mlua::Result<()> {
    if replaying_intents(lua) || world::uses_actor_namespace(ctx) {
        return Ok(());
    }
    let Some(state) = lua.app_data_ref::<MoverState>().map(|s| s.0.clone()) else {
        return Ok(());
    };
    let world_key = Rc::as_ptr(ctx) as usize;
    // This runs after every property change. With no mover in the world and
    // none reported before, there is nothing to work out (finding the local
    // character's root alone was a quarter of a property write).
    if !state.borrow().contains_key(&world_key) {
        let world = ctx.borrow();
        if world.nodes.class_count(&["BodyVelocity"]) == 0
            && world.nodes.class_count(&["LinearVelocity"]) == 0
            && world.nodes.class_count(&["BodyForce"]) == 0
            && world.nodes.class_count(&["BodyThrust"]) == 0
            && world.nodes.class_count(&["VectorForce"]) == 0
            && ANGULAR_CLASSES.iter().all(|class| world.nodes.class_count(&[class]) == 0)
        {
            return Ok(());
        }
    }
    let Some((player, character, root)) = local_root(ctx) else {
        state.borrow_mut().remove(&world_key);
        return Ok(());
    };

    let assembly = CharacterAssembly { ctx, root: &root, members: Default::default(), mass: Default::default() };
    let desired = active_character_mover_velocity(lua, ctx, &assembly);
    let lift = vertical_accel(ctx, &assembly);
    let yaw = spin_command(ctx, &assembly);
    let unchanged = {
        let guard = state.borrow();
        match guard.get(&world_key) {
            None => desired.is_none() && lift == 0. && yaw.is_none(),
            Some((prev_root, prev_vel, prev_lift, prev_yaw)) => prev_root == &root
                && *prev_vel == desired && *prev_lift == lift && *prev_yaw == yaw,
        }
    };
    if unchanged {
        return Ok(());
    }

    if !strict_queue && remaining_intents(lua, ctx) == 0 {
        return Ok(());
    }

    queue_intent(
        lua,
        ctx,
        json!({
            "kind": "BodyMoverVelocity",
            "vertical_accel": lift,
            "yaw_driven": yaw.as_ref().is_some_and(|s| s.locks_yaw),
            "motor_spin": yaw.as_ref().map(|s| s.target),
            "motor_cost": yaw.as_ref().and_then(|s| s.cost),
            "motor_group": yaw.as_ref().filter(|s| !s.group.is_empty()).map(|s| &s.group),
            "root_id": root,
            "player_id": player,
            "character_id": character,
            "velocity": desired.map(|((v, _), _)| v),
            "mover_axes": desired.map(|((_, axes), _)| axes),
            "mover_max_accel": desired.and_then(|(_, limit)| limit),
        }),
    )?;

    let mut guard = state.borrow_mut();
    if desired.is_some() || lift != 0. || yaw.is_some() {
        guard.insert(world_key, (root, desired, lift, yaw));
    } else {
        guard.remove(&world_key);
    }
    Ok(())
}

fn is_mover_or_attachment(ctx: &WorldRef, id: &str) -> bool {
    let w = ctx.borrow();
    matches!(
        w.nodes.class_name(id),
        Some("BodyVelocity" | "LinearVelocity" | "Attachment")
    )
}

fn set_mover_property(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
    value: Value,
) -> mlua::Result<bool> {
    let node_class = {
        let w = ctx.borrow();
        match w.nodes.class_name(id) {
            Some("BodyVelocity") => "BodyVelocity",
            Some("LinearVelocity") => "LinearVelocity",
            _ => return Ok(false),
        }
    };

    let valid_for_class = match (node_class, key) {
        ("BodyVelocity", "Velocity" | "MaxForce" | "P") => true,
        (
            "LinearVelocity",
            "VectorVelocity"
            | "MaxForce"
            | "MaxAxesForce"
            | "MaxPlanarAxesForce"
            | "ForceLimitsEnabled"
            | "ForceLimitMode"
            | "VelocityConstraintMode"
            | "LineDirection"
            | "LineVelocity"
            | "PlaneVelocity"
            | "Enabled"
            | "Attachment0"
            | "Attachment1"
            | "RelativeTo"
            | "PrimaryTangentAxis"
            | "SecondaryTangentAxis",
        ) => true,
        _ => false,
    };
    if !valid_for_class {
        return Ok(false);
    }

    // Validate value shapes cleanly (allowing math.huge / 9e9 on MaxForce & MaxAxesForce!).
    let json_val = match (node_class, key) {
        ("BodyVelocity", "Velocity") | ("LinearVelocity", "VectorVelocity" | "LineDirection"
            | "PrimaryTangentAxis" | "SecondaryTangentAxis") => {
            let v = vector(&value, key)?;
            json!({"$vector3": v})
        }
        ("BodyVelocity", "MaxForce") | ("LinearVelocity", "MaxAxesForce") => {
            let Value::Vector(v) = &value else {
                return Err(err(format!("{key} expects a Vector3")));
            };
            let comps = [v.x() as f64, v.y() as f64, v.z() as f64];
            if comps.iter().any(|c| c.is_nan()) {
                return Err(err(format!("{key} components must not be NaN")));
            }
            values::to_json(lua, &value)?
        }
        ("LinearVelocity", "MaxForce") => {
            let n = match value {
                Value::Number(n) => n,
                Value::Integer(n) => n as f64,
                _ => return Err(err("MaxForce must be a number")),
            };
            if n.is_nan() {
                return Err(err("MaxForce must not be NaN"));
            }
            values::to_json(lua, &value)?
        }
        ("LinearVelocity", "LineVelocity") => {
            let n = match value {
                Value::Number(n) => n,
                Value::Integer(n) => n as f64,
                _ => return Err(err("LineVelocity must be a number")),
            };
            if !n.is_finite() || n.abs() >= 1.0e9 {
                return Err(err("LineVelocity must be finite and bounded"));
            }
            json!(n)
        }
        ("LinearVelocity", "Enabled" | "ForceLimitsEnabled") => {
            let Value::Boolean(b) = value else {
                return Err(err(format!("{key} must be a boolean")));
            };
            json!(b)
        }
        ("BodyVelocity", "P") => {
            let n = match value {
                Value::Number(n) => n,
                Value::Integer(n) => n as f64,
                _ => return Err(err("P must be a number")),
            };
            if !n.is_finite() { return Err(err("P must be finite")); }
            json!(n)
        }
        ("LinearVelocity", "Attachment0" | "Attachment1") => match &value {
            Value::Nil => Json::Null,
            _ => {
                let target_id = world::instance_id(&value)
                    .filter(|_| world::instance_belongs_to(&value, ctx))
                    .ok_or_else(|| err(format!("{key} expects an Attachment or nil")))?;
                if !world::is_a(ctx, &target_id, "Attachment") {
                    return Err(err(format!("{key} expects an Attachment")));
                }
                json!({"$ref": target_id})
            }
        },
        _ => values::to_json(lua, &value)?,
    };

    world::set_property(lua, ctx, id, key, json_val)?;
    sync_movers(lua, ctx, true)?;
    Ok(true)
}

fn set_mover_parent(lua: &Lua, ctx: &WorldRef, id: &str, value: Value) -> mlua::Result<bool> {
    if !is_mover_or_attachment(ctx, id) {
        return Ok(false);
    }
    let json_val = match &value {
        Value::Nil => Json::Null,
        _ => values::to_json(lua, &value)?,
    };
    world::set_property(lua, ctx, id, "Parent", json_val)?;
    sync_movers(lua, ctx, true)?;
    Ok(true)
}

pub(super) fn install(lua: &Lua, ctx: &WorldRef) {
    if lua.app_data_ref::<MoverState>().is_none() {
        lua.set_app_data(MoverState::default());
        lua.set_app_data(MoverOrder::default());
    }
    for key in [
        "P",
        "Velocity",
        "MaxForce",
        "MaxAxesForce",
        "MaxPlanarAxesForce",
        "ForceLimitsEnabled",
        "ForceLimitMode",
        "VelocityConstraintMode",
        "VectorVelocity",
        "LineDirection",
        "LineVelocity",
        "PlaneVelocity",
        "Enabled",
        "Attachment0",
        "Attachment1",
        "RelativeTo",
        "PrimaryTangentAxis",
        "SecondaryTangentAxis",
    ] {
        world::register_keyed_setter(ctx, key, set_mover_property);
    }
    world::register_setter(ctx, "Parent", set_mover_parent);
}
