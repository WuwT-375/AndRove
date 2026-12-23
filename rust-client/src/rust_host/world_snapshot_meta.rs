//! Snapshot metadata (everything in a world snapshot except its nodes and script
//! sources), with the large catalogs shared between a world and its copies.
//!
//! A live snapshot carries per-class catalogs (event signatures, class parents:
//! about 200 KB of JSON, around a megabyte once parsed) that never change after the
//! join. Every Actor fork used to hold its own deep copy, and each refresh compared
//! them with root's again. Values with more than 16 entries now live in one
//! reference-counted map: copies share it, a refresh only compares pointers, and a
//! write to one of them copies the map once for the writer.

use serde_json::{Map as JsonMap, Value as Json};
use std::rc::Rc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

// Shared by value with Actor snapshots. Anchor corrections at receipt,
// never at the first script read (which may come much later).
#[derive(Clone, Copy)]
struct ServerClock {
    at: Instant,
    epoch: f64,
    correction: f64,
}

impl Default for ServerClock {
    fn default() -> Self {
        Self {
            at: Instant::now(),
            epoch: SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64(),
            correction: 0.,
        }
    }
}

impl ServerClock {
    fn read(self, now: Instant) -> f64 {
        let elapsed = now.saturating_duration_since(self.at).as_secs_f64();
        let limit = elapsed * 0.006;
        self.epoch + (elapsed + self.correction.clamp(-limit, limit))
    }

    fn update(&mut self, value: &Json, now: Instant, initial: bool) {
        let sample = value.as_f64().filter(|s| (0.0..253402300800.).contains(s));
        if sample.is_none() && !value.is_null() { return; }
        let current = self.read(now);
        self.at = now;
        self.epoch = if initial { sample.unwrap_or(current) } else { current };
        self.correction = sample.map_or(0., |s| s - self.epoch);
    }
}

static NULL: Json = Json::Null;

/// Source of `SnapshotMeta::generation`: every change takes a fresh number, so
/// two copies share one only while neither changed since one was made from the other.
static NEXT_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_generation() -> u64 {
    NEXT_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[derive(Clone, Copy)]
pub(crate) enum AssetKind {
    Document,
    Image,
    Mesh,
    Video,
    AnimatedImage,
    Any,
    Independent,
}

#[derive(Clone, Default)]
pub struct SnapshotMeta {
    server_clock: ServerClock,
    small: JsonMap<String, Json>,
    large: Rc<JsonMap<String, Json>>,
    /// `class_event_signatures`, kept compact (see `EventSignatures`); while set,
    /// the key is in neither map.
    signatures: Option<Rc<EventSignatures>>,
    /// Changes with every write (see `NEXT_GENERATION`); 0 only when empty and new.
    generation: u64,
    // Host media caches must ignore ordinary delta/sequence updates.
    speech_revision: u64,
    asset_revisions: [u64; 5],
    // Only unchanged rows need an exception to the latest catalog revision.
    media_versions: [Option<Rc<std::collections::HashMap<String, u64>>>; 3],
    // Unlike the media revision, this includes non-media topic patches.
    pub(crate) lookup_revision: u64,
    pub(crate) workspace_revision: u64,
    pub(crate) profile_index: Rc<crate::rust_host::client_data::ProfileIndex>,
}

const SIGNATURES_KEY: &str = "class_event_signatures";
// A single media or catalog topic may contain many megabytes even when
// the top-level object has just one key. Keep it shared with Actor forks.
const CLIENT_API: &str = "client_api";

/// The received schema's argument types of every class's events
/// (`{class: {event: [type, ...]}}`). As parsed JSON it took ~2 MB in every
/// live client: each of ~350 classes lists its inherited events again (~17k
/// entries), each a key string, a map slot and an array of 32-byte numbers.
/// Here each entry is two indexes into tables of the distinct event names and
/// signatures (~0.2 MB). Only a value of exactly that shape (type ids are
/// integers 0..=255) is kept this way, and `json` gives it back exactly; it is
/// built only for code that reads the key as JSON (diagnostics, tests).
pub(super) struct EventSignatures {
    key: String,
    /// Class names in key order, each with the start of its entries in `events`.
    classes: Box<[(Box<str>, u32)]>,
    /// (index in `names`, index in `types`), by event name within a class.
    events: Box<[(u32, u32)]>,
    names: Box<[Box<str>]>,
    types: Box<[Box<[u8]>]>,
    json: std::cell::OnceCell<Json>,
}

impl EventSignatures {
    fn from_json(value: &Json) -> Option<Self> {
        use std::collections::HashMap;
        let classes_in = value.as_object()?;
        let mut names: Vec<Box<str>> = Vec::new();
        let mut name_index: HashMap<&str, u32> = HashMap::new();
        let mut types: Vec<Box<[u8]>> = Vec::new();
        let mut type_index: HashMap<Vec<u8>, u32> = HashMap::new();
        let mut classes = Vec::with_capacity(classes_in.len());
        let mut events = Vec::new();
        for (class, class_events) in classes_in {
            classes.push((Box::<str>::from(class.as_str()), u32::try_from(events.len()).ok()?));
            let start = events.len();
            for (event, signature) in class_events.as_object()? {
                let ids = signature
                    .as_array()?
                    .iter()
                    .map(|id| id.is_u64().then(|| id.as_u64()).flatten().and_then(|n| u8::try_from(n).ok()))
                    .collect::<Option<Vec<u8>>>()?;
                let name = *name_index.entry(event.as_str()).or_insert_with(|| {
                    names.push(event.as_str().into());
                    (names.len() - 1) as u32
                });
                let next = types.len() as u32;
                let signature = *type_index.entry(ids).or_insert_with_key(|ids| {
                    types.push(ids.as_slice().into());
                    next
                });
                events.push((name, signature));
            }
            events[start..].sort_by(|a, b| names[a.0 as usize].cmp(&names[b.0 as usize]));
        }
        // Lookups binary-search the classes in the map's (sorted) key order.
        if !classes.windows(2).all(|w| w[0].0 < w[1].0) {
            return None;
        }
        let classes: Box<[(Box<str>, u32)]> = classes.into();
        Some(Self {
            key: SIGNATURES_KEY.to_owned(),
            classes,
            events: events.into(),
            names: names.into(),
            types: types.into(),
            json: std::cell::OnceCell::new(),
        })
    }

    fn class_events(&self, index: usize) -> &[(u32, u32)] {
        let start = self.classes[index].1 as usize;
        let end = self.classes.get(index + 1).map_or(self.events.len(), |next| next.1 as usize);
        &self.events[start..end]
    }

    fn lookup(&self, class: &str, event: &str) -> Option<&[u8]> {
        let index = self.classes.binary_search_by(|(name, _)| name.as_ref().cmp(class)).ok()?;
        let entries = self.class_events(index);
        let found = entries
            .binary_search_by(|(name, _)| self.names[*name as usize].as_ref().cmp(event))
            .ok()?;
        Some(&self.types[entries[found].1 as usize])
    }

    fn to_json(&self) -> Json {
        Json::Object(
            (0..self.classes.len())
                .map(|index| {
                    let events = self
                        .class_events(index)
                        .iter()
                        .map(|(name, signature)| {
                            (
                                self.names[*name as usize].to_string(),
                                Json::Array(self.types[*signature as usize].iter().map(|id| Json::from(*id)).collect()),
                            )
                        })
                        .collect();
                    (self.classes[index].0.to_string(), Json::Object(events))
                })
                .collect(),
        )
    }

    fn json(&self) -> &Json {
        self.json.get_or_init(|| self.to_json())
    }
}

/// Values worth sharing between copies instead of cloning.
pub(super) fn large_value(value: &Json) -> bool {
    match value {
        Json::Object(map) => map.len() > 16,
        Json::Array(items) => items.len() > 16,
        _ => false,
    }
}

impl SnapshotMeta {
    pub(crate) fn server_time(&self) -> f64 {
        self.server_clock.read(Instant::now())
    }

    pub(crate) fn invalidate_media(&mut self) {
        self.media_versions = Default::default();
        self.generation = next_generation();
        self.asset_revisions.fill(self.generation);
        self.speech_revision = self.generation;
        self.lookup_revision = self.generation;
        self.workspace_revision = self.generation;
    }

    pub(crate) fn asset_revision(&self, kind: AssetKind) -> u64 {
        match kind {
            AssetKind::Independent => 0,
            AssetKind::Any => *self.asset_revisions.iter().max().unwrap(),
            _ => self.asset_revisions[kind as usize],
        }
    }

    pub(crate) fn animated_image_revision(&self, id: &str) -> u64 {
        self.media_versions[0].as_ref().and_then(|v| v.get(id)).copied()
            .unwrap_or_else(|| self.asset_revision(AssetKind::AnimatedImage))
    }

    pub(crate) fn video_revision(&self, uri: &str) -> u64 {
        self.media_versions[1].as_ref().and_then(|v| v.get(uri)).copied()
            .unwrap_or_else(|| self.asset_revision(AssetKind::Video))
    }

    pub(crate) fn voice_revision(&self, voice: &str) -> u64 {
        self.media_versions[2].as_ref().and_then(|v| v.get(voice)).copied()
            .unwrap_or(self.speech_revision)
    }

    pub(crate) fn patch_client_data(&mut self, patch: JsonMap<String, Json>) {
        let mut media_versions = self.media_versions.clone();
        for (i, topic) in ["animatedImages", "video", "speech"].into_iter().enumerate() {
            let Some(rows) = patch.get(topic) else { continue };
            let mut retained = std::collections::HashMap::new();
            if let (Some(new), Some(old)) = (rows.as_object(), self[CLIENT_API][topic].as_object()) {
                for (id, row) in new {
                    if row.is_object() && old.get(id) == Some(row) {
                        let revision = match i {
                            0 => self.animated_image_revision(id),
                            1 => self.video_revision(id),
                            _ => self.voice_revision(id),
                        };
                        retained.insert(id.clone(), revision);
                    }
                }
            }
            media_versions[i] = (!retained.is_empty()).then(|| Rc::new(retained));
        }
        let versions = ["latestVersionUri", "assetVersions", "assetVersionHistory"]
            .iter().any(|key| patch.contains_key(*key));
        let changes = [
            patch.contains_key("textDocuments"),
            versions || patch.contains_key("imageAssets") || patch.contains_key("imageVersions"),
            versions || patch.contains_key("meshParts") || patch.contains_key("modelVersions"),
            patch.contains_key("video"),
            patch.contains_key("animatedImages"),
        ];
        let old_assets = self.asset_revisions;
        if let Some(sample) = patch.get("serverTime") {
            self.server_clock.update(sample, Instant::now(), false);
        }
        let keep_profiles = (!patch.contains_key("userInfo")).then(|| self.profile_index.clone());
        let speech = patch.contains_key("speech");
        let previous = self.speech_revision;
        let keep_workspace = (!patch.contains_key("workspaceSettings")).then_some(self.workspace_revision);
        let slot = self.get_mut_or_null(CLIENT_API);
        if slot.is_null() {
            *slot = Json::Object(JsonMap::new());
        }
        let topics = slot.as_object_mut().expect("validated client data");
        for (key, value) in patch {
            if value.is_null() {
                topics.remove(&key);
            } else {
                topics.insert(key, value);
            }
        }
        self.media_versions = media_versions;
        if let Some(previous) = keep_workspace {
            self.workspace_revision = previous;
        }
        if !speech {
            self.speech_revision = previous;
        }
        for (i, changed) in changes.into_iter().enumerate() {
            if !changed {
                self.asset_revisions[i] = old_assets[i];
            }
        }
        if let Some(index) = keep_profiles {
            self.profile_index = index;
        }
    }

    pub(crate) fn speech_revision(&self) -> u64 {
        self.speech_revision
    }

    pub fn from_map(map: JsonMap<String, Json>) -> Self {
        let mut meta = Self::default();
        if let Some(sample) = map.get(CLIENT_API).and_then(|api| api.get("serverTime")) {
            meta.server_clock.update(sample, Instant::now(), true);
        }
        for (key, value) in map {
            meta.insert(key, value);
        }
        meta
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        if key == SIGNATURES_KEY {
            if let Some(signatures) = &self.signatures {
                return Some(signatures.json());
            }
        }
        self.small.get(key).or_else(|| self.large.get(key))
    }

    pub fn contains_key(&self, key: &str) -> bool {
        (key == SIGNATURES_KEY && self.signatures.is_some())
            || self.small.contains_key(key)
            || self.large.contains_key(key)
    }

    /// The argument types the received schema gives `class.event` (its entry in
    /// `class_event_signatures` when that is an array), as JSON numbers.
    pub fn event_signature(&self, class: &str, event: &str) -> Option<Vec<Json>> {
        if let Some(signatures) = &self.signatures {
            return signatures.lookup(class, event).map(|ids| ids.iter().map(|id| Json::from(*id)).collect());
        }
        self.get(SIGNATURES_KEY)?.get(class)?.get(event)?.as_array().cloned()
    }

    /// Whether `class.event` has a signature array (see `event_signature`).
    pub fn has_event_signature(&self, class: &str, event: &str) -> bool {
        if let Some(signatures) = &self.signatures {
            return signatures.lookup(class, event).is_some();
        }
        self.get(SIGNATURES_KEY)
            .and_then(|all| all.get(class))
            .and_then(|events| events.get(event))
            .is_some_and(Json::is_array)
    }

    /// Every (class, event) of `class_event_signatures` whose class entry is an object.
    pub fn event_signature_names(&self) -> Vec<(String, String)> {
        if let Some(signatures) = &self.signatures {
            return (0..signatures.classes.len())
                .flat_map(|index| {
                    let class = &signatures.classes[index].0;
                    signatures
                        .class_events(index)
                        .iter()
                        .map(move |(name, _)| (class.to_string(), signatures.names[*name as usize].to_string()))
                })
                .collect();
        }
        let Some(classes) = self.get(SIGNATURES_KEY).and_then(Json::as_object) else {
            return Vec::new();
        };
        classes
            .iter()
            .flat_map(|(class, events)| {
                events.as_object().into_iter().flat_map(|events| events.keys()).map(move |event| (class.clone(), event.clone()))
            })
            .collect()
    }

    /// Mutable access to `key`'s value, like `Json`'s `IndexMut` (a missing key
    /// starts as null). A shared large value is copied for this world first.
    pub fn get_mut_or_null(&mut self, key: &str) -> &mut Json {
        self.generation = next_generation();
        if key == SIGNATURES_KEY {
            if let Some(signatures) = self.signatures.take() {
                // A writer gets plain JSON for this world (copies keep theirs).
                let value = signatures.json().clone();
                Rc::make_mut(&mut self.large).insert(key.to_owned(), value);
                return Rc::make_mut(&mut self.large).get_mut(key).unwrap();
            }
        }
        if key == CLIENT_API {
            self.media_versions = Default::default();
            self.profile_index = Rc::default();
            self.asset_revisions.fill(self.generation);
            self.speech_revision = self.generation;
            self.lookup_revision = self.generation;
            self.workspace_revision = self.generation;
            return Rc::make_mut(&mut self.large).entry(key.to_owned()).or_insert(Json::Null);
        }
        if self.large.contains_key(key) {
            return Rc::make_mut(&mut self.large).get_mut(key).unwrap();
        }
        self.small.entry(key.to_owned()).or_insert(Json::Null)
    }

    pub fn insert(&mut self, key: String, value: Json) -> Option<Json> {
        self.generation = next_generation();
        if key == CLIENT_API {
            self.media_versions = Default::default();
            self.profile_index = Rc::default();
            self.asset_revisions.fill(self.generation);
            self.speech_revision = self.generation;
            self.lookup_revision = self.generation;
            self.workspace_revision = self.generation;
        }
        if key == SIGNATURES_KEY {
            let previous = self.signatures.take().map(|signatures| signatures.json().clone());
            if let Some(compact) = EventSignatures::from_json(&value) {
                let old = self.small.remove(&key);
                let old_large = if self.large.contains_key(&key) {
                    Rc::make_mut(&mut self.large).remove(&key)
                } else {
                    None
                };
                self.signatures = Some(Rc::new(compact));
                return previous.or(old).or(old_large);
            }
            if previous.is_some() {
                self.insert_plain(key, value);
                return previous;
            }
        }
        self.insert_plain(key, value)
    }

    fn insert_plain(&mut self, key: String, value: Json) -> Option<Json> {
        if key == CLIENT_API || large_value(&value) {
            let old = self.small.remove(&key);
            let previous = Rc::make_mut(&mut self.large).insert(key, value);
            previous.or(old)
        } else {
            let old = if self.large.contains_key(&key) {
                Rc::make_mut(&mut self.large).remove(&key)
            } else {
                None
            };
            self.small.insert(key, value).or(old)
        }
    }

    pub fn remove(&mut self, key: &str) -> Option<Json> {
        self.generation = next_generation();
        if key == CLIENT_API {
            self.media_versions = Default::default();
            self.profile_index = Rc::default();
            self.asset_revisions.fill(self.generation);
            self.speech_revision = self.generation;
            self.lookup_revision = self.generation;
            self.workspace_revision = self.generation;
        }
        if key == SIGNATURES_KEY {
            if let Some(signatures) = self.signatures.take() {
                return Some(signatures.json().clone());
            }
        }
        let small = self.small.remove(key);
        if self.large.contains_key(key) {
            return Rc::make_mut(&mut self.large).remove(key).or(small);
        }
        small
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &Json)> {
        self.small
            .iter()
            .chain(self.large.iter().filter(|(key, _)| !self.small.contains_key(*key)))
            .chain(self.signatures.iter().map(|signatures| (&signatures.key, signatures.json())))
    }

    pub fn len(&self) -> usize {
        self.iter().count()
    }

    /// The whole metadata as one JSON object (copies everything).
    pub fn to_json(&self) -> Json {
        // Built without keeping the signatures' JSON (diagnostics call this).
        let mut out: JsonMap<String, Json> = self
            .small
            .iter()
            .chain(self.large.iter().filter(|(key, _)| !self.small.contains_key(*key)))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        if let Some(signatures) = &self.signatures {
            let value = signatures.json.get().cloned().unwrap_or_else(|| signatures.to_json());
            out.insert(SIGNATURES_KEY.to_owned(), value);
        }
        Json::Object(out)
    }

    /// Make this copy equal to `other`, sharing its large values: small values are
    /// compared one by one, the large map by pointer.
    pub fn sync_from(&mut self, other: &SnapshotMeta) {
        if self.generation == other.generation {
            return;
        }
        self.generation = other.generation;
        self.server_clock = other.server_clock;
        self.speech_revision = other.speech_revision;
        self.asset_revisions = other.asset_revisions;
        self.media_versions = other.media_versions.clone();
        self.lookup_revision = other.lookup_revision;
        self.workspace_revision = other.workspace_revision;
        self.profile_index = other.profile_index.clone();
        self.small.retain(|key, _| other.small.contains_key(key));
        for (key, value) in &other.small {
            if self.small.get(key) != Some(value) {
                self.small.insert(key.clone(), value.clone());
            }
        }
        match (&self.signatures, &other.signatures) {
            (Some(mine), Some(theirs)) if Rc::ptr_eq(mine, theirs) => {}
            (None, None) => {}
            _ => self.signatures = other.signatures.clone(),
        }
        if !Rc::ptr_eq(&self.large, &other.large) {
            self.large = other.large.clone();
        }
    }

    #[cfg(test)]
    pub(crate) fn shares_large_with(&self, other: &SnapshotMeta) -> bool {
        Rc::ptr_eq(&self.large, &other.large)
    }
}

impl std::ops::Index<&str> for SnapshotMeta {
    type Output = Json;
    fn index(&self, key: &str) -> &Json {
        self.get(key).unwrap_or(&NULL)
    }
}

impl std::ops::IndexMut<&str> for SnapshotMeta {
    fn index_mut(&mut self, key: &str) -> &mut Json {
        self.get_mut_or_null(key)
    }
}

impl std::fmt::Debug for SnapshotMeta {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn server_clock_slews_both_ways_and_stops_at_target() {
        use std::time::Duration;
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut clock = ServerClock::default();
        clock.update(&json!(1000.), start, true);
        clock.update(&json!(1001.03), at(1), false);
        assert_eq!(clock.read(at(1)), 1001.);
        assert!((clock.read(at(3)) - 1003.012).abs() < 1e-9);
        assert!((clock.read(at(10)) - 1010.03).abs() < 1e-9);
        clock.update(&json!(900), at(10), false);
        clock.update(&json!("bad"), at(11), false);
        assert!((clock.read(at(20)) - 1019.97).abs() < 1e-9);
        clock.update(&Json::Null, at(20), false);
        assert!((clock.read(at(30)) - 1029.97).abs() < 1e-9);
    }

    #[test]
    fn server_clock_sync_preserves_sample_age_across_unrelated_updates() {
        let mut root = SnapshotMeta::from_map(JsonMap::from_iter([
            (CLIENT_API.into(), json!({"serverTime":1700000000.5})),
        ]));
        let mut actor = root.clone();
        root.patch_client_data(JsonMap::from_iter([("serverTime".into(), json!(1700000100))]));
        let anchor = root.server_clock.at;
        root.patch_client_data(JsonMap::from_iter([("items".into(), json!({}))]));
        actor.sync_from(&root);
        assert_eq!(actor.server_clock.at, anchor);
        assert!(actor.server_clock.correction > 90.);
        assert_eq!(actor.server_clock.read(anchor), root.server_clock.read(anchor));
    }

    fn big() -> Json {
        Json::Object((0..20).map(|i| (format!("C{i}"), json!({"E":[i]}))).collect())
    }

    #[test]
    fn actor_profile_indexes_follow_profile_writes_only() {
        let mut root = SnapshotMeta::default();
        root[CLIENT_API] = json!({"userInfo":{"4":{"Username":"Test"}}});
        let mut actor = root.clone();
        root.patch_client_data(JsonMap::from_iter([("items".into(), json!({}))]));
        assert!(Rc::ptr_eq(&root.profile_index, &actor.profile_index));
        root.patch_client_data(JsonMap::from_iter([("userInfo".into(), json!({}))]));
        assert!(!Rc::ptr_eq(&root.profile_index, &actor.profile_index));
        actor.sync_from(&root);
        assert!(Rc::ptr_eq(&root.profile_index, &actor.profile_index));
        actor[CLIENT_API]["userInfo"] = json!({"7":{"Username":"Sky"}});
        assert!(!Rc::ptr_eq(&root.profile_index, &actor.profile_index));
    }

    #[test]
    fn actors_share_even_a_single_client_api_topic_until_edited() {
        let mut root = SnapshotMeta::default();
        let clips = json!({"speech":{"v":{"hi":{"Rate":48000,"Samples":vec![0.;48000]}}}});
        root.insert(CLIENT_API.to_owned(), clips);
        let mut actor = root.clone();
        let samples = |s: &SnapshotMeta| {
            s[CLIENT_API]["speech"]["v"]["hi"]["Samples"].as_array().unwrap().as_ptr()
        };
        assert_eq!(samples(&root), samples(&actor));
        root["sequence"] = json!(99);
        actor.sync_from(&root);
        assert_eq!(samples(&root), samples(&actor));
        actor[CLIENT_API]["speech"]["v"]["hi"]["Samples"][0] = json!(1);
        assert_ne!(samples(&root), samples(&actor));
        assert_eq!(root[CLIENT_API]["speech"]["v"]["hi"]["Samples"][0], json!(0.));
        actor.sync_from(&root);
        assert_eq!(samples(&root), samples(&actor));
        actor.remove(CLIENT_API);
        actor[CLIENT_API] = json!({"items":{}});
        assert!(actor.large.contains_key(CLIENT_API));
        assert!(root[CLIENT_API]["speech"].is_object());
    }

    #[test]
    fn copies_share_large_values_until_written() {
        let mut root = SnapshotMeta::default();
        root.insert("class_event_signatures".into(), big());
        root.insert("sequence".into(), json!(1));
        let mut fork = root.clone();
        assert!(fork.shares_large_with(&root));
        assert_eq!(fork["class_event_signatures"]["C3"]["E"][0], json!(3));
        assert_eq!(fork["sequence"], json!(1));
        assert_eq!(fork["missing"], Json::Null);

        // Small writes in root keep sharing; a sync brings them over.
        root["sequence"] = json!(2);
        root.insert("display".into(), json!({"w":1}));
        assert!(fork.shares_large_with(&root));
        fork.sync_from(&root);
        assert_eq!(fork["sequence"], json!(2));
        assert_eq!(fork["display"]["w"], json!(1));
        assert_eq!(fork.len(), root.len());

        // A write to a large value copies it for the writer only.
        fork["class_event_signatures"]["C3"] = json!({"E":[99]});
        assert!(!fork.shares_large_with(&root));
        assert_eq!(root["class_event_signatures"]["C3"]["E"][0], json!(3));
        assert_eq!(fork["class_event_signatures"]["C3"]["E"][0], json!(99));
        fork.sync_from(&root);
        assert!(fork.shares_large_with(&root));
        assert_eq!(fork["class_event_signatures"]["C3"]["E"][0], json!(3));

        // A key keeps one value whether it is small or large.
        root.insert("class_event_signatures".into(), json!({"one":1}));
        assert_eq!(root["class_event_signatures"], json!({"one":1}));
        assert_eq!(root.iter().filter(|(k, _)| *k == "class_event_signatures").count(), 1);
        root.insert("class_event_signatures".into(), big());
        assert_eq!(root.iter().filter(|(k, _)| *k == "class_event_signatures").count(), 1);
        assert!(root.remove("class_event_signatures").is_some());
        assert!(!root.contains_key("class_event_signatures"));
        fork.sync_from(&root);
        assert!(!fork.contains_key("class_event_signatures"));
        // Writing a key through IndexMut on a missing key starts it as null.
        fork["new"]["nested"] = json!(true);
        assert_eq!(fork["new"], json!({"nested":true}));
    }

    #[test]
    fn event_signatures_are_kept_compact_and_read_back_exactly() {
        let value = json!({
            "Animator": {"OnCombinedUpdate": [26, 16, 7], "AnimationPlayed": [28]},
            "BasePart": {"Touched": [28], "TouchEnded": [28]},
            "Part": {"Touched": [28], "TouchEnded": [28], "Changed": []},
            "Tool": {}
        });
        let mut meta = SnapshotMeta::default();
        meta.insert("class_event_signatures".into(), value.clone());
        assert!(meta.signatures.is_some() && !meta.large.contains_key("class_event_signatures"));
        assert_eq!(meta.event_signature("Animator", "OnCombinedUpdate"), Some(vec![json!(26), json!(16), json!(7)]));
        assert_eq!(meta.event_signature("Part", "Changed"), Some(vec![]));
        assert_eq!(meta.event_signature("Part", "Missing"), None);
        assert_eq!(meta.event_signature("Missing", "Touched"), None);
        assert!(meta.has_event_signature("BasePart", "TouchEnded"));
        assert!(!meta.has_event_signature("Tool", "Activated"));
        assert_eq!(meta.event_signature_names().len(), 7);
        assert_eq!(meta.to_json()["class_event_signatures"], value);
        assert!(meta.signatures.as_ref().unwrap().json.get().is_none(), "to_json keeps no JSON copy");
        assert_eq!(meta["class_event_signatures"], value);
        assert_eq!(meta.to_json()["class_event_signatures"], value);
        assert_eq!(meta.signatures.as_ref().unwrap().types.len(), 3);
        // Not the compact shape: kept as JSON, read the same way.
        for odd in [json!({"A": {"E": [1.0]}}), json!({"A": {"E": [300]}}), json!({"A": [1]}), json!({"A": {"E": 5}})] {
            let mut meta = SnapshotMeta::default();
            meta.insert("class_event_signatures".into(), odd.clone());
            assert!(meta.signatures.is_none());
            assert_eq!(meta["class_event_signatures"], odd);
            assert_eq!(meta.event_signature("A", "E"), odd["A"]["E"].as_array().cloned());
        }
        // A write gives the writer JSON; a copy keeps the compact value.
        let mut fork = meta.clone();
        meta.insert("class_event_signatures".into(), value.clone());
        fork.sync_from(&meta);
        assert!(fork.signatures.is_some());
        fork["class_event_signatures"]["Tool"] = json!({"Activated": []});
        assert!(fork.signatures.is_none());
        assert!(fork.has_event_signature("Tool", "Activated"));
        assert!(!meta.has_event_signature("Tool", "Activated"));
        assert_eq!(meta.remove("class_event_signatures"), Some(value));
        assert!(!meta.contains_key("class_event_signatures"));
    }
}
