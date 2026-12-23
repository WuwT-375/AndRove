use super::*;

// A rectangular full-water write whose boundaries already exist in the
// partition can heal a hole without spending any sparse edit slots.
pub(super) fn refill(
    ctx: &WorldRef,
    id: &str,
    edits: impl ExactSizeIterator<Item = ([i32; 3], Voxel)>,
) -> Option<Json> {
    let len = edits.len();
    if len == 0 {
        return None;
    }
    let boxes = tanks(ctx, id)?;
    let mut lo = [i32::MAX; 3];
    let mut hi = [i32::MIN; 3];
    for (p, v) in edits {
        if v != Voxel::new(MATERIAL_WATER, 255) {
            return None;
        }
        for i in 0..3 {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i] + 1);
        }
    }
    // Commit batches contain disjoint cells.
    if (0..3).fold(1usize, |n, i| n.saturating_mul((hi[i] - lo[i]) as usize)) != len {
        return None;
    }
    let a = lo.map(|x| f64::from(x) * CELL_SIZE);
    let b = hi.map(|x| f64::from(x) * CELL_SIZE);
    for i in 0..3 {
        for plane in [a[i], b[i]] {
            if !boxes.iter().any(|t| t.0[i] == plane || t.1[i] == plane) {
                return None;
            }
        }
    }
    let mut joined = boxes.to_vec();
    joined.push((a, b));
    build(ctx, id, &joined, &Default::default()).ok().flatten()
}

// Subtract changed cells from a large lake without expanding the unedited
// interior. Only exterior edit planes matter, even for a solid block brush.
pub(super) fn subtract(
    ctx: &WorldRef,
    id: &str,
    edits: impl ExactSizeIterator<Item = ([i32; 3], Voxel)> + Clone,
) -> mlua::Result<Option<Json>> {
    if edits.len() == 0 {
        return Ok(None);
    }
    let Some(boxes) = tanks(ctx, id) else {
        return Ok(None);
    };
    let fits = with_grid(ctx, id, |grid| {
        let mut len = grid.map_or(0, TerrainGrid::len);
        if len + edits.len() <= MAX_TERRAIN_CELLS {
            return true;
        }
        for (pos, v) in edits.clone() {
            len -= usize::from(grid.is_some_and(|g| g.cells.contains_key(&pos)));
            len += usize::from(v.material != MATERIAL_AIR && v.occupancy != 0);
        }
        len <= MAX_TERRAIN_CELLS
    });
    if !fits {
        return Err(err("Terrain sparse voxel cell limit (65536) exceeded"));
    }
    let removed: std::collections::HashSet<_> = edits
        .map(|(p, _)| p)
        .filter(|&p| boxes.iter().any(|&b| overlap(b, p) > 0.))
        .collect();
    if removed.is_empty() {
        return Ok(None);
    }
    build(ctx, id, &boxes, &removed)
}

fn build(
    ctx: &WorldRef,
    id: &str,
    boxes: &[Tank],
    removed: &std::collections::HashSet<[i32; 3]>,
) -> mlua::Result<Option<Json>> {
    let mut axes: [Vec<f64>; 3] = Default::default();
    for &(a, b) in boxes.iter() {
        for i in 0..3 {
            axes[i].extend([a[i], b[i]]);
        }
    }
    for &p in removed {
        for i in 0..3 {
            for step in [-1, 1] {
                let mut q = p;
                q[i] += step;
                if !removed.contains(&q) {
                    axes[i].push(f64::from(p[i].max(q[i])) * CELL_SIZE);
                }
            }
        }
    }
    let limit = || err("Terrain water mesh edit exceeds partition limit");
    let mut count = 1usize;
    for axis in &mut axes {
        axis.sort_unstable_by(f64::total_cmp);
        axis.dedup();
        count = count.saturating_mul(axis.len() - 1);
    }
    if count > 512 {
        return Err(limit());
    }
    let dims = axes.each_ref().map(|a| a.len() - 1);
    let stride = [dims[1] * dims[2], dims[2], 1];
    let coords = |n: usize| [0, 1, 2].map(|i| n / stride[i] % dims[i]);
    let wet: Vec<_> = (0..count)
        .map(|n| {
            let p = coords(n);
            let mid = [0, 1, 2].map(|i| (axes[i][p[i]] + axes[i][p[i] + 1]) * 0.5);
            !removed.contains(&mid.map(|x| (x / CELL_SIZE).floor() as i32))
                && boxes
                    .iter()
                    .any(|(a, b)| (0..3).all(|i| mid[i] >= a[i] && mid[i] < b[i]))
        })
        .collect();

    // Drop planes with identical wet/dry occupancy on both sides. Keep
    // indices into the original lattice for the surviving cells.
    let keep = [0, 1, 2].map(|i| {
        let mut boundary = vec![false; dims[i] + 1];
        boundary[0] = true;
        boundary[dims[i]] = true;
        for n in stride[i]..count {
            if wet[n] != wet[n - stride[i]] {
                boundary[coords(n)[i]] = true;
            }
        }
        boundary
            .into_iter()
            .enumerate()
            .filter_map(|(j, k)| k.then_some(j))
            .collect::<Vec<_>>()
    });
    let axes = [0, 1, 2].map(|i| keep[i].iter().map(|&j| axes[i][j]).collect::<Vec<_>>());
    let dims = axes.each_ref().map(|a| a.len() - 1);
    let count = dims.iter().product::<usize>();
    let compact_stride = [dims[1] * dims[2], dims[2], 1];
    let coords = |n: usize| [0, 1, 2].map(|i| n / compact_stride[i] % dims[i]);
    let wet: Vec<_> = (0..count)
        .map(|n| {
            let p = coords(n);
            wet[(0..3).map(|i| keep[i][p[i]] * stride[i]).sum::<usize>()]
        })
        .collect();
    let stride = compact_stride;
    let mut vertices = Vec::new();
    let mut triangles = Vec::new();
    for n in 0..count {
        if !wet[n] {
            continue;
        }
        let p = coords(n);
        for i in 0..3 {
            for side in 0..2 {
                let adjacent = if side == 0 {
                    p[i] > 0 && wet[n - stride[i]]
                } else {
                    p[i] + 1 < dims[i] && wet[n + stride[i]]
                };
                if adjacent {
                    continue;
                }
                let base = vertices.len();
                for [u, v] in [[0, 0], [1, 0], [1, 1], [0, 1]] {
                    let mut q = p;
                    q[i] += side;
                    q[(i + 1) % 3] += u;
                    q[(i + 2) % 3] += v;
                    vertices.push([0, 1, 2].map(|j| axes[j][q[j]]));
                }
                for mut tri in [[0, 1, 2], [0, 2, 3]] {
                    if side == 0 {
                        tri.swap(1, 2);
                    }
                    triangles.push(tri.map(|j| base + j));
                }
            }
        }
    }
    if triangles.is_empty() {
        return Ok(Some(
            json!({"kind":"voxel_grid","origin":[0,0,0],"cell_size":[4,4,4],
            "dimensions":[1,1,1],"occupancy":[false]}),
        ));
    }
    if count * triangles.len() > 131_072 {
        return Err(limit());
    }
    let data = json!({"kind":"triangle_mesh","material":MATERIAL_WATER,
        "vertices":vertices,"triangles":triangles});
    if !FixedGeometry::from_terrain(ctx, id, &data).is_some_and(|g| g.closed_shell()) {
        return Err(err(
            "Terrain water edit would create a non-manifold surface",
        ));
    }
    Ok(Some(data))
}
