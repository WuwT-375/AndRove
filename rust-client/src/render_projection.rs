//! Bounded validator for the native session's local display projection.
//!
//! This module does not infer scene properties or fetch assets. It accepts the
//! frame produced by the official Luau host, retains it unchanged, and records
//! only visual asset references that occur in that frame.

use serde_json::Value;
use std::{
    collections::{BTreeSet, HashSet},
    io,
};

pub const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_PARTS: usize = 1800;
pub const MAX_GUI: usize = 600;
pub const MAX_PLAYERS: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct RenderAsset {
    pub kind: &'static str,
    pub reference: String,
    pub weight: Option<u16>,
    pub style: Option<u8>,
}

#[derive(Debug)]
pub struct RenderProjection {
    frame: Value,
    sequence: u64,
    assets: BTreeSet<RenderAsset>,
}

impl RenderProjection {
    pub fn frame(&self) -> &Value {
        &self.frame
    }

    pub fn into_frame(self) -> Value {
        self.frame
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub fn assets(&self) -> &BTreeSet<RenderAsset> {
        &self.assets
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RenderProjectionError {
    Unavailable,
    InvalidFrame(&'static str),
    TooLarge,
}

impl std::fmt::Display for RenderProjectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable => f.write_str("native render projection is unavailable"),
            Self::InvalidFrame(reason) => write!(f, "invalid native render projection: {reason}"),
            Self::TooLarge => f.write_str("native render projection exceeds the display budget"),
        }
    }
}

impl std::error::Error for RenderProjectionError {}

/// Validate a frame returned by `native::Session` for `{"op":"render"}`.
/// The original `Value` is retained unchanged, including SurfaceAppearance
/// color, alpha mode, and texture-map fields.
pub fn project_frame(frame: Value) -> Result<RenderProjection, RenderProjectionError> {
    let obj = frame
        .as_object()
        .ok_or(RenderProjectionError::Unavailable)?;
    if obj.get("version").and_then(Value::as_u64) != Some(2) {
        return Err(RenderProjectionError::Unavailable);
    }
    let sequence = obj
        .get("sequence")
        .and_then(|value| {
            value.as_u64().or_else(|| {
                let number = value.as_f64()?;
                (number.is_finite()
                    && number >= 0.0
                    && number <= 9_007_199_254_740_991.0
                    && number.fract() == 0.0)
                    .then_some(number as u64)
            })
        })
        .filter(|value| *value <= 9_007_199_254_740_991)
        .ok_or(RenderProjectionError::InvalidFrame(
            "sequence is missing or not an exact nonnegative integer",
        ))?;
    let parts = bounded_array(obj.get("parts"), MAX_PARTS, "parts")?;
    let gui = bounded_array(obj.get("gui"), MAX_GUI, "gui")?;
    let players = bounded_array(obj.get("players"), MAX_PLAYERS, "players")?;
    for part in parts {
        if part.get("id").and_then(Value::as_str).is_none()
            || part.get("class").and_then(Value::as_str).is_none()
        {
            return Err(RenderProjectionError::InvalidFrame(
                "part identity is incomplete",
            ));
        }
        if let Some(decals) = part.get("decals") {
            let Some(decals) = decals.as_array() else {
                return Err(RenderProjectionError::InvalidFrame(
                    "part decals are malformed",
                ));
            };
            if decals.len() > 12 {
                return Err(RenderProjectionError::InvalidFrame(
                    "part decal budget exceeded",
                ));
            }
        }
    }
    for item in gui {
        if item.get("id").and_then(Value::as_str).is_none()
            || item.get("class").and_then(Value::as_str).is_none()
        {
            return Err(RenderProjectionError::InvalidFrame(
                "GUI identity is incomplete",
            ));
        }
    }
    for player in players {
        if player.get("name").and_then(Value::as_str).is_none()
            || player.get("local").and_then(Value::as_bool).is_none()
        {
            return Err(RenderProjectionError::InvalidFrame(
                "player entry is malformed",
            ));
        }
    }
    let encoded_size = bounded_json_byte_len(&frame, MAX_FRAME_BYTES)?;
    if encoded_size > MAX_FRAME_BYTES {
        return Err(RenderProjectionError::TooLarge);
    }

    let mut collector = AssetCollector::default();
    if let Some(lights) = obj.get("lights") {
        for item in bounded_array(Some(lights), 16, "lights")? {
            let bounded = |v: &Value| v.as_f64().is_some_and(|n| n.abs() <= 1e8);
            let vector = |key: &str, dim| {
                item[key].as_array().is_some_and(|xs| xs.len() == dim && xs.iter().all(bounded))
            };
            let kind = item["kind"].as_str();
            if !matches!(kind, Some("point" | "spot" | "surface"))
                || !vector("at", 3) || !vector("color", 3)
                || !bounded(&item["range"]) || !bounded(&item["brightness"])
                || kind != Some("point") && (!vector("direction", 3) || !bounded(&item["angle"]))
                || kind == Some("surface") && (!vector("axis", 3) || !vector("half", 2))
            {
                return Err(RenderProjectionError::InvalidFrame("malformed light"));
            }
        }
    }
    if let Some(raw) = obj.get("effects") {
        let mut sprites = 0;
        let mut edges = 0;
        for item in bounded_array(Some(raw), 96, "effects")? {
            let invalid = RenderProjectionError::InvalidFrame("invalid effect packet");
            let Some(count @ 1..=256) = item.get("count").and_then(Value::as_u64) else {
                return Err(invalid);
            };
            let stride = match item.get("kind").and_then(Value::as_str) {
                Some("gui" | "particles") => {
                    if item["kind"] == "gui" && item.get("parent").and_then(Value::as_str).is_none() {
                        return Err(invalid);
                    }
                    sprites += count;
                    44
                }
                Some("beam" | "trail") if (2..=128).contains(&count) => {
                    edges += count;
                    32
                }
                _ => return Err(invalid),
            };
            let length = (count as usize * stride).div_ceil(3) * 4;
            if sprites > 1536 || edges > 1024 || item["id"].as_str().is_none()
                || item["data"].as_str().is_none_or(|s| s.len() != length)
            {
                return Err(invalid);
            }
            collector.add_asset("texture", item.get("texture"));
        }
    }
    for part in parts {
        if let Some(mesh) = part.get("mesh").and_then(Value::as_object) {
            collector.add_asset("mesh", mesh.get("id"));
            collector.add_asset("texture", mesh.get("texture"));
        }
        if let Some(appearance) = part.get("appearance").and_then(Value::as_object) {
            for field in ["colorMap", "normalMap", "roughnessMap", "metalnessMap", "emissiveMap"] {
                collector.add_asset("texture", appearance.get(field));
            }
        }
        if let Some(decals) = part.get("decals").and_then(Value::as_array) {
            for decal in decals.iter().take(12) {
                collector.add_asset("texture", decal.get("texture"));
            }
        }
        if let Some(clothing) = part.get("clothing").and_then(Value::as_object) {
            for reference in clothing.values() {
                collector.add_asset("texture", Some(reference));
            }
        }
    }
    for item in gui {
        collector.add_asset("texture", item.get("image"));
        collector.add_asset("texture", item.get("imageHover"));
        collector.add_asset("texture", item.get("imagePressed"));
        collector.add_font(item.get("fontFace"));
        if let Some(runs) = item.get("richRuns").and_then(Value::as_array) {
            for run in runs {
                collector.add_font(run.get("fontFace"));
            }
        }
    }

    let AssetCollector { assets, seen } = collector;
    drop(seen);

    Ok(RenderProjection {
        frame,
        sequence,
        assets,
    })
}

struct BoundedByteCount {
    bytes: usize,
    limit: usize,
    exceeded: bool,
}

impl io::Write for BoundedByteCount {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.write_all(buf)?;
        Ok(buf.len())
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.bytes = self.bytes.saturating_add(buf.len());
        if self.bytes > self.limit {
            self.exceeded = true;
            return Err(io::Error::other("frame byte limit exceeded"));
        }
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn bounded_json_byte_len(frame: &Value, limit: usize) -> Result<usize, RenderProjectionError> {
    let mut counter = BoundedByteCount {
        bytes: 0,
        limit,
        exceeded: false,
    };
    if let Err(err) = serde_json::to_writer(&mut counter, frame) {
        if counter.exceeded && err.is_io() {
            return Err(RenderProjectionError::TooLarge);
        }
        return Err(RenderProjectionError::InvalidFrame(
            "frame cannot be serialized",
        ));
    }
    Ok(counter.bytes)
}

fn bounded_array<'a>(
    value: Option<&'a Value>,
    max: usize,
    label: &'static str,
) -> Result<&'a [Value], RenderProjectionError> {
    let array = value
        .and_then(Value::as_array)
        .ok_or(RenderProjectionError::InvalidFrame(label))?;
    if array.len() > max {
        return Err(RenderProjectionError::InvalidFrame("item budget exceeded"));
    }
    Ok(array)
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum SeenAssetKey<'a> {
    Borrowed {
        kind: &'static str,
        reference: &'a str,
    },
    RbxAssetId {
        kind: &'static str,
        id: u64,
    },
    Font {
        family: &'a str,
        weight: u16,
        style: u8,
    },
}

enum CanonicalRef<'a> {
    Borrowed(&'a str),
    RbxAssetId {
        id: u64,
        canonical_raw: Option<&'a str>,
    },
}

impl<'a> CanonicalRef<'a> {
    fn into_owned(self) -> String {
        match self {
            Self::Borrowed(s) => s.to_owned(),
            Self::RbxAssetId { id, canonical_raw } => {
                canonical_raw.map_or_else(|| format!("rbxassetid://{id}"), str::to_owned)
            }
        }
    }
}

#[derive(Default)]
struct AssetCollector<'a> {
    seen: HashSet<SeenAssetKey<'a>>,
    assets: BTreeSet<RenderAsset>,
}

impl<'a> AssetCollector<'a> {
    fn add_asset(&mut self, kind: &'static str, value: Option<&'a Value>) {
        let Some(value) = value.and_then(Value::as_str) else {
            return;
        };
        let Some(parsed) = parse_canonical_asset_reference(value) else {
            return;
        };
        let key = match &parsed {
            CanonicalRef::Borrowed(reference) => SeenAssetKey::Borrowed { kind, reference },
            CanonicalRef::RbxAssetId { id, .. } => SeenAssetKey::RbxAssetId { kind, id: *id },
        };
        if !self.seen.insert(key) {
            return;
        }
        self.assets.insert(RenderAsset {
            kind,
            reference: parsed.into_owned(),
            weight: None,
            style: None,
        });
    }

    fn add_font(&mut self, value: Option<&'a Value>) {
        let Some(font) = value.and_then(Value::as_object) else {
            return;
        };
        let Some(family) = font.get("family").and_then(Value::as_str) else {
            return;
        };
        let Some(weight) = font.get("weight").and_then(Value::as_u64) else {
            return;
        };
        let Some(style) = font.get("style").and_then(Value::as_u64) else {
            return;
        };
        if !(100..=900).contains(&weight) || weight % 100 != 0 || style > 1 || family.len() > 512 {
            return;
        }
        let weight_u16 = weight as u16;
        let style_u8 = style as u8;
        let key = SeenAssetKey::Font {
            family,
            weight: weight_u16,
            style: style_u8,
        };
        if self.seen.contains(&key) {
            return;
        }
        let family_path = family
            .strip_prefix("rbxasset://fonts/families/")
            .and_then(|path| path.strip_suffix(".json"));
        let family_ok = family_path.is_some_and(|path| {
            !path.is_empty()
                && path
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        }) || parse_canonical_asset_reference(family).is_some();
        if !family_ok {
            return;
        }
        self.seen.insert(key);
        self.assets.insert(RenderAsset {
            kind: "font",
            reference: family.to_owned(),
            weight: Some(weight_u16),
            style: Some(style_u8),
        });
    }
}

fn parse_canonical_asset_reference(raw: &str) -> Option<CanonicalRef<'_>> {
    if raw.len() > 512 {
        return None;
    }
    let value = raw.trim();
    let (id, lowercase_prefix) = if let Some(id) = value.strip_prefix("rbxassetid://") {
        (Some(id), true)
    } else if let Some(id) = value.strip_prefix("RBXASSETID://") {
        (Some(id), false)
    } else {
        (None, false)
    };
    if let Some(id) = id {
        if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) {
            let parsed = id.parse::<u64>().ok().filter(|n| *n > 0)?;
            let canonical_raw = (lowercase_prefix && !id.starts_with('0')).then_some(value);
            return Some(CanonicalRef::RbxAssetId {
                id: parsed,
                canonical_raw,
            });
        }
    }
    let rest = value.strip_prefix("rbxasset://")?;
    let mut segments = rest.split('/');
    let family = segments.next()?;
    if !matches!(family, "textures" | "avatar") {
        return None;
    }
    if rest.contains("..")
        || rest
            .bytes()
            .any(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'.')))
        || !matches!(rest.rsplit('.').next()?, "png" | "jpg" | "jpeg" | "mesh")
    {
        return None;
    }
    Some(CanonicalRef::Borrowed(value))
}

#[cfg(test)]
fn canonical_asset_reference(raw: &str) -> Option<String> {
    parse_canonical_asset_reference(raw).map(CanonicalRef::into_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn frame() -> Value {
        json!({
            "version":2,"sequence":17,
            "parts":[{
                "id":"mesh:1","class":"MeshPart","name":"AvatarPart",
                "position":{"$vector3":[0,1,2]},"size":{"$vector3":[1,2,1]},
                "mesh":{"class":"MeshPart","id":"rbxassetid://0010","texture":"rbxassetid://11"},
                "appearance":{"color":{"$color3":[0.5,0.7,1.0]},"alphaMode":1,
                    "colorMap":"rbxassetid://12","normalMap":"rbxassetid://13",
                    "roughnessMap":"rbxassetid://14","metalnessMap":"rbxassetid://15"},
                "decals":[{"texture":"rbxasset://textures/face.png"}]
            }],
            "gui":[{"id":"gui:1","class":"TextLabel","image":""}],
            "players":[{"name":"Player","local":true}],
            "lighting":{"ClockTime":17},"skippedParts":0,"skippedGui":0
        })
    }

    #[test]
    fn local_light_packets_have_fixed_shapes_and_count_limits() {
        let mut f = frame();
        let point = json!({"kind":"point","at":[2,3,4],"range":16,"brightness":2,"color":[1,1,1]});
        f["lights"] = Value::Array(vec![point.clone(); 16]);
        assert!(project_frame(f.clone()).is_ok());
        f["lights"].as_array_mut().unwrap().push(point);
        assert!(project_frame(f.clone()).is_err());
        f["lights"].as_array_mut().unwrap().truncate(1);
        f["lights"][0]["kind"] = json!("surface");
        assert!(project_frame(f.clone()).is_err());
        let light = &mut f["lights"][0];
        light["angle"] = json!(90);
        light["direction"] = json!([1,0,0]);
        light["axis"] = json!([0,1,0]);
        light["half"] = json!([3,4]);
        assert!(project_frame(f.clone()).is_ok());
        for (key, bad) in [
            ("at", json!([1,0])),
            ("color", json!([null,0,0])),
            ("brightness", json!(1e200)),
            ("axis", json!(false)),
            ("half", json!([1,2,3])),
        ] {
            let mut malformed = f.clone();
            malformed["lights"][0][key] = bad;
            assert!(project_frame(malformed).is_err(), "{key}");
        }
    }

    #[test]
    fn effect_sources_share_the_texture_list_and_cannot_overrun_the_frame() {
        let mut sample = frame();
        let sprite = json!({
            "id":"effect:1","kind":"particles","count":1,"data":"A".repeat(59)+"=",
            "texture":"rbxassetid://11"
        });
        sample["effects"] = json!([sprite, {
            "id":"effect:2","kind":"beam","count":2,"data":"A".repeat(86)+"==",
            "texture":"rbxassetid://981"
        }]);
        let projected = project_frame(sample.clone()).unwrap();
        for id in ["rbxassetid://11", "rbxassetid://981"] {
            assert_eq!(
                projected
                    .assets()
                    .iter()
                    .filter(|a| a.reference == id)
                    .count(),
                1
            );
        }
        for (key, invalid) in [
            ("kind", json!("gui")),
            ("kind", json!("ribbon")),
            ("count", json!(0)),
            ("count", json!(257)),
            ("count", json!(1.25)),
            ("data", json!("bad")),
            ("id", Value::Null),
        ] {
            let mut bad = sample.clone();
            bad["effects"][0][key] = invalid;
            assert!(project_frame(bad).is_err(), "{key}");
        }
        sample["effects"] = Value::Array(vec![sprite.clone(); 97]);
        assert!(project_frame(sample.clone()).is_err());
        let mut full = sprite;
        full["count"] = json!(256);
        full["data"] = json!("A".repeat((44usize * 256).div_ceil(3) * 4));
        sample["effects"] = Value::Array(vec![full; 7]);
        assert!(project_frame(sample).is_err());
    }

    #[test]
    fn accepts_native_integral_float_sequence_and_rejects_fractional_or_unsafe_numbers() {
        let mut value = frame();
        value["sequence"] = serde_json::json!(7.0);
        let projection = project_frame(value.clone()).unwrap();
        assert_eq!(projection.sequence(), 7);
        assert_eq!(projection.frame(), &value);
        for bad in [
            serde_json::json!(7.5),
            serde_json::json!(-1),
            serde_json::json!(9007199254740992_u64),
        ] {
            value["sequence"] = bad;
            assert!(project_frame(value.clone()).is_err());
        }
    }

    #[test]
    fn preserves_surface_appearance_and_gates_only_observed_assets() {
        let original = frame();
        let projection = project_frame(original.clone()).unwrap();
        assert_eq!(projection.sequence(), 17);
        assert_eq!(projection.frame(), &original);
        let appearance = &projection.frame()["parts"][0]["appearance"];
        assert_eq!(appearance["alphaMode"], 1);
        assert_eq!(appearance["color"]["$color3"][1], 0.7);
        for id in 12..=15 {
            assert!(projection.assets().contains(&RenderAsset {
                kind: "texture",
                reference: format!("rbxassetid://{id}"),
                weight: None,
                style: None,
            }));
        }
        assert!(!projection
            .assets()
            .iter()
            .any(|asset| asset.reference.ends_with("99")));
    }

    #[test]
    fn rejects_missing_native_projection_without_fabricating_a_frame() {
        assert_eq!(
            project_frame(json!({"ok":true})).unwrap_err(),
            RenderProjectionError::Unavailable
        );
    }

    #[test]
    fn enforces_shape_and_serialized_size_budgets() {
        let mut malformed = frame();
        malformed["parts"] = json!([{"class":"Part"}]);
        assert!(matches!(
            project_frame(malformed),
            Err(RenderProjectionError::InvalidFrame(_))
        ));
        let mut oversized = frame();
        oversized["lighting"]["large"] = Value::String("x".repeat(MAX_FRAME_BYTES));
        assert_eq!(
            project_frame(oversized).unwrap_err(),
            RenderProjectionError::TooLarge
        );
    }

    #[test]
    fn asset_canonicalization_rejects_unreferenced_or_unsafe_locations() {
        assert_eq!(
            canonical_asset_reference(" rbxassetid://0007 ").as_deref(),
            Some("rbxassetid://7")
        );
        assert!(canonical_asset_reference("rbxasset://textures/../secret.png").is_none());
        assert!(canonical_asset_reference("file:///etc/passwd").is_none());
    }

    #[test]
    fn deduplicates_repeated_assets_and_fonts_and_counts_bytes_without_vec() {
        let mut repeated = frame();
        repeated["parts"] = json!((0..64)
            .map(|i| {
                json!({
                    "id": format!("p:{i}"),
                    "class": "MeshPart",
                    "mesh": {"id": if i % 2 == 0 { "rbxassetid://10" } else { "rbxassetid://0010" }, "texture": "rbxasset://textures/face.png"},
                })
            })
            .collect::<Vec<_>>());
        repeated["gui"] = json!((0..32)
            .map(|i| {
                json!({
                    "id": format!("g:{i}"),
                    "class": "TextLabel",
                    "image": "rbxassetid://77",
                    "fontFace": {"family": "rbxasset://fonts/families/GothamSSm.json", "weight": 400, "style": 0}
                })
            })
            .collect::<Vec<_>>());
        let expected_bytes = serde_json::to_vec(&repeated).unwrap().len();
        assert_eq!(
            bounded_json_byte_len(&repeated, MAX_FRAME_BYTES).unwrap(),
            expected_bytes
        );
        assert_eq!(
            bounded_json_byte_len(&repeated, expected_bytes - 1).unwrap_err(),
            RenderProjectionError::TooLarge
        );
        let projected = project_frame(repeated).unwrap();
        assert_eq!(projected.assets().len(), 4);
    }
}
