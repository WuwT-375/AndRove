//! Local TerrainRegion snapshots. Clip to stored terrain rather than walking
//! the full region: terrain:CopyRegion(terrain.MaxExtents) is valid.
use super::*;
use crate::rust_host::{
    arg_cast,
    numeric::{RegionI, Vector3int16},
};
use base64::{engine::general_purpose::STANDARD, Engine};

pub(super) const DATA: &str = "__RoveTerrainSnapshot";
const HEADER: usize = 6; // three u16 extents
const RECORD: usize = 13; // three u16 offsets, material i32, occupancy, liquid, custom slot
const MAX_BYTES: usize = HEADER + RECORD * MAX_TERRAIN_CELLS;

fn world_point(cell: [i32; 3]) -> [f64; 3] {
    cell.map(|x| f64::from(x) * CELL_SIZE)
}

pub(super) fn copy(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    ensure_terrain_receiver(ctx, id)?;
    let source = arg_cast::check_userdata::<RegionI>(lua, &args, 0, "CopyRegion", "Region3int16")?;
    let (min, max) = (source.min.v, source.max.v);
    let dims: [i32; 3] = std::array::from_fn(|i| max[i] - min[i]);
    if dims.iter().any(|&n| n <= 0 || n > i32::from(u16::MAX)) {
        return Err(err("CopyRegion requires positive cell extents"));
    }
    let mut raw = Vec::new();
    for n in dims {
        raw.extend_from_slice(&(n as u16).to_le_bytes());
    }
    with_grid(ctx, id, |grid| {
        let mut record = |position: [i32; 3], v: Voxel| {
            if raw.len() >= MAX_BYTES {
                return false;
            }
            for i in 0..3 {
                raw.extend_from_slice(&((position[i] - min[i]) as u16).to_le_bytes());
            }
            raw.extend_from_slice(&v.material.to_le_bytes());
            raw.extend_from_slice(&[v.occupancy, v.liquid, v.custom_slot]);
            true
        };
        if let Some(grid) = grid {
            for_each_cell_in_grid_aabb(grid, world_point(min), world_point(max), |position, v| {
                record(position, v)
            });
        }
        snapshot::visit_unedited(ctx, id, grid, min, max, |pos, v| {
            if !record(pos, v) {
                return Err(err("CopyRegion exceeds the terrain cell limit"));
            }
            Ok(())
        })
    })?;
    // Store the immutable snapshot on its own instance so Clone, Destroy
    // and world teardown need no auxiliary map or per-frame cleanup.
    let bytes = zstd::bulk::compress(&raw, 1).map_err(mlua::Error::external)?;
    let snapshot = world::create_instance(lua, ctx, "TerrainRegion", None)?;
    let rid = world::instance_id(&snapshot).ok_or_else(|| err("Cannot create TerrainRegion"))?;
    world::set_engine_property(ctx, &rid, "SizeInCells", json!({"$vector3":dims}), None)?;
    world::set_engine_property(ctx, &rid, DATA, Json::String(STANDARD.encode(bytes)), None)?;
    Ok(single_return(snapshot))
}

fn triple(data: &[u8]) -> [i32; 3] {
    std::array::from_fn(|i| i32::from(u16::from_le_bytes([data[2 * i], data[2 * i + 1]])))
}

pub(super) fn paste(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    ensure_terrain_receiver(ctx, id)?;
    let snapshot = args
        .front()
        .ok_or_else(|| err("PasteRegion expects a TerrainRegion"))?;
    let rid = world::instance_id(snapshot)
        .filter(|rid| {
            world::instance_belongs_to(snapshot, ctx) && world::is_a(ctx, rid, "TerrainRegion")
        })
        .ok_or_else(|| err("PasteRegion expects a TerrainRegion"))?;
    let min =
        arg_cast::check_userdata::<Vector3int16>(lua, &args, 1, "PasteRegion", "Vector3int16")?
            .0
            .v;
    let replace_empty = arg_cast::check_boolean(lua, &args, 2, "PasteRegion")?;
    let invalid = || err("Invalid or unavailable local TerrainRegion snapshot");
    let Some(Json::String(text)) = world::stored_property(ctx, &rid, DATA) else {
        return Err(invalid());
    };
    if text.len() > MAX_BYTES * 2 {
        return Err(invalid());
    }
    let payload = STANDARD.decode(text).map_err(|_| invalid())?;
    let data = zstd::bulk::decompress(&payload, MAX_BYTES).map_err(|_| invalid())?;
    if data.len() < HEADER || (data.len() - HEADER) % RECORD != 0 {
        return Err(invalid());
    }
    let size = triple(&data[..HEADER]);
    if size.contains(&0) {
        return Err(invalid());
    }
    let max = std::array::from_fn(|i| min[i] + size[i]);
    let mut edits = HashMap::with_capacity((data.len() - HEADER) / RECORD);
    for record in data[HEADER..].chunks_exact(RECORD) {
        let offset = triple(record);
        if (0..3).any(|i| offset[i] >= size[i]) {
            return Err(invalid());
        }
        let pos = std::array::from_fn(|i| min[i] + offset[i]);
        let v = Voxel {
            material: i32::from_le_bytes(record[6..10].try_into().unwrap()),
            occupancy: record[10],
            liquid: record[11],
            custom_slot: record[12],
        };
        if edits.insert(pos, v).is_some() {
            return Err(invalid());
        }
    }
    with_grid(ctx, id, |grid| -> mlua::Result<()> {
        if replace_empty {
            // Visit each occupied destination once. A matching received
            // cell must keep its native layers, not a resampled override.
            let mut compare = |pos, current| {
                if edits.get(&pos) == Some(&current) {
                    edits.remove(&pos);
                } else if !edits.contains_key(&pos) {
                    if edits.len() >= MAX_EDIT_SCAN_CELLS as usize {
                        return Err(err("PasteRegion exceeds the terrain edit limit"));
                    }
                    edits.insert(pos, Voxel::new(MATERIAL_AIR, 0));
                }
                Ok(())
            };
            if let Some(grid) = grid {
                let mut result = Ok(());
                for_each_cell_in_grid_aabb(grid, world_point(min), world_point(max), |pos, v| {
                    result = compare(pos, v);
                    result.is_ok()
                });
                result?;
            }
            snapshot::visit_unedited(ctx, id, grid, min, max, compare)?;
        } else {
            // Sparse pastes may span MaxExtents. Charge only positions
            // actually present in the incoming region.
            let w = ctx.borrow();
            let source = snapshot::Snapshot::read(&w, id);
            let read = water::reader(ctx, &w, id, grid);
            let mut budget = snapshot::MAX_INTERSECTIONS;
            let mut exceeded = false;
            edits.retain(|&pos, next| {
                if exceeded {
                    return true;
                }
                if let Some(old) = grid.and_then(|g| g.cells.get(&pos)) {
                    return old != next;
                }
                let Some(source) = source.as_ref() else {
                    return read(pos) != Some(*next);
                };
                let low = world_point(pos);
                let n = source
                    .range(low, low.map(|v| v + CELL_SIZE))
                    .iter()
                    .map(|r| r.len() as u64)
                    .product::<u64>();
                if n > budget {
                    exceeded = true;
                    return true;
                }
                budget -= n;
                snapshot::lookup(None, Some(source), pos) != Some(*next)
            });
            if exceeded {
                return Err(err("Terrain snapshot expansion limit exceeded"));
            }
        }
        Ok(())
    })?;
    if !edits.is_empty() {
        channels::commit_edits(ctx, id, edits.iter().map(|(&pos, &v)| (pos, v)))?;
    }
    Ok(MultiValue::new())
}
