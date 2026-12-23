//! Single bounded voxel blocks. Keep the operation off the Instance tree and
//! never retain the caller's mutable channel selection across a scheduler turn.
use super::*;
use crate::rust_host::signals;
use mlua::{AnyUserData, MetaMethod};

const READ: u8 = 0;
const WRITE: u8 = 1;
const MODIFY: u8 = 2;
const ITERATE: u8 = 3;
const CLASSES: [&str; 4] = [
    "TerrainReadOperation",
    "TerrainWriteOperation",
    "TerrainModifyOperation",
    "TerrainIterateOperation",
];

struct Operation<const MODE: u8> {
    world: Weak<RefCell<world::World>>,
    terrain: String,
    region: Region,
    channels: Vec<Channel>,
    committed: bool,
}

impl<const MODE: u8> Operation<MODE> {
    fn context(&self) -> Result<WorldRef> {
        if self.committed {
            return Err(err("Terrain block already committed"));
        }
        let ctx = self
            .world
            .upgrade()
            .ok_or_else(|| err("Terrain world was released"))?;
        ensure_terrain_receiver(&ctx, &self.terrain)?;
        Ok(ctx)
    }
}

impl<const MODE: u8> UserData for Operation<MODE> {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field("__type", "Object");
        fields.add_field_method_get("ClassName", |_, _| Ok(CLASSES[MODE as usize]));
        if MODE != WRITE {
            fields.add_field_function_get("Ready", |_, ud: AnyUserData| ud.user_value::<Value>());
        }
    }
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(MetaMethod::ToString, |_, _, ()| Ok(CLASSES[MODE as usize]));
        methods.add_method("IsA", |_, _, name: String| {
            Ok(name == "Object" || name == CLASSES[MODE as usize])
        });
        if MODE == WRITE {
            methods.add_method("GetBlock", |lua, this, ()| {
                let ctx = this.context()?;
                read_block(lua, &ctx, &this.terrain, &this.region, &this.channels)
            });
        }
        if MODE != READ {
            methods.add_method_mut("CommitBlock", |lua, this, block: Table| {
                let ctx = this.context()?;
                write_block(
                    &ctx,
                    &this.terrain,
                    &this.region,
                    &block,
                    Some(&this.channels),
                )?;
                this.committed = true;
                signals::deferred_once(lua, &ctx, MultiValue::new(), |_, args| Ok(args))
            });
        }
    }
}

// Material codes from incoming geometry aren't limited to the built-in
// terrain palette. Preserve all 32 bits when the script requests them.
struct Layout {
    material: bool,
    index: bool,
    solid: bool,
    liquid: bool,
    width: usize,
}

impl Layout {
    fn new(channels: &[Channel]) -> Self {
        let material = channels.contains(&Channel::Material);
        Self {
            material,
            index: channels.contains(&Channel::Index),
            solid: channels.contains(&Channel::Solid),
            liquid: channels.contains(&Channel::Liquid),
            width: channels.len() + 3 * usize::from(material),
        }
    }

    fn pack(&self, cell: Cell) -> [u8; 7] {
        let mut bytes = [0; 7];
        let mut i = 0;
        if self.material {
            bytes[..4].copy_from_slice(&cell.material.to_le_bytes());
            i = 4;
        }
        if self.index {
            bytes[i] = cell.index();
            i += 1;
        }
        if self.solid {
            bytes[i] = cell.solid;
            i += 1;
        }
        if self.liquid {
            bytes[i] = cell.liquid;
        }
        bytes
    }

    fn unpack(&self, bytes: &[u8]) -> Cell {
        let mut cell = Cell::from_voxel(None);
        let mut i = 0;
        if self.material {
            cell.material = i32::from_le_bytes(bytes[..4].try_into().unwrap());
            i = 4;
        }
        if self.index {
            cell.custom_slot = bytes[i];
            i += 1;
        }
        if self.solid {
            cell.solid = bytes[i];
            i += 1;
        }
        if self.liquid {
            cell.liquid = bytes[i];
        }
        cell
    }
}

fn start<const MODE: u8>(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
    method: &str,
) -> Result<MultiValue> {
    let region = Region::parse(ctx, id, &args, method)?;
    let channels = requested_channels(&args[2])?;
    if channels.is_empty() {
        return Err(err("Expected at least one voxel channel"));
    }
    let op = Operation::<MODE> {
        world: Rc::downgrade(ctx),
        terrain: id.to_owned(),
        region,
        channels,
        committed: false,
    };
    let ready = if MODE != WRITE {
        op.region.check_work(ctx, id)?;
        // Keep call-time contents without pinning a forest of Luau tables
        // per pending operation. Charge the packed data to the VM heap.
        let size = op.region.size;
        let channels = op.channels.clone();
        let layout = Layout::new(&channels);
        let (packed, runs) = with_grid(ctx, id, |grid| {
            let w = ctx.borrow();
            let source = snapshot::Snapshot::read(&w, id);
            let mut data = Vec::new();
            let count = op.region.len();
            // A region completely outside both grids needs no cell probes.
            let end = std::array::from_fn::<_, 3, _>(|i| op.region.start[i] + size[i] as i32);
            let local = grid.is_some_and(|g| {
                (0..3).all(|i| op.region.start[i] <= g.bounds_max[i] && end[i] > g.bounds_min[i])
            });
            let received = source.as_ref().is_some_and(|s| {
                let world = |pos: [i32; 3]| pos.map(|v| f64::from(v) * CELL_SIZE);
                s.range(world(op.region.start), world(end))
                    .iter()
                    .all(|r| !r.is_empty())
            });
            if !local && !received && count > 1 {
                let air = layout.pack(Cell::from_voxel(None));
                for start in (0..count).step_by(256) {
                    data.extend_from_slice(&air[..layout.width]);
                    data.push(((count - start).min(256) - 1) as u8);
                }
                return (data, true);
            }
            let mut previous = [0; 7];
            let mut run = 0usize;
            let mut runs = true;
            for x in 0..size[0] {
                for y in 0..size[1] {
                    for z in 0..size[2] {
                        let voxel = snapshot::lookup(grid, source.as_ref(), op.region.at(x, y, z));
                        let bytes = layout.pack(Cell::from_voxel(voxel.as_ref()));
                        if runs && run != 0 && bytes == previous && run < 256 {
                            run += 1;
                            *data.last_mut().unwrap() = (run - 1) as u8;
                            continue;
                        }
                        // A fragmented region can cost more as runs. Switch
                        // once to fixed-width records, never reread the grid.
                        if runs && data.len() + layout.width + 1 > count * layout.width {
                            let mut raw = Vec::with_capacity(count * layout.width);
                            for record in data.chunks_exact(layout.width + 1) {
                                for _ in 0..=record[layout.width] {
                                    raw.extend_from_slice(&record[..layout.width]);
                                }
                            }
                            data = raw;
                            runs = false;
                        }
                        data.extend_from_slice(&bytes[..layout.width]);
                        if runs {
                            data.push(0);
                            previous = bytes;
                            run = 1;
                        }
                    }
                }
            }
            (data, runs)
        });
        // An immutable Luau string charges pending bytes to the VM and
        // allows a single borrowed slice during sequential decoding.
        let payload = lua.create_string(&packed)?;
        Some(signals::deferred_once(
            lua,
            ctx,
            single_return(Value::String(payload)),
            move |lua, args| {
                let Some(Value::String(data)) = args.front() else {
                    return Err(err("Missing voxel snapshot"));
                };
                let bytes = data.as_bytes();
                let mut records = bytes.chunks_exact(layout.width + usize::from(runs));
                let mut remaining = 0;
                let mut cell = Cell::from_voxel(None);
                channel_tables(lua, size, &channels, |_, _, _| {
                    if remaining == 0 {
                        let record = records.next().expect("one packed record per voxel or run");
                        cell = layout.unpack(record);
                        if runs {
                            remaining = record[layout.width];
                        }
                    } else {
                        remaining -= 1;
                    }
                    cell
                })
            },
        )?)
    } else {
        None
    };
    let ud = lua.create_userdata(op)?;
    if let Some(signal) = ready {
        ud.set_user_value(signal)?;
    }
    Ok(single_return(Value::UserData(ud)))
}

macro_rules! operation {
    ($name:ident,$mode:ident,$method:literal) => {
        pub(in crate::rust_host::geometry::terrain_voxels) fn $name(
            lua: &Lua,
            ctx: &WorldRef,
            id: &str,
            args: MultiValue,
        ) -> Result<MultiValue> {
            start::<$mode>(lua, ctx, id, args, $method)
        }
    };
}
operation!(read, READ, "ReadVoxelsAsync_beta");
operation!(write, WRITE, "WriteVoxelsAsync_beta");
operation!(modify, MODIFY, "ModifyVoxelsAsync_beta");
operation!(iterate, ITERATE, "IterateVoxelsAsync_beta");
