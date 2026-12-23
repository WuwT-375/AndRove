#[derive(Copy, Clone)]
pub(super) struct Run<T = i32> {
    pub(super) low: [i32; 3],
    pub(super) high: [i32; 3], // inclusive
    pub(super) material: T,
}

// Only combine face-adjacent boxes whose other two axes and materials match.
// This preserves tunnels, holes, overhanging floors and material boundaries.
pub(super) fn coalesce<T: Copy + Ord>(runs: &mut Vec<Run<T>>, axis: usize) {
    let a = (axis + 1) % 3;
    let b = (axis + 2) % 3;
    let key = |r: &Run<T>| (r.low[a], r.low[b], r.high[a], r.high[b], r.material);
    runs.sort_unstable_by_key(|r| (key(r), r.low[axis]));
    runs.dedup_by(|next, prev| {
        if key(next) == key(prev) && prev.high[axis].checked_add(1) == Some(next.low[axis]) {
            prev.high[axis] = next.high[axis];
            true
        } else {
            false
        }
    });
}

/// Snapshot cells arrive in XYZ order. Merge Z while scanning, then Y
/// within each slice and X across slices. Bound scratch even on a large
/// alternating grid; the number of completed X runs cannot decrease.
pub(super) fn collect_grid<T: Copy + Ord>(
    axes: [std::ops::Range<usize>; 3],
    origin: [f64; 3],
    cell: [f64; 3],
    material_at: impl Fn(usize, usize, usize) -> Option<T>,
    remaining: usize,
    mut emit: impl FnMut([f64; 3], [f64; 3], T),
) -> Option<()> {
    let [xs, ys, zs] = axes;
    let mut runs = Vec::new();
    let mut slice = Vec::<Run<T>>::new();
    for x in xs {
        for y in ys.clone() {
            if slice.len() > remaining {
                coalesce(&mut slice, 1);
                if slice.len() > remaining {
                    return None;
                }
            }
            let row_start = slice.len();
            for z in zs.clone() {
                let Some(material) = material_at(x, y, z) else {
                    continue;
                };
                let p = [x as i32, y as i32, z as i32];
                if let Some(last) = slice.last_mut() {
                    if last.high[1] == p[1] && last.high[2] + 1 == p[2] && last.material == material
                    {
                        last.high[2] = p[2];
                        continue;
                    }
                }
                if slice.len() - row_start >= remaining {
                    return None;
                }
                slice.push(Run {
                    low: p,
                    high: p,
                    material,
                });
            }
        }
        coalesce(&mut slice, 1);
        runs.append(&mut slice);
        if runs.len() > 2 * remaining {
            coalesce(&mut runs, 0);
            if runs.len() > remaining {
                return None;
            }
        }
    }
    coalesce(&mut runs, 0);
    if runs.len() > remaining {
        return None;
    }
    for run in runs {
        let low = std::array::from_fn(|i| origin[i] + run.low[i] as f64 * cell[i]);
        let high = std::array::from_fn(|i| origin[i] + (run.high[i] + 1) as f64 * cell[i]);
        emit(low, high, run.material);
    }
    Some(())
}
