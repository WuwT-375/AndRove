//! Compact pose channels. The JSON timeline keeps markers, not a second pose tree.
use super::{err, Json};
use crate::rust_host::cframe::{self, CFrameValue};
use std::cell::{Cell, Ref, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

#[path = "animation_clip_cold.rs"]
mod cold;
#[path = "animation_storage.rs"]
mod storage;

pub(super) struct Clip {
    pub local_attributes: bool,
    pub curves: Option<Rc<crate::rust_host::curves::CurvePreview>>,
    /// Clip fields other than `keyframes` and an array `rig_data`.
    timeline: Json,
    /// `rig_data`, when it is an array. Clips for one rig carry the same
    /// (about 50 KB as JSON), so a VM keeps one copy (`shared_rig_data`).
    rig_data: Option<Rc<[Json]>>,
    keyframes: Vec<KeyframeMeta>,
    // Sparse timelines skip pose-only frames during marker replay.
    event_indices: Option<Box<[u32]>>,
    // Playback samples only the last key at a time. Keep displaced keys from
    // distinct frames for preview reconstruction, sorted by channel and frame.
    preview_keys: Box<[(u32, Key)]>,
    // Local previews traverse the author's depth-first order. Only earlier
    // occurrences of a repeated path within one frame need an extra key.
    pub authored_rows: Box<[(u16, u16)]>,
    repeated: Box<[(usize, Key)]>,
    // (authored row, changed component mask, start in originals). Only local
    // previews need to undo playback normalization, often for just one axis.
    corrections: Box<[(u16, u16, u32)]>,
    originals: Box<[f64]>,
    /// The keyframe times, shared by the narrow key columns.
    times: Rc<[f64]>,
    /// The pose channels: as columns while the clip is in use, else packed
    /// and compressed (`cold`), unpacked again on the next read.
    poses: RefCell<Poses>,
    /// Playback clock time this clip was last seen in use (`Clip::sweep`).
    last_used: Cell<f64>,
    storage: Cell<Option<usize>>,
}
/// A clip's channels, ready to sample.
pub(super) struct PoseData {
    pub channels: Vec<Channel>,
    pub numbers: Vec<NumberChannel>,
}
enum Poses {
    Hot(PoseData),
    /// `PoseData` encoded by `cold::encode` (`len` bytes) and compressed.
    Cold { len: usize, bytes: Box<[u8]> },
}
/// A keyframe without its poses. Dense default animations have thousands of
/// keyframes; as JSON objects each took ~700 bytes (a map node plus two empty
/// arrays), so the fields are kept as values and the rest only when present.
pub(super) struct KeyframeMeta {
    pub time: f64,
    /// `name` when it is text (it is in every received clip). Shared by the
    /// clip's keyframes of the same name (most are "Keyframe").
    pub name: Option<Rc<str>>,
    /// Any other field, except empty `number_poses` and `markers` arrays.
    rest: Option<Box<serde_json::Map<String, Json>>>,
    /// `number_poses`, as the clip's number channels in their original order,
    /// when those channels hold exactly what the keyframe had (see `compile`).
    /// Shared by keyframes with the same list (facial clips repeat one list).
    numbers: Option<Rc<[u32]>>,
    empty_numbers: bool,
    empty_markers: bool,
}
impl KeyframeMeta {
    pub fn emits_event(&self) -> bool {
        self.name.as_deref().is_some_and(|name| name != "Keyframe") || !self.markers().is_empty()
    }
    fn new(
        frame: &serde_json::Map<String, Json>,
        time: f64,
        names: &mut HashMap<String, Rc<str>>,
        numbers: Option<Rc<[u32]>>,
    ) -> Self {
        let mut meta = Self { time, name: None, rest: None, numbers, empty_numbers: false, empty_markers: false };
        let mut rest = serde_json::Map::new();
        for (key, value) in frame {
            match (key.as_str(), value) {
                ("poses" | "time", _) => {}
                ("name", Json::String(name)) => {
                    meta.name = Some(names.entry(name.clone()).or_insert_with(|| name.as_str().into()).clone())
                }
                ("number_poses", _) if meta.numbers.is_some() => {}
                ("number_poses", Json::Array(rows)) if rows.is_empty() => meta.empty_numbers = true,
                ("markers", Json::Array(rows)) if rows.is_empty() => meta.empty_markers = true,
                _ => {
                    rest.insert(key.clone(), value.clone());
                }
            }
        }
        meta.rest = (!rest.is_empty()).then(|| Box::new(rest));
        meta
    }
    pub(super) fn field(&self, key: &str) -> Option<&Json> {
        self.rest.as_ref().and_then(|rest| rest.get(key))
    }
    /// The keyframe's markers (empty when it has none).
    pub fn markers(&self) -> &[Json] {
        self.field("markers").and_then(Json::as_array).map_or(&[], Vec::as_slice)
    }
    /// Compilation already checked paths, values, easing and weights. Duplicate
    /// keys at the same time force raw storage, so only raw rows can contain
    /// the same channel twice within one frame.
    pub fn preview_number_count(&self, authored_layout: bool) -> mlua::Result<usize> {
        if let Some(channels) = &self.numbers {
            return Ok(channels.len());
        }
        let Some(rows) = self.field("number_poses") else { return Ok(0) };
        let rows = rows.as_array().ok_or_else(|| err("invalid animation number_poses"))?;
        if authored_layout { return Ok(rows.len()); }
        let mut seen = std::collections::HashSet::new();
        for row in rows {
            if !seen.insert(&row["path"]) {
                return Err(err("unsupported or duplicate number pose path"));
            }
        }
        Ok(rows.len())
    }
    /// The tree builder advances one node per step. Decode just its current row.
    pub fn number_row(&self, numbers: &[NumberChannel], row: usize) -> Option<Json> {
        let Some(channels) = &self.numbers else {
            return self.field("number_poses")?.as_array()?.get(row).cloned();
        };
        let channel = numbers.get(*channels.get(row)? as usize)?;
        let key = channel.key_at(self.time)?;
        let mut out = serde_json::Map::new();
        out.insert("path".into(), Json::Array(channel.path.iter()
            .map(|name| Json::String(name.to_string())).collect()));
        out.insert("value".into(), Json::from(key.value));
        out.insert("weight".into(), Json::from(key.weight));
        out.insert("easing_style".into(), Json::from(key.style));
        out.insert("easing_direction".into(), Json::from(key.direction));
        Some(Json::Object(out))
    }
    /// The keyframe as its clip JSON had it, without `poses`.
    #[cfg(test)]
    fn json(&self, numbers: &[NumberChannel]) -> Json {
        let mut out = self.rest.as_deref().cloned().unwrap_or_default();
        if let Some(channels) = &self.numbers {
            let rows = (0..channels.len())
                .filter_map(|row| self.number_row(numbers, row))
                .collect();
            out.insert("number_poses".into(), Json::Array(rows));
        }
        out.insert("time".into(), Json::from(self.time));
        if let Some(name) = &self.name {
            out.insert("name".into(), Json::String(name.to_string()));
        }
        if self.empty_numbers {
            out.insert("number_poses".into(), Json::Array(Vec::new()));
        }
        if self.empty_markers {
            out.insert("markers".into(), Json::Array(Vec::new()));
        }
        Json::Object(out)
    }
}
impl std::ops::Deref for Clip {
    type Target = Json;
    fn deref(&self) -> &Json {
        &self.timeline
    }
}
pub(super) struct Channel {
    pub path: Vec<String>,
    keys: Keys,
}
/// A channel's keys. Decoded assets store float32 values, so their keys keep
/// those, by column, and orthonormalize the rotation when sampled, giving the
/// same numbers as orthonormalizing once at load. A channel with any value
/// float32 cannot hold exactly keeps full keys.
enum Keys {
    Narrow(Columns),
    Wide(Box<[Key]>),
}
/// Float32 keys by column: about 20 bytes a key on real clips (49 before the
/// frames and the rotation's third column were dropped, 72 as keys).
/// A key's time is its keyframe's (`times`, shared by the clip's channels), and
/// a column whose every value is the default is not stored.
/// Each column holds a value per key, or one value for all keys when they
/// all have it (`at`).
struct Columns {
    times: Rc<[f64]>,
    frames: Frames,
    /// The authored rotation's first two columns, row by row (`m[0], m[1],
    /// m[3], m[4], m[6], m[7]` of the row-major matrix), before
    /// orthonormalizing: `orthonormalize` reads only those, and makes the
    /// third column from them.
    rotation: Box<[[f32; 6]]>,
    /// `None`: every position is +0.
    position: Option<Box<[[f32; 3]]>>,
    /// `None`: every weight is 1.
    weight: Option<Box<[f32]>>,
    /// `None`: every mask weight is +0.
    mask_weight: Option<Box<[f32]>>,
    /// `style | direction << 4`; `None`: all 0.
    easing: Option<Box<[u8]>>,
}
/// The keyframe index of each key, in order. Most channels of a dense clip
/// have a key in every keyframe of a run, so those keep only the run.
enum Frames {
    /// Keys at keyframes `start`, `start + 1`, ..., `start + len - 1`.
    Run { start: u32, len: u32 },
    Short(Box<[u16]>),
    Long(Box<[u32]>),
}
impl Frames {
    fn new(frames: &[u32]) -> Self {
        let start = frames.first().copied().unwrap_or(0);
        if frames.iter().enumerate().all(|(i, f)| u64::from(*f) == u64::from(start) + i as u64) {
            return Self::Run { start, len: frames.len() as u32 };
        }
        match frames.iter().map(|f| u16::try_from(*f)).collect::<Result<Box<[u16]>, _>>() {
            Ok(short) => Self::Short(short),
            Err(_) => Self::Long(frames.into()),
        }
    }
    fn len(&self) -> usize {
        match self {
            Self::Run { len, .. } => *len as usize,
            Self::Short(frames) => frames.len(),
            Self::Long(frames) => frames.len(),
        }
    }
    fn get(&self, index: usize) -> Option<u32> {
        match self {
            Self::Run { start, len } => (index < *len as usize).then(|| start + index as u32),
            Self::Short(frames) => frames.get(index).map(|f| u32::from(*f)),
            Self::Long(frames) => frames.get(index).copied(),
        }
    }
    /// The number of leading keys for which `pred` holds (as `partition_point`).
    fn partition_point(&self, pred: impl Fn(u32) -> bool) -> usize {
        match self {
            Self::Run { start, len } => {
                let (mut low, mut high) = (0usize, *len as usize);
                while low < high {
                    let mid = low + (high - low) / 2;
                    if pred(start + mid as u32) {
                        low = mid + 1;
                    } else {
                        high = mid;
                    }
                }
                low
            }
            Self::Short(frames) => frames.partition_point(|f| pred(u32::from(*f))),
            Self::Long(frames) => frames.partition_point(|f| pred(*f)),
        }
    }
    fn find(&self, frame: usize) -> Option<usize> {
        match self {
            Self::Run { start, len } => frame
                .checked_sub(*start as usize)
                .filter(|index| *index < *len as usize),
            Self::Short(frames) => frames.binary_search_by_key(&frame, |f| usize::from(*f)).ok(),
            Self::Long(frames) => frames.binary_search_by_key(&frame, |f| *f as usize).ok(),
        }
    }
}
/// The full authored matrix from its first two columns; the third is left 0,
/// as `orthonormalize` never reads it.
fn authored_rotation(columns: [f32; 6]) -> [f64; 9] {
    let [a, b, c, d, e, f] = columns.map(f64::from);
    [a, b, 0., c, d, 0., e, f, 0.]
}
impl Columns {
    fn key(&self, index: usize) -> Option<Key> {
        let frame_index = self.frames.get(index)?;
        let easing = self.easing.as_ref().map_or(0, |e| at(e, index));
        Some(Key {
            time: self.times[frame_index as usize],
            frame: KeyFrame {
                position: self.position.as_ref().map_or([0.; 3], |p| at(p, index).map(f64::from)),
                // Succeeded on this same input when the clip was compiled
                // (`Keys::pack` keeps no other).
                rotation: orthonormalize(authored_rotation(at(&self.rotation, index)))?,
            },
            weight: self.weight.as_ref().map_or(1., |w| f64::from(at(w, index))),
            mask_weight: self.mask_weight.as_ref().map_or(0., |w| f64::from(at(w, index))),
            frame_index,
            style: easing & 15,
            direction: easing >> 4,
        })
    }
}
/// `value` as the float32 that holds it exactly, if one does. Not `value as
/// f32` alone: the VM thread runs with flush-to-zero on (as Roblox's Luau
/// does), so that turns a float32 subnormal into 0. Authored poses carry such
/// values (position noise like -4.2e-40), and one sent a whole channel to
/// 128-byte keys. Widening a subnormal back is exact (denormal inputs are not
/// flushed).
fn narrow(value: f64) -> Option<f32> {
    let single = value as f32;
    if f64::from(single) == value {
        return Some(single);
    }
    // Float32 subnormals are the multiples of 2^-149 below 2^-126; scaling by
    // a power of two is exact in float64.
    let scaled = value.abs() * 2f64.powi(149);
    (value.abs() < f64::from(f32::MIN_POSITIVE) && scaled.fract() == 0. && scaled >= 1.)
        .then(|| f32::from_bits(u32::from(value.is_sign_negative()) << 31 | scaled as u32))
}
fn f32_exact(value: f64) -> bool {
    narrow(value).is_some()
}
/// `value` as float32, exactly when `f32_exact(value)`.
fn to_f32(value: f64) -> f32 {
    narrow(value).unwrap_or(value as f32)
}
fn narrow_rotation(authored: &[f64; 9]) -> [f32; 6] {
    [0, 1, 3, 4, 6, 7].map(|i| to_f32(authored[i]))
}
/// A column, unless every value is `default` (compared by bits); a single
/// value when every value is the same (see `at`).
fn column<T: Copy, const N: usize>(values: &[[T; N]], default: [u32; N], bits: impl Fn(T) -> u32) -> Option<Box<[[T; N]]>> {
    values
        .iter()
        .any(|v| v.iter().zip(default).any(|(x, d)| bits(*x) != d))
        .then(|| constant_or_all(values, |v| v.map(&bits)))
}
/// `[v]` when every value has the bits of the first, else all of them.
fn constant_or_all<T: Copy, B: PartialEq>(values: &[T], bits: impl Fn(T) -> B) -> Box<[T]> {
    match values.first() {
        Some(first) if values.iter().all(|v| bits(*v) == bits(*first)) => Box::new([*first]),
        _ => values.into(),
    }
}
/// Value `index` of a column of one value per key, or of a single value for all.
fn at<T: Copy>(column: &[T], index: usize) -> T {
    column[if column.len() == 1 { 0 } else { index }]
}
impl Keys {
    fn pack(keys: Vec<(Key, [f64; 9])>, times: &Rc<[f64]>) -> Self {
        let narrow = keys.iter().all(|(key, authored)| {
            key.frame.position.iter().chain(authored).all(|v| f32_exact(*v))
                && f32_exact(key.weight)
                && f32_exact(key.mask_weight)
                && key.style < 16
                && key.direction < 16
                && times.get(key.frame_index as usize).is_some_and(|t| t.to_bits() == key.time.to_bits())
                // What `Columns::key` will give back: the same rotation
                // from the two columns it keeps.
                && orthonormalize(authored_rotation(narrow_rotation(authored)))
                    .is_some_and(|r| r.iter().zip(key.frame.rotation).all(|(a, b)| a.to_bits() == b.to_bits()))
        });
        if !narrow {
            // Collected from a borrowing iterator: collecting `into_iter()` reuses
            // the 200-byte-per-key source buffer for 128-byte keys.
            return Self::Wide(keys.iter().map(|(key, _)| key.clone()).collect());
        }
        let position: Vec<[f32; 3]> = keys.iter().map(|(k, _)| k.frame.position.map(to_f32)).collect();
        let weight: Vec<[f32; 1]> = keys.iter().map(|(k, _)| [to_f32(k.weight)]).collect();
        let mask: Vec<[f32; 1]> = keys.iter().map(|(k, _)| [to_f32(k.mask_weight)]).collect();
        let easing: Vec<u8> = keys.iter().map(|(k, _)| k.style | k.direction << 4).collect();
        Self::Narrow(Columns {
            times: times.clone(),
            frames: Frames::new(&keys.iter().map(|(k, _)| k.frame_index).collect::<Vec<_>>()),
            rotation: constant_or_all(
                &keys.iter().map(|(_, authored)| narrow_rotation(authored)).collect::<Vec<_>>(),
                |r| r.map(f32::to_bits),
            ),
            position: column(&position, [0; 3], f32::to_bits),
            weight: column(&weight, [1f32.to_bits()], f32::to_bits).map(|w| w.iter().map(|[v]| *v).collect()),
            mask_weight: column(&mask, [0], f32::to_bits).map(|w| w.iter().map(|[v]| *v).collect()),
            easing: easing.iter().any(|e| *e != 0).then(|| constant_or_all(&easing, |e| e)),
        })
    }
    fn len(&self) -> usize {
        match self {
            Self::Narrow(keys) => keys.frames.len(),
            Self::Wide(keys) => keys.len(),
        }
    }
    fn get(&self, index: usize) -> Option<Key> {
        match self {
            Self::Narrow(keys) => keys.key(index),
            Self::Wide(keys) => keys.get(index).cloned(),
        }
    }
    /// Keys at or before `time`.
    fn count_until(&self, time: f64) -> usize {
        match self {
            Self::Narrow(keys) => keys.frames.partition_point(|f| keys.times[f as usize] <= time),
            Self::Wide(keys) => keys.partition_point(|k| k.time <= time),
        }
    }
    fn find_frame(&self, frame_index: usize) -> Option<usize> {
        match self {
            Self::Narrow(keys) => keys.frames.find(frame_index),
            Self::Wide(keys) => keys.binary_search_by_key(&frame_index, |k| k.frame_index as usize).ok(),
        }
    }
}
/// One pose sample. Default animations hold tens of thousands of these for
/// the whole session, so it keeps just the pose components (a `CFrameValue`
/// carries its source JSON) and small integer fields: 128 bytes, not 176.
#[derive(Clone)]
pub(super) struct Key {
    time: f64,
    pub frame: KeyFrame,
    pub weight: f64,
    pub mask_weight: f64,
    frame_index: u32,
    pub style: u8,
    pub direction: u8,
}
#[derive(Clone)]
pub(super) struct KeyFrame {
    pub position: [f64; 3],
    pub rotation: [f64; 9],
}
impl KeyFrame {
    fn value(&self) -> CFrameValue {
        CFrameValue::new(self.position, self.rotation)
    }
}
pub(super) struct NumberChannel {
    // A channel's property name is shared with the mix and ownership
    // tables on every frame, even when the control value is constant.
    pub path: Box<[Rc<str>]>,
    pub binds_face_float: bool,
    keys: NumberKeys,
}
impl NumberChannel {
    fn new(path: Vec<String>, keys: NumberKeys) -> Self {
        // Keep unknown channels editable, but never use their names as
        // arbitrary instance properties. Cold clips use this constructor too.
        let binds_face_float = path.last().is_some_and(|key| crate::rust_host::world::face_channel(key));
        Self { path: path.into_iter().map(Rc::from).collect(), binds_face_float, keys }
    }
}
struct NumberKey {
    time: f64,
    frame: u32,
    value: f64,
    weight: f64,
    style: i32,
    direction: i32,
}
/// Facial channels share the timeline and store constant columns once.
struct NumberKeys {
    times: Rc<[f64]>,
    frames: Frames,
    values: Box<[f64]>,
    /// `None`: every weight is 1.
    weights: Option<Box<[f64]>>,
    /// `style | direction << 4`; `None`: all 0.
    easing: Option<Box<[u8]>>,
}
impl NumberKeys {
    /// Keys whose time is their keyframe's and whose easing is a Pose enum
    /// value (`compile` makes no others).
    fn pack(keys: &[NumberKey], times: &Rc<[f64]>) -> Self {
        // Check for a constant before allocating, then fill the final slice directly.
        fn pack_column<T: Copy, B: PartialEq>(
            keys: &[NumberKey],
            read: impl Fn(&NumberKey) -> T,
            bits: impl Fn(T) -> B,
            default: Option<B>,
        ) -> Option<Box<[T]>> {
            let first = read(keys.first()?);
            let initial = bits(first);
            if keys[1..].iter().any(|k| bits(read(k)) != initial) {
                Some(keys.iter().map(read).collect())
            } else if default.as_ref() == Some(&initial) {
                None
            } else {
                Some(Box::new([first]))
            }
        }
        let easing = |key: &NumberKey| {
            debug_assert_eq!(times[key.frame as usize].to_bits(), key.time.to_bits());
            debug_assert!((0..16).contains(&key.style) && (0..16).contains(&key.direction));
            key.style as u8 | (key.direction as u8) << 4
        };
        Self {
            times: times.clone(),
            frames: Frames::new(&keys.iter().map(|k| k.frame).collect::<Vec<_>>()),
            values: pack_column(keys, |k| k.value, f64::to_bits, None).unwrap_or_default(),
            weights: pack_column(keys, |k| k.weight, f64::to_bits, Some(1f64.to_bits())),
            easing: pack_column(keys, easing, |e| e, Some(0)),
        }
    }
    fn get(&self, index: usize) -> Option<NumberKey> {
        let frame = self.frames.get(index)?;
        let easing = self.easing.as_ref().map_or(0, |e| at(e, index));
        Some(NumberKey {
            time: self.times[frame as usize],
            frame,
            value: at(&self.values, index),
            weight: self.weights.as_ref().map_or(1., |w| at(w, index)),
            style: i32::from(easing & 15),
            direction: i32::from(easing >> 4),
        })
    }
}

/// One copy of each distinct `rig_data` among this thread's live clips.
fn shared_rig_data(rigs: &[Json]) -> Rc<[Json]> {
    thread_local! {
        static RIGS: std::cell::RefCell<Vec<std::rc::Weak<[Json]>>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    RIGS.with(|cache| {
        let mut cache = cache.borrow_mut();
        cache.retain(|weak| weak.strong_count() > 0);
        if let Some(shared) = cache.iter().filter_map(std::rc::Weak::upgrade).find(|shared| **shared == *rigs) {
            return shared;
        }
        let shared: Rc<[Json]> = rigs.into();
        if cache.len() < 64 {
            cache.push(Rc::downgrade(&shared));
        }
        shared
    })
}

fn optional_array<'a>(value: &'a Json, key: &str) -> mlua::Result<&'a [Json]> {
    match value.get(key) {
        None => Ok(&[]),
        Some(Json::Array(rows)) => Ok(rows),
        _ => Err(err(format!("invalid animation {key}"))),
    }
}

fn number(value: &Json, default: f64) -> mlua::Result<f64> {
    if value.is_null() {
        return Ok(default);
    }
    value
        .as_f64()
        .filter(|n| n.is_finite())
        .ok_or_else(|| err("invalid pose number"))
}
fn enumeration(value: &Json, default: i32, max: i32) -> mlua::Result<i32> {
    if value.is_null() {
        return Ok(default);
    }
    value
        .as_i64()
        .filter(|n| (0..=max as i64).contains(n))
        .map(|n| n as i32)
        .ok_or_else(|| err("invalid pose easing enum"))
}
fn array<const N: usize>(value: &Json) -> mlua::Result<[f64; N]> {
    let values = value
        .as_array()
        .filter(|a| a.len() == N)
        .ok_or_else(|| err("invalid pose frame shape"))?;
    let mut out = [0.; N];
    for (dst, src) in out.iter_mut().zip(values) {
        *dst = number(src, f64::NAN)?;
    }
    if out
        .iter()
        .any(|v| !v.is_finite() || v.abs() > f32::MAX as f64)
    {
        return Err(err("pose frame must be finite"));
    }
    Ok(out)
}
/// A keyframe's rows: its JSON array, or, in a clip from this runtime's loader,
/// packed rows expanded one at a time into the JSON rows they were.
fn each_row(
    frame: &Json,
    key: &str,
    paths: Option<&[Json]>,
    mut row: impl FnMut(&Json) -> mlua::Result<()>,
) -> mlua::Result<()> {
    if let (Some(paths), Some(Json::String(text))) = (paths, frame.get(key)) {
        let invalid = || err(format!("invalid animation {key}"));
        let rows: Box<dyn Iterator<Item = Option<Json>>> = if key == "poses" {
            Box::new(animation_codec::packed::expand_poses(text, paths).ok_or_else(invalid)?)
        } else {
            Box::new(animation_codec::packed::expand_numbers(text, paths).ok_or_else(invalid)?)
        };
        for value in rows {
            row(&value.ok_or_else(invalid)?)?;
        }
        return Ok(());
    }
    optional_array(frame, key)?.iter().try_for_each(row)
}

impl Clip {
    #[cfg(test)]
    pub fn compile(input: &Json) -> mlua::Result<Self> {
        Self::compile_loaded(input, false)
    }
    /// `loaded`: the clip came from this runtime's loader and may hold packed
    /// rows (`animation_codec::packed`). Packed or not, each row is checked
    /// and compiled the same way.
    pub fn compile_loaded(input: &Json, loaded: bool) -> mlua::Result<Self> {
        Self::compile_preview(input, loaded, false)
    }
    pub fn compile_preview(input: &Json, loaded: bool, local: bool) -> mlua::Result<Self> {
        let table: Option<&[Json]> = match input.get(animation_codec::packed::PATHS) {
            _ if !loaded => None,
            None => Some(&[]),
            Some(Json::Array(paths)) => Some(paths),
            Some(_) => return Err(err("invalid animation pose paths")),
        };
        #[derive(Default)]
        struct BodyKeys {
            id: usize,
            last_row: usize,
            samples: Vec<(Key, [f64; 9])>,
            displaced: Vec<Key>,
        }
        let mut channels: BTreeMap<Vec<String>, BodyKeys> = BTreeMap::new();
        let mut authored_rows = Vec::new();
        let mut repeated = Vec::new();
        let mut corrections = Vec::new();
        let mut originals = Vec::new();
        // Store one path per channel, not one owned copy per facial sample.
        let mut numbers: BTreeMap<Vec<String>, (usize, Vec<NumberKey>)> = BTreeMap::new();
        let mut number_paths = Vec::new();
        let mut replaced = Vec::new();
        let mut count = 0usize;
        let mut times = Vec::new();
        for (frame_index, frame) in input["keyframes"]
            .as_array()
            .ok_or_else(|| err("invalid animation keyframes"))?
            .iter()
            .enumerate()
        {
            let time = frame["time"]
                .as_f64()
                .ok_or_else(|| err("invalid animation time"))?;
            times.push(time);
            each_row(frame, "poses", table, |pose| {
                count += 1;
                if count > 65_536 {
                    return Err(err("animation pose sample limit exceeded"));
                }
                let path = pose["path"]
                    .as_array()
                    .filter(|p| !p.is_empty() && p.len() <= 64)
                    .ok_or_else(|| err("invalid pose path"))?
                    .iter()
                    .map(|name| {
                        name.as_str()
                            .filter(|s| s.len() <= 256)
                            .map(str::to_owned)
                            .ok_or_else(|| err("invalid pose name"))
                    })
                    .collect::<mlua::Result<Vec<_>>>()?;
                if !channels.contains_key(&path) && channels.len() >= 4096 {
                    return Err(err("animation channel limit exceeded"));
                }
                let position = array::<3>(&pose["position"])?;
                // Authored rotations drift from orthonormal (float storage,
                // tools); Roblox plays them, so re-orthonormalize instead of
                // rejecting the whole animation.
                let authored = array::<9>(&pose["rotation"])?;
                let rotation = orthonormalize(authored)
                    .ok_or_else(|| err("pose rotation must be orthonormal"))?;
                let r = rotation;
                if r[0] * (r[4] * r[8] - r[5] * r[7]) - r[1] * (r[3] * r[8] - r[5] * r[6])
                    + r[2] * (r[3] * r[7] - r[4] * r[6])
                    < 0.
                {
                    return Err(err("pose rotation must be right handed"));
                }
                let raw_weight = number(&pose["weight"], 1.)?;
                let weight = raw_weight.clamp(0., 1.);
                let key = Key {
                    frame_index: u32::try_from(frame_index)
                        .map_err(|_| err("animation keyframe limit exceeded"))?,
                    time,
                    frame: KeyFrame { position, rotation },
                    weight,
                    mask_weight: number(&pose["mask_weight"], 0.)?,
                    // `enumeration` bounds these to 0..=5 and 0..=2.
                    style: enumeration(&pose["easing_style"], 0, 5)? as u8,
                    direction: enumeration(&pose["easing_direction"], 0, 2)? as u8,
                };
                let id = channels.len();
                let body = channels.entry(path).or_insert_with(|| BodyKeys { id, ..Default::default() });
                let row = authored_rows.len();
                if local {
                    let frame = u16::try_from(frame_index).map_err(|_| err("animation keyframe limit exceeded"))?;
                    authored_rows.push((frame, body.id as u16));
                    let start = originals.len();
                    let mut mask = 0u16;
                    for (i, (raw, normalized)) in authored.into_iter().zip(rotation)
                        .chain([(raw_weight, weight)]).enumerate()
                    {
                        if raw.to_bits() != normalized.to_bits() {
                            mask |= 1 << i;
                            originals.push(raw);
                        }
                    }
                    if mask != 0 {
                        // At most 65,536 rows and ten components per row.
                        corrections.push((row as u16, mask, start as u32));
                    }
                }
                let keys = &mut body.samples;
                // Roblox keeps the later of two keys at the same time and
                // orders keyframes by time.
                match keys.binary_search_by(|(k, _)| k.time.partial_cmp(&time).unwrap_or(std::cmp::Ordering::Less)) {
                    Ok(index) => {
                        let (old, _) = std::mem::replace(&mut keys[index], (key, authored));
                        if old.frame_index != frame_index as u32 {
                            body.displaced.push(old);
                        } else if local {
                            repeated.push((body.last_row, old));
                        }
                    }
                    Err(index) => keys.insert(index, (key, authored)),
                }
                body.last_row = row;
                Ok(())
            })?;
            let mut frame_numbers = Vec::new();
            replaced.push(false);
            each_row(frame, "number_poses", table, |number_pose| {
                count += 1;
                if count > 65_536 {
                    return Err(err("animation pose sample limit exceeded"));
                }
                let path = number_pose["path"]
                    .as_array()
                    .filter(|p| !p.is_empty() && p.len() <= 64)
                    .ok_or_else(|| err("invalid number pose path"))?
                    .iter()
                    .map(|name| {
                        name.as_str()
                            .filter(|s| s.len() <= 256)
                            .map(str::to_owned)
                            .ok_or_else(|| err("invalid number pose name"))
                    })
                    .collect::<mlua::Result<Vec<_>>>()?;
                if path.len() < 3
                    || path[path.len() - 2] != "FaceControls"
                    || path[path.len() - 3] != "Head"
                {
                    return Err(err("unsupported number pose path"));
                }
                if !numbers.contains_key(&path) && numbers.len() >= 4096 {
                    return Err(err("animation channel limit exceeded"));
                }
                let weight = number(&number_pose["weight"], 1.)?;
                if !(0. ..=1.).contains(&weight) {
                    return Err(err("number pose weight must be in 0..1"));
                }
                let key = NumberKey {
                    time,
                    frame: u32::try_from(frame_index).map_err(|_| err("animation keyframe limit exceeded"))?,
                    value: number(&number_pose["value"], 0.)?,
                    weight,
                    style: enumeration(&number_pose["easing_style"], 0, 5)?,
                    direction: enumeration(&number_pose["easing_direction"], 0, 2)?,
                };
                let next = numbers.len();
                let (id, keys) = numbers.entry(path).or_insert_with(|| (next, Vec::new()));
                frame_numbers.push(*id as u32);
                match keys.binary_search_by(|k| k.time.partial_cmp(&time).unwrap_or(std::cmp::Ordering::Less)) {
                    Ok(index) => {
                        replaced[keys[index].frame as usize] = true;
                        replaced[frame_index] = true;
                        keys[index] = key;
                    }
                    Err(index) => keys.insert(index, key),
                }
                Ok(())
            })?;
            number_paths.push(frame_numbers);
        }
        // Keep timeline metadata without first cloning every numeric pose.
        let timeline = Json::Object(
            input
                .as_object()
                .ok_or_else(|| err("invalid animation clip"))?
                .iter()
                .filter(|(key, value)| {
                    key.as_str() != "keyframes"
                        && !(key.as_str() == "rig_data" && value.is_array())
                        && !(table.is_some()
                            && [animation_codec::CURVE_TREE, animation_codec::packed::PATHS, crate::animation_assets::PLAIN_LEN].contains(&key.as_str()))
                })
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        );
        let rig_data = match input.get("rig_data") {
            Some(Json::Array(rigs)) => Some(shared_rig_data(rigs)),
            _ => None,
        };
        // Remap first-seen IDs to the sorted channel order used by PoseData.
        let mut sorted = vec![0u32; numbers.len()];
        for (index, (id, _)) in numbers.values().enumerate() {
            sorted[*id] = index as u32;
        }
        let mut names = HashMap::new();
        let mut lists: HashMap<Vec<u32>, Rc<[u32]>> = HashMap::new();
        let mut keyframes = Vec::with_capacity(times.len());
        for (i, mut ids) in number_paths.into_iter().enumerate() {
            let fields = input["keyframes"][i].as_object().ok_or_else(|| err("invalid animation keyframe"))?;
            // Only frames sharing a replaced key need the original rows.
            let channels = if replaced[i] || ids.is_empty() {
                None
            } else {
                for id in &mut ids {
                    *id = sorted[*id as usize];
                }
                Some(match lists.get(&ids) {
                    Some(shared) => shared.clone(),
                    None => lists.entry(ids.clone()).or_insert_with(|| ids.into()).clone(),
                })
            };
            let mut meta = KeyframeMeta::new(fields, times[i], &mut names, channels);
            if let (Some(table), Some(rest)) = (table, meta.rest.as_mut()) {
                if let Some(Json::String(text)) = rest.get("number_poses") {
                    let rows = animation_codec::packed::expand_numbers(text, table)
                        .and_then(|rows| rows.collect::<Option<Vec<_>>>())
                        .ok_or_else(|| err("invalid animation number_poses"))?;
                    rest.insert("number_poses".into(), Json::Array(rows));
                }
            }
            keyframes.push(meta);
        }
        let emits = KeyframeMeta::emits_event;
        let events = keyframes.iter().filter(|f| emits(f)).count();
        let event_indices = (events <= keyframes.len() / 2).then(|| {
            let mut indices = Vec::with_capacity(events);
            for (i, f) in keyframes.iter().enumerate() {
                if emits(f) { indices.push(i as u32); }
            }
            indices.into_boxed_slice()
        });
        let times: Rc<[f64]> = times.into();
        let mut preview_keys = Vec::new();
        if local {
            let mut ids = vec![0u16; channels.len()];
            for (index, body) in channels.values().enumerate() {
                ids[body.id] = index as u16;
            }
            for (_, id) in &mut authored_rows {
                *id = ids[*id as usize];
            }
            repeated.sort_unstable_by_key(|(row, _)| *row);
        }
        let poses = PoseData {
            channels: channels
                .into_iter()
                .enumerate()
                .map(|(index, (path, body))| {
                    preview_keys.extend(body.displaced.into_iter().map(|key| (index as u32, key)));
                    Channel { path, keys: Keys::pack(body.samples, &times) }
                })
                .collect(),
            numbers: numbers
                .into_iter()
                .map(|(path, (_, keys))| NumberChannel::new(path, NumberKeys::pack(&keys, &times)))
                .collect(),
        };
        Ok(Self {
            curves: None,
            local_attributes: false,
            timeline,
            rig_data,
            keyframes,
            event_indices,
            preview_keys: preview_keys.into_boxed_slice(),
            authored_rows: authored_rows.into_boxed_slice(),
            repeated: repeated.into_boxed_slice(),
            corrections: corrections.into_boxed_slice(),
            originals: originals.into_boxed_slice(),
            times,
            poses: RefCell::new(Poses::Hot(poses)),
            last_used: Cell::new(f64::NEG_INFINITY),
            storage: Cell::new(None),
        })
    }
}

impl Clip {
    pub fn sample_joint(&self, index:usize, channel:&Channel, time:f64) -> mlua::Result<(CFrameValue,f64)> {
        match &self.curves {
            Some(curves) => Ok((curves.joint(index,time)?,1.)),
            None => channel.sample(time),
        }
    }
    pub fn sample_number(&self, index:usize, channel:&NumberChannel, time:f64) -> mlua::Result<(f64,f64)> {
        match &self.curves {
            Some(curves) => Ok((curves.number(index,time),1.)),
            None => channel.sample(time),
        }
    }
    pub fn keyframes(&self) -> &[KeyframeMeta] {
        &self.keyframes
    }
    pub fn event_indices(&self) -> Option<&[u32]> {
        self.event_indices.as_deref()
    }
    /// Only preview builds need this transpose. Loaded clips have at most
    /// 20,000 frames and 4,096 channels. Keep dense clips allocation-free.
    pub fn sparse_preview(&self) -> Option<Vec<(u16,u16)>> {
        let poses = self.poses();
        let frames = self.keyframes.len();
        let visits = frames * poses.channels.len();
        if visits < 4096 || frames > u16::MAX as usize { return None; }
        let count = self.preview_keys.len()
            + poses.channels.iter().map(|c| c.keys.len()).sum::<usize>();
        if count > visits / 8 { return None; }
        let mut rows = Vec::with_capacity(count);
        for (id, channel) in poses.channels.iter().enumerate() {
            match &channel.keys {
                Keys::Narrow(keys) => rows.extend((0..keys.frames.len())
                    .map(|i| (keys.frames.get(i).unwrap() as u16, id as u16))),
                Keys::Wide(keys) => rows.extend(keys.iter().map(|k| (k.frame_index as u16, id as u16))),
            }
        }
        rows.extend(self.preview_keys.iter().map(|(id,k)| (k.frame_index as u16, *id as u16)));
        // Lexical channel order ensures parents precede children even when
        // a later key at the same time displaced the original parent.
        rows.sort_unstable();
        Some(rows)
    }
    pub fn restore_authored_values(&self, row: usize, key: &mut Key) {
        let Ok(index) = self.corrections.binary_search_by_key(&row, |&(r, _, _)| usize::from(r))
            else { return };
        let (_, mask, start) = self.corrections[index];
        let mut offset = start as usize;
        for (i, value) in key.frame.rotation.iter_mut().chain([&mut key.weight]).enumerate() {
            if mask & (1 << i) != 0 {
                *value = self.originals[offset];
                offset += 1;
            }
        }
    }
    pub fn repeated_key(&self, row: usize) -> Option<Key> {
        let index = self.repeated.binary_search_by_key(&row, |(i, _)| *i).ok()?;
        Some(self.repeated[index].1.clone())
    }
    pub fn displaced_key(&self, channel: usize, frame: usize) -> Option<Key> {
        let index = self.preview_keys.binary_search_by_key(
            &(channel, frame),
            |(id, key)| (*id as usize, key.frame_index as usize),
        ).ok()?;
        Some(self.preview_keys[index].1.clone())
    }
    /// Keyframe `index` as the clip JSON had it, without `poses`.
    #[cfg(test)]
    pub fn keyframe_json(&self, index: usize) -> Option<Json> {
        let frame = self.keyframes.get(index)?;
        Some(match frame.numbers {
            Some(_) => frame.json(&self.poses().numbers),
            None => frame.json(&[]),
        })
    }
    /// The clip's `rig_data` rows (none when it has none). Err when the clip
    /// has a `rig_data` field that is not an array.
    pub fn rig_data(&self) -> mlua::Result<&[Json]> {
        match &self.rig_data {
            Some(rigs) => Ok(rigs),
            None => optional_array(&self.timeline, "rig_data"),
        }
    }
    /// The pose channels, unpacked first if the clip went cold.
    pub fn poses(&self) -> Ref<'_, PoseData> {
        if matches!(*self.poses.borrow(), Poses::Cold { .. }) {
            let mut poses = self.poses.borrow_mut();
            if let Poses::Cold { len, bytes } = &*poses {
                // Checked when it was packed: it gives back exactly these channels.
                let data = cold::decode(bytes, *len, &self.times).expect("a packed animation clip unpacks");
                *poses = Poses::Hot(data);
                self.storage.set(None);
            }
        }
        Ref::map(self.poses.borrow(), |poses| match poses {
            Poses::Hot(data) => data,
            Poses::Cold { .. } => unreachable!("unpacked above"),
        })
    }
    /// Notes that the clip is in use at playback clock `now`.
    pub fn touch(&self, now: f64) {
        // An immutable clip that failed the packing check cannot become
        // more compressible by playing it again.
        if self.last_used.get() != f64::INFINITY {
            self.last_used.set(now);
        }
    }
    /// Packs the channels of a clip not in use since `now - idle` (bytes of
    /// columns become a few compressed bytes). Reading it again unpacks it,
    /// with the same values, so this changes no result. Returns true if it
    /// packed the clip.
    pub fn sweep(&self, now: f64, idle: f64) -> bool {
        if now - self.last_used.get() < idle {
            return false;
        }
        let Ok(mut poses) = self.poses.try_borrow_mut() else {
            return false;
        };
        let Poses::Hot(data) = &*poses else {
            return false;
        };
        match cold::pack(data, &self.times) {
            Some((len, bytes)) => {
                *poses = Poses::Cold { len, bytes };
                self.storage.set(None);
                true
            }
            None => {
                // Not worth it or not exact: keep it as it is, and don't retry.
                self.last_used.set(f64::INFINITY);
                false
            }
        }
    }
    /// For memory diagnostics: (cold, bytes of channels as encoded, packed
    /// bytes when cold, keyframes, timeline JSON bytes).
    pub fn diagnostics(&self) -> (bool, usize, usize, usize, usize) {
        let timeline = serde_json::to_vec(&self.timeline).map_or(0, |v| v.len());
        match &*self.poses.borrow() {
            Poses::Cold { len, bytes } => (true, *len, bytes.len(), self.keyframes.len(), timeline),
            Poses::Hot(data) => (false, cold::encoded_len(data), 0, self.keyframes.len(), timeline),
        }
    }
    /// For memory diagnostics: (channels, wide channels, narrow keys, wide
    /// keys, number channels), when hot.
    pub fn channel_diagnostics(&self) -> Option<[usize; 5]> {
        let poses = self.poses.borrow();
        let Poses::Hot(data) = &*poses else { return None };
        let mut out = [data.channels.len(), 0, 0, 0, data.numbers.len()];
        for channel in &data.channels {
            match &channel.keys {
                Keys::Narrow(c) => out[2] += c.frames.len(),
                Keys::Wide(k) => {
                    out[1] += 1;
                    out[3] += k.len();
                }
            }
        }
        Some(out)
    }
    #[cfg(test)]
    pub fn is_cold(&self) -> bool {
        matches!(*self.poses.borrow(), Poses::Cold { .. })
    }
}
impl NumberChannel {
    fn key_at(&self, time: f64) -> Option<NumberKey> {
        let keys = &self.keys;
        let index = keys.frames.partition_point(|f| keys.times[f as usize] < time);
        keys.get(index).filter(|key| key.time == time)
    }
}

impl Channel {
    pub fn key_at_frame(&self, frame_index: usize) -> Option<Key> {
        self.keys.find_frame(frame_index).and_then(|index| self.keys.get(index))
    }
    #[cfg(test)]
    pub fn key_count(&self) -> usize {
        self.keys.len()
    }
    pub fn sample(&self, time: f64) -> mlua::Result<(CFrameValue, f64)> {
        let end = self.keys.count_until(time);
        let a = self
            .keys
            .get(end.saturating_sub(1))
            .ok_or_else(|| err("animation channel has no keys"))?;
        let Some(b) = self.keys.get(end).filter(|_| end > 0) else {
            return Ok((a.frame.value(), a.weight));
        };
        let t = ((time - a.time) / (b.time - a.time)).clamp(0., 1.);
        let eased = pose_ease(i32::from(a.style), i32::from(a.direction), t);
        Ok((
            CFrameValue::new(
                std::array::from_fn(|i| {
                    a.frame.position[i] + (b.frame.position[i] - a.frame.position[i]) * eased
                }),
                cframe::slerp(a.frame.rotation, b.frame.rotation, eased)?,
            ),
            (a.weight + (b.weight - a.weight) * t).clamp(0., 1.),
        ))
    }
}

impl NumberChannel {
    pub fn sample(&self, time: f64) -> mlua::Result<(f64, f64)> {
        let keys = &self.keys;
        let end = keys.frames.partition_point(|f| keys.times[f as usize] <= time);
        let a = keys.get(end.saturating_sub(1)).ok_or_else(|| err("animation channel has no keys"))?;
        let Some(b) = keys.get(end).filter(|_| end > 0) else {
            return Ok((a.value.clamp(0., 1.), a.weight));
        };
        let t = ((time - a.time) / (b.time - a.time)).clamp(0., 1.);
        let eased = pose_ease(a.style, a.direction, t);
        Ok((
            (a.value + (b.value - a.value) * eased).clamp(0., 1.),
            (a.weight + (b.weight - a.weight) * t).clamp(0., 1.),
        ))
    }
}

fn pose_ease(style: i32, direction: i32, t: f64) -> f64 {
    if t <= 0. || t >= 1. {
        return t;
    }
    match style {
        0 => t,
        // Constant holds the earlier sample until the next key.
        1 => 0.,
        // Legacy Pose directions are reversed relative to TweenService.
        2 => super::ease(
            7,
            if direction < 2 {
                1 - direction
            } else {
                direction
            },
            t,
        ),
        3 => super::ease(
            10,
            if direction < 2 {
                1 - direction
            } else {
                direction
            },
            t,
        ),
        4 => super::ease(
            6,
            if direction < 2 {
                1 - direction
            } else {
                direction
            },
            t,
        ),
        _ => super::ease(10, direction, t),
    }
}

#[cfg(test)]
#[path = "animation_clip_tests.rs"]
mod tests;

/// Gram-Schmidt on the columns of a row-major 3x3 rotation; None when the
/// matrix is degenerate (zero or parallel columns, NaN).
fn orthonormalize(m: [f64; 9]) -> Option<[f64; 9]> {
    let col = |c: usize| [m[c], m[3 + c], m[6 + c]];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let norm = |a: [f64; 3]| {
        let l = dot(a, a).sqrt();
        (l.is_finite() && l > 1e-6).then(|| [a[0] / l, a[1] / l, a[2] / l])
    };
    let x = norm(col(0))?;
    let y0 = col(1);
    let d = dot(x, y0);
    let y = norm([y0[0] - d * x[0], y0[1] - d * x[1], y0[2] - d * x[2]])?;
    let z = [x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0]];
    Some([x[0], y[0], z[0], x[1], y[1], z[1], x[2], y[2], z[2]])
}
