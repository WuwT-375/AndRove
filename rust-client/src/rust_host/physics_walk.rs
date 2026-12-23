//! Adapter between the assembly solver and the local character controller.
//! Use the scene's existing broad phase. Only nearby surfaces need oriented
//! collision geometry, and only for the duration of this simulation call.
use super::*;
use crate::collision_world::{Collider, CollisionWorld, ShapeKind};
use crate::humanoid_motion::{self as motion, Dimensions, Input, Motion, Params};

#[derive(Default)]
pub(super) struct Nearby<'a> {
    pub(super) water: Option<&'a [Arc<str>]>,
    world: CollisionWorld,
    indices: Vec<usize>,
    scratch: Vec<u32>,
    // A floor typically supports many characters. Reuse it within the
    // immutable scene sample, never across calls or between worlds.
    last: Option<(usize, Collider)>,
    velocity: Option<(usize, FloorMotion)>,
}

#[derive(Clone, Copy)]
struct FloorMotion {
    linear: [f64; 3],
    angular: [f64; 3],
    center: [f64; 3],
}

impl FloorMotion {
    fn read(ctx: &world::WorldRef, part: &StaticCollider) -> Self {
        let id = &part.id;
        if ctx.borrow().nodes.class_name(id) == Some("Terrain") {
            return Self {
                linear: [0.; 3],
                angular: [0.; 3],
                center: [0.; 3],
            };
        }
        let linear = read_vec3_prop(ctx, id, "AssemblyLinearVelocity").unwrap_or_default();
        let angular = read_vec3_prop(ctx, id, "AssemblyAngularVelocity").unwrap_or_default();
        let center = if angular == [0.; 3] {
            [0.; 3]
        } else {
            geometry::assembly_center_for_motion(ctx, id)
                .unwrap_or_else(|| scale3(add3(part.bounds.min, part.bounds.max), 0.5))
        };
        Self {
            linear,
            angular,
            center,
        }
    }

    fn at(self, point: [f64; 3]) -> [f64; 3] {
        if self.angular == [0.; 3] {
            self.linear
        } else {
            add3(self.linear, cross3(self.angular, sub3(point, self.center)))
        }
    }
}

/// Moving bodies are solved after the static walk. Carry their velocity
/// into the next integration step, including the frame a rider jumps.
pub(super) fn ride(rider: &mut SimulatedAssembly, platform: &SimulatedAssembly, height: f64, probe: u8) {
    let point = motion::Floor::probe_point(probe, rider.pos, rider.collision_half(), height);
    let Some(walk) = &mut rider.walk else { return };
    walk.loose = true;
    walk.turn = Turn {
        yaw: platform.ang_vel[1],
        drift: [platform.lin_vel[0], platform.lin_vel[2]],
    };
    walk.base = FloorMotion {
        linear: platform.lin_vel,
        angular: platform.ang_vel,
        center: platform.center(),
    }
    .at(point);
}

// Split on the longest edge so the altitude lands inside the edge.
// Each half is a wedge in local YZ, with its right angle at (-Y,+Z).
// A tiny thickness keeps opposing clip planes stable at shared edges.
pub(crate) fn triangle([mut a, mut b, mut c]: [[f64; 3]; 3], mut emit: impl FnMut(Collider)) {
    let sq = |p, q| { let d = sub3(p, q); dot3(d, d) };
    if sq(a,c) > sq(a,b) { std::mem::swap(&mut b, &mut c); }
    if sq(b,c) > sq(a,b) { std::mem::swap(&mut a, &mut c); }
    let edge = sub3(b, a);
    let length = len3(edge);
    if length <= 1e-9 { return; }
    let axis = scale3(edge, length.recip());
    let split = dot3(sub3(c,a), axis).clamp(0., length);
    let altitude = sub3(sub3(c,a), scale3(axis, split));
    let height = len3(altitude);
    if height <= 1e-9 { return; }
    let y = scale3(altitude, height.recip());
    for (end, run, z) in [(a, split, axis), (b, length - split, scale3(axis,-1.))] {
        if run <= 1e-9 { continue; }
        let x = cross3(y,z);
        let rot = [x[0],y[0],z[0], x[1],y[1],z[1], x[2],y[2],z[2]];
        emit(Collider::from_half(ShapeKind::Wedge, scale3(add3(c,end),0.5), rot,
            [1e-8, height*0.5, run*0.5], false));
    }
}

#[test]
fn terrain_triangle_keeps_slopes_and_clips_outside_edges() {
    let face = [[0.,0.,0.], [4.,2.,0.], [0.,0.,4.]];
    for order in [face, [face[2],face[1],face[0]]] {
        let mut pieces = Vec::new();
        triangle(order, |c| pieces.push(c));
        assert_eq!(pieces.len(), 2);
        for (x,z) in [(1.,1.), (2.,0.5), (0.5,2.)] {
            let (t,n) = pieces.iter().find_map(|c| c.raycast([x,5.,z], [0.,-1.,0.], 10.)).unwrap();
            assert!((t - (5.-x*0.5)).abs() < 1e-6);
            assert!(n[1] > 0.89 && n[0] < -0.44);
        }
        assert!(pieces.iter().all(|c| c.raycast([3.,5.,3.], [0.,-1.,0.], 10.).is_none()));
    }
}

// Transform the query into the member's local frame. Only transform
// candidate faces back; the same cached mesh serves all riders and poses.
pub(super) fn moving_shapes(
    pose: geometry::PosedPrimitive, mesh: Option<&geometry::FixedGeometry>,
    area: Aabb3, mut emit: impl FnMut(Collider),
) {
    if let Some(mesh) = mesh {
        let inverse = transpose_mat(&pose.rotation);
        let center = mul_mat_vec(&inverse, sub3(scale3(add3(area.min, area.max), 0.5), pose.position));
        let half = world_extents(&inverse, scale3(sub3(area.max, area.min), 0.5));
        if mesh.walk_faces(sub3(center, half), add3(center, half), TOUCH_MARGIN, |face| {
            triangle(face.map(|p| add3(pose.position, mul_mat_vec(&pose.rotation, p))), &mut emit);
        }) { return; }
    }
    let kind = ShapeKind::of("Part", Some(pose.shape));
    if let Some(c) = Collider::new(kind, pose.position, pose.rotation, pose.size, false) { emit(c); }
}

fn visit_shapes(ctx: &world::WorldRef, cols: Colliders<'_>, col: &StaticCollider,
    area: Aabb3, mut emit: impl FnMut(Collider)) {
    if col.shape & precise::MESH != 0 {
        if let Some(mesh) = cols.scene.mesh(ctx, col) {
            if mesh.walk_faces(area.min, area.max, TOUCH_MARGIN, |face| triangle(face, &mut emit)) {
                return;
            }
        }
        if ctx.borrow().nodes.class_name(&col.id) == Some("Terrain") { return; }
    }
    if let Some(c) = shape(ctx, col) { emit(c); }
}

fn shape(ctx: &world::WorldRef, part: &StaticCollider) -> Option<Collider> {
    let id = &part.id;
    let w = ctx.borrow();
    let class = w.nodes.class_name(id)?;
    if class == "Terrain" {
        let b = part.bounds;
        return Collider::new(
            ShapeKind::Block,
            scale3(add3(b.min, b.max), 0.5),
            IDENTITY_ROT,
            sub3(b.max, b.min),
            false,
        );
    }
    let part_type = if ShapeKind::has_shape(class) {
        read_enum_val(ctx, id, "Shape")
    } else {
        None
    };
    let (pos, rot) = read_part_frame(ctx, id)?;
    Collider::new(
        ShapeKind::of(class, part_type),
        pos,
        rot,
        read_part_size(ctx, id)?,
        class == "TrussPart",
    )
}

pub(super) fn head_sphere(rider: &SimulatedAssembly) -> ([f64; 3], f64) {
    sphere_at(rider.pos, rider.collision_half())
}

fn sphere_at(mut center: [f64; 3], root_half: [f64; 3]) -> ([f64; 3], f64) {
    let dims = Dimensions { root_half, leg: 0. };
    let radius = motion::body_radius(&dims);
    center[1] += dims.root_half[1] + motion::HEAD_ABOVE_ROOT - radius;
    (center, radius)
}

fn head_contact(c: Collider, center: [f64; 3], probe: f64) -> bool {
    c.sphere_contact(center, probe)
        .is_some_and(|(normal, depth)| normal[1] <= 1e-6 && depth <= 2. * TOUCH_MARGIN)
}

// A lateral correction happens after walking. The part clearance test
// covers the root, but not a beam that crosses only the head.
pub(super) fn head_clearance(
    ctx: &world::WorldRef, rider: &mut SimulatedAssembly, cols: Colliders<'_>,
    ignore: &CollisionFilter, dir: [f64; 3], mut distance: f64,
    contacts: &mut BTreeSet<(String, String)>,
) -> (f64, Option<[f64; 3]>) {
    if distance <= 1e-7 { return (distance, None); }
    let (center, radius) = head_sphere(rider);
    let area = Aabb3::from_center_extents(center, [radius; 3]).swept(scale3(dir, distance));
    let mut nearest = None;
    for (_, col) in cols.nearby(area) {
        if !col.can_collide || !col.bounds.overlaps(&area, 0.)
            || (rider.character_id.is_some() && rider.character_id == col.character_ancestor)
            || assembly_ignores_part(rider, &col.id, ignore)
        { continue; }
        visit_shapes(ctx, cols, col, area, |c| {
            if let Some((hit, normal)) = c.sphere_impact(center, dir, radius, distance) {
                distance = hit;
                nearest = Some((col, normal));
            }
        });
        if distance <= 1e-7 { break; }
    }
    if let Some((col, normal)) = nearest {
        round::remember_support(rider, &col.id);
        if rider.can_touch && col.can_touch {
            insert_ordered_pair(contacts, &rider.root_id, &col.id);
        }
        return (distance, Some(normal));
    }
    (distance, None)
}

// Test one surface without building a temporary collision world. The main
// floor probe selects a support; other tiles can touch the same footprint.
fn touches_feet(c: Collider, pos: [f64; 3], half: [f64; 3], leg: f64, params: &Params) -> bool {
    let reach = half[1] + leg;
    let hit = |(dx, dz): (f64, f64)| {
        c.raycast([pos[0]+dx, pos[1], pos[2]+dz], [0.,-1.,0.], reach + TOUCH_MARGIN)
            .is_some_and(|(distance, normal)| normal[1] >= params.max_slope_cos
                && (distance - reach).abs() <= TOUCH_MARGIN)
    };
    hit((0., 0.)) || motion::floor_corners(half).into_iter().any(hit)
}

// Keep identities only for actual controller contacts. A filtered step may omit
// the whole rig; neither its last pose nor a scan-local index is reusable.
#[derive(Clone)]
pub(super) struct ControllerContact {
    pub root: Arc<str>,
    pub surface: Arc<str>,
    humanoid: Arc<str>,
    floor: bool,
}

impl ControllerContact {
    pub(super) fn persists(
        &self, ctx: &world::WorldRef, scan: &WorkspaceScan, cols: Colliders<'_>,
        graph: &joint_graph::Graph, filter: &CollisionFilter,
    ) -> bool {
        let (root, surface, hid) = (&*self.root, &*self.surface, &*self.humanoid);
        let Some(model) = ctx.borrow().nodes.live_parent(hid) else { return false };
        if !scan.set.contains_key(root) || !scan.characters.contains_key(model.as_str())
            || resolve_character_root(ctx, &model, Some(hid), None).as_deref() != Some(root)
            || !humanoid_state::evaluates(ctx, hid) || read_bool(ctx, root, "CanTouch") == Some(false)
            || read_bool(ctx, surface, "CanTouch") == Some(false)
            || read_bool(ctx, surface, "CanCollide") == Some(false)
        { return false; }
        let state = read_humanoid_state(ctx, hid);
        let settings = Settings::read(ctx, hid, state, read_gravity(ctx, &scan.root));
        if !matches!(state, 3 | 4 | 5 | 7 | 8 | 12) || !settings.enabled || settings.stopped {
            return false;
        }
        let excluded = |id: &str| id == surface || filter.get(id).is_some_and(|f| f.contains(surface));
        if excluded(root) || (graph.incident.contains_key(root)
            && graph.connected(root, true).map_or(true, |v| v.iter().any(|id| excluded(id))))
        { return false; }
        let (Some((pos, _)), Some(size)) = (read_part_frame(ctx, root), read_part_size(ctx, root))
            else { return false };
        let root_half = size.map(|n| (n * 0.5).max(0.05));
        let (center, radius) = sphere_at(pos, root_half);
        let probe = radius + TOUCH_MARGIN;
        let leg = if self.floor { compute_humanoid_foot_clearance(ctx, hid, &model) } else { 0. };
        let area = if self.floor {
            let mut area = Aabb3::from_center_extents(pos, root_half);
            area.min[1] -= leg + TOUCH_MARGIN;
            area
        } else { Aabb3::from_center_extents(center, [probe; 3]) };
        let touching = |c| {
            if !self.floor { return head_contact(c, center, probe); }
            touches_feet(c, pos, root_half, leg, &settings.params)
        };
        let character = scan.characters.get(model.as_str()).copied();
        if cols.nearby(area).any(|(_, col)| col.id == self.surface && col.can_touch && col.can_collide
            && col.character_ancestor != character && col.bounds.overlaps(&area, 0.)
            && {
                let mut found = false;
                visit_shapes(ctx, cols, col, area, |c| found = found || touching(c));
                found
            })
        { return true; }
        ctx.borrow().nodes.class_name(surface) == Some("Terrain")
            && joint_graph::world_root(ctx, surface).as_deref() == Some(&*scan.root)
            && geometry::terrain_voxels::any_solid_cell(ctx, Some(surface), area.min, area.max, |min,max,_,_| {
                Collider::new(ShapeKind::Block, scale3(add3(min,max),0.5), IDENTITY_ROT, sub3(max,min), false)
                    .is_some_and(touching)
            })
    }
}

// The controller's head and feet extend beyond the root bounds. A sweep only
// records a transient hit; check the final pose for sustained contact.
pub(super) fn controller_contacts(
    ctx: &world::WorldRef, cols: Colliders<'_>, rider: &SimulatedAssembly,
    assemblies: &[SimulatedAssembly],
    candidates: &[TouchCandidate], blocks: &ContactBlocks,
    ignore: &CollisionFilter, contacts: &mut BTreeSet<(String, String)>,
    controller_contacts: &mut Vec<ControllerContact>,
) {
    let mut record = |surface: &Arc<str>, floor: bool| {
        if ignore.suppresses_touch(&rider.root_id,surface) {return false;}
        let before = contacts.len();
        insert_ordered_pair(contacts, &rider.root_id, surface);
        if contacts.len() != before {
            if let Some(humanoid) = rider.humanoid_id.as_deref().and_then(|id| ctx.borrow().nodes.shared_id(id)) {
                controller_contacts.push(ControllerContact { root: rider.root_id.clone(), surface: surface.clone(), humanoid, floor });
            }
        }
        contacts.len() >= MAX_ACTIVE_TOUCHES
    };
    if rider.grounded {
        if let Some((body, member)) = rider.resting_on {
            let deck = &assemblies[body];
            let touch = member.filter(|_| deck.compound()).map_or(deck.can_touch, |i| deck.members[i].can_touch);
            if touch && record(deck.support_id(member), true) { return; }
        } else if let Some(index) = rider.floor_index {
            let col = cols.get(index);
            let feet = rider.pos[1] - rider.collision_half()[1] - rider.foot_clearance;
            if col.can_touch && rider.walk.as_ref().and_then(|w| w.motion.floor)
                .is_some_and(|f| (feet - f.height).abs() <= TOUCH_MARGIN)
                && record(&col.id, true) { return; }
        }
    }
    let (center, radius) = head_sphere(rider);
    let probe = radius + TOUCH_MARGIN;
    let head = Aabb3::from_center_extents(center, [probe; 3]);
    let half = rider.collision_half();
    let mut feet = rider.pos;
    feet[1] -= half[1] + rider.foot_clearance;
    let sole = Aabb3::from_center_extents(feet, [half[0], TOUCH_MARGIN, half[2]]);
    // A dynamic support impulse chooses one member, even when several
    // panels share the same deck. Only retain panels under the final pose.
    let mut area = head;
    if rider.grounded { area.include(sole); }
    if assemblies.len() > 1 {
        let primary = rider.resting_on.map(|(i, member)| assemblies[i].support_id(member).as_ref());
        for (_, part) in blocks.nearby_from(candidates, area, 0) {
            let at_head = part.bounds.overlaps(&head, 0.);
            let at_feet = rider.grounded && part.bounds.overlaps(&sole, 0.);
            if !part.can_collide || (!at_head && !at_feet) || Some(part.id) == primary {
                continue;
            }
            let body = &assemblies[part.assembly_idx as usize];
            if body.humanoid_id.is_some() || assembly_ignores_part(rider, part.id, ignore) {
                continue;
            }
            let Some(pose) = precise::posed(ctx, part.id, part.shape, part.bounds) else { continue };
            let kind = ShapeKind::of("Part", Some(pose.shape));
            let Some(c) = Collider::new(kind, pose.position, pose.rotation, pose.size, false) else { continue };
            let floor = at_feet && rider.walk.as_ref().is_some_and(|w| touches_feet(c, rider.pos, half, rider.foot_clearance, &w.params));
            if floor || (at_head && head_contact(c, center, probe)) {
                if let Some(id) = ctx.borrow().nodes.shared_id(part.id) {
                    if record(&id, floor) { return; }
                }
            }
        }
    }
    for (index, col) in cols.nearby(area) {
        let at_head = col.bounds.overlaps(&head, 0.);
        let at_feet = rider.grounded && rider.floor_index != Some(index) && col.bounds.overlaps(&sole, 0.);
        if (!at_head && !at_feet) || !col.can_collide || !col.can_touch
            || (rider.character_id.is_some() && rider.character_id == col.character_ancestor)
            || assembly_ignores_part(rider, &col.id, ignore)
        {
            continue;
        }
        let (mut ceiling, mut floor) = (false, false);
        visit_shapes(ctx, cols, col, area, |c| {
            ceiling = ceiling || (at_head && head_contact(c, center, probe));
            floor = floor || (at_feet && rider.walk.as_ref().is_some_and(|w|
                touches_feet(c, rider.pos, half, rider.foot_clearance, &w.params)));
        });
        if ceiling && record(&col.id, false) { break; }
        if floor && record(&col.id, true) { break; }
    }
}

impl Nearby<'_> {
    // Dynamic pairs separate after the normal walking sweep. Recheck
    // the head only along the additional upward displacement.
    pub(super) fn lift_blocked(
        &mut self, ctx: &world::WorldRef, cols: Colliders<'_>, rider: &mut SimulatedAssembly,
        rise: f64, ignore: &CollisionFilter, contacts: &mut BTreeSet<(String, String)>,
    ) -> f64 {
        if rise <= 1e-7 { return 0.; }
        let (end, radius) = head_sphere(rider);
        let start = sub3(end, [0., rise, 0.]);
        let area = Aabb3::from_center_extents(start, [radius; 3]).swept([0., rise, 0.]);
        self.fill(ctx, cols, area, rider.character_id, |id| assembly_ignores_part(rider, id, ignore));
        let Some(hit) = self.world.sweep_head(start, end, radius, &mut self.scratch) else { return 0. };
        let col = cols.get(self.indices[hit.collider as usize]);
        if rider.can_touch && col.can_touch {
            insert_ordered_pair(contacts, &rider.root_id, &col.id);
        }
        round::remember_support(rider, &col.id);
        (rise - hit.distance).max(0.)
    }

    fn fill(
        &mut self,
        ctx: &world::WorldRef,
        cols: Colliders<'_>,
        area: Aabb3,
        character: Option<CharacterId>,
        ignore: impl Fn(&str) -> bool,
    ) {
        self.indices.clear();
        let shapes = self.world.local_set();
        for (index, col) in cols.nearby(area) {
            if !col.can_collide
                || !col.bounds.overlaps(&area, TOUCH_MARGIN)
                || (character.is_some() && character == col.character_ancestor)
                || ignore(&col.id)
            {
                continue;
            }
            if col.shape & precise::MESH != 0 {
                visit_shapes(ctx, cols, col, area, |c| {
                    shapes.push(c);
                    self.indices.push(index);
                });
                continue;
            }
            let cached = self.last.as_ref().filter(|(old, _)| *old == index);
            if let Some(collider) = cached.map(|(_, c)| *c).or_else(|| shape(ctx, col)) {
                self.last = Some((index, collider));
                shapes.push(collider);
                self.indices.push(index);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn standing(
        &mut self,
        ctx: &world::WorldRef,
        cols: Colliders<'_>,
        pos: [f64; 3],
        root_half: [f64; 3],
        leg: f64,
        character: Option<CharacterId>,
        params: &Params,
        grip: Option<[f64; 2]>,
        ignore: impl Fn(&str) -> bool,
    ) -> (Option<[f64; 3]>, bool) {
        let dims = Dimensions { root_half, leg };
        let mut area = Aabb3::from_center_extents(pos, root_half);
        area.min[1] -= leg + motion::LAND_TOLERANCE;
        if let Some([x,z]) = grip {
            // Include the same chest-to-ladder reach as the climbing scan
            // without widening ordinary floor queries.
            let reach = motion::body_radius(&dims) + 0.75;
            area.max[1] += motion::HEAD_ABOVE_ROOT;
            for (axis, d) in [(0,x), (2,z)] {
                let end = pos[axis] + d * reach;
                area.min[axis] = area.min[axis].min(end);
                area.max[axis] = area.max[axis].max(end);
            }
        }
        self.fill(ctx, cols, area, character, ignore);
        let holding = grip.is_some_and(|[x,z]| motion::ladder_ahead(
            &self.world, pos, &dims, [x,0.,z], &mut self.scratch,
        ).is_some());
        let floor = motion::probe_floor(
            &self.world,
            pos,
            &dims,
            params,
            leg + motion::LAND_TOLERANCE,
            &mut self.scratch,
        )
        // Permit shallow penetration on spawn, but not a gap below the feet.
        .filter(|floor| floor.height - (pos[1] - root_half[1] - leg) <= 0.25)
        .map(|floor| {
            let index = self.indices[floor.collider as usize];
            let motion = surface_motion(&mut self.velocity, ctx, cols, index);
            motion.at(floor.support_point(pos, root_half))
        });
        (floor, holding)
    }
}

fn surface_motion(
    cache: &mut Option<(usize, FloorMotion)>,
    ctx: &world::WorldRef,
    cols: Colliders<'_>,
    index: usize,
) -> FloorMotion {
    if let Some((_, motion)) = cache.filter(|(i, _)| *i == index) {
        return motion;
    }
    let motion = FloorMotion::read(ctx, cols.get(index));
    *cache = Some((index, motion));
    motion
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Turn {
    yaw: f64,
    drift: [f64; 2],
}

impl Turn {
    pub(super) fn sample(ctx: &world::WorldRef, part: &str) -> Self {
        let yaw = read_vec3_prop(ctx, part, "AssemblyAngularVelocity").unwrap_or_default()[1];
        let [x, _, z] = read_vec3_prop(ctx, part, "AssemblyLinearVelocity").unwrap_or_default();
        Self { yaw, drift: [x, z] }
    }
}

pub(super) struct Walk {
    pub(super) turn: Turn,
    pub(super) motion: Motion,
    pub(super) base: [f64; 3],
    pub(super) loose: bool,
    pub(super) grip: Option<[f64; 2]>,
    pub(super) rotate: bool,
    pub(super) params: Params,
    input: Input,
    climb: bool,
    pub(super) can_swim: bool,
    pub(super) swim_y: f64,
    pub(super) destination: Option<[f64; 3]>,
    pub(super) goal_swimming: bool,
    pub(super) climbing_goal: bool,
    pub(super) goal_feet: f64,
    pub(super) redirected: bool,
    pub(super) outcome: Option<bool>,
    pub(super) moving_point: Option<[f64; 3]>,
    pub(super) coasting: bool,
    pub(super) arc_bend: f64,
    pub(super) vertical_accel: f64,
}

/// Sample once before applying control. Use borrowed values for local rigs;
/// a projected rig may have wire aliases or missing fields, so keep its
/// normal property resolution.
pub(super) struct Settings {
    pub params: Params,
    pub enabled: bool,
    pub stopped: bool,
    pub jump: bool,
    pub rotate: bool,
    pub enabled_states: u32,
}

impl Settings {
    pub(super) fn read(ctx: &world::WorldRef, hid: &str, state: i32, gravity: f64) -> Self {
        let w = ctx.borrow();
        let node = w.nodes.peek(hid).filter(|node| node.projected.is_none());
        let prop =
            |key| node.and_then(|n| n.local_overrides.get(key).or_else(|| n.properties.get(key)));
        let flag = |key| {
            prop(key)
                .and_then(Json::as_bool)
                .or_else(|| read_bool(ctx, hid, key))
        };
        let number = |key| {
            prop(key)
                .and_then(parse_number_json)
                .filter(|n| n.is_finite())
                .or_else(|| read_number(ctx, hid, key))
        };
        let speed = number("WalkSpeed")
            .unwrap_or(DEFAULT_WALK_SPEED)
            .clamp(0., 10_000.);
        let angle = number("MaxSlopeAngle").unwrap_or(motion::DEFAULT_MAX_SLOPE_ANGLE);
        // Snapshot the same local flags used by GetStateEnabled. Filtering
        // emitted signals alone still lets a disabled gait affect substeps.
        let mut enabled_states = u32::MAX;
        if let Some(humanoid) = w.nodes.peek(hid) {
            for (state, key) in [
                (motion::JUMPING, "__HumanoidStateEnabled_3"),
                (motion::SWIMMING, "__HumanoidStateEnabled_4"),
                (motion::FREEFALL, "__HumanoidStateEnabled_5"),
                (motion::LANDED, "__HumanoidStateEnabled_7"),
                (motion::RUNNING, "__HumanoidStateEnabled_8"),
                (motion::CLIMBING, "__HumanoidStateEnabled_12"),
            ] {
                if humanoid.local_overrides.get(key).and_then(Json::as_bool) == Some(false) {
                    enabled_states &= !(1 << state);
                }
            }
        }
        Self {
            params: Params::new(speed, gravity, angle),
            enabled: state != 16 && number("Health").unwrap_or(100.) > 0.,
            stopped: flag("Sit") == Some(true) || flag("PlatformStand") == Some(true),
            jump: flag("Jump") == Some(true),
            rotate: flag("AutoRotate") != Some(false),
            enabled_states,
        }
    }
}

impl Walk {
    // The capsule subdivides its own stride, but other moving bodies
    // only see it on the outer solver clock. Use the sampled input
    // (including short MoveTo strides), not the maximum WalkSpeed.
    pub(super) fn launch_velocity(&self, ctx: &world::WorldRef, body: &SimulatedAssembly,
        water: Option<&physics_water::Water<'_>>) -> [f64;3] {
        let [x, _, z] = self.input.move_dir;
        let speed = self.params.walk_speed;
        if self.can_swim && water.is_some_and(|w| physics_water::deep_enough(
            self.motion.water_state(), w.depth(ctx, body.pos, body.half_size))) {
            return self.stroke();
        }
        [x * speed + self.base[0], body.lin_vel[1], z * speed + self.base[2]]
            .map(|v| v.clamp(-motion::AXIS_SPEED_LIMIT, motion::AXIS_SPEED_LIMIT))
    }

    fn stroke(&self) -> [f64;3] {
        let [x, _, z] = self.input.move_dir;
        let stroke = [x, self.swim_y, z];
        let speed = self.params.walk_speed * physics_water::SWIM_SPEED / len3(stroke).max(1.);
        scale3(stroke, speed)
    }

    // A braking motor curves the path downward too, but its acceleration
    // does not cancel against gravity on a freely falling obstacle.
    pub(super) fn gravity_arc(&self) -> bool {
        self.arc_bend < 0. && self.vertical_accel == 0.
            && (self.input.mover_max_accel.is_none() || self.input.mover_axes.vertical_free())
    }

    pub(super) fn new(
        params: Params,
        vel: [f64; 2],
        state: i32,
        sliding: bool,
        climb: bool,
    ) -> Self {
        let mut motion = Motion::new([0.; 3], [0.; 3], false);
        motion.sliding = sliding;
        motion.state = state as u8;
        let move_dir = if params.walk_speed > 0. {
            [vel[0] / params.walk_speed, 0., vel[1] / params.walk_speed]
        } else {
            [0.; 3]
        };
        let input = Input {
            move_dir,
            may_walk: true,
            forced: None,
            mover_velocity: None,
            mover_axes: motion::MoverAxes::Full,
            mover_max_accel: None,
            no_gravity: false,
            keep_velocity: false,
            facing: [0., -1.],
            floor_hint: None,
        };
        Self {
            motion,
            base: [0.; 3],
            loose: false,
            turn: Turn::default(),
            grip: None,
            rotate: true,
            params,
            input,
            climb,
            can_swim: false,
            swim_y: 0.,
            destination: None,
            goal_swimming: false,
            climbing_goal: false,
            goal_feet: 0.,
            redirected: false,
            outcome: None,
            moving_point: None,
            coasting: false,
            arc_bend: 0.,
            vertical_accel: 0.,
        }
    }

    /// Re-evaluate each substep so a character can enter and leave a
    /// pool in one explicit step. The normal capsule still clips motion
    /// against floors, walls and ceilings; water isn't a solid floor.
    pub(super) fn water(&mut self, fraction: f64, position: [f64; 3], dt: f64) {
        let swimming = physics_water::deep_enough(self.motion.water_state(), fraction);
        self.input.forced = swimming.then_some(motion::SWIMMING);
        if let Some(target) = self.destination.filter(|_| self.goal_swimming != swimming) {
            self.goal_swimming = swimming;
            self.redirected = true;
            self.steer(sub3(target, position), dt);
        }
        if !swimming {
            self.input.mover_velocity = None;
            return;
        }
        self.input.mover_velocity = Some(self.stroke());
        self.motion.sliding = false;
        self.grip = None;
        self.loose = false;
        self.base = [0.; 3];
    }

    /// Re-aim using the most recent solved pose. The command is
    /// limited by this substep, not the whole outer frame.
    pub(super) fn steer(&mut self, mut delta: [f64; 3], dt: f64) -> [f64; 3] {
        let swimming = self.input.forced == Some(motion::SWIMMING);
        if !swimming {
            delta[1] = 0.;
        }
        let distance = len3(delta);
        let direction = if distance > 1e-9 { scale3(delta, 1. / distance) } else { [0.; 3] };
        let speed = self.params.walk_speed * if swimming { physics_water::SWIM_SPEED } else { 1. };
        let fraction = if speed > 0. { (distance / (speed * dt)).min(1.) } else { 0. };
        let [x, y, z] = scale3(direction, fraction);
        self.input.move_dir = [x, 0., z];
        self.swim_y = y;
        if swimming {
            self.input.mover_velocity = Some(scale3([x, y, z], speed));
        }
        [direction[0], 0., direction[2]]
    }

    pub(super) fn check_moving_goal(
        &mut self, from: [f64; 3], to: [f64; 3], arc: &[(f64, [f64; 3])], split: bool,
    ) {
        // Preserve planar flybys for impact-driven changes of direction,
        // not for ordinary subdivisions of a rotating offset.
        let flyby = split && arc.iter().any(|(_, [x, _, z])| x.abs() > 1e-6 || z.abs() > 1e-6);
        let mut last = from;
        for &(t, bend) in arc {
            let point = add3(add3(from, scale3(sub3(to, from), t)), bend);
            self.check_goal(last, point, flyby);
            if self.outcome.is_some() {
                return;
            }
            last = point;
        }
        self.check_goal(last, to, flyby);
    }

    // Test closest approach in target-relative space. Wait for the
    // crossing so short strides can still reach their exact endpoint.
    fn check_goal(&mut self, mut from: [f64; 3], mut to: [f64; 3], flyby: bool) {
        let vertical = [from[1],to[1]];
        let check_height = !flyby && self.motion.state != motion::SWIMMING;
        if check_height && self.moving_point.is_some() && from[1] != to[1] {
            // A vertical sweep can enter and leave the reachable band
            // without a horizontal closest approach. Test its boundaries.
            let feet = if self.motion.grounded { self.goal_feet } else { 0. };
            if self.motion.grounded || !self.climbing_goal {
                for height in [-feet - MOVE_TO_ARRIVAL_RADIUS, MOVE_TO_ARRIVAL_RADIUS] {
                    let t = (height - from[1]) / (to[1] - from[1]);
                    if (0. ..=1.).contains(&t) {
                        let [x, _, z] = add3(from, scale3(sub3(to, from), t));
                        if x.hypot(z) <= MOVE_TO_ARRIVAL_RADIUS {
                            self.finish_goal(true);
                            return;
                        }
                    }
                }
            }
        }
        if self.motion.state != motion::SWIMMING {
            from[1] = 0.;
            to[1] = 0.;
        }
        let delta = sub3(from, to);
        let along = dot3(from, delta);
        let length_sq = dot3(delta, delta);
        // A reversal can fall on a sampled bend or exactly between two
        // solver steps. Once separating, the shared start is closest.
        // Don't stop short while still approaching the intended point.
        if along <= 0. && self.moving_point.is_some()
            && dot3(from, from) <= MOVE_TO_ARRIVAL_RADIUS * MOVE_TO_ARRIVAL_RADIUS
            && (self.motion.state == motion::SWIMMING ||
                !walk_goal_pending(vertical[0], self.goal_feet, self.climbing_goal, self.motion.grounded))
        {
            self.finish_goal(true);
            return;
        }
        if along > 0. && along <= length_sq {
            let height = vertical[0] + (vertical[1]-vertical[0])*(along/length_sq);
            if check_height && walk_goal_pending(height, self.goal_feet, self.climbing_goal, self.motion.grounded) {
                return;
            }
            let miss = sub3(from, scale3(delta, along / length_sq));
            if dot3(miss, miss) <= MOVE_TO_ARRIVAL_RADIUS * MOVE_TO_ARRIVAL_RADIUS {
                self.finish_goal(true);
            }
        }
    }

    pub(super) fn finish_goal(&mut self, reached: bool) {
        self.outcome = Some(reached);
        self.destination = None;
        self.input.move_dir = [0.; 3];
        self.swim_y = 0.;
        if self.input.mover_velocity.is_some() {
            self.input.mover_velocity = Some([0.; 3]);
        }
    }

    pub(super) fn resting_in_water(&self) -> bool {
        self.swimming() && self.input.mover_velocity == Some([0.; 3])
    }

    pub(super) fn swimming(&self) -> bool {
        self.input.forced == Some(motion::SWIMMING)
    }
}

impl Nearby<'_> {
    pub(super) fn advance(
        &mut self,
        ctx: &world::WorldRef,
        asm: &mut SimulatedAssembly,
        cols: Colliders<'_>,
        no_collide: &CollisionFilter,
        h: f64,
        contacts: &mut BTreeSet<(String, String)>,
        mut summaries: Option<&mut summaries::Frame>,
    ) {
        let sample = summaries.as_ref().map(|_| (summaries::Motion::of(asm),asm.contact_bounds()));
        let dims = Dimensions {
            root_half: asm.collision_half(),
            leg: asm.foot_clearance,
        };
        // A short horizontal approach can precede a long fall or ascent.
        // Spreading it across the whole frame delays takeoff and reduces
        // the forward input that controls climbing speed. Re-aim before
        // computing swept bounds so they cover the faster approach.
        let walk = asm.walk.as_mut().unwrap();
        // The constraint solver already spent the force budget and recorded
        // the load. Reconstruct its velocity change for the capsule sweep,
        // without applying the same impulse a second time.
        let mut drive = None;
        for mover in &asm.movers {
            let next = match mover {
                MoverSpec::LinearVelocity(d) => {
                    let Some(next) = d.walker_drive(&asm.rot, asm.mass) else { continue };
                    next
                }
                MoverSpec::BodyVelocity { velocity, max_force, p } => {
                    let Some(axes) = motion::MoverAxes::world_axes(max_force.map(|f| f > 0.)) else { continue };
                    // Low proportional gains apply a partial impulse over
                    // the whole step, not a short ramp to the solved speed.
                    let caps = std::array::from_fn(|i| {
                        let mut cap = max_force[i].max(0.) / asm.mass;
                        if p * h < asm.mass {
                            let free = if i == 1 { asm.freefall_y + walk.vertical_accel * h } else { walk.motion.velocity[i] };
                            cap = cap.min((velocity[i] - free).abs() * p / asm.mass);
                        }
                        cap.is_finite().then_some(cap)
                    });
                    ((axes.apply([0.; 3], *velocity), axes), Some(motion::MoverLimit::Axes {
                        gains: None,
                        basis: [[1.,0.,0.], [0.,1.,0.], [0.,0.,1.]], caps,
                    }))
                }
                _ => continue,
            };
            let combined = crate::rust_host::movement::compose_drive(drive, next);
            drive = Some(combined);
            if combined.0.1 == motion::MoverAxes::Full { break; }
        }
        // Centered world forces change vertical acceleration without
        // constraining walking. Integrate to the force solver's endpoint
        // over the full interval, even when several forces oppose each other.
        let force_only = drive.is_none() && walk.vertical_accel != 0.;
        if force_only {
            drive = Some(((asm.lin_vel, motion::MoverAxes::Line([0., 1., 0.])),
                Some(motion::MoverLimit::Magnitude(walk.vertical_accel.abs()))));
        }
        // Angular drives still run the external force pass. Restore the
        // pre-gravity velocity for the capsule without inventing a linear
        // target that would suppress swimming or distort the sweep.
        if drive.is_none() && !asm.movers.is_empty() {
            asm.lin_vel = walk.motion.velocity;
        }
        let mut swim_stroke = walk.input.mover_velocity;
        let solved_velocity = asm.lin_vel;
        if let Some(((_, axes), limit)) = drive {
            walk.input.mover_velocity = Some(asm.lin_vel);
            walk.input.mover_axes = axes;
            asm.lin_vel = walk.motion.velocity;
            walk.input.mover_max_accel = limit;
        }
        if let Some(target) = walk.destination.filter(|_| !walk.goal_swimming) {
            let delta = sub3(target, asm.pos);
            if walk.climbing_goal || walk_goal_pending(delta[1], walk.goal_feet, false, asm.grounded) {
                walk.steer(delta, h);
                walk.redirected = true;
            }
        }
        let speed = walk.params.walk_speed;
        let r = dims.root_half[0].max(dims.root_half[2]).max(0.25) + 1.0;
        // A diagonal wall can be crossed even when neither coordinate
        // moves by a full body radius. Bound arc length, not axis length.
        let horizontal_sq = |v: [f64; 3]| v[0] * v[0] + v[2] * v[2];
        let mut transport_sq = horizontal_sq(walk.base);
        if walk.loose && walk.turn.yaw != 0. {
            // Bound the entire orbit even if the initial tangent nearly
            // cancels translation at the point where the rider stands.
            let [x,z] = walk.turn.drift;
            let peak = x.hypot(z) + (walk.base[0]-x).hypot(walk.base[2]-z);
            transport_sq = peak * peak;
        }
        let max_speed = motion::AXIS_SPEED_LIMIT * std::f64::consts::SQRT_2;
        let reach = |transport: f64| r + h * (speed + transport).min(max_speed);
        // A fast stroke can end on dry land. Include the faster dry
        // movement and possible floor transport after crossing the bank.
        let stroke = walk.input.mover_velocity.filter(|_| drive.is_none());
        let radius = motion::body_radius(&dims);
        // A fixed goal can turn a level walk into a dive (or vice versa)
        // during the inner steps. Cover both directions in the query.
        let can_redirect = walk.can_swim && walk.destination.is_some() && h * speed > radius;
        let dry_speed = if can_redirect { speed } else { horizontal_sq(walk.input.move_dir).sqrt() * speed };
        let crossing = walk.can_swim && h * dry_speed > radius;
        let swimming_only = stroke.is_some() && !crossing;
        let horizontal = if swimming_only { r } else { reach(transport_sq.sqrt()) };
        let travel = stroke.unwrap_or(asm.lin_vel);
        let vertical = if walk.can_swim {
            travel[1].abs().max(walk.swim_y.abs().min(1.) * speed * physics_water::SWIM_SPEED)
        } else {
            0.
        };
        let mut area =
            Aabb3::from_center_extents(asm.pos, [horizontal, dims.root_half[1], horizontal])
                .swept(scale3(travel, h));
        if drive.is_some() {
            if let Some(target) = walk.input.mover_velocity {
                let extents = [horizontal, dims.root_half[1], horizontal];
                area.include(Aabb3::from_center_extents(add3(asm.pos, scale3(target, h)), extents));
            }
        }
        area.min[1] -= dims.leg + motion::GROUND_SNAP + walk.params.gravity * h * h;
        // On entry a downward stroke may exceed the current fall speed.
        // The sweep already includes travel down to the old velocity.
        if can_redirect {
            area.min[1] -= (h * (speed + travel[1].min(0.))).max(0.);
        } else if walk.can_swim && stroke.is_none() && walk.swim_y < 0. {
            area.min[1] -= h * (vertical + travel[1].min(0.)).max(0.);
        }
        area.max[1] += dims.leg + motion::HEAD_ABOVE_ROOT;
        if stroke.is_none() {
            area.max[1] += h * speed;
        }
        // A landing can reach a second, faster conveyor in this tick.
        // Recheck newly included supports before fixing the stride count.
        let [px, py, pz] = asm.pos;
        let lowest_support = area.min[1];
        let mut previous = None;
        let mut covered = horizontal;
        let mut expansions = 0;
        let mut landing_spin: f64 = 0.;
        let transport = loop {
            self.fill(ctx, cols, area, asm.character_id, |id| {
                assembly_ignores_part(asm, id, no_collide)
            });
            if swimming_only {
                break transport_sq.sqrt();
            }
            let prospective = self.indices.as_slice();
            for (slot, &index) in prospective.iter().enumerate() {
                let b = &cols.get(index).bounds;
                if b.min[1] > py || b.max[1] < lowest_support
                    || previous.is_some_and(|prior: Aabb3| b.overlaps(&prior, TOUCH_MARGIN))
                {
                    continue;
                }
                let surface = surface_motion(&mut self.velocity, ctx, cols, index);
                if !asm.grounded {
                    landing_spin = landing_spin.max(surface.angular[1].abs());
                }
                let velocity = surface.at([px, b.max[1], pz]);
                transport_sq = transport_sq.max(horizontal_sq(velocity));
                if surface.angular[0] != 0. || surface.angular[2] != 0. {
                    // Pitch or roll can cancel translation at the top of
                    // the bounds but amplify it at a lower landing point.
                    // Horizontal velocity is affine in height, so its maximum
                    // magnitude over the reachable interval is at an endpoint.
                    let shape = self.world.collider(slot as u32);
                    let flat = shape.kind == ShapeKind::Block
                        && shape.rotation[3..6].iter().any(|v| v.abs() == 1.);
                    if !flat {
                        let lower = surface.at([px, b.min[1].max(lowest_support), pz]);
                        transport_sq = transport_sq.max(horizontal_sq(lower));
                    }
                }
            }
            // A diagonal fall can start on the rotation axis and land
            // off-axis. Bound the added tangent speed at touchdown by
            // |omega| times the maximum airborne horizontal displacement.
            let transport = transport_sq.sqrt() + landing_spin * h * dry_speed;
            let required = reach(transport);
            if required <= covered {
                break transport;
            }
            // Bound repeated broad-phase work on a staircase of belts.
            // One final full-speed sweep covers every clamped stride.
            let next = if expansions >= 2 { reach(max_speed) } else { required };
            previous = Some(area);
            for axis in [0, 2] {
                area.min[axis] -= next - covered;
                area.max[axis] += next - covered;
            }
            covered = next;
            expansions += 1;
        };
        let walk = asm.walk.as_mut().unwrap();
        walk.motion.position = asm.pos;
        walk.motion.velocity = asm.lin_vel;
        walk.motion.grounded = asm.grounded;
        walk.input.facing = walk.grip.unwrap_or([-asm.rot[2], -asm.rot[8]]);
        let indices = &self.indices;
        let start = asm.pos;
        let mut touch = |index: u32, hit: Option<motion::BodyContact>, remaining: f64| {
            let col = cols.get(indices[index as usize]);
            if let (Some(frame), Some((motion, bounds))) = (summaries.as_deref_mut(), sample) {
                if asm.can_collide && col.can_collide {
                    if let Some(hit) = hit {
                        let end = frame.time;
                        frame.time -= remaining;
                        frame.fixed(&asm.root_id, motion.controller(sub3(hit.position,start),hit.velocity), col,
                            summaries::Face { point: hit.point, normal: hit.normal, area: 0., length: 0. });
                        frame.time = end;
                    } else {
                        frame.fixed(&asm.root_id, motion, col, summaries::Face::nearest(bounds, col.bounds));
                    }
                }
            }
            if asm.can_touch && col.can_touch {
                insert_ordered_pair(contacts, &asm.root_id, &col.id);
            }
        };
        // A single convex solid cannot form separated ladder rungs.
        let climb = walk.climb
            && (self.indices.len() > 1
                || (!self.indices.is_empty() && self.world.collider(0).climbable));
        // Keep consecutive body samples close enough that a thin obstacle
        // cannot fall between them. Normal walks still need just one step.
        // Reuse the swept candidate set and bound work for extreme input.
        let horizontal_speed = match stroke {
            Some(v) if swimming_only => horizontal_sq(v).sqrt(),
            _ if drive.is_some() => dry_speed + transport +
                horizontal_sq(asm.lin_vel).max(horizontal_sq(walk.input.mover_velocity.unwrap_or_default())).sqrt(),
            _ => dry_speed + transport,
        };
        let stride = h * horizontal_speed.max(vertical);
        let steps = if stride <= radius {
            1
        } else {
            // Motion clamps each component before moving. A fixed 32-step
            // cap left small rigs able to tunnel on fast conveyors.
            (stride.min(max_speed * h) / radius).ceil().max(1.) as usize
        };
        let mut loose = std::mem::take(&mut walk.loose);
        let turn = std::mem::take(&mut walk.turn);
        let water = self.water.filter(|_| walk.can_swim);
        let mut last_landing = None;
        for step in 0..steps {
            walk.coasting = walk.outcome.is_some();
            // Water::step already sampled the initial footprint.
            if let Some(pools) = water.filter(|_| step != 0) {
                let bounds = Aabb3::from_center_extents(walk.motion.position, asm.half_size);
                let depth=physics_water::pool_depth(ctx,pools,bounds).1;
                walk.water(depth, walk.motion.position, h / steps as f64);
                swim_stroke = walk.input.mover_velocity;
                if walk.input.mover_velocity.is_some() {
                    loose = false;
                }
            }
            // Terrain sampling rewrites the stroke when entering or
            // leaving water. Keep the constraint independent of that
            // input, and swim only along its unconstrained directions.
            let mut driven;
            let mut params = walk.params;
            let input = if let Some(((_, axes), limit)) = drive {
                driven = walk.input;
                driven.mover_velocity = Some(solved_velocity);
                driven.mover_axes = axes;
                driven.mover_max_accel = limit;
                if driven.forced == Some(motion::SWIMMING) {
                    let stroke = swim_stroke.unwrap_or_default();
                    walk.motion.velocity = axes.apply(stroke, walk.motion.velocity);
                    driven.no_gravity = true;
                    driven.keep_velocity = true;
                }
                if walk.vertical_accel != 0. {
                    // Apply the external force before the servo spends its
                    // own budget, even if the drive controls another axis.
                    params.gravity = if driven.no_gravity { 0. } else { params.gravity }
                        - walk.vertical_accel;
                    driven.no_gravity = false;
                }
                if force_only {
                    driven.mover_velocity = None;
                    driven.mover_max_accel = None;
                }
                &driven
            } else { &walk.input };
            let m = &mut walk.motion;
            let previous = m.state;
            let was_grounded = m.grounded;
            // Keep takeoff velocity separate from the next support sample.
            // The foot cast needs it even if we land during this substep.
            if !loose {
                params.launch_drift = [walk.base[0], walk.base[2]];
            }
            let [px, py, pz] = m.position;
            let mut rotating = None;
            // Support can end during this step. Capture the previous base
            // before the floor callback can replace it with another surface.
            let mut drift = [walk.base[0], walk.base[2]];
            let landing = m.step_with_contacts(
                &self.world,
                &dims,
                &params,
                input,
                h / steps as f64,
                &mut self.scratch,
                climb,
                sample.is_some(),
                |floor| {
                    // A thin loose platform can be within ground-snap
                    // range of the map below. It wins until the pair
                    // solver stops reporting support.
                    if let Some(floor) = floor
                        .filter(|f| !loose || f.height >= py - dims.root_half[1] - dims.leg - 1e-6)
                    {
                        loose = false;
                        let index = indices[floor.collider as usize];
                        let motion = surface_motion(&mut self.velocity, ctx, cols, index);
                        walk.base = motion.at(floor.support_point([px, py, pz], dims.root_half));
                        // Pitch and roll change vertical contact velocity as
                        // the rider moves, even when the path has no yaw.
                        if motion.angular != [0.; 3] {
                            rotating = Some((motion, floor));
                        }
                        return (walk.base, motion.angular[1], [0.; 2]);
                    }
                    if loose { (walk.base, turn.yaw, turn.drift) }
                    // Free walking already includes the inherited velocity.
                    // A line drive still needs the absolute steering base.
                    else if input.mover_velocity.is_none() { ([0.; 3], 0., [0.; 2]) }
                    else { (walk.base, 0., [0.; 2]) }
                },
                |index, hit| {
                    if let Some(hit) = &hit { hit.clip_launch(&mut drift); }
                    let fraction = hit.as_ref().map_or(1., |c| c.fraction);
                    let remaining = (steps as f64 - step as f64 - fraction) * (h / steps as f64);
                    touch(index, hit, remaining);
                },
            );
            if !loose && !m.grounded {
                // Save only the free component for subsequent airborne
                // steps, even if the script removes the drive this frame.
                if input.mover_velocity.is_some() {
                    drift = input.mover_axes.free_launch_motion(drift);
                }
                walk.base[0] = drift[0];
                walk.base[2] = drift[1];
            }
            if let (Some(floor), Some(hit)) = (m.floor, landing) {
                let remaining = (steps as f64 - step as f64 - hit.fraction) * (h / steps as f64);
                touch(floor.collider, Some(hit), remaining);
                last_landing = Some(floor.collider);
            }
            if let Some((surface, floor)) = rotating {
                // Use the actual destination after wall clipping for running
                // feedback, relative velocity and subsequent takeoff.
                walk.base = surface.at(floor.support_point(m.position, dims.root_half));
            } else if loose && turn.yaw != 0. {
                let dt = h / steps as f64;
                walk.base[0] += turn.yaw * (m.position[2] - pz - turn.drift[1] * dt);
                walk.base[2] -= turn.yaw * (m.position[0] - px - turn.drift[0] * dt);
            }
            if m.state != previous {
                match m.state {
                    motion::SWIMMING => m.record_entry_speed(len3(m.velocity)),
                    motion::CLIMBING => m.record_entry_speed(m.velocity[1]),
                    motion::RUNNING => m.record_entry_speed(
                        (m.velocity[0] - walk.base[0]).hypot(m.velocity[2] - walk.base[2])
                    ),
                    _ => {}
                }
            }
            walk.climbing_goal |= m.state == motion::CLIMBING;
            if let Some(target) = walk.destination {
                let remaining = sub3(target, m.position);
                // A fall can finish with no horizontal crossing at all.
                // Latch arrival before the next substep transports the
                // rider off the destination on a moving floor.
                if !was_grounded && m.grounded && m.state != motion::SWIMMING
                    && remaining[0].hypot(remaining[2]) <= MOVE_TO_ARRIVAL_RADIUS
                    && !walk_goal_pending(remaining[1], walk.goal_feet, walk.climbing_goal, true)
                {
                    walk.finish_goal(true);
                } else {
                    walk.check_goal(sub3(target, [px, py, pz]), remaining, false);
                }
            }
        }
        let m = &walk.motion;
        // Only an uninterrupted ballistic step can be rewound as one arc.
        // A roof, stroke, speed cap or landing may have changed the path.
        let lift = walk.input.mover_max_accel.is_some() || walk.vertical_accel != 0.;
        let bend = if lift { 0.5 * (m.velocity[1] - asm.lin_vel[1]) * h }
            else { -0.5 * walk.params.gravity * h * h };
        walk.arc_bend = if !m.grounded
            && (m.position[1] - start[1] - (asm.lin_vel[1] * h + bend)).abs() < 1e-8
            && (lift || (m.velocity[1] - asm.lin_vel[1] + walk.params.gravity * h).abs() < 1e-8)
        { bend } else { 0. };
        if m.state == motion::CLIMBING {
            walk.base = [0.; 3];
        }
        asm.pos = m.position;
        asm.lin_vel = m.velocity;
        asm.grounded = m.grounded && m.state != motion::SWIMMING;
        if m.state == motion::CLIMBING {
            // A ladder can be grabbed before the body finishes turning.
            // Keep casting towards it when the input stops or reverses.
            let [x, _, z] = walk.input.move_dir;
            let length = x.hypot(z);
            if walk.grip.is_none() && length > 1.0e-3 {
                walk.grip = Some([x / length, z / length]);
            }
        } else {
            walk.grip = None;
            if walk.rotate {
                let facing = crate::live_physics::prediction_facing::Facing::default();
                asm.rot = facing.turn(asm.rot, walk.input.move_dir, h, Some(m.state), false);
                asm.step_extents = world_extents(&asm.rot, dims.root_half);
            }
        }
        if let Some(floor) = m.floor {
            asm.floor_index = Some(indices[floor.collider as usize]);
            if last_landing != Some(floor.collider)
                && (asm.pos[1] - dims.root_half[1] - dims.leg - floor.height).abs() < TOUCH_MARGIN {
                touch(floor.collider, None, 0.);
            }
        }
    }
}

const PLASTIC: i32 = 256;

/// Use the support actually selected by the solver. A terrain cell and
/// another moving assembly can be floors too; a nearby wall cannot.
pub(super) fn publish_floor(
    lua: &Lua,
    ctx: &world::WorldRef,
    hid: &str,
    asm: &SimulatedAssembly,
    cols: Colliders<'_>,
    assemblies: &[SimulatedAssembly],
    last: &mut Option<(usize, i32)>,
) -> mlua::Result<()> {
    let material_of = |id: &str| {
        let w = ctx.borrow();
        if geometry::fixed_mesh(&w, id) {
            if let Some(code) = geometry::part_hit_material(&w, id).ok().and_then(|n| i32::try_from(n).ok()) {
                return code;
            }
        }
        read_enum_val(ctx, id, "Material")
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(PLASTIC)
    };
    let next = if !asm.grounded {
        geometry::terrain_voxels::MATERIAL_AIR
    } else if let Some((body, member)) = asm.resting_on {
        material_of(assemblies[body].support_id(member))
    } else if let Some(index) = asm.floor_index {
        if let Some((_, material)) = last.filter(|(i, _)| *i == index) {
            material
        } else {
            let col = cols.get(index);
            let material = match col.surface {
                ColliderSurface::Terrain(code) => code,
                ColliderSurface::Slot(code, _) => i32::from(code),
                _ => material_of(&col.id),
            };
            *last = Some((index, material));
            material
        }
    } else {
        PLASTIC
    };
    publish_material(lua, ctx, hid, next)
}

pub(crate) fn publish_material(lua: &Lua, ctx: &world::WorldRef, hid: &str, next: i32) -> mlua::Result<()> {
    let current = {
        let w = ctx.borrow();
        let Some(node) = w.nodes.peek(hid) else {
            return Ok(());
        };
        node.local_overrides
            .get("FloorMaterial")
            .or_else(|| node.properties.get("FloorMaterial"))
            .and_then(|v| v["$enum"]["value"].as_i64().or_else(|| v.as_i64()))
            .or_else(|| {
                node.projected
                    .as_ref()
                    .and_then(|_| read_enum_val(ctx, hid, "FloorMaterial"))
            })
            .unwrap_or(PLASTIC as i64)
    };
    if current != next as i64 {
        world::set_engine_property(
            ctx,
            hid,
            "FloorMaterial",
            json!({"$enum":{"type":"Material","value":next}}),
            None,
        )?;
        world::emit_property_changed_direct(lua, ctx, hid, "FloorMaterial")?;
    }
    Ok(())
}
