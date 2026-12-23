//! Terrain material slots and tints, scoped to one Terrain instance.
//! https://create.roblox.com/docs/parts/custom-terrain-materials
use super::{err, single_return};
use crate::rust_host::{
    arg_cast, enums, material_service,
    numeric::Color3,
    saved_properties,
    world::{self, WorldRef},
};
use mlua::{Lua, MultiValue, Result, Value};
use serde_json::{json, Value as Json};

pub(super) const FIRST_CUSTOM: u8 = 23;
pub(super) const LAST_SLOT: u8 = 63;
pub(super) const GRASS: i32 = 1280;
// SmoothGrid slot order, Enum.Material codes, and the standard MaterialColors
// palette. Slots 0 and 1 are reserved for air and water (not tintable).
// https://github.com/rojo-rbx/rbx-dom/blob/master/rbx_types/src/material_colors.rs
const DEFAULTS: [(i32, [u8; 3]); FIRST_CUSTOM as usize] = [
    (1792, [0; 3]), // Air
    (2048, [0; 3]), // Water
    (GRASS, [106, 127, 63]),
    (800, [63, 127, 107]),   // Slate
    (816, [127, 102, 63]),   // Concrete
    (848, [138, 86, 62]),    // Brick
    (1296, [143, 126, 95]),  // Sand
    (528, [139, 109, 79]),   // WoodPlanks
    (896, [102, 108, 111]),  // Rock
    (1552, [101, 176, 234]), // Glacier
    (1328, [195, 199, 218]), // Snow
    (912, [137, 90, 71]),    // Sandstone
    (1344, [58, 46, 36]),    // Mud
    (788, [30, 30, 37]),     // Basalt
    (1360, [102, 92, 59]),   // Ground
    (804, [232, 156, 74]),   // CrackedLava
    (1376, [115, 123, 107]), // Asphalt
    (880, [132, 123, 90]),   // Cobblestone
    (1536, [129, 194, 224]), // Ice
    (1284, [115, 132, 74]),  // LeafyGrass
    (1392, [198, 189, 181]), // Salt
    (820, [206, 173, 148]),  // Limestone
    (836, [148, 148, 140]),  // Pavement
];

pub(crate) fn slot_for(material: i32) -> Option<u8> {
    DEFAULTS
        .iter()
        .position(|&(m, _)| m == material)
        .map(|i| i as u8)
}

struct Slot {
    material: i32,
    variant: String,
    variant_id: Option<String>,
    color: Color3,
}

fn key(index: u8) -> String {
    format!("__RoveTerrainSlot{index}")
}

// Reset slots remain addressable; existing voxels retain their index.
// A custom slot never configured on this Terrain cannot be painted.
pub(super) fn material_for_write(ctx: &WorldRef, id: &str, index: u8) -> Option<i32> {
    if let Some(&(material, _)) = DEFAULTS.get(index as usize) {
        Some(material)
    } else if index <= LAST_SLOT && world::stored_property(ctx, id, &key(index)).is_some() {
        Some(GRASS)
    } else {
        None
    }
}

fn default_slot(ctx: &WorldRef, id: &str, index: u8) -> Option<Slot> {
    let (material, mut rgb) = *DEFAULTS.get(index as usize)?;
    if index >= 2 {
        if let Some(bytes) = world::stored_property(ctx, id, "MaterialColors")
            .as_ref()
            .and_then(saved_properties::bytes_of)
            .filter(|b| b.len() == 69)
        {
            let start = 3 * index as usize;
            rgb.copy_from_slice(&bytes[start..start + 3]);
        }
    }
    let [r, g, b] = rgb.map(|v| (v as f32 / 255.0) as f64);
    Some(Slot {
        material,
        variant: String::new(),
        variant_id: None,
        color: Color3 { r, g, b },
    })
}

#[derive(Default)]
pub(crate) struct QuerySlots(Option<[i32; 64]>);

impl QuerySlots {
    pub(crate) fn snapshot_code(&self, code: i64) -> i64 {
        i32::try_from(code)
            .map(|v| self.resolve(v, 0) as i64)
            .unwrap_or(code)
    }

    pub(crate) fn read(w: &world::World, id: &str) -> Self {
        let mut result = Self::default();
        visit_slots(w, id, |index, code, _| {
            result.0.get_or_insert([0; 64])[index as usize] = code;
        });
        result
    }

    pub(crate) fn resolve(&self, code: i32, custom: u8) -> i32 {
        let Some(materials) = &self.0 else {
            return code;
        };
        let index = if custom != 0 {
            custom
        } else {
            slot_for(code).unwrap_or(0)
        };
        materials
            .get(index as usize)
            .copied()
            .filter(|&v| v != 0)
            .unwrap_or(code)
    }
}

// Only explicit slots need a physics override. Do not probe or allocate
// keys for all 64 slots on the common unpainted terrain path.
pub(crate) fn contact_slots(ctx: &WorldRef, id: &str, mut emit: impl FnMut(u8, i32, Option<Json>)) {
    visit_slots(&ctx.borrow(), id, |index, code, data| {
        let variant = data["name"].as_str().unwrap_or("");
        let physical = data["id"].as_str().and_then(|original| {
            let current = material_service::named_variant(ctx, code.into(), variant).ok()??;
            if current != original {
                return None;
            }
            world::get_property(ctx, original, "CustomPhysicalProperties")
                .ok()
                .filter(|v| !v.is_null())
        });
        emit(index, code, physical);
    });
}

fn visit_slots(w: &world::World, id: &str, mut emit: impl FnMut(u8, i32, &Json)) {
    let Some(node) = w.nodes.get(id) else { return };
    for (key, data) in node.local_overrides.iter() {
        let Some(index) = key
            .strip_prefix("__RoveTerrainSlot")
            .and_then(|s| s.parse::<u8>().ok())
        else {
            continue;
        };
        let Some(code) = data["material"].as_i64() else {
            continue;
        };
        if (2..=LAST_SLOT).contains(&index) {
            emit(index, code as i32, data);
        }
    }
}

fn read_slot(ctx: &WorldRef, id: &str, index: u8) -> Option<Slot> {
    let Some(data) = world::stored_property(ctx, id, &key(index)) else {
        return default_slot(ctx, id, index);
    };
    let rgb = data.get("color")?.as_array()?;
    Some(Slot {
        material: i32::try_from(data["material"].as_i64()?).ok()?,
        variant: data["name"].as_str()?.to_owned(),
        variant_id: data["id"].as_str().map(str::to_owned),
        color: Color3 {
            r: rgb.first()?.as_f64()?,
            g: rgb.get(1)?.as_f64()?,
            b: rgb.get(2)?.as_f64()?,
        },
    })
}

fn save(ctx: &WorldRef, id: &str, index: u8, slot: Slot) -> Result<MultiValue> {
    let c = slot.color;
    if ![c.r, c.g, c.b].iter().all(|n| n.is_finite()) {
        return Err(err("Terrain tint must be a finite Color3"));
    }
    let data = json!({"material":slot.material,"name":slot.variant,"id":slot.variant_id,
                      "color":[c.r,c.g,c.b]});
    world::set_engine_property(ctx, id, &key(index), data, None)?;
    Ok(MultiValue::new())
}

fn slot_index(args: &MultiValue, writable: bool) -> Result<u8> {
    let index = match args.front() {
        Some(Value::Number(n)) => *n,
        Some(Value::Integer(i)) => *i as f64,
        _ => return Err(err("Expected a terrain material slot index")),
    };
    let lo = if writable { 2.0 } else { 0.0 };
    if index.fract() != 0.0 || !(lo..=f64::from(LAST_SLOT)).contains(&index) {
        return Err(err("Invalid terrain material slot index"));
    }
    Ok(index as u8)
}

fn material(args: &MultiValue, pos: usize) -> Result<(i32, u8)> {
    let Some(Value::UserData(value)) = args.get(pos) else {
        return Err(err("Expected Enum.Material"));
    };
    let code = enums::enum_item_value(value)?;
    let index = slot_for(code)
        .filter(|&i| i >= 2)
        .ok_or_else(|| err("Expected a solid terrain material"))?;
    Ok((code, index))
}

fn get_slot(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let index = slot_index(&args, false)?;
    let Some(mut slot) = read_slot(ctx, id, index) else {
        return Ok(single_return(Value::Nil));
    };
    if let Some(original) = slot.variant_id.as_deref() {
        // A different instance with the same name does not restore a removed variant.
        if material_service::named_variant(ctx, slot.material.into(), &slot.variant)?.as_deref()
            != Some(original)
        {
            slot.variant.clear();
        }
    }
    let base = enums::enum_item_by_value(lua, "Material", slot.material)?
        .ok_or_else(|| err("Invalid terrain material"))?;
    Ok(MultiValue::from_vec(vec![
        Value::UserData(base),
        Value::String(lua.create_string(&slot.variant)?),
        Value::UserData(lua.create_userdata(slot.color)?),
    ]))
}

fn set_slot(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let index = slot_index(&args, true)?;
    let (material, _) = material(&args, 1)?;
    let Some(Value::String(name)) = args.get(2) else {
        return Err(err("Expected a MaterialVariant name"));
    };
    let variant = name.to_str()?.to_string();
    let color = arg_cast::check_userdata::<Color3>(lua, &args, 3, "SetMaterialSlot", "Color3")?;
    let variant_id = if variant.is_empty() {
        None
    } else {
        Some(
            material_service::named_variant(ctx, material.into(), &variant)?
                .ok_or_else(|| err("No matching MaterialVariant for terrain base material"))?,
        )
    };
    save(
        ctx,
        id,
        index,
        Slot {
            material,
            variant,
            variant_id,
            color,
        },
    )
}

fn reset_slot(_lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let index = slot_index(&args, true)?;
    world::set_engine_property(ctx, id, &key(index), Json::Null, None)?;
    Ok(MultiValue::new())
}

fn get_color(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let (_, index) = material(&args, 0)?;
    let slot = read_slot(ctx, id, index).ok_or_else(|| err("Terrain material slot is empty"))?;
    Ok(single_return(Value::UserData(
        lua.create_userdata(slot.color)?,
    )))
}

fn set_color(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let (_, index) = material(&args, 0)?;
    let mut slot =
        read_slot(ctx, id, index).ok_or_else(|| err("Terrain material slot is empty"))?;
    slot.color = arg_cast::check_userdata::<Color3>(lua, &args, 1, "SetMaterialColor", "Color3")?;
    save(ctx, id, index, slot)
}

pub(super) fn install(ctx: &WorldRef) {
    for (name, method) in [
        ("GetMaterialColor", get_color as world::Method),
        ("SetMaterialColor", set_color),
        ("GetMaterialSlot", get_slot),
        ("SetMaterialSlot", set_slot),
        ("ResetMaterialSlot", reset_slot),
    ] {
        world::register_method(ctx, "Terrain", name, method);
    }
}
