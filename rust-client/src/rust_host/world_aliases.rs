//! Wire names that project onto public engine properties.
use serde_json::{json, Value};
use super::world::class_is_a_pub as is_a;

// Receipts can precede numeric enum conversion. A tagged value of a
// different enum type must not compare equal just because its number matches.
pub(crate) fn received_part_type(value: &Value) -> Option<i64> {
    if !value.is_i64() && !value.get("$enum").is_some_and(|e| e["type"] == "PartType") {
        return None;
    }
    let item = value.get("$enum").unwrap_or(value);
    item.get("value").unwrap_or(item).as_i64().filter(|v| (0..=5).contains(v))
}

fn stored_enum(value: &Value, ty: &str) -> Result<Option<Value>, String> {
    if value.get("$enum").is_some_and(|item| item["type"] != ty) {
        return Err(format!("expected {ty}"));
    }
    let kind = value.get("$enum").map_or(value, |item| &item["value"]);
    let n = kind.as_i64().ok_or_else(|| format!("expected {ty}"))?;
    let name = super::enums::catalog_name(ty, n).ok_or_else(|| format!("invalid {ty}"))?;
    Ok(Some(json!({"$enum":{"type":ty,"name":name,"value":n}})))
}

fn has_mesh_size(class: &str) -> bool {
    class == "MeshPart" || is_a(class, "PartOperation")
}

// Keep decoding, override clearing and signal routing on the same names.
macro_rules! property_aliases {
    ($forward:ident, $reverse:ident, $(($class:literal, $stored:literal, $public:literal)),+ $(,)?) => {
        pub(super) fn $forward(class: &str, key: &str) -> Option<&'static str> {
            match (class, key) {
                $(($class, $stored) => Some($public),)+
                _ => None,
            }
        }
        pub(super) fn $reverse(class: &str, key: &str) -> Option<&'static str> {
            match (class, key) {
                $(($class, $public) => Some($stored),)+
                _ => None,
            }
        }
    };
}

// Emit the same ordered spellings for pre-create receipts as for getters.
macro_rules! mover_aliases {
    ($(($class:literal, $stored:literal, $public:literal)),+ $(,)?) => {
        property_aliases! { mover_public, mover_wire, $(($class, $stored, $public)),+ }
        pub(super) const MOVER_FIELDS: &[(&str, &[&str])] = &[
            $(($class, &[$public, $stored])),+
        ];
    }
}

mover_aliases! {
    ("BodyForce", "force", "Force"),
    ("BodyThrust", "force", "Force"),
    ("BodyThrust", "location", "Location"),
    ("BodyGyro", "cframe", "CFrame"),
    ("BodyGyro", "maxTorque", "MaxTorque"),
    ("BodyAngularVelocity", "maxTorque", "MaxTorque"),
    ("BodyAngularVelocity", "angularvelocity", "AngularVelocity"),
    ("BodyPosition", "maxForce", "MaxForce"),
    ("BodyPosition", "position", "Position"),
    ("BodyVelocity", "maxForce", "MaxForce"),
    ("BodyVelocity", "velocity", "Velocity"),
}

fn numeric_public(class: &str, key: &str) -> Option<&'static str> {
    if (class,key) == ("Humanoid","Health_XML") { return Some("Health"); }
    rove_client_core::world::ordered_numeric_aliases(class).iter()
        .find_map(|(_, pair)| (pair[1] == key).then_some(pair[0]))
}

pub(super) fn ordered_numeric_wire(class: &str, key: &str) -> Option<&'static str> {
    rove_client_core::world::ordered_numeric_aliases(class).iter()
        .find_map(|(_, pair)| (pair[0] == key).then_some(pair[1]))
}

pub(crate) fn from_wire(class: &str, key: &str, value: &Value) -> Result<Option<Value>, String> {
    match (class, key) {
        (_, "archivable") => value.as_bool().map(|v| Some(json!(v)))
            .ok_or_else(|| "received archivable must be a boolean".into()),
        (_, "Color3uint8") if is_part(class) => Ok(Some(color3uint8(value)?)),
        (_, "CollisionGroupReplicate") if is_part(class) => Ok(Some(collision_group(value)?)),
        (_, "MaterialVariantSerialized") if is_part(class) => value.as_str()
            .map(|name| Some(json!(name)))
            .ok_or_else(|| "received MaterialVariantSerialized must be a string".into()),
        ("Humanoid", "MoveDirectionInternal") => Ok(Some(value.clone())),
        _ if mover_public(class, key).is_some() => Ok(Some(value.clone())),
        ("IntConstrainedValue", "value") => value.as_i64()
            .map(|n| Some(json!(n)))
            .ok_or_else(|| "received IntConstrainedValue.value must be an int64".into()),
        _ if numeric_public(class, key).is_some() => {
            if value.is_number() || matches!(value["$number"].as_str(), Some("inf" | "-inf")) {
                Ok(Some(value.clone()))
            } else {
                Err(format!("received {key} must be a number"))
            }
        }
        (_, "shape") if is_a(class, "Part") => stored_enum(value, "PartType"),
        (_, "formFactorRaw") if is_a(class, "FormFactorPart") => stored_enum(value, "FormFactor"),
        ("TrussPart", "style") => stored_enum(value, "Style"),
        (_, "FluidFidelityInternal") if is_a(class, "TriangleMeshPart") => stored_enum(value, "FluidFidelity"),
        ("MeshPart", "RenderFidelityReplicate") => stored_enum(value, "RenderFidelity"),
        ("StarterPlayer", "AvatarJointUpgrade_SerializedRollout") => stored_enum(value, "RolloutState"),
        ("Terrain", "AcquisitionMethod") => stored_enum(value, "TerrainAcquisitionMethod"),
        ("MaterialService", "Use2022MaterialsXml") => value.as_bool()
            .map(|v| Some(json!(v)))
            .ok_or_else(|| "received Use2022MaterialsXml must be a boolean".into()),
        (_, "PlayingReplicating") if is_video(class) => value.as_bool()
            .map(|v| Some(json!(v)))
            .ok_or_else(|| "received PlayingReplicating must be a boolean".into()),
        ("PackageLink", "VersionIdSerialize") => value.as_i64()
            .map(|v| Some(json!(v)))
            .ok_or_else(|| "received VersionIdSerialize must be an int64".into()),
        (_, "InitialSize") if has_mesh_size(class) => {
            if value["$vector3"].as_array().is_some_and(|v| v.len() == 3 && v.iter().all(Value::is_number)) {
                Ok(Some(value.clone()))
            } else {
                Err("received InitialSize must be a Vector3".into())
            }
        }
        ("Players", "MaxPlayersInternal" | "PreferredPlayersInternal") => value.as_i64()
            .filter(|n| i32::try_from(*n).is_ok())
            .map(|n| Some(json!(n)))
            .ok_or_else(|| format!("received {key} must be an int32")),
        ("Player", "AccountAgeReplicate" | "FollowUserIdReplicated") => Ok(Some(value.clone())),
        ("Player", "MembershipTypeReplicate") => {
            let Some(n) = value.as_i64() else { return Ok(Some(value.clone())) };
            let Some(name) = super::enums::catalog_name("MembershipType", n) else {
                return Ok(Some(value.clone()));
            };
            Ok(Some(json!({"$enum":{"type":"MembershipType","name":name,"value":n}})))
        }
        ("WeldConstraint", "Part0Internal" | "Part1Internal") => Ok(Some(value.clone())),
        _ => Ok(None),
    }
}

/// Decode the wire `Color3uint8` into a tagged Color3. The canonical encoding
/// is `{$color3:[r,g,b]}` with 0..1 floats, but the compact/ISR paths can hand
/// over a bare triple or a 0..255 byte triple. Normalise all of them.
fn color3uint8(value: &Value) -> Result<Value, String> {
    // Null means the stream omitted the color; keep it null and let the
    // constructor default resolve it at read time.
    if value.is_null() {
        return Ok(Value::Null);
    }
    let err = || format!("received Color3uint8 must be a tagged Color3 (got {value})");
    let raw = match value.get("$color3").unwrap_or(value) {
        Value::Array(items) => {
            let [r,g,b] = items.as_slice() else { return Err(err()); };
            [r,g,b]
        }
        Value::Object(map) => [
            map.get("r").ok_or_else(err)?,
            map.get("g").ok_or_else(err)?,
            map.get("b").ok_or_else(err)?,
        ],
        _ => return Err(err()),
    };
    let mut out = [0f64; 3];
    let mut byte_scale = false;
    for (i, item) in raw.iter().enumerate() {
        let number = item.as_f64().ok_or_else(err)?;
        if !number.is_finite() {
            return Err("received Color3uint8 component is out of range".into());
        }
        if number > 1.0 {
            byte_scale = true;
        }
        out[i] = number;
    }
    let limit = if byte_scale { 255.0 } else { 1.0 };
    for number in &mut out {
        if !(0.0..=limit).contains(number) {
            return Err("received Color3uint8 component is out of range".into());
        }
        if byte_scale {
            *number /= 255.0;
        }
    }
    Ok(json!({"$color3": [out[0], out[1], out[2]]}))
}

fn collision_group(value: &Value) -> Result<Value, String> {
    let bytes = if let Some(text) = value.as_str() {
        text.as_bytes().to_vec()
    } else if let Some(hex) = value.get("$bytes_hex").and_then(Value::as_str) {
        if hex.len() % 2 != 0 || hex.len() > 2 * 1024 * 1024 {
            return Err("invalid CollisionGroupReplicate byte-string length".into());
        }
        let mut bytes = Vec::with_capacity(hex.len() / 2);
        for pair in hex.as_bytes().chunks_exact(2) {
            let digit = |b: u8| match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                b'A'..=b'F' => Some(b - b'A' + 10),
                _ => None,
            };
            let hi = digit(pair[0]).ok_or("invalid CollisionGroupReplicate byte-string hex")?;
            let lo = digit(pair[1]).ok_or("invalid CollisionGroupReplicate byte-string hex")?;
            bytes.push((hi << 4) | lo);
        }
        bytes
    } else {
        return Err(
            "received CollisionGroupReplicate must be a string or tagged byte-string".into(),
        );
    };
    if bytes.is_empty() {
        return Err("received CollisionGroupReplicate is missing its group ID".into());
    }
    if bytes.len() == 1 {
        return Ok(json!("Default"));
    }
    let name = &bytes[1..];
    Ok(match std::str::from_utf8(name) {
        Ok(name) => json!(name),
        Err(_) => {
            json!({"$bytes_hex": name.iter().map(|b| format!("{b:02x}")).collect::<String>()})
        }
    })
}

fn is_video(class: &str) -> bool {
    matches!(class, "VideoFrame" | "VideoPlayer")
}

fn is_part(class: &str) -> bool {
    matches!(
        class,
        "BasePart"
            | "Part"
            | "MeshPart"
            | "UnionOperation"
            | "WedgePart"
            | "CornerWedgePart"
            | "TrussPart"
            | "Seat"
            | "VehicleSeat"
            | "SpawnLocation"
    ) || super::world::class_chain(class)
        .iter()
        .any(|base| base == "BasePart")
}
pub(crate) fn canonical_key(class: &str, wire_key: &str) -> Option<&'static str> {
    match wire_key {
        "shape" if is_a(class, "Part") => return Some("Shape"),
        "formFactorRaw" if is_a(class, "FormFactorPart") => return Some("FormFactor"),
        "style" if class == "TrussPart" => return Some("Style"),
        "FluidFidelityInternal" if is_a(class, "TriangleMeshPart") => return Some("FluidFidelity"),
        // MeshPart.RenderFidelity is NotReplicated; the server sends it under
        // this hidden name (a received Precise mesh reads Precise on a real
        // 0.751 client, 23 Dec 2026).
        "RenderFidelityReplicate" if class == "MeshPart" => return Some("RenderFidelity"),
        "InitialSize" if has_mesh_size(class) => return Some("MeshSize"),
        "AvatarJointUpgrade_SerializedRollout" if class == "StarterPlayer" => return Some("AvatarJointUpgrade"),
        "AcquisitionMethod" if class == "Terrain" => return Some("LastUsedModificationMethod"),
        "Use2022MaterialsXml" if class == "MaterialService" => return Some("Use2022Materials"),
        "VersionIdSerialize" if class == "PackageLink" => return Some("VersionNumber"),
        "PlayingReplicating" if is_video(class) => return Some("Playing"),
        _ => {}
    }
    if class == "Players" {
        match wire_key {
            "MaxPlayersInternal" => return Some("MaxPlayers"),
            "PreferredPlayersInternal" => return Some("PreferredPlayers"),
            _ => {}
        }
    }
    if class == "Player" {
        match wire_key {
            "AccountAgeReplicate" => return Some("AccountAge"),
            "FollowUserIdReplicated" => return Some("FollowUserId"),
            "MembershipTypeReplicate" => return Some("MembershipType"),
            _ => {}
        }
    }
    if wire_key == "archivable" { return Some("Archivable"); }
    if class == "Humanoid" && wire_key == "MoveDirectionInternal" { return Some("MoveDirection"); }
    if class == "WeldConstraint" {
        match wire_key {
            "Part0Internal" => return Some("Part0"),
            "Part1Internal" => return Some("Part1"),
            _ => {}
        }
    }
    let key = match wire_key {
        "Color3uint8" => "Color",
        "CollisionGroupReplicate" => "CollisionGroup",
        "MaterialVariantSerialized" => "MaterialVariant",
        _ => return numeric_public(class, wire_key).or_else(|| mover_public(class, wire_key)),
    };
    is_part(class).then_some(key)
}
/// Humanoid.MoveDirection and the replicated MoveDirectionInternal are one
/// field in RobloxPlayer (both getters read Humanoid+140: `sub_1004E9A44`,
/// `sub_1004E9A4C`), so another player's Humanoid reads the direction its
/// owner (or, in server-authority places, the server) replicated.
pub(crate) fn wire_key(class: &str, public_key: &str) -> Option<&'static str> {
    match public_key {
        "Shape" if is_a(class, "Part") => return Some("shape"),
        "FormFactor" if is_a(class, "FormFactorPart") => return Some("formFactorRaw"),
        "Style" if class == "TrussPart" => return Some("style"),
        "FluidFidelity" if is_a(class, "TriangleMeshPart") => return Some("FluidFidelityInternal"),
        "RenderFidelity" if class == "MeshPart" => return Some("RenderFidelityReplicate"),
        "MeshSize" if has_mesh_size(class) => return Some("InitialSize"),
        "AvatarJointUpgrade" if class == "StarterPlayer" => return Some("AvatarJointUpgrade_SerializedRollout"),
        "LastUsedModificationMethod" if class == "Terrain" => return Some("AcquisitionMethod"),
        "Use2022Materials" if class == "MaterialService" => return Some("Use2022MaterialsXml"),
        "VersionNumber" if class == "PackageLink" => return Some("VersionIdSerialize"),
        // VideoFrame/VideoPlayer.Playing is NotReplicated; the server sends the
        // play state as PlayingReplicating. Read on a real 0.751 client, 23 Dec
        // 2026: a received VideoFrame that the server started reads Playing true.
        "Playing" if is_video(class) => return Some("PlayingReplicating"),
        _ => {}
    }
    if class == "Players" {
        match public_key {
            "MaxPlayers" => return Some("MaxPlayersInternal"),
            "PreferredPlayers" => return Some("PreferredPlayersInternal"),
            _ => {}
        }
    }
    if class == "Player" {
        match public_key {
            "AccountAge" => return Some("AccountAgeReplicate"),
            "FollowUserId" => return Some("FollowUserIdReplicated"),
            "MembershipType" => return Some("MembershipTypeReplicate"),
            _ => {}
        }
    }
    if public_key == "Archivable" { return Some("archivable"); }
    if class == "Humanoid" && public_key == "MoveDirection" { return Some("MoveDirectionInternal"); }
    // A WeldConstraint replicates its parts as Part0Internal and Part1Internal
    // (Part0 and Part1 are their accessors); read without them, a server-made
    // weld had no parts, so weird strict dad's door leaf never followed its
    // hinge when the server swung the door open.
    if class == "WeldConstraint" {
        match public_key {
            "Part0" => return Some("Part0Internal"),
            "Part1" => return Some("Part1Internal"),
            _ => {}
        }
    }
    let key = match public_key {
        "Color" => "Color3uint8",
        "CollisionGroup" => "CollisionGroupReplicate",
        "MaterialVariant" => "MaterialVariantSerialized",
        // An explicit Health takes priority over Health_XML across receipts.
        "Health" if class == "Humanoid" => return Some("Health_XML"),
        _ => return ordered_numeric_wire(class, public_key).or_else(|| mover_wire(class, public_key)),
    };
    is_part(class).then_some(key)
}

pub(crate) fn is_lightweight_asset(key: &str) -> bool {
    matches!(
        key,
        "ModelMeshData"
            | "ModelMeshCFrame"
            | "ModelMeshSize"
            | "MeshId"
            | "MeshContent"
            | "TextureID"
            | "TextureId"
            | "Texture"
            | "TextureContent"
            | "TexturePack"
            | "Image"
            | "ImageContent"
            | "ColorMap"
            | "ColorMapContent"
            | "NormalMap"
            | "NormalMapContent"
            | "MetalnessMap"
            | "MetalnessMapContent"
            | "RoughnessMap"
            | "RoughnessMapContent"
            | "SoundId"
            | "AudioContent"
            | "Video"
            | "VideoContent"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn received_collision_groups_keep_unregistered_names() {
        // Wire form: one group-id byte, then the name (FTAP: "\u{3}Players").
        assert_eq!(from_wire("Part", "CollisionGroupReplicate", &json!("\u{3}Players")).unwrap(), Some(json!("Players")));
        assert_eq!(from_wire("Part", "CollisionGroupReplicate", &json!("\u{0}")).unwrap(), Some(json!("Default")));
        // A name no group has (id -1) arrives as non-UTF-8 bytes; the name itself must
        // survive: the sUNC place hands its result link to the client this way
        // (CollisionGroup "[uGh7|fNUO" on a FreakyBox part, 6 Dec 2026).
        let hex: String = std::iter::once(0xffu8).chain(*b"[uGh7|fNUO").map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            from_wire("MeshPart", "CollisionGroupReplicate", &json!({"$bytes_hex": hex})).unwrap(),
            Some(json!("[uGh7|fNUO"))
        );
    }
}
