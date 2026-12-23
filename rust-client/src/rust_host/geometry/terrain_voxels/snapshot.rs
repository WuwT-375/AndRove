use super::*;

// A decoded fractional pitch can put an aligned edit boundary a few
// floating-point steps either side of an integer. Keep genuinely partial
// cells out of the cut, including when refinement hits the grid budget.
fn aligned_index(index: f64) -> f64 {
    let nearest = index.round();
    if (index - nearest).abs() <= 4. * f64::EPSILON * index.abs() {
        nearest
    } else {
        index
    }
}

// Find a denominator for a fractional source-cell coordinate without
// scanning up to a million candidate grid sizes. Continued fraction
// convergents grow at least as fast as the Fibonacci sequence.
fn edge_divisions(index: f64, limit: usize) -> Option<usize> {
    let mut fraction = index.fract();
    let (mut previous, mut current) = (0, 1);
    loop {
        if aligned_index(index * current as f64).fract() == 0. { return Some(current); }
        let reciprocal = fraction.recip();
        let term = reciprocal.floor() as usize;
        if term == 0 || term > (limit - previous) / current { return None; }
        (previous, current) = (current, previous + term * current);
        fraction = reciprocal.fract();
    }
}

// Snapshot grids are limited to one million cells. A 20-bit start
// leaves room for a run of 1..=4096 cells in the same word as one
// scattered index. Preserve scan order; no sorting or extra bitmap.
#[derive(Default)]
struct CutRuns(Vec<u32>);

impl CutRuns {
    const SHIFT: u32 = 20;
    const MASK: u32 = (1 << Self::SHIFT) - 1;
    const MAX_LEN: usize = 1 << (32 - Self::SHIFT);

    fn append(&mut self, mut start: usize, mut len: usize) {
        debug_assert!(start + len <= 1_000_000);
        if let Some(last) = self.0.last_mut() {
            let used = (*last >> Self::SHIFT) as usize + 1;
            if (*last & Self::MASK) as usize + used == start {
                let extra = len.min(Self::MAX_LEN - used);
                *last += (extra as u32) << Self::SHIFT;
                start += extra;
                len -= extra;
            }
        }
        while len != 0 {
            let take = len.min(Self::MAX_LEN);
            self.0.push(start as u32 | ((take as u32 - 1) << Self::SHIFT));
            start += take;
            len -= take;
        }
    }

    fn ranges(&self) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
        self.0.iter().map(|&word| {
            let start = (word & Self::MASK) as usize;
            start..start + (word >> Self::SHIFT) as usize + 1
        })
    }
}

#[test]
fn terrain_cut_runs_round_trip_full_grid_and_scattered_indices() {
    let mut runs = CutRuns::default();
    for row in 0..1000 { runs.append(row * 1000, 1000); }
    assert_eq!(runs.0.len(), 245);
    assert!(runs.ranges().flatten().eq(0..1_000_000));
    let mut sparse = CutRuns::default();
    for i in [999999, 2, 4, 5, 6, 3, 0] { sparse.append(i, 1); }
    assert_eq!(sparse.0.len(), 5);
    assert!(sparse.ranges().flatten().eq([999999, 2, 4, 5, 6, 3, 0]));
}

// FillBlock and FillRegion visit X/Y/Z in order. A complete box needs
// only its bounds; the first row and slab establish the two inner strides.
#[derive(Default)]
enum PendingCuts {
    #[default]
    Empty,
    Ordered { min: [i32; 3], max: [i32; 3], last: [i32; 3] },
    Scattered(Vec<[i32; 3]>),
}

impl PendingCuts {
    fn push(&mut self, p: [i32; 3]) {
        match self {
            Self::Empty => *self = Self::Ordered { min: p, max: p, last: p },
            Self::Scattered(cells) => cells.push(p),
            Self::Ordered { min, max, last } => {
                let [x, y, z] = *last;
                let next = if p[0] == x && p[1] == y {
                    z.checked_add(1) == Some(p[2]) && (z < max[2] || (x == min[0] && y == min[1]))
                } else if p[0] == x {
                    z == max[2] && p[2] == min[2] && y.checked_add(1) == Some(p[1])
                        && (y < max[1] || x == min[0])
                } else {
                    last[1..] == max[1..] && p[1..] == min[1..] && x.checked_add(1) == Some(p[0])
                };
                if next {
                    for i in 0..3 { max[i] = max[i].max(p[i]); }
                    *last = p;
                } else {
                    let mut cells = Self::prefix(*min, *max, *last);
                    cells.push(p);
                    *self = Self::Scattered(cells);
                }
            }
        }
    }

    fn prefix(min: [i32; 3], max: [i32; 3], last: [i32; 3]) -> Vec<[i32; 3]> {
        let mut cells = Vec::new();
        for x in min[0]..=max[0] {
            for y in min[1]..=max[1] {
                for z in min[2]..=max[2] {
                    cells.push([x,y,z]);
                    if [x,y,z] == last { return cells; }
                }
            }
        }
        cells
    }
}

#[test]
fn terrain_pending_box_preserves_partial_rows_and_gaps() {
    let mut full = PendingCuts::default();
    for x in -32..32 {
        for y in -32..32 {
            for z in -32..32 { full.push([x,y,z]); }
        }
    }
    assert!(matches!(full, PendingCuts::Ordered { min, max, last }
        if min == [-32;3] && max == [31;3] && last == max));
    let mut edits = PendingCuts::default();
    let points = [[0,0,0],[0,0,1],[0,1,0],[0,1,1],[1,0,0],[1,1,0]];
    for p in points { edits.push(p); }
    assert!(matches!(edits, PendingCuts::Scattered(cells) if cells == points));
}

// Each cell contributes a lower and an upper face. Translating every
// cell by one along the same axis preserves lexicographic order. Merge
// the streams and cancel shared faces without looking up six neighbors.
fn exposed_edges(cells: &[[i32; 3]], axis: usize) -> impl Iterator<Item = i32> + '_ {
    let mut lower = cells.iter().copied().peekable();
    let mut upper = cells.iter().copied().map(move |mut p| {
        p[axis] = p[axis].saturating_add(1);
        p
    }).peekable();
    std::iter::from_fn(move || loop {
        match (lower.peek(), upper.peek()) {
            (None, None) => return None,
            (Some(a), Some(b)) if a == b => {
                lower.next();
                upper.next();
            }
            (Some(a), Some(b)) if a > b => return upper.next().map(|p| p[axis]),
            (None, Some(_)) => return upper.next().map(|p| p[axis]),
            _ => return lower.next().map(|p| p[axis]),
        }
    })
}

#[test]
fn terrain_exposed_edges_match_neighbor_search_for_every_small_brush() {
    for mask in 0u32..4096 {
        let cells: Vec<_> = (0..12).filter(|&i| mask & (1 << i) != 0)
            .map(|i| [i / 4 - 1, i / 2 % 2 - 1, i % 2]).collect();
        for axis in 0..3 {
            let mut expected = Vec::new();
            for &p in &cells {
                for step in [-1, 1] {
                    let mut q = p;
                    q[axis] += step;
                    if !cells.contains(&q) { expected.push(q[axis].max(p[axis])); }
                }
            }
            let mut actual: Vec<_> = exposed_edges(&cells, axis).collect();
            expected.sort_unstable();
            actual.sort_unstable();
            assert_eq!(actual, expected, "brush {mask}, axis {axis}");
        }
    }
}

// A sparse edit supersedes the decoded geometry inside its four-stud
// footprint. Keep the received property immutable and copy it only on
// the first actual cut. All spatial consumers read the same override.
pub(super) struct Cuts {
    source_shape: [usize; 3],
    source_start: [usize; 3],
    origin: [f64; 3],
    pitch: [f64; 3],
    shape: [usize; 3],
    split: [usize; 3],
    indices: CutRuns,
    pending: Option<PendingCuts>,
    pub(super) undo: Option<Vec<([i32; 3], Option<Voxel>)>>,
}

impl Cuts {
    pub(super) fn new(ctx: &WorldRef, id: &str) -> Option<Self> {
        let w = ctx.borrow();
        let g = Snapshot::read(&w, id)?.grid;
        // Refine only axes where a four-stud boundary splits source
        // cells. Keep the decoded grid within its original work limit.
        let mut split = [1; 3];
        let mut needs_edges = false;
        for i in 0..3 {
            let pitch = g.cell_size[i];
            let aligned = |v: f64| v.is_finite() && aligned_index(v).fract() == 0.;
            if let Some(n) = (1..=256).find(|&n| {
                let unit = pitch / n as f64;
                aligned(CELL_SIZE / unit) && aligned(g.origin[i] / unit)
            }) {
                split[i] = n;
            } else {
                needs_edges = true;
            }
        }
        // Sparse receipts can be mostly empty padding. Only scan for
        // tighter bounds if refining the entire receipt would overflow.
        let mut start = [0; 3];
        let mut shape = g.shape;
        let mut origin = g.origin;
        let factor = split.iter().product::<usize>();
        // Even below the memory limit an aligned edit may need no
        // subdivision at all. Keep the direct path for native grids.
        let pending = (needs_edges || factor > 1).then(PendingCuts::default);
        let potentially_oversized = needs_edges || g.occupancy.len() > 1_000_000 / factor;
        if potentially_oversized {
            let [_, ny, nz] = g.shape;
            let mut first = g.shape;
            let mut end = [0; 3];
            for (i, occupied) in g.occupancy.iter().enumerate() {
                if occupied.as_bool() != Some(true) { continue; }
                let pos = [i / nz / ny, i / nz % ny, i % nz];
                for axis in 0..3 {
                    first[axis] = first[axis].min(pos[axis]);
                    end[axis] = end[axis].max(pos[axis] + 1);
                }
            }
            if end[0] == 0 { return None; }
            let extent: [usize; 3] = std::array::from_fn(|i| end[i] - first[i]);
            let shifted = std::array::from_fn(|i| g.origin[i] + first[i] as f64 * g.cell_size[i]);
            if shifted.iter().all(|v| v.abs() <= f32::MAX as f64) {
                start = first;
                shape = extent;
                origin = shifted;
            }
        }
        Some(Self {
            source_shape: g.shape,
            source_start: start,
            origin,
            pitch: std::array::from_fn(|i| g.cell_size[i] / split[i] as f64),
            shape: std::array::from_fn(|i| shape[i] * split[i]),
            split,
            indices: CutRuns::default(),
            pending,
            undo: potentially_oversized.then(Vec::new),
        })
    }

    fn intersects(&self, min: [i32; 3], end: [i32; 3]) -> bool {
        (0..3).all(|i| f64::from(end[i]) * CELL_SIZE > self.origin[i]
            && f64::from(min[i]) * CELL_SIZE < self.origin[i] + self.pitch[i] * self.shape[i] as f64)
    }

    pub(super) fn record(&mut self, pos: [i32; 3]) {
        if self.undo.is_some() && !self.intersects(pos, pos.map(|x| x.saturating_add(1))) { return; }
        if let Some(cells) = &mut self.pending {
            cells.push(pos);
            return;
        }
        self.record_box(pos, pos.map(|x| x.saturating_add(1)));
    }

    fn fit_budget<I: IntoIterator<Item = i32>>(&mut self, edges: [I; 3]) -> bool {
        // Use the retained extent for budgeting and boundary tests.
        // source_shape is the original stride for reading the receipt.
        let extent: [usize; 3] = std::array::from_fn(|i| self.shape[i] / self.split[i]);
        let mut count = extent.iter().product::<usize>();
        let mut exact = true;
        for (axis, boundaries) in edges.into_iter().enumerate() {
            let pitch = self.pitch[axis] * self.split[axis] as f64;
            let budget = 1_000_000 / count;
            let mut previous = None;
            let split = boundaries.into_iter().try_fold(1usize, |n, edge| {
                if previous == Some(edge) { return Some(n); }
                previous = Some(edge);
                let index = (f64::from(edge) * CELL_SIZE - self.origin[axis]) / pitch;
                if index <= 0. || index >= extent[axis] as f64 { return Some(n); }
                // Keep all earlier boundaries aligned by refining only
                // in multiples of the subdivisions already required.
                edge_divisions(index * n as f64, budget / n).map(|factor| factor * n)
            }).unwrap_or_else(|| {
                exact = false;
                if count <= 1_000_000 / self.split[axis] { self.split[axis] } else { 1 }
            });
            self.pitch[axis] = pitch / split as f64;
            self.shape[axis] = extent[axis] * split;
            self.split[axis] = split;
            count *= split;
        }
        exact
    }

    fn ranges(&self, min: [i32; 3], max: [i32; 3]) -> [std::ops::Range<usize>; 3] {
        std::array::from_fn(|i| {
            let index = |v: i32| aligned_index((f64::from(v) * CELL_SIZE - self.origin[i]) / self.pitch[i]);
            (index(min[i]).ceil() as usize)..(index(max[i]).floor() as usize).min(self.shape[i])
        })
    }

    fn record_box(&mut self, min: [i32; 3], max: [i32; 3]) {
        self.record_ranges(self.ranges(min, max));
    }

    fn record_ranges(&mut self, [xs, ys, zs]: [std::ops::Range<usize>; 3]) {
        if xs.is_empty() || ys.is_empty() || zs.is_empty() {
            return;
        }
        for x in xs {
            for y in ys.clone() {
                let start = (x * self.shape[1] + y) * self.shape[2] + zs.start;
                self.indices.append(start, zs.len());
            }
        }
    }

    fn check_fit(&mut self, edges: [impl IntoIterator<Item = i32>; 3]) -> mlua::Result<bool> {
        let exact = self.fit_budget(edges);
        if !exact && self.undo.is_some() {
            return Err(err("Terrain subdivision exceeds the 1000000 cell grid limit"));
        }
        Ok(exact)
    }

    pub(super) fn apply(mut self, ctx: &WorldRef, id: &str, edited: &mut Option<[[i32; 3]; 2]>) -> mlua::Result<()> {
        if let Some(pending) = self.pending.take() {
            let mut cells = match pending {
                PendingCuts::Empty => return Ok(()),
                PendingCuts::Ordered { min, max, last } if last == max => {
                    let end = max.map(|x| x.saturating_add(1));
                    if let Err(error) = self.check_fit(std::array::from_fn(|i| [min[i], end[i]])) {
                        let w = ctx.borrow();
                        if Snapshot::read(&w, id).is_some_and(|s| s.any_material(min, end, |_| true)) {
                            return Err(error);
                        }
                        return Ok(());
                    }
                    self.record_box(min, end);
                    self.update(ctx, id, MATERIAL_AIR, edited);
                    return Ok(());
                }
                PendingCuts::Ordered { min, max, last } => PendingCuts::prefix(min, max, last),
                PendingCuts::Scattered(cells) => cells,
            };
            cells.sort_unstable();
            cells.dedup();
            // A local override inside an empty snapshot cell needs no
            // cut. Do not let its edges force unrelated subdivisions.
            if self.undo.is_some() {
                let w = ctx.borrow();
                let Some(source) = Snapshot::read(&w, id) else { return Ok(()); };
                cells.retain(|&p| source.any_material(p, p.map(|v| v.saturating_add(1)), |_| true));
                if cells.is_empty() { return Ok(()); }
            }
            let mut min = cells[0];
            let mut max = cells[0];
            for cell in &cells {
                for i in 0..3 {
                    min[i] = min[i].min(cell[i]);
                    max[i] = max[i].max(cell[i]);
                }
            }
            // Never fill gaps between disjoint cuts or erase the corners
            // of a curved brush just because they share a bounding box.
            let volume = (0..3).fold(1u64, |v,i| v.saturating_mul(
                (i64::from(max[i]) - i64::from(min[i]) + 1) as u64));
            if volume == cells.len() as u64 {
                let end = max.map(|x| x.saturating_add(1));
                self.check_fit(std::array::from_fn(|i| [min[i], end[i]]))?;
                self.record_box(min, end);
            } else {
                // Only exposed faces require subdivision. Adjacent edits
                // can share a coarse cell, even on an irregular brush.
                let edges = std::array::from_fn(|axis| exposed_edges(&cells, axis));
                let exact = self.check_fit(edges)?;
                for cell in cells {
                    let end = cell.map(|x| x.saturating_add(1));
                    if exact {
                        // Assign each refined cell to the edit containing
                        // its lower corner, once even across internal faces.
                        let mut ranges = self.ranges(cell, end);
                        for i in 0..3 {
                            let edge = (f64::from(end[i]) * CELL_SIZE - self.origin[i]) / self.pitch[i];
                            ranges[i].end = (aligned_index(edge).ceil() as usize).min(self.shape[i]);
                        }
                        self.record_ranges(ranges);
                    } else {
                        self.record_box(cell, end);
                    }
                }
            }
        }
        self.update(ctx, id, MATERIAL_AIR, edited);
        Ok(())
    }

    fn source_index(&self, i: usize) -> usize {
        let [_, ny, nz] = self.shape;
        let [sx, sy, sz] = self.split;
        let [x,y,z] = self.source_start;
        let row = (x + i / nz / ny / sx) * self.source_shape[1] + y + (i / nz % ny) / sy;
        row * self.source_shape[2] + z + (i % nz) / sz
    }

    // Replace native layers, not their four-stud average. Freezing a
    // water layer must preserve rock below it in the same read voxel.
    pub(super) fn replace(
        mut self,
        ctx: &WorldRef,
        id: &str,
        min: [i32; 3],
        max: [i32; 3],
        matches: impl Fn(i32) -> bool,
        to: i32,
    ) -> mlua::Result<()> {
        if !self.intersects(min, max) { return Ok(()); }
        let mut patches = EditPatches::default();
        {
            let w = ctx.borrow();
            let Some(source) = Snapshot::read(&w, id) else {
                return Ok(());
            };
            if self.pending.take().is_some() {
                if let Err(error) = self.check_fit(std::array::from_fn(|i| [min[i], max[i]])) {
                    if source.any_material(min, max, &matches) { return Err(error); }
                    return Ok(());
                }
            }
            let [xs, ys, zs] = self.ranges(min, max);
            if xs.is_empty() || ys.is_empty() || zs.is_empty() {
                return Ok(());
            }
            for x in xs {
                for y in ys.clone() {
                    for z in zs.clone() {
                        let i = (x * self.shape[1] + y) * self.shape[2] + z;
                        let material = source.material(self.source_index(i));
                        if material != MATERIAL_AIR && material != to && matches(material) {
                            self.indices.append(i, 1);
                            // Native grid dimensions are capped at one million.
                            patches.add([x as i32, y as i32, z as i32]);
                        }
                    }
                }
            }
        }
        if self.indices.0.is_empty() { return Ok(()); }
        // The requested region may include unrelated supports. Convert
        // the matched native extent to inclusive four-stud edit cells.
        let edge = |i: usize, n: i32| (self.origin[i] + f64::from(n) * self.pitch[i]) / CELL_SIZE;
        for [lo, hi] in &mut patches.boxes[..patches.len] {
            for i in 0..3 {
                lo[i] = min[i].max(edge(i, lo[i]).floor() as i32);
                hi[i] = (max[i] - 1).min((edge(i, hi[i] + 1).ceil() - 1.) as i32);
            }
        }
        let mut edited = Some(patches.boxes[0]);
        self.update(ctx, id, to, &mut edited);
        patches.publish(ctx, id);
        Ok(())
    }

    fn update(self, ctx: &WorldRef, id: &str, target: i32, edited: &mut Option<[[i32; 3]; 2]>) {
        if self.indices.0.is_empty() {
            return;
        }
        // An edit in an existing hole needs no geometry copy or refinement.
        {
            let w = ctx.borrow();
            let Some(source) = Snapshot::read(&w, id) else {
                return;
            };
            if !self
                .indices
                .ranges().flatten()
                .any(|index| source.material(self.source_index(index)) != MATERIAL_AIR)
            {
                return;
            }
        }
        let mut w = ctx.borrow_mut();
        // Consume the shared notification only on a real snapshot write.
        // Otherwise the sparse overlay still needs to publish its own edit.
        let node = match edited.take() {
            Some(bounds) => w.nodes.terrain_region_mut(id, bounds),
            None => w.nodes.data_mut(id),
        };
        let Some(node) = node else { return; };
        let key = "CollisionGeometry";
        if self.split != [1; 3] || self.shape != self.source_shape {
            // Build the new grid straight from the current receipt or
            // override, without cloning both source arrays first.
            let Some(source) = node.local_overrides.get(key).or_else(|| node.properties.get(key)) else {
                return;
            };
            let Some(fields) = source.as_object() else { return; };
            let mut data = Json::Object(fields.iter()
                .filter(|(k, _)| !matches!(k.as_str(), "occupancy" | "materials"))
                .map(|(k, v)| (k.clone(), v.clone())).collect());
            let [nx, ny, nz] = self.shape;
            let sz = self.split[2];
            for key in ["occupancy", "materials"] {
                let Some(values) = source.get(key).and_then(Json::as_array) else {
                    continue;
                };
                let mut refined = Vec::with_capacity(nx * ny * nz);
                for x in 0..nx {
                    for y in 0..ny {
                        let row = self.source_index((x * ny + y) * nz);
                        for z in 0..nz {
                            refined.push(values[row + z / sz].clone());
                        }
                    }
                }
                data[key] = Json::Array(refined);
            }
            data["dimensions"] = json!(self.shape);
            data["origin"] = json!(self.origin);
            data["cell_size"] = json!(self.pitch);
            node.local_overrides.insert(key.into(), data);
        } else if node.local_overrides.get(key).is_none() {
            let Some(value) = node.properties.get(key) else { return; };
            node.local_overrides.insert(key.into(), value.clone());
        }
        let Some(data) = node.local_overrides.collision_geometry_mut() else { return; };
        if target == MATERIAL_AIR {
            let Some(occupied) = data["occupancy"].as_array_mut() else {
                return;
            };
            for range in self.indices.ranges() {
                occupied[range].fill(Json::Bool(false));
            }
        } else {
            if !data["materials"].is_array() {
                let common = data
                    .get("material")
                    .and_then(|v| material_value(v).ok())
                    .unwrap_or(256);
                data["materials"] =
                    Json::Array(vec![Json::from(common); self.shape.iter().product()]);
            }
            let Some(materials) = data["materials"].as_array_mut() else {
                return;
            };
            for range in self.indices.ranges() {
                materials[range].fill(Json::from(target));
            }
        }
        let revision = node
            .revisions
            .get(key)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        node.revisions.insert(key.into(), revision);
    }
}

pub(super) struct Snapshot<'a> {
    pub(super) grid: SnapshotGrid<'a>,
    common: i64,
}

impl<'a> Snapshot<'a> {
    pub(super) fn read(w: &'a world::World, id: &str) -> Option<Self> {
        let node = w.nodes.get(id)?;
        let data = node
            .local_overrides
            .get("CollisionGeometry")
            .or_else(|| node.properties.get("CollisionGeometry"))?;
        if data["kind"] != "voxel_grid" {
            return None;
        }
        let common = data
            .get("material")
            .and_then(|m| material_value(m).ok())
            .unwrap_or(256);
        let grid = snapshot_grid(data).ok()?;
        Some(Self { grid, common })
    }

    pub(super) fn water(w: &'a world::World, id: &str) -> Option<Self> {
        Self::read(w, id)
            .filter(|s| s.grid.materials.is_some() || s.common == i64::from(MATERIAL_WATER))
    }

    fn material(&self, i: usize) -> i32 {
        if self.grid.occupancy[i].as_bool() != Some(true) {
            return MATERIAL_AIR;
        }
        let code = self
            .grid
            .materials
            .and_then(|m| material_value(&m[i]).ok())
            .unwrap_or(self.common);
        i32::try_from(code).unwrap_or(256)
    }

    // Check native layers directly: resampling a four-stud cell could
    // hide a thin layer, and solid-only probes would overlook water.
    fn any_material(&self, min: [i32; 3], end: [i32; 3], matches: impl Fn(i32) -> bool) -> bool {
        let g = &self.grid;
        let [xs, ys, zs]: [_; 3] = std::array::from_fn(|i| {
            let index = |v: i32| aligned_index((f64::from(v) * CELL_SIZE - g.origin[i]) / g.cell_size[i]);
            index(min[i]).floor() as usize..(index(end[i]).ceil() as usize).min(g.shape[i])
        });
        if xs.is_empty() || ys.is_empty() || zs.is_empty() { return false; }
        for x in xs {
            for y in ys.clone() {
                let row = (x * g.shape[1] + y) * g.shape[2];
                for z in zs.clone() {
                    let material = self.material(row + z);
                    if material != MATERIAL_AIR && matches(material) { return true; }
                }
            }
        }
        false
    }

    pub(super) fn outside_class(
        &self,
        point: [f64; 3],
        normal: [f64; 3],
        ignore_water: bool,
    ) -> u8 {
        let g = &self.grid;
        let mut index = 0;
        for i in 0..3 {
            let cell = outside_index((point[i] - g.origin[i]) / g.cell_size[i], normal[i]);
            if cell < 0. || cell >= g.shape[i] as f64 {
                return 0;
            }
            index = index * g.shape[i] + cell as usize;
        }
        match self.material(index) {
            MATERIAL_AIR => 0,
            MATERIAL_WATER => u8::from(!ignore_water),
            _ => 2,
        }
    }

    pub(super) fn wet(&self, i: usize) -> bool {
        self.material(i) == MATERIAL_WATER
    }

    pub(super) fn any_solid(&self, low: [f64; 3], high: [f64; 3]) -> bool {
        self.any_solid_where(low, high, |_, _| true)
    }

    pub(super) fn any_solid_where(&self, low: [f64; 3], high: [f64; 3],
        mut hit: impl FnMut([f64; 3], [f64; 3]) -> bool) -> bool {
        let [xs, ys, zs] = self.range(low, high);
        if xs.is_empty() || ys.is_empty() || zs.is_empty() {
            return false;
        }
        let [_, height, depth] = self.grid.shape;
        for x in xs {
            for y in ys.clone() {
                let row = (x * height + y) * depth;
                for z in zs.clone() {
                    if matches!(self.material(row + z), MATERIAL_AIR | MATERIAL_WATER) { continue; }
                    let min = std::array::from_fn(|i| self.grid.origin[i] +
                        [x,y,z][i] as f64 * self.grid.cell_size[i]);
                    if hit(min, add3(min, self.grid.cell_size)) { return true; }
                }
            }
        }
        false
    }

    pub(super) fn range(&self, low: [f64; 3], high: [f64; 3]) -> [std::ops::Range<usize>; 3] {
        let g = &self.grid;
        std::array::from_fn(|i| {
            let index = |v: f64| (v - g.origin[i]) / g.cell_size[i];
            (index(low[i]).floor() as usize).min(g.shape[i])
                ..(index(high[i]).ceil() as usize).min(g.shape[i])
        })
    }

    pub(super) fn visit(
        &self,
        ranges: [std::ops::Range<usize>; 3],
        mut emit: impl FnMut([f64; 3], [f64; 3]),
    ) {
        let g = &self.grid;
        let [xs, ys, zs] = ranges;
        for x in xs {
            for y in ys.clone() {
                for z in zs.clone() {
                    if !self.wet((x * g.shape[1] + y) * g.shape[2] + z) {
                        continue;
                    }
                    let a =
                        std::array::from_fn(|i| g.origin[i] + [x, y, z][i] as f64 * g.cell_size[i]);
                    emit(a, std::array::from_fn(|i| a[i] + g.cell_size[i]));
                }
            }
        }
    }
}

// Integrate overlapping snapshot boxes into one four-stud terrain cell.
// A mixed solid uses the material that first reaches the largest volume.
// Water is independent of the selected solid material.
fn resample(s: &Snapshot, cell: [i32; 3]) -> Option<Voxel> {
    let low = cell.map(|c| f64::from(c) * CELL_SIZE);
    let high = low.map(|c| c + CELL_SIZE);
    let [xs, ys, zs] = s.range(low, high);
    if xs.is_empty() || ys.is_empty() || zs.is_empty() {
        return None;
    }
    let g = &s.grid;
    let mut water = 0.;
    let mut solid = 0.;
    let mut dominant = MATERIAL_AIR;
    let mut best = 0.;
    let mut first = MATERIAL_AIR;
    let mut first_amount = 0.;
    let mut others = HashMap::new();
    for x in xs {
        for y in ys.clone() {
            for z in zs.clone() {
                let material = s.material((x * g.shape[1] + y) * g.shape[2] + z);
                if material == MATERIAL_AIR {
                    continue;
                }
                let mut volume = 1.;
                for (i, n) in [x, y, z].into_iter().enumerate() {
                    let a = g.origin[i] + n as f64 * g.cell_size[i];
                    volume *= ((a + g.cell_size[i]).min(high[i]) - a.max(low[i])).max(0.);
                }
                if material == MATERIAL_WATER {
                    water += volume;
                    continue;
                }
                solid += volume;
                if first == MATERIAL_AIR {
                    first = material;
                }
                let amount = if material == first {
                    &mut first_amount
                } else {
                    others.entry(material).or_insert(0.)
                };
                *amount += volume;
                if *amount > best {
                    best = *amount;
                    dominant = material;
                }
            }
        }
    }
    let quantize = |v: f64| (v * 255. / CELL_SIZE.powi(3)).round() as u8;
    let occupancy = quantize(solid);
    let liquid = quantize(water).min(255 - occupancy);
    if occupancy > 0 {
        Some(Voxel {
            material: dominant,
            occupancy,
            liquid,
            custom_slot: 0,
        })
    } else if liquid > 0 {
        Some(Voxel::new(MATERIAL_WATER, liquid))
    } else {
        None
    }
}

pub(super) fn lookup(
    grid: Option<&TerrainGrid>,
    snapshot: Option<&Snapshot>,
    pos: [i32; 3],
) -> Option<Voxel> {
    grid.and_then(|g| g.cells.get(&pos))
        .copied()
        .or_else(|| resample(snapshot?, pos))
}

pub(super) const MAX_INTERSECTIONS: u64 = 8_000_000;

type Ranges = [std::ops::Range<i32>; 3];

fn checked_ranges(source: &Snapshot, min: [i32; 3], max: [i32; 3]) -> mlua::Result<Option<Ranges>> {
    let g = &source.grid;
    let ranges: [std::ops::Range<i32>; 3] = std::array::from_fn(|i| {
        let start = (g.origin[i] / CELL_SIZE).floor() as i32;
        let end = ((g.origin[i] + g.shape[i] as f64 * g.cell_size[i]) / CELL_SIZE).ceil() as i32;
        start.max(min[i])..end.min(max[i])
    });
    if ranges.iter().any(|r| r.is_empty()) {
        return Ok(None);
    }
    // Bound the intersections, not just output cells. A thin stack of
    // very wide source cells can overlap every cell in a wide flat read.
    // Each axis has at most (input + output - 1) overlapping pairs.
    let input = source.range(
        std::array::from_fn(|i| f64::from(ranges[i].start) * CELL_SIZE),
        std::array::from_fn(|i| f64::from(ranges[i].end) * CELL_SIZE),
    );
    if input.iter().any(|r| r.is_empty()) {
        return Ok(None);
    }
    let work = ranges.iter().zip(input).fold(1_u64, |v, (r, source)| {
        let output = (i64::from(r.end) - i64::from(r.start)) as u64;
        v.saturating_mul(output + source.len() as u64 - 1)
    });
    if work > MAX_INTERSECTIONS {
        return Err(err("Terrain snapshot expansion limit exceeded"));
    }
    Ok(Some(ranges))
}

pub(super) fn check_work(
    ctx: &WorldRef,
    id: &str,
    min: [i32; 3],
    max: [i32; 3],
) -> mlua::Result<()> {
    if let Some(source) = Snapshot::read(&ctx.borrow(), id) {
        checked_ranges(&source, min, max)?;
    }
    Ok(())
}

// Visit only the decoded grid's intersection with the requested region,
// never the volume of MaxExtents. Sparse overrides are emitted by the caller.
pub(super) fn visit_unedited(
    ctx: &WorldRef,
    id: &str,
    grid: Option<&TerrainGrid>,
    min: [i32; 3],
    max: [i32; 3],
    mut emit: impl FnMut([i32; 3], Voxel) -> mlua::Result<()>,
) -> mlua::Result<()> {
    let w = ctx.borrow();
    let Some(source) = Snapshot::read(&w, id) else {
        return water::visit_pools(ctx, id, grid, min, max, emit);
    };
    let Some([xs, ys, zs]) = checked_ranges(&source, min, max)? else {
        return Ok(());
    };
    for x in xs {
        for y in ys.clone() {
            for z in zs.clone() {
                let pos = [x, y, z];
                if grid.is_some_and(|g| g.cells.contains_key(&pos)) {
                    continue;
                }
                if let Some(v) = resample(&source, pos) {
                    emit(pos, v)?;
                }
            }
        }
    }
    Ok(())
}
