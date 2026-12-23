//! A lazy, immutable index for repeated local geometry queries. Keep only
//! element IDs and node bounds: triangle positions and attributes continue to
//! come from Geometry. A mesh copy shares its index until a relevant edit.
use super::*;
const LEAF: usize = 12;
const THRESHOLD: usize = 128;
#[derive(Clone, Default)]
pub(in super::super) struct Cache {
    calls: Cell<u8>,
    tree: OnceCell<Rc<Tree>>,
}
impl Cache {
    pub(in super::super) fn storage_bytes(&self, shared: &mut std::collections::HashSet<*const ()>) -> usize {
        use std::mem::size_of;
        let Some(tree) = self.tree.get() else { return 0 };
        if !shared.insert(Rc::as_ptr(tree).cast()) { return 0; }
        size_of::<Tree>() + tree.nodes.capacity() * size_of::<Node>()
            + tree.ids.capacity() * size_of::<Id>()
    }

    pub(in super::super) fn invalidate(&mut self) {
        self.tree.take();
        self.calls.set(0);
    }
    pub(super) fn get(
        &self,
        len: usize,
        items: impl FnOnce() -> Vec<(Id, Bounds)>,
    ) -> Option<&Tree> {
        if len < THRESHOLD {
            return None;
        }
        // Don't spend more time building a tree than scanning a mesh
        // that gets edited every frame and queried only once or twice.
        if self.calls.get() < 2 {
            self.calls.set(self.calls.get() + 1);
            return None;
        }
        Some(self.tree.get_or_init(|| Rc::new(Tree::build(items()))))
    }
}
#[derive(Clone, Copy)]
pub(super) struct Bounds {
    lo: Point,
    hi: Point,
}
impl Bounds {
    pub(super) fn point(pos: Point) -> Self {
        Self { lo: pos, hi: pos }
    }
    pub(super) fn include(&mut self, pos: Point) {
        for i in 0..3 {
            self.lo[i] = self.lo[i].min(pos[i]);
            self.hi[i] = self.hi[i].max(pos[i]);
        }
    }
    fn center(&self, i: usize) -> f64 {
        (self.lo[i] as f64 + self.hi[i] as f64) * 0.5
    }
}
struct Node {
    bounds: Bounds,
    // Leaf: offset and number of entries. Branch: child indices, encoded
    // by a high bit on the first child. The tree is balanced by count.
    first: u32,
    second: u32,
}
const BRANCH: u32 = 1 << 31;
pub(super) struct Tree {
    nodes: Vec<Node>,
    ids: Vec<Id>,
}
impl Tree {
    fn build(mut items: Vec<(Id, Bounds)>) -> Self {
        let levels = items.len().div_ceil(LEAF).next_power_of_two();
        let mut tree = Self {
            nodes: Vec::with_capacity(levels * 2 - 1),
            ids: Vec::with_capacity(items.len()),
        };
        tree.build_node(&mut items);
        tree
    }
    fn build_node(&mut self, items: &mut [(Id, Bounds)]) -> u32 {
        let mut bounds = items[0].1;
        for (_, b) in &items[1..] {
            bounds.include(b.lo);
            bounds.include(b.hi);
        }
        let at = self.nodes.len() as u32;
        self.nodes.push(Node {
            bounds,
            first: self.ids.len() as u32,
            second: items.len() as u32,
        });
        if items.len() <= LEAF {
            self.ids.extend(items.iter().map(|(id, _)| *id));
        } else {
            let width = |i: usize| bounds.hi[i] as f64 - bounds.lo[i] as f64;
            let axis = (0..3)
                .max_by(|&i, &j| width(i).total_cmp(&width(j)))
                .unwrap();
            let mid = items.len() / 2;
            items.select_nth_unstable_by(mid, |a, b| {
                a.1.center(axis)
                    .total_cmp(&b.1.center(axis))
                    .then(a.0.cmp(&b.0))
            });
            let (left, right) = items.split_at_mut(mid);
            let a = self.build_node(left);
            let b = self.build_node(right);
            self.nodes[at as usize].first = BRANCH | a;
            self.nodes[at as usize].second = b;
        }
        at
    }
    /// Lower bound on distance² for a point query or the first ray
    /// parameter for the closed segment. Endpoint hits are inclusive.
    fn lower_bound(&self, index: u32, origin: V, dir: Option<V>) -> f64 {
        let b = self.nodes[index as usize].bounds;
        if let Some(d) = dir {
            let (mut near, mut far) = (0.0_f64, 1.0_f64);
            for i in 0..3 {
                let (lo, hi) = (b.lo[i] as f64, b.hi[i] as f64);
                let eps = (hi - lo).max(1.) * 4e-12;
                let (lo, hi) = (lo - origin[i] - eps, hi - origin[i] + eps);
                if d[i] == 0. {
                    if lo > 0. || hi < 0. {
                        return f64::INFINITY;
                    }
                } else {
                    let (a, b) = (lo / d[i], hi / d[i]);
                    near = near.max(a.min(b));
                    far = far.min(a.max(b));
                    if near > far {
                        return f64::INFINITY;
                    }
                }
            }
            near
        } else {
            let mut total = 0.;
            for i in 0..3 {
                let delta = origin[i] - origin[i].clamp(b.lo[i] as f64, b.hi[i] as f64);
                total += delta * delta;
            }
            total
        }
    }
    pub(super) fn visit(
        &self,
        origin: V,
        dir: Option<V>,
        limit: f64,
        mut visit: impl FnMut(Id) -> f64,
    ) {
        // A median split over at most 60k vertices uses < 16 levels.
        // Visit the closest branch first so its best hit prunes the other.
        let mut stack = [(0u32, 0.0f64); 24];
        stack[0] = (0, self.lower_bound(0, origin, dir));
        let mut count = 1;
        let mut best = limit;
        while count > 0 {
            count -= 1;
            let (index, bound) = stack[count];
            if !bound.is_finite() || bound > best + best.abs() * 1e-12 {
                continue;
            }
            let node = &self.nodes[index as usize];
            if node.first & BRANCH == 0 {
                let start = node.first as usize;
                for &id in &self.ids[start..start + node.second as usize] {
                    best = best.min(visit(id))
                }
            } else {
                let (a, b) = (node.first & !BRANCH, node.second);
                let left = (a, self.lower_bound(a, origin, dir));
                let right = (b, self.lower_bound(b, origin, dir));
                let [far, near] = if left.1 < right.1 {
                    [right, left]
                } else {
                    [left, right]
                };
                stack[count] = far;
                stack[count + 1] = near;
                count += 2;
            }
        }
    }
}
