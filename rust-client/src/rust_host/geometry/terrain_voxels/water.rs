//! Read sparse edits and snapshot cells in-place. Water is not a solid contact.
//! Large scripted pools lazily cache merged water slabs, not a second voxel map.
use super::*;
mod sphere;
mod box_cut;
mod tilted;
mod capsule;
mod large;
mod union;

// Reuse the same cell intersections for terrain painting and displacement.
// Brush centers are relative to the voxel's lower corner.
#[derive(Clone, Copy)]
pub(super) struct Brush(box_cut::Bounds);

impl Brush {
    pub(super) fn new(shape: u8, center: [f64; 3], rotation: &[f64; 9], half: [f64; 3]) -> Self {
        let mut axes = axes_rot(rotation);
        let mut half = half;
        if shape == 2 {
            // FillCylinder uses local Y; the physics cylinder uses local X.
            axes.rotate_left(1);
            half.rotate_left(1);
        }
        Self(box_cut::Bounds { shape, center, axes, half })
    }

    pub(super) fn between(&self, lo: f64, hi: f64) -> f64 {
        use std::f64::consts::PI;
        let body = self.0;
        let box_cut::Bounds { shape, center, axes, half } = body;
        let a = [0., lo, 0.];
        let b = [CELL_SIZE, hi, CELL_SIZE];
        let full = (hi - lo) / CELL_SIZE;
        // Bound the slab in brush space. Only boundary cells need clipping.
        if shape != 0 {
            let delta = sub3(scale3(add3(a, b), 0.5), center);
            let extent = scale3(sub3(b, a), 0.5);
            let offset = axes.map(|axis| dot3(axis, delta));
            let reach = axes.map(|axis| dot3(axis.map(f64::abs), extent));
            let near = |i: usize| (offset[i].abs() - reach[i]).max(0.);
            let far = |i: usize| offset[i].abs() + reach[i];
            if (0..3).any(|i| near(i) >= half[i]) {
                return 0.;
            }
            if shape == 2 {
                let rr = half[1].powi(2);
                if near(1).powi(2) + near(2).powi(2) >= rr {
                    return 0.;
                }
                if far(0) <= half[0] && far(1).powi(2) + far(2).powi(2) <= rr {
                    return full;
                }
            } else {
                let inside = (0..3).all(|i| far(i) <= half[i]);
                if shape == 3 {
                    let normal = sub3(scale3(axes[1], half[2]), scale3(axes[2], half[1]));
                    let distance = dot3(normal, delta);
                    let span = dot3(normal.map(f64::abs), extent);
                    if distance >= span { return 0.; }
                    if inside && distance <= -span { return full; }
                } else if inside {
                    return full;
                }
            }
        }
        let volume = match shape {
            0 => {
                let r = half[0];
                let far = |i: usize| (center[i]-a[i]).abs().max((center[i]-b[i]).abs());
                if (0..3).map(|i| far(i).powi(2)).sum::<f64>() <= r*r {
                    return full;
                }
                let mut cut = sphere::Cut::default();
                cut.add(center, r, a, b, 1.);
                cut.finish(center, r).fraction * (4. / 3.) * PI * r.powi(3)
            }
            2 => {
                let mut cut = CylinderCut::default();
                if let Some(axis) = axes[0].iter().position(|x| x.abs() == 1.) {
                    let mut size = [half[1]*2.; 3];
                    size[axis] = half[0]*2.;
                    cut.add(axis, center, size, a, b, 1.);
                } else {
                    tilted::add(&mut cut, body, a, b, 1.);
                }
                cut.fraction * 2. * half[0] * PI * half[1].powi(2)
            }
            _ => {
                let mut cut = box_cut::Cut::default();
                cut.add(body, a, b, 1.);
                let factor = if shape == 3 { 4. } else { 8. };
                cut.finish(body).fraction * factor * half.into_iter().product::<f64>()
            }
        };
        (volume / CELL_SIZE.powi(3)).clamp(0., full)
    }
}

struct DiskRegion {
    center: [f64; 2],
    radius: f64,
    bottom: f64,
    top: f64,
    slabs: Option<std::rc::Rc<[box_cut::Slab]>>,
}

#[derive(Default)]
pub(super) struct Counts {
    liquid: u32,
    pure: u32,
    slabs: std::cell::OnceCell<Option<std::rc::Rc<[box_cut::Slab]>>>,
    overrides: std::cell::OnceCell<Option<Box<[box_cut::Slab]>>>,
    disks: RefCell<Vec<DiskRegion>>,
}

impl Counts {
    pub(super) fn change(&mut self, cell: [i32; 3], old: Option<Voxel>, new: Option<Voxel>) {
        if old == new { return; }
        // Adding or removing dry rock changes the replacement mask even
        // when the local liquid itself is unchanged.
        if old.is_some() != new.is_some() { self.overrides.take(); }
        if let Some(v) = old { self.remove(v); }
        if let Some(v) = new { self.add(v); }
        if old.and_then(layer) == new.and_then(layer) { return; }
        self.slabs.take();
        let disks = self.disks.get_mut();
        if disks.is_empty() { return; }
        // Test the entire edited cell, including any previously wet
        // portion, against each cached footprint and its overhead.
        let [x,y,z] = cell.map(|n| f64::from(n) * CELL_SIZE);
        disks.retain(|region| {
            if y > region.top || y + CELL_SIZE < region.bottom { return true; }
            let distance = |a: f64, c: f64| (a-c).max(c-(a+CELL_SIZE)).max(0.);
            let dx = distance(x, region.center[0]);
            let dz = distance(z, region.center[1]);
            dx*dx + dz*dz > region.radius*region.radius
        });
    }

    fn add(&mut self, v: Voxel) {
        self.liquid += u32::from(v.material == MATERIAL_WATER || v.liquid != 0);
        self.pure += u32::from(v.material == MATERIAL_WATER);
    }

    fn remove(&mut self, v: Voxel) {
        self.liquid -= u32::from(v.material == MATERIAL_WATER || v.liquid != 0);
        self.pure -= u32::from(v.material == MATERIAL_WATER);
    }

    pub(super) fn only_water(&self, len: usize) -> bool {
        self.pure as usize == len
    }
}

use super::snapshot::Snapshot;

type Tank = ([f64; 3], [f64; 3]);

#[derive(Default,Debug)]
pub(crate) struct OwnedPool {
    shell: Option<PoolMesh>,
    grids: Vec<PoolGrid>,
}

#[derive(Debug)]
struct PoolGrid {
    low:Vector, high:Vector, axis:usize, span:f64, runs:Box<[Tank]>,
}

impl PoolGrid {
    fn overlaps(&self,lo:Vector,hi:Vector)->bool {
        (0..3).all(|i|lo[i]<self.high[i] && hi[i]>self.low[i])
    }

    fn nearby(&self,lo:Vector,hi:Vector)->impl Iterator<Item=Tank> + '_ {
        let k=self.axis;
        let start=self.runs.partition_point(|(a,_)|a[k]+self.span<lo[k]);
        let end=self.runs.partition_point(|(a,_)|a[k]<hi[k]);
        self.runs[start..end].iter().copied().filter(move |(a,b)|
            (0..3).all(|i|lo[i]<b[i] && hi[i]>a[i]))
    }
}

impl OwnedPool {
    pub(crate) fn add_grid(&mut self,mut runs:Vec<Tank>) {
        let Some(&(mut low,mut high))=runs.first() else {return;};
        let mut longest=[0_f64;3];
        for &(a,b) in &runs {
            for i in 0..3 {
                low[i]=low[i].min(a[i]);
                high[i]=high[i].max(b[i]);
                longest[i]=longest[i].max(b[i]-a[i]);
            }
        }
        // Pick the dimension where the largest merged run covers the
        // smallest fraction of the map. No second per-run index.
        let selectivity=|i:usize|(high[i]-low[i])/longest[i];
        let axis=(0..3).max_by(|&a,&b| selectivity(a).total_cmp(&selectivity(b))).unwrap();
        runs.sort_unstable_by(|a,b|a.0[axis].total_cmp(&b.0[axis]));
        self.grids.push(PoolGrid {low,high,axis,span:longest[axis],runs:runs.into_boxed_slice()});
    }

    pub(crate) fn overlaps(&self, lo:Vector, hi:Vector) -> bool {
        self.shell.as_ref().is_some_and(|s|s.overlaps(lo,hi))
            || self.grids.iter().any(|g|g.overlaps(lo,hi))
    }

    pub(crate) fn owned(&self,grid:&crate::save_game::terrain::Liquid,shape:u8,
        center:Vector,rotation:&[f64;9],size:Vector,mesh:Option<&FixedGeometry>,
        omega:Option<Vector>) -> Option<Immersion> {
        if self.grids.is_empty() {
            return self.shell.as_ref()?.owned(grid,shape,center,rotation,size,mesh,omega);
        }
        let half=crate::rust_host::geometry::collision_half(scale3(size,0.5),shape.into());
        let axes=axes_rot(rotation);
        let ext=std::array::from_fn(|i|(0..3).map(|j|axes[j][i].abs()*half[j]).sum());
        let (lo,hi)=(sub3(center,ext),add3(center,ext));
        let shell=self.shell.as_ref().filter(|s|s.overlaps(lo,hi));
        let mut regions=self.grids.iter().filter(|g|g.overlaps(lo,hi))
            .map(|g|g.nearby(lo,hi).peekable()).filter_map(|mut it|{it.peek()?;Some(it)});
        let Some(mut nearby)=regions.next() else {
            return shell?.owned(grid,shape,center,rotation,size,mesh,omega);
        };
        let intersects=|(a,b):&Tank|(0..3).all(|i|lo[i]<b[i] && hi[i]>a[i]);
        // Keep the single-region path allocation free. Across regions
        // subtract overlaps before integration, including streamed tiles.
        let mut slabs:Option<Vec<box_cut::Slab>>=None;
        let mut union=|extra:Vec<box_cut::Slab>|->Option<()> {
            let old=slabs.take().unwrap_or_else(||nearby.by_ref().map(|(a,b)|(a,b,1.)).collect());
            slabs=Some(box_cut::union_slabs(old,extra)?);
            Some(())
        };
        for region in regions {
            union(region.map(|(a,b)|(a,b,1.)).collect())?;
        }
        if grid.may_overlap(lo,hi) {
            let (start,end)=aabb_cell_bounds(lo,hi)?;
            let mut streamed=Vec::new();
            if !grid.visit(start,end,512,|a,b,h| {
                let tank=slab(a,b,h);
                if intersects(&tank) {streamed.push((tank.0,tank.1,1.));}
            }) {return None;}
            if !streamed.is_empty() {
                // Union, not replacement: streamed liquid adds to map
                // water. Subtract its footprint before adding it once.
                union(streamed)?;
            }
        }
        if let Some(shell)=shell {
            let slabs=slabs.unwrap_or_else(||nearby.by_ref().map(|(a,b)|(a,b,1.)).collect());
            if let Some(wet)=shell.owned_with_slabs(&Default::default(),shape,center,rotation,size,mesh,omega,&slabs) {
                return Some(wet);
            }
            return Self::integrate(shape,center,axes,half,mesh,omega,|add|{
                for (a,b,sign) in slabs { add(a,b,sign); }
            });
        }
        Self::integrate(shape,center,axes,half,mesh,omega,|add|{
            if let Some(slabs)=slabs {
                for (a,b,sign) in slabs { add(a,b,sign); }
            } else {
                for (a,b) in nearby {add(a,b,1.);}
            }
        })
    }

    fn integrate(shape:u8,center:Vector,axes:[Vector;3],half:Vector,mesh:Option<&FixedGeometry>,
        omega:Option<Vector>,visit:impl FnOnce(&mut dyn FnMut(Vector,Vector,f64))) -> Option<Immersion> {
        if let Some(faces)=mesh.and_then(|m|m.water_faces()) {
            let rotate=|v:Vector|std::array::from_fn(|i|(0..3).map(|k|axes[k][i]*v[k]).sum());
            return box_cut::integrate(center,faces.iter().map(|t|Some(t.map(rotate))),omega,visit);
        }
        if shape==0 {
            let mut ball=sphere::Cut::default();
            ball.omega=omega;
            visit(&mut |a,b,sign|ball.add(center,half[0],a,b,sign));
            return Some(ball.finish(center,half[0]));
        }
        Some(clip_oriented(box_cut::Bounds {shape,axes,half,center},omega,visit))
    }
}

#[derive(Clone,Debug)]
pub(crate) struct PoolMesh {
    low: [f64;3],
    high: [f64;3],
    faces: Vec<[[f64;3];3]>,
    winding: f64,
    drained: Vec<[i32;3]>,
    index: Vec<PoolBranch>,
}

// Small immutable shells in prediction history share vertices instead
// of retaining a full spatial index and three vectors per triangle.
#[derive(Debug)]
pub(crate) struct ReplayShell {
    vertices: Box<[Vector]>,
    triangles: Box<[[u8;3]]>,
    // Signed exclusive triangle ends: sign preserves each shell's winding,
    // zero marks unused slots. Same footprint as a single f64 winding.
    ends: [i8; 8],
}

impl ReplayShell {
    pub(crate) fn capture(pools: &[PoolMesh]) -> Option<Self> {
        let mut ends = [0; 8];
        if pools.len() > ends.len() { return None; }
        let total = pools.iter().map(|pool| pool.faces.len()).sum::<usize>();
        // Intersecting shores split triangles along the shared boundary.
        // Keep compact history bounded even after that retriangulation.
        if total > 64 { return None; }
        let mut vertices = Vec::new();
        let mut triangles = Vec::with_capacity(total);
        let mut end = 0;
        for (slot, pool) in ends.iter_mut().zip(pools) {
            if pool.faces.is_empty() || !pool.drained.is_empty() { return None; }
            end += pool.faces.len() as i8;
            *slot = if pool.winding < 0. { -end } else { end };
        }
        for face in pools.iter().flat_map(|pool| &pool.faces) {
            let mut indices = [0;3];
            for (slot, point) in indices.iter_mut().zip(face) {
                let index = vertices.iter().position(|v| v == point).unwrap_or_else(|| {
                    vertices.push(*point);
                    vertices.len() - 1
                });
                if index >= 32 { return None; }
                *slot = index as u8;
            }
            triangles.push(indices);
        }
        Some(Self { vertices: vertices.into_boxed_slice(),
            triangles: triangles.into_boxed_slice(), ends })
    }

    pub(crate) fn restore(&self) -> Vec<PoolMesh> {
        let mut start = 0;
        self.ends.iter().copied().take_while(|&end| end != 0).map(|signed_end| {
            let end = signed_end.unsigned_abs() as usize;
            let winding = f64::from(signed_end.signum());
            let mut low = [f64::INFINITY;3];
            let mut high = [f64::NEG_INFINITY;3];
            let faces = self.triangles[start..end].iter().map(|t| t.map(|index| {
                let v = self.vertices[index as usize];
                for i in 0..3 {
                    low[i] = low[i].min(v[i]);
                    high[i] = high[i].max(v[i]);
                }
                v
            })).collect();
            start = end;
            PoolMesh { low, high, faces, winding, drained: Vec::new(), index: Vec::new() }
        }).collect()
    }
}

// Preorder layout: rejecting a branch skips both its faces and descendants.
#[derive(Clone,Debug)]
struct PoolBranch {
    min_x: f64,
    min_z: f64,
    high: [f64;3],
    end: usize,
    next: usize,
}

impl PoolBranch {
    const LEAF: usize = 12;

    fn build(nodes: &mut Vec<Self>, faces: &mut [[[f64;3];3]], start: usize) {
        let mut node = Self {
            min_x: f64::INFINITY, min_z: f64::INFINITY, high: [f64::NEG_INFINITY;3],
            end: start + faces.len(), next: 0,
        };
        let mut low = [f64::INFINITY;2];
        let mut high = [f64::NEG_INFINITY;2];
        let center = |f: &[[f64;3];3], axis: usize| f[0][axis]+f[1][axis]+f[2][axis];
        for face in faces.iter() {
            for p in face {
                node.min_x = node.min_x.min(p[0]);
                node.min_z = node.min_z.min(p[2]);
                for i in 0..3 { node.high[i] = node.high[i].max(p[i]); }
            }
            for i in 0..2 {
                let c = center(face,2*i);
                low[i] = low[i].min(c);
                high[i] = high[i].max(c);
            }
        }
        let pos = nodes.len();
        nodes.push(node);
        if faces.len() > Self::LEAF {
            let axis = if high[0]-low[0] >= high[1]-low[1] { 0 } else { 2 };
            let mid = faces.len()/2;
            faces.select_nth_unstable_by(mid, |a,b| center(a,axis).total_cmp(&center(b,axis)));
            let (left,right) = faces.split_at_mut(mid);
            Self::build(nodes,left,start);
            Self::build(nodes,right,start+mid);
        }
        nodes[pos].next = nodes.len();
    }
}

enum Boundary {
    Uniform(bool),
    Plane(Vector,f64),
    Multiple,
}

impl PoolMesh {
    pub(crate) fn from_shell(shell: &FixedGeometry) -> Option<Self> {
        if !shell.closed_shell() || shell.navigation_pieces().len() > 16_384 { return None; }
        let mut edges = std::collections::HashSet::new();
        let mut faces = Vec::new();
        let mut low = [f64::INFINITY;3];
        let mut high = [f64::NEG_INFINITY;3];
        let mut signed_volume = 0.;
        for (lo,hi,triangle) in shell.navigation_pieces() {
            let face = triangle?;
            for i in 0..3 {
                low[i] = low[i].min(lo[i]);
                high[i] = high[i].max(hi[i]);
                // Closed edges alone don't guarantee consistent winding.
                let key = |p: [f64;3]| p.map(|v| if v == 0. {0} else {v.to_bits()});
                let (a,b) = (key(face[i]), key(face[(i+1)%3]));
                if !edges.remove(&(b,a)) && !edges.insert((a,b)) { return None; }
            }
            let a = sub3(face[1],face[0]);
            let b = sub3(face[2],face[0]);
            let origin = faces.first().map_or(face[0], |f: &[Vector;3]| f[0]);
            signed_volume += dot3(sub3(face[0],origin),box_cut::cross(a,b));
            faces.push(face);
        }
        if !edges.is_empty() || signed_volume == 0. { return None; }
        let mut index = Vec::new();
        if faces.len() > PoolBranch::LEAF {
            PoolBranch::build(&mut index, &mut faces, 0);
        }
        Some(Self { low, high, faces, index, winding: signed_volume.signum(), drained: Vec::new() })
    }

    fn cell(&self, pos: [i32;3]) -> Option<Voxel> {
        if self.drained.binary_search(&pos).is_ok() { return None; }
        let lo = pos.map(|v| f64::from(v)*CELL_SIZE);
        water_cell(self.columns::<false>(lo,lo.map(|v| v+CELL_SIZE)).volume)
    }

    fn drains(&self, lo: [i32;3], hi: [i32;3]) -> impl Iterator<Item=[i32;3]> + '_ {
        let start = self.drained.partition_point(|p| p[0]<lo[0]);
        self.drained[start..].iter().copied().take_while(move |p| p[0]<=hi[0])
            .filter(move |p| (1..3).all(|i| p[i]>=lo[i] && p[i]<=hi[i]))
    }

    // Only use the cap formula when all boundaries in the padded query
    // box agree. At seams, opposite walls or a bend, keep the mesh solver.
    fn boundary(&self, center: Vector, lo: Vector, hi: Vector) -> Boundary {
        if !self.overlaps(lo,hi) { return Boundary::Uniform(false); }
        let mut plane: Option<(Vector,f64)> = None;
        for &[p,q,r] in self.candidates(lo,hi) {
            if (0..3).any(|i| p[i].min(q[i]).min(r[i]) > hi[i]
                || p[i].max(q[i]).max(r[i]) < lo[i]) { continue; }
            let mut poly = [[0.;3];10];
            poly[..3].copy_from_slice(&[p,q,r]);
            if box_cut::Cut::clip(&mut poly,3,&[
                ([-1.,0.,0.],-lo[0]),([1.,0.,0.],hi[0]),
                ([0.,-1.,0.],-lo[1]),([0.,1.,0.],hi[1]),
                ([0.,0.,-1.],-lo[2]),([0.,0.,1.],hi[2]),
            ]) < 3 { continue; }
            let n = box_cut::cross(sub3(q,p),sub3(r,p));
            let length = dot3(n,n).sqrt();
            if length == 0. { continue; }
            let normal = scale3(n,self.winding/length);
            let height = dot3(normal,sub3(p,center));
            if let Some((prev,d)) = plane {
                if dot3(prev,normal) < 1.-1e-12 || (d-height).abs() > 1e-9 { return Boundary::Multiple; }
            } else {
                plane = Some((normal,height));
            }
        }
        match plane {
            Some((normal,height)) => Boundary::Plane(normal,height),
            // Without any boundary in this box, a closed shell either
            // fills all of it or none. The vertical integral also handles
            // disconnected pools and enclosed dry cavities.
            None => Boundary::Uniform(self.fraction(lo,hi)>0.5),
        }
    }

    fn candidates(&self, lo: [f64;3], hi: [f64;3]) -> impl Iterator<Item=&[[f64;3];3]> {
        let (mut pos,mut start) = (0,0);
        std::iter::from_fn(move || {
            // Removing every wet cell leaves an empty, unindexed shell.
            // Never yield its empty slice repeatedly to flatten().
            if self.index.is_empty() && start < self.faces.len() {
                start = self.faces.len();
                return Some(self.faces.as_slice());
            }
            while let Some(node) = self.index.get(pos) {
                // Faces above the box still contribute a full column.
                if node.min_x >= hi[0] || node.min_z >= hi[2]
                    || (0..3).any(|i| node.high[i] <= lo[i]) {
                    pos = node.next;
                    start = node.end;
                    continue;
                }
                pos += 1;
                if pos == node.next {
                    let slice = &self.faces[start..node.end];
                    start = node.end;
                    return Some(slice);
                }
            }
            None
        }).flatten()
    }

    pub(crate) fn overlaps(&self, lo:Vector, hi:Vector) -> bool {
        (0..3).all(|i|lo[i]<self.high[i] && hi[i]>self.low[i])
    }

    pub(crate) fn owned(&self, grid:&crate::save_game::terrain::Liquid, shape:u8,
        center:Vector, rotation:&[f64;9], size:Vector, mesh:Option<&FixedGeometry>,
        omega:Option<Vector>) -> Option<Immersion> {
        self.owned_with_slabs(grid,shape,center,rotation,size,mesh,omega,&[])
    }

    fn body_extents(shape:u8,axes:[Vector;3],half:Vector)->Vector {
        match shape {
            5=>capsule::extents(axes,half),
            0=>half,
            2=>std::array::from_fn(|i| half[0]*axes[0][i].abs()
                +half[1]*axes[0][(i+1)%3].hypot(axes[0][(i+2)%3])),
            _=>std::array::from_fn(|i| (0..3).map(|k|axes[k][i].abs()*half[k]).sum()),
        }
    }

    fn owned_with_slabs(&self,grid:&crate::save_game::terrain::Liquid,shape:u8,
        center:Vector,rotation:&[f64;9],size:Vector,mesh:Option<&FixedGeometry>,
        omega:Option<Vector>,slabs:&[box_cut::Slab])->Option<Immersion> {
        let half=crate::rust_host::geometry::collision_half(scale3(size,0.5),shape.into());
        let axes=axes_rot(rotation);
        let ext=Self::body_extents(shape,axes,half);
        let (lo,hi)=(sub3(center,ext),add3(center,ext));
        if !self.overlaps(lo,hi) {
            if slabs.is_empty() {return None;}
            return OwnedPool::integrate(shape,center,axes,half,mesh,omega,
                |add|for &(a,b,s) in slabs {add(a,b,s);});
        }
        let mut tiles=Vec::new();
        let mut add=|lower:Vector,upper:Vector| {
            if (0..3).all(|i|lower[i]<hi[i] && upper[i]>lo[i]) {
                tiles.push((lower,upper,1.));
            }
        };
        for &(a,b,_) in slabs {add(a,b);}
        if grid.may_overlap(lo,hi) {
            let (first,last)=aabb_cell_bounds(lo,hi)?;
            if !grid.visit(first,last,512,|a,b,h| {
                let (a,b)=slab(a,b,h);
                add(a,b);
            }) {return None;}
        }
        let boundary=self.boundary(center,lo,hi);
        // A fully flooded hull displaces its own volume, not its enclosing
        // box. Rotate cached local moments instead of clipping every face.
        let fully_wet = || {
            if let Some((_,offset,cov)) = mesh.and_then(FixedGeometry::solid_moments) {
                let rotate = |v: Vector| std::array::from_fn(|i|
                    (0..3).map(|k| axes[k][i]*v[k]).sum());
                let spin_load = omega.map(|w| {
                    let local = axes.map(|axis| dot3(axis,w));
                    let trace = cov[0][0]+cov[1][1]+cov[2][2];
                    rotate(sub3(scale3(local,trace),cov.map(|row| dot3(row,local))))
                });
                return Immersion {
                    fraction:1., center:add3(center,rotate(offset)), spin_load,
                    touches:true, shape_clipped:true, ..Default::default()
                };
            }
            crate::rust_host::frame_phases::local_physics::owned_shore_cut(
                shape,rotation,half,center,[0.,1.,0.],f64::INFINITY,omega)
        };
        if tiles.is_empty() || matches!(boundary,Boundary::Uniform(true)) {
            if let Boundary::Uniform(full)=boundary {
                return Some(if full { fully_wet() } else { Immersion::default() });
            }
            if let Boundary::Plane(normal,height)=boundary {
                if let Some(faces)=mesh.and_then(|m|m.water_faces()).filter(|f|f.len()<=16384) {
                    let rotate=|v:Vector|std::array::from_fn(|i|(0..3).map(|k|axes[k][i]*v[k]).sum());
                    return box_cut::mesh_plane(center,faces.iter().map(|t|t.map(rotate)),normal,height,hi[1],omega);
                }
                return Some(crate::rust_host::frame_phases::local_physics::owned_shore_cut(
                    shape,rotation,half,center,normal,height,omega));
            }
        }
        if tiles.is_empty() && matches!(boundary,Boundary::Multiple) {
            if let Some(faces)=mesh.and_then(FixedGeometry::water_faces) {
                if faces.len().saturating_mul(self.faces.len())>16384 {
                    let rotate=|v:Vector|std::array::from_fn(|i|(0..3).map(|k|axes[k][i]*v[k]).sum());
                    if let Some(wet)=box_cut::mesh_columns(center,ext[1],faces.iter().map(|t|t.map(rotate)),self,omega) {
                        return Some(wet);
                    }
                }
            }
        }
        // Preserve the shape solver's face budget for the actual contact
        // region, even when the snapshot contains many distant islands.
        let local=if matches!(boundary,Boundary::Multiple) && self.faces.len()>128 {
            self.local_shore(center,ext)
        } else {None};
        let shore=local.as_ref().unwrap_or(self);
        let mut cuts=Columns::default();
        let mut combined=None;
        if !tiles.is_empty() {
            box_cut::merge_slabs(&mut tiles,1);
            match boundary {
                Boundary::Uniform(false)=>return OwnedPool::integrate(shape,center,axes,half,mesh,omega,
                    |add|for &(a,b,s) in &tiles { add(a,b,s); }),
                Boundary::Plane(n,d)=>combined=Self::with_tiles(center,ext,n,d,&tiles),
                Boundary::Multiple=>combined=shore.corner_tiles(center,ext,&tiles),
                Boundary::Uniform(true)=>unreachable!(),
            }
        }
        // Composite shores are temporary and normally unindexed. For dense
        // bodies, index the union once so overlapping water isn't counted twice.
        if let Some(pool)=combined.as_mut() {
            if let Some(faces)=mesh.and_then(FixedGeometry::water_faces) {
                if faces.len().saturating_mul(pool.faces.len())>16384 {
                    if pool.index.is_empty() && pool.faces.len()>PoolBranch::LEAF {
                        PoolBranch::build(&mut pool.index,&mut pool.faces,0);
                    }
                    let rotate=|v:Vector|std::array::from_fn(|i|(0..3).map(|k|axes[k][i]*v[k]).sum());
                    if let Some(wet)=box_cut::mesh_columns(center,ext[1],faces.iter().map(|t|t.map(rotate)),pool,omega) {
                        return Some(wet);
                    }
                }
            }
        }
        if let Some(pool)=combined.as_ref().or_else(||tiles.is_empty().then_some(shore)) {
            if let Some(faces)=mesh.and_then(|m|m.water_faces()) {
                let rotate=|v:Vector|std::array::from_fn(|i|(0..3).map(|k|axes[k][i]*v[k]).sum());
                if let Some(wet)=box_cut::mesh_shell(center,faces.iter().map(|t|t.map(rotate)),pool,omega) {
                    return Some(wet);
                }
            } else if mesh.is_none() {
                if shape==0 {
                    if let Some(wet)=sphere::shell(pool,center,half[0],omega) { return Some(wet); }
                }
                if shape==2 {
                    if let Some(wet)=tilted::shell(pool,center,axes[0],half[0],half[1],omega) { return Some(wet); }
                }
                let body=box_cut::Bounds {shape,center,axes,half};
                if let Some(wet)=body.in_shell(pool,omega) { return Some(wet); }
            }
        }
        // Over-budget boundaries use the same box integral as local
        // shell sampling. Fully immersed primitives retain their
        // own center of mass and inertia, including tilted wedges.
        let spin = omega.filter(|_| shape == 1 && mesh.is_none()
            && rotation.iter().all(|v| *v == 0. || v.abs() == 1.));
        for (lower,upper,_) in tiles {
            let start=std::array::from_fn(|i|lo[i].max(lower[i]));
            let end=std::array::from_fn(|i|hi[i].min(upper[i]));
            let shared=self.integrate_columns::<true>(start,end,spin.map(|w|(w,center)));
            let span=sub3(end,start);
            let volume=span.into_iter().product::<f64>();
            if let Some(w)=spin {
                let mid=add3(sub3(start,center),scale3(span,0.5));
                cuts.load=add3(cuts.load,sub3(scale3(box_load(w,mid,span),volume),shared.load));
            }
            let extra=volume-shared.volume;
            cuts.volume+=extra;
            cuts.moment=add3(cuts.moment,add3(scale3(sub3(start,lo),extra),
                sub3(scale3(span,volume*0.5),shared.moment)));
            if end[1]<hi[1] && start[1]==lo[1] { cuts.area+=span[0]*span[2]; }
            if start[1]==lo[1] { cuts.area-=shared.area; }
        }
        let base=self.integrate_columns::<true>(lo,hi,spin.map(|w|(w,center)));
        if base.volume<=0. {return None;}
        let total=8.*ext.into_iter().product::<f64>();
        let volume=base.volume+cuts.volume;
        let fraction=(volume/total).min(1.);
        if fraction>=1.-1e-12 {
            return Some(fully_wet());
        }
        let moment=add3(base.moment,cuts.moment);
        Some(Immersion {
            fraction,
            spin_load:spin.map(|w|center_load(w,add3(base.load,cuts.load),
                add3(moment,scale3(sub3(lo,center),volume)),volume)),
            center:add3(lo,scale3(moment,volume.recip())),
            gradient:(base.area+cuts.area).max(0.)/total,
            ..Default::default()
        })
    }

    // Only visit streamed layers inside both the swimmer and this shell.
    // Return physical volume so the caller can normalize all pools once.
    pub(crate) fn streamed_overlap(&self, grid: &crate::save_game::terrain::Liquid,
        lo: Vector, hi: Vector, remaining: &mut usize) -> Option<f64> {
        let start = [0,1,2].map(|i| lo[i].max(self.low[i]));
        let end = [0,1,2].map(|i| hi[i].min(self.high[i]));
        if (0..3).any(|i| start[i] >= end[i]) || !grid.may_overlap(start, end) {
            return Some(0.);
        }
        let (first, last) = aabb_cell_bounds(start, end)?;
        let mut volume = 0.;
        let complete = grid.visit(first, last, *remaining, |a,b,h| {
            *remaining -= 1;
            let (lower, upper) = slab(a,b,h);
            let min = [0,1,2].map(|i| lower[i].max(start[i]));
            let max = [0,1,2].map(|i| upper[i].min(end[i]));
            volume += self.columns::<false>(min, max).volume;
        });
        complete.then_some(volume)
    }

    pub(crate) fn fraction(&self, lo: [f64;3], hi: [f64;3]) -> f64 {
        let size = sub3(hi,lo);
        let volume = self.columns::<false>(lo,hi).volume;
        if volume == 0. { return 0.; }
        (volume / (size[0]*size[1]*size[2])).min(1.)
    }

    fn columns<const MOMENTS: bool>(&self, lo: Vector, hi: Vector) -> Columns {
        self.integrate_columns::<MOMENTS>(lo, hi, None)
    }

    fn integrate_columns<const MOMENTS: bool>(&self, lo: Vector, hi: Vector,
        spin: Option<(Vector,Vector)>) -> Columns {
        let spin = spin.map(|(omega, origin)| (omega, sub3(lo, origin)));
        let mut result = Columns::default();
        if (0..3).any(|i| hi[i] <= self.low[i] || lo[i] >= self.high[i] || hi[i] <= lo[i]) {
            return result;
        }
        // Vertical flux: integrate the signed height above the box bottom
        // over each projected triangle, capped at the box top. The sides
        // contribute zero, and opposite faces cancel in dry cavities.
        let size = sub3(hi,lo);
        for face in self.candidates(lo,hi) {
            let a = sub3(face[1],face[0]);
            let b = sub3(face[2],face[0]);
            if a[0]*b[2] == a[2]*b[0] { continue; }
            if face.iter().all(|p| p[0] >= hi[0]) { continue; }
            if face.iter().all(|p| p[0] <= lo[0]) || face.iter().all(|p| p[1] <= lo[1])
                || face.iter().all(|p| p[2] <= lo[2]) || face.iter().all(|p| p[2] >= hi[2]) { continue; }
            let mut poly = [[0.;3];10];
            for i in 0..3 { poly[i] = sub3(face[i],lo); }
            let n = box_cut::Cut::clip(&mut poly,3,&[
                ([-1.,0.,0.],0.),([1.,0.,0.],size[0]),([0.,0.,-1.],0.),([0.,0.,1.],size[2]),
                ([0.,-1.,0.],0.)]);
            if n < 3 { continue; }
            let mut above = poly;
            if poly[..n].iter().any(|p| p[1] > size[1]) {
                let count = box_cut::Cut::clip(&mut above,n,&[([0.,-1.,0.],-size[1])]);
                result.add::<MOMENTS>(&above[..count],Some(size[1]),spin);
            }
            let count = box_cut::Cut::clip(&mut poly,n,&[([0.,1.,0.],size[1])]);
            result.add::<MOMENTS>(&poly[..count],None,spin);
        }
        if result.volume < 0. {
            result.volume = -result.volume;
            result.moment = scale3(result.moment,-1.);
            result.load = scale3(result.load,-1.);
            result.area = -result.area;
        }
        result
    }
}

#[derive(Default)]
struct Columns {
    volume: f64,
    moment: Vector,
    load: Vector,
    area: f64,
}

// Per-volume angular momentum of a rectangular slab about the chosen
// reference point. A vertical line uses zero width in X and Z.
fn box_load(omega: Vector, [x,y,z]: Vector, [a,b,c]: Vector) -> Vector {
    disk_load(omega, [x*x+a*a/12.,y*y+b*b/12.,z*z+c*c/12.,x*y,x*z,y*z])
}

impl Columns {
    fn add<const MOMENTS: bool>(&mut self, poly: &[Vector], cap: Option<f64>,
        spin: Option<(Vector,Vector)>) {
        let Some((&p,rest)) = poly.split_first() else { return };
        for pair in rest.windows(2) {
            let [q,r] = [pair[0],pair[1]];
            let a = sub3(q,p);
            let b = sub3(r,p);
            let area = (a[0]*b[2]-a[2]*b[0])*0.5;
            let [u,v,w] = [p,q,r].map(|point| cap.unwrap_or(point[1]));
            let sum = u+v+w;
            self.volume += area*(sum/3.);
            if MOMENTS {
                // Integrate x*h, h²/2 and z*h using the quadratic moments
                // of barycentric coordinates on the projected triangle.
                for i in [0,2] {
                    self.moment[i] += area/12.*((p[i]+q[i]+r[i])*sum+p[i]*u+q[i]*v+r[i]*w);
                }
                self.moment[1] += area/24.*(sum*sum+u*u+v*v+w*w);
                if let Some((omega, offset)) = spin {
                    // The height-weighted second moments are cubic in
                    // projected coordinates. The four-point triangle rule
                    // integrates them exactly, including cross-axis terms.
                    let column = |[x,h,z]: Vector| {
                        let mid = add3(offset,[x,h*0.5,z]);
                        scale3(box_load(omega,mid,[0.,h,0.]),h)
                    };
                    let vertices = [[p[0],u,p[2]],[q[0],v,q[2]],[r[0],w,r[2]]];
                    let total = add3(add3(vertices[0],vertices[1]),vertices[2]);
                    let mut load = scale3(column(scale3(total,1./3.)),-27.);
                    for point in vertices {
                        let at = scale3(add3(total,scale3(point,2.)),0.2);
                        load = add3(load,scale3(column(at),25.));
                    }
                    self.load = add3(self.load,scale3(load,area/48.));
                }
                if cap.is_none() { self.area += area; }
            }
        }
    }
}

pub(crate) fn shell_tanks(shell: &FixedGeometry) -> Option<Vec<Tank>> {
    if !shell.closed_shell() { return None; }
    let mut cuts: [Vec<f64>; 3] = Default::default();
    let faces = shell.navigation_pieces().len();
    for (lo, hi, _) in shell.navigation_pieces() {
        if !(0..3).any(|i| lo[i] == hi[i]) { return None; }
        for i in 0..3 { cuts[i].extend([lo[i], hi[i]]); }
    }
    let mut cells = 1usize;
    for axis in &mut cuts {
        axis.sort_unstable_by(f64::total_cmp);
        axis.dedup();
        cells = cells.checked_mul(axis.len().checked_sub(1)?)?;
    }
    if cells > 512 || cells * faces > 131_072 { return None; }
    let mut boxes = Vec::new();
    for x in cuts[0].windows(2) {
        for y in cuts[1].windows(2) {
            for z in cuts[2].windows(2) {
                let lo = [x[0], y[0], z[0]];
                let hi = [x[1], y[1], z[1]];
                if shell.interior(scale3(add3(lo,hi), 0.5)) { boxes.push((lo,hi)); }
            }
        }
    }
    (!boxes.is_empty()).then_some(boxes)
}

// A closed rectilinear shell partitions space into constant-membership
// boxes. Test each box once, not every time a body samples the water.
#[derive(Clone)]
enum Pool {
    Boxes(std::rc::Rc<[Tank]>),
    Shell(std::rc::Rc<PoolMesh>),
}

pub(in crate::rust_host::geometry) fn edited_shell(ctx: &WorldRef,id: &str) -> Option<std::rc::Rc<PoolMesh>> {
    match pool(ctx,id)? {
        Pool::Shell(shell) => Some(shell),
        Pool::Boxes(_) => None,
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static SHORE_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl PoolMesh {
    // Build a temporary closed surface for force and contact queries. A local voxel
    // replaces the entire received cell, even for a partial refill.
    fn edited_shore(&self, grid: Option<&TerrainGrid>, min: Vector, max: Vector,
        lo: [i32;3], hi: [i32;3]) -> Option<Self> {
        #[cfg(test)]
        SHORE_BUILDS.with(|n| n.set(n.get()+1));
        let mut cells: Vec<_> = self.drains(lo,hi).take(513).collect();
        let mut tiles = Vec::new();
        if let Some(grid) = grid {
            for_each_cell_in_grid_aabb(grid,min,max,|cell,voxel| {
                cells.push(cell);
                if let Some((base,top)) = layer(voxel) {
                    let [x,y,z] = cell.map(|v| f64::from(v)*CELL_SIZE);
                    let a = [x,y+base,z];
                    let b = [x+CELL_SIZE,y+top,z+CELL_SIZE];
                    if (0..3).all(|i| a[i]<max[i] && b[i]>min[i]) {
                        tiles.push((a,b,1.));
                    }
                }
                cells.len() <= 512
            });
        }
        if cells.len()>512 { return None; }
        cells.sort_unstable();
        cells.dedup();
        let center = scale3(add3(min,max),0.5);
        let ext = scale3(sub3(max,min),0.5);
        let local = if self.faces.len()>128 { Some(self.local_shore(center,ext)?) } else { None };
        let cut = local.as_ref().unwrap_or(self).without_edits(&cells)?;
        if tiles.is_empty() { return Some(cut); }
        box_cut::merge_slabs(&mut tiles,1);
        cut.corner_tiles(center,ext,&tiles)
    }

    pub(in crate::rust_host::geometry) fn sweep_edits(&self,ctx: &WorldRef,id: &str,
        low: Vector,high: Vector) -> Vec<[i32;3]> {
        let Some((lo,hi)) = aabb_cell_bounds(low,high) else { return Vec::new() };
        let mut cells: Vec<_> = self.drains(lo,hi).collect();
        with_grid(ctx,id,|grid| {
            if let Some(grid) = grid {
                for_each_cell_in_grid_aabb(grid,low,high,|cell,_| {
                    cells.push(cell);
                    true
                });
            }
        });
        cells.sort_unstable();
        cells.dedup();
        cells
    }

    pub(in crate::rust_host::geometry) fn ray(&self,ctx: &WorldRef,id: &str,o: Vector,d: Vector,
        limit: f64,blocked: Option<&mut bool>,work: &mut usize) -> mlua::Result<Option<(f64,Vector)>> {
        // Clip the ray to each replaced cell, then merge adjacent cuts.
        // A shared face between two empty cells isn't a water surface.
        let end = add3(o,scale3(d,limit));
        let low = std::array::from_fn(|i| o[i].min(end[i])-1e-7);
        let high = std::array::from_fn(|i| o[i].max(end[i])+1e-7);
        let mut cuts = Vec::new();
        let mut visit = |pos: [i32;3]| {
            let (mut near,mut far) = (f64::NEG_INFINITY,f64::INFINITY);
            let (mut enter,mut exit) = ([0.;3],[0.;3]);
            for i in 0..3 {
                let a = f64::from(pos[i])*CELL_SIZE;
                if d[i] == 0. {
                    if o[i] < a || o[i] >= a+CELL_SIZE { return; }
                    continue;
                }
                let t = (a-o[i])/d[i];
                let u = (a+CELL_SIZE-o[i])/d[i];
                let mut normal = [0.;3];
                normal[i] = -d[i].signum();
                if t.min(u)>near { near=t.min(u); enter=normal; }
                if t.max(u)<far { far=t.max(u); exit=normal; }
                if near>=far || near>limit || far<0. { return; }
            }
            cuts.push((near,far,enter,exit));
        };
        if let Some((lo,hi)) = aabb_cell_bounds(low,high) {
            for cell in self.drains(lo,hi) { visit(cell); }
        }
        with_grid(ctx,id,|grid| {
            if let Some(grid) = grid {
                for_each_cell_in_grid_aabb(grid,low,high,|cell,_| { visit(cell); true });
            }
        });
        *work = work.saturating_add(cuts.len()+self.faces.len());
        if *work>1_000_000 { return Err(err("ray query geometry work limit exceeded")); }
        cuts.sort_unstable_by(|a,b| a.0.total_cmp(&b.0));
        let mut count = 0;
        for i in 0..cuts.len() {
            let cut = cuts[i];
            if count>0 && cut.0<=cuts[count-1].1+1e-9 {
                let prev = &mut cuts[count-1];
                if cut.1>prev.1 { prev.1=cut.1; prev.3=cut.3; }
            } else {
                cuts[count]=cut;
                count+=1;
            }
        }
        cuts.truncate(count);
        let masked = |t| {
            let i = cuts.partition_point(|c| c.1<t);
            cuts.get(i).is_some_and(|c| c.0<=t)
        };
        let inside = |p: Vector,work: &mut usize| {
            if (0..3).any(|i| p[i]<self.low[i] || p[i]>self.high[i]) { return Ok(false); }
            mesh_contains(&self.faces,p,work)
        };
        if let Some(flag) = blocked {
            if !masked(0.) && inside(o,work)? { *flag=true; return Ok(None); }
        }
        let mut best = None;
        let mut distance = limit;
        for &[a,b,c] in self.candidates(low,high) {
            if let Some((t,n)) = ray_triangle(o,d,a,b,c,distance) {
                if !masked(t) { distance=t; best=Some((t,n)); }
            }
        }
        for (a,b,enter,exit) in cuts {
            if a>distance { break; }
            for (t,n,side) in [(a,enter,-1.),(b,exit,1.)] {
                if t<0. || t>distance { continue; }
                if inside(add3(o,scale3(d,t+side*1e-7)),work)? { return Ok(Some((t,n))); }
            }
        }
        Ok(best)
    }
}

fn tanks(ctx: &WorldRef, id: &str) -> Option<std::rc::Rc<[Tank]>> {
    match pool(ctx,id)? {
        Pool::Boxes(boxes) => Some(boxes),
        Pool::Shell(_) => None,
    }
}

fn pool(ctx: &WorldRef, id: &str) -> Option<Pool> {
    let w = ctx.borrow();
    if w.nodes.is_materialized(id) {
        let n = w.nodes.get(id)?;
        let data = n.local_overrides.get("CollisionGeometry").or_else(|| n.properties.get("CollisionGeometry"))?;
        if data["kind"] != "triangle_mesh" { return None; }
    }
    // Alternating terrains otherwise rebuild both meshes on every sample.
    // Bound additional entries by both count and geometry size.
    type Cache = (u64, u64, usize, Vec<(String,Option<Pool>)>);
    thread_local! {
        static LAST: RefCell<Option<Cache>> = const { RefCell::new(None) };
    }
    let rev = w.nodes.terrain_epoch();
    LAST.with(|slot| {
        if let Some((uid,epoch,_,entries)) = slot.borrow().as_ref() {
            if *uid==w.uid && *epoch==rev {
                if let Some((_,cached))=entries.iter().find(|(key,_)|key==id) {return cached.clone();}
            }
        }
        let boxes = terrain_geometry(&w, id).ok().and_then(|data| {
            if data["kind"] != "triangle_mesh" || material_value(&data["material"]).ok()? != 2048 {
                return None;
            }
            let shell = FixedGeometry::from_terrain(ctx, id, &data)?;
            if let Some(boxes) = shell_tanks(&shell) {
                Some(Pool::Boxes(boxes.into()))
            } else {
                let mut mesh = PoolMesh::from_shell(&shell)?;
                if let Some(cells) = data.get("__DrainedWaterCells").and_then(Json::as_array) {
                    mesh.drained = cells.iter().take(MAX_TERRAIN_CELLS)
                        .filter_map(|p| serde_json::from_value(p.clone()).ok()).collect();
                    mesh.drained.sort_unstable();
                    mesh.drained.dedup();
                }
                Some(Pool::Shell(mesh.into()))
            }
        });
        let bytes=match &boxes {
            Some(Pool::Boxes(v))=>std::mem::size_of_val(v.as_ref()),
            Some(Pool::Shell(m))=>m.faces.capacity()*std::mem::size_of::<[Vector;3]>()
                +m.drained.capacity()*std::mem::size_of::<[i32;3]>()
                +m.index.capacity()*std::mem::size_of::<PoolBranch>(),
            None=>0,
        };
        let mut cache=slot.borrow_mut();
        let (uid,epoch,total,entries)=cache.get_or_insert_with(||(w.uid,rev,0,Vec::new()));
        if *uid!=w.uid || *epoch!=rev || entries.len()>=8 || *total+bytes>2*1024*1024 {
            entries.clear();
            *total=0;
            *uid=w.uid;
            *epoch=rev;
        }
        entries.push((id.to_owned(),boxes.clone()));
        *total+=bytes;
        boxes
    })
}

// Refine only axes with partial shores. A binary subdivision preserves
// both the original face coordinates and every four-stud edit boundary.
fn editable_pool(
    ctx: &WorldRef, id: &str,
    edits: impl ExactSizeIterator<Item = ([i32; 3], Voxel)>,
) -> mlua::Result<Option<Json>> {
    let Some(boxes) = tanks(ctx, id) else { return Ok(None) };
    let Some(&(mut low, mut high)) = boxes.first() else { return Ok(None) };
    let mut pitch = [CELL_SIZE; 3];
    for &(a,b) in boxes.iter() {
        for i in 0..3 {
            while a[i] % pitch[i] != 0. || b[i] % pitch[i] != 0. {
                if pitch[i] <= CELL_SIZE / 256. { return Ok(None); }
                pitch[i] *= 0.5;
            }
            low[i] = low[i].min(a[i]);
            high[i] = high[i].max(b[i]);
        }
    }
    let indices = |p: [f64;3]| [0,1,2].map(|i| ((p[i]-low[i])/pitch[i]) as usize);
    let dims = indices(high);
    let count = dims.into_iter().fold(1usize,usize::saturating_mul);
    if count == 0 { return Ok(None); }
    let aligned = pitch == [CELL_SIZE; 3];
    let filled = boxes.iter().fold(0usize, |n, &(a,b)| {
        let span = [0,1,2].map(|i| ((b[i]-a[i])/pitch[i]) as usize);
        n.saturating_add(span.into_iter().fold(1usize,usize::saturating_mul))
    });
    if filled > MAX_TERRAIN_CELLS { return Ok(None); }
    let sparse = count > MAX_TERRAIN_CELLS || (aligned && count > filled.saturating_mul(4));
    if sparse {
        // Sparse liquid cells model depth only, not lateral offsets.
        if !aligned { return Ok(None); }
        // Distant pools need storage only for wet cells. Validate the full
        // conversion before replacing the mesh; keep prior sparse overrides.
        if (0..3).any(|i| low[i] < -1e9*CELL_SIZE || high[i] > 1e9*CELL_SIZE) {
            return Ok(None);
        }
    }
    // Both the intermediate conversion and the final edit must fit before
    // publishing either. Dense snapshot water consumes no sparse slots.
    let fits = with_grid(ctx, id, |grid| {
        let existing = grid.map_or(0,TerrainGrid::len);
        let extra = if sparse { filled } else { 0 };
        if existing + extra + edits.len() <= MAX_TERRAIN_CELLS { return true; }
        let in_pool = |pos| sparse && boxes.iter().any(|&tank| overlap(tank,pos) > 0.);
        let shared = if sparse {
            grid.map_or(0, |g| g.cells.keys().filter(|&&pos| in_pool(pos)).count())
        } else { 0 };
        let mut len = existing + extra - shared;
        if len > MAX_TERRAIN_CELLS { return false; }
        for (pos, v) in edits {
            let present = grid.is_some_and(|g| g.cells.contains_key(&pos)) || in_pool(pos);
            len -= usize::from(present);
            len += usize::from(v.material != MATERIAL_AIR && v.occupancy != 0);
        }
        len <= MAX_TERRAIN_CELLS
    });
    if !fits { return Err(err("Terrain sparse voxel cell limit (65536) exceeded")); }
    if sparse {
        mutate_grid(ctx,id,true,|grid| {
            for &(a,b) in boxes.iter() {
                let [xs,ys,zs] = [0,1,2].map(|i| (a[i]/CELL_SIZE) as i32..(b[i]/CELL_SIZE) as i32);
                for x in xs {
                    for y in ys.clone() {
                        for z in zs.clone() {
                            let pos = [x,y,z];
                            if !grid.cells.contains_key(&pos) {
                                grid.set_voxel(pos,MATERIAL_WATER,255)?;
                            }
                        }
                    }
                }
            }
            Ok(())
        })?;
        return Ok(Some(json!({"kind":"voxel_grid","origin":[0,0,0],"cell_size":[4,4,4],
            "dimensions":[1,1,1],"occupancy":[false]})));
    }
    let mut occupied = vec![Json::Bool(false); count];
    for &(a,b) in boxes.iter() {
        let start = indices(a);
        let end = indices(b);
        for x in start[0]..end[0] {
            for y in start[1]..end[1] {
                let row = (x*dims[1]+y)*dims[2];
                occupied[row+start[2]..row+end[2]].fill(Json::Bool(true));
            }
        }
    }
    let mut data = json!({"kind":"voxel_grid","origin":low,"cell_size":pitch,
        "dimensions":dims,"material":MATERIAL_WATER});
    data["occupancy"] = Json::Array(occupied);
    Ok(Some(data))
}

fn overlap((a,b): Tank, cell: [i32;3]) -> f64 {
    let mut volume = 1.;
    for i in 0..3 {
        let low = f64::from(cell[i])*CELL_SIZE;
        let span = b[i].min(low+CELL_SIZE) - a[i].max(low);
        if span <= 0. { return 0.; }
        volume *= span;
    }
    volume
}

fn water_cell(volume: f64) -> Option<Voxel> {
    let amount = (volume * 255. / CELL_SIZE.powi(3)).round() as u8;
    (amount > 0).then(|| Voxel::new(MATERIAL_WATER, amount))
}

// Resolve the source once per read. Sparse edits override the mesh, and
// disjoint portions of a shoreline can occupy the same four-stud cell.
pub(super) fn reader<'a>(
    ctx: &WorldRef, w: &'a world::World, id: &str, grid: Option<&'a TerrainGrid>,
) -> impl Fn([i32;3]) -> Option<Voxel> + 'a {
    let source = Snapshot::read(w, id);
    let pools = if source.is_none() { pool(ctx,id) } else { None };
    move |cell| snapshot::lookup(grid,source.as_ref(),cell).or_else(|| {
        match pools.as_ref()? {
            Pool::Boxes(boxes) => water_cell(boxes.iter().map(|&tank| overlap(tank,cell)).sum()),
            Pool::Shell(shell) => shell.cell(cell),
        }
    })
}

pub(super) fn visit_pools(
    ctx: &WorldRef, id: &str, grid: Option<&TerrainGrid>, min: [i32;3], max: [i32;3],
    mut emit: impl FnMut([i32;3],Voxel) -> mlua::Result<()>,
) -> mlua::Result<()> {
    let Some(source) = pool(ctx,id) else { return Ok(()) };
    let bounds;
    let pools: &[Tank] = match &source {
        Pool::Boxes(boxes) => boxes,
        Pool::Shell(shell) => {
            bounds = [(shell.low,shell.high)];
            &bounds
        }
    };
    let mut partial = HashMap::new();
    let mut budget = snapshot::MAX_INTERSECTIONS;
    for &(a,b) in pools.iter() {
        let ranges = [0,1,2].map(|i| {
            min[i].max((a[i]/CELL_SIZE).floor() as i32)..max[i].min((b[i]/CELL_SIZE).ceil() as i32)
        });
        if ranges.iter().any(|r| r.is_empty()) { continue; }
        let work = ranges.iter().fold(1u64, |n,r| n.saturating_mul((i64::from(r.end)-i64::from(r.start)) as u64));
        budget = budget.checked_sub(work).ok_or_else(||err("Terrain snapshot expansion limit exceeded"))?;
        let [xs,ys,zs] = ranges;
        for x in xs {
            for y in ys.clone() {
                for z in zs.clone() {
                    let pos = [x,y,z];
                    if grid.is_some_and(|g| g.cells.contains_key(&pos)) { continue; }
                    if let Pool::Shell(shell) = &source {
                        let lo = pos.map(|v| f64::from(v)*CELL_SIZE);
                        let faces = shell.candidates(lo,lo.map(|v| v+CELL_SIZE)).count();
                        budget = budget.checked_sub(faces as u64)
                            .ok_or_else(||err("Terrain snapshot expansion limit exceeded"))?;
                        if let Some(voxel) = shell.cell(pos) { emit(pos,voxel)?; }
                        continue;
                    }
                    let volume = overlap((a,b),pos);
                    if volume == CELL_SIZE.powi(3) {
                        emit(pos,Voxel::new(MATERIAL_WATER,255))?;
                    } else {
                        *partial.entry(pos).or_insert(0.) += volume;
                        if partial.len() > MAX_EDIT_SCAN_CELLS as usize {
                            return Err(err("Terrain shoreline expansion limit exceeded"));
                        }
                    }
                }
            }
        }
    }
    for (pos,volume) in partial {
        if let Some(voxel) = water_cell(volume) { emit(pos,voxel)?; }
    }
    Ok(())
}

pub(super) fn mesh_present(ctx: &WorldRef, id: &str) -> bool {
    pool(ctx, id).is_some()
}

pub(super) fn mesh_overlaps(ctx: &WorldRef, id: &str, min: [i32;3], max: [i32;3]) -> bool {
    let intersects = |(low,high): &Tank| {
        (0..3).all(|i| low[i] < f64::from(max[i])*CELL_SIZE && high[i] > f64::from(min[i])*CELL_SIZE)
    };
    match pool(ctx,id) {
        Some(Pool::Boxes(boxes)) => boxes.iter().any(intersects),
        Some(Pool::Shell(shell)) => intersects(&(shell.low,shell.high)),
        None => false,
    }
}

pub(super) fn prepare_edit(
    ctx: &WorldRef, id: &str, edits: impl ExactSizeIterator<Item = ([i32; 3], Voxel)> + Clone,
) -> mlua::Result<bool> {
    if let Some(Pool::Shell(shell)) = pool(ctx,id) {
        // Air edits have no sparse voxel. Retain their footprint with the
        // local geometry override so removing a rock doesn't refill a lake.
        let occupied = |v: Voxel| v.material != MATERIAL_AIR && v.occupancy != 0;
        let mut drained = shell.drained.clone();
        for (pos,v) in edits.clone() {
            if !occupied(v) && shell.cell(pos).is_some() { drained.push(pos); }
        }
        if drained.len() != shell.drained.len() {
            drained.sort_unstable();
            drained.dedup();
            let count = with_grid(ctx,id,|grid| {
                let mut n = grid.map_or(0,TerrainGrid::len);
                for (pos,v) in edits.clone() {
                    n -= usize::from(grid.is_some_and(|g| g.cells.contains_key(&pos)));
                    n += usize::from(occupied(v));
                }
                n
            });
            if count > MAX_TERRAIN_CELLS || drained.len() > MAX_TERRAIN_CELLS {
                return Err(err("Terrain sparse voxel cell limit (65536) exceeded"));
            }
            let mut data = terrain_geometry(&ctx.borrow(),id)?.into_owned();
            data["__DrainedWaterCells"] = json!(drained);
            world::set_engine_property(ctx,id,"CollisionGeometry",data,None)?;
            ctx.borrow_mut().nodes.note_terrain_edit(id);
        }
        return Ok(false);
    }
    let (data, absorbed) = match editable_pool(ctx, id, edits.clone())? {
        Some(data) => (Some(data), false),
        None => match large::refill(ctx, id, edits.clone()) {
            Some(data) => (Some(data), true),
            None => (large::subtract(ctx, id, edits)?, false),
        },
    };
    if let Some(data) = data {
        world::set_engine_property(ctx, id, "CollisionGeometry", data, None)?;
        ctx.borrow_mut().nodes.note_terrain_edit(id);
    }
    Ok(absorbed)
}

pub(crate) fn present(ctx: &WorldRef, id: &str) -> bool {
    if with_grid(ctx, id, |grid| grid.is_some_and(|g| g.water.liquid > 0)) {
        return true;
    }
    let w = ctx.borrow();
    let Some(lake) = Snapshot::water(&w, id) else {
        return pool(ctx, id).is_some();
    };
    // Avoid rescanning a dry snapshot on every frame.
    thread_local! {
        static LAST: RefCell<Option<(u64,String,u64,bool)>> = const { RefCell::new(None) };
    }
    // Host writes can replace CollisionGeometry without a property revision.
    let rev = w.nodes.terrain_epoch();
    LAST.with(|last| {
        let mut last = last.borrow_mut();
        if let Some((uid, key, r, wet)) = last.as_ref() {
            if *uid == w.uid && key == id && *r == rev {
                return *wet;
            }
        }
        let wet = (0..lake.grid.occupancy.len()).any(|i| lake.wet(i));
        *last = Some((w.uid, id.to_owned(), rev, wet));
        wet
    })
}

pub(crate) fn only_water(ctx: &WorldRef, id: &str) -> bool {
    with_grid(ctx, id, |grid| {
        // Snapshot solids already have their own static colliders.
        grid.is_none_or(|g| g.water.only_water(g.len()))
    })
}

#[derive(Default, Debug)]
pub(crate) struct Immersion {
    /// World-space angular momentum per unit wet volume about the wet center.
    pub spin_load: Option<[f64; 3]>,
    pub clip_plane: Option<([f64; 3], f64)>,
    pub shape_clipped: bool,
    pub fraction: f64,
    /// Loss in immersed fraction per stud of upward travel.
    pub gradient: f64,
    pub center: [f64; 3],
    pub touches: bool,
    pub submerged: bool,
}

// Approximate the two channels by horizontal slabs. Solid comes first;
// liquid cannot fill more than the free space left by a mixed voxel.
pub(super) fn layer(voxel: Voxel) -> Option<(f64, f64)> {
    let (base, amount) = if voxel.material == MATERIAL_WATER {
        (0, voxel.occupancy)
    } else {
        (voxel.occupancy, voxel.liquid.min(255 - voxel.occupancy))
    };
    let unit = CELL_SIZE / 255.;
    (amount != 0).then_some((f64::from(base) * unit, f64::from(base + amount) * unit))
}

// Walk each equal-height Z run once, from its first cell. Bound both
// scratch space and the retained result; memoize fragmented grids too.
fn local_slabs(grid: &TerrainGrid) -> Option<std::rc::Rc<[box_cut::Slab]>> {
    grid.water.slabs.get_or_init(|| {
        let runs = local_runs(grid, |_, _| true)?;
        if runs.len() > 512 { return None; }
        // A complete grid supersedes all previously cached footprints.
        grid.water.disks.borrow_mut().clear();
        Some(runs.into())
    }).clone()
}

fn local_runs(grid: &TerrainGrid, include: impl Fn(&mut Vector, &mut Vector) -> bool) -> Option<Vec<box_cut::Slab>> {
    grid_runs(grid, layer, include)
}

fn grid_runs(grid: &TerrainGrid, interval: impl Fn(Voxel) -> Option<(f64,f64)>,
    include: impl Fn(&mut Vector, &mut Vector) -> bool) -> Option<Vec<box_cut::Slab>> {
    let mut runs = Vec::new();
    for (&[x, y, z], &voxel) in &grid.cells {
        let Some((base, top)) = interval(voxel) else { continue };
        let same = |k| grid.cells.get(&[x, y, k]).copied().and_then(&interval) == Some((base, top));
        if z.checked_sub(1).is_some_and(same) { continue; }
        let mut end = z;
        while let Some(next) = end.checked_add(1).filter(|&k| same(k)) {
            end = next;
        }
        let [a, b, c] = [x, y, z].map(|v| f64::from(v) * CELL_SIZE);
        let mut low = [a, b + base, c];
        let mut high = [a + CELL_SIZE, b + top, (f64::from(end) + 1.) * CELL_SIZE];
        if !include(&mut low, &mut high) { continue; }
        if runs.len() == 8192 { return None; }
        runs.push((low, high, 1.));
    }
    box_cut::merge_slabs(&mut runs, 1);
    Some(runs)
}

// Dense regions are visited in XYZ order, so coalesce wet rows in one
// pass without probing neighboring cells. Sparse grids visit hash entries
// out of order; use the ordinary run finder there, skipping distant rows.
fn mesh_grid_runs(grid: &TerrainGrid, low: Vector, high: Vector) -> Option<Vec<box_cut::Slab>> {
    let (lo, hi) = aabb_cell_bounds(low, high)?;
    let volume = (0..3).map(|i| {
        let start = lo[i].max(grid.bounds_min[i]) as i64;
        let end = hi[i].min(grid.bounds_max[i]) as i64;
        (end-start+1).max(0) as u128
    }).product::<u128>();
    if volume > grid.len() as u128 {
        return local_runs(grid, |a,b| (0..3).all(|i| b[i]>=low[i] && a[i]<=high[i]));
    }
    let mut runs: Vec<box_cut::Slab> = Vec::new();
    for_each_cell_in_grid_aabb(grid, low, high, |cell, voxel| {
        let Some((base, top)) = layer(voxel) else { return true };
        let [x,y,z] = cell.map(|c| f64::from(c)*CELL_SIZE);
        if let Some((a,b,_)) = runs.last_mut() {
            if a[0]==x && a[1]==y+base && b[1]==y+top && b[2]==z {
                b[2]+=CELL_SIZE;
                return true;
            }
        }
        runs.push(([x,y+base,z],[x+CELL_SIZE,y+top,z+CELL_SIZE],1.));
        runs.len()<=8192
    });
    if runs.len()>8192 { return None; }
    box_cut::merge_slabs(&mut runs,1);
    Some(runs)
}

// A distant edit invalidates the whole grid but leaves covered disks
// valid. Check them before paying for another whole-grid scan.
fn disk_slabs(grid: &TerrainGrid, min: Vector, max: Vector) -> Option<std::rc::Rc<[box_cut::Slab]>> {
    if let Some(Some(slabs)) = grid.water.slabs.get() {
        return Some(slabs.clone());
    }
    let center = [(min[0]+max[0])*0.5, (min[2]+max[2])*0.5];
    let radius = (max[0]-min[0]).max(max[2]-min[2])*0.5 + 1e-7;
    let bottom = min[1] - 1e-7;
    let top = max[1] + CELL_SIZE + 1e-7;
    let mut cache = grid.water.disks.borrow_mut();
    if let Some(hit) = cache.iter().rposition(|old| {
        if old.slabs.is_some() {
            let clearance = old.radius - radius;
            let dx = center[0] - old.center[0];
            let dz = center[1] - old.center[1];
            bottom >= old.bottom && top <= old.top && clearance >= 0.
                && dx*dx + dz*dz <= clearance*clearance
        } else {
            old.center == center && old.radius == radius && old.bottom == bottom && old.top == top
        }
    }) {
        cache[hit..].rotate_left(1);
        return cache.last().unwrap().slabs.clone();
    }
    drop(cache);
    if let Some(slabs) = local_slabs(grid) {
        return Some(slabs);
    }
    // Cache nearby cells too, but still clip against the exact current
    // body at use time. Never let padding alone exhaust the slab budget.
    let collect = |margin: f64| local_runs(grid, |a,b| {
        if b[1] < bottom - margin || a[1] > top + margin { return false; }
        let dx = (a[0]-center[0]).max(center[0]-b[0]).max(0.);
        let dz = (a[2]-center[1]).max(center[1]-b[2]).max(0.);
        let rr = (radius + margin).powi(2);
        if dx*dx + dz*dz > rr { return false; }
        // Trim ragged ends outside the disk to whole cell boundaries.
        // Otherwise differences beyond the rim prevent adjacent rows
        // from merging and a flat pool consumes hundreds of slots.
        let reach = (rr - dx*dx).max(0.).sqrt();
        a[2] = a[2].max(((center[1] - reach) / CELL_SIZE).floor() * CELL_SIZE);
        b[2] = b[2].min(((center[1] + reach) / CELL_SIZE).ceil() * CELL_SIZE);
        b[2] > a[2]
    }).filter(|runs| runs.len() <= 512);
    let mut margin = CELL_SIZE * 0.25;
    let slabs: Option<std::rc::Rc<[box_cut::Slab]>> = collect(margin).or_else(|| {
        margin = 0.;
        collect(0.)
    }).map(std::rc::Rc::from);
    // Keep recently used regions at the end. Even empty and failed
    // queries consume an entry, and all bodies share one slab budget.
    let mut remaining = 512 - slabs.as_ref().map_or(0, |s| s.len());
    let mut cache = grid.water.disks.borrow_mut();
    let mut keep = 0;
    for region in cache.iter().rev().take(7) {
        let count = region.slabs.as_ref().map_or(0, |s| s.len());
        if count > remaining { break; }
        remaining -= count;
        keep += 1;
    }
    let drop_count = cache.len() - keep;
    cache.drain(..drop_count);
    cache.push(DiskRegion {
        center, radius: radius + margin, bottom: bottom - margin, top: top + margin, slabs: slabs.clone(),
    });
    slabs
}

#[test]
#[ignore = "manual CPU benchmark"]
fn measure_uniform_shoreline_queries() {
    let points=vec![[-4.,0.,0.],[4.,0.,0.],[4.,8.,0.],[-4.,0.,8.],[4.,0.,8.],[4.,8.,8.]];
    let shell=FixedGeometry::from_received_points(points,&json!({
        "triangles":[[0,2,1],[3,4,5],[0,1,4],[0,4,3],[1,2,5],[1,5,4],[2,0,3],[2,3,5]]
    })).unwrap();
    let pool=PoolMesh::from_shell(&shell).unwrap();
    let grid=Default::default();
    for (center,expected) in [([2.,2.,4.],1.),([-2.,6.,4.],0.)] {
        for _ in 0..3 {
            let start=std::time::Instant::now();
            for _ in 0..200 {
                let wet=pool.owned(&grid,2,std::hint::black_box(center),&IDENTITY_ROT,[2.;3],
                    None,Some([1.;3])).unwrap_or_default();
                assert!((wet.fraction-expected).abs()<1e-6,"{wet:?}");
                std::hint::black_box(wet);
            }
            eprintln!("uniform {expected}: {:?}/query",start.elapsed()/200);
        }
    }
}

#[test]
fn curved_water_index_matches_full_scan() {
    let n = 256;
    let step = std::f64::consts::TAU / n as f64;
    let mut points = Vec::new();
    let mut triangles = Vec::new();
    for z in [-4.,4.] {
        for i in 0..n {
            let (s,c) = (i as f64 * step).sin_cos();
            points.push([10.*c,10.*s,z]);
        }
        // Cap centers follow both rings.
    }
    points.extend([[0.,0.,-4.],[0.,0.,4.]]);
    for i in 0..n {
        let j = (i+1)%n;
        triangles.extend([[i,j,j+n],[i,j+n,i+n],[2*n,j,i],[2*n+1,i+n,j+n]]);
    }
    let shell = FixedGeometry::from_received_points(points,&json!({"triangles":triangles})).unwrap();
    let mut pool = PoolMesh::from_shell(&shell).unwrap();
    let full = pool.fraction([-10.,-10.,-4.],[10.,10.,4.]);
    assert!((full - n as f64 * step.sin()/8.).abs() < 1e-10);
    assert!((pool.fraction([-1.;3],[1.;3])-1.).abs() < 1e-10);
    assert_eq!(pool.fraction([9.,9.,0.],[10.,10.,1.]),0.);
    let count = pool.candidates([8.,0.,0.],[8.5,1.,1.]).count();
    assert!(count > 0 && count < pool.faces.len()/4, "{count}");
    let mut index = Vec::new();
    for x in -11..=10 {
        for y in -11..=10 {
            let lo = [x as f64,y as f64,-5.];
            let hi = [lo[0]+1.7,lo[1]+2.3,2.];
            let indexed = pool.fraction(lo,hi);
            std::mem::swap(&mut index,&mut pool.index);
            let reference = pool.fraction(lo,hi);
            std::mem::swap(&mut index,&mut pool.index);
            assert!((indexed-reference).abs() < 1e-10, "{lo:?}");
        }
    }
}

#[test]
fn water_edits_only_retire_intersecting_cached_regions() {
    use std::rc::Rc;
    let mut grid = TerrainGrid::default();
    // Force the regional path with disjoint water cells outside the test area.
    for x in 100..613 {
        grid.set_voxel([2*x, 1, 0], MATERIAL_WATER, 255).unwrap();
    }
    for x in [-32, 0, 32] {
        grid.set_voxel([x, 1, 0], MATERIAL_WATER, 255).unwrap();
    }
    let sample = |g: &TerrainGrid, x: f64| disk_slabs(g, [x-44.,0.,-44.], [x+44.,32.,44.]).unwrap();
    let centers = [-128., 0., 128.];
    let initial = centers.map(|x| sample(&grid,x));
    grid.set_voxel([0, 1, 0], MATERIAL_WATER, 128).unwrap();
    for (i, x) in centers.iter().enumerate() {
        let current = sample(&grid, *x);
        assert_eq!(Rc::ptr_eq(&initial[i], &current), i != 1, "region {i}");
    }
    let middle = sample(&grid, 0.);
    grid.set_voxel([0, 1, 0], MATERIAL_WATER, 128).unwrap();
    grid.set_voxel([0, 11, 0], MATERIAL_WATER, 255).unwrap();
    grid.set_voxel([10, 1, 10], MATERIAL_WATER, 255).unwrap();
    assert!(Rc::ptr_eq(&middle, &sample(&grid, 0.)));
    // The cached margin and overhead are part of the coverage guarantee.
    grid.set_voxel([11, 8, 0], MATERIAL_WATER, 255).unwrap();
    assert!(!Rc::ptr_eq(&middle, &sample(&grid, 0.)));
}

#[test]
fn dry_override_changes_invalidate_the_mask_but_not_liquid_runs() {
    let mut grid = TerrainGrid::default();
    let cell = [1,2,3];
    grid.set_voxel(cell,256,255).unwrap();
    let dry = local_slabs(&grid).unwrap();
    let runs = grid_runs(&grid, |_| Some((0.,CELL_SIZE)), |_,_| true).unwrap();
    assert_eq!(runs.len(),1);
    grid.water.overrides.set(Some(runs.into_boxed_slice())).unwrap();
    grid.set_voxel(cell,MATERIAL_AIR,0).unwrap();
    assert!(grid.water.overrides.get().is_none());
    assert!(std::rc::Rc::ptr_eq(&dry,&local_slabs(&grid).unwrap()));
}

#[test]
fn separate_moving_bodies_share_a_bounded_water_cache() {
    use std::rc::Rc;
    let mut grid = TerrainGrid::default();
    for center in [-32, 0, 32] {
        for x in -16..16 {
            for y in 0..9 {
                for z in -16..16 {
                    if (x+y+z)%2 == 0 || x*x+z*z < 13*13 {
                        grid.set_voxel([center+x,y,z], MATERIAL_WATER, 255).unwrap();
                    }
                }
            }
        }
    }
    assert!(local_slabs(&grid).is_none());
    let sample = |x: f64| disk_slabs(&grid, [x-44.,0.,-44.], [x+44.,32.,44.]).unwrap();
    let centers = [-128., 0., 128.];
    let initial = centers.map(sample);
    for frame in 1..=60 {
        for (i, x) in centers.iter().enumerate() {
            let moved = sample(x + frame as f64 / 80.);
            assert!(Rc::ptr_eq(&initial[i], &moved), "body {i} rebuilt at frame {frame}");
        }
    }
    for x in 1..=12 {
        sample(f64::from(x) * 512.);
        let cached = grid.water.disks.borrow();
        assert!(cached.len() <= 8);
        assert!(cached.iter().filter_map(|r| r.slabs.as_ref()).map(|s| s.len()).sum::<usize>() <= 512);
    }
    assert!(!Rc::ptr_eq(&initial[0], &sample(centers[0])));
}

#[test]
fn moving_disk_reuses_covered_water_and_refreshes_on_exit_or_edit() {
    use std::rc::Rc;
    let mut grid = TerrainGrid::default();
    for x in -16..16 {
        for y in 0..9 {
            for z in -16..16 {
                if (x+y+z)%2 == 0 || x*x+z*z < 13*13 {
                    grid.set_voxel([x,y,z], MATERIAL_WATER, 255).unwrap();
                }
            }
        }
    }
    assert!(local_slabs(&grid).is_none());
    let sample = |grid: &TerrainGrid, dx, dy, dz| disk_slabs(grid,
        [dx-44., dy, dz-44.], [dx+44., dy+32., dz+44.]).unwrap();
    let first = sample(&grid, 0., 0., 0.);
    grid.set_voxel([100,1,0], MATERIAL_WATER, 255).unwrap();
    assert!(grid.water.slabs.get().is_none());
    for frame in 1..=60 {
        let t = frame as f64 / 60.;
        let moved = sample(&grid, 0.6*t, -0.5*t, 0.4*t);
        assert!(Rc::ptr_eq(&first, &moved), "rebuilt at frame {frame}");
    }
    assert!(grid.water.slabs.get().is_none(), "distant edit forced a full scan");
    let outside = sample(&grid, 5., 0., 0.);
    assert!(grid.water.slabs.get().is_some());
    assert!(!Rc::ptr_eq(&first, &outside));
    grid.set_voxel([0,1,0], MATERIAL_AIR, 0).unwrap();
    let edited = sample(&grid, 5., 0., 0.);
    assert!(!Rc::ptr_eq(&outside, &edited));
    assert!(!edited.iter().any(|(lo,hi,_)| (0..3).all(|i| {
        let point = [2.,6.,2.][i];
        lo[i] <= point && point < hi[i]
    })));
}

// The sensor includes a touching face and needs a whole voxel above the
// body. The solver needs only volume and first moments, even at the surface.
pub(crate) fn sample(
    ctx: &WorldRef,
    id: &str,
    min: [f64; 3],
    max: [f64; 3],
    sensor: bool,
) -> Immersion {
    sample_bounds(ctx, id, min, max, sensor, None, None, None, None, None, None)
}

pub(crate) fn slab(start:[i32;3],end:[i32;3],[base,top]:[u8;2])->([f64;3],[f64;3]) {
    let mut a=start.map(|v|f64::from(v)*CELL_SIZE);
    let mut b=end.map(|v|(f64::from(v)+1.)*CELL_SIZE);
    a[1]+=f64::from(base)*CELL_SIZE/255.;
    b[1]-=f64::from(255-top)*CELL_SIZE/255.;
    (a,b)
}

pub(crate) fn received_mesh(grid:&crate::save_game::terrain::Liquid,
    mesh:&crate::rust_host::geometry::FixedGeometry,center:[f64;3],
    rotation:&[f64;9],size:[f64;3],omega:Option<Vector>)->Option<Immersion> {
    let axes=axes_rot(rotation);
    let ext=std::array::from_fn(|i| (0..3).map(|k|axes[k][i].abs()*size[k]*0.5).sum());
    let min=sub3(center,ext);
    let max=add3(center,ext);
    if !grid.may_overlap(min,max) {return Some(Immersion::default());}
    let (lo,hi)=aabb_cell_bounds(min,max)?;
    let faces=mesh.water_faces()?;
    let rotate=|v:[f64;3]|std::array::from_fn(|i|(0..3).map(|k|axes[k][i]*v[k]).sum());
    let triangles = || faces.iter().map(|t|Some(t.map(rotate)));
    let mut truncated = false;
    let result=box_cut::integrate_complete(center,triangles(),omega,|add| {
        truncated = !grid.visit(lo,hi,box_cut::slab_budget(faces.len()),|start,end,levels| {
            let (a,b)=slab(start,end,levels);
            add(a,b,1.);
        });
        (!truncated).then_some(())
    });
    if !truncated { return result; }
    // Discard the partial walk. Preserve the actual hull and all vertical
    // gaps when the horizontal samples fit the mesh's clipping budget.
    let layers = i64::from(hi[1])-i64::from(lo[1])+1;
    let span = scale3(ext,2./N as f64);
    box_cut::integrate_complete(center,triangles(),omega,|add| {
        sampled_layers(grid,min,span,lo[1],layers,|a,b| add(a,b,1.))
    })
}

pub(crate) fn received(grid:&crate::save_game::terrain::Liquid, shape:u8, center:[f64;3],
    rotation:&[f64;9], size:[f64;3]) -> Immersion {
    received_with_budget(grid,shape,center,rotation,size,16384,None)
}

pub(crate) fn received_with_budget(grid:&crate::save_game::terrain::Liquid, shape:u8, center:[f64;3],
    rotation:&[f64;9], size:[f64;3], aligned_budget:usize, omega:Option<Vector>) -> Immersion {
    received_with_limits(grid, shape, center, rotation, size, aligned_budget, 512, omega)
}

pub(crate) fn received_with_limits(grid:&crate::save_game::terrain::Liquid, shape:u8, center:[f64;3],
    rotation:&[f64;9], size:[f64;3], aligned_budget:usize, cut_budget:usize, omega:Option<Vector>) -> Immersion {
    let mut half=size.map(|v|v*0.5);
    if shape==0 { half=[half[0].min(half[1]).min(half[2]);3]; }
    if shape==2 { half[1]=half[1].min(half[2]); half[2]=half[1]; }
    let mut axes=axes_rot(rotation);
    // A received f32 cosine can round to one while the transverse
    // components still move the rim across a water boundary. Snap only
    // quarter-turn noise, and use the same axle for bounds and clipping.
    let cylinder_axis = if shape == 2 {
        let axis = axes[0];
        let cardinal = (0..3).find(|&i| (axis[i].abs()-1.).abs() < 1e-12
            && axis[(i+1)%3].abs() < 1e-7 && axis[(i+2)%3].abs() < 1e-7);
        if let Some(i) = cardinal {
            axes[0] = [0.; 3];
            axes[0][i] = axis[i].signum();
        } else {
            let norm = dot3(axis, axis).sqrt();
            if norm > 0. { axes[0] = scale3(axis, norm.recip()); }
        }
        cardinal
    } else { None };
    let body=box_cut::Bounds {shape,center,axes,half};
    // The fallback grid must not rotate or grow with a sphere's spin
    // or a cylinder's roll. Project the disk perpendicular to its axis.
    let ext:[f64;3]=match shape {
        5=>capsule::extents(axes,half),
        0=>half,
        2=>std::array::from_fn(|i| half[0]*axes[0][i].abs()
            + half[1]*axes[0][(i+1)%3].hypot(axes[0][(i+2)%3])),
        _=>std::array::from_fn(|i| (0..3).map(|k|axes[k][i].abs()*half[k]).sum()),
    };
    let Some((lo,hi))=aabb_cell_bounds(sub3(center,ext),add3(center,ext)) else { return Immersion::default() };
    let cuts=|| {
        let mut ball=sphere::Cut::default();
        ball.omega=omega;
        (ball,CylinderCut{omega,..Default::default()},box_cut::Cut::with_spin(omega))
    };
    let (mut ball,mut drum,mut poly)=cuts();
    // Direct interval overlap is cheap enough to handle fragmented shores
    // well beyond the polygon clipping budget. Include quarter turns.
    let aligned=shape==1 && axes.iter().all(|axis|
        axis.iter().filter(|&&v|v.abs()>1e-12).count()==1);
    let budget=if aligned {aligned_budget} else {cut_budget};
    // A cylinder aligned with a world axis has a constant disk section.
    // Use the same analytic cut as terrain brushes, even while rolling.
    let disk=cylinder_axis.map(|axis|(axis,scale3(ext,2.)));
    let add=|ball:&mut sphere::Cut,drum:&mut CylinderCut,poly:&mut box_cut::Cut,a,b| {
        match shape {
            0=>ball.add(center,half[0],a,b,1.),
            5=>capsule::add(drum,body,a,b,1.),
            1 if aligned=>poly.add_aligned(center,ext,a,b,1.),
            2=>if let Some((axis,span))=disk {
                drum.add(axis,center,span,a,b,1.);
            } else {tilted::add(drum,body,a,b,1.)},
            _=>poly.add(body,a,b,1.),
        }
    };
    let exact=grid.visit(lo,hi,budget,|start,end,levels| {
        let (a,b)=slab(start,end,levels);
        add(&mut ball,&mut drum,&mut poly,a,b);
    });
    if !exact {
        // Replace, never append to, the incomplete integral. Keep exact
        // vertical slab boundaries for thin platforms spanning many cells.
        (ball,drum,poly)=cuts();
        let min=sub3(center,ext);
        let max=add3(center,ext);
        // Keep horizontal resolution at shorelines. Within each of the
        // eight vertical bins integrate actual liquid intervals. Shapes with
        // a constant horizontal section can share one cut across all layers.
        let upright = matches!(disk, Some((1, _)));
        // A single interval (including a thin surface) remains exact.
        let span=scale3(ext,2./N as f64);
        let layers=i64::from(hi[1])-i64::from(lo[1])+1;
        if !aligned && disk.is_none()
            && sampled_layers(grid, min, span, lo[1], layers,
                |a,b| add(&mut ball,&mut drum,&mut poly,a,b)).is_some()
        {
            return match shape {
                0=>ball.finish(center,half[0]),
                2|5=>drum.finish(center),
                _=>poly.finish(body),
            };
        }
        if let Some((axis @ (0 | 2), size)) = disk {
            // Merge equal samples along the barrel, not across heights:
            // separated horizontal strips have different chords and moments.
            let mut strips = CylinderCut { omega, ..Default::default() };
            if strips.horizontal_layers(grid, axis, center, size, min, span, lo[1], layers) {
                return strips.finish(center);
            }
        }
        let bins=layers.min(N as i64);
        for ix in 0..N { for iz in 0..N {
            let x=min[0]+ix as f64*span[0];
            let z=min[2]+iz as f64*span[2];
            let cx=((x+0.5*span[0])/CELL_SIZE).floor() as i32;
            let cz=((z+0.5*span[2])/CELL_SIZE).floor() as i32;
            let mut column = box_cut::Column::default();
            for iy in 0..bins {
                let start=i64::from(lo[1])+iy*layers/bins;
                let end=i64::from(lo[1])+(iy+1)*layers/bins;
                let mut depth=0.;
                let mut moment=0.;
                // Bound lookup work even for extreme dimensions. For bins
                // taller than 64 cells, sample occupancy rather than a point.
                let samples=(end-start).min(64);
                for j in 0..samples {
                    let first=start+j*(end-start)/samples;
                    let last=start+(j+1)*(end-start)/samples;
                    let cy=(first+last-1).div_euclid(2) as i32;
                    let Some([base,top])=grid.cell([cx,cy,cz]) else {continue};
                    let level=|v:u8| (first as f64+(last-first) as f64*f64::from(v)/255.)*CELL_SIZE;
                    let low=level(base).max(min[1]);
                    let high=level(top).min(max[1]);
                    if high>low {
                        if aligned || upright {
                            column.include(low, high, center[1], min[1], max[1], omega.is_some());
                            continue;
                        }
                        depth+=high-low;
                        moment+=(high-low)*((low-center[1])+(high-center[1]))*0.5;
                    }
                }
                if depth<=0. {continue;}
                let mid=center[1]+moment/depth;
                let a=[x,mid-depth*0.5,z];
                let b=[x+span[0],mid+depth*0.5,z+span[2]];
                add(&mut ball,&mut drum,&mut poly,a,b);
            }
            if aligned || upright {
                let mid = [
                    (ix as f64 + 0.5) * span[0] - ext[0],
                    (iz as f64 + 0.5) * span[2] - ext[2],
                ];
                if aligned {
                    poly.add_column(column, span, mid);
                } else {
                    drum.add_column(column, span, mid, ext);
                }
            }
        }}
    }
    match shape {
        0=>ball.finish(center,half[0]),
        2|5=>drum.finish(center),
        _=>poly.finish(body),
    }
}

// Keep the vertical gaps between wet sections. Merge equal horizontal
// samples into rectangles first so fragmented shores can fall back to
// bins without spending another full budget on shape intersections.
fn sampled_layers(grid: &crate::save_game::terrain::Liquid, min: Vector, span: Vector,
    bottom: i32, layers: i64, mut add: impl FnMut(Vector,Vector)) -> Option<()> {
    if layers > (N*N) as i64 { return None; }
    let samples = |dim: usize| -> [i32; N] {
        std::array::from_fn(|i| ((min[dim] + (i as f64 + 0.5)*span[dim])/CELL_SIZE).floor() as i32)
    };
    let xs = samples(0);
    let zs = samples(2);
    let mut cuts = [[0u8; 7]; N*N*N];
    let mut count = 0;
    for k in 0..layers {
        let mut rows = zs.map(|z| xs.map(|x| grid.cell([x, bottom+k as i32, z])));
        for z in 0..N {
            for x in 0..N {
                let Some(pair) = rows[z][x] else { continue };
                let mut end = x+1;
                while end < N && rows[z][end] == Some(pair) { end += 1; }
                let mut back = z;
                while back < N && rows[back][x..end].iter().all(|&v| v == Some(pair)) {
                    rows[back][x..end].fill(None);
                    back += 1;
                }
                *cuts.get_mut(count)? = [x as u8,end as u8,z as u8,back as u8,k as u8,pair[0],pair[1]];
                count += 1;
            }
        }
    }
    for &[x,end,z,back,k,base,top] in &cuts[..count] {
        let level = |v: u8| (f64::from(bottom)+f64::from(k)+f64::from(v)/255.)*CELL_SIZE;
        let point = |i: u8, j: u8, y| [min[0]+f64::from(i)*span[0],y,min[2]+f64::from(j)*span[2]];
        add(point(x,z,level(base)),point(end,back,level(top)));
    }
    Some(())
}

// A four-stud edit can refine the entire snapshot. Scan contiguous rows
// without allocating a box for every refined voxel. Bound fragmentation
// independently of the scan so noisy terrain can still fall back.
fn water_runs(
    lake: &Snapshot,
    [xs, ys, zs]: [std::ops::Range<usize>; 3],
) -> Option<Vec<box_cut::Slab>> {
    let g = &lake.grid;
    let corner = |p: [usize; 3]| {
        std::array::from_fn(|i| g.origin[i] + p[i] as f64 * g.cell_size[i])
    };
    let mut runs: Vec<box_cut::Slab> = Vec::new();
    for x in xs {
        for y in ys.clone() {
            let row = (x * g.shape[1] + y) * g.shape[2];
            let mut z = zs.start;
            while z < zs.end {
                if !lake.wet(row + z) {
                    z += 1;
                    continue;
                }
                let start = z;
                z += 1;
                while z < zs.end && lake.wet(row + z) {
                    z += 1;
                }
                let low = corner([x, y, start]);
                let high = corner([x + 1, y + 1, z]);
                // Collapse continuous columns as we scan. A solid lake
                // should not spend one fragment per row before clipping.
                if let Some((a,b,_)) = runs.last_mut() {
                    if a[0] == low[0] && b[0] == high[0] && b[1] == low[1]
                        && a[2] == low[2] && b[2] == high[2] {
                        b[1] = high[1];
                        continue;
                    }
                }
                if runs.len() == 8192 {
                    // Parallel channels and single-layer lakes can also
                    // coalesce across X. Bound repeated sorts on noisy grids.
                    box_cut::merge_slabs(&mut runs, 1);
                    if runs.len() > 7168 { return None; }
                }
                runs.push((low,high,1.));
            }
        }
    }
    Some(runs)
}

fn tank_slabs(boxes: &[Tank], low: Vector, high: Vector) -> Vec<box_cut::Slab> {
    boxes.iter().copied().filter(|(a,b)|
        (0..3).all(|i| a[i]<high[i] && b[i]>low[i])).map(|(a,b)| (a,b,1.)).collect()
}

// Resolve edits within each terrain before combining terrains: a dry edit
// in one grid must not drain another grid sharing the same world cells.
fn pool_slabs(ctx:&WorldRef,id:&str,low:Vector,high:Vector,
    shells:&mut Vec<std::rc::Rc<PoolMesh>>)->Option<Vec<box_cut::Slab>> {
    let w=ctx.borrow();
    let source=if let Some(lake)=Snapshot::water(&w,id) {
        let ranges=lake.range(low,high);
        if ranges.iter().map(|r|r.len()).product::<usize>()>262144 {return None;}
        water_runs(&lake,ranges)?
    } else {
        match pool(ctx,id) {
            Some(Pool::Boxes(boxes))=>tank_slabs(&boxes,low,high),
            Some(Pool::Shell(shell)) if shell.overlaps(low,high)=>{
                let edits=shell.sweep_edits(ctx,id,low,high);
                if edits.is_empty() {
                    shells.push(shell);
                } else {
                    let cut=shell.without_edits(&edits)?;
                    if !cut.faces.is_empty() {shells.push(cut.into());}
                }
                Vec::new()
            }
            _=>Vec::new(),
        }
    };
    with_grid(ctx,id,|grid| apply_water_edits(source,grid,low,high))
}

// A single lake and a union of lakes must apply the same replacement
// masks, including large fills that span many more cells than slabs.
fn apply_water_edits(source: Vec<box_cut::Slab>, grid: Option<&TerrainGrid>,
    low: Vector, high: Vector) -> Option<Vec<box_cut::Slab>> {
    let Some(grid) = grid else {
        let mut runs = source;
        box_cut::merge_slabs(&mut runs,1);
        return Some(runs);
    };
    let mut edits=Vec::new();
    let mut liquid=Vec::new();
    // With no snapshot slabs to subtract, only the final liquid
    // matters. Reuse the grid's edit-invalidated runs, but never
    // scan a whole large grid just for a small, cold query.
    let cached = |slabs: &[box_cut::Slab]| slabs.iter().copied()
        .filter(|(a,b,_)| (0..3).all(|i| a[i]<high[i] && b[i]>low[i]))
        .collect::<Vec<_>>();
    if source.is_empty() {
        if let Some(Some(slabs)) = grid.water.slabs.get() {
            return Some(cached(slabs));
        }
    } else if let (Some(Some(mask)),Some(Some(slabs))) =
        (grid.water.overrides.get(),grid.water.slabs.get()) {
        return box_cut::replace_slabs(source,cached(mask),cached(slabs));
    }
    for_each_cell_in_grid_aabb(grid,low,high,|cell,voxel|{
        let a=cell.map(|n|f64::from(n)*CELL_SIZE);
        if !source.is_empty() {
            edits.push((a,a.map(|v|v+CELL_SIZE),1.));
        }
        if let Some((base,top))=layer(voxel) {
            let [x,y,z]=a;
            liquid.push(([x,y+base,z],[x+CELL_SIZE,y+top,z+CELL_SIZE],1.));
        }
        edits.len().max(liquid.len())<=4096
    });
    if edits.len()>4096 {
        // All edits replace the entire received cell, even when
        // only part of it contains liquid. Merge the replacement
        // mask separately so dry solids still displace old water.
        drop(edits);
        drop(liquid);
        let overlaps = |a:&mut Vector,b:&mut Vector|
            (0..3).all(|i| a[i]<high[i] && b[i]>low[i]);
        let mask = grid.water.overrides.get_or_init(|| {
            let runs = grid_runs(grid, |_| Some((0.,CELL_SIZE)), |_,_| true)?;
            (runs.len()<=512).then(|| runs.into_boxed_slice())
        });
        let mask = if let Some(runs) = mask {
            cached(runs)
        } else {
            grid_runs(grid, |_| Some((0.,CELL_SIZE)), overlaps)?
        };
        let water = if let Some(slabs) = local_slabs(grid) {
            cached(&slabs)
        } else {
            local_runs(grid, overlaps)?
        };
        return box_cut::replace_slabs(source,mask,water);
    }
    if liquid.len()>4096 {
        return local_slabs(grid).map(|slabs| cached(&slabs));
    }
    box_cut::replace_slabs(source,edits,liquid)
}

// Share the merged boundary between sensors and solver substeps. Edits
// invalidate terrain_epoch; the participating IDs distinguish WorldRoots.
fn joined_shore(ctx:&WorldRef,ids:&[std::sync::Arc<str>],shells:&[std::rc::Rc<PoolMesh>])
    ->Option<std::rc::Rc<PoolMesh>> {
    if shells.len()==1 {return Some(shells[0].clone());}
    type Cache=(u64,u64,Vec<std::sync::Arc<str>>,Vec<std::rc::Weak<PoolMesh>>,std::rc::Rc<PoolMesh>);
    thread_local! {
        static SHORE:RefCell<Option<Cache>>=const {RefCell::new(None)};
    }
    let w=ctx.borrow();
    let epoch=w.nodes.terrain_epoch();
    SHORE.with(|slot|{
        if let Some((uid,stamp,keys,sources,shore))=&*slot.borrow() {
            if *uid==w.uid && *stamp==epoch && keys==ids && sources.iter().zip(shells)
                .all(|(old,new)|old.as_ptr()==std::rc::Rc::as_ptr(new)) {return Some(shore.clone());}
        }
        let mut union=OwnedPool::default();
        for shell in shells {
            if shell.faces.len()>32768 {return None;}
            union.add_shell((**shell).clone())?;
        }
        let shore=std::rc::Rc::new(union.shell?);
        let sources=shells.iter().map(std::rc::Rc::downgrade).collect();
        *slot.borrow_mut()=Some((w.uid,epoch,ids.to_vec(),sources,shore.clone()));
        Some(shore)
    })
}

pub(crate) fn combined_sample(ctx:&WorldRef,pools:&[std::sync::Arc<str>],part:Option<&str>,
    shape:u8,center:Vector,rot:&[f64;9],half:Vector,omega:Option<Vector>,sensor:bool)->Option<Immersion> {
    let half=collision_half(half,shape.into());
    // Match single-pool sampling: a Luau quarter turn may retain a tiny
    // cosine. Snap before both the slab query and the overhead test.
    let mut frame=*rot;
    if shape==2 {
        if let Some(i)=(0..3).find(|&i|(frame[3*i].abs()-1.).abs()<1e-12
            && (0..3).all(|j|i==j || frame[3*j].abs()<1e-7)) {
            for j in 0..3 {frame[3*j]=if i==j {frame[3*j].signum()} else {0.};}
        }
    } else if matches!(shape,1|3|4|5) && frame.iter().all(|v|(v-v.round()).abs()<1e-7) {
        frame=frame.map(f64::round);
    }
    let rot=&frame;
    let axes=axes_rot(rot);
    let ext=PoolMesh::body_extents(shape,axes,half);
    let disk=shape==0 || (shape==2 && axes[0][1].abs()==1. && axes[0][0]==0. && axes[0][2]==0.);
    let low=sub3(center,ext);
    let mut high=add3(center,ext);
    if sensor {high[1]+=CELL_SIZE;}
    let mut slabs=Vec::new();
    let mut shells=Vec::new();
    let mut ids=Vec::new();
    for id in pools {
        let extra=pool_slabs(ctx,id,low,high,&mut shells)?;
        if shells.len()>ids.len() {ids.push(id.clone());}
        if extra.is_empty() {continue;}
        slabs=box_cut::union_slabs(slabs,extra)?;
        if slabs.len()>8192 {return None;}
    }
    if slabs.len()>512 {return None;}
    let visit=|add:&mut dyn FnMut(Vector,Vector,f64)|{
        for &(a,b,s) in &slabs { add(a,b,s); }
    };
    let body=box_cut::Bounds{shape,center,axes,half};
    let mesh=part.filter(|id|shape==1 && assembly_inertia::is_mesh(ctx,id));
    if !shells.is_empty() {
        let shore=joined_shore(ctx,&ids,&shells)?;
        let local=mesh.and_then(|id|FixedGeometry::local_for_water(ctx,id,half));
        if mesh.is_some() && local.is_none() {return None;}
        let mut wet=shore.owned_with_slabs(&Default::default(),shape,center,rot,
            scale3(half,2.),local.as_ref(),omega,&slabs)?;
        if sensor && wet.fraction>=1.-1e-9 {
            let mut base=low;
            base[1]=high[1]-CELL_SIZE;
            let mut volume=shore.columns::<false>(base,high).volume;
            for &(a,b,_) in &slabs {
                let lo=std::array::from_fn(|i|a[i].max(base[i]));
                let hi=std::array::from_fn(|i|b[i].min(high[i]));
                if (0..3).all(|i|hi[i]>lo[i]) {
                    volume+=sub3(hi,lo).iter().product::<f64>()-shore.columns::<false>(lo,hi).volume;
                }
            }
            wet.submerged=volume>=sub3(high,base).iter().product::<f64>()*(1.-1e-9);
            // A full box proves coverage, but a dry corner can miss the
            // entire disk above a sphere or an upright cylinder.
            if !wet.submerged && disk {
                let diameter=2.*half[1];
                let p=[center[0],base[1]+CELL_SIZE*0.5,center[2]];
                let upright=[0.,-1.,0.,1.,0.,0.,0.,0.,1.];
                wet.submerged=shore.owned_with_slabs(&Default::default(),2,p,&upright,
                    [CELL_SIZE,diameter,diameter],None,None,&slabs)
                    .is_some_and(|column|column.fraction>=1.-1e-9);
            } else if !wet.submerged && matches!(shape,1..=4) {
                wet.submerged=body.shell_overhead(local.as_ref(),base[1],&shore,&slabs,ext)
                    .unwrap_or(false);
            }
        }
        return Some(wet);
    }
    let mut wet=if let Some(id)=mesh {
        box_cut::mesh(&ctx.borrow(),id,center,*rot,half,omega,visit)?
    } else {
        OwnedPool::integrate(shape,center,axes,half,None,omega,visit)?
    };
    if sensor && wet.fraction>=1.-1e-9 {
        let top=center[1]+ext[1];
        wet.submerged=if let Some(id)=mesh {
            box_cut::MeshProbe::new(&ctx.borrow(),id,center,*rot,half,slabs.len() as u64)?.overhead(top,visit)
        } else if disk {
            let mut column=CylinderCut::default();
            let p=[center[0],top+CELL_SIZE*0.5,center[2]];
            let size=[2.*half[1],CELL_SIZE,2.*half[1]];
            visit(&mut |a,b,s|column.add(1,p,size,a,b,s));
            column.fraction>=1.-1e-9
        } else if shape==2 { tilted::overhead(body,top,visit) }
        else { body.overhead(top,visit) };
    }
    Some(wet)
}

pub(crate) fn sample_bounds(
    ctx: &WorldRef,
    id: &str,
    min: [f64; 3],
    max: [f64; 3],
    sensor: bool,
    sphere: Option<([f64; 3], f64)>,
    cylinder_axis: Option<usize>,
    oriented: Option<([f64; 3], [f64; 9], [f64; 3], u8)>,
    mesh: Option<(&str, [f64; 3], [f64; 9], [f64; 3])>,
    omega: Option<[f64; 3]>,
    primitive_cut: Option<&dyn Fn(Vector,f64) -> Immersion>,
) -> Immersion {
    with_grid(ctx, id, |grid| {
        let w = ctx.borrow();
        let lake = Snapshot::water(&w, id);
        let pool = if lake.is_none() { pool(ctx, id) } else { None };
        if lake.is_none() && pool.is_none() && !grid.is_some_and(|g| g.water.liquid > 0) {
            return Immersion::default();
        };
        let size: [f64; 3] = std::array::from_fn(|i| max[i] - min[i]);
        let total = size[0] * size[1] * size[2];
        if !total.is_finite() || !size.iter().all(|v| *v > 0.) {
            return Immersion::default();
        }
        let pad = if sensor { 1.0e-7 } else { 0. };
        let low = min.map(|v| v - pad);
        let mut high = max.map(|v| v + pad);
        if sensor {
            high[1] += CELL_SIZE;
        }
        let Some((lo, hi)) = aabb_cell_bounds(low, high) else {
            return Immersion::default();
        };
        let mut cost = u64::from(grid.is_some());
        if let Some(grid) = grid {
            for i in 0..3 {
                let first = lo[i].max(grid.bounds_min[i]);
                let last = hi[i].min(grid.bounds_max[i]);
                if last < first {
                    cost = 0;
                    break;
                }
                cost = cost.saturating_mul((i64::from(last) - i64::from(first) + 1) as u64);
            }
            cost = cost.min(grid.len() as u64);
        }
        if let Some(Pool::Shell(shell)) = &pool {
            if shell.drains(lo,hi).next().is_some() {
                cost += 1;
            } else if cost > 0 && (primitive_cut.is_some() || sphere.is_some() || mesh.is_some()) {
                // The grid estimate counts empty space between sparse edits.
                // Only a real override in the probe (including sensor headroom)
                // should disable the exact plane cut.
                if let Some(grid) = grid {
                    let mut overlaps = false;
                    for_each_cell_in_grid_aabb(grid, low, high, |_, _| {
                        overlaps = true;
                        false
                    });
                    if !overlaps { cost = 0; }
                }
            }
        }
        if let Some(Pool::Shell(shell)) = &pool {
            let needs_shape = sphere.is_some() || cylinder_axis.is_some()
                || oriented.is_some() || mesh.is_some();
            let edited = if cost>0 && !sensor && needs_shape {
                shell.edited_shore(grid,min,max,lo,hi)
            } else { None };
            let shell = edited.as_ref().unwrap_or(shell);
            let plane_cut = |upper: Vector, headroom:bool| {
                let margin = pad.max(1e-9);
                let lower = min.map(|v| v-margin);
                let upper = upper.map(|v| v+margin);
                let center = scale3(add3(min,max),0.5);
                let (normal,height) = match shell.boundary(center,lower,upper) {
                    Boundary::Multiple => return None,
                    Boundary::Plane(n,h) => (n,h),
                    Boundary::Uniform(false) => return Some(Immersion::default()),
                    Boundary::Uniform(true) => {
                        // Leave shape_clipped false so the part solver
                        // applies the full-volume wedge or mesh centroid.
                        return Some(Immersion {fraction:1.,center,touches:true,
                            submerged:sensor && headroom,..Default::default()});
                    }
                };
                if let Some(cut) = primitive_cut {
                    return Some(cut(normal,height));
                }
                if let Some((part,center,rotation,half)) = mesh {
                    return box_cut::MeshProbe::new(&w,part,center,rotation,half,1)?
                        .plane(normal,height,max[1],omega);
                }
                let (center,r) = sphere?;
                if r <= 0. { return None; }
                let f = (0.5+0.5*height/r).clamp(0.,1.);
                let mut cap = Immersion {
                    fraction: f*f*(3.-2.*f),
                    center: sub3(center,scale3(normal,3.*r*(1.-f).powi(2)/(3.-2.*f))),
                    gradient: 3.*f*(1.-f)*normal[1].max(0.)/r,
                    touches: height >= -r-pad,
                    shape_clipped: true,
                    ..Immersion::default()
                };
                if sensor && height >= r {
                    // The overhead sensor covers a disk swept vertically
                    // from the ball's top, not the corners of its AABB.
                    let reach = r*normal[0].hypot(normal[2])
                        + r*normal[1]+CELL_SIZE*normal[1].max(0.);
                    cap.submerged = height >= reach;
                }
                Some(cap)
            };
            if cost == 0 || edited.is_some() {
                if let Some(cut) = plane_cut(high,true) { return cut; }
                if !sensor {
                    // The indexed column solver budgets actual intersections.
                    // Limit probe storage here, not the Cartesian face count.
                    let probe=mesh.and_then(|(part,center,rotation,half)|
                        box_cut::MeshProbe::new(&w,part,center,rotation,half,1));
                    if let Some(wet)=probe.as_ref().and_then(|p|p.in_shell(shell,omega)) {
                        return wet;
                    }
                    // Spend the face budget on the nearby shore, not distant
                    // islands. Aligned boxes already use indexed columns.
                    let local = if needs_shape && shell.faces.len() > 128 {
                        shell.local_shore(scale3(add3(min,max),0.5),scale3(size,0.5))
                            .filter(|shore| shore.faces.len() < shell.faces.len())
                    } else { None };
                    if let (Some(probe),Some(shore))=(&probe,&local) {
                        if let Some(wet)=probe.in_shell(shore,omega) { return wet; }
                    }
                    let shell = local.as_ref().unwrap_or(shell);
                    if let Some((center,r))=sphere {
                        if let Some(wet)=sphere::shell(shell,center,r,omega) { return wet; }
                    }
                    if let Some(axis)=cylinder_axis {
                        let dir=std::array::from_fn(|i|if i==axis {1.} else {0.});
                        let center=scale3(add3(min,max),0.5);
                        if let Some(wet)=tilted::shell(shell,center,dir,size[axis]*0.5,size[(axis+1)%3]*0.5,omega) {
                            return wet;
                        }
                    }
                    if let Some((center,rotation,half,shape))=oriented {
                        let body=box_cut::Bounds {center,axes:axes_rot(&rotation),half,shape};
                        if shape==2 {
                            if let Some(wet)=tilted::shell(shell,center,body.axes[0],half[0],half[1],omega) {
                                return wet;
                            }
                        }
                        if let Some(wet)=body.in_shell(shell,omega) { return wet; }
                    }
                }
            }
            // A second boundary or edit above the body can invalidate the
            // overhead test without changing contact. A partial cut already
            // rules out full submersion; a full cut still needs headroom.
            if sensor && (primitive_cut.is_some() || sphere.is_some() || mesh.is_some()) {
                let top = max.map(|v| v+pad);
                let mut clear = true;
                if cost > 0 {
                    let end = aabb_cell_bounds(low, top).map_or(hi, |(_, end)| end);
                    clear = shell.drains(lo,end).next().is_none();
                    if let Some(grid) = grid {
                        for_each_cell_in_grid_aabb(grid, low, top, |_, _| {
                            clear = false;
                            false
                        });
                    }
                }
                if clear {
                    if let Some(cut) = plane_cut(top,false) {
                        if cut.fraction < 1. { return cut; }
                    }
                }
            }
        }
        let lake = lake.as_ref().and_then(|l| {
            let ranges = l.range(low, high);
            let n = ranges.iter().map(|r| r.len()).product::<usize>();
            cost += n as u64;
            (n > 0).then_some((l, ranges))
        });
        let tanks = match &pool {
            Some(Pool::Boxes(boxes)) => boxes.as_ref(),
            _ => &[],
        };
        cost += tanks.len() as u64;
        // Aligned snapshots and local terrain use identical cell keys. Skip
        // replaced water at the source: subtracting it after a merge would
        // leave false mesh contacts in the dry portion of a larger slab.
        let aligned = lake.as_ref().is_some_and(|(l,_)|
            l.grid.cell_size == [CELL_SIZE;3]
                && l.grid.origin.iter().all(|v| v % CELL_SIZE == 0.));
        let raw_visit = |add: &mut dyn FnMut([f64; 3], [f64; 3], f64)| {
            for &(a,b) in tanks {
                if (0..3).any(|i| b[i] < low[i] || a[i] > high[i]) { continue; }
                add(a,b,1.);
                if let Some(grid) = grid {
                    let start = std::array::from_fn(|i| a[i].max(low[i]));
                    let end = std::array::from_fn(|i| b[i].min(high[i]));
                    for_each_cell_in_grid_aabb(grid, start, end, |cell, _| {
                        let corner = cell.map(|n| f64::from(n)*CELL_SIZE);
                        add(std::array::from_fn(|i| a[i].max(corner[i])),
                            std::array::from_fn(|i| b[i].min(corner[i]+CELL_SIZE)), -1.);
                        true
                    });
                }
            }
            if let Some((l, ranges)) = &lake {
                l.visit(ranges.clone(), |a, b| {
                    if aligned && grid.is_some_and(|g|
                        g.cells.contains_key(&a.map(|v| (v/CELL_SIZE) as i32))) {
                        return;
                    }
                    add(a,b,1.);
                });
            }
            if let Some(grid) = grid {
                for_each_cell_in_grid_aabb(grid, low, high, |cell, voxel| {
                    let [x, y, z] = cell.map(|n| f64::from(n) * CELL_SIZE);
                    // A local cell replaces the snapshot within its footprint.
                    if let Some((l, _)) = lake.as_ref().filter(|_| !aligned) {
                        let start = std::array::from_fn(|i| low[i].max([x, y, z][i]));
                        let end = std::array::from_fn(|i| high[i].min([x, y, z][i] + CELL_SIZE));
                        l.visit(l.range(start, end), |a, b| {
                            add(
                                std::array::from_fn(|i| a[i].max(start[i])),
                                std::array::from_fn(|i| b[i].min(end[i])),
                                -1.,
                            )
                        });
                    }
                    if let Some((base, top)) = layer(voxel) {
                        add(
                            [x, y + base, z],
                            [x + CELL_SIZE, y + top, z + CELL_SIZE],
                            1.,
                        );
                    }
                    true
                });
            }
        };
        // A dense pool can cover thousands of cells but only a few slabs.
        // Share the compacted visit across contact, overhead and volume tests.
        let mut compact = None;
        let mut footprint_probe = None;
        let mut filtered_mesh = false;
        // Small force queries already compact only when their triangle
        // budget requires it. Avoid sorting those cells every physics step.
        // Count both sources in the work bound, even when every local cell
        // replaces a snapshot cell.
        // Wide aligned lakes can exceed the per-cell budget even for a
        // single flat sheet. Use bounded row runs there too, preserving
        // narrow shores and subtracting local edits before sampling.
        let use_runs = lake.is_some()
            && (!aligned || cost > if grid.is_some() { 8192 } else { 4096 });
        let limit = if use_runs {
            262_144
        } else if lake.is_some() && grid.is_some() {
            8192
        } else {
            4096
        };
        // Plain boxes need only one linear pass for volume and first
        // moments. Keep narrow shoreline edits exact without allocating
        // or sorting a slab list on each step.
        let simple_box = sphere.is_none() && cylinder_axis.is_none()
            && oriented.is_none() && mesh.is_none() && omega.is_none();
        let direct_limit = if simple_box { 4096 } else { 512 };
        // Shape sensors also need the compact view: a dry bounding-box
        // corner says nothing about coverage of the actual silhouette.
        let needs_shape = !sensor || !simple_box;
        let circular = sphere.is_some() || cylinder_axis == Some(1);
        let overlaps_disk = |a: Vector, b: Vector| {
            let x = min[0] + size[0] * 0.5;
            let z = min[2] + size[2] * 0.5;
            let radius = size[0].max(size[2]) * 0.5 + pad;
            let dx = (a[0] - x).max(x - b[0]).max(0.);
            let dz = (a[2] - z).max(z - b[2]).max(0.);
            dx*dx + dz*dz <= radius*radius
        };
        let local = if (needs_shape || circular) && lake.is_none() && tanks.is_empty() && cost > 4096 {
            grid.and_then(|g| if circular { disk_slabs(g, min, max) }
                else if mesh.is_some() && pool.is_none() && cost <= 262_144 && cost < g.len() as u64 {
                    g.water.slabs.get().cloned().flatten()
                } else { local_slabs(g) })
        } else { None };
        let local = local.as_deref();
        // A failed whole-grid cache can still contain a small mesh footprint.
        // Collect local runs before applying the same face filter as snapshots.
        // Keep the temporary scan bounded and never cache a part-specific cut.
        let mesh_grid = grid.filter(|_| mesh.is_some() && local.is_none()
            && lake.is_none() && pool.is_none() && (4097..=262_144).contains(&cost));
        if let Some(slabs) = local {
            cost = slabs.len() as u64;
        } else if (mesh.is_some() || (needs_shape && cost > direct_limit))
            && (sensor || cost > 512)
            && ((2..=limit).contains(&cost) || !tanks.is_empty() || mesh_grid.is_some())
        {
            compact = if let Some(g) = mesh_grid {
                mesh_grid_runs(g, low, high)
            } else if !tanks.is_empty() {
                // Rectilinear mesh pools already have disjoint boxes.
                // Overlay edits before sampling, including extensions
                // outside the original shell and cuts inside its banks.
                apply_water_edits(tank_slabs(tanks,low,high),grid,low,high)
            } else if let (Some((l, ranges)), true) = (&lake, use_runs) {
                water_runs(l, ranges.clone())
                    .and_then(|source| apply_water_edits(source,grid,low,high))
            } else {
                let mut slabs = Vec::with_capacity(cost as usize);
                raw_visit(&mut |a, b, sign| slabs.push((a, b, sign)));
                box_cut::merge_slabs(&mut slabs, 1);
                Some(slabs)
            };
            if let Some(slabs) = &mut compact {
                // Dry corners outside a circular footprint can fragment a
                // single pool into hundreds of irrelevant pieces. Cull only
                // disjoint slabs before charging the shape-clipping budget.
                // Keep tangencies for face-only sensor contacts.
                if slabs.len() > 512 && circular {
                    slabs.retain(|&(a,b,_)| overlaps_disk(a,b));
                }
                if slabs.len() > 512 && !matches!(pool, Some(Pool::Shell(_))) {
                    if let Some((part,center,rotation,half)) = mesh {
                        footprint_probe = box_cut::MeshProbe::new(&w,part,center,rotation,half,1);
                        if let Some(probe) = &footprint_probe {
                            filtered_mesh = probe.retain_footprint(slabs);
                        }
                    }
                }
                cost = slabs.len() as u64;
            }
        }
        let visit = |add: &mut dyn FnMut([f64;3],[f64;3],f64)| {
            if let Some(slabs) = local.or(compact.as_deref()) {
                for &(a,b,sign) in slabs {
                    if (0..3).all(|i| b[i] >= low[i] && a[i] <= high[i]) { add(a,b,sign); }
                }
            } else {
                raw_visit(add);
            }
        };
        let oriented = oriented.map(|(center, rotation, half, shape)| box_cut::Bounds {
            center, axes: axes_rot(&rotation), half, shape,
        });
        let has_shell = matches!(pool,Some(Pool::Shell(_)));
        let shell_spin = omega.filter(|_| has_shell && !sensor && sphere.is_none()
            && cylinder_axis.is_none() && oriented.is_none() && mesh.is_none());
        let mut shell_load = [0.;3];
        if !sensor && cost > direct_limit && !has_shell {
            return stratified(grid, lake.as_ref().map(|(l, _)| *l), tanks, min, size,
                sphere, cylinder_axis, oriented, omega,
                mesh.map(|(part, center, rotation, half)| SampleMesh {
                    world: &w, part, center, rotation, half,
                }));
        }
        let mut wet = Immersion::default();
        let mut volume = 0.;
        let mut above = 0.;
        let mut contact = [0.; 2];
        let mut shell_touch = None;
        // Contact and headroom belong to one sensor read. Build the edited
        // surface lazily and drop it with the query, including failed builds.
        let sensor_shore = std::cell::OnceCell::new();
        let edited_surface = |source: &PoolMesh| {
            sensor_shore.get_or_init(|| source.edited_shore(grid,low,high,lo,hi)).as_ref()
        };
        // Accumulate moments relative to the body, not the world origin.
        // Otherwise summing many cells can turn a symmetric raft off-center.
        let p: [f64; 3] = std::array::from_fn(|i| min[i] + size[i] * 0.5);
        // Keep box moments intact for the analytic plane cuts. Separately
        // reject water confined to empty corners of the bounding cube.
        let mut intersects = sphere.is_none();
        if let Some(Pool::Shell(shell)) = &pool {
            let mut accumulate = |a: Vector, b: Vector, sign: f64| {
                let start = std::array::from_fn(|i| min[i].max(a[i]));
                let end = std::array::from_fn(|i| max[i].min(b[i]));
                let cut = shell.integrate_columns::<true>(start,end,shell_spin.map(|w|(w,p)));
                if shell_spin.is_some() {
                    shell_load = add3(shell_load,scale3(cut.load,sign));
                }
                volume += sign*cut.volume;
                for i in 0..3 {
                    wet.center[i] += sign*(cut.moment[i]+(start[i]-p[i])*cut.volume);
                }
                if start[1] == min[1] && end[1] == max[1] {
                    wet.gradient += sign*cut.area;
                }
                if sensor {
                    let mut top = start;
                    top[1] = a[1].max(max[1]);
                    let mut ceiling = end;
                    ceiling[1] = b[1].min(high[1]-pad);
                    above += sign*shell.columns::<false>(top,ceiling).volume;
                    contact[usize::from(sign < 0.)] += shell.columns::<false>(
                        std::array::from_fn(|i| low[i].max(a[i])),
                        std::array::from_fn(|i| (max[i]+pad).min(b[i]))).volume;
                }
            };
            accumulate(low,high,1.);
            for cell in shell.drains(lo,hi) {
                if grid.is_some_and(|g| g.cells.contains_key(&cell)) { continue; }
                let a = cell.map(|v| f64::from(v)*CELL_SIZE);
                accumulate(a,a.map(|v| v+CELL_SIZE),-1.);
            }
            if let Some(grid) = grid {
                for_each_cell_in_grid_aabb(grid,low,high,|cell,_| {
                    let a = cell.map(|v| f64::from(v)*CELL_SIZE);
                    accumulate(a,a.map(|v| v+CELL_SIZE),-1.);
                    true
                });
            }
            // A partially wet bounding box can enclose a dry part.
            // Keep the exact surface test separate from the volume
            // integral: a tangent point or edge has no displaced volume.
            let check_surface = sensor && volume < total
                && (sphere.is_some() || cylinder_axis.is_some() || oriented.is_some() || mesh.is_some());
            // If the overhead region exhausts the geometry budget, still
            // try the smaller body region for exact tangent contacts.
            let shared = if check_surface && cost>0 { edited_surface(shell) } else { None };
            let limit = part_queries::MAX_CONTACT_FACES;
            let edited = if check_surface && cost>0 && shared.is_none_or(|s| s.faces.len()>limit) {
                let top = max.map(|v| v+pad);
                let end = aabb_cell_bounds(low,top).map_or(hi,|(_,end)|end);
                shell.edited_shore(grid,low,top,lo,end)
            } else { None };
            // Cropping is an optimization, not a contact limit. Skip rebuilding
            // the surface when the probe already encloses the entire lake.
            let local = if check_surface && cost==0 && shell.faces.len()>512
                && (0..3).any(|i| shell.low[i]<min[i] || shell.high[i]>max[i]) {
                shell.local_shore(p,scale3(size,0.5))
            } else { None };
            let shell = edited.as_ref().or(shared).or(local.as_ref()).unwrap_or(shell);
            if check_surface && shell.faces.len()<=limit
                && (edited.is_some() || shared.is_some() || (cost==0 && contact[0]>0.)) {
                if shell.faces.is_empty() { return Immersion::default(); }
                shell_touch = if let Some((part,center,rotation,half))=mesh {
                    box_cut::MeshProbe::new(&w,part,center,rotation,half,1)
                        .and_then(|probe|probe.touches_shell(shell))
                } else {
                    let part = if let Some(box_cut::Bounds {center,axes,half,shape})=oriented {
                        let rotation = std::array::from_fn(|i| axes[i%3][i/3]);
                        Some(PosedPrimitive {position:center,rotation,size:scale3(half,2.),shape:shape.into()})
                    } else if sphere.is_some() {
                        Some(PosedPrimitive {position:p,rotation:IDENTITY_ROT,size,shape:0})
                    } else {
                        cylinder_axis.map(|axis| {
                            let mut rotation=IDENTITY_ROT;
                            for row in [0,3,6] { rotation.swap(row,row+axis); }
                            let mut local=size;
                            local.swap(0,axis);
                            PosedPrimitive {position:p,rotation,size:local,shape:2}
                        })
                    };
                    part.and_then(|part|part_queries::shell_contact(&shell.faces,part_queries::ShellProbe::Part(&part)))
                };
                if shell_touch == Some(false) { return Immersion::default(); }
            }
            intersects |= volume > 0.;
        }
        let mesh_probe = std::cell::OnceCell::new();
        let mut probe_work = 0;
        let mut add = |a: [f64; 3], b: [f64; 3], sign: f64| {
            let x0 = min[0].max(a[0]);
            let x1 = max[0].min(b[0]);
            let z0 = min[2].max(a[2]);
            let z1 = max[2].min(b[2]);
            let y0 = min[1].max(a[1]);
            let y1 = max[1].min(b[1]);
            if x1 < x0 || z1 < z0 {
                return;
            }
            let area = sign * (x1 - x0) * (z1 - z0);
            if sensor {
                above += area * ((max[1] + CELL_SIZE).min(b[1]) - max[1].max(a[1])).max(0.);
            }
            if y1 >= y0 {
                let mut touches = true;
                if let Some(body) = oriented.filter(|_| sensor) {
                    touches = body.touches(a, b);
                }
                if let Some((part, center, rotation, half)) = mesh.filter(|_| sensor) {
                    let probe = mesh_probe.get_or_init(|| {
                        let probe = footprint_probe.take().or_else(||
                            box_cut::MeshProbe::new(&w, part, center, rotation, half, 1))?;
                        let index = probe.cell_index(cost, &mut probe_work);
                        Some((probe, index))
                    });
                    if let Some((probe, index)) = probe {
                        touches = probe.touches(a, b, &mut probe_work, index.as_ref());
                    }
                }
                if let Some(axis) = cylinder_axis.filter(|_| sensor) {
                    let radial_distance = |i: usize| {
                        let center = (min[i] + max[i]) * 0.5;
                        (a[i] - center).max(center - b[i]).max(0.)
                    };
                    let u = (axis + 1) % 3;
                    let v = (axis + 2) % 3;
                    touches = radial_distance(u).powi(2) + radial_distance(v).powi(2)
                        <= (size[u] * 0.5).powi(2);
                }
                if let Some((p, r)) = sphere.filter(|_| sensor || !intersects) {
                    let mut distance = 0.;
                    for i in 0..3 {
                        let delta = (a[i] - p[i]).max(p[i] - b[i]).max(0.);
                        distance += delta * delta;
                    }
                    touches = distance <= r * r;
                    if sign > 0. && distance < r * r {
                        intersects = true;
                    }
                }
                // Include face-only contacts, but let local solid edits
                // cancel snapshot contact inside their footprint.
                if sensor && touches {
                    contact[usize::from(sign < 0.)] += (b[0].min(max[0] + pad) - a[0].max(low[0]))
                        * (b[1].min(max[1] + pad) - a[1].max(low[1]))
                        * (b[2].min(max[2] + pad) - a[2].max(low[2]));
                }
                if !sensor && y1 > y0 {
                    if y0 == min[1] {
                        wet.gradient += area;
                    }
                    if y1 == max[1] {
                        wet.gradient -= area;
                    }
                }
                let part = area * (y1 - y0);
                volume += part;
                let mid = [(x0-p[0]) + (x1-p[0]), (y0-p[1]) + (y1-p[1]), (z0-p[2]) + (z1-p[2])];
                if let Some(w)=shell_spin {
                    let load=box_load(w,scale3(mid,0.5),[x1-x0,y1-y0,z1-z0]);
                    shell_load=add3(shell_load,scale3(load,part));
                }
                for (m, c) in wet.center.iter_mut().zip(mid) {
                    *m += c * 0.5 * part;
                }
            }
        };
        visit(&mut add);
        if !sensor && !intersects {
            return Immersion::default();
        }
        wet.touches = if sensor {
            shell_touch.unwrap_or_else(||contact[0] > contact[1] * (1. + 1e-12))
        } else {
            volume > 0.
        };
        if volume > 0. {
            wet.fraction = (volume / total).min(1.);
            wet.gradient = (wet.gradient / total).max(0.);
            wet.spin_load = shell_spin.map(|w|center_load(w,shell_load,wet.center,volume));
            wet.center = std::array::from_fn(|i| p[i] + wet.center[i] / volume);
            const FULL: f64 = 1. - 1e-9;
            let shaped = cylinder_axis.is_some() || oriented.is_some() || mesh.is_some();
            let clip_cells = || {
                if let Some((part, center, rotation, half)) = mesh {
                    if let Some(cut) = box_cut::mesh(&w, part, center, rotation, half, omega, visit) {
                        return Some(cut);
                    }
                }
                if let Some(axis) = cylinder_axis {
                    let mut cut = CylinderCut::default();
                    cut.omega = omega;
                    visit(&mut |a, b, sign| cut.add(axis, p, size, a, b, sign));
                    return Some(cut.finish(p));
                }
                if let Some(body) = oriented {
                    return Some(clip_oriented(body, omega, visit));
                }
                if omega.is_some() && mesh.is_none() {
                    let half = scale3(size, 0.5);
                    let mut cut = box_cut::Cut::with_spin(omega);
                    visit(&mut |a,b,sign| cut.add_aligned(p,half,a,b,sign));
                    return Some(cut.finish(box_cut::Bounds {
                        center: p, half, axes: [[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]], shape: 1,
                    }));
                }
                None
            };
            if sensor {
                let mut covered = above >= size[0] * size[2] * CELL_SIZE * FULL;
                // In a mesh pool the slab visitor contains only local edits.
                // Test the body and its projected column against the same
                // closed surface, including overrides above the body.
                if let Some(Pool::Shell(source)) = &pool {
                    if wet.touches && above > 0. && (shaped || sphere.is_some())
                        && (!covered || wet.fraction < FULL) {
                        let exact = || -> Option<bool> {
                            let edited;
                            let midpoint = scale3(add3(low,high),0.5);
                            let shore = if cost > 0 {
                                edited_surface(source)?
                            } else if source.faces.len()>128 {
                                edited = source.local_shore(midpoint,scale3(sub3(high,low),0.5))?;
                                &edited
                            } else { source.as_ref() };
                            let (shape,rotation,half) = if let Some(b) = oriented {
                                (b.shape,std::array::from_fn(|i|b.axes[i%3][i/3]),b.half)
                            } else if let Some((_,_,rot,h)) = mesh {
                                (1,rot,h)
                            } else if let Some(axis) = cylinder_axis {
                                let mut rot = IDENTITY_ROT;
                                for row in [0,3,6] { rot.swap(row,row+axis); }
                                let mut h = scale3(size,0.5);
                                h.swap(0,axis);
                                (2,rot,h)
                            } else { (0,IDENTITY_ROT,scale3(size,0.5)) };
                            let local = match mesh {
                                Some((id,..)) => Some(FixedGeometry::local_for_water(ctx,id,half)?),
                                None => None,
                            };
                            if wet.fraction < FULL {
                                let body = shore.owned_with_slabs(&Default::default(),shape,p,
                                    &rotation,scale3(half,2.),local.as_ref(),None,&[])?;
                                if body.fraction < FULL { return Some(false); }
                            }
                            if covered { return Some(true); }
                            if sphere.is_some() || cylinder_axis == Some(1) {
                                let top = [p[0],max[1]+CELL_SIZE*0.5,p[2]];
                                return tilted::shell(shore,top,[0.,1.,0.],CELL_SIZE*0.5,half[1],None)
                                    .map(|column|column.fraction>=FULL);
                            }
                            let body = box_cut::Bounds {shape,center:p,axes:axes_rot(&rotation),half};
                            body.shell_overhead(local.as_ref(),max[1],shore,&[],scale3(size,0.5))
                        };
                        if let Some(submerged) = exact() {
                            wet.submerged = submerged;
                            return wet;
                        }
                    }
                }
                if !covered && above > 0. && cost <= 512 && (sphere.is_some() || cylinder_axis == Some(1)) {
                    // The overhead column has the same disk as the silhouette.
                    let top = [p[0], max[1] + CELL_SIZE * 0.5, p[2]];
                    let span = [size[0], CELL_SIZE, size[2]];
                    let mut column = CylinderCut::default();
                    visit(&mut |a,b,sign| column.add(1, top, span, a, b, sign));
                    covered = column.fraction >= FULL;
                } else if !covered && above > 0. && cost <= 512 {
                    if let Some(body) = oriented {
                        covered = if body.shape == 2 {
                            tilted::overhead(body, max[1], visit)
                        } else {
                            body.overhead(max[1], visit)
                        };
                    } else if let Some(Some((probe, None))) = mesh_probe.get() {
                        covered = probe.overhead(max[1], visit);
                    }
                }
                // Full box coverage already proves immersion. Only revisit
                // partial boxes when a dry corner could be outside the body.
                if covered && wet.touches {
                    wet.submerged = if wet.fraction >= FULL {
                        true
                    } else if cost > 512 {
                        false
                    } else if let Some((center, r)) = sphere {
                        let mut cut = sphere::Cut::default();
                        visit(&mut |a,b,sign| cut.add(center, r, a, b, sign));
                        cut.finish(center, r).fraction >= FULL
                    } else {
                        clip_cells().is_some_and(|cut| cut.fraction >= FULL)
                    };
                }
                return wet;
            }
            if wet.fraction < 1. {
                if let Some((center, r)) = sphere {
                    if !sphere::plane(&mut wet, center, r) && !has_shell {
                        let mut cut = sphere::Cut::default();
                        cut.omega = omega;
                        visit(&mut |a,b,sign| cut.add(center, r, a, b, sign));
                        return cut.finish(center, r);
                    }
                } else if (shaped || omega.is_some()) && !has_shell {
                    // A single planar shore has a cheaper analytic solution.
                    let planar = (0..3).any(|i| {
                        let offset = (wet.center[i] - p[i]).abs();
                        (offset - size[i] * 0.5 * (1. - wet.fraction)).abs() <= size[i] * 5e-9
                    });
                    // Only baked meshes have an analytic plane solver. Received
                    // convex pieces must be clipped even for a flat shoreline.
                    let received = mesh.is_some_and(|(part,_,rot,half)|
                        crate::rust_host::geometry::fluid_surface::Surface::new(&w,part,rot,half).is_none());
                    if filtered_mesh || !planar || received { return clip_cells().unwrap_or(wet); }
                }
            }
        }
        wet
    })
}

// For a world-aligned cylinder each voxel clips a constant disk over
// an axial interval. Accumulate fractional moments about the body center.
type Vector = [f64; 3];

fn clip_oriented(
    body: box_cut::Bounds,
    omega: Option<Vector>,
    visit: impl FnOnce(&mut dyn FnMut(Vector, Vector, f64)),
) -> Immersion {
    if body.shape == 5 {
        let mut cut = CylinderCut { omega, ..Default::default() };
        visit(&mut |a,b,sign| capsule::add(&mut cut,body,a,b,sign));
        return cut.finish(body.center);
    }
    if body.shape == 2 {
        let mut cut = CylinderCut { omega, ..Default::default() };
        // Axial sections have no side chord at a vertical waterline.
        // Integrate cardinal cylinders directly so the cap area contributes
        // to the restoring force, without quadrature per slab.
        let axle=body.axes[0];
        if let Some(axis)=(0..3).find(|&i|axle[i].abs()==1.
            && axle[(i+1)%3]==0. && axle[(i+2)%3]==0.) {
            let mut size=[body.half[1]*2.;3];
            size[axis]=body.half[0]*2.;
            visit(&mut |a,b,sign|cut.add(axis,body.center,size,a,b,sign));
        } else {
            visit(&mut |a, b, sign| tilted::add(&mut cut, body, a, b, sign));
        }
        return cut.finish(body.center);
    }
    let mut cut = box_cut::Cut::with_spin(omega);
    visit(&mut |a, b, sign| cut.add(body, a, b, sign));
    cut.finish(body)
}

fn disk_load([a,b,c]: Vector, [xx,yy,zz,xy,xz,yz]: [f64; 6]) -> Vector {
    [(yy+zz)*a-xy*b-xz*c, (xx+zz)*b-xy*a-yz*c, (xx+yy)*c-xz*a-yz*b]
}

fn center_load(w: Vector, load: Vector, moment: Vector, volume: f64) -> Vector {
    let [x,y,z] = scale3(moment, volume.recip());
    sub3(scale3(load, volume.recip()), disk_load(w, [x*x,y*y,z*z,x*y,x*z,y*z]))
}

#[derive(Default)]
struct CylinderCut {
    omega: Option<Vector>,
    load: Vector,
    fraction: f64,
    moment: [f64; 3],
    slope: f64,
}

impl CylinderCut {
    // Keep the same upper bound on disk cuts as the 8³ fallback. If the
    // shoreline is too fragmented, discard this partial sum and use bins.
    fn horizontal_layers(&mut self, grid: &crate::save_game::terrain::Liquid,
        axis: usize, center: Vector, size: Vector, min: Vector, span: Vector,
        bottom: i32, layers: i64) -> bool {
        if layers > (N * N) as i64 { return false; }
        let side = 2 - axis;
        let samples = |dim: usize| -> [i32; N] {
            std::array::from_fn(|i| ((min[dim] + (i as f64 + 0.5) * span[dim]) / CELL_SIZE).floor() as i32)
        };
        let along = samples(axis);
        let mut budget = N * N * N;
        for (i, lateral) in samples(side).into_iter().enumerate() {
            let mut cell = [0; 3];
            cell[side] = lateral;
            for k in 0..layers {
                cell[1] = bottom + k as i32;
                // Equal liquid heights share a disk integral even if dry
                // gaps separate them. Keep the true axial moments, not the
                // inertia of a single contiguous interval of equal length.
                let mut row = along.map(|index| {
                    cell[axis] = index;
                    grid.cell(cell)
                });
                for j in 0..N {
                    let Some(pair) = row[j] else { continue };
                    if budget == 0 { return false; }
                    budget -= 1;
                    let mut count = 0.;
                    let mut first = 0.;
                    let mut second = 0.;
                    for (index, entry) in row.iter_mut().enumerate().skip(j) {
                        if *entry != Some(pair) { continue; }
                        *entry = None;
                        let mid = (index as f64 - (N - 1) as f64 * 0.5) * span[axis];
                        count += 1.;
                        first += mid;
                        second += mid * mid;
                    }
                    let mut a = min;
                    a[side] += i as f64 * span[side];
                    let mut b = a;
                    b[side] += span[side];
                    let level = |v: u8| (f64::from(cell[1]) + f64::from(v) / 255.) * CELL_SIZE;
                    a[1] = level(pair[0]);
                    b[1] = level(pair[1]);
                    self.add_section_from_bounds(axis, center, size, a, b, 1., Some([count / N as f64,
                        first / count, second / count + span[axis].powi(2) / 12.]));
                }
            }
        }
        true
    }

    // Integrate the disk footprint once, even for separated wet intervals.
    // Horizontal moments are in unit-radius coordinates; vertical moments
    // are already measured in studs relative to the cylinder center.
    fn add_column(&mut self, column: box_cut::Column, [dx, _, dz]: Vector,
                  [x, z]: [f64; 2], [r, half_height, _]: Vector) {
        let box_cut::Column { depth, first, second, slope } = column;
        if depth <= 0. { return; }
        let lo = [(x - dx * 0.5) / r, 0., (z - dz * 0.5) / r];
        let hi = [(x + dx * 0.5) / r, 0., (z + dz * 0.5) / r];
        let [area, x, z, xx, zz, xz] = sphere::disk_slice(lo, hi, 1., self.omega.is_some());
        if area <= 0. { return; }
        let norm = std::f64::consts::FRAC_1_PI / (2. * half_height);
        self.fraction += norm * area * depth;
        self.slope += norm * area * slope;
        self.moment = add3(self.moment, scale3([x*r*depth, area*first, z*r*depth], norm));
        if let Some(w) = self.omega {
            let rr = r * r * depth;
            let load = disk_load(w, [xx*rr, area*second, zz*rr, x*r*first, xz*rr, z*r*first]);
            self.load = add3(self.load, scale3(load, norm));
        }
    }

    fn add(&mut self, axis: usize, p: [f64; 3], size: [f64; 3],
           a: [f64; 3], b: [f64; 3], sign: f64) {
        self.add_section_from_bounds(axis, p, size, a, b, sign, None);
    }

    fn add_section_from_bounds(&mut self, axis: usize, p: Vector, size: Vector,
        a: Vector, b: Vector, sign: f64, axial: Option<[f64; 3]>) {
        let u = (axis + 1) % 3;
        let v = (axis + 2) % 3;
        let r = size[u] * 0.5;
        let local = |pt: [f64; 3]| [
            ((pt[u] - p[u]) / r).clamp(-1., 1.),
            ((pt[axis] - p[axis]) / size[axis]).clamp(-0.5, 0.5),
            ((pt[v] - p[v]) / r).clamp(-1., 1.),
        ];
        let lo = local(a);
        let hi = local(b);
        if hi[0] <= lo[0] || hi[2] <= lo[2] { return; }
        let [length, y, yy] = axial.unwrap_or_else(|| {
            let length = hi[1] - lo[1];
            let y = size[axis] * (lo[1] + hi[1]) * 0.5;
            [length, y, y*y + (size[axis]*length).powi(2)/12.]
        });
        if length <= 0. { return; }
        let [area, x, z, xx, zz, xz] = sphere::disk_slice(lo, hi, 1., self.omega.is_some());
        if area <= 0. { return; }
        let weight = sign * std::f64::consts::FRAC_1_PI * length;
        if let Some(w) = self.omega {
            let load = disk_load([w[u],w[axis],w[v]],
                [xx*r*r, area*yy, zz*r*r, x*r*y, xz*r*r, z*r*y]);
            for (i, value) in [u,axis,v].into_iter().zip(load) {
                self.load[i] += weight*value;
            }
        }
        self.fraction += weight * area;
        self.moment[u] += weight * x * r;
        self.moment[v] += weight * z * r;
        self.moment[axis] += weight * area * y;
        if axis == 1 {
            let ends = i32::from(lo[1] == -0.5) - i32::from(hi[1] == 0.5);
            self.slope += sign * area * std::f64::consts::FRAC_1_PI * ends as f64 / size[axis];
        } else {
            let (y, side) = if u == 1 { (0, 2) } else { (2, 0) };
            let chord = |height: f64| {
                let span = (1. - height*height).max(0.).sqrt();
                (hi[side].min(span) - lo[side].max(-span)).max(0.)
            };
            self.slope += weight * (chord(hi[y]) - chord(lo[y])) / r;
        }
    }

    fn finish(self, p: [f64; 3]) -> Immersion {
        if self.fraction <= 1e-12 { return Immersion::default(); }
        Immersion {
            spin_load: self.omega.map(|w| center_load(w, self.load, self.moment, self.fraction)),
            clip_plane: None,
            shape_clipped: true,
            fraction: self.fraction.min(1.),
            gradient: self.slope.max(0.),
            center: std::array::from_fn(|i| p[i] + self.moment[i] / self.fraction),
            touches: true,
            submerged: false,
        }
    }
}

#[test]
fn quarter_cylinder_spin_includes_correlated_radial_offsets() {
    let w = [0.3, -0.8, 1.2];
    for axis in 0..3 {
        let u = (axis + 1) % 3;
        let v = (axis + 2) % 3;
        let mut size = [4.; 3];
        size[axis] = 6.;
        let mut low = [0.; 3];
        low[axis] = -3.;
        let mut cut = CylinderCut { omega: Some(w), ..Default::default() };
        cut.add(axis, [0.; 3], size, low, [3.; 3], 1.);
        let wet = cut.finish([0.; 3]);
        let mid = 8. / (3. * std::f64::consts::PI);
        let radial = 1. - mid*mid;
        let covariance = 2. / std::f64::consts::PI - mid*mid;
        let mut expected = [0.; 3];
        expected[axis] = 2.*radial*w[axis];
        expected[u] = (3.+radial)*w[u] - covariance*w[v];
        expected[v] = (3.+radial)*w[v] - covariance*w[u];
        assert!((wet.fraction - 0.25).abs() < 1e-12);
        assert!(length3(sub3(wet.spin_load.unwrap(), expected)) < 1e-12);
    }
}

// Split the vertical axis once for all 64 columns. Local edits and the
// snapshot may have different origins and pitches. Keep their boundaries
// (including the ends of the snapshot) so thin boards displace water
// continuously. Fall back to midpoint sampling for tall, complex columns.
const N: usize = 8;
fn vertical_cuts(
    grid: Option<&TerrainGrid>,
    lake: Option<&Snapshot>,
    bottom: f64,
    top: f64,
) -> Option<([f64; N + 1], usize)> {
    let mut cuts = [0.; N + 1];
    cuts[0] = bottom;
    cuts[1] = top;
    let mut count = 1;
    let mut split = |origin: f64, pitch: f64, limit: f64| {
        let first = ((bottom - origin) / pitch).floor() + 1.;
        let first = if limit.is_finite() {
            first.max(0.)
        } else {
            first
        };
        for i in 0..=N {
            let index = first + i as f64;
            let y = origin + index * pitch;
            if index > limit || y >= top {
                return Some(());
            }
            if y <= bottom {
                continue;
            }
            let slot = cuts[..=count].partition_point(|v| *v < y);
            if cuts[slot] == y {
                continue;
            }
            if count == N {
                return None;
            }
            cuts.copy_within(slot..=count, slot + 1);
            cuts[slot] = y;
            count += 1;
        }
        None
    };
    if grid.is_some() {
        split(0., CELL_SIZE, f64::INFINITY)?;
    }
    if let Some(l) = lake {
        split(
            l.grid.origin[1],
            l.grid.cell_size[1],
            l.grid.shape[1] as f64,
        )?;
    }
    Some((cuts, count))
}

#[test]
fn sampled_box_spin_distinguishes_disconnected_water_with_identical_centroids() {
    let sample = |tanks: &[Tank]| stratified(None, None, tanks, [-1.; 3], [2.; 3],
        None, None, None, Some([1., 0., 0.]), None);
    let diagonal = sample(&[
        ([-0.75, -0.75, -0.25], [-0.25, -0.25, 0.25]),
        ([0.25, 0.25, -0.25], [0.75, 0.75, 0.25]),
    ]);
    let layers = sample(&[
        ([-0.25, -1., -0.25], [0.25, -0.5, 0.25]),
        ([-0.25, 0.5, -0.25], [0.25, 1., 0.25]),
    ]);
    for (wet, offset, cross) in [(diagonal, 0.5, -0.25), (layers, 0.75, 0.)] {
        assert_eq!(wet.fraction, 1. / 32.);
        assert_eq!(wet.center, [0.; 3]);
        // Each half-stud cube contributes 1/24 about its own X axis.
        let load = wet.spin_load.expect("missing sampled angular momentum");
        assert!((load[0] - (1. / 24. + offset * offset)).abs() < 1e-12);
        assert!((load[1] - cross).abs() < 1e-12);
        assert!(load[2].abs() < 1e-12);
    }
}

#[test]
fn sampled_sphere_clips_dry_corners_and_integrates_wet_octants() {
    let sample = |low| stratified(None, None, &[(low, [1.; 3])], [-1.; 3], [2.; 3],
        Some(([0.; 3], 1.)), None, None, Some([1., 0., 0.]), None);
    assert_eq!(sample([0.75; 3]).fraction, 0.);
    let octant = sample([0.; 3]);
    assert!((octant.fraction - 0.125).abs() < 1e-8);
    for c in octant.center {
        assert!((c - 0.375).abs() < 1e-4);
    }
    let load = octant.spin_load.unwrap();
    assert!((load[0] - 2. * (0.2 - 0.375_f64.powi(2))).abs() < 1e-4);
}

#[test]
fn sampled_cylinder_clips_radial_corners_on_each_axis() {
    for axis in 0..3 {
        let mut omega = [0.; 3];
        omega[axis] = 1.;
        let sample = |low| stratified(None, None, &[(low, [1.; 3])], [-1.; 3], [2.; 3],
            None, Some(axis), None, Some(omega), None);
        assert_eq!(sample([0.75; 3]).fraction, 0.);
        let octant = sample([0.; 3]);
        assert!((octant.fraction - 0.125).abs() < 1e-10);
        let radial = 4. / (3. * std::f64::consts::PI);
        for (i, c) in octant.center.into_iter().enumerate() {
            let expected = if i == axis { 0.5 } else { radial };
            assert!((c - expected).abs() < 1e-10);
        }
        let load = octant.spin_load.unwrap();
        assert!((load[axis] - (0.5 - 2. * radial * radial)).abs() < 1e-10);
    }
}

#[test]
fn sampled_oriented_parts_ignore_empty_corners_and_track_wet_spin() {
    let c = std::f64::consts::FRAC_1_SQRT_2;
    for shape in 1..=5 {
        let body = box_cut::Bounds {
            center: [0.; 3], half: [c, c, 1.],
            axes: [[c,c,0.],[-c,c,0.],[0.,0.,1.]], shape,
        };
        let sample = |low, high| stratified(None, None, &[(low, high)], [-1.; 3],
            [2.; 3], None, None, Some(body), Some([0., 0., 1.]), None);
        let corner = sample([0.75; 3], [1.; 3]);
        assert_eq!(corner.fraction, 0., "shape {shape}");
        // Split along Z: the rotated corner wedge lies entirely at X >= 0.
        let left = sample([-1.; 3], [1., 1., 0.]);
        let right = sample([-1., -1., 0.], [1.; 3]);
        assert!((left.fraction + right.fraction - 1.).abs() < 1e-6, "shape {shape}");
        assert!(left.center[2] < 0. && right.center[2] > 0., "shape {shape}: {left:?} {right:?}");
        for wet in [left, right] {
            assert!(wet.shape_clipped && wet.spin_load.unwrap()[2] > 0.);
        }
    }
}

struct SampleMesh<'a> {
    world: &'a crate::rust_host::world::World,
    part: &'a str,
    center: Vector,
    rotation: [f64; 9],
    half: Vector,
}

// Bound the cost of a big raft to 512 samples.
fn stratified(
    grid: Option<&TerrainGrid>,
    lake: Option<&Snapshot>,
    tanks: &[Tank],
    min: [f64; 3],
    size: [f64; 3],
    sphere: Option<(Vector, f64)>,
    cylinder_axis: Option<usize>,
    oriented: Option<box_cut::Bounds>,
    omega: Option<Vector>,
    mesh: Option<SampleMesh<'_>>,
) -> Immersion {
    let point = |axis: usize, i: usize| min[axis] + size[axis] * (i as f64 + 0.5) / N as f64;
    let top = min[1] + size[1];
    let mut slices = vertical_cuts(grid, lake, min[1], top);
    // Preserve the exact waterline when a large raft spans many edits.
    if let Some((cuts, count)) = &mut slices {
        'bounds: for (a,b) in tanks {
            for y in [a[1],b[1]] {
                if y <= min[1] || y >= top { continue; }
                let slot = cuts[..=*count].partition_point(|v| *v < y);
                if cuts[slot] == y { continue; }
                if *count == N {
                    slices = None;
                    break 'bounds;
                }
                cuts.copy_within(slot..=*count, slot+1);
                cuts[slot] = y;
                *count += 1;
            }
        }
    }
    let exact = slices.is_some();
    let (cuts, count) = slices.unwrap_or(([0.; N + 1], N));
    // Retain cells only when the bounding box is not the solid itself.
    let clip = sphere.is_some() || cylinder_axis.is_some() || oriented.is_some() || mesh.is_some();
    let box_spin = omega.filter(|_| !clip);
    let mut load = [0.; 3];
    let vx = (size[0] / N as f64).powi(2) / 12.;
    let vz = (size[2] / N as f64).powi(2) / 12.;
    let mut slabs = Vec::new();
    let edge = |axis: usize, i: usize| min[axis] + size[axis] * (i as f64 / N as f64);
    let mut depth = 0.;
    let mut slope = 0.;
    let mut center = [0.; 3];
    let origin: [f64; 3] = std::array::from_fn(|i| min[i] + size[i] * 0.5);
    for ix in 0..N {
        for iz in 0..N {
            let x = point(0, ix);
            let z = point(2, iz);
            let cx = (x / CELL_SIZE).floor() as i32;
            let cz = (z / CELL_SIZE).floor() as i32;
            for iy in 0..count {
                let y = if exact {
                    (cuts[iy] + cuts[iy + 1]) * 0.5
                } else {
                    point(1, iy)
                };
                let cy = (y / CELL_SIZE).floor() as i32;
                let voxel = grid.and_then(|g| g.cells.get(&[cx, cy, cz])).copied();
                let (low, high) = if let Some(v) = voxel {
                    let Some((base, end)) = layer(v) else {
                        continue;
                    };
                    let origin = f64::from(cy) * CELL_SIZE;
                    (origin + base, origin + end)
                } else if lake.is_some_and(|l| {
                    let g = &l.grid;
                    let mut idx = 0;
                    for (axis, p) in [x, y, z].into_iter().enumerate() {
                        let n = ((p - g.origin[axis]) / g.cell_size[axis]).floor();
                        if n < 0. || n >= g.shape[axis] as f64 {
                            return false;
                        }
                        idx = idx * g.shape[axis] + n as usize;
                    }
                    l.wet(idx)
                }) || tanks.iter().any(|(a,b)| {
                    x >= a[0] && x < b[0] && y >= a[1] && y < b[1] && z >= a[2] && z < b[2]
                }) {
                    (min[1], top)
                } else {
                    continue;
                };
                let (height, mid) = if exact {
                    let from = cuts[iy].max(low);
                    let to = cuts[iy + 1].min(high);
                    if to <= from {
                        continue;
                    }
                    if from == min[1] {
                        slope += 1.;
                    }
                    if to == top {
                        slope -= 1.;
                    }
                    (to - from, (from + to) * 0.5)
                } else if y >= low && y < high {
                    (size[1] / N as f64, y)
                } else {
                    continue;
                };
                if clip {
                    let (bottom, end) = if exact {
                        (cuts[iy].max(low), cuts[iy + 1].min(high))
                    } else {
                        (edge(1, iy), edge(1, iy + 1))
                    };
                    slabs.push((
                        [edge(0, ix), bottom, edge(2, iz)],
                        [edge(0, ix + 1), end, edge(2, iz + 1)],
                        1.,
                    ));
                }
                let offset = sub3([x, mid, z], origin);
                if let Some(w) = box_spin {
                    // Equal horizontal areas cancel on normalization. Include
                    // each sample's own inertia as well as its offset.
                    let [dx, dy, dz] = offset;
                    let sample = disk_load(w, [
                        dx * dx + vx, dy * dy + height * height / 12., dz * dz + vz,
                        dx * dy, dx * dz, dy * dz,
                    ]);
                    load = add3(load, scale3(sample, height));
                }
                depth += height;
                center = add3(center, scale3(offset, height));
            }
        }
    }
    if depth <= 0. {
        return Immersion::default();
    }
    let scale = 1. / (size[1] * (N * N) as f64);
    let mut wet = Immersion {
        spin_load: box_spin.map(|w| center_load(w, load, center, depth)),
        clip_plane: None,
        shape_clipped: false,
        fraction: (depth * scale).min(1.),
        gradient: (slope * scale).max(0.),
        center: std::array::from_fn(|i| origin[i] + center[i] / depth),
        touches: true,
        submerged: false,
    };
    if wet.fraction >= 1. - 1e-9 {
        return wet;
    }
    if let Some((p, r)) = sphere {
        if !sphere::plane(&mut wet, p, r) {
            box_cut::merge_slabs(&mut slabs, 1);
            let mut cut = sphere::Cut::default();
            cut.omega = omega;
            for (a, b, sign) in slabs {
                cut.add(p, r, a, b, sign);
            }
            return cut.finish(p, r);
        }
    } else if let Some(axis) = cylinder_axis {
        box_cut::merge_slabs(&mut slabs, 1);
        let mut cut = CylinderCut { omega, ..Default::default() };
        for (a, b, sign) in slabs {
            cut.add(axis, origin, size, a, b, sign);
        }
        return cut.finish(origin);
    } else if let Some(body) = oriented {
        box_cut::merge_slabs(&mut slabs, 1);
        return clip_oriented(body, omega, |add| {
            for (a, b, sign) in slabs {
                add(a, b, sign);
            }
        });
    } else if let Some(mesh) = mesh {
        // Coalesce adjacent samples before charging the triangle budget.
        // Missing geometry or an over-budget cut retains the coarse estimate.
        box_cut::merge_slabs(&mut slabs, 1);
        return box_cut::mesh(mesh.world, mesh.part, mesh.center, mesh.rotation, mesh.half,
            omega, |add| {
                for (a, b, sign) in slabs {
                    add(a, b, sign);
                }
            }).unwrap_or(wet);
    }
    wet
}
