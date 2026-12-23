//! Local transforms have a numeric fast path. A JSON matrix costs several
//! allocations and twelve 32-byte Values. Keep exact f64 components until
//! a reader actually needs a borrowed JSON tree. Subsequent physics writes
//! reuse that tree's arrays so a reader never observes a stale cache.
use super::small_map::SmallMap;
use serde_json::{json, Map, Value as Json};
use std::borrow::Cow;
use std::cell::OnceCell;

type Vec3 = [f64; 3];
type Frame = (Vec3, [f64; 9]);

#[derive(Debug)]
struct Packed<T> {
    numbers: T,
    encoded: OnceCell<Json>,
}

impl<T> Packed<T> {
    fn new(numbers: T) -> Box<Self> {
        Box::new(Self {
            numbers,
            encoded: OnceCell::new(),
        })
    }
}

impl<T: Copy> Clone for Packed<T> {
    fn clone(&self) -> Self {
        // Actor forks and instance copies do not need the source's cache.
        Self {
            numbers: self.numbers,
            encoded: OnceCell::new(),
        }
    }
}

#[derive(Debug)]
enum Field {
    Raw(Json),
    // Provenance lives in the enum's existing padding, not on every node.
    Frame(Box<Packed<Frame>>, bool),
    Vector(Box<Packed<Vec3>>, bool),
    // Exact f32 triples fit alongside a lazy view in the existing slot.
    // Wider values (e.g. solver velocities) are never rounded to fit.
    Inline([f32; 3], OnceCell<Box<Json>>, bool),
}

impl Clone for Field {
    fn clone(&self) -> Self {
        match self {
            Self::Raw(value) => Self::Raw(value.clone()),
            Self::Frame(frame, solver) => Self::Frame(frame.clone(), *solver),
            Self::Vector(vector, solver) => Self::Vector(vector.clone(), *solver),
            Self::Inline(xyz, _, solver) => Self::Inline(*xyz, OnceCell::new(), *solver),
        }
    }
}

impl serde::Serialize for Field {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(serde::Serialize)]
        struct Matrix {
            position: Vec3,
            rotation: [f64; 9],
        }
        // Export the wire shape directly. A one-off export should not leave
        // a second, expanded copy of every motion field in the world.
        match self {
            Self::Raw(value) => value.serialize(serializer),
            Self::Frame(frame, _) => {
                let (position, rotation) = frame.numbers;
                serializer.collect_map([("$cframe", Matrix { position, rotation })])
            }
            Self::Vector(v, _) => serializer.collect_map([("$vector3", v.numbers)]),
            Self::Inline(v, _, _) => serializer.collect_map([("$vector3", v.map(f64::from))]),
        }
    }
}

impl Field {
    fn mark_solver(&mut self, solver: bool) {
        match self {
            Self::Frame(_, flag) | Self::Vector(_, flag) | Self::Inline(_, _, flag) => *flag = solver,
            Self::Raw(_) => {}
        }
    }

    fn from_ref(key: &str, value: &Json) -> Self {
        if key == "CFrame" {
            if let Some(cf) = frame(value) {
                return Self::Frame(Packed::new(cf), false);
            }
        } else if vector_key(key) {
            if let Some(v) = vector(value) {
                let small = v.map(|n| n as f32);
                return if small.map(f64::from) == v {
                    Self::Inline(small, OnceCell::new(), false)
                } else {
                    Self::Vector(Packed::new(v), false)
                };
            }
        }
        Self::Raw(value.clone())
    }

    fn matches(&self, proposed: &Json) -> bool {
        let same = match self {
            Self::Frame(f, _) => frame(proposed).map(|next| f.numbers == next),
            Self::Vector(v, _) => vector(proposed).map(|next| v.numbers == next),
            Self::Inline(v, _, _) => vector(proposed).map(|next| v.map(f64::from) == next),
            Self::Raw(value) => Some(value == proposed),
        };
        same.unwrap_or_else(|| self.json() == proposed)
    }

    // Compare stored numbers, not the presence of a lazy JSON cache. Solver
    // ownership is checked separately by callers that care about provenance.
    fn same_value(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Raw(value), field) | (field, Self::Raw(value)) => field.matches(value),
            (Self::Frame(a, _), Self::Frame(b, _)) => a.numbers == b.numbers,
            (Self::Frame(..), _) | (_, Self::Frame(..)) => false,
            _ => self.numbers() == other.numbers(),
        }
    }

    fn numbers(&self) -> Option<Vec3> {
        match self {
            Self::Vector(v, _) => Some(v.numbers),
            Self::Inline(xyz, _, _) => Some(xyz.map(f64::from)),
            _ => None,
        }
    }

    /// Export without warming the persistent read cache. Movers and clone
    /// journals need an owned snapshot exactly once, often for a whole map.
    fn peek(&self) -> Cow<'_, Json> {
        match self {
            Self::Raw(value) => Cow::Borrowed(value),
            Self::Frame(f, _) => {
                let (position, rotation) = f.numbers;
                Cow::Owned(json!({"$cframe":{"position":position,"rotation":rotation}}))
            }
            Self::Vector(v, _) => Cow::Owned(json!({"$vector3":v.numbers})),
            Self::Inline(xyz, _, _) => Cow::Owned(json!({"$vector3":xyz.map(f64::from)})),
        }
    }

    fn json(&self) -> &Json {
        match self {
            Self::Raw(value) => value,
            Self::Frame(f, _) => f.encoded.get_or_init(|| {
                let (position, rotation) = f.numbers;
                json!({"$cframe":{"position":position,"rotation":rotation}})
            }),
            Self::Vector(v, _) => v.encoded.get_or_init(|| json!({"$vector3":v.numbers})),
            Self::Inline(xyz, cache, _) => {
                cache.get_or_init(|| Box::new(json!({"$vector3":xyz.map(f64::from)})))
            }
        }
    }
}

// Never canonicalize an incoming wire encoding, metadata, tagged number,
// or integer literal. On the raw path consumers can distinguish all of
// these from a canonical transform with floating point components.
fn floats<const N: usize>(value: &Json) -> Option<[f64; N]> {
    let input = value.as_array().filter(|a| a.len() == N)?;
    let mut numbers = [0.; N];
    for (out, n) in numbers.iter_mut().zip(input) {
        if !n.is_f64() {
            return None;
        }
        *out = n.as_f64().filter(|n| n.is_finite())?;
    }
    Some(numbers)
}

fn frame(value: &Json) -> Option<Frame> {
    let cf = value
        .as_object()
        .filter(|obj| obj.len() == 1)?
        .get("$cframe")?;
    let props = cf.as_object().filter(|obj| obj.len() == 2)?;
    Some((
        floats(props.get("position")?)?,
        floats(props.get("rotation")?)?,
    ))
}

fn vector_key(key: &str) -> bool {
    matches!(
        key,
        "Position"
            | "Orientation"
            | "Rotation"
            | "Size"
            | "AssemblyLinearVelocity"
            | "AssemblyAngularVelocity"
    )
}

fn vector(value: &Json) -> Option<Vec3> {
    let tag = value.as_object().filter(|obj| obj.len() == 1)?;
    floats(tag.get("$vector3")?)
}

fn fill<const N: usize>(array: &mut Json, values: [f64; N]) {
    // Only the encoder above can build these arrays; no mutable references
    // to their contents escape the map.
    for (item, n) in array.as_array_mut().unwrap().iter_mut().zip(values) {
        *item = Json::from(n);
    }
}

// Borrow a fixed list of common fields. Arbitrary script keys are owned
// by the instance, never added to a global pool.
fn name(key: &str) -> Cow<'static, str> {
    macro_rules! names {
        ($($name:literal),*) => {
            match key {
                $($name => Cow::Borrowed($name),)*
                _ => Cow::Owned(key.to_owned()),
            }
        }
    }
    names!(
        "CFrame",
        "Transform",
        "C0",
        "C1",
        "Position",
        "Orientation",
        "Rotation",
        "Size",
        "Parent",
        "Name",
        "AssemblyLinearVelocity",
        "AssemblyAngularVelocity",
        "Anchored",
        "Color",
        "Transparency",
        "CanCollide",
        "CanTouch",
        "CanQuery",
        "Material",
        "Shape",
        "Value",
        "Massless",
        "CastShadow"
    )
}

/// Immutable values shared by local clones. PropertyMap exposes &String
/// keys (including in merged iteration), so these keep owned keys.
#[derive(Default, Debug)]
pub struct CloneFields(SmallMap<Field>);

impl CloneFields {
    pub(super) fn new(values: &[(&String, &Json)]) -> Self {
        Self(
            values
                .iter()
                .map(|&(key, value)| (key.clone(), Field::from_ref(key, value)))
                .collect(),
        )
    }
    pub(super) fn get(&self, key: &str) -> Option<&Json> {
        self.0.get(key).map(Field::json)
    }
    pub(super) fn peek(&self, key: &str) -> Option<Cow<'_, Json>> {
        Some(self.0.get(key)?.peek())
    }
    pub(super) fn packed_frame(&self) -> Option<Frame> {
        match self.0.get("CFrame")? {
            Field::Frame(f, _) => Some(f.numbers),
            _ => None,
        }
    }
    pub(super) fn packed_vector(&self, key: &str) -> Option<Vec3> {
        self.0.get(key)?.numbers()
    }
    pub(super) fn matches(&self, key: &str, value: &Json) -> Option<bool> {
        Some(self.0.get(key)?.matches(value))
    }
    pub(super) fn contains_key(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }
    pub(super) fn keys(&self) -> impl Iterator<Item = &String> {
        self.0.keys()
    }
    pub(super) fn iter(&self) -> impl Iterator<Item = (&String, &Json)> {
        self.0.iter().map(|(key, field)| (key, field.json()))
    }
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }
}

impl From<Map<String, Json>> for CloneFields {
    fn from(map: Map<String, Json>) -> Self {
        Self::new(&map.iter().collect::<Vec<_>>())
    }
}

#[derive(Clone, Default, Debug)]
pub struct Overrides {
    fields: SmallMap<Field, Cow<'static, str>>,
}

impl Overrides {
    /// Copy a script override without constructing a JSON view of the
    /// source. Reuse any existing destination storage and clear solver flags.
    pub(crate) fn copy_script_field(&mut self, key: &str, source: &Self) {
        match source.fields.get(key).expect("key from source overrides") {
            Field::Frame(f, _) => self.write_matrix(key, f.numbers.0, f.numbers.1),
            Field::Vector(v, _) => self.write_vector(key, v.numbers),
            Field::Inline(v, _, _) => self.write_vector(key, v.map(f64::from)),
            Field::Raw(value) => self.insert_ref(key, value),
        }
    }

    pub(crate) fn same_value(&self, key: &str, other: &Self) -> bool {
        self.fields.get(key).zip(other.fields.get(key))
            .is_some_and(|(a, b)| a.same_value(b))
    }

    pub(super) fn solver_field(&self, key: &str) -> bool {
        let key = match key {
            "Position" | "Orientation" | "Rotation" if !self.contains_key(key) => "CFrame",
            "Velocity" if !self.contains_key(key) => "AssemblyLinearVelocity",
            "RotVelocity" if !self.contains_key(key) => "AssemblyAngularVelocity",
            _ => key,
        };
        matches!(self.fields.get(key), Some(Field::Frame(_, true) | Field::Vector(_, true) | Field::Inline(_, _, true)))
    }

    pub(super) fn mark_solver(&mut self, key: &str) {
        if let Some(field) = self.fields.get_mut(key) { field.mark_solver(true); }
    }

    pub(crate) fn collision_geometry_mut(&mut self) -> Option<&mut Json> {
        match self.fields.get_mut("CollisionGeometry")? {
            Field::Raw(value) => Some(value),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        self.fields.get(key).map(Field::json)
    }

    /// Checking if a script actually moved a part must not build and
    /// retain four JSON trees per part. Noncanonical inputs still get
    /// the ordinary JSON comparison (including tagged number handling).
    pub(crate) fn matches(&self, key: &str, proposed: &Json) -> Option<bool> {
        Some(self.fields.get(key)?.matches(proposed))
    }

    /// Compare public pose values without expanding packed fields into JSON.
    /// Storage and animation cache checks still use exact equality.
    pub(crate) fn pose_matches(&self, key: &str, proposed: &Json) -> Option<bool> {
        let field = self.fields.get(key)?;
        match field {
            Field::Frame(f, _) => {
                if let Some((p, r)) = frame(proposed) {
                    return Some(f.numbers.0.map(|x| x as f32) == p.map(|x| x as f32)
                        && f.numbers.1.map(|x| x as f32) == r.map(|x| x as f32));
                }
            }
            Field::Vector(_, _) | Field::Inline(..) => {
                if let Some(next) = vector(proposed) {
                    return Some(field.numbers()?.map(|x| x as f32) == next.map(|x| x as f32));
                }
            }
            Field::Raw(_) => {}
        }
        Some(super::property_events::property_equal(key, field.json(), proposed))
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.fields.contains_key(key)
    }
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }
    pub fn len(&self) -> usize {
        self.fields.len()
    }
    pub fn clear(&mut self) {
        self.fields.clear();
    }
    pub fn remove(&mut self, key: &str) {
        self.fields.remove(key);
    }
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.fields.keys().map(AsRef::as_ref)
    }
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Json)> {
        self.fields.iter().map(|(k, v)| (k.as_ref(), v.json()))
    }

    pub fn to_map(&self) -> Map<String, Json> {
        self.snapshots().collect()
    }

    /// For an owned copy, construct the export directly. Iterating borrowed
    /// views first would build and then deep-copy a second set of JSON trees.
    pub(super) fn snapshots(&self) -> impl Iterator<Item = (String, Json)> + '_ {
        self.fields
            .iter()
            .map(|(k, v)| (k.as_ref().to_owned(), v.peek().into_owned()))
    }

    pub(crate) fn packed_frame(&self) -> Option<Frame> {
        self.packed_matrix("CFrame")
    }

    pub(crate) fn packed_matrix(&self, key: &str) -> Option<Frame> {
        match self.fields.get(key)? {
            Field::Frame(f, _) => Some(f.numbers),
            _ => None,
        }
    }

    /// A lookup that distinguishes an absent override from an unpacked
    /// value without serializing packed vectors or searching twice.
    pub(crate) fn vector_or_raw(&self, key: &str) -> Option<Result<Vec3, &Json>> {
        let field = self.fields.get(key)?;
        Some(field.numbers().ok_or_else(|| field.json()))
    }

    pub(crate) fn packed_vector(&self, key: &str) -> Option<Vec3> {
        self.fields.get(key)?.numbers()
    }

    /// Most stepped parts have only a handful of overrides. Collect their
    /// four simulation inputs in one pass. Raw and missing fields still use
    /// the ordinary property resolver; never turn an absent size into zero.
    pub(super) fn motion_inputs(&self) -> Option<(Frame, Option<Vec3>, Vec3, Vec3)> {
        if self.len() > 16 {
            return None;
        }
        let (mut frame, mut size, mut linear, mut angular) = (None, None, None, None);
        for (key, value) in self.fields.iter() {
            match key.as_ref() {
                "CFrame" => if let Field::Frame(f, _) = value { frame = Some(f.numbers) },
                "Size" => size = value.numbers(),
                "AssemblyLinearVelocity" => linear = value.numbers(),
                "AssemblyAngularVelocity" => angular = value.numbers(),
                _ => {}
            }
        }
        Some((frame?, size, linear?, angular?))
    }

    /// The steady-state case for a moving part with no explicit aliases.
    /// Find all slots first: stale script aliases or missing fields require
    /// normal insertion/removal, which can relocate the entire map.
    pub(super) fn update_motion(&mut self, frame: Frame, linear: Vec3, angular: Vec3) -> bool {
        if self.len() > 16 {
            return false;
        }
        let (mut cf, mut lin, mut ang) = (None, None, None);
        for (key, value) in self.fields.iter_mut() {
            match key.as_ref() {
                "CFrame" => if let Field::Frame(f, flag) = value { cf = Some((f, flag)) },
                "AssemblyLinearVelocity" => lin = Some(value),
                "AssemblyAngularVelocity" => ang = Some(value),
                "Position" | "Orientation" | "Rotation" => return false,
                _ => {}
            }
        }
        let (Some((cf, flag)), Some(lin), Some(ang)) = (cf, lin, ang) else { return false };
        *flag = true;
        Self::update_matrix(cf, frame.0, frame.1);
        Self::update_vector(lin, linear);
        Self::update_vector(ang, angular);
        lin.mark_solver(true);
        ang.mark_solver(true);
        true
    }

    pub fn insert(&mut self, key: String, value: Json) {
        if !self.pack(&key, &value) {
            self.fields.insert(key.into(), Field::Raw(value));
        }
    }

    /// Batch writes also keep the original JSON for a mutation journal.
    /// Avoid cloning it simply to unpack and free it.
    pub(crate) fn insert_ref(&mut self, key: &str, value: &Json) {
        if !self.pack(key, value) {
            self.fields.insert(name(key), Field::Raw(value.clone()));
        }
    }

    fn pack(&mut self, key: &str, value: &Json) -> bool {
        match key {
            "CFrame" | "Transform" | "C0" | "C1" => {
                if let Some((p, r)) = frame(value) {
                    self.write_matrix(key, p, r);
                    return true;
                }
            }
            _ if vector_key(key) => {
                if let Some(v) = vector(value) {
                    self.write_vector(key, v);
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    pub(crate) fn write_frame(&mut self, position: Vec3, rotation: [f64; 9]) {
        self.write_matrix("CFrame", position, rotation);
    }

    /// A generated pose replaces the frame and all three aliases
    /// together. Find existing slots with one walk over the small map.
    pub(super) fn write_part_pose(&mut self, frame: Frame, orientation: Vec3, rotation: Vec3) {
        if self.len() <= 16 {
            let (mut cf, mut pos, mut ori, mut rot) = (None, None, None, None);
            for (key, field) in self.fields.iter_mut() {
                match key.as_ref() {
                    "CFrame" => if let Field::Frame(f, flag) = field { cf = Some((f, flag)) },
                    "Position" => pos = Some(field),
                    "Orientation" => ori = Some(field),
                    "Rotation" => rot = Some(field),
                    _ => {}
                }
            }
            if let (Some((cf, flag)), Some(pos), Some(ori), Some(rot)) = (cf, pos, ori, rot) {
                *flag = false;
                Self::update_matrix(cf, frame.0, frame.1);
                Self::update_vector(pos, frame.0);
                Self::update_vector(ori, orientation);
                Self::update_vector(rot, rotation);
                return;
            }
        }
        self.write_frame(frame.0, frame.1);
        self.write_vector("Orientation", orientation);
        self.write_vector("Position", frame.0);
        self.write_vector("Rotation", rotation);
    }

    pub(crate) fn write_matrix(&mut self, key: &str, position: Vec3, rotation: [f64; 9]) {
        if let Some(Field::Frame(f, flag)) = self.fields.get_mut(key) {
            *flag = false;
            Self::update_matrix(f, position, rotation);
        } else {
            self.fields.insert(
                name(key),
                Field::Frame(Packed::new((position, rotation)), false),
            );
        }
    }

    fn update_matrix(f: &mut Packed<Frame>, position: Vec3, rotation: [f64; 9]) {
        f.numbers = (position, rotation);
        if let Some(json) = f.encoded.get_mut() {
            let cf = &mut json["$cframe"];
            fill(&mut cf["position"], position);
            fill(&mut cf["rotation"], rotation);
        }
    }

    pub(crate) fn write_vector(&mut self, key: &str, xyz: Vec3) {
        if let Some(slot) = self.fields.get_mut(key) {
            Self::update_vector(slot, xyz);
        } else {
            self.fields.insert(name(key), Self::new_vector(xyz));
        }
    }

    fn update_vector(slot: &mut Field, xyz: Vec3) {
        slot.mark_solver(false);
        if let Field::Vector(v, _) = slot {
            // Once upgraded by physics, keep the existing allocation.
            v.numbers = xyz;
            if let Some(json) = v.encoded.get_mut() {
                fill(&mut json["$vector3"], xyz);
            }
            return;
        }
        if let Field::Inline(old, cache, _) = slot {
            let small = xyz.map(|n| n as f32);
            if let Some(json) = cache.get_mut() {
                fill(&mut json["$vector3"], xyz);
            }
            if small.map(f64::from) == xyz {
                *old = small;
            } else {
                let v = Packed::new(xyz);
                if let Some(json) = cache.take() {
                    let _ = v.encoded.set(*json);
                }
                *slot = Field::Vector(v, false);
            }
            return;
        }
        *slot = Self::new_vector(xyz);
    }

    fn new_vector(xyz: Vec3) -> Field {
        let small = xyz.map(|n| n as f32);
        if small.map(f64::from) == xyz {
            Field::Inline(small, OnceCell::new(), false)
        } else {
            Field::Vector(Packed::new(xyz), false)
        }
    }
}

impl std::ops::Index<&str> for Overrides {
    type Output = Json;
    fn index(&self, key: &str) -> &Json {
        self.get(key).expect("missing override")
    }
}

impl serde::Serialize for Overrides {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.fields.iter())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: [f64; 9] = [1., 0., 0., 0., 1., 0., 0., 0., 1.];

    #[test]
    fn combined_motion_requires_complete_fields_and_preserves_cached_reads() {
        let mut f = Overrides::default();
        f.write_frame([1., 2., 3.], ID);
        f.write_vector("AssemblyLinearVelocity", [4.; 3]);
        let next = ([10., 20., 30.], ID);
        let linear = [0.1, 0.2, 1. + f64::EPSILON];
        let angular = [-2., -3., -4.];
        assert!(!f.update_motion(next, linear, angular));
        assert_eq!(f.packed_frame().unwrap().0, [1., 2., 3.]);
        f.insert_ref("AssemblyAngularVelocity", &json!({"$vector3":[0,0,1]}));
        assert!(f.motion_inputs().is_none(), "raw velocity");
        f.write_vector("AssemblyAngularVelocity", [0.; 3]);
        f.write_vector("Size", [3.; 3]);
        f.insert_ref("CanTouch", &json!(true));
        let _ = f.to_map();
        for key in ["Position", "Orientation", "Rotation"] {
            f.write_vector(key, [9.; 3]);
            let saved = f.to_map();
            assert!(!f.update_motion(next, linear, angular));
            assert_eq!(f.to_map(), saved);
            f.remove(key);
        }
        let mut expected = f.clone();
        expected.write_frame(next.0, next.1);
        expected.write_vector("AssemblyLinearVelocity", linear);
        expected.write_vector("AssemblyAngularVelocity", angular);
        assert!(f.update_motion(next, linear, angular));
        assert_eq!(f.to_map(), expected.to_map());
        assert_eq!(f.motion_inputs(), Some((next, Some([3.; 3]), linear, angular)));
        f.remove("Size");
        assert_eq!(f.motion_inputs(), Some((next, None, linear, angular)));
        for i in 0..16 {
            f.insert(format!("Extra{i}"), json!(i));
        }
        assert!(!f.update_motion(next, angular, linear));
        assert!(f.motion_inputs().is_none());
    }

    #[test]
    fn serializing_motion_matches_json_without_retaining_expanded_arrays() {
        let mut f = Overrides::default();
        f.write_frame([0.1, -0., 1. + f64::EPSILON], ID);
        f.write_vector("Size", [0.1, 2., 3.]);
        f.write_vector("Position", [0.1_f32 as f64, -0., 1.]);
        f.insert_ref("Other", &json!({"raw":[42, "x"]}));
        let expected = serde_json::to_vec(&f.to_map()).unwrap();
        assert_eq!(serde_json::to_vec(&f).unwrap(), expected);
        assert!(f.fields.values().all(|field| match field {
            Field::Frame(v, _) => v.encoded.get().is_none(),
            Field::Vector(v, _) => v.encoded.get().is_none(),
            Field::Inline(_, cell, _) => cell.get().is_none(),
            Field::Raw(_) => true,
        }));
    }

    #[test]
    fn cloning_read_inline_motion_drops_json_but_preserves_solver_ownership() {
        let mut original = Overrides::default();
        let key = "AssemblyLinearVelocity";
        original.write_vector(key, [1., -0., 3.]);
        original.mark_solver(key);
        let cached = original[key]["$vector3"].as_array().unwrap().as_ptr();
        let mut fork = original.clone();
        assert!(matches!(fork.fields.get(key), Some(Field::Inline(_, cache, true)) if cache.get().is_none()));
        assert!(fork.packed_vector(key).unwrap()[1].is_sign_negative());
        assert!(fork.solver_field("Velocity"));
        assert_eq!(fork[key], original[key]);
        fork.write_vector(key, [0.1, 4., 5.]);
        assert!(!fork.solver_field("Velocity"));
        assert!(original.solver_field("Velocity"));
        assert_eq!(original[key]["$vector3"].as_array().unwrap().as_ptr(), cached);
        assert_eq!(original[key]["$vector3"][0], 1.);
        assert_eq!(fork[key]["$vector3"][0], 0.1);
    }

    #[test]
    fn inline_values_promote_without_rounding_or_reallocating_json() {
        let mut f = Overrides::default();
        let key = "AssemblyLinearVelocity";
        f.write_vector(key, [1., 2., -0.]);
        assert!(matches!(f.fields.get(key),Some(Field::Inline(_,cache, _)) if cache.get().is_none()));
        let ptr = f[key]["$vector3"].as_array().unwrap().as_ptr();
        assert!(f.packed_vector(key).unwrap()[2].is_sign_negative());
        for xyz in [
            [-4., 1., 0.1_f32 as f64],
            [0.1, 0.2, 1. + f64::EPSILON],
            [1., 2., 3.],
        ] {
            f.write_vector(key, xyz);
            assert_eq!(f.packed_vector(key), Some(xyz));
            assert_eq!(f[key]["$vector3"], json!(xyz));
            assert_eq!(f[key]["$vector3"].as_array().unwrap().as_ptr(), ptr);
        }
        assert!(matches!(f.fields.get(key), Some(Field::Vector(_, _))));
        assert!(matches!(f.fields.keys().next(), Some(Cow::Borrowed(_))));
        f.insert_ref("UserDefined", &json!("test"));
        assert!(matches!(f.fields.keys().last(), Some(Cow::Owned(_))));
    }

    #[test]
    fn transform_cache_is_separate_from_cframe_and_preserves_raw_values() {
        let mut f = Overrides::default();
        f.write_frame([1.; 3], ID);
        for x in [2., -0., 0.1] {
            let transform = json!({"$cframe":{"position": [x,x,x],"rotation":ID}});
            f.insert_ref("Transform", &transform);
            assert_eq!(f.packed_matrix("Transform"), Some(([x; 3], ID)));
            assert_eq!(f.packed_frame(), Some(([1.; 3], ID)));
            assert_eq!(f.get("Transform"), Some(&transform));
            assert_eq!(f.clone().get("Transform"), Some(&transform));
        }
        let raw = json!({"$cframe":{"position":[1,2,3],"rotation_id":2}});
        f.insert_ref("Transform", &raw);
        assert!(f.packed_matrix("Transform").is_none());
        assert_eq!(f.get("Transform"), Some(&raw));
    }

    #[test]
    fn joint_offsets_read_the_latest_matrix_and_preserve_noncanonical_input() {
        let mut f = Overrides::default();
        let make = |x: f64| json!({"$cframe":{"position":[x,0.,0.],"rotation":ID}});
        f.insert_ref("C0", &make(2.));
        f.insert("C1".to_owned(), make(-3.));
        let copy = f.clone();
        assert_eq!(f.get("C0"), Some(&make(2.)));
        f.insert_ref("C0", &make(7.));
        assert_eq!(f.packed_matrix("C0"), Some(([7., 0., 0.], ID)));
        assert_eq!(f.get("C0"), Some(&make(7.)));
        assert_eq!(copy.get("C0"), Some(&make(2.)));
        assert_eq!(f.packed_matrix("C1"), Some(([-3., 0., 0.], ID)));
        for raw in [
            json!({"$cframe":{"position":[1,2,3],"rotation":ID}}),
            json!({"$cframe":{"position":[1.,2.,3.],"rotation_id":2}}),
            json!({"$cframe":{"position":[1.,2.,3.],"rotation":ID,"extra":true}}),
        ] {
            f.insert_ref("C1", &raw);
            assert_eq!(f.packed_matrix("C1"), None);
            assert_eq!(f.get("C1"), Some(&raw));
        }
    }

    #[test]
    fn actor_copy_keeps_source_cold_and_updates_cached_destination() {
        let mut source = Overrides::default();
        source.write_frame([1., 2., 3.], ID);
        source.write_vector("Position", [1., 2., 3.]);
        source.write_vector("AssemblyLinearVelocity", [0.1, 2., 3.]);
        source.insert_ref("Name", &json!("Panel"));
        let mut dest = Overrides::default();
        dest.write_frame([0.; 3], ID);
        dest.write_vector("AssemblyLinearVelocity", [0.; 3]);
        for key in ["CFrame", "AssemblyLinearVelocity"] {
            dest.mark_solver(key);
            assert!(dest.get(key).is_some());
        }
        for key in source.keys() {
            dest.copy_script_field(key, &source);
            assert!(!dest.solver_field(key));
            assert!(dest.same_value(key, &source));
        }
        assert_eq!(dest["CFrame"]["$cframe"]["position"], json!([1.,2.,3.]));
        assert_eq!(dest["AssemblyLinearVelocity"]["$vector3"][0], 0.1);
        assert!(source.fields.values().all(|field| match field {
            Field::Frame(v, _) => v.encoded.get().is_none(),
            Field::Vector(v, _) => v.encoded.get().is_none(),
            Field::Inline(_, cell, _) => cell.get().is_none(),
            Field::Raw(_) => true,
        }));
    }

    #[test]
    fn actor_comparison_keeps_both_pose_caches_cold() {
        let mut root = Overrides::default();
        root.insert_ref("CFrame", &json!({"$cframe":{"position":[1.,2.,3.],"rotation":ID}}));
        root.write_vector("Position", [1., 2., 3.]);
        root.write_vector("AssemblyLinearVelocity", [0.1, 2., 3.]);
        root.insert_ref("Name", &json!("Body"));
        let mut actor = root.clone();
        actor.mark_solver("Position");
        for key in actor.keys() {
            assert!(root.same_value(key, &actor), "{key}");
        }
        actor.write_vector("AssemblyLinearVelocity", [0.1 + f64::EPSILON, 2., 3.]);
        actor.write_vector("Position", [1., 2., 3. + 1e-10]);
        actor.insert_ref("Name", &json!("Other"));
        for key in ["AssemblyLinearVelocity", "Position", "Name", "Missing"] {
            assert!(!root.same_value(key, &actor), "{key}");
        }
        for map in [&root, &actor] {
            assert!(map.fields.values().all(|field| match field {
                Field::Frame(v, _) => v.encoded.get().is_none(),
                Field::Vector(v, _) => v.encoded.get().is_none(),
                Field::Inline(_, cell, _) => cell.get().is_none(),
                Field::Raw(_) => true,
            }));
        }
    }

    #[test]
    fn comparing_poses_does_not_expand_number_arrays() {
        let mut f = Overrides::default();
        let mut cf = json!({"$cframe":{"position":[1.,2.,3.],"rotation":ID}});
        let mut speed = json!({"$vector3":[0.1,2.,-0.]});
        f.insert_ref("CFrame", &cf);
        f.insert_ref("AssemblyLinearVelocity", &speed);
        f.write_vector("Position", [1., 2., 3.]);
        assert_eq!(f.matches("CFrame", &cf), Some(true));
        assert_eq!(f.matches("AssemblyLinearVelocity", &speed), Some(true));
        assert_eq!(f.matches("Position", &speed), Some(false));
        cf["$cframe"]["rotation"][0] = json!(-1.);
        speed["$vector3"][0] = json!(0.2);
        assert_eq!(f.matches("CFrame", &cf), Some(false));
        assert_eq!(f.matches("AssemblyLinearVelocity", &speed), Some(false));
        assert_eq!(f.matches("Missing", &speed), None);
        assert!(f.fields.values().all(|field| match field {
            Field::Frame(v, _) => v.encoded.get().is_none(),
            Field::Vector(v, _) => v.encoded.get().is_none(),
            Field::Inline(_, cell, _) => cell.get().is_none(),
            Field::Raw(_) => false,
        }));
    }

    #[test]
    fn clone_layers_compare_without_expanding_and_never_mask_local_edits() {
        use crate::rust_host::property_map::{PropertyMap, Shared};
        use std::rc::Rc;
        let map = json!({
            "CFrame":{"$cframe":{"position":[0.1,1.,-0.],"rotation":ID}},
            "Size":{"$vector3":[2.,4.,3.]},
            "AssemblyLinearVelocity":{"$vector3":[1.+f64::EPSILON,-0.,0.2]},
            "Position":{"$vector3":[9,8,7]},
            "Material": "Slate"
        })
        .as_object()
        .unwrap()
        .clone();
        let shared = Rc::new(Shared::Values(map.clone().into()));
        let mut a = PropertyMap::from_full_sharing(map.clone(), None, shared.clone());
        let b = a.clone();
        assert!(a.own().is_empty() && a.shares_with(&b));
        let (pos, rotation) = a.packed_frame().unwrap();
        assert_eq!(pos, [0.1, 1., 0.]);
        assert!(pos[2].is_sign_negative());
        assert_eq!(rotation, ID);
        assert_eq!(a.packed_vector("Size"), Some([2., 4., 3.]));
        assert_eq!(a.packed_vector("Position"), None); // raw integers
        assert_eq!(a.local_map(), map);
        assert_eq!(b.local_map(), map);
        assert_eq!(
            a.packed_vector("AssemblyLinearVelocity").unwrap()[0],
            1. + f64::EPSILON
        );
        let Shared::Values(fields) = &*shared else {
            unreachable!()
        };
        for (k, v) in &map {
            assert_eq!(fields.matches(k, v), Some(true));
            match fields.0.get(k).unwrap() {
                Field::Frame(v, _) => assert!(v.encoded.get().is_none()),
                Field::Vector(v, _) => assert!(v.encoded.get().is_none()),
                Field::Inline(_, cell, _) => assert!(cell.get().is_none()),
                Field::Raw(_) => assert!(matches!(k.as_str(), "Position" | "Material")),
            }
        }
        a.remove("Size");
        a.insert("CFrame".into(), json!("replacement"));
        assert!(a.packed_frame().is_none() && a.packed_vector("Size").is_none());
        assert_eq!(b.to_map(), map);
        assert_eq!(a.get("CFrame"), Some(&json!("replacement")));
        assert!(a.get("Size").is_none());
    }

    #[test]
    fn no_header_or_ordinary_property_growth() {
        use std::mem::size_of;
        assert_eq!(size_of::<Overrides>(), size_of::<SmallMap>());
        assert_eq!(size_of::<Field>(), size_of::<Json>());
        assert!(size_of::<super::super::world::NodeData>() <= 128);
    }

    #[test]
    fn exact_round_trip_after_reads_forks_and_updates() {
        let mut f = Overrides::default();
        let p = [0.1, -0., 1. + f64::EPSILON];
        f.write_frame(p, ID);
        f.write_vector("Size", p);
        f.insert("Order".into(), json!(42));
        let old = json!({"CFrame":{"$cframe":{"position":p, "rotation":ID}},
            "Size":{"$vector3":p}, "Order":42});
        assert_eq!(serde_json::to_string(&f).unwrap(), old.to_string());
        let mut clone = f.clone();
        assert!(
            matches!(clone.fields.get("CFrame"),Some(Field::Frame(v, _)) if v.encoded.get().is_none())
        );
        assert_eq!(clone.packed_frame(), Some((p, ID)));
        let updated = [4., 5., 6.];
        f.write_frame(updated, ID);
        f.write_vector("Size", updated);
        assert_eq!(serde_json::to_value(&clone).unwrap(), old);
        assert_eq!(f["CFrame"]["$cframe"]["position"], json!(updated));
        assert_eq!(f["Size"]["$vector3"], json!(updated));
        clone.remove("CFrame");
        assert!(clone.packed_frame().is_none() && clone.get("CFrame").is_none());
        assert_eq!(f.packed_frame(), Some((updated, ID)));
    }

    #[test]
    fn raw_encodings_are_never_normalized_or_truncated() {
        let mut f = Overrides::default();
        for cf in [
            json!({"$cframe":{"position":[0.,1.,2.], "rotation":ID,"other":true}}),
            json!({"$cframe":{"position":[0.,1.,2.], "rotation":ID},"meta":"a"}),
            json!({"$cframe":{"position":[0.,1.,2.], "rotation_id":2}}),
            json!({"$cframe":{"position":[0.,1.,2.], "rotation":"1234"}}),
            json!({"$cframe":{"position":[0.,1.,2.,4.], "rotation":ID}}),
            json!({"$cframe":{"position":[9007199254740993_u64,1.,2.], "rotation":ID}}),
            json!({"$cframe":{"position":[0.,1.,{"$number":"inf"}], "rotation":ID}}),
        ] {
            f.write_frame([0.; 3], ID);
            f.insert_ref("CFrame", &cf);
            assert!(f.packed_frame().is_none());
            assert_eq!(f["CFrame"], cf);
        }
        for v in [
            json!({"$vector3":[1,2,3]}),
            json!({"$vector3":[1.,2.]}),
            json!({"$vector3":[1.,2.,3.],"extra":0}),
            json!([1., 2., 3.]),
        ] {
            f.write_vector("Size", [0.; 3]);
            f.insert_ref("Size", &v);
            assert!(f.packed_vector("Size").is_none());
            assert_eq!(f["Size"], v);
        }
    }
}
