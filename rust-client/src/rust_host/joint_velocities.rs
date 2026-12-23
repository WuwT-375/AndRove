//! Transfer animation motion into separated assemblies. Sample only on
//! request: normal animation stepping keeps no per-joint velocity history.
use super::*;
use crate::rust_host::{geometry, joint_graph};

type V = [f64; 3];
fn sub(a: V, b: V) -> V {
    std::array::from_fn(|i| a[i] - b[i])
}
fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn endpoint(ctx: &WorldRef, id: &str, key: &str) -> Option<String> {
    let value = stored_ref(ctx, id, key)?;
    let part = value.get("$ref")?.as_str()?;
    (ctx.borrow().nodes.is_live(part) && world::is_a(ctx, part, "BasePart"))
        .then(|| part.to_owned())
}
fn frame(ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<CFrameValue> {
    movement::cframe_from_json_lenient(&world::get_property(ctx, id, key)?)
}
fn model_scale(ctx: &WorldRef, animator: &str) -> f64 {
    let mut current = animator.to_owned();
    for _ in 0..256 {
        let Some(parent) = ctx.borrow().nodes.parent(&current).flatten() else {
            break;
        };
        if world::is_a(ctx, &parent, "Model") {
            return movement::model_scale_or_one(ctx, &parent);
        }
        current = parent;
    }
    1.
}

struct Joint {
    id: String,
    parent: String,
    child: String,
    source: Rc<str>,
    target: Rc<str>,
    samples: [Vec<Contribution>; 2],
}

/// One root selection per connected component for the entire motor list.
/// This is a call-local snapshot: the rig is often rewired before the next
/// call, and keeping all these IDs alive between frames would be wasteful.
fn assembly(
    ctx: &WorldRef,
    graph: &joint_graph::Graph,
    roots: &mut HashMap<String, Rc<str>>,
    id: &str,
) -> mlua::Result<Option<Rc<str>>> {
    if let Some(root) = roots.get(id) {
        return Ok(Some(root.clone()));
    }
    if joint_graph::container(ctx, id, false)?.is_none() {
        return Ok(None);
    }
    let members = graph.connected(id, true)?;
    let root: Rc<str> = geometry::mass_assembly_root(ctx, &members, id)?.into();
    for member in members {
        roots.insert(member, root.clone());
    }
    roots.insert(id.into(), root.clone());
    Ok(Some(root))
}

fn contributes(t: &TrackState) -> bool {
    t.active && (t.weight > 0. || (t.fade_elapsed < t.fade_duration && t.target_weight > 0.))
}

// Fade time advances in wall seconds, independently of playback direction
// and even during Stop(fade). Keep both samples on the active ramp.
fn sample_weights(t: &TrackState, dt: f64) -> [f64; 2] {
    if t.fade_elapsed >= t.fade_duration {
        return [t.weight; 2];
    }
    let start = t.fade_elapsed.min((t.fade_duration - dt).max(0.));
    [start, start + dt].map(|time| {
        t.fade_from + (t.target_weight - t.fade_from) * (time / t.fade_duration).min(1.)
    })
}

fn rate(t: &TrackState, store: &Store) -> f64 {
    t.speed
        * t.graph_source
            .as_ref()
            .map_or(1., |g| g.rate(t.parameters.as_deref(), &store.animation_clips))
}

// The requested joints may already be unparented. Walk backwards from
// Part0 using both the supplied motors and links still on the assembly.
fn ancestry(ctx: &WorldRef, graph: &joint_graph::Graph, joints: &[Joint]) -> targets::Branches {
    let mut endpoints = Vec::new();
    let mut owners = HashMap::new();
    let mut requested = HashSet::new();
    let mut queue = std::collections::VecDeque::new();
    for j in joints {
        requested.insert(j.id.as_str());
        endpoints.push((Rc::from(j.id.as_str()), j.parent.clone(), j.child.clone()));
        queue.push_back((j.parent.clone(), 0));
    }
    // Only follow links upstream of requested motors. Shared ancestors
    // are visited once, even when many fingers use the same wrist.
    let mut seen = HashSet::new();
    let w = ctx.borrow();
    while let Some((part, depth)) = queue.pop_front() {
        if depth >= 62 || !seen.insert(part.clone()) { continue; }
        if w.nodes.class_name(&part) == Some("Bone") {
            if let Some(parent) = w.nodes.live_parent(&part) {
                let parent = bone_parent(ctx, parent, |_| {});
                endpoints.push((Rc::from(part.as_str()), parent.clone(), part));
                queue.push_back((parent, depth+1));
            }
            continue;
        }
        for &slot in graph.incident.get(&part).into_iter().flatten() {
            let edge = &graph.edges[slot];
            if edge.b.as_deref() != Some(&part) || requested.contains(edge.id.as_str()) { continue; }
            let Some(owner) = edge.a.as_ref() else { continue };
            let parent = match edge.class.as_str() {
                "Motor6D" => owner.clone(),
                "AnimationConstraint" => {
                    let Some(socket) = stored_ref(ctx,&edge.id,"Attachment0").as_ref().and_then(world::ref_id) else { continue };
                    let Some(driver) = socket_endpoint(ctx,socket,true,|_,_| Some(())) else { continue };
                    if &driver != owner {
                        owners.insert(edge.id.clone(),owner.clone());
                        queue.push_back((owner.clone(),depth+1));
                    }
                    driver
                }
                _ => continue,
            };
            endpoints.push((Rc::from(edge.id.as_str()), parent.clone(), part.clone()));
            queue.push_back((parent, depth+1));
        }
    }
    targets::build_branches(ctx,&endpoints,&owners,&HashMap::new(),|id| requested.contains(id))
}

// Join only tracks sharing a requested motor. A very short fade or fast
// clip on a separate limb must not shrink another limb's time delta below
// the precision of its playback clock.
fn clock_root(parents: &mut [usize], mut i: usize) -> usize {
    while parents[i] != i {
        parents[i] = parents[parents[i]];
        i = parents[i];
    }
    i
}

fn sample(
    lua: &Lua,
    ctx: &WorldRef,
    animator: &str,
    joints: &mut [Joint],
    graph: &joint_graph::Graph,
) -> mlua::Result<Vec<f64>> {
    // Never difference across a loop seam. Use a one-sided derivative at
    // the end of the clip, and bound the interval at high playback speeds.
    let store = ensure_store(lua);
    let scale = model_scale(ctx, animator);
    let mut by_path = HashMap::<String, HashMap<String, Vec<usize>>>::new();
    let mut by_id = HashMap::<&str, Vec<usize>>::new();
    for (index, j) in joints.iter().enumerate() {
        let w = ctx.borrow();
        if let (Some(a), Some(b)) = (
            w.nodes.header_name(&j.parent),
            w.nodes.header_name(&j.child),
        ) {
            by_path
                .entry(a.into_owned())
                .or_default()
                .entry(b.into_owned())
                .or_default()
                .push(index);
        }
        for id in [&j.child, &j.id] {
            by_id.entry(id).or_default().push(index);
        }
    }
    // Clock grouping and pose sampling must agree on the most specific
    // compatible suffix, including ties and explicit target overrides.
    let ancestors = std::cell::OnceCell::new();
    let mut matched = Vec::new();
    let select = |targets: &[usize], path: &[String], explicit: bool, out: &mut Vec<usize>| {
        out.clear();
        if explicit || path.len() <= 2 {
            out.extend_from_slice(targets);
            return;
        }
        let paths = ancestors.get_or_init(|| ancestry(ctx, graph, joints));
        let mut best = 0;
        for &index in targets {
            let Some(depth) = paths.depth(&joints[index].id, &path[..path.len()-1]) else { continue };
            if depth > best {
                best = depth;
                out.clear();
            }
            if depth == best { out.push(index); }
        }
    };
    let mut scan_budget = 65536usize;
    let mut active = Vec::new();
    let mut intervals = Vec::new();
    for track in &store.tracks {
        let t = track.borrow();
        if t.animator != animator || !contributes(&t) {
            continue;
        }
        active.push(track);
        if let Some(g) = &t.graph_source {
            g.prepare_masks(t.parameters.as_deref());
        }
        intervals.push(1. / 1024_f64);
        let dt = intervals.last_mut().unwrap();
        if t.fade_elapsed < t.fade_duration && t.target_weight != t.fade_from {
            // Subnormal durations must not turn the shared divisor into zero.
            let step = t.fade_duration / 1024.;
            if step > 0. { *dt = dt.min(step); }
        }
        if !t.playing { continue; }
        let speed = rate(&t, &store).abs();
        if speed == 0. { continue; }
        let length = t.length.unwrap_or(t.position);
        if length <= 0. { continue; }
        // Both poses must represent the same wall-clock interval for every
        // contributing input. Otherwise a short leg gets clipped while the
        // final displacement is still divided by the longer parent interval.
        let interval = |duration: f64, rate: f64, scale: f64, bounce: bool| {
            if duration <= 0. || rate <= 0. || scale <= 0. { return f64::INFINITY; }
            let leg = if bounce { duration * 0.5 } else { duration };
            let step = leg.min((1. / 1024.) / scale) / rate / speed;
            if step > 0. { step } else { f64::INFINITY }
        };
        *dt = dt.min(interval(length, 1., 1., false));
        let Some(g) = t.graph_source.as_ref() else { continue };
        let Some(b) = &g.blend else {
            *dt = dt.min(interval(length, 1., g.window.speed, g.window.ping_pong()));
            continue;
        };
        let inputs = b.samples(t.parameters.as_deref()).into_iter().chain(b.composite_inputs());
        for (id, weight, window) in inputs {
            if weight == 0. { continue; }
            let Some(clip) = store.animation_clips.get(id) else { continue };
            let duration = window.duration(clip["length"].as_f64().unwrap_or(length));
            let rate = if g.independent() { g.child_rate(window).abs() } else { duration / length };
            let candidate = interval(duration, rate, window.speed, window.ping_pong());
            if candidate >= *dt { continue; }
            // Only pay for branch resolution when a child would actually
            // shorten the sampling window for this track.
            for channel in &clip.poses().channels {
                scan_budget = scan_budget.checked_sub(1).ok_or_else(|| err("ApplyJointVelocities exceeds channel limit"))?;
                let [.., a, b] = channel.path.as_slice() else { continue };
                if g.mask_weight(window, b) == 0. { continue; }
                let explicit = t.targets.as_ref().and_then(|m| m.get(b));
                let targets = if let Some(id) = explicit {
                    by_id.get(id.as_ref())
                } else {
                    by_path.get(a).and_then(|v| v.get(b))
                };
                let Some(targets) = targets else { continue };
                scan_budget = scan_budget.checked_sub(targets.len()).ok_or_else(|| err("ApplyJointVelocities exceeds channel limit"))?;
                select(targets, &channel.path, explicit.is_some(), &mut matched);
                if !matched.is_empty() {
                    *dt = candidate;
                    break;
                }
            }
        }
    }
    let mut joint_dt = vec![intervals[0]; joints.len()];
    if intervals.iter().any(|&dt| dt != intervals[0]) {
        let mut parents: Vec<_> = (0..intervals.len()).collect();
        let mut first = vec![None; joints.len()];
        let mut budget = 65536usize;
        for (i, track) in active.iter().copied().enumerate() {
            let t = track.borrow();
            let blend = t.graph_source.as_ref().and_then(|g| g.blend.as_ref());
            let sources = blend.map_or_else(
                || [(t.timeline(), 1., t.graph_source.as_ref().map(|g| g.window).unwrap_or_default()),
                    ("", 0., Default::default()), ("", 0., Default::default())],
                |b| b.samples(t.parameters.as_deref()),
            );
            for (source, weight, window) in sources.into_iter().chain(blend.into_iter().flat_map(|b| b.composite_inputs())) {
                if weight == 0. { continue; }
                let Some(clip) = store.animation_clips.get(source) else { continue };
                for channel in &clip.poses().channels {
                    budget = budget.checked_sub(1).ok_or_else(|| err("ApplyJointVelocities exceeds channel limit"))?;
                    let [.., a, b] = channel.path.as_slice() else { continue };
                    // Each input is visited separately here, so test its
                    // branch coverage before merging motor clocks.
                    if t.graph_source.as_ref().is_some_and(|g| g.mask_weight(window, b) == 0.) {
                        continue;
                    }
                    let explicit = t.targets.as_ref().and_then(|m| m.get(b));
                    let targets = if let Some(id) = explicit {
                        by_id.get(id.as_ref())
                    } else {
                        by_path.get(a).and_then(|v| v.get(b))
                    };
                    let Some(targets) = targets else { continue };
                    budget = budget.checked_sub(targets.len()).ok_or_else(|| err("ApplyJointVelocities exceeds channel limit"))?;
                    select(targets, &channel.path, explicit.is_some(), &mut matched);
                    for &j in &matched {
                        let other = *first[j].get_or_insert(i);
                        let left = clock_root(&mut parents, other);
                        let right = clock_root(&mut parents, i);
                        parents[right] = left;
                        intervals[left] = intervals[left].min(intervals[right]);
                    }
                }
            }
        }
        for i in 0..intervals.len() {
            intervals[i] = intervals[clock_root(&mut parents, i)];
        }
        for (dt, first) in joint_dt.iter_mut().zip(first) {
            if let Some(i) = first { *dt = intervals[i]; }
        }
    }
    let mut work = 0usize;
    let mut samples: Vec<[Vec<Contribution>; 2]> =
        (0..joints.len()).map(|_| Default::default()).collect();
    for (track, dt) in active.into_iter().zip(intervals) {
        let t = track.borrow();
        let weights = sample_weights(&t, dt);
        let end = t.length.unwrap_or(t.position).max(0.);
        let span = if t.playing { dt * rate(&t, &store) } else { 0. };
        let start = (t.position + span.min(0.)).clamp(0., (end - span.abs()).max(0.));
        let stop = (start + span.abs()).min(end);
        let times = if span < 0. {
            [stop, start]
        } else {
            [start, stop]
        };
        let blend = t.graph_source.as_ref().and_then(|g| g.blend.as_ref());
        let sources = blend.map_or_else(
            || [(t.timeline(), 1., t.graph_source.as_ref().map(|g| g.window).unwrap_or_default()),
                ("", 0., Default::default()), ("", 0., Default::default())],
            |b| b.samples(t.parameters.as_deref()),
        );
        let overlay = Overlay::new(&store,t.graph_source.as_deref(),sources[1],end);
        let overlay_samples = overlay.as_ref().map(|o| {
            let times = o.graph.child_velocity_times(o.window,t.position,end,o.window.duration(o.full),span)
                .map(|time| o.window.time(time,o.full));
            (o, times)
        });
        let mut folded = if let Some(g) = t.graph_source.as_ref().filter(|_| blend.is_some_and(|b| b.layers.is_some())) {
            let mut sample = |k| composite::Fold::sample(&store,g,t.parameters.as_deref(),t.position,end,&mut work,Some((span,k)));
            Some([sample(0)?,sample(1)?])
        } else { None };
        let inputs = sources.into_iter().chain(blend.into_iter().flat_map(|b| b.composite_inputs()));
        for (layer,(source, influence, window)) in inputs.enumerate() {
            let above = overlay_samples.filter(|_| layer==0);
            let base = overlay.as_ref().filter(|_| layer==1).and_then(|o| o.base);
            if influence == 0. {
                continue;
            }
            let Some(clip) = store.animation_clips.get(source) else {
                continue;
            };
            let full = clip["length"].as_f64().unwrap_or(end);
            let times = if let Some(g) = t.graph_source.as_ref().filter(|_| end > 0.) {
                let duration = window.duration(full);
                g.child_velocity_times(window, t.position, end, duration, span)
            } else {
                times
            };
            let times = times.map(|time| window.time(time, full));
            for (channel_index,channel) in clip.poses().channels.iter().enumerate() {
                work += 1;
                if work > 65536 {
                    return Err(err("ApplyJointVelocities exceeds channel limit"));
                }
                let [.., a, b] = channel.path.as_slice() else {
                    continue;
                };
                let mask = t.graph_source.as_ref().map_or(1., |g| if above.is_some() || folded.is_some() {
                    g.output_mask(b)
                } else { g.mask_weight(window,b) });
                if base.is_some_and(|clip| clip.poses().channels.binary_search_by(|c| c.path.cmp(&channel.path)).is_ok()) {
                    continue;
                }
                if mask == 0. { continue; }
                let explicit = t.targets.as_ref().and_then(|m| m.get(b));
                let targets = if let Some(id) = explicit {
                    by_id.get(id.as_ref())
                } else {
                    by_path.get(a).and_then(|v| v.get(b))
                };
                let Some(targets) = targets else { continue };
                work += targets.len();
                if work > 65536 {
                    return Err(err("ApplyJointVelocities exceeds channel limit"));
                }
                let mut poses = [None, None];
                if let Some(f) = &mut folded {
                    let pair = f.each_mut().map(|sample| sample.joints.remove(&channel.path));
                    if pair.iter().all(Option::is_none) { continue; }
                    poses = pair.map(|p| {
                        let (frame,weight) = p.unwrap_or_else(|| (identity(),0.));
                        Some((CFrameValue::new(frame.position.map(|x| x*scale),frame.rotation),weight))
                    });
                }
                select(targets, &channel.path, explicit.is_some(), &mut matched);
                for &index in &matched {
                    for (k, time) in times.into_iter().enumerate() {
                        if poses[k].is_none() {
                            let (mut pose, weight) = clip.sample_joint(channel_index,channel,time)?;
                            if base.is_some() {
                                let extra = std::mem::replace(&mut pose,identity());
                                Overlay::delta(&mut pose,&extra,influence)?;
                            }
                            let weight = above.map_or(Ok(weight),|(o,times)| o.joint(&channel.path,times[k],&mut pose,weight))?;
                            if scale != 1. {
                                pose = CFrameValue::new(
                                    pose.position.map(|v| v * scale),
                                    pose.rotation,
                                );
                            }
                            poses[k] = Some((pose, weight));
                        }
                        let (pose, weight) = poses[k].as_ref().unwrap();
                        samples[index][k].push(Contribution {
                            priority: if t.priority == 1000 { -1 } else { t.priority },
                            weight: weight * weights[k] * (if base.is_some() { 1. } else { influence }) * mask,
                            frame: pose.clone(),
                        });
                    }
                }
            }
        }
    }
    for (joint, poses) in joints.iter_mut().zip(samples) {
        joint.samples = poses;
    }
    Ok(joint_dt)
}

fn transfer(lua: &Lua, ctx: &WorldRef, mut j: Joint, dt: f64) -> mlua::Result<()> {
    if j.samples[0].is_empty() {
        return Ok(());
    }
    let parent = frame(ctx, &j.parent, "CFrame")?;
    let mut base = movement::compose(&parent, &frame(ctx, &j.id, "C0")?);
    // The parent and C0 translation are common to both samples. Cancel
    // them before adding small pose deltas, not after rounding to world
    // coordinates. Keep C1: the rotating child offset contributes motion.
    base.position = [0.; 3];
    let offset = movement::inverse(&frame(ctx, &j.id, "C1")?);
    let a = movement::compose(&base, &blend(&mut j.samples[0])?);
    let b = movement::compose(&base, &blend(&mut j.samples[1])?);
    // The fixed C1 rotation cancels in the relative orientation.
    let delta = movement::compose(&b, &movement::inverse(&a));
    let [x, y, z, w] = cframe::matrix_quat(delta.rotation)?;
    let sine = (x * x + y * y + z * z).sqrt();
    let rate = if sine < 1e-14 {
        0.
    } else {
        2. * sine.atan2(w.abs()) * w.signum() / (dt * sine)
    };
    let relative = [x * rate, y * rate, z * rate];
    let linear = geometry::current_motion_or_zero(ctx, &j.source, "AssemblyLinearVelocity")?;
    let angular = geometry::current_motion_or_zero(ctx, &j.source, "AssemblyAngularVelocity")?;
    let position = frame(ctx, &j.child, "CFrame")?.position;
    let child_offset = geometry::center_from_pivot(ctx, &j.target, position).unwrap_or_default();
    let inherited = if angular == [0.; 3] {
        [0.; 3]
    } else {
        let parent_offset = geometry::center_from_pivot(ctx, &j.source, parent.position).unwrap_or_default();
        let pivots = sub(position, parent.position);
        let centers = std::array::from_fn(|i| pivots[i] + (child_offset[i] - parent_offset[i]));
        cross(angular, centers)
    };
    let spin = cross(relative, child_offset);
    // Difference the rotations before applying the socket arm. Subtracting
    // two already-offset positions can erase a small translation entirely.
    let mut dv = sub(b.position, a.position);
    for (i, value) in dv.iter_mut().enumerate() {
        for (k, arm) in offset.position.iter().enumerate() {
            *value += (b.rotation[3*i+k] - a.rotation[3*i+k]) * arm;
        }
    }
    let velocity: V = std::array::from_fn(|i| linear[i] + inherited[i] + dv[i] / dt + spin[i]);
    let omega: V = std::array::from_fn(|i| angular[i] + relative[i]);
    if velocity
        .iter()
        .chain(omega.iter())
        .any(|v| !v.is_finite() || v.abs() > f32::MAX as f64)
    {
        return Err(err("ApplyJointVelocities produced non-finite velocity"));
    }
    movement::set_linear_velocity_vec(lua, ctx, &j.target, velocity)?;
    world::set_property(
        lua,
        ctx,
        &j.target,
        "AssemblyAngularVelocity",
        json!({"$vector3":omega}),
    )
}

pub(crate) fn apply(
    lua: &Lua,
    ctx: &WorldRef,
    animator: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let Some(Value::Table(motors)) = args.front() else {
        return Err(err("ApplyJointVelocities expects an array of Motor6Ds"));
    };
    let count = motors.raw_len();
    if count > 4096 {
        return Err(err("ApplyJointVelocities exceeds 4096 motors"));
    }
    let mut ids = Vec::with_capacity(count);
    for i in 1..=count {
        let id = world::instance_id_in(&motors.raw_get::<Value>(i)?, ctx)
            .filter(|id| world::is_a(ctx, id, "Motor6D"))
            .ok_or_else(|| err("ApplyJointVelocities expects an array of Motor6Ds"))?;
        ids.push(id);
    }
    // Validate the array even with no clip. An idle animator doesn't need
    // to inspect any physical assembly or materialize the joint graph.
    if ids.is_empty()
        || !lua.app_data_ref::<Store>().is_some_and(|store| {
            store.tracks.iter().any(|t| {
                let t = t.borrow();
                t.animator == animator
                    && contributes(&t)
                    && t.clip_ids()
                        .any(|id| store.animation_clips.contains_key(id))
            })
        })
    {
        return Ok(MultiValue::new());
    }
    let graph = joint_graph::Graph::build(ctx, joint_graph::Scope::Rigid)?;
    let mut roots = HashMap::new();
    let mut joints = Vec::new();
    for id in ids {
        if graph
            .edge(&id)
            .is_some_and(|edge| edge.active && edge.rigid)
        {
            continue;
        }
        let (Some(parent), Some(child)) =
            (endpoint(ctx, &id, "Part0"), endpoint(ctx, &id, "Part1"))
        else {
            continue;
        };
        let (Some(source), Some(target)) = (
            assembly(ctx, &graph, &mut roots, &parent)?,
            assembly(ctx, &graph, &mut roots, &child)?,
        ) else {
            continue;
        };
        if source == target
            || world::get_property(ctx, &target, "Anchored")?.as_bool() == Some(true)
        {
            continue;
        }
        joints.push(Joint {
            id,
            parent,
            child,
            source,
            target,
            samples: Default::default(),
        });
    }
    drop(roots);
    if !joints.is_empty() {
        let dt = sample(lua, ctx, animator, &mut joints, &graph)?;
        drop(graph);
        for (j, dt) in joints.into_iter().zip(dt) {
            transfer(lua, ctx, j, dt)?;
        }
    }
    Ok(MultiValue::new())
}
