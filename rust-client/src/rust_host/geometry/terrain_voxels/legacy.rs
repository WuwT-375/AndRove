//! Legacy block terrain is a view over smooth voxels, not a second grid.
use super::*;
use crate::rust_host::{arg_cast, enums, numeric::RegionI};

// Closest smooth materials in CellMaterial order. Several discontinued
// finishes have no direct equivalent in the smooth terrain palette.
const SMOOTH: [i32; 18] = [
    MATERIAL_AIR,
    1280,
    1296,
    848,
    896,
    1376,
    800,
    816,
    912,
    528,
    528,
    1360,
    816,
    880,
    816,
    848,
    800,
    MATERIAL_WATER,
];

fn legacy_material(code: i32) -> i32 {
    match code {
        MATERIAL_AIR => 0,
        MATERIAL_WATER => 17,
        1280 | 1284 => 1,
        1296 | 912 | 1392 => 2,
        848 => 3,
        1376 => 5,
        512 | 528 => 9,
        1360 | 1344 | 864 => 11,
        880 => 13,
        816 | 836 | 820 => 14,
        _ => 4,
    }
}

fn coordinates(args: &MultiValue) -> mlua::Result<[i32; 3]> {
    let mut cell = [0; 3];
    for (i, name) in ["x", "y", "z"].into_iter().enumerate() {
        let value = args
            .get(i)
            .ok_or_else(|| err("Expected x, y, z cell coordinates"))?;
        let n = read_num_arg(value, name)?.trunc();
        if !(-1e9..=1e9).contains(&n) {
            return Err(err("Terrain cell coordinate out of range"));
        }
        cell[i] = n as i32;
    }
    Ok(cell)
}

fn item(lua: &Lua, name: &str, code: i32) -> mlua::Result<Value> {
    enums::enum_item_by_value(lua, name, code)?
        .map(Value::UserData)
        .ok_or_else(|| err(format!("Unknown Enum.{name} value")))
}

fn input(args: &MultiValue, i: usize, name: &str) -> mlua::Result<i32> {
    if let Some(Value::UserData(ud)) = args.get(i) {
        if enums::enum_item_matches(ud, name)? {
            return enums::enum_item_value(ud);
        }
    }
    Err(err(format!("Expected Enum.{name}")))
}

fn read(ctx: &WorldRef, id: &str, args: &MultiValue) -> mlua::Result<Voxel> {
    ensure_terrain_receiver(ctx, id)?;
    let cell = coordinates(args)?;
    let w = ctx.borrow();
    Ok(with_grid(ctx, id, |grid| {
        water::reader(ctx, &w, id, grid)(cell)
            .unwrap_or_else(|| Voxel::new(MATERIAL_AIR, 0))
    }))
}

pub(super) fn get(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let voxel = read(ctx, id, &args)?;
    let slots = terrain_materials::QuerySlots::read(&ctx.borrow(), id);
    let code = voxel.query_material(&slots, voxel.material);
    Ok(MultiValue::from_vec(vec![
        item(lua, "CellMaterial", legacy_material(code))?,
        item(lua, "CellBlock", 0)?,
        item(lua, "CellOrientation", 0)?,
    ]))
}

pub(super) fn get_water(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let voxel = read(ctx, id, &args)?;
    Ok(MultiValue::from_vec(vec![
        Value::Boolean(water::layer(voxel).is_some()),
        item(lua, "WaterForce", 0)?,
        item(lua, "WaterDirection", 0)?,
    ]))
}

fn material(args: &MultiValue, i: usize) -> mlua::Result<i32> {
    let index = input(args, i, "CellMaterial")?;
    input(args, i + 1, "CellBlock")?;
    input(args, i + 2, "CellOrientation")?;
    SMOOTH
        .get(index as usize)
        .copied()
        .ok_or_else(|| err("Invalid cell material"))
}

pub(super) fn set(_: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    ensure_terrain_receiver(ctx, id)?;
    let pos = coordinates(&args)?;
    fill_cells(ctx, id, material(&args, 3)?, pos, [1; 3])
}

pub(super) fn set_water(
    _: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    ensure_terrain_receiver(ctx, id)?;
    let pos = coordinates(&args)?;
    input(&args, 3, "WaterForce")?;
    input(&args, 4, "WaterDirection")?;
    fill_cells(ctx, id, MATERIAL_WATER, pos, [1; 3])
}

pub(super) fn set_region(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    ensure_terrain_receiver(ctx, id)?;
    let region = arg_cast::check_userdata::<RegionI>(lua, &args, 0, "SetCells", "Region3int16")?;
    let mat = material(&args, 1)?;
    let min = region.min.v;
    let dims: [usize; 3] = std::array::from_fn(|i| (region.max.v[i] - min[i] + 1).max(0) as usize);
    if dims.contains(&0) {
        return Ok(MultiValue::new());
    }
    if dims.iter().map(|&n| n as i64).product::<i64>() > MAX_EDIT_SCAN_CELLS {
        return Err(err("Terrain fill volume exceeds 262144-cell edit limit"));
    }
    fill_cells(ctx, id, mat, min, dims)
}
