//! Welded non-character bodies take one impulse as an assembly, but
//! their solid geometry is the union of the collidable members. Transform
//! each shape once per substep, relative to the moving root, so overlap
//! corrections do not invalidate the cache. No scratch for loose parts.
use super::*;

#[test]
fn crossed_mesh_edges_separate_along_their_common_normal() {
    let bar = geometry::FixedGeometry::from_hulls(vec![(0..8).map(|i| [
        if i & 1 == 0 { -4. } else { 4. },
        if i & 2 == 0 { -0.5 } else { 0.5 },
        if i & 4 == 0 { -0.5 } else { 0.5 },
    ]).collect()]);
    let fixed = geometry::PosedPrimitive {
        position:[0.;3], rotation:IDENTITY_ROT, size:[8.,1.,1.], shape:1,
    };
    let n = [0.,-0.6,0.8];
    // Both bars project to a half-width of 0.7 on the edge cross product.
    for offset in [1.2,1.4,1.5] {
        let tilted = geometry::PosedPrimitive {
            position:scale3(n,offset), rotation:[0.,0.8,0.6,0.8,-0.36,0.48,0.6,0.48,-0.64], ..fixed
        };
        for (a,b,sign) in [(&tilted,&fixed,1.),(&fixed,&tilted,-1.)] {
            let hit = mesh_pair_contact(a,b,&bar,&bar);
            if offset >= 1.4 {
                assert!(hit.is_none_or(|(_,depth)| depth <= 1e-7));
                continue;
            }
            let (face,depth) = hit.expect("missing edge contact");
            assert!((depth-0.2).abs()<1e-6, "wrong edge separation {depth}");
            assert!(len3(sub3(face.normal,scale3(n,sign)))<1e-6);
            assert!(len3(sub3(face.point,[-0.1,-0.44,0.42]))<1e-5, "{:?}", face.point);
        }
    }
}

#[test]
fn moving_mesh_pair_uses_shorter_rotated_face_in_either_order() {
    let cube = || geometry::FixedGeometry::from_hulls(vec![(0..8).map(|i| [
        if i & 1 == 0 { -1. } else { 1. },
        if i & 2 == 0 { -1. } else { 1. },
        if i & 4 == 0 { -1. } else { 1. },
    ]).collect()]);
    let (left,right) = (cube(),cube());
    let fixed = geometry::PosedPrimitive {
        position:[10.,12.,5.], rotation:IDENTITY_ROT, size:[2.;3], shape:1,
    };
    let tilted = geometry::PosedPrimitive {
        position:[11.6,13.2,5.], rotation:[0.8,-0.6,0.,0.6,0.8,0.,0.,0.,1.], ..fixed
    };
    // Along (0.8,0.6,0), the projected radii are 1 and 1.4, centers 2 apart.
    for (a,b,sign) in [(&tilted,&fixed,1.),(&fixed,&tilted,-1.)] {
        let (face,depth) = mesh_pair_contact(a,b,&left,&right).unwrap();
        assert!((depth-0.4).abs()<1e-6, "wrong separation {depth}");
        assert!(len3(sub3(face.normal,scale3([0.8,0.6,0.],sign)))<1e-6);
        assert!((face.point[0]-10.84).abs()<2e-6 && (face.point[1]-12.88).abs()<2e-6);
    }
}

#[test]
fn moving_mesh_pair_uses_actual_overlap_and_world_patch_midpoint() {
    let cube = |x: f64, r: f64| (0..8).map(|i| [
        x + if i & 1 == 0 { -r } else { r },
        if i & 2 == 0 { -r } else { r },
        if i & 4 == 0 { -r } else { r },
    ]).collect::<Vec<_>>();
    let left = geometry::FixedGeometry::from_hulls(vec![cube(0.2,0.4)]);
    let right = geometry::FixedGeometry::from_hulls(vec![cube(0.,1.)]);
    let q = geometry::PosedPrimitive {
        position:[10.,12.,5.], rotation:[0.,-1.,0.,1.,0.,0.,0.,0.,1.], size:[2.;3], shape:1,
    };
    let p = geometry::PosedPrimitive { position:[9.7,12.6,5.], size:[1.2;3], ..q };
    for (a,b,ma,mb,sign) in [(&p,&q,&left,&right,1.),(&q,&p,&right,&left,-1.)] {
        let (face,depth) = mesh_pair_contact(a,b,ma,mb).expect("missing deep mesh pair");
        assert!((depth-0.6).abs()<1e-6,"{depth}");
        assert!((face.area-0.64).abs()<1e-6);
        assert!(len3(sub3(face.point,[9.7,12.7,5.]))<1e-6,"{:?}",face.point);
        assert!(len3(sub3(face.normal,[0.,sign,0.]))<1e-6);
    }
    let gap = geometry::FixedGeometry::from_hulls(vec![cube(-2.,1.),cube(2.,1.)]);
    let centered = geometry::PosedPrimitive { position:[10.,11.8,5.], ..p };
    assert!(mesh_pair_contact(&centered,&q,&left,&gap).is_none());
}

fn mesh_pair_contact(
    a: &geometry::PosedPrimitive, b: &geometry::PosedPrimitive,
    source: &geometry::FixedGeometry, target: &geometry::FixedGeometry,
) -> Option<(summaries::Face, f64)> {
    let relative = precise::relative_to(b,a);
    let (mut face,depth) = spin::mesh_pair_contact(&relative,source,target)?;
    let mid = sub3(face.point, scale3(face.normal, depth * 0.5));
    face.point = add3(b.position, mul_mat_vec(&b.rotation,mid));
    face.normal = mul_mat_vec(&b.rotation,face.normal);
    Some((face,depth))
}

fn mesh_contact(
    primitive: &geometry::PosedPrimitive,
    part: &geometry::PosedPrimitive,
    mesh: &geometry::FixedGeometry,
    flip: bool,
) -> Option<(summaries::Face, f64)> {
    let relative = precise::relative_to(part, primitive);
    if primitive.shape != 0 {
        let (mut face, depth) = precise::overlap_face(&relative, mesh)?;
        // The fixed solver returns the point on the mesh. Moving pairs
        // use the midpoint of the uncorrected surfaces for both arms.
        let mid = sub3(face.point, scale3(face.normal, depth * 0.5));
        face.point = add3(part.position, mul_mat_vec(&part.rotation, mid));
        face.normal = mul_mat_vec(&part.rotation, face.normal);
        if flip {
            face.normal = scale3(face.normal, -1.);
        }
        return Some((face, depth));
    }
    let (local, depth) = mesh.ball_contact(&relative)?;
    let normal = mul_mat_vec(&part.rotation, local);
    let diameter = primitive.size[0]
        .min(primitive.size[1])
        .min(primitive.size[2]);
    let point = add3(primitive.position, scale3(normal, (depth - diameter) * 0.5));
    Some((
        summaries::Face {
            point,
            normal: if flip { scale3(normal, -1.) } else { normal },
            area: 0.,
            length: 0.,
        },
        depth,
    ))
}

#[derive(Default)]
pub(super) struct Shapes {
    ranges: Vec<Option<Range>>,
    pieces: Vec<Piece>,
}

#[derive(Clone, Copy)]
pub(super) struct Landing {
    pub shared_fall: bool,
    // Zero for center, then the four floor corners. Keep the winning
    // endpoint probe distinct from the earlier swept impact point.
    pub probe: u8,
    pub bounds: Aabb3,
    pub member: usize,
    pub depth: f64,
    pub time: f64,
    // Foot-ray intersection in the deck's end-of-step frame. The vertical
    // support probe below is at a different point on a moving slope.
    pub point: [f64; 3],
    pub normal: [f64; 3],
}

#[derive(Clone, Copy)]
pub(super) struct BodyHit {
    rotating: Option<([f64; 3], [f64; 3])>,
    pub time: f64,
    sphere_y: f64,
    arc_bend: f64,
    normal: [f64; 3],
    depth: f64,
    member: usize,
}

#[derive(Clone, Copy, Default)]
pub(super) struct PushBlock {
    offset: [f64; 3],
    lost_velocity: [f64; 3],
}

impl PushBlock {
    // A panel still pressing into the walker adds inertia along its own
    // normal. Project in that mass metric so the pair keeps its momentum
    // tangent to the fixed face, even for a glancing impact.
    pub(super) fn apply(&self, rider: &mut SimulatedAssembly) {
        rider.pos = sub3(rider.pos, self.offset);
        rider.lin_vel = sub3(rider.lin_vel, self.lost_velocity);
    }
}

fn shared_fall(object: &SimulatedAssembly) -> bool {
    !object.grounded && !spin::traced(object) && (object.lin_vel[1] - object.freefall_y).abs() < 1e-7
}

impl BodyHit {
    fn relative_arm(
        rider: &SimulatedAssembly, object: &SimulatedAssembly, point: [f64; 3], time: f64, substep: f64,
    ) -> [f64; 3] {
        let travel = sub3(sub3(rider.pos, rider.step_start), sub3(object.pos, object.step_start));
        let mut arm = sub3(sub3(point, object.center()), scale3(travel, 1. - time));
        if shared_fall(object) && rider.walk.as_ref().is_some_and(|w| w.gravity_arc()) {
            arm[1] += ((rider.lin_vel[1] - object.lin_vel[1]) * substep - travel[1]) * time;
        }
        arm
    }

    // Each panel responds independently to the shared change in walker
    // velocity. Eliminate panel impulses to solve just the two horizontal
    // components, regardless of the number of simultaneous contacts.
    pub(super) fn coupled_side_impulses(
        hits: &[(usize, Self)], order: &[usize], bodies: &mut [SimulatedAssembly],
        r: usize, ctx: &world::WorldRef, impulses: &mut Vec<(f64, f64)>, substep: f64,
    ) -> bool {
        impulses.clear();
        let mass = bodies[r].mass;
        let (mut xx, mut zz, mut xz) = (mass, mass, 0.);
        let (mut x, mut z) = (0., 0.);
        for &(rank, hit) in hits {
            let [rider, body] = bodies.get_disjoint_mut([r, order[rank]]).unwrap();
            if hit.normal[1].abs() > 1e-6 || hit.rotating.is_some() || body.ang_vel != [0.; 3] {
                return false;
            }
            let closing = dot3(sub3(body.lin_vel, rider.lin_vel), hit.normal);
            if closing <= 0. { return false; }
            let center = [rider.pos[0], hit.sphere_y, rider.pos[2]];
            let arm = Self::relative_arm(rider, body, center, hit.time, substep);
            let torque = cross3(arm, hit.normal);
            if dot3(torque, torque) > 1e-16 { body.ensure_inertia(ctx); }
            let weight = 1. / (1. / body.mass + dot3(torque, body.spin(torque)).max(0.));
            impulses.push((0., weight));
            let [nx, _, nz] = hit.normal;
            xx += weight * nx * nx;
            zz += weight * nz * nz;
            xz += weight * nx * nz;
            x += weight * nx * closing;
            z += weight * nz * closing;
        }
        // Panels can push but not pull. Keep inactive weights negative in
        // scratch storage so a later change can bring a panel back into
        // contact. Bound retries for ill-conditioned or cycling sets.
        for _ in 0..=hits.len().min(16) {
            let det = xx * zz - xz * xz;
            if det <= 0. { return false; }
            let delta = [(x * zz - z * xz) / det, 0., (z * xx - x * xz) / det];
            let mut changed = false;
            for (&(rank, hit), (_, weight)) in hits.iter().zip(impulses.iter_mut()) {
                let relative = sub3(bodies[order[rank]].lin_vel, bodies[r].lin_vel);
                let closing = dot3(relative, hit.normal);
                let residual = closing - dot3(delta, hit.normal);
                if !residual.is_finite() { return false; }
                if (*weight > 0. && residual < 0.) || (*weight < 0. && residual > 1e-10) {
                    changed = true;
                    *weight = -*weight;
                    let [nx, _, nz] = hit.normal;
                    xx += *weight * nx * nx;
                    zz += *weight * nz * nz;
                    xz += *weight * nx * nz;
                    x += *weight * nx * closing;
                    z += *weight * nz * closing;
                }
            }
            if changed { continue; }
            for (&(rank, hit), (j, weight)) in hits.iter().zip(impulses.iter_mut()) {
                let relative = sub3(bodies[order[rank]].lin_vel, bodies[r].lin_vel);
                *j = weight.max(0.) * dot3(sub3(relative, delta), hit.normal).max(0.);
                if !j.is_finite() { return false; }
            }
            return true;
        }
        false
    }

    // Opposing pushes may cancel before the walker reaches a wall. Cast
    // along the net displacement, then slide the remainder along each face.
    pub(super) fn blocked_push(
        hits: &[(usize, Self)], impulses: &[(f64, f64)], rider: &mut SimulatedAssembly,
        limits: Option<(&world::WorldRef, Colliders<'_>, &CollisionFilter)>,
        contacts: &mut BTreeSet<(String, String)>, substep: f64,
    ) -> PushBlock {
        let Some(limits) = limits else { return PushBlock::default() };
        let mut push = [0.; 3];
        let mut velocity = rider.lin_vel;
        for ((_, hit), &(j, _)) in hits.iter().zip(impulses) {
            let dv = scale3(hit.normal, j / rider.mass);
            velocity = add3(velocity, dv);
            push = add3(push, scale3(dv, substep * (1. - hit.time)));
        }
        Self::slide_push(rider, limits, contacts, push, velocity,
            hits.iter().zip(impulses).filter_map(|((_, hit), &(j, weight))|
                (j > 0.).then_some((hit.normal, weight))))
    }

    fn slide_push(
        rider: &mut SimulatedAssembly, (ctx, cols, filter): (&world::WorldRef, Colliders<'_>, &CollisionFilter),
        contacts: &mut BTreeSet<(String, String)>, push: [f64; 3], velocity: [f64; 3],
        drives: impl Iterator<Item=([f64; 3], f64)> + Clone,
    ) -> PushBlock {
        let mut blocked = PushBlock::default();
        let origin = rider.pos;
        let mut remaining = push;
        let mut first = [0.; 3];
        for index in 0..=2 {
            let distance = dot3(remaining, remaining).sqrt();
            if distance <= 1e-7 { break; }
            let dir = scale3(remaining, 1. / distance);
            let (room, body_face) = round::clearance_face(ctx, rider, dir, distance, cols, filter);
            let (room, head_face) = physics_walk::head_clearance(ctx, rider, cols, filter, dir, room, contacts);
            if distance - room <= 1e-7 { break; }
            let [x, _, z] = head_face.unwrap_or(body_face);
            let len = (x*x + z*z).sqrt();
            if len <= 1e-9 { break; }
            let plane = [x / len, 0., z / len];
            rider.pos = add3(rider.pos, scale3(dir, room));
            let rest = scale3(dir, distance - room);
            // The wall fixes the normal component. Solve the remaining
            // tangent component using only panels that press into the rider.
            let tangent = [-plane[2], 0., plane[0]];
            let mut response = plane;
            for _ in 0..16 {
                let (mut cross, mut mass) = (0., rider.mass);
                for (axis, weight) in drives.clone() {
                    if dot3(axis, response) >= 0. { continue; }
                    let t = dot3(axis, tangent);
                    cross += weight * t * dot3(axis, plane);
                    mass += weight * t * t;
                }
                let next = sub3(plane, scale3(tangent, cross / mass));
                if next == response { break; }
                response = next;
            }
            let lost = scale3(response, dot3(rest, plane).min(0.));
            remaining = sub3(rest, lost);
            // Two independent horizontal constraints leave no sliding
            // direction if the second projection re-enters the first.
            if index == 2 || dot3(remaining, first) < -1e-9 {
                blocked.offset = add3(blocked.offset, rest);
                blocked.lost_velocity = [velocity[0], 0., velocity[2]];
                break;
            }
            if index == 0 { first = plane; }
            let incoming = sub3(velocity, blocked.lost_velocity);
            blocked.lost_velocity = add3(blocked.lost_velocity, scale3(response, dot3(incoming, plane).min(0.)));
            blocked.offset = add3(blocked.offset, lost);
        }
        rider.pos = origin;
        blocked
    }

    pub(super) fn resolve(
        self, rider: &mut SimulatedAssembly, object: &mut SimulatedAssembly,
        rider_index: usize, contacts: &mut BTreeSet<(String, String)>,
        limits: Option<(&world::WorldRef, Colliders<'_>, &CollisionFilter)>,
        frame: Option<&mut summaries::Frame>,
        substep: f64,
        coupled: Option<(f64, &PushBlock)>,
    ) {
        let Self { normal, depth, member, time, sphere_y, rotating, arc_bend } = self;
        let (id, touch) = object.contact_id(member);
        let (_, radius) = physics_walk::head_sphere(rider);
        let center = [rider.pos[0], sphere_y, rider.pos[2]];
        let point = sub3(center, scale3(normal, radius));
        if let Some(frame) = frame {
            frame.swept_pair(rider, object, &rider.root_id, id, time, summaries::Face {
                point, normal, area: 0., length: 0.,
            }, rotating.map(|(_, velocity)| velocity), shared_fall(object)
                && rider.walk.as_ref().is_some_and(|w| w.gravity_arc()));
        }
        if touch && rider.can_touch { insert_ordered_pair(contacts, &rider.root_id, id); }
        if matches!(coupled, Some((0., _))) { return; }
        // A translating part can acquire spin on its first side impact. Rewind
        // both centers before separation changes the lever arm.
        let (arm, surface) = rotating.unwrap_or_else(|| {
            // A flat panel supported by a grounded walker uses the resting
            // constraint below. Reapplying a point torque each gravity step
            // breaks that support into repeated detachments.
            if rider.grounded && normal[1] < -0.9999 {
                return ([0.; 3], object.lin_vel);
            }
            let arm = Self::relative_arm(rider, object, point, time, substep);
            (arm, add3(object.lin_vel, cross3(object.ang_vel, arm)))
        });
        // A grounded walker can move sideways but not down through its floor.
        let mut response = scale3(normal, 1. / rider.mass);
        if rider.grounded { response[1] = 0.; }
        let inverse = 1. / object.mass + dot3(normal, response);
        let push = scale3(normal, -1. / object.mass);
        let ballistic = arc_bend != 0. && substep > 0.;
        let mut incoming = rider.lin_vel;
        if ballistic {
            incoming[1] -= 2. * arc_bend * (1. - time) / substep;
        }
        let speed = dot3(sub3(incoming, surface), normal);
        let torque = cross3(arm, normal);
        if speed < 0. && dot3(torque, torque) > 1e-16 {
            if let Some((ctx, _, _)) = limits { object.ensure_inertia(ctx); }
        }
        let split = rotating.is_some() && speed < 0. && time < 1.
            && spin::split_walker_flight(object, time * substep, substep);
        let spin = object.spin(torque);
        let effective = inverse + dot3(torque, spin).max(0.);
        // A straight flight was integrated through the contact. Only the
        // remaining interval picks up the new linear and angular velocities.
        // Keep any initial penetration correction independent of the impulse.
        let remaining = if split || (ballistic && speed < 0.) {
            substep * (1. - time)
        } else if rotating.is_none() && object.ang_vel == [0.; 3]
            && speed < 0. && effective > inverse {
            (substep * (1. - time)).min(depth / -speed)
        } else { 0. };
        let impulse = coupled.map_or(-speed / effective, |(j, _)| j);
        let separation = if coupled.is_some() {
            impulse * substep * (1. - time)
        } else if split || ballistic {
            (-speed).max(0.) * remaining / effective
        } else {
            (depth + speed * remaining) / inverse - speed * remaining / effective
        };
        let movement = scale3(response, separation);
        let single = if coupled.is_none() && normal[1].abs() < 1e-6 && separation > 0. {
            let weight = 1. / (1. / object.mass + dot3(torque, spin).max(0.));
            let drive = (speed < 0.).then_some((normal, weight));
            let velocity = add3(rider.lin_vel, scale3(response, impulse.max(0.)));
            limits.map(|room| Self::slide_push(rider, room, contacts, movement, velocity, drive.into_iter()))
        } else { None };
        let obstruction = coupled.map(|(_, block)| block).or(single.as_ref());
        let blocked = obstruction.map_or(0., |b| dot3(normal, b.offset).max(0.));
        rider.pos = add3(rider.pos, movement);
        object.pos = add3(object.pos, sub3(scale3(push, separation), scale3(normal, blocked)));
        if speed < 0. {
            object.ang_vel = sub3(object.ang_vel, scale3(spin, impulse));
            rider.lin_vel = add3(rider.lin_vel, scale3(response, impulse));
            object.lin_vel = add3(object.lin_vel, scale3(push, impulse));
            if remaining > 0. {
                let start = substep - remaining;
                let endpoint = object.pos;
                object.pos = sub3(endpoint, scale3(object.lin_vel, remaining));
                if !split {
                    // Later walkers need both the straight approach and
                    // the new arc, even with CanTouch disabled.
                    object.walk_target = true;
                    spin::waypoint(object, start);
                }
                spin::record(object, start, remaining, false);
                object.pos = endpoint;
                integrate_rotation(object, remaining);
                object.step_extents = world_extents(&object.rot, object.collision_half());
            }
        }
        if let Some(block) = single { block.apply(rider); }
        if blocked > 1e-7 {
            let excess = coupled.map_or_else(|| dot3(normal, sub3(object.lin_vel, rider.lin_vel)),
                |(_, block)| dot3(normal, block.lost_velocity));
            object.lin_vel = sub3(object.lin_vel, scale3(normal, excess.max(0.)));
        }
        if rider.grounded && normal[1] < -0.9999 {
            object.grounded = true;
            object.resting_on = Some((rider_index, None));
        }
    }
}

struct Range {
    area: Aabb3,
    first: usize,
    end: usize,
}

#[derive(Clone, Copy)]
struct Piece {
    bounds: Aabb3,
    index: usize,
}

impl Aabb3 {
    fn offset(self, by: [f64; 3]) -> Self {
        Self {
            min: add3(self.min, by),
            max: add3(self.max, by),
        }
    }
}

impl SimulatedAssembly {
    pub(super) fn compound(&self) -> bool {
        self.humanoid_id.is_none() && !self.members.is_empty()
    }

    pub(super) fn support_id(&self, member: Option<usize>) -> &Arc<str> {
        match member {
            Some(i) if self.compound() => &self.members[i].id,
            _ => &self.root_id,
        }
    }

    pub(super) fn contact_surface(&self, ctx: &world::WorldRef, index: usize) -> SurfaceProps {
        if self.compound() {
            read_surface_props(ctx, &self.members[index].id)
        } else {
            self.surface
        }
    }

    pub(super) fn contact_id(&self, part: usize) -> (&str, bool) {
        if self.compound() {
            let m = &self.members[part];
            (&m.id, m.can_touch)
        } else {
            (&self.root_id, self.can_touch)
        }
    }
}

impl MemberInit {
    fn relative_box(&self, rot: [f64; 9]) -> Aabb3 {
        let center = mul_mat_vec(&rot, self.rel_pos);
        let orientation = mul_mat(&rot, &self.rel_rot);
        let extents = world_extents(&orientation, self.half_size.map(|v| v.max(0.05)));
        Aabb3::from_center_extents(center, extents)
    }
}
impl Shapes {
    pub(super) fn present(&self) -> bool {
        !self.pieces.is_empty()
    }

    pub(super) fn prepare(&mut self, bodies: &[SimulatedAssembly]) {
        self.ranges.clear();
        self.pieces.clear();
        for (id, body) in bodies.iter().enumerate() {
            if !body.can_collide || !body.compound() {
                continue;
            }
            let first = self.pieces.len();
            for (index, m) in body
                .members
                .iter()
                .enumerate()
                .filter(|(_, m)| m.can_collide)
            {
                self.pieces.push(Piece {
                    bounds: m.relative_box(body.rot),
                    index,
                });
            }
            if let Some((head, rest)) = self.pieces[first..].split_first() {
                let mut area = head.bounds;
                for m in rest {
                    area.include(m.bounds);
                }
                if self.ranges.is_empty() {
                    self.ranges.resize_with(bodies.len(), || None);
                }
                self.ranges[id] = Some(Range {
                    area,
                    first,
                    end: self.pieces.len(),
                });
            }
        }
    }
    // Only the rotating assembly's cached relative boxes change at an event.
    pub(super) fn refresh(&mut self, id: usize, body: &SimulatedAssembly) {
        let Some(range) = self.ranges.get_mut(id).and_then(Option::as_mut) else {
            return;
        };
        let pieces = &mut self.pieces[range.first..range.end];
        for p in pieces.iter_mut() {
            p.bounds = body.members[p.index].relative_box(body.rot);
        }
        range.area = pieces[0].bounds;
        for p in &pieces[1..] {
            range.area.include(p.bounds);
        }
    }

    #[inline]
    pub(super) fn bounds(&self, id: usize, body: &SimulatedAssembly) -> Aabb3 {
        match self.ranges.get(id).and_then(Option::as_ref) {
            None => {
                let mut bounds = body.contact_bounds();
                if body.walk.is_some() {
                    let (center, radius) = physics_walk::head_sphere(body);
                    bounds.include(Aabb3::from_center_extents(center, [radius; 3]));
                }
                bounds
            }
            Some(range) => range.area.offset(body.pos),
        }
    }

    fn pieces(&self, id: usize, body: &SimulatedAssembly) -> impl Iterator<Item = Piece> + '_ {
        let range = self.ranges.get(id).and_then(Option::as_ref);
        let loose = range.is_none().then(|| Piece {
            index: 0,
            bounds: body.contact_bounds(),
        });
        let pos = body.pos;
        let list = range.map_or(&[][..], |r| &self.pieces[r.first..r.end]);
        loose.into_iter().chain(list.iter().map(move |p| Piece {
            index: p.index,
            bounds: p.bounds.offset(pos),
        }))
    }

    // A deck can cross the entire hip clearance in a single substep.
    // Cast the same footprint as the floor probe in the deck's frame.
    pub(super) fn landing(
        &self, ctx: &world::WorldRef, rider: &SimulatedAssembly, deck: &SimulatedAssembly, index: usize,
        ignore: &CollisionFilter, substep: f64,
    ) -> Option<Landing> {
        let walk = rider.walk.as_ref()?;
        let shared_fall = walk.gravity_arc() && shared_fall(deck) && substep > 0.;
        let half = rider.collision_half();
        let mut end = rider.pos;
        end[1] -= half[1] + rider.foot_clearance;
        // Back up along the relative trajectory, not just vertically. A
        // vertical-only margin skews the ray when the deck moves sideways.
        let travel = sub3(sub3(rider.pos, rider.step_start), sub3(deck.pos, deck.step_start));
        // Rigid bodies advance using the end velocity, whereas a walker
        // integrates the parabola. For shared gravity, cast from the real
        // initial gap at constant relative velocity. Keep the actual final
        // gap for penetration correction, not the extrapolated one.
        let mut relative = travel;
        if shared_fall { relative[1] = (rider.lin_vel[1] - deck.lin_vel[1]) * substep; }
        let dy = relative[1];
        if dy >= -TOUCH_MARGIN { return None; }
        let margin = scale3(relative, TOUCH_MARGIN / -dy);
        let delta = add3(relative, margin);
        let start = sub3(sub3(end, travel), margin);
        let path = Aabb3::from_center_extents(start, [half[0], 0., half[2]]).swept(delta);
        if !path.overlaps(&self.bounds(index, deck), TOUCH_MARGIN) { return None; }
        let length = len3(delta);
        let dir = scale3(delta, 1. / length);
        let slope = walk.params.max_slope_cos;
        let bend = if shared_fall { 0. } else { walk.arc_bend };
        let mut linear = travel;
        linear[1] -= bend;
        let mut best = None;
        for p in self.pieces(index, deck) {
            if !path.overlaps(&p.bounds, TOUCH_MARGIN)
                || assembly_ignores_part(rider, deck.contact_id(p.index).0, ignore) { continue; }
            let pose = precise::piece(deck, p.index);
            let mesh = deck.local_geometry(ctx, deck.contact_id(p.index).0).map(|(_, mesh)| mesh);
            physics_walk::moving_shapes(pose, mesh, path, |c| {
                for (ray, (x,z)) in std::iter::once((0.,0.)).chain(crate::humanoid_motion::floor_corners(half)).enumerate() {
                    let offset = [x,0.,z];
                    let (time, point, n) = if bend != 0. {
                        let origin = add3(sub3(end, travel), offset);
                        if let Some((time, hit)) = crate::collision_world::CollisionWorld::moving_foot(
                            &c, origin, linear, bend, slope,
                        ) {
                            (time, hit.position, hit.normal)
                        } else {
                            // Retain the initial overlap tolerance for resting feet.
                            let Some((distance, n)) = c.raycast(add3(start, offset), dir, length) else { continue };
                            if distance * -dir[1] > TOUCH_MARGIN { continue; }
                            (0., add3(add3(start, offset), scale3(dir, distance)), n)
                        }
                    } else {
                        let Some((distance, n)) = c.raycast(add3(start, offset), dir, length) else { continue };
                        let time = ((distance / length * -delta[1] - TOUCH_MARGIN) / -dy).clamp(0., 1.);
                        (time, add3(add3(start, offset), scale3(dir, distance)), n)
                    };
                    if n[1] < slope { continue; }
                    // The contact must still be under the rider at the endpoint.
                    let origin = [end[0]+x, start[1], end[2]+z];
                    let probe = TOUCH_MARGIN - travel[1];
                    let Some((t, normal)) = c.raycast(origin, [0.,-1.,0.], probe) else { continue };
                    let depth = probe - t;
                    if normal[1] < slope || depth <= 0. { continue; }
                    // Equal-height panels of one welded deck can cover different
                    // rays. Match the standing probe order across the whole deck,
                    // not just within each member.
                    let probe_index = ray as u8;
                    if best.is_none_or(|old: Landing| {
                        if (time - old.time).abs() <= 1e-8 && (depth - old.depth).abs() <= 1e-7 {
                            probe_index < old.probe
                        } else {
                            time < old.time || (time == old.time && depth > old.depth)
                        }
                    }) {
                        let mut bounds = p.bounds;
                        bounds.max[1] = end[1] + depth;
                        best = Some(Landing { bounds, member: p.index, depth, time, point, normal: n, shared_fall, probe: probe_index });
                    }
                    // A valid center support takes precedence on this piece.
                    // Otherwise the first corner in probe order may be downhill
                    // from another one that the rider crossed earlier.
                    if x == 0. && z == 0. { break; }
                }
            });
        }
        best
    }

    // Sweep the controller's capsule in the other body's frame.
    pub(super) fn moving_body_hit(
        &self, ctx: &world::WorldRef, rider: &SimulatedAssembly, object: &SimulatedAssembly,
        object_index: usize, ignore: &CollisionFilter, substep: f64,
    ) -> Option<BodyHit> {
        self.body_hit_since(ctx, rider, object, object_index, ignore, 0., substep)
    }

    pub(super) fn body_hit_since(
        &self, ctx: &world::WorldRef, rider: &SimulatedAssembly, object: &SimulatedAssembly,
        object_index: usize, ignore: &CollisionFilter, since: f64, substep: f64,
    ) -> Option<BodyHit> {
        let (center, radius) = physics_walk::head_sphere(rider);
        // Trace the head relative to the object's final frame. A thin panel
        // may have crossed the entire sphere before the endpoint check.
        let displacement = sub3(sub3(rider.pos, rider.step_start), sub3(object.pos, object.step_start));
        let relative = scale3(displacement, 1. - since);
        let sideways = relative[0].abs().max(relative[2].abs()) > TOUCH_MARGIN;
        let sweep = relative[1] > 1e-7 || sideways;
        let mut area = Aabb3::from_center_extents(center, [radius; 3]);
        if sideways { area.min[1] = rider.pos[1] - rider.collision_half()[1]; }
        if sweep { area = area.swept(scale3(relative, -1.)); }
        // Gravity cancels in the relative frame when both bodies fall
        // freely. A driven roof, on the other hand, can hold its speed.
        let walk = rider.walk.as_ref()?;
        let free = walk.gravity_arc() && shared_fall(object) && substep > 0.;
        let mut head_end = center;
        let mut head_path = relative;
        if free {
            let rise = (rider.lin_vel[1] - object.lin_vel[1]) * substep;
            head_end[1] += rise - displacement[1];
            head_path[1] = rise * (1. - since);
            let mut capsule = Aabb3::from_center_extents(head_end, [radius; 3]);
            if sideways { capsule.min[1] = rider.pos[1] - rider.collision_half()[1] + rise - displacement[1]; }
            area.include(capsule.swept(scale3(head_path, -1.)));
        }
        let bend = if free { 0. } else { walk.arc_bend };
        let mut start = sub3(center, relative);
        start[1] -= bend * since * (1. - since);
        let curve = bend * (1. - since).powi(2);
        let mut linear = sub3(center, start);
        linear[1] -= curve;
        if curve < 0. && linear[1] > 0. {
            let peak = (-linear[1] / (2. * curve)).min(1.);
            area.max[1] = area.max[1].max(start[1] + radius + peak * (linear[1] + curve * peak));
        } else if curve > 0. {
            let low = (-linear[1] / (2. * curve)).clamp(0., 1.);
            let height = if sideways { center[1] - rider.pos[1] + rider.collision_half()[1] } else { radius };
            area.min[1] = area.min[1].min(start[1] - height + low * (linear[1] + curve * low));
        }
        if spin::traced(object) && object.walk_target {
            let bottom = rider.pos[1] - rider.collision_half()[1] + radius;
            let height = (center[1] - bottom).max(0.);
            let mut path = Aabb3::from_center_extents(center, [radius; 3]);
            path.min[1] = bottom - radius;
            path = path.swept(sub3(rider.step_start, rider.pos));
            let mut earliest = None;
            for (index, m) in object.parts().enumerate() {
                if !m.can_collide || assembly_ignores_part(rider, m.id, ignore)
                    || !spin::sensor_bounds(object, m).is_some_and(|a| a.overlaps(&path, 0.)) { continue; }
                let mesh = object.local_geometry(ctx, m.id).map(|(_, mesh)| mesh);
                if let Some(hit) = spin::walker_impact(object, m, rider, mesh, radius, height, since) {
                    if earliest.is_none_or(|old: BodyHit| hit.fraction < old.time) {
                        earliest = Some(BodyHit {
                            time: hit.fraction, normal: hit.normal, depth: hit.depth,
                            member: index, sphere_y: hit.height, arc_bend: 0., rotating: Some((hit.arm, hit.velocity)),
                        });
                    }
                }
            }
            if earliest.is_some() { return earliest; }
        }
        if !area.overlaps(&self.bounds(object_index, object), 0.) { return None; }
        let head_length = if sweep || free { len3(head_path) } else { 0. };
        let mut best = None;
        for piece in self.pieces(object_index, object) {
            if !piece.bounds.overlaps(&area, 0.) { continue; }
            let (id, _) = object.contact_id(piece.index);
            if assembly_ignores_part(rider, id, ignore) { continue; }
            let pose = precise::piece(object, piece.index);
            let mesh = object.local_geometry(ctx, id).map(|(_, mesh)| mesh);
            physics_walk::moving_shapes(pose, mesh, area, |c| {
                if sideways && curve != 0. && !spin::traced(object) {
                    let bottom = rider.pos[1] - rider.collision_half()[1] + radius;
                    let height = (center[1] - bottom).max(0.);
                    let mut origin = start;
                    origin[1] -= height;
                    if let Some((t, normal, y)) = c.arc_side(origin, height, linear, curve, radius) {
                        let time = since + (1. - since) * t;
                        if best.is_none_or(|old: BodyHit| time < old.time) {
                            let sphere_y = y + relative[1] * (1. - t);
                            let depth = -dot3(relative, normal) * (1. - t);
                            best = Some(BodyHit { time, normal, depth, member: piece.index, sphere_y, arc_bend: 0., rotating: None });
                        }
                        // A supporting vertical plane separates the entire
                        // capsule from this piece before the side impact.
                        return;
                    }
                } else if sideways {
                    let dir = scale3(head_path, 1. / head_length);
                    let bottom = rider.pos[1] - rider.collision_half()[1] + radius;
                    let height = (center[1] - bottom).max(0.);
                    let mut start = sub3(head_end, head_path);
                    start[1] -= height;
                    if let Some((distance, normal, y)) = c.capsule_impact(start, height, dir, radius, head_length) {
                        if normal[1].abs() <= 1e-6 {
                            let time = since + (1. - since) * (distance / head_length);
                            let depth = (head_length - distance).max(0.) * -dot3(dir, normal);
                            if best.is_none_or(|old: BodyHit| time < old.time) {
                                // swept_pair expects the endpoint frame, before it
                                // rewinds both bodies to the contact fraction.
                                let sphere_y = center[1] + (y - start[1]) - height;
                                best = Some(BodyHit { time, normal, depth, member: piece.index, sphere_y, arc_bend: 0., rotating: None });
                            }
                        }
                    }
                }
                if curve != 0. && !spin::traced(object) {
                    if let Some((t, hit)) = crate::collision_world::CollisionWorld::moving_head(&c, start, linear, curve, radius) {
                        let time = since + (1. - since) * t;
                        if best.is_none_or(|old: BodyHit| time < old.time) {
                            let sphere_y = center[1] - bend * time * (1. - time);
                            best = Some(BodyHit { time, normal: hit.normal, depth: 0., member: piece.index, sphere_y, arc_bend: bend, rotating: None });
                        }
                        return;
                    }
                }
                // The rigid body advanced at its final velocity, the head at
                // its average velocity. Only the start gap and closing speed
                // determine impact; retain the integrated gap for separation.
                let swept = if head_length > 1e-7 {
                    let dir = scale3(head_path, 1. / head_length);
                    c.head_impact(sub3(head_end, head_path), dir, radius, head_length)
                        .map(|(distance, normal)| {
                            let time = since + (1. - since) * (distance / head_length);
                            let depth = (head_length - distance).max(0.) * -dot3(dir, normal)
                                + (head_end[1] - center[1]) * normal[1];
                            (time, normal, depth.max(0.))
                        })
                } else { None };
                let Some((time, normal, depth)) = swept.or_else(||
                    c.sphere_contact(head_end, radius)
                        .map(|(n,d)| (1.,n,d))) else { return };
                if normal[1] >= -1e-6 { return; }
                if best.is_none_or(|old: BodyHit| time < old.time || (time == old.time && depth > old.depth)) {
                    best = Some(BodyHit { time, normal, depth, member: piece.index, sphere_y: center[1], arc_bend: 0., rotating: None });
                }
            });
        }
        best
    }

    pub(super) fn narrow(
        &self,
        ctx: &world::WorldRef,
        i: usize,
        a: &SimulatedAssembly,
        j: usize,
        b: &SimulatedAssembly,
        ignored: &CollisionFilter,
        contacts: &mut BTreeSet<(String, String)>,
        mut summaries: Option<&mut summaries::Frame>,
    ) -> Option<Contact> {
        let ba = self.bounds(i, a);
        let bb = self.bounds(j, b);
        if !ba.overlaps(&bb, 0.) {
            return None;
        }
        let mut best: Option<Contact> = None;
        let mut deepest = 0.;
        let mut best_probe = None;
        for left in self.pieces(i, a) {
            if !left.bounds.overlaps(&bb, 0.) {
                continue;
            }
            let (aid, touch_a) = a.contact_id(left.index);
            for right in self.pieces(j, b) {
                let (mut x, mut y) = (left.bounds, right.bounds);
                let mut depth = f64::INFINITY;
                for axis in 0..3 {
                    depth = depth.min(x.max[axis].min(y.max[axis]) - x.min[axis].max(y.min[axis]));
                    if depth <= 0. {
                        break;
                    }
                }
                if depth <= 0. {
                    continue;
                }
                let (bid, touch_b) = b.contact_id(right.index);
                if !ignored.is_empty() && ignored.get(aid).is_some_and(|set| set.contains(bid)) {
                    continue;
                }
                let exact = a.humanoid_id.is_none() && b.humanoid_id.is_none();
                let face = if exact {
                    let p = precise::piece(a, left.index);
                    let q = precise::piece(b, right.index);
                    let ma = a.local_geometry(ctx, aid);
                    let mb = b.local_geometry(ctx, bid);
                    // A touching inner surface has zero depth even when the
                    // enclosing boxes deeply intersect. Never turn a missing
                    // primitive contact into an outer-box correction.
                    let surface = if let (Some((_, left)), Some((_, right))) = (ma, mb) {
                        mesh_pair_contact(&p, &q, left, right)
                    } else if let Some((_, mesh)) = ma {
                        mesh_contact(&q, &p, mesh, true)
                    } else if let Some((_, mesh)) = mb {
                        mesh_contact(&p, &q, mesh, false)
                    } else {
                        round::member_contact(&p, &q, sub3(a.lin_vel, b.lin_vel))
                    };
                    let Some((face, d)) = surface else {
                        continue;
                    };
                    if d <= 0. {
                        continue;
                    }
                    depth = d;
                    face
                } else {
                    let mesh = if a.walk.is_some() && b.humanoid_id.is_none() {
                        b.local_geometry(ctx, bid).map(|(_, m)| (m, precise::piece(b, right.index), false))
                    } else if b.walk.is_some() && a.humanoid_id.is_none() {
                        a.local_geometry(ctx, aid).map(|(_, m)| (m, precise::piece(a, left.index), true))
                    } else { None };
                    if let Some((mesh, pose, flip)) = mesh {
                        // A remote tower or panel can make the mesh bounds
                        // enclose the whole character. Resolve against the
                        // actual surface, in either assembly order.
                        let (walker, obstacle) = if flip { (y, &mut x) } else { (x, &mut y) };
                        let volume = geometry::PosedPrimitive {
                            position: scale3(add3(walker.min, walker.max), 0.5),
                            size: sub3(walker.max, walker.min),
                            rotation: IDENTITY_ROT,
                            shape: 1,
                        };
                        let Some((face, penetration)) = mesh_contact(&volume, &pose, mesh, flip) else { continue };
                        let normal = if flip { scale3(face.normal, -1.) } else { face.normal };
                        let axis = (0..3).max_by(|&i,&j| normal[i].abs().total_cmp(&normal[j].abs())).unwrap();
                        // The character solver corrects along one world axis.
                        let shift = penetration / normal[axis].abs();
                        if normal[axis] > 0. {
                            obstacle.max[axis] = walker.min[axis] + shift;
                        } else {
                            obstacle.min[axis] = walker.max[axis] - shift;
                        }
                        depth = (0..3).map(|k| x.max[k].min(y.max[k]) - x.min[k].max(y.min[k]))
                            .fold(f64::INFINITY, f64::min);
                        if depth <= 0. { continue; }
                        face
                    } else {
                        if !precise::pair(ctx, a, left.index, b, right.index) { continue; }
                        summaries::Face::nearest(x, y)
                    }
                };
                if touch_a && touch_b {
                    insert_ordered_pair(contacts, aid, bid);
                }
                if let Some(frame) = summaries.as_deref_mut() {
                    frame.pair(
                        aid,
                        bid,
                        summaries::Motion::of(a),
                        summaries::Motion::of(b),
                        face,
                    );
                }
                // A shared face spanning two hull pieces produces one
                // impulse, but touch events still name each hit piece.
                if exact && (depth - deepest).abs() < 1e-7 {
                    if let Some(Contact::Members(hit)) = &mut best {
                        if hit.merge(ctx, a, b, left.index, right.index, face) {
                            continue;
                        }
                    }
                }
                // A resting overlap may bypass the swept landing query.
                // Rank coplanar supports in the standing probe order.
                let coplanar = (depth - deepest).abs() <= 1e-7;
                let probe = if exact || (depth < deepest && !coplanar) || depth != x.max[1].min(y.max[1]) - x.min[1].max(y.min[1]) {
                    None
                } else if b.humanoid_id.is_none() && x.min[1] > y.min[1] {
                    resting_probe(ctx, a, b, right.index)
                } else if a.humanoid_id.is_none() && y.min[1] > x.min[1] {
                    resting_probe(ctx, b, a, left.index)
                } else { None };
                let prefer = if coplanar && (probe.is_some() || best_probe.is_some()) {
                    probe.unwrap_or(u8::MAX) < best_probe.unwrap_or(u8::MAX)
                } else { depth > deepest };
                if prefer {
                    best_probe = probe;
                    best = Some(if exact {
                        Contact::Members(MemberContact::new(
                            ctx,
                            a,
                            b,
                            left.index,
                            right.index,
                            face,
                            depth,
                        ))
                    } else {
                        Contact::Character(x, y, left.index, right.index, probe.unwrap_or(0))
                    });
                    deepest = depth;
                }
            }
        }
        best
    }
}

pub(super) fn resting_probe(ctx: &world::WorldRef, rider: &SimulatedAssembly, deck: &SimulatedAssembly, member: usize) -> Option<u8> {
    let slope = rider.walk.as_ref()?.params.max_slope_cos;
    let pose = precise::piece(deck, member);
    let mesh = deck.local_geometry(ctx, deck.contact_id(member).0).map(|(_, mesh)| mesh);
    let half = rider.collision_half();
    let reach = half[1] + rider.foot_clearance + TOUCH_MARGIN;
    let mut best = None;
    physics_walk::moving_shapes(pose, mesh, rider.contact_bounds(), |c| {
        for ray in 0..best.unwrap_or(5) {
            let origin = crate::humanoid_motion::Floor::probe_point(ray, rider.pos, half, rider.pos[1]);
            if c.raycast(origin, [0.,-1.,0.], reach).is_some_and(|(_, n)| n[1] >= slope) {
                best = Some(ray);
                break;
            }
        }
    });
    best
}

pub(super) enum Contact {
    Character(Aabb3, Aabb3, usize, usize, u8),
    Members(MemberContact),
}

pub(super) struct MemberContact {
    face: summaries::Face,
    depth: f64,
    material: round::Material,
}

impl MemberContact {
    pub(super) fn material(
        ctx: &world::WorldRef,
        a: &SimulatedAssembly,
        b: &SimulatedAssembly,
        left: usize,
        right: usize,
    ) -> round::Material {
        round::Material::new(combine_surface_props(
            a.contact_surface(ctx, left), b.contact_surface(ctx, right)))
    }

    fn new(
        ctx: &world::WorldRef,
        a: &SimulatedAssembly,
        b: &SimulatedAssembly,
        left: usize,
        right: usize,
        face: summaries::Face,
        depth: f64,
    ) -> Self {
        Self {
            face,
            depth,
            material: Self::material(ctx, a, b, left, right),
        }
    }

    fn merge(
        &mut self,
        ctx: &world::WorldRef,
        a: &SimulatedAssembly,
        b: &SimulatedAssembly,
        left: usize,
        right: usize,
        face: summaries::Face,
    ) -> bool {
        let area = self.face.area > 0. && face.area > 0.;
        if !self.face.merge_support(face) {
            return false;
        }
        let share = if area {
            face.area / self.face.area
        } else {
            face.length / self.face.length
        };
        self.material
            .blend(Self::material(ctx, a, b, left, right), share);
        true
    }

    pub(super) fn resolve(
        self,
        ctx: &world::WorldRef,
        a: &mut SimulatedAssembly,
        b: &mut SimulatedAssembly,
        i: usize,
        j: usize,
        limits: round::Limits<'_>,
    ) {
        round::resolve_material(ctx, a, b, i, j, self.face, self.depth, self.material, limits, None);
    }
}

pub(super) struct Impact {
    pub(super) time: f64,
    depth: f64,
    left: usize,
    right: usize,
    face: summaries::Face,
    tied: Vec<(usize, usize, summaries::Face)>,
    delta: [f64; 3],
    origin: [f64; 3],
}

impl Impact {
    pub(super) fn relative_point(&self, face: summaries::Face) -> [f64; 3] {
        // The recorded point bisects the penetration in B's translating
        // frame. Recover A's surface before either center is corrected.
        let midpoint = sub3(sub3(face.point, self.origin), self.delta);
        sub3(midpoint, scale3(face.normal, self.depth * 0.5))
    }

    pub(super) fn patches(&self) -> impl Iterator<Item = (usize, usize, summaries::Face)> + '_ {
        std::iter::once((self.left, self.right, self.face)).chain(self.tied.iter().copied())
    }

    pub(super) fn apply(
        self,
        ctx: &world::WorldRef,
        a: &mut SimulatedAssembly,
        b: &mut SimulatedAssembly,
        i: usize,
        j: usize,
        contacts: &mut BTreeSet<(String, String)>,
        frame: Option<&mut summaries::Frame>,
        flight: f64,
        limits: round::Limits<'_>,
    ) {
        if let Some((face, depth, material)) = self.prepare(ctx, a, b) {
            self.report(a, b, contacts, frame, flight);
            round::resolve_material(ctx, a, b, i, j, face, depth, material, limits, Some(&self));
        }
    }

    pub(super) fn prepare(
        &self,
        ctx: &world::WorldRef,
        a: &SimulatedAssembly,
        b: &SimulatedAssembly,
    ) -> Option<(summaries::Face, f64, round::Material)> {
        if len3(sub3(sub3(a.center(), b.center()), self.delta)) > 1e-6 {
            return None;
        }
        let shift = sub3(b.center(), self.origin);
        let mut face = self.face;
        face.point = add3(face.point, shift);
        let mut hit = MemberContact::new(ctx, a, b, self.left, self.right, face, self.depth);
        for &(left, right, mut patch) in &self.tied {
            patch.point = add3(patch.point, shift);
            hit.merge(ctx, a, b, left, right, patch);
        }
        Some((hit.face, hit.depth, hit.material))
    }

    pub(super) fn report(
        &self,
        a: &SimulatedAssembly,
        b: &SimulatedAssembly,
        contacts: &mut BTreeSet<(String, String)>,
        mut frame: Option<&mut summaries::Frame>,
        flight: f64,
    ) {
        let shift = sub3(b.center(), self.origin);
        for (left, right, mut patch) in self
            .tied
            .iter()
            .copied()
            .chain(std::iter::once((self.left, self.right, self.face)))
        {
            patch.point = add3(patch.point, shift);
            let (aid, at) = a.contact_id(left);
            let (bid, bt) = b.contact_id(right);
            if at && bt {
                insert_ordered_pair(contacts, aid, bid);
            }
            if let Some(frame) = frame.as_deref_mut() {
                frame.moving_sweep(
                    aid,
                    bid,
                    summaries::Motion::of(a),
                    summaries::Motion::of(b),
                    patch,
                    flight,
                );
            }
        }
    }
}

// Cast in the target's translating frame, then move the contact point
// back into the world only after both flights have reached impact.
fn cast_pair(
    a: &geometry::PosedPrimitive,
    b: &geometry::PosedPrimitive,
    v: [f64; 3],
    speed: f64,
    limit: f64,
) -> Option<(f64, summaries::Face)> {
    if matches!(a.shape, 1 | 3 | 4) && matches!(b.shape, 1 | 3 | 4) {
        let (t, face, depth) = poly::members(a, b, v, limit)?;
        return (depth <= 1e-6 && dot3(v, face.normal) < -1e-8).then_some((t, face));
    }
    let dir = scale3(v, 1. / speed);
    let (d, point, normal) = if a.shape == 0 || b.shape == 0 {
        let (ball, target, sign) = if a.shape == 0 {
            (a, b, 1.)
        } else {
            (b, a, -1.)
        };
        let [x, y, z] = ball.size;
        let r = x.min(y).min(z) * 0.5;
        let (d, n, depth) =
            round::cast_sphere(ball.position, r, target, scale3(dir, sign), speed * limit)?;
        if depth > 1e-6 {
            return None;
        }
        let center = if sign > 0. {
            add3(a.position, scale3(dir, d))
        } else {
            b.position
        };
        (d, sub3(center, scale3(n, r)), scale3(n, sign))
    } else {
        a.sweep_direction(b, dir, speed * limit).ok()??
    };
    if d > speed * limit || dot3(dir, normal) >= -1e-8 {
        return None;
    }
    // The convex sweep reports a single witness. Recover the actual
    // segment or disc at entry before merging simultaneous member hits.
    if a.shape == 2 || b.shape == 2 || matches!((a.shape, b.shape), (5, 1 | 5) | (1, 5)) {
        let mut moved = *a;
        moved.position = add3(a.position, scale3(dir, d));
        if let Some((face, depth)) = round::member_contact(&moved, b, v) {
            if depth.abs() <= 1e-6 && (face.length > 1e-7 || face.area > 0.)
                && dot3(dir, face.normal) < -1e-8
            {
                return Some((d / speed, face));
            }
        }
    }
    Some((
        d / speed,
        summaries::Face {
            point,
            normal,
            area: 0.,
            length: 0.,
        },
    ))
}

impl Shapes {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn impact(
        &self,
        ctx: &world::WorldRef,
        i: usize,
        a: &SimulatedAssembly,
        j: usize,
        b: &SimulatedAssembly,
        ignore: &CollisionFilter,
        mut limit: f64,
        rotating: [bool; 2],
    ) -> Option<Impact> {
        let angular = rotating[0] || rotating[1];
        let v = sub3(a.lin_vel, b.lin_vel);
        let speed = len3(v);
        if !angular && speed < 1e-9 {
            return None;
        }
        let mut best: Option<Impact> = None;
        let target = if rotating[1] {
            spin::bounds(b, limit)
        } else {
            self.bounds(j, b).swept(scale3(b.lin_vel, limit))
        };
        for left in self.pieces(i, a) {
            let path = if rotating[0] {
                spin::member_bounds(a, precise::piece(a, left.index), limit)
            } else {
                left.bounds.swept(scale3(a.lin_vel, limit))
            };
            if !path.overlaps(&target, 1e-7) {
                continue;
            }
            let excluded = ignore.get(a.contact_id(left.index).0);
            let moving = precise::piece(a, left.index);
            for right in self.pieces(j, b) {
                let other = if rotating[1] {
                    spin::member_bounds(b, precise::piece(b, right.index), limit)
                } else {
                    right.bounds.swept(scale3(b.lin_vel, limit))
                };
                if !path.overlaps(&other, 1e-7)
                    || excluded.is_some_and(|ids| ids.contains(b.contact_id(right.index).0))
                {
                    continue;
                }
                // A swept entry may be in the past. Use the actual contact
                // midpoint and depth at the initial pose for closing members.
                let target_piece = precise::piece(b, right.index);
                let closing = |face: &summaries::Face| {
                    let velocity = |body: &SimulatedAssembly| {
                        add3(
                            body.lin_vel,
                            cross3(body.ang_vel, sub3(face.point, body.center())),
                        )
                    };
                    dot3(sub3(velocity(a), velocity(b)), face.normal) < -1e-7
                };
                let left_mesh = a.local_geometry(ctx, a.contact_id(left.index).0);
                let right_mesh = b.local_geometry(ctx, b.contact_id(right.index).0);
                let initial = if left.bounds.overlaps(&right.bounds, 0.) {
                    match (left_mesh, right_mesh) {
                        (None, None) => round::member_contact(&moving, &target_piece, v),
                        (Some((_, m)), None) => mesh_contact(&target_piece, &moving, m, true),
                        (None, Some((_, m))) => mesh_contact(&moving, &target_piece, m, false),
                        (Some((_, left)), Some((_, right))) =>
                            mesh_pair_contact(&moving, &target_piece, left, right),
                    }
                    // A separating contact must not suppress the rest of
                    // the rotation: another face may swing back into it.
                    .filter(|(face, depth)| *depth > 0. && closing(face))
                    .map(|(face, depth)| (0., face, depth))
                } else {
                    None
                };
                let Some((time, face, depth)) = initial.or_else(|| {
                    if let (Some((_, mesh)), Some((_, target))) = (left_mesh, right_mesh) {
                        if !angular {
                            let pose = precise::relative_to(&target_piece, &moving);
                            let dir = mul_mat_vec(
                                &transpose_mat(&target_piece.rotation),
                                scale3(v, 1. / speed),
                            );
                            let (d, mut face, depth) =
                                precise::mesh_cast(mesh, &pose, target, dir, speed * limit)?;
                            face.point = add3(
                                target_piece.position,
                                mul_mat_vec(&target_piece.rotation, face.point),
                            );
                            face.normal = mul_mat_vec(&target_piece.rotation, face.normal);
                            return Some((d / speed, face, depth));
                        }
                    }
                    if let Some((_, mesh)) = left_mesh {
                        return spin::mesh_pair(
                            a,
                            moving,
                            mesh,
                            b,
                            target_piece,
                            limit,
                            rotating,
                            right_mesh.map(|(_, m)| m),
                        )
                        .map(|(t, mut face)| {
                            face.point = sub3(face.point, scale3(b.lin_vel, t));
                            (t, face, 0.)
                        });
                    }
                    if let Some((_, mesh)) = right_mesh {
                        return spin::mesh_pair(
                            b,
                            target_piece,
                            mesh,
                            a,
                            moving,
                            limit,
                            [rotating[1], rotating[0]],
                            None,
                        )
                        .map(|(t, mut face)| {
                            face.normal = scale3(face.normal, -1.);
                            face.point = sub3(face.point, scale3(b.lin_vel, t));
                            (t, face, 0.)
                        });
                    }
                    if angular {
                        spin::members(a, left.index, b, right.index, limit, rotating).map(
                            |(t, mut face)| {
                                // Store all patches in the target's translating frame.
                                face.point = sub3(face.point, scale3(b.lin_vel, t));
                                (t, face, 0.)
                            },
                        )
                    } else {
                        cast_pair(&moving, &target_piece, v, speed, limit)
                            .map(|(t, face)| (t, face, 0.))
                    }
                }) else {
                    continue;
                };
                // Angular casts already check the clipped contact edges.
                // Rechecking just the centroid would discard tip impacts.
                if time <= 1e-9 && !closing(&face)
                    && !(angular
                        && (((left_mesh.is_some() || right_mesh.is_some()) && face.area > 0.)
                            || (matches!(moving.shape, 1 | 3 | 4) && matches!(target_piece.shape, 1 | 3 | 4) && face.area > 0.)
                            || (matches!((moving.shape, target_piece.shape), (5, 1 | 5) | (1, 5))
                                && face.length > 1e-7)
                            || ((moving.shape == 2 || target_piece.shape == 2)
                                && (face.area > 0. || face.length > 1e-7))))
                {
                    continue;
                }
                if let Some(hit) = best.as_mut() {
                    // A zero relative center speed does not imply simultaneous
                    // hits when the member tips are moving.
                    let tolerance = if angular { 1e-10 } else { 1e-7 / speed };
                    if (hit.time - time).abs() <= tolerance
                        && dot3(hit.face.normal, face.normal) > 1. - 1e-8
                    {
                        if hit.depth > depth + 1e-7 {
                            continue;
                        }
                        if (hit.depth - depth).abs() <= 1e-7 {
                            hit.tied.push((left.index, right.index, face));
                            continue;
                        }
                    }
                }
                limit = time;
                best = Some(Impact {
                    time,
                    depth,
                    face,
                    tied: Vec::new(),
                    left: left.index,
                    right: right.index,
                    delta: add3(sub3(a.center(), b.center()), scale3(v, time)),
                    origin: b.center(),
                });
            }
        }
        best
    }
}

// Translations are measured from the root. Each member may limit the
// same movement, but only the nearest face (or tied faces) is touched.
#[derive(Clone, Copy)]
pub(super) struct AxisPatch {
    pub(super) index: usize,
    pub(super) member: usize,
    pub(super) point: [f64; 3],
    pub(super) area: f64,
}

pub(super) struct AxisHit {
    pub(super) first: AxisPatch,
    pub(super) ties: Vec<AxisPatch>,
}

impl Shapes {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn sweep<const AXIS: usize>(
        &self,
        id: usize,
        body: &SimulatedAssembly,
        colliders: Colliders<'_>,
        ignore: &CollisionFilter,
        delta: f64,
        contacts: &mut BTreeSet<(String, String)>,
        mut summaries: Option<&mut summaries::Frame>,
        ctx: &world::WorldRef,
    ) -> (f64, Option<AxisHit>) {
        let mark = summaries.as_deref().map_or((0,0), summaries::Frame::mark);
        let mut next = body.pos[AXIS] + delta;
        let mut surface: Option<AxisHit> = None;
        let mut hits = SweepContacts::default();
        let mut path = [0.; 3];
        path[AXIS] = delta;
        let positive = delta > 0.;
        let initial = body.pos[AXIS];
        let mut clip = |p: Piece| {
            let (member, touch) = body.contact_id(p.index);
            let bounds = p.bounds;
            let (near, slack) = if positive {
                (bounds.max[AXIS], if AXIS == 1 { 0.25 } else { 0.15 })
            } else {
                (bounds.min[AXIS], if AXIS == 1 { 0.35 } else { 0.15 })
            };
            let relative = near - initial;
            for (index, col) in colliders.nearby(bounds.swept(path)) {
                if !col.can_collide
                    || (body.character_id.is_some() && col.character_ancestor == body.character_id)
                {
                    continue;
                }
                let obstacle = col.bounds;
                let overlaps = |axis: usize| {
                    let inset = if axis == 1 { 0.001 } else { 0.0001 };
                    bounds.max[axis] - inset > obstacle.min[axis]
                        && bounds.min[axis] + inset < obstacle.max[axis]
                };
                if !overlaps((AXIS + 1) % 3) || !overlaps((AXIS + 2) % 3) {
                    continue;
                }
                let shape = if body.compound() {
                    let part = &body.members[p.index];
                    precise::oriented(part.shape, &mul_mat(&body.rot, &part.rel_rot))
                } else {
                    precise::oriented(body.shape, &body.rot)
                };
                let exact = body.humanoid_id.is_none() && (col.shape != 1 || shape != 1);
                let mut real_face = None;
                let candidate = if exact {
                    if !bounds.swept(path).overlaps(&obstacle, 1e-5) {
                        continue;
                    }
                    match precise::sweep(
                        ctx,
                        colliders.scene,
                        precise::piece(body, p.index),
                        bounds,
                        col,
                        AXIS,
                        delta,
                    ) {
                        Some((distance, face)) => {
                            real_face = Some(face);
                            initial + distance
                        }
                        None => continue,
                    }
                } else if positive {
                    let edge = obstacle.min[AXIS];
                    if near > edge + slack
                        || next + relative < edge - if AXIS == 1 { 1e-4 } else { 0. }
                    {
                        continue;
                    }
                    edge - relative
                } else {
                    let edge = obstacle.max[AXIS];
                    if near < edge - slack
                        || next + relative > edge + if AXIS == 1 { 1e-4 } else { 0. }
                    {
                        continue;
                    }
                    edge - relative
                };
                if (if positive {
                    candidate > next + 1e-6
                } else {
                    candidate < next - 1e-6
                }) && (surface.is_some() || !positive)
                {
                    continue;
                }
                if !ignore.is_empty()
                    && if body.humanoid_id.is_some() {
                        assembly_ignores_part(body, &col.id, ignore)
                    } else {
                        ignore
                            .get(member)
                            .is_some_and(|s| s.contains(col.id.as_ref()))
                    }
                {
                    continue;
                }
                let closer = if positive {
                    candidate < next - 1e-6
                } else {
                    candidate > next + 1e-6
                };
                hits.consider(member, touch, col, closer);
                let face = real_face.unwrap_or_else(|| {
                    summaries::Face::between(
                        bounds,
                        obstacle,
                        AXIS,
                        if positive { -1. } else { 1. },
                    )
                });
                if let Some(frame) = summaries.as_deref_mut() {
                    if closer {
                        frame.rollback(mark);
                    }
                    let mut offset = [0.; 3];
                    offset[AXIS] = candidate - initial;
                    let end = frame.time;
                    if delta != 0. {
                        let fraction = (offset[AXIS] / delta).clamp(0., 1.);
                        frame.time -= (1. - fraction) * (delta / body.lin_vel[AXIS]);
                    }
                    frame.fixed_sweep(member, summaries::Motion::of(body).translated(offset), col, face,
                        -dot3(offset,face.normal));
                    frame.time = end;
                }
                next = if positive {
                    next.min(candidate)
                } else {
                    next.max(candidate)
                };
                let patch = AxisPatch {
                    index,
                    member: p.index,
                    point: face.point,
                    area: face.area,
                };
                if let Some(hit) = surface.as_mut().filter(|_| !closer) {
                    hit.ties.push(patch);
                } else {
                    surface = Some(AxisHit {
                        first: patch,
                        ties: Vec::new(),
                    });
                }
            }
        };
        if body.compound() {
            for p in self.pieces(id, body) {
                clip(p);
            }
        } else {
            clip(Piece {
                index: 0,
                bounds: body.contact_bounds(),
            });
        }
        hits.finish(contacts);
        (next, surface)
    }
}

/// Collect sparse solid cells while member positions are in hand. A
/// StepPhysics filter names parts to activate, not the limits of the hull.
pub(super) struct TerrainSweep<'a> {
    pub(super) slots: &'a [(Arc<str>, u8, ColliderSurface)],
    pub(super) terrain: &'a [Arc<str>],
    pub(super) wet: bool,
    pub(super) dt: f64,
    pub(super) gravity: f64,
    pub(super) seen: HashSet<(usize, [i32; 3])>,
    pub(super) cells: Vec<StaticCollider>,
    pub(super) has_triggers: bool,
}

impl TerrainSweep<'_> {
    pub(super) fn sample(
        &mut self,
        ctx: &world::WorldRef,
        pos: [f64; 3],
        rot: [f64; 9],
        size: [f64; 3],
        vel: [f64; 3],
    ) {
        if self.seen.len() >= MAX_TERRAIN_CELLS {
            return;
        }
        let (dt, gravity, wet, terrain) = (self.dt, self.gravity, self.wet, self.terrain);
        let ext = world_extents(&rot, scale3(size, 0.5));
        let disp = [
            vel[0] * dt,
            vel[1] * dt - 0.5 * gravity * dt * dt,
            vel[2] * dt,
        ];
        let margin = 12.0;
        let q_min = [
            pos[0].min(pos[0] + disp[0]) - ext[0] - margin,
            pos[1].min(pos[1] + disp[1]) - ext[1] - margin,
            pos[2].min(pos[2] + disp[2]) - ext[2] - margin,
        ];
        let mut q_max = [
            pos[0].max(pos[0] + disp[0]) + ext[0] + margin,
            pos[1].max(pos[1] + disp[1]) + ext[1] + margin,
            pos[2].max(pos[2] + disp[2]) + ext[2] + margin,
        ];
        // A long explicit step can reach an overhead ledge outside
        // the gravity-only sweep, even from zero initial velocity.
        if wet {
            let rise = physics_water::rise_speed(gravity).max(vel[1]);
            q_max[1] = q_max[1].max(pos[1] + ext[1] + dt * rise + TOUCH_MARGIN);
        }
        for (t_idx, tid) in terrain.iter().enumerate() {
            let budget = MAX_TERRAIN_CELLS.saturating_sub(self.seen.len()).min(256);
            if budget == 0 {
                break;
            }
            let mut flags = None;
            for (min, max, material, slot) in
                geometry::terrain_solid_aabb_near(ctx, Some(tid), q_min, q_max, budget)
            {
                let cell_key = (
                    t_idx,
                    [
                        (min[0] / 4.0).round() as i32,
                        (min[1] / 4.0).round() as i32,
                        (min[2] / 4.0).round() as i32,
                    ],
                );
                if self.seen.insert(cell_key) {
                    let surface = terrain_surface(self.slots, tid, material, slot);
                    let (touch, collide) = *flags.get_or_insert_with(|| (
                        read_bool(ctx, tid, "CanTouch") != Some(false),
                        read_bool(ctx, tid, "CanCollide") != Some(false),
                    ));
                    self.has_triggers |= !collide;
                    self.cells.push(StaticCollider::voxel(tid, Aabb3 { min, max }, surface, touch, collide));
                    if self.seen.len() >= MAX_TERRAIN_CELLS {
                        break;
                    }
                }
            }
        }
    }
}

/// A non-root edit may change support or move the center of mass. Store
/// member references only for a sleeping rigid group, never loose parts.
#[derive(Default)]
pub(super) struct SleepingGroups {
    members: HashMap<Arc<str>, Box<[Arc<str>]>>,
    // Build only when a passive mover needs a non-root membership check.
    mounts: std::cell::OnceCell<HashSet<Arc<str>, foldhash::fast::RandomState>>,
    topology: u64,
    cursor: Option<(u64, u64)>,
}

impl SleepingGroups {
    pub(super) fn storage_bytes(&self) -> usize {
        use std::mem::size_of;
        self.members.capacity() * size_of::<(Arc<str>, Box<[Arc<str>]>)>()
            + (self.members.values().map(|parts| parts.len()).sum::<usize>()
                + self.mounts.get().map_or(0, |mounts| mounts.capacity())) * size_of::<Arc<str>>()
    }

    pub(super) fn disturb(
        &mut self,
        ctx: &world::WorldRef,
        w: &world::World,
        changed: &HashSet<Arc<str>, foldhash::fast::RandomState>,
        wake: &mut HashSet<String>,
        active: &mut ActiveRoots,
    ) {
        let split = self.topology != w.joint_topology_revision;
        self.topology = w.joint_topology_revision;
        let previous = self.cursor.replace(joint_graph::topology_cursor(w));
        if self.members.is_empty() || (!split && changed.is_empty()) {
            return;
        }
        // A retargeted weld can lose its old endpoints. Check the current
        // component against the sleeping membership as well as the new
        // endpoints. Unknown edits still wake both sides conservatively.
        let graph = if split {
            joint_graph::topology_ids_since(w, previous)
                .filter(|ids| !ids.is_empty() && ids.iter().all(|id|
                    w.nodes.class_name(id) == Some("WeldConstraint")))
                .and_then(|ids| {
                    let graph = joint_graph::Graph::build(ctx, joint_graph::Scope::Rigid).ok()?;
                    let mut endpoints = HashSet::new();
                    for id in ids {
                        let edge = graph.edge(&id)?;
                        endpoints.extend(edge.a.iter().chain(&edge.b).cloned());
                    }
                    Some((graph, endpoints))
                })
        } else {
            None
        };
        let mut seen = HashSet::default();
        for (root, children) in &self.members {
            let split = split && !graph.as_ref().is_some_and(|(g, endpoints)| {
                seen.clear();
                !endpoints.contains(root.as_ref())
                    && g.connected_ids(root, &mut seen).is_ok_and(|parts|
                        parts.len() == children.len() && children.iter().all(|id|
                            seen.contains(id.as_ref()) && !endpoints.contains(id.as_ref())))
            });
            if split || children.iter().any(|m| changed.contains(m)) {
                wake.insert(root.to_string());
            }
            // A weld may have gone away. Visit both sides even if one
            // was destroyed; the solver will regroup remaining links.
            if split {
                active.extend(
                    children
                        .iter()
                        .filter(|m| w.nodes.is_live(m) && w.nodes.server_owned(m) == Some(false))
                        .map(ToString::to_string),
                );
            }
        }
    }

    pub(super) fn forget(&mut self, id: &str) {
        if let Some(children) = self.members.remove(id) {
            if let Some(mounts) = self.mounts.get_mut() {
                for child in children.iter() {
                    mounts.remove(child);
                }
            }
        }
    }

    pub(super) fn contains_member(&self, id: &str) -> bool {
        !self.members.is_empty() && self.mounts.get_or_init(|| {
            self.members.values().flat_map(|ids| ids.iter().cloned()).collect()
        }).contains(id)
    }

    pub(super) fn record(
        &mut self, body: &SimulatedAssembly, bounds: &mut Aabb3, w: &world::World, water: bool,
    ) {
        if self.members.is_empty() {
            self.topology = w.joint_topology_revision;
            self.cursor = Some(joint_graph::topology_cursor(w));
        }
        let mut children = Vec::with_capacity(body.members.len() - 1);
        for part in &body.members {
            if part.id == body.root_id {
                continue;
            }
            // Every member displaces water. After a drain the dry member
            // cannot be found by probing the remaining liquid.
            if water || part.can_collide || part.can_touch {
                bounds.include(part.relative_box(body.rot).offset(body.pos));
            }
            children.push(part.id.clone());
        }
        if let Some(mounts) = self.mounts.get_mut() {
            mounts.extend(children.iter().cloned());
        }
        self.members
            .insert(body.root_id.clone(), children.into_boxed_slice());
    }
}
