//! Evaluate joint and facial channels, then apply their owned engine updates.
use super::*;
use crate::rust_host::{
    cframe::{self, CFrameValue},
    movement,
    world::{HeaderMark, SyncCursor},
};
use std::collections::{BTreeMap, BTreeSet};
#[path = "inverse_kinematics.rs"]
pub(super) mod ik;
#[path = "animation_targets.rs"]
pub(super) mod targets;
#[path = "joint_velocities.rs"]
pub(super) mod velocities;
#[path = "animation_composite.rs"]
mod composite;

#[derive(Default)]
pub(super) struct State {
    ik: ik::Results,
    /// Unique and sorted by ID, without the previous frame's releases.
    owned: Vec<(String, CFrameValue)>,
    owned_numbers: FaceValues,
    last_error: Option<String>,
    /// Each playing Animator's rig from earlier frames (see `CachedRig`).
    rigs: RefCell<HashMap<String, CachedRig>>,
    /// The node map's sync log position when the last plan began.
    refs_cursor: std::cell::Cell<Option<SyncCursor>>,
}
struct Rig {
    ik_links: std::cell::OnceCell<ik::Links>,
    ik_limits: Vec<(String, bool)>,
    explicit_targets: std::cell::OnceCell<Box<targets::Index>>,
    /// Part0's name, then Part1's name, to the joints between them.
    bindings: HashMap<String, HashMap<String, Vec<Rc<str>>>>,
    /// Nearest ancestor first, only for repeated parent/child pairs.
    branches: Option<Box<targets::Branches>>,
    face_controls: HashMap<String, Vec<Rc<str>>>,
    guards: BTreeSet<String>,
    /// The Model the rig was built from: its `ScaleTo` scale scales the clip's
    /// translations, as Roblox's Animator does.
    model: String,
    /// Scale is lazy: face-only clips never read it. Reuse only across
    /// consecutive plans covered by the node map's general change log.
    scale: std::cell::Cell<Option<(SyncCursor, f64)>>,
}
/// A rig stays valid while no header (name, parent, class, lifecycle) changes in what
/// it was built from and every joint reference it read (Part0/Part1, Attachment0/1)
/// holds the same stored value. Rebuilding it walked the whole character and read every
/// joint's references for each playing Animator on every frame. It used to be dropped
/// on any header change in the world, which a busy game makes on most frames.
struct CachedRig {
    world: usize,
    workspace: Option<String>,
    mark: HeaderMark,
    watch: RigWatch,
    refs: Vec<(String, &'static str, Option<Json>)>,
    /// The plan start (sync log position) at which `refs` were last read or confirmed.
    refs_checked: Option<SyncCursor>,
    rig: Option<Rc<Rig>>,
}
/// What a rig was built from: the Animator's ancestors it walked (their own headers
/// matter) and the model with its descendants (their headers and their children).
#[derive(Default)]
struct RigWatch {
    ancestors: HashSet<String>,
    members: HashSet<String>,
}
impl RigWatch {
    /// Whether a header change of `id` can change the rig: one of these nodes
    /// changed, or a node now under the model did (it arrived or moved in).
    fn concerns(&self, ctx: &WorldRef, id: &str) -> bool {
        self.ancestors.contains(id)
            || self.members.contains(id)
            || ctx
                .borrow()
                .nodes
                .get(id)
                .and_then(|node| node.parent.as_deref())
                .is_some_and(|parent| self.members.contains(parent))
    }
}
fn stored_ref(ctx: &WorldRef, id: &str, key: &str) -> Option<Json> {
    ctx.borrow()
        .nodes
        .with_node(id, |node| world::node_property(node, key))
        .flatten()
}
fn stored_ref_is(ctx: &WorldRef, id: &str, key: &str, expected: &Option<Json>) -> bool {
    ctx.borrow()
        .nodes
        .with_node(id, |node| match expected {
            Some(value) => world::node_property_is(node, key, value),
            None => world::node_property(node, key).is_none(),
        })
        .unwrap_or(expected.is_none())
}
/// How often a playing Animator's rig came from the cache and how often it was
/// rebuilt, for this process (diagnostics: the session's end report).
pub(crate) static RIG_CACHE_HITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(crate) static RIG_BUILDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(test)]
thread_local! {
    // Production diagnostics count all workers, but parallel tests must not.
    static TEST_RIG_BUILDS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
/// `refs_hold`: the node map's log shows none of the entry's joint references changed
/// since they were confirmed. `now`: where the log stood when this plan began.
fn cached_rig(
    ctx: &WorldRef,
    cache: &mut HashMap<String, CachedRig>,
    animator: &str,
    refs_hold: bool,
    now: SyncCursor,
) -> mlua::Result<Option<Rc<Rig>>> {
    let world_key = Rc::as_ptr(ctx) as usize;
    let workspace = ctx.borrow().services.get("Workspace").cloned();
    let mark = ctx.borrow().nodes.header_mark();
    if let Some(entry) = cache.get_mut(animator) {
        if entry.world == world_key
            && entry.workspace == workspace
            && ctx
                .borrow()
                .nodes
                .header_changes_since(entry.mark, |id| entry.watch.concerns(ctx, id))
                == Some(false)
            && (refs_hold
                || entry
                    .refs
                    .iter()
                    .all(|(id, key, value)| stored_ref_is(ctx, id, key, value)))
        {
            entry.mark = mark;
            entry.refs_checked = Some(now);
            RIG_CACHE_HITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Ok(entry.rig.clone());
        }
    }
    RIG_BUILDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    TEST_RIG_BUILDS.set(TEST_RIG_BUILDS.get() + 1);
    let mut refs = Vec::new();
    let mut watch = RigWatch::default();
    let rig = rig(ctx, animator, &mut refs, &mut watch)?.map(Rc::new);
    // Building reads nothing that writes, but stay exact if it ever does.
    if ctx.borrow().nodes.header_changes_since(mark, |_| true) == Some(false) {
        cache.insert(
            animator.to_owned(),
            CachedRig { world: world_key, workspace, mark, watch, refs, refs_checked: Some(now), rig: rig.clone() },
        );
    } else {
        cache.remove(animator);
    }
    Ok(rig)
}
// Playback and IK must agree on where the socket ends. The driving
// bone owns a separate pose; driven bones contribute to the offset.
pub(super) fn socket_endpoint(
    ctx: &WorldRef,
    cursor: String,
    driving: bool,
    visit: impl FnMut(&str, bool) -> Option<()>,
) -> Option<String> {
    attachment_owner(ctx, cursor, driving, false, visit)
}

fn attachment_owner(
    ctx: &WorldRef,
    mut cursor: String,
    driving: bool,
    allow_model: bool,
    mut visit: impl FnMut(&str, bool) -> Option<()>,
) -> Option<String> {
    let w = ctx.borrow();
    for _ in 0..256 {
        let class = w.nodes.class_name(&cursor)?;
        if (driving && class == "Bone")
            || (allow_model && world::class_is_a_pub(class, "Model"))
            || world::class_is_a_pub(class, "BasePart")
        {
            return Some(cursor);
        }
        if !world::class_is_a_pub(class, "Attachment") {
            return None;
        }
        visit(&cursor, class == "Bone")?;
        cursor = w.nodes.live_parent(&cursor)?;
    }
    None
}

// Static mounts affect the bind frame, but aren't animated links.
// Bones may also start at the model pivot, unlike constraint sockets.
fn bone_parent(ctx: &WorldRef, parent: String, mut watch: impl FnMut(&str)) -> String {
    attachment_owner(ctx, parent.clone(), true, true, |node, _| {
        watch(node);
        Some(())
    }).unwrap_or(parent)
}

fn rig(
    ctx: &WorldRef,
    animator: &str,
    refs: &mut Vec<(String, &'static str, Option<Json>)>,
    watch: &mut RigWatch,
) -> mlua::Result<Option<Rig>> {
    let workspace = ctx.borrow().services.get("Workspace").cloned();
    let mut current = Some(animator.to_owned());
    let mut model = None;
    let mut guards = BTreeSet::new();
    let mut in_workspace = false;
    while let Some(id) = current {
        if !guards.insert(id.clone()) || guards.len() > 256 {
            return Err(err("invalid Animator ancestry"));
        }
        if Some(&id) == workspace.as_ref() {
            in_workspace = true;
            break;
        }
        if model.is_none() && world::is_a(ctx, &id, "Model") {
            model = Some(id.clone());
        }
        current = ctx
            .borrow()
            .nodes
            .get(&id)
            .filter(|n| !n.destroyed)
            .and_then(|n| n.parent.clone());
    }
    watch.ancestors = guards.iter().cloned().collect();
    let Some(model) = model.filter(|_| in_workspace) else {
        return Ok(None);
    };
    let ids = world::descendants(ctx, &model);
    if ids.len() >= 100_000 {
        return Err(err("animation model traversal limit exceeded"));
    }
    watch.members = ids.iter().cloned().collect();
    watch.members.insert(model.clone());
    let members = ids.iter().map(String::as_str).collect::<HashSet<_>>();
    let mut bindings: HashMap<String, HashMap<String, Vec<Rc<str>>>> = HashMap::new();
    let mut endpoints = Vec::new();
    let mut body_parents = HashMap::new();
    let mut face_controls: HashMap<String, Vec<Rc<str>>> = HashMap::new();
    let mut count = 0;
    let mut ik_limits = Vec::new();
    for id in &ids {
        let Some((class, parent, name)) = ctx
            .borrow()
            .nodes
            .get(id)
            .filter(|n| !n.destroyed)
            .map(|n| (n.class_name.clone(), n.parent.clone(), n.name.clone()))
        else {
            continue;
        };
        if matches!(class.as_str(), "HingeConstraint" | "BallSocketConstraint") {
            ik_limits.push((id.clone(), class == "HingeConstraint"));
            continue;
        }
        if world::class_is_a_pub(&class, "FaceControls") {
            let Some(parent) = parent else { continue };
            let Some(parent_name) = ctx
                .borrow()
                .nodes
                .get(&parent)
                .filter(|n| !n.destroyed)
                .map(|n| n.name.clone())
            else {
                continue;
            };
            count += 1;
            if count > 4096 {
                return Err(err("animation rig exceeds 4096 joints"));
            }
            face_controls
                .entry(parent_name)
                .or_default()
                .push(id.as_str().into());
            continue;
        }
        let mut body_path = None;
        let (a, b, child) = if class == "AnimationConstraint" {
            // Retain channels authored against a bone as well as channels
            // using the original body-part pair on an extended skeleton.
            // Match LoadFromModel: static sockets contribute offsets, not
            // channel names. Only the driving side stops at a moving bone.
            let mut endpoint = |key: &'static str, driving: bool| -> Option<String> {
                refs.push((id.clone(), key, stored_ref(ctx, id, key)));
                let socket = world::ref_id(&world::get_property(ctx, id, key).ok()?)?;
                socket_endpoint(ctx, socket, driving, |node, _| {
                    members.contains(node).then(|| { guards.insert(node.to_owned()); })
                }).filter(|node| members.contains(node.as_str()))
            };
            let (Some(a), Some(b)) = (endpoint("Attachment0", true), endpoint("Attachment1", false)) else {
                continue;
            };
            let w = ctx.borrow();
            let owner = |id: &str| -> Option<String> {
                let mut cursor = id.to_owned();
                for _ in 0..256 {
                    let class = w.nodes.class_name(&cursor)?;
                    if world::class_is_a_pub(class, "BasePart") {
                        return Some(cursor);
                    }
                    if !world::class_is_a_pub(class, "Attachment") {
                        return None;
                    }
                    cursor = w.nodes.live_parent(&cursor)?;
                    if !members.contains(cursor.as_str()) {
                        return None;
                    }
                }
                None
            };
            if w.nodes.class_name(&a) == Some("Bone") {
                if let Some(left) = owner(&a) {
                    if let (Some(l), Some(r)) = (w.nodes.header_name(&left), w.nodes.header_name(&b)) {
                        body_path = Some((l.into_owned(), r.into_owned()));
                        body_parents.insert(id.clone(), left.clone());
                        guards.insert(left);
                    }
                }
            }
            let Some(child) = ctx
                .borrow()
                .nodes
                .get(&b)
                .filter(|n| !n.destroyed)
                .map(|n| n.name.clone())
            else {
                continue;
            };
            (a, b, child)
        } else if class == "Motor6D" {
            for key in ["Part0", "Part1"] {
                refs.push((id.clone(), key, stored_ref(ctx, id, key)));
            }
            let Some(a) = world::get_property(ctx, id, "Part0").ok().and_then(|v| {
                v.as_str()
                    .or_else(|| v.get("$ref").and_then(Json::as_str))
                    .map(str::to_owned)
            }) else {
                continue;
            };
            let Some(b) = world::get_property(ctx, id, "Part1").ok().and_then(|v| {
                v.as_str()
                    .or_else(|| v.get("$ref").and_then(Json::as_str))
                    .map(str::to_owned)
            }) else {
                continue;
            };
            if !members.contains(a.as_str()) || !members.contains(b.as_str()) {
                continue;
            }
            let Some(child) = ctx
                .borrow()
                .nodes
                .get(&b)
                .filter(|n| !n.destroyed)
                .map(|n| n.name.clone())
            else {
                continue;
            };
            (a, b, child)
        } else if class == "Bone" {
            let Some(parent) = parent else {
                continue;
            };
            let owner = bone_parent(ctx, parent, |node| {
                guards.insert(node.to_owned());
            });
            (owner, id.clone(), name)
        } else {
            continue;
        };
        let Some(parent) = ctx
            .borrow()
            .nodes
            .get(&a)
            .filter(|n| !n.destroyed)
            .map(|n| n.name.clone())
        else {
            continue;
        };
        count += 1;
        if count > 4096 {
            return Err(err("animation rig exceeds 4096 joints"));
        }
        let target: Rc<str> = id.as_str().into();
        endpoints.push((target.clone(), a.clone(), b.clone()));
        guards.insert(a);
        guards.insert(b);
        if let Some((left, right)) = body_path {
            if left != parent || right != child {
                bindings.entry(left).or_default().entry(right).or_default().push(target.clone());
            }
        }
        bindings
            .entry(parent)
            .or_default()
            .entry(child)
            .or_default()
            .push(target);
    }
    let branches = targets::branches(ctx, &bindings, &face_controls, endpoints, &body_parents);
    Ok(Some(Rig {
        branches,
        ik_links: Default::default(),
        ik_limits,
        explicit_targets: Default::default(),
        bindings,
        face_controls,
        guards,
        model,
        scale: Default::default(),
    }))
}

struct Overlay<'a> {
    base: Option<&'a animation_clip::Clip>,
    graph: &'a animation_parameters::GraphSource,
    clip: &'a animation_clip::Clip,
    window: animation_parameters::ClipWindow,
    influence: f64,
    length: f64,
    full: f64,
}

impl<'a> Overlay<'a> {
    fn new(store: &'a Store, graph: Option<&'a animation_parameters::GraphSource>,
        top: (&str,f64,animation_parameters::ClipWindow), length: f64) -> Option<Self> {
        let graph = graph?;
        if !graph.blend.as_ref()?.overlay || top.1 == 0. { return None; }
        let clip = store.animation_clips.get(top.0)?;
        let base = graph.blend.as_ref()?.arithmetic.then(|| store.animation_clips.get(&graph.id))
            .flatten().map(|c| c.as_ref());
        Some(Self { graph, base, clip, window: top.2, influence: top.1, length,
            full: clip["length"].as_f64()? })
    }

    fn time(&self, position: f64) -> f64 {
        let t = self.graph.sample_time(self.window,position,self.length,self.window.duration(self.full));
        self.window.time(t,self.full)
    }

    fn delta(frame: &mut CFrameValue, extra: &CFrameValue, amount: f64) -> mlua::Result<()> {
        let rot = cframe::slerp(cframe::IDENTITY_ROT, extra.rotation, amount)?;
        let rotation = movement::compose(frame,&CFrameValue::new([0.;3],rot)).rotation;
        *frame = CFrameValue::new(std::array::from_fn(|i| frame.position[i]+amount*extra.position[i]), rotation);
        Ok(())
    }

    fn base_weight(&self, name: &str, weight: f64) -> f64 {
        let base = self.graph.blend.as_ref().unwrap().stops[0].2;
        weight * self.graph.overlay_mask(base,name)
    }

    fn joint(&self, path: &[String], clip_time: f64, frame: &mut CFrameValue, weight: f64) -> mlua::Result<f64> {
        let name = &path[path.len()-1];
        let poses = self.clip.poses();
        let Ok(i) = poses.channels.binary_search_by(|c| c.path.as_slice().cmp(path)) else {
            return Ok(self.base_weight(name,weight));
        };
        let (extra,top_weight) = self.clip.sample_joint(i,&poses.channels[i],clip_time)?;
        let amount = self.influence * top_weight * self.graph.overlay_mask(self.window,name);
        let base = self.base_weight(name,weight);
        if self.base.is_some() {
            // Preserve lower-priority motion outside the coverage of both
            // inputs, without attenuating either input by the other's mask.
            let coverage = base.max(amount.abs().min(1.));
            if coverage == 0. { return Ok(0.); }
            if base != coverage {
                let original = std::mem::replace(frame,identity());
                Self::delta(frame,&original,base/coverage)?;
            }
            Self::delta(frame,&extra,amount/coverage)?;
            Ok(coverage)
        } else { Ok(base * (1. - amount)) }
    }

    fn number(&self, path: &[Rc<str>], position: f64, value: &mut f64, weight: f64) -> mlua::Result<f64> {
        let name = &path[path.len()-3];
        let base = self.base_weight(name,weight);
        let poses = self.clip.poses();
        let Ok(i) = poses.numbers.binary_search_by(|c| c.path.as_ref().cmp(path)) else {
            return Ok(base);
        };
        let (extra,top_weight) = self.clip.sample_number(i,&poses.numbers[i],self.time(position))?;
        let amount = self.influence * top_weight * self.graph.overlay_mask(self.window,name);
        if self.base.is_some() {
            let coverage = base.max(amount.abs().min(1.));
            if coverage == 0. { return Ok(0.); }
            *value = (*value * base + extra * amount) / coverage;
            Ok(coverage)
        } else { Ok(base * (1. - amount)) }
    }
}

struct Contribution {
    priority: i32,
    frame: CFrameValue,
    weight: f64,
}
fn identity() -> CFrameValue {
    CFrameValue::new([0.; 3], cframe::IDENTITY_ROT)
}
fn blend(contributions: &mut [Contribution]) -> mlua::Result<CFrameValue> {
    if let [single] = contributions {
        if single.weight >= 1. && single.weight.is_finite() {
            // Identity survives quaternion conversion and normalization
            // exactly. The sum starts at +0, including for signed zeros.
            if single.frame.rotation == cframe::IDENTITY_ROT {
                return Ok(CFrameValue::new(
                    single.frame.position.map(|v| 0. + v),
                    cframe::IDENTITY_ROT,
                ));
            }
            // One fully weighted input is its own sign reference. Preserve
            // quaternion validation and the final normalization of the mix.
            let q = cframe::matrix_quat(single.frame.rotation)?;
            return Ok(CFrameValue::new(
                single.frame.position.map(|v| 0. + v),
                cframe::quat_matrix(cframe::quat_unit(q.map(|v| 0. + v))?),
            ));
        }
    }
    contributions.sort_by_key(|v| std::cmp::Reverse(v.priority));
    let mut effective = Vec::with_capacity(contributions.len() + 1);
    let mut remaining = 1.;
    let mut cursor = 0;
    while cursor < contributions.len() && remaining > 1e-12 {
        let end = cursor
            + contributions[cursor..]
                .partition_point(|v| v.priority == contributions[cursor].priority);
        let sum = contributions[cursor..end]
            .iter()
            .map(|v| v.weight)
            .sum::<f64>();
        if sum > 0. {
            let take = sum.min(remaining);
            for item in &contributions[cursor..end] {
                effective.push((&item.frame, item.weight / sum * take));
            }
            remaining -= take;
        }
        cursor = end;
    }
    let rest = identity();
    if remaining > 0. {
        effective.push((&rest, remaining));
    }
    // A weighted sum of identity rotations with positive total weight
    // normalizes to identity, including blends that fade toward rest.
    // Keep position arithmetic in the original order and fall back for
    // nonstandard weights so quaternion errors remain observable.
    if effective.iter().all(|(frame, w)| (0.0..=1.0).contains(w)
        && frame.rotation == cframe::IDENTITY_ROT)
        && effective.iter().any(|(_, w)| *w > 0.)
    {
        let mut position = [0.; 3];
        for (frame, weight) in effective {
            for i in 0..3 {
                position[i] += frame.position[i] * weight;
            }
        }
        return Ok(CFrameValue::new(position, cframe::IDENTITY_ROT));
    }
    blend_rotations(&effective)
}

fn blend_rotations(effective: &[(&CFrameValue, f64)]) -> mlua::Result<CFrameValue> {
    let mut position = [0.; 3];
    let mut rotation = [0.; 4];
    let reference = effective
        .iter()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(f, _)| cframe::matrix_quat(f.rotation))
        .transpose()?
        .unwrap_or([0., 0., 0., 1.]);
    for &(frame, weight) in effective {
        let q = cframe::matrix_quat(frame.rotation)?;
        let sign = if q.iter().zip(reference).map(|(a, b)| a * b).sum::<f64>() < 0. {
            -1.
        } else {
            1.
        };
        for i in 0..3 {
            position[i] += frame.position[i] * weight;
        }
        for i in 0..4 {
            rotation[i] += q[i] * weight * sign;
        }
    }
    Ok(CFrameValue::new(
        position,
        cframe::quat_matrix(cframe::quat_unit(rotation)?),
    ))
}

type FaceKey = (Rc<str>, Rc<str>);
/// Sorted by instance then property, unique after mixing. Diff the two
/// frames in one walk, keeping ordinary writes ahead of all releases.
type FaceValues = Vec<(FaceKey, f64)>;
type FaceWrite = (Rc<str>, Rc<str>, f64);

fn face_changes(
    ctx: &WorldRef,
    old: &FaceValues,
    next: &FaceValues,
    known: bool,
    touched: &FrameMap<Box<str>, ()>,
) -> Vec<FaceWrite> {
    let mut writes = Vec::new();
    let mut releases = Vec::new();
    let mut prior = old.iter().peekable();
    for (pair @ (id, key), value) in next {
        while prior.peek().is_some_and(|(p, _)| p < pair) {
            releases.push(prior.next().unwrap());
        }
        if let Some((_, prev)) = prior.next_if(|(p, _)| p == pair) {
            if known && prev == value && !touched.contains_key(id.as_ref()) {
                continue;
            }
        }
        writes.push((id.clone(), key.clone(), *value));
    }
    // Only release values still owned by us. An intervening external
    // write or replacement of the target must survive stopping the track.
    for ((id, key), value) in releases.into_iter().chain(prior) {
        if current_number_is(ctx, id, key, *value)
            && ctx.borrow().nodes.is_live(id)
        {
            writes.push((id.clone(), key.clone(), 0.));
        }
    }
    writes
}

// Most channels have one track. Store its sample in the map, and only
// allocate a list for tracks that actually overlap. Preserve insertion
// order, including equal-priority tracks, for stable floating-point sums.
enum FaceMix {
    Single(NumberContribution),
    Multiple(Vec<NumberContribution>),
}

impl FaceMix {
    fn push(&mut self, next: NumberContribution) {
        match self {
            Self::Single(first) => *self = Self::Multiple(vec![*first, next]),
            Self::Multiple(items) => items.push(next),
        }
    }
    fn value(&mut self) -> f64 {
        match self {
            Self::Single(first) if first.weight == 1. => (0. + first.value).clamp(0., 1.),
            Self::Single(first) => blend_numbers(std::slice::from_mut(first)),
            Self::Multiple(items) => blend_numbers(items),
        }
    }
}

#[derive(Clone, Copy)]
struct NumberContribution {
    priority: i32,
    value: f64,
    weight: f64,
}

/// A track normally addresses one face, with each property in sorted
/// order. Append those samples directly; index by name only if paths
/// overlap, channels arrive out of order or a second track targets it.
#[derive(Default)]
struct FaceGroup {
    channels: Vec<(Rc<str>, FaceMix)>,
    indices: FrameMap<Rc<str>, usize>,
}

impl FaceGroup {
    fn add(&mut self, key: &Rc<str>, sample: NumberContribution, total: &mut usize) -> mlua::Result<()> {
        if self.indices.is_empty() && self.channels.last().is_some_and(|(k, _)| k >= key) {
            self.indices.extend(self.channels.iter().enumerate().map(|(i, (name, _))| (name.clone(), i)));
        }
        if !self.indices.is_empty() {
            if let Some(&index) = self.indices.get(key) {
                self.channels[index].1.push(sample);
                return Ok(());
            }
        }
        if *total >= 4096 {
            return Err(err("animation frame exceeds 4096 targets"));
        }
        if !self.indices.is_empty() {
            self.indices.insert(key.clone(), self.channels.len());
        }
        *total += 1;
        self.channels.push((key.clone(), FaceMix::Single(sample)));
        Ok(())
    }
}

fn finish_faces(groups: FrameMap<Rc<str>, FaceGroup>, count: usize) -> FaceValues {
    let mut groups = groups.into_iter().collect::<Vec<_>>();
    groups.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut desired = FaceValues::with_capacity(count);
    for (id, mut group) in groups {
        if !group.indices.is_empty() {
            group.channels.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        }
        desired.extend(group.channels.into_iter().map(|(key, mut mix)| ((id.clone(), key), mix.value())));
    }
    desired
}

fn blend_numbers(contributions: &mut [NumberContribution]) -> f64 {
    contributions.sort_by_key(|v| std::cmp::Reverse(v.priority));
    let mut remaining = 1.;
    let mut value = 0.;
    let mut cursor = 0;
    while cursor < contributions.len() && remaining > 1e-12 {
        let end = cursor
            + contributions[cursor..]
                .partition_point(|v| v.priority == contributions[cursor].priority);
        let sum = contributions[cursor..end]
            .iter()
            .map(|v| v.weight)
            .sum::<f64>();
        if sum > 0. {
            let take = sum.min(remaining);
            for item in &contributions[cursor..end] {
                value += item.value * item.weight / sum * take;
            }
            remaining -= take;
        }
        cursor = end;
    }
    value.clamp(0., 1.)
}

// ScaleTo changes engine-owned transforms without transferring ownership
// to a script. Stage exact replacements before the atomic geometry write.
pub(crate) fn prepare_pose_scale(
    lua: &Lua, ctx: &WorldRef, writes: &[world::PoseWrite],
) -> impl FnOnce(&Lua, &[String], f64) + use<> {
    let mut replacements = Vec::new();
    let mut relinquished = HashSet::new();
    if let Some(store) = lua.app_data_ref::<Store>() {
        let owned = &store.animation_poses.owned;
        if !owned.is_empty() {
            for write in writes {
                let Some(value) = write.fields.get("Transform") else { continue };
                let Ok(i) = owned.binary_search_by(|(id, _)| id.cmp(&write.id)) else { continue };
                // A script's scaled edit can coincide with our old pose.
                // Decide ownership against the original, not the result.
                if !current_is(ctx, &write.id, &owned[i].1) {
                    relinquished.insert(i);
                } else if let Ok(frame) = movement::cframe_from_json_lenient(value) {
                    replacements.push((i, frame));
                }
            }
        }
    }
    move |lua, ids, ratio| {
        if let Some(mut store) = lua.app_data_mut::<Store>() {
            let state = &mut store.animation_poses;
            for (i, frame) in replacements {
                state.owned[i].1 = frame;
            }
            if !relinquished.is_empty() {
                let mut i = 0;
                state.owned.retain(|_| {
                    let keep = !relinquished.contains(&i);
                    i += 1;
                    keep
                });
            }
            state.ik.scale(ids, ratio);
        }
    }
}

fn current_is(ctx: &WorldRef, id: &str, frame: &CFrameValue) -> bool {
    world::get_property(ctx, id, "Transform").is_ok_and(|v| {
        let p = v.get("$cframe").and_then(|v| v.get("position")).and_then(Json::as_array);
        let r = v.get("$cframe").and_then(|v| v.get("rotation")).and_then(Json::as_array);
        p.is_some_and(|v| {
            v.len() == 3
                && v.iter()
                    .zip(frame.position)
                    .all(|(a, b)| a.as_f64() == Some(b))
        }) && r.is_some_and(|v| {
            v.len() == 9
                && v.iter()
                    .zip(frame.rotation)
                    .all(|(a, b)| a.as_f64() == Some(b))
        })
    })
}
fn current_number_is(ctx: &WorldRef, id: &str, key: &str, expected: f64) -> bool {
    world::face_number(ctx, id, key).is_ok_and(|v| v == Some(expected))
}
struct Plan {
    ik: ik::Results,
    /// The first owned_len rows remain under animation control. Releases
    /// follow them in their original ID order, for this commit only.
    targets: Vec<(String, CFrameValue)>,
    owned_len: usize,
    numbers: Vec<FaceWrite>,
    /// The rigs whose joint ends guard this evaluation (see `guards`).
    guard_rigs: Vec<Rc<Rig>>,
    owned_numbers: FaceValues,
}
/// The frame's maps are rebuilt every frame; their order is never used (see the sorts
/// below), so a fast hasher serves.
type FrameMap<K, V> = HashMap<K, V, foldhash::fast::RandomState>;
fn plan(ctx: &WorldRef, store: &Store) -> mlua::Result<Plan> {
    // Each playing Animator's rig and its model's scale (read once a frame: nothing
    // in this plan writes).
    let mut rigs: FrameMap<String, (Option<Rc<Rig>>, std::cell::OnceCell<f64>)> = FrameMap::default();
    let mut cache = store.animation_poses.rigs.borrow_mut();
    // Cached rigs whose joint references (Part0/Part1, Attachment0/1) were confirmed at
    // the last plan and whose joints the node map's change log has not named since: their
    // references still hold without reading each one again (every joint of every rig
    // decoded its references on every frame).
    let now = ctx.borrow().nodes.sync_cursor();
    // The cursor precedes *all* writes, including the engine's and those
    // from callbacks. Failed plans never establish new ownership.
    let mut touched: FrameMap<Box<str>, ()> = FrameMap::default();
    let previous = match store.animation_poses.refs_cursor.replace(Some(now)) {
        Some(prev) if !cache.is_empty() => {
            // Pose batches cannot edit Part0/1 or Attachment0/1. In an
            // animating rig this usually leaves no references to recheck.
            let mut overflow = false;
            let known = ctx.borrow().nodes.general_changes_since(prev, |id| {
                if !overflow && !touched.contains_key(id) {
                    if touched.len() >= 1024 || id.len() > 128 {
                        overflow = true;
                        return;
                    }
                    touched.insert(id.into(), ());
                }
            });
            (known && !overflow).then_some(prev)
        }
        _ => None,
    };
    let numbers_known = previous.is_some() && store.animation_poses.last_error.is_none();
    // Only inspect animators this frame actually uses. Other cache entries
    // can be dropped at the end of the plan without copying their IDs.
    let refs_hold = |entry: &CachedRig| {
        previous.is_some() && entry.refs_checked == previous
            && (touched.is_empty()
                || !entry.refs.iter().any(|(id, _, _)| touched.contains_key(id.as_str())))
    };
    let mut contributions: FrameMap<Rc<str>, Vec<Contribution>> =
        FrameMap::with_capacity_and_hasher(store.animation_poses.owned.len(), Default::default());
    let mut face_groups: FrameMap<Rc<str>, FaceGroup> = FrameMap::default();
    let mut face_count = 0;
    let mut used_rigs: Vec<Rc<Rig>> = Vec::new();
    let mut work = 0usize;
    let mut evaluate = |animator: &str, timeline: &str, position: f64, length: Option<f64>,
                        priority: i32, gain: f64, graph: Option<&animation_parameters::GraphSource>,
                        params: Option<&mlua::Table>, track: Option<&TrackState>| -> mlua::Result<()> {
        let blend = graph.and_then(|g| g.blend.as_ref());
        if let Some(g) = graph { g.prepare_masks(params); }
        let samples = blend.map_or_else(|| [(timeline, 1., graph.map(|g| g.window).unwrap_or_default()),
            ("", 0., Default::default()), ("", 0., Default::default())], |b| b.samples(params));
        let overlay = Overlay::new(&store,graph,samples[1],length.unwrap_or_default());
        let mut folded = if let Some(g) = graph.filter(|_| blend.is_some_and(|b| b.layers.is_some())) {
            Some(composite::Fold::sample(&store,g,params,position,length.unwrap_or_default(),&mut work,None)?)
        } else { None };
        let inputs = samples.into_iter().chain(blend.into_iter().flat_map(|b| b.composite_inputs()));
        for (index,(source, influence, window)) in inputs.enumerate() {
            let above = overlay.as_ref().filter(|_| index==0);
            let base = overlay.as_ref().filter(|_| index==1).and_then(|o| o.base);
            if influence == 0. { continue; }
            let Some(clip) = store.animation_clips.get(source) else {
                continue;
            };
            if blend.is_some() {
                clip.touch(store.clock);
            }
            let full = clip["length"].as_f64().unwrap_or_default();
            let time = match (graph, length) {
                (Some(g), Some(length)) if length > 0. =>
                    g.sample_time(window, position, length, window.duration(full)),
                _ => position,
            };
            let time = if graph.is_some() { window.time(time, full) } else { time };
            let poses = clip.poses();
            if poses.channels.is_empty() && poses.numbers.is_empty() {
                continue;
            }
            if !rigs.contains_key(animator) {
                let hold = cache.get(animator).is_some_and(refs_hold);
                let rig = cached_rig(ctx, &mut cache, animator, hold, now)?;
                used_rigs.extend(rig.clone());
                rigs.insert(animator.to_owned(), (rig, Default::default()));
            }
            let Some((Some(rig), scale)) = rigs.get(animator) else {
                continue;
            };
            for (channel_index,channel) in poses.channels.iter().enumerate() {
                work += 1;
                if work > 65_536 {
                    return Err(err("animation frame exceeds 65536 channel evaluations"));
                }
                let path = &channel.path;
                if path.len() < 2 {
                    continue;
                }
                let name = &path[path.len()-1];
                let mask = graph.map_or(1., |g| if above.is_some() || folded.is_some() { g.output_mask(name) } else { g.mask_weight(window,name) });
                if mask == 0. { continue; }
                let Some(targets) = targets::joints(ctx, rig, track, path) else {
                    continue;
                };
                // A face clip can contain a Head pose but no bound joints.
                // Resolve model scale only on the first joint we can drive.
                let scale = *scale.get_or_init(|| {
                    let value = rig.scale.get()
                        .filter(|(cursor, _)| Some(*cursor) == previous
                            && !touched.contains_key(rig.model.as_str()))
                        .map_or_else(|| movement::model_scale_or_one(ctx, &rig.model), |(_, v)| v);
                    rig.scale.set(Some((now, value)));
                    value
                });
                let (mut frame, weight) = if let Some(f) = &mut folded {
                    let Some(frame) = f.joints.remove(path) else { continue };
                    frame
                } else { clip.sample_joint(channel_index,channel,time)? };
                let influence = if let Some(base) = base {
                    if base.poses().channels.binary_search_by(|c| c.path.cmp(path)).is_ok() { continue; }
                    let extra = std::mem::replace(&mut frame,identity());
                    Overlay::delta(&mut frame,&extra,influence)?;
                    1.
                } else { influence };
                let weight = above.map_or(Ok(weight),|o| o.joint(path,o.time(position),&mut frame,weight))?;
                if weight == 0. && above.is_some() { continue; }
                if scale != 1. {
                    frame = CFrameValue::new(frame.position.map(|v| v * scale), frame.rotation);
                }
                for id in targets {
                    if contributions.len() >= 4096 && !contributions.contains_key(id) {
                        return Err(err("animation frame exceeds 4096 targets"));
                    }
                    work += 1;
                    if work > 65_536 {
                        return Err(err("animation frame exceeds 65536 channel evaluations"));
                    }
                    contributions
                        .entry(id.clone())
                        .or_insert_with(|| Vec::with_capacity(1))
                        .push(Contribution {
                            priority: if priority == 1000 { -1 } else { priority },
                            frame: frame.clone(),
                            weight: weight * gain * influence * mask,
                        });
                }
            }
            // Numeric paths share Head/FaceControls/property. Resolve once
            // for a single head or override; only duplicates need the prefix.
            let Some(first) = poses.numbers.first() else { continue };
            let faces = targets::faces(ctx, rig, track, &first.path).unwrap_or_default();
            let mut single = if let [id] = faces {
                Some(face_groups.remove(id).unwrap_or_default())
            } else {
                None
            };
            for (channel_index,channel) in poses.numbers.iter().enumerate() {
                work += 1;
                if work > 65_536 {
                    return Err(err("animation frame exceeds 65536 channel evaluations"));
                }
                if faces.is_empty() || !channel.binds_face_float {
                    continue;
                }
                let property = channel.path.last().unwrap();
                let name = &channel.path[channel.path.len()-3];
                let mask = graph.map_or(1., |g| if above.is_some() || folded.is_some() { g.output_mask(name) } else { g.mask_weight(window,name) });
                if mask == 0. { continue; }
                let (mut value, weight) = if let Some(f) = &mut folded {
                    let Some(value) = f.numbers.remove(&channel.path) else { continue };
                    value
                } else { clip.sample_number(channel_index,channel,time)? };
                let influence = if let Some(base) = base {
                    if base.poses().numbers.binary_search_by(|c| c.path.cmp(&channel.path)).is_ok() { continue; }
                    value *= influence;
                    1.
                } else { influence };
                let weight = above.map_or(Ok(weight),|o| o.number(&channel.path,position,&mut value,weight))?;
                if weight == 0. && above.is_some() { continue; }
                let sample = NumberContribution {
                    priority: if priority == 1000 { -1 } else { priority },
                    value,
                    weight: weight * gain * influence * mask,
                };
                let mut add = |group: &mut FaceGroup| -> mlua::Result<()> {
                    group.add(property, sample, &mut face_count)?;
                    work += 1;
                    if work > 65_536 {
                        return Err(err("animation frame exceeds 65536 channel evaluations"));
                    }
                    Ok(())
                };
                if let Some(group) = &mut single {
                    add(group)?;
                } else {
                    for id in targets::matching(rig, faces, &channel.path[..channel.path.len()-2]) {
                        add(face_groups.entry(id.clone()).or_default())?;
                    }
                }
            }
            if let Some(group) = single {
                face_groups.insert(faces[0].clone(), group);
            }
        }
        Ok(())
    };
    for track in &store.tracks {
        let t = track.borrow();
        if t.active && t.weight > 0. {
            evaluate(&t.animator, t.timeline(), t.position, t.length, t.priority, t.weight,
                t.graph_source.as_deref(), t.parameters.as_deref(), Some(&t))?;
        }
    }
    // Stable accumulation order even when several players share a rig.
    let mut players: Vec<_> = store.players.iter().filter(|(_, p)| p.posing).collect();
    players.sort_unstable_by_key(|(id, _)| *id);
    for (id, p) in players {
        if !ctx.borrow().nodes.is_live(id) || world::stored_property(ctx, id, "Enabled") == Some(Json::Bool(false)) { continue; }
        let Some(clip) = store.animation_clips.get(&p.timeline) else { continue };
        let position = world::stored_property(ctx, id, "TimePosition").and_then(|v| v.as_f64()).unwrap_or(0.);
        let priority = p.priority.or_else(|| clip.get("priority")?.as_i64()?.try_into().ok()).unwrap_or(1000);
        evaluate(id, &p.timeline, position, timeline_length(clip, p.graph.as_ref()), priority, 1.,
            p.graph.as_ref(), store.player_parameters.get(id), None)?;
    }
    // Blend in id order, as before (the first error must be the same one).
    let mut contributions = contributions.into_iter().collect::<Vec<_>>();
    contributions.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut targets = Vec::with_capacity(contributions.len());
    for (id, mut contributions) in contributions {
        targets.push((String::from(&*id), blend(&mut contributions)?));
    }
    // Process controls in priority order on top of the blended tracks. A rig
    // can have controls without playing a clip, or both in the same frame.
    let ik = ik::evaluate(ctx, store, &mut targets, &mut cache, |animator, cache| {
        if let Some((rig, _)) = rigs.get(animator) {
            return rig.clone();
        }
        let hold = cache.get(animator).is_some_and(refs_hold);
        let rig = cached_rig(ctx, cache, animator, hold, now).ok().flatten();
        used_rigs.extend(rig.clone());
        rigs.insert(animator.to_owned(), (rig.clone(), Default::default()));
        rig
    });
    cache.retain(|animator, _| rigs.contains_key(animator));
    drop(cache);
    let desired_numbers = finish_faces(face_groups, face_count);
    let owned_len = targets.len();
    let mut next = 0;
    // Release only values still owned by the last evaluation. Later script
    // writes and replacement received poses must survive stopping the track.
    for (id, frame) in &store.animation_poses.owned {
        while next < owned_len && targets[next].0 < *id {
            next += 1;
        }
        if (next == owned_len || targets[next].0 != *id)
            && current_is(ctx, id, frame)
            && ctx.borrow().nodes.get(id).is_some_and(|n| !n.destroyed)
        {
            targets.push((id.clone(), store.animation_poses.ik.rest(id).unwrap_or_else(identity)));
        }
    }
    let numbers = face_changes(ctx, &store.animation_poses.owned_numbers, &desired_numbers,
        numbers_known, &touched);
    Ok(Plan {
        ik,
        targets,
        numbers,
        guard_rigs: used_rigs,
        owned_len,
        owned_numbers: desired_numbers,
    })
}
/// Every joint end of the evaluated rigs. Only an Actor's journal carries them;
/// the root VM needs them only for the size limit, which a total within the
/// limit already satisfies, so it skips building the set.
fn guards(ctx: &WorldRef, rigs: &[Rc<Rig>]) -> Vec<String> {
    const LIMIT: usize = 2 * 4096;
    if !world::uses_actor_namespace(ctx) && rigs.iter().map(|rig| rig.guards.len()).sum::<usize>() <= LIMIT {
        return Vec::new();
    }
    rigs.iter()
        .flat_map(|rig| rig.guards.iter().cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}
pub(super) fn step(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    let prepared = plan(ctx, &ensure_store(lua));
    // Engine setters may install per-VM state. Release the app-data borrow first.
    let result = prepared.and_then(|plan| {
        // Each face value as it stands, read once: between here and its write
        // below only engine code runs (joint poses, derived geometry, signals that
        // queue their handlers), and none of it writes a FaceControls value; the
        // writes below each go to a different (FaceControls, property) pair.
        let mut current = Vec::with_capacity(plan.numbers.len());
        for (id, key, _) in &plan.numbers {
            let Some(value) = world::face_number(ctx, id, key)? else {
                return Err(err("animated FaceControls property must be numeric"));
            };
            current.push(value);
        }
        movement::apply_animation_poses(lua, ctx, &plan.targets, &guards(ctx, &plan.guard_rigs))?;
        // Face values change nothing derived (attachments, joints, mass), so the
        // derived refresh runs once after them rather than after each one.
        let mut emitted = false;
        let written = plan.numbers.iter().zip(&current).try_for_each(|((id, key, value), current)| -> mlua::Result<()> {
            if *current != *value {
                world::set_animated_face(lua, ctx, id, key, *value)?;
                emitted = true;
            }
            Ok(())
        });
        if emitted {
            world::refresh_derived_properties(lua)?;
        }
        written?;
        let mut owned = plan.targets;
        owned.truncate(plan.owned_len);
        // A stopped rig should not keep a peak-sized pose buffer alive.
        if owned.capacity() > owned.len().saturating_mul(2) {
            owned.shrink_to_fit();
        }
        Ok((owned, plan.owned_numbers, plan.ik))
    });
    let mut store = ensure_store(lua);
    match result {
        Ok((owned, owned_numbers, ik)) => {
            store.animation_poses.ik = ik;
            store.animation_poses.owned = owned;
            store.animation_poses.owned_numbers = owned_numbers;
            store.animation_poses.last_error = None;
        }
        Err(error) => {
            let message = error.to_string();
            if store.animation_poses.last_error.as_ref() != Some(&message) {
                let mut w = ctx.borrow_mut();
                let rows = w
                    .effects
                    .entry("animation_pose_errors")
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
                    .unwrap();
                if rows.len() >= 128 {
                    rows.remove(0);
                }
                rows.push(json!({"operation":"animation_pose_batch","error":message}));
                store.animation_poses.last_error = Some(message);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "animation_poses_tests.rs"]
mod tests;
