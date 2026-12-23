//! ReadVoxelChannels / WriteVoxelChannels share the sparse grid with legacy
//! reads, edits and spatial queries. Only requested planes become Luau tables.
use super::*;
use crate::rust_host::enums;
use mlua::{Result, Table};
pub(super) mod operations;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Channel {
    Material,
    Index,
    Solid,
    Liquid,
}

impl Channel {
    fn parse(value: &Value) -> Result<Self> {
        let Value::String(s) = value else {
            return Err(err("Expected a voxel channel name"));
        };
        match s.as_bytes().as_ref() {
            b"SolidMaterial" => Ok(Self::Material),
            b"SolidMaterialIndex" => Ok(Self::Index),
            b"SolidOccupancy" => Ok(Self::Solid),
            b"LiquidOccupancy" => Ok(Self::Liquid),
            _ => Err(err("Unknown terrain voxel channel")),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Material => "SolidMaterial",
            Self::Index => "SolidMaterialIndex",
            Self::Solid => "SolidOccupancy",
            Self::Liquid => "LiquidOccupancy",
        }
    }
}

// Keep the two occupancy channels independent until all requested updates
// have been applied. In particular, updating a solid must not erase water
// before we know whether the new solid occupancy is 1.
#[derive(Clone, Copy)]
struct Cell {
    material: i32,
    custom_slot: u8,
    solid: u8,
    liquid: u8,
}

impl Cell {
    fn from_voxel(voxel: Option<&Voxel>) -> Self {
        match voxel {
            Some(v) if v.material != MATERIAL_WATER => Self {
                material: v.material,
                custom_slot: v.custom_slot,
                solid: v.occupancy,
                liquid: v.liquid,
            },
            _ => Self {
                material: MATERIAL_AIR,
                custom_slot: 0,
                solid: 0,
                liquid: voxel.map_or(0, |v| v.occupancy),
            },
        }
    }

    fn voxel(self) -> Voxel {
        if self.material == MATERIAL_AIR || self.solid == 0 {
            return if self.liquid > 0 {
                Voxel::new(MATERIAL_WATER, self.liquid)
            } else {
                Voxel::new(MATERIAL_AIR, 0)
            };
        }
        Voxel {
            material: self.material,
            occupancy: self.solid,
            custom_slot: self.custom_slot,
            liquid: if self.solid == 255 { 0 } else { self.liquid },
        }
    }

    fn index(self) -> u8 {
        if self.custom_slot != 0 {
            self.custom_slot
        } else {
            terrain_materials::slot_for(self.material).unwrap_or(0)
        }
    }
}

struct Region {
    start: [i32; 3],
    size: [usize; 3],
}

impl Region {
    fn parse(ctx: &WorldRef, id: &str, args: &MultiValue, method: &str) -> Result<Self> {
        ensure_terrain_receiver(ctx, id)?;
        if args.len() != 3 {
            return Err(err(format!(
                "{method} expects region, resolution and channels"
            )));
        }
        check_resolution_four(&args[1], method)?;
        let (start, size) = parse_region_cells(&args[0], method, true, MAX_READ_WRITE_CELLS)?;
        Ok(Self { start, size })
    }

    // Check when accessing the grid: a pending operation can outlive a
    // change to the received terrain's dimensions or pitch.
    fn check_work(&self, ctx: &WorldRef, id: &str) -> Result<()> {
        snapshot::check_work(
            ctx,
            id,
            self.start,
            std::array::from_fn(|i| self.start[i] + self.size[i] as i32),
        )
    }

    fn at(&self, x: usize, y: usize, z: usize) -> [i32; 3] {
        [
            self.start[0] + x as i32,
            self.start[1] + y as i32,
            self.start[2] + z as i32,
        ]
    }

    fn len(&self) -> usize {
        self.size.iter().product()
    }
}

fn requested_channels(value: &Value) -> Result<Vec<Channel>> {
    let Value::Table(names) = value else {
        return Err(err("Expected a voxel channel array"));
    };
    let mut requested = Vec::with_capacity(4);
    for i in 1..=names.raw_len() {
        let channel = Channel::parse(&names.raw_get(i)?)?;
        if !requested.contains(&channel) {
            requested.push(channel);
        }
    }
    Ok(requested)
}

pub(super) fn clear(_: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    ensure_terrain_receiver(ctx, id)?;
    if args.len() != 2 {
        return Err(err("ClearVoxelsAsync_beta expects region and channelIds"));
    }
    let (start, size) = parse_region_cells(
        &args[0],
        "ClearVoxelsAsync_beta",
        true,
        MAX_EDIT_SCAN_CELLS as usize,
    )?;
    let channels = requested_channels(&args[1])?;
    if channels.is_empty() {
        return Ok(MultiValue::new());
    }
    let liquid = channels.contains(&Channel::Liquid);
    let solid = channels.iter().any(|c| *c != Channel::Liquid);
    let end = std::array::from_fn(|i| start[i] + size[i] as i32);
    edit_occupied(
        ctx,
        id,
        start,
        end,
        |code| match code {
            MATERIAL_AIR => false,
            MATERIAL_WATER => liquid,
            _ => solid,
        },
        MATERIAL_AIR,
        |v| {
            let mut cell = Cell::from_voxel(Some(&v));
            if solid {
                cell.solid = 0;
            }
            if liquid {
                cell.liquid = 0;
            }
            let next = cell.voxel();
            (next != v).then_some(next)
        },
    )
}

pub(super) fn read(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let region = Region::parse(ctx, id, &args, "ReadVoxelChannels")?;
    let requested = requested_channels(&args[2])?;
    read_block(lua, ctx, id, &region, &requested)
}

fn read_block(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    region: &Region,
    requested: &[Channel],
) -> Result<MultiValue> {
    region.check_work(ctx, id)?;
    with_grid(ctx, id, |grid| {
        let w = ctx.borrow();
        let read = water::reader(ctx, &w, id, grid);
        channel_tables(lua, region.size, requested, |x, y, z| {
            Cell::from_voxel(read(region.at(x, y, z)).as_ref())
        })
    })
}

fn channel_tables(
    lua: &Lua,
    size: [usize; 3],
    requested: &[Channel],
    mut at: impl FnMut(usize, usize, usize) -> Cell,
) -> Result<MultiValue> {
    let [nx, ny, nz] = size;
    let result = lua.create_table_with_capacity(0, requested.len() + 1)?;
    result.raw_set("Size", Vector::new(nx as f32, ny as f32, nz as f32))?;
    if requested.is_empty() {
        return Ok(single_return(Value::Table(result)));
    }
    let mut materials = HashMap::new();
    // Reuse four table handles per level. Read each voxel once even
    // when all four channels need the same resampled snapshot cell.
    let mut planes = Vec::with_capacity(requested.len());
    let mut slabs = Vec::with_capacity(requested.len());
    let mut rows = Vec::with_capacity(requested.len());
    for channel in requested {
        let plane = lua.create_table_with_capacity(nx, 0)?;
        result.raw_set(channel.name(), &plane)?;
        planes.push(plane);
    }
    for x in 0..nx {
        slabs.clear();
        for plane in &planes {
            let slab = lua.create_table_with_capacity(ny, 0)?;
            plane.raw_set(x + 1, &slab)?;
            slabs.push(slab);
        }
        for y in 0..ny {
            rows.clear();
            for slab in &slabs {
                let row = lua.create_table_with_capacity(nz, 0)?;
                slab.raw_set(y + 1, &row)?;
                rows.push(row);
            }
            for z in 0..nz {
                let cell = at(x, y, z);
                for (channel, row) in requested.iter().zip(&rows) {
                    let value = match channel {
                        Channel::Material => {
                            let mat = cell.material;
                            let cached = match materials.entry(mat) {
                                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                                std::collections::hash_map::Entry::Vacant(e) => e.insert(
                                    enums::enum_item_by_value(lua, "Material", mat)?
                                        .ok_or_else(|| err("Invalid terrain material"))?,
                                ),
                            };
                            Value::UserData(cached.clone())
                        }
                        Channel::Index => Value::Integer(cell.index().into()),
                        Channel::Solid => Value::Number(f64::from(cell.solid) / 255.0),
                        Channel::Liquid => Value::Number(f64::from(cell.liquid) / 255.0),
                    };
                    row.raw_set(z + 1, value)?;
                }
            }
        }
    }
    Ok(single_return(Value::Table(result)))
}

fn array(value: Value, expected: usize) -> Result<Table> {
    if let Value::Table(t) = value {
        if t.raw_len() == expected {
            return Ok(t);
        }
    }
    Err(err("Voxel channel array dimension mismatch"))
}

fn occupancy(value: &Value) -> Result<u8> {
    Ok((read_num_arg(value, "Voxel occupancy")?.clamp(0.0, 1.0) * 255.0).round() as u8)
}

pub(super) fn write(_lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let region = Region::parse(ctx, id, &args, "WriteVoxelChannels")?;
    let Value::Table(input) = &args[2] else {
        return Err(err("Expected a voxel channel dictionary"));
    };
    write_block(ctx, id, &region, input, None)
}

fn write_block(
    ctx: &WorldRef,
    id: &str,
    region: &Region,
    input: &Table,
    allowed: Option<&[Channel]>,
) -> Result<MultiValue> {
    region.check_work(ctx, id)?;
    let [nx, ny, nz] = region.size;
    let mut channels = Vec::with_capacity(4);
    input.for_each::<Value, Value>(|key, plane| {
        if matches!(&key,Value::String(s) if s.as_bytes().as_ref()==b"Size") {
            return Ok(());
        }
        let channel = Channel::parse(&key)?;
        if allowed.is_some_and(|names| !names.contains(&channel)) {
            return Err(err("Voxel channel was not requested by this operation"));
        }
        channels.push((channel, array(plane, nx)?));
        Ok(())
    })?;
    if channels.is_empty() {
        return Err(err("Expected at least one voxel channel"));
    }
    if channels.iter().any(|(c, _)| *c == Channel::Material)
        && channels.iter().any(|(c, _)| *c == Channel::Index)
    {
        return Err(err(
            "Cannot write both SolidMaterial and SolidMaterialIndex",
        ));
    }
    let mut slots = [None; 64];
    // Visit all requested channels together. Validate every input before
    // committing, but stage only changed cells: rewriting an unchanged
    // received voxel would replace its native geometry with an averaged slab.
    let mut edits = Vec::new();
    with_grid(ctx, id, |grid| -> Result<()> {
        let w = ctx.borrow();
        let read = water::reader(ctx, &w, id, grid);
        let mut slabs = Vec::with_capacity(channels.len());
        let mut rows = Vec::with_capacity(channels.len());
        for x in 0..nx {
            slabs.clear();
            for (channel, plane) in &channels {
                slabs.push((*channel, array(plane.raw_get(x + 1)?, ny)?));
            }
            for y in 0..ny {
                rows.clear();
                for (channel, slab) in &slabs {
                    rows.push((*channel, array(slab.raw_get(y + 1)?, nz)?));
                }
                for z in 0..nz {
                    let pos = region.at(x, y, z);
                    let old = read(pos)
                        .unwrap_or_else(|| Voxel::new(MATERIAL_AIR, 0));
                    let mut cell = Cell::from_voxel(Some(&old));
                    for (channel, row) in &rows {
                        let value: Value = row.raw_get(z + 1)?;
                        match channel {
                            Channel::Material => {
                                let mat = read_material_arg(&value, "SolidMaterial")?;
                                if mat == MATERIAL_WATER
                                    || terrain_materials::slot_for(mat).is_none()
                                {
                                    return Err(err("Expected a solid terrain material or Air"));
                                }
                                cell.material = mat;
                                cell.custom_slot = 0;
                            }
                            Channel::Index => {
                                let n = read_num_arg(&value, "SolidMaterialIndex")?;
                                if n.fract() != 0.0
                                    || !(0.0..=f64::from(terrain_materials::LAST_SLOT)).contains(&n)
                                {
                                    return Err(err("Invalid terrain material slot index"));
                                }
                                let index = n as u8;
                                let material = match &mut slots[index as usize] {
                                    Some(m) => *m,
                                    entry @ None => *entry.insert(
                                        terrain_materials::material_for_write(ctx, id, index)
                                            .ok_or_else(|| {
                                                err("Terrain material slot has not been set")
                                            })?,
                                    ),
                                };
                                cell.material = if material == MATERIAL_WATER {
                                    MATERIAL_AIR
                                } else {
                                    material
                                };
                                cell.custom_slot = if index >= terrain_materials::FIRST_CUSTOM {
                                    index
                                } else {
                                    0
                                };
                            }
                            Channel::Solid => cell.solid = occupancy(&value)?,
                            Channel::Liquid => cell.liquid = occupancy(&value)?,
                        }
                    }
                    let next = cell.voxel();
                    if next != old {
                        edits.push((pos, next));
                    }
                }
            }
        }
        Ok(())
    })?;
    if !edits.is_empty() {
        commit_edits(ctx, id, edits.iter().copied())?;
    }
    Ok(MultiValue::new())
}

// The legacy and channel APIs both update disjoint cells in one region.
// Near the sparse limit, count removals and apply them before insertions
// so a replacement can succeed even when the grid starts out full.
pub(super) fn commit_edits(
    ctx: &WorldRef,
    id: &str,
    edits: impl ExactSizeIterator<Item = ([i32; 3], Voxel)> + Clone,
) -> Result<()> {
    // Mesh conversion changes collision geometry. Only do it once all
    // inputs have been validated and a real difference has been staged.
    if edits.len() == 0 { return Ok(()); }
    let absorbed = water::prepare_edit(ctx, id, edits.clone())?;
    // A full refill merged into the mesh only needs to retire old overrides.
    let edits = edits.map(|(pos,v)| (pos, if absorbed { Voxel::new(MATERIAL_AIR,0) } else { v }));
    let occupied = |v: Voxel| v.material != MATERIAL_AIR && v.occupancy != 0;
    let create = edits.clone().any(|(_, v)| occupied(v));
    mutate_grid(ctx, id, create, |grid| {
        if grid.len() + edits.len() > MAX_TERRAIN_CELLS {
            let mut len = grid.len();
            for (pos, v) in edits.clone() {
                len -= usize::from(grid.cells.contains_key(&pos));
                len += usize::from(occupied(v));
            }
            if len > MAX_TERRAIN_CELLS {
                return Err(err("Terrain sparse voxel cell limit (65536) exceeded"));
            }
            for (pos, v) in edits.clone() {
                if !occupied(v) {
                    grid.set_cell(pos, v)?;
                }
            }
            for (pos, v) in edits {
                if occupied(v) {
                    grid.set_cell(pos, v)?;
                }
            }
        } else {
            for (pos, v) in edits {
                grid.set_cell(pos, v)?;
            }
        }
        Ok(())
    })?;
    Ok(())
}
