//! Absolute model scaling. Baselines survive round trips without copying the scene.
use super::*;
use serde::{Deserialize, Serialize};
use serde_json::Map;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Arc};

const CACHE_LIMIT: usize = 8 * 1024 * 1024;

#[derive(Clone, Default)]
pub(crate) struct ScaleState {
    caches: HashMap<String, Arc<ScaleCache>>,
}
#[derive(Clone, Serialize, Deserialize)]
struct ScaleCache {
    scale: f64,
    pivot: Json,
    rows: BTreeMap<String, Arc<ScaleRow>>,
    /// `rows_bytes`, worked out once: a cache is not changed after it is
    /// stored. Every Clone() and ScaleTo checks the budget of all caches, and
    /// serializing them all each time to measure them was a third of a live
    /// client's script time (Steal An Egg).
    #[serde(skip)]
    bytes: std::sync::OnceLock<usize>,
}
// A clone remaps instance IDs, but shares the immutable property baselines.
// Scaling either model builds new rows, never mutating the sibling's data.
#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct ScaleRow {
    fields: BTreeMap<String, Entry>,
    #[serde(skip)]
    bytes: std::sync::OnceLock<usize>,
}

impl ScaleRow {
    fn bytes(&self) -> usize {
        *self.bytes.get_or_init(|| {
            self.fields.iter().fold(0usize, |bytes, (key, entry)| {
                bytes.saturating_add(key.len() + 256)
                    .saturating_add(crate::json_bounds::serialized_len(entry).unwrap_or(usize::MAX))
            })
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Entry {
    base: Json,
    last: Json,
    at_scale: f64,
    // Only world translations depend on a pivot. Retain their original
    // center across repeated scales, independent of getter roundoff.
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<[f64; 3]>,
}
impl ScaleState {
    #[cfg(test)]
    pub(crate) fn row_counts(&self) -> (usize, usize) {
        let rows = self.caches.values().flat_map(|cache| cache.rows.values());
        let unique = rows.clone().map(Arc::as_ptr).collect::<std::collections::HashSet<_>>();
        (rows.count(), unique.len())
    }

    pub(crate) fn baseline(&self, id: &str) -> Json {
        self.caches.get(id).map_or(Json::Null, |cache| {
            serde_json::to_value(cache.as_ref()).expect("validated scale baseline")
        })
    }
    pub(crate) fn sync_from_root(&mut self, root: &Self, namespace: &str) {
        let prefix = format!("{namespace}:");
        let local = self
            .caches
            .iter()
            .filter(|(id, _)| id.starts_with(&prefix) && !root.caches.contains_key(*id))
            .map(|(id, cache)| (id.clone(), cache.clone()))
            .collect::<Vec<_>>();
        self.caches = root.caches.clone();
        self.caches.extend(local);
    }
    pub(crate) fn is_empty(&self) -> bool { self.caches.is_empty() }
    pub(crate) fn remove_destroyed(&mut self, ids: &std::collections::HashSet<String>) {
        if self.caches.is_empty() || ids.is_empty() { return; }
        if ids.len() < self.caches.len() {
            for id in ids { self.caches.remove(id); }
        } else {
            self.caches.retain(|id, _| !ids.contains(id));
        }
        // A row may outlive reparenting, so checking current ancestors
        // alone would miss old baselines. Only copy affected shared maps.
        for cache in self.caches.values_mut() {
            if ids.len() < cache.rows.len() {
                if !ids.iter().any(|id| cache.rows.contains_key(id)) { continue; }
                let cache = Arc::make_mut(cache);
                for id in ids { cache.rows.remove(id); }
                cache.bytes.take();
            } else if cache.rows.keys().any(|id| ids.contains(id)) {
                let cache = Arc::make_mut(cache);
                cache.rows.retain(|id, _| !ids.contains(id));
                cache.bytes.take();
            }
        }
    }
    fn cache_bytes(id: &str, cache: &ScaleCache) -> usize {
        // Include map/key/container overhead as well as serialized geometry.
        let rows = *cache.bytes.get_or_init(|| {
            let mut bytes = 0usize;
            for (id, row) in &cache.rows {
                bytes = bytes.saturating_add(id.len() + 128);
                // Charge every model in full even if another shares its rows.
                bytes = bytes.saturating_add(row.bytes());
            }
            bytes
        });
        rows.saturating_add(id.len() + 128)
    }
    fn total_bytes(&self) -> usize {
        self.caches
            .iter()
            .map(|(id, cache)| Self::cache_bytes(id, cache))
            .fold(0, usize::saturating_add)
    }
    /// Roblox has no limit here, so over the budget the other models'
    /// baselines are dropped, largest first (their next ScaleTo starts from
    /// their current geometry), and only `keep` alone over budget errors.
    fn trim_to_budget(&mut self, keep: Option<&str>) -> mlua::Result<()> {
        let mut total = self.total_bytes();
        if total <= CACHE_LIMIT {
            return Ok(());
        }
        let mut sizes: Vec<(String, usize)> = self
            .caches
            .iter()
            .map(|(id, cache)| (id.clone(), Self::cache_bytes(id, cache)))
            .collect();
        sizes.sort_by(|a, b| b.1.cmp(&a.1));
        for (id, n) in sizes {
            if total <= CACHE_LIMIT {
                break;
            }
            if Some(id.as_str()) == keep {
                continue;
            }
            self.caches.remove(&id);
            total = total.saturating_sub(n);
        }
        self.check_budget()
    }
    fn check_budget(&self) -> mlua::Result<()> {
        if self.total_bytes() > CACHE_LIMIT {
            return Err(err("ScaleTo baseline cache limit exceeded"));
        }
        Ok(())
    }
}

pub(crate) fn preserve_scale(ctx: &WorldRef, id: &str, properties: &mut Map<String, Json>) {
    if model(ctx, id) {
        // A detached clone must not turn an unknown received scale into 1.
        properties.insert(
            "Scale".into(),
            scale(ctx, id).map_or(Json::Null, |s| json!(s)),
        );
    }
}
pub(crate) fn export_scale_baseline(ctx: &WorldRef, id: &str) -> Json {
    if !world::uses_actor_namespace(ctx) {
        return Json::Null;
    }
    ctx.borrow().scale_state.baseline(id)
}
pub(crate) fn import_scale_baseline(
    ctx: &WorldRef,
    id: &str,
    record: &Json,
) -> mlua::Result<ScaleState> {
    let mut state = ctx.borrow().scale_state.clone();
    if let Some(raw) = record.get("model_scale_baseline").filter(|v| !v.is_null()) {
        let cache: ScaleCache =
            serde_json::from_value(raw.clone()).map_err(mlua::Error::external)?;
        if !cache.scale.is_finite()
            || cache.scale <= 0.
            || record.get("properties").and_then(|v| v.get("Scale")).and_then(Json::as_f64) != Some(cache.scale)
            || !world::class_chain(record["class_name"].as_str().unwrap_or(""))
                .iter()
                .any(|c| c == "Model")
        {
            return Err(err("invalid cloned model scale baseline"));
        }
        Frame::decode(&cache.pivot)?;
        let prefix = id
            .rsplit_once(':')
            .ok_or_else(|| err("invalid clone ID"))?
            .0;
        if cache.rows.len() > 4096
            || cache
                .rows
                .iter()
                .any(|(id, row)| !id.starts_with(&format!("{prefix}:")) || row.fields.len() > 32)
        {
            return Err(err(
                "cloned scale baseline exceeds its namespace or field limit",
            ));
        }
        state.caches.insert(id.into(), Arc::new(cache));
        state.check_budget()?;
    }
    Ok(state)
}
pub(crate) fn clone_scale_state(
    ctx: &WorldRef,
    ids: &HashMap<String, String>,
) -> mlua::Result<ScaleState> {
    let world = ctx.borrow();
    let mut state = world.scale_state.clone();
    state
        .caches
        .retain(|id, _| world.nodes.is_live(id));
    for (old, new) in ids {
        if let Some(cache) = world.scale_state.caches.get(old) {
            let rows = cache
                .rows
                .iter()
                .filter_map(|(id, fields)| ids.get(id).map(|new| (new.clone(), fields.clone())))
                .collect();
            let copy = ScaleCache {
                scale: cache.scale,
                pivot: cache.pivot.clone(),
                rows,
                bytes: Default::default(),
            };
            state.caches.insert(new.clone(), Arc::new(copy));
        }
    }
    state.trim_to_budget(None)?;
    Ok(state)
}
/// A model's `ScaleTo` scale, 1 when it has none (animation playback reads it).
pub(crate) fn scale_or_one(ctx: &WorldRef, id: &str) -> f64 {
    world::get_property(ctx, id, "Scale")
        .ok()
        .and_then(|value| value.as_f64())
        .filter(|v| v.is_finite() && *v > 0.)
        .unwrap_or(1.)
}

fn scale(ctx: &WorldRef, id: &str) -> mlua::Result<f64> {
    // Roblox (checked on a server): a destroyed model still reports its scale
    // (1 unless one was set).
    if !ctx.borrow().nodes.is_live(id) && ctx.borrow().nodes.contains_key(id) && model(ctx, id) {
        return Ok(world::get_property(ctx, id, "Scale")
            .ok()
            .and_then(|value| value.as_f64())
            .filter(|v| v.is_finite() && *v > 0.)
            .unwrap_or(1.));
    }
    live(ctx, id)?;
    if !model(ctx, id) {
        return Err(err("model scaling requires a Model"));
    }
    match world::get_property(ctx, id, "Scale") {
        Ok(value) => value
            .as_f64()
            .filter(|v| v.is_finite() && *v > 0.)
            .ok_or_else(|| err("Model canonical scale is unavailable or invalid")),
        Err(_) if world::received_creation_complete(ctx, id) => Ok(1.),
        Err(_) if ctx.borrow().nodes.server_owned(id) == Some(false) => Ok(1.),
        Err(_) => Err(err("Model canonical scale is unavailable in snapshot")),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Scalar,
    Vector3,
    Vector2,
    AttachmentFrame,
    LocalFrame,
    WorldFrame,
    Range,
    Sequence,
}
struct Field {
    name: &'static str,
    shape: Shape,
    exponent: f64,
    required: bool,
    infinite: bool,
}
impl Field {
    fn new(name: &'static str, shape: Shape) -> Self {
        Self {
            name,
            shape,
            exponent: 1.,
            required: false,
            infinite: false,
        }
    }
    fn required(mut self) -> Self {
        self.required = true;
        self
    }
    fn power(mut self, exponent: f64) -> Self {
        self.exponent = exponent;
        self
    }
}

fn force_fields(class: &str) -> Option<Vec<Field>> {
    use Shape::*;
    let scalar = |names: &[&'static str], power| {
        names
            .iter()
            .map(|&key| Field::new(key, Scalar).power(power))
            .collect::<Vec<_>>()
    };
    let mut fields = match class {
        "BodyForce" | "BodyThrust" | "VectorForce" => {
            let mut f = vec![Field::new("Force", Vector3).power(3.)];
            if class == "BodyThrust" {
                f.push(Field::new("Location", Vector3));
            }
            f
        }
        "BodyVelocity" | "BodyPosition" | "BodyGyro" | "BodyAngularVelocity" => {
            let torque = matches!(class, "BodyGyro" | "BodyAngularVelocity");
            let mut f = vec![
                Field::new(if torque { "MaxTorque" } else { "MaxForce" }, Vector3).power(3.),
                Field::new("P", Scalar).power(2.),
            ];
            if matches!(class, "BodyPosition" | "BodyGyro") {
                f.push(Field::new("D", Scalar).power(2.5));
            }
            if class == "BodyVelocity" {
                f.push(Field::new("Velocity", Vector3));
            }
            f
        }
        "RocketPropulsion" => {
            let mut f = vec![
                Field::new("MaxTorque", Vector3).power(3.),
                Field::new("MaxThrust", Scalar).power(3.),
                Field::new("MaxSpeed", Scalar),
            ];
            f.extend(scalar(&["ThrustP", "TurnP"], 2.));
            f.extend(scalar(&["ThrustD", "TurnD"], 2.5));
            f
        }
        "Torque" => vec![Field::new("Torque", Vector3).power(3.)],
        "LineForce" => vec![
            Field::new("Magnitude", Scalar),
            Field::new("MaxForce", Scalar).power(3.),
        ],
        "LinearVelocity" => vec![
            Field::new("MaxForce", Scalar).power(3.),
            Field::new("MaxAxesForce", Vector3).power(3.),
            Field::new("MaxPlanarAxesForce", Vector2).power(3.),
            Field::new("LineVelocity", Scalar),
            Field::new("VectorVelocity", Vector3),
            Field::new("PlaneVelocity", Vector2),
        ],
        "AngularVelocity" | "AlignOrientation" => scalar(&["MaxTorque"], 3.),
        "AlignPosition" => vec![
            Field::new("MaxForce", Scalar).power(3.),
            Field::new("MaxAxesForce", Vector3).power(3.),
            Field::new("MaxVelocity", Scalar),
        ],
        "AnimationConstraint" => vec![
            Field::new("MaxForce", Scalar).power(3.),
            Field::new("MaxTorque", Scalar).power(3.),
            Field::new("Transform", LocalFrame),
        ],
        "HingeConstraint" => vec![
            Field::new("MotorMaxTorque", Scalar).power(3.),
            Field::new("ServoMaxTorque", Scalar).power(3.),
            Field::new("Radius", Scalar),
        ],
        "PrismaticConstraint" | "CylindricalConstraint" => {
            let mut f = scalar(&["MotorMaxForce", "ServoMaxForce"], 3.);
            f.extend(scalar(
                &[
                    "LowerLimit",
                    "UpperLimit",
                    "TargetPosition",
                    "Speed",
                    "Velocity",
                    "Size",
                ],
                1.,
            ));
            if class == "CylindricalConstraint" {
                f.extend(scalar(&["MotorMaxTorque", "ServoMaxTorque"], 3.));
            }
            f
        }
        "SpringConstraint" | "TorsionSpringConstraint" => {
            let mut f = vec![
                Field::new(
                    if class == "SpringConstraint" {
                        "MaxForce"
                    } else {
                        "MaxTorque"
                    },
                    Scalar,
                )
                .power(3.),
                Field::new("Stiffness", Scalar).power(2.),
                Field::new("Damping", Scalar).power(2.5),
                Field::new("Radius", Scalar),
            ];
            if class == "SpringConstraint" {
                f.extend(scalar(
                    &["FreeLength", "MinLength", "MaxLength", "Thickness"],
                    1.,
                ));
            }
            f
        }
        "RopeConstraint" => {
            let mut f = scalar(&["WinchForce"], 3.);
            f.extend(scalar(
                &["Length", "Thickness", "WinchSpeed", "WinchTarget"],
                1.,
            ));
            f
        }
        "RodConstraint" => scalar(&["Length", "Thickness"], 1.),
        "BallSocketConstraint" => vec![
            Field::new("MaxFrictionTorque", Scalar).power(3.),
            Field::new("Radius", Scalar),
        ],
        "UniversalConstraint" => scalar(&["Radius"], 1.),
        "Plane" | "PlaneConstraint" | "NoCollisionConstraint" | "RigidConstraint" => {
            vec![]
        }
        _ => return None,
    };
    for field in &mut fields {
        field.infinite = true;
    }
    Some(fields)
}

fn fields(ctx: &WorldRef, id: &str, root: &str) -> mlua::Result<Vec<Field>> {
    use Shape::*;
    let class = class(ctx, id)?;
    let scalar = |names: &[&'static str]| {
        names
            .iter()
            .map(|&key| Field::new(key, Scalar))
            .collect::<Vec<_>>()
    };
    let mut out = if world::is_a(ctx, id, "BasePart") {
        if class == "Terrain" {
            return Err(err("ScaleTo cannot scale Terrain"));
        }
        vec![
            Field::new("CFrame", WorldFrame).required(),
            Field::new("Size", Vector3).required(),
            Field::new("PivotOffset", LocalFrame),
            Field::new("AssemblyLinearVelocity", Vector3),
            Field::new("Velocity", Vector3),
        ]
    } else if world::is_a(ctx, id, "Attachment") {
        let mut f = vec![Field::new("CFrame", AttachmentFrame).required()];
        if class == "Bone" {
            f.push(Field::new("Transform", LocalFrame));
        }
        f
    } else if class == "WeldConstraint" {
        // Received hinge motion reconstructs Part1 from this captured
        // offset. Local welds may only have the parts' current poses.
        if world::stored_property(ctx, id, "CFrame0").is_some() {
            vec![Field::new("CFrame0", LocalFrame).required()]
        } else {
            vec![]
        }
    } else if world::is_a(ctx, id, "JointInstance") {
        let mut f = vec![
            Field::new("C0", LocalFrame).required(),
            Field::new("C1", LocalFrame).required(),
        ];
        if class == "Motor6D" {
            f.push(Field::new("Transform", LocalFrame));
        }
        f
    } else if world::is_a(ctx, id, "BodyMover") || world::is_a(ctx, id, "Constraint") {
        force_fields(&class)
            .ok_or_else(|| err(format!("ScaleTo does not support {class} geometry")))?
    } else if class == "Animator" {
        // Nothing to write: the Animator scales its clips' translations by the
        // model's scale while it plays (animation_poses).
        vec![]
    } else if world::is_a(ctx, id, "DataModelMesh") {
        let mut f = vec![Field::new("Offset", Vector3)];
        match class.as_str() {
            "FileMesh" => f.push(Field::new("Scale", Vector3)),
            "BlockMesh" | "CylinderMesh" => {}
            "SpecialMesh" => {
                let value = world::get_property(ctx, id, "MeshType")?;
                let kind = if value.is_object() {
                    if value.get("$enum").and_then(|v| v.get("type")).and_then(Json::as_str) != Some("MeshType") {
                        return Err(err("invalid MeshType"));
                    }
                    value.get("$enum").and_then(|v| v.get("value")).and_then(Json::as_i64)
                } else {
                    value.as_i64()
                };
                match kind {
                    Some(5) => f.push(Field::new("Scale", Vector3)),
                    // Built-in mesh dimensions come from the resized parent.
                    // Scale is its local multiplier, not a second size in studs.
                    // Offset, like FileMesh.Offset, is a displacement in studs.
                    Some(0..=4 | 6..=11) => {}
                    _ => return Err(err("invalid MeshType")),
                }
            }
            _ => {
                return Err(err(format!(
                    "ScaleTo mesh scaling is not implemented for {class}"
                )))
            }
        }
        f
    } else {
        match class.as_str() {
            "Sound" => scalar(&[
                "RollOffMinDistance",
                "RollOffMaxDistance",
                "EmitterSize",
                "MinDistance",
                "MaxDistance",
            ]),
            "ParticleEmitter" => vec![
                Field::new("Size", Sequence),
                Field::new("Speed", Range),
                Field::new("Acceleration", Vector3),
                Field::new("ZOffset", Scalar),
            ],
            "Beam" => scalar(&[
                "Width0",
                "Width1",
                "CurveSize0",
                "CurveSize1",
                "TextureLength",
                "ZOffset",
            ]),
            "Trail" => scalar(&["MinLength", "MaxLength", "TextureLength"]),
            "Humanoid" => {
                let mut f = scalar(&[
                    "HipHeight",
                    "WalkSpeed",
                    "JumpHeight",
                    "HealthDisplayDistance",
                    "NameDisplayDistance",
                ]);
                f.push(Field::new("JumpPower", Scalar).power(0.5));
                f.push(Field::new("CameraOffset", Vector3));
                f
            }
            _ => vec![],
        }
    };
    if id != root && model(ctx, id) {
        out.push(Field::new("Scale", Scalar).required());
        if !automatic(ctx, id) {
            out.push(Field::new("WorldPivot", WorldFrame).required());
        }
    }
    Ok(out)
}

fn scaled(
    base: &Json, field: &Field, target: f64, at_scale: f64, origin: Option<[f64; 3]>,
) -> mlua::Result<Json> {
    let ratio = (target / at_scale).powf(field.exponent);
    if !ratio.is_finite() || ratio <= 0. {
        return Err(err("scaled ratio must be positive and finite"));
    }
    let component = |value: &Json| -> mlua::Result<Json> {
        let n = match value.as_f64() {
            Some(n) => n,
            None => match value.get("$number").and_then(Json::as_str) {
                Some("inf") => f64::INFINITY,
                Some("-inf") => f64::NEG_INFINITY,
                _ => {
                    return Err(err(
                        "scaled property requires a finite number or an allowed infinity",
                    ))
                }
            },
        };
        if field.infinite && n.is_infinite() {
            return Ok(value.clone());
        }
        let output = n * ratio;
        if !n.is_finite() || !output.is_finite() || output.abs() > f32::MAX as f64 {
            return Err(err("scaled value exceeds finite engine range"));
        }
        Ok(if ratio == 1. {
            value.clone()
        } else {
            json!(output)
        })
    };
    use Shape::*;
    match field.shape {
        Scalar => component(base),
        AttachmentFrame => {
            // A streamed attachment can have a known offset before its
            // orientation arrives. Scale only the translation and retain
            // the original rotation encoding (including absent rotation).
            let mut next = base.clone();
            let position = next["$cframe"]["position"]
                .as_array_mut()
                .filter(|p| p.len() == 3)
                .ok_or_else(|| err("invalid attachment position"))?;
            for value in position {
                *value = component(value)?;
            }
            Ok(next)
        }
        LocalFrame | WorldFrame => {
            let mut cf = Frame::decode(base)?;
            if ratio == 1. {
                return Ok(base.clone());
            }
            let original_position = cf.p;
            cf.p = if field.shape == LocalFrame {
                cf.p.map(|v| v * ratio)
            } else {
                let p = origin.ok_or_else(|| err("missing world scale origin"))?;
                // Near unity, add just the change to the original position.
                // Subtracting a distant pivot and adding it back can erase
                // all local spacing. Compute the delta before division too.
                if (0.5..=2.).contains(&ratio) {
                    let delta = (target - at_scale) / at_scale;
                    std::array::from_fn(|i| (cf.p[i] - p[i]).mul_add(delta, cf.p[i]))
                } else {
                    std::array::from_fn(|i| (cf.p[i] - p[i]).mul_add(ratio, p[i]))
                }
            };
            // Scaling only translates frames. Preserve the existing encoding
            // at the pivot instead of expanding an unchanged compact rotation.
            if cf.p == original_position {
                return Ok(base.clone());
            }
            if cf.p.iter().any(|v| !v.is_finite() || v.abs() > f32::MAX as f64) {
                return Err(err("pivot requires a finite, complete CFrame"));
            }
            // Keep compact rotations compact and avoid rounding the authored
            // matrix through an unrelated translation.
            let mut next = base.clone();
            next["$cframe"]["position"] = json!(cf.p);
            Ok(next)
        }
        Vector3 | Vector2 | Range => {
            let (key, count) = match field.shape {
                Vector3 => ("$vector3", 3),
                Vector2 => ("$vector2", 2),
                _ => ("$number_range", 2),
            };
            let items = base
                .get(key)
                .and_then(Json::as_array)
                .filter(|a| a.len() == count)
                .ok_or_else(|| err("scaled property has an invalid vector/range"))?;
            let result = items
                .iter()
                .map(component)
                .collect::<mlua::Result<Vec<_>>>()?;
            Ok(json!({key:result}))
        }
        Sequence => {
            let items = base
                .get("$number_sequence")
                .and_then(Json::as_array)
                .filter(|a| (2..=20).contains(&a.len()))
                .ok_or_else(|| err("invalid scale NumberSequence"))?;
            let mut result = Vec::new();
            let mut previous = -1.;
            for (i, item) in items.iter().enumerate() {
                let point = item
                    .get("$number_keypoint")
                    .and_then(Json::as_array)
                    .filter(|a| a.len() == 3)
                    .ok_or_else(|| err("invalid scale keypoint"))?;
                let time = point[0]
                    .as_f64()
                    .filter(|v| v.is_finite() && *v >= previous && (0. ..=1.).contains(v))
                    .ok_or_else(|| err("invalid scale keypoint time"))?;
                if (i == 0 && time != 0.) || (i == items.len() - 1 && time != 1.) {
                    return Err(err("invalid scale sequence endpoints"));
                }
                previous = time;
                let envelope = component(&point[2])?;
                if envelope.as_f64().is_none_or(|v| v < 0.) {
                    return Err(err("invalid scale sequence envelope"));
                }
                result.push(json!({"$number_keypoint":[point[0],component(&point[1])?,envelope]}));
            }
            Ok(json!({"$number_sequence":result}))
        }
    }
}

fn read_fingerprint(ctx: &WorldRef, id: &str, root: &str) -> mlua::Result<String> {
    let mut inputs = BTreeMap::new();
    for field in fields(ctx, id, root)? {
        let value = if field.name == "Scale" && model(ctx, id) {
            Some(json!(scale(ctx, id)?))
        } else {
            pose_property(ctx, id, field.name).ok()
        };
        inputs.insert(field.name, value);
    }
    if model(ctx, id) {
        inputs.insert("Scale", Some(json!(scale(ctx, id)?)));
        inputs.insert(
            "PrimaryPart",
            world::get_property(ctx, id, "PrimaryPart").ok(),
        );
        inputs.insert(
            "WorldPivot",
            world::get_property(ctx, id, "WorldPivot").ok(),
        );
        inputs.insert("automatic_pivot", Some(json!(automatic(ctx, id))));
    }
    // Only SpecialMesh chooses its scaling fields by MeshType. Avoid a
    // missing-property lookup on every other descendant during Actor replay.
    if ctx.borrow().nodes.class_name(id) == Some("SpecialMesh") {
        inputs.insert("MeshType", world::get_property(ctx, id, "MeshType").ok());
    }
    let world = ctx.borrow();
    let class = world.nodes.class_name(id)
        .ok_or_else(|| err("scale read target disappeared"))?;
    let bytes = serde_json::to_vec(&json!({
        "class":class, "parent":world.nodes.parent_str(id).flatten(),
        "server_owned":world.nodes.server_owned(id), "values":inputs
    })).map_err(mlua::Error::external)?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

fn apply(
    lua: &Lua,
    ctx: &WorldRef,
    root: &str,
    target: f64,
    replay: Option<ScaleCache>,
    replay_revisions: Option<(&WorldRef, &Json, &mut HashMap<(String, u64), u64>)>,
) -> mlua::Result<()> {
    // Roblox's message (checked: ScaleTo(0)).
    if !target.is_finite() || target <= 0. {
        return Err(err("Only positive non-zero scale values are allowed."));
    }
    let current = scale(ctx, root)?;
    if target == current {
        return Ok(());
    }
    // A destroyed model has no parts left to resize; it keeps the new scale.
    if !ctx.borrow().nodes.is_live(root) {
        world::set_engine_property(ctx, root, "Scale", json!(target), None)?;
        return Ok(());
    }
    let ids = descendants(ctx, root)?;
    let root_primary = primary(ctx, root)?;
    if root_primary.as_ref().is_some_and(|p| !ids.contains(p)) {
        return Err(err("ScaleTo PrimaryPart must be inside the model"));
    }
    let pivot = pivot(ctx, root, Some(&ids))?;
    let old = replay
        .map(Arc::new)
        .or_else(|| ctx.borrow().scale_state.caches.get(root).cloned())
        .filter(|c| c.scale == current);
    let same_pivot = old.as_ref().is_some_and(|c| c.pivot == pivot.json());
    let mut cache = ScaleCache {
        scale: target,
        pivot: pivot.json(),
        rows: BTreeMap::new(),
        bytes: Default::default(),
    };
    let mut writes = Vec::new();
    // Below this threshold even a three-axis rotation, relative translation,
    // half-size projection and full width fit comfortably in a float. Avoid
    // traversing every nested model separately for ordinary geometry.
    let mut extreme_geometry = false;
    for id in &ids {
        let mut after = Map::new();
        let mut entries = BTreeMap::new();
        for field in fields(ctx, id, root)? {
            let child_scale = field.name == "Scale" && model(ctx, id);
            let value = if child_scale {
                json!(scale(ctx, id)?)
            } else {
                match pose_property(ctx, id, field.name) {
                    Ok(v) => v,
                    Err(error) if field.required => return Err(error),
                    Err(_) => continue,
                }
            };
            let previous = old
                .as_ref()
                .and_then(|c| c.rows.get(id))
                .and_then(|row| row.fields.get(field.name))
                .filter(|entry| {
                    entry.last == value && (field.shape != Shape::WorldFrame || same_pivot)
                });
            let (base, at_scale, origin) = match previous {
                Some(entry) => (&entry.base, entry.at_scale, entry.origin),
                None => (&value, current, (field.shape == Shape::WorldFrame).then_some(pivot.p)),
            };
            if !at_scale.is_finite() || at_scale <= 0. {
                return Err(err("invalid scale baseline"));
            }
            let next = scaled(
                base,
                &field,
                target,
                at_scale,
                origin,
            )?;
            // A positive ratio can still underflow when multiplied by an
            // already tiny child scale. Keep GetScale readable after commit.
            if child_scale && next.as_f64().is_none_or(|v| v <= 0.) {
                return Err(err("scaled child model scale must be positive"));
            }
            // Validate the actual Vector3 components exposed to scripts,
            // not just their wider intermediate JSON representation.
            if field.name == "Size"
                && world::is_a(ctx, id, "BasePart")
                && next["$vector3"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v.as_f64().is_none_or(|v| (v as f32) <= 0.))
            {
                return Err(err("scaled part Size must be positive"));
            }
            if !extreme_geometry {
                let components = match field.name {
                    "CFrame" | "PivotOffset" => next["$cframe"]["position"].as_array(),
                    "Size" => next.get("$vector3").and_then(Json::as_array),
                    _ => None,
                };
                extreme_geometry = components.is_some_and(|values| values.iter().any(|v| {
                    v.as_f64().is_some_and(|n| n.abs() > f32::MAX as f64 / 64.)
                }));
            }
            // Scaling translates parts and attachments without changing their
            // angles. Do not expand both Euler representations or overwrite
            // independently received angle fields.
            if field.name == "CFrame" {
                if !world::attribute_value_eq(&next["$cframe"]["position"], &value["$cframe"]["position"]) {
                    after.insert("Position".into(), json!({"$vector3":next["$cframe"]["position"]}));
                }
            }
            // Omit only exact invariant baselines, not values rounded to
            // zero by an earlier scale. World frames still depend on pivot.
            let zero = |v: &Json| v.as_array().is_some_and(|a| {
                a.iter().all(|n| n.as_f64() == Some(0.))
            });
            let invariant = match field.shape {
                Shape::Vector3 => zero(&base["$vector3"]),
                Shape::Vector2 => zero(&base["$vector2"]),
                Shape::AttachmentFrame | Shape::LocalFrame => zero(&base["$cframe"]["position"]),
                Shape::Scalar => base.as_f64() == Some(0.),
                _ => false,
            };
            if invariant {
                // A numeric encoding change (0 -> 0.0) is not a property
                // edit. Keep structural frame conversions, but don't journal
                // unchanged offsets or wake listeners on stationary parts.
                if !world::attribute_value_eq(&next, &value) {
                    after.insert(field.name.into(), next);
                }
                continue;
            }
            if next != value {
                after.insert(field.name.into(), next.clone());
            }
            entries.insert(field.name.into(), Entry {
                base: previous.map_or(value, |entry| entry.base.clone()),
                last: next,
                at_scale,
                origin,
            });
        }
        if id == root {
            after.insert("Scale".into(), json!(target));
        }
        if !entries.is_empty() {
            cache.rows.insert(id.clone(), Arc::new(ScaleRow {
                fields: entries,
                bytes: Default::default(),
            }));
        }
        if !after.is_empty() {
            writes.push(world::PoseWrite {
                id: id.clone(),
                fields: after,
            });
        }
    }
    let staged_fields = writes
        .iter()
        .map(|w| (w.id.as_str(), &w.fields))
        .collect::<HashMap<_, _>>();
    let staged = |id: &str, key: &str| -> mlua::Result<Json> {
        staged_fields
            .get(id)
            .and_then(|fields| fields.get(key))
            .cloned()
            .map(Ok)
            .unwrap_or_else(|| pose_property(ctx, id, key))
    };
    // Cache the getter's resulting pivot, including cancellation roundoff in
    // primary offsets and automatic bounding boxes. The original stays in each entry.
    let auto = root_primary.is_none() && automatic(ctx, root);
    let axes = if let Some(primary) = root_primary {
        let result = Frame::decode(&staged(&primary, "CFrame")?)?
            .mul(Frame::decode(&staged(&primary, "PivotOffset")?)?)?;
        cache.pivot = result.json();
        result
    } else if auto {
        Frame::identity()
    } else {
        pivot
    };
    // Combined extents can overflow even when each part fits. Measure in
    // GetBoundingBox's axes, but only automatic pivots follow the center.
    let (center, _) = bounds_with(ctx, &ids, axes, false, staged)?;
    if auto {
        cache.pivot = center.json();
    }
    if extreme_geometry {
        // Bound work for deeply nested models. Only scaled descendants
        // participate; folders may intervene between models and parts.
        let mut remaining = MAX_NODES;
        for id in ids.iter().skip(1).filter(|id| model(ctx, id)) {
            let members = descendants(ctx, id)?;
            remaining = remaining.checked_sub(members.len())
                .ok_or_else(|| err("nested model bounds traversal limit exceeded"))?;
            let axes = if let Some(part) = primary(ctx, id)? {
                Frame::decode_shorthand(&staged(&part, "CFrame")?)?
                    .mul(Frame::decode_shorthand(&staged(&part, "PivotOffset")?)?)?
            } else if automatic(ctx, id) {
                Frame::identity()
            } else {
                Frame::decode_shorthand(&staged(id, "WorldPivot")?)?
            };
            bounds_with(ctx, &members, axes, false, staged)?;
        }
    }
    let mut state = ctx.borrow().scale_state.clone();
    state
        .caches
        .retain(|id, _| ctx.borrow().nodes.is_live(id));
    for id in &ids {
        if id != root && model(ctx, id) {
            state.caches.remove(id);
        }
    }
    state.caches.insert(root.into(), Arc::new(cache));
    state.trim_to_budget(Some(root))?;
    let command = if world::uses_actor_namespace(ctx) {
        if ids.len() > 4096 {
            return Err(err("Actor ScaleTo target limit exceeded"));
        }
        let reads = ids.iter().map(|id| {
            let revision = ctx.borrow().nodes.local_revision(id)
                .ok_or_else(|| err("scale read target disappeared"))?;
            Ok(json!({"id":id,"revision":revision,"fingerprint":read_fingerprint(ctx,id,root)?}))
        }).collect::<mlua::Result<Vec<_>>>()?;
        let w = ctx.borrow();
        Some(
            json!({"kind":"model_scale","id":root,"target":target,"sequence":w.sequence,
            "_batch_results":batch_results(ctx, &writes),
            "reads":reads,
            "baseline":old.as_deref()}),
        )
    } else {
        None
    };
    let commit_poses = crate::rust_host::playback::prepare_pose_scale(lua, ctx, &writes);
    let changes = world::apply_scale_batch(ctx, &writes, state, command)?;
    commit_poses(lua, &ids, target / current);
    if let Some((actor, results, revisions)) = replay_revisions {
        reconcile_batch(ctx, actor, &writes, results, revisions);
    }
    world::pose_events(lua, ctx, changes)
}

pub(crate) fn replay_scale(
    lua: &Lua,
    root: &WorldRef,
    actor: &WorldRef,
    row: &Json,
    revisions: &mut HashMap<(String, u64), u64>,
) -> mlua::Result<bool> {
    let id = row["id"]
        .as_str()
        .ok_or_else(|| err("Actor ScaleTo needs a model ID"))?;
    let target = row["target"]
        .as_f64()
        .ok_or_else(|| err("Actor ScaleTo needs a target"))?;
    let reads = row["reads"]
        .as_array()
        .filter(|a| !a.is_empty() && a.len() <= 4096)
        .ok_or_else(|| err("Actor ScaleTo needs bounded reads"))?;
    let expected = descendants(root, id).unwrap_or_default();
    let mut matched =
        row["sequence"].as_u64() == Some(root.borrow().sequence) && reads.len() == expected.len();
    for (i, read) in reads.iter().enumerate() {
        let id = read["id"]
            .as_str()
            .ok_or_else(|| err("invalid Actor ScaleTo read"))?;
        let revision = read["revision"]
            .as_u64()
            .ok_or_else(|| err("invalid Actor ScaleTo revision"))?;
        matched &= expected.get(i).map(String::as_str) == Some(id)
            && root.borrow().nodes.is_live(id)
            && root.borrow().nodes.local_revision(id) == Some(revision);
        // Physics feedback can change geometry without a script-local revision.
        matched = matched && read["fingerprint"].as_str().is_some_and(|expected| {
            read_fingerprint(root, id, row["id"].as_str().unwrap())
                .is_ok_and(|actual| actual == expected)
        });
    }
    if !matched {
        let root = root.borrow();
        let mut actor = actor.borrow_mut();
        for read in reads {
            if let Some(id) = read["id"].as_str() {
                // Share the authoritative record, including compact overlays.
                // Preserve Actor-only instances for the normal fork refresh.
                if root.nodes.contains_key(id) && !actor.nodes.same_entry(id, &root.nodes) {
                    actor.nodes.adopt_entry(id, &root.nodes);
                }
            }
        }
        return Ok(false);
    }
    let cache = if row["baseline"].is_null() {
        None
    } else {
        Some(serde_json::from_value(row["baseline"].clone()).map_err(mlua::Error::external)?)
    };
    apply(lua, root, id, target, cache, Some((actor, &row["_batch_results"], revisions)))?;
    Ok(true)
}

pub(super) fn install(ctx: &WorldRef) {
    world::register_method(ctx, "Model", "GetScale", |_, ctx, id, args| {
        if !args.is_empty() {
            return Err(err("GetScale expects no arguments"));
        }
        Ok(MultiValue::from_vec(vec![Value::Number(scale(ctx, id)?)]))
    });
    world::register_method(ctx, "Model", "ScaleTo", |lua, ctx, id, args| {
        if args.len() != 1 {
            return Err(err("ScaleTo expects one positive finite number"));
        }
        let target = match args.front() {
            Some(Value::Number(v)) => *v,
            Some(Value::Integer(v)) => *v as f64,
            _ => return Err(err("ScaleTo expects one positive finite number")),
        };
        apply(lua, ctx, id, target, None, None)?;
        Ok(MultiValue::new())
    });
    world::register_getter(ctx, "Scale", |_, ctx, id| {
        if model(ctx, id) {
            Err(err("Model.Scale is not scriptable; use GetScale"))
        } else {
            Ok(None)
        }
    });
    world::register_setter(ctx, "Scale", |_, ctx, id, _| {
        if model(ctx, id) {
            Err(err("Model.Scale is not scriptable; use ScaleTo"))
        } else {
            Ok(false)
        }
    });
}
