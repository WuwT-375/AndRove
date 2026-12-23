//! Current-world joint registration and rigid connectivity. No force solver.
use super::{
    geometry, values,
    world::{self, WorldRef},
};
use mlua::{Lua, MultiValue, Value};
use serde_json::{json, Value as Json};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::{Rc, Weak},
};

#[path = "joint_events.rs"]
mod events;
pub(crate) use events::{refresh, watch_signal};
fn err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(message.into())
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Scope {
    All,
    Rigid,
}
pub(crate) const RIGID_CLASSES: &[&str] = &[
    "Weld", "Snap", "Glue", "ManualGlue", "ManualWeld", "Motor", "Motor6D", "WeldConstraint",
    "AnimationConstraint", "RigidConstraint",
];
pub(crate) fn rigid_class(class: &str) -> bool {
    RIGID_CLASSES.contains(&class)
}
/// Rigid joints without writable C0/C1. Socket joints take their offsets
/// from the live attachment chains; weld constraints keep the captured pose.
pub(crate) fn offset_joint(class: &str) -> bool {
    class == "WeldConstraint" || socket_joint(class)
}
pub(crate) fn socket_joint(class: &str) -> bool {
    matches!(class, "AnimationConstraint" | "RigidConstraint")
}
/// Whether a joint of a rigid class joins its parts into one assembly. An
/// AnimationConstraint (the avatar joint upgrade's R15 joints: NDS characters)
/// does only while IsKinematic is true, as on Roblox (checked on a server:
/// kinematic, its parts share AssemblyRootPart and a CFrame write on one moves
/// the other; not kinematic or disabled, they are separate assemblies).
fn rigid_joint(ctx: &world::World, id: &str, class: &str) -> bool {
    rigid_class(class)
        && (class != "AnimationConstraint"
            || property_in_world(ctx, id, "IsKinematic").ok().and_then(|v| v.as_bool()) == Some(true))
}
pub(crate) fn joint_class(class: &str) -> bool {
    matches!(class, "WeldConstraint" | "NoCollisionConstraint")
        || world::class_chain(class)
            .iter()
            .any(|c| matches!(c.as_str(), "JointInstance" | "Constraint"))
}
fn part_endpoints(class: &str) -> bool {
    matches!(class, "WeldConstraint" | "NoCollisionConstraint")
        || world::class_chain(class)
            .iter()
            .any(|c| c == "JointInstance")
}
pub(super) fn breakable_joint_class(class: &str) -> bool {
    class == "WeldConstraint"
        || world::class_chain(class)
            .iter()
            .any(|c| c == "JointInstance")
}
pub(crate) fn is_joint(ctx: &WorldRef, id: &str) -> bool {
    ctx.borrow().nodes.class_name(id).is_some_and(joint_class)
}

pub(crate) fn property_in_world(ctx: &world::World, id: &str, key: &str) -> mlua::Result<Json> {
    if ctx.nodes.is_materialized(id) {
        return world::get_property_from_world(ctx, id, key);
    }
    let Some(class) = ctx.nodes.class_name(id) else {
        return Err(err("instance is not in this world"));
    };
    let Some(projected) = ctx.nodes.projected(id) else {
        return world::get_property_from_world(ctx, id, key);
    };
    if class == "WeldConstraint" && matches!(key, "Part0" | "Part1") {
        // Select by revision before decoding: a newer null disconnects.
        return world::get_property_from_world(ctx, id, key);
    }
    // Terrain is always anchored, whatever the server sends (Brookhaven's
    // sends false; read true on a real 0.751 client, 23 Dec 2026). The full
    // read knows; the received value must not reach joints and Active.
    if class == "Terrain" && key == "Anchored" {
        return world::get_property_from_world(ctx, id, key);
    }
    if let Some(value) = projected.property(key).map_err(mlua::Error::RuntimeError)? {
        return Ok(value);
    }
    // A property replicated under its wire name (WeldConstraint.Part0 as
    // Part0Internal), as the Lua read resolves it.
    if let Some(wire_key) = super::world_aliases::wire_key(class, key) {
        if let Some(value) = projected.property(wire_key).map_err(mlua::Error::RuntimeError)? {
            if let Some(value) = super::world_aliases::from_wire(class, wire_key, &value)
                .map_err(mlua::Error::RuntimeError)?
            {
                return Ok(value);
            }
        }
    }
    if projected.raw().record_field("received_creation_complete") == Some(json!(true)) {
        if let Ok((value, _)) = world::constructor_default(class, key) {
            return Ok(value);
        }
    }
    Err(err(format!(
        "property '{key}' unavailable in snapshot for {class} ({class})"
    )))
}

/// Resolve a container without treating missing ancestry as a detached object.
pub(crate) fn container(
    ctx: &WorldRef,
    start: &str,
    allow_service: bool,
) -> mlua::Result<Option<String>> {
    container_in(&ctx.borrow(), start, allow_service)
}
fn is_a_in(w: &world::World, id: &str, class: &str) -> bool {
    w.nodes
        .class_name(id)
        .is_some_and(|c| c == class || world::class_chain(c).iter().any(|p| p == class))
}
fn container_in(
    ctx: &world::World,
    start: &str,
    allow_service: bool,
) -> mlua::Result<Option<String>> {
    walk_container(ctx, start, allow_service, false)
}

/// A streamed sensor has no environment until its world root resolves.
/// Still reject cycles and overlong chains, just as for joint operations.
pub(super) fn sensor_root(ctx: &WorldRef, start: &str) -> mlua::Result<Option<String>> {
    walk_container(&ctx.borrow(), start, false, true)
}

fn walk_container(
    ctx: &world::World,
    start: &str,
    allow_service: bool,
    allow_missing: bool,
) -> mlua::Result<Option<String>> {
    // Most pose writes only cross a few parents. Borrow their IDs and
    // read each header once. Start tracking visited IDs on longer paths;
    // a cycle wholly in the short prefix still repeats after that point.
    let mut current = Some(std::borrow::Cow::Borrowed(start));
    let mut seen = HashSet::with_hasher(foldhash::fast::RandomState::default());
    let mut depth = 0usize;
    while let Some(id) = current {
        depth += 1;
        if depth > 100_000 || (depth > 8 && !seen.insert(id.clone())) {
            return Err(err("joint ancestry contains a cycle or exceeds its limit"));
        }
        let Some((class, live, parent)) = ctx.nodes.ancestry_header(&id) else {
            if allow_missing {
                return Ok(None);
            }
            return Err(err("joint ancestry is unresolved"));
        };
        if !live {
            return Ok(None);
        }
        if world::class_is_a_pub(class, "WorldRoot") {
            return Ok(Some(id.into_owned()));
        }
        if allow_service && class == "JointsService" {
            return Ok(Some("@JointsService".into()));
        }
        current = parent;
    }
    Ok(None)
}
/// The graph's maps are rebuilt on every topology change and were mostly SipHash time;
/// foldhash (as NodeMap uses) is several times faster on short id strings. Nothing
/// depends on their iteration order.
pub(crate) type FastMap<K, V> = HashMap<K, V, foldhash::fast::RandomState>;

/// `container_in` for every joint and endpoint of one graph build. The world does not change
/// during a build and joints in one model share their ancestors, so each walk records its
/// answer for every instance it passed and later walks stop at the first known one. Only
/// answers are recorded; a walk that fails (unresolved or cyclic ancestry) fails again.
#[derive(Default)]
struct Containers {
    known: [FastMap<String, Option<String>>; 2],
    /// Whether each class met is a WorldRoot.
    world_roots: FastMap<String, bool>,
}
impl Containers {
    fn of(&mut self, ctx: &world::World, start: &str, allow_service: bool) -> mlua::Result<Option<String>> {
        let Self { known, world_roots } = self;
        let known = &mut known[usize::from(allow_service)];
        if let Some(answer) = known.get(start) {
            return Ok(answer.clone());
        }
        let mut path: Vec<String> = Vec::new();
        let mut current = Some(start.to_owned());
        let mut answer = None;
        while let Some(id) = current {
            if let Some(found) = known.get(&id) {
                answer = found.clone();
                break;
            }
            if path.len() >= 100_000 || (path.len() > 1024 && path.contains(&id)) {
                return Err(err("joint ancestry contains a cycle or exceeds its limit"));
            }
            // One record lookup per step: class, liveness and parent together.
            let Some((class, live, parent)) = ctx.nodes.ancestry_header(&id) else {
                return Err(err("joint ancestry is unresolved"));
            };
            let world_root = match world_roots.get(class) {
                Some(&cached) => cached,
                None => {
                    let is_root = class == "WorldRoot"
                        || world::class_chain(class).iter().any(|c| c == "WorldRoot");
                    world_roots.insert(class.to_owned(), is_root);
                    is_root
                }
            };
            let next = if !live {
                None
            } else if world_root {
                answer = Some(id.clone());
                None
            } else if allow_service && class == "JointsService" {
                answer = Some("@JointsService".into());
                None
            } else {
                parent.map(std::borrow::Cow::into_owned)
            };
            let done = next.is_none();
            path.push(id);
            if done {
                break;
            }
            current = next;
        }
        for id in path {
            known.insert(id, answer.clone());
        }
        Ok(answer)
    }
}
fn endpoint(
    ctx: &world::World,
    joint: &str,
    key: &str,
    attachment: bool,
    deps: &mut Vec<String>,
) -> mlua::Result<Option<String>> {
    let value = property_in_world(ctx, joint, key)?;
    endpoint_value(ctx, &value, attachment, deps)
}

fn endpoint_value(
    ctx: &world::World,
    value: &Json,
    attachment: bool,
    deps: &mut Vec<String>,
) -> mlua::Result<Option<String>> {
    if value.is_null() {
        return Ok(None);
    }
    let id = value
        .get("$ref")
        .and_then(Json::as_str)
        .ok_or_else(|| err("invalid joint endpoint reference"))?
        .to_owned();
    // The answer depends on this instance (missing or not) and, for an
    // attachment, on every ancestor walked up to its part.
    deps.push(id.clone());
    if !ctx.nodes.contains_key(&id) {
        return Err(err("joint endpoint is unresolved"));
    }
    if !ctx.nodes.is_live(&id) {
        return Ok(None);
    }
    if !is_a_in(ctx, &id, if attachment { "Attachment" } else { "BasePart" }) {
        // A removal reports just the subtree root. Even an invalid endpoint
        // changes from a class error to an inactive joint when removed.
        record_ancestors(ctx, &id, deps);
        return Err(err("joint endpoint has incorrect class"));
    }
    if !attachment {
        return Ok(Some(id));
    }
    attachment_part(ctx, id, |parent| deps.push(parent.to_owned()))
}

/// After checking for a BasePart, stop at the first independent frame.
/// Folders pass through, but a model pivot or camera owns its own pose.
pub(crate) fn attachment_boundary(class: &str) -> bool {
    match class {
        "Attachment" | "Bone" | "Folder" => false,
        "Camera" | "PVInstance" | "WorldRoot" => true,
        _ => world::class_chain(class).iter().any(|c| c == "PVInstance" || c == "WorldRoot"),
    }
}

pub(super) fn attachment_part(
    ctx: &world::World,
    mut id: String,
    mut visit: impl FnMut(&str),
) -> mlua::Result<Option<String>> {
    let mut seen = HashSet::new();
    loop {
        let Some(parent) = ctx.nodes.parent(&id).flatten() else {
            return Ok(None);
        };
        id = parent;
        visit(&id);
        if !ctx.nodes.contains_key(&id) {
            return Err(err("attachment endpoint ancestor is unresolved"));
        }
        if !ctx.nodes.is_live(&id) {
            return Ok(None);
        }
        if is_a_in(ctx, &id, "BasePart") {
            return Ok(Some(id));
        }
        if ctx.nodes.class_name(&id).is_some_and(attachment_boundary) {
            return Ok(None);
        }
        if !seen.insert(id.clone()) || seen.len() >= 100_000 {
            return Err(err(
                "attachment endpoint ancestry contains a cycle or exceeds its limit",
            ));
        }
    }
}
pub(crate) fn pending_endpoints(
    ctx: &world::World,
    joint: &str,
    key: &str,
    value: &Json,
) -> Option<[String; 2]> {
    let socket = socket_joint(ctx.nodes.class_name(joint)?);
    let keys = if socket {
        ["Attachment0", "Attachment1"]
    } else {
        ["Part0", "Part1"]
    };
    let mut deps = Vec::new();
    let mut part = |name: &str| {
        if name == key {
            endpoint_value(ctx, value, socket, &mut deps)
        } else {
            endpoint(ctx, joint, name, socket, &mut deps)
        }
        .ok()
        .flatten()
    };
    Some([part(keys[0])?, part(keys[1])?])
}

fn enum_number(ctx: &world::World, id: &str, key: &str, kind: &str, max: i64) -> mlua::Result<i64> {
    let value = property_in_world(ctx, id, key)?;
    let raw = if let Some(e) = value.get("$enum") {
        if e["type"] != kind {
            return Err(err("constraint mode has the wrong enum type"));
        }
        &e["value"]
    } else {
        &value
    };
    raw.as_f64()
        .filter(|n| n.is_finite() && n.fract() == 0. && *n >= 0. && *n <= max as f64)
        .map(|n| n as i64)
        .ok_or_else(|| err("constraint mode is unavailable or invalid"))
}
pub(super) fn single_endpoint(ctx: &world::World, id: &str, class: &str) -> mlua::Result<bool> {
    match class {
        "VectorForce" | "Torque" | "LinearVelocity" | "AngularVelocity" => {
            Ok(enum_number(ctx, id, "RelativeTo", "ActuatorRelativeTo", 2)? != 1)
        }
        "AlignPosition" => Ok(enum_number(ctx, id, "Mode", "PositionAlignmentMode", 1)? == 0),
        "AlignOrientation" => Ok(enum_number(ctx, id, "Mode", "OrientationAlignmentMode", 1)? == 0),
        _ => Ok(false),
    }
}

/// Defaults explicitly documented by Creator Hub. Only used for local creation;
/// a received instance with missing mode data stays unavailable.
pub(crate) fn local_mode_default(class: &str, key: &str) -> Option<Json> {
    let (kind, name, value) = match (class, key) {
        ("VectorForce" | "Torque", "RelativeTo") => ("ActuatorRelativeTo", "Attachment0", 0),
        ("LinearVelocity", "RelativeTo") => ("ActuatorRelativeTo", "World", 2),
        ("AlignPosition", "Mode") => ("PositionAlignmentMode", "TwoAttachment", 1),
        ("AlignOrientation", "Mode") => ("OrientationAlignmentMode", "TwoAttachment", 1),
        _ => return None,
    };
    Some(json!({"$enum":{"type":kind,"name":name,"value":value}}))
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Edge {
    pub id: String,
    pub class: String,
    pub a: Option<String>,
    pub b: Option<String>,
    pub rigid: bool,
    pub active: bool,
    /// Connected in the world (both ends and the joint itself), even when a
    /// rigid loop makes it redundant and so not Active.
    pub connected: bool,
    pub error: Option<String>,
}
#[derive(Default)]
struct Dsu {
    parent: FastMap<String, String>,
    anchored: FastMap<String, bool>,
}
impl Dsu {
    fn root(&mut self, id: &str) -> String {
        let mut root = id.to_owned();
        while self.parent.get(&root).is_some_and(|p| p != &root) {
            root = self.parent[&root].clone();
        }
        let mut cursor = id.to_owned();
        while self.parent.get(&cursor).is_some_and(|p| p != &cursor) {
            let next = self.parent[&cursor].clone();
            self.parent.insert(cursor, root.clone());
            cursor = next;
        }
        self.parent
            .entry(root.clone())
            .or_insert_with(|| root.clone());
        root
    }
    fn join(&mut self, a: &str, b: &str, aa: bool, ab: bool) -> bool {
        let a = self.root(a);
        let b = self.root(b);
        let aa = aa || self.anchored.get(&a).copied().unwrap_or(false);
        let ab = ab || self.anchored.get(&b).copied().unwrap_or(false);
        self.anchored.insert(a.clone(), aa);
        self.anchored.insert(b.clone(), ab);
        if a == b || aa && ab {
            return false;
        }
        self.parent.insert(b, a.clone());
        self.anchored.insert(a, aa || ab);
        true
    }
}
#[derive(Clone)]
pub(crate) struct Graph {
    /// One entry per joint candidate in world order. A candidate that is destroyed (or
    /// gone) is a blank entry: empty id and class, no endpoints, never active or
    /// connected, and absent from `incident` and `by_id`, so code that walks `edges`
    /// passes over it. Keeping the slots lets the graph be updated in place.
    pub edges: Vec<Edge>,
    pub incident: FastMap<String, Vec<usize>>,
    by_id: FastMap<String, usize>,
    // Only queried components need labels. An active rigid edge belongs
    // to exactly one component; use its slot instead of retaining part IDs.
    rigid_labels: RefCell<FastMap<usize, usize>>,
}

struct CachedGraph {
    world: Weak<RefCell<world::World>>,
    topology_revision: u64,
    node_count: usize,
    graph: Rc<Graph>,
    state: Box<Incremental>,
}

thread_local! {
    // The cache is VM-thread local and weakly tied to the world it describes.
    // Local pose writes do not change sequence or node count, so repeated
    // Position writes reuse the same connectivity graph.
    static GRAPH_CACHE: RefCell<HashMap<(usize, Scope), CachedGraph>> = RefCell::new(HashMap::new());
    #[cfg(test)]
    static GRAPH_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    #[cfg(test)]
    static FULL_GRAPH_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
const GRAPH_CACHE_LIMIT: usize = 64;
const EDGE_LIMIT: usize = 100_000;

/// The instances whose joint-relevant state changed since the graph was last built:
/// ids written by `note_topology_ids`, or "everything" (`note_topology_full`). Each
/// cached graph reads it from its own cursor, so the log is shared by both scopes;
/// a graph that falls behind a trimmed log is rebuilt in full.
#[derive(Default, Clone)]
pub(crate) struct JointDirtyLog {
    ids: Vec<Box<str>>,
    /// Log position of `ids[0]`.
    base: u64,
    /// A graph whose cursor is before this position must be rebuilt in full.
    full_before: u64,
    /// `joint_topology_revision` after the last logged change. Anything else that moves
    /// the revision is not described by the log, so a graph then rebuilds in full.
    logged_revision: u64,
}
const DIRTY_LOG_LIMIT: usize = 1 << 16;
impl JointDirtyLog {
    fn end(&self) -> u64 {
        self.base + self.ids.len() as u64
    }
}

/// `world`'s joint log position, for `topology_ids_since`: (world uid, position).
pub(crate) fn topology_cursor(world: &world::World) -> (u64, u64) {
    (world.uid, world.joint_dirty.end())
}

/// The ids `world` logged as joint topology changes since `cursor`, or None when the
/// log cannot say (another world, a trimmed log, or a change it did not log).
pub(crate) fn topology_ids_since(world: &world::World, cursor: Option<(u64, u64)>) -> Option<Vec<Box<str>>> {
    let (uid, position) = cursor?;
    let log = &world.joint_dirty;
    if uid != world.uid
        || log.logged_revision != world.joint_topology_revision
        || position < log.full_before
        || position < log.base
        || position > log.end()
    {
        return None;
    }
    Some(log.ids[(position - log.base) as usize..].to_vec())
}

/// Record a joint topology change confined to `ids` (instances created, removed,
/// reparented, or whose joint fields, Enabled or Anchored changed).
pub(crate) fn note_topology_ids<'a>(world: &mut world::World, ids: impl IntoIterator<Item = &'a str>) {
    world.joint_topology_revision = world.joint_topology_revision.wrapping_add(1);
    let log = &mut world.joint_dirty;
    for id in ids {
        if log.ids.len() >= DIRTY_LOG_LIMIT {
            let end = log.end();
            log.ids = Vec::new();
            log.base = end;
            log.full_before = end;
        }
        // No deduplication against the last entry: a graph may already have read it.
        log.ids.push(id.into());
    }
    log.logged_revision = world.joint_topology_revision;
}

/// Record a joint topology change that may involve anything.
pub(crate) fn note_topology_full(world: &mut world::World) {
    world.joint_topology_revision = world.joint_topology_revision.wrapping_add(1);
    let log = &mut world.joint_dirty;
    // Move the log one position on, so a graph that had read everything (its cursor at
    // the old end) is also before `full_before` and rebuilds in full.
    let end = log.end() + 1;
    log.ids = Vec::new();
    log.base = end;
    log.full_before = end;
    log.logged_revision = world.joint_topology_revision;
}

/// What the graph keeps between builds to update itself: the candidate behind each slot,
/// the anchoring flags of each rigid joint that takes part in assembly resolution, and
/// which slots depend on each instance.
#[derive(Default)]
struct Incremental {
    order_epoch: u64,
    /// World order entries already scanned for candidates.
    scanned: usize,
    /// Joint log position read so far.
    cursor: u64,
    /// Joint id per slot (`Graph::edges` index).
    slots: Vec<Box<str>>,
    /// (Part0/Attachment0 part Anchored, Part1 part Anchored) of a rigid joint that
    /// connects two parts and so joins assemblies; None otherwise.
    flags: Vec<Option<(bool, bool)>>,
    /// Slots whose evaluation read each instance. Entries of a slot's earlier evaluation
    /// stay until the next full build (a needless re-evaluation is harmless).
    deps: FastMap<Box<str>, Vec<u32>>,
    dep_entries: usize,
    live_dep_entries: usize,
    slot_dep_counts: Vec<u32>,
    live_edges: usize,
}

/// One joint, as the full build evaluates it, and its anchoring flags when it joins
/// assemblies (the active state of those comes from resolving each assembly).
fn evaluate(
    ctx: &world::World,
    id: &str,
    containers: &mut Containers,
    deps: &mut Vec<String>,
) -> (Edge, Option<(bool, bool)>) {
    deps.push(id.to_owned());
    let class = ctx.nodes.class_name(id).unwrap_or("").to_owned();
    let parts = part_endpoints(&class);
    let mut edge = Edge {
        id: id.to_owned(),
        rigid: rigid_joint(ctx, id, &class),
        class: class.clone(),
        a: None,
        b: None,
        active: false,
        connected: false,
        error: None,
    };
    let mut inactive = false;
    let single = if parts {
        Ok(false)
    } else {
        single_endpoint(ctx, id, &class)
    };
    let mode_known = single.is_ok();
    let single = match single {
        Ok(v) => v,
        Err(e) => {
            edge.error = Some(e.to_string());
            false
        }
    };
    for (key, out) in [
        (if parts { "Part0" } else { "Attachment0" }, &mut edge.a),
        (if parts { "Part1" } else { "Attachment1" }, &mut edge.b),
    ] {
        match endpoint(ctx, id, key, !parts, deps) {
            Ok(Some(v)) => *out = Some(v),
            Ok(None) => inactive = true,
            Err(e) => edge.error = Some(e.to_string()),
        }
        if single || !mode_known {
            break;
        }
    }
    let eligibility = (|| -> mlua::Result<()> {
        match property_in_world(ctx, id, "Enabled")? {
            Json::Bool(false) => inactive = true,
            Json::Bool(true) => {}
            _ => return Err(err("joint Enabled state is unavailable")),
        }
        let root = containers.of(
            ctx,
            id,
            parts && !matches!(class.as_str(), "WeldConstraint" | "NoCollisionConstraint"),
        )?;
        if root.is_none() {
            inactive = true;
        }
        if let Some(a) = &edge.a {
            let first = containers.of(ctx, a, false)?;
            if first.is_none() {
                inactive = true;
            }
            if single && root != first {
                inactive = true;
            }
            if let Some(b) = &edge.b {
                let second = containers.of(ctx, b, false)?;
                let reference_only = matches!(class.as_str(), "VectorForce" | "Torque");
                if first != second || a == b && !reference_only {
                    inactive = true;
                }
                if root.as_deref() == Some("@JointsService") {
                    if !first
                        .as_deref()
                        .is_some_and(|id| ctx.nodes.class_name(id) == Some("Workspace"))
                    {
                        inactive = true;
                    }
                } else if root != first {
                    inactive = true;
                }
            }
        }
        Ok(())
    })();
    if let Err(e) = eligibility {
        edge.error = Some(e.to_string());
    }
    if inactive {
        edge.error = None;
    }
    // Whatever the walks above reached, the joint and its parts stop being live when
    // any ancestor is removed (only the removed root is reported): depend on every
    // ancestor of each.
    for start in std::iter::once(id).chain(edge.a.as_deref()).chain(edge.b.as_deref()) {
        record_ancestors(ctx, start, deps);
    }
    let mut flags = None;
    if !inactive && edge.error.is_none() && edge.a.is_some() && (edge.b.is_some() || single) {
        edge.active = true;
        edge.connected = true;
        if edge.rigid {
            let a = edge.a.as_deref().unwrap();
            let b = edge.b.as_deref().unwrap();
            let read = |id| {
                property_in_world(ctx, id, "Anchored")?
                    .as_bool()
                    .ok_or_else(|| err("joint endpoint Anchored state is unavailable"))
            };
            match read(a).and_then(|aa| Ok((aa, read(b)?))) {
                Ok(pair) => flags = Some(pair),
                Err(e) => edge.error = Some(e.to_string()),
            }
            // Active comes from resolving the assembly (`resolve_assemblies`).
            edge.active = false;
        }
    }
    (edge, flags)
}

/// Push `start` and each of its ancestors (up to a missing one, included) onto `deps`.
fn record_ancestors(ctx: &world::World, start: &str, deps: &mut Vec<String>) {
    let mut current = Some(start.to_owned());
    let mut steps = 0usize;
    while let Some(id) = current {
        steps += 1;
        if steps > 4096 {
            break;
        }
        current = ctx.nodes.parent(&id).flatten();
        deps.push(id);
    }
}

fn blank_edge() -> Edge {
    Edge {
        id: String::new(),
        class: String::new(),
        a: None,
        b: None,
        rigid: false,
        active: false,
        connected: false,
        error: None,
    }
}

fn add_incident(incident: &mut FastMap<String, Vec<usize>>, part: &str, slot: usize) {
    let list = match incident.get_mut(part) {
        Some(list) => list,
        None => incident.entry(part.to_owned()).or_default(),
    };
    if let Err(position) = list.binary_search(&slot) {
        list.insert(position, slot);
    }
}

fn remove_incident(incident: &mut FastMap<String, Vec<usize>>, part: &str, slot: usize) {
    if let Some(list) = incident.get_mut(part) {
        if let Ok(position) = list.binary_search(&slot) {
            list.remove(position);
        }
        if list.is_empty() {
            incident.remove(part);
        }
    }
}

/// Run the rigid joints' assembly resolution (the full build's union-find, in world order)
/// over `slots`, which must be whole assemblies: whether a weld in an assembly is active
/// depends only on that assembly's welds and their order.
fn resolve_assemblies(graph: &mut Graph, flags: &[Option<(bool, bool)>], slots: &[usize]) {
    let mut dsu = Dsu::default();
    for &slot in slots {
        let Some((aa, ab)) = flags[slot] else { continue };
        let edge = &graph.edges[slot];
        let (Some(a), Some(b)) = (edge.a.as_deref(), edge.b.as_deref()) else { continue };
        let active = dsu.join(a, b, aa, ab);
        graph.edges[slot].active = active;
    }
}

impl Incremental {
    fn accepts(scope: Scope, class: &str) -> bool {
        if scope == Scope::Rigid {
            rigid_class(class)
        } else {
            joint_class(class)
        }
    }

    /// Evaluate `slot` again (or for the first time) and update the indexes; the parts
    /// it touched before and after go to `touched`.
    fn refresh_slot(
        &mut self,
        ctx: &world::World,
        scope: Scope,
        graph: &mut Graph,
        slot: usize,
        containers: &mut Containers,
        touched: &mut Vec<String>,
    ) {
        let id = self.slots[slot].clone();
        let mut deps = Vec::new();
        let live = ctx.nodes.is_live(&id)
            && ctx.nodes.class_name(&id).is_some_and(|class| Self::accepts(scope, class));
        let (edge, flags) = if live {
            evaluate(ctx, &id, containers, &mut deps)
        } else {
            // A destroyed or missing joint may come back (a received id created again).
            deps.push(id.to_string());
            (blank_edge(), None)
        };
        let old = std::mem::replace(&mut graph.edges[slot], blank_edge());
        if !old.id.is_empty() {
            self.live_edges -= 1;
            if old.rigid {
                touched.extend(old.a.iter().chain(old.b.iter()).cloned());
            }
            for part in old.a.iter().chain(old.b.iter()) {
                remove_incident(&mut graph.incident, part, slot);
            }
            if graph.by_id.get(&old.id) == Some(&slot) {
                graph.by_id.remove(&old.id);
                // Another live slot of the same id (received again) takes over.
                let other = self.deps.get(old.id.as_str()).and_then(|slots| {
                    slots
                        .iter()
                        .map(|other| *other as usize)
                        .filter(|other| *other != slot && graph.edges[*other].id == old.id)
                        .max()
                });
                if let Some(other) = other {
                    graph.by_id.insert(old.id.clone(), other);
                }
            }
        }
        if !edge.id.is_empty() {
            self.live_edges += 1;
            if let Some(a) = &edge.a {
                add_incident(&mut graph.incident, a, slot);
            }
            if let Some(b) = &edge.b {
                if edge.a.as_ref() != Some(b) {
                    add_incident(&mut graph.incident, b, slot);
                }
            }
            // Like the full build, a later duplicate of the same id wins.
            match graph.by_id.get(&edge.id) {
                Some(&other) if other > slot && !graph.edges[other].id.is_empty() => {}
                _ => {
                    graph.by_id.insert(edge.id.clone(), slot);
                }
            }
            if edge.rigid {
                touched.extend(edge.a.iter().chain(edge.b.iter()).cloned());
            }
        }
        graph.edges[slot] = edge;
        self.flags[slot] = flags;
        deps.sort_unstable();
        deps.dedup();
        self.live_dep_entries -= self.slot_dep_counts[slot] as usize;
        self.slot_dep_counts[slot] = deps.len() as u32;
        self.live_dep_entries += deps.len();
        self.dep_entries += deps.len();
        for dep in deps {
            let list = match self.deps.get_mut(dep.as_str()) {
                Some(list) => list,
                None => self.deps.entry(dep.into_boxed_str()).or_default(),
            };
            if list.last() != Some(&(slot as u32)) {
                list.push(slot as u32);
            }
        }
    }

    /// Append candidates from the world order entries not scanned yet; their ids are
    /// also changed instances (`changed`).
    fn scan(&mut self, ctx: &world::World, scope: Scope, graph: &mut Graph, changed: &mut Vec<usize>, new_ids: &mut Vec<Box<str>>) {
        let start = self.scanned;
        for id in ctx.header_order_from(start) {
            new_ids.push(id.into());
            if ctx.nodes.class_name(id).is_some_and(|class| Self::accepts(scope, class)) {
                changed.push(self.slots.len());
                self.slots.push(id.into());
                self.flags.push(None);
                self.slot_dep_counts.push(0);
                graph.edges.push(blank_edge());
            }
        }
        self.scanned = ctx.order_len();
    }

    fn full(ctx: &world::World, scope: Scope) -> mlua::Result<(Graph, Self)> {
        let mut state = Self {
            order_epoch: ctx.order_epoch,
            cursor: ctx.joint_dirty.end(),
            ..Self::default()
        };
        let mut graph = Graph {
            edges: Vec::new(),
            incident: FastMap::default(),
            by_id: FastMap::default(),
            rigid_labels: RefCell::default(),
        };
        let mut slots = Vec::new();
        state.scan(ctx, scope, &mut graph, &mut slots, &mut Vec::new());
        let live = slots
            .iter()
            .filter(|slot| ctx.nodes.is_live(&state.slots[**slot]))
            .count();
        if live > EDGE_LIMIT {
            return Err(err("joint graph exceeds its edge limit"));
        }
        let mut containers = Containers::default();
        let mut touched = Vec::new();
        for slot in slots {
            state.refresh_slot(ctx, scope, &mut graph, slot, &mut containers, &mut touched);
        }
        let all = (0..graph.edges.len()).collect::<Vec<_>>();
        resolve_assemblies(&mut graph, &state.flags, &all);
        #[cfg(test)]
        FULL_GRAPH_BUILDS.with(|count| count.set(count.get().saturating_add(1)));
        Ok((graph, state))
    }

    /// Bring `graph` up to date with the world from the changes logged since the last
    /// build. False when the log can't say what changed (the caller rebuilds in full).
    fn update(
        &mut self,
        ctx: &world::World,
        scope: Scope,
        graph: &mut Rc<Graph>,
        node_count_changed: bool,
    ) -> mlua::Result<bool> {
        let log = &ctx.joint_dirty;
        if log.logged_revision != ctx.joint_topology_revision
            || self.cursor < log.full_before
            || self.cursor < log.base
            || self.cursor > log.end()
            || self.order_epoch != ctx.order_epoch
            || self.scanned > ctx.order_len()
            // Stale dependency entries piled up: start afresh.
            || self.dep_entries > self.live_dep_entries.saturating_mul(4) + 65_536
        {
            return Ok(false);
        }
        let logged = &log.ids[(self.cursor - log.base) as usize..];
        if node_count_changed && logged.is_empty() && self.scanned == ctx.order_len() {
            // Records came or went without a logged change or a new order entry.
            return Ok(false);
        }
        let graph = Rc::make_mut(graph);
        let mut slots = Vec::new();
        let mut new_ids = Vec::new();
        self.scan(ctx, scope, graph, &mut slots, &mut new_ids);
        for id in logged.iter().chain(new_ids.iter()) {
            if let Some(dependents) = self.deps.get(id.as_ref()) {
                slots.extend(dependents.iter().map(|slot| *slot as usize));
            }
        }
        slots.sort_unstable();
        slots.dedup();
        if !slots.is_empty() {
            *graph.rigid_labels.get_mut() = FastMap::default();
        }
        let mut containers = Containers::default();
        let mut touched = Vec::new();
        for &slot in &slots {
            self.refresh_slot(ctx, scope, graph, slot, &mut containers, &mut touched);
        }
        if self.live_edges > EDGE_LIMIT {
            return Err(err("joint graph exceeds its edge limit"));
        }
        // Resolve every assembly that holds a part a changed rigid joint touched, before
        // or after the change; the others are exactly as they were.
        if !touched.is_empty() {
            let mut seen_parts: HashSet<String> = HashSet::new();
            let mut seen_slots: HashSet<usize> = HashSet::new();
            let mut queue = touched;
            let mut component = Vec::new();
            while let Some(part) = queue.pop() {
                if !seen_parts.insert(part.clone()) {
                    continue;
                }
                for &slot in graph.incident.get(&part).into_iter().flatten() {
                    if self.flags[slot].is_none() || !seen_slots.insert(slot) {
                        continue;
                    }
                    component.push(slot);
                    let edge = &graph.edges[slot];
                    for other in edge.a.iter().chain(edge.b.iter()) {
                        if !seen_parts.contains(other) {
                            queue.push(other.clone());
                        }
                    }
                }
            }
            component.sort_unstable();
            resolve_assemblies(graph, &self.flags, &component);
        }
        self.cursor = log.end();
        Ok(true)
    }
}

/// Mark a joint topology edit that may involve anything; the graph is rebuilt in full.
/// Callers must use this only for connectivity inputs, never ordinary poses or
/// unrelated replicated properties.
pub(crate) fn invalidate_cache(ctx: &WorldRef) {
    note_topology_full(&mut ctx.borrow_mut());
    let world_key = Rc::as_ptr(ctx) as usize;
    GRAPH_CACHE.with(|cache| {
        cache
            .borrow_mut()
            .retain(|(key, _), _| *key != world_key);
    });
}

/// Mark a joint topology edit of `id`: created, removed or reparented, or a change to its
/// joint fields, Enabled or Anchored. The graph updates the joints that depend on it.
pub(crate) fn invalidate_id(ctx: &WorldRef, id: &str) {
    note_topology_ids(&mut ctx.borrow_mut(), [id]);
}

struct Candidates {
    epoch: u64,
    scanned: usize,
    ids: Rc<Vec<Box<str>>>,
}
thread_local! {
    /// Joint candidate ids per (world uid, scope), in world order.
    static CANDIDATES: RefCell<HashMap<(u64, Scope), Candidates>> = RefCell::new(HashMap::new());
}

/// Ids of the joint classes `scope` covers, in world order, destroyed ones included:
/// kept per world and scope and extended by the entries appended since the last call.
pub(crate) fn candidate_ids(ctx: &world::World, scope: Scope) -> Rc<Vec<Box<str>>> {
    let accepts = |class: &str| {
        if scope == Scope::Rigid {
            rigid_class(class)
        } else {
            joint_class(class)
        }
    };
    let key = (ctx.uid, scope);
    CANDIDATES.with(|cache| {
            let mut cache = cache.borrow_mut();
            if cache.len() > 16 && !cache.contains_key(&key) {
                cache.clear();
            }
            let entry = cache.entry(key).or_insert_with(|| Candidates {
                epoch: ctx.order_epoch,
                scanned: 0,
                ids: Rc::default(),
            });
            if entry.epoch != ctx.order_epoch || entry.scanned > ctx.order_len() {
                *entry = Candidates { epoch: ctx.order_epoch, scanned: 0, ids: Rc::default() };
            }
            for id in ctx.header_order_from(entry.scanned) {
                if ctx.nodes.class_name(id).is_some_and(accepts) {
                    Rc::make_mut(&mut entry.ids).push(id.into());
                }
            }
            entry.scanned = ctx.order_len();
            entry.ids.clone()
    })
}

/// Classes that are never a part or a joint: effects, sounds, lights, decals, value objects,
/// remotes and 2D GUI. One with no children cannot change the joint graph by being created,
/// removed, moved or edited.
pub(crate) const LEAF_CLASSES: &[&str] = &[
    "Sound", "SoundGroup", "ParticleEmitter", "Trail", "Beam", "Fire", "Smoke", "Sparkles",
    "Explosion", "PointLight", "SpotLight", "SurfaceLight", "Highlight", "Decal", "Texture",
    "SelectionBox", "BoxHandleAdornment", "SphereHandleAdornment", "StringValue", "IntValue",
    "NumberValue", "BoolValue", "ObjectValue", "CFrameValue", "Vector3Value", "Color3Value",
    "BrickColorValue", "RayValue", "RemoteEvent", "RemoteFunction", "UnreliableRemoteEvent",
    "BindableEvent", "BindableFunction", "Animation", "AnimationTrack", "Frame", "TextLabel",
    "TextButton", "TextBox", "ImageLabel", "ImageButton", "ScrollingFrame", "UICorner",
    "UIStroke", "UIGradient", "UIPadding", "UIListLayout", "UIGridLayout",
    "UIAspectRatioConstraint", "UIScale", "UISizeConstraint", "UITextSizeConstraint",
    "BillboardGui", "SurfaceGui", "ScreenGui",
    "UIFlexItem", "UITableLayout", "UIPageLayout", "CanvasGroup", "VideoFrame",
    "TextChatMessageProperties", "ChorusSoundEffect", "CompressorSoundEffect",
    "DistortionSoundEffect", "EchoSoundEffect", "EqualizerSoundEffect", "FlangeSoundEffect",
    "PitchShiftSoundEffect", "ReverbSoundEffect", "TremoloSoundEffect", "SpecialMesh",
    "BlockMesh", "CylinderMesh", "FileMesh", "SurfaceAppearance", "Shirt", "Pants",
    "ShirtGraphic", "BodyColors", "HumanoidDescription", "BodyPartDescription",
    "AccessoryDescription", "WrapTarget", "WrapLayer", "ClickDetector", "ProximityPrompt",
    "IntConstrainedValue", "DoubleConstrainedValue", "NumberPose", "Pose", "Keyframe",
    "KeyframeSequence", "KeyframeMarker", "BloomEffect", "BlurEffect", "ColorCorrectionEffect",
    "SunRaysEffect", "DepthOfFieldEffect", "Atmosphere", "Sky", "Clouds",
    "ImageHandleAdornment", "LineHandleAdornment", "CylinderHandleAdornment",
    "ConeHandleAdornment", "SelectionSphere",
];

pub(crate) fn leaf_class(class: &str) -> bool {
    LEAF_CLASSES.contains(&class)
}

/// A leaf-class instance whose descendants are all leaf classes (one holding a part, an
/// attachment or a joint is not a leaf). Large subtrees are not walked and do not count.
pub(crate) fn leaf_instance(world: &world::World, id: &str) -> bool {
    leaf_subtree(world, id, 1024)
}

fn leaf_subtree(world: &world::World, id: &str, limit: usize) -> bool {
    let mut pending = vec![id.to_owned()];
    let mut visited = 0usize;
    while let Some(current) = pending.pop() {
        visited += 1;
        if visited > limit || !world.nodes.class_name(&current).is_some_and(leaf_class) {
            return false;
        }
        pending.extend(world.children_of(&current));
    }
    true
}

/// Records that can matter to the joint graph; leaf records come and go freely.
fn graph_relevant_count(world: &world::World) -> usize {
    world.nodes.len().saturating_sub(world.nodes.static_class_count(LEAF_CLASSES))
}

impl Graph {
    pub(crate) fn topology_mark(ctx: &WorldRef) -> (u64, usize) {
        let world = ctx.borrow();
        (world.joint_topology_revision, graph_relevant_count(&world))
    }

    pub fn build(ctx: &WorldRef, scope: Scope) -> mlua::Result<Rc<Self>> {
        let world_key = Rc::as_ptr(ctx) as usize;
        let (topology_revision, node_count) = Self::topology_mark(ctx);
        let cached = GRAPH_CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            cache.retain(|_, entry| entry.world.strong_count() > 0);
            cache.remove(&(world_key, scope))
        });
        if let Some(mut entry) = cached.filter(|entry| {
            entry
                .world
                .upgrade()
                .is_some_and(|cached| Rc::ptr_eq(&cached, ctx))
        }) {
            if entry.topology_revision == topology_revision && entry.node_count == node_count {
                let graph = entry.graph.clone();
                Self::remember(ctx, scope, entry);
                return Ok(graph);
            }
            let updated = entry.state.update(
                &ctx.borrow(),
                scope,
                &mut entry.graph,
                entry.node_count != node_count,
            )?;
            if updated {
                #[cfg(test)]
                GRAPH_BUILDS.with(|count| count.set(count.get().saturating_add(1)));
                entry.topology_revision = topology_revision;
                entry.node_count = node_count;
                let graph = entry.graph.clone();
                Self::remember(ctx, scope, entry);
                return Ok(graph);
            }
        }
        let (graph, state) = Incremental::full(&ctx.borrow(), scope)?;
        #[cfg(test)]
        GRAPH_BUILDS.with(|count| count.set(count.get().saturating_add(1)));
        let graph = Rc::new(graph);
        Self::remember(
            ctx,
            scope,
            CachedGraph {
                world: Rc::downgrade(ctx),
                topology_revision,
                node_count,
                graph: graph.clone(),
                state: Box::new(state),
            },
        );
        Ok(graph)
    }
    fn remember(ctx: &WorldRef, scope: Scope, entry: CachedGraph) {
        let world_key = Rc::as_ptr(ctx) as usize;
        GRAPH_CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            // Worlds/VMs can be short lived. Keep this opportunistic cache
            // bounded and let an evicted graph be rebuilt on demand.
            if !cache.contains_key(&(world_key, scope)) && cache.len() >= GRAPH_CACHE_LIMIT {
                if let Some(key) = cache.keys().next().copied() {
                    cache.remove(&key);
                }
            }
            cache.insert((world_key, scope), entry);
        });
    }
    /// Whole graph, built from scratch as a reference for incremental updates.
    #[cfg(test)]
    pub(crate) fn build_in_world(ctx: &world::World, scope: Scope) -> mlua::Result<Self> {
        let candidates = candidate_ids(ctx, scope);
        Self::build_prefix(ctx, scope, &candidates, candidates.len())
    }

    /// Rigid edges compete for activation in world order. A later constraint
    /// can never change a decision already made, so assembly history need
    /// only solve through its last tracked edge. Keep the whole-world limit.
    pub(crate) fn build_prefix(
        ctx: &world::World,
        scope: Scope,
        candidates: &[Box<str>],
        end: usize,
    ) -> mlua::Result<Self> {
        let accepts = |class: &str| {
            if scope == Scope::Rigid {
                rigid_class(class)
            } else {
                joint_class(class)
            }
        };
        // The world's order only grows between replacements, so the joint candidates are
        // kept per world and scope, and only entries appended since are scanned (a full
        // scan per received batch dominated streaming games). Liveness and class are
        // checked again here, so the result equals filtering the whole order.
        let live = |id: &&str| ctx.nodes.is_live(id) && ctx.nodes.class_name(id).is_some_and(accepts);
        if candidates.len() > EDGE_LIMIT && candidates.iter().map(AsRef::as_ref)
            .filter(live).nth(EDGE_LIMIT).is_some()
        {
            return Err(err("joint graph exceeds its edge limit"));
        }
        let ids = candidates[..end]
            .iter()
            .map(AsRef::as_ref)
            .filter(live)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let mut graph = Self {
            edges: Vec::with_capacity(ids.len()),
            incident: FastMap::default(),
            by_id: FastMap::default(),
            rigid_labels: RefCell::default(),
        };
        let mut dsu = Dsu::default();
        let mut containers = Containers::default();
        for id in ids {
            if !ctx.nodes.is_live(&id) {
                continue;
            }
            let Some(class) = ctx.nodes.class_name(&id).map(str::to_owned) else {
                continue;
            };
            let parts = part_endpoints(&class);
            let mut edge = Edge {
                id: id.clone(),
                rigid: rigid_joint(ctx, &id, &class),
                class: class.clone(),
                a: None,
                b: None,
                active: false,
                connected: false,
                error: None,
            };
            let mut inactive = false;
            let single = if parts {
                Ok(false)
            } else {
                single_endpoint(ctx, &id, &class)
            };
            let mode_known = single.is_ok();
            let single = match single {
                Ok(v) => v,
                Err(e) => {
                    edge.error = Some(e.to_string());
                    false
                }
            };
            for (key, out) in [
                (if parts { "Part0" } else { "Attachment0" }, &mut edge.a),
                (if parts { "Part1" } else { "Attachment1" }, &mut edge.b),
            ] {
                match endpoint(ctx, &id, key, !parts, &mut Vec::new()) {
                    Ok(Some(v)) => *out = Some(v),
                    Ok(None) => inactive = true,
                    Err(e) => edge.error = Some(e.to_string()),
                }
                if single || !mode_known {
                    break;
                }
            }
            let eligibility = (|| -> mlua::Result<()> {
                match property_in_world(ctx, &id, "Enabled")? {
                    Json::Bool(false) => inactive = true,
                    Json::Bool(true) => {}
                    _ => return Err(err("joint Enabled state is unavailable")),
                }
                let root = containers.of(
                    ctx,
                    &id,
                    parts && !matches!(class.as_str(), "WeldConstraint" | "NoCollisionConstraint"),
                )?;
                if root.is_none() {
                    inactive = true;
                }
                if let Some(a) = &edge.a {
                    let first = containers.of(ctx, a, false)?;
                    if first.is_none() {
                        inactive = true;
                    }
                    if single && root != first {
                        inactive = true;
                    }
                    if let Some(b) = &edge.b {
                        let second = containers.of(ctx, b, false)?;
                        let reference_only = matches!(class.as_str(), "VectorForce" | "Torque");
                        if first != second || a == b && !reference_only {
                            inactive = true;
                        }
                        if root.as_deref() == Some("@JointsService") {
                            if !first
                                .as_deref()
                                .is_some_and(|id| ctx.nodes.class_name(id) == Some("Workspace"))
                            {
                                inactive = true;
                            }
                        } else if root != first {
                            inactive = true;
                        }
                    }
                }
                Ok(())
            })();
            if let Err(e) = eligibility {
                edge.error = Some(e.to_string());
            }
            if inactive {
                edge.error = None;
            }
            if !inactive && edge.error.is_none() && edge.a.is_some() && (edge.b.is_some() || single)
            {
                edge.active = true;
                edge.connected = true;
                if edge.rigid {
                    let a = edge.a.as_deref().unwrap();
                    let b = edge.b.as_deref().unwrap();
                    let flags = (|| -> mlua::Result<(bool, bool)> {
                        let read = |id| {
                            property_in_world(ctx, id, "Anchored")?
                                .as_bool()
                                .ok_or_else(|| err("joint endpoint Anchored state is unavailable"))
                        };
                        Ok((read(a)?, read(b)?))
                    })();
                    match flags {
                        Ok((aa, ab)) => edge.active = dsu.join(a, b, aa, ab),
                        Err(e) => {
                            edge.active = false;
                            edge.error = Some(e.to_string());
                        }
                    }
                }
            }
            let index = graph.edges.len();
            if let Some(a) = &edge.a {
                graph.incident.entry(a.clone()).or_default().push(index);
            }
            if let Some(b) = &edge.b {
                if edge.a.as_ref() != Some(b) {
                    graph.incident.entry(b.clone()).or_default().push(index);
                }
            }
            graph.by_id.insert(id, index);
            graph.edges.push(edge);
        }
        Ok(graph)
    }
    fn rigid_slot(&self, id: &str) -> Option<usize> {
        self.incident.get(id)?.iter().copied().find(|&slot| {
            let edge = &self.edges[slot];
            edge.rigid && edge.active && edge.error.is_none()
        })
    }

    pub(crate) fn same_body(&self, a: &str, b: &str) -> bool {
        if a == b { return true; }
        let (Some(left), Some(right)) = (self.rigid_slot(a), self.rigid_slot(b)) else {
            return false;
        };
        let mut labels = self.rigid_labels.borrow_mut();
        if let Some(&label) = labels.get(&left) {
            return labels.get(&right) == Some(&label);
        }
        if labels.contains_key(&right) { return false; }
        // Publish only after a successful traversal. A partially received
        // joint can make connectivity unknown anywhere along the chain.
        let Ok(parts) = self.connected_ids(a, &mut HashSet::default()) else { return false };
        labels.reserve(parts.len() + 1);
        labels.insert(left, left);
        for part in parts {
            if let Some(slot) = self.rigid_slot(part) {
                labels.insert(slot, left);
            }
        }
        labels.get(&right) == Some(&left)
    }

    pub fn connected(&self, id: &str, recursive: bool) -> mlua::Result<Vec<String>> {
        let mut parts = Vec::new();
        self.collect_connected(id, recursive, &mut HashSet::default(), &mut parts, None)?;
        Ok(parts.into_iter().map(str::to_owned).collect())
    }

    /// Predict the fragment left by removing one joint, including redundant
    /// links that would become active when the spanning tree changes.
    pub(crate) fn without_joint(&self, id: &str, joint: &str) -> mlua::Result<Vec<String>> {
        let mut parts = Vec::new();
        self.collect_connected(id, true, &mut HashSet::default(), &mut parts, Some(joint))?;
        Ok(parts.into_iter().map(str::to_owned).collect())
    }

    /// Components of the same rigid graph are disjoint. The solver keeps
    /// their union for the solve pass, so use it as the BFS visited set too.
    pub(crate) fn connected_ids<'a>(
        &'a self,
        id: &'a str,
        covered: &mut HashSet<&'a str, foldhash::fast::RandomState>,
    ) -> mlua::Result<Vec<&'a str>> {
        let mut parts = Vec::new();
        self.connected_into(id, covered, &mut parts)?;
        Ok(parts)
    }

    /// Expand a manual step's selected parts through active rigid edges.
    /// Direct IDs are tested separately by callers, including isolated parts.
    pub(crate) fn selected_rigid_parts<'a>(
        &'a self,
        parts: impl Iterator<Item = &'a str>,
    ) -> HashSet<&'a str, foldhash::fast::RandomState> {
        let mut seen = HashSet::default();
        let mut connected = Vec::new();
        for part in parts {
            // Failed walks roll back their own entries in seen.
            let _ = self.connected_into(part, &mut seen, &mut connected);
        }
        seen
    }

    pub(crate) fn connected_into<'a>(
        &'a self,
        id: &'a str,
        covered: &mut HashSet<&'a str, foldhash::fast::RandomState>,
        parts: &mut Vec<&'a str>,
    ) -> mlua::Result<()> {
        self.collect_connected(id, true, covered, parts, None)
    }

    fn collect_connected<'a>(
        &'a self,
        id: &'a str,
        recursive: bool,
        seen: &mut HashSet<&'a str, foldhash::fast::RandomState>,
        result: &mut Vec<&'a str>,
        omit: Option<&str>,
    ) -> mlua::Result<()> {
        result.clear();
        if !self.incident.contains_key(id) || !seen.insert(id) {
            return Ok(());
        }
        // Discovery order is BFS order. Consume the output as the queue.
        let mut next = id;
        let mut cursor = 0;
        loop {
            for index in self.incident.get(next).into_iter().flatten() {
                let e = &self.edges[*index];
                if !e.rigid || omit == Some(e.id.as_str()) {
                    continue;
                }
                // A joint whose other part hasn't replicated connects nothing,
                // like an inactive joint in Roblox. Unknown joint state (no
                // Enabled received) still fails rather than being guessed.
                if let Some(error) = &e.error {
                    if error.contains("joint endpoint is unresolved") {
                        continue;
                    }
                    // Callers reuse seen as the set of selected bodies.
                    // Roll back only this walk, preserving completed groups.
                    seen.remove(id);
                    for &part in result.iter() {
                        seen.remove(part);
                    }
                    result.clear();
                    return Err(err(format!("connected parts unavailable: {error}")));
                }
                if !e.active && !(omit.is_some() && e.connected) {
                    continue;
                }
                let other = if e.a.as_deref() == Some(next) {
                    e.b.as_ref()
                } else {
                    e.a.as_ref()
                };
                if let Some(other) = other {
                    if seen.insert(other) {
                        result.push(other);
                    }
                }
            }
            if !recursive || cursor == result.len() { break; }
            next = result[cursor];
            cursor += 1;
        }
        Ok(())
    }
    pub(crate) fn edge(&self, id: &str) -> Option<&Edge> {
        self.by_id.get(id).map(|slot| &self.edges[*slot])
    }

    /// A container can hold the joint, either endpoint, or both. The
    /// incremental index tracks all three paths, even for detached joints.
    pub(crate) fn parent_motion_parts(&self, ctx: &WorldRef, id: &str) -> std::collections::BTreeSet<String> {
        let w = ctx.borrow();
        let mut parts = std::collections::BTreeSet::new();
        self.visit_parent_joints(ctx, id, |e| {
            if w.nodes.server_owned(&e.id) == Some(false) {
                parts.extend(e.a.iter().chain(&e.b).cloned());
            }
        });
        parts
    }

    pub(crate) fn visit_parent_joints(&self, ctx: &WorldRef, id: &str, mut visit: impl FnMut(&Edge)) {
        let mut add = |e: &Edge| {
            if !e.rigid || e.id.is_empty() {
                return;
            }
            // The index can retain old dependencies after rewiring.
            let path = std::iter::once(&e.id).chain(&e.a).chain(&e.b);
            if path.into_iter().any(|p| p == id || world::is_inside(ctx, p, id)) {
                visit(e);
            }
        };
        GRAPH_CACHE.with(|cache| {
            let cache = cache.borrow();
            let key = (Rc::as_ptr(ctx) as usize, Scope::Rigid);
            if let Some(entry) = cache.get(&key).filter(|e| std::ptr::eq(self, e.graph.as_ref())) {
                for slot in entry.state.deps.get(id).into_iter().flatten() {
                    add(&self.edges[*slot as usize]);
                }
            } else {
                self.edges.iter().for_each(add);
            }
        });
    }

    pub(crate) fn add_socket_targets(
        &self,
        ctx: &WorldRef,
        sockets: &HashSet<String>,
        out: &mut HashSet<String, impl std::hash::BuildHasher>,
    ) {
        self.socket_targets(ctx, sockets, out, true);
    }

    pub(crate) fn socket_targets(
        &self,
        ctx: &WorldRef,
        sockets: &HashSet<String>,
        out: &mut HashSet<String, impl std::hash::BuildHasher>,
        active_only: bool,
    ) {
        let w = ctx.borrow();
        // The reverse index can retain old dependencies after a rewire. Check
        // the current paths so editing a detached bone cannot drive its old rig.
        let mut add = |edge: &Edge| {
            if (active_only && !edge.active) || !edge.rigid || !socket_joint(&edge.class) || out.contains(&edge.id) {
                return;
            }
            for key in ["Attachment0", "Attachment1"] {
                let Some(id) = property_in_world(&w, &edge.id, key).ok().and_then(|v| world::ref_id(&v)) else {
                    continue;
                };
                for node in world::live_attachment_path(&w, &id) {
                    if edge.a.as_deref() == Some(node) || edge.b.as_deref() == Some(node)
                        || w.nodes.class_name(node).is_some_and(attachment_boundary)
                    {
                        break;
                    }
                    if sockets.contains(node) {
                        out.insert(edge.id.clone());
                        return;
                    }
                }
            }
        };
        GRAPH_CACHE.with(|cache| {
            let cache = cache.borrow();
            let key = (Rc::as_ptr(ctx) as usize, Scope::Rigid);
            if let Some(entry) = cache.get(&key).filter(|e| std::ptr::eq(self, e.graph.as_ref())) {
                for socket in sockets {
                    for slot in entry.state.deps.get(socket.as_str()).into_iter().flatten() {
                        add(&self.edges[*slot as usize]);
                    }
                }
            } else {
                self.edges.iter().for_each(add);
            }
        });
    }

    pub fn active(&self, id: &str) -> mlua::Result<bool> {
        let Some(index) = self.by_id.get(id) else {
            return Ok(false);
        };
        let edge = &self.edges[*index];
        if let Some(error) = &edge.error {
            // An endpoint that hasn't replicated reads nil on a real client:
            // the joint is inactive (Brookhaven reads RigidConstraint.Active).
            if error.contains("joint endpoint is unresolved") {
                return Ok(false);
            }
            return Err(err(format!("joint state unavailable: {error}")));
        }
        Ok(edge.active)
    }

    /// The Active a script reads. A registered rigid joint is active when its
    /// assembly resolution keeps it. A mechanical constraint (hinge, spring,
    /// mover...) is active only while it has something to simulate: read on a
    /// real 0.751 client, 23 Dec 2026, enabled constraints in Workspace with
    /// both attachments read Active false when they join two parts of one rigid
    /// assembly (Brookhaven NeckBallSocket beside a kinematic Neck
    /// AnimationConstraint) or when the parts they act on are anchored (props
    /// such as Brookhaven's doors, dentist shaft and helicopter, Pizza Place's
    /// Rotate swing hinges), while the welds and rigid constraints beside them
    /// read true.
    pub fn active_in(&self, ctx: &world::World, id: &str) -> mlua::Result<bool> {
        if !self.active(id)? {
            return Ok(false);
        }
        let edge = &self.edges[self.by_id[id]];
        if edge.rigid || edge.class == "NoCollisionConstraint" {
            return Ok(true);
        }
        let Some(a) = edge.a.as_deref() else { return Ok(false) };
        let b = edge.b.as_deref().filter(|b| *b != a);
        // A mover's second attachment is only the frame it measures in.
        let reference_only =
            matches!(edge.class.as_str(), "VectorForce" | "Torque" | "LinearVelocity" | "AngularVelocity");
        if let Some(b) = b {
            if !reference_only && self.same_body(a, b) {
                return Ok(false);
            }
        }
        // An assembly is anchored when any of its parts is. A part whose
        // joints are not all known yet counts as free.
        let anchored = |part: &str| {
            let rooted = |id: &str| {
                property_in_world(ctx, id, "Anchored").ok().and_then(|v| v.as_bool()) == Some(true)
            };
            rooted(part) || self.connected(part, true).unwrap_or_default().iter().any(|p| rooted(p))
        };
        Ok(!anchored(a) || b.filter(|_| !reference_only).is_some_and(|b| !anchored(b)))
    }
    fn joints(&self, id: &str) -> mlua::Result<Vec<String>> {
        let mut result = Vec::new();
        for index in self.incident.get(id).into_iter().flatten() {
            let edge = &self.edges[*index];
            if let Some(error) = &edge.error {
                // Its other part hasn't replicated: it connects nothing yet.
                if error.contains("joint endpoint is unresolved") {
                    continue;
                }
                return Err(err(format!("joint state unavailable: {error}")));
            }
            // GetJoints lists every joint attached to the part, redundant
            // welds in a rigid loop included.
            if edge.connected {
                result.push(edge.id.clone());
            }
        }
        Ok(result)
    }
    pub fn root(&self, ctx: &WorldRef, id: &str) -> mlua::Result<Option<String>> {
        self.root_with_work(ctx, id, &mut 0)
    }

    fn root_with_work(&self, ctx: &WorldRef, id: &str, work: &mut usize) -> mlua::Result<Option<String>> {
        if container(ctx, id, false)?.is_none() {
            return Ok(None);
        }
        let members = self.connected(id, true)?;
        *work = work.saturating_add(members.len());
        geometry::mass_assembly_root(ctx, &members, id).map(Some)
    }

    // A surface hinge is a Rotate joint, not a modern HingeConstraint.
    // Only edges crossing the chassis boundary can turn a separate wheel.
    fn vehicle_hinges(&self, seat: &str, work: &mut usize) -> mlua::Result<usize> {
        let mut chassis = HashSet::default();
        self.connected_ids(seat, &mut chassis)?;
        let mut count = 0;
        for part in &chassis {
            *work = work.saturating_add(self.incident.get(*part).map_or(0, Vec::len));
            for &index in self.incident.get(*part).into_iter().flatten() {
                let edge = &self.edges[index];
                if edge.class != "Rotate" || !edge.active || edge.error.is_some() {
                    continue;
                }
                if let (Some(a), Some(b)) = (edge.a.as_deref(), edge.b.as_deref()) {
                    if chassis.contains(a) != chassis.contains(b) {
                        count += 1;
                    }
                }
            }
        }
        Ok(count)
    }
}

pub(crate) fn derived_property(ctx: &WorldRef, id: &str, key: &str) -> bool {
    key == "Active" && is_joint(ctx, id)
        || key == "AssemblyRootPart" && world::is_a(ctx, id, "BasePart")
        || key == "AreHingesDetected" && ctx.borrow().nodes.class_name(id) == Some("VehicleSeat")
}
pub(super) fn derived_value(ctx: &WorldRef, id: &str, key: &str, work: &mut usize) -> mlua::Result<Json> {
    let scope = if key == "AssemblyRootPart" { Scope::Rigid } else { Scope::All };
    let graph = Graph::build(ctx, scope)?;
    observed_with_work(ctx, &graph, id, key, work)
}

fn observed_with_work(
    ctx: &WorldRef, graph: &Graph, id: &str, key: &str, work: &mut usize,
) -> mlua::Result<Json> {
    if key == "AreHingesDetected" {
        return Ok(json!(graph.vehicle_hinges(id, work)?));
    }
    if key == "Active" {
        return Ok(json!(graph.active_in(&ctx.borrow(), id)?));
    }
    Ok(graph
        .root_with_work(ctx, id, work)?
        .map(|id| json!({"$ref":id}))
        .unwrap_or(Json::Null))
}
pub(crate) fn origin(ctx: &WorldRef, id: &str, key: &str) -> Option<String> {
    if !derived_property(ctx, id, key) {
        return None;
    }
    Some(
        if derived_value(ctx, id, key, &mut 0).is_ok() {
            "local"
        } else {
            "unavailable"
        }
        .into(),
    )
}
fn query(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
    joints: bool,
) -> mlua::Result<MultiValue> {
    if !world::is_a(ctx, id, "BasePart") {
        return Err(err("connection query requires a BasePart"));
    }
    // Arguments were cast by method_params (extra ones dropped, the flag a bool).
    let recursive = !joints && matches!(args.front(), Some(Value::Boolean(true)));
    let list = if !ctx.borrow().nodes.is_live(id) {
        Vec::new()
    } else if joints {
        Graph::build(ctx, Scope::All)?.joints(id)?
    } else if world_root(ctx, id).is_none() {
        // Roblox (checked): GetConnectedParts lists the part itself first;
        // outside a Workspace or WorldModel no joint acts, so it is the part
        // alone, or nothing when recursive (the part has no assembly).
        if recursive { Vec::new() } else { vec![id.to_owned()] }
    } else {
        let mut list = vec![id.to_owned()];
        list.extend(Graph::build(ctx, Scope::Rigid)?.connected(id, recursive)?);
        list
    };
    let table = lua.create_table_with_capacity(list.len(), 0)?;
    for (i, id) in list.iter().enumerate() {
        table.raw_set(i + 1, world::instance(lua, ctx, id)?)?;
    }
    Ok(MultiValue::from_vec(vec![Value::Table(table)]))
}
fn set_endpoint(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
    value: Value,
) -> mlua::Result<bool> {
    let parts =
        matches!(key, "Part0" | "Part1") && ctx.borrow().nodes.class_name(id).is_some_and(part_endpoints);
    let attachments =
        matches!(key, "Attachment0" | "Attachment1") && world::is_a(ctx, id, "Constraint");
    if !parts && !attachments {
        return Ok(false);
    }
    if !value.is_nil() {
        let target = world::instance_id(&value)
            .filter(|_| world::instance_belongs_to(&value, ctx))
            .ok_or_else(|| err("joint endpoint must belong to this world"))?;
        if !world::is_a(ctx, &target, if parts { "BasePart" } else { "Attachment" }) {
            return Err(err("joint endpoint has incorrect class"));
        }
    }
    world::set_property(lua, ctx, id, key, values::to_json(lua, &value)?)?;
    Ok(true)
}
pub(crate) fn break_joints(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    if !args.is_empty() {
        return Err(err("BreakJoints expects no arguments"));
    }
    break_attached_joints(lua, ctx, id, true, None)
}

pub(super) fn break_attached_joints(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    journal: bool,
    created_after_death: Option<&dyn Fn(&str) -> bool>,
) -> mlua::Result<MultiValue> {
    let is_part = world::is_a(ctx, id, "BasePart");
    let is_model = !is_part && world::is_a(ctx, id, "Model");
    if !is_part && !is_model {
        return Err(err("BreakJoints requires a BasePart or Model"));
    }
    if !ctx.borrow().nodes.is_live(id) {
        return Ok(MultiValue::new());
    }
    let mut target_parts = HashSet::new();
    if is_part {
        target_parts.insert(id.to_owned());
    } else {
        for desc in world::descendants(ctx, id) {
            if ctx.borrow().nodes.is_live(&desc) && world::is_a(ctx, &desc, "BasePart") {
                target_parts.insert(desc);
            }
        }
    }
    break_selected(lua, ctx, id, &target_parts, journal, created_after_death, false)
}

fn break_selected(
    lua: &Lua, ctx: &WorldRef, id: &str, target_parts: &HashSet<String>,
    journal: bool, created_after_death: Option<&dyn Fn(&str) -> bool>, workspace_only: bool,
) -> mlua::Result<MultiValue> {
    if target_parts.is_empty() {
        return Ok(MultiValue::new());
    }
    let to_destroy = {
        let w = ctx.borrow();
        let mut joints = Vec::new();
        if let Some(later) = created_after_death {
            // Upgraded avatar joints are attachment based. Do not remove
            // gameplay constraints, or change the legacy BreakJoints API.
            for jid in w.nodes.matching_class_ids(|c| c == "AnimationConstraint") {
                if later(jid) || !w.nodes.is_live(jid) || !world::is_inside(ctx, jid, id) {
                    continue;
                }
                let mut deps = Vec::new();
                if ["Attachment0", "Attachment1"].iter().any(|key| {
                    endpoint(&w, jid, key, true, &mut deps).ok().flatten()
                        .is_some_and(|p| target_parts.contains(&p))
                }) {
                    joints.push(jid.to_owned());
                }
            }
        }
        for jid in w.nodes.matching_class_ids(breakable_joint_class) {
            if workspace_only && w.nodes.server_owned(jid) != Some(false) {
                continue;
            }
            if created_after_death.is_some_and(|later| later(jid))
                || !w.nodes.is_live(jid) || w.nodes.live_parent(jid).is_none()
            {
                continue;
            }
            let part_ref = |key: &str| {
                property_in_world(&w, jid, key)
                    .ok()
                    .and_then(|v| v.get("$ref").and_then(Json::as_str).map(str::to_owned))
            };
            let hit = part_ref("Part0")
                .as_deref()
                .is_some_and(|p| target_parts.contains(p))
                || part_ref("Part1")
                    .as_deref()
                    .is_some_and(|p| target_parts.contains(p));
            if hit && (!workspace_only || world_root(ctx, jid).as_deref() == Some(id)) {
                joints.push(jid.to_owned());
            }
        }
        joints
    };
    if !to_destroy.is_empty() {
        for jid in &to_destroy {
            world::destroy_with_journal(lua, ctx, jid, journal)?;
        }
        invalidate_cache(ctx);
        world::refresh_derived_properties(lua)?;
    }
    Ok(MultiValue::new())
}

/// The Workspace or WorldModel `id` is in, if any: joints only act there.
pub(super) fn world_root(ctx: &WorldRef, id: &str) -> Option<String> {
    let w = ctx.borrow();
    // Start above the object: a nested WorldModel belongs to its enclosing
    // world, but its children belong to the model. Retained destroyed nodes
    // must not bridge a disconnected subtree back into a simulation.
    let parent = w.nodes.live_parent_str(id)?;
    walk_container(&w, &parent, false, true).ok().flatten()
}

// Both public queries use the solver's registration rule: two distinct
// live parts and the enabled constraint must share a simulation root.
pub(super) fn registered_exclusions<'a>(
    w: &'a world::World, root: &'a str, id: &'a str, other: Option<&'a str>,
) -> impl Iterator<Item = &'a str> {
    w.nodes.live_class_ids("NoCollisionConstraint").into_iter().filter(move |&cid| {
        let Ok(first) = property_in_world(w, cid, "Part0") else { return false };
        let Some(a) = first["$ref"].as_str() else { return false };
        if a != id && other.is_some_and(|target| target != a) { return false; }
        let Ok(second) = property_in_world(w, cid, "Part1") else { return false };
        let Some(b) = second["$ref"].as_str() else { return false };
        let peer = if a == id { b } else if b == id { a } else { return false };
        if peer == id || other.is_some_and(|target| target != peer)
            || property_in_world(w, cid, "Enabled").is_ok_and(|v| v == false)
        { return false; }
        // CanCollideWith has already validated its second endpoint.
        let in_root = |node| container_in(w, node, false).ok().flatten().as_deref() == Some(root);
        in_root(cid) && (other.is_some() || (is_a_in(w, peer, "BasePart") && in_root(peer)))
    })
}

pub(crate) fn can_collide_with(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    // The argument was cast before this runs (method_params): nil or an
    // Instance. Roblox's messages (checked on a live server).
    let v = args.into_iter().next().unwrap_or(Value::Nil);
    let Some(other) = world::instance_id(&v).filter(|_| world::instance_belongs_to(&v, ctx)) else {
        return Err(err("CanCollideWith expects a BasePart argument."));
    };
    if !world::is_a(ctx, &other, "BasePart") {
        return Err(err("CanCollideWith expects a BasePart argument."));
    }
    // Both parts must be in the same Workspace or WorldModel.
    let root = match (world_root(ctx, id), world_root(ctx, &other)) {
        (Some(a), Some(b)) if a == b => a,
        _ => {
            return Err(err(
                "CanCollideWith expects both parts to be descendants of the same WorldRoot.",
            ))
        }
    };
    if !world::is_a(ctx, id, "BasePart")
        || !world::is_a(ctx, &other, "BasePart")
        || !ctx.borrow().nodes.is_live(id)
        || !ctx.borrow().nodes.is_live(&other)
    {
        return Err(err("CanCollideWith requires two live BaseParts"));
    }
    let can_collide = |part_id: &str| -> mlua::Result<bool> {
        let w = ctx.borrow();
        match property_in_world(&w, part_id, "CanCollide") {
            Ok(Json::Bool(b)) => Ok(b),
            Ok(_) => Err(err("part CanCollide is unavailable")),
            Err(_) => Ok(true),
        }
    };
    if !can_collide(id)? || !can_collide(&other)? {
        return Ok(MultiValue::from_vec(vec![Value::Boolean(false)]));
    }
    if registered_exclusions(&ctx.borrow(), &root, id, Some(&other)).next().is_some() {
        return Ok(MultiValue::from_vec(vec![Value::Boolean(false)]));
    }
    let group_of = |part_id: &str| {
        let w = ctx.borrow();
        world::get_property_from_world(&w, part_id, "CollisionGroup")
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Default".into())
    };
    let g1 = group_of(id);
    let g2 = group_of(&other);
    let table = super::geometry::group_table_in_world(&ctx.borrow(), id)?;
    if !table.complete {
        let ps_id = {
            let w = ctx.borrow();
            w.services
                .get("PhysicsService")
                .filter(|pid| w.nodes.is_live(pid))
                .cloned()
        };
        if let Some(ps_id) = ps_id {
            let method = ctx
                .borrow()
                .methods
                .get(&("PhysicsService", "CollisionGroupsAreCollidable"))
                .cloned();
            if let Some(method) = method {
                let mut call_args = MultiValue::new();
                call_args.push_back(Value::String(lua.create_string(&g1)?));
                call_args.push_back(Value::String(lua.create_string(&g2)?));
                if let Ok(res) = method(lua, ctx, &ps_id, call_args) {
                    if let Some(Value::Boolean(collidable)) = res.front() {
                        return Ok(MultiValue::from_vec(vec![Value::Boolean(*collidable)]));
                    }
                }
            }
        }
        // Unknown groups behave like Default without the server's matrix.
        return Ok(MultiValue::from_vec(vec![Value::Boolean(true)]));
    }
    let collidable = table.collidable(&g1, &g2);
    Ok(MultiValue::from_vec(vec![Value::Boolean(collidable)]))
}

fn make_joints(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let Some(root) = world_root(ctx,id) else { return Ok(MultiValue::new()) };
    if !world::is_a(ctx,&root,"Workspace") { return Ok(MultiValue::new()); }
    let mut targets = HashSet::new();
    let mut filter = None;
    if world::is_a(ctx,id,"BasePart") {
        targets.insert(id.to_owned());
        if let Some(Value::Table(parts)) = args.front() {
            let mut ids = HashSet::new();
            for item in parts.clone().sequence_values::<Value>() {
                let value = item?;
                if let Some(part) = world::instance_id(&value).filter(|_| world::instance_belongs_to(&value,ctx)) {
                    ids.insert(part);
                }
            }
            filter = Some(ids);
        }
    } else {
        targets.extend(world::descendants(ctx,id).into_iter()
            .filter(|part| world::is_a(ctx,part,"BasePart")));
    }
    attach_surfaces(lua, ctx, &root, &targets, filter.as_ref(), JoinScope::Model)?;
    Ok(MultiValue::new())
}

#[derive(Clone, Copy, PartialEq)]
enum JoinScope { Model, Workspace, Outsiders }

// Validate the full list before changing any joints. A WorldModel nested
// under Workspace has a separate simulation, even when selected by ancestor.
fn workspace_parts(ctx: &WorldRef, root: &str, args: MultiValue) -> mlua::Result<HashSet<String>> {
    let Some(Value::Table(items)) = args.front() else { return Err(err("Expected Instances")) };
    let mut selected = HashSet::new();
    let mut seen = HashSet::new();
    for item in items.clone().sequence_values::<Value>() {
        let id = world::instance_id_in(&item?, ctx).ok_or_else(|| err("Expected Instances"))?;
        if !seen.insert(id.clone()) { continue; }
        let mut pending = vec![id];
        while let Some(part) = pending.pop() {
            if world::is_a(ctx, &part, "BasePart") {
                if ctx.borrow().nodes.server_owned(&part) == Some(false)
                    && world_root(ctx, &part).as_deref() == Some(root) {
                    selected.insert(part);
                }
            } else if part == root || !world::is_a(ctx, &part, "WorldRoot") {
                pending.extend(world::children(ctx, &part).into_iter().filter(|p| seen.insert(p.clone())));
            }
        }
    }
    Ok(selected)
}

fn workspace_make(lua: &Lua, ctx: &WorldRef, root: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let targets = workspace_parts(ctx, root, args)?;
    attach_surfaces(lua, ctx, root, &targets, None, JoinScope::Workspace)?;
    Ok(MultiValue::new())
}

fn workspace_break(lua: &Lua, ctx: &WorldRef, root: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let targets = workspace_parts(ctx, root, args)?;
    break_selected(lua, ctx, root, &targets, true, None, true)
}

// CSG replacement is an edit, not a solver query. Keep authored endpoints
// even for disabled constraints and parts outside a simulation root.
pub(super) fn preservation_joints(lua: &Lua, ctx: &WorldRef, src: Value) -> mlua::Result<mlua::Table> {
    let id = world::instance_id_in(&src, ctx)
        .filter(|id| world::is_a(ctx, id, "BasePart"))
        .ok_or_else(|| err("Expected source BasePart"))?;
    let graph = Graph::build(ctx, Scope::All)?;
    let out = lua.create_table()?;
    for &slot in graph.incident.get(&id).into_iter().flatten() {
        let edge = &graph.edges[slot];
        if matches!(edge.class.as_str(), "WeldConstraint" | "NoCollisionConstraint")
            && edge.a.is_some() && edge.b.is_some() && edge.a != edge.b
            && graph.by_id.get(&edge.id) == Some(&slot) {
            out.raw_push(world::instance(lua, ctx, &edge.id)?)?;
        }
    }
    Ok(out)
}

pub(super) fn join_outside_surfaces(
    lua: &Lua, ctx: &WorldRef, ws: Value, parts: mlua::Table,
) -> mlua::Result<()> {
    let root = world::instance_id_in(&ws, ctx)
        .filter(|id| world::is_a(ctx, id, "Workspace"))
        .ok_or_else(|| err("Expected Workspace"))?;
    let mut targets = HashSet::new();
    for part in parts.sequence_values::<Value>() {
        let id = world::instance_id_in(&part?, ctx).ok_or_else(|| err("Expected local part"))?;
        if world_root(ctx, &id).as_ref() == Some(&root)
            && ctx.borrow().nodes.server_owned(&id) == Some(false) {
            targets.insert(id);
        }
    }
    attach_surfaces(lua, ctx, &root, &targets, None, JoinScope::Outsiders)
}

fn attach_surfaces(
    lua: &Lua, ctx: &WorldRef, root: &str, targets: &HashSet<String>,
    filter: Option<&HashSet<String>>, scope: JoinScope,
) -> mlua::Result<()> {
    if targets.is_empty() { return Ok(()); }
    let pairs = geometry::surface_joints::contacts(ctx, targets, filter, scope == JoinScope::Outsiders);
    if pairs.is_empty() { return Ok(()); }
    let graph = Graph::build(ctx,Scope::All)?;
    for pair in pairs {
        let (a,b) = (&pair.a,&pair.b);
        if [a,b].iter().any(|part| world_root(ctx,part).as_deref()!=Some(root)
            || (scope != JoinScope::Model && ctx.borrow().nodes.server_owned(part) != Some(false))) { continue; }
        if graph.incident.get(a.as_str()).into_iter().flatten().any(|&i| {
            let edge = &graph.edges[i];
            edge.connected && breakable_joint_class(&edge.class)
                && (edge.a.as_ref()==Some(b) || edge.b.as_ref()==Some(b))
        }) { continue; }
        let joint = world::create_instance(lua,ctx,pair.class,None)?;
        let jid = world::instance_id(&joint).ok_or_else(|| err("missing joint instance"))?;
        for (key,value) in [("C0",pair.c0), ("C1",pair.c1),
            ("Part0",json!({"$ref":a})), ("Part1",json!({"$ref":b})), ("Parent",json!({"$ref":a}))] {
            world::set_property(lua,ctx,&jid,key,value)?;
        }
    }
    Ok(())
}

pub(crate) fn install(ctx: &WorldRef) {
    for class in [
        "BasePart",
        "Part",
        "MeshPart",
        "WedgePart",
        "CornerWedgePart",
        "TrussPart",
        "UnionOperation",
        "Seat",
        "VehicleSeat",
        "SpawnLocation",
        "FlagStand",
        "Platform",
        "SkateboardPlatform",
    ] {
        world::register_method(ctx, class, "CanCollideWith", can_collide_with);
    }
    world::register_method(ctx, "BasePart", "BreakJoints", break_joints);
    world::register_method(ctx, "Model", "BreakJoints", break_joints);
    world::register_method(ctx, "BasePart", "MakeJoints", make_joints);
    world::register_method(ctx, "Model", "MakeJoints", make_joints);
    world::register_method(ctx, "Workspace", "MakeJoints", workspace_make);
    world::register_method(ctx, "Workspace", "BreakJoints", workspace_break);
    if ctx
        .borrow()
        .methods
        .contains_key(&("BasePart", "GetConnectedParts"))
    {
        return;
    }
    // A leaf subtree (GUI, effects, values... see `leaf_instance`) holds no part,
    // attachment, joint or script, so moving it or toggling its Enabled cannot change
    // the graph: the same rule received batches follow. Game scripts reparent and
    // toggle GUI constantly, and each of these used to force a full graph rebuild.
    world::register_keyed_setter(ctx, "Parent", |_, ctx, id, _, _| {
        invalidate_unless_leaf(ctx, id);
        Ok(false)
    });
    for key in ["Mode", "RelativeTo"] {
        world::register_keyed_setter(ctx, key, |lua, ctx, id, key, value| {
            let kind = {
                let w = ctx.borrow();
                let class = w.nodes.class_name(id).unwrap_or("");
                match (class, key) {
                    (
                        "VectorForce" | "Torque" | "LinearVelocity" | "AngularVelocity",
                        "RelativeTo",
                    ) => "ActuatorRelativeTo",
                    ("AlignPosition", "Mode") => "PositionAlignmentMode",
                    ("AlignOrientation", "Mode") => "OrientationAlignmentMode",
                    _ => return Ok(false),
                }
            };
            let Value::UserData(item) = &value else {
                return Err(err(format!("{key} requires Enum.{kind}")));
            };
            if !crate::rust_host::enums::enum_item_matches(item, kind)? {
                return Err(err(format!("{key} requires Enum.{kind}")));
            }
            invalidate_id(ctx, id);
            world::set_property(lua, ctx, id, key, values::to_json(lua, &value)?)?;
            Ok(true)
        });
    }
    world::register_method(
        ctx,
        "BasePart",
        "GetConnectedParts",
        |lua, ctx, id, args| query(lua, ctx, id, args, false),
    );
    world::register_method(ctx, "BasePart", "GetJoints", |lua, ctx, id, args| {
        query(lua, ctx, id, args, true)
    });
    // Contact events and queries read the same solver sample. A weld alone
    // is not evidence that two bodies touch.
    world::register_method(ctx, "BasePart", "GetTouchingParts", |lua, ctx, id, _args| {
        if !world::is_a(ctx, id, "BasePart") {
            return Err(err("GetTouchingParts requires a BasePart"));
        }
        // Noncolliding sensors need touch interest to expose their contacts.
        // Keep the solver sample intact: listeners can attach between steps.
        if world::get_property(ctx, id, "CanCollide").is_ok_and(|v| v.as_bool() == Some(false))
            && ctx.borrow().first_child_of_class(id, "TouchTransmitter").is_none()
        {
            return Ok(MultiValue::from_vec(vec![Value::Table(lua.create_table()?)]));
        }
        let mut ids = super::frame_phases::local_physics::touching_parts(lua, ctx, id);
        super::frame_phases::character_touch::append_contacts(lua, ctx, id, &mut ids);
        let table = lua.create_table_with_capacity(ids.len(), 0)?;
        for (index, other) in ids.iter().enumerate() {
            table.raw_set(index + 1, world::instance(lua, ctx, other)?)?;
        }
        Ok(MultiValue::from_vec(vec![Value::Table(table)]))
    });
    world::register_method(ctx, "BasePart", "GetRootPart", |lua, ctx, id, args| {
        if !args.is_empty() || !world::is_a(ctx, id, "BasePart") {
            return Err(err("GetRootPart requires a BasePart and no arguments"));
        }
        let graph = Graph::build(ctx, Scope::Rigid)?;
        let root = graph.root(ctx, id)?;
        Ok(MultiValue::from_vec(vec![match root {
            Some(root) => world::instance(lua, ctx, &root)?,
            None => Value::Nil,
        }]))
    });
    for key in ["Active", "AssemblyRootPart", "AreHingesDetected"] {
        world::register_keyed_getter(ctx, key, |lua, ctx, id, key| {
            if !derived_property(ctx, id, key) {
                return Ok(None);
            }
            Ok(Some(world::value_from_json(
                lua,
                ctx,
                &derived_value(ctx, id, key, &mut 0)?,
            )?))
        });
        world::register_keyed_setter(ctx, key, |_, ctx, id, key, _| {
            if derived_property(ctx, id, key) {
                Err(err("joint derived property is read-only"))
            } else {
                Ok(false)
            }
        });
    }
    world::register_method(ctx, "Motor", "SetDesiredAngle", |lua, ctx, id, args| {
        if args.len() != 1 {
            return Err(err("SetDesiredAngle expects one number"));
        }
        let value = match args.front() {
            Some(Value::Integer(value)) => *value as f64,
            Some(Value::Number(value)) => *value,
            _ => return Err(err("SetDesiredAngle expects one number")),
        };
        if !value.is_finite() {
            return Err(err("SetDesiredAngle requires a finite number"));
        }
        world::set_property(lua, ctx, id, "DesiredAngle", json!(value))?;
        Ok(MultiValue::new())
    });
    for key in ["Part0", "Part1", "Attachment0", "Attachment1"] {
        // The property write invalidates the graph before notifying observers.
        world::register_keyed_setter(ctx, key, set_endpoint);
    }
    for key in ["Anchored", "Enabled"] {
        world::register_keyed_setter(ctx, key, |_, ctx, id, _, _| {
            invalidate_unless_leaf(ctx, id);
            Ok(false)
        });
    }
}

/// `invalidate_id` unless `id` is a leaf subtree, whose changes cannot alter the graph.
pub(crate) fn invalidate_unless_leaf(ctx: &WorldRef, id: &str) {
    let leaf = leaf_instance(&ctx.borrow(), id);
    if !leaf {
        invalidate_id(ctx, id);
    }
}

#[cfg(test)]
mod graph_cache_tests {
    use super::*;
    use crate::rust_host::world::{self, World};

    fn empty_world() -> WorldRef {
        Rc::new(RefCell::new(
            World::from_snapshot(&json!({"version":1,"sequence":7,"nodes":[]}), None)
                .unwrap(),
        ))
    }

    #[test]
    fn reusable_walk_discards_partial_chain_and_preserves_breadth_first_order() {
        let mut graph = Graph::build_in_world(&empty_world().borrow(), Scope::Rigid).unwrap();
        for (a, b) in [("a","b"), ("b","c"), ("x","y"), ("y","z"), ("x","w")] {
            let slot = graph.edges.len();
            add_incident(&mut graph.incident, a, slot);
            add_incident(&mut graph.incident, b, slot);
            graph.edges.push(Edge {
                a: Some(a.into()), b: Some(b.into()), active: true, rigid: true,
                ..blank_edge()
            });
        }
        graph.edges[1].error = Some("joint Enabled state is unavailable".into());
        let mut seen = HashSet::default();
        let mut parts = Vec::with_capacity(8);
        let storage = parts.as_ptr();
        seen.insert("prior");
        assert!(graph.connected_into("a", &mut seen, &mut parts).is_err());
        assert!(parts.is_empty());
        assert_eq!(seen.len(), 1);
        assert!(seen.contains("prior"));
        assert!(graph.connected_into("b", &mut seen, &mut parts).is_err());
        graph.connected_into("x", &mut seen, &mut parts).unwrap();
        assert_eq!(parts, ["y", "w", "z"]);
        assert_eq!(parts.as_ptr(), storage);
        assert_eq!(graph.connected("x", false).unwrap(), ["y", "w"]);
        graph.connected_into("z", &mut seen, &mut parts).unwrap();
        assert!(parts.is_empty());
    }

    fn actor_topology_world() -> World {
        World::from_snapshot(&json!({"version":1,"sequence":7,"services":{"Workspace":"workspace"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"workspace","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"a","class_name":"Part","name":"a","parent":"workspace","properties":{"Anchored":false}},
            {"id":"b","class_name":"Part","name":"b","parent":"workspace","properties":{"Anchored":false}},
            {"id":"c","class_name":"Part","name":"c","parent":"workspace","properties":{"Anchored":false}},
            {"id":"joint","class_name":"Weld","name":"joint","parent":"a","properties":{"Enabled":true,"Part0":{"$ref":"a"},"Part1":{"$ref":"b"}}}
        ]}), None).unwrap()
    }

    #[test]
    fn borrowed_root_ties_follow_world_order_and_drop_lower_ranks() {
        let ctx = Rc::new(RefCell::new(actor_topology_world()));
        let rank = |_: &str| Ok((false, true, 1, 1.0));
        for (members, start) in [(["c", "b"], "a"), (["a", "c"], "b"), (["b", "a"], "c")] {
            assert_eq!(geometry::choose_root(&ctx, &members, start, rank).unwrap(), "a");
        }
        let winner = geometry::choose_root(&ctx, &["a", "b"], "c", |part| {
            Ok((false, true, if part == "c" { 2 } else { 1 }, 1.0))
        });
        assert_eq!(winner.unwrap(), "c");
    }

    /// The per-build container memo answers exactly as walking each start on its own, in any
    /// order: through a Model chain, a JointsService, a destroyed ancestor, a missing parent
    /// (an error, never recorded) and a detached subtree.
    #[test]
    fn container_memo_matches_walking_each_start() {
        let world = World::from_snapshot(&json!({"version":1,"sequence":7,"services":{"Workspace":"workspace"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"workspace","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"joints","class_name":"JointsService","name":"JointsService","parent":"game"},
            {"id":"m1","class_name":"Model","name":"m1","parent":"workspace"},
            {"id":"m2","class_name":"Model","name":"m2","parent":"m1"},
            {"id":"p1","class_name":"Part","name":"p1","parent":"m2"},
            {"id":"p2","class_name":"Part","name":"p2","parent":"m1"},
            {"id":"w1","class_name":"Weld","name":"w1","parent":"joints"},
            {"id":"vp","class_name":"ViewportFrame","name":"vp","parent":"game"},
            {"id":"wm","class_name":"WorldModel","name":"wm","parent":"vp"},
            {"id":"p3","class_name":"Part","name":"p3","parent":"wm"},
            {"id":"loose","class_name":"Model","name":"loose","parent":null},
            {"id":"p4","class_name":"Part","name":"p4","parent":"loose"},
            {"id":"lost","class_name":"Part","name":"lost","parent":"nowhere"},
            {"id":"dead","class_name":"Model","name":"dead","parent":"workspace"},
            {"id":"p5","class_name":"Part","name":"p5","parent":"dead"}
        ]}), None).unwrap();
        let mut world = world;
        world.nodes.get_mut("dead").unwrap().destroyed = true;
        let ids = ["p1","p2","m2","w1","p3","p4","lost","p5","m1","workspace","game","joints","wm","dead","nowhere"];
        let expected = |start: &str, allow: bool| format!("{:?}", container_in(&world, start, allow).map_err(|e| e.to_string()));
        for order in [ids.to_vec(), ids.iter().rev().copied().collect::<Vec<_>>()] {
            let mut memo = Containers::default();
            for _round in 0..2 {
                for allow in [false, true] {
                    for id in &order {
                        let got = format!("{:?}", memo.of(&world, id, allow).map_err(|e| e.to_string()));
                        assert_eq!(got, expected(id, allow), "{id} allow_service={allow}");
                    }
                }
            }
        }
        assert_eq!(container_in(&world, "p1", false).unwrap().as_deref(), Some("workspace"));
        assert_eq!(container_in(&world, "w1", true).unwrap().as_deref(), Some("@JointsService"));
        assert_eq!(container_in(&world, "p5", false).unwrap(), None);
        assert!(container_in(&world, "lost", false).is_err());
        // Both short cycles and cycles beyond the borrowed prefix have
        // to fail without changing the result for long, valid paths.
        let mut parent = "workspace".to_owned();
        for index in 0..24 {
            let mut link = world.nodes["m1"].clone();
            link.id = format!("chain:{index}");
            link.parent = Some(parent);
            parent = link.id.clone();
            world.nodes.insert(parent.clone(), link);
        }
        assert_eq!(container_in(&world, &parent, false).unwrap().as_deref(), Some("workspace"));
        world.nodes.get_mut("chain:0").unwrap().parent = Some("chain:1".to_owned());
        for start in ["chain:0", "chain:23"] {
            assert!(container_in(&world, start, false).unwrap_err().to_string().contains("cycle"));
        }
    }

    /// Script writes follow the same leaf rule as received batches: moving or toggling a GUI
    /// or effect subtree keeps the cached graph, while moving a jointed part, toggling a
    /// joint, or moving a leaf that holds a part rebuilds it.
    #[test]
    fn local_leaf_parent_and_enabled_sets_keep_the_graph() {
        let ctx = Rc::new(RefCell::new(World::from_snapshot(&json!({"version":1,"sequence":7,"services":{"Workspace":"workspace"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"workspace","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"a","class_name":"Part","name":"a","parent":"workspace","properties":{"Anchored":false}},
            {"id":"b","class_name":"Part","name":"b","parent":"workspace","properties":{"Anchored":false}},
            {"id":"joint","class_name":"Weld","name":"joint","parent":"a","properties":{"Enabled":true,"Part0":{"$ref":"a"},"Part1":{"$ref":"b"}}},
            {"id":"gui","class_name":"BillboardGui","name":"gui","parent":"a","properties":{"Enabled":true}},
            {"id":"label","class_name":"TextLabel","name":"label","parent":"gui"},
            {"id":"fx","class_name":"ParticleEmitter","name":"fx","parent":"a","properties":{"Enabled":true}},
            {"id":"holder","class_name":"Sound","name":"holder","parent":"workspace"},
            {"id":"c","class_name":"Part","name":"c","parent":"holder","properties":{"Anchored":false}}
        ]}), None).unwrap()));
        let lua = mlua::Lua::new();
        world::install(&lua, &ctx).unwrap();
        install(&ctx);
        for id in ["workspace", "a", "b", "joint", "gui", "label", "fx", "holder"] {
            lua.globals().set(id, world::instance(&lua, &ctx, id).unwrap()).unwrap();
        }
        let first = Graph::build(&ctx, Scope::Rigid).unwrap();
        let set = |code: &str| {
            lua.load(code).exec().unwrap();
            Graph::build(&ctx, Scope::Rigid).unwrap()
        };
        for code in [
            "gui.Parent = b",
            "label.Parent = workspace",
            "gui.Enabled = false",
            "fx.Enabled = false",
            "fx.Parent = b",
        ] {
            assert!(Rc::ptr_eq(&first, &set(code)), "{code}");
        }
        let moved = set("holder.Parent = a");
        assert!(!Rc::ptr_eq(&first, &moved), "a leaf holding a part rebuilds");
        let toggled = set("joint.Enabled = false");
        assert!(!Rc::ptr_eq(&moved, &toggled));
        assert!(toggled.edges.iter().any(|e| e.id == "joint" && !e.active));
        let reparented = set("b.Parent = a");
        assert!(!Rc::ptr_eq(&toggled, &reparented));
    }

    /// Received batches that only touch childless leaf instances keep the cached graph; a
    /// leaf that holds a jointed part, or that orphans attach to, still rebuilds it.
    #[test]
    fn leaf_only_receipts_keep_the_graph_and_leaves_holding_parts_do_not() {
        let ctx = Rc::new(RefCell::new(World::from_snapshot(&json!({"version":1,"sequence":7,"services":{"Workspace":"workspace"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"workspace","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"a","class_name":"Part","name":"a","parent":"workspace","properties":{"Anchored":false}},
            {"id":"b","class_name":"Part","name":"b","parent":"workspace","properties":{"Anchored":false}},
            {"id":"joint","class_name":"Weld","name":"joint","parent":"a","properties":{"Enabled":true,"Part0":{"$ref":"a"},"Part1":{"$ref":"b"}}},
            {"id":"snd","class_name":"Sound","name":"snd","parent":"a"},
            {"id":"holder","class_name":"Sound","name":"holder","parent":"workspace"},
            {"id":"c","class_name":"Part","name":"c","parent":"holder","properties":{"Anchored":false}},
            {"id":"joint2","class_name":"Weld","name":"joint2","parent":"c","properties":{"Enabled":true,"Part0":{"$ref":"a"},"Part1":{"$ref":"c"}}}
        ]}), None).unwrap()));
        let mut sequence = 7;
        let mut receive = |actions: Json| {
            let mut actions = actions;
            for action in actions.as_array_mut().unwrap() {
                sequence += 1;
                action["sequence"] = json!(sequence);
            }
            ctx.borrow_mut()
                .apply_delta(&json!({"version":1,"delta":true,"sequence":sequence,"actions":actions}), None)
                .unwrap();
            Graph::build(&ctx, Scope::Rigid).unwrap()
        };
        let first = Graph::build(&ctx, Scope::Rigid).unwrap();
        let active = |graph: &Graph, id: &str| graph.edges.iter().any(|e| e.id == id && e.active);
        assert!(active(&first, "joint") && active(&first, "joint2"));
        for actions in [
            json!([{"kind":"create","node":{"id":"fx","class_name":"ParticleEmitter","name":"fx","parent":"a"}}]),
            json!([{"kind":"set","id":"fx","fields":{"Enabled":false}}]),
            json!([{"kind":"set","id":"fx","fields":{"Parent":{"$ref":"b"}}}]),
            json!([{"kind":"remove","id":"snd"}]),
            json!([{"kind":"remove","id":"fx"}]),
        ] {
            let graph = receive(actions.clone());
            assert!(Rc::ptr_eq(&first, &graph), "{actions}");
        }
        // Removing a leaf that holds a jointed part detaches the part.
        let graph = receive(json!([{"kind":"remove","id":"holder"}]));
        assert!(!Rc::ptr_eq(&first, &graph));
        assert!(active(&graph, "joint") && !active(&graph, "joint2"));
        // A part that arrived before its (leaf) parent: the parent's creation attaches it.
        let before = receive(json!([{"kind":"create","node":{"id":"orphan","class_name":"Part","name":"orphan","parent":"later"}}]));
        let after = receive(json!([{"kind":"create","node":{"id":"later","class_name":"Sound","name":"later","parent":"workspace"}}]));
        assert!(!Rc::ptr_eq(&before, &after));
        // A GUI tree arriving in one batch keeps it.
        let gui = receive(json!([
            {"kind":"create","node":{"id":"sg","class_name":"ScreenGui","name":"sg","parent":"workspace"}},
            {"kind":"create","node":{"id":"fr","class_name":"Frame","name":"fr","parent":"sg"}},
            {"kind":"create","node":{"id":"lb","class_name":"TextLabel","name":"lb","parent":"fr"}},
            {"kind":"create","node":{"id":"fl","class_name":"UIFlexItem","name":"fl","parent":"lb"}}
        ]));
        assert!(Rc::ptr_eq(&after, &gui));
        // A leaf holding a part is not a leaf: moving it rebuilds.
        let parted = receive(json!([{"kind":"create","node":{"id":"in_gui","class_name":"Part","name":"in_gui","parent":"fr"}}]));
        let moved = receive(json!([{"kind":"set","id":"sg","fields":{"Parent":{"$ref":"game"}}}]));
        assert!(!Rc::ptr_eq(&parted, &moved));
        let after = moved;
        // Rewriting a joint field with the value it holds keeps the graph; a new value does not.
        let same = receive(json!([{"kind":"set","id":"joint","fields":{"Part1":{"$ref":"b"},"Enabled":true}}]));
        assert!(Rc::ptr_eq(&after, &same));
        let changed = receive(json!([{"kind":"set","id":"joint","fields":{"Enabled":false}}]));
        assert!(!Rc::ptr_eq(&after, &changed));
        // A part created in the same batch as a leaf is not a leaf-only batch.
        let created = receive(json!([
            {"kind":"create","node":{"id":"d","class_name":"Part","name":"d","parent":"workspace"}},
            {"kind":"create","node":{"id":"fx2","class_name":"Sound","name":"fx2","parent":"d"}}
        ]));
        assert!(!Rc::ptr_eq(&after, &created));
    }

    #[test]
    fn received_pose_sequence_changes_reuse_graph_but_topology_edits_rebuild() {
        let ctx = Rc::new(RefCell::new(World::from_snapshot(&json!({
            "version":1,"sequence":7,"nodes":[
                {"id":"part","class_name":"Part","name":"Part","parent":null,
                 "properties":{"CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}}
            ]
        }), None).unwrap()));
        GRAPH_BUILDS.with(|count| count.set(0));
        let first = Graph::build(&ctx, Scope::Rigid).unwrap();
        for _ in 0..1000 {
            let current = Graph::build(&ctx, Scope::Rigid).unwrap();
            assert!(Rc::ptr_eq(&first, &current));
        }
        GRAPH_BUILDS.with(|count| assert_eq!(count.get(), 1));

        // A received pose batch advances the cursor, but not topology.
        ctx.borrow_mut().apply_delta(
            &json!({"version":1,"delta":true,"sequence":8,"actions":[
                {"sequence":8,"kind":"set","id":"part","fields":{"CFrame":{"$cframe":{"position":[1,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}}
            ]}),
            None,
        ).unwrap();
        let after_receipt = Graph::build(&ctx, Scope::Rigid).unwrap();
        assert!(Rc::ptr_eq(&first, &after_receipt));
        invalidate_cache(&ctx);
        let after_local_edit = Graph::build(&ctx, Scope::Rigid).unwrap();
        assert!(!Rc::ptr_eq(&after_receipt, &after_local_edit));
    }

    #[test]
    fn cached_connectivity_tracks_local_topology_changes() {
        let ctx = Rc::new(RefCell::new(World::from_snapshot(&json!({
            "version":1,"sequence":7,"services":{"Workspace":"workspace"},"nodes":[
                {"id":"game","class_name":"DataModel","name":"game"},
                {"id":"workspace","class_name":"Workspace","name":"Workspace","parent":"game"}
            ]
        }), None).unwrap()));
        let lua = Lua::new();
        crate::rust_host::install_bindings(&lua, &ctx).unwrap();
        lua.load(r#"
            local a=Instance.new('Part',workspace)
            local b=Instance.new('Part',workspace)
            local c=Instance.new('Part',workspace)
            local joint=Instance.new('Weld',a)
            joint.Part0=a; joint.Part1=b
            assert(#a:GetConnectedParts()==2 and a:GetConnectedParts()[2]==b)
            joint.Part1=c
            assert(#b:GetConnectedParts()==1 and a:GetConnectedParts()[2]==c)
            joint.Enabled=false
            assert(#a:GetConnectedParts()==1)
            joint.Enabled=true
            assert(a:GetConnectedParts()[2]==c)
            c.Parent=nil
            assert(#a:GetConnectedParts()==1)
            c.Parent=workspace
            assert(a:GetConnectedParts()[2]==c)
            joint:Destroy()
            assert(#a:GetConnectedParts()==1)
            local replacement=Instance.new('Weld',a)
            replacement.Part0=a; replacement.Part1=b
            assert(a:GetConnectedParts()[2]==b)
            b:Destroy()
            assert(#a:GetConnectedParts()==1)
        "#).exec().unwrap();
    }

    #[test]
    fn actor_local_topology_journal_evicts_cache_at_same_sequence() {
        let root = empty_world();
        let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("cache-test")));
        let before = Graph::build(&actor, Scope::Rigid).unwrap();
        let lua = Lua::new();
        world::sync_actor_fork_with_lua(
            &lua,
            &actor,
            &root,
            &[json!({"kind":"set","id":"local","property":"Parent","value":null})],
        ).unwrap();
        let after = Graph::build(&actor, Scope::Rigid).unwrap();
        assert_eq!(actor.borrow().sequence, root.borrow().sequence);
        assert!(!Rc::ptr_eq(&before, &after));
    }

    #[test]
    fn empty_actor_journal_observes_root_endpoint_revision() {
        let root = Rc::new(RefCell::new(actor_topology_world()));
        let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("root-topology")));
        let before = Graph::build(&actor, Scope::Rigid).unwrap();
        assert_eq!(before.edges[0].b.as_deref(), Some("b"));
        root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":8,"actions":[
            {"sequence":8,"kind":"set","id":"joint","fields":{"Part1":{"$ref":"c"}}}
        ]}), None).unwrap();
        actor.borrow_mut().sync_actor_fork(&root.borrow());
        let after = Graph::build(&actor, Scope::Rigid).unwrap();
        assert!(!Rc::ptr_eq(&before, &after));
        assert_eq!(after.edges[0].b.as_deref(), Some("c"));
    }

    #[test]
    fn unrelated_root_pose_revision_keeps_actor_graph_cache() {
        let root = Rc::new(RefCell::new(actor_topology_world()));
        let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("root-pose")));
        let before = Graph::build(&actor, Scope::Rigid).unwrap();
        root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":8,"actions":[
            {"sequence":8,"kind":"set","id":"a","fields":{"CFrame":{"$cframe":{"position":[1,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}}
        ]}), None).unwrap();
        actor.borrow_mut().sync_actor_fork(&root.borrow());
        let after = Graph::build(&actor, Scope::Rigid).unwrap();
        assert!(Rc::ptr_eq(&before, &after));
    }

    #[test]
    fn newer_root_non_topology_write_dropping_actor_endpoint_override_rebuilds() {
        let root = Rc::new(RefCell::new(actor_topology_world()));
        let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("dropped-topology")));
        {
            let mut actor_world = actor.borrow_mut();
            let joint = actor_world.nodes.get_mut("joint").unwrap();
            joint.local_overrides.insert("Part1".into(), json!({"$ref":"c"}));
            joint.local_revision = 1;
            actor_world.joint_topology_revision += 1;
        }
        let before = Graph::build(&actor, Scope::Rigid).unwrap();
        assert_eq!(before.edges[0].b.as_deref(), Some("c"));

        // A newer ordinary root write causes sync to discard all older Actor
        // overlays on that node, including the connectivity-changing Part1.
        {
            let mut root_world = root.borrow_mut();
            let joint = root_world.nodes.get_mut("joint").unwrap();
            joint.local_revision = 2;
            joint.name = "renamed".into();
            joint.local_overrides.insert("Name".into(), json!("renamed"));
        }
        actor.borrow_mut().sync_actor_fork(&root.borrow());
        let after = Graph::build(&actor, Scope::Rigid).unwrap();
        assert!(!Rc::ptr_eq(&before, &after));
        assert_eq!(after.edges[0].b.as_deref(), Some("b"));
    }

    #[test]
    fn projected_graph_build_and_ancestry_queries_keep_stubs_unmaterialized() {
        use crate::{
            engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView,
        };
        use rove_client_core::{schema::Schema, world::WorldStore};

        let snapshot = json!({
            "version": 1,
            "sequence": 1,
            "services": { "Workspace": "ws", "JointsService": "js" },
            "nodes": [
                { "id": "game", "class_name": "DataModel", "name": "game" },
                { "id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game" },
                { "id": "js", "class_name": "JointsService", "name": "JointsService", "parent": "game" },
                { "id": "model", "class_name": "Model", "name": "Rig", "parent": "ws" },
                { "id": "folder", "class_name": "Folder", "name": "Joints", "parent": "model" },
                { "id": "a", "class_name": "Part", "name": "A", "parent": "model", "properties": { "Anchored": false } },
                { "id": "b", "class_name": "Part", "name": "B", "parent": "model", "properties": { "Anchored": false } },
                { "id": "c", "class_name": "Part", "name": "C", "parent": "model", "properties": { "Anchored": false } },
                { "id": "att_folder", "class_name": "Folder", "name": "Atts", "parent": "a" },
                { "id": "att0", "class_name": "Attachment", "name": "Att0", "parent": "att_folder" },
                { "id": "att1", "class_name": "Attachment", "name": "Att1", "parent": "b" },
                { "id": "weld", "class_name": "WeldConstraint", "name": "Weld", "parent": "folder",
                  "properties": { "Part0": { "$ref": "a" }, "Part1": { "$ref": "b" }, "Enabled": true } },
                { "id": "svc_weld", "class_name": "Weld", "name": "SvcWeld", "parent": "js",
                  "properties": { "Part0": { "$ref": "b" }, "Part1": { "$ref": "c" }, "Enabled": true } },
                { "id": "spring", "class_name": "SpringConstraint", "name": "Spring", "parent": "folder",
                  "properties": { "Attachment0": { "$ref": "att0" }, "Attachment1": { "$ref": "att1" }, "Enabled": true } },
                { "id": "force", "class_name": "VectorForce", "name": "Force", "parent": "folder",
                  "properties": {
                      "Attachment0": { "$ref": "att0" },
                      "Enabled": true,
                      "RelativeTo": { "$enum": { "type": "ActuatorRelativeTo", "value": 2 } }
                  } }
            ]
        });
        let store = WorldStore::from_snapshot(&snapshot).unwrap();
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
        let projection = ProjectionContext::new(&schema, HashMap::new()).unwrap();
        let view = SharedWorldView::projected(store.view(), projection);
        let ctx = Rc::new(RefCell::new(
            World::from_snapshot(
                &json!({ "version": 1, "sequence": 1, "services": { "Workspace": "ws", "JointsService": "js" }, "nodes": [] }),
                Some(&view),
            )
            .unwrap(),
        ));
        let baseline = ctx.borrow().nodes.materialized_count();
        assert!(baseline <= 1);
        assert!(is_joint(&ctx, "weld"));
        assert!(is_joint(&ctx, "spring"));
        assert!(!is_joint(&ctx, "a"));
        assert_eq!(container(&ctx, "weld", false).unwrap(), Some("ws".into()));
        assert_eq!(
            container(&ctx, "svc_weld", true).unwrap(),
            Some("@JointsService".into())
        );

        let graph = Graph::build(&ctx, Scope::All).unwrap();
        assert!(graph.active("weld").unwrap());
        assert!(graph.active("svc_weld").unwrap());
        assert!(graph.active("spring").unwrap());
        assert!(graph.active("force").unwrap());
        assert_eq!(graph.connected("a", true).unwrap(), vec!["b", "c"]);
        assert_eq!(ctx.borrow().nodes.materialized_count(), baseline);
        for id in [
            "ws",
            "js",
            "model",
            "folder",
            "a",
            "b",
            "c",
            "att_folder",
            "att0",
            "att1",
            "weld",
            "svc_weld",
            "spring",
            "force",
        ] {
            assert!(
                ctx.borrow().nodes.peek(id).is_none(),
                "{id} should remain an unmaterialized ProjectedNode stub"
            );
        }

        // Preserve exact error strings for missing/invalid endpoints and ancestry.
        let bad = World::from_snapshot(
            &json!({
                "version": 1,
                "sequence": 1,
                "nodes": [
                    { "id": "ws", "class_name": "Workspace" },
                    { "id": "f", "class_name": "Folder", "parent": "ws" },
                    { "id": "p", "class_name": "Part", "parent": "missing_parent", "properties": { "Anchored": false } },
                    { "id": "att", "class_name": "Attachment", "parent": "missing_att_parent" },
                    { "id": "j_missing", "class_name": "WeldConstraint", "parent": "ws",
                      "properties": { "Part0": { "$ref": "no_such" }, "Part1": { "$ref": "p" }, "Enabled": true } },
                    { "id": "j_class", "class_name": "WeldConstraint", "parent": "ws",
                      "properties": { "Part0": { "$ref": "f" }, "Part1": { "$ref": "p" }, "Enabled": true } },
                    { "id": "j_anc", "class_name": "WeldConstraint", "parent": "missing_joint_parent",
                      "properties": { "Part0": { "$ref": "p" }, "Part1": { "$ref": "p" }, "Enabled": true } },
                    { "id": "c_att", "class_name": "SpringConstraint", "parent": "ws",
                      "properties": { "Attachment0": { "$ref": "att" }, "Attachment1": { "$ref": "att" }, "Enabled": true } }
                ]
            }),
            None,
        )
        .unwrap();
        let bad_graph = Graph::build_in_world(&bad, Scope::All).unwrap();
        // An endpoint that never replicated reads nil: an inactive joint.
        assert!(!bad_graph.active("j_missing").unwrap());
        assert!(bad_graph
            .active("j_class")
            .unwrap_err()
            .to_string()
            .contains("joint endpoint has incorrect class"));
        assert!(bad_graph
            .active("j_anc")
            .unwrap_err()
            .to_string()
            .contains("joint ancestry is unresolved"));
        assert!(bad_graph
            .active("c_att")
            .unwrap_err()
            .to_string()
            .contains("attachment endpoint ancestor is unresolved"));
    }

    #[test]
    fn get_joints_break_joints_and_can_collide_with_honor_constraints_and_keep_stubs_lazy() {
        use crate::{
            engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView,
        };
        use rove_client_core::{schema::Schema, world::WorldStore};

        let mut nodes = vec![
            json!({ "id": "game", "class_name": "DataModel", "name": "game" }),
            json!({ "id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game",
                    "properties": { "CollisionGroups": "Default^0^1\\Ghost^1^2" } }),
            json!({ "id": "rig", "class_name": "Model", "name": "Rig", "parent": "ws" }),
            json!({ "id": "a", "class_name": "Part", "name": "A", "parent": "rig",
                    "properties": { "Anchored": false, "CanCollide": true } }),
            json!({ "id": "b", "class_name": "Part", "name": "B", "parent": "rig",
                    "properties": { "Anchored": false, "CanCollide": true } }),
            json!({ "id": "c", "class_name": "Part", "name": "C", "parent": "ws",
                    "properties": { "Anchored": false, "CanCollide": true, "CollisionGroup": "Ghost" } }),
            json!({ "id": "ncc", "class_name": "NoCollisionConstraint", "name": "NCC", "parent": "rig",
                    "properties": { "Part0": { "$ref": "a" }, "Part1": { "$ref": "b" }, "Enabled": true } }),
        ];
        for i in 0..200 {
            nodes.push(json!({
                "id": format!("bg_{i}"),
                "class_name": "Part",
                "name": "Background",
                "parent": "ws",
                "properties": { "Anchored": true, "CanCollide": true }
            }));
        }
        let store = WorldStore::from_snapshot(&json!({
            "version": 1,
            "sequence": 1,
            "services": { "Workspace": "ws" },
            "nodes": nodes,
        }))
        .unwrap();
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
        let projection = ProjectionContext::new(&schema, HashMap::new()).unwrap();
        let view = SharedWorldView::projected(store.view(), projection);
        let ctx = Rc::new(RefCell::new(
            World::from_snapshot(
                &json!({ "version": 1, "sequence": 1, "services": { "Workspace": "ws" }, "nodes": [] }),
                Some(&view),
            )
            .unwrap(),
        ));
        let lua = Lua::new();
        crate::rust_host::install_bindings(&lua, &ctx).unwrap();

        lua.load(
            r#"
            local a = workspace.Rig.A
            local b = workspace.Rig.B
            local c = workspace.C
            local ncc = workspace.Rig.NCC

            local function checkRegistered(expected)
                for _, part in {a,b} do
                    local list = part:GetNoCollisionConstraints()
                    assert(#list == (if expected then 1 else 0), part.Name.." count "..#list)
                    if expected then assert(list[1] == ncc) end
                end
            end
            checkRegistered(true)
            local pending = Instance.new("NoCollisionConstraint",workspace)
            pending.Part0 = a
            checkRegistered(true)
            pending.Part1 = a
            checkRegistered(true)
            pending.Part1 = b
            assert(#a:GetNoCollisionConstraints() == 2 and #b:GetNoCollisionConstraints() == 2)
            pending.Enabled = false
            checkRegistered(true)
            pending:Destroy()

            -- GetJoints includes NoCollisionConstraint without treating it as a rigid edge or touching part
            local aj = a:GetJoints()
            assert(#aj == 1 and aj[1] == ncc)
            assert(#a:GetConnectedParts() == 1)
            assert(#a:GetTouchingParts() == 0)

            -- CanCollideWith honors NoCollisionConstraint and CollisionGroups
            assert(a:CanCollideWith(b) == false)
            assert(b:CanCollideWith(a) == false)
            assert(a:CanCollideWith(c) == false) -- Default vs Ghost
            assert(c:CanCollideWith(c) == true)  -- Ghost vs Ghost (mask bit 1 = 2)

            ncc.Enabled = false
            assert(#a:GetJoints() == 0)
            assert(a:CanCollideWith(b) == true)
            ncc.Enabled = true
            assert(a:CanCollideWith(b) == false)

            -- A constraint must participate in the same simulation as both parts.
            local holder = Instance.new("Folder", workspace)
            local preview = Instance.new("WorldModel", workspace)
            ncc.Parent = holder
            assert(not a:CanCollideWith(b))
            holder.Parent = preview
            checkRegistered(false)
            assert(a:CanCollideWith(b) and b:CanCollideWith(a), "foreign constraint")
            holder.Parent = nil
            assert(a:CanCollideWith(b), "detached constraint")
            holder.Parent = workspace
            assert(not a:CanCollideWith(b), "restored constraint")
            b.Parent = preview
            checkRegistered(false)
            b.Parent = workspace.Rig
            checkRegistered(true)
            ncc.Parent = workspace.Rig
            holder:Destroy()
            preview:Destroy()

            -- Add Weld, WeldConstraint, Motor6D, and SpringConstraint, then test BasePart:BreakJoints & Model:BreakJoints
            local d = Instance.new("Part", workspace.Rig)
            local w1 = Instance.new("Weld", a)
            w1.Part0 = a; w1.Part1 = b
            local wc = Instance.new("WeldConstraint", workspace.Rig)
            wc.Part0 = b; wc.Part1 = d
            local att0 = Instance.new("Attachment", a)
            local att1 = Instance.new("Attachment", b)
            local spring = Instance.new("SpringConstraint", workspace.Rig)
            spring.Attachment0 = att0; spring.Attachment1 = att1

            assert(#a:GetJoints() == 3)
            assert(#a:GetConnectedParts(true) == 3)

            a:BreakJoints()
            assert(w1.Parent == nil)
            assert(wc.Parent == workspace.Rig) -- incident to b & d, not a
            assert(ncc.Parent == workspace.Rig and spring.Parent == workspace.Rig)
            assert(#a:GetConnectedParts(true) == 1)
            assert(#b:GetConnectedParts(true) == 2)

            workspace.Rig:BreakJoints()
            assert(wc.Parent == nil)
            assert(#b:GetConnectedParts(true) == 1)
            assert(ncc.Parent == workspace.Rig and spring.Parent == workspace.Rig)

            local dead = Instance.new("Part")
            dead:Destroy()
            assert(not pcall(function() a:CanCollideWith(dead) end))
            assert(not pcall(function() dead:CanCollideWith(a) end))
            "#,
        )
        .exec()
        .unwrap();

        for i in 0..200 {
            assert!(
                ctx.borrow().nodes.peek(&format!("bg_{i}")).is_none(),
                "bg_{i} should remain unmaterialized"
            );
        }
    }
}

#[cfg(test)]
mod incremental_tests {
    use super::*;
    use crate::rust_host::world::World;

    /// xorshift64*: deterministic, no dependency.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
        fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
            &items[self.below(items.len())]
        }
        fn chance(&mut self, percent: u64) -> bool {
            self.next() % 100 < percent
        }
    }

    /// The incremental graph must equal a fresh full build: the same live edges in the
    /// same order, the same incident lists (as edge ids) and the same id index.
    fn assert_same(incremental: &Graph, full: &Graph, context: &str) {
        let live = incremental.edges.iter().filter(|e| !e.id.is_empty()).collect::<Vec<_>>();
        assert_eq!(live.len(), full.edges.len(), "{context}: edge count");
        for (left, right) in live.iter().zip(full.edges.iter()) {
            assert_eq!(*left, right, "{context}");
        }
        for blank in incremental.edges.iter().filter(|e| e.id.is_empty()) {
            assert!(!blank.active && !blank.connected && blank.a.is_none() && blank.b.is_none());
        }
        let as_ids = |graph: &Graph| {
            graph
                .incident
                .iter()
                .map(|(part, slots)| {
                    (part.clone(), slots.iter().map(|slot| graph.edges[*slot].id.clone()).collect::<Vec<_>>())
                })
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        assert_eq!(as_ids(incremental), as_ids(full), "{context}: incident");
        let index = |graph: &Graph| {
            graph
                .by_id
                .iter()
                .map(|(id, slot)| (id.clone(), graph.edges[*slot].clone()))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        let left = index(incremental);
        let right = index(full);
        assert_eq!(left.keys().collect::<Vec<_>>(), right.keys().collect::<Vec<_>>(), "{context}: by_id");
        for (id, edge) in &left {
            assert_eq!(edge, &right[id], "{context}: by_id {id}");
        }
    }

    fn check(ctx: &WorldRef, context: &str) {
        for scope in [Scope::Rigid, Scope::All] {
            let incremental = Graph::build(ctx, scope).unwrap();
            let full = Graph::build_in_world(&ctx.borrow(), scope).unwrap();
            assert_same(&incremental, &full, context);
            // Connectivity answers follow (GetConnectedParts order included).
            let mut covered = HashSet::default();
            for part in full.incident.keys() {
                let expected = full.connected(part, true).ok();
                for other in full.incident.keys().take(12) {
                    assert_eq!(
                        incremental.same_body(part, other),
                        part == other || expected.as_ref().is_some_and(|ids| ids.contains(other)),
                        "{context}: rigid membership {part} vs {other}"
                    );
                }
                assert_eq!(
                    incremental.connected(part, true).ok(),
                    expected,
                    "{context}: connected {part}"
                );
                // The solver walks each component once, reusing the visited
                // set. Compare ordered members with an independent traversal.
                if !covered.contains(part.as_str()) {
                    let members = incremental.connected_ids(part, &mut covered);
                    if let Some(expected) = expected {
                        assert_eq!(members.unwrap(), expected, "{context}: component {part}");
                        assert!(covered.contains(part.as_str()));
                        assert!(expected.iter().all(|id| covered.contains(id.as_str())));
                    } else {
                        assert!(members.is_err(), "{context}: invalid component {part}");
                        // The real solve aborts on a malformed component.
                        covered.clear();
                    }
                }
            }
        }
    }

    const JOINTS: &[&str] = &[
        "Weld", "Motor6D", "WeldConstraint", "Snap", "ManualWeld", "NoCollisionConstraint", "Glue", "ManualGlue",
        "BallSocketConstraint", "RopeConstraint", "AlignPosition", "VectorForce", "RigidConstraint",
    ];

    fn joint_node(rng: &mut Rng, id: &str, parents: &[String], parts: &[String], attachments: &[String]) -> Json {
        let class = *rng.pick(JOINTS);
        let mut properties = serde_json::Map::new();
        properties.insert("Enabled".into(), json!(!rng.chance(15)));
        let reference = |rng: &mut Rng, pool: &[String]| -> Json {
            match rng.below(10) {
                0 => Json::Null,
                1 => json!({"$ref": format!("ghost{}", rng.below(4))}),
                _ => json!({"$ref": rng.pick(pool)}),
            }
        };
        if part_endpoints(class) {
            properties.insert("Part0".into(), reference(rng, parts));
            properties.insert("Part1".into(), reference(rng, parts));
        } else {
            properties.insert("Attachment0".into(), reference(rng, attachments));
            properties.insert("Attachment1".into(), reference(rng, attachments));
        }
        if class == "AlignPosition" {
            let value = rng.below(2);
            let name = if value == 0 { "OneAttachment" } else { "TwoAttachment" };
            properties.insert("Mode".into(), json!({"$enum":{"type":"PositionAlignmentMode","name":name,"value":value}}));
        }
        if class == "VectorForce" {
            let value = rng.below(3);
            let name = ["Attachment0", "Attachment1", "World"][value];
            properties.insert("RelativeTo".into(), json!({"$enum":{"type":"ActuatorRelativeTo","name":name,"value":value}}));
        }
        json!({"id":id,"class_name":class,"name":id,"parent":rng.pick(parents),"properties":properties})
    }

    #[test]
    fn incremental_graph_matches_full_rebuild_through_received_batches() {
        for seed in 1..=12u64 {
            let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ seed.wrapping_mul(0x1000_0000_01B3));
            let mut containers = vec!["workspace".to_owned(), "game".to_owned(), "js".to_owned()];
            let mut parts = Vec::new();
            let mut attachments = Vec::new();
            let mut joints = Vec::new();
            let mut nodes = vec![
                json!({"id":"game","class_name":"DataModel","name":"game"}),
                json!({"id":"workspace","class_name":"Workspace","name":"Workspace","parent":"game"}),
                json!({"id":"js","class_name":"JointsService","name":"JointsService","parent":"game"}),
            ];
            for index in 0..4 {
                let id = format!("m{index}");
                nodes.push(json!({"id":id,"class_name":"Model","name":id,"parent":rng.pick(&containers)}));
                containers.push(id);
            }
            for index in 0..14 {
                let id = format!("p{index}");
                nodes.push(json!({"id":id,"class_name":"Part","name":id,"parent":rng.pick(&containers),"properties":{"Anchored":rng.chance(25)}}));
                parts.push(id);
            }
            for index in 0..6 {
                let id = format!("at{index}");
                nodes.push(json!({"id":id,"class_name":"Attachment","name":id,"parent":rng.pick(&parts)}));
                attachments.push(id);
            }
            let mut holders = containers.clone();
            holders.extend(parts.iter().cloned());
            for index in 0..18 {
                let id = format!("j{index}");
                nodes.push(joint_node(&mut rng, &id, &holders, &parts, &attachments));
                joints.push(id);
            }
            let ctx = Rc::new(RefCell::new(
                World::from_snapshot(&json!({"version":1,"sequence":1,"services":{"Workspace":"workspace"},"nodes":nodes}), None).unwrap(),
            ));
            check(&ctx, &format!("seed {seed} start"));
            let mut sequence = 1u64;
            let mut next_id = 0usize;
            FULL_GRAPH_BUILDS.with(|count| count.set(0));
            for round in 0..150 {
                let mut actions = Vec::new();
                for _ in 0..1 + rng.below(4) {
                    let mut everything = containers.clone();
                    everything.extend(parts.iter().cloned());
                    everything.extend(attachments.iter().cloned());
                    everything.extend(joints.iter().cloned());
                    let mut holders = containers.clone();
                    holders.extend(parts.iter().cloned());
                    holders.push(format!("ghost{}", rng.below(4)));
                    let action = match rng.below(11) {
                        0 => {
                            next_id += 1;
                            let id = format!("n{next_id}");
                            let node = joint_node(&mut rng, &id, &holders, &parts, &attachments);
                            joints.push(id);
                            json!({"kind":"create","node":node})
                        }
                        1 => {
                            // Sometimes a part arrives under a parent that arrives later.
                            let id = if rng.chance(20) { format!("ghost{}", rng.below(4)) } else { next_id += 1; format!("n{next_id}") };
                            let class = if rng.chance(70) { "Part" } else { "Model" };
                            let node = json!({"id":id,"class_name":class,"name":id,"parent":rng.pick(&holders),"properties":{"Anchored":rng.chance(25)}});
                            if class == "Part" { parts.push(id) } else { containers.push(id) }
                            json!({"kind":"create","node":node})
                        }
                        2 => {
                            next_id += 1;
                            let id = format!("n{next_id}");
                            attachments.push(id.clone());
                            json!({"kind":"create","node":{"id":id,"class_name":"Attachment","name":id,"parent":rng.pick(&parts)}})
                        }
                        3 | 4 => {
                            let target = rng.pick(&everything).clone();
                            if target == "game" { continue; }
                            let parent = if rng.chance(10) { Json::Null } else { json!({"$ref": rng.pick(&holders)}) };
                            json!({"kind":"set","id":target,"fields":{"Parent":parent}})
                        }
                        5 => json!({"kind":"set","id":rng.pick(&parts),"fields":{"Anchored":rng.chance(30)}}),
                        6 => json!({"kind":"set","id":rng.pick(&joints),"fields":{"Enabled":rng.chance(70)}}),
                        7 | 8 => {
                            let joint = rng.pick(&joints).clone();
                            let (key, pool) = match rng.below(4) {
                                0 => ("Part0", &parts),
                                1 => ("Part1", &parts),
                                2 => ("Attachment0", &attachments),
                                _ => ("Attachment1", &attachments),
                            };
                            let value = if rng.chance(10) { Json::Null } else { json!({"$ref": rng.pick(pool)}) };
                            json!({"kind":"set","id":joint,"fields":{key: value}})
                        }
                        9 => {
                            let target = rng.pick(&everything).clone();
                            if matches!(target.as_str(), "game" | "workspace") { continue; }
                            {
                                let kind = if rng.chance(50) { "remove" } else { "destroy" };
                                json!({"kind": kind, "id": target})
                            }
                        }
                        _ => {
                            // A pose write: no topology change.
                            json!({"kind":"set","id":rng.pick(&parts),"fields":{"CFrame":{"$cframe":{"position":[rng.below(9),0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}})
                        }
                    };
                    actions.push(action);
                }
                for action in &mut actions {
                    sequence += 1;
                    action["sequence"] = json!(sequence);
                }
                let applied = ctx
                    .borrow_mut()
                    .apply_delta(&json!({"version":1,"delta":true,"sequence":sequence,"actions":actions}), None);
                if applied.is_err() {
                    continue;
                }
                check(&ctx, &format!("seed {seed} round {round} {}", Json::Array(actions)));
            }
            // Updates, not rebuilds: the graph was built in full at most a few times.
            FULL_GRAPH_BUILDS.with(|count| assert!(count.get() <= 8, "seed {seed}: {} full builds", count.get()));
        }
    }

    #[test]
    fn incremental_graph_matches_full_rebuild_through_script_edits() {
        let ctx = Rc::new(RefCell::new(World::from_snapshot(&json!({
            "version":1,"sequence":7,"services":{"Workspace":"workspace"},"nodes":[
                {"id":"game","class_name":"DataModel","name":"game"},
                {"id":"workspace","class_name":"Workspace","name":"Workspace","parent":"game"}
            ]
        }), None).unwrap()));
        let lua = Lua::new();
        crate::rust_host::install_bindings(&lua, &ctx).unwrap();
        lua.load(r#"
            parts, joints, holders = {}, {}, {workspace}
            for i = 1, 3 do local m = Instance.new('Model', workspace); table.insert(holders, m) end
            for i = 1, 10 do local p = Instance.new('Part', holders[(i % #holders) + 1]); p.Anchored = i % 4 == 0; table.insert(parts, p); table.insert(holders, p) end
        "#).exec().unwrap();
        let mut rng = Rng(0xD1B5_4A32_D192_ED03);
        for round in 0..400 {
            let a = rng.below(10) + 1;
            let b = rng.below(10) + 1;
            let h = rng.below(14) + 1;
            let source = match rng.below(9) {
                0 => format!("local w = Instance.new(({{'Weld','Motor6D','WeldConstraint','NoCollisionConstraint'}})[{}]); w.Part0 = parts[{a}]; w.Part1 = parts[{b}]; w.Parent = holders[{h}] or workspace; table.insert(joints, w)", rng.below(4) + 1),
                1 => format!("local j = joints[{}]; if j then j.Part1 = parts[{b}] end", rng.below(40) + 1),
                2 => format!("local j = joints[{}]; if j then j.Enabled = not j.Enabled end", rng.below(40) + 1),
                3 => format!("parts[{a}].Anchored = not parts[{a}].Anchored"),
                4 => format!("if parts[{a}] ~= holders[{h}] and not (holders[{h}] and holders[{h}]:IsDescendantOf(parts[{a}])) then parts[{a}].Parent = holders[{h}] end"),
                5 => format!("parts[{a}].Parent = nil"),
                6 => format!("local j = joints[{}]; if j then j:Destroy() end", rng.below(40) + 1),
                7 => format!("local j = joints[{}]; if j then j.Parent = holders[{h}] or workspace end", rng.below(40) + 1),
                _ => format!("parts[{a}].Position = Vector3.new({b}, 0, 0)"),
            };
            if let Err(error) = lua.load(&source).exec() {
                // Setting a property of a destroyed instance and the like: fine to skip.
                let _ = error;
            }
            check(&ctx, &format!("round {round}: {source}"));
        }
    }
}
