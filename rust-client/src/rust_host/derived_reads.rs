//! Properties a real client never receives under their own name because they
//! are another view of a field that is replicated: Roblox's API marks them
//! NotReplicated, and the client answers them from the replicated field (or,
//! for HumanoidDescription, from the description's child instances).
//!
//! Each read here is taken only when the instance holds nothing of its own
//! under the asked name, so a value a script set (or an instance made with
//! one) still reads back as set.
use super::world::{self, World};
use serde_json::Value as Json;

/// The replicated name `key` reads through on `class`, when the two are one field.
fn same_field(class: &str, key: &str) -> Option<&'static str> {
    // Decal.ColorMap is the newer name of Decal.Texture (Texture inherits it):
    // read on a real 0.751 client, 23 Dec 2026, a received Decal under a Head
    // has Texture and ColorMap both rbxassetid://7132019, and a Texture both
    // rbxassetid://168194931; only Texture/TextureContent replicate.
    if world::class_is_a(class, "Decal") {
        return match key {
            "ColorMap" => Some("Texture"),
            "ColorMapContent" => Some("TextureContent"),
            _ => None,
        };
    }
    match (class, key) {
        // UICorner.CornerRadius is not replicated; the four corner radii are.
        // Read on a real 0.751 client, 23 Dec 2026: a received UICorner whose
        // corners are all UDim(0.05, 0) reads CornerRadius UDim(0.05, 0).
        ("UICorner", "CornerRadius") => Some("TopLeftRadius"),
        // PackageLink.PackageId/PackageContent are the readable views of the
        // saved PackageIdSerialize/PackageContentSerialize pair. Read on a real
        // 0.751 client, 23 Dec 2026: a received PackageLink reads PackageId
        // rbxassetid://4999905445 and the matching PackageContent.
        ("PackageLink", "PackageId") => Some("PackageIdSerialize"),
        ("PackageLink", "PackageContent") => Some("PackageContentSerialize"),
        // Sound.PlaybackSpeed is NotReplicated; the server sends the field
        // under its deprecated name Pitch. Read on a real 0.751 client, 23 Dec
        // 2026 (Brookhaven ZipLineHandle sound): Pitch 12 and PlaybackSpeed 12.
        ("Sound", "PlaybackSpeed") => Some("Pitch"),
        _ => None,
    }
}

/// The other name of an asset address, which holds the same field as `key`.
fn address_pair(class: &str, key: &str) -> Option<&'static str> {
    match key {
        "ColorMap" if world::class_is_a(class, "Decal") => Some("ColorMapContent"),
        "ColorMapContent" if world::class_is_a(class, "Decal") => Some("ColorMap"),
        "PackageId" if class == "PackageLink" => Some("PackageContent"),
        "PackageContent" if class == "PackageLink" => Some("PackageId"),
        _ => None,
    }
}

/// HumanoidDescription's per-part properties: (property, BodyPart enum value,
/// BodyPartDescription field).
const BODY_PARTS: &[(&str, i64, &str)] = &[
    ("HeadColor", 0, "Color"),
    ("TorsoColor", 1, "Color"),
    ("LeftArmColor", 2, "Color"),
    ("RightArmColor", 3, "Color"),
    ("LeftLegColor", 4, "Color"),
    ("RightLegColor", 5, "Color"),
    ("Head", 0, "AssetId"),
    ("Torso", 1, "AssetId"),
    ("LeftArm", 2, "AssetId"),
    ("RightArm", 3, "AssetId"),
    ("LeftLeg", 4, "AssetId"),
    ("RightLeg", 5, "AssetId"),
];

/// What the instance holds of its own under `key`. A received instance is never
/// sent these names, so what it holds under them beyond a script's write is
/// the constructor's default, filled in when the node was materialized.
fn own_values(world: &World, id: &str, key: &str) -> [Option<Json>; 2] {
    let (set, held) = world::stored_parts(world, id, key);
    let received = world.nodes.server_owned(id) == Some(true);
    [set, held.filter(|_| !received)]
}

fn holds_own(world: &World, id: &str, key: &str) -> bool {
    own_values(world, id, key).into_iter().flatten().any(|v| !v.is_null())
}

fn holds_address(world: &World, id: &str, key: &str) -> bool {
    own_values(world, id, key).into_iter().flatten().any(|value| match &value {
        Json::Null => false,
        Json::String(text) => !text.is_empty(),
        other => match other.get("$content") {
            Some(content) => {
                content.get("object_id").is_some()
                    || content.get("uri_hex").and_then(Json::as_str).is_some_and(|hex| !hex.is_empty())
                    || content.get("uri").and_then(Json::as_str).is_some_and(|uri| !uri.is_empty())
            }
            None => true,
        },
    })
}

fn enum_number(value: &Json) -> Option<i64> {
    value.as_i64().or_else(|| value.get("$enum")?.get("value")?.as_i64())
}

/// A HumanoidDescription keeps its body parts as BodyPartDescription children
/// (one per BodyPart), and its HeadColor..RightLegColor and Head..RightLeg
/// properties read them: none of those six colours or ids replicate. Read on a
/// real 0.751 client, 23 Dec 2026: a received HumanoidDescription whose Head
/// BodyPartDescription has Color (163,162,165) reads HeadColor (163,162,165).
fn body_part(world: &World, id: &str, key: &str) -> Option<Json> {
    let (_, part, field) = BODY_PARTS.iter().find(|(name, ..)| *name == key)?;
    world::world_children(world, id).into_iter().find_map(|child| {
        if world.nodes.class_name(&child) != Some("BodyPartDescription") {
            return None;
        }
        let which = world::get_property_from_world(world, &child, "BodyPart").ok()?;
        (enum_number(&which) == Some(*part))
            .then(|| world::get_property_from_world(world, &child, field).ok())
            .flatten()
    })
}

/// Whether a read of `key` must take the full property path: the fast read of a
/// received node's stored fields would answer these names with the class
/// default instead of the field they are a view of.
pub(super) fn derives(class: &str, key: &str) -> bool {
    match key {
        "ColorMap" | "ColorMapContent" | "CornerRadius" | "PackageId" | "PackageContent"
        | "PlaybackSpeed" => same_field(class, key).is_some(),
        "Playing" => matches!(class, "VideoFrame" | "VideoPlayer"),
        _ => class == "HumanoidDescription" && BODY_PARTS.iter().any(|(name, ..)| *name == key),
    }
}

/// The value `key` takes from the field it is a view of, or `None` to leave the
/// read to the ordinary path.
pub(super) fn read(world: &World, id: &str, class: &str, key: &str) -> Option<Json> {
    // Every read passes here: leave all other names at one comparison.
    if !matches!(
        key,
        "ColorMap" | "ColorMapContent" | "CornerRadius" | "PackageId" | "PackageContent"
            | "PlaybackSpeed"
    ) && class != "HumanoidDescription"
    {
        return None;
    }
    if class == "HumanoidDescription" {
        if !BODY_PARTS.iter().any(|(name, ..)| *name == key) || holds_own(world, id, key) {
            return None;
        }
        return body_part(world, id, key);
    }
    let field = same_field(class, key)?;
    let own = match address_pair(class, key) {
        // An empty address names nothing: an instance made here holds one for
        // both names from its constructor.
        Some(pair) => holds_address(world, id, key) || holds_address(world, id, pair),
        None => holds_own(world, id, key),
    };
    if own {
        return None;
    }
    world::get_property_from_world(world, id, field).ok()
}

/// Script-readable members a real client cannot answer. PackageLink's
/// SerializedDefaultAttributes is the one BinaryString property scripts may
/// read (API dump 0.751), and the read fails: read on a real 0.751 client,
/// 23 Dec 2026, pcall of it returns false on a received PackageLink. The
/// message was not captured; this one names the property and its type.
pub(super) fn install(ctx: &world::WorldRef) {
    world::register_class_keyed_getter(ctx, "PackageLink", "SerializedDefaultAttributes", |_, _, _, key| {
        Err(mlua::Error::RuntimeError(format!("{key} of type BinaryString cannot be read")))
    });
}
