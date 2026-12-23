//! Analytic contacts for free balls. Normals point from B into A.
use super::*;

impl SimulatedAssembly {
    pub(super) fn free_ball(&self) -> bool {
        self.shape == 0 && self.members.is_empty() && self.humanoid_id.is_none()
    }
}

fn radius(body: &SimulatedAssembly) -> f64 {
    let [x, y, z] = body.collision_half();
    x.min(y).min(z)
}

pub(super) fn supported(a: &SimulatedAssembly, b: &SimulatedAssembly) -> bool {
    a.shape <= 5 && b.shape <= 5
}

pub(super) fn contact(
    a: &SimulatedAssembly,
    b: &SimulatedAssembly,
) -> Option<(summaries::Face, f64)> {
    if a.shape == 1 && b.shape == 1 {
        return box_contact::contact(a, b);
    }
    if poly::pair(a, b) {
        return poly::contact(a, b);
    }
    if drum::parallel(a, b) {
        return drum::contact(a, b);
    }
    if a.shape != 0 && b.shape != 0 && a.shape != 5 && b.shape != 5 {
        return drum::mixed_contact(a, b);
    }
    member_contact(
        &precise::piece(a, 0),
        &precise::piece(b, 0),
        sub3(a.lin_vel, b.lin_vel),
    )
}

// For a circular capsule parallel to a box face, clip the contact line
// to the face itself. A convex sweep may return an arbitrary point along
// the barrel, introducing a tiny closing velocity during pure axial spin.
fn capsule_face(cap:&geometry::PosedPrimitive, block:&geometry::PosedPrimitive)
    -> Option<(summaries::Face,f64)> {
    let r = cap.size[0]*0.5;
    if cap.size[2]!=cap.size[0] || cap.size[1]<cap.size[0] {return None;}
    let span = cap.size[1]*0.5-r;
    let inv = transpose_mat(&block.rotation);
    let delta = mul_mat_vec(&inv,sub3(cap.position,block.position));
    let axis = normalize3(col1(&cap.rotation));
    let dir = mul_mat_vec(&inv,axis);
    let half = scale3(block.size,0.5);
    for i in 0..3 {
        let gap = delta[i].abs()-half[i];
        // A quarter turn stored as f32 leaves a small axial projection.
        if gap<0. || gap>r+1e-7 || dir[i].abs()*span>1e-7 {continue;}
        let (mut lo,mut hi) = (-span,span);
        for k in [(i+1)%3,(i+2)%3] {
            if dir[k].abs()<1e-12 {
                if delta[k].abs()>half[k] {return None;}
            } else {
                let a = (-half[k]-delta[k])/dir[k];
                let b = (half[k]-delta[k])/dir[k];
                lo = lo.max(a.min(b));
                hi = hi.min(a.max(b));
            }
        }
        if lo>hi {continue;}
        let normal = scale3([inv[3*i],inv[3*i+1],inv[3*i+2]],delta[i].signum());
        let point = sub3(add3(cap.position,scale3(axis,(lo+hi)*0.5)),scale3(normal,(r+gap)*0.5));
        return Some((summaries::Face {normal,point,area:0.,length:hi-lo},r-gap));
    }
    None
}

pub(super) fn barrel_contact(a: &geometry::PosedPrimitive, b: &geometry::PosedPrimitive)
    -> Option<(summaries::Face, f64)> {
    match (a.shape, b.shape) {
        (5, 2 | 5) | (2, 5) => drum::parallel_barrels(a, b),
        (5, 1) => capsule_face(a, b),
        (1, 5) => {
            let (mut face, depth) = capsule_face(b, a)?;
            face.normal = scale3(face.normal, -1.);
            Some((face, depth))
        }
        _ => None,
    }
}

// Only the part of the axle clipped to the other face carries pressure.
pub(super) fn barrel_ends(
    a: &geometry::PosedPrimitive, b: &geometry::PosedPrimitive, face: summaries::Face,
) -> Option<[[f64; 3]; 2]> {
    if face.length <= 1e-7 { return None; }
    let axis = match (a.shape, b.shape) {
        (5, 1 | 5) => col1(&a.rotation),
        (1, 5) => col1(&b.rotation),
        (2, _) => col0(&a.rotation),
        (_, 2) => col0(&b.rotation),
        _ => return None,
    };
    if dot3(axis,face.normal).abs() > 2e-6 { return None; }
    let edge = scale3(normalize3(axis), face.length * 0.5);
    Some([sub3(face.point, edge), add3(face.point, edge)])
}

pub(super) fn member_contact(
    a: &geometry::PosedPrimitive,
    b: &geometry::PosedPrimitive,
    v: [f64; 3],
) -> Option<(summaries::Face, f64)> {
    if a.shape != 0 && b.shape != 0 {
        if a.shape == 5 || b.shape == 5 {
            if let Some(hit) = barrel_contact(a,b) {return Some(hit);}
            return drum::convex_contact(a, b, v);
        }
        if a.shape == 2 {
            return drum::posed_contact(a, b, v, b.position);
        }
        if b.shape != 2 {
            return poly::members(a, b, v, 0.).map(|(_, face, depth)| (face, depth));
        }
    }
    let radius = |p: &geometry::PosedPrimitive| p.size[0].min(p.size[1]).min(p.size[2]) * 0.5;
    if a.shape != 0 {
        let (mut face, depth) = member_contact(b, a, scale3(v, -1.))?;
        face.normal = scale3(face.normal, -1.);
        return Some((face, depth));
    }
    let r = radius(a);
    let delta = sub3(a.position, b.position);
    let (normal, depth) = if b.shape == 0 {
        let distance = len3(delta);
        let normal = if distance > 1e-10 {
            scale3(delta, 1. / distance)
        } else {
            let relative = scale3(v, -1.);
            if len3(relative) > 1e-10 {
                normalize3(relative)
            } else {
                [1., 0., 0.]
            }
        };
        (normal, r + radius(b) - distance)
    } else {
        let (normal, gap) =
            surface_distance(delta, &b.rotation, scale3(b.size, 0.5), b.shape as u8);
        (normal, r - gap)
    };
    if depth < -1e-7 {
        return None;
    }
    let point = add3(a.position, scale3(normal, depth * 0.5 - r));
    Some((
        summaries::Face {
            length: 0.,
            point,
            normal,
            area: 0.,
        },
        depth,
    ))
}

// Project an interior point onto the nearest ellipsoid boundary. Measure
// the Lagrange multiplier from its pole at -min_radius² so that points
// very close to a symmetry plane do not lose their shortest-axis offset.
fn inside_capsule(p: [f64; 3], r: [f64; 3], barrel: bool) -> ([f64; 3], f64) {
    let min = r[1];
    let delta = r.map(|x| (x - min) * (x + min));
    let project = |shift: f64| -> [f64; 3] {
        std::array::from_fn(|i| {
            if p[i] == 0. { 0. } else { p[i] * r[i] / (delta[i] + shift) }
        })
    };
    let mut unit = project(0.);
    let norm = dot3(unit, unit);
    if norm <= 1. {
        // On the medial axis the closest points tie. Choose a radial
        // direction for the barrel; an axial one would still be inside.
        let axis = if r[0] == min { 0 } else if barrel { 2 } else { 1 };
        unit[axis] = (1. - norm).sqrt();
    } else {
        let mut lo = 0.;
        let mut hi = min * min;
        for _ in 0..256 {
            let mid = 0.5 * (lo + hi);
            if mid == lo || mid == hi { break; }
            let q = project(mid);
            if dot3(q, q) > 1. { lo = mid; } else { hi = mid; }
        }
        unit = project(hi);
    }
    let normal = normalize3(std::array::from_fn(|i| unit[i] / r[i]));
    let gap = std::array::from_fn(|i| p[i] - unit[i] * r[i]);
    (normal, dot3(gap, normal))
}

pub(crate) fn surface_distance(delta: [f64; 3], rot: &[f64; 9], h: [f64; 3], shape: u8) -> ([f64; 3], f64) {
    if shape == 0 {
        // Ball collision geometry uses the inscribed sphere regardless
        // of orientation. At the center all radial directions tie.
        let length = len3(delta);
        let normal = if length > 0. { scale3(delta, length.recip()) } else { [1.,0.,0.] };
        return (normal, length - h[0].min(h[1]).min(h[2]));
    }
    if shape == 2 {
        return drum::distance(delta, rot, h);
    }
    let p = mul_mat_vec(&transpose_mat(rot), delta);
    if shape == 5 {
        let (cap, span) = geometry::part_mass_properties::capsule_dimensions(scale3(h, 2.));
        let offset = [p[0], p[1] - p[1].clamp(-span, span), p[2]];
        if h[0] != cap || h[2] != cap {
            let radii = [h[0], cap, h[2]];
            let closest = geometry::closest_primitive(offset, radii, 0).unwrap_or(offset);
            let (normal, gap) = if closest == offset {
                inside_capsule(offset, radii, span > 0.)
            } else {
                // Use the surface gradient even for sub-epsilon separations.
                let grad = std::array::from_fn(|i| closest[i] / (radii[i] * radii[i]));
                (normalize3(grad), len3(sub3(offset, closest)))
            };
            return (mul_mat_vec(rot, normal), gap);
        }
        let dist = len3(offset);
        let n = if dist > 1e-10 { scale3(offset, 1./dist) } else { [1.,0.,0.] };
        return (mul_mat_vec(rot, n), dist - cap);
    }
    if matches!(shape, 3 | 4) {
        let (normal, gap) = geometry::wedge_distance(p, h, shape as i64);
        return (normalize3(mul_mat_vec(rot, normal)), gap);
    }
    let nearest = std::array::from_fn(|k| p[k].clamp(-h[k], h[k]));
    let offset = sub3(p, nearest);
    let distance = len3(offset);
    if distance > 1e-10 {
        (mul_mat_vec(rot, scale3(offset, 1. / distance)), distance)
    } else {
        // Inside the box: leave through the closest face.
        let gap = |k: usize| h[k] - p[k].abs();
        let mut axis = 0;
        for k in 1..3 {
            if gap(k) < gap(axis) {
                axis = k;
            }
        }
        let mut n = [0.; 3];
        n[axis] = p[axis].signum();
        (mul_mat_vec(rot, n), -gap(axis))
    }
}

pub(super) fn cast_simple(
    body: &SimulatedAssembly,
    other: &geometry::PosedPrimitive,
    dir: [f64; 3],
    limit: f64,
) -> Option<(f64, [f64; 3], f64)> {
    cast_sphere(body.pos, radius(body), other, dir, limit)
}

#[test]
fn stretched_capsule_contacts_use_the_nearest_exit_even_on_the_axis() {
    let half = [3., 5., 1.];
    let (normal, gap) = surface_distance([0.; 3], &IDENTITY_ROT, half, 5);
    assert_eq!(gap, -1.);
    assert_eq!(normal, [0., 0., 1.]);
    // At x=1 on the major axis, the nearest point is on the side,
    // not the tip at x=3. Either sign of z is an equally short exit.
    let p = [1., 2., 0.];
    let (normal, gap) = surface_distance(p, &IDENTITY_ROT, half, 5);
    let q = sub3(p, scale3(normal, gap));
    assert!((q[0]-1.125).abs()<1e-10 && q[1]==2. && (q[2].abs()-0.859375_f64.sqrt()).abs()<1e-10,
        "{q:?} {normal:?} {gap}");
    for (q, gradient) in [
        ([1.8, 1., 0.8], [0.2, 0., 0.8]),
        ([1.8, -4.48, 0.64], [0.2, -0.48, 0.64]),
        ([0., 5., 0.], [0., 1., 0.]),
    ] {
        let n = normalize3(gradient);
        for depth in [-0.15, 0., 0.15] {
            let p = sub3(q, scale3(n, depth));
            let (normal, gap) = surface_distance(p, &IDENTITY_ROT, half, 5);
            assert!(len3(sub3(normal, n)) < 1e-8 && (gap+depth).abs() < 1e-8,
                "{p:?} {normal:?} {gap}");
        }
    }
    let (n, d) = surface_distance([0.;3], &IDENTITY_ROT, [3.,1.,2.], 5);
    assert_eq!((n, d), ([0.,1.,0.], -1.));
}

#[test]
fn embedded_ball_sweeps_only_resist_inward_motion() {
    for (shape, point, outward) in [
        (2,[1.,1.,0.],[3.,4.,0.]),
        (3,[0.,0.,0.],[0.,1.,-1.]),
        (4,[0.,0.,0.],[-1.,2.,1.]),
    ] {
        let part = geometry::PosedPrimitive {
            position: [0.;3], size: [2.;3], shape, rotation: IDENTITY_ROT,
        };
        let n = normalize3(outward);
        let start = add3(point,scale3(n,0.25));
        let cast = |dir| cast_sphere(start,0.75,&part,dir,1.);
        assert!(cast(n).is_none());
        assert!(cast(normalize3(cross3(n,[0.,0.,1.]))).is_none());
        let (travel,normal,depth) = cast(scale3(n,-1.)).unwrap();
        assert_eq!(travel,0.);
        assert!((depth-0.5).abs()<1e-9 && dot3(normal,n)>0.999999);
    }
}

#[test]
fn free_ball_oblique_impacts_match_ramp_and_cylinder_surface_normals() {
    for (shape, point, outward) in [
        (2, [1.,1.,0.], [3.,4.,0.]),
        (2, [0.,1.,0.], [0.,1.,0.]),
        (2, [1.,0.,0.], [1.,0.,0.]),
        (3, [0.,0.,0.], [0.,1.,-1.]),
        (4, [0.5,0.,0.], [0.,1.,1.]),
        (4, [0.,0.,0.], [-1.,2.,1.]),
    ] {
        let part = geometry::PosedPrimitive {
            position: [0.;3], size: [2.;3], shape,
            rotation: [1.,0.,0., 0.,1.,0., 0.,0.,1.],
        };
        let n = normalize3(outward);
        let center = add3(point,scale3(n,0.75));
        for i in 0..32 {
            let (s,c) = (i as f64*0.41).sin_cos();
            let dir = normalize3(sub3([c,s,c*s],scale3(n,2.)));
            let start = sub3(center,scale3(dir,25.));
            let (t,normal,_) = cast_sphere(start,0.75,&part,dir,25.).unwrap();
            assert!((t-25.).abs()<1e-7 && dot3(normal,n)>0.999999,
                "{shape} {point:?} {i}: {t} {normal:?}");
            assert!(cast_sphere(start,0.75,&part,dir,24.999).is_none());
        }
    }
}

#[test]
fn free_ball_sweeps_distinguish_cylinder_and_ramp_grazes() {
    for shape in [2,3,4] {
        let part = geometry::PosedPrimitive {
            position: [0.;3], size: [2.;3], shape,
            rotation: [1.,0.,0., 0.,1.,0., 0.,0.,1.],
        };
        let cast = |x| cast_sphere([x,100.,0.],5.,&part,[0.,-1.,0.],200.);
        assert!(cast(6.).is_none(), "shape {shape}: {:?}",cast(6.));
        assert!(cast(6.001).is_none());
        let (t,n,_) = cast(5.999).unwrap();
        let rise = (25.-4.999_f64.powi(2)).sqrt();
        let expected = if shape == 2 { 1.+rise } else { rise*2_f64.sqrt() };
        assert!((100.-t-expected).abs()<1e-7,"shape {shape}: {t}");
        assert!(n[1]>0.);
    }
}

#[test]
fn free_ball_block_sweep_distinguishes_grazes_from_impacts() {
    let block = geometry::PosedPrimitive {
        position: [0.;3], size: [2.;3], shape: 1,
        rotation: [1.,0.,0., 0.,1.,0., 0.,0.,1.],
    };
    let down = [0.,-1.,0.];
    let cast = |x,y,limit| cast_sphere([x,y,0.],5.,&block,down,limit);
    assert!(cast(6.,1000.,2000.).is_none());
    assert!(cast(6.00001,1000.,2000.).is_none());
    for lateral in [0_f64,3.,4.99,4.99999] {
        let height = ((5.-lateral)*(5.+lateral)).sqrt();
        let expected = 999.-height;
        let (distance,n,depth) = cast(1.+lateral,1000.,expected).unwrap();
        assert!((distance-expected).abs()<1e-8,"{lateral}: {distance}");
        assert!((n[1]-height/5.).abs()<1e-8);
        assert_eq!(depth,0.);
        assert!(cast(1.+lateral,1000.,expected-1e-5).is_none());
    }
    assert_eq!(cast(0.,5.,1.),Some((0.,[0.,1.,0.],1.)));
    assert_eq!(cast(0.,0.5,1.),Some((0.,[0.,1.,0.],5.5)));
    assert!(cast(0.,-5.,1.).is_none());
}

pub(super) fn cast_sphere(
    pos: [f64; 3],
    r: f64,
    other: &geometry::PosedPrimitive,
    dir: [f64; 3],
    limit: f64,
) -> Option<(f64, [f64; 3], f64)> {
    let start = sub3(pos, other.position);
    let half = scale3(other.size, 0.5);
    if other.shape == 0 {
        let combined = r + half[0].min(half[1]).min(half[2]);
        // Tangency counts for sensors, but only closing contacts need
        // a physical response. Preserve the initial penetration depth.
        return geometry::ball_pair_hit(start, combined, dir, limit + 1e-7)
            .filter(|(_,normal,_)| dot3(dir,*normal) < -1e-8);
    }
    if matches!(other.shape, 1..=4) {
        // An iterative approach can stop just before a tangent edge,
        // while its approximate normal still has a closing component.
        // Solve for the entry into the radius-expanded solid instead.
        let (enter, _) = if other.shape == 1 {
            let inverse = transpose_mat(&other.rotation);
            geometry::sphere_box_interval(
                mul_mat_vec(&inverse, start), mul_mat_vec(&inverse, dir),
                half, r, 0., limit + 1e-7, false,
            )?
        } else {
            // Align the sweep with +Y so arbitrary travel can use the
            // same finite rim and ramp boundaries as model placement.
            let axis = if dir[0].abs() < 0.8 { [1.,0.,0.] } else { [0.,0.,1.] };
            let x = normalize3(cross3(dir,axis));
            let z = cross3(x,dir);
            let frame = [x[0],x[1],x[2],dir[0],dir[1],dir[2],z[0],z[1],z[2]];
            let p = mul_mat_vec(&frame,start);
            let rot = mul_mat(&frame,&other.rotation);
            if other.shape == 2 {
                geometry::sphere_cylinder_heights(p,r,rot,half)?
            } else {
                geometry::sphere_ramp_heights(p,r,rot,half,other.shape == 4)?
            }
        };
        if enter > limit + 1e-7 { return None; }
        let travel = enter.max(0.);
        let delta = add3(start, scale3(dir, travel));
        let (normal, distance) = surface_distance(delta, &other.rotation, half, other.shape as u8);
        if dot3(dir, normal) >= -1e-8 { return None; }
        let depth = if travel == 0. { (r - distance).max(0.) } else { 0. };
        return Some((travel, normal, depth));
    }
    let mut travel = 0.;
    // Advance to the separating plane at the closest point. One step for
    // a face, more for a rounded edge or corner; never jump past contact.
    for _ in 0..32 {
        let delta = add3(start, scale3(dir, travel));
        let (normal, distance) = surface_distance(delta, &other.rotation, half, other.shape as u8);
        let closing = -dot3(dir, normal);
        if closing <= 1e-8 {
            return None;
        }
        let gap = distance - r;
        if gap <= 1e-8 {
            return Some((travel, normal, (-gap).max(0.)));
        }
        travel += gap / closing;
        if travel > limit + 1e-7 {
            return None;
        }
    }
    None
}

#[derive(Default)]
pub(super) struct Sweep {
    spinning: Vec<usize>,
    fallback: Vec<usize>,
    rows: Vec<(usize, Aabb3)>,
    ties: Vec<(usize, usize, Option<compound::Impact>)>,
    batch: BatchScratch,
    member: Option<compound::Impact>,
}

impl Sweep {
    pub(super) fn begin(&mut self) {
        self.spinning.clear();
    }

    pub(super) fn defer_spin(&mut self, index: usize, b: &SimulatedAssembly) -> bool {
        if !b.can_collide
            || b.humanoid_id.is_some()
            || (!b.compound() && !(1..=5).contains(&b.shape))
            || dot3(b.ang_vel, b.ang_vel) <= 1e-16
        {
            return false;
        }
        self.spinning.push(index);
        true
    }

    fn rotates(&self, i: usize) -> bool {
        self.spinning.binary_search(&i).is_ok()
    }

    // A collision can start a spin after the initial sweep was prepared.
    // Keep the index sorted even when impacts arrive out of body order.
    fn after_impact(&mut self, i: usize, body: &SimulatedAssembly) {
        Self::track_spin(&mut self.spinning, i, body);
    }

    fn track_spin(spinning: &mut Vec<usize>, i: usize, body: &SimulatedAssembly) {
        if (body.compound() || (1..=5).contains(&body.shape))
            && dot3(body.ang_vel, body.ang_vel) > 1e-16
        {
            if let Err(slot) = spinning.binary_search(&i) {
                spinning.insert(slot, i);
            }
        }
    }

    pub(super) fn prepare(
        &mut self,
        bodies: &[SimulatedAssembly],
        order: &[usize],
        h: f64,
    ) -> bool {
        self.rows.clear();
        if !self.spinning.is_empty() {
            return true;
        }
        if order.len() < 2 {
            return false;
        }
        // Short travel can still produce a rebound before the endpoint.
        // The diagonal of the velocity bounds caps every relative speed
        // regardless of body order. Common motion (e.g. gravity) cancels out.
        let mut low = [f64::INFINITY; 3];
        let mut high = [f64::NEG_INFINITY; 3];
        order.iter().any(|&i| {
            let body = &bodies[i];
            if body.humanoid_id.is_some() || (body.shape > 5 && !body.compound()) {
                return false;
            }
            for k in 0..3 {
                low[k] = low[k].min(body.lin_vel[k]);
                high[k] = high[k].max(body.lin_vel[k]);
            }
            let relative = sub3(high, low);
            if dot3(relative, relative) > BOUNCE_VELOCITY_THRESHOLD.powi(2) {
                return true;
            }
            let travel2 = dot3(body.lin_vel, body.lin_vel) * h * h;
            if body.compound() {
                return body.members.iter().any(|m| {
                    m.can_collide
                        && m.half_size
                            .iter()
                            .any(|s| travel2 >= 0.25 * s.max(0.05).powi(2))
                });
            }
            body.shape <= 5 && travel2 >= 0.25 * radius(body).powi(2)
        })
    }

    pub(super) fn collect(&mut self, index: usize, body: &mut SimulatedAssembly) -> bool {
        if (body.shape > 5 && !body.compound()) || !body.can_collide || body.humanoid_id.is_some() {
            return false;
        }
        body.step_extents = if body.shape == 0 {
            [radius(body); 3]
        } else {
            world_extents(&body.rot, body.collision_half())
        };
        body.floor_index = None;
        body.other_supports = None;
        body.resting_on = None;
        body.grounded = false;
        self.rows.push((index, body.contact_bounds()));
        true
    }

    fn earliest(
        &mut self,
        ctx: &world::WorldRef,
        bodies: &[SimulatedAssembly],
        shapes: &compound::Shapes,
        ignore: &CollisionFilter,
        mut limit: f64,
    ) -> Option<(usize, usize, f64)> {
        let horizon = limit;
        // Conservative rotating casts stop within a spatial tolerance.
        // Candidate ties are rechecked at the earliest pose before solving.
        const TIE_WINDOW: f64 = 1e-8;
        self.member = None;
        self.ties.clear();
        for (i, area) in &mut self.rows {
            let b = &bodies[*i];
            *area = if self.spinning.binary_search(i).is_ok() {
                spin::bounds(b, limit)
            } else {
                shapes.bounds(*i, b).swept(scale3(b.lin_vel, limit))
            };
        }
        self.rows
            .sort_unstable_by(|(i, a), (j, b)| a.min[0].total_cmp(&b.min[0]).then(i.cmp(j)));
        let mut result = None;
        for (rank, &(i, area)) in self.rows.iter().enumerate() {
            let a = &bodies[i];
            for &(j, other) in &self.rows[rank + 1..] {
                if other.min[0] > area.max[0] {
                    break;
                }
                if !area.overlaps(&other, 0.) {
                    continue;
                }
                let b = &bodies[j];
                let cast_limit = (limit + TIE_WINDOW).min(horizon);
                let rotating = self.rotates(i) || self.rotates(j);
                let mut member = None;
                let members = a.compound()
                    || b.compound()
                    || a.local_mesh.is_some()
                    || b.local_mesh.is_some();
                let time = if members {
                    let (lo, hi) = (i.min(j), i.max(j));
                    member = shapes.impact(
                        ctx,
                        lo,
                        &bodies[lo],
                        hi,
                        &bodies[hi],
                        ignore,
                        cast_limit,
                        [self.rotates(lo), self.rotates(hi)],
                    );
                    member.as_ref().map(|hit| hit.time)
                } else if !supported(a, b) {
                    continue;
                } else if rotating {
                    if assemblies_ignore_collision(a, b, ignore) {
                        continue;
                    }
                    spin::pair(a, b, cast_limit, self.rotates(i), self.rotates(j))
                } else if a.shape != 0 || b.shape != 0 {
                    if poly::pair(a, b) {
                        poly::impact(a, b, cast_limit)
                    } else if drum::parallel(a, b) {
                        drum::impact(a, b, cast_limit)
                    } else if a.shape == 1 && b.shape == 1 {
                        box_contact::impact(a, b, cast_limit)
                    } else if a.shape != 0 && b.shape != 0 {
                        drum::mixed_impact(a, b, cast_limit)
                    } else {
                        let (ball, cube) = if a.shape == 0 { (a, b) } else { (b, a) };
                        let v = sub3(ball.lin_vel, cube.lin_vel);
                        let speed = len3(v);
                        if speed < 1e-9 {
                            continue;
                        }
                        cast_simple(
                            ball,
                            &precise::piece(cube, 0),
                            scale3(v, 1. / speed),
                            speed * cast_limit,
                        )
                        // A spinning box may already be separating at the
                        // contact despite its center still approaching.
                        .filter(|&(d, n, _)| {
                            if d > 1e-9 {
                                return true;
                            }
                            let arm = sub3(sub3(ball.pos, scale3(n, radius(ball))), cube.center());
                            dot3(sub3(v, cross3(cube.ang_vel, arm)), n) < -1e-8
                        })
                        .map(|(d, _, _)| d / speed)
                    }
                } else {
                    let delta = sub3(a.pos, b.pos);
                    let v = sub3(a.lin_vel, b.lin_vel);
                    let closing = -dot3(delta, v);
                    if closing <= 1e-9 {
                        continue;
                    }
                    let reach = radius(a) + radius(b);
                    let gap = dot3(delta, delta) - reach * reach;
                    let disc = closing * closing - dot3(v, v) * gap;
                    if disc <= 0. {
                        continue;
                    }
                    // Smaller root of |delta + v*t|² = reach², rationalized
                    // to avoid losing precision for balls already near contact.
                    Some(gap.max(0.) / (closing + disc.sqrt()))
                };
                // Interval casts can reject a negative entry time when a
                // pair starts overlapped. Only count a closing contact:
                // separating pairs must not stall the flight at t=0.
                let time = time.or_else(|| {
                    if rotating || members || !a.contact_bounds().overlaps(&b.contact_bounds(), 0.)
                    {
                        return None;
                    }
                    let v = sub3(a.lin_vel, b.lin_vel);
                    if dot3(v, v) < 1e-16 {
                        return None;
                    }
                    let (face, depth) = contact(a, b)?;
                    (depth > 0. && dot3(v, face.normal) < -1e-8).then_some(0.)
                });
                let Some(t) = time else { continue };
                let tied = result.filter(|_| (limit - t).abs() <= TIE_WINDOW);
                if (t > limit && tied.is_none())
                    || (member.is_none() && !rotating && assemblies_ignore_collision(a, b, ignore))
                {
                    continue;
                }
                if let Some((x, y, _)) = tied {
                    if t > limit {
                        self.ties.push((i.min(j), i.max(j), member));
                        continue;
                    }
                    self.ties.push((x, y, self.member.take()));
                } else {
                    self.ties.clear();
                }
                limit = limit.min(t);
                self.member = member;
                result = Some((i.min(j), i.max(j), limit));
            }
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn advance(
        &mut self,
        ctx: &world::WorldRef,
        bodies: &mut [SimulatedAssembly],
        colliders: Colliders<'_>,
        surfaces: &[SurfaceProps],
        ignore: &CollisionFilter,
        mut remaining: f64,
        contacts: &mut BTreeSet<(String, String)>,
        mut summaries: Option<&mut summaries::Frame>,
        nearby: &mut physics_walk::Nearby,
        shapes: &mut compound::Shapes,
        trace: bool,
    ) {
        if self.rows.is_empty() {
            return;
        }
        // Keep the endpoint solver as the final pass for stacks and persistent overlap.
        let stall_budget = if self.rows.len() > 1 || !self.spinning.is_empty() {
            (self.rows.len() * 2).clamp(8, 64)
        } else {
            0
        };
        let duration = remaining;
        let step_end = summaries.as_ref().map_or(0., |frame| frame.time);
        // Repeated contacts at one instant must not stall all flights.
        // Distinct rebounds still need pair checks for the remaining time.
        let mut stalls = 0;
        for event in 0..=MAX_FLIGHT_EVENTS {
            let search = event < MAX_FLIGHT_EVENTS && stalls < stall_budget;
            let pair = if search && self.rows.len() > 1 {
                self.earliest(ctx, bodies, shapes, ignore, remaining)
            } else {
                None
            };
            let mut dt = pair.map_or(remaining, |(_, _, t)| t);
            // A rebound can create an impact that was absent from the
            // initial straight paths. Stop all flights at that boundary.
            let mut redirected = false;
            let mut wall = None;
            self.fallback.clear();
            if search && !colliders.is_empty() {
                for &(i, _) in &self.rows {
                    let body = &bodies[i];
                    if self.rotates(i) {
                        match spin::wall(ctx, body, colliders, ignore, dt) {
                            Ok(Some(hit)) => {
                                dt = hit.time;
                                wall = Some((i, hit));
                                redirected = true;
                                continue;
                            }
                            Ok(None) => continue,
                            Err(()) => self.fallback.push(i),
                        }
                    }
                    let speed = len3(body.lin_vel);
                    if speed * dt < 1e-9 {
                        continue;
                    }
                    let dir = scale3(body.lin_vel, 1. / speed);
                    if !swept_fixed(body, remaining, colliders, surfaces, shapes.bounds(i, body)) {
                        continue;
                    }
                    for (member, _, part, area) in solids(body) {
                        let bounds = area.swept(scale3(body.lin_vel, dt));
                        for (_, col) in colliders.nearby(bounds) {
                            if !eligible(body, col, bounds, ignore.get(member)) {
                                continue;
                            }
                            if let Some((d, _, _)) = precise::fixed_cast(
                                ctx,
                                colliders.scene,
                                body,
                                member,
                                &part,
                                col,
                                dir,
                                speed * dt,
                            ) {
                                // Let the fixed solver handle zero-time contacts
                                // without stalling all the other flights.
                                let t = (d / speed).max(1e-9);
                                if t < dt {
                                    dt = t;
                                    wall = None;
                                    redirected = true;
                                }
                            }
                        }
                    }
                }
            }
            stalls = if dt <= 1e-9 { stalls + 1 } else { 0 };
            if let Some(frame) = summaries.as_deref_mut() {
                frame.time = step_end - (remaining - dt).max(0.);
            }
            if dt > 0. {
                for &(i, _) in &self.rows {
                    let body = &mut bodies[i];
                    let rotating = self.rotates(i);
                    if rotating {
                        let fixed_axis = !search || self.fallback.contains(&i);
                        if trace || body.walk_target {
                            spin::record(body, duration - remaining, dt, fixed_axis);
                        }
                        let speed = len3(body.ang_vel);
                        if speed > 1e-8 {
                            // An unresolved sweep falls back to a translation
                            // cast using the endpoint of its fixed-axis arc.
                            if fixed_axis {
                                integrate_fixed_axis(body, dt, speed);
                            } else {
                                integrate_rotation(body, dt);
                            }
                            body.step_extents = world_extents(&body.rot, body.collision_half());
                            if body.compound() {
                                shapes.refresh(i, body);
                            }
                        }
                    }
                    if colliders.is_empty() || (search && rotating && !self.fallback.contains(&i)) {
                        if body.free_ball() {
                            if body.walk_target {
                                spin::record(body, duration - remaining, dt, true);
                            }
                            integrate_rotation(body, dt);
                        }
                        body.pos = add3(body.pos, scale3(body.lin_vel, dt));
                    } else if !swept_fixed(body, remaining, colliders, surfaces, shapes.bounds(i, body)) {
                        integrate_assembly(
                            ctx,
                            nearby,
                            body,
                            i,
                            shapes,
                            summaries.as_deref_mut(),
                            colliders,
                            surfaces,
                            ignore,
                            dt,
                            contacts,
                            (trace || body.walk_target).then_some((duration - remaining + dt, duration)),
                        );
                    } else {
                        advance(
                            ctx,
                            body,
                            colliders,
                            surfaces,
                            ignore,
                            dt,
                            contacts,
                            summaries.as_deref_mut(),
                            (trace || body.walk_target).then_some((duration - remaining + dt, duration)),
                        );
                    }
                    if !rotating && dt < remaining {
                        Self::track_spin(&mut self.spinning, i, body);
                    }
                }
                remaining = (remaining - dt).max(0.);
            }
            if let Some((index, hit)) = wall {
                hit.apply(
                    ctx,
                    &mut bodies[index],
                    colliders,
                    surfaces,
                    contacts,
                    summaries.as_deref_mut(),
                );
            }
            if redirected {
                continue;
            }
            let Some((i, j, _)) = pair else {
                break;
            };
            if !self.ties.is_empty() {
                self.ties.push((i, j, self.member.take()));
                if resolve_batch(
                    &mut self.batch,
                    ctx,
                    bodies,
                    &self.ties,
                    contacts,
                    summaries.as_deref_mut(),
                    dt,
                    (remaining > 1e-12).then_some((duration - remaining, trace)),
                ) {
                    for &(x, y, _) in &self.ties {
                        Self::track_spin(&mut self.spinning, x, &bodies[x]);
                        Self::track_spin(&mut self.spinning, y, &bodies[y]);
                    }
                    if remaining <= 1e-10 {
                        break;
                    }
                    continue;
                }
                self.member = self.ties.pop().unwrap().2;
            }
            let (left, right) = bodies.split_at_mut(j);
            let (a, b) = (&mut left[i], &mut right[0]);
            if remaining > 1e-12 {
                if trace || a.walk_target { spin::waypoint(a, duration - remaining); }
                if trace || b.walk_target { spin::waypoint(b, duration - remaining); }
            }
            // A fixed obstacle can interrupt either flight before the
            // predicted time. Never transfer an impulse across a gap.
            if let Some(hit) = self.member.take() {
                hit.apply(ctx, a, b, i, j, contacts, summaries.as_deref_mut(), dt, Some((colliders, ignore)));
                self.after_impact(i, a);
                self.after_impact(j, b);
                continue;
            }
            let hit = contact(a, b);
            let Some((face, depth)) = hit else {
                continue;
            };
            if a.can_touch && b.can_touch {
                insert_ordered_pair(contacts, &a.root_id, &b.root_id);
            }
            if let Some(frame) = summaries.as_deref_mut() {
                frame.moving_sweep(
                    &a.root_id,
                    &b.root_id,
                    summaries::Motion::of(a),
                    summaries::Motion::of(b),
                    face,
                    dt,
                );
            }
            resolve(ctx, a, b, i, j, face, depth.max(0.), Some((colliders, ignore)));
            self.after_impact(i, a);
            self.after_impact(j, b);
            if remaining <= 1e-10 {
                break;
            }
        }
        if let Some(frame) = summaries {
            frame.time = step_end;
        }
    }
}

struct Hit {
    i: usize,
    j: usize,
    face: summaries::Face,
    left: ContactArm,
    right: ContactArm,
    normal_response: f64,
    separation: f64,
    correction: f64,
    target: f64,
    friction: f64,
    impulse: f64,
    drag: [f64; 3],
    twist: f64,
    distributed: bool,
}
#[derive(Default)]
struct BatchScratch {
    hits: Vec<Hit>,
    edges: Vec<(usize, usize)>,
    visited: Vec<ContactState>,
    path: Vec<(usize, usize)>,
    factors: Vec<[[f64; 3]; 2]>,
    search: Vec<SearchRow>,
}

#[derive(Default, Clone, Copy)]
struct SearchRow {
    x: f64,
    residual: f64,
    direction: f64,
    product: f64,
    inverse: f64,
}

// Apply J M^-1 J^T without building a dense contact matrix. Each body
// accumulates the trial impulses of its incident contacts just once.
fn multiply_contacts(
    edges: &[(usize, usize)],
    hits: &[Hit],
    bodies: &[SimulatedAssembly],
    rows: &mut [SearchRow],
    angular: bool,
) {
    for row in rows.iter_mut() {
        row.product = 0.;
    }
    for group in edges.chunk_by(|a, b| a.0 == b.0) {
        let index = group[0].0;
        let body = &bodies[index];
        let mut force = [0.; 3];
        let mut torque = [0.; 3];
        let axis = |h: &Hit| {
            if h.i == index {
                (h.face.normal, h.left.arm)
            } else {
                (scale3(h.face.normal, -1.), h.right.arm)
            }
        };
        for &(_, k) in group {
            let (normal, arm) = axis(&hits[k]);
            let impulse = scale3(normal, rows[k].direction);
            force = add3(force, impulse);
            if angular {
                torque = add3(torque, cross3(arm, impulse));
            }
        }
        let linear = scale3(force, 1. / body.mass);
        let spin = if angular { body.spin(torque) } else { [0.; 3] };
        for &(_, k) in group {
            let (normal, arm) = axis(&hits[k]);
            let velocity = if angular {
                add3(linear, cross3(spin, arm))
            } else {
                linear
            };
            rows[k].product += dot3(normal, velocity);
        }
    }
}

// Diagonally preconditioned conjugate gradients. Only commit a converged,
// compressive solution; otherwise the unilateral contact pass takes over.
fn seed_sparse(
    edges: &[(usize, usize)],
    hits: &mut [Hit],
    bodies: &mut [SimulatedAssembly],
    rows: &mut Vec<SearchRow>,
) -> bool {
    rows.resize(hits.len(), SearchRow::default());
    for lane in 0..2 {
        let angular = lane == 0;
        let mut norm = 0.;
        for (row, h) in rows.iter_mut().zip(hits.iter()) {
            let (a, b) = (&bodies[h.i], &bodies[h.j]);
            let (residual, diag) = if angular {
                (
                    h.target - dot3(sub3(h.left.velocity(a), h.right.velocity(b)), h.face.normal),
                    h.normal_response,
                )
            } else {
                (
                    h.separation - dot3(sub3(a.pos, b.pos), h.face.normal),
                    h.left.inverse + h.right.inverse,
                )
            };
            let direction = residual / diag;
            *row = SearchRow {
                x: 0.,
                residual,
                direction,
                product: 0.,
                inverse: 1. / diag,
            };
            norm += residual * direction;
        }
        if norm == 0. {
            continue;
        }
        let mut converged = false;
        for _ in 0..(hits.len() * 2).min(64) {
            multiply_contacts(edges, hits, bodies, rows, angular);
            let denom: f64 = rows.iter().map(|r| r.direction * r.product).sum();
            if denom <= 0. || !denom.is_finite() {
                break;
            }
            let alpha = norm / denom;
            let mut next = 0.;
            let mut largest = 0_f64;
            for r in rows.iter_mut() {
                r.x += alpha * r.direction;
                r.residual -= alpha * r.product;
                largest = largest.max(r.residual.abs());
                next += r.residual * r.residual * r.inverse;
            }
            if largest < 1e-9 {
                converged = true;
                break;
            }
            let beta = next / norm;
            for r in rows.iter_mut() {
                r.direction = r.residual * r.inverse + beta * r.direction;
            }
            norm = next;
        }
        if !converged || rows.iter().any(|r| !r.x.is_finite() || r.x < -1e-10) {
            if angular {
                return false;
            }
            continue;
        }
        for (h, r) in hits.iter_mut().zip(rows.iter()) {
            h.apply_seed(bodies, lane, r.x.max(0.));
        }
    }
    true
}

#[derive(Clone, Copy, PartialEq)]
enum ContactState {
    New,
    Queued,
    Local,
    Solved,
}

// Solve a connected contact island, including loops and multiple branches.
// Bound cubic work and stack storage; larger islands use local solves.
const MAX_ISLAND: usize = 16;
fn seed_island(edges: &[(usize, usize)], hits: &mut [Hit], bodies: &mut [SimulatedAssembly]) {
    const MAX: usize = MAX_ISLAND;
    if !(3..=MAX).contains(&edges.len()) {
        return;
    }
    let mut rhs = [[0.; MAX]; 2];
    for (i, &(_, k)) in edges.iter().enumerate() {
        let h = &hits[k];
        let (a, b) = (&bodies[h.i], &bodies[h.j]);
        let n = h.face.normal;
        rhs[0][i] = h.target - dot3(sub3(h.left.velocity(a), h.right.velocity(b)), n);
        rhs[1][i] = h.separation - dot3(sub3(a.pos, b.pos), n);
    }

    'lane: for (lane, solution) in rhs.iter_mut().enumerate() {
        if solution[..edges.len()].iter().all(|&x| x <= 0.) {
            continue;
        }

        let mut lower = [[0.; MAX]; MAX];
        for (i, &(_, k)) in edges.iter().enumerate() {
            let h = &hits[k];
            let diagonal = if lane == 0 {
                h.normal_response
            } else {
                h.left.inverse + h.right.inverse
            };
            // Cholesky factorization and forward substitution.
            for j in 0..=i {
                let mut x = if i == j {
                    diagonal
                } else {
                    h.coupling(&hits[edges[j].1], bodies, lane == 0)
                };
                for p in 0..j {
                    x -= lower[i][p] * lower[j][p];
                }
                if i == j {
                    if x <= diagonal * 1e-12 {
                        continue 'lane;
                    }
                    lower[i][i] = x.sqrt();
                    solution[i] /= lower[i][i];
                } else {
                    lower[i][j] = x / lower[j][j];
                    solution[i] -= lower[i][j] * solution[j];
                }
            }
        }
        for i in (0..edges.len()).rev() {
            for j in i + 1..edges.len() {
                solution[i] -= lower[j][i] * solution[j];
            }
            solution[i] /= lower[i][i];
            if !solution[i].is_finite() || solution[i] < 0. {
                continue 'lane;
            }
        }
        for (i, &(_, k)) in edges.iter().enumerate() {
            hits[k].apply_seed(bodies, lane, solution[i]);
        }
    }
}

impl Hit {
    // Distinct contact rows couple only through their common body.
    fn coupling(&self, other: &Self, bodies: &[SimulatedAssembly], angular: bool) -> f64 {
        // Two samples on one footprint share both bodies, not just one.
        if self.i == other.i && self.j == other.j {
            let n = self.face.normal;
            let m = other.face.normal;
            let mut result = dot3(n, m) * (self.left.inverse + self.right.inverse);
            if angular {
                for (index, a, b) in [(self.i, &self.left, &other.left), (self.j, &self.right, &other.right)] {
                    result += dot3(cross3(a.arm, n), bodies[index].spin(cross3(b.arm, m)));
                }
            }
            return result;
        }
        let shared = if self.i == other.i || self.i == other.j {
            self.i
        } else if self.j == other.i || self.j == other.j {
            self.j
        } else {
            return 0.;
        };
        let axis = |hit: &Self| {
            if hit.i == shared {
                (hit.face.normal, hit.left.arm)
            } else {
                (scale3(hit.face.normal, -1.), hit.right.arm)
            }
        };
        let (n1, r1) = axis(self);
        let (n2, r2) = axis(other);
        let body = &bodies[shared];
        let linear = dot3(n1, n2) / body.mass;
        if angular {
            linear + dot3(cross3(r1, n1), body.spin(cross3(r2, n2)))
        } else {
            linear
        }
    }

    fn apply_seed(&mut self, bodies: &mut [SimulatedAssembly], lane: usize, value: f64) {
        let (l, r) = bodies.split_at_mut(self.j);
        let (a, b) = (&mut l[self.i], &mut r[0]);
        let n = self.face.normal;
        if lane == 0 {
            self.impulse += value;
            self.left.push(a, scale3(n, value));
            self.right.push(b, scale3(n, -value));
        } else {
            self.correction += value;
            a.pos = add3(a.pos, scale3(n, value * self.left.inverse));
            b.pos = sub3(b.pos, scale3(n, value * self.right.inverse));
        }
    }
}

fn seed_local(
    edges: &[(usize, usize)],
    hits: &mut [Hit],
    bodies: &mut [SimulatedAssembly],
    visited: &mut Vec<ContactState>,
    path: &mut Vec<(usize, usize)>,
    factors: &mut Vec<[[f64; 3]; 2]>,
) {
    visited.clear();
    visited.resize(hits.len(), ContactState::New);
    // Stop expanding at the size limit so a large contact pile cannot
    // force quadratic graph traversal. Visit junctions before simple paths.
    let seed_connected = |root: (usize, usize),
                          path: &mut Vec<(usize, usize)>,
                          visited: &mut [ContactState],
                          hits: &mut [Hit],
                          bodies: &mut [SimulatedAssembly]| {
        path.clear();
        path.push(root);
        visited[root.1] = ContactState::Queued;
        let mut complete = true;
        let mut cursor = 0;
        'walk: while cursor < path.len() {
            let h = &hits[path[cursor].1];
            cursor += 1;
            for node in [h.i, h.j] {
                let start = edges.partition_point(|e| e.0 < node);
                for &(id, k) in &edges[start..] {
                    if id != node {
                        break;
                    }
                    if visited[k] == ContactState::New {
                        visited[k] = ContactState::Queued;
                        path.push((id, k));
                        if path.len() > MAX_ISLAND {
                            complete = false;
                            break 'walk;
                        }
                    } else if visited[k] == ContactState::Local {
                        complete = false;
                        break 'walk;
                    }
                }
            }
        }
        if complete {
            seed_island(path, hits, bodies);
        }
        for &(_, k) in path.iter() {
            visited[k] = if complete {
                ContactState::Solved
            } else {
                ContactState::Local
            };
        }
    };
    for group in edges.chunk_by(|a, b| a.0 == b.0) {
        if group.len() < 3 {
            continue;
        }
        let root = group[0];
        if visited[root.1] == ContactState::New {
            seed_connected(root, path, visited, hits, bodies);
        }
        if visited[root.1] != ContactState::Solved {
            seed_island(group, hits, bodies);
        }
    }
    // Each lane stores the reduced diagonal, RHS and upper coefficient.

    for (rank, &(start, first)) in edges.iter().enumerate() {
        if visited[first] == ContactState::Solved
            || (rank > 0 && edges[rank - 1].0 == start)
            || edges.get(rank + 1).is_some_and(|e| e.0 == start)
        {
            continue;
        }
        path.clear();
        let (mut node, mut current) = (start, first);
        loop {
            visited[current] = ContactState::Solved;
            path.push((node, current));
            let h = &hits[current];
            node = if h.i == node { h.j } else { h.i };
            let pos = edges.partition_point(|e| e.0 < node);
            if !edges.get(pos + 1).is_some_and(|e| e.0 == node)
                || edges.get(pos + 2).is_some_and(|e| e.0 == node)
            {
                break;
            }
            current = if edges[pos].1 == current {
                edges[pos + 1].1
            } else {
                edges[pos].1
            };
            if visited[current] == ContactState::Solved {
                break;
            }
        }
        if path.len() < 2 {
            continue;
        }
        factors.clear();
        let mut usable = [true; 2];
        for &(_, k) in path.iter() {
            let h = &hits[k];
            let (a, b) = (&bodies[h.i], &bodies[h.j]);
            let normal = h.face.normal;
            let mut row = [
                [
                    h.normal_response,
                    h.target - dot3(sub3(h.left.velocity(a), h.right.velocity(b)), normal),
                    0.,
                ],
                [
                    h.left.inverse + h.right.inverse,
                    h.separation - dot3(sub3(a.pos, b.pos), normal),
                    0.,
                ],
            ];
            let index = factors.len();
            if let Some(prev) = factors.last_mut() {
                let previous = &hits[path[index - 1].1];
                for lane in 0..2 {
                    let c = h.coupling(previous, bodies, lane == 0);
                    prev[lane][2] = c;
                    let ratio = c / prev[lane][0];
                    let diag = row[lane][0];
                    row[lane][0] -= ratio * c;
                    row[lane][1] -= ratio * prev[lane][1];
                    if row[lane][0] <= diag * 1e-12 {
                        usable[lane] = false;
                        row[lane] = [1., 0., 0.];
                    }
                }
            }
            factors.push(row);
        }
        // A negative solution would pull bodies together. Leave that lane
        // unseeded so the unilateral solver below selects active contacts.
        for (lane, ok) in usable.into_iter().enumerate() {
            if !ok {
                continue;
            }
            let mut next = 0.;
            let mut valid = true;
            for f in factors.iter_mut().rev() {
                let [diag, rhs, upper] = f[lane];
                next = (rhs - upper * next) / diag;
                valid &= next.is_finite() && next >= 0.;
                f[lane][1] = next;
            }
            if !valid {
                continue;
            }
            for (&(_, k), f) in path.iter().zip(factors.iter()) {
                hits[k].apply_seed(bodies, lane, f[lane][1]);
            }
        }
    }
    // A closed loop has no endpoint from which to trace a chain.
    for k in 0..hits.len() {
        if visited[k] == ContactState::New {
            seed_connected((hits[k].i, k), path, visited, hits, bodies);
        }
    }
}

// Freeze restitution targets before applying any impulses. Recomputing them
// after each pair makes the bounce depend on broad-phase traversal order.
fn resolve_batch(
    scratch: &mut BatchScratch,
    ctx: &world::WorldRef,
    bodies: &mut [SimulatedAssembly],
    pairs: &[(usize, usize, Option<compound::Impact>)],
    contacts: &mut BTreeSet<(String, String)>,
    mut summaries: Option<&mut summaries::Frame>,
    flight: f64,
    waypoint: Option<(f64, bool)>,
) -> bool {
    let BatchScratch {
        hits,
        edges,
        visited,
        path,
        factors,
        search,
    } = scratch;
    hits.clear();
    hits.reserve(pairs.len());
    let mut mixed_targets = false;
    for (pair_index, &(i, j, ref member)) in pairs.iter().enumerate() {
        let (l, r) = bodies.split_at_mut(j);
        let (a, b) = (&mut l[i], &mut r[0]);
        let (face, depth, material) = if let Some(member) = member {
            let Some(contact) = member.prepare(ctx, a, b) else {
                return false;
            };
            contact
        } else {
            let Some((face, depth)) = contact(a, b) else {
                return false;
            };
            (
                face,
                depth,
                Material::new(combine_surface_props(a.surface, b.surface)),
            )
        };
        // Grounded contacts still require support propagation.
        if a.grounded || b.grounded {
            return false;
        }
        let n = face.normal;
        a.ensure_inertia(ctx);
        b.ensure_inertia(ctx);
        let half = scale3(n, 0.5 * depth);
        let left = ContactArm {
            arm: sub3(sub3(face.point, half), a.center()),
            inverse: 1. / a.mass,
        };
        let right = ContactArm {
            arm: sub3(add3(face.point, half), b.center()),
            inverse: 1. / b.mass,
        };
        let start = hits.len();
        let row = |left: ContactArm, right: ContactArm, props: &Material, distributed| {
            let speed = dot3(sub3(right.velocity(b), left.velocity(a)), n).max(0.);
            let (friction, bounce) = props.response(speed);
            Hit {
                i, j, face, distributed,
                normal_response: left.response(a, n) + right.response(b, n),
                separation: dot3(sub3(a.pos, b.pos), n) + depth.max(0.),
                correction: 0.,
                left, right,
                target: speed * bounce,
                friction,
                impulse: 0.,
                drag: [0.; 3],
                twist: 0.,
            }
        };
        let spin = sub3(a.ang_vel, b.ang_vel);
        let straight = len3(cross3(spin, n)) <= 1e-8;
        let mut expanded = false;
        if (face.area > 0. || face.length > 1e-7)
            && (!straight || material.mixed_bounce || material.mixed_friction)
        {
            let mut footprints = Vec::new();
            let mut centers = Vec::new();
            let mut sample = |x, y, patch: summaries::Face, props: &Material| {
                let p = precise::piece(a, x);
                let q = precise::piece(b, y);
                let contact = |point| {
                    let offset = sub3(point, face.point);
                    row(
                        ContactArm { arm: add3(left.arm, offset), inverse: left.inverse },
                        ContactArm { arm: add3(right.arm, offset), inverse: right.inverse },
                        props, true,
                    )
                };
                let mut points = Vec::new();
                let mut add = |point| {
                    let hit = contact(point);
                    if straight { points.push(hit.left.arm); }
                    hits.push(hit);
                };
                let valid = if let Some(valid) = mesh_pair_points(ctx, (a,x), (b,y), patch, half, &mut add) {
                    valid
                } else if let Some(ends) = barrel_ends(&p, &q, patch) {
                    for end in ends { add(end); }
                    true
                } else if p.shape == 2 || q.shape == 2 {
                    drum::boundary(&p, &q, patch, spin, add)
                } else {
                    poly::face_points(a.center(), n, &p, &q, |arm| {
                        let point = add3(a.center(), arm);
                        // Project onto the bisecting plane before applying
                        // each body's separate penetration offset.
                        add(sub3(point, scale3(n, dot3(sub3(point, face.point), n))));
                    })
                };
                if valid && straight {
                    let center = contact(patch.point);
                    if !record_footprint(&mut footprints, center.target, center.friction, points, n) {
                        return false;
                    }
                    centers.push(center);
                }
                valid
            };
            expanded = if let Some(impact) = member {
                impact.patches().all(|(x, y, patch)| {
                    let point = add3(add3(a.center(), impact.relative_point(patch)), half);
                    let props = compound::MemberContact::material(ctx, a, b, x, y);
                    sample(x, y, summaries::Face { point, ..patch }, &props)
                })
            } else {
                sample(0, 0, face, &material)
            };
            if straight && expanded {
                if centers.iter().any(|c| (c.target - centers[0].target).abs() > 1e-7) {
                    mixed_targets = true;
                } else if material.mixed_friction {
                    // Uniform pressure acts through each member's center;
                    // vertex ordering must not decide the traction split.
                    hits.truncate(start);
                    hits.extend(centers);
                } else {
                    expanded = false;
                }
            }
        }
        if !expanded || hits.len() == start {
            if dot3(sub3(right.velocity(b), left.velocity(a)), n) <= 0. { return false; }
            // A partially clipped patch may have emitted samples before
            // failing. Keep only the fallback centroid for that pair.
            hits.truncate(start);
            hits.push(row(left, right, &material, false));
        }
        // Keep the first row of every pair in report order, with extra
        // solver rows trailing the prefix consumed by zip(pairs).
        if start != pair_index { hits.swap(start, pair_index); }
    }
    for (hit, (_, _, member)) in hits.iter().zip(pairs) {
        let (l, r) = bodies.split_at_mut(hit.j);
        let (a, b) = (&mut l[hit.i], &mut r[0]);
        if let Some((t, trace)) = waypoint {
            if trace || a.walk_target { spin::waypoint(a, t); }
            if trace || b.walk_target { spin::waypoint(b, t); }
        }
        if let Some(member) = member {
            member.report(a, b, contacts, summaries.as_deref_mut(), flight);
            continue;
        }
        if a.can_touch && b.can_touch {
            insert_ordered_pair(contacts, &a.root_id, &b.root_id);
        }
        if let Some(frame) = summaries.as_deref_mut() {
            frame.moving_sweep(
                &a.root_id,
                &b.root_id,
                summaries::Motion::of(a),
                summaries::Motion::of(b),
                hit.face,
                flight,
            );
        }
    }
    // Trace paths from their ends. Contacts along a path share bodies only
    // with their immediate neighbors, giving two tridiagonal systems (normal
    // impulse and position correction). Branches get a separate local solve.
    edges.clear();
    edges.reserve(hits.len() * 2);
    for (k, h) in hits.iter().enumerate() {
        edges.push((h.i, k));
        edges.push((h.j, k));
    }
    edges.sort_unstable();
    if hits.len() <= MAX_ISLAND
        || !edges.chunk_by(|a, b| a.0 == b.0).any(|g| g.len() >= 3)
        || !seed_sparse(edges, hits, bodies, search)
    {
        seed_local(edges, hits, bodies, visited, path, factors);
    }
    // Project accumulated impulses, so a later constraint can undo excess
    // normal force or reduce the friction budget of an earlier one.
    let iterations = if mixed_targets { 192 } else if hits.len() > pairs.len() { 96 } else { 48 };
    for _ in 0..iterations {
        let mut change = 0_f64;
        for hit in hits.iter_mut() {
            let (l, r) = bodies.split_at_mut(hit.j);
            let (a, b) = (&mut l[hit.i], &mut r[0]);
            let n = hit.face.normal;
            // Project onto the initial separating planes independently of
            // velocity. A neighboring correction can close an earlier gap
            // or open it too far, so allow accumulated correction to shrink.
            let mass_inv = hit.left.inverse + hit.right.inverse;
            let gap = dot3(sub3(a.pos, b.pos), n) - hit.separation;
            let correction = (hit.correction - gap / mass_inv).max(0.);
            let shift = correction - hit.correction;
            if shift != 0. {
                a.pos = add3(a.pos, scale3(n, shift * hit.left.inverse));
                b.pos = sub3(b.pos, scale3(n, shift * hit.right.inverse));
                hit.correction = correction;
                change = change.max(shift.abs() * mass_inv);
            }
            let inv = hit.normal_response;
            let vn = dot3(sub3(hit.left.velocity(a), hit.right.velocity(b)), n);
            let next = (hit.impulse + (hit.target - vn) / inv).max(0.);
            let delta = next - hit.impulse;
            hit.impulse = next;
            // Off-center normal impulses also change the tangential velocity.
            hit.left.push(a, scale3(n, delta));
            hit.right.push(b, scale3(n, -delta));
            change = change.max(delta.abs() * inv);
            if hit.friction > 0. {
                let rel = sub3(hit.left.velocity(a), hit.right.velocity(b));
                let tangent = sub3(rel, scale3(n, dot3(rel, n)));
                let mut drag = hit.drag;
                let speed = len3(tangent);
                if speed > 1e-10 {
                    let dir = scale3(tangent, 1. / speed);
                    let response = hit.left.response(a, dir) + hit.right.response(b, dir);
                    drag = sub3(drag, scale3(tangent, 1. / response));
                }
                let cap = hit.friction * next;
                let magnitude = len3(drag);
                if magnitude > cap {
                    drag = scale3(drag, cap / magnitude);
                }
                let diff = sub3(drag, hit.drag);
                change = change.max(len3(diff) * inv);
                hit.left.push(a, diff);
                hit.right.push(b, scale3(diff, -1.));
                hit.drag = drag;
                if !hit.distributed && !point_contact(hit.face) {
                    let (twist, residual) = transfer_twist(
                        a, b, hit.face, cap, magnitude, hit.twist, false, false,
                    );
                    hit.twist = twist;
                    change = change.max(residual);
                }
            }
        }
        if change < 1e-10 {
            break;
        }
    }
    true
}

struct ContactArm {
    arm: [f64; 3],
    inverse: f64,
}

impl ContactArm {
    fn velocity(&self, body: &SimulatedAssembly) -> [f64; 3] {
        add3(body.lin_vel, cross3(body.ang_vel, self.arm))
    }
    fn response(&self, body: &SimulatedAssembly, axis: [f64; 3]) -> f64 {
        if self.inverse == 0. {
            return 0.;
        }
        let moment = cross3(self.arm, axis);
        self.inverse + dot3(moment, body.spin(moment))
    }
    fn push(&self, body: &mut SimulatedAssembly, impulse: [f64; 3]) {
        if self.inverse == 0. {
            return;
        }
        body.lin_vel = add3(body.lin_vel, scale3(impulse, self.inverse));
        body.ang_vel = add3(body.ang_vel, body.spin(cross3(self.arm, impulse)));
    }
}

pub(super) fn eligible(
    body: &SimulatedAssembly,
    col: &StaticCollider,
    bounds: Aabb3,
    excluded: Option<Excluded<'_>>,
) -> bool {
    col.can_collide
        && bounds.overlaps(&col.bounds, 1e-6)
        && (body.character_id.is_none() || body.character_id != col.character_ancestor)
        && !excluded.is_some_and(|ids| ids.contains(col.id.as_ref()))
}

// The axis solver already clips slow travel and maintains sleeping supports.
// Switch to timed impacts when a member can cross its thickness in one step.
fn swept_members(body: &SimulatedAssembly, h: f64) -> bool {
    let travel2 = dot3(body.lin_vel, body.lin_vel) * h * h;
    body.members.iter().any(|m| {
        m.can_collide
            && m.half_size
                .iter()
                .any(|s| travel2 >= 4. * s.max(0.05).powi(2))
    })
}

pub(super) fn solids(
    body: &SimulatedAssembly,
) -> impl Iterator<Item = (&str, bool, geometry::PosedPrimitive, Aabb3)> {
    let loose = body.members.is_empty().then(|| {
        (
            body.root_id.as_ref(),
            body.can_touch,
            precise::piece(body, 0),
            body.contact_bounds(),
        )
    });
    loose.into_iter().chain(
        body.members
            .iter()
            .enumerate()
            .filter(|(_, m)| m.can_collide)
            .map(move |(index, m)| {
                let part = precise::piece(body, index);
                let half = scale3(part.size, 0.5);
                let ext = if part.shape == 0 {
                    [half[0].min(half[1]).min(half[2]); 3]
                } else {
                    world_extents(&part.rotation, half)
                };
                (
                    m.id.as_ref(),
                    m.can_touch,
                    part,
                    Aabb3::from_center_extents(part.position, ext),
                )
            }),
    )
}

pub(super) fn swept_fixed(
    body: &SimulatedAssembly,
    h: f64,
    colliders: Colliders<'_>,
    surfaces: &[SurfaceProps],
    bounds: Aabb3,
) -> bool {
    let timed = body.local_mesh.is_some()
        || if body.compound() {
            swept_members(body, h)
                || body.members.iter().any(|m| {
                    m.can_collide
                        && (m.shape != 1
                            || precise::oriented(m.shape, &mul_mat(&body.rot, &m.rel_rot)) != 1)
                })
        } else {
            matches!(body.shape, 0 | 2..=5) || swept_box(body, h)
        };
    if timed {
        return true;
    }
    // Even an axis-aligned box needs the actual obstacle normal to slide
    // on ramps. A compound's bounds include followers far from its root.
    let travel = scale3(body.lin_vel, h);
    let path = bounds.swept(travel);
    // A diagonal approach to a wall must advance both horizontal axes
    // to the first hit before computing the next contact. Sequential axis
    // clipping would report a later X hit before an earlier Z hit. Keep
    // existing face contacts on the resting-contact friction path.
    let diagonal = travel[0].abs() > 1e-9 && travel[2].abs() > 1e-9;
    let stationary = dot3(body.lin_vel, body.lin_vel) < 1e-18;
    // An elastic edge hit can start a rotating flight midway through
    // the step. Independent axis sweeps cannot follow that arc.
    let falling = body.lin_vel[1] < -BOUNCE_VELOCITY_THRESHOLD
        && (body.compound() || body.shape == 1);
    colliders.nearby(path).any(|(_, col)| {
        col.can_collide
            && ((falling && bounds.min[1] >= col.bounds.max[1] - 1e-7
                && path.min[1] <= col.bounds.max[1] + 1e-7
                && path.overlaps(&col.bounds, 1e-6)
                && (body.compound() || ([0, 2].into_iter().any(|k|
                    path.min[k] < col.bounds.min[k] || path.max[k] > col.bounds.max[k])
                    && contact_restitution(-body.lin_vel[1],
                        combine_surface_props(body.surface, col.surface(surfaces)).1) > 0.)))
                || (bounds.overlaps(&col.bounds, -1e-7)
                && (!body.compound()
                    || solids(body).any(|(_, _, _, area)| area.overlaps(&col.bounds, -1e-7))))
                || (!stationary && col.shape != 1 && path.overlaps(&col.bounds, 1e-6))
                || (diagonal && path.overlaps(&col.bounds, 1e-6)
                    && [0, 2].into_iter().any(|k| {
                        if travel[k] > 0. {
                            bounds.max[k] < col.bounds.min[k] - 1e-7
                        } else {
                            bounds.min[k] > col.bounds.max[k] + 1e-7
                        }
                    })))
    })
}

pub(super) fn swept_box(body: &SimulatedAssembly, h: f64) -> bool {
    body.shape == 1
        && (body.rot != IDENTITY_ROT
            || dot3(body.lin_vel, body.lin_vel) * h * h >= 0.25 * radius(body).powi(2))
}

const MAX_FLIGHT_EVENTS: usize = 64;

#[allow(clippy::too_many_arguments)]
pub(super) fn advance(
    ctx: &world::WorldRef,
    body: &mut SimulatedAssembly,
    colliders: Colliders<'_>,
    surfaces: &[SurfaceProps],
    ignore: &CollisionFilter,
    mut remaining: f64,
    contacts: &mut BTreeSet<(String, String)>,
    mut summaries: Option<&mut summaries::Frame>,
    trace_end: Option<(f64, f64)>,
) {
    let ball = body.free_ball();
    let flight_end = summaries.as_ref().map_or(0., |frame| frame.time);
    if ball {
        body.step_extents = [radius(body); 3];
    }
    // Bound the work for a ball trapped between simultaneous contacts.
    let initially_straight = dot3(body.ang_vel, body.ang_vel) <= 1e-16;
    let mut pivot_motion = None;
    let mut last_remaining = remaining;
    let mut stalls = 0;
    // Opposite supports at the same position leave no room for a
    // rebound. Keep tangential velocity instead of ping-ponging at t=0.
    let mut supports = [[0.; 3]; 6];
    let mut support_count = 0;
    for event in 0..MAX_FLIGHT_EVENTS {
        if event > 0 {
            stalls = if last_remaining - remaining <= 1e-9 {
                stalls + 1
            } else {
                0
            };
            if stalls >= 6 {
                break;
            }
            last_remaining = remaining;
        }
        if initially_straight
            && remaining > 1e-12
            && (body.compound() || (1..=5).contains(&body.shape))
            && dot3(body.ang_vel, body.ang_vel) > 1e-16
        {
            // An off-center impact changed a straight cast into a rotating
            // flight. Sweep the new arc before advancing to its endpoint.
            if let Ok(hit) = spin::wall(ctx, body, colliders, ignore, remaining) {
                let dt = hit.as_ref().map_or(remaining, |hit| hit.time);
                if let Some((end, _)) = trace_end {
                    spin::record(body, end - remaining, dt, false);
                }
                integrate_rotation(body, dt);
                body.step_extents = world_extents(&body.rot, body.collision_half());
                body.pos = add3(body.pos, scale3(body.lin_vel, dt));
                remaining -= dt;
                if let Some(hit) = hit {
                    if let Some(frame) = summaries.as_deref_mut() {
                        frame.time = flight_end - remaining;
                    }
                    hit.apply(
                        ctx,
                        body,
                        colliders,
                        surfaces,
                        contacts,
                        summaries.as_deref_mut(),
                    );
                    continue;
                }
                break;
            }
        }
        let speed = len3(body.lin_vel);
        let distance = speed * remaining;
        let stationary = distance < 1e-10;
        let dir = if stationary {
            [0.; 3]
        } else {
            scale3(body.lin_vel, 1. / speed)
        };
        let path = scale3(body.lin_vel, remaining);
        let mark = summaries.as_deref().map_or((0,0), summaries::Frame::mark);
        let mut hits = SweepContacts::default();
        let mut best = distance;
        let mut selected: Option<(usize, summaries::Face, f64)> = None;
        let mut struck = 0;
        let mut ties = Vec::new();
        let mut depths = [0.; 2];
        for (ordinal, (member, touch, part, area)) in solids(body).enumerate() {
            let bounds = area.swept(path);
            let excluded = ignore.get(member);
            for (index, col) in colliders.nearby(bounds) {
                if !eligible(body, col, bounds, excluded) {
                    continue;
                }
                // Rotated panels authored in one plane can land a few
                // float ulps apart. Don't truncate the next cast at the
                // first panel before checking whether it shares the face.
                let margin = if (part.shape == 1 || ball) && selected.is_some() { 2e-6 } else { 1e-7 };
                let limit = (best + margin).min(distance);
                let Some((d, face, depth)) =
                    precise::fixed_cast(ctx, colliders.scene, body, member, &part, col, dir, limit)
                else {
                    continue;
                };
                let coplanar = selected.is_some_and(|(_, other, previous_depth)| {
                    (depth - previous_depth).abs() <= margin
                        && dot3(normalize3(other.normal), normalize3(face.normal)) > 1. - 1e-12
                });
                let tolerance = if coplanar || ball { margin } else { 1e-7 };
                if d > best + tolerance {
                    continue;
                }
                let closer = d < best - tolerance;
                hits.consider(member, touch, col, closer);
                if let Some(frame) = summaries.as_deref_mut() {
                    if closer {
                        frame.rollback(mark);
                    }
                    let offset = add3(scale3(dir, d), scale3(face.normal, depth));
                    let elapsed = if stationary { 0. } else { (d / speed).clamp(0., remaining) };
                    frame.time = flight_end - (remaining - elapsed);
                    frame.fixed_sweep(member, summaries::Motion::of(body).translated(offset), col, face,
                        -dot3(dir,face.normal)*d);
                }
                // Adjacent coplanar tiles form a single support patch. Taking
                // just one tile's centroid tips a balanced crate at a seam.
                if let Some((_, mut patch, previous_depth)) = selected {
                    if ball && !closer && (depth.max(previous_depth) <= margin
                        || (d == 0. && best == 0. && ties.len() < depths.len()))
                        && dot3(patch.normal, face.normal).abs() < 1. - 1e-6
                    {
                        if let Some(slot) = depths.get_mut(ties.len()) { *slot = depth; }
                        ties.push((ordinal, index, face));
                        best = best.min(d);
                        continue;
                    }
                    // A roller and a flat tile share a plane but not a
                    // measure. Keep both for the vertex solve without
                    // adding a length to an area in merge_support.
                    let mixed = ((patch.area > 0. && face.length > 1e-7)
                        || (face.area > 0. && patch.length > 1e-7))
                        && dot3(normalize3(patch.normal), normalize3(face.normal)) > 1. - 1e-8;
                    let points = !ball && coplanar && (point_contact(face) || point_contact(patch));
                    if !closer && (points || mixed || patch.merge_support(face)) {
                        ties.push((ordinal, index, face));
                        best = best.min(d);
                        continue;
                    }
                }
                if selected.is_none() || d < best {
                    best = d;
                    selected = Some((index, face, depth));
                    struck = ordinal;
                    ties.clear();
                }
            }
        }
        hits.finish(contacts);
        let Some((index, face, depth)) = selected else {
            if ball && body.walk_target {
                if let Some((end, _)) = trace_end {
                    spin::record(body, end - remaining, remaining, true);
                }
            }
            body.pos = add3(body.pos, path);
            break;
        };
        let n = face.normal;
        let elapsed = if stationary {
            0.
        } else {
            (best.max(0.) / speed).min(remaining)
        };
        if ball && body.walk_target && elapsed > 0. {
            if let Some((end, _)) = trace_end {
                spin::record(body, end - remaining, elapsed, true);
            }
        }
        body.pos = add3(body.pos, scale3(dir, best));
        let mut correction = scale3(n, depth);
        if ball && best == 0. && !ties.is_empty() && depth.max(depths[0]).max(depths[1]) > 1e-7 {
            let a = normalize3(n);
            let b = normalize3(ties[0].2.normal);
            let shift = match ties.len() {
                1 => paired_loads(dot3(a, b), depth, depths[0])
                    .map(|(u,v)| add3(scale3(a,u), scale3(b,v))),
                2 => triple_loads([a,b,normalize3(ties[1].2.normal)], [depth,depths[0],depths[1]])
                    .map(|(shift, _)| shift),
                _ => None,
            };
            if let Some(shift) = shift {
                // Near-opposed planes may intersect far outside the
                // local track. Don't teleport across unchecked scenery.
                if len3(shift) <= radius(body) { correction = shift; }
            }
        }
        body.pos = add3(body.pos, correction);
        if ball && elapsed > 0. {
            integrate_rotation(body, elapsed);
        }
        remaining -= elapsed;
        if let Some((end, step_end)) = trace_end {
            if end - remaining < step_end - 1e-12 {
                spin::waypoint(body, end - remaining);
            }
        }
        if ball && !ties.is_empty() {
            ball_corner(ctx, body, colliders, surfaces, (struck, index, face), &ties);
            continue;
        }
        if let Some(support) = vertical_box_support(ctx, body, colliders, surfaces, (struck, index, face), &ties) {
            if support == Support::Rebound || body.lin_vel[1] > 1e-8 { continue; }
            if body.lin_vel[0] != 0. || body.lin_vel[2] != 0. {
                // As in the axis solver, sweep the remaining horizontal
                // travel now and integrate the new tilt on the next step.
                // A straight downward recast would hit the same support.
                pivot_motion = Some((body.lin_vel[1], body.ang_vel));
                body.lin_vel[1] = 0.;
                body.ang_vel = [0.; 3];
                continue;
            }
            // The pivot, not the center, has zero normal speed. Don't
            // cancel the center's descent by recasting the same face.
            break;
        }
        if n[1] < 1. - 1e-12 {
            if let Some(support) = rotating_face_support(ctx, body, colliders, surfaces,
                (struck, index, face), &ties)
            {
                if support == Support::Rebound || dot3(body.lin_vel, n) > 1e-8 { continue; }
                break;
            }
        }
        let restitution =
            fixed_impulse(ctx, body, colliders, surfaces, (struck, index, face), &ties);
        if ball || dot3(body.ang_vel, body.ang_vel) <= 1e-16 {
            if best > 1e-8 {
                support_count = 0;
            }
            if supports[..support_count]
                .iter()
                .any(|&other| dot3(other, n) < -1. + 1e-10)
            {
                body.lin_vel = sub3(body.lin_vel, scale3(n, dot3(body.lin_vel, n)));
            } else if support_count < supports.len() {
                supports[support_count] = n;
                support_count += 1;
            }
        }
        // Anchored conveyor velocity changes impulses but not geometry.
        let inward = dot3(body.lin_vel, n).min(0.);
        body.lin_vel = sub3(body.lin_vel, scale3(n, inward));
        // A box's point contact with a curved obstacle can pivot the
        // support vertex. Recast after rotation on the next substep.
        if body.shape == 1 && face.area == 0. && inward < -1e-6 && restitution == 0. {
            break;
        }
    }
    if let Some((descent, tilt)) = pivot_motion {
        body.lin_vel[1] += descent;
        body.ang_vel = add3(body.ang_vel, tilt);
    }
    // Include time spent spinning in place after linear motion stops.
    if let Some(frame) = summaries {
        frame.time = flight_end;
    }
    if ball && remaining > 0. {
        integrate_rotation(body, remaining);
    }
}

type Patch = (usize, usize, summaries::Face);

// Minimum correction satisfying both normal constraints. A negative
// multiplier would pull toward a wall, so release that constraint.
fn paired_loads(c: f64, da: f64, db: f64) -> Option<(f64, f64)> {
    let det = 1. - c*c;
    if det <= 1e-10 { return None; }
    Some(if da <= c * db.max(0.) {
        (0., db.max(0.))
    } else if db <= c * da.max(0.) {
        (da.max(0.), 0.)
    } else {
        ((da - c*db) / det, (db - c*da) / det)
    })
}

// The minimum shift lies on either a pair of constraints (possibly
// releasing one) or the intersection of all three planes. The same
// projection applies to overlap depths and normal velocity deficits.
fn triple_loads(n: [[f64; 3]; 3], d: [f64; 3]) -> Option<([f64; 3], [f64; 3])> {
    for [i,j,k] in [[0,1,2], [1,2,0], [2,0,1]] {
        let Some((u,v)) = paired_loads(dot3(n[i], n[j]), d[i], d[j]) else { continue };
        let shift = add3(scale3(n[i], u), scale3(n[j], v));
        if dot3(shift, n[k]) >= d[k] - 1e-10 {
            let mut loads = [0.; 3];
            loads[i] = u;
            loads[j] = v;
            return Some((shift, loads));
        }
    }
    let dual = [cross3(n[1], n[2]), cross3(n[2], n[0]), cross3(n[0], n[1])];
    let det = dot3(n[0], dual[0]);
    if det.abs() < 1e-8 { return None; }
    let shift = scale3(add3(add3(scale3(dual[0], d[0]), scale3(dual[1], d[1])),
        scale3(dual[2], d[2])), 1. / det);
    let loads = dual.map(|axis| dot3(axis, shift) / det);
    loads.iter().all(|&load| load >= 0.).then_some((shift, loads))
}

#[test]
fn three_plane_projection_releases_redundant_contacts_and_rejects_infeasible_gaps() {
    let x = [1.,0.,0.];
    let y = [0.,1.,0.];
    let diagonal = normalize3([1.,1.,0.]);
    for third in [diagonal, normalize3([1.,1.,1.])] {
        let (shift, loads) = triple_loads([third,x,y], [0.5,1.,2.]).unwrap();
        assert_eq!(shift, [1.,2.,0.]);
        assert_eq!(loads, [0.,1.,2.]);
    }
    assert!(triple_loads([x,y,scale3(diagonal,-1.)], [1.;3]).is_none());
}

// Sample all closing speeds before applying any impulse. Sequential
// reflections otherwise kick a centered ball sideways in a V-shaped track.
fn ball_corner(
    ctx: &world::WorldRef, body: &mut SimulatedAssembly, colliders: Colliders<'_>,
    surfaces: &[SurfaceProps], first: Patch, ties: &[Patch],
) {
    let r = radius(body);
    let sample = |&(_, index, face): &Patch| {
        let col = colliders.get(index);
        let n = normalize3(face.normal);
        let target = summaries::Motion::fixed(ctx, col).at(face.point);
        let (mu, bounce) = combine_surface_props(body.surface, col.surface(surfaces));
        let speed = dot3(sub3(target, body.lin_vel), n).max(0.);
        let lift = (dot3(target, n) + speed * contact_restitution(speed, bounce)).max(0.);
        (n, target, mu, lift, index, 0., [0.; 3])
    };
    // Keep the common two-wall case on the stack.
    let mut pair;
    let mut triple;
    let mut many;
    let rows = if let [other] = ties {
        pair = [sample(&first), sample(other)];
        pair.as_mut_slice()
    } else if let [second, third] = ties {
        triple = [sample(&first), sample(second), sample(third)];
        triple.as_mut_slice()
    } else {
        many = std::iter::once(&first).chain(ties).map(sample).collect::<Vec<_>>();
        many.as_mut_slice()
    };
    rows.sort_unstable_by(|a,b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    // Alternating projections converge slowly between nearly parallel walls.
    // Invert the two normal constraints together. If either solution would
    // pull on a wall, only the other constraint is active.
    let mut iterations = 96;
    if let [a, b] = rows {
        let c = dot3(a.0, b.0);
        let da = a.3 - dot3(body.lin_vel, a.0);
        let db = b.3 - dot3(body.lin_vel, b.0);
        if let Some(loads) = paired_loads(c, da, db) {
            (a.5, b.5) = loads;
            body.lin_vel = add3(body.lin_vel, add3(scale3(a.0, a.5), scale3(b.0, b.5)));
            if a.2 == 0. && b.2 == 0. { iterations = 0; }
        }
    } else if let [a,b,c] = rows {
        let deficits = [a.3 - dot3(body.lin_vel, a.0), b.3 - dot3(body.lin_vel, b.0),
            c.3 - dot3(body.lin_vel, c.0)];
        if let Some((shift, loads)) = triple_loads([a.0,b.0,c.0], deficits) {
            [a.5,b.5,c.5] = loads;
            body.lin_vel = add3(body.lin_vel, shift);
            if a.2 == 0. && b.2 == 0. && c.2 == 0. { iterations = 0; }
        }
    }
    // Impulses are per unit mass. A solid sphere has I/m = 2r²/5.
    for _ in 0..iterations {
        let mut change = 0_f64;
        for (n, target, mu, lift, _, load, drag) in rows.iter_mut() {
            let next = (*load + *lift - dot3(body.lin_vel, *n)).max(0.);
            let delta = next - *load;
            body.lin_vel = add3(body.lin_vel, scale3(*n, delta));
            *load = next;
            change = change.max(delta.abs());
            if *mu <= 0. { continue; }
            let slip = sub3(sub3(body.lin_vel, *target), scale3(cross3(body.ang_vel, *n), r));
            let tangent = sub3(slip, scale3(*n, dot3(slip, *n)));
            let trial = sub3(*drag, scale3(tangent, 1. / 3.5));
            let limit = *mu * next;
            let push = scale3(trial, (limit / len3(trial).max(1e-20)).min(1.));
            let diff = sub3(push, *drag);
            *drag = push;
            body.lin_vel = add3(body.lin_vel, diff);
            body.ang_vel = sub3(body.ang_vel, scale3(cross3(*n, diff), 2.5 / r));
            change = change.max(len3(diff));
        }
        if change < 1e-11 { break; }
    }
    for &(n, _, _, lift, index, load, _) in rows.iter() {
        if load > 0. && n[1] > 0. && lift == 0. && dot3(body.lin_vel, n).abs() < 1e-7 {
            if body.grounded {
                remember_support(body, &colliders.get(index).id);
            } else {
                body.grounded = true;
                body.floor_index = Some(index);
            }
        }
    }
}

// Build the convex support polygon from clipped contact rectangles.
// Only needed when no individual tile supports the center.
fn support_hull(
    body: &SimulatedAssembly, hit: &compound::AxisHit, colliders: Colliders<'_>,
) -> Vec<[f64; 3]> {
    let mut points = Vec::with_capacity(4 * (1 + hit.ties.len()));
    for patch in std::iter::once(&hit.first).chain(&hit.ties) {
        let tile = colliders.get(patch.index);
        if tile.shape != 1 { return Vec::new(); }
        let span = |i: usize| [
            (tile.bounds.min[i] - body.pos[i]).max(-body.half_size[i]),
            (tile.bounds.max[i] - body.pos[i]).min(body.half_size[i]),
        ];
        let xs = span(0);
        let zs = span(2);
        if xs[0] <= 0. && xs[1] >= 0. && zs[0] <= 0. && zs[1] >= 0. {
            return Vec::new();
        }
        for x in xs {
            for z in zs { points.push([x, 0., z]); }
        }
    }
    convex_boundary(points)
}

pub(super) fn convex_boundary(mut points: Vec<[f64; 3]>) -> Vec<[f64; 3]> {
    points.sort_unstable_by(|a,b| a[0].total_cmp(&b[0]).then(a[2].total_cmp(&b[2])));
    points.dedup();
    let mut hull = Vec::with_capacity(points.len() + 1);
    for _ in 0..2 {
        let start = hull.len();
        for &p in &points {
            while hull.len() >= start + 2 {
                let n = hull.len();
                let a = hull[n-2];
                let b = hull[n-1];
                if cross3(sub3(b, a), sub3(p, a))[1] < 0. { break; }
                hull.pop();
            }
            hull.push(p);
        }
        hull.pop();
        points.reverse();
    }
    if let Some(&first) = hull.first() { hull.push(first); }
    hull
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Support { Pivot, Rebound }

// Some means the contact was resolved, including a balanced support.
// Falling through to the centroid impulse in that case would tip a
// level assembly whenever its feet have unequal areas.
pub(super) fn box_support(
    ctx: &world::WorldRef, body: &mut SimulatedAssembly, colliders: Colliders<'_>,
    surfaces: &[SurfaceProps], load: f64, patches: impl Iterator<Item = (usize, usize, f64)>,
) -> Option<Support> {
    if body.local_mesh.is_some() || body.humanoid_id.is_some()
        || (body.compound() && body.inertia.is_none())
    { return None; }
    let mut points = Vec::new();
    let mut friction = None;
    // Keep the common uniform case allocation-free beyond the footprint.
    // A material seam may lie inside a straight hull edge, so the hull
    // alone cannot tell us where tangential impulses are allowed.
    let mut contacts: Vec<([f64; 3], f64, [f64; 3])> = Vec::new();
    let mut support_frame = body.rot;
    let spinning = body.ang_vel != [0.; 3];
    let tilting = body.ang_vel[0] != 0. || body.ang_vel[2] != 0.;
    let mut height: f64 = 0.;
    for (member, index, area) in patches {
        let floor = colliders.get(index);
        let piece = precise::piece(body, member);
        if area <= 0. || piece.shape != 1 || floor.shape & precise::MESH != 0 { return None; }
        let Some(tile) = precise::posed(ctx, &floor.id, floor.shape, floor.bounds) else { return None };
        if tile.shape != 1 { return None; }
        let h = body.center()[1] - tile.position[1] - world_extents(&tile.rotation, scale3(tile.size, 0.5))[1];
        if h <= 0. || (height > 0. && (h - height).abs() > 1e-6) { return None; }
        let motion = summaries::Motion::fixed(ctx, floor);
        let belt = motion.at(tile.position);
        let pitching = motion.angular[0] != 0. || motion.angular[2] != 0.;
        let props = if body.compound() {
            read_surface_props(ctx, &body.members[member].id)
        } else {
            body.surface
        };
        let (mu, bounce) = combine_surface_props(props, floor.surface(surfaces));
        // A horizontal drive replaces friction, not the normal reaction.
        let mu = if body.horizontal_drive { 0. } else { mu };
        // Restitution prescribes the separating speed at the contact,
        // not at the center. Give each patch its own normal target.
        // Compute separation relative to this belt, then return to
        // world space. The anchored geometry itself never recedes.
        let separation = |speed: f64, incoming_spin: f64| {
            let approach = (load + speed - incoming_spin).max(0.);
            (speed + approach * contact_restitution(approach, bounce)).max(0.)
        };
        let rebound = separation(belt[1], 0.);
        // Frictionless patches cannot transmit belt translation or yaw.
        let moving = mu > 0. && (belt[0] != 0. || belt[2] != 0. || motion.angular != [0.; 3]);
        let targeted = tilting || pitching || moving || rebound > 0.;
        if let Some(previous) = friction {
            if (previous != mu || targeted) && contacts.is_empty() {
                contacts.extend(points.iter().map(|&p| (p, previous, [0.; 3])));
            }
        }
        friction = Some(mu);
        height = h;
        let start = points.len();
        if !box_contact::face_points(body.center(), [0.,1.,0.], &piece, &tile, |[x,_,z]| points.push([x,0.,z])) {
            return None;
        }
        if start == 0 { support_frame = piece.rotation; }
        if targeted || !contacts.is_empty() {
            let origin = sub3(body.center(), [0., h, 0.]);
            contacts.extend(points[start..].iter().map(|&p| {
                let velocity = if moving || pitching { motion.at(add3(origin, p)) } else { [0.; 3] };
                let mut target = if moving { velocity } else { [0.; 3] };
                target[1] = if pitching || tilting {
                    let speed = if pitching { velocity[1] } else { belt[1] };
                    separation(speed, cross3(body.ang_vel, p)[1])
                } else { rebound };
                (p, mu, target)
            }));
        }
    }
    let boundary = convex_boundary(points);
    if boundary.len() < 4 { return None; }
    let travel = [body.lin_vel[0], 0., body.lin_vel[2]];
    // Averaging unequal normal targets can leave one patch separating
    // too slowly and erase roll even on a balanced footprint.
    let balanced = boundary.windows(2).all(|pair| cross3(pair[0], pair[1])[1] <= 0.);
    let split_rebound = contacts.first().is_some_and(|first|
        contacts.iter().any(|c| c.2[1] != first.2[1]));
    // Equal targets can still require unequal impulses to arrest tilt.
    // Pure yaw on a uniform patch uses the shared spin braking budget.
    if body.horizontal_drive {
        // With the center over the footprint, normal pressure can balance
        // an offset load without adding roll or damping steering and yaw.
        if !balanced || tilting || contacts.iter().any(|c| c.2[1] != 0.) {
            return None;
        }
        body.lin_vel[1] = 0.;
        return Some(Support::Pivot);
    }
    if spinning && !tilting && !split_rebound { return None; }
    if !tilting && !split_rebound && balanced {
        if travel != [0.; 3] || contacts.iter().any(|c| c.2 != [0.; 3]) { return None; }
        body.lin_vel[1] = 0.;
        return Some(Support::Pivot);
    }
    if !contacts.is_empty() {
        // Use geometric order, independent of the scene's insertion order.
        contacts.sort_unstable_by(|(a, ma, va), (b, mb, vb)| {
            a[0].total_cmp(&b[0]).then(a[2].total_cmp(&b[2])).then(ma.total_cmp(mb))
                .then(va[0].total_cmp(&vb[0])).then(va[1].total_cmp(&vb[1]))
                .then(va[2].total_cmp(&vb[2]))
        });
        contacts.dedup();
        // Separate rails can carry independent traction. At a shared
        // vertex with two different belt velocities there is no single
        // slip target; keep the patch solver's shared twist budget.
        if balanced && contacts.windows(2).any(|pair| {
            let (a, ma, va) = pair[0];
            let (b, mb, vb) = pair[1];
            ma > 0. && mb > 0. && a == b && (va[0] != vb[0] || va[2] != vb[2])
        }) { return None; }
        // Mirror pairs carry equal loads in a planar impact. Solving
        // their resultant at the midline prevents iteration order from
        // assigning unequal friction torques to opposite ends of a rail.
        if balanced && !spinning && contacts.len() <= 32 {
            // Only faces touching the floor define the support frame.
            // A planar response also requires the normal
            // to be a principal axis of the whole assembly's inertia.
            for axis in transpose_mat(&support_frame).chunks_exact(3) {
                if axis[1].abs() > 1e-6 { continue; }
                let n = normalize3([axis[0], 0., axis[2]]);
                if body.compound() {
                    let momentum = body.momentum(n);
                    let skew = cross3(n, momentum);
                    if dot3(skew, skew) > 4e-14 * dot3(momentum, momentum) { continue; }
                }
                let tolerance2 = |v| 4e-14 * dot3(v, v).max(1.);
                let planar = |v| dot3(v, n).powi(2) <= tolerance2(v);
                if !planar(travel) || !contacts.iter().all(|&(p, mu, target)| {
                    let mirror = sub3(p, scale3(n, 2. * dot3(p, n)));
                    planar(target) && contacts.iter().any(|&(q, other_mu, other_target)| {
                        let d = sub3(q, mirror);
                        mu == other_mu && target == other_target && dot3(d, d) <= tolerance2(p)
                    })
                }) { continue; }
                contacts.retain_mut(|(p, _, _)| {
                    let offset = dot3(*p, n);
                    let keep = offset >= 0. || planar(*p);
                    *p = sub3(*p, scale3(n, offset));
                    keep
                });
                contacts.dedup();
                break;
            }
        }
        body.ensure_inertia(ctx);
        return vertex_ledge(body, contacts.into_iter(), travel, height, load);
    }
    let mu = friction.unwrap_or_default();
    if travel != [0.; 3] {
        if !body.compound() && sliding_ledge(body, &boundary, travel, height, load, mu) {
            return Some(Support::Pivot);
        }
        body.ensure_inertia(ctx);
        return vertex_ledge(body, boundary[1..].iter().map(|&p| (p, mu, [0.; 3])), travel, height, load);
    }
    body.ensure_inertia(ctx);
    solve_ledge(body, [0.; 3], Some(&boundary), load, mu, height).then_some(Support::Pivot)
}

// For oblique motion the friction impulse can also cause yaw. Solve
// normal and tangential impulses together at the support vertices.
// Accumulate each impulse so a corner can unload as another takes over.
fn vertex_ledge(
    body: &mut SimulatedAssembly, contacts: impl ExactSizeIterator<Item = ([f64; 3], f64, [f64; 3])>,
    travel: [f64; 3], h: f64, load: f64,
) -> Option<Support> {
    solve_face(body, contacts.map(|([x,_,z], mu, v)| ([x,-h,z],mu,v)),
        [travel[0], -load, travel[2]], IDENTITY_ROT)
}

fn solve_face(
    body: &mut SimulatedAssembly, contacts: impl ExactSizeIterator<Item = ([f64; 3], f64, [f64; 3])>,
    mut linear: [f64; 3], frame: [f64; 9],
) -> Option<Support> {
    let local = transpose_mat(&frame);
    let load = -linear[1];
    if body.inertia.is_none() { return None; }
    struct Vertex {
        mu: f64,
        surface: [f64; 3],
        arm: [f64; 3],
        spin: [[f64; 3]; 3],
        normal_gain: f64,
        tangent_gain: f64,
        impulse: [f64; 3],
    }
    let mut vertices = Vec::with_capacity(contacts.len());
    for (arm, mu, surface) in contacts {
        // Map unit velocity changes at the center to angular changes
        // once per vertex, outside the contact iterations.
        let spin = [[1.,0.,0.], [0.,1.,0.], [0.,0.,1.]]
            .map(|axis| {
                let torque = scale3(cross3(arm, axis), body.mass);
                mul_mat_vec(&local, body.spin(mul_mat_vec(&frame, torque)))
            });
        let response = spin.map(|w| cross3(w, arm));
        let normal_gain = 1. / (1. + response[1][1]);
        // A shared tangent step preserves the direction of sliding
        // friction when projecting onto the circular Coulomb limit.
        let tangent_gain = 1. / (1. + response[0][0].max(response[2][2]) + response[0][2].abs());
        vertices.push(Vertex { mu, surface, arm, spin, normal_gain, tangent_gain, impulse: [0.; 3] });
    }
    let mut angular = mul_mat_vec(&local, body.ang_vel);
    // Multiple clipped caps can load opposite edges of the assembly.
    // Keep the early exit for balanced contacts, but allow the pressure
    // to migrate between adjacent rim samples before ending the solve.
    let iterations = if body.compound() && vertices.len() > 8
        && vertices.iter().any(|v| (v.surface[1] - vertices[0].surface[1]).abs() > 1e-7)
    { 192 } else { 64 };
    for _ in 0..iterations {
        let mut largest = 0_f64;
        for v in &mut vertices {
            let old = v.impulse;
            let velocity = sub3(add3(linear, cross3(angular, v.arm)), v.surface);
            let normal = (old[1] - velocity[1] * v.normal_gain).max(0.);
            let tangent = [
                old[0] - velocity[0] * v.tangent_gain, 0.,
                old[2] - velocity[2] * v.tangent_gain,
            ];
            let fraction = (v.mu * normal / len3(tangent).max(1e-20)).min(1.);
            v.impulse = [tangent[0]*fraction, normal, tangent[2]*fraction];
            let delta = sub3(v.impulse, old);
            largest = largest.max(dot3(delta, delta));
            linear = add3(linear, delta);
            for (axis, amount) in v.spin.iter().zip(delta) {
                angular = add3(angular, scale3(*axis, amount));
            }
        }
        if largest <= 1e-18 * load * load { break; }
    }
    // A settled patch can retain iteration noise. Exact zero is used
    // downstream for grounding and selecting the non-rotating solver.
    if linear[1].abs() < 1e-8 { linear[1] = 0.; }
    if dot3(angular, angular) < 1e-16 { angular = [0.; 3]; }
    body.lin_vel = mul_mat_vec(&frame, linear);
    body.ang_vel = mul_mat_vec(&frame, angular);
    // A descending center is compatible with free flight only if
    // every point of the contact patch is moving away from the floor.
    Some(if vertices.iter().all(|v| linear[1] + cross3(angular, v.arm)[1] > 1e-7) {
        Support::Rebound
    } else {
        Support::Pivot
    })
}

// Resolve an outward slide perpendicular to a supporting edge. The
// center can descend while the point on the edge stays at floor height.
fn sliding_ledge(
    body: &mut SimulatedAssembly, boundary: &[[f64; 3]], travel: [f64; 3],
    h: f64, load: f64, mu: f64,
) -> bool {
    let speed = len3(travel);
    if speed < 1e-8 { return false; }
    let dir = scale3(travel, 1. / speed);
    let local = mul_mat_vec(&transpose_mat(&body.rot), dir);
    let Some(axis) = local.iter().position(|s| s.abs() > 1. - 1e-7) else { return false };
    let width = body.half_size[axis];
    let inertia = (width*width + h*h) / 3.;
    for pair in boundary.windows(2) {
        let a = pair[0];
        let edge = sub3(pair[1], a);
        if cross3(a, pair[1])[1] <= 0. || dot3(edge, dir).abs() > 1e-6 * len3(edge) {
            continue;
        }
        let d = -dot3(a, dir);
        let along = -dot3(a, edge);
        if d <= 1e-8 || along < -1e-8 || along > dot3(edge, edge) + 1e-8 { continue; }
        // I*w=d*N+h*drag, N=load-d*w. Sticking requires
        // drag=speed-h*w; sliding saturates either side of the cone.
        let stick = (d*load + h*speed) / (inertia + d*d + h*h);
        let limit = |f: f64| {
            let arm = (d + h*f).max(0.);
            load * arm / (inertia + d*arm)
        };
        let rate = stick.clamp(limit(-mu), limit(mu));
        let normal = (load - d*rate).max(0.);
        let drag = (speed - h*rate).clamp(-mu*normal, mu*normal);
        body.lin_vel = scale3(dir, speed - drag);
        body.lin_vel[1] = -d*rate;
        body.ang_vel = scale3(cross3([0., 1., 0.], dir), rate);
        return true;
    }
    false
}

// Distinct rebound speeds on a mesh require simultaneous constraints at
// the clipped edges. A single averaged impulse loses the resulting roll.
fn mesh_rebound(
    ctx: &world::WorldRef, body: &mut SimulatedAssembly, colliders: Colliders<'_>,
    surfaces: &[SurfaceProps], first: Patch, ties: &[Patch],
) -> Option<Support> {
    if body.horizontal_drive || body.humanoid_id.is_some() { return None; }
    let n = normalize3(first.2.normal);
    // Pitch of either body changes the approach speed across a single face.
    // Keep uniform single contacts on the cheap path without building patches.
    let tilting = len3(cross3(body.ang_vel, n)) >= 1e-8;
    if !tilting && ties.is_empty() {
        let floor = colliders.get(first.1);
        let spin = read_vec3_prop(ctx, &floor.id, "AssemblyAngularVelocity").unwrap_or_default();
        if len3(cross3(spin, n)) <= 1e-8 { return None; }
    }
    let mut patches = Vec::with_capacity(1 + ties.len());
    body.ensure_inertia(ctx);
    let center = body.center();
    let mut split = tilting;
    let mut previous = None;
    for &(ordinal, index, face) in std::iter::once(&first).chain(ties) {
        if face.area <= 0. || dot3(face.normal,n) < 1.-1e-8
            || dot3(sub3(face.point,first.2.point),n).abs() > 1e-6 { return None; }
        let col = colliders.get(index);
        let (id, _, pose, _) = solids(body).nth(ordinal)?;
        let material = if body.compound() { read_surface_props(ctx,id) } else { body.surface };
        let (mu,bounce) = combine_surface_props(material,col.surface(surfaces));
        let motion = summaries::Motion::fixed(ctx,col);
        let speed = dot3(motion.at(face.point),n);
        let approach = (speed-dot3(body.lin_vel,n)).max(0.);
        let rebound = (speed+approach*contact_restitution(approach,bounce)).max(0.);
        split |= previous.is_some_and(|old:f64| (old-rebound).abs()>1e-8)
            || len3(cross3(motion.angular,n))>1e-8;
        previous = Some(rebound);
        patches.push((id,pose,col,face.point,mu,bounce,motion));
    }
    if !split { return None; }
    let seed = if n[0].abs()<0.8 { [1.,0.,0.] } else { [0.,0.,1.] };
    let z = normalize3(cross3(seed,n));
    let x = cross3(n,z);
    let local = [x[0],x[1],x[2],n[0],n[1],n[2],z[0],z[1],z[2]];
    let linear = mul_mat_vec(&local,body.lin_vel);
    let mut contacts = Vec::new();
    for (id,pose,col,point,mu,bounce,motion) in patches {
        let source = body.local_geometry(ctx,id).map(|(_,m)| m);
        let tile = precise::posed(ctx,&col.id,col.shape,col.bounds)?;
        let target = colliders.scene.mesh(ctx,col);
        if col.shape & precise::MESH != 0 && target.is_none() { return None; }
        let start = contacts.len();
        spin::support_points(&pose,center,n,source,&tile,target.as_deref(),point,|arm| {
            let mut speed = mul_mat_vec(&local,motion.at(add3(center,arm)));
            let approach = (speed[1]-linear[1]-dot3(n,cross3(body.ang_vel,arm))).max(0.);
            speed[1] = (speed[1]+approach*contact_restitution(approach,bounce)).max(0.);
            contacts.push((mul_mat_vec(&local,arm),mu,speed));
        });
        if start == contacts.len() { return None; }
    }
    contacts.sort_unstable_by(|a,b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    contacts.dedup();
    solve_face(body,contacts.into_iter(),linear,transpose_mat(&local))
}

// Express coplanar patches in a right-handed frame with local Y
// pointing out of the obstacle. Inertia remains in world space.
pub(super) fn rotating_face_support(
    ctx: &world::WorldRef, body: &mut SimulatedAssembly, colliders: Colliders<'_>,
    surfaces: &[SurfaceProps], first: Patch, ties: &[Patch],
) -> Option<Support> {
    let n = normalize3(first.2.normal);
    if body.local_mesh.is_some() || colliders.get(first.1).shape & precise::MESH != 0
        || ties.iter().any(|p| colliders.get(p.1).shape & precise::MESH != 0) {
        return mesh_rebound(ctx,body,colliders,surfaces,first,ties);
    }
    if first.2.area <= 0. || (!body.compound() && !matches!(body.shape, 1 | 3 | 4)) { return None; }
    let patches = std::iter::once(&first).chain(ties);
    // Swept casts number only collidable members; axis casts already
    // supply the member index including non-colliding welded parts.
    let members: Vec<_> = body.members.iter().enumerate()
        .filter_map(|(i, m)| m.can_collide.then_some(i)).collect();
    let patches = patches.map(|&(ordinal, index, face)| {
        (members.get(ordinal).copied().unwrap_or(ordinal), index, face.area)
    });
    oriented_box_support(ctx, body, colliders, surfaces, n, patches)
}

pub(super) fn oriented_box_support(
    ctx: &world::WorldRef, body: &mut SimulatedAssembly, colliders: Colliders<'_>,
    surfaces: &[SurfaceProps], n: [f64; 3], patches: impl Iterator<Item = (usize, usize, f64)>,
) -> Option<Support> {
    if body.horizontal_drive || body.local_mesh.is_some() || body.humanoid_id.is_some()
    { return None; }
    let mut patches = patches.peekable();
    let first = patches.next()?;
    let tilting = len3(cross3(body.ang_vel, n)) >= 1e-8;
    if !tilting && patches.peek().is_none() {
        let col = colliders.get(first.1);
        let spin = read_vec3_prop(ctx, &col.id, "AssemblyAngularVelocity")?;
        if len3(cross3(spin, n)) < 1e-8 { return None; }
    }
    let seed = if n[0].abs() < 0.8 { [1.,0.,0.] } else { [0.,0.,1.] };
    let z = normalize3(cross3(seed, n));
    let x = cross3(n, z);
    let local = [x[0],x[1],x[2], n[0],n[1],n[2], z[0],z[1],z[2]];
    let linear = mul_mat_vec(&local, body.lin_vel);
    // Wedges and welded parts can have an offset mass center even
    // when the incoming motion is purely translational.
    body.ensure_inertia(ctx);
    let center = body.center();
    let mut contacts = Vec::new();
    for (member, index, area) in std::iter::once(first).chain(patches) {
        let col = colliders.get(index);
        if area <= 0. || col.shape & precise::MESH != 0 { return None; }
        let piece = precise::piece(body, member);
        let tile = precise::posed(ctx, &col.id, col.shape, col.bounds)?;
        let props = if body.compound() { read_surface_props(ctx, &body.members[member].id) } else { body.surface };
        let (mu, bounce) = combine_surface_props(props, col.surface(surfaces));
        let motion = summaries::Motion::fixed(ctx, col);
        if !poly::face_points(center, n, &piece, &tile, |arm| {
            let mut target = mul_mat_vec(&local, motion.at(add3(center, arm)));
            let approach = (target[1] - linear[1] - dot3(n, cross3(body.ang_vel, arm))).max(0.);
            target[1] = (target[1] + approach * contact_restitution(approach, bounce)).max(0.);
            contacts.push((mul_mat_vec(&local, arm), mu, target));
        }) { return None; }
    }
    // Preserve the shared friction and twist budget for uniform panels.
    if !tilting && contacts.iter().all(|c| (c.2[1] - contacts[0].2[1]).abs() < 1e-8) {
        return None;
    }
    contacts.sort_unstable_by(|a,b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    contacts.dedup();
    solve_face(body, contacts.into_iter(), linear, transpose_mat(&local))
}

pub(super) fn vertical_box_support(
    ctx: &world::WorldRef, body: &mut SimulatedAssembly, colliders: Colliders<'_>,
    surfaces: &[SurfaceProps], first: Patch, ties: &[Patch],
) -> Option<Support> {
    let vy = body.lin_vel[1];
    if (vy >= 0. && body.ang_vel[0] == 0. && body.ang_vel[2] == 0.)
        || first.2.area <= 0. || first.2.normal[1] < 1. - 1e-12
    { return None; }
    let wedge = matches!(body.shape, 3 | 4)
        || body.members.iter().any(|m| m.can_collide && matches!(m.shape, 3 | 4))
        || matches!(colliders.get(first.1).shape & 7, 3 | 4)
        || ties.iter().any(|&(_,i,_)| matches!(colliders.get(i).shape & 7, 3 | 4));
    let resolved = if wedge || body.local_mesh.is_some() || colliders.get(first.1).shape & precise::MESH != 0
        || ties.iter().any(|p| colliders.get(p.1).shape & precise::MESH != 0) {
        rotating_face_support(ctx, body, colliders, surfaces, first, ties)
    } else if body.compound() {
        // Swept contacts number colliding solids, not all welded members.
        let members: Vec<_> = body.members.iter().enumerate()
            .filter_map(|(i, m)| m.can_collide.then_some(i)).collect();
        let patches = std::iter::once(&first).chain(ties)
            .map(|&(ordinal, index, face)| (members[ordinal], index, face.area));
        box_support(ctx, body, colliders, surfaces, -vy, patches)
    } else {
        if body.shape != 1 { return None; }
        // Only skip a fully supported face when we know which local
        // dimension is vertical. Sideways boxes can rest on X or Z.
        if ties.is_empty() && body.ang_vel[0] == 0. && body.ang_vel[2] == 0. {
            let Some(k) = body.rot[3..6].iter().position(|y| y.abs() > 1. - 1e-12) else {
                return None;
            };
            let half = body.collision_half();
            if first.2.area >= 4. * half[(k + 1) % 3] * half[(k + 2) % 3] {
                let floor = colliders.get(first.1);
                let spin = read_vec3_prop(ctx, &floor.id, "AssemblyAngularVelocity").unwrap_or_default();
                if spin[0] == 0. && spin[2] == 0. { return None; }
            }
        }
        let patches = std::iter::once(&first).chain(ties)
            .map(|&(_, index, face)| (0, index, face.area));
        box_support(ctx, body, colliders, surfaces, -vy, patches)
    }?;
    body.grounded = body.lin_vel[1] == 0.;
    body.floor_index = Some(first.1);
    body.other_supports = (!ties.is_empty()).then(|| {
        ties.iter().map(|&(_, i, _)| colliders.get(i).id.clone()).collect()
    });
    Some(resolved)
}

pub(super) fn ledge_tip(
    body: &mut SimulatedAssembly, hit: &compound::AxisHit, colliders: Colliders<'_>,
    load: f64, mu: f64,
) -> bool {
    let floor = colliders.get(hit.first.index).bounds;
    let mut r = [0.; 3];
    for i in [0, 2] {
        r[i] = body.pos[i].clamp(floor.min[i], floor.max[i]) - body.pos[i];
    }
    if dot3(r, r) <= 1e-16 { return false; }
    let hull = if hit.ties.is_empty() { None } else { Some(support_hull(body, hit, colliders)) };
    solve_ledge(body, r, hull.as_deref(), load, mu, body.half_size[1])
}

// Gravity acting on an initially still box. The nearest supported point
// is the pivot. Solve per unit normal impulse: I*w = r - h*drag,
// drag = f*h*w, where both horizontal axes share one Coulomb limit.
fn solve_ledge(
    body: &mut SimulatedAssembly, r: [f64; 3], hull: Option<&[[f64; 3]]>, load: f64, mu: f64, h: f64,
) -> bool {
    // Tilt coordinates (x,z) represent angular velocity (-z,0,x).
    // Project the assembly inverse inertia into this basis. Welded
    // payloads need not be aligned with either horizontal axis.
    let world_tensor = body.compound() || body.rot != IDENTITY_ROT;
    let [xx, xz, zz] = if world_tensor {
        // spin maps world torque through the root's local inertia tensor
        // and back. The contact polygon is in the same world XZ plane.
        let x = body.spin([0., 0., body.mass]);
        let z = body.spin([-body.mass, 0., 0.]);
        [x[2], z[2], -z[0]]
    } else {
        let [x, _, z] = body.half_size;
        [3. / (x*x + h*h), 0., 3. / (z*z + h*h)]
    };
    let solve = |f: f64| {
        let b = f*h*h;
        let shift = b * (xx*zz - xz*xz);
        let det = 1. + b * (xx + zz + shift);
        let weighted = |[x, _, z]: [f64; 3]| [
            ((xx + shift)*x + xz*z) / det, 0., (xz*x + (zz + shift)*z) / det,
        ];
        let mut pivot = r;
        if let Some(edges) = &hull {
            // Minimize rotational compliance on the visible boundary.
            // No visible edge means the center is inside the polygon.
            let mut best = f64::INFINITY;
            pivot = [0.; 3];
            for pair in edges.windows(2) {
                let a = pair[0];
                if cross3(a, pair[1])[1] <= 0. { continue; }
                let d = sub3(pair[1], a);
                let wd = weighted(d);
                let t = (-dot3(a, wd) / dot3(d, wd)).clamp(0., 1.);
                let p = add3(a, scale3(d, t));
                let cost = dot3(p, weighted(p));
                if cost < best {
                    best = cost;
                    pivot = p;
                }
            }
        }
        let tilt = weighted(pivot);
        (tilt, scale3(tilt, -f * h), dot3(pivot, tilt), pivot)
    };
    let (mut tilt, mut drag, mut compliance, mut pivot) = solve(1.);
    if compliance <= 1e-15 { return false; }
    if len3(drag) > mu {
        (tilt, drag, compliance, pivot) = solve(0.);
        if mu > 0. {
            let (mut lo, mut hi) = (0., 1.);
            for _ in 0..36 {
                let mid = (lo + hi) * 0.5;
                let trial = solve(mid);
                if len3(trial.1) > mu {
                    hi = mid;
                } else {
                    lo = mid;
                    (tilt, drag, compliance, pivot) = trial;
                }
            }
        }
    }
    let normal = load / (1. + compliance);
    body.lin_vel = scale3(drag, normal);
    if world_tensor {
        let torque = cross3(sub3(pivot, [0., h, 0.]), add3(drag, [0., 1., 0.]));
        body.ang_vel = body.spin(scale3(torque, normal * body.mass));
    } else {
        body.ang_vel = scale3([-tilt[2], 0., tilt[0]], normal);
    }
    body.lin_vel[1] = normal - load;
    true
}

// A box supported across its base can shift pressure up to the trailing
// edge. Beyond that point solve the edge's no-penetration and friction
// conditions together. All impulses here are per unit mass.
pub(super) fn edge_tip(
    half: [f64; 3], normal: usize, slip: [f64; 3], load: f64, mu: f64,
) -> Option<([f64; 3], f64, [f64; 3])> {
    let u = (normal + 1) % 3;
    let v = (normal + 2) % 3;
    let axis = if slip[u].abs() > slip[v].abs() { u } else { v };
    if slip[3 - normal - axis].abs() > 1e-7 {
        return diagonal_tip(half, normal, slip, load, mu);
    }
    let (height, width) = (half[normal], half[axis]);
    let speed = slip[axis].abs();
    let moment = (height * height + width * width) / 3.;
    let (drag,rate) = pressure_edge(height,width,moment,speed,load,mu)?;
    let sign = slip[axis].signum();
    let mut push = [0.; 3];
    let mut tilt = [0.; 3];
    push[axis] = sign * drag;
    tilt[axis] = sign * rate;
    Some((push, width * rate, tilt))
}

// Moment is per unit mass; width is the distance to the loaded edge,
// which can be much shorter than the solid's own half-width.
pub(super) fn pressure_edge(height:f64, width:f64, moment:f64, speed:f64, load:f64, mu:f64)
    -> Option<(f64,f64)> {
    if width < 0. || load <= 0. { return None; }
    if height * speed.min(mu * load) <= width * load { return None; }
    // I*w = height*drag - width*N, N = load + width*w.
    // Stick if drag + height*w = speed, else slide with drag = mu*N.
    let pivot = moment + width * width;
    let stick = (height * speed - width * load) / (pivot + height * height);
    let slope = mu * height - width;
    let denom = pivot - width * mu * height;
    // A nonpositive sliding response admits no finite positive normal
    // load in this edge model. Leave it to the ordinary contact solver.
    if denom <= 1e-10 * pivot { return None; }
    let rate = stick.min(load * slope / denom);
    let drag = (speed - height * rate).min(mu * (load + width * rate));
    Some((drag,rate))
}

fn diagonal_tip(
    half: [f64; 3], normal: usize, mut slip: [f64; 3], load: f64, mu: f64,
) -> Option<([f64; 3], f64, [f64; 3])> {
    slip[normal] = 0.;
    let axes = [(normal + 1) % 3, (normal + 2) % 3];
    let h = half[normal];
    let available = h * (mu * load / len3(slip)).min(1.);
    if axes.iter().all(|&i| available * slip[i].abs() <= half[i] * load) {
        return None;
    }
    // With a common traction fraction f, push = f*(slip - h*tilt).
    // Eliminate the two tilt rates from N = load + sum(width*rate).
    // If one pressure coordinate stays inside the face, only the other
    // edge contributes to lift; recompute N with that coordinate removed.
    let solve = |f: f64| {
        let mut inv = [0.; 3];
        let mut drive = [0.; 3];
        let mut numerator = load;
        let mut denominator = 1.;
        for i in axes {
            let width = half[i];
            inv[i] = 1. / ((h*h + width*width) / 3. + f*h*h);
            drive[i] = h * f * slip[i].abs();
            numerator += width * drive[i] * inv[i];
            denominator += width * width * inv[i];
        }
        let mut support = numerator / denominator;
        for i in axes {
            let width = half[i];
            if drive[i] < width * support {
                numerator -= width * drive[i] * inv[i];
                denominator -= width * width * inv[i];
                support = numerator / denominator;
            }
        }
        support = support.max(load);
        let mut tilt = [0.; 3];
        for i in axes {
            tilt[i] = slip[i].signum() * (drive[i] - half[i] * support).max(0.) * inv[i];
        }
        let push = scale3(sub3(slip, scale3(tilt, h)), f);
        (push, support, tilt)
    };
    let (mut push, mut support, mut tilt) = solve(1.);
    if len3(push) > mu * support {
        // Sliding: find the common fraction on the friction circle.
        let mut lo = (mu * load / len3(slip)).min(1.);
        let mut hi = 1.;
        (push, support, tilt) = solve(lo);
        for _ in 0..40 {
            if hi - lo <= 1e-9 * lo { break; }
            let mid = (lo + hi) * 0.5;
            let trial = solve(mid);
            if len3(trial.0) > mu * trial.1 {
                hi = mid;
            } else {
                lo = mid;
                (push, support, tilt) = trial;
            }
        }
    }
    Some((push, support - load, tilt))
}

// Tiling a flat support must not replace one finite friction patch with
// several independent brakes. Compare velocities at the same world point:
// rotating tiles can have different center speeds but one rigid motion.
pub(super) fn uniform_support(
    ctx: &world::WorldRef, colliders: Colliders<'_>, surfaces: &[SurfaceProps],
    member: usize, index: usize, point: [f64; 3],
    others: impl Iterator<Item = (usize, usize, f64)>,
) -> bool {
    let first = colliders.get(index);
    let material = first.surface(surfaces);
    let motion = summaries::Motion::fixed(ctx, first);
    let speed = motion.at(point);
    for (other, i, area) in others {
        if member != other || area <= 0. { return false; }
        let tile = colliders.get(i);
        let props = tile.surface(surfaces);
        if props.friction != material.friction || props.elasticity != material.elasticity
            || props.friction_weight != material.friction_weight || props.elasticity_weight != material.elasticity_weight
            || props.customized != material.customized
        { return false; }
        let next = summaries::Motion::fixed(ctx, tile);
        if next.angular != motion.angular || len3(sub3(next.at(point), speed)) > 1e-7 {
            return false;
        }
    }
    true
}

// Uniform pressure over a disk of equal area gives a mean lever of 2R/3.
// Translation and twist share the friction ellipse. A point has no lever.
pub(super) fn twist_limit(area: f64, budget: f64, drag: f64) -> f64 {
    if area <= 0. || drag >= budget { return 0.; }
    (2. / 3.) * (area / std::f64::consts::PI * (budget - drag) * (budget + drag)).sqrt()
}

// A uniformly loaded line has mean lever length/4 about its midpoint.
pub(super) fn line_twist_limit(length:f64, budget:f64, drag:f64) -> f64 {
    if length <= 1e-7 || drag >= budget { return 0.; }
    length*0.25*((budget-drag)*(budget+drag)).sqrt()
}

fn contact_twist_limit(face:summaries::Face, budget:f64, drag:f64) -> f64 {
    if face.area > 0. { twist_limit(face.area,budget,drag) }
    else { line_twist_limit(face.length,budget,drag) }
}

// Project the total torque impulse, not just this iteration's increment.
// A neighboring contact can take back load or consume more of it in drag.
fn transfer_twist(
    a: &mut SimulatedAssembly, b: &mut SimulatedAssembly, face: summaries::Face,
    budget: f64, drag: f64, previous: f64, support_a: bool, support_b: bool,
) -> (f64, f64) {
    let n = face.normal;
    let rate = dot3(sub3(b.ang_vel, a.ang_vel), n);
    if previous == 0. && (rate.abs() <= 1e-8 || drag >= budget) {
        return (0., 0.);
    }
    let wa = if support_a { [0.; 3] } else { a.spin(n) };
    let wb = if support_b { [0.; 3] } else { b.spin(n) };
    let inverse = dot3(n, add3(wa, wb));
    if inverse <= 0. { return (previous, 0.); }
    let cap = contact_twist_limit(face, budget, drag);
    let next = (previous + rate / inverse).clamp(-cap, cap);
    let delta = next - previous;
    a.ang_vel = add3(a.ang_vel, scale3(wa, delta));
    b.ang_vel = sub3(b.ang_vel, scale3(wb, delta));
    (next, delta.abs() * inverse)
}

fn point_contact(face: summaries::Face) -> bool {
    face.area <= 0. && face.length <= 1e-7
}

// Resolve relative tilt across point, segment and clipped face contacts.
fn support_patch_impulse(
    ctx: &world::WorldRef, body: &mut SimulatedAssembly, colliders: Colliders<'_>,
    surfaces: &[SurfaceProps], first: Patch, ties: &[Patch],
) -> Option<f64> {
    let n = normalize3(first.2.normal);
    // Sweep ordinals count collidable members only. Map once so a
    // non-colliding root cannot supply another member's pose or material.
    let members: Vec<_> = body.members.iter().enumerate()
        .filter_map(|(i,m)| m.can_collide.then_some(i)).collect();
    let member = |ordinal: usize| if body.compound() { members.get(ordinal).copied() } else { Some(0) };
    let piece = precise::piece(body, member(first.0)?);
    let cap = first.2.area > 0.;
    let mixed = ties.iter().any(|(_, _, face)| {
        (face.area > 0.) != cap || point_contact(*face) || point_contact(first.2)
    });
    let seed = if cap || mixed {
        if n[0].abs() < 0.8 { [1.,0.,0.] } else { [0.,0.,1.] }
    } else {
        let roller = if matches!(piece.shape, 2 | 5) { piece } else {
            let col = colliders.get(first.1);
            precise::posed(ctx, &col.id, col.shape, col.bounds)?
        };
        let axis = normalize3(if roller.shape == 5 { col1(&roller.rotation) } else { col0(&roller.rotation) });
        if dot3(axis, n).abs() > 2e-6 { return None; }
        axis
    };
    let z = normalize3(cross3(seed, n));
    let x = cross3(n, z);
    let local = [x[0],x[1],x[2], n[0],n[1],n[2], z[0],z[1],z[2]];
    let linear = mul_mat_vec(&local, body.lin_vel);
    let center = body.center();
    let tilting = |w| if cap { len3(cross3(n, w)) >= 1e-8 } else { dot3(z, w).abs() >= 1e-8 };
    // An off-center cap can support a stationary body without pitching it.
    // Resolve pressure around the rim instead of forcing the normal impulse
    // through the patch centroid, which creates a spurious tipping moment.
    let offset = sub3(center, first.2.point);
    let radial = sub3(offset, scale3(n, dot3(offset, n)));
    // Keep the clipped centroid for a fresh impact after free flight.
    let resting = body.was_grounded || dot3(sub3(body.pos, body.step_start), n).abs() < 1e-6;
    let offset_cap = resting && cap && ties.is_empty() && len3(radial) > 1e-6;
    // Equal pressure on separated supports can leave an unbalanced moment.
    // Even symmetric rollers need separate loads: traction below the center
    // shifts weight between the lines. Keep a shared budget on flat seams.
    let redistribute = resting && if ties.is_empty() {
        !cap && dot3(radial, x).abs() > 1e-6
    } else if !cap {
        true
    } else {
        let mut combined = first.2;
        for &(_, _, face) in ties { combined.merge_support(face); }
        len3(cross3(n, sub3(combined.point, center))) > 1e-6
    };
    let resolve_rim = mixed || offset_cap || redistribute || tilting(body.ang_vel) || (body.compound() && !ties.is_empty()
        && len3(cross3(n, body.ang_vel)) >= 1e-8);
    let mut contacts = Vec::new();
    let mut restitution = 0_f64;
    for &(ordinal, index, face) in std::iter::once(&first).chain(ties) {
        let col = colliders.get(index);
        let motion = summaries::Motion::fixed(ctx, col);
        if ties.is_empty() && !resolve_rim && !tilting(motion.angular) {
            return None;
        }
        let i = member(ordinal)?;
        let part = precise::piece(body, i);
        let material = if body.compound() {
            let id = &body.members[i].id;
            if body.local_geometry(ctx, id).is_some() { return None; }
            read_surface_props(ctx, id)
        } else {
            body.surface
        };
        let (mu, bounce) = combine_surface_props(material, col.surface(surfaces));
        let mut add = |point| {
            let arm = sub3(point, center);
            let mut target = mul_mat_vec(&local, motion.at(point));
            let speed = (target[1] - linear[1] - dot3(n, cross3(body.ang_vel, arm))).max(0.);
            let e = contact_restitution(speed, bounce);
            restitution = restitution.max(e);
            target[1] = (target[1] + speed * e).max(0.);
            contacts.push((mul_mat_vec(&local, arm), mu, target));
        };
        // A fixed drum has the same clipped contact boundary as a free
        // drum. Its angular velocity varies the target across that boundary.
        if point_contact(face) {
            add(face.point);
        } else if face.length > 1e-7 && col.shape & precise::MESH != 0 {
            // Mesh contact length excludes gaps. Its midpoint +/- half
            // the length can miss both outer edges of a split support.
            let mesh = colliders.scene.mesh(ctx, col)?;
            let clipped = box_contact::mesh_patch(&part, &mesh, face.point, n, None, add);
            if clipped.length <= 1e-7 { return None; }
        } else if offset_cap && col.shape & precise::MESH == 0 {
            let tile = precise::posed(ctx, &col.id, col.shape, col.bounds)?;
            let (drum, other) = if part.shape == 2 { (&part, &tile) }
                else if tile.shape == 2 { (&tile, &part) } else { return None };
            if len3(cross3(col0(&drum.rotation), n)) > 2e-6 { return None; }
            // Include the true edge in the direction of the projected mass
            // center. A fixed octagon otherwise tips balanced diagonal loads.
            let dir = normalize3(radial);
            let radius = drum.size[1].min(drum.size[2]) * 0.5;
            let mut edge = None;
            poly::cap_boundary(drum.position, radius, face, other, dir, cross3(dir, n), |point| {
                // The first sample lies on the ray toward the mass center.
                edge.get_or_insert(point);
                add(point);
            })?;
            // Concentrating all pressure at the center would leave no
            // friction torque for a turntable. Only seed it for pure lift.
            let slip = sub3(body.lin_vel, motion.at(center));
            if dot3(sub3(edge?, center), dir) >= -1e-9
                && len3(sub3(body.ang_vel, motion.angular)) < 1e-8
                && (mu == 0. || len3(cross3(n, slip)) < 1e-8)
            {
                add(add3(face.point, radial));
            }
        } else if part.shape != 2 && col.shape & 7 == 2 && col.shape & precise::MESH == 0 {
            let tile = precise::posed(ctx, &col.id, col.shape, col.bounds)?;
            if !drum::boundary(&part, &tile, face, sub3(body.ang_vel, motion.angular), add) {
                return None;
            }
        } else if face.area > 0. {
            if col.shape & precise::MESH != 0 { return None; }
            let tile = precise::posed(ctx, &col.id, col.shape, col.bounds)?;
            match part.shape {
                2 => {
                    let axis = [part.rotation[0], part.rotation[3], part.rotation[6]];
                    if len3(cross3(axis, n)) > 2e-6 { return None; }
                    let radius = part.size[1].min(part.size[2]) * 0.5;
                    poly::cap_boundary(part.position, radius, face, &tile, x, z, add)?;
                }
                1 | 3 | 4 => {
                    if !poly::face_points(center, n, &part, &tile,
                        |arm| add(add3(center, arm))) { return None; }
                }
                _ => return None,
            }
        } else {
            let axis = normalize3(match part.shape {
                2 => col0(&part.rotation),
                5 => col1(&part.rotation),
                1 if col.shape & 7 == 5 && col.shape & precise::MESH == 0 => {
                    col1(&precise::posed(ctx, &col.id, col.shape, col.bounds)?.rotation)
                }
                _ => return None,
            });
            if dot3(axis, n).abs() > 2e-6 { return None; }
            for sign in [-0.5, 0.5] {
                add(add3(face.point, scale3(axis, sign * face.length)));
            }
        }
    }
    contacts.sort_unstable_by(|a,b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    contacts.dedup();
    if offset_cap {
        // Start at the zero-torque support when possible, before distributing
        // any remaining tilt or friction load around the perimeter.
        if let Some(i) = contacts.iter().position(|(r,_,_)| r[0].abs() + r[2].abs() < 1e-9) {
            contacts.swap(0, i);
        }
    }
    if !resolve_rim && contacts.iter().all(|c| (c.2[1] - contacts[0].2[1]).abs() < 1e-8) {
        return None;
    }
    body.ensure_inertia(ctx);
    let support = solve_face(body, contacts.into_iter(), linear, transpose_mat(&local))?;
    if n[1] > 0.7 && support != Support::Rebound && restitution == 0. {
        body.grounded = true;
        body.floor_index = Some(first.1);
        body.other_supports = (!ties.is_empty()).then(|| {
            ties.iter().map(|&(_, i, _)| colliders.get(i).id.clone()).collect()
        });
    }
    Some(restitution)
}

// Resolve the loaded endpoint of a cylinder line. All impulses and
// moments are per unit mass. A transverse push rolls the cylinder and
// also yaws it because the endpoint is displaced along the axle.
pub(super) fn axle_tip(axle:[f64;3], n:[f64;3], tangent:[f64;3], radius:f64,
    moment:f64, axial_moment:f64, lo:f64, hi:f64, load:f64, mu:f64)
    -> Option<([f64;3],[f64;3])> {
    let speed = -dot3(tangent,axle);
    let width = if speed>0. {-lo} else {hi};
    if width<0. || load<=0. || radius*speed.abs().min(mu*load)<=width*load { return None; }
    let dir = scale3(axle,speed.signum());
    let across = cross3(dir,n);
    let side = -dot3(tangent,across);
    let (drag,tilt,roll) = if side.abs()<1e-10 {
        let (drag,tilt) = pressure_edge(radius,width,moment,speed.abs(),load,mu)?;
        (drag,tilt,0.)
    } else {
        let pivot = moment+width*width;
        let response = radius*radius/axial_moment+width*width/moment;
        // With f=1 the contact sticks. Smaller f leaves residual slip
        // parallel to the push. Find the friction boundary, accounting
        // for the extra normal force needed to lift the center.
        let solve = |f:f64| {
            let tilt = (radius*speed.abs()*f-width*load)/(pivot+radius*radius*f);
            let drag = f*(speed.abs()-radius*tilt);
            let roll = f*side/(1.+response*f);
            (drag,tilt,roll)
        };
        let fits = |(drag,tilt,roll):(f64,f64,f64)| drag.hypot(roll)<=mu*(load+width*tilt);
        let stick = solve(1.);
        if fits(stick) { stick } else {
            let mut low = width*load/(radius*speed.abs());
            if !fits(solve(low)) { return None; }
            let mut high = 1.;
            for _ in 0..48 {
                let mid = (low+high)*0.5;
                if fits(solve(mid)) { low=mid; } else { high=mid; }
                if high-low<=1e-11*low { break; }
            }
            solve(low)
        }
    };
    let push = add3(scale3(dir,drag),scale3(across,roll));
    let turn = add3(scale3(dir,-radius*roll/axial_moment),scale3(n,width*roll/moment));
    Some((add3(push,scale3(n,width*tilt)),add3(turn,scale3(across,tilt))))
}

// A full circular cap tips about the rim opposite the applied traction.
// Its transverse inertia is the same in every radial direction.
pub(super) fn rim_tip(n:[f64;3], slip:[f64;3], height:f64, radius:f64,
    moment:f64, area:f64, load:f64, mu:f64) -> Option<([f64;3],[f64;3])> {
    if height*mu<=radius || area<std::f64::consts::PI*radius*radius*(1.-1e-6) { return None; }
    let tangent = sub3(slip,scale3(n,dot3(slip,n)));
    let speed = len3(tangent);
    let (drag,rate) = pressure_edge(height,radius,moment,speed,load,mu)?;
    let dir = scale3(tangent,-1./speed);
    Some((add3(scale3(dir,drag),scale3(n,radius*rate)),scale3(cross3(dir,n),rate)))
}

fn roller_axis(body: &SimulatedAssembly) -> Option<[f64; 3]> {
    let [x, y, z] = body.half_size;
    match body.shape {
        2 => Some(col0(&body.rot)),
        5 if x == z && y > x => Some(col1(&body.rot)),
        _ => None,
    }
}

// A supported roller can shift normal pressure along its axle, or
// across its entire end cap. Only transverse slip rolls a drum. Return
// the usual point response to the caller when pressure would leave the rim.
fn roller_traction(
    body:&SimulatedAssembly, face:summaries::Face, local:&ContactArm,
    tangent:[f64;3], impulse:f64, budget:f64,
) -> Option<([f64;3],[f64;3])> {
    if body.compound() || body.local_mesh.is_some() || impulse<=0. {
        return None;
    }
    let n = face.normal;
    let axle = roller_axis(body)?;
    let height = -dot3(local.arm,n);
    if height<=0. || len3(cross3(local.arm,n))>1e-6 { return None; }
    let cap = face.area>0.;
    let (balanced,rolling,extent) = if cap {
        if body.shape != 2 { return None; }
        let radius = body.half_size[1].min(body.half_size[2]);
        if len3(cross3(axle,n))>1e-7 || len3(cross3(body.ang_vel,n))>1e-7
            || face.area < std::f64::consts::PI*radius*radius*(1.-1e-6) { return None; }
        (scale3(tangent,-body.mass),[0.;3],radius)
    } else {
        let across = cross3(axle,n);
        if face.length<=1e-7 || dot3(axle,n).abs()>1e-7
            || dot3(across,body.ang_vel).abs()>1e-7 { return None; }
        let axial = scale3(axle,-dot3(tangent,axle)*body.mass);
        let roll = scale3(across,-dot3(tangent,across)/local.response(body,across));
        (axial,roll,0.5*face.length)
    };
    let request = add3(balanced,rolling);
    let scale = (budget/len3(request).max(1e-12)).min(1.);
    if height*len3(balanced)*scale > extent*impulse {
        if cap {
            let moment = (3.*extent*extent+4.*height*height)/12.;
            let (push,turn) = rim_tip(n,tangent,height,extent,moment,face.area,
                impulse/body.mass,budget/impulse)?;
            return Some((scale3(push,body.mass),scale3(turn,body.mass*moment)));
        } else {
            let moment = 1./(body.mass*dot3(n,body.spin(n)));
            let axial = 1./(body.mass*dot3(axle,body.spin(axle)));
            let (push,turn) = axle_tip(axle,n,tangent,height,moment,axial,-extent,extent,
                impulse/body.mass,budget/impulse)?;
            let torque = add3(scale3(turn,moment),scale3(axle,dot3(turn,axle)*(axial-moment)));
            return Some((scale3(push,body.mass),scale3(torque,body.mass)));
        }
    }
    Some((scale3(request,scale),cross3(local.arm,scale3(rolling,scale))))
}

enum SharedLoad {
    Independent,
    NormalOnly,
    Full,
}

// Coplanar feet may share the normal reaction even when they cannot
// share traction. Compare actual rebound speeds, not raw material IDs.
fn mesh_support_agreement(ctx: &world::WorldRef, body: &SimulatedAssembly,
    colliders: Colliders<'_>, surfaces: &[SurfaceProps], first: Patch, ties: &[Patch],
) -> Option<SharedLoad> {
    let normal = first.2.normal;
    if body.local_mesh.is_none() || first.2.area <= 0. { return None; }
    let surface = |member, index| {
        let material = if body.compound() {
            read_surface_props(ctx, solids(body).nth(member)?.0)
        } else { body.surface };
        Some(combine_surface_props(material, colliders.get(index).surface(surfaces)))
    };
    let props = surface(first.0, first.1)?;
    let motion = summaries::Motion::fixed(ctx, colliders.get(first.1));
    let speed = motion.at(first.2.point);
    let approach = dot3(sub3(speed, body.lin_vel), normal);
    let mut uniform = true;
    for &(member, index, face) in ties {
        if face.area <= 0. || dot3(face.normal, normal) < 1. - 1e-8
            || dot3(sub3(face.point, first.2.point), normal).abs() > 1e-6 { return None; }
        let other = surface(member, index)?;
        let next = summaries::Motion::fixed(ctx, colliders.get(index));
        let delta = sub3(next.at(first.2.point), speed);
        uniform &= other == props && next.angular == motion.angular && len3(delta) <= 1e-7;
        if !uniform && (dot3(delta, normal).abs() > 1e-7
            || len3(cross3(next.angular, normal)) > 1e-8
            || contact_restitution(approach, props.1) != contact_restitution(approach, other.1)) {
            return None;
        }
    }
    Some(if uniform { SharedLoad::Full } else { SharedLoad::NormalOnly })
}

// A mesh's contact centroid need not be below its mass center. Coplanar
// patches can share normal load across a gap, but not past the outer rim.
fn mesh_pressure_center(
    ctx: &world::WorldRef, body: &SimulatedAssembly, colliders: Colliders<'_>,
    first: Patch, ties: &[Patch], face: summaries::Face, center: [f64; 3],
) -> Option<[f64; 3]> {
    let n = face.normal;
    if face.area <= 0. || len3(cross3(body.ang_vel, n)) > 1e-8 { return None; }
    let motion = summaries::Motion::fixed(ctx, colliders.get(first.1));
    if len3(cross3(motion.angular, n)) > 1e-8 { return None; }
    let tile_at = |index, point| {
        let tile = colliders.get(index);
        let solid = precise::posed(ctx, &tile.id, tile.shape, tile.bounds)?;
        let target = colliders.scene.mesh(ctx, tile);
        if tile.shape & precise::MESH != 0 && target.is_none() { return None; }
        Some((solid, target, point))
    };
    if ties.iter().any(|p| p.0 != first.0) {
        let mut span = spin::SupportSpan::default();
        for &(member, index, patch) in std::iter::once(&first).chain(ties) {
            let (id, _, pose, _) = solids(body).nth(member)?;
            let source = body.local_geometry(ctx, id).map(|(_, mesh)| mesh);
            let (tile, target, point) = tile_at(index, patch.point)?;
            spin::extend_span(&mut span, &pose, center, n, source,
                std::iter::once((tile, target.as_deref(), point)));
            if span.balanced() { break; }
        }
        return span.balanced().then(|| add3(center, scale3(n, dot3(sub3(face.point, center), n))));
    }
    let (id, _, pose, _) = solids(body).nth(first.0)?;
    let mesh = body.local_geometry(ctx, id).map(|(_, m)| m);
    // Keep the common single-floor case on the stack.
    let primary = tile_at(first.1, first.2.point)?;
    let mut extra = Vec::with_capacity(ties.len());
    for &(_, index, patch) in ties { extra.push(tile_at(index, patch.point)?); }
    let balanced = spin::spans_center(&pose, center, n, mesh,
        std::iter::once(&primary).chain(&extra).map(|(tile, target, point)| (*tile, target.as_deref(), *point)));
    balanced.then(|| add3(center, scale3(n, dot3(sub3(face.point, center), n))))
}

pub(super) fn fixed_impulse(
    ctx: &world::WorldRef,
    body: &mut SimulatedAssembly,
    colliders: Colliders<'_>,
    surfaces: &[SurfaceProps],
    first: Patch,
    ties: &[Patch],
) -> f64 {
    let shared_points = !ties.is_empty() && !body.free_ball()
        && (point_contact(first.2) || ties.iter().any(|&(_, _, face)| point_contact(face)));
    let roller = |shape| shape == 2 || (shape == 5 && first.2.length > 1e-7);
    let roller_patch = !point_contact(first.2)
        && (roller(body.shape) || roller(colliders.get(first.1).shape & 7)
            || body.members.iter().any(|m| m.can_collide && roller(m.shape))
            || ties.iter().any(|&(_, i, _)| roller(colliders.get(i).shape & 7)));
    // A continuous roller contact split at tile boundaries has no
    // additional pressure points at the seams. Keep the rim solver for
    // gaps, overhangs, tipping, independent rollers and mixed materials.
    let uniform_line = if let Some(axis) = roller_axis(body).filter(|_| !body.compound()
        && !ties.is_empty() && first.2.length>1e-7 && first.2.area==0.) {
        let n = first.2.normal;
        let center = body.center();
        let mut spans = Vec::with_capacity(ties.len()+1);
        let aligned = std::iter::once(&first).chain(ties).all(|&(_,_,face)| {
            let r = sub3(face.point,center);
            let x = dot3(r,axis);
            spans.push((x-face.length*0.5,x+face.length*0.5));
            face.length>1e-7 && face.area==0. && dot3(face.normal,n)>1.-1e-8
                && len3(cross3(sub3(r,scale3(axis,x)),n))<1e-6
                && dot3(sub3(face.point,first.2.point),n).abs()<1e-6
        });
        spans.sort_unstable_by(|a,b|a.0.total_cmp(&b.0));
        let motion = summaries::Motion::fixed(ctx,colliders.get(first.1));
        aligned && dot3(axis,n).abs()<1e-7
            && dot3(cross3(axis,n),body.ang_vel).abs()<1e-8
            && dot3(cross3(axis,n),motion.angular).abs()<1e-8
            && (spans[0].0+spans.last().unwrap().1).abs()<1e-6
            && spans.windows(2).all(|s|(s[0].1-s[1].0).abs()<1e-6)
            && uniform_support(ctx,colliders,surfaces,first.0,first.1,first.2.point,
                ties.iter().map(|(member,index,face)|(*member,*index,face.length)))
    } else { false };
    if (shared_points || roller_patch) && !uniform_line
        && !body.horizontal_drive && body.local_mesh.is_none() && body.humanoid_id.is_none()
    {
        if let Some(e) = support_patch_impulse(ctx, body, colliders, surfaces, first, ties) {
            return e;
        }
    }
    let mut combined = first.2;
    for &(_, _, face) in ties {
        combined.merge_support(face);
    }
    let n = combined.normal;
    let weight = |face: summaries::Face| {
        if combined.area > 0. {
            face.area / combined.area
        } else if combined.length > 0. {
            face.length / combined.length
        } else {
            1. / (ties.len() + 1) as f64
        }
    };
    if body.shape != 0 || body.compound() {
        body.ensure_inertia(ctx);
    }
    let same_patch = uniform_line || !ties.is_empty() && first.2.area > 0. && uniform_support(
        ctx, colliders, surfaces, first.0, first.1, combined.point,
        ties.iter().map(|(member, index, face)| (*member, *index, face.area)),
    );
    let agreement = if same_patch || ties.is_empty() { SharedLoad::Full } else {
        mesh_support_agreement(ctx, body, colliders, surfaces, first, ties)
            .unwrap_or(SharedLoad::Independent)
    };
    let uniform = matches!(agreement, SharedLoad::Full);
    let mesh_patch = body.local_mesh.is_some() && !matches!(agreement, SharedLoad::Independent);
    if mesh_patch && len3(cross3(sub3(combined.point, body.center()), n)) >= 1e-7 {
        if let Some(point) = mesh_pressure_center(ctx, body, colliders, first, ties, combined, body.center()) {
            combined.point = point;
        }
    }
    let arm = ContactArm {
        arm: sub3(combined.point, body.center()),
        inverse: 1. / body.mass,
    };
    let response = arm.response(body, n);
    let mut restitution = 0.;
    let mut impulse = 0.;
    // Compute all normal loads before changing velocity. The merged centroid
    // keeps a balanced object from tipping on a seam between identical tiles.
    let mut extra = Vec::new();
    let mut primary = None;
    let (contact, rest) = if uniform {
        ((first.0, first.1, combined), &[][..])
    } else {
        (first, ties)
    };
    for (ordinal, index, face) in std::iter::once(contact).chain(rest.iter().copied()) {
        let col = colliders.get(index);
        let material = if body.compound() {
            let Some((id, _, _, _)) = solids(body).nth(ordinal) else {
                continue;
            };
            read_surface_props(ctx, id)
        } else {
            body.surface
        };
        let (mu, bounce) = combine_surface_props(material, col.surface(surfaces));
        let motion = summaries::Motion::fixed(ctx, col);
        let surface = motion.at(face.point);
        let approach = -dot3(sub3(arm.velocity(body), surface), n);
        let e = contact_restitution(approach, bounce);
        let share = weight(face);
        let load = share * approach.max(0.) * (1. + e) / response;
        restitution += share * e;
        impulse += load;
        if mu > 0. && load > 0. && !body.horizontal_drive {
            let row = (face, surface, mu * load, share, motion.angular);
            if primary.is_none() {
                primary = Some(row);
            } else {
                extra.push(row);
            }
        }
    }
    arm.push(body, scale3(n, impulse));
    if n[1] > 0.7 && restitution == 0. {
        body.grounded = true;
        body.floor_index = Some(first.1);
        body.other_supports = (!ties.is_empty()).then(|| {
            ties.iter()
                .map(|&(_, i, _)| colliders.get(i).id.clone())
                .collect()
        });
    }
    // Use one post-normal velocity for every patch. Applying drag in sequence
    // would let whichever belt was visited last dominate the result.
    let mut linear = [0.; 3];
    let mut angular = [0.; 3];
    for (face, surface, budget, share, spin) in primary.into_iter().chain(extra) {
        let area = face.area;
        let local = ContactArm {
            arm: sub3(face.point, body.center()),
            inverse: arm.inverse,
        };
        let slip = sub3(local.velocity(body), surface);
        let tangent = sub3(slip, scale3(n, dot3(slip, n)));
        let speed = len3(tangent);
        let mut drag = 0.;
        let roller = if share==1. && speed>1e-7 {
            roller_traction(body,face,&local,tangent,impulse,budget)
        } else { None };
        if let Some((push,turn)) = roller {
            if dot3(push,n)>1e-8*body.mass {
                body.grounded = false;
                body.floor_index = None;
                body.other_supports = None;
                body.lin_vel = add3(body.lin_vel,scale3(push,arm.inverse));
                body.ang_vel = add3(body.ang_vel,body.spin(turn));
                return restitution;
            }
            drag = len3(push);
            linear = add3(linear,push);
            angular = add3(angular,turn);
        } else if speed > 1e-7 {
            body.ensure_inertia(ctx);
            let axis = scale3(tangent, 1. / speed);
            // On a fully supported box the pressure center can shift to
            // balance the tipping moment of sliding friction. Only do so
            // while the resultant still passes through the contact face.
            let slide = (speed / arm.inverse).min(budget);
            let supported = (body.was_grounded || dot3(sub3(body.pos, body.step_start), n).abs() < 1e-6)
                && share == 1. && area > 0. && restitution == 0. && impulse > 0.
                && len3(cross3(local.arm, n)) < 1e-6
                && len3(cross3(body.ang_vel, n)) < 1e-7;
            // Friction on a rebounding face can tip its leading edge straight
            // back into the wall. Balance that moment within the actual patch
            // instead of treating it as a second impact with fresh restitution.
            let mesh_rebound = restitution > 0. && share == 1. && area > 0. && impulse > 0.
                && len3(cross3(local.arm, n)) < 1e-6
                && (mesh_patch || colliders.get(first.1).shape & precise::MESH != 0);
            let balanced = if (supported && mesh_patch) || mesh_rebound {
                // The drag impulse acts below the center. Its torque is
                // cancelled by moving pressure toward the leading edge,
                // but only if the clipped contacts surround that point.
                let shift = scale3(axis, -dot3(local.arm, n) * slide / impulse);
                mesh_pressure_center(ctx, body, colliders, first, ties, combined,
                    add3(body.center(), shift)).is_some()
            } else {
                supported && body.shape == 1 && !body.compound() && body.local_mesh.is_none() && {
                    let rot = transpose_mat(&body.rot);
                    let normal = mul_mat_vec(&rot, n);
                    let shift = mul_mat_vec(&rot, scale3(axis, len3(local.arm) * slide / impulse));
                    let face = (0..3).find(|&k| {
                        let u = (k + 1) % 3;
                        let v = (k + 2) % 3;
                        normal[k].abs() > 1. - 1e-8
                            && area >= 4. * body.half_size[u] * body.half_size[v] * (1. - 1e-6)
                    });
                    if let Some(k) = face {
                        let slip = mul_mat_vec(&rot, scale3(tangent, -1.));
                        if let Some((push, lift, tilt)) = edge_tip(
                            body.half_size, k, slip, impulse * arm.inverse, budget / impulse,
                        ).filter(|_| dot3(surface, n).abs() < 1e-7)
                        {
                            body.lin_vel = add3(body.lin_vel, add3(mul_mat_vec(&body.rot, push), scale3(n, lift)));
                            body.ang_vel = add3(body.ang_vel, cross3(mul_mat_vec(&body.rot, tilt), n));
                            body.grounded = false;
                            body.floor_index = None;
                            body.other_supports = None;
                            return restitution;
                        }
                        (0..3).all(|i| shift[i].abs() <= body.half_size[i])
                    } else { false }
                }
            };
            drag = if balanced { slide } else { (share * speed / local.response(body, axis)).min(budget) };
            let push = scale3(axis, -drag);
            linear = add3(linear, push);
            if !balanced {
                angular = add3(angular, cross3(local.arm, push));
            }
        }
        let rate = dot3(sub3(spin, body.ang_vel), n);
        if !point_contact(face) && rate.abs() > 1e-8 && drag < budget {
            let inverse = dot3(n, body.spin(n));
            if inverse > 0. {
                let cap = contact_twist_limit(face, budget, drag);
                angular = add3(angular, scale3(n, (share * rate / inverse).clamp(-cap, cap)));
            }
        }
    }
    body.lin_vel = add3(body.lin_vel, scale3(linear, arm.inverse));
    body.ang_vel = add3(body.ang_vel, body.spin(angular));
    restitution
}

pub(super) type Limits<'a> = Option<(Colliders<'a>, &'a CollisionFilter)>;

pub(super) fn remember_support(body: &mut SimulatedAssembly, id: &Arc<str>) {
    let old = body.other_supports.as_deref().unwrap_or_default();
    if !old.contains(id) {
        body.other_supports = Some(old.iter().chain(std::iter::once(id)).cloned().collect());
    }
}

// A positional correction is not a second impact. Clip the displacement
// against fixed geometry without applying friction or restitution again.
pub(super) fn clearance(
    ctx: &world::WorldRef, body: &mut SimulatedAssembly, dir: [f64; 3],
    distance: f64, colliders: Colliders<'_>, ignore: &CollisionFilter,
) -> f64 {
    clearance_face(ctx, body, dir, distance, colliders, ignore).0
}

pub(super) fn clearance_face(
    ctx: &world::WorldRef,
    body: &mut SimulatedAssembly,
    dir: [f64; 3],
    mut distance: f64,
    colliders: Colliders<'_>,
    ignore: &CollisionFilter,
) -> (f64, [f64; 3]) {
    let mut normal = [0.; 3];
    let mut blocker = None;
    'pieces: for (member, _, part, area) in solids(body) {
        let bounds = area.swept(scale3(dir, distance));
        let excluded = ignore.get(member);
        for (_, col) in colliders.nearby(bounds) {
            // Skip the supporting floor and tangent walls before casting.
            if !bounds.overlaps(&col.bounds, -1e-8) || !eligible(body, col, bounds, excluded) {
                continue;
            }
            if let Some((d, face, _)) =
                precise::fixed_cast(ctx, colliders.scene, body, member, &part, col, dir, distance)
            {
                if d < distance && dot3(dir, face.normal) < -1e-7 {
                    normal = face.normal;
                    blocker = Some(&col.id);
                    distance = d.max(0.);
                    if distance == 0. {
                        break 'pieces;
                    }
                }
            }
        }
    }
    // A resting stack may still be compressed. Reconsider its separation
    // if the obstacle moves away, even with touch events disabled.
    if let Some(id) = blocker {
        remember_support(body, id);
    }
    (distance, normal)
}

pub(super) fn resolve(
    ctx: &world::WorldRef,
    a: &mut SimulatedAssembly,
    b: &mut SimulatedAssembly,
    i: usize,
    j: usize,
    face: summaries::Face,
    depth: f64,
    limits: Limits<'_>,
) {
    let props = combine_surface_props(a.surface, b.surface);
    resolve_material(ctx, a, b, i, j, face, depth, Material::new(props), limits, None);
}

pub(super) struct Material {
    friction: f64,
    bounce: f64,
    extra_drag: f64,
    mixed_bounce: bool,
    mixed_friction: bool,
}

impl Material {
    pub(super) fn new((friction, bounce): (f64, f64)) -> Self {
        Self {
            friction,
            bounce,
            extra_drag: friction * bounce,
            mixed_bounce: false,
            mixed_friction: false,
        }
    }

    pub(super) fn blend(&mut self, other: Self, share: f64) {
        self.mixed_bounce |= other.mixed_bounce || self.bounce != other.bounce;
        self.mixed_friction |= other.mixed_friction || self.friction != other.friction;
        self.friction += share * (other.friction - self.friction);
        self.bounce += share * (other.bounce - self.bounce);
        self.extra_drag += share * (other.extra_drag - self.extra_drag);
    }
    fn response(&self, speed: f64) -> (f64, f64) {
        // Each patch contributes friction in proportion to its own normal impulse.
        if contact_restitution(speed, self.bounce) > 0. {
            (
                (self.friction + self.extra_drag) / (1. + self.bounce),
                self.bounce,
            )
        } else {
            (self.friction, 0.)
        }
    }
}

// Convex clipped polygons are disjoint if an edge of either polygon
// separates their projections. A shared seam counts as continuous.
fn separated_patches(a: &[[f64; 3]], b: &[[f64; 3]], n: [f64; 3]) -> bool {
    let separates = |p: &[[f64; 3]], q: &[[f64; 3]]| {
        p.iter().zip(p.iter().cycle().skip(1)).enumerate().any(|(i, (&u, &v))| {
            let edge = sub3(v, u);
            // Collinear, disjoint contact segments also separate along
            // their length, not just perpendicular to their edges.
            let axis = if p.len() == 2 && i == 1 { edge } else { cross3(n, edge) };
            let margin = len3(axis) * 2e-6;
            let span = |points: &[[f64; 3]]| points.iter().fold(
                (f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &point| {
                    let d = dot3(point, axis);
                    (lo.min(d), hi.max(d))
                });
            let (lo, hi) = span(p);
            let (other_lo, other_hi) = span(q);
            hi + margin < other_lo || other_hi + margin < lo
        })
    };
    separates(a, b) || separates(b, a)
}

type Footprint = (f64, f64, Vec<[f64; 3]>);

// Adjacent panels share a seam and cannot impose different velocities
// on the same point. Use the blended material there in both solvers.
fn record_footprint(
    footprints: &mut Vec<Footprint>, speed: f64, friction: f64,
    points: Vec<[f64; 3]>, n: [f64; 3],
) -> bool {
    if footprints.iter().any(|(target, mu, polygon)| {
        ((speed - target).abs() > 1e-7 || friction != *mu)
            && !separated_patches(&points, polygon, n)
    }) { return false; }
    footprints.push((speed, friction, points));
    true
}

// Clip the real surfaces at the common contact plane. In the simultaneous
// solver each member is still half the penetration away from that plane.
fn mesh_pair_points(
    ctx: &world::WorldRef, (a,i): (&SimulatedAssembly, usize),
    (b,j): (&SimulatedAssembly, usize), face: summaries::Face, half: [f64;3],
    mut emit: impl FnMut([f64;3]),
) -> Option<bool> {
    let left = a.local_geometry(ctx, a.contact_id(i).0).map(|(_,m)| m);
    let right = b.local_geometry(ctx, b.contact_id(j).0).map(|(_,m)| m);
    if left.is_none() && right.is_none() { return None; }
    let mut p = precise::piece(a,i);
    let mut q = precise::piece(b,j);
    p.position = add3(p.position, half);
    q.position = sub3(q.position, half);
    let mut found = false;
    if let Some(target) = right {
        let inv = transpose_mat(&q.rotation);
        let origin = mul_mat_vec(&inv, sub3(face.point,q.position));
        let n = mul_mat_vec(&inv,face.normal);
        spin::support_points(&precise::relative_to(&q,&p), origin, n, left, &q, Some(target),
            origin, |arm| {
                found = true;
                emit(add3(face.point,mul_mat_vec(&q.rotation,arm)));
            });
    } else {
        spin::support_points(&p, face.point, face.normal, left, &q, None, face.point, |arm| {
            found = true;
            emit(add3(face.point, arm));
        });
    }
    Some(found)
}

// A centroid impulse cannot reverse relative tilt: one side of the
// shared face may be closing while the other is already separating.
fn resolve_patch_edges(
    ctx: &world::WorldRef, a: &mut SimulatedAssembly, b: &mut SimulatedAssembly,
    face: summaries::Face, material: &Material, inverse: [f64; 2],
    impact: Option<&compound::Impact>,
) -> bool {
    let n = face.normal;
    struct Edge {
        friction: f64,
        left: ContactArm,
        right: ContactArm,
        target: f64,
        gain: f64,
        normal: f64,
        drag: [f64; 3],
    }
    let mut edges = Vec::with_capacity(4);
    a.ensure_inertia(ctx);
    b.ensure_inertia(ctx);
    let offset = sub3(a.center(), b.center());
    let straight = len3(cross3(sub3(a.ang_vel, b.ang_vel), n)) <= 1e-8;
    let mut footprints = Vec::new();
    let mut centers = Vec::new();
    let mut add_patch = |i, j, props: &Material, patch: summaries::Face| {
        let p = precise::piece(a, i);
        let q = precise::piece(b, j);
        let mut points = Vec::new();
        let contact = |arm| {
            let left = ContactArm { arm, inverse: inverse[0] };
            let right = ContactArm { arm: add3(offset, arm), inverse: inverse[1] };
            let approach = dot3(sub3(right.velocity(b), left.velocity(a)), n).max(0.);
            let gain = 1. / (left.response(a, n) + right.response(b, n));
            let (friction, bounce) = props.response(approach);
            Edge { left, right, gain, friction, target: approach * bounce,
                normal: 0., drag: [0.; 3] }
        };
        let mut emit = |arm| {
            if straight { points.push(arm); }
            edges.push(contact(arm));
        };
        let center = impact.map(|hit| hit.relative_point(patch));
        let point = center.map_or(patch.point, |arm| add3(a.center(), arm));
        let corrected = summaries::Face { point, ..patch };
        if let Some(valid) = mesh_pair_points(ctx, (a,i), (b,j), corrected, [0.;3],
            |p| emit(sub3(p,a.center()))) {
            if !valid { return false; }
        } else if let Some(ends) = barrel_ends(&p, &q, corrected) {
            for end in ends { emit(sub3(end, a.center())); }
        } else if p.shape == 2 || q.shape == 2 {
            if !drum::boundary(&p, &q, corrected, sub3(a.ang_vel, b.ang_vel),
                |point| emit(sub3(point, a.center()))) { return false; }
        } else if !poly::face_points(a.center(), n, &p, &q, emit)
        { return false; }
        if straight {
            let edge = edges.last().unwrap();
            if !record_footprint(&mut footprints, edge.target, edge.friction, points, n) {
                return false;
            }
            if let Some(arm) = center { centers.push(contact(arm)); }
        }
        true
    };
    if let Some(hit) = impact {
        for (i, j, face) in hit.patches() {
            if face.area <= 0. && face.length <= 1e-7 { continue; }
            let props = compound::MemberContact::material(ctx, a, b, i, j);
            if !add_patch(i, j, &props, face) { return false; }
        }
        if edges.is_empty() { return false; }
        if straight && edges.iter().all(|e| (e.target - edges[0].target).abs() <= 1e-7) {
            // With a common normal target, distribute sliding traction
            // at patch centroids. A vertex solve otherwise assigns more
            // pressure to whichever corners it visits first.
            if !material.mixed_friction { return false; }
            edges = centers;
        }
        edges.sort_unstable_by(|a,b| a.left.arm.partial_cmp(&b.left.arm).unwrap_or(std::cmp::Ordering::Equal));
        edges.dedup_by(|a,b| a.left.arm == b.left.arm && a.target == b.target && a.friction == b.friction);
    } else if !add_patch(0, 0, material, face) { return false; }
    // Closely spaced rim points can exchange pressure slowly when the
    // two ends of a welded assembly have different rebound targets.
    let iterations = if material.mixed_bounce && edges.len() > 8 { 192 } else { 64 };
    for _ in 0..iterations {
        let mut largest = 0_f64;
        for e in &mut edges {
            let relative = sub3(e.left.velocity(a), e.right.velocity(b));
            let change = ((e.target - dot3(relative, n)) * e.gain).max(-e.normal);
            e.normal += change;
            e.left.push(a, scale3(n, change));
            e.right.push(b, scale3(n, -change));
            largest = largest.max(change.abs());
            if e.friction <= 0. { continue; }
            let slip = sub3(e.left.velocity(a), e.right.velocity(b));
            let tangent = sub3(slip, scale3(n, dot3(slip, n)));
            let mut drag = e.drag;
            if len3(tangent) > 1e-10 {
                let dir = normalize3(tangent);
                let gain = 1. / (e.left.response(a, dir) + e.right.response(b, dir));
                drag = sub3(drag, scale3(tangent, gain));
            }
            let cap = e.friction * e.normal;
            if len3(drag) > cap { drag = scale3(drag, cap / len3(drag)); }
            let delta = sub3(drag, e.drag);
            e.left.push(a, delta);
            e.right.push(b, scale3(delta, -1.));
            e.drag = drag;
            largest = largest.max(len3(delta));
        }
        if largest * (inverse[0] + inverse[1]) < 1e-9 { break; }
    }
    true
}

pub(super) fn resolve_material(
    ctx: &world::WorldRef,
    a: &mut SimulatedAssembly,
    b: &mut SimulatedAssembly,
    i: usize,
    j: usize,
    face: summaries::Face,
    depth: f64,
    material: Material,
    limits: Limits<'_>,
    impact: Option<&compound::Impact>,
) {
    let n = face.normal;
    let support_a = a.grounded && n[1] < -0.99999;
    let support_b = b.grounded && n[1] > 0.99999;
    if support_a {
        b.grounded = true;
        b.resting_on = Some((i, None));
    } else if support_b {
        a.grounded = true;
        a.resting_on = Some((j, None));
    }
    let half = scale3(n, depth * 0.5);
    // Wedge centers are offset even without an initial angular velocity.
    if a.shape >= 3 {
        a.ensure_inertia(ctx);
    }
    if b.shape >= 3 {
        b.ensure_inertia(ctx);
    }
    let left = ContactArm {
        arm: sub3(sub3(face.point, half), a.center()),
        inverse: if support_a { 0. } else { 1. / a.mass },
    };
    let right = ContactArm {
        arm: sub3(add3(face.point, half), b.center()),
        inverse: if support_b { 0. } else { 1. / b.mass },
    };
    let correction = depth / (left.inverse + right.inverse);
    let mut da = correction * left.inverse;
    let mut db = correction * right.inverse;
    if let Some((fixed, ignore)) = limits.filter(|(c, _)| depth > 1e-6 && !c.is_empty()) {
        // Give a blocked body's share to its neighbor, but never push
        // either through a wall if the pair cannot fit in the gap.
        let opposite = scale3(n, -1.);
        let available = if support_a { 0. } else { clearance(ctx, a, n, da, fixed, ignore) };
        if support_b {
            da = available;
        } else if support_a || available < da {
            if !support_a && a.grounded && b.grounded {
                remember_support(b, &a.root_id);
            }
            da = available;
            db = clearance(ctx, b, opposite, depth - da, fixed, ignore);
        } else {
            let room = clearance(ctx, b, opposite, db, fixed, ignore);
            if room < db {
                if a.grounded && b.grounded {
                    remember_support(a, &b.root_id);
                }
                db = room;
                da = clearance(ctx, a, n, depth - db, fixed, ignore);
            }
        }
    }
    a.pos = add3(a.pos, scale3(n, da));
    b.pos = sub3(b.pos, scale3(n, db));
    if !support_a && !support_b {
        a.shifted_by_contact |= da > 1e-4;
        b.shifted_by_contact |= db > 1e-4;
    }
    let vn = dot3(sub3(left.velocity(a), right.velocity(b)), n);
    let patch = if impact.is_some() {
        face.area > 0. || face.length > 1e-7
    } else if a.compound() || b.compound() {
        false
    } else if a.shape == 2 || b.shape == 2 || matches!((a.shape, b.shape), (1, 5) | (5, 1 | 5)) {
        face.area > 0. || face.length > 1e-7
    } else {
        face.area > 0. && ((a.shape == 1 && b.shape == 1) || poly::pair(a, b))
    };
    if patch
        && (len3(cross3(sub3(a.ang_vel, b.ang_vel), n)) > 1e-8
            || (impact.is_some() && (material.mixed_bounce || material.mixed_friction) && vn < 0.))
        && resolve_patch_edges(ctx, a, b, summaries::Face { point: add3(a.center(), left.arm), ..face },
            &material, [left.inverse, right.inverse], impact)
    { return; }
    if vn >= 0. {
        return;
    }
    a.ensure_inertia(ctx);
    b.ensure_inertia(ctx);
    let (friction, restitution) = material.response(-vn);
    let impulse = -(1. + restitution) * vn / (left.response(a, n) + right.response(b, n));
    left.push(a, scale3(n, impulse));
    right.push(b, scale3(n, -impulse));
    if friction <= 0. {
        return;
    }
    let relative = sub3(left.velocity(a), right.velocity(b));
    let tangent = sub3(relative, scale3(n, dot3(relative, n)));
    let speed = len3(tangent);
    let mut drag = 0.;
    if speed > 1e-6 {
        let dir = scale3(tangent, 1. / speed);
        drag =
            (speed / (left.response(a, dir) + right.response(b, dir))).min(friction * impulse);
        left.push(a, scale3(dir, -drag));
        right.push(b, scale3(dir, drag));
    }
    if !point_contact(face) {
        transfer_twist(a, b, face, friction * impulse, drag, 0., support_a, support_b);
    }
}
