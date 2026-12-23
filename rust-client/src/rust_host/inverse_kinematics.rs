//! Public IKControl queries and an animator pass for articulated rigs.
//! Work on a temporary pose; joint_animation commits it with the other channels.
use super::*;
use movement::{compose as mul, inverse as inv};
use std::collections::HashMap;
type Point = [f64; 3];
type Pose = CFrameValue;
type Poses = BTreeMap<String, Pose>;
const MAX_CONTROLS: usize = 128;
const MAX_LINKS: usize = 128;
const EPS: f64 = 1e-8;

#[derive(Default)]
pub(super) struct Results {
    controls: HashMap<String, Solved>,
    rest: Poses,
}
impl Results {
    pub(super) fn scale(&mut self, ids: &[String], ratio: f64) {
        if !self.rest.is_empty() {
            for id in ids {
                if let Some(rest) = self.rest.get_mut(id) {
                    rest.position = rest.position.map(|v| v * ratio);
                }
            }
        }
        // Cached nodes and smoothed targets are in pre-scale world space.
        self.controls.retain(|id, s| !ids.iter().any(|node| node == id
            || node == &s.root || node == &s.end || node == &s.target));
    }

    pub(super) fn rest(&self, id: &str) -> Option<Pose> {
        self.rest.get(id).cloned()
    }
}
struct Solved {
    topology: u64,
    // Child IDs index the immutable links in this solution's rig.
    path: Rc<[Box<str>]>,
    mode: u64,
    rig: Rc<Rig>,
    root: String,
    end: String,
    target: String,
    nodes: Vec<Pose>,
    raw: Pose,
    smooth: Pose,
    velocity: [f64; 7],
    time: f64,
}
struct Link {
    joint: Rc<str>,
    parent: String,
    bone: bool,
    socket: bool,
    // CachedRig guards parentage and references. Keep only the ordered
    // path, never a snapshot of the frames or animated transforms.
    mounts: Box<[Mount]>,
    driving: usize,
}
#[derive(PartialEq)]
struct Mount {
    id: Box<str>,
    bone: bool,
}

fn mount_offset(ctx: &WorldRef, path: &[Mount], batch: Option<(&Store, &Poses)>) -> Option<Pose> {
    let mut offset = identity();
    for mount in path {
        let mut frame = read(ctx, &mount.id, "CFrame")?;
        if mount.bone {
            let (store, desired) = batch?;
            frame = mul(&frame, &pending_pose(ctx, &mount.id, store, desired)?);
        }
        offset = mul(&frame, &offset);
        if !valid(&offset) { return None; }
    }
    Some(offset)
}
// Compute this reverse index only for IK or explicit part targets. The
// animator cache already invalidates it on hierarchy or joint endpoint edits.
pub(super) struct Links(HashMap<String, Option<Link>>);
fn reference(ctx: &WorldRef, id: &str, key: &str) -> Option<String> {
    let id = world::ref_id(&world::get_property(ctx, id, key).ok()?)?;
    ctx.borrow().nodes.is_live(&id).then_some(id)
}
fn read(ctx: &WorldRef, id: &str, key: &str) -> Option<Pose> {
    let value = world::get_property(ctx, id, key).ok()?;
    let cf = movement::cframe_from_json_lenient(&value).ok()?;
    valid(&cf).then_some(cf)
}
fn valid(cf: &Pose) -> bool {
    cf.rotation_known
        && cf.position.iter().all(|v| v.is_finite() && v.abs() <= 1e8)
        && cf
            .rotation
            .iter()
            .all(|v| v.is_finite() && v.abs() <= 1.001)
}
fn truth(ctx: &WorldRef, id: &str, key: &str) -> bool {
    world::get_property(ctx, id, key)
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}
fn number(ctx: &WorldRef, id: &str, key: &str, fallback: f64) -> f64 {
    world::get_property(ctx, id, key)
        .ok()
        .and_then(|v| v.as_f64())
        .filter(|n| n.is_finite())
        .unwrap_or(fallback)
}
fn parent(ctx: &WorldRef, id: &str) -> Option<String> {
    ctx.borrow().nodes.live_parent(id)
}
fn links(ctx: &WorldRef, rig: &Rig) -> Links {
    let mut map = HashMap::<String, Option<Link>>::new();
    for id in rig.bindings.values().flat_map(|row| row.values()).flatten() {
        let bone = world::is_a(ctx, id, "Bone");
        let socket = world::is_a(ctx, id, "AnimationConstraint");
        let mut mounts = Vec::new();
        let mut driving = 0;
        let (a, b) = if bone {
            let owner = parent(ctx, id).map(|p| bone_parent(ctx, p, |node| {
                mounts.push(Mount { id: node.into(), bone: false });
            }));
            // If traversal falls back to the immediate parent, its world
            // frame already includes every mount visited on that walk.
            if mounts.first().is_some_and(|m| Some(&*m.id) == owner.as_deref()) {
                mounts.clear();
            }
            (owner, Some(id.to_string()))
        } else if socket {
            let mut endpoint = |key, driver| {
                socket_endpoint(ctx, reference(ctx, id, key)?, driver, |node, bone| {
                    mounts.push(Mount { id: node.into(), bone });
                    if driver { driving += 1; }
                    Some(())
                })
            };
            (endpoint("Attachment0", true), endpoint("Attachment1", false))
        } else {
            (reference(ctx, id, "Part0"), reference(ctx, id, "Part1"))
        };
        let (Some(parent), Some(child)) = (a, b) else {
            continue;
        };
        let link = Link {
            parent,
            joint: id.clone(),
            bone,
            socket,
            mounts: mounts.into_boxed_slice(),
            driving,
        };
        // A socket may have both a bone path and a body path. Only two
        // distinct incoming joints make a parent ambiguous.
        map.entry(child)
            .and_modify(|entry| {
                if entry.as_ref().is_some_and(|l| l.joint != *id) {
                    *entry = None
                }
            })
            .or_insert(Some(link));
    }
    Links(map)
}

pub(super) fn incoming<'a>(ctx: &WorldRef, rig: &'a Rig, id: &str) -> Option<&'a Rc<str>> {
    let map = &rig.ik_links.get_or_init(|| links(ctx, rig)).0;
    Some(&map.get(id)?.as_ref()?.joint)
}

fn animator(ctx: &WorldRef, id: &str) -> Option<String> {
    let controller = parent(ctx, id)?;
    if !matches!(
        ctx.borrow().nodes.class_name(&controller),
        Some("Humanoid" | "AnimationController")
    ) {
        return None;
    }
    world::children(ctx, &controller)
        .into_iter()
        .find(|child| world::is_a(ctx, child, "Animator"))
}

struct Segment<'a> {
    link: &'a Link,
    child: &'a str,
    c0: Pose,
    c1: Pose,
    base: Pose,
}
struct Chain<'a> {
    root: String,
    end: String,
    target: String,
    // Includes the offset to an optional Attachment selected as the end.
    grip: Pose,
    root_joint: Option<Segment<'a>>,
    joints: Vec<Segment<'a>>,
    nodes: Vec<Pose>,
}
// The pose batch has not been committed yet. Include this frame's animation
// and pending releases, but preserve intervening script edits.
fn pending_pose(ctx: &WorldRef, id: &str, store: &Store, desired: &Poses) -> Option<Pose> {
    if let Some(v) = desired.get(id) {
        return Some(v.clone());
    }
    let prev = &store.animation_poses;
    if prev.owned.binary_search_by(|(key, _)| key.as_str().cmp(id))
        .is_ok_and(|i| current_is(ctx, id, &prev.owned[i].1))
    {
        return Some(prev.ik.rest(id).unwrap_or_else(identity));
    }
    read(ctx, id, "Transform")
}

fn socket_offset(ctx: &WorldRef, id: String, batch: Option<(&Store, &Poses)>) -> Option<(String, Pose)> {
    attachment_offset(ctx, id, batch, false)
}

fn attachment_offset(
    ctx: &WorldRef,
    id: String,
    batch: Option<(&Store, &Poses)>,
    allow_model: bool,
) -> Option<(String, Pose)> {
    let mut offset = identity();
    let owner = attachment_owner(ctx, id, batch.is_none(), allow_model, |node, bone| {
        let mut frame = read(ctx, node, "CFrame")?;
        if bone {
            let (store, desired) = batch?;
            frame = mul(&frame, &pending_pose(ctx, node, store, desired)?);
        }
        offset = mul(&frame, &offset);
        valid(&offset).then_some(())
    })?;
    Some((owner, offset))
}

// A fixed mount is not an animation channel. Find its driver first, then
// read only the sockets on that path, not every sibling accessory.
fn rigid_driver(
    ctx: &WorldRef,
    start: &str,
    index: &HashMap<String, Option<Link>>,
    chain_root: Option<&str>,
    batch: (&Store, &Poses),
) -> Option<(String, Pose)> {
    use crate::rust_host::joint_graph::{Graph, Scope};
    const FIXED: &[&str] = &["Weld", "ManualWeld", "WeldConstraint", "Snap", "Glue", "ManualGlue", "RigidConstraint"];
    if !world::is_a(ctx, start, "BasePart") || truth(ctx, start, "Anchored")
        || ctx.borrow().nodes.class_count(FIXED) == 0
    {
        return None;
    }
    let graph = Graph::build(ctx, Scope::Rigid).ok()?;
    let mut queue = std::collections::VecDeque::new();
    let mut path = HashMap::new();
    let mut current = start;
    let mut budget = MAX_LINKS * 4;
    loop {
        let slots = graph.incident.get(current)?;
        budget = budget.checked_sub(slots.len())?;
        for &slot in slots {
            let edge = &graph.edges[slot];
            if !edge.active || !FIXED.contains(&edge.class.as_str()) {
                continue;
            }
            let next = if edge.a.as_deref() == Some(current) { edge.b.as_deref()? } else { edge.a.as_deref()? };
            if next == start || path.contains_key(next) {
                continue;
            }
            // The rigid graph connects bodies, but the driving socket can
            // move independently on a bone, even on an anchored body.
            let bone = if edge.class == "RigidConstraint" {
                let key = if edge.a.as_deref() == Some(next) { "Attachment0" } else { "Attachment1" };
                socket_offset(ctx, reference(ctx, &edge.id, key)?, None)
                    .filter(|(id, _)| id != next && (chain_root == Some(id.as_str())
                        || index.get(id).is_some_and(Option::is_some)))
            } else {
                None
            };
            let at_root = chain_root == Some(next);
            if bone.is_none() && !at_root && truth(ctx, next, "Anchored") {
                continue;
            }
            path.insert(next, (current, slot));
            if bone.is_some() || at_root || index.get(next).is_some_and(Option::is_some) {
                let mut cursor = next;
                let mut anchor = next;
                let mut offset = identity();
                while cursor != start {
                    let &(child, slot) = path.get(cursor)?;
                    let joint = &graph.edges[slot];
                    if joint.class == "RigidConstraint" {
                        if anchor != cursor {
                            let base = movement::spatial_frame(ctx, anchor)?;
                            let frame = movement::spatial_frame(ctx, cursor)?;
                            offset = mul(&offset, &mul(&inv(&base), &frame));
                        }
                        let socket = |key| socket_offset(ctx, reference(ctx, &joint.id, key)?, Some(batch));
                        let (from, to) = if joint.a.as_deref() == Some(cursor) {
                            ("Attachment0", "Attachment1")
                        } else {
                            ("Attachment1", "Attachment0")
                        };
                        let a = match &bone {
                            Some((_, frame)) if cursor == next => frame.clone(),
                            _ => socket(from)?.1,
                        };
                        let rel = mul(&a, &inv(&socket(to)?.1));
                        offset = mul(&offset, &rel);
                        anchor = child;
                    }
                    cursor = child;
                }
                if anchor != start {
                    let base = movement::spatial_frame(ctx, anchor)?;
                    let frame = movement::spatial_frame(ctx, start)?;
                    offset = mul(&offset, &mul(&inv(&base), &frame));
                }
                return valid(&offset).then(|| (bone.map_or_else(|| next.to_owned(), |b| b.0), offset));
            }
            queue.push_back(next);
        }
        current = queue.pop_front()?;
    }
}

// A target, pole or chain parent can sit on a separate animated branch.
// Resolve its entire bone path before the batch is written to the world.
fn part_pose(ctx: &WorldRef, id: &str, rig: &Rig, store: &Store, desired: &Poses) -> Option<Pose> {
    let index = &rig.ik_links.get_or_init(|| links(ctx, rig)).0;
    let (mut owner, mut local) = if world::is_a(ctx, id, "Attachment") {
        let Some(pair) = attachment_offset(ctx, id.to_owned(), Some((store, desired)), true) else {
            // Nonstandard ancestry can still have a readable world frame.
            return movement::animated_frame(ctx, id, |node| pending_pose(ctx, node, store, desired))
                .filter(valid);
        };
        // Workspace and WorldModel are identity frames for attachments,
        // not ordinary models with a spatial pivot.
        if world::is_a(ctx, &pair.0, "WorldRoot") {
            return Some(pair.1);
        }
        pair
    } else {
        (id.to_owned(), identity())
    };
    // Traverse the uncommitted motor batch as well as local bones. Stop at
    // a fixed body or a joint which doesn't drive its child kinematically.
    let mut seen = HashSet::new();
    loop {
        if !index.contains_key(&owner) {
            // A model's published pivot still contains the last motor pose.
            // Fold in PivotOffset before following the pending primary part.
            if world::is_a(ctx, &owner, "Model") && !world::is_a(ctx, &owner, "WorldRoot") {
                let Some(part) = reference(ctx, &owner, "PrimaryPart") else { break };
                if !world::is_a(ctx, &part, "BasePart") {
                    return None;
                }
                local = mul(&read(ctx, &part, "PivotOffset")?, &local);
                owner = part;
                continue;
            }
            let Some((driver, offset)) = rigid_driver(ctx, &owner, index, None, (store, desired)) else { break };
            local = mul(&offset, &local);
            owner = driver;
        }
        let Some((child, Some(link))) = index.get_key_value(&owner) else { break };
        if !link.bone && (truth(ctx, &owner, "Anchored")
            || !truth(ctx, &link.joint, "Enabled")
            || (link.socket && !truth(ctx, &link.joint, "IsKinematic"))) {
            break;
        }
        if seen.len() >= MAX_LINKS || !seen.insert(owner.clone()) {
            return None;
        }
        let segment = Segment::new(ctx, child, link, store, desired)?;
        local = mul(&segment.relative(), &local);
        owner = link.parent.clone();
    }
    let base = movement::spatial_frame(ctx, &owner)?;
    Some(mul(&base, &local)).filter(valid)
}
impl<'a> Segment<'a> {
    fn new(ctx: &WorldRef, child: &'a str, link: &'a Link, store: &Store, desired: &Poses) -> Option<Self> {
        let id = &*link.joint;
        if !link.bone && !truth(ctx, id, "Enabled") {
            return None;
        }
        let (c0, c1) = if link.bone {
            let mut frame = read(ctx, id, "CFrame")?;
            if !link.mounts.is_empty() {
                frame = mul(&mount_offset(ctx, &link.mounts, None)?, &frame);
            }
            (frame, identity())
        } else if link.socket {
            let (a, b) = link.mounts.split_at(link.driving);
            (mount_offset(ctx, a, None)?, mount_offset(ctx, b, Some((store, desired)))?)
        } else {
            (read(ctx, id, "C0")?, read(ctx, id, "C1")?)
        };
        let base = pending_pose(ctx, id, store, desired).unwrap_or_else(identity);
        Some(Self { link, child, c0, c1, base })
    }
    fn relative(&self) -> Pose {
        mul(&mul(&self.c0, &self.base), &inv(&self.c1))
    }
    fn transform(&self, relative: &Pose) -> Pose {
        mul(&mul(&inv(&self.c0), relative), &self.c1).to_f32()
    }
}
fn resolve<'a>(
    ctx: &WorldRef,
    id: &str,
    rig: &'a Rig,
    store: &Store,
    desired: &Poses,
) -> Option<Chain<'a>> {
    let root = reference(ctx, id, "ChainRoot")?;
    let end = reference(ctx, id, "EndEffector")?;
    let target = reference(ctx, id, "Target")?;
    if !world::is_a(ctx, &root, "BasePart") && !world::is_a(ctx, &root, "Bone") {
        return None;
    }
    let index = &rig.ik_links.get_or_init(|| links(ctx, rig)).0;
    let mut current = end.clone();
    let mut grip = read(ctx, id, "EndEffectorOffset").unwrap_or_else(identity);
    if world::is_a(ctx, &end, "Attachment") && !world::is_a(ctx, &end, "Bone") {
        let (owner, offset) = socket_offset(ctx, current, None)?;
        current = owner;
        grip = mul(&offset, &grip);
    } else if world::is_a(ctx, &end, "Motor6D") {
        current = reference(ctx, &end, "Part1")?;
    }
    // A rigid accessory contributes a grip offset, not another movable
    // joint. Compose it outside the local attachment and user offsets.
    if current != root && !index.contains_key(&current) {
        let (driver, mount) = rigid_driver(ctx, &current, index, Some(&root), (store, desired))?;
        current = driver;
        grip = mul(&mount, &grip);
    }
    let mut joints = Vec::new();
    while current != root {
        if joints.len() >= MAX_LINKS {
            return None;
        }
        let (child, entry) = index.get_key_value(&current)?;
        let link = entry.as_ref()?;
        let mut segment = Segment::new(ctx, child, link, store, desired)?;
        current = link.parent.clone();
        // Part0 may be mounted on a rigid extension of the preceding
        // joint. Fold that extension into C0 for both solving and writeback.
        if current != root && !index.contains_key(&current) {
            let (driver, mount) = rigid_driver(ctx, &current, index, Some(&root), (store, desired))?;
            segment.c0 = mul(&mount, &segment.c0);
            current = driver;
        }
        joints.push(segment);
    }
    let root_joint = index
        .get_key_value(&root)
        .and_then(|(child, entry)| Segment::new(ctx, child, entry.as_ref()?, store, desired));
    if joints.is_empty() && root_joint.is_none() {
        return None;
    }
    let root_pose = if let Some(s) = &root_joint {
        mul(&part_pose(ctx, &s.link.parent, rig, store, desired)?, &s.relative())
    } else {
        part_pose(ctx, &root, rig, store, desired)?
    };
    joints.reverse();
    let mut nodes = Vec::with_capacity(joints.len() + 1);
    nodes.push(root_pose);
    for segment in &joints {
        let next = mul(nodes.last()?, &segment.relative());
        if !valid(&next) {
            return None;
        }
        nodes.push(next);
    }
    Some(Chain {
        root,
        end,
        target,
        grip,
        root_joint,
        joints,
        nodes,
    })
}

fn sub(a: Point, b: Point) -> Point {
    std::array::from_fn(|i| a[i] - b[i])
}
fn step(a: Point, d: Point, t: f64) -> Point {
    std::array::from_fn(|i| a[i] + d[i] * t)
}
fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn length(a: Point) -> f64 {
    dot(a, a).sqrt()
}
fn unit(a: Point, fallback: Point) -> Point {
    let d = length(a);
    if d > EPS {
        a.map(|v| v / d)
    } else {
        fallback
    }
}
fn perpendicular(axis: Point) -> Point {
    let v = if axis[1].abs() < 0.9 {
        [0., 1., 0.]
    } else {
        [1., 0., 0.]
    };
    unit(step(v, axis, -dot(v, axis)), [0., 0., 1.])
}
fn direction(axis: Point, hint: Point) -> Point {
    unit(step(hint, axis, -dot(hint, axis)), perpendicular(axis))
}
fn turn(cf: &mut Pose, a: Point, b: Point) {
    if length(a) <= EPS || length(b) <= EPS {
        return;
    }
    let a = unit(a, [1., 0., 0.]);
    let b = unit(b, a);
    let w = 1. + dot(a, b);
    let axis = if w < 1e-10 {
        perpendicular(a)
    } else {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    if let Ok(q) = cframe::quat_unit([axis[0], axis[1], axis[2], w]) {
        let rot = Pose::new([0.; 3], cframe::quat_matrix(q));
        cf.rotation = mul(&rot, cf).rotation;
    }
}
fn aim_grip(tip: &Pose, grip: &Pose, goal: Point) -> Pose {
    let mut turned = tip.clone();
    let forward = unit([-grip.rotation[2], -grip.rotation[5], -grip.rotation[8]], [0., 0., -1.]);
    let offset = sub(grip.position, tip.position);
    let to_goal = sub(goal, tip.position);
    // The grip rotates around the tip. Intersect its forward ray with
    // the sphere swept by the goal in tip space, then rotate that hit
    // onto the goal. For a ray crossing twice prefer the smaller turn.
    let along = dot(offset, forward);
    let lateral = step(offset, forward, -along);
    let d2 = dot(to_goal, to_goal) - dot(lateral, lateral);
    if d2 >= 0. && d2.sqrt() > along {
        let d = d2.sqrt();
        let z = if -d > along && dot(forward, to_goal) < 0. { -d } else { d };
        turn(&mut turned, step(lateral, forward, z), to_goal);
    } else {
        // No forward intersection: point the closest point of the ray
        // toward the target without moving the joint.
        turn(&mut turned, step(lateral, forward, along.max(0.)), to_goal);
    }
    turned
}
fn blend_pose(a: &Pose, b: &Pose, t: f64) -> Option<Pose> {
    if t <= 0. {
        return Some(a.clone());
    }
    if t >= 1. {
        return Some(b.clone());
    }
    Some(Pose::new(
        step(a.position, sub(b.position, a.position), t),
        cframe::slerp(a.rotation, b.rotation, t).ok()?,
    ))
}

// Closed-form critically damped spring. Align quaternion hemispheres so
// a turn through 180 degrees does not take the long way around.
fn smooth(
    previous: Option<&Solved>,
    target: &Pose,
    clock: f64,
    time: f64,
) -> Option<(Pose, [f64; 7])> {
    let Some(prev) = previous.filter(|_| time > EPS) else {
        return Some((target.clone(), [0.; 7]));
    };
    let dt = (clock - prev.time).max(0.);
    let w = 2. / time.max(1e-5);
    if w * dt > 50. {
        return Some((target.clone(), [0.; 7]));
    }
    let decay = (-w * dt).exp();
    let p = cframe::matrix_quat(prev.smooth.rotation).ok()?;
    let mut q = cframe::matrix_quat(target.rotation).ok()?;
    if p.iter().zip(q).map(|(a, b)| *a * b).sum::<f64>() < 0. {
        q = q.map(|v| -v)
    }
    let mut vel = prev.velocity;
    let mut evolve = |i: usize, x: f64, y: f64| {
        let delta = x - y;
        let v = vel[i] + w * delta;
        vel[i] = (vel[i] - w * v * dt) * decay;
        y + (delta + v * dt) * decay
    };
    let position = std::array::from_fn(|i| evolve(i, prev.smooth.position[i], target.position[i]));
    let rotation = cframe::quat_matrix(
        cframe::quat_unit(std::array::from_fn(|i| evolve(i + 3, p[i], q[i]))).ok()?,
    );
    Some((Pose::new(position, rotation), vel))
}
fn lengths(nodes: &[Pose]) -> Vec<f64> {
    nodes
        .windows(2)
        .map(|pair| length(sub(pair[1].position, pair[0].position)))
        .collect()
}

// Near a straight or folded chain the iterative solve can stall. Project
// its joint hints onto feasible triangles, keeping the remaining links
// within reach of the target at every step.
fn finish_reach(points: &mut [Point], size: &[f64], target: Point, bend: Point) {
    let mut suffix = Vec::with_capacity(size.len());
    let (mut total, mut longest) = (0., 0_f64);
    for &len in size.iter().rev() {
        suffix.push(((2. * longest - total).max(0.), total));
        total += len;
        longest = longest.max(len);
    }
    for (i, (&len, (min, max))) in size.iter().zip(suffix.into_iter().rev()).enumerate() {
        let start = points[i];
        let hint = sub(points[i + 1], start);
        let goal = sub(target, start);
        let d = length(goal);
        let dir = if d <= EPS || len <= EPS {
            unit(hint, bend)
        } else {
            let axis = unit(goal, bend);
            let low = min.max((d - len).abs());
            let high = max.min(d + len);
            let radius = length(sub(points[i + 1], target)).max(low).min(high);
            let cosine = ((d*d + len*len - radius*radius) / (2.*d*len)).clamp(-1., 1.);
            let side = unit(step(hint, axis, -dot(hint, axis)), direction(axis, bend));
            step(axis.map(|v| v * cosine), side, (1. - cosine*cosine).sqrt())
        };
        points[i + 1] = step(start, dir, len);
    }
}

// Preserve the length of every link. Two-segment limbs have an exact
// solution. Use bounded forward/backward passes for longer spines and tails.
fn positions(nodes: &[Pose], target: Point, pole: Option<Point>) -> Vec<Point> {
    let mut points: Vec<_> = nodes.iter().map(|n| n.position).collect();
    let last = points.len() - 1;
    if last == 0 {
        return points;
    }
    let size = lengths(nodes);
    let total = size.iter().sum::<f64>();
    let origin = points[0];
    let goal = sub(target, origin);
    let d = length(goal);
    let axis = unit(goal, unit(sub(points[last], origin), [1., 0., 0.]));
    if d >= total - EPS || last == 1 {
        for i in 0..last {
            points[i + 1] = step(points[i], axis, size[i]);
        }
        return points;
    }
    let bend = direction(axis, sub(pole.unwrap_or(points[1]), origin));
    if last == 2 {
        let (a, b) = (size[0], size[1]);
        let reach = d.max((a - b).abs());
        let along = if reach > EPS {
            (a * a - b * b + reach * reach) / (2. * reach)
        } else {
            0.
        };
        let height = (a * a - along * along).max(0.).sqrt();
        points[1] = step(step(origin, axis, along), bend, height);
        points[2] = step(origin, axis, reach);
        return points;
    }
    let longest = size.iter().copied().fold(0., f64::max);
    let inner = 2. * longest - total;
    if inner > 0. && d <= inner {
        for (i, &len) in size.iter().enumerate() {
            points[i + 1] = step(points[i], axis, if len == longest { len } else { -len });
        }
        return points;
    }
    // Seed a bend when the initial pose is perfectly straight. Otherwise
    // a target inside the reach sphere on that axis is a singular pose.
    if pole.is_some()
        || points.iter().all(|p| {
            let v = sub(*p, origin);
            length(step(v, axis, -dot(v, axis))) < 1e-5
        })
    {
        let mut dist = 0.;
        for i in 1..last {
            dist += size[i - 1];
            let f = dist / total;
            points[i] = step(
                step(origin, goal, f),
                bend,
                total * 0.35 * (f * std::f64::consts::PI).sin(),
            );
        }
    }

    for _ in 0..20 {
        points[last] = target;
        for i in (0..last).rev() {
            points[i] = step(
                points[i + 1],
                unit(sub(points[i], points[i + 1]), bend),
                size[i],
            );
        }
        points[0] = origin;
        for i in 0..last {
            points[i + 1] = step(
                points[i],
                unit(sub(points[i + 1], points[i]), axis),
                size[i],
            );
        }
        if length(sub(points[last], target)) < 1e-5 {
            return points;
        }
    }
    finish_reach(&mut points, &size, target, bend);
    points
}

struct Shoulder {
    base: Pose,
    cone: Option<f64>,
    twist: Option<(f64, f64)>,
}

impl Shoulder {
    // Rotating about the shoulder-to-wrist line preserves the endpoint.
    // In socket coordinates q(t) = q*cos(t/2) + p*sin(t/2). Swing depends
    // on w²+x², while twist is twice atan2(x,w). The closest legal swivel
    // to the preferred pole is either zero or one of the limit crossings.
    fn swivel(&self, pose: &mut Pose, axis: Point) -> Option<f64> {
        if self.cone.is_none() && self.twist.is_none() { return Some(0.); }
        let inverse = inv(&self.base);
        let local = mul(&inverse, pose);
        let [x,y,z,w] = cframe::matrix_quat(local.rotation).ok()?;
        let row = |i| dot(axis, [inverse.rotation[i],inverse.rotation[i+1],inverse.rotation[i+2]]);
        // Model frames carry f32 roundoff. The half-angle coefficients
        // need a unit axis, especially when zero swing requires w²+x²=1.
        let [u,v,r] = unit([row(0),row(3),row(6)], [1.,0.,0.]);
        let px = u*w + v*z - r*y;
        let pw = -u*x - v*y - r*z;
        let min = self.cone.map_or(0., |limit| (limit*0.5).cos().powi(2));
        let legal = |angle: f64| {
            let (s,c) = (angle*0.5).sin_cos();
            let (a,b) = (x*c + px*s, w*c + pw*s);
            if a*a + b*b < min - 1e-8 { return false; }
            self.twist.is_none_or(|(lo,hi)| {
                let twist = (2.*a*b).atan2(b*b-a*a);
                twist >= lo - EPS && twist <= hi + EPS
            })
        };
        if legal(0.) { return Some(0.); }
        let mut best = f64::INFINITY;
        let mut check = |t: f64| {
            let t = t.sin().atan2(t.cos());
            if t.abs() < best.abs() && legal(t) { best = t; }
        };
        if self.cone.is_some() {
            let (a,b) = (x*x+w*w, px*px+pw*pw);
            let (c,s) = ((a-b)*0.5, x*px+w*pw);
            let phase = s.atan2(c);
            let width = ((min-(a+b)*0.5)/c.hypot(s).max(EPS)).clamp(-1.,1.).acos();
            check(phase-width);
            check(phase+width);
        }
        if let Some((lo,hi)) = self.twist {
            for stop in [lo,hi] {
                let (s,c) = (stop*0.5).sin_cos();
                check(2.*(w*s-x*c).atan2(px*c-pw*s));
            }
        }
        if !best.is_finite() { return None; }
        let (s,c) = (best*0.5).sin_cos();
        let rotation = Pose::new([0.;3], cframe::quat_matrix([axis[0]*s,axis[1]*s,axis[2]*s,c]));
        pose.rotation = mul(&rotation, pose).rotation;
        Some(best.abs())
    }
}

// With a free shoulder the elbow angle determines reach. In the hinge
// frame the wrist travels on a circle around X, so squared reach is
// constant + cosine*cos(angle) + sine*sin(angle). Check both solutions
// and the allowed endpoints before orienting the arm toward the target.
fn hinged_reach(nodes: &mut [Pose], a: &Pose, b: &Pose, wrist: &Segment<'_>,
    bounds: (f64, f64), goal: Point, pole: Option<Point>, socket: Option<&Shoulder>) {
    let origin = nodes[0].position;
    let target = sub(goal, origin);
    let radius = length(target);
    let u = inv(a).position.map(|v| -v);
    let v = mul(&inv(b), &wrist.c0).position;
    let cosine = 2. * (u[1]*v[1] + u[2]*v[2]);
    let sine = 2. * (u[2]*v[1] - u[1]*v[2]);
    let amplitude = cosine.hypot(sine);
    if amplitude < EPS { return; }
    let phase = sine.atan2(cosine);
    let constant = dot(u,u) + dot(v,v) + 2. * u[0]*v[0];
    let angle = ((radius*radius - constant) / amplitude).clamp(-1.,1.).acos();
    let (lo, hi) = bounds;
    let mut best = f64::INFINITY;
    let hint = sub(pole.unwrap_or(nodes[1].position), origin);
    let axis = unit(target, [1.,0.,0.]);
    let mut best_turn = f64::INFINITY;
    let mut best_roll = f64::INFINITY;
    let initial = nodes[0].clone();
    for t in [lo, hi, phase-angle, phase+angle] {
        let t = if t.abs() > std::f64::consts::PI { t.sin().atan2(t.cos()) } else { t };
        if t < lo - EPS || t > hi + EPS { continue; }
        let t = t.clamp(lo, hi);
        let (s,c) = t.sin_cos();
        let rot = Pose::new([0.;3], [1.,0.,0., 0.,c,-s, 0.,s,c]);
        let elbow = mul(&mul(a,&rot),&inv(b));
        let end = mul(&elbow,&wrist.c0);
        let error = (length(end.position)-radius).abs();
        if error > best + 1e-6 { continue; }
        let mut shoulder = initial.clone();
        let ray = sub(mul(&shoulder,&end).position,origin);
        turn(&mut shoulder,ray,target);
        let arm = sub(mul(&shoulder,a).position,origin);
        let lateral = step(arm,axis,-dot(arm,axis));
        if length(lateral) > EPS && radius > EPS {
            // An antipodal pole still needs a half-turn about the reach
            // axis, not an arbitrary perpendicular to the elbow vector.
            let from = unit(lateral, perpendicular(axis));
            let to = direction(axis, hint);
            let [x,y,z] = axis;
            let tangent = [y*from[2]-z*from[1], z*from[0]-x*from[2], x*from[1]-y*from[0]];
            let roll = dot(tangent,to).atan2(dot(from,to));
            let (s,c) = (roll*0.5).sin_cos();
            let rotation = Pose::new([0.;3], cframe::quat_matrix([x*s,y*s,z*s,c]));
            shoulder.rotation = mul(&rotation,&shoulder).rotation;
        }
        let roll = if let Some(socket) = socket {
            let Some(roll) = socket.swivel(&mut shoulder,axis) else { continue };
            roll
        } else { 0. };
        let cost = shoulder.rotation.iter().zip(initial.rotation)
            .map(|(x,y)| (x-y)*(x-y)).sum::<f64>();
        if error >= best-1e-6 && (roll > best_roll+EPS ||
            (roll >= best_roll-EPS && cost >= best_turn)) { continue; }
        best_roll = roll;
        best = error;
        best_turn = cost;
        nodes[0] = shoulder;
        nodes[1] = mul(&nodes[0],&elbow);
        let pin = mul(&nodes[1],&wrist.c0).position;
        let offset = sub(mul(&nodes[2],&wrist.c1).position,nodes[2].position);
        nodes[2].position = sub(pin,offset);
    }
}

fn hinge_frame(angle: f64) -> Pose {
    let (s, c) = angle.sin_cos();
    Pose::new([0.; 3], [1., 0., 0., 0., c, -s, 0., s, c])
}

// In shoulder coordinates the wrist traces a circle as the elbow turns.
// The shoulder can rotate that circle's points around X, but never change X.
fn two_hinge_reach(
    nodes: &mut [Pose], base: &Pose, shoulder: &Pose, a: &Pose, b: &Pose,
    wrist: &Segment<'_>, bounds: [(f64, f64); 2], goal: Point, pole: Option<Point>,
) {
    use std::f64::consts::{PI, TAU};
    let bridge = mul(&inv(shoulder), a);
    let parallel = bridge.rotation[3].hypot(bridge.rotation[6]) <= 1e-6;
    let sign = bridge.rotation[0].signum();
    let u = bridge.position;
    let forearm = mul(&inv(b), &wrist.c0);
    let rest = mul(&bridge, &forearm).position;
    let v = sub(rest, u);
    let target = mul(&inv(base), &Pose::new(goal, cframe::IDENTITY_ROT)).position;
    let arg = |p: Point| p[2].atan2(p[1]);
    let radius = |p: Point| p[1].hypot(p[2]);
    let (l, r, d) = (radius(u), radius(v), radius(target));
    let wrap = |t: f64| (t + PI).rem_euclid(TAU) - PI;
    let [(s0, s1), (e0, e1)] = bounds;
    let hint = pole.unwrap_or(nodes[1].position);
    let mut best = (f64::INFINITY, f64::INFINITY);
    let mut consider = |s: f64, e: f64| {
        let root = mul(&mul(base, &hinge_frame(s)), &inv(shoulder));
        let joint = mul(&root, a);
        let arm = mul(&mul(&joint, &hinge_frame(e)), &inv(b));
        let pin = mul(&arm, &wrist.c0).position;
        let miss = length(sub(pin, goal));
        let cost = length(sub(joint.position, hint));
        if miss > best.0 + 1e-6 || (miss >= best.0 - 1e-6 && cost >= best.1) { return best.0; }
        best = (miss, cost);
        nodes[0] = root;
        nodes[1] = arm;
        let offset = sub(mul(&nodes[2], &wrist.c1).position, nodes[2].position);
        nodes[2].position = sub(pin, offset);
        best.0
    };
    // At each shoulder stop the wrist rotates about the elbow's own X.
    let inverse_bridge = inv(&bridge);
    for s in [s0, s1] {
        let local = mul(&hinge_frame(-s), &Pose::new(target, cframe::IDENTITY_ROT));
        let e = wrap(arg(mul(&inverse_bridge, &local).position) - arg(forearm.position));
        if (e0..=e1).contains(&e) { consider(s, e); }
        consider(s, e0);
        consider(s, e1);
    }
    if !parallel || l < EPS || r < EPS {
        let [x,y,z] = forearm.position;
        let column = |i| [bridge.rotation[i], bridge.rotation[i+3], bridge.rotation[i+6]];
        let center = step(u, column(0), x);
        let cosine = step(column(1).map(|n| n*y), column(2), z);
        let sine = step(column(2).map(|n| n*y), column(1), -z);
        let point = |e: f64| {
            let (sin, cos) = e.sin_cos();
            step(step(center, cosine, cos), sine, sin)
        };
        let mut candidate = |e: f64| {
            if !(e0..=e1).contains(&e) { return f64::INFINITY; }
            let s = wrap(arg(target) - arg(point(e)));
            if (s0..=s1).contains(&s) { consider(s, e) } else { f64::INFINITY }
        };
        candidate(e0);
        candidate(e1);
        // Exact intersections on the axial coordinate. The radial
        // coordinate distinguishes the two branches for skew hinges.
        let amplitude = cosine[0].hypot(sine[0]);
        if amplitude > EPS {
            let phase = sine[0].atan2(cosine[0]);
            let bend = ((target[0]-center[0])/amplitude).clamp(-1., 1.).acos();
            let first = candidate(wrap(phase+bend));
            let second = candidate(wrap(phase-bend));
            if first.min(second) < 1e-5 { return; }
        }
        // For unreachable targets minimize the remaining axial/radial
        // miss. Bound work per frame and keep the parallel path analytic.
        let error = |e| {
            let p = point(e);
            (p[0]-target[0]).powi(2) + (radius(p)-d).powi(2)
        };
        if e1-e0 < EPS { return; }
        let width = (e1-e0)/24.;
        // Include the end intervals: a minimum just inside a stop can
        // be closer than the stop even if the next grid sample is worse.
        let mut left = f64::INFINITY;
        let mut mid = error(e0);
        for i in 0..=24 {
            let e = e0 + i as f64 * width;
            let right = if i == 24 { f64::INFINITY } else { error(e+width) };
            if mid <= left && mid <= right && (mid < left || mid < right) {
                let (mut lo, mut hi) = ((e-width).max(e0), (e+width).min(e1));
                for _ in 0..30 {
                    let third = (hi-lo)/3.;
                    if error(lo+third) < error(hi-third) { hi -= third; }
                    else { lo += third; }
                }
                candidate((lo+hi)*0.5);
            }
            (left, mid) = (mid, right);
        }
        return;
    }
    // Parallel axes leave X constant. Solve the planar triangle directly.
    let phase = arg(v) - arg(u);
    let bend = ((d*d - l*l - r*r) / (2.*l*r)).clamp(-1., 1.).acos();
    for e in [e0, e1, wrap(sign*(bend-phase)), wrap(sign*(-bend-phase)),
              wrap(-sign*phase), wrap(sign*(PI-phase))] {
        if e < e0 || e > e1 { continue; }
        let theta = phase + sign*e;
        let s = wrap(arg(target) - arg(u) - (r*theta.sin()).atan2(l+r*theta.cos()));
        if (s0..=s1).contains(&s) { consider(s, e); }
    }
}

impl Chain<'_> {
    fn same_path(&self, rig: &Rc<Rig>, prev: &Solved) -> bool {
        if self.nodes.len() != prev.nodes.len() || rig.model != prev.rig.model
            || self.joints.len() + usize::from(self.root_joint.is_some()) != prev.path.len() {
            return false;
        }
        let Some(old) = prev.rig.ik_links.get() else { return false };
        let unchanged = Rc::ptr_eq(rig, &prev.rig);
        self.root_joint.iter().chain(&self.joints).zip(prev.path.iter()).all(|(seg, child)| {
            seg.child == child.as_ref() && (unchanged ||
                old.0.get(seg.child).and_then(Option::as_ref).is_some_and(|link|
                    link.joint == seg.link.joint && link.parent == seg.link.parent
                        && link.driving == seg.link.driving && link.mounts == seg.link.mounts))
        })
    }

    fn constrain(&self, ctx: &WorldRef, rig: &Rig, nodes: &mut [Pose], reach: Option<Point>, pole: Option<Point>) {
        use crate::rust_host::frame_phases::local_physics::Socket;
        if rig.ik_limits.is_empty() { return; }
        let mut candidates = HashMap::new();
        for (i, seg) in self.root_joint.iter().map(|s| (0, s))
            .chain(self.joints.iter().enumerate().map(|(i, s)| (i + 1, s))) {
            if !seg.link.bone && (!seg.link.socket || truth(ctx, &seg.link.joint, "IsKinematic")) {
                candidates.insert(seg.child, (i, seg));
            }
        }
        if candidates.is_empty() { return; }
        // Re-read sockets: a script can edit the axes, limits or attachments
        // without changing the rig hierarchy. Match in the parts' local frames.
        let mut limits = BTreeMap::new();
        for (id, hinge) in &rig.ik_limits {
            if !truth(ctx, id, "Enabled") { continue; }
            let socket = |key| socket_offset(ctx, reference(ctx, id, key)?, None);
            let Some((child, b)) = socket("Attachment1") else { continue };
            let Some(&(i, seg)) = candidates.get(child.as_str()) else { continue };
            let Some((parent, a)) = socket("Attachment0") else { continue };
            if parent != seg.link.parent || length(sub(b.position, seg.c1.position)) > 1e-4 {
                continue;
            }
            // AnimationConstraint.C0 is relative to its immediate mount,
            // whereas the limit must match the whole driving socket.
            let c0 = if seg.link.socket {
                mount_offset(ctx, &seg.link.mounts[..seg.link.driving], None)
            } else {
                read(ctx, &seg.link.joint, "C0")
            };
            let Some(c0) = c0 else { continue };
            if length(sub(a.position, c0.position)) > 1e-4 { continue; }
            // The segment may include a welded extension before the motor.
            let mounted = mul(&mul(&seg.c0, &inv(&c0)), &a);
            limits.insert(i, (id, *hinge, mounted, b));
        }
        if nodes.len() == 3 && self.root_joint.is_some() {
            if let (Some(goal), Some((id, true, a, b))) = (reach, limits.get(&1)) {
                let wrist = &self.joints[1];
                let offset = sub(mul(&nodes[2], &wrist.c1).position, nodes[2].position);
                let bounds = Socket::ik_hinge_limits(ctx, id)
                    .unwrap_or((-std::f64::consts::PI, std::f64::consts::PI));
                let pin = step(goal, offset, 1.);
                match limits.get(&0) {
                    None => {
                        let moving = &self.root_joint.as_ref().unwrap().c1;
                        let mut candidate = [mul(&nodes[0], moving), nodes[1].clone(), nodes[2].clone()];
                        candidate[0].position = mul(&self.nodes[0], moving).position;
                        let local = inv(moving);
                        hinged_reach(&mut candidate, &mul(&local, a), b, wrist, bounds, pin, pole, None);
                        nodes[0] = mul(&candidate[0], &local);
                        nodes[1..].clone_from_slice(&candidate[1..]);
                    }
                    Some((root_id, true, fixed, moving)) => {
                        let parent = mul(&self.nodes[0], &inv(&self.root_joint.as_ref().unwrap().relative()));
                        let shoulder = Socket::ik_hinge_limits(ctx, root_id)
                            .unwrap_or((-std::f64::consts::PI, std::f64::consts::PI));
                        two_hinge_reach(nodes, &mul(&parent, fixed), moving, a, b, wrist,
                            [shoulder, bounds], pin, pole);
                    }
                    Some((root_id, false, fixed, moving)) => {
                        let parent = mul(&self.nodes[0], &inv(&self.root_joint.as_ref().unwrap().relative()));
                        let (cone, twist) = Socket::ik_ball_limits(ctx, root_id);
                        let socket = Shoulder { base: mul(&parent, fixed), cone, twist };
                        // Solve about the joint pin rather than the part center.
                        let local = inv(moving);
                        let mut candidate = [mul(&nodes[0], moving), nodes[1].clone(), nodes[2].clone()];
                        candidate[0].position = socket.base.position;
                        hinged_reach(&mut candidate, &mul(&local, a), b, wrist, bounds, pin, pole, Some(&socket));
                        nodes[0] = mul(&candidate[0], &local);
                        nodes[1..].clone_from_slice(&candidate[1..]);
                    }
                }
            }
        }
        // Carry the cumulative correction down the chain once. Each
        // following joint starts in its corrected parent's frame.
        let mut carry = None;
        for i in 0..nodes.len() {
            let Some((id, hinge, a, b)) = limits.remove(&i) else {
                if let Some(delta) = &carry { nodes[i] = mul(delta, &nodes[i]); }
                continue;
            };
            let parent = if i == 0 {
                mul(&self.nodes[0], &inv(&self.root_joint.as_ref().unwrap().relative()))
            } else {
                nodes[i - 1].clone()
            };
            let fixed = mul(&parent, &a);
            let mut moving = mul(&nodes[i], &b);
            if let Some(delta) = &carry { moving = mul(delta, &moving); }
            let rotation = Socket::ik_rotation(ctx, id, hinge, &fixed.rotation, &moving.rotation);
            let corrected = mul(&Pose::new(fixed.position, rotation), &inv(&b));
            carry = Some(mul(&corrected, &inv(&nodes[i])));
            nodes[i] = corrected;
        }
    }

    fn solve(
        self,
        ctx: &WorldRef,
        id: &str,
        rig: Rc<Rig>,
        store: &Store,
        desired: &mut Poses,
        next: &mut Results,
        mut external: impl FnMut(&str) -> Option<Rc<Rig>>,
    ) -> Option<Solved> {
        let mode = world::get_property(ctx, id, "Type").ok()?;
        let mode = mode["$enum"]["value"]
            .as_u64()
            .or_else(|| mode.as_u64())
            .unwrap_or(0);
        let weight = number(ctx, id, "Weight", 1.).clamp(0., 1.);
        let offset = read(ctx, id, "Offset").unwrap_or_else(identity);
        let mut endpoint = |id: &str| {
            let other = external(id);
            part_pose(ctx, id, other.as_deref().unwrap_or(&rig), store, desired)
        };
        let goal = mul(&endpoint(&self.target)?, &offset);
        let tip = self.nodes.last()?;
        let mut target = mul(&goal, &inv(&self.grip));
        match mode {
            1 => {
                // Position only: preserve the tip's orientation when
                // converting the selected grip point to an origin.
                target.rotation = tip.rotation;
                target.position = sub(
                    goal.position,
                    sub(mul(tip, &self.grip).position, tip.position),
                );
            }
            2 => target.position = tip.position,
            3 => target = goal,
            _ => {}
        }
        let mut raw = blend_pose(tip, &target, weight)?;
        let wrist = self.joints.last().or(self.root_joint.as_ref())?;
        let mut pivot = tip.clone();
        if mode >= 2 && wrist.c1.position != [0.; 3] {
            pivot.position = mul(tip, &wrist.c1).position;
        }
        let rotate_tip = |rotation| {
            let arm = mul(&Pose::new([0.; 3], rotation), &wrist.c1).position;
            Pose::new(sub(pivot.position, arm), rotation)
        };
        if mode == 2 {
            raw.position = rotate_tip(raw.rotation).position;
        }
        // Blending positions from the joint origin shortens the aim ray
        // without turning it. Weight the rotation once, then carry a point
        // on the full aim ray back to the weighted grip for the spring.
        let weighted_aim = if mode == 3 && weight < 1. {
            let full = rotate_tip(aim_grip(&pivot, &mul(tip, &self.grip), target.position).rotation);
            let weighted = rotate_tip(blend_pose(tip, &full, weight)?.rotation);
            let depth = length(sub(target.position, mul(&full, &self.grip).position));
            let grip = mul(&weighted, &self.grip);
            raw.position = step(
                grip.position,
                [grip.rotation[2], grip.rotation[5], grip.rotation[8]],
                -depth,
            );
            Some(weighted)
        } else {
            None
        };
        let prev = store
            .animation_poses
            .ik
            .controls
            .get(id)
            .filter(|r| r.mode == mode && r.root == self.root && r.end == self.end
                && r.target == self.target && self.same_path(&rig, r));
        let (smoothed, velocity) =
            smooth(prev, &raw, store.clock, number(ctx, id, "SmoothTime", 0.05))?;
        if !valid(&raw) || !valid(&smoothed) {
            return None;
        }
        let mut nodes = self.nodes.clone();
        let last = nodes.len() - 1;
        let pole = if mode < 2 {
            reference(ctx, id, "Pole").and_then(|s| endpoint(&s)).map(|cf| cf.position)
        } else {
            None
        };
        // Weight blends the target, not the whole control. A moving spring
        // or pole can still affect the chain at zero weight. Release joints
        // once the relevant components settle, ignoring roundoff.
        let active = weight > 0. || pole.is_some()
            || (mode != 2 && length(sub(smoothed.position, raw.position)) > EPS)
            || (matches!(mode, 0 | 2) && smoothed.rotation.iter().zip(raw.rotation)
                .any(|(a, b)| (a - b).abs() > EPS));
        if active {
            if mode < 2 {
                // A motor turns about C1, not the child part's center.
                // Solve in pin space, then restore part origins for queries
                // and writeback. Leave the fixed-root path unchanged.
                let pin = |i: usize| {
                    let root = self.root_joint.as_ref()?;
                    let seg = if i == 0 { root } else { &self.joints[i-1] };
                    (seg.c1.position != [0.;3]).then_some(&seg.c1)
                };
                for (i, node) in nodes.iter_mut().enumerate() {
                    if let Some(offset) = pin(i) {
                        node.position = mul(node, offset).position;
                    }
                }
                let mut target = smoothed.position;
                if let Some(offset) = pin(last) {
                    let rotation = if mode == 0 { smoothed.rotation } else { tip.rotation };
                    target = mul(&Pose::new(target, rotation), offset).position;
                }
                let points = positions(&nodes, target, pole);
                for i in 0..last {
                    if i > 0 || self.root_joint.is_some() {
                        let before = sub(nodes[i + 1].position, nodes[i].position);
                        turn(
                            &mut nodes[i],
                            before,
                            sub(points[i + 1], points[i]),
                        );
                    }
                    nodes[i].position = points[i];
                }
                nodes[last].position = points[last];
                if mode == 0 { nodes[last].rotation = smoothed.rotation; }
                for (i, node) in nodes.iter_mut().enumerate() {
                    if let Some(offset) = pin(i) {
                        let arm = mul(&Pose::new([0.;3], node.rotation), offset);
                        node.position = sub(node.position, arm.position);
                    }
                }
            }
            if mode == 2 {
                nodes[last] = rotate_tip(smoothed.rotation);
            }
            if mode == 3 {
                nodes[last] = weighted_aim
                    .filter(|_| smoothed.position == raw.position)
                    .unwrap_or_else(|| rotate_tip(aim_grip(&pivot, &mul(tip, &self.grip), smoothed.position).rotation));
            }
        }

        let mut edits = Vec::new();
        if active {
            self.constrain(ctx, &rig, &mut nodes, (mode < 2).then_some(smoothed.position), pole);
            edits.reserve(nodes.len());
            let root_frame = if let Some(s) = &self.root_joint {
                let parent = mul(&self.nodes[0], &inv(&s.relative()));
                Some((s, mul(&inv(&parent), &nodes[0])))
            } else {
                None
            };
            for (seg, rel) in root_frame.into_iter().chain(
                self.joints
                    .iter()
                    .zip(nodes.windows(2))
                    .map(|(s, pair)| (s, mul(&inv(&pair[0]), &pair[1]))),
            ) {
                let frame = seg.transform(&rel);
                if !valid(&frame) {
                    return None;
                }
                edits.push((seg, frame));
            }
        }
        for (segment, frame) in edits {
            let key = &*segment.link.joint;
            if !desired.contains_key(key) {
                next.rest.insert(key.to_string(), segment.base.clone());
            }
            desired.insert(key.to_string(), frame);
        }
        // Keep the usual unchanged chain allocation-free across frames.
        let path = prev.map_or_else(|| self.root_joint.iter().chain(&self.joints)
            .map(|seg| Box::<str>::from(seg.child)).collect(), |s| s.path.clone());
        Some(Solved {
            topology: ctx.borrow().joint_topology_revision,
            path,
            mode,
            rig,
            root: self.root,
            end: self.end,
            target: self.target,
            nodes,
            raw,
            smooth: smoothed,
            velocity,
            time: store.clock,
        })
    }
}

pub(super) fn evaluate(
    ctx: &WorldRef,
    store: &Store,
    targets: &mut Vec<(String, Pose)>,
    cache: &mut HashMap<String, CachedRig>,
    mut get_rig: impl FnMut(&str, &mut HashMap<String, CachedRig>) -> Option<Rc<Rig>>,
) -> Results {
    let mut result = Results::default();
    let mut controls = {
        let w = ctx.borrow();
        if w.nodes.class_count(&["IKControl"]) == 0 {
            return result;
        }
        let (ids, _) = w
            .nodes
            .live_class_subset(&["IKControl"], MAX_CONTROLS, |id| truth(ctx, id, "Enabled"));
        ids.into_iter()
            .filter(|id| truth(ctx, id, "Enabled"))
            .map(|id| (number(ctx, id, "Priority", 0.) as i32, id.to_owned()))
            .collect::<Vec<_>>()
    };
    if controls.is_empty() {
        return result;
    }
    // Include prior rigs for pending releases. Build this index only when
    // a control is enabled, and extend it as IK-only rigs enter the batch.
    let mut models = FrameMap::default();
    for (animator, entry) in cache.iter() {
        if let Some(rig) = &entry.rig {
            models.insert(rig.model.clone(), animator.clone());
        }
    }
    // Only active controls need random access and ordered insertions.
    // Move the blends, then restore the sorted slice for normal playback.
    let mut desired: Poses = targets.drain(..).collect();
    controls.sort_unstable();
    let mut remaining = 4096;
    for (_, id) in controls {
        let Some(animator) = animator(ctx, &id) else {
            continue;
        };
        let Some(rig) = get_rig(&animator, cache) else {
            continue;
        };
        let Some(chain) = resolve(ctx, &id, &rig, store, &desired) else {
            continue;
        };
        if chain.nodes.len() > remaining {
            continue;
        }
        remaining -= chain.nodes.len();
        let external = |target: &str| {
            if models.is_empty() || (models.len() == 1 && models.contains_key(&rig.model)) {
                return None;
            }
            let mut cursor = target.to_owned();
            for _ in 0..256 {
                if cursor == rig.model {
                    return None;
                }
                if let Some(animator) = models.get(&cursor) {
                    return get_rig(animator, cache).filter(|other| other.model == cursor);
                }
                cursor = parent(ctx, &cursor)?;
            }
            None
        };
        if let Some(value) = chain.solve(ctx, &id, rig.clone(), store, &mut desired, &mut result, external) {
            if !models.contains_key(&rig.model) {
                models.insert(rig.model.clone(), animator);
            }
            result.controls.insert(id, value);
        }
    }
    targets.extend(desired);
    result
}

// Before the first pass, or for a disabled control, inspect its current rig
// without writing anything. Reuse the previous solve only while its exact
// hierarchy, links and endpoint identities still match.
enum Query {
    Count,
    Length,
    Local,
    World,
    Raw,
    Smoothed,
}
fn query(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
    query: Query,
) -> mlua::Result<MultiValue> {
    let index = if matches!(query, Query::Local | Query::World) {
        let n = number_value(
            args.front()
                .ok_or_else(|| err("IKControl node index expected"))?,
        )?;
        (n as usize).checked_sub(1)
    } else {
        None
    };
    let store = ensure_store(lua);
    let mut resolved = None;
    let rig = animator(ctx, id).and_then(|name| {
        let mut cache = store.animation_poses.rigs.borrow_mut();
        let cursor = ctx.borrow().nodes.sync_cursor();
        if cache.len() >= MAX_CONTROLS && !cache.contains_key(&name) {
            return super::rig(ctx, &name, &mut Vec::new(), &mut RigWatch::default())
                .ok()
                .flatten()
                .map(Rc::new);
        }
        // Several node queries in the same render pass need just one
        // endpoint verification, even on a rig with hundreds of joints.
        let hold = cache
            .get(&name)
            .is_some_and(|entry| entry.refs_checked == Some(cursor));
        cached_rig(ctx, &mut cache, &name, hold, cursor)
            .ok()
            .flatten()
    });
    if let Some(rig) = rig {
        let prior = store.animation_poses.ik.controls.get(id).filter(|p| {
            truth(ctx, id, "Enabled")
                && reference(ctx, id, "ChainRoot").as_deref() == Some(&*p.root)
                && reference(ctx, id, "EndEffector").as_deref() == Some(&*p.end)
                && reference(ctx, id, "Target").as_deref() == Some(&*p.target)
        });
        if let Some(s) = prior.filter(|s| Rc::ptr_eq(&s.rig, &rig)
            && s.topology == ctx.borrow().joint_topology_revision) {
            return answer(lua, &query, index, Some(s));
        }
        let mut pose = Poses::new();
        if let Some(chain) = resolve(ctx, id, &rig, &store, &pose) {
            // A world topology change or a rig rebuild need not touch this
            // control. Resolution checks the live links and rigid mounts,
            // but its nodes use the pre-IK rest pose, not the last solution.
            if let Some(s) = prior.filter(|s| chain.same_path(&rig, s)) {
                return answer(lua, &query, index, Some(s));
            }
            if !matches!(query, Query::Raw | Query::Smoothed) {
                let nodes = if part_pose(ctx, &chain.target, &rig, &store, &pose).is_some() {
                    &chain.nodes[..]
                } else {
                    &[]
                };
                return node_answer(lua, &query, index, nodes);
            }
            let mut temp = Results::default();
            resolved = chain.solve(ctx, id, rig.clone(), &store, &mut pose, &mut temp, |_| None);
        }
    }
    answer(lua, &query, index, resolved.as_ref())
}

fn answer(
    lua: &Lua,
    q: &Query,
    index: Option<usize>,
    s: Option<&Solved>,
) -> mlua::Result<MultiValue> {
    let target = match q {
        Query::Raw => s.map(|s| s.raw.clone()),
        Query::Smoothed => s.map(|s| s.smooth.clone()),
        _ => return node_answer(lua, q, index, s.map_or(&[][..], |s| s.nodes.as_slice())),
    }
    .unwrap_or_else(identity);
    Ok(MultiValue::from_vec(vec![Value::UserData(
        cframe::new_userdata(lua, target.to_f32())?,
    )]))
}
fn node_answer(
    lua: &Lua,
    q: &Query,
    index: Option<usize>,
    nodes: &[Pose],
) -> mlua::Result<MultiValue> {
    let value = match q {
        Query::Count => Value::Integer(nodes.len().saturating_sub(1) as _),
        Query::Length => Value::Number(
            nodes
                .windows(2)
                .map(|p| length(sub(p[1].position, p[0].position)))
                .sum(),
        ),
        _ => {
            let frame = match q {
                Query::World => index.and_then(|i| nodes.get(i)).cloned(),
                Query::Local => index.and_then(|i| {
                    let frame = nodes.get(i)?;
                    Some(if i == 0 {
                        frame.clone()
                    } else {
                        mul(&inv(&nodes[i - 1]), frame)
                    })
                }),
                _ => None,
            }
            .unwrap_or_else(identity);
            Value::UserData(cframe::new_userdata(lua, frame.to_f32())?)
        }
    };
    Ok(MultiValue::from_vec(vec![value]))
}
pub(in crate::rust_host::playback) fn install(ctx: &WorldRef) {
    macro_rules! method {
        ($name:literal,$op:ident) => {
            world::register_method(ctx, "IKControl", $name, |lua, ctx, id, args| {
                query(lua, ctx, id, args, Query::$op)
            })
        };
    }
    method!("GetChainCount", Count);
    method!("GetChainLength", Length);
    method!("GetNodeLocalCFrame", Local);
    method!("GetNodeWorldCFrame", World);
    method!("GetRawFinalTarget", Raw);
    method!("GetSmoothedFinalTarget", Smoothed);
}
