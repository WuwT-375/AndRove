//! Keep the box broad phase. Only when its bounds overlap do we need the
//! shape-aware narrow phase for rotated or non-box primitive parts.
use super::*;
use geometry::PosedPrimitive as Solid;
const ROTATED: u8 = 8;

pub(super) fn oriented(shape: u8, rot: &[f64; 9]) -> u8 {
    if shape == 1
        && rot != &IDENTITY_ROT
        && rot.iter().any(|v| v.abs() > 1e-7 && v.abs() < 1. - 1e-7)
    {
        shape | ROTATED
    } else {
        shape
    }
}
pub(super) const MESH: u8 = 16;

#[derive(Clone, Default)]
pub(super) struct MeshCache {
    bytes: usize,
    entries: HashMap<Arc<str>, Option<Rc<geometry::FixedGeometry>>>,
}

impl MeshCache {
    pub(super) fn storage_bytes(&self) -> usize {
        self.bytes + self.entries.capacity()
            * std::mem::size_of::<(Arc<str>, Option<Rc<geometry::FixedGeometry>>)>()
    }

    pub(super) fn forget(&mut self, id: &str) {
        if let Some(Some(old)) = self.entries.remove(id) {
            self.bytes -= old.cache_reservation();
        }
    }
}

impl Scene {
    pub(super) fn mesh(
        &self,
        ctx: &world::WorldRef,
        col: &StaticCollider,
    ) -> Option<Rc<geometry::FixedGeometry>> {
        MeshCache::lookup(&self.meshes, ctx, col)
    }
}

impl MeshCache {
    pub(super) fn lookup(
        meshes: &RefCell<Self>,
        ctx: &world::WorldRef,
        col: &StaticCollider,
    ) -> Option<Rc<geometry::FixedGeometry>> {
        if col.shape & MESH == 0 {
            return None;
        }
        if let Some(found) = meshes.borrow().entries.get(&col.id) {
            return found.clone();
        }
        let item = geometry::FixedGeometry::load(ctx, &col.id).map(|mut mesh| {
            mesh.index_triangles(Self::BUDGET);
            Rc::new(mesh)
        });
        Self::remember(meshes, col, item.clone());
        item
    }

    pub(super) const BUDGET: usize = 2 * 1024 * 1024;

    pub(super) fn remember(meshes: &RefCell<Self>, col: &StaticCollider,
        item: Option<Rc<geometry::FixedGeometry>>) {
        let bytes = item.as_ref().map_or(0, |m| m.cache_reservation());
        if bytes > Self::BUDGET {
            return;
        }
        let mut cache = meshes.borrow_mut();
        if cache.entries.len() >= 256 || cache.bytes + bytes > Self::BUDGET {
            cache.entries.clear();
            cache.bytes = 0;
        }
        cache.bytes += bytes;
        cache.entries.insert(col.id.clone(), item);
    }
}

pub(super) fn kind(ctx: &world::WorldRef, id: &str, rot: &[f64; 9]) -> u8 {
    let w = ctx.borrow();
    let shape = oriented(geometry::simulation_shape(&w, id), rot);
    if geometry::fixed_mesh(&w, id) {
        shape | MESH
    } else {
        shape
    }
}
pub(super) fn posed(ctx: &world::WorldRef, id: &str, shape: u8, bb: Aabb3) -> Option<Solid> {
    if shape == 1 {
        return Some(Solid {
            position: scale3(add3(bb.min, bb.max), 0.5),
            size: sub3(bb.max, bb.min),
            rotation: IDENTITY_ROT,
            shape: 1,
        });
    }
    let (position, rotation) = read_part_frame(ctx, id)?;
    Some(Solid {
        position,
        rotation,
        size: read_part_size(ctx, id)?,
        shape: (shape & 7) as i64,
    })
}
// Construct the member only for broad-phase hits. Sensors use the
// physical size, without the solver's minimum-thickness padding.
pub(super) fn sensor(b: &SimulatedAssembly, m: MemberView<'_>) -> Solid {
    let (position, rotation) = if b.members.is_empty() {
        (b.step_start, b.rot)
    } else {
        compose_frame(b.step_start, b.rot, *m.rel_pos, *m.rel_rot)
    };
    Solid {
        position,
        rotation,
        size: scale3(m.half_size, 2.),
        shape: m.shape as i64,
    }
}

pub(super) fn crossing(a: Solid, b: Solid, delta: [f64; 3]) -> bool {
    if oriented(a.shape as u8, &a.rotation) == 1 && oriented(b.shape as u8, &b.rotation) == 1 {
        return true;
    }
    a.crosses(&b, delta).unwrap_or(true)
}

pub(super) fn stationary(ctx: &world::WorldRef, id: &str) -> Option<Solid> {
    let (position, rotation) = read_part_frame(ctx, id)?;
    let shape = geometry::simulation_shape(&ctx.borrow(), id);
    Some(Solid {
        position,
        rotation,
        shape: shape as i64,
        size: read_part_size(ctx, id)?,
    })
}

pub(super) fn mesh_crossing(
    mesh: &geometry::FixedGeometry,
    pose: Solid,
    other: Solid,
    relative: [f64; 3],
) -> bool {
    let delta = mul_mat_vec(&transpose_mat(&pose.rotation), relative);
    mesh.cast(&relative_to(&pose, &other), delta)
        .map_or(true, |hit| hit.is_some())
}

// For convex primitives a translation has at most one contact interval.
// Reuse the forward hit and cast back from the final pose for the exit.
// Keep the conservative broad-phase window if the solver cannot converge.
fn timed_crossing(mut a:Solid,b:Solid,delta:[f64;3],window:Option<&mut (f64,f64)>)->bool {
    let Some(window)=window else {return crossing(a,b,delta)};
    if oriented(a.shape as u8,&a.rotation)==1 && oriented(b.shape as u8,&b.rotation)==1 {
        return true;
    }
    let length=len3(delta);
    if length<1e-9 {return crossing(a,b,delta);}
    let direction=scale3(delta,length.recip());
    let entry=match a.sweep_direction(&b,direction,length) {
        Ok(Some((distance,_,_)))=>distance,
        Ok(None)=>return false,
        Err(_)=>return true,
    };
    if entry>length+1e-7 {return false;}
    a.position=add3(a.position,delta);
    if let Ok(Some((back,_,_)))=a.sweep_direction(&b,scale3(direction,-1.),length) {
        let first=(entry/length).clamp(0.,1.);
        *window=(first,(1.-back/length).clamp(first,1.));
    }
    true
}

pub(super) fn moving_crossing(
    ctx: &world::WorldRef,
    a: &SimulatedAssembly,
    left: MemberView<'_>,
    b: &SimulatedAssembly,
    right: MemberView<'_>,
    delta: [f64; 3],
    window: Option<&mut (f64,f64)>,
) -> bool {
    let p = sensor(a, left);
    let q = sensor(b, right);
    if let Some((_, mesh)) = a.local_geometry(ctx, left.id) {
        if let Some((_, target)) = b.local_geometry(ctx, right.id) {
            let motion = mul_mat_vec(&transpose_mat(&q.rotation), delta);
            return mesh
                .at_pose(&relative_to(&q, &p))
                .sweep_mesh(target, motion)
                .map_or(true, |hit| hit.is_some());
        }
        return mesh_crossing(mesh, p, q, scale3(delta, -1.));
    }
    if let Some((_, mesh)) = b.local_geometry(ctx, right.id) {
        return mesh_crossing(mesh, q, p, delta);
    }
    timed_crossing(p,q,delta,window)
}

pub(super) fn moving_touch(
    ctx: &world::WorldRef,
    assemblies: &[SimulatedAssembly],
    left: &TouchCandidate<'_>,
    right: &TouchCandidate<'_>,
) -> bool {
    for (a, b) in [(left, right), (right, left)] {
        let assembly = &assemblies[a.assembly_idx as usize];
        if let Some((index, mesh)) = assembly.local_geometry(ctx, a.id) {
            let target = &assemblies[b.assembly_idx as usize];
            if let Some((j, other)) = target.local_geometry(ctx, b.id) {
                let pose = relative_to(&piece(target, j), &piece(assembly, index));
                return mesh.at_pose(&pose).touches_mesh(other).unwrap_or(true);
            }
            if let Some(other) = posed(ctx, b.id, b.shape, b.bounds) {
                return mesh
                    .touches_part(&relative_to(&piece(assembly, index), &other))
                    .unwrap_or(true);
            }
        }
    }
    touches(ctx, left, right.id, right.shape, right.bounds)
}

pub(super) fn fixed_crossing(
    ctx: &world::WorldRef,
    meshes: &RefCell<MeshCache>,
    assembly: &SimulatedAssembly,
    member: &str,
    a: Solid,
    col: &StaticCollider,
    delta: [f64; 3],
    window: Option<&mut (f64,f64)>,
) -> bool {
    if col.shape & MESH == 0 {
        if let Some((_, mesh)) = assembly.local_geometry(ctx, member) {
            if let Some(other) = posed(ctx, &col.id, col.shape, col.bounds) {
                return mesh_crossing(mesh, a, other, scale3(delta, -1.));
            }
        }
    }
    if oriented(a.shape as u8, &a.rotation) == 1 && col.shape == 1 {
        return true;
    }
    if let Some(mesh) = MeshCache::lookup(meshes, ctx, col) {
        if let Some((_, local)) = assembly.local_geometry(ctx, member) {
            return local
                .at_pose(&a)
                .sweep_mesh(&mesh, delta)
                .map_or(true, |v| v.is_some());
        }
        return mesh.cast(&a, delta).map_or(true, |v| v.is_some());
    }
    posed(ctx, &col.id, col.shape, col.bounds).is_none_or(|b| timed_crossing(a,b,delta,window))
}

type LocalGeometry = std::cell::OnceCell<Option<geometry::FixedGeometry>>;

// Only assemblies with decoded shapes need extra storage. Keep the loose
// part fast path and allocate slots only for mesh members of welded bodies.
pub(super) enum MovingMeshes {
    Loose(LocalGeometry),
    Welded(HashMap<Arc<str>, (usize, LocalGeometry)>),
}

impl MovingMeshes {
    pub(super) fn collect(
        ctx: &world::WorldRef,
        root: &str,
        members: &[MemberInit],
    ) -> Option<Box<Self>> {
        let w = ctx.borrow();
        if members.is_empty() {
            return geometry::moving_mesh(&w, root)
                .then(|| Box::new(Self::Loose(LocalGeometry::new())));
        }
        let mut meshes = HashMap::new();
        for (i, m) in members.iter().enumerate() {
            if (m.can_collide || m.can_touch) && geometry::moving_mesh(&w, &m.id) {
                meshes.insert(m.id.clone(), (i, LocalGeometry::new()));
            }
        }
        (!meshes.is_empty()).then(|| Box::new(Self::Welded(meshes)))
    }
}

impl SimulatedAssembly {
    pub(super) fn local_geometry(
        &self,
        ctx: &world::WorldRef,
        id: &str,
    ) -> Option<(usize, &geometry::FixedGeometry)> {
        let (index, slot) = match self.local_mesh.as_deref()? {
            MovingMeshes::Loose(slot) => (0, slot),
            MovingMeshes::Welded(meshes) => {
                let (index, slot) = meshes.get(id)?;
                (*index, slot)
            }
        };
        let mesh = slot
            .get_or_init(|| geometry::FixedGeometry::local(ctx, id))
            .as_ref()?;
        Some((index, mesh))
    }
}

pub(super) fn relative_to(part: &Solid, other: &Solid) -> Solid {
    let inverse = transpose_mat(&part.rotation);
    Solid {
        position: mul_mat_vec(&inverse, sub3(other.position, part.position)),
        rotation: mul_mat(&inverse, &other.rotation),
        ..*other
    }
}

pub(super) fn resting_mesh(
    ctx: &world::WorldRef,
    meshes: &RefCell<MeshCache>,
    id: &Arc<str>,
    bounds: Aabb3,
) -> Option<Rc<geometry::FixedGeometry>> {
    if !geometry::fixed_mesh(&ctx.borrow(), id) { return None; }
    MeshCache::lookup(meshes, ctx, &StaticCollider::passive(ctx, id, bounds)?)
}

pub(super) fn resting_touch(
    ctx: &world::WorldRef,
    meshes: &RefCell<MeshCache>,
    a: &Arc<str>, ba: Aabb3,
    b: &Arc<str>, bb: Aabb3,
) -> bool {
    match (resting_mesh(ctx, meshes, a, ba), resting_mesh(ctx, meshes, b, bb)) {
        (Some(left), Some(right)) => left.touches_mesh(&right).unwrap_or(true),
        (Some(left), None) => stationary(ctx,b).and_then(|p| left.touches_part(&p)).unwrap_or(true),
        (None, Some(right)) => stationary(ctx,a).and_then(|p| right.touches_part(&p)).unwrap_or(true),
        (None, None) => stationary(ctx,a).zip(stationary(ctx,b))
            .is_none_or(|(a,b)| crossing(a,b,[0.;3])),
    }
}

pub(super) fn fixed_touch(
    ctx: &world::WorldRef,
    meshes: &RefCell<MeshCache>,
    a: &TouchCandidate<'_>,
    col: &StaticCollider,
    assembly: &SimulatedAssembly,
) -> bool {
    if col.shape & MESH == 0 {
        if let Some((index, mesh)) = assembly.local_geometry(ctx, a.id) {
            if let Some(other) = posed(ctx, &col.id, col.shape, col.bounds) {
                return mesh
                    .touches_part(&relative_to(&piece(assembly, index), &other))
                    .unwrap_or(true);
            }
        }
    }
    if let Some(mesh) = MeshCache::lookup(meshes, ctx, col) {
        if let Some((i, local)) = assembly.local_geometry(ctx, a.id) {
            return local
                .at_pose(&piece(assembly, i))
                .touches_mesh(&mesh)
                .unwrap_or(true);
        }
        return posed(ctx, a.id, a.shape, a.bounds)
            .and_then(|a| mesh.touches_part(&a))
            .unwrap_or(true);
    }
    touches(ctx, a, &col.id, col.shape, col.bounds)
}

fn moving(b: &SimulatedAssembly) -> Solid {
    Solid {
        position: b.pos,
        rotation: b.rot,
        size: scale3(b.collision_half(), 2.),
        shape: b.shape as i64,
    }
}
pub(super) fn piece(b: &SimulatedAssembly, index: usize) -> Solid {
    if !b.compound() {
        return moving(b);
    }
    let m = &b.members[index];
    let (position, rotation) = compose_frame(b.pos, b.rot, m.rel_pos, m.rel_rot);
    Solid {
        position,
        rotation,
        size: m.half_size.map(|n| n.max(0.05) * 2.),
        shape: m.shape as i64,
    }
}

// The walker box includes the standing clearance below the root. Preserve
// that support volume, but reject empty corners of a moving part's bounds
// before publishing a touch or applying a separation impulse.
fn walker_overlap(ctx: &world::WorldRef, rider: &SimulatedAssembly, deck: &SimulatedAssembly, member: usize) -> bool {
    let part = piece(deck, member);
    let mesh = deck.local_geometry(ctx, deck.contact_id(member).0);
    if mesh.is_none() && oriented(part.shape as u8, &part.rotation) == 1 { return true; }
    let bounds = rider.contact_bounds();
    let body = Solid {
        position: scale3(add3(bounds.min, bounds.max), 0.5),
        size: sub3(bounds.max, bounds.min),
        rotation: IDENTITY_ROT,
        shape: 1,
    };
    if let Some((_, mesh)) = mesh {
        return mesh.overlaps(&relative_to(&part, &body)).unwrap_or(false);
    }
    geometry::primitives_overlap(&body, &part).unwrap_or(true)
}

pub(super) fn pair(ctx: &world::WorldRef, a: &SimulatedAssembly, i: usize, b: &SimulatedAssembly, j: usize) -> bool {
    if a.walk.is_some() && b.humanoid_id.is_none() {
        return walker_overlap(ctx, a, b, j);
    }
    if b.walk.is_some() && a.humanoid_id.is_none() {
        return walker_overlap(ctx, b, a, i);
    }
    a.humanoid_id.is_some()
        || b.humanoid_id.is_some()
        || crossing(piece(a, i), piece(b, j), [0.; 3])
}
pub(super) fn touches(
    ctx: &world::WorldRef,
    a: &TouchCandidate<'_>,
    b: &str,
    shape: u8,
    bb: Aabb3,
) -> bool {
    if a.shape == 1 && shape == 1 {
        return true;
    }
    posed(ctx, a.id, a.shape, a.bounds)
        .zip(posed(ctx, b, shape, bb))
        .and_then(|(pa, pb)| geometry::primitives_overlap(&pa, &pb))
        .unwrap_or(true)
}
pub(super) fn dynamic(ctx: &world::WorldRef, a: &SimulatedAssembly, b: &SimulatedAssembly) -> bool {
    if a.walk.is_some() || b.walk.is_some() {
        return pair(ctx, a, 0, b, 0);
    }
    if a.humanoid_id.is_some()
        || b.humanoid_id.is_some()
        || (oriented(a.shape, &a.rot) == 1 && oriented(b.shape, &b.rot) == 1)
    {
        return true;
    }
    geometry::primitives_overlap(&moving(a), &moving(b)).unwrap_or(true)
}

#[test]
fn compound_mesh_landing_clips_both_feet_at_impact_and_recovery() {
    let rect = |lo:f64,hi:f64,y:f64| (0..8).map(|i| [
        if i&1==0 {lo} else {hi}, if i&2==0 {0.} else {y},
        if i&4==0 {-1.} else {1.}
    ]).collect::<Vec<_>>();
    let feet = geometry::FixedGeometry::from_hulls(vec![rect(-4.,-2.,1.),rect(1.,4.,1.)]);
    let deck = geometry::FixedGeometry::from_hulls(vec![rect(-3.,3.,-1.)]);
    for (height,dir) in [(6.,[0.,-1.,0.]),(-0.2,[0.;3]),(-0.2,[0.,-1.,0.])] {
        let pose = Solid { position:[0.,height,0.],rotation:IDENTITY_ROT,size:[8.,1.,2.],shape:1 };
        let (travel,face,depth) = mesh_cast(&feet,&pose,&deck,dir,8.).unwrap();
        assert!((travel-height.max(0.)).abs()<1e-6);
        assert!((depth-(-height).max(0.)).abs()<1e-6);
        assert!((face.area-6.).abs()<1e-6,"area {} at {height}",face.area);
        assert!(len3(sub3(face.point,[0.5,0.,0.]))<1e-6,"{:?}",face.point);
        assert!(len3(sub3(face.normal,[0.,1.,0.]))<1e-6);
    }
}

#[test]
fn swept_box_mesh_reports_clipped_patch_at_impact() {
    let cube = |offset: f64| geometry::FixedGeometry::from_hulls(vec![(0..8).map(|i| [
        offset + if i & 1 == 0 { -1. } else { 1. },
        if i & 2 == 0 { -1. } else { 1. },
        if i & 4 == 0 { -1. } else { 1. },
    ]).collect()]);
    let moving = cube(2.);
    let target = cube(0.);
    let pose = Solid {
        position:[0.5,6.,0.25], rotation:[0.,-1.,0.,1.,0.,0.,0.,0.,1.],
        size:[6.;3], shape:1,
    };
    let cast = |pose: &Solid, distance| mesh_cast(&moving,pose,&target,[0.,-1.,0.],distance);
    assert!(cast(&pose,5.99).is_none());
    let (travel,face,depth) = cast(&pose,6.).unwrap();
    assert!((travel-6.).abs()<1e-7 && depth.abs()<1e-7);
    assert!((face.area-1.5*1.75).abs()<1e-7, "area {}",face.area);
    assert!(len3(sub3(face.point,[0.25,1.,0.125]))<1e-7);
    assert!(len3(sub3(face.normal,[0.,1.,0.]))<1e-7);
    for x in [2.,2.1] {
        assert!(cast(&Solid { position:[x,6.,0.25],..pose },20.).is_none());
    }
}

#[test]
fn mesh_cast_recovers_deep_hull_overlap_at_rest_and_in_motion() {
    let cube = |x: f64, half: f64| (0..8).map(|i| [
        x + if i & 1 == 0 { -half } else { half },
        if i & 2 == 0 { -half } else { half },
        if i & 4 == 0 { -half } else { half },
    ]).collect::<Vec<_>>();
    let local = geometry::FixedGeometry::from_hulls(vec![cube(0.2,0.4)]);
    let pose = Solid { position:[0.6,0.3,0.], rotation:IDENTITY_ROT, size:[1.2;3], shape:1 };
    let single = geometry::FixedGeometry::from_hulls(vec![cube(0.,1.)]);
    let compound = geometry::FixedGeometry::from_hulls(vec![cube(0.,1.),cube(2.,1.)]);
    for (target, axis, depth) in [(&single,0,0.6),(&compound,1,1.1)] {
        for dir in [[0.;3],[-1.,0.,0.]] {
            let (d,face,correction) = mesh_cast(&local,&pose,target,dir,len3(dir)).unwrap();
            assert_eq!(d,0.);
            assert!((face.normal[axis]-1.).abs()<1e-6);
            assert!((face.point[axis]-1.).abs()<1e-6);
            assert!((depth-correction).abs()<1e-6);
            for (extra,hit) in [(-1e-4,true),(1e-4,false)] {
                let position = add3(pose.position,scale3(face.normal,correction+extra));
                let shifted = local.at_pose(&Solid { position,..pose });
                assert_eq!(shifted.intersects_mesh(target),Some(hit));
            }
        }
    }
    let gap = geometry::FixedGeometry::from_hulls(vec![cube(-2.,1.),cube(2.,1.)]);
    let centered = Solid { position: [-0.2,0.,0.], ..pose };
    assert!(mesh_cast(&local,&centered,&gap,[0.;3],0.).is_none());
    let (d,_,depth) = mesh_cast(&local,&centered,&gap,[1.,0.,0.],2.).unwrap();
    assert!((d-0.6).abs()<1e-6 && depth==0.);
}

// Relative motion transformed into mesh space can carry float rounding
// across a tangent seam. Only suppress it below the full sweep tolerance.
fn local_slide_direction(dir: [f64;3], distance: f64) -> [f64;3] {
    dir.map(|v| if v.abs() < 1e-7 && v.abs()*distance < 1e-6 { 0. } else { v })
}

pub(super) fn mesh_cast(
    local: &geometry::FixedGeometry,
    pose: &Solid,
    target: &geometry::FixedGeometry,
    dir: [f64; 3],
    distance: f64,
) -> Option<(f64, summaries::Face, f64)> {
    if let (Some(source),Some(fixed)) = (local.box_hull(),target.box_hull()) {
        return box_contact::sweep_mesh_boxes(pose,&source,&fixed,dir,distance);
    }
    for retreat in [0., 1e-3, 0.05, 0.35] {
        let mut start = *pose;
        start.position = sub3(start.position, scale3(dir, retreat));
        let source = local.at_pose(&start);
        let recovery = || {
            let (point,normal,depth) = source.hull_exit(target)?;
            let face = box_contact::translated_mesh_pair_face(
                &source,target,point,normal,scale3(normal,depth),
            );
            Some((0.,face,depth))
        };
        if dir == [0.; 3] {
            return recovery();
        }
        let (d, point, normal) = source
            .sweep_mesh(target, scale3(dir, distance + retreat))
            .ok()??;
        if normal == [0.; 3] {
            if retreat == 0. {
                if let Some(hit) = recovery() {
                    return Some(hit);
                }
                let slide = local_slide_direction(dir,distance);
                if let Ok(hit) = spin::sliding_mesh(pose,target,Some(local),slide,distance) {
                    return hit;
                }
            }
            continue;
        }
        let closing = -dot3(normal, dir);
        if closing <= 1e-7 {
            return None;
        }
        let travel = d - retreat;
        let face = box_contact::translated_mesh_pair_face(
            &source,target,point,normal,scale3(dir,d),
        );
        return Some((travel.max(0.), face, (-travel).max(0.) * closing));
    }
    None
}

pub(super) fn overlap_face(
    part: &Solid,
    mesh: &geometry::FixedGeometry,
) -> Option<(summaries::Face, f64)> {
    overlap_patch(part,mesh, |_| {})
}

pub(super) fn overlap_patch(
    part: &Solid, mesh: &geometry::FixedGeometry, emit: impl FnMut([f64;3]),
) -> Option<(summaries::Face, f64)> {
    let (point, normal, depth) = mesh.primitive_contact(part)?;
    let mut corrected = *part;
    corrected.position = add3(part.position, scale3(normal, depth));
    Some((
        box_contact::mesh_patch(&corrected, mesh, point, normal, None, emit),
        depth,
    ))
}

pub(super) fn fixed_cast(
    ctx: &world::WorldRef,
    scene: &Scene,
    assembly: &SimulatedAssembly,
    member: &str,
    body: &Solid,
    col: &StaticCollider,
    dir: [f64; 3],
    distance: f64,
) -> Option<(f64, summaries::Face, f64)> {
    let mut solid = *body;
    let mesh = scene.mesh(ctx, col);
    if let (Some(target), Some((_, local))) = (&mesh, assembly.local_geometry(ctx, member)) {
        return mesh_cast(local, body, target, dir, distance);
    }
    if let Some(target) = &mesh {
        if body.shape != 0 {
            if let Some((face, depth)) = overlap_face(body, target) {
                return Some((0., face, depth));
            }
            if dir == [0.; 3] {
                return None;
            }
        }
    }
    let target = if mesh.is_none() {
        Some(posed(ctx, &col.id, col.shape, col.bounds)?)
    } else {
        None
    };
    if body.shape == 0 {
        let [x, y, z] = body.size;
        let radius = 0.5 * x.min(y).min(z);
        // A cast cannot recover a center inside a shell by retreating
        // along an arbitrary velocity. Separate first, even at rest.
        if Aabb3::from_center_extents(body.position, [radius; 3]).overlaps(&col.bounds, 0.) {
            let contact = match &mesh {
                Some(m) => m.ball_contact(body),
                None => round::member_contact(body, target.as_ref()?, dir)
                    .map(|(face, depth)| (face.normal, depth)),
            };
            if let Some((normal, depth)) = contact.filter(|(_, d)| *d > 1e-7) {
                let point = add3(body.position, scale3(normal, depth - radius));
                return Some((
                    0.,
                    summaries::Face {
                        point,
                        normal,
                        length: 0.,
                        area: 0.,
                    },
                    depth,
                ));
            }
        }
        if distance == 0. && dir == [0.; 3] {
            return None;
        }
    }
    if let Some(other) = target.as_ref() {
        let local_mesh = assembly.local_geometry(ctx, member);
        if other.shape == 0 && body.shape != 0 {
            // Solve in the moving member's frame, but keep the witness
            // on the anchored sphere after the position correction.
            let [x, y, z] = other.size;
            let radius = x.min(y).min(z) * 0.5;
            let hit = |travel, normal, depth| {
                let point = add3(other.position, scale3(normal, radius));
                (
                    travel,
                    summaries::Face {
                        point,
                        normal,
                        length: 0.,
                        area: 0.,
                    },
                    depth,
                )
            };
            let reverse = scale3(dir, -1.);
            let bounds = Aabb3::from_center_extents(
                body.position,
                world_extents(&body.rotation, scale3(body.size, 0.5)),
            );
            if bounds.overlaps(&col.bounds, 0.) {
                let overlap = match local_mesh {
                    Some((_, m)) => m
                        .ball_contact(&relative_to(body, other))
                        .map(|(n, d)| (mul_mat_vec(&body.rotation, n), d)),
                    None => round::member_contact(other, body, reverse)
                        .map(|(face, d)| (face.normal, d)),
                };
                if let Some((n, d)) = overlap.filter(|(_, d)| *d > 1e-7) {
                    return Some(hit(0., scale3(n, -1.), d));
                }
            }
            if dir == [0.; 3] {
                return None;
            }
            if local_mesh.is_none() {
                let (travel, n, d) =
                    round::cast_sphere(other.position, radius, body, reverse, distance)?;
                return Some(hit(travel, scale3(n, -1.), d));
            }
        }
        if let Some((_, local)) = local_mesh {
            // Reverse the translation in the moving mesh's frame. Transform
            // the contact back at impact, not at the start of the flight.
            // Near quarter turns the broad phase rounds a box to its
            // world bounds. Recover its authored pose for a close fit.
            let exact = if col.shape == 1 {
                posed(ctx,&col.id,col.shape | ROTATED,col.bounds)
            } else { None };
            let mut source = relative_to(body, exact.as_ref().unwrap_or(other));
            if other.shape != 0 {
                if let Some((mut face, depth)) = overlap_face(&source, local) {
                    face.normal = scale3(mul_mat_vec(&body.rotation, face.normal), -1.);
                    face.point = add3(
                        add3(body.position, scale3(face.normal, depth)),
                        mul_mat_vec(&body.rotation, face.point),
                    );
                    return Some((0., face, depth));
                }
                if dir == [0.; 3] {
                    return None;
                }
            }
            let reverse = scale3(mul_mat_vec(&transpose_mat(&body.rotation), dir), -1.);
            let start = source.position;
            let world_hit = |travel:f64, mut face:summaries::Face, depth:f64| {
                face.normal = scale3(mul_mat_vec(&body.rotation, face.normal), -1.);
                face.point = add3(
                    add3(body.position, scale3(dir, travel)),
                    mul_mat_vec(&body.rotation, face.point),
                );
                (travel.max(0.), face, depth)
            };
            for retreat in [0., 1e-3, 0.05, 0.35] {
                source.position = sub3(start, scale3(reverse, retreat));
                match local.cast(&source, scale3(reverse, distance + retreat)) {
                    Ok(None) => return None,
                    Ok(Some((d, point, n))) if n != [0.; 3] => {
                        let closing = -dot3(reverse, n);
                        if closing <= 1e-7 {
                            return None;
                        }
                        let travel = d - retreat;
                        source.position = add3(start, scale3(reverse, travel));
                        let face = box_contact::mesh_face(&source, local, point, n);
                        return Some(world_hit(travel, face, (-travel).max(0.) * closing));
                    }
                    Ok(Some(_)) if retreat == 0. => {
                        let slide = local_slide_direction(reverse,distance);
                        if let Ok(hit) = spin::sliding_mesh(&source,local,None,slide,distance) {
                            return hit.map(|(d,face,depth)| world_hit(d,face,depth));
                        }
                    }
                    _ => continue,
                }
            }
            return None;
        }
        if body.shape != 0 && other.shape != 0 {
            let extents = world_extents(&body.rotation, scale3(body.size, 0.5));
            if Aabb3::from_center_extents(body.position, extents).overlaps(&col.bounds, -1e-7) {
                if let Some((mut face, depth)) =
                    round::member_contact(body, other, dir).filter(|(_, d)| *d > 1e-7)
                {
                    // Member contacts are centered between the penetrated
                    // surfaces. Only the moving side receives the correction.
                    face.point = add3(face.point, scale3(face.normal, depth * 0.5));
                    return Some((0., face, depth));
                }
            }
            if dir == [0.; 3] {
                return None;
            }
        }
        if body.shape == 1 && other.shape == 1 {
            return box_contact::fixed(body, other, dir, distance);
        }
        if matches!((body.shape, other.shape), (3 | 4, 1 | 3 | 4) | (1, 3 | 4)) {
            return poly::fixed(body, other, dir, distance);
        }
        if body.shape == 2
            && other.shape == 2
            && len3(cross3(col0(&body.rotation), col0(&other.rotation))) < 1e-7
        {
            return drum::fixed_parallel(body, other, dir, distance);
        }
        if body.shape == 2 && matches!(other.shape, 1 | 3 | 4) {
            if let Some(hit) = drum::fixed_face(body, other, dir, distance) {
                return Some(hit);
            }
        }
        if other.shape == 2 && matches!(body.shape, 1 | 3 | 4) {
            // Cast the drum in the moving part's frame to retain the clipped
            // cap or side instead of falling back to a single convex witness.
            if let Some((d, mut face, depth)) = drum::fixed_face(other, body, scale3(dir, -1.), distance) {
                face.normal = scale3(face.normal, -1.);
                let offset = add3(scale3(dir, d), scale3(face.normal, depth));
                face.point = add3(face.point, offset);
                return Some((d, face, depth));
            }
        }
        if body.shape == 0 && other.shape <= 5 {
            let [x, y, z] = scale3(body.size, 0.5);
            let (d, normal, depth) =
                round::cast_sphere(body.position, x.min(y).min(z), other, dir, distance)?;
            let point = sub3(
                add3(body.position, scale3(dir, d)),
                scale3(normal, x.min(y).min(z) - depth),
            );
            return Some((
                d,
                summaries::Face {
                    length: 0.,
                    normal,
                    point,
                    area: 0.,
                },
                depth,
            ));
        }
    }
    let cast = |from: &Solid, limit| {
        if let Some(mesh) = &mesh {
            mesh.cast(from, scale3(dir, limit))
        } else {
            from.sweep_direction(target.as_ref().unwrap(), dir, limit)
        }
    };
    // A convex cast starting on the boundary can return a zero normal.
    // Retry from behind the contact to distinguish sliding from impact.
    for retreat in [0., 1e-3, 0.05, 0.35] {
        solid.position = sub3(body.position, scale3(dir, retreat));
        match cast(&solid, distance + retreat) {
            Ok(Some((d, point, n))) if n != [0.; 3] => {
                let travel = d - retreat;
                let depth = (-travel).max(0.) * -dot3(n, dir);
                if dot3(n, dir) >= -1e-7 {
                    return None;
                }
                solid.position = add3(body.position, scale3(dir, travel));
                // A convex witness can lie anywhere along the barrel. Recover
                // the clipped support line at impact before applying friction.
                if let Some(other) = &target {
                    if let Some((mut face, overlap)) = round::barrel_contact(&solid, other) {
                        if face.length > 1e-7 && dot3(n, face.normal) > 1. - 1e-6 {
                            face.point = add3(face.point, scale3(face.normal, overlap * 0.5));
                            return Some((travel.max(0.), face, depth));
                        }
                    }
                }
                // A rounded end has one exact support point. A small lateral
                // error in the convex witness otherwise creates false spin.
                // Keep the clipped witness for contacts along the barrel.
                let point = if solid.shape == 5 && dot3(n, col1(&solid.rotation)).abs() > 1e-6 {
                    solid.world_support(scale3(solid.size, 0.5), scale3(n, -1.))
                } else {
                    point
                };
                let face = match &mesh {
                    Some(mesh) => box_contact::mesh_face(&solid, mesh, point, n),
                    None => summaries::Face {
                        length: 0.,
                        normal: n,
                        point,
                        area: 0.,
                    },
                };
                return Some((travel.max(0.), face, depth));
            }
            Ok(None) => return None,
            Ok(Some(_)) if retreat == 0. && mesh.is_some() => {
                if let Ok(hit) = spin::sliding_mesh(body,mesh.as_deref()?,None,dir,distance) {
                    return hit;
                }
            }
            _ => {}
        }
    }
    None
}

pub(super) fn sweep(
    ctx: &world::WorldRef,
    scene: &Scene,
    a: Solid,
    aa: Aabb3,
    col: &StaticCollider,
    axis: usize,
    delta: f64,
) -> Option<(f64, summaries::Face)> {
    let mesh = scene.mesh(ctx, col);
    let b = if mesh.is_none() {
        Some(posed(ctx, &col.id, col.shape, col.bounds)?)
    } else {
        None
    };
    let cast = |a: Solid, d: f64| {
        if let Some(mesh) = &mesh {
            let mut translation = [0.; 3];
            translation[axis] = d;
            return mesh
                .cast(&a, translation)
                .map(|hit| hit.map(|(t, p, n)| (t.copysign(d), p, n)));
        }
        a.sweep_against(b.as_ref().unwrap(), axis, d)
    };
    let sign = if delta > 0. { -1. } else { 1. };
    let fallback = || {
        let edge = if sign > 0. {
            col.bounds.max[axis] - aa.min[axis]
        } else {
            col.bounds.min[axis] - aa.max[axis]
        };
        if edge * sign > 0.35 || edge * sign < -delta.abs() - 1e-5 {
            return None;
        }
        Some((edge, summaries::Face::between(aa, col.bounds, axis, sign)))
    };
    match cast(a, delta) {
        Ok(None) => None,
        Err(_) => fallback(),
        Ok(Some((travel, point, normal))) => {
            if normal == [0.; 3] {
                // Already touching/penetrating. A second, very short sweep
                // from just behind recovers the real normal; a grazing or
                // separating body must still move freely along the face.
                let mut start = a;
                let retreat = 1e-3;
                start.position[axis] += sign * retreat;
                match cast(start, -sign * retreat) {
                    Ok(Some((t, p, n))) if n[axis] * sign > 1e-5 => Some((
                        t + sign * retreat,
                        summaries::Face {
                            length: 0.,
                            point: p,
                            normal: n,
                            area: 0.,
                        },
                    )),
                    Ok(Some((_, _, n))) if n == [0.; 3] => fallback(),
                    _ => None,
                }
            } else if normal[axis] * sign > 1e-5 {
                Some((
                    travel,
                    summaries::Face {
                        length: 0.,
                        point,
                        normal,
                        area: 0.,
                    },
                ))
            } else {
                None
            }
        }
    }
}
