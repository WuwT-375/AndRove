//! Received topology freshness for assembly reports. Part data stays in the world.
use super::{
    joint_graph::{self, Graph, Scope},
    world::{self, World},
};
use serde_json::Value as Json;
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    rc::Rc,
    sync::Arc,
};
// Capture rebuilds the rigid joint graph twice per received topology change.
// Its only reader asks whether a received assembly mass report is still
// current, and "unknown" (overflow) just makes it compute locally. On welded
// maps (Natural Disaster Survival: thousands of welds, parts streaming in
// constantly) tracking cost over half the client's CPU, so larger worlds
// record overflow instead.
const MAX_EDGES: usize = 256;
const MAX_PARTS: usize = 8192;
const ID_BYTES: usize = 512 * 1024;
#[derive(Default, Clone)]
struct History {
    parts: BTreeMap<Arc<str>, u64>,
    removed: HashSet<Arc<str>>,
    bytes: usize,
    overflow: u64,
}
#[derive(Default, Clone)]
pub(crate) struct AssemblyHistory(Rc<History>, Rc<std::cell::Cell<CaptureBudget>>);
/// Capture time spent in the current one-second window. A map streaming in
/// arrives as hundreds of small deltas a second, each paying for two
/// captures: when an MM2 round loaded or unloaded its map, that was half of
/// the VM thread for seconds, and remote replies queued behind it. Past the
/// budget a delta records overflow instead (the reader computes locally).
#[derive(Default, Clone, Copy)]
struct CaptureBudget {
    window: Option<std::time::Instant>,
    spent: std::time::Duration,
}
const CAPTURE_WINDOW: std::time::Duration = std::time::Duration::from_secs(1);
const CAPTURE_BUDGET: std::time::Duration = std::time::Duration::from_millis(50);
#[derive(Default)]
struct Cause {
    all: u64,
    fields: HashMap<String, u64>,
}
pub(crate) fn history_joint(class: &str) -> bool {
    joint_graph::rigid_class(class)
}
const JOINT_FIELDS: &[&str] = &["Part0", "Part1", "Part0Internal", "Part1Internal",
    "Attachment0", "Attachment1", "IsKinematic", "Enabled"];
fn is_assembly_create_class(class: &str) -> bool {
    history_joint(class)
        || matches!(
            class,
            "BasePart" | "WorldRoot" | "Workspace" | "WorldModel" | "JointsService"
        )
        || world::class_chain(class)
            .iter()
            .any(|p| matches!(p.as_str(), "BasePart" | "WorldRoot"))
}
fn is_assembly_remove_class(class: &str) -> bool {
    is_assembly_create_class(class)
        || class == "Attachment"
        || world::class_chain(class).iter().any(|p| p == "Attachment")
}
fn remove_id_relevant(w: &World, id: &str) -> bool {
    let Some(class) = w.nodes.class_name(id) else {
        return true;
    };
    if is_assembly_remove_class(class) || w.assembly_history.tracks_id(id) {
        return true;
    }
    !w.children_of(id).is_empty()
}
pub(crate) struct Causes(HashMap<String, Cause>);
// An attachment may finish an already received constraint even though it
// has no orphan children. Collect missing endpoints once per create batch,
// not once per streamed attachment. No graph rebuild for unrelated sockets.
fn missing_sockets(w: &World) -> Option<HashSet<String>> {
    let mut missing = HashSet::new();
    const SOCKET_CLASSES: &[&str] = &["RigidConstraint", "AnimationConstraint"];
    // Match the capture budget rather than allocating an unbounded second
    // index on maps with thousands of animated joints.
    if w.nodes.static_class_count(SOCKET_CLASSES) > MAX_EDGES {
        return None;
    }
    let mut bytes = 0;
    for id in w.nodes.live_class_subset(SOCKET_CLASSES, MAX_EDGES, |_| false).0 {
        for key in ["Attachment0", "Attachment1"] {
            if let Ok(value) = joint_graph::property_in_world(w, id, key) {
                if let Some(target) = value["$ref"].as_str().filter(|s| !w.nodes.is_live(s)) {
                    bytes += target.len();
                    if bytes > ID_BYTES { return None; }
                    missing.insert(target.to_owned());
                }
            }
        }
    }
    Some(missing)
}

impl Causes {
    pub(crate) fn received(w: &World, delta: &Json) -> Option<Self> {
        let rows = delta["actions"].as_array()?;
        if rows.len() > 10_000 {
            return None;
        }
        let mut orphan_parents: Option<HashSet<String>> = None;
        let mut sockets = None;
        let mut relevant = |row: &Json| {
            if row["sequence"].as_u64().unwrap_or(0) <= w.sequence {
                return false;
            }
            match row["kind"].as_str() {
                Some("create") => {
                    let Some(record) = row.get("node").and_then(Json::as_object) else {
                        return true;
                    };
                    let (Some(id), Some(class)) = (
                        record.get("id").and_then(Json::as_str),
                        record.get("class_name").and_then(Json::as_str),
                    ) else {
                        return true;
                    };
                    if id.is_empty() || class.is_empty() {
                        return true;
                    }
                    if is_assembly_create_class(class) || w.assembly_history.tracks_id(id) {
                        return true;
                    }
                    if world::class_is_a_pub(class, "Attachment")
                        && sockets.get_or_insert_with(|| missing_sockets(w)).as_ref()
                            .is_none_or(|missing| missing.contains(id))
                    {
                        return true;
                    }
                    if let Some(existing_class) = w.nodes.class_name(id) {
                        return is_assembly_remove_class(existing_class)
                            || !w.children_of(id).is_empty();
                    }
                    let unresolved = orphan_parents.get_or_insert_with(|| {
                        w.nodes
                            .orphan_parents()
                    });
                    return unresolved.contains(id);
                }
                Some("remove" | "destroy") => {
                    let has_id = row.get("id").and_then(Json::as_str).is_some();
                    let has_ids = row.get("ids").and_then(Json::as_array).is_some();
                    if !has_id && !has_ids {
                        return true;
                    }
                    if let Some(raw_id) = row.get("id").filter(|v| !v.is_null()) {
                        let Some(id) = raw_id.as_str().filter(|s| !s.is_empty()) else {
                            return true;
                        };
                        if remove_id_relevant(w, id) {
                            return true;
                        }
                    }
                    if let Some(raw_ids) = row.get("ids").filter(|v| !v.is_null()) {
                        let Some(ids) = raw_ids.as_array() else {
                            return true;
                        };
                        if ids.iter().any(|v| v.as_str().is_none_or(str::is_empty)) {
                            return true;
                        }
                        if ids
                            .iter()
                            .filter_map(Json::as_str)
                            .any(|id| remove_id_relevant(w, id))
                        {
                            return true;
                        }
                    }
                    return false;
                }
                _ => {}
            }
            let Some(id) = row["id"].as_str() else {
                return false;
            };
            if !super::property_events::relevant(row) {
                return false;
            }
            row["fields"]
                .as_object()
                .into_iter()
                .flat_map(|f| f.keys().map(String::as_str))
                .chain(
                    row.get("property")
                        .or_else(|| row.get("key"))
                        .and_then(Json::as_str),
                )
                .any(|key| {
                    matches!(key, "Parent" | "Anchored")
                        || (JOINT_FIELDS.contains(&key)
                            && w.nodes.class_name(id).is_some_and(history_joint))
                })
        };
        if !rows.iter().any(&mut relevant) {
            return None;
        }
        if !super::session::json_fits(delta, 8 * 1024 * 1024) {
            return None;
        }
        let mut causes = HashMap::<String, Cause>::new();
        for row in rows {
            let seq = row["sequence"].as_u64().unwrap_or(0);
            if seq <= w.sequence {
                continue;
            }
            if matches!(row["kind"].as_str(), Some("create" | "remove" | "destroy")) {
                for id in row["id"]
                    .as_str()
                    .into_iter()
                    .chain(row["node"]["id"].as_str())
                    .chain(
                        row["ids"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Json::as_str),
                    )
                {
                    let cause = causes.entry(id.into()).or_default();
                    cause.all = cause.all.max(seq);
                }
            } else if super::property_events::relevant(row) {
                if let Some(id) = row["id"].as_str() {
                    for (key, _) in super::property_events::fields(row) {
                        if matches!(key, "Anchored" | "Parent") || JOINT_FIELDS.contains(&key) {
                            let stamp = causes
                                .entry(id.into())
                                .or_default()
                                .fields
                                .entry(key.into())
                                .or_default();
                            *stamp = (*stamp).max(seq);
                        }
                    }
                }
            }
        }
        Some(Self(causes))
    }
    fn revision(&self, id: &str, keys: &[&str]) -> u64 {
        self.0.get(id).map_or(0, |c| {
            keys.iter()
                .filter_map(|k| c.fields.get(*k))
                .copied()
                .fold(c.all, u64::max)
        })
    }
}
fn shared(w: &World, id: &str) -> Arc<str> {
    w.nodes.shared_id(id).unwrap_or_else(|| Arc::from(id))
}
fn ancestry(w: &World, id: &str, causes: &Causes, keys: &[&str]) -> (u64, bool) {
    let mut sequence = causes.revision(id, keys);
    let mut local = world::local_fields(w, id)
        .is_some_and(|fields| keys.iter().any(|k| fields.contains_key(*k)));
    let mut cursor = Some(std::borrow::Cow::Borrowed(id));
    let mut seen = HashSet::<_, foldhash::fast::RandomState>::default();
    for _ in 0..1024 {
        let Some(id) = cursor else {
            break;
        };
        if !seen.insert(id.clone()) {
            break;
        }
        sequence = sequence.max(causes.revision(&id, &["Parent"]));
        local |= world::local_fields(w, &id).is_some_and(|fields| fields.contains_key("Parent"));
        cursor = w.nodes.live_parent_str(&id);
    }
    (sequence, local)
}
#[derive(PartialEq, Eq)]
struct EdgeState {
    ends: [Option<Arc<str>>; 2],
    original: [Option<Arc<str>>; 2],
    active: bool,
    error: bool,
    local: bool,
    retired: bool,
}
struct Edge {
    state: EdgeState,
    sequence: u64,
}
struct Part {
    signature: [u8; 32],
    sequence: u64,
}
struct View {
    edges: BTreeMap<Arc<str>, Edge>,
    parts: BTreeMap<Arc<str>, Part>,
    groups: Vec<Vec<Arc<str>>>,
    membership: BTreeMap<Arc<str>, usize>,
}
pub(crate) struct Snapshot(Option<View>);
impl Snapshot {
    /// Too large to track: `record` then marks overflow.
    pub(crate) fn overflow() -> Self {
        Snapshot(None)
    }
    pub(crate) fn overflowed(&self) -> bool {
        self.0.is_none()
    }
}
fn digest(ids: &[Arc<str>]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    for id in ids {
        h.update(&(id.len() as u64).to_le_bytes());
        h.update(id.as_bytes());
    }
    *h.finalize().as_bytes()
}
/// `capture`, or overflow once this second's capture budget is spent.
pub(crate) fn capture_within_budget(w: &World, causes: &Causes) -> Snapshot {
    let cell = &w.assembly_history.1;
    let mut budget = cell.get();
    let now = std::time::Instant::now();
    if budget.window.is_none_or(|start| now.duration_since(start) >= CAPTURE_WINDOW) {
        budget = CaptureBudget { window: Some(now), spent: Default::default() };
    }
    if budget.spent >= CAPTURE_BUDGET {
        cell.set(budget);
        return Snapshot::overflow();
    }
    let snapshot = capture(w, causes);
    budget.spent += now.elapsed();
    cell.set(budget);
    snapshot
}
/// `capture`, its time counted against the budget (the after-image of a
/// delta whose before-image was taken).
pub(crate) fn capture_counted(w: &World, causes: &Causes) -> Snapshot {
    let start = std::time::Instant::now();
    let snapshot = capture(w, causes);
    let cell = &w.assembly_history.1;
    let mut budget = cell.get();
    budget.spent += start.elapsed();
    cell.set(budget);
    snapshot
}
pub(crate) fn capture(w: &World, causes: &Causes) -> Snapshot {
    // The joint graph's candidate list holds the rigid joints in world order already.
    let candidates = joint_graph::candidate_ids(w, Scope::Rigid);
    let mut end = 0;
    let ids = candidates
        .iter()
        .enumerate()
        .filter_map(|(slot, id)| {
            if w.nodes.class_name(id).is_some_and(history_joint)
                && (w.nodes.is_live(id) || !w.assembly_history.received_removed(id)) {
                end = slot + 1;
                Some(id.as_ref())
            } else {
                None
            }
        })
        .take(MAX_EDGES + 1)
        .collect::<Vec<_>>();
    if ids.len() > MAX_EDGES {
        return Snapshot(None);
    }
    let mut identity_bytes = 0usize;
    for id in &ids {
        identity_bytes = identity_bytes.saturating_add(id.len());
        let socket = w.nodes.class_name(id).is_some_and(joint_graph::socket_joint);
        for key in if socket { ["Attachment0", "Attachment1"] } else { ["Part0", "Part1"] } {
            if let Ok(v) = joint_graph::property_in_world(w, id, key) {
                identity_bytes =
                    identity_bytes.saturating_add(v["$ref"].as_str().map_or(0, str::len));
            }
        }
        if identity_bytes > ID_BYTES {
            return Snapshot(None);
        }
    }
    let Ok(graph) = Graph::build_prefix(w, Scope::Rigid, &candidates, end) else {
        return Snapshot(None);
    };
    let mut edges = BTreeMap::new();
    struct Neighbors {
        links: Vec<Arc<str>>,
        ancestry: (u64, bool),
    }
    let mut adjacency = BTreeMap::<Arc<str>, Neighbors>::new();
    for id in ids {
        let socket = w.nodes.class_name(id).is_some_and(joint_graph::socket_joint);
        let (mut sequence, mut local) = ancestry(w, id, causes, JOINT_FIELDS);
        let (original, retired) = if socket {
            let data = world::local_data(w, id);
            let original = ["Attachment0", "Attachment1"].map(|key| {
                let stored = w.nodes.projected(id).and_then(|p| p.property(key).ok().flatten())
                    .or_else(|| data?.properties.get(key).cloned());
                // A socket can move to another part while the constraint
                // itself stays unchanged. Include both attachment chains.
                for value in [stored.as_ref(), data.and_then(|d| d.local_overrides.get(key))].into_iter().flatten() {
                    if let Some(target) = value["$ref"].as_str() {
                        let (seq, authored) = ancestry(w, target, causes, &[]);
                        sequence = sequence.max(seq);
                        local |= authored;
                    }
                }
                let target = stored?["$ref"].as_str()?.to_owned();
                joint_graph::attachment_part(w, target, |_| {}).ok().flatten().map(|p| shared(w, &p))
            });
            (original, !w.nodes.is_live(id) && local && !w.assembly_history.received_removed(id))
        } else if let Some(node) = w.nodes.peek(id) {
            let original = std::array::from_fn(|i| {
                let key = if i == 0 { "Part0" } else { "Part1" };
                node.projected
                    .as_ref()
                    .and_then(|p| p.property(key).ok().flatten())
                    .or_else(|| node.properties.get(key).cloned())
                    .and_then(|v| v["$ref"].as_str().map(|id| shared(w, id)))
            });
            let retired = node.destroyed
                && node.local_overrides.contains_key("Parent")
                && !w.assembly_history.received_removed(id);
            (original, retired)
        } else if !w.nodes.is_live(id) {
            let Some(node) = w.nodes.get(id) else {
                continue;
            };
            let original = std::array::from_fn(|i| {
                let key = if i == 0 { "Part0" } else { "Part1" };
                node.projected
                    .as_ref()
                    .and_then(|p| p.property(key).ok().flatten())
                    .or_else(|| node.properties.get(key).cloned())
                    .and_then(|v| v["$ref"].as_str().map(|id| shared(w, id)))
            });
            let retired = node.destroyed
                && node.local_overrides.contains_key("Parent")
                && !w.assembly_history.received_removed(id);
            (original, retired)
        } else {
            let original = std::array::from_fn(|i| {
                let key = if i == 0 { "Part0" } else { "Part1" };
                w.nodes
                    .projected(id)
                    .and_then(|p| p.property(key).ok().flatten())
                    .and_then(|v| v["$ref"].as_str().map(|id| shared(w, id)))
            });
            (original, false)
        };
        let (ends, active, error) = if let Some(e) = graph.edge(id) {
            (
                [
                    e.a.as_deref().map(|id| shared(w, id)),
                    e.b.as_deref().map(|id| shared(w, id)),
                ],
                e.active && e.rigid,
                e.error.is_some(),
            )
        } else if retired {
            (original.clone(), false, false)
        } else {
            continue;
        };
        for part in ends.iter().chain(original.iter()).flatten() {
            let (seq, l) = adjacency.entry(part.clone()).or_insert_with(|| Neighbors {
                links: Vec::new(),
                ancestry: ancestry(w, part, causes, &["Anchored"]),
            }).ancestry;
            sequence = sequence.max(seq);
            local |= l;
        }
        if active {
            if let [Some(a), Some(b)] = &ends {
                adjacency.get_mut(a).unwrap().links.push(b.clone());
                adjacency.get_mut(b).unwrap().links.push(a.clone());
            }
        }
        edges.insert(
            shared(w, id),
            Edge {
                state: EdgeState {
                    ends,
                    original,
                    active,
                    error,
                    local,
                    retired,
                },
                sequence,
            },
        );
    }
    if adjacency.len() > MAX_PARTS || adjacency.keys().map(|id| id.len()).sum::<usize>() > ID_BYTES
    {
        return Snapshot(None);
    }
    let mut parts = BTreeMap::new();
    let mut membership = BTreeMap::new();
    let mut groups = Vec::new();
    for (id, neighbors) in &adjacency {
        let (sequence, local) = neighbors.ancestry;
        let anchored = joint_graph::property_in_world(w, id, "Anchored").ok();
        parts.insert(
            id.clone(),
            Part {
                signature: *blake3::hash(
                    serde_json::json!([anchored, local]).to_string().as_bytes(),
                )
                .as_bytes(),
                sequence,
            },
        );
        if membership.contains_key(id) {
            continue;
        }
        let index = groups.len();
        let mut group = Vec::new();
        let mut queue = VecDeque::from([id.clone()]);
        membership.insert(id.clone(), index);
        while let Some(part) = queue.pop_front() {
            group.push(part.clone());
            for other in &adjacency[&part].links {
                if !membership.contains_key(other) {
                    membership.insert(other.clone(), index);
                    queue.push_back(other.clone());
                }
            }
        }
        group.sort();
        groups.push(group);
    }
    Snapshot(Some(View {
        edges,
        parts,
        groups,
        membership,
    }))
}
impl AssemblyHistory {
    // Once an attachment moves, its current ancestry no longer identifies
    // the released part. Retire only reports up to the last received frame;
    // later server measurements must still be accepted.
    pub(crate) fn release_socket_parts(&mut self, parts: Vec<Arc<str>>, sequence: u64) {
        if parts.is_empty() { return; }
        let stamp = sequence.saturating_add(1);
        let h = Rc::make_mut(&mut self.0);
        for part in parts {
            if !h.parts.contains_key(&part) {
                if h.parts.len() + h.removed.len() >= MAX_PARTS || h.bytes + part.len() > ID_BYTES {
                    h.overflow = h.overflow.max(stamp);
                    break;
                }
                h.bytes += part.len();
            }
            let revision = h.parts.entry(part).or_default();
            *revision = (*revision).max(stamp);
        }
    }

    fn tracks_id(&self, id: &str) -> bool {
        self.0.parts.contains_key(id) || self.0.removed.contains(id)
    }
    pub(crate) fn forget_removed(&mut self, id: &str) {
        if !self.0.removed.contains(id) {
            return;
        }
        let h = Rc::make_mut(&mut self.0);
        h.removed.remove(id);
        h.bytes -= id.len();
    }
    pub(crate) fn received_removed(&self, id: &str) -> bool {
        self.0.removed.contains(id)
    }
    pub(crate) fn confirm_removed(&mut self, id: Arc<str>, sequence: u64) {
        if self.0.removed.contains(&id) {
            return;
        }
        let h = Rc::make_mut(&mut self.0);
        if h.parts.len() + h.removed.len() >= MAX_PARTS || h.bytes + id.len() > ID_BYTES {
            h.overflow = h.overflow.max(sequence);
            return;
        }
        h.bytes += id.len();
        h.removed.insert(id);
    }
    pub(crate) fn current(&self, id: &str, sequence: u64) -> bool {
        self.0.overflow <= sequence && self.0.parts.get(id).is_none_or(|s| *s <= sequence)
    }
    pub(crate) fn record(&mut self, before: Snapshot, after: Snapshot, sequence: u64) {
        let (Some(before), Some(after)) = (before.0, after.0) else {
            Rc::make_mut(&mut self.0).overflow = sequence.max(self.0.overflow);
            return;
        };
        // Union old/new components once. This reaches both sides of a split and
        // every component involved in a merge without rescanning per member.
        let ids = before
            .parts
            .keys()
            .chain(after.parts.keys())
            .cloned()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        if ids.len() > MAX_PARTS {
            Rc::make_mut(&mut self.0).overflow = sequence.max(self.0.overflow);
            return;
        }
        let indexes = ids
            .iter()
            .enumerate()
            .map(|(i, id)| (id.clone(), i))
            .collect::<BTreeMap<_, _>>();
        let mut parent = (0..ids.len()).collect::<Vec<_>>();
        fn root(parent: &mut [usize], mut i: usize) -> usize {
            while parent[i] != i {
                parent[i] = parent[parent[i]];
                i = parent[i];
            }
            i
        }
        for group in before.groups.iter().chain(after.groups.iter()) {
            if let Some(first) = group.first() {
                for id in group.iter().skip(1) {
                    let a = root(&mut parent, indexes[first]);
                    let b = root(&mut parent, indexes[id]);
                    parent[b] = a;
                }
            }
        }
        let mut stamps = vec![0; ids.len()];
        let mut forced = vec![false; ids.len()];
        for id in before.edges.keys().chain(
            after
                .edges
                .keys()
                .filter(|id| !before.edges.contains_key(*id)),
        ) {
            let old = before.edges.get(id);
            let new = after.edges.get(id);
            let retirement = old.is_some_and(|e| e.state.retired && e.sequence > 0);
            if old.map(|e| &e.state) == new.map(|e| &e.state) && !retirement {
                continue;
            }
            let seq = old
                .map_or(0, |e| e.sequence)
                .max(new.map_or(0, |e| e.sequence));
            let confirm_local = retirement
                || (old.is_some_and(|e| e.state.local) && new.is_none_or(|e| !e.state.local));
            for end in old
                .into_iter()
                .chain(new)
                .flat_map(|e| e.state.ends.iter().chain(e.state.original.iter()))
                .flatten()
            {
                let r = root(&mut parent, indexes[end]);
                stamps[r] = stamps[r].max(seq);
                forced[r] |= confirm_local;
            }
        }
        for (id, index) in &indexes {
            let old = before.parts.get(id);
            let new = after.parts.get(id);
            if old.map(|p| p.signature) != new.map(|p| p.signature) {
                let r = root(&mut parent, *index);
                stamps[r] = stamps[r].max(
                    old.map_or(0, |p| p.sequence)
                        .max(new.map_or(0, |p| p.sequence)),
                );
            }
        }
        if stamps.iter().all(|stamp| *stamp == 0) {
            return;
        }
        let old_digests = before.groups.iter().map(|g| digest(g)).collect::<Vec<_>>();
        let new_digests = after.groups.iter().map(|g| digest(g)).collect::<Vec<_>>();
        for (id, index) in indexes {
            let r = root(&mut parent, index);
            if stamps[r] == 0 {
                continue;
            }
            let singleton = || digest(std::slice::from_ref(&id));
            let old = before
                .membership
                .get(&id)
                .map_or_else(singleton, |i| old_digests[*i]);
            let new = after
                .membership
                .get(&id)
                .map_or_else(singleton, |i| new_digests[*i]);
            if old == new && !forced[r] {
                continue;
            }
            let h = Rc::make_mut(&mut self.0);
            if !h.parts.contains_key(&id) {
                if h.parts.len() + h.removed.len() >= MAX_PARTS || h.bytes + id.len() > ID_BYTES {
                    h.overflow = h.overflow.max(stamps[r]);
                    continue;
                }
                h.bytes += id.len();
            }
            let stamp = h.parts.entry(id).or_default();
            *stamp = (*stamp).max(stamps[r]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn snapshot() -> Json {
        json!({"version":1,"sequence":0,"nodes":[
            {"id":"game","class_name":"DataModel"},
            {"id":"ws","class_name":"Workspace","parent":"game"},
            {"id":"p","class_name":"Part","parent":"ws","properties":{"Anchored":false}},
            {"id":"q","class_name":"Part","parent":"ws","properties":{"Anchored":false}},
            {"id":"j","class_name":"WeldConstraint","parent":"ws","properties":{"Part0":{"$ref":"p"},"Part1":{"$ref":"q"},"Enabled":true}}
        ]})
    }
    #[test]
    fn only_referenced_socket_creates_require_history_capture() {
        let mut data = snapshot();
        data["nodes"].as_array_mut().unwrap().push(json!({
            "id":"rig","class_name":"AnimationConstraint","parent":"ws",
            "properties":{"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},
                "Enabled":true,"IsKinematic":true}
        }));
        let world = World::from_snapshot(&data, None).unwrap();
        let delta = |id: &str| json!({"actions":[
            {"kind":"create","sequence":1,"node":{"id":"unrelated","class_name":"Attachment","parent":"p"}},
            {"kind":"create","sequence":2,"node":{"id":id,"class_name":"Bone","parent":"q"}}
        ]});
        assert!(Causes::received(&world, &delta("unused")).is_none());
        assert!(Causes::received(&world, &delta("b")).is_some());
    }

    #[test]
    fn animated_rigs_and_welds_share_one_history_component() {
        let mut data = snapshot();
        let nodes = data["nodes"].as_array_mut().unwrap();
        let weld = nodes.pop().unwrap();
        nodes.extend([
            json!({"id":"a","class_name":"Attachment","parent":"p"}),
            json!({"id":"b","class_name":"Attachment","parent":"q"}),
            json!({"id":"animation","class_name":"AnimationConstraint","parent":"ws","properties":{
                "IsKinematic":true,"Enabled":true,"Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"}
            }}),
        ]);
        let causes = Causes(HashMap::new());
        let read = |data: &Json| {
            let w = World::from_snapshot(data, None).unwrap();
            capture(&w, &causes).0.unwrap()
        };
        let animated = read(&data);
        assert!(animated.edges["animation"].state.active);
        assert_eq!(animated.groups.len(), 1);
        data["nodes"].as_array_mut().unwrap().push(weld);
        let late = read(&data);
        assert_eq!(late.edges.len(), 2);
        assert!(!late.edges["j"].state.active);
        assert_eq!(late.groups.len(), 1);
        data["nodes"].as_array_mut().unwrap().swap(6, 7);
        let early = read(&data);
        assert!(early.edges["j"].state.active);
        assert_eq!(early.groups.len(), 1);
    }
    #[test]
    fn captures_past_the_per_second_budget_record_overflow() {
        let world = World::from_snapshot(&snapshot(), None).unwrap();
        let delta = json!({"version":1,"delta":true,"sequence":1,"actions":[{"kind":"set","id":"j","sequence":1,"fields":{"Enabled":false}}]});
        let causes = Causes::received(&world, &delta).unwrap();
        assert!(!capture_within_budget(&world, &causes).overflowed());
        let now = std::time::Instant::now();
        world.assembly_history.1.set(CaptureBudget { window: Some(now), spent: CAPTURE_BUDGET });
        assert!(capture_within_budget(&world, &causes).overflowed());
        // The next window starts with the whole budget again.
        if let Some(earlier) = now.checked_sub(CAPTURE_WINDOW) {
            world.assembly_history.1.set(CaptureBudget { window: Some(earlier), spent: CAPTURE_BUDGET });
            assert!(!capture_within_budget(&world, &causes).overflowed());
        }
    }
    #[test]
    fn topology_stamps_share_until_written_and_allow_newer_reports() {
        let mut world = World::from_snapshot(&snapshot(), None).unwrap();
        let old = world.fork_for_actor("a");
        assert!(Rc::ptr_eq(
            &old.assembly_history.0,
            &world.assembly_history.0
        ));
        world.apply_delta(&json!({"version":1,"delta":true,"sequence":1,"actions":[{"kind":"set","id":"j","sequence":1,"fields":{"Enabled":false}}]}),None).unwrap();
        assert!(!world.assembly_history.current("p", 0));
        assert!(!world.assembly_history.current("q", 0));
        assert!(world.assembly_history.current("p", 1));
        assert!(old.assembly_history.current("p", 0));
        assert!(!Rc::ptr_eq(
            &old.assembly_history.0,
            &world.assembly_history.0
        ));
        let mut actor = old;
        actor.sync_actor_fork(&world);
        assert!(Rc::ptr_eq(
            &actor.assembly_history.0,
            &world.assembly_history.0
        ));
    }
    #[test]
    fn history_entry_and_identity_bounds_are_conservative() {
        let mut history = AssemblyHistory::default();
        for i in 0..MAX_PARTS + 10 {
            history.confirm_removed(Arc::from(format!("joint{i}")), i as u64 + 1);
        }
        assert_eq!(history.0.removed.len(), MAX_PARTS);
        assert!(history.0.bytes <= ID_BYTES);
        assert!(!history.current("p", 0));
        assert!(history.current("p", (MAX_PARTS + 10) as u64));
        let mut history = AssemblyHistory::default();
        history.confirm_removed(Arc::from("x".repeat(ID_BYTES + 1)), 3);
        assert!(history.0.removed.is_empty());
        assert!(!history.current("p", 2));
        assert!(history.current("p", 3));
        let mut data = snapshot();
        for i in 0..MAX_EDGES {
            data["nodes"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":format!("extra{i}"),"class_name":"WeldConstraint"}));
        }
        let world = World::from_snapshot(&data, None).unwrap();
        assert!(capture(&world, &Causes(HashMap::new())).0.is_none());
    }
    #[test]
    fn captures_keep_unrelated_shared_part_properties_packed() {
        use crate::{
            engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView,
        };
        use rove_client_core::{schema::Schema, world::WorldStore};
        let mut data = snapshot();
        for i in 0..1000 {
            data["nodes"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":format!("untouched{i}"),"class_name":"Part","parent":"ws"}));
        }
        let store = WorldStore::from_snapshot(&data).unwrap();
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
        let world =
            World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[]}), Some(&view))
                .unwrap();
        let state = capture(&world, &Causes(HashMap::new())).0.unwrap();
        assert_eq!(state.groups.len(), 1);
        assert_eq!(state.parts.len(), 2);
        for i in 0..1000 {
            assert!(world.nodes.peek(&format!("untouched{i}")).is_none());
        }
    }
    #[test]
    fn borrowed_graph_keeps_attachment_constraints_and_mode_errors() {
        let mut data = snapshot();
        data["nodes"].as_array_mut().unwrap().extend([
            json!({"id":"attachment","class_name":"Attachment","parent":"p"}),
            json!({"id":"force","class_name":"VectorForce","parent":"ws","properties":{"Attachment0":{"$ref":"attachment"},"Enabled":true,"RelativeTo":{"$enum":{"type":"ActuatorRelativeTo","value":2}}}})
        ]);
        let mut world = World::from_snapshot(&data, None).unwrap();
        let graph = Graph::build_in_world(&world, Scope::All).unwrap();
        assert!(graph.active("force").unwrap());
        assert!(graph.active("j").unwrap());
        assert_eq!(graph.connected("p", true).unwrap(), vec!["q"]);
        world.nodes.get_mut("force").unwrap().properties.insert(
            "RelativeTo".into(),
            json!({"$enum":{"type":"ActuatorRelativeTo","value":99}}),
        );
        assert!(Graph::build_in_world(&world, Scope::All)
            .unwrap()
            .active("force")
            .is_err());
    }
    #[test]
    fn frame_and_decal_deltas_over_projected_world_keep_stubs_unmaterialized_and_preserve_invariants()
    {
        use crate::{
            engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView,
        };
        use rove_client_core::{schema::Schema, world::WorldStore};

        let mut data = json!({
            "version": 1,
            "sequence": 0,
            "services": { "Workspace": "ws" },
            "nodes": [
                { "id": "game", "class_name": "DataModel", "name": "game" },
                { "id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game" },
                { "id": "gui", "class_name": "ScreenGui", "name": "Hud", "parent": "game" },
                { "id": "model", "class_name": "Model", "name": "Vehicle", "parent": "ws" },
                { "id": "p", "class_name": "Part", "name": "p", "parent": "model", "properties": { "Anchored": false } },
                { "id": "q", "class_name": "Part", "name": "q", "parent": "model", "properties": { "Anchored": false } },
                { "id": "j", "class_name": "WeldConstraint", "name": "j", "parent": "model",
                  "properties": { "Part0": { "$ref": "p" }, "Part1": { "$ref": "q" }, "Enabled": true } }
            ]
        });
        for i in 0..64 {
            data["nodes"]
                .as_array_mut()
                .unwrap()
                .push(json!({ "id": format!("part{i}"), "class_name": "Part", "parent": "model", "properties": { "Anchored": true } }));
        }
        let mut store = WorldStore::from_snapshot(&data).unwrap();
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
        let view0 = SharedWorldView::projected(store.view(), projection.clone());
        let mut world = World::from_snapshot(
            &json!({ "version": 1, "sequence": 0, "services": { "Workspace": "ws" }, "nodes": [] }),
            Some(&view0),
        )
        .unwrap();
        let baseline = world.nodes.materialized_count();
        assert!(baseline <= 1);

        // Creating Frame and Decal over projected world must skip assembly captures and leave stubs unmaterialized.
        let create_store_delta = json!({
            "version": 1,
            "delta": true,
            "sequence": 2,
            "actions": [
                {
                    "kind": "create",
                    "sequence": 1,
                    "node": { "id": "frame1", "class_name": "Frame", "name": "Frame", "parent": "gui", "properties": { "Visible": true } }
                },
                {
                    "kind": "create",
                    "sequence": 2,
                    "node": { "id": "decal1", "class_name": "Decal", "name": "Decal", "parent": "p", "properties": { "Transparency": 0.2 } }
                }
            ]
        });
        let create_worker_delta = json!({
            "version": 1,
            "delta": true,
            "sequence": 2,
            "actions": [
                {
                    "kind": "create",
                    "sequence": 1,
                    "node": { "id": "frame1", "class_name": "Frame", "name": "Frame", "parent": "gui", "properties": {} }
                },
                {
                    "kind": "create",
                    "sequence": 2,
                    "node": { "id": "decal1", "class_name": "Decal", "name": "Decal", "parent": "p", "properties": {} }
                }
            ]
        });
        assert!(Causes::received(&world, &create_worker_delta).is_none());
        store.apply_delta(&create_store_delta).unwrap();
        let view1 = SharedWorldView::projected(store.view(), projection.clone());
        world.apply_delta(&create_worker_delta, Some(&view1)).unwrap();
        assert_eq!(world.nodes.materialized_count(), baseline);
        for id in ["ws", "model", "p", "q", "j", "frame1", "decal1"] {
            assert!(world.nodes.peek(id).is_none(), "{id} must stay a stub");
        }
        assert!(world.assembly_history.current("p", 0));
        assert!(world.assembly_history.current("q", 0));

        // Destroying leaf Frame and Decal must also skip assembly captures and keep Part/Workspace/Model stubs unmaterialized.
        let destroy_store_delta = json!({
            "version": 1,
            "delta": true,
            "sequence": 4,
            "actions": [
                { "kind": "remove", "sequence": 3, "id": "frame1" },
                { "kind": "remove", "sequence": 4, "id": "decal1" }
            ]
        });
        let destroy_worker_delta = json!({
            "version": 1,
            "delta": true,
            "sequence": 4,
            "actions": [
                { "kind": "destroy", "sequence": 3, "id": "frame1" },
                { "kind": "remove", "sequence": 4, "ids": ["decal1"] }
            ]
        });
        assert!(Causes::received(&world, &destroy_worker_delta).is_none());
        store.apply_delta(&destroy_store_delta).unwrap();
        let view2 = SharedWorldView::projected(store.view(), projection.clone());
        world.apply_delta(&destroy_worker_delta, Some(&view2)).unwrap();
        assert_eq!(world.nodes.materialized_count(), baseline);
        for id in ["ws", "model", "p", "q", "j"] {
            assert!(world.nodes.peek(id).is_none(), "{id} must stay a stub");
        }
        for i in 0..64 {
            assert!(world.nodes.peek(&format!("part{i}")).is_none());
        }
        assert!(world.assembly_history.current("p", 0));

        // Real rigid joint removal still updates assembly_history and keeps Part/Workspace/Model stubs unmaterialized.
        let remove_joint = json!({
            "version": 1,
            "delta": true,
            "sequence": 5,
            "actions": [{ "kind": "remove", "sequence": 5, "id": "j" }]
        });
        assert!(Causes::received(&world, &remove_joint).is_some());
        store.apply_delta(&remove_joint).unwrap();
        let view3 = SharedWorldView::projected(store.view(), projection);
        world.apply_delta(&remove_joint, Some(&view3)).unwrap();
        assert!(!world.assembly_history.current("p", 4));
        assert!(!world.assembly_history.current("q", 4));
        assert!(world.assembly_history.current("p", 5));
        assert!(world.assembly_history.current("q", 5));
        for id in ["ws", "model", "p", "q"] {
            assert!(world.nodes.peek(id).is_none(), "{id} must stay a stub");
        }
    }
}
