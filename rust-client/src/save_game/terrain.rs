//! Terrain: the server's terrain cluster packets (packet 141) kept during the
//! session, decoded into voxels, and written as `Terrain.SmoothGrid` (the
//! format Studio saves; spec: rbx-dom docs/smooth-grid.md, PR #444).
//!
//! Cluster packets are kept as received (compressed) and decoded only when a
//! save asks for them. A save-game session keeps up to `SAVE_LIMIT` bytes of
//! them; other sessions keep up to `SESSION_LIMIT` so `saveinstance()` can
//! still include terrain in small and medium maps.
use std::{
    collections::BTreeMap,
    sync::{LazyLock, Mutex},
};

pub const SAVE_LIMIT: usize = 512 * 1024 * 1024;
pub const SESSION_LIMIT: usize = 16 * 1024 * 1024;
/// Voxels per chunk side; a chunk is 32 voxels of 4 studs (128 studs).
pub const CHUNK: usize = 32;
pub const CHUNK_VOXELS: usize = CHUNK * CHUNK * CHUNK;

struct Store {
    packets: Vec<Vec<u8>>,
    bytes: usize,
    limit: usize,
    dropped: u64,
}

static STORE: LazyLock<Mutex<Store>> = LazyLock::new(|| {
    Mutex::new(Store { packets: Vec::new(), bytes: 0, limit: SESSION_LIMIT, dropped: 0 })
});

/// Start a new session's store (save sessions keep more).
pub fn reset(save_session: bool) {
    if let Ok(mut store) = STORE.lock() {
        store.packets = Vec::new();
        store.bytes = 0;
        store.dropped = 0;
        store.limit = if save_session { SAVE_LIMIT } else { SESSION_LIMIT };
    }
}

/// Keep one received cluster packet (the whole packet, id byte first).
pub fn observe_cluster(payload: &[u8]) {
    if let Ok(mut store) = STORE.lock() {
        if store.bytes + payload.len() > store.limit {
            store.dropped += 1;
            return;
        }
        store.bytes += payload.len();
        store.packets.push(payload.to_vec());
    }
}

/// (packets kept, bytes kept, packets dropped over the limit)
pub fn stats() -> (usize, usize, u64) {
    STORE.lock().map_or((0, 0, 0), |s| (s.packets.len(), s.bytes, s.dropped))
}

/// A copy of the kept cluster packets, oldest first.
pub fn packets() -> Vec<Vec<u8>> {
    STORE.lock().map(|s| s.packets.clone()).unwrap_or_default()
}

/// One voxel: SmoothGrid material index (0 Air, 1 Water, 2 Grass, ...), and
/// solid and water occupancy as 0..=255.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Voxel {
    pub material: u8,
    pub solid: u8,
    pub water: u8,
}

pub const AIR: Voxel = Voxel { material: 0, solid: 255, water: 0 };

/// 32^3 voxels, index `x + z * 32 + y * 1024` (Y, then Z, then X, X fastest).
#[derive(Clone, Debug, PartialEq)]
pub struct Chunk {
    pub voxels: Vec<Voxel>,
}

impl Default for Chunk {
    fn default() -> Self {
        Self { voxels: vec![AIR; CHUNK_VOXELS] }
    }
}

impl Chunk {
    pub fn index(x: usize, y: usize, z: usize) -> usize {
        x + z * CHUNK + y * CHUNK * CHUNK
    }
    pub fn is_empty(&self) -> bool {
        self.voxels.iter().all(|v| v.material == 0 || (v.solid == 0 && v.water == 0))
    }
}

/// Chunks by chunk coordinate (128-stud cells); BTreeMap order is X, then Y,
/// then Z, the order SmoothGrid stores them in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Grid {
    pub chunks: BTreeMap<[i32; 3], Chunk>,
}

impl Grid {
    /// Voxels that are not air.
    pub fn solid_voxels(&self) -> u64 {
        self.chunks
            .values()
            .map(|c| c.voxels.iter().filter(|v| v.material != 0 && (v.solid != 0 || v.water != 0)).count() as u64)
            .sum()
    }
    /// Count of non-air voxels per material index.
    pub fn materials(&self) -> BTreeMap<u8, u64> {
        let mut out = BTreeMap::new();
        for chunk in self.chunks.values() {
            for voxel in &chunk.voxels {
                if voxel.material != 0 && (voxel.solid != 0 || voxel.water != 0) {
                    *out.entry(voxel.material).or_default() += 1;
                }
            }
        }
        out
    }
}

pub const MATERIAL_NAMES: [&str; 23] = [
    "Air", "Water", "Grass", "Slate", "Concrete", "Brick", "Sand", "WoodPlanks", "Rock", "Glacier", "Snow",
    "Sandstone", "Mud", "Basalt", "Ground", "CrackedLava", "Asphalt", "Cobblestone", "Ice", "LeafyGrass", "Salt",
    "Limestone", "Pavement",
];

/// Normalise a voxel the way Studio stores it: empty is Air at full
/// occupancy; water alone is the Water material; full solids hold no water.
fn normal(voxel: Voxel) -> Voxel {
    let Voxel { material, solid, water } = voxel;
    if material == 0 || material > 22 {
        if water > 0 {
            return Voxel { material: 1, solid: water, water: 0 };
        }
        return AIR;
    }
    if solid == 0 && water == 0 {
        return AIR;
    }
    if material == 1 {
        return Voxel { material: 1, solid: solid.max(water), water: 0 };
    }
    if solid == 0 {
        return Voxel { material: 1, solid: water, water: 0 };
    }
    Voxel { material, solid, water: if solid == 255 { 0 } else { water } }
}

fn push_run(out: &mut Vec<u8>, voxel: Voxel, count: usize) {
    debug_assert!((1..=256).contains(&count));
    let mut flag = voxel.material & 0x3f;
    let occupancy = (voxel.solid != 255 && voxel.solid != 0).then_some(voxel.solid);
    if occupancy.is_some() {
        flag |= 0x40;
    }
    if voxel.water != 0 {
        // A count byte of 0 is followed by the water occupancy, so runs of
        // shoreline voxels are written one voxel at a time.
        for _ in 0..count {
            out.push(flag | 0x80);
            if let Some(o) = occupancy {
                out.push(o);
            }
            out.push(0);
            out.push(voxel.water);
        }
        return;
    }
    if count > 1 {
        flag |= 0x80;
    }
    out.push(flag);
    if let Some(o) = occupancy {
        out.push(o);
    }
    if count > 1 {
        out.push((count - 1) as u8);
    }
}

fn push_interleaved_i32(out: &mut Vec<u8>, values: [i32; 3]) {
    let bytes = values.map(i32::to_be_bytes);
    for j in 0..4 {
        for value in &bytes {
            out.push(value[j]);
        }
    }
}

/// The `Terrain.SmoothGrid` bytes for `grid` (empty chunks left out).
pub fn encode_smooth_grid(grid: &Grid) -> Vec<u8> {
    let mut out = vec![0x01, 0x05];
    let mut cursor = [0i32; 3];
    let mut first = true;
    for (position, chunk) in &grid.chunks {
        if chunk.is_empty() {
            continue;
        }
        let offset = if first {
            *position
        } else {
            [position[0] - cursor[0], position[1] - cursor[1], position[2] - cursor[2]]
        };
        first = false;
        cursor = *position;
        push_interleaved_i32(&mut out, offset);
        let mut run: Option<(Voxel, usize)> = None;
        for voxel in chunk.voxels.iter().copied().map(normal) {
            match &mut run {
                Some((current, count)) if *current == voxel && *count < 256 => *count += 1,
                _ => {
                    if let Some((current, count)) = run.take() {
                        push_run(&mut out, current, count);
                    }
                    run = Some((voxel, 1));
                }
            }
        }
        if let Some((current, count)) = run {
            push_run(&mut out, current, count);
        }
    }
    out
}

/// Read SmoothGrid bytes back (for tests and checks).
pub fn decode_smooth_grid(data: &[u8]) -> Result<Grid, String> {
    if data.len() < 2 || data[0] != 1 || data[1] != 5 {
        return Err("not a SmoothGrid (version 1, chunk size 5)".into());
    }
    let mut at = 2;
    let mut cursor = [0i32; 3];
    let mut grid = Grid::default();
    while at < data.len() {
        let head = data.get(at..at + 12).ok_or("truncated chunk offset")?;
        let mut offset = [0i32; 3];
        for (i, slot) in offset.iter_mut().enumerate() {
            *slot = i32::from_be_bytes([head[i], head[3 + i], head[6 + i], head[9 + i]]);
        }
        at += 12;
        for axis in 0..3 {
            cursor[axis] += offset[axis];
        }
        let mut chunk = Chunk { voxels: Vec::with_capacity(CHUNK_VOXELS) };
        while chunk.voxels.len() < CHUNK_VOXELS {
            let flag = *data.get(at).ok_or("truncated voxel")?;
            at += 1;
            let material = flag & 0x3f;
            let mut solid = 255;
            let mut water = 0;
            let mut count = 1usize;
            if flag & 0x40 != 0 {
                solid = *data.get(at).ok_or("truncated occupancy")?;
                at += 1;
            }
            if flag & 0x80 != 0 {
                let c = *data.get(at).ok_or("truncated count")?;
                at += 1;
                if c == 0 {
                    water = *data.get(at).ok_or("truncated water")?;
                    at += 1;
                } else {
                    count = c as usize + 1;
                }
            }
            if chunk.voxels.len() + count > CHUNK_VOXELS {
                return Err("voxel run past the end of a chunk".into());
            }
            chunk.voxels.extend(std::iter::repeat_n(Voxel { material, solid, water }, count));
        }
        grid.chunks.insert(cursor, chunk);
    }
    Ok(grid)
}

/// Decode the kept cluster packets into a voxel grid, oldest first so later
/// packets overwrite earlier ones. A packet that can't be decoded is skipped;
/// the result is an error only when no packet could be decoded at all.
/// The terrain this session has received, as `Terrain.SmoothGrid` bytes
/// (`None` when no voxel arrived or none could be decoded).
pub fn smooth_grid() -> Option<Vec<u8>> {
    let packets = packets();
    if packets.is_empty() {
        return None;
    }
    let grid = decode_clusters(&packets).ok()?;
    (!grid.chunks.is_empty()).then(|| encode_smooth_grid(&grid))
}

pub fn decode_clusters(packets: &[Vec<u8>]) -> Result<Grid, String> {
    let mut grid = Grid::default();
    let mut failed = 0usize;
    let mut first_error = None;
    for packet in packets {
        if let Err(error) = apply_cluster_packet(&mut grid, packet) {
            failed += 1;
            first_error.get_or_insert(error);
        }
    }
    match first_error {
        Some(error) if failed == packets.len() => {
            Err(format!("no terrain cluster packet could be decoded ({failed} failed; first: {error})"))
        }
        _ => Ok(grid),
    }
}

// Packet 141, as the Roblox client (0.749) reads it: ClientReplicator builds
// a DeserializedClusterItem (0x104e833b8), the compressed stream is read by
// 0x104ed3a6c, its chunk entries by 0x104e82ee4 (coordinates 0x105034f4c,
// change boxes 0x105034ed8), voxel runs by 0x104aabee4/0x104aabdfc (the
// same run reader the place-file SmoothGrid loader uses), and entries are
// applied by 0x104e820cc.
//
//   u8 141 | Terrain's wire GUID (LEB128 scope, then u32 index)
//   streaming games only: u8 item kind 0..=5, kind 5 followed by an i32
//   u32 LE compressed length | u32 LE raw length | zstd frame
//
// The raw bytes are chunk entries until the end:
//   u8 header: bits 0-3 log2 of the chunk side in cells (4: 16^3 cells),
//              bits 4-5 coordinate width (0 i8, 1 i16 LE, 2 i32 LE),
//              bits 6-7 LOD level (0 full resolution; a level-n cell is
//              2^n voxels wide: streaming games send distant terrain as
//              2^3-cell chunks at level 3)
//   x, y, z: chunk coordinates as deltas from the previous entry of the same
//            packet (the first from 0); the entry covers voxels
//            [c << (log2 + lod), (c + 1) << (log2 + lod)) on each axis
//   u8 empty: nonzero means the chunk is all air and no runs follow
//   voxel runs for (2^log2)^3 cells, X fastest, then Z, then Y
//   u8 n, then n change boxes of 3 bytes (low nibble start, high nibble
//            size - 1, per axis): which part of the chunk changed (ignored)
//
// Grids that keep chunks as "fragments" (a flag on the client's voxel grid)
// send `u32 length + blob` (inline fragment or a fragment asset reference)
// after the coordinates instead, with no box list; those are not decoded.
// A client flag can also drop the box list from the run layout; both run
// layouts are tried.

/// Largest decompressed cluster stream accepted.
const MAX_CLUSTER_RAW: usize = 16 * 1024 * 1024;
/// Largest chunk side accepted, as log2 of cells (real packets use 4 and 1).
const MAX_CHUNK_LOG2: u8 = 6;
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

/// The zstd frame and raw length of a cluster packet.
fn cluster_stream(packet: &[u8]) -> Result<(&[u8], usize), String> {
    if packet.first() != Some(&141) {
        return Err("not a cluster packet (id 141)".into());
    }
    let mut at = 1;
    let mut scope = 0u64;
    let mut shift = 0;
    loop {
        let byte = *packet.get(at).ok_or("truncated terrain GUID")?;
        at += 1;
        scope |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            break;
        }
        shift += 7;
        if shift > 28 {
            return Err("invalid terrain GUID".into());
        }
    }
    if scope == 0 {
        return Err("cluster packet without a terrain GUID".into());
    }
    at += 4;
    let rest = packet.get(at..).ok_or("truncated terrain GUID")?;
    let lengths = |skip: usize| -> Option<(&[u8], usize)> {
        let head = rest.get(skip..skip + 8)?;
        let compressed = u32::from_le_bytes(head[..4].try_into().ok()?) as usize;
        let raw = u32::from_le_bytes(head[4..].try_into().ok()?) as usize;
        let frame = rest.get(skip + 8..)?;
        (frame.len() == compressed && raw <= MAX_CLUSTER_RAW).then_some((frame, raw))
    };
    // Non-streaming games start with the lengths; streaming games put an item
    // kind (and for kind 5 an i32) first. Prefer the layout whose frame starts
    // with the zstd magic.
    let mut candidates = vec![lengths(0)];
    match rest.first() {
        Some(&kind) if kind < 5 => candidates.push(lengths(1)),
        Some(&5) => candidates.push(lengths(5)),
        _ => {}
    }
    let candidates: Vec<_> = candidates.into_iter().flatten().collect();
    candidates
        .iter()
        .find(|(frame, _)| frame.starts_with(&ZSTD_MAGIC))
        .or(candidates.first())
        .copied()
        .ok_or_else(|| "invalid cluster packet framing".into())
}

/// One chunk entry of a cluster stream.
struct ClusterEntry {
    log2: u8,
    /// Chunk coordinate (units of 2^(log2 + lod) voxels).
    position: [i32; 3],
    /// Expanded voxels only for export. Physics keeps validated byte ranges.
    cells: Option<Vec<Voxel>>,
    water_runs: Option<std::ops::Range<usize>>,
    // Physics-only shortcut. Some([0,0]) clears an entire dry chunk.
    uniform_water: Option<[u8;2]>,
}

fn liquid_layer(v:Voxel)->[u8;2] {
    match v.material {
        1=>[0,v.solid],
        _ if v.water>0=>[v.solid,v.solid.saturating_add(v.water)],
        _=>[0;2],
    }
}

/// Read voxel runs filling `cells` cells; returns the bytes read.
fn read_runs(data: &[u8], cells: usize, mut emit:impl FnMut(Voxel,usize)) -> Result<usize, String> {
    let mut at = 0;
    let mut filled = 0;
    while filled < cells {
        let flag = *data.get(at).ok_or("truncated voxel run")?;
        at += 1;
        let material = flag & 0x3f;
        let mut solid = 255u8;
        let mut water = 0u8;
        let mut count = 1usize;
        if flag & 0x40 != 0 {
            solid = *data.get(at).ok_or("truncated voxel occupancy")?;
            at += 1;
        }
        if flag & 0x80 != 0 {
            let c = *data.get(at).ok_or("truncated voxel count")?;
            at += 1;
            if c == 0 {
                water = *data.get(at).ok_or("truncated water occupancy")?;
                at += 1;
            } else {
                count = c as usize + 1;
            }
        }
        if filled + count > cells {
            return Err("voxel run past the end of a chunk".into());
        }
        filled += count;
        let voxel = if material == 0 {
            AIR
        } else {
            let water = if material <= 1 || solid == 255 { 0 } else { water };
            Voxel { material, solid, water }
        };
        emit(voxel,count);
    }
    Ok(at)
}

/// Parse a decompressed cluster stream in the run layout, with or without the
/// change-box list after each entry.
fn parse_cluster_entries(data: &[u8], boxes: bool, physics:bool) -> Result<Vec<ClusterEntry>, String> {
    let mut entries = Vec::new();
    let mut tiles=16384usize;
    let mut at = 0;
    let mut position = [0i32; 3];
    while at < data.len() {
        let header = data[at];
        at += 1;
        let log2 = header & 0x0f;
        let lod = header >> 6;
        if log2 == 0 || log2 > MAX_CHUNK_LOG2 {
            return Err(format!("unsupported cluster chunk size 2^{log2}"));
        }
        let width = match (header >> 4) & 3 {
            0 => 1,
            1 => 2,
            2 => 4,
            _ => return Err("unexpected cluster chunk header".into()),
        };
        for slot in &mut position {
            let bytes = data.get(at..at + width).ok_or("truncated cluster chunk coordinate")?;
            at += width;
            let delta = match width {
                1 => i32::from(bytes[0] as i8),
                2 => i32::from(i16::from_le_bytes([bytes[0], bytes[1]])),
                _ => i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            };
            *slot = slot.wrapping_add(delta);
        }
        let empty = *data.get(at).ok_or("truncated cluster chunk")?;
        at += 1;
        let count=1usize << (3*log2 as usize);
        let mut uniform_water=None;
        let mut water_runs=None;
        if physics && lod==0 {
            tiles=tiles.checked_sub((count/512).max(1)).ok_or("cluster tile budget")?;
        }
        let cells = if empty != 0 {
            None
        } else if lod!=0 {
            at+=read_runs(&data[at..],count,|_,_|{})?;
            None
        } else if physics {
            // Compare liquid occupancy directly on runs. Different dry
            // materials are all equivalent for the water cache.
            let mut first=None;
            let mut mixed=false;
            let bytes=read_runs(&data[at..],count,|voxel,_| {
                let pair=liquid_layer(voxel);
                mixed|=*first.get_or_insert(pair)!=pair;
            })?;
            if mixed || log2<3 {
                water_runs=Some(at..at+bytes);
            } else {
                uniform_water=first;
            }
            at+=bytes;
            None
        } else {
            let mut cells=Vec::with_capacity(count);
            at+=read_runs(&data[at..],count,|v,n|cells.extend(std::iter::repeat_n(v,n)))?;
            Some(cells)
        };
        if boxes {
            let n = *data.get(at).ok_or("truncated cluster change boxes")? as usize;
            at += 1 + 3 * n;
            if at > data.len() {
                return Err("truncated cluster change boxes".into());
            }
        }
        if lod==0 {entries.push(ClusterEntry { log2, position, cells, uniform_water, water_runs });}
    }
    Ok(entries)
}

/// Whether `data` parses as the fragment layout (u32 length + blob per entry).
fn is_fragment_stream(data: &[u8]) -> bool {
    let mut at = 0;
    while at < data.len() {
        let header = data[at];
        let width = match (header >> 4) & 3 {
            0 => 1,
            1 => 2,
            2 => 4,
            _ => return false,
        };
        at += 1 + 3 * width;
        let Some(len) = data.get(at..at + 4) else { return false };
        at += 4 + u32::from_le_bytes([len[0], len[1], len[2], len[3]]) as usize;
    }
    at == data.len()
}

/// Write one full-resolution entry into the grid. Empty entries clear the
/// voxels they cover; all-air blocks don't create chunks.
fn write_entry(grid: &mut Grid, entry: &ClusterEntry) {
    let side = 1i64 << entry.log2;
    let origin = entry.position.map(|c| i64::from(c) << entry.log2);
    // Entries are aligned to their size, so a block of min(side, 32) voxels
    // never straddles a 32^3 chunk.
    let block = side.min(CHUNK as i64);
    let mut by = 0;
    while by < side {
        let mut bz = 0;
        while bz < side {
            let mut bx = 0;
            while bx < side {
                let start = [origin[0] + bx, origin[1] + by, origin[2] + bz];
                let key = start.map(|v| v.div_euclid(CHUNK as i64) as i32);
                let local = start.map(|v| v.rem_euclid(CHUNK as i64) as usize);
                let cell = |x: i64, y: i64, z: i64| (x + side * (z + side * y)) as usize;
                let air_block = match &entry.cells {
                    None => true,
                    Some(cells) => (0..block).all(|y| {
                        (0..block).all(|z| {
                            (0..block).all(|x| cells[cell(bx + x, by + y, bz + z)].material == 0)
                        })
                    }),
                };
                let chunk = if air_block {
                    grid.chunks.get_mut(&key)
                } else {
                    Some(grid.chunks.entry(key).or_default())
                };
                if let Some(chunk) = chunk {
                    for y in 0..block {
                        for z in 0..block {
                            for x in 0..block {
                                let voxel = match &entry.cells {
                                    None => AIR,
                                    Some(cells) => cells[cell(bx + x, by + y, bz + z)],
                                };
                                let index =
                                    Chunk::index(local[0] + x as usize, local[1] + y as usize, local[2] + z as usize);
                                chunk.voxels[index] = voxel;
                            }
                        }
                    }
                }
                bx += block;
            }
            bz += block;
        }
        by += block;
    }
}

/// Apply one cluster packet (id 141) to `grid`. Only full-resolution (LOD 0)
/// chunks are written; coarser LOD chunks are skipped.
pub fn apply_cluster_packet(grid: &mut Grid, packet: &[u8]) -> Result<(), String> {
    for entry in &cluster_entries(packet,false)?.0 {
        write_entry(grid,entry);
    }
    Ok(())
}

fn cluster_entries(packet:&[u8], physics:bool) -> Result<(Vec<ClusterEntry>,Vec<u8>),String> {
    let (frame, raw_len) = cluster_stream(packet)?;
    if raw_len == 0 {
        return Ok((Vec::new(),Vec::new()));
    }
    let data = zstd::bulk::decompress(frame, raw_len).map_err(|e| format!("cluster zstd: {e}"))?;
    if data.len() != raw_len {
        return Err(format!("cluster stream is {} bytes, expected {raw_len}", data.len()));
    }
    let entries = match parse_cluster_entries(&data, true,physics) {
        Ok(entries) => entries,
        Err(error) => match parse_cluster_entries(&data, false,physics) {
            Ok(entries) => entries,
            Err(_) if is_fragment_stream(&data) => {
                return Err("terrain sent as voxel-grid fragments, which are not decoded".into());
            }
            Err(_) => return Err(error),
        },
    };
    Ok((entries,if physics {data} else {Vec::new()}))
}

// Physics keeps only wet tiles. Uniform lakes use a single pair of
// occupancy bytes per 8^3 tile; partial shorelines expand on demand.
#[derive(Debug,Default)]
pub(crate) struct Liquid {
    pub(crate) revision: u64,
    tiles:std::collections::HashMap<[i32;3],WetTile>,
    slots:Vec<[i32;3]>,
    free:Vec<u16>,
    hand:usize,
}
const LIQUID_LIMIT:usize=4096;

#[derive(Debug)]
struct WetTile {
    layer:Layer,
    slot:u16,
    sampled:std::sync::atomic::AtomicBool,
}
impl WetTile {
    fn sample(&self)->&Layer {
        self.sampled.store(true,std::sync::atomic::Ordering::Relaxed);
        &self.layer
    }
}
#[derive(Debug)]
enum Layer {
    Uniform([u8;2]),
    // One uninterrupted horizontal slab. Endpoints are in 1/255-cell
    // units relative to the tile bottom, including partial shore cells.
    Slab { bottom:u16, top:u16 },
    Cells(Box<[[u8;2];512]>),
}
impl Layer {
    fn slab(tile:&[[u8;2];512])->Option<Self> {
        let mut bottom=None;
        let mut top=0;
        for (y,row) in tile.chunks_exact(64).enumerate() {
            let [a,b]=row[0];
            if row[1..].iter().any(|v|*v!=row[0]) {return None;}
            if a>=b {continue;}
            let base=y as u16*255;
            let start=base+u16::from(a);
            if bottom.is_some() && start!=top {return None;}
            bottom.get_or_insert(start);
            top=base+u16::from(b);
        }
        Some(Self::Slab {bottom:bottom?,top})
    }

    fn cell(&self,i:usize)->[u8;2] {
        match self {
            Self::Uniform(v)=>*v,
            Self::Cells(c)=>c[i],
            Self::Slab {bottom,top}=>{
                let base=(i/64) as u16*255;
                if *top<=base || *bottom>=base+255 {return [0;2];}
                [bottom.saturating_sub(base) as u8,(top-base).min(255) as u8]
            }
        }
    }
}
impl Liquid {
    fn clear_tile(&mut self,key:[i32;3]) {
        if let Some(old)=self.tiles.remove(&key) { self.free.push(old.slot); }
    }

    fn insert_tile(&mut self,key:[i32;3],layer:Layer) {
        if let Some(tile)=self.tiles.get_mut(&key) {
            tile.layer=layer;
            return;
        }
        // Clock replacement keeps the sampling path allocation-free.
        // Only scan when full, and reuse holes left by streamed clears.
        let slot=if let Some(slot)=self.free.pop() {
            usize::from(slot)
        } else if self.slots.len()<LIQUID_LIMIT {
            self.slots.push(key);
            self.slots.len()-1
        } else {
            loop {
                let slot=self.hand;
                self.hand=(slot+1)%LIQUID_LIMIT;
                let old=self.slots[slot];
                let tile=self.tiles.get_mut(&old).expect("occupied water slot");
                if std::mem::take(tile.sampled.get_mut()) {continue;}
                self.tiles.remove(&old);
                break slot;
            }
        };
        self.slots[slot]=key;
        self.tiles.insert(key,WetTile {layer,slot:slot as u16,sampled:Default::default()});
    }
    pub(crate) fn empty(&self)->bool { self.tiles.is_empty() }
    // Conservative broad phase: a wet 8-cell tile spans 32 studs.
    // Large sweeps use the regular solver rather than scanning the map.
    pub(crate) fn may_overlap(&self,low:[f64;3],high:[f64;3])->bool {
        if self.empty() {return false;}
        let tile=|v:f64|(v/32.).floor() as i32;
        let first=low.map(tile);
        let last=high.map(tile);
        let mut count=1i64;
        for i in 0..3 {
            if !low[i].is_finite() || !high[i].is_finite() || low[i]>high[i] {return true;}
            count=count.saturating_mul(i64::from(last[i])-i64::from(first[i])+1);
        }
        if count>64 {return true;}
        for y in first[1]..=last[1] {
            for z in first[2]..=last[2] {
                for x in first[0]..=last[0] {
                    if self.tiles.contains_key(&[x,y,z]) {return true;}
                }
            }
        }
        false
    }
    // Visit only occupied tiles. A full tile is one solid block of
    // water; partial occupancy repeats vertically with a gap per layer.
    // Return false if the caller should retry at bounded resolution.
    pub(crate) fn visit(&self,lo:[i32;3],hi:[i32;3],mut budget:usize,
        mut add:impl FnMut([i32;3],[i32;3],[u8;2])) -> bool {
        let first=lo.map(|x|x.div_euclid(8));
        let last=hi.map(|x|x.div_euclid(8));
        let mut tile=|key:[i32;3], layer:&Layer| {
            let start:[i32;3]=std::array::from_fn(|i|lo[i].max(key[i]*8));
            let end:[i32;3]=std::array::from_fn(|i|hi[i].min(key[i]*8+7));
            if let Layer::Slab {bottom,top}=*layer {
                let first=key[1]*8+i32::from(bottom/255);
                let last=key[1]*8+i32::from((top-1)/255);
                let y0=start[1].max(first);
                let y1=end[1].min(last);
                if y0>y1 {return true;}
                if budget==0 {return false;}
                budget-=1;
                let base=if y0==first {(bottom%255) as u8} else {0};
                let limit=if y1==last {((top-1)%255+1) as u8} else {255};
                add([start[0],y0,start[2]],[end[0],y1,end[2]],[base,limit]);
            } else if let Layer::Uniform([0,255])=layer {
                if budget==0 {return false;}
                budget-=1;
                add(start,end,[0,255]);
            } else {
                // First unvisited layer per X/Z column, relative to the query.
                let mut next_y = [0u8;64];
                for y in start[1]..=end[1] {
                    match layer {
                        Layer::Slab {..}=>unreachable!(),
                        Layer::Uniform(pair)=>{
                            if budget==0 {return false;}
                            budget-=1;
                            add([start[0],y,start[2]],[end[0],y,end[2]],*pair);
                        }
                        Layer::Cells(cells)=>{
                            // Extend each run independently: a changing shore
                            // elsewhere in this row need not split the channel.
                            let width=(end[0]-start[0]+1) as usize;
                            for z in start[2]..=end[2] {
                                let base=Self::key([start[0],y,z]).1;
                                let row=&cells[base..base+width];
                                let column=base%64;
                                let level=(y-start[1]) as u8;
                                let mut x=start[0];
                                while x<=end[0] {
                                    let first_x=x;
                                    let offset=(x-start[0]) as usize;
                                    let pair=row[offset];
                                    let consumed=next_y[column+offset]>level;
                                    while x<end[0] {
                                        let i=(x-start[0]+1) as usize;
                                        if row[i]!=pair || (next_y[column+i]>level)!=consumed {break;}
                                        x+=1;
                                    }
                                    if !consumed && pair[1]>pair[0] {
                                        if budget==0 {return false;}
                                        budget-=1;
                                        let mut top=pair[1];
                                        let mut last_y=y;
                                        let len=(x-first_x+1) as usize;
                                        let mut rows=1;
                                        while rows<=(end[2]-z) as usize {
                                            let i=base+offset+8*rows;
                                            if cells[i..i+len]!=row[offset..offset+len]
                                                || next_y[i%64..i%64+len].iter().any(|&v|v>level) {break;}
                                            rows+=1;
                                        }
                                        // Only an uninterrupted water column can be
                                        // represented by a single bottom/top pair.
                                        while top==255 && last_y<end[1] {
                                            let above=base+offset+64*(last_y-y+1) as usize;
                                            let next=cells[above];
                                            if next[0]!=0 || next[1]==0 || !(0..rows).all(|r| {
                                                let i=above+8*r;
                                                cells[i..i+len].iter().all(|&v|v==next)
                                            }) {break;}
                                            last_y+=1;
                                            top=next[1];
                                        }
                                        if rows>1 || last_y>y {
                                            for r in 0..rows {
                                                let i=column+offset+8*r;
                                                next_y[i..i+len].fill((last_y-start[1]+1) as u8);
                                            }
                                        }
                                        add([first_x,y,z],[x,last_y,z+rows as i32-1],[pair[0],top]);
                                    }
                                    x+=1;
                                }
                            }
                        }
                    }
                }
            }
            true
        };
        let count=(0..3).fold(1i64,|n,i|n.saturating_mul(i64::from(last[i]-first[i])+1));
        if count>4096 {
            for (&key,layer) in &self.tiles {
                if (0..3).all(|i|key[i]>=first[i] && key[i]<=last[i]) && !tile(key,layer.sample()) {return false;}
            }
        } else {
            for y in first[1]..=last[1] { for z in first[2]..=last[2] { for x in first[0]..=last[0] {
                let key=[x,y,z];
                if let Some(layer)=self.tiles.get(&key) {
                    if !tile(key,layer.sample()) {return false;}
                }
            }}}
        }
        true
    }
    fn key(p:[i32;3])->([i32;3],usize) {
        let [x,y,z]=p.map(|v|v.rem_euclid(8) as usize);
        (p.map(|v|v.div_euclid(8)),x+8*z+64*y)
    }
    pub(crate) fn cell(&self,p:[i32;3])->Option<[u8;2]> {
        let (key,i)=Self::key(p);
        let pair=self.tiles.get(&key)?.sample().cell(i);
        (pair[1]>pair[0]).then_some(pair)
    }
    fn write_layer(&mut self,key:[i32;3],tile:&[[u8;2];512]) {
        if tile.iter().all(|v|*v==tile[0]) {
            if tile[0]==[0;2] {self.clear_tile(key);}
            else {self.insert_tile(key,Layer::Uniform(tile[0]));}
        } else if let Some(layer)=Layer::slab(tile) {
            self.insert_tile(key,layer);
        } else if let Some(WetTile {layer:Layer::Cells(cells),..})=self.tiles.get_mut(&key) {
            **cells=*tile;
        } else {
            self.insert_tile(key,Layer::Cells(Box::new(*tile)));
        }
    }

    pub(crate) fn receive(&mut self,packet:&[u8]) {
        let Ok((entries,data))=cluster_entries(packet,true) else {return};
        self.revision = self.revision.wrapping_add(1);
        // Runs advance X, Z, Y. Buffer only eight Y layers, arranged
        // in tile order, so each completed tile is committed once.
        let mut slab=Vec::new();
        for entry in entries {
            let side=1usize<<entry.log2;
            let origin=entry.position.map(|v|i64::from(v)*side as i64);
            if origin.iter().any(|&v|v<i32::MIN as i64 || v+side as i64>i32::MAX as i64) {continue;}
            let origin=origin.map(|v|v as i32);
            let (base,offset)=Self::key(origin);
            if side<8 {
                let mut tile=match self.tiles.get(&base).map(|t|&t.layer) {
                    Some(Layer::Cells(c))=>**c,
                    Some(Layer::Uniform(pair))=>[*pair;512],
                    Some(layer @ Layer::Slab {..})=>std::array::from_fn(|i|layer.cell(i)),
                    None=>[[0;2];512],
                };
                let mut index=0;
                let mut fill=|v,n| {
                    let pair=liquid_layer(v);
                    for _ in 0..n {
                        let x=index%side;
                        let z=index/side%side;
                        let y=index/(side*side);
                        tile[offset+x+8*z+64*y]=pair;
                        index+=1;
                    }
                };
                if let Some(range)=entry.water_runs {
                    read_runs(&data[range],side.pow(3),fill).expect("validated terrain runs");
                } else {fill(AIR,side.pow(3));}
                self.write_layer(base,&tile);
                continue;
            }
            let width=side/8;
            let key=|x:usize,y:usize,z:usize| [base[0]+x as i32,base[1]+y as i32,base[2]+z as i32];
            let Some(range)=entry.water_runs else {
                for y in 0..width { for z in 0..width { for x in 0..width {
                    let k=key(x,y,z);
                    match entry.uniform_water {
                        Some(pair) if pair[1]>pair[0]=>self.insert_tile(k,Layer::Uniform(pair)),
                        _=>self.clear_tile(k),
                    }
                }}}
                continue;
            };
            slab.resize(width*width,[[0u8;2];512]);
            let mut index=0usize;
            read_runs(&data[range],side.pow(3),|v,mut n| {
                let pair=liquid_layer(v);
                while n>0 {
                    let x=index%side;
                    let z=index/side%side;
                    let y=index/(side*side);
                    let start=x%8+8*(z%8)+64*(y%8);
                    let take=n.min(8-x%8);
                    slab[x/8+width*(z/8)][start..start+take].fill(pair);
                    index+=take;
                    n-=take;
                    if index%(side*side*8)==0 {
                        for (i,tile) in slab.iter().enumerate() {
                            self.write_layer(key(i%width,y/8,i/width),tile);
                        }
                    }
                }
            }).expect("validated terrain runs");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smooth_grid_round_trips_runs_occupancy_and_shorelines() {
        let mut grid = Grid::default();
        let mut chunk = Chunk::default();
        for x in 0..32 {
            for z in 0..32 {
                chunk.voxels[Chunk::index(x, 0, z)] = Voxel { material: 2, solid: 255, water: 0 };
                chunk.voxels[Chunk::index(x, 1, z)] = Voxel { material: 8, solid: 128, water: 0 };
            }
        }
        chunk.voxels[Chunk::index(3, 2, 4)] = Voxel { material: 6, solid: 100, water: 90 };
        chunk.voxels[Chunk::index(4, 2, 4)] = Voxel { material: 6, solid: 100, water: 90 };
        chunk.voxels[Chunk::index(5, 2, 4)] = Voxel { material: 1, solid: 200, water: 0 };
        grid.chunks.insert([-1, 0, 2], chunk.clone());
        grid.chunks.insert([3, -2, 0], chunk);
        let bytes = encode_smooth_grid(&grid);
        assert_eq!(&bytes[..2], &[1, 5]);
        let back = decode_smooth_grid(&bytes).unwrap();
        assert_eq!(back, grid);
        assert_eq!(back.materials()[&2], 2 * 1024);
    }

    #[test]
    fn matches_the_studio_snapshot_header() {
        // rbx-dom's checked snapshot: a single all-air chunk at the origin starts
        // 01 05, twelve zero offset bytes, then Air runs of 256 (0x80 0xff).
        let mut grid = Grid::default();
        let mut chunk = Chunk::default();
        chunk.voxels[0] = Voxel { material: 22, solid: 255, water: 0 };
        grid.chunks.insert([0, 0, 0], chunk);
        let bytes = encode_smooth_grid(&grid);
        assert_eq!(&bytes[..14], &[1, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&bytes[14..17], &[22, 0x80, 0xff]);
    }

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
    }

    const WATER: Voxel = Voxel { material: 1, solid: 255, water: 0 };

    /// A non-streaming cluster packet around `raw` (as Brookhaven's start).
    fn packet(raw: &[u8]) -> Vec<u8> {
        let frame = zstd::bulk::compress(raw, 3).unwrap();
        let mut out = hex("8d0149e10900");
        out.extend((frame.len() as u32).to_le_bytes());
        out.extend((raw.len() as u32).to_le_bytes());
        out.extend(frame);
        out
    }

    #[test]
    fn irregular_water_slabs_cover_each_clipped_wet_cell_once() {
        let mut lake = Liquid::default();
        let mut seed = 123u32;
        let mut draw = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 24) as usize
        };
        for _ in 0..128 {
            let mut tile = [[0,0];512];
            for i in 0..512 {
                tile[i] = match draw()%8 {
                    0 => [0,0],
                    1 => [170,255],
                    2 => [0,40],
                    3 if i%8>0 => tile[i-1],
                    4 if i%64>=8 => tile[i-8],
                    _ => [0,255],
                };
            }
            lake.write_layer([0;3], &tile);
            let lo = [0;3].map(|_| (draw()%4) as i32);
            let hi = [0;3].map(|_| 7-(draw()%4) as i32);
            let mut restored = [[0,0];512];
            assert!(lake.visit(lo,hi,512,|a,b,[base,top]| {
                assert!((0..3).all(|i| lo[i]<=a[i] && a[i]<=b[i] && b[i]<=hi[i]));
                for y in a[1]..=b[1] { for z in a[2]..=b[2] { for x in a[0]..=b[0] {
                    let i = Liquid::key([x,y,z]).1;
                    assert_eq!(restored[i], [0,0]);
                    restored[i] = [if y==a[1] {base} else {0}, if y==b[1] {top} else {255}];
                }}}
            }));
            for y in lo[1]..=hi[1] { for z in lo[2]..=hi[2] { for x in lo[0]..=hi[0] {
                let i = Liquid::key([x,y,z]).1;
                assert_eq!(restored[i], tile[i]);
            }}}
        }
    }

    #[test]
    fn stacked_water_cuts_preserve_partial_ends_air_gaps_and_clipping() {
        let mut lake = Liquid::default();
        let mut tile = [[0,0];512];
        for (y, level) in [[190,255],[0,255],[0,60],[0,0],[12,255],[0,255],[0,255],[0,24]]
            .into_iter().enumerate() {
            for z in 1..7 {
                let i = y*64+z*8+2;
                tile[i..i+3].fill(level);
            }
        }
        lake.write_layer([0,-1,0], &tile);
        let cuts = |lo,hi| {
            let mut result = Vec::new();
            assert!(lake.visit(lo,hi,2,|a,b,v| result.push((a,b,v))));
            result
        };
        assert_eq!(cuts([0,-8,0],[7,-1,7]), vec![
            ([2,-8,1],[4,-6,6],[190,60]),
            ([2,-4,1],[4,-1,6],[12,24]),
        ]);
        assert_eq!(cuts([3,-7,2],[6,-2,5]), vec![
            ([3,-7,2],[4,-6,5],[0,60]),
            ([3,-4,2],[4,-2,5],[12,255]),
        ]);
    }

    #[test]
    fn repeated_water_rows_merge_only_inside_the_query() {
        let mut lake = Liquid::default();
        let mut tile = [[0,0];512];
        for z in 0..8 {
            let row = &mut tile[z*8..z*8+8];
            row[0] = [0,z as u8];
            row[1..4].fill([12,142]);
            row[5..7].fill(if z < 4 { [0,255] } else { [0,128] });
        }
        lake.write_layer([-1,0,-1], &tile);
        let mut cuts = Vec::new();
        // The height change on the right must not split the left channel.
        assert!(lake.visit([-7,0,-7],[-2,0,-2],3,|a,b,v| cuts.push((a,b,v))));
        assert_eq!(cuts, vec![
            ([-7,0,-7],[-5,0,-2],[12,142]),
            ([-3,0,-7],[-2,0,-5],[0,255]),
            ([-3,0,-4],[-2,0,-2],[0,128]),
        ]);
        assert!(!lake.visit([-7,0,-7],[-2,0,-2],2,|_,_,_|{}));
    }

    #[test]
    fn changing_shore_preserves_exact_budget_for_parallel_channels() {
        let mut lake=Liquid::default();
        let mut tile=[[0,0];512];
        for (z,row) in tile[..64].chunks_exact_mut(8).enumerate() {
            row[0]=[0,20+z as u8];
            row[2]=[0,255];
            row[4]=[32,90];
            row[6]=[0,180];
        }
        for x in 0..40 { lake.write_layer([x,0,0],&tile); }
        let mut count=0;
        let mut volume=0usize;
        assert!(lake.visit([0;3],[319,7,7],512,|a,b,[base,top]| {
            count+=1;
            volume+=(b[2]-a[2]+1) as usize * usize::from(top-base);
        }));
        assert_eq!(count,40*(8+3));
        assert_eq!(volume,40*(188+8*(255+58+180)));
    }

    #[test]
    fn received_water_flat_shores_use_one_cut_and_survive_local_edits() {
        let mut lake=Liquid::default();
        // Negative Y tile: partly flooded solid, four full layers, partial top.
        let mut raw=vec![3,0,255,0,0];
        for _ in 0..64 {raw.extend([194,80,0,175]);}
        raw.extend([129,255,193,90,63,128,127,0]);
        lake.receive(&packet(&raw));
        let check=|lake:&Liquid| {
            let mut cuts=Vec::new();
            assert!(lake.visit([0,-8,0],[7,-1,7],512,|a,b,v|cuts.push((a,b,v))));
            assert_eq!(cuts.len(),1);
            assert_eq!(cuts[0],([0,-8,0],[7,-3,7],[80,90]));
            assert!(lake.visit([1,-6,2],[4,-4,4],512,|a,b,v|
                assert_eq!((a,b,v),([1,-6,2],[4,-4,4],[0,255]))));
            assert!(!matches!(lake.tiles[&[0,-1,0]].layer,Layer::Cells(_)));
        };
        check(&lake);
        lake.receive(&packet(&[1,0,253,0,1,0]));
        assert_eq!(lake.cell([0,-6,0]),None);
        assert_eq!(lake.cell([3,-6,0]),Some([0,255]));
        assert_eq!(lake.cell([1,-8,1]),Some([80,255]));
        assert_eq!(lake.cell([1,-3,1]),Some([0,90]));
        assert_eq!(lake.cell([1,-2,1]),None);
        lake.receive(&packet(&[1,0,253,0,0,129,7,0]));
        check(&lake);
    }

    #[test]
    fn received_water_runs_match_export_across_rows_tiles_and_partial_edits() {
        let mut lake=Liquid::default();
        let mut grid=Grid::default();
        // Uneven runs cross rows, 8-cell tile seams and Y slab boundaries.
        let mut raw=vec![5,255,0,0,0];
        let mut left=32usize.pow(3);
        let mut run=0usize;
        while left>0 {
            let n=(2+run*47%255).min(left);
            let flag=if run%3==0 {2} else {1};
            raw.extend([flag|64|if n>1 {128} else {0},(run%254+1) as u8]);
            if n>1 {raw.push((n-1) as u8);}
            left-=n;
            run+=1;
        }
        raw.push(0);
        for data in [raw,vec![2,254,1,1,0,129,63,0],vec![1,253,2,2,1,0]] {
            let bytes=packet(&data);
            apply_cluster_packet(&mut grid,&bytes).unwrap();
            lake.receive(&bytes);
            let chunk=&grid.chunks[&[-1,0,0]];
            for y in 0..32 {for z in 0..32 {for x in 0..32 {
                let p=[x as i32-32,y as i32,z as i32];
                let pair=liquid_layer(chunk.voxels[Chunk::index(x,y,z)]);
                assert_eq!(lake.cell(p),(pair[0]<pair[1]).then_some(pair),"{p:?}");
            }}}
        }
    }

    #[test]
    fn received_water_mixed_batch_preserves_shores_and_rejects_truncation() {
        let mut lake=Liquid::default();
        let mut raw=Vec::new();
        for i in 0..6 {
            raw.extend([6,if i==0 {253} else {1},0,0,0]);
            // Lower half full water; one partially flooded solid above it.
            for _ in 0..512 {raw.extend([129,255]);}
            raw.extend([194,80,0,120,128,254]);
            for _ in 0..511 {raw.extend([128,255]);}
            raw.push(0);
        }
        lake.receive(&packet(&raw));
        assert_eq!(lake.tiles.len(),6*257);
        for x in -3..3 {
            assert_eq!(lake.cell([64*x+63,31,63]),Some([0,255]));
            assert_eq!(lake.cell([64*x,32,0]),Some([80,200]));
            assert_eq!(lake.cell([64*x+1,32,0]),None);
            assert_eq!(lake.cell([64*x,63,63]),None);
        }
        raw[5]=128;
        raw.truncate(raw.len()-2);
        lake.receive(&packet(&raw));
        assert_eq!(lake.cell([-192,0,0]),Some([0,255]));
    }

    #[test]
    fn received_water_large_uniform_batches_load_and_clear_atomically() {
        let mut lake=Liquid::default();
        let mut raw=Vec::new();
        let mut clear=Vec::new();
        for i in 0..6 {
            let delta=if i==0 {253} else {1};
            raw.extend([6,delta,0,0,0]);
            for _ in 0..1024 {raw.extend([129,255]);}
            raw.push(0);
            clear.extend([6,delta,0,0,1,0]);
        }
        let batch=packet(&raw);
        let (entries,_)=cluster_entries(&batch,true).unwrap();
        assert_eq!(entries.len(),6);
        assert!(entries.iter().all(|e|e.cells.is_none() && e.uniform_water==Some([0,255])));
        lake.receive(&batch);
        assert_eq!(lake.tiles.len(),3072);
        assert_eq!(lake.cell([-192,0,0]),Some([0,255]));
        assert_eq!(lake.cell([191,63,63]),Some([0,255]));
        let mut malformed=clear.clone();
        malformed.extend([6,1]);
        lake.receive(&packet(&malformed));
        assert_eq!(lake.tiles.len(),3072);
        lake.receive(&packet(&clear));
        assert!(lake.empty());
    }

    #[test]
    fn received_water_streaming_keeps_active_tiles_and_admits_new_lakes() {
        let mut lake=Liquid::default();
        let full=|x:u8| {
            let mut raw=vec![6,x,0,0,0];
            for _ in 0..1024 {raw.extend([129,255]);}
            raw.push(0);
            packet(&raw)
        };
        for x in 0..8 {lake.receive(&full(x));}
        assert_eq!(lake.tiles.len(),4096);
        // First tile is still being sampled; the next one is cold.
        assert_eq!(lake.cell([0,0,0]),Some([0,255]));
        lake.receive(&full(8));
        assert_eq!(lake.cell([512,0,0]),Some([0,255]));
        assert_eq!(lake.cell([0,0,0]),Some([0,255]));
        assert_eq!(lake.cell([8,0,0]),None);
        assert_eq!(lake.tiles.len(),4096);
        // Editing an existing tile must not evict a second tile.
        lake.receive(&packet(&[1,0,0,0,1,0]));
        assert_eq!(lake.cell([0,0,0]),None);
        assert_eq!(lake.cell([2,0,0]),Some([0,255]));
        assert_eq!(lake.tiles.len(),4096);
        lake.receive(&packet(&[6,8,0,0,1,0]));
        assert_eq!(lake.tiles.len(),3584);
        lake.receive(&full(9));
        assert_eq!(lake.tiles.len(),4096);
        assert_eq!(lake.cell([576,0,0]),Some([0,255]));
    }

    #[test]
    fn received_water_half_cylinders_match_disk_and_axial_sections() {
        use crate::rust_host::geometry::terrain_voxels::water::received;
        let mut lake=Liquid::default();
        lake.insert_tile([0,0,0],Layer::Uniform([0,255]));
        let pi=std::f64::consts::PI;
        for (rotation,depth,slope) in [
            (rove_client_core::physics::IDENTITY_ROTATION,16./(3.*pi),0.5/pi),
            ([0.,-1.,0.,1.,0.,0.,0.,0.,1.],5.,0.05),
            ([0.,0.,1.,0.,1.,0.,-1.,0.,0.],16./(3.*pi),0.5/pi),
        ] {
            let wet=received(&lake,2,[16.,32.,16.],&rotation,[20.,8.,8.]);
            assert!((wet.fraction-0.5).abs()<1e-9,"{wet:?}");
            assert!((wet.center[1]-(32.-depth)).abs()<1e-9,"{wet:?}");
            assert!((wet.gradient-slope).abs()<1e-9,"{wet:?}");
        }
    }

    #[test]
    fn received_water_round_bodies_keep_displacement_when_spinning() {
        use crate::rust_host::geometry::terrain_voxels::water::received;
        let mut lake=Liquid::default();
        // Many separate partial layers force bounded sampling. A shoreline
        // through the body makes differences in the sampling grid visible.
        for x in 0..8 {for y in 0..8 {for z in 0..5 {
            lake.insert_tile([x,y,z],Layer::Uniform([0,128]));
        }}}
        let identity=rove_client_core::physics::IDENTITY_ROTATION;
        let spin=[1.,0.,0.,0.,0.8,-0.6,0.,0.6,0.8];
        for shape in [0,2] {
            let sample=|rot|received(&lake,shape,[128.;3],rot,[192.;3]);
            let before=sample(&identity);
            let after=sample(&spin);
            assert!(before.fraction>0.1 && before.fraction<0.5,"{before:?}");
            assert!((before.fraction-after.fraction).abs()<1e-7,"{shape}: {before:?} {after:?}");
            assert!((before.gradient-after.gradient).abs()<1e-7,"{shape}: {before:?} {after:?}");
            for (a,b) in before.center.into_iter().zip(after.center) {
                assert!((a-b).abs()<1e-5,"{shape}: {before:?} {after:?}");
            }
        }
    }

    #[test]
    fn layered_water_preserves_wedge_mesh_beyond_face_budget() {
        use crate::rust_host::geometry::{FixedGeometry, terrain_voxels::water};
        let mesh = FixedGeometry::from_hulls(vec![[0,1,4,5,6,7].map(|i|
            std::array::from_fn(|axis| if i & (1<<axis) == 0 { -128. } else { 128. })
        ).to_vec()]);
        let mut lake = Liquid::default();
        for x in 0..8 { for y in 0..6 { for z in 0..8 {
            lake.insert_tile([x,y,z],Layer::Uniform([17,142]));
        }}}
        assert!(!lake.visit([0;3],[63;3],2048,|_,_,_|{}));
        let spin = Some([1.,-2.,3.]);
        for rot in [rove_client_core::physics::IDENTITY_ROTATION, [0.,0.,1.,0.,1.,0.,-1.,0.,0.]] {
            let exact = water::received_with_limits(&lake,3,[128.;3],&rot,[256.;3],512,8192,spin);
            let wet = water::received_mesh(&lake,&mesh,[128.;3],&rot,[256.;3],spin).unwrap();
            assert!((wet.fraction-exact.fraction).abs()<1e-8,"{wet:?} vs {exact:?}");
            assert!((wet.gradient-exact.gradient).abs()<1e-8);
            for i in 0..3 {
                assert!((wet.center[i]-exact.center[i]).abs()<1e-6);
                assert!((wet.spin_load.unwrap()[i]-exact.spin_load.unwrap()[i]).abs()<1e-4);
            }
        }
    }

    #[test]
    fn layered_water_matches_full_cuts_for_rotated_solids() {
        use crate::rust_host::geometry::terrain_voxels::water::received_with_limits;
        let mut lake = Liquid::default();
        for x in 0..8 { for y in 0..6 { for z in 0..8 {
            lake.insert_tile([x,y,z], Layer::Uniform([17,142]));
        }}}
        let rot = [0.8,-0.6,0.,0.6,0.8,0.,0.,0.,1.];
        for shape in [1,3,4,2] {
            let sample = |limit| received_with_limits(&lake,shape,[128.;3],&rot,
                [176.,176.,176.],512,limit,Some([1.,-2.,3.]));
            let exact = sample(8192);
            let wet = sample(512);
            assert!((wet.fraction-exact.fraction).abs()<1e-6,"shape {shape}: {wet:?} vs {exact:?}");
            assert!((wet.gradient-exact.gradient).abs()<1e-6,"gradient {shape}");
            for i in 0..3 {
                assert!((wet.center[i]-exact.center[i]).abs()<1e-4,"center {shape}");
                assert!((wet.spin_load.unwrap()[i]-exact.spin_load.unwrap()[i]).abs()<0.02,"spin {shape}");
            }
        }
    }

    #[test]
    fn flooded_sphere_keeps_separate_disk_layers_after_cut_budget() {
        use crate::rust_host::geometry::terrain_voxels::water::received_with_budget;
        let mut lake = Liquid::default();
        for x in 0..8 { for y in 0..5 { for z in 0..8 {
            lake.insert_tile([x,y,z],Layer::Uniform([0,128]));
        }}}
        assert!(!lake.visit([0;3],[63;3],512,|_,_,_|{}));
        let rot = rove_client_core::physics::IDENTITY_ROTATION;
        let wet = received_with_budget(&lake,0,[128.;3],&rot,[256.;3],512,Some([1.;3]));
        // Integrate horizontal disks in unit sphere coordinates, omitting
        // the common pi factor from volume and moments.
        let (mut volume,mut first,mut second,mut side,mut slope) = (0.,0.,0.,0.,0.);
        for i in 0..40 {
            let a = i as f64 / 32. - 1.;
            let b = a + 128./(255.*32.);
            let d = |n| b.powi(n)-a.powi(n);
            volume += d(1)-d(3)/3.;
            first += d(2)/2.-d(4)/4.;
            second += d(3)/3.-d(5)/5.;
            side += (d(1)-2.*d(3)/3.+d(5)/5.)/4.;
            slope -= d(2);
        }
        assert!((wet.fraction-0.75*volume).abs()<1e-9,"{wet:?}");
        assert!((wet.gradient-0.75*slope/128.).abs()<1e-9);
        assert!((wet.center[1]-128.*(1.+first/volume)).abs()<1e-8);
        let axial = second/volume-(first/volume).powi(2);
        let radial = side/volume;
        for (actual,expected) in wet.spin_load.unwrap().into_iter().zip([axial+radial,2.*radial,axial+radial]) {
            assert!((actual-128.*128.*expected).abs()<1e-6);
        }
        // A shoreline through the center halves every disk. Test both
        // sides without spin so the dry columns cannot contribute twice.
        for start in [0,4] {
            let mut shore = Liquid::default();
            for x in start..start+4 { for y in 0..5 { for z in 0..8 {
                shore.insert_tile([x,y,z],Layer::Uniform([0,128]));
            }}}
            assert!(!shore.visit([0;3],[63;3],512,|_,_,_|{}));
            let half = received_with_budget(&shore,0,[128.;3],&rot,[256.;3],512,None);
            assert!((half.fraction-wet.fraction/2.).abs()<1e-9);
            assert!((half.gradient-wet.gradient/2.).abs()<1e-9);
            assert!((half.center[1]-wet.center[1]).abs()<1e-8);
            assert_eq!(half.center[0]<128.,start==0);
            assert!(half.spin_load.is_none());
        }
    }

    #[test]
    fn horizontal_drum_keeps_separated_wet_bands_and_one_sided_loads() {
        use crate::rust_host::geometry::terrain_voxels::water::received_with_budget;
        let w = [1.,-2.,3.];
        for (axis, rot) in [(0,rove_client_core::physics::IDENTITY_ROTATION),
                            (2,[0.,0.,1.,0.,1.,0.,-1.,0.,0.])] {
            for bands in [[0,1,2,3],[0,2,4,6]] {
                let mut lake = Liquid::default();
                for tile in bands { for y in 0..7 { for side in 0..8 {
                    let mut key = [side,y,side];
                    key[axis] = tile;
                    lake.insert_tile(key, Layer::Uniform([0,128]));
                }}}
                assert!(!lake.visit([0;3],[63;3],512,|_,_,_|{}));
                let mut center = [128.;3];
                center[axis] = 16.;
                let one = received_with_budget(&lake,2,center,&rot,[31.,256.,256.],512,Some(w));
                let all = received_with_budget(&lake,2,[128.;3],&rot,[256.;3],512,Some(w));
                assert!((all.fraction - one.fraction/2.).abs() < 1e-9, "{all:?} vs {one:?}");
                assert!((all.gradient - one.gradient/2.).abs() < 1e-9);
                let locations = bands.map(|i| i as f64 * 32. + 16.);
                let mean = locations.iter().sum::<f64>() / 4.;
                let variance = locations.iter().map(|x| (x-mean).powi(2)).sum::<f64>() / 4.;
                for i in 0..3 {
                    let expected = if i == axis { mean } else { one.center[i] };
                    assert!((all.center[i]-expected).abs() < 1e-8);
                    let extra = if i == axis { 0. } else { w[i]*(variance + (32.*32.-31.*31.)/12.) };
                    assert!((all.spin_load.unwrap()[i]-one.spin_load.unwrap()[i]-extra).abs() < 1e-6);
                }
            }
        }
    }

    #[test]
    fn horizontal_drum_layers_match_short_exact_sections() {
        use crate::rust_host::geometry::terrain_voxels::water::received_with_budget;
        let mut lake = Liquid::default();
        for x in 1..7 { for y in 1..6 { for z in 1..7 {
            lake.insert_tile([x,y,z],Layer::Uniform([0,128]));
        }}}
        assert!(!lake.visit([8;3],[55;3],512,|_,_,_|{}));
        let w = [1., -2., 3.];
        for (axis, rot) in [
            (0, rove_client_core::physics::IDENTITY_ROTATION),
            (0, [1.,0.,0.,0.,0.8,-0.6,0.,0.6,0.8]),
            (2, [0.,0.,1.,0.,1.,0.,-1.,0.,0.]),
        ] {
            let sample = |length| received_with_budget(
                &lake,2,[128.;3],&rot,[length,192.,192.],512,Some(w));
            // Same disk, but only two tiles along the axis: 2*6*40 < 512.
            let exact = sample(32.);
            let wet = sample(192.);
            assert!((wet.fraction - exact.fraction).abs() < 1e-9, "{wet:?} vs {exact:?}");
            assert!((wet.gradient - exact.gradient).abs() < 1e-9);
            for i in 0..3 {
                assert!((wet.center[i] - exact.center[i]).abs() < 1e-8);
                let extra = if i == axis { 0. } else { w[i]*(192.*192.-32.*32.)/12. };
                assert!((wet.spin_load.unwrap()[i] - exact.spin_load.unwrap()[i] - extra).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn upright_drum_preserves_layer_spacing_and_end_pressure_while_rolling() {
        use crate::rust_host::geometry::terrain_voxels::water::received_with_budget;
        let mut lake = Liquid::default();
        for x in 0..8 { for y in 0..8 { for z in 0..8 {
            lake.insert_tile([x,y,z],Layer::Uniform([0,128]));
        }}}
        assert!(!lake.visit([8;3],[55;3],512,|_,_,_|{}));
        let height = 192.;
        let radius = 96.;
        let depth = 4. * 128. / 255.;
        let radial = radius * radius / 4.;
        let axial = (16. * (48.*48. - 1.) + depth * depth) / 12.;
        for rot in [
            [0.,-1.,0.,1.,0.,0.,0.,0.,1.],
            [0.,-0.8,0.6,1.,0.,0.,0.,0.6,0.8],
            [0.,1.,0.,-1.,0.,0.,0.,0.,1.],
        ] {
            for omega in [None, Some([1.,2.,-3.])] {
                let wet = received_with_budget(&lake,2,[128.;3],&rot,[height;3],512,omega);
                assert!((wet.fraction - depth/4.).abs() < 1e-9, "{wet:?}");
                assert!((wet.center[1] - (126. + depth/2.)).abs() < 1e-8, "{wet:?}");
                assert!((wet.gradient - 1./height).abs() < 1e-10, "{wet:?}");
                assert_eq!(wet.spin_load.is_some(), omega.is_some());
                if let Some(load) = wet.spin_load {
                    for (v, expected) in load.into_iter().zip([radial+axial,4.*radial,-3.*(radial+axial)]) {
                        assert!((v-expected).abs() < 1e-6, "{wet:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn received_water_preserves_shallow_cylinder_tilt_after_float_rounding() {
        use crate::rust_host::geometry::terrain_voxels::water::received;
        let mut lake = Liquid::default();
        lake.write_layer([0, 0, 0], &[[0, 255]; 512]);
        let s = 0.0002_f64;
        let c = (1. - s*s).sqrt();
        let sample = |c: f64| received(&lake, 2, [16., 33.0001, 16.],
            &[s, -c, 0., c, s, 0., 0., 0., 1.], [2., 8., 8.]);
        let reference = sample(c);
        let rounded = sample(f64::from(c as f32));
        assert!(reference.fraction > 1e-5, "{reference:?}");
        assert!((rounded.fraction - reference.fraction).abs() < 1e-8,
            "{rounded:?} vs {reference:?}");
        assert!((rounded.center[0] - reference.center[0]).abs() < 1e-4);
        assert!((rounded.gradient - reference.gradient).abs() < 1e-5);
    }

    #[test]
    fn received_water_narrow_channels_displace_aligned_boxes() {
        use crate::rust_host::geometry::terrain_voxels::water::received;
        let mut lake=Liquid::default();
        let mut tile=[[0,0];512];
        for row in tile.chunks_exact_mut(8) {row[0]=[0,255];}
        for x in -8..8 {lake.write_layer([x,0,0],&tile);}
        // Each channel spans all eight Y layers in its tile.
        let mut cuts=0;
        assert!(lake.visit([-64,0,0],[63,7,7],16,|_,_,_|cuts+=1));
        assert_eq!(cuts,16);
        assert!(!lake.visit([-64,0,0],[63,7,7],15,|_,_,_|{}));
        for (rot,size) in [
            (rove_client_core::physics::IDENTITY_ROTATION,[512.,32.,32.]),
            ([0.,0.,1.,0.,1.,0.,-1.,0.,0.],[32.,32.,512.]),
        ] {
            let wet=received(&lake,1,[0.,24.,16.],&rot,size);
            assert!((wet.fraction-0.75/8.).abs()<1e-9,"{wet:?}");
            assert!((wet.gradient-1./256.).abs()<1e-9,"{wet:?}");
            for (v,want) in wet.center.into_iter().zip([-14.,20.,16.]) {
                assert!((v-want).abs()<1e-9,"{wet:?}");
            }
        }
    }

    #[test]
    fn large_received_water_shapes_keep_displacement_and_shoreline_moments() {
        use crate::rust_host::geometry::terrain_voxels::water::received;
        let rot=rove_client_core::physics::IDENTITY_ROTATION;
        let mut lake=Liquid::default();
        let mut raw=vec![5,255,0,0,0];
        for _ in 0..128 {raw.extend([129,255]);}
        raw.push(0);
        lake.receive(&packet(&raw));
        for shape in 0..=4 {
            let wet=received(&lake,shape,[-64.,64.,64.],&rot,[96.;3]);
            assert!((wet.fraction-1.).abs()<1e-6,"{shape} {wet:?}");
        }
        let wet=received(&lake,1,[0.,128.,64.],&rot,[128.,2.,128.]);
        assert!((wet.fraction-0.25).abs()<1e-8 && (wet.gradient-0.25).abs()<1e-8,"{wet:?}");
        for (v,want) in wet.center.into_iter().zip([-32.,127.5,64.]) {
            assert!((v-want).abs()<1e-7,"{wet:?}");
        }
        // Stream out a small corner of an otherwise uniform lake.
        lake.receive(&packet(&[1,255,0,0,1,0]));
        let wet=received(&lake,1,[-64.,64.,64.],&rot,[128.;3]);
        assert!((wet.fraction-(1.-1./4096.)).abs()<1e-8,"{wet:?}");
        // Force the same clipping budget as a tilted body to exercise
        // the fallback even with the faster aligned box integrator.
        let sample=|lake:&Liquid,center,size|
            crate::rust_host::geometry::terrain_voxels::water::received_with_budget(
                lake,1,center,&rot,size,512,None);
        // More than 512 separate slabs: the bounded sampler should
        // still see the correct waterline and not count any slab twice.
        let mut raw=vec![6,255,0,0,0];
        for _ in 0..1024 {raw.extend([193,128,255]);}
        raw.push(0);
        lake.receive(&packet(&raw));
        raw[1]=0;
        lake.receive(&packet(&raw));
        let wet=sample(&lake,[0.,16.,128.],[512.,32.,256.]);
        assert!((wet.fraction-128./255.).abs()<1e-7,"{wet:?}");
        // Tall shapes used to sample the same offset in every fourth
        // cell, promoting half-full cells to completely full ones.
        let wet=sample(&lake,[0.,64.,128.],[512.,128.,256.]);
        assert!((wet.fraction-128./255.).abs()<1e-7,"{wet:?}");
        assert!((wet.center[1]-(62.+2.*128./255.)).abs()<1e-7,"{wet:?}");
        // The bottom face is wet and the top face is dry. Separate liquid
        // layers also resist spin more than one slab at their mean height.
        let spinning = crate::rust_host::geometry::terrain_voxels::water::received_with_budget(
            &lake, 1, [0.,64.,128.], &rot, [512.,128.,256.], 512, Some([1.,2.,3.]));
        assert!((wet.gradient - 1./128.).abs() < 1e-10, "{wet:?}");
        assert!((spinning.gradient - wet.gradient).abs() < 1e-10);
        let x = 512_f64.powi(2) / 12.;
        let y = (16. * (32.*32. - 1.) + (4_f64 * 128. / 255.).powi(2)) / 12.;
        let z = 256_f64.powi(2) / 12.;
        for (value, expected) in spinning.spin_load.unwrap().into_iter().zip([y+z, 2.*(x+z), 3.*(x+y)]) {
            assert!((value-expected).abs() < 1e-6, "{value} != {expected}");
        }
        // Separate shallow bands between the old vertical sample points.
        for x in [-1i8,0] {
            let mut raw=vec![6,x as u8,0,0,0];
            for i in 0..1024 {
                if (i/16)%4==1 {raw.extend([193,64,255]);}
                else {raw.extend([128,255]);}
            }
            raw.push(0);
            lake.receive(&packet(&raw));
        }
        assert!(!lake.visit([-64,0,0],[63,31,63],512,|_,_,_|{}));
        let wet=sample(&lake,[0.,64.,128.],[512.,128.,256.]);
        assert!((wet.fraction-64./(255.*4.)).abs()<1e-7,"{wet:?}");
        assert!((wet.center[1]-(60.+2.*64./255.)).abs()<1e-7,"{wet:?}");
    }

    #[test]
    fn brookhaven_shoreline_chunk_lands_at_its_world_voxels() {
        // Brookhaven (non-streaming): chunk (-126, -16, -93) of 16^3 with three
        // pairs of partly filled water voxels, then an empty chunk next to it.
        let mut grid = Grid::default();
        apply_cluster_packet(
            &mut grid,
            &hex("8d0149e10900300000003700000028b52ffd20373d0100f80482f0a30080fff9c10a0180fdc1380180fdc1210180ff03000401000001000200405f15ce08"),
        )
        .unwrap();
        // Voxel (-126*16 + 10, -16*16 + 5, -93*16 + 15) = (-2006, -251, -1473):
        // 32^3 chunk (-63, -8, -47), local (10, 5, 31).
        assert_eq!(grid.chunks.keys().copied().collect::<Vec<_>>(), vec![[-63, -8, -47]]);
        let chunk = &grid.chunks[&[-63, -8, -47]];
        for (y, solid) in [(5, 10), (6, 56), (7, 33)] {
            for x in [10, 11] {
                assert_eq!(chunk.voxels[Chunk::index(x, y, 31)], Voxel { material: 1, solid, water: 0 });
            }
        }
        assert_eq!(grid.materials(), BTreeMap::from([(1, 6)]));
    }

    #[test]
    fn streaming_full_resolution_and_lod_packets() {
        let mut grid = Grid::default();
        // Fisch (streaming, item kind 3): chunk (7, 1, 2), 15 layers of water
        // and a top layer at occupancy 159.
        apply_cluster_packet(
            &mut grid,
            &hex("8d0181ce0b00031a0000002700000028b52ffd20278d000058040701020081ffc19fff00010031ce08"),
        )
        .unwrap();
        // Item kind 2: four LOD-3 chunks of 2^3 cells; skipped.
        apply_cluster_packet(
            &mut grid,
            &hex("8d0181ce0b00021e0000002c00000028b52ffd202cad000078c134016d008103c1ec0300c10100000100be4b1d"),
        )
        .unwrap();
        assert_eq!(grid.chunks.len(), 1);
        // Voxels x 112..128, y 16..32, z 32..48: chunk (3, 0, 1), local 16.., 16.., 0..
        let chunk = &grid.chunks[&[3, 0, 1]];
        assert_eq!(chunk.voxels[Chunk::index(16, 16, 0)], WATER);
        assert_eq!(chunk.voxels[Chunk::index(31, 30, 15)], WATER);
        assert_eq!(chunk.voxels[Chunk::index(20, 31, 7)], Voxel { material: 1, solid: 159, water: 0 });
        assert_eq!(chunk.voxels[Chunk::index(15, 16, 0)], AIR);
        assert_eq!(chunk.voxels[Chunk::index(16, 16, 16)], AIR);
        assert_eq!(grid.solid_voxels(), 4096);
    }

    #[test]
    fn empty_chunks_clear_and_empty_packets_do_nothing() {
        let mut grid = Grid::default();
        // Brookhaven: chunks (-2, 0, 36) and (-1, 0, 36) are empty.
        let empty = hex("8d0149e10900150000000c00000028b52ffd200c61000004fe00240100040100000100");
        apply_cluster_packet(&mut grid, &empty).unwrap();
        assert!(grid.chunks.is_empty());
        let mut chunk = Chunk::default();
        chunk.voxels.fill(WATER);
        grid.chunks.insert([-1, 0, 18], chunk);
        apply_cluster_packet(&mut grid, &empty).unwrap();
        // Voxels x -32..0, y 0..16, z 576..592 cleared; the rest kept.
        let kept = 32 * 32 * 32 - 32 * 16 * 16;
        assert_eq!(grid.solid_voxels(), kept);
        assert_eq!(grid.chunks[&[-1, 0, 18]].voxels[Chunk::index(31, 15, 0)], AIR);
        assert_eq!(grid.chunks[&[-1, 0, 18]].voxels[Chunk::index(0, 16, 0)], WATER);
        assert_eq!(grid.chunks[&[-1, 0, 18]].voxels[Chunk::index(0, 0, 15)], AIR);
        assert_eq!(grid.chunks[&[-1, 0, 18]].voxels[Chunk::index(0, 0, 16)], WATER);
        // A packet with no chunks at all.
        apply_cluster_packet(&mut grid, &hex("8d0149e10900090000000000000028b52ffd2000010000")).unwrap();
        assert_eq!(grid.solid_voxels(), kept);
    }

    #[test]
    fn wide_coordinates_materials_shorelines_and_change_boxes() {
        // An i16-coordinate 2^3 chunk at (-300, 2, 1000): grass, a sand
        // shoreline voxel (occupancy 100, water 90), rock at 128, then air;
        // one change box. Then an i8 delta (+1, 0, 0) chunk of slate.
        let mut raw = vec![0x11];
        for v in [-300i16, 2, 1000] {
            raw.extend(v.to_le_bytes());
        }
        raw.extend([0, 0x82, 1, 0xc6, 100, 0, 90, 0x48, 128, 0x80, 3, 0x01, 0x10, 0x10, 0x10]);
        raw.extend([0x01, 1, 0, 0, 0, 0x83, 7, 0]);
        let mut grid = Grid::default();
        apply_cluster_packet(&mut grid, &packet(&raw)).unwrap();
        let at = |x: i32, y: i32, z: i32| {
            let chunk = &grid.chunks[&[x.div_euclid(32), y.div_euclid(32), z.div_euclid(32)]];
            chunk.voxels[Chunk::index(x.rem_euclid(32) as usize, y.rem_euclid(32) as usize, z.rem_euclid(32) as usize)]
        };
        let (x, y, z) = (-600, 4, 2000);
        assert_eq!(at(x, y, z), Voxel { material: 2, solid: 255, water: 0 });
        assert_eq!(at(x + 1, y, z), Voxel { material: 2, solid: 255, water: 0 });
        assert_eq!(at(x, y, z + 1), Voxel { material: 6, solid: 100, water: 90 });
        assert_eq!(at(x + 1, y, z + 1), Voxel { material: 8, solid: 128, water: 0 });
        assert_eq!(at(x, y + 1, z), AIR);
        assert_eq!(at(x + 1, y + 1, z + 1), AIR);
        assert_eq!(at(x + 2, y + 1, z + 1), Voxel { material: 3, solid: 255, water: 0 });
        assert_eq!(grid.materials(), BTreeMap::from([(2, 2), (3, 8), (6, 1), (8, 1)]));
        // Round trip through SmoothGrid keeps the shoreline voxel.
        let back = decode_smooth_grid(&encode_smooth_grid(&grid)).unwrap();
        assert_eq!(back.materials(), grid.materials());
    }

    #[test]
    fn rejects_bad_packets_and_skips_them_in_a_batch() {
        let mut grid = Grid::default();
        assert!(apply_cluster_packet(&mut grid, &[0x83, 1, 2]).is_err());
        // A run past the end of a 2^3 chunk.
        assert!(apply_cluster_packet(&mut grid, &packet(&[0x01, 0, 0, 0, 0, 0x82, 9, 0])).is_err());
        let good = hex("8d0181ce0b00031a0000002700000028b52ffd20278d000058040701020081ffc19fff00010031ce08");
        let grid = decode_clusters(&[vec![141, 0], good]).unwrap();
        assert_eq!(grid.solid_voxels(), 4096);
        assert!(decode_clusters(&[vec![141, 0]]).is_err());
    }
}
