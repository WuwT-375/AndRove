//! Properties under the names a place file stores them by.
//!
//! Studio saves several properties under a second name that scripts cannot index:
//! `BasePart.Size` is `size` in a file, `Color` is `Color3uint8`, an instance's attributes
//! are the `AttributesSerialize` blob. `gethiddenproperty` is how a script reads those
//! names. An instance received from a server usually holds its value under the stored name
//! already; one made here holds it under the name scripts use. This module answers the
//! stored name in both cases, so a save reads the same thing from either kind.

use super::world::{self, WorldRef};
use mlua::{Lua, ObjectLike, Value};
use serde_json::Value as Json;

/// (class, stored name, the name scripts use)
const TWINS: &[(&str, &str, &str)] = &[
    ("BasePart", "Color3uint8", "Color"),
    ("BasePart", "size", "Size"),
    ("BasePart", "MaterialVariantSerialized", "MaterialVariant"),
    ("Part", "shape", "Shape"),
    ("FormFactorPart", "formFactorRaw", "FormFactor"),
    ("TrussPart", "style", "Style"),
    ("TriangleMeshPart", "FluidFidelityInternal", "FluidFidelity"),
    ("MeshPart", "InitialSize", "MeshSize"),
    ("PartOperation", "InitialSize", "MeshSize"),
    ("GuiObject", "Sink", "InputSink"),
    ("Fire", "heat_xml", "Heat"),
    ("Fire", "size_xml", "Size"),
    ("Smoke", "opacity_xml", "Opacity"),
    ("Smoke", "riseVelocity_xml", "RiseVelocity"),
    ("Smoke", "size_xml", "Size"),
    ("Humanoid", "Health_XML", "Health"),
    ("BallSocketConstraint", "MaxFrictionTorqueXml", "MaxFrictionTorque"),
    ("WeldConstraint", "Part0Internal", "Part0"),
    ("WeldConstraint", "Part1Internal", "Part1"),
    ("Sound", "xmlRead_MinDistance_3", "RollOffMinDistance"),
    ("Sound", "xmlRead_MaxDistance_3", "RollOffMaxDistance"),
    ("DoubleConstrainedValue", "value", "Value"),
    ("IntConstrainedValue", "value", "Value"),
    ("Terrain", "AcquisitionMethod", "LastUsedModificationMethod"),
    ("MaterialService", "Use2022MaterialsXml", "Use2022Materials"),
    ("Players", "MaxPlayersInternal", "MaxPlayers"),
    ("Players", "PreferredPlayersInternal", "PreferredPlayers"),
    ("StarterPlayer", "AvatarJointUpgrade_SerializedRollout", "AvatarJointUpgrade"),
    ("PackageLink", "VersionIdSerialize", "VersionNumber"),
];

/// Roblox's defaults for the stored enums its API dump lists without one, because the
/// class that declares them cannot be created: (class, stored name, enum, item, value).
const ENUM_DEFAULTS: &[(&str, &str, &str, &str, i64)] = &[
    ("GuiObject", "Sink", "InputSink", "None", 0),
    ("TriangleMeshPart", "FluidFidelityInternal", "FluidFidelity", "Automatic", 0),
    ("FormFactorPart", "formFactorRaw", "FormFactor", "Brick", 1),
];

pub(super) fn bytes_of(value: &Json) -> Option<Vec<u8>> {
    match value {
        Json::String(text) => Some(text.as_bytes().to_vec()),
        Json::Object(map) => {
            let hex = map.get("$bytes_hex")?.as_str()?;
            (0..hex.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok())
                .collect()
        }
        _ => None,
    }
}

fn floats<const N: usize>(value: &Json) -> Option<[f32; N]> {
    let items = value.as_array()?;
    if items.len() != N {
        return None;
    }
    let mut out = [0.0; N];
    for (slot, item) in out.iter_mut().zip(items) {
        *slot = item.as_f64()? as f32;
    }
    Some(out)
}

/// One attribute value in the binary form Studio reads: a type byte, then the value.
/// `None` for a type this writer does not produce.
fn attribute_value(value: &Json) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let put_floats = |out: &mut Vec<u8>, kind: u8, values: &[f32]| {
        out.push(kind);
        for value in values {
            out.extend_from_slice(&value.to_le_bytes());
        }
    };
    match value {
        Json::String(text) => {
            out.push(0x02);
            out.extend_from_slice(&(text.len() as u32).to_le_bytes());
            out.extend_from_slice(text.as_bytes());
        }
        Json::Bool(flag) => out.extend_from_slice(&[0x03, u8::from(*flag)]),
        Json::Number(number) => {
            out.push(0x06);
            out.extend_from_slice(&number.as_f64()?.to_le_bytes());
        }
        Json::Object(map) if map.len() == 1 => {
            let (tag, inner) = map.iter().next()?;
            match tag.as_str() {
                "$bytes_hex" => {
                    let bytes = bytes_of(value)?;
                    out.push(0x02);
                    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                    out.extend_from_slice(&bytes);
                }
                "$udim" => {
                    let [scale, offset] = floats::<2>(inner)?;
                    out.push(0x09);
                    out.extend_from_slice(&scale.to_le_bytes());
                    out.extend_from_slice(&(offset as i32).to_le_bytes());
                }
                "$udim2" => {
                    let [x_scale, x_offset, y_scale, y_offset] = floats::<4>(inner)?;
                    out.push(0x0A);
                    for (scale, offset) in [(x_scale, x_offset), (y_scale, y_offset)] {
                        out.extend_from_slice(&scale.to_le_bytes());
                        out.extend_from_slice(&(offset as i32).to_le_bytes());
                    }
                }
                "$brickcolor" => {
                    out.push(0x0E);
                    out.extend_from_slice(&(inner.as_u64()? as u32).to_le_bytes());
                }
                "$color3" => put_floats(&mut out, 0x0F, &floats::<3>(inner)?),
                "$vector2" => put_floats(&mut out, 0x10, &floats::<2>(inner)?),
                "$vector3" => put_floats(&mut out, 0x11, &floats::<3>(inner)?),
                "$number_range" => put_floats(&mut out, 0x1B, &floats::<2>(inner)?),
                "$rect" => put_floats(&mut out, 0x1C, &floats::<4>(inner)?),
                "$cframe" => {
                    let position = floats::<3>(inner.get("position")?)?;
                    let rotation = floats::<9>(inner.get("rotation")?)?;
                    put_floats(&mut out, 0x14, &position);
                    // Rotation id 0: the nine matrix entries follow.
                    out.push(0);
                    for value in rotation {
                        out.extend_from_slice(&value.to_le_bytes());
                    }
                }
                _ => return None,
            }
        }
        _ => return None,
    }
    Some(out)
}

/// `AttributesSerialize` for a set of attributes: a count, then each name, type and value,
/// in name order. Attributes of a type this writer does not produce are left out.
pub(super) fn attributes_blob<'a>(attributes: impl Iterator<Item = (&'a String, &'a Json)>) -> Vec<u8> {
    let mut encoded: Vec<(&str, Vec<u8>)> = attributes
        .filter_map(|(name, value)| Some((name.as_str(), attribute_value(value)?)))
        .collect();
    if encoded.is_empty() {
        return Vec::new();
    }
    encoded.sort_unstable_by(|a, b| a.0.cmp(b.0));
    let mut out = (encoded.len() as u32).to_le_bytes().to_vec();
    for (name, value) in encoded {
        out.extend_from_slice(&(name.len() as u32).to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&value);
    }
    out
}

fn class_is(ctx: &WorldRef, id: &str, class: &str) -> bool {
    world::is_a(ctx, id, class)
}

/// The name scripts use for the property this instance stores as `key` (`Size` for
/// `size`), when the two are one value.
pub(super) fn script_name(ctx: &WorldRef, id: &str, key: &str) -> Option<&'static str> {
    TWINS
        .iter()
        .find(|(class, stored, _)| *stored == key && class_is(ctx, id, class))
        .map(|(_, _, public)| *public)
}

/// The value of a stored-name property, when this module is what knows it. `None` leaves
/// the read to the ordinary property path.
pub(super) fn read(
    lua: &Lua,
    ctx: &WorldRef,
    instance: &Value,
    id: &str,
    key: &str,
) -> mlua::Result<Option<Value>> {
    match key {
        "AttributesSerialize" => {
            // What the server sent is exact, for every attribute type.
            if let Some(bytes) = world::stored_property(ctx, id, "AttributesReplicate")
                .or_else(|| world::stored_property(ctx, id, "AttributesSerialize"))
                .as_ref()
                .and_then(bytes_of)
            {
                return Ok(Some(Value::String(lua.create_string(bytes)?)));
            }
            let blob = {
                let world = ctx.borrow();
                world.nodes.with_node(id, |node| {
                    node.attributes_known
                        .then(|| node.data.as_ref().map(|data| attributes_blob(data.attributes.iter())))
                        .flatten()
                })
            };
            Ok(match blob.flatten() {
                Some(blob) => Some(Value::String(lua.create_string(blob)?)),
                // Known to have none (no data at all), or never received: no attributes.
                None => Some(Value::String(lua.create_string("")?)),
            })
        }
        // Preserve received bytes unless the legacy rows superseded them.
        "CollisionGroupData"
            if class_is(ctx, id, "WorldRoot")
                && (world::stored_property(ctx, id, key).is_none()
                    || super::geometry::prefers_text_groups(&ctx.borrow(), id)) =>
        {
            let bytes = if class_is(ctx, id, "WorldModel") {
                super::services::model_collision_group_data(ctx, id)?
            } else {
                super::services::collision_group_data(ctx)?
            };
            Ok(Some(Value::String(lua.create_string(bytes)?)))
        }
        // A model's pivot is stored only once it has been set.
        "WorldPivotData" if class_is(ctx, id, "Model") => {
            let pivot = world::stored_property(ctx, id, "WorldPivotData")
                .or_else(|| world::stored_property(ctx, id, "WorldPivot"));
            Ok(Some(match pivot {
                Some(value) if !value.is_null() => world::value_from_json(lua, ctx, &value)?,
                _ => Value::Nil,
            }))
        }
        // Never replicated, so every client holds the default.
        "SourceAssetId" => Ok(Some(match world::stored_property(ctx, id, key) {
            Some(value) => world::value_from_json(lua, ctx, &value)?,
            None => Value::Integer(-1),
        })),
        // The capability set an instance restricts its scripts to: none unless set.
        // Servers send an empty set as the bare number 0; a real client still
        // reads a SecurityCapabilities value.
        "Capabilities" => match world::stored_property(ctx, id, key) {
            None => Ok(Some(super::reflection::empty_capabilities(lua)?)),
            Some(stored) => super::reflection::capabilities_from_mask(lua, &stored).transpose(),
        },
        "DefinesCapabilities" => Ok(Some(match world::stored_property(ctx, id, key) {
            Some(value) => world::value_from_json(lua, ctx, &value)?,
            None => Value::Boolean(false),
        })),
        "ForceR15" if class_is(ctx, id, "DataModel") => {
            Ok(Some(match world::stored_property(ctx, id, key) {
                Some(value) => world::value_from_json(lua, ctx, &value)?,
                None => Value::Boolean(false),
            }))
        }
        _ => {
            let Some((_, _, public)) = TWINS
                .iter()
                .find(|(class, stored, _)| *stored == key && class_is(ctx, id, class))
            else {
                return Ok(None);
            };
            // Held under the stored name: the ordinary path reads it.
            if world::stored_property(ctx, id, key).is_some() {
                return Ok(None);
            }
            // An ordinary read of the script-facing name, class defaults included.
            if let Value::UserData(userdata) = instance {
                if let Ok(value) = userdata.get::<Value>(*public) {
                    return Ok(Some(value));
                }
            }
            // Neither name has a value: Roblox's default, on an instance that holds
            // everything it was sent.
            let default = ENUM_DEFAULTS
                .iter()
                .find(|(class, stored, ..)| *stored == key && class_is(ctx, id, class))
                .filter(|_| world::holds_all_it_received(ctx, id));
            match default {
                Some((_, _, kind, item, number)) => {
                    let value = serde_json::json!({"$enum":{"type":kind,"name":item,"value":number}});
                    Ok(Some(world::value_from_json(lua, ctx, &value)?))
                }
                None => Ok(None),
            }
        }
    }
}

pub(super) fn install_accessories(ctx: &WorldRef) {
    world::register_method(ctx, "HumanoidDescription", "GetAccessories", get_accessories);
    world::register_method(ctx, "HumanoidDescription", "SetAccessories", set_accessories);
}

/// The rigid accessory slots of a HumanoidDescription: its comma-separated id
/// text property and the AccessoryType each id has (Roblox, checked).
const RIGID_ACCESSORY_SLOTS: [(&str, &str); 8] = [
    ("HatAccessory", "Hat"),
    ("HairAccessory", "Hair"),
    ("FaceAccessory", "Face"),
    ("NeckAccessory", "Neck"),
    ("ShouldersAccessory", "Shoulder"),
    ("FrontAccessory", "Front"),
    ("BackAccessory", "Back"),
    ("WaistAccessory", "Waist"),
];

fn accessory_entry(lua: &Lua, asset: i64, kind: &str, layered: bool) -> mlua::Result<mlua::Table> {
    let entry = lua.create_table()?;
    entry.set("AssetId", asset)?;
    entry.set("AccessoryType", super::enums::enum_item(lua, "AccessoryType", kind)?)?;
    entry.set("IsLayered", layered)?;
    let vector3: mlua::Table = lua.globals().get("Vector3")?;
    let new: mlua::Function = vector3.get("new")?;
    entry.set("Position", new.call::<Value>((0.0, 0.0, 0.0))?)?;
    entry.set("Rotation", new.call::<Value>((0.0, 0.0, 0.0))?)?;
    entry.set("Scale", new.call::<Value>((1.0, 1.0, 1.0))?)?;
    Ok(entry)
}

/// `HumanoidDescription:GetAccessories(includeRigidAccessories)` (Roblox,
/// checked): rigid ones come from the *Accessory id lists, layered ones from
/// SetAccessories; each entry has AssetId, AccessoryType, IsLayered,
/// Position, Rotation and Scale. A nil argument errors.
fn get_accessories(lua: &Lua, ctx: &WorldRef, id: &str, args: mlua::MultiValue) -> mlua::Result<mlua::MultiValue> {
    let include_rigid = match args.into_iter().next() {
        None | Some(Value::Nil) => return Err(mlua::Error::RuntimeError("Argument 1 missing or nil".into())),
        Some(Value::Boolean(b)) => b,
        Some(_) => true,
    };
    let out = lua.create_table()?;
    if include_rigid {
        for (property, kind) in RIGID_ACCESSORY_SLOTS {
            let text = world::get_property(ctx, id, property).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
            for part in text.split(',') {
                if let Ok(asset) = part.trim().parse::<i64>() {
                    out.raw_push(accessory_entry(lua, asset, kind, false)?)?;
                }
            }
        }
    }
    if let Some(serde_json::Value::Array(layered)) = world::stored_property(ctx, id, "__RoveLayeredAccessories") {
        for item in layered {
            let entry = super::values::from_json(lua, &item)?;
            if let Value::Table(t) = &entry {
                if let Some(kind) = item.get("__type").and_then(|v| v.as_str()) {
                    t.set("AccessoryType", super::enums::enum_item(lua, "AccessoryType", kind)?)?;
                    t.set("__type", Value::Nil)?;
                }
            }
            out.raw_push(entry)?;
        }
    }
    Ok(mlua::MultiValue::from_vec(vec![Value::Table(out)]))
}

/// `HumanoidDescription:SetAccessories(accessories, includeRigidAccessories)`:
/// layered entries are kept for GetAccessories; with includeRigid the rigid
/// slots are rewritten from the list's rigid entries (cleared otherwise).
fn set_accessories(lua: &Lua, ctx: &WorldRef, id: &str, args: mlua::MultiValue) -> mlua::Result<mlua::MultiValue> {
    let mut args = args.into_iter();
    let Some(Value::Table(list)) = args.next() else {
        return Err(mlua::Error::RuntimeError("Unable to cast value to Array".into()));
    };
    let include_rigid = !matches!(args.next(), Some(Value::Boolean(false)));
    let mut layered = Vec::new();
    let mut rigid: Vec<(String, i64)> = Vec::new();
    for entry in list.sequence_values::<Value>() {
        let Value::Table(entry) = entry? else { continue };
        let asset = match entry.get::<Value>("AssetId")? {
            Value::Integer(n) => n,
            Value::Number(n) => n as i64,
            _ => continue,
        };
        let kind = match entry.get::<Value>("AccessoryType")? {
            Value::UserData(item) => super::enums::enum_item_name(&item).unwrap_or_else(|_| "Unknown".into()),
            _ => "Unknown".into(),
        };
        let is_layered = entry.get::<Option<bool>>("IsLayered")?.unwrap_or(false);
        if is_layered {
            let mut json = serde_json::Map::new();
            json.insert("AssetId".into(), serde_json::json!(asset));
            json.insert("IsLayered".into(), serde_json::json!(true));
            json.insert("__type".into(), serde_json::json!(kind));
            if let Some(order) = entry.get::<Option<f64>>("Order")? {
                json.insert("Order".into(), serde_json::json!(order as i64));
            }
            if let Some(puff) = entry.get::<Option<f64>>("Puffiness")? {
                json.insert("Puffiness".into(), serde_json::json!(puff));
            }
            layered.push(serde_json::Value::Object(json));
        } else {
            rigid.push((kind, asset));
        }
    }
    world::set_engine_property(ctx, id, "__RoveLayeredAccessories", serde_json::Value::Array(layered), None)?;
    if include_rigid {
        for (property, kind) in RIGID_ACCESSORY_SLOTS {
            let ids: Vec<String> = rigid.iter().filter(|(k, _)| k == kind).map(|(_, a)| a.to_string()).collect();
            world::set_property(lua, ctx, id, property, serde_json::json!(ids.join(",")))?;
        }
    }
    Ok(mlua::MultiValue::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn workspace_group_save_checks_byte_lengths_and_preserves_boundary_rows() -> mlua::Result<()> {
        use std::{cell::RefCell, rc::Rc};
        let snapshot = |props: Json| json!({"version":1,"sequence":0,"services":{"Workspace":"ws"},
            "nodes":[{"id":"ws","class_name":"Workspace","name":"Workspace","properties":props}]});
        let lua = Lua::new();
        let save = |text: &str| -> mlua::Result<Vec<u8>> {
            let input = snapshot(json!({"CollisionGroups":text}));
            let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&input, None).unwrap()));
            let Some(Value::String(blob)) = read(&lua, &ctx, &Value::Nil, "ws", "CollisionGroupData")?
                else { panic!("missing saved groups") };
            Ok(blob.as_bytes().to_vec())
        };
        assert!(save("Default^0^-1\\Broken").is_err());
        assert!(save(&format!("Default^0^-1\\{}^1^-1", "é".repeat(128))).is_err());
        // Header + Default = 16 bytes. Fifteen 262-byte rows leave 150 bytes.
        let mut text = String::from("Default^0^-1");
        for i in 1..=15 {
            text.push_str(&format!("\\{i:02}{}^{i}^-1", "a".repeat(253)));
        }
        text.push_str(&format!("\\{}^16^-2", "z".repeat(143)));
        let bytes = save(&text)?;
        assert_eq!(bytes.len(), 4096);
        let hex: String = bytes.iter().map(|v| format!("{v:02x}")).collect();
        let saved = snapshot(json!({"CollisionGroupData":{"$bytes_hex":hex}}));
        let loaded = world::World::from_snapshot(&saved, None).unwrap();
        let table = super::super::geometry::query_groups(&loaded, "ws")?;
        assert_eq!(table.rows[1].name.len(), 255);
        assert_eq!(table.rows[16].mask, u32::MAX - 1);
        assert!(save(&text.replace("^16^-2", "z^16^-2")).is_err());
        Ok(())
    }

    #[test]
    fn saved_groups_round_trip_newer_text_over_old_binary() -> mlua::Result<()> {
        use std::{cell::RefCell, rc::Rc};
        let snapshot = |data| json!({"version":1,"sequence":0,"services":{"Workspace":"ws"},
            "nodes":[{"id":"ws","class_name":"Workspace","name":"Workspace",
                "properties":{"CollisionGroupData":data}}]});
        let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&snapshot(json!("")), None).unwrap()));
        let lua = Lua::new();
        let save = || read(&lua, &ctx, &Value::Nil, "ws", "CollisionGroupData");
        assert!(save()?.is_none()); // Original binary still authoritative.
        ctx.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":1,"actions":[
            {"kind":"set","sequence":1,"id":"ws","property":"CollisionGroups",
             "value":"Default^0^-9\\Ghost^3^-2"}
        ]}), None).unwrap();
        let Some(Value::String(blob)) = save()? else { panic!("stale binary would be saved") };
        let hex: String = blob.as_bytes().iter().map(|v| format!("{v:02x}")).collect();
        let restored = world::World::from_snapshot(&snapshot(json!({"$bytes_hex":hex})), None).unwrap();
        let groups = super::super::geometry::query_groups(&restored, "ws")?;
        assert_eq!(groups.rows.len(), 2);
        assert_eq!(groups.rows[1].id, 3);
        assert_eq!(groups.rows[1].name, "Ghost");
        assert!(!groups.collidable("Default","Ghost"));
        Ok(())
    }

    #[test]
    fn saved_model_groups_remain_local_while_using_workspace_rules() -> mlua::Result<()> {
        use std::{cell::RefCell, rc::Rc};
        let mut snapshot = json!({"version":1,"sequence":0,"services":{"Workspace":"ws"},
            "nodes":[
                {"id":"ws","class_name":"Workspace","properties":{"CollisionGroups":"Default^0^-1"}},
                {"id":"model","class_name":"WorldModel","parent":"ws","properties":{
                    "UseWorkspaceCollisionGroups":true,"CollisionGroups":"Default^0^-5\\Preview^2^-2"}}
            ]});
        let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&snapshot, None).unwrap()));
        let lua = Lua::new();
        let active = || super::super::geometry::query_groups(&ctx.borrow(), "model");
        assert_eq!(active()?.rows.len(), 1);
        let Some(Value::String(bytes)) = read(&lua, &ctx, &Value::Nil, "model", "CollisionGroupData")?
            else { panic!("model collision rules missing") };
        assert_eq!(active()?.rows.len(), 1);
        let hex: String = bytes.as_bytes().iter().map(|v| format!("{v:02x}")).collect();
        snapshot["nodes"][1]["properties"] = json!({
            "CollisionGroupData":{"$bytes_hex":hex},"UseWorkspaceCollisionGroups":true});
        let loaded = Rc::new(RefCell::new(world::World::from_snapshot(&snapshot, None).unwrap()));
        assert_eq!(super::super::geometry::query_groups(&loaded.borrow(), "model")?.rows.len(), 1);
        world::set_engine_property(&loaded, "model", "UseWorkspaceCollisionGroups", json!(false), None)?;
        let groups = super::super::geometry::query_groups(&loaded.borrow(), "model")?;
        assert_eq!(groups.rows[1].name, "Preview");
        assert_eq!(groups.rows[1].id, 2);
        assert!(!groups.collidable("Preview","Default"));
        Ok(())
    }

    #[test]
    fn attributes_are_written_in_the_form_studio_reads() {
        let one = serde_json::Map::from_iter([("test".to_owned(), json!("test"))]);
        assert_eq!(
            attributes_blob(one.iter()),
            b"\x01\0\0\0\x04\0\0\0test\x02\x04\0\0\0test"
        );
        let several = serde_json::Map::from_iter([
            ("b".to_owned(), json!(true)),
            ("a".to_owned(), json!(1.5)),
            ("v".to_owned(), json!({"$vector3":[1.0, 2.0, 3.0]})),
            ("skipped".to_owned(), json!({"$font":{}})),
        ]);
        let blob = attributes_blob(several.iter());
        // Three attributes, in name order: a (number), b (boolean), v (Vector3).
        assert_eq!(&blob[..4], &3u32.to_le_bytes());
        assert_eq!(&blob[4..9], b"\x01\0\0\0a");
        assert_eq!(blob[9], 0x06);
        assert_eq!(&blob[10..18], &1.5f64.to_le_bytes());
        assert_eq!(&blob[18..25], b"\x01\0\0\0b\x03\x01");
        assert_eq!(&blob[25..31], b"\x01\0\0\0v\x11");
        assert_eq!(blob.len(), 31 + 12);
        assert!(attributes_blob(serde_json::Map::new().iter()).is_empty());
        assert_eq!(bytes_of(&json!({"$bytes_hex":"00ff10"})), Some(vec![0, 255, 16]));
        assert_eq!(bytes_of(&json!({"$bytes_hex":"0g"})), None);
    }
}
