//! A node's property values, with constructor defaults shared instead of copied.
//!
//! `Instance.new` used to copy every constructor default into each node. As
//! `serde_json` values, a typical Part's ~56 defaults cost 20-45 KiB: every
//! tiny nested object (`{"$vector3":[..]}`, `{"$enum":{..}}`) is a full
//! 11-slot BTreeMap leaf. A `PropertyMap` keeps only the node's own values and
//! reads the class's static catalog records for everything else. It behaves
//! exactly like the previously copied map: same keys, values and sorted order.
//!
//! A clone also shares, between the clones of one source, the values it got
//! from that source (`shared`): scripts clone the same templates many times,
//! and each copy used to hold every value as its own JSON.
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::rc::Rc;

use super::small_map::SmallMap;

type JsonMap = Map<String, Value>;

type DefaultIndex = std::collections::HashMap<&'static str, &'static Value, foldhash::fast::FixedState>;

// Keep a single pointer per node. Resolve the shared catalog once on
// construction, not through the thread-local map on each property read.
#[derive(Debug)]
struct Catalog {
    records: &'static JsonMap,
    values: DefaultIndex,
}

/// The `value` of each record of one catalog map, by name. Nearly every
/// property read ends in a default lookup; walking the B-tree and then the
/// record (string comparisons at each step) was a fifth of a read. Built once
/// per catalog map and shared by all threads.
fn catalog(defaults: &'static JsonMap) -> &'static Catalog {
    use std::cell::RefCell;
    use std::sync::{Mutex, OnceLock};
    type ByMap = std::collections::HashMap<usize, &'static Catalog, foldhash::fast::FixedState>;
    thread_local! {
        static SEEN: RefCell<ByMap> = RefCell::new(ByMap::default());
    }
    static ALL: OnceLock<Mutex<ByMap>> = OnceLock::new();
    let address = defaults as *const JsonMap as usize;
    SEEN.with(|seen| {
        if let Some(index) = seen.borrow().get(&address) {
            return *index;
        }
        let mut all = ALL.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
        let index = *all.entry(address).or_insert_with(|| {
            let index: DefaultIndex = defaults
                .iter()
                .filter_map(|(key, record)| Some((key.as_str(), record.get("value")?)))
                .collect();
            Box::leak(Box::new(Catalog { records: defaults, values: index }))
        });
        seen.borrow_mut().insert(address, index);
        index
    })
}

/// Values a clone reads below its own: JSON shared with other clones of the
/// same source, or a received source's values packed (see `record_base`). Never
/// changed in place: a write goes to `own`. Held behind one `Rc` so a
/// `PropertyMap` (and `NodeData`) stays one pointer wider than its own values.
#[derive(Debug)]
pub enum Shared {
    Values(super::override_map::CloneFields),
    Record(super::record_base::RecordBase),
}

impl Shared {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Self::Values(values) => values.get(key),
            Self::Record(base) => base.get(key),
        }
    }
    fn contains_key(&self, key: &str) -> bool {
        match self {
            Self::Values(values) => values.contains_key(key),
            Self::Record(base) => base.contains_key(key),
        }
    }
    /// The value for `key` without keeping a decoded copy.
    fn peek(&self, key: &str) -> Option<Cow<'_, Value>> {
        match self {
            Self::Values(values) => values.peek(key),
            Self::Record(base) => base.peek(key),
        }
    }
    /// Whether `key` holds `value`, without keeping a decoded copy.
    fn holds(&self, key: &str, value: &Value) -> Option<bool> {
        match self {
            Self::Values(values) => values.matches(key, value),
            Self::Record(base) => base.peek(key).map(|held| held.as_ref() == value),
        }
    }
    fn keys(&self) -> Box<dyn Iterator<Item = &String> + '_> {
        match self {
            Self::Values(values) => Box::new(values.keys()),
            Self::Record(base) => Box::new(base.keys()),
        }
    }
    fn iter(&self) -> Box<dyn Iterator<Item = (&String, &Value)> + '_> {
        match self {
            Self::Values(values) => Box::new(values.iter()),
            Self::Record(base) => Box::new(base.iter()),
        }
    }
    pub fn len(&self) -> usize {
        match self {
            Self::Values(values) => values.len(),
            Self::Record(base) => base.len(),
        }
    }
}

/// Animation remembers a motor's old pose between playback and simulation.
/// Most frames consume it without ever observing its JSON form. Keep it in
/// the same property slot so clones, receipts, exports and failures see the
/// same marker, even midway through a frame.
#[derive(Clone, Debug)]
enum Stored {
    Plain(Value),
    Motor(Box<PendingMotor>),
}
const _: () = assert!(std::mem::size_of::<Stored>() == std::mem::size_of::<Value>());

#[derive(Clone, Debug)]
struct PendingMotor {
    position: [f64; 3],
    rotation: [f64; 9],
    encoded: std::cell::OnceCell<Value>,
}
impl PendingMotor {
    fn encode(&self) -> Value {
        let frame = super::cframe::CFrameValue::new(self.position, self.rotation);
        let mut fields = JsonMap::with_capacity(3);
        fields.insert("applied".into(), super::movement::encode_frame(&frame));
        fields.insert("pending".into(), Value::Bool(true));
        fields.insert("source".into(), Value::from(0));
        Value::Object(fields)
    }
}
impl Stored {
    fn get(&self) -> &Value {
        match self {
            Self::Plain(value) => value,
            Self::Motor(m) => m.encoded.get_or_init(|| m.encode()),
        }
    }
    fn into_value(self) -> Value {
        match self {
            Self::Plain(value) => value,
            Self::Motor(mut m) => m.encoded.take().unwrap_or_else(|| m.encode()),
        }
    }
    fn get_mut(&mut self) -> &mut Value {
        if let Self::Motor(m) = self {
            *self = Self::Plain(m.encoded.take().unwrap_or_else(|| m.encode()));
        }
        let Self::Plain(value) = self else { unreachable!() };
        value
    }
}

#[derive(Clone, Default, Debug)]
pub struct PropertyMap {
    /// Own values, exactly sized: most nodes own one or two values, and a
    /// `Map` (B-tree) spends a ~640-byte leaf on even one entry.
    own: SmallMap<Stored>,
    /// Constructor catalog records (`{key: {"value": ..}}`). A record without
    /// a `value` was never copied, so it is not part of the map.
    defaults: Option<&'static Catalog>,
    /// Values shared with other clones of the same source or packed from a
    /// received source, below `own` and above `defaults`.
    shared: Option<Rc<Shared>>,
    /// Shared or default keys that were removed (or cleared) and must stay
    /// hidden. Exactly sized: a boxed slice header is 8 bytes smaller than a
    /// `Vec`.
    hidden: Box<[String]>,
}

impl PropertyMap {
    pub fn new() -> Self {
        Self::default()
    }

    /// A map whose initial contents are the `value` of each catalog record.
    pub fn with_defaults(defaults: &'static JsonMap) -> Self {
        Self { own: SmallMap::new(), defaults: Some(catalog(defaults)), shared: None, hidden: Box::default() }
    }

    /// The shared constructor records, if this map uses any.
    pub fn defaults(&self) -> Option<&'static JsonMap> {
        self.defaults.map(|d| d.records)
    }

    /// Store a complete map against `defaults`: values equal to their default
    /// are not copied, and missing defaults become hidden. `to_map()` of the
    /// result is exactly `full`.
    pub fn from_full(full: JsonMap, defaults: Option<&'static JsonMap>) -> Self {
        let Some(defaults) = defaults else {
            return full.into();
        };
        let mut hidden = Vec::new();
        for (key, record) in defaults {
            if record.get("value").is_some() && !full.contains_key(key) {
                hidden.push(key.clone());
            }
        }
        let own = full
            .into_iter()
            .filter(|(key, value)| defaults.get(key).and_then(|record| record.get("value")) != Some(value))
            .map(|(key, value)| (key, Stored::Plain(value)))
            .collect();
        Self { own, defaults: Some(catalog(defaults)), shared: None, hidden: hidden.into_boxed_slice() }
    }

    /// `from_full` with the entries of `full` that are also in `shared` (same
    /// value) read from it instead of copied. `to_map()` of the result is
    /// exactly `full`.
    pub fn from_full_sharing(full: JsonMap, defaults: Option<&'static JsonMap>, shared: Rc<Shared>) -> Self {
        let default = |key: &str| defaults.and_then(|d| d.get(key)).and_then(|record| record.get("value"));
        let mut hidden = Vec::new();
        for (key, record) in defaults.into_iter().flatten() {
            if record.get("value").is_some() && !full.contains_key(key) {
                hidden.push(key.clone());
            }
        }
        for key in shared.keys() {
            if !full.contains_key(key) && !hidden.contains(key) {
                hidden.push(key.clone());
            }
        }
        let own = full
            .into_iter()
            .filter(|(key, value)| match shared.holds(key, value) {
                // Read from `shared` when equal; a different value must be own
                // even when it is the default, or `shared` would show through.
                Some(same) => !same,
                None => default(key) != Some(value),
            })
            .map(|(key, value)| (key, Stored::Plain(value)))
            .collect();
        Self { own, defaults: defaults.map(catalog), shared: Some(shared), hidden: hidden.into_boxed_slice() }
    }

    /// The layer below `own` this map reads, to give a clone of this node.
    pub fn shared(&self) -> Option<&Rc<Shared>> {
        self.shared.as_ref()
    }

    fn clone_fields(&self, key: &str) -> Option<&super::override_map::CloneFields> {
        let Shared::Values(fields) = self.shared.as_deref()? else { return None };
        (!self.own.contains_key(key) && !self.is_hidden(key)).then_some(fields)
    }

    pub(super) fn packed_frame(&self) -> Option<([f64; 3], [f64; 9])> {
        self.clone_fields("CFrame")?.packed_frame()
    }

    pub(super) fn packed_vector(&self, key: &str) -> Option<[f64; 3]> {
        self.clone_fields(key)?.packed_vector(key)
    }

    /// Like `from_full_sharing`, but the inherited constructor defaults
    /// were never expanded. The caller supplies all non-default properties,
    /// including overrides and remapped references. Header keys are omitted
    /// from every clone, even if they are listed in the catalog.
    pub(super) fn from_clone_delta(
        delta: JsonMap,
        defaults: &'static JsonMap,
        shared: Option<Rc<Shared>>,
    ) -> Self {
        let defaults = catalog(defaults);
        let catalog = &defaults.values;
        let mut hidden: Vec<_> = ["Name", "Parent"].into_iter()
            .filter(|key| catalog.contains_key(key)).map(str::to_owned).collect();
        if let Some(shared) = &shared {
            for key in shared.keys() {
                if !delta.contains_key(key) && !hidden.contains(key) {
                    hidden.push(key.clone());
                }
            }
        }
        let own = delta.into_iter().filter(|(key, value)| {
            !shared.as_ref().and_then(|base| base.holds(key, value))
                .unwrap_or_else(|| catalog.get(key.as_str()).copied() == Some(value))
        }).map(|(key, value)| (key, Stored::Plain(value))).collect();
        Self { own, defaults: Some(defaults), shared, hidden: hidden.into_boxed_slice() }
    }

    fn push_hidden(&mut self, key: &str) {
        let mut hidden = std::mem::take(&mut self.hidden).into_vec();
        hidden.reserve_exact(1);
        hidden.push(key.to_owned());
        self.hidden = hidden.into_boxed_slice();
    }

    /// The value below `own`: shared, else the default, unless hidden.
    fn default_value(&self, key: &str) -> Option<&Value> {
        if self.hidden.iter().any(|hidden| hidden == key) {
            return None;
        }
        if let Some(value) = self.shared.as_ref().and_then(|shared| shared.get(key)) {
            return Some(value);
        }
        self.defaults?.values.get(key).copied()
    }

    fn default_entries(&self) -> impl Iterator<Item = (&String, &Value)> + '_ {
        let shared = self.shared.as_ref();
        let visible = move |key: &String| {
            !self.own.contains_key(key) && !self.hidden.iter().any(|hidden| hidden == key)
        };
        shared
            .into_iter()
            .flat_map(|shared| shared.iter())
            .filter(move |(key, _)| visible(key))
            .chain(
                self.defaults()
                    .into_iter()
                    .flat_map(|defaults| defaults.iter())
                    .filter_map(move |(key, record)| {
                        let value = record.get("value")?;
                        (visible(key) && !shared.is_some_and(|shared| shared.contains_key(key))).then_some((key, value))
                    }),
            )
    }

    fn is_hidden(&self, key: &str) -> bool {
        self.hidden.iter().any(|hidden| hidden == key)
    }

    /// `default_entries` without the values: a record base decodes a value
    /// only when it is read.
    fn default_keys(&self) -> impl Iterator<Item = &String> + '_ {
        let shared = self.shared.as_deref();
        let visible = move |key: &String| !self.own.contains_key(key) && !self.is_hidden(key);
        shared
            .into_iter()
            .flat_map(|shared| shared.keys())
            .filter(move |key| visible(key))
            .chain(
                self.defaults()
                    .into_iter()
                    .flat_map(|defaults| defaults.iter())
                    .filter_map(move |(key, record)| {
                        record.get("value")?;
                        (visible(key) && !shared.is_some_and(|shared| shared.contains_key(key))).then_some(key)
                    }),
            )
    }

    /// `default_value` without keeping a decoded copy.
    fn default_value_peek(&self, key: &str) -> Option<Cow<'_, Value>> {
        if self.is_hidden(key) {
            return None;
        }
        if let Some(value) = self.shared.as_ref().and_then(|shared| shared.peek(key)) {
            return Some(value);
        }
        self.defaults?.values.get(key).map(|value| Cow::Borrowed(*value))
    }

    /// Tests: the shared layer's address, entries and (for a record) how
    /// many it has decoded.
    #[cfg(test)]
    pub fn shared_layer(&self) -> Option<(usize, usize, Option<usize>)> {
        self.shared.as_ref().map(|shared| {
            let decoded = match &**shared {
                Shared::Values(_) => None,
                Shared::Record(base) => Some(base.decoded_len()),
            };
            (Rc::as_ptr(shared) as usize, shared.len(), decoded)
        })
    }

    /// Values set on this node, without the shared defaults: its own and,
    /// for a clone, those it shares with other clones.
    pub fn local(&self, key: &str) -> Option<&Value> {
        self.own.get(key).map(Stored::get).or_else(|| {
            self.shared
                .as_ref()
                .and_then(|shared| shared.get(key))
                .filter(|_| !self.hidden.iter().any(|hidden| hidden == key))
        })
    }

    /// Inspect raw backing storage for accounting, without decoding record
    /// properties or materializing constructor defaults.
    pub(super) fn resident_raw(&self, key: &str) -> Option<&Value> {
        if let Some(Stored::Plain(value)) = self.own.get(key) {
            return Some(value);
        }
        match self.shared.as_deref()? {
            Shared::Values(fields) => fields.get(key),
            Shared::Record(base) => base.resident(key),
        }
    }

    /// `local` values as a map.
    pub fn local_map(&self) -> JsonMap {
        let mut map = self.own_map();
        if let Some(shared) = &self.shared {
            for key in shared.keys() {
                if !map.contains_key(key) && !self.is_hidden(key) {
                    if let Some(value) = shared.peek(key) {
                        map.insert(key.clone(), value.into_owned());
                    }
                }
            }
        }
        map
    }

    fn own_map(&self) -> JsonMap {
        self.own.iter().map(|(key, value)| (key.clone(), value.get().clone())).collect()
    }

    #[cfg(test)]
    pub fn own(&self) -> SmallMap {
        self.own_map().into()
    }

    #[cfg(test)]
    pub fn shares_with(&self, other: &Self) -> bool {
        matches!((&self.shared, &other.shared), (Some(a), Some(b)) if Rc::ptr_eq(a, b))
    }

    /// Default keys removed from this map.
    pub fn hidden(&self) -> &[String] {
        &self.hidden
    }

    /// Hide a default as if it had been removed (used to rebuild a map).
    pub fn hide(&mut self, key: &str) {
        if self.default_value(key).is_some() && !self.own.contains_key(key) {
            self.push_hidden(key);
        }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.own.get(key).map(Stored::get).or_else(|| self.default_value(key))
    }

    /// `get` without keeping a value decoded from a record base.
    pub fn peek(&self, key: &str) -> Option<Cow<'_, Value>> {
        match self.own.get(key) {
            Some(value) => Some(Cow::Borrowed(value.get())),
            None => self.default_value_peek(key),
        }
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.own.contains_key(key)
            || (!self.is_hidden(key)
                && (self.shared.as_ref().is_some_and(|shared| shared.contains_key(key))
                    || self.defaults.is_some_and(|defaults| defaults.values.contains_key(key))))
    }

    pub fn len(&self) -> usize {
        self.own.len() + self.default_keys().count()
    }

    pub fn is_empty(&self) -> bool {
        self.own.is_empty() && self.default_keys().next().is_none()
    }

    /// Same return value as `Map::insert`: the previous value, if any.
    pub fn insert(&mut self, key: String, value: Value) -> Option<Value> {
        self.store(key, Stored::Plain(value)).map(Stored::into_value)
    }

    pub(super) fn insert_pending_motor(&mut self, key: &str, position: [f64; 3], rotation: [f64; 9]) {
        self.overwrite(key.to_owned(), Stored::Motor(Box::new(PendingMotor {
            position, rotation, encoded: Default::default(),
        })));
    }

    fn store(&mut self, key: String, value: Stored) -> Option<Stored> {
        let previous_default = if self.own.contains_key(&key) {
            None
        } else {
            self.default_value_peek(&key).map(Cow::into_owned)
        };
        self.overwrite(key, value).or_else(|| previous_default.map(Stored::Plain))
    }

    /// Internal writes don't consume an inherited previous value.
    fn overwrite(&mut self, key: String, value: Stored) -> Option<Stored> {
        if self.hidden.iter().any(|hidden| hidden == &key) {
            let hidden = std::mem::take(&mut self.hidden).into_vec();
            self.hidden = hidden.into_iter().filter(|hidden| hidden != &key).collect();
        }
        self.own.insert(key, value)
    }

    pub fn remove(&mut self, key: &str) -> Option<Value> {
        self.take_entry(key).map(Stored::into_value)
    }

    pub(super) fn discard(&mut self, key: &str) {
        self.take_entry(key);
    }

    fn take_entry(&mut self, key: &str) -> Option<Stored> {
        let own = self.own.remove(key);
        let default = self.default_value_peek(key).map(Cow::into_owned);
        if default.is_some() {
            self.push_hidden(key);
        }
        own.or_else(|| default.map(Stored::Plain))
    }

    /// Copy-on-write: a default becomes the node's own value before mutation.
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        if !self.own.contains_key(key) {
            let default = self.default_value_peek(key)?.into_owned();
            self.own.insert(key.to_owned(), Stored::Plain(default));
        }
        self.own.get_mut(key).map(Stored::get_mut)
    }

    pub fn clear(&mut self) {
        self.own.clear();
        self.hidden = Box::default();
        self.defaults = None;
        self.shared = None;
    }

    /// Entries in sorted key order, like the copied `BTreeMap`.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &Value)> + '_ {
        let mut entries: Vec<(&String, &Value)> = self.own.iter()
            .map(|(k, v)| (k, v.get())).collect();
        entries.extend(self.default_entries());
        entries.sort_unstable_by(|left, right| left.0.cmp(right.0));
        entries.into_iter()
    }

    pub fn keys(&self) -> impl Iterator<Item = &String> + '_ {
        let mut keys: Vec<&String> = self.own.keys().collect();
        keys.extend(self.default_keys());
        keys.sort_unstable();
        keys.into_iter()
    }

    /// The full map, for serialization and APIs that need a `Map`. Values
    /// read from a record base are decoded for the copy only.
    pub fn to_map(&self) -> JsonMap {
        let mut map = self.own_map();
        for key in self.default_keys() {
            if let Some(value) = self.default_value_peek(key) {
                map.insert(key.clone(), value.into_owned());
            }
        }
        map
    }

    /// Release spare storage when nothing of the node's own remains.
    pub fn shrink(&mut self) {
        if self.own.is_empty() {
            self.own = SmallMap::new();
        }
        if self.hidden.is_empty() {
            self.hidden = Box::default();
        }
    }
}

impl std::ops::Index<&str> for PropertyMap {
    type Output = Value;
    /// Panics on a missing key, like `serde_json::Map`.
    fn index(&self, key: &str) -> &Value {
        self.get(key).expect("no entry found for key")
    }
}

impl From<JsonMap> for PropertyMap {
    fn from(own: JsonMap) -> Self {
        let own = own.into_iter().map(|(key, value)| (key, Stored::Plain(value))).collect();
        Self { own, defaults: None, shared: None, hidden: Box::default() }
    }
}

impl PartialEq for PropertyMap {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.keys().all(|key| other.peek(key).is_some_and(|value| Some(value) == self.peek(key)))
    }
}

impl serde::Serialize for PropertyMap {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(self.len()))?;
        for key in self.keys() {
            map.serialize_entry(key, &self.peek(key))?;
        }
        map.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn defaults() -> &'static JsonMap {
        Box::leak(Box::new(
            json!({
                "Anchored": {"value": false},
                "Size": {"value": {"$vector3": [4, 1, 2]}},
                "NoValue": {"writable": true},
                "Transparency": {"value": 0}
            })
            .as_object()
            .unwrap()
            .clone(),
        ))
    }

    fn copied(defaults: &JsonMap) -> JsonMap {
        defaults
            .iter()
            .filter_map(|(key, record)| Some((key.clone(), record.get("value")?.clone())))
            .collect()
    }

    fn same(lazy: &PropertyMap, eager: &JsonMap) {
        assert_eq!(lazy.to_map(), *eager);
        assert_eq!(lazy.len(), eager.len());
        assert_eq!(lazy.is_empty(), eager.is_empty());
        assert_eq!(lazy.keys().cloned().collect::<Vec<_>>(), eager.keys().cloned().collect::<Vec<_>>());
        for key in ["Anchored", "Size", "NoValue", "Transparency", "Color", "Name"] {
            assert_eq!(lazy.get(key), eager.get(key), "{key}");
            assert_eq!(lazy.contains_key(key), eager.contains_key(key), "{key}");
        }
        assert_eq!(serde_json::to_value(lazy).unwrap(), Value::Object(eager.clone()));
    }

    #[test]
    fn pending_motor_stays_numeric_until_observed_and_clones_independently() {
        let p = [1.25, -0.0, -3.];
        let r = [0., -1., 0., 1., 0., 0., 0., 0., 1.];
        let key = "__RoveMotorPoseState";
        let marker = json!({"applied":{"$cframe":{"position":p,"rotation":r}},"pending":true,"source":0});
        let mut values = PropertyMap::with_defaults(defaults());
        values.insert_pending_motor(key, p, r);
        let mut other = values.clone();
        assert!(values.contains_key(key));
        assert!(matches!(values.own.get(key), Some(Stored::Motor(m)) if m.encoded.get().is_none()));
        assert_eq!(other.local(key), Some(&marker));
        assert_eq!(other.local_map()[key], marker);
        other.get_mut(key).unwrap()["pending"] = json!(false);
        assert_eq!(other[key]["pending"], false);
        assert!(matches!(values.own.get(key), Some(Stored::Motor(m)) if m.encoded.get().is_none()));
        let mut expected = copied(defaults());
        expected.insert(key.into(), marker.clone());
        same(&values, &expected);
        assert_eq!(values.remove(key), Some(marker.clone()));
        values.insert_pending_motor(key, p, r);
        assert_eq!(values.insert(key.into(), Value::Null), Some(marker));
        values.insert_pending_motor(key, p, r);
        values.discard(key);
        same(&values, &copied(defaults()));
        values.remove("Size");
        values.insert_pending_motor("Size", p, r);
        assert!(values.contains_key("Size"));
        values.discard("Size");
        assert!(!values.contains_key("Size"));
        assert_eq!(values.insert("Size".into(), Value::Null), None);
    }

    #[test]
    fn behaves_exactly_like_the_copied_constructor_map() {
        let defaults = defaults();
        let mut lazy = PropertyMap::with_defaults(defaults);
        let mut eager = copied(defaults);
        same(&lazy, &eager);
        assert_eq!(lazy.insert("Anchored".into(), json!(true)), eager.insert("Anchored".into(), json!(true)));
        assert_eq!(lazy.insert("Color".into(), json!(1)), eager.insert("Color".into(), json!(1)));
        same(&lazy, &eager);
        assert_eq!(lazy.remove("Size"), eager.remove("Size"));
        assert_eq!(lazy.remove("Size"), eager.remove("Size"));
        assert_eq!(lazy.remove("Missing"), eager.remove("Missing"));
        same(&lazy, &eager);
        assert_eq!(lazy.insert("Size".into(), json!(2)), eager.insert("Size".into(), json!(2)));
        same(&lazy, &eager);
        *lazy.get_mut("Transparency").unwrap() = json!(0.5);
        *eager.get_mut("Transparency").unwrap() = json!(0.5);
        assert_eq!(lazy.get_mut("Missing").is_none(), eager.get_mut("Missing").is_none());
        same(&lazy, &eager);
        let cloned = lazy.clone();
        assert!(cloned == lazy);
        lazy.clear();
        eager.clear();
        same(&lazy, &eager);
        assert!(cloned != lazy);
        // Defaults are shared, not copied.
        let fresh = PropertyMap::with_defaults(defaults);
        assert_eq!(fresh.own.len(), 0);
        assert_eq!(fresh.len(), 3);
    }

    #[test]
    fn from_full_round_trips_any_map_against_defaults() {
        let defaults = defaults();
        let mut full = copied(defaults);
        let unchanged = PropertyMap::from_full(full.clone(), Some(defaults));
        assert!(unchanged.own.is_empty() && unchanged.hidden.is_empty());
        same(&unchanged, &full);
        // Changed, removed, added and type-changed (0 vs 0.0) values.
        full.insert("Anchored".into(), json!(true));
        full.remove("Size");
        full.insert("Color".into(), json!([1, 2, 3]));
        full.insert("Transparency".into(), json!(0.0));
        let compact = PropertyMap::from_full(full.clone(), Some(defaults));
        same(&compact, &full);
        assert_eq!(&*compact.hidden, ["Size"]);
        assert!(!compact.own.contains_key("NoValue"));
        same(&PropertyMap::from_full(full.clone(), None), &full);
    }

    #[test]
    fn sharing_clones_behave_exactly_like_their_full_maps() {
        let defaults = defaults();
        // What other clones share: a changed default, a value equal to the
        // default, a non-default key, and a key this clone does not have.
        let shared = Rc::new(Shared::Values(
            json!({"Anchored": true, "Transparency": 0, "Color": [1, 2, 3], "Gone": "x"})
                .as_object().unwrap().clone().into(),
        ));
        let mut fulls = Vec::new();
        let mut base = copied(defaults);
        base.insert("Anchored".into(), json!(true));
        base.insert("Color".into(), json!([1, 2, 3]));
        fulls.push(base.clone());
        let mut other = base.clone();
        other.insert("Anchored".into(), json!(false)); // equals the default, differs from shared
        other.insert("Color".into(), json!([9]));
        other.remove("Size");
        other.insert("Extra".into(), json!({"$ref": "a"}));
        fulls.push(other);
        for defaults in [Some(defaults), None] {
            for full in &fulls {
                let mut lazy = PropertyMap::from_full_sharing(full.clone(), defaults, shared.clone());
                let mut eager = full.clone();
                same(&lazy, &eager);
                assert_eq!(lazy.insert("Color".into(), json!(5)), eager.insert("Color".into(), json!(5)));
                same(&lazy, &eager);
                assert_eq!(lazy.remove("Anchored"), eager.remove("Anchored"));
                assert_eq!(lazy.remove("Anchored"), eager.remove("Anchored"));
                same(&lazy, &eager);
                assert_eq!(lazy.insert("Anchored".into(), json!(1)), eager.insert("Anchored".into(), json!(1)));
                assert_eq!(lazy.insert("Gone".into(), json!(2)), eager.insert("Gone".into(), json!(2)));
                same(&lazy, &eager);
                if let Some(v) = lazy.get_mut("Transparency") { *v = json!(0.25) }
                if let Some(v) = eager.get_mut("Transparency") { *v = json!(0.25) }
                same(&lazy, &eager);
                let cloned = lazy.clone();
                assert!(cloned == lazy);
                lazy.clear();
                eager.clear();
                same(&lazy, &eager);
            }
        }
        // As clones use it (the shared values are exactly this clone's
        // non-default values without references), the local values are the
        // ones `from_full` keeps.
        let mut full = copied(defaults);
        full.insert("Anchored".into(), json!(true));
        full.insert("Color".into(), json!([1, 2, 3]));
        full.insert("Link".into(), json!({"$ref": "a"}));
        let exact = Rc::new(Shared::Values(json!({"Anchored": true, "Color": [1, 2, 3]}).as_object().unwrap().clone().into()));
        let lazy = PropertyMap::from_full_sharing(full.clone(), Some(defaults), exact);
        let plain = PropertyMap::from_full(full.clone(), Some(defaults));
        same(&lazy, &full);
        assert_eq!(lazy.local_map(), plain.own().to_map());
        assert_eq!(lazy.own().len(), 1);
        for key in ["Anchored", "Color", "Link", "Size", "Transparency"] {
            assert_eq!(lazy.local(key), plain.own().get(key), "{key}");
        }
        // The shared map itself never changes.
        assert_eq!(shared.get("Color"), Some(&json!([1, 2, 3])));
        assert_eq!(shared.len(), 4);
    }
}
