//! Rooted kinematics. Unchanged branches keep their observed offsets.
use super::*;
use crate::rust_host::geometry;

type InputMap<T> = HashMap<Box<str>, T, foldhash::fast::RandomState>;
// A cache miss must not prevent a large assembly from being solved. Bound
// retained keys independently of the per-batch validation limit.
const CACHE_PARTS: usize = 1024;
const CACHE_ID_BYTES: usize = 128;

/// Per VM and world. Only the simulation flush reuses inputs across frames:
/// an offset edit or an in-progress server receipt always reads current data.
#[derive(Default)]
pub(super) struct Inputs {
    cursor: Option<world::SyncCursor>,
    headers: Option<world::HeaderMark>,
    sockets: InputMap<(Frame, bool)>,
    endpoints: InputMap<[Option<Rc<str>>; 2]>,
    scores: InputMap<geometry::RootScore>,
    route: Option<Box<Route>>,
}

impl Inputs {
    pub(super) fn refresh(&mut self, ctx: &WorldRef) {
        let w = ctx.borrow();
        let nodes = &w.nodes;
        let known = self.cursor.is_some_and(|cursor| {
            // Part motion and Transform writes do not edit a socket,
            // endpoint or root score. Skip them a word at a time.
            nodes.general_changes_since(cursor, |id| {
                self.sockets.remove(id);
                if self.scores.remove(id).is_some() {
                    self.route = None;
                }
                self.endpoints.remove(id);
            })
        });
        if !known {
            *self = Self::default();
        }
        // Whether the immediate parent is a part depends on both
        // headers, not just on writes to the attachment itself.
        let headers = nodes.header_mark();
        if self.headers != Some(headers) {
            self.sockets.clear();
            self.headers = Some(headers);
        }
        self.cursor = Some(nodes.sync_cursor());
    }

    fn score(&mut self, ctx: &WorldRef, id: &str) -> mlua::Result<geometry::RootScore> {
        if let Some(score) = self.scores.get(id) {
            return Ok(*score);
        }
        let score = geometry::root_score(ctx, id)?;
        if self.cursor.is_some() && id.len() <= CACHE_ID_BYTES && self.scores.len() < CACHE_PARTS {
            self.scores.insert(id.into(), score);
        }
        Ok(score)
    }

    fn offset(&mut self, ctx: &WorldRef, id: &str) -> mlua::Result<(Frame, bool)> {
        if let Some(offset) = self.sockets.get(id) {
            return Ok(*offset);
        }
        let frame = frame(ctx, id, "CFrame")?;
        let direct = ctx.borrow().nodes.live_parent_str(id)
            .is_some_and(|parent| world::is_a(ctx, &parent, "BasePart"));
        let offset = (frame, direct);
        if self.cursor.is_some() && id.len() <= CACHE_ID_BYTES && self.sockets.len() < 2 * CACHE_PARTS {
            self.sockets.insert(id.into(), offset);
        }
        Ok(offset)
    }

    fn attachment(&mut self, ctx: &WorldRef, id: &str, slot: usize) -> mlua::Result<Rc<str>> {
        if let Some(attachment) = self.endpoints.get(id).and_then(|pair| pair[slot].as_ref()) {
            return Ok(attachment.clone());
        }
        let key = ["Attachment0", "Attachment1"][slot];
        let value = world::get_property(ctx, id, key)?;
        let attachment: Rc<str> = value.as_str()
            .or_else(|| value.get("$ref").and_then(Json::as_str))
            .ok_or_else(|| err("joint attachment is unavailable"))?.into();
        if self.cursor.is_some() && id.len() <= CACHE_ID_BYTES && attachment.len() <= CACHE_ID_BYTES {
            if let Some(pair) = self.endpoints.get_mut(id) {
                pair[slot] = Some(attachment.clone());
            } else if self.endpoints.len() < CACHE_PARTS {
                let mut pair = [None, None];
                pair[slot] = Some(attachment.clone());
                self.endpoints.insert(id.into(), pair);
            }
        }
        Ok(attachment)
    }
}

pub(super) type Edits = HashMap<String, serde_json::Map<String, Json>>;
#[derive(Clone, Copy)]
pub(super) enum Transforms {
    Applied,
    Targets,
    Received,
}
pub(super) struct Prepared {
    pub writes: Vec<world::PoseWrite>,
    pub members: Vec<String>,
    pub frames: Vec<world::FramePose>,
}

/// A fully driven tree needs only its breadth-first order between frames.
/// Never hold the graph alive or retain a solved pose. An incremental
/// Graph update uses Rc::make_mut, which also detaches this weak pointer.
struct Route {
    graph: Weak<Graph>,
    headers: world::HeaderMark,
    order: u64,
    steps: Vec<Step>,
}

struct Step {
    edge: u32,
    // Earlier solved step, or ROOT when the parent is the assembly root.
    parent: u16,
    forward: bool,
}
const ROOT: u16 = u16::MAX;
const _: () = assert!(LIMIT < ROOT as usize);

impl Route {
    fn matches(&self, ctx: &WorldRef, graph: &Rc<Graph>, ids: &HashSet<String, impl std::hash::BuildHasher>) -> bool {
        let w = ctx.borrow();
        self.headers == w.nodes.header_mark()
            && self.order == w.order_epoch
            && self.graph.as_ptr() == Rc::as_ptr(graph)
            && self.steps.len() == ids.len()
            && self.steps.iter().all(|s| ids.contains(&graph.edges[s.edge as usize].id))
    }

    fn solve(&self, ctx: &WorldRef, graph: &Graph, inputs: &mut Inputs) -> mlua::Result<Prepared> {
        let mut poses: Vec<Frame> = Vec::with_capacity(self.steps.len());
        let mut frames = Vec::with_capacity(self.steps.len());
        let fields = serde_json::Map::new();
        for step in &self.steps {
            let edge = &graph.edges[step.edge as usize];
            let (a, b) = (edge.a.as_deref().unwrap(), edge.b.as_deref().unwrap());
            let (parent, child) = if step.forward { (a, b) } else { (b, a) };
            let pose = if step.parent == ROOT {
                previous(ctx, parent)?
            } else {
                poses[step.parent as usize]
            };
            let r = relative_with_inputs(ctx, &edge.id, &edge.class, &fields, Transforms::Targets, inputs)?;
            let next = pose.mul(if step.forward { r } else { r.inv() })?;
            poses.push(next);
            if part_changed(ctx, child, next) {
                frames.push(world::FramePose { id: child.into(), position: next.p, rotation: next.r });
            }
        }
        Ok(Prepared { writes: Vec::new(), members: Vec::new(), frames })
    }
}

fn previous(ctx: &WorldRef, id: &str) -> mlua::Result<Frame> {
    frame(ctx, id, "CFrame")
        .map_err(|_| err(format!("joint branch CFrame is unavailable for {id}")))
}

// C0/C1 only expose the attachment's local CFrame. Rig sockets can sit
// beneath several bones, so the solver needs their offsets in part space.
fn socket_frame(ctx: &WorldRef, id: &str, slot: usize, inputs: &mut Inputs) -> mlua::Result<Frame> {
    let attachment = inputs.attachment(ctx, id, slot)?;
    let node = attachment.as_ref();
    let (mut result, direct) = inputs.offset(ctx, node)?;
    // Cache only the rest frame. The endpoint itself may be a Bone whose
    // animated transform changes without invalidating the attachment cache.
    if ctx.borrow().nodes.class_name(node) == Some("Bone") {
        result = result.mul(frame(ctx, node, "Transform").unwrap_or_else(|_| Frame::identity()))?;
    }
    if direct {
        return Ok(result);
    }
    let w = ctx.borrow();
    for parent in world::live_attachment_path(&w, node).skip(1) {
        if world::is_a(ctx, parent, "BasePart") {
            return Ok(result);
        }
        if w.nodes.class_name(parent).is_some_and(crate::rust_host::joint_graph::attachment_boundary) {
            break;
        }
        if world::is_a(ctx, parent, "Attachment") {
            let (mut offset, _) = inputs.offset(ctx, parent)?;
            if world::is_a(ctx, parent, "Bone") {
                offset = offset.mul(frame(ctx, parent, "Transform").unwrap_or_else(|_| Frame::identity()))?;
            }
            result = offset.mul(result)?;
        }
    }
    Err(err("joint attachment has no reachable parent part"))
}

pub(super) fn relative(
    ctx: &WorldRef,
    id: &str,
    class: &str,
    edits: &serde_json::Map<String, Json>,
    mode: Transforms,
) -> mlua::Result<Frame> {
    relative_with_inputs(ctx, id, class, edits, mode, &mut Inputs::default())
}

fn relative_with_inputs(
    ctx: &WorldRef,
    id: &str,
    class: &str,
    edits: &serde_json::Map<String, Json>,
    mode: Transforms,
    inputs: &mut Inputs,
) -> mlua::Result<Frame> {
    let get = |key: &str| -> mlua::Result<Frame> {
        if let Some(v) = edits.get(key) {
            return Frame::decode(v);
        }
        if key == "Transform" && !matches!(mode, Transforms::Targets) {
            if let Some(saved) = motor_state(ctx, id) {
                let applied = matches!(mode, Transforms::Applied)
                    || matches!(mode, Transforms::Received) && saved["source"].as_u64() == Some(0);
                if applied {
                    return Frame::decode(&saved["applied"]);
                }
            }
        }
        // Read C0/C1 as well as Transform from the current local overrides.
        // Copy only numbers across a fallback that can expand a received
        // node. AnimationConstraint offsets still use live socket frames.
        if let Some((p, r)) = world::local_fields(&ctx.borrow(), id)
            .and_then(|fields| fields.packed_matrix(key))
        {
            return Frame::from_cf(&CFrameValue::new(p, r));
        }
        frame(ctx, id, key)
    };
    if class == "RigidConstraint" {
        return socket_frame(ctx, id, 0, inputs)?.mul(socket_frame(ctx, id, 1, inputs)?.inv());
    }
    if class == "AnimationConstraint" {
        let target = get("Transform").unwrap_or_else(|_| Frame::identity());
        return socket_frame(ctx, id, 0, inputs)?.mul(target)?
            .mul(socket_frame(ctx, id, 1, inputs)?.inv());
    }
    let mut c0 = get("C0")?;
    if class == "Motor6D" {
        c0 = c0.mul(get("Transform")?)?;
    }
    if matches!(class, "Motor" | "Motor6D") {
        // CurrentAngle is local, not replicated. Avoid a reflection lookup on
        // every animated Motor6D when it has no legacy rotation.
        let angle = world::local_fields(&ctx.borrow(), id)
            .and_then(|fields| fields.get("CurrentAngle"))
            .and_then(Json::as_f64)
            .unwrap_or(0.);
        if angle != 0. {
            let (s,c) = angle.sin_cos();
            c0 = c0.mul(Frame { p: [0.;3], r: [c,-s,0.,s,c,0.,0.,0.,1.] })?;
        }
    }
    c0.mul(get("C1")?.inv())
}

pub(super) fn part_write(ctx: &WorldRef, id: &str, next: Frame) -> Option<world::PoseWrite> {
    // A solved part's own canonical override wins over the received frame.
    // Compare it numerically without building a second JSON matrix. Equal
    // frames still require the alias checks (a script may have edited one).
    let moved = world::local_fields(&ctx.borrow(), id)
        .and_then(|fields| fields.packed_frame())
        .is_some_and(|(p, r)| p != next.p || roblox_orthonormalize(r) != next.r);
    let fields = part_fields(&next.value())
        .into_iter()
        .map(|(k, v)| (k.into(), v))
        .collect::<serde_json::Map<_, _>>();
    let same = !moved && fields.iter().all(|(k, v)| {
        world::get_property(ctx, id, k).is_ok_and(|old| {
            if k == "CFrame" {
                Frame::decode(&old).is_ok_and(|cf| cf == next)
            } else {
                world::attribute_value_eq(&old, v)
            }
        })
    });
    (!same).then(|| world::PoseWrite {
        id: id.into(),
        fields,
    })
}

/// Like part_write, but do not encode a matrix and three alias vectors
/// unless a noncanonical old value needs the normal comparison.
fn part_changed(ctx: &WorldRef, id: &str, next: Frame) -> bool {
    let w = ctx.borrow();
    if let Some(fields) = world::local_fields(&w, id) {
        if let Some((p, r)) = fields.packed_frame() {
            if p != next.p || roblox_orthonormalize(r) != next.r {
                return true;
            }
            if let (Some(position), Some(orientation), Some(rotation)) = (
                fields.packed_vector("Position"),
                fields.packed_vector("Orientation"),
                fields.packed_vector("Rotation"),
            ) {
                return position != next.p
                    || orientation != part_euler_angles(next.r, true)
                    || rotation != part_euler_angles(next.r, false);
            }
        }
    }
    drop(w);
    part_write(ctx, id, next).is_some()
}

pub(super) fn prepare(
    ctx: &WorldRef,
    graph: &Graph,
    edits: &Edits,
    mode: Transforms,
    authoritative: &HashSet<String>,
) -> mlua::Result<Prepared> {
    if edits.len() > LIMIT {
        return Err(err("joint pose batch exceeds 4096 joints"));
    }
    let edges = edits.keys().filter_map(|id| graph.edge(id));
    prepare_with_inputs(ctx, graph, edges, |edge| edits.get(&edge.id), mode,
        authoritative, &mut Inputs::default(), false, None)
}

/// Target flushes change no C0/C1 fields. Borrow the pending set itself
/// rather than building another table of cloned IDs and empty field maps.
pub(super) fn prepare_targets(
    ctx: &WorldRef,
    graph: &Rc<Graph>,
    ids: &HashSet<String, impl std::hash::BuildHasher>,
    inputs: &mut Inputs,
    numeric: bool,
) -> mlua::Result<Prepared> {
    let drives = |edge: &crate::rust_host::joint_graph::Edge| edge.rigid && edge.class != "WeldConstraint";
    // Unregistered targets count for validation but cannot move a branch.
    if ids.len() > LIMIT {
        let mut targets = ids.iter().filter(|id| {
            graph.edge(id).map_or_else(|| drives_pose(ctx, id), drives)
        });
        if targets.nth(LIMIT).is_some() {
            return Err(err("joint pose batch exceeds 4096 joints"));
        }
    }
    let cacheable = numeric && ids.len() <= CACHE_PARTS && graph.edges.len() <= u32::MAX as usize;
    if let Some(route) = inputs.route.take() {
        if cacheable && route.matches(ctx, graph, ids) {
            let result = route.solve(ctx, graph, inputs);
            inputs.route = Some(route);
            return result;
        }
    }
    let targets = ids.iter().filter_map(|id| graph.edge(id)).filter(|edge| drives(edge));
    let empty = serde_json::Map::new();
    let mut steps = cacheable.then(|| Vec::with_capacity(ids.len()));
    // Only active rigid edges reach the dirty lookup below.
    let result = prepare_with_inputs(ctx, graph, targets, |edge| {
        (edge.class != "WeldConstraint" && ids.contains(&edge.id)).then_some(&empty)
    }, Transforms::Targets, &HashSet::new(), inputs, numeric, steps.as_mut())?;
    // Every step is unique and driven. Equal cardinality rules out
    // unregistered, inactive or redundant targets in the pending set.
    if let Some(steps) = steps.filter(|v| !v.is_empty() && v.len() == ids.len()) {
        let w = ctx.borrow();
        inputs.route = Some(Box::new(Route {
            graph: Rc::downgrade(graph),
            headers: w.nodes.header_mark(),
            order: w.order_epoch,
            steps,
        }));
    }
    Ok(result)
}

fn prepare_with_inputs<'a, 'b>(
    ctx: &WorldRef,
    graph: &'a Graph,
    edges: impl Iterator<Item = &'a crate::rust_host::joint_graph::Edge>,
    lookup: impl Fn(&crate::rust_host::joint_graph::Edge) -> Option<&'b serde_json::Map<String, Json>>,
    mode: Transforms,
    authoritative: &HashSet<String>,
    inputs: &mut Inputs,
    numeric: bool,
    mut route: Option<&mut Vec<Step>>,
) -> mlua::Result<Prepared> {
    // One root per connected component. Keep the size for the batch limit,
    // and collect member IDs in root order during the actual solve below.
    let mut roots = Vec::new();
    let mut covered = HashSet::<&str, foldhash::fast::RandomState>::default();
    for edge in edges {
        if let Some(error) = &edge.error {
            return Err(err(format!("joint pose unavailable: {error}")));
        }
        if !edge.active {
            continue;
        }
        let start = edge.a.as_deref().unwrap();
        if covered.contains(start) {
            continue;
        }
        if crate::rust_host::joint_graph::container(ctx, start, false)?.is_none() {
            return Err(err("joint root is unavailable"));
        }
        let members = graph.connected_ids(start, &mut covered)?;
        let root = geometry::choose_root(ctx, &members, start, |part| inputs.score(ctx, part))?;
        roots.push((root, members.len() + 1));
    }
    roots.sort_unstable();
    // Every root candidate must be tracked: a general write to any
    // ranked part invalidates the order in Inputs::refresh.
    if route.is_some() && covered.iter().any(|id| !inputs.scores.contains_key(*id)) {
        if let Some(steps) = route.take() {
            steps.clear();
        }
    }
    let mut writes = Vec::new();
    let mut frames = Vec::new();
    let mut all = Vec::with_capacity(if numeric { 0 } else { covered.len().min(LIMIT) });
    let mut total = 0;
    for (root, count) in roots {
        total += count;
        if total > LIMIT {
            return Err(err("joint pose batch exceeds 4096 parts"));
        }
        // No writes are applied until the whole batch has succeeded. Only
        // unchanged branches need their old poses; animated edges use the
        // target instead. Carry the solved pose directly to its children.
        let previous = |id: &str| previous(ctx, id);
        covered.remove(root.as_str());
        let mut queue = VecDeque::from([(root.as_str(), previous(&root)?, false, ROOT)]);
        while let Some((parent, pose, moved, parent_step)) = queue.pop_front() {
            let mut old_inverse = None;
            for index in graph.incident.get(parent).into_iter().flatten() {
                let edge = &graph.edges[*index];
                if !edge.active || !edge.rigid {
                    continue;
                }
                let forward = edge.a.as_deref() == Some(parent);
                let child = if forward {
                    edge.b.as_deref().unwrap()
                } else {
                    edge.a.as_deref().unwrap()
                };
                let Some(member) = covered.take(child) else {
                    continue;
                };
                if !numeric {
                    all.push(member.to_owned());
                }
                let dirty = lookup(edge);
                if dirty.is_none() {
                    if let Some(steps) = route.take() {
                        steps.clear();
                    }
                }
                let step = if let Some(steps) = &mut route {
                    let i = steps.len() as u16;
                    steps.push(Step { edge: *index as u32, parent: parent_step, forward });
                    i
                } else {
                    ROOT
                };
                let moving = !authoritative.contains(child) && (dirty.is_some() || moved);
                let next = if !moving {
                    previous(child)?
                } else {
                    let relative = if let Some(fields) = dirty {
                        let r = relative_with_inputs(ctx, &edge.id, &edge.class, fields, mode, inputs)?;
                        if forward {
                            r
                        } else {
                            r.inv()
                        }
                    } else {
                        let to_local = match &old_inverse {
                            Some(to_local) => to_local,
                            None => old_inverse.insert(previous(parent)?.to_local()),
                        };
                        to_local(previous(child)?)?
                    };
                    pose.mul(relative)?
                };
                if moving {
                    if numeric {
                        if part_changed(ctx, child, next) {
                            frames.push(world::FramePose {
                                id: child.into(), position: next.p, rotation: next.r,
                            });
                        }
                    } else if let Some(write) = part_write(ctx, child, next) {
                        writes.push(write);
                    }
                }
                queue.push_back((child, next, moving, step));
            }
        }
        // Match Graph::connected's breadth-first order, followed by the
        // root, for actor journals and immediate C0/C1 commands.
        if !numeric {
            all.push(root);
        }
    }
    debug_assert!(covered.is_empty());
    Ok(Prepared {
        writes,
        members: all,
        frames,
    })
}

/// C0/C1 commands depend on poses, root choice, and every incident rigid edge.
pub(super) fn fingerprint(
    ctx: &WorldRef,
    graph: &Graph,
    ids: &[String],
    members: &[String],
    poses: bool,
) -> mlua::Result<String> {
    // Sorted sets give the digest its order; the hash sets answer the per-edge lookups
    // (a scan of every edge in a big world, run for each animated rig every frame).
    type FastSet<'a> = std::collections::HashSet<&'a str, foldhash::fast::RandomState>;
    let member_lookup = members.iter().map(String::as_str).collect::<FastSet>();
    let mut joint_lookup = ids.iter().map(String::as_str).collect::<FastSet>();
    let members = members
        .iter()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    let mut joint_ids = ids
        .iter()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    // Digest the inputs as they are read (one JSON text per item) instead of building one
    // JSON tree of them first: this runs for every animated rig, in the Actor and again
    // in the root, every frame.
    struct Hasher(sha2::Sha256);
    impl std::io::Write for Hasher {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            sha2::Digest::update(&mut self.0, bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut out = Hasher(<sha2::Sha256 as sha2::Digest>::new());
    fn put<T: serde::Serialize + ?Sized>(out: &mut Hasher, value: &T) -> mlua::Result<()> {
        serde_json::to_writer(&mut *out, value).map_err(mlua::Error::external)?;
        sha2::Digest::update(&mut out.0, b"\n");
        Ok(())
    }
    put(&mut out, &ctx.borrow().sequence)?;
    for edge in &graph.edges {
        if joint_lookup.contains(edge.id.as_str())
            || edge.a.as_deref().is_some_and(|id| member_lookup.contains(id))
            || edge.b.as_deref().is_some_and(|id| member_lookup.contains(id))
        {
            joint_lookup.insert(edge.id.as_str());
            joint_ids.insert(edge.id.clone());
            put(&mut out, &("edge", &edge.id, &edge.a, &edge.b, edge.active, &edge.error))?;
        }
    }
    for id in members.iter().chain(joint_ids.iter()) {
        // The header straight from the record: building a temporary node for
        // an untouched received part copied all its property maps, for every
        // joint and part of every animated rig, twice a frame (Actor and root).
        {
            let world = ctx.borrow();
            let header = world.nodes.header_fields(id).ok_or_else(|| err("joint input is missing"))?;
            put(&mut out, &("node", id, &header))?;
        }
        let keys: &[&str] = if joint_lookup.contains(id.as_str()) && world::is_a(ctx, id, "AnimationConstraint") {
            &["C0", "C1", "Transform", "Part0", "Part1", "Enabled", "Attachment0", "Attachment1", "IsKinematic"]
        } else if joint_lookup.contains(id.as_str()) && world::is_a(ctx, id, "RigidConstraint") {
            &["Enabled", "Attachment0", "Attachment1"]
        } else if joint_lookup.contains(id.as_str()) {
            &[
                "C0",
                "C1",
                "Transform",
                "CurrentAngle",
                "Part0",
                "Part1",
                "Enabled",
            ]
        } else if poses {
            &["CFrame", "Anchored", "Massless", "RootPriority", "Size"]
        } else {
            &[]
        };
        for key in keys {
            let mut value = world::get_property(ctx, id, key).ok().unwrap_or(Json::Null);
            if value.get("$cframe").is_some() {
                if let Ok(f) = Frame::decode(&value) {
                    value = f.json();
                }
            }
            put(&mut out, &(key, &value))?;
        }
        put(&mut out, &motor_state(ctx, id))?;
    }
    Ok(format!("{:x}", sha2::Digest::finalize(out.0)))
}
