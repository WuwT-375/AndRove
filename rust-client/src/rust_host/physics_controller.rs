//! Local ControllerManager drives, resolved against the selected rigid assembly.
use super::*;
type V = [f64; 3];

pub(super) fn local(ctx: &world::WorldRef, manager: &str) -> bool {
    let w = ctx.borrow();
    w.nodes.server_owned(manager) != Some(true) || w.nodes.local_revision(manager).unwrap_or(0) != 0
}

pub(super) fn install(ctx: &world::WorldRef) {
    for key in ["FacingDirection", "UpDirection", "MovingDirection"] {
        world::register_keyed_setter(ctx, key, set_direction);
    }
    world::register_class_keyed_getter(ctx, "ControllerBase", "Active", |lua, ctx, id, _| {
        let Some(parent) = ctx.borrow().nodes.live_parent(id) else {
            return Ok(Some(Value::Boolean(false)));
        };
        let active = world::is_a(ctx, &parent, "ControllerManager")
            && read_ref(ctx, &parent, "ActiveController").as_deref() == Some(id)
            && Drive::read(lua, ctx, &parent)?.is_some_and(|d| d.active());
        Ok(Some(Value::Boolean(active)))
    });
}

fn set_direction(
    lua: &Lua,
    ctx: &world::WorldRef,
    id: &str,
    key: &str,
    value: Value,
) -> mlua::Result<bool> {
    if !world::is_a(ctx, id, "ControllerManager") {
        return Ok(false);
    }
    let Value::Vector(v) = value else {
        return Err(mlua::Error::runtime(format!("{key} expects Vector3")));
    };
    // Work in f64 so even very large or tiny finite Vector3 inputs can
    // be normalized without overflowing or underflowing the squared length.
    let input = [v.x(), v.y(), v.z()].map(f64::from);
    let length = len3(input);
    if !length.is_finite() || (key == "UpDirection" && length == 0.) {
        return Ok(true);
    }
    // A zero facing vector releases yaw control. MovingDirection also
    // retains analog input below full speed.
    let result = if length > 0. && (key != "MovingDirection" || length > 1.) {
        scale3(input, length.recip())
    } else {
        input
    };
    let stored = result.map(|n| f64::from(n as f32));
    world::set_property(lua, ctx, id, key, json!({"$vector3":stored}))?;
    Ok(true)
}

// Store the last published state separately from the live getter. Reading Active
// between simulation boundaries must not consume the next notification.
pub(super) fn publish(
    lua: &Lua,
    ctx: &world::WorldRef,
    scene: &str,
    explicit: bool,
    selected: Option<&HashSet<Arc<str>>>,
) -> mlua::Result<()> {
    if selected.is_some_and(HashSet::is_empty) {
        return Ok(());
    }
    let ids = ctx.borrow().nodes.class_ids_unordered(&[
        "GroundController",
        "AirController",
        "ClimbController",
        "SwimController",
    ]);
    let mut changes = Vec::new();
    for id in ids {
        let parent = ctx.borrow().nodes.live_parent(&id);
        if selected.is_some_and(|ids| parent.as_deref().is_none_or(|p| !ids.contains(p))) {
            continue;
        }
        let previous = read_bool(ctx, &id, "Active") == Some(true);
        let mut active = false;
        if let Some(manager) = parent.filter(|p| world::is_a(ctx, p, "ControllerManager")) {
            if !explicit && !local(ctx, &manager) {
                continue;
            }
            match joint_graph::world_root(ctx, &manager) {
                Some(root) if root != scene => continue,
                Some(_) if read_ref(ctx, &manager, "ActiveController").as_deref() == Some(&id) => {
                    active = Drive::read(lua, ctx, &manager)?.is_some_and(|d| d.active());
                }
                _ => {}
            }
        } else if ctx.borrow().nodes.server_owned(&id) == Some(true) {
            continue;
        }
        if active != previous && ctx.borrow().nodes.is_live(&id) {
            world::set_engine_property(ctx, &id, "Active", Json::Bool(active), None)?;
            changes.push((active, id));
        }
    }
    // Publish releases first, with both sides already updated on a switch.
    changes.sort_unstable();
    for (_, id) in changes {
        if ctx.borrow().nodes.is_live(&id) {
            world::emit_property_changed_direct(lua, ctx, &id, "Active")?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Contact {
    normal: V,
    point: V,
    base: V,
    spin: V,
    transport: V,
}

#[derive(Clone, Copy)]
pub(super) struct ManualFrame {
    point: V,
    normal: V,
}

pub(super) struct ManualSample {
    pub(super) support: String,
    pub(super) scene: String,
    point: V,
    normal: V,
    local: ManualFrame,
}

fn floor_motion(ctx: &world::WorldRef, floor: &str, point: V) -> (V, V) {
    support_point_motion(ctx, floor, point, || {
        read_part_frame(ctx, floor).map_or(point, |(p, _)| p)
    })
}

enum SwimTurn {
    Full([f64; 9]),
    FacingOnly,
    Limited { rates: V, torques: V },
}

enum Mode {
    Climb {
        contact: Option<Contact>,
        force: f64,
    },
    Swim(SwimTurn),
    Air {
        force: f64,
        coast: bool,
        spin: bool,
        torque: f64,
    },
    Ground {
        contact: Option<Contact>,
        offset: f64,
        stand: f64,
        lift: f64,
        acceleration_limit: f64,
        braking_limit: f64,
        traction: Traction,
    },
}

// One drive lives for one explicit step. Reuse the surface while successive
// substeps hit the same part (or the same terrain material).
struct Traction {
    controller: SurfaceProps,
    floor: String,
    material: i64,
    coefficient: f64,
}

impl Traction {
    fn sample(&mut self, ctx: &world::WorldRef, floor: &str, material: i64) {
        if self.floor == floor && self.material == material {
            return;
        }
        let mut surface = if ctx.borrow().nodes.class_name(floor) == Some("Terrain") {
            material_surface(material)
        } else {
            read_surface_props(ctx, floor)
        };
        // Even a default floor participates in the controller's weight blend.
        surface.customized = true;
        self.coefficient = combine_surface_props(self.controller, surface).0;
        self.floor.clear();
        self.floor.push_str(floor);
        self.material = material;
    }
}

pub(super) struct Drive {
    pub(super) root: String,
    arc: Option<(V, V)>,
    sensor: Option<Probe>,
    manual_support: Option<(String, String)>,
    manual_inactive: bool,
    mode: Mode,
    up: V,
    facing: V,
    turn: f64,
    speed: f64,
    input: V,
    balance: f64,
    torque: f64,
}
struct Probe {
    id: String,
    mount: String,
    filter: Option<Box<part_sensor::StepProbe>>,
}

fn bounded(v: V, max: f64) -> V {
    let length = len3(v);
    if length > max && length > 0. {
        scale3(v, max / length)
    } else {
        v
    }
}
fn plane(v: V, n: V) -> V {
    sub3(v, scale3(n, dot3(v, n)))
}

// Membership and dimensions are fixed for this solve. Borrow IDs from the
// world scan, not the assemblies, so the solver can mutate bodies between probes.
pub(super) fn sensor_scene<'a>(
    bodies: &[SimulatedAssembly],
    lookup: &MemberLookup<'a>,
) -> geometry::SensorScene<'a> {
    let mut scene = geometry::SensorScene::default();
    for (owner, body) in bodies.iter().enumerate() {
        for (member, m) in body.parts().enumerate().filter(|(_, m)| m.can_collide) {
            let (&id, _) = lookup.get_key_value(m.id).expect("indexed controller scene member");
            scene.displaced.insert(id);
            scene.poses.push(geometry::SensorPose {
                id,
                owner,
                member,
                pos: [0.; 3],
                rot: IDENTITY_ROT,
                radius: len3(m.half_size),
            });
        }
    }
    scene
}

fn cached_frame(
    lua: &Lua, ctx: &world::WorldRef, sensor: &str, floor: &str, scene: &str, point: V, normal: V,
) -> Option<ManualFrame> {
    let state = lua.app_data_ref::<LocalPhysicsRef>()?;
    let state = state.0.try_borrow().ok()?;
    let sample = state.manual_samples.get(sensor)?;
    (state.world_uid == ctx.borrow().uid && sample.support == floor && sample.scene == scene
        && sample.point == point && sample.normal == normal).then_some(sample.local)
}

impl Drive {
    pub(super) fn needs_probe(&self) -> bool {
        self.sensor.is_some()
    }

    pub(super) fn sample_poses(scene: &mut geometry::SensorScene<'_>, bodies: &[SimulatedAssembly]) {
        for pose in &mut scene.poses {
            (pose.pos, pose.rot) = Self::frame(&bodies[pose.owner], pose.member);
        }
    }
    fn frame(body: &SimulatedAssembly, member: usize) -> (V, [f64; 9]) {
        body.members.get(member).map_or((body.pos, body.rot), |m| {
            (
                add3(body.pos, mul_mat_vec(&body.rot, m.rel_pos)),
                mul_mat(&body.rot, &m.rel_rot),
            )
        })
    }

    pub(super) fn active(&self) -> bool {
        if self.manual_inactive { return false; }
        match self.mode {
            Mode::Ground { contact, .. } | Mode::Climb { contact, .. } => contact.is_some(),
            _ => true,
        }
    }

    pub(super) fn read(lua: &Lua, ctx: &world::WorldRef, id: &str) -> mlua::Result<Option<Self>> {
        let Some(root) = read_ref(ctx, id, "RootPart") else {
            return Ok(None);
        };
        let Some(active) = read_ref(ctx, id, "ActiveController") else {
            return Ok(None);
        };
        let Some(scene) = joint_graph::world_root(ctx, id) else {
            return Ok(None);
        };
        if ctx.borrow().nodes.live_parent_str(&active).as_deref() != Some(id)
            || joint_graph::world_root(ctx, &root).as_ref() != Some(&scene)
            || read_bool(ctx, &root, "Anchored") != Some(false)
        {
            return Ok(None);
        }
        let graph = joint_graph::Graph::build(ctx, joint_graph::Scope::Rigid)?;
        let connected = if graph.incident.contains_key(&root) {
            graph.connected(&root, true)?
        } else {
            Vec::new()
        };
        if connected
            .iter()
            .any(|part| read_bool(ctx, part, "Anchored") == Some(true))
        {
            return Ok(None);
        }
        let prop = |key, default| read_number(ctx, &active, key).unwrap_or(default).max(0.);
        let up = normalize3(read_vec3_prop(ctx, id, "UpDirection").unwrap_or([0., 1., 0.]));
        if up == [0.; 3] {
            return Ok(None);
        }
        let turn = read_number(ctx, id, "BaseTurnSpeed").unwrap_or(8.).max(0.);
        let rigid = read_bool(ctx, &active, "BalanceRigidityEnabled") == Some(true);
        let mut facing = normalize3(read_vec3_prop(ctx, id, "FacingDirection").unwrap_or_default());
        let climbing = world::is_a(ctx, &active, "ClimbController");
        let mut automatic = None;
        let mut manual_support = None;
        let mut manual_inactive = false;
        let speed = read_number(ctx, id, "BaseMoveSpeed").unwrap_or(16.).max(0.)
            * prop("MoveSpeedFactor", 1.);
        let mut input = bounded(read_vec3_prop(ctx, id, "MovingDirection").unwrap_or_default(), 1.);
        let swimming = world::is_a(ctx, &active, "SwimController");
        if !swimming && !climbing {
            // Vertical input must select coast/brake despite projection roundoff.
            let lateral = plane(input, up);
            input = if dot3(lateral, lateral) <= dot3(input, input) * (8. * f64::EPSILON).powi(2) {
                [0.; 3]
            } else {
                lateral
            };
        }
        let mode = if swimming {
            Mode::Swim(if rigid && facing != [0.; 3] {
                let right = cross3(facing, up);
                if len3(right) > f32::EPSILON as f64 {
                    let [x, y, z] = normalize3(right);
                    let [u, v, w] = cross3([x, y, z], facing);
                    SwimTurn::Full([x, u, -facing[0], y, v, -facing[1], z, w, -facing[2]])
                } else {
                    SwimTurn::FacingOnly
                }
            } else if rigid {
                SwimTurn::Limited { rates: [f64::INFINITY; 3], torques: [f64::INFINITY; 3] }
            } else {
                SwimTurn::Limited {
                    rates: [
                        turn * prop("PitchSpeedFactor", 1.),
                        turn,
                        turn * prop("RollSpeedFactor", 1.),
                    ],
                    torques: [
                        prop("PitchMaxTorque", 10000.),
                        f64::INFINITY,
                        prop("RollMaxTorque", 10000.),
                    ],
                }
            })
        } else if world::is_a(ctx, &active, "AirController") {
            Mode::Air {
                force: prop("MoveMaxForce", 1000.),
                coast: read_bool(ctx, &active, "MaintainLinearMomentum") != Some(false),
                spin: read_bool(ctx, &active, "MaintainAngularMomentum") != Some(false),
                torque: prop("TurnMaxTorque", 10000.),
            }
        } else if climbing || world::is_a(ctx, &active, "GroundController") {
            let Some(sensor) = read_ref(
                ctx,
                id,
                if climbing {
                    "ClimbSensor"
                } else {
                    "GroundSensor"
                },
            ) else {
                return Ok(None);
            };
            if !world::is_a(ctx, &sensor, "ControllerPartSensor")
                || joint_graph::world_root(ctx, &sensor).as_ref() != Some(&scene)
            {
                return Ok(None);
            }
            part_sensor::update(lua, ctx, &sensor)?;
            let mut traction = Traction {
                controller: SurfaceProps {
                    friction: prop("Friction", 2.),
                    friction_weight: prop("FrictionWeight", 1.),
                    customized: true,
                    ..SurfaceProps::default()
                },
                floor: String::new(),
                material: -1,
                coefficient: 0.,
            };
            let manual = read_enum_val(ctx, &sensor, "UpdateType") == Some(1);
            let sensed = read_ref(ctx, &sensor, "SensedPart");
            let contact = sensed.as_deref().and_then(|floor| {
                // A manual sample can outlive a weld edit. Reject support
                // anywhere in the driven assembly without clearing the sample.
                if floor == root || connected.iter().any(|part| part == floor)
                    || joint_graph::world_root(ctx, floor).as_ref() != Some(&scene)
                {
                    return None;
                }
                let (point, _) =
                    parse_cframe_json(&world::get_property(ctx, &sensor, "HitFrame").ok()?)?;
                let normal = normalize3(read_vec3_prop(ctx, &sensor, "HitNormal").unwrap_or(up));
                // A cached manual contact can face a different direction now.
                // Keep the original sample for matching and substep refresh,
                // even if the original normal no longer agrees with manager up.
                let current = if manual {
                    cached_frame(lua, ctx, &sensor, floor, &scene, point, normal)
                        .and_then(|frame| read_part_frame(ctx, floor)
                            .map(|(_, rot)| normalize3(mul_mat_vec(&rot, frame.normal))))
                        .unwrap_or(normal)
                } else { normal };
                if climbing {
                    facing = scale3(normalize3(plane(current, up)), -1.);
                    if facing == [0.; 3] {
                        if !manual { return None; }
                        manual_inactive = true;
                    }
                } else {
                    if dot3(current, up) <= 1e-6 {
                        if !manual { return None; }
                        // The same sample may become usable during this solve.
                        manual_inactive = true;
                    }
                    traction.sample(ctx, floor, read_enum_val(ctx, &sensor, "SensedMaterial").unwrap_or(-1));
                }
                let (base, spin) = floor_motion(ctx, floor, point);
                let transport = if spin != [0.; 3] && read_bool(ctx, floor, "Anchored") == Some(false) {
                    read_vec3_prop(ctx, floor, "AssemblyLinearVelocity").unwrap_or_default()
                } else {
                    [0.; 3]
                };
                Some(Contact {
                    normal,
                    point,
                    base,
                    spin,
                    transport,
                })
            });
            if manual {
                manual_support = sensed.map(|floor| (sensor, floor));
            } else {
                automatic = ctx
                    .borrow()
                    .nodes
                    .live_parent(&sensor)
                    .filter(|mount| *mount == root || connected.contains(mount))
                    .map(|mount| (sensor, mount));
            }
            if automatic.is_none() && contact.is_none() {
                return Ok(None);
            }
            if climbing {
                Mode::Climb {
                    contact,
                    force: prop("MoveMaxForce", 10000.),
                }
            } else {
                // AccelerationTime is measured to the requested speed;
                // DecelerationTime is measured from full speed to rest.
                let rate = |target: f64, time: f64| {
                    if time > 0. && target > 0. { target / time } else { f64::INFINITY }
                };
                Mode::Ground {
                    contact,
                    offset: prop("GroundOffset", 1.),
                    stand: prop("StandForce", 10000.),
                    lift: prop("StandSpeed", 100.),
                    acceleration_limit: rate(speed * len3(input), prop("AccelerationTime", 0.)),
                    braking_limit: rate(speed, prop("DecelerationTime", 0.)),
                    traction,
                }
            }
        } else {
            return Ok(None);
        };
        if !matches!(mode, Mode::Swim(_)) {
            facing = normalize3(plane(facing, up));
        }
        Ok(Some(Self {
            root,
            arc: None,
            sensor: automatic.map(|(id, mount)| Probe { id, mount, filter: None }),
            manual_support,
            manual_inactive,
            mode,
            up,
            input,
            facing,
            turn: if climbing {
                if rigid {
                    f64::INFINITY
                } else {
                    prop("BalanceSpeed", 100.)
                }
            } else {
                turn * prop("TurnSpeedFactor", 1.)
            },
            speed,
            balance: if rigid {
                f64::INFINITY
            } else {
                prop("BalanceSpeed", 100.)
            },
            torque: if rigid {
                f64::INFINITY
            } else {
                prop("BalanceMaxTorque", 10000.)
            },
        }))
    }

    // Keep the sample in the sensed member's coordinates, not the assembly
    // root's: the latter can change when a weld joins or splits the platform.
    pub(super) fn manual_frame(
        &mut self, ctx: &world::WorldRef, scene: &str, lookup: &MemberLookup<'_>, bodies: &[SimulatedAssembly],
        samples: &mut HashMap<String, ManualSample>,
    ) -> Option<(usize, usize, ManualFrame)> {
        let (sensor, support) = self.manual_support.as_ref()?;
        let moving = lookup.get(support.as_str()).copied();
        let c = match self.mode {
            Mode::Ground { contact, .. } | Mode::Climb { contact, .. } => contact?,
            _ => return None,
        };
        let (pos, rot) = match moving {
            Some((index, member)) => Self::frame(&bodies[index], member),
            None => read_part_frame(ctx, support)?,
        };
        let local = if let Some(old) = samples.get(sensor).filter(|old|
            old.support == *support && old.scene == scene && old.point == c.point && old.normal == c.normal
        ) {
            old.local
        } else {
            let inverse = transpose_mat(&rot);
            let local = ManualFrame {
                point: mul_mat_vec(&inverse, sub3(c.point, pos)),
                normal: mul_mat_vec(&inverse, c.normal),
            };
            samples.insert(sensor.clone(), ManualSample {
                support: support.clone(), scene: scene.to_owned(), point: c.point, normal: c.normal, local,
            });
            local
        };
        if let Some((index, member)) = moving {
            return Some((index, member, local));
        }
        // Anchors and bodies excluded from this solve keep a fixed pose
        // throughout the step, but scripts can move them between steps.
        let point = add3(pos, mul_mat_vec(&rot, local.point));
        let normal = normalize3(mul_mat_vec(&rot, local.normal));
        let base = add3(c.base, cross3(c.spin, sub3(point, c.point)));
        self.apply_manual_contact(Contact { point, normal, base, ..c });
        None
    }

    pub(super) fn refresh_manual(&mut self, floor: &SimulatedAssembly, member: usize, frame: &ManualFrame) {
        let (pos, rot) = Self::frame(floor, member);
        let point = add3(pos, mul_mat_vec(&rot, frame.point));
        let normal = normalize3(mul_mat_vec(&rot, frame.normal));
        let sample = Contact {
            point, normal, transport: floor.lin_vel, spin: floor.ang_vel,
            base: add3(floor.lin_vel, cross3(floor.ang_vel, sub3(point, floor.center()))),
        };
        self.apply_manual_contact(sample);
    }

    fn apply_manual_contact(&mut self, sample: Contact) {
        self.manual_inactive = false;
        let normal = sample.normal;
        match &mut self.mode {
            Mode::Ground { contact, .. } => {
                *contact = (dot3(normal, self.up) > 1e-6).then_some(sample);
            }
            Mode::Climb { contact, .. } => {
                self.facing = scale3(normalize3(plane(normal, self.up)), -1.);
                *contact = (self.facing != [0.; 3]).then_some(sample);
            }
            _ => {}
        }
    }

    // During a long explicit step the world still holds the starting
    // transform. Sample from the integrated pose without publishing it.
    pub(super) fn refresh(
        &mut self,
        ctx: &world::WorldRef,
        scene: &str,
        index: usize,
        bodies: &[SimulatedAssembly],
        lookup: &MemberLookup<'_>,
        moving: &geometry::SensorScene<'_>,
    ) -> mlua::Result<()> {
        let Some(Probe { id, mount, filter }) = &mut self.sensor else {
            return Ok(());
        };
        match &mut self.mode {
            Mode::Climb { contact, .. } | Mode::Ground { contact, .. } => *contact = None,
            _ => return Ok(()),
        }
        let b = &bodies[index];
        let Some(&(_, member)) = lookup.get(mount.as_str()) else {
            return Ok(());
        };
        let (p, rot) = Self::frame(b, member);
        let Some((hit, position)) = part_sensor::probe_at(
            ctx, id, scene, mount, p, rot, Some((moving, index, filter, Some(b))),
        )?
        else {
            return Ok(());
        };
        let (velocity, spin, transport) = if let Some(&(target, _)) = lookup.get(hit.id.as_str()) {
            let floor = &bodies[target];
            (add3(
                floor.lin_vel,
                cross3(floor.ang_vel, sub3(position, floor.center())),
            ), floor.ang_vel, floor.lin_vel)
        } else {
            let (velocity, spin) = floor_motion(ctx, &hit.id, position);
            (velocity, spin, [0.; 3])
        };
        let sample = Contact {
            normal: hit.normal,
            point: position,
            base: velocity,
            spin,
            transport,
        };
        match &mut self.mode {
            Mode::Climb { contact, .. } => {
                self.facing = scale3(normalize3(plane(hit.normal, self.up)), -1.);
                *contact = (self.facing != [0.; 3]).then_some(sample);
            }
            Mode::Ground { contact, traction, .. } => {
                traction.sample(ctx, &hit.id, hit.material);
                *contact = (dot3(hit.normal, self.up) > 1e-6).then_some(sample);
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn finish_arc(&mut self, b: &mut SimulatedAssembly) {
        if let Some((chord, tangent)) = self.arc.take() {
            // Contacts, joints and later actuators have priority.
            if b.lin_vel == chord {
                b.lin_vel = tangent;
            }
        }
    }

    // Save the pending arc as well as velocities. Collision detection uses
    // the chord, but the next step may start at the faster exit tangent.
    pub(super) fn preview(&mut self, b: &mut SimulatedAssembly, member: usize, h: f64,
        gravity: f64) -> (usize, V) {
        let saved = (b.lin_vel, b.ang_vel, self.arc.take());
        let (linear, spin) = AppliedLoad::external(b).free_velocity(b, gravity, h);
        b.lin_vel = linear;
        b.ang_vel = spin;
        self.apply(b, member, h, gravity);
        let chord = b.lin_vel;
        self.finish_arc(b);
        let demand = dot3(b.ang_vel, b.ang_vel).max(
            dot3(chord, chord).max(dot3(b.lin_vel, b.lin_vel)) / motion_width(b).powi(2));
        (b.lin_vel, b.ang_vel, self.arc) = saved;
        (demand_bucket(demand), sub3(chord, linear))
    }

    pub(super) fn apply(&mut self, b: &mut SimulatedAssembly, member: usize, h: f64, gravity: f64) {
        let (pos, rot) = Self::frame(b, member);
        match self.mode {
            Mode::Swim(SwimTurn::Full(ref target)) => {
                // Independent Euler errors are not an angular velocity vector.
                b.ang_vel = slider::rotation_error(&rot, target)
                    .map_or([0.; 3], |(axis, angle)| scale3(axis, angle / h));
            }
            Mode::Swim(SwimTurn::FacingOnly) => {
                // Parallel facing and up constrain only the look direction.
                // Take the shortest arc; at a reversal pitch about body right.
                let look = [-rot[2], -rot[5], -rot[8]];
                let axis = cross3(look, self.facing);
                let sine = len3(axis);
                let cosine = dot3(look, self.facing);
                b.ang_vel = if sine > f32::EPSILON as f64 {
                    scale3(axis, sine.atan2(cosine) / (sine * h))
                } else if cosine < 0. {
                    scale3([rot[0], rot[3], rot[6]], std::f64::consts::PI / h)
                } else {
                    [0.; 3]
                };
            }
            Mode::Swim(SwimTurn::Limited { rates, torques }) => self.swim_turn(b, &rot, h, rates, torques),
            Mode::Air { torque, spin, .. } => self.turn_body(b, rot, h, torque, spin),
            _ => self.turn_body(b, rot, h, self.torque, false),
        }
        // Drives target the selected part, but the integrator translates
        // the center of mass. Solve in the part's average velocity frame
        // so the correction still consumes the usual force budget.
        let arm = sub3(pos, b.center());
        let speed = len3(b.ang_vel);
        if arm == [0.; 3] || speed <= 1e-8 {
            self.translate(b, pos, h, gravity);
            return;
        }
        let (end, omega) = physics_angular::FreeSpin::new(b, speed)
            .and_then(|spin| spin.sample(h))
            .map(|(r, w)| (mul_mat_vec(&r, mul_mat_vec(&transpose_mat(&b.rot), arm)), w))
            .unwrap_or_else(|| {
                let turn = axis_angle_matrix(scale3(b.ang_vel, speed.recip()), speed * h);
                (mul_mat_vec(&turn, arm), b.ang_vel)
            });
        let drift = scale3(sub3(end, arm), h.recip());
        let original = b.lin_vel;
        let point = add3(original, drift);
        b.lin_vel = point;
        self.translate(b, pos, h, gravity);
        if b.lin_vel == point && self.arc.is_none() {
            b.lin_vel = original;
            return;
        }
        let tangent = self.arc.take().map_or(b.lin_vel, |(_, v)| v);
        b.lin_vel = sub3(b.lin_vel, drift);
        let exit = sub3(tangent, cross3(omega, end));
        // Converting the chord to a tangent must not introduce extra drive
        // authority, especially along the free axis of an air controller.
        let delta = sub3(exit, original);
        let exit = match &self.mode {
            Mode::Air { force, .. } => {
                add3(original, bounded(plane(delta, self.up), force * h / b.mass))
            }
            Mode::Climb { force, .. } => add3(original, bounded(delta, force * h / b.mass)),
            Mode::Ground { stand, traction, .. } => {
                let cap = stand * h / b.mass;
                let side = bounded(plane(delta, self.up), traction.coefficient * cap);
                let lift = dot3(delta, self.up).clamp(0., cap);
                add3(original, add3(side, scale3(self.up, lift)))
            }
            Mode::Swim(_) => exit,
        };
        self.arc = Some((b.lin_vel, exit));
    }

    // Integrate the velocity perpendicular to the spin axis along an arc.
    // Keep straight translation separate and charge only the remaining drive budget.
    fn follow_arc(&mut self, b: &mut SimulatedAssembly, axis: V, angle: f64, v: V, remaining: f64) {
        let speed = len3(v);
        if remaining <= 0. || speed == 0. || angle.abs() <= 1e-8 { return; }
        let max_turn = remaining / speed;
        let angle = angle.clamp(-max_turn, max_turn);
        if angle == 0. { return; }
        let side = cross3(axis, v);
        let (sin, cos) = angle.sin_cos();
        let across = if angle.abs() < 1e-6 { angle * 0.5 } else { (1. - cos) / angle };
        let chord = add3(b.lin_vel, add3(scale3(v, sin / angle - 1.), scale3(side, across)));
        let tangent = add3(b.lin_vel, add3(scale3(v, cos - 1.), scale3(side, sin)));
        b.lin_vel = chord;
        self.arc = Some((chord, tangent));
    }

    fn translate(&mut self, b: &mut SimulatedAssembly, pos: V, h: f64, gravity: f64) {
        let up = self.up;
        let desired = scale3(self.input, self.speed);
        match self.mode {
            Mode::Climb { contact, force } => {
                let Some(Contact { normal, base, spin, point, transport }) = contact else {
                    return;
                };
                // The controller root follows a different radius than the rung.
                let base = add3(base, cross3(spin, sub3(pos, point)));
                let target = add3(base, scale3(plane(self.input, normal), self.speed));
                let cap = force * h / b.mass;
                let change = bounded(sub3(target, b.lin_vel), cap);
                b.lin_vel = add3(b.lin_vel, change);
                let rate = len3(spin);
                if rate * h > 1e-8 {
                    let axis = scale3(spin, rate.recip());
                    // Sideways climbing changes the speed around the ladder.
                    // Curve the achieved velocity, excluding straight transport
                    // and motion along the spin axis, within the remaining force.
                    let v = plane(sub3(b.lin_vel, transport), axis);
                    self.follow_arc(b, axis, rate * h, v, cap - len3(change));
                }
            }
            Mode::Swim(_) => {
                b.lin_vel = desired;
            }
            Mode::Air { force, coast, .. } => {
                if !coast || desired != [0.; 3] {
                    let diff = sub3(desired, plane(b.lin_vel, up));
                    b.lin_vel = add3(b.lin_vel, bounded(diff, force * h / b.mass));
                }
            }
            Mode::Ground {
                contact,
                offset,
                stand,
                lift,
                acceleration_limit,
                braking_limit,
                ref traction,
            } => {
                let Some(Contact {
                    normal,
                    point,
                    base,
                    spin,
                    transport,
                }) = contact
                else {
                    return;
                };
                let alignment = dot3(normal, up);
                let rate = dot3(spin, up);
                let rotating = alignment >= 1. - 1e-9 && rate.abs() * h > 1e-8;
                // An offset foot or a corner ray locates the support, but
                // the drive controls the root's orbit, not the ray's radius.
                let base = if rotating {
                    add3(base, scale3(cross3(up, sub3(pos, point)), rate))
                } else {
                    base
                };
                let relative = sub3(b.lin_vel, base);
                let vertical = dot3(sub3(pos, point), normal) / alignment;
                // A sensor can see the floor throughout a jump. Keep balance
                // active but don't borrow the belt's speed or brake a fall
                // until the foot reaches the support plane in this substep.
                let gap = offset - vertical;
                let approach = -dot3(relative, normal) / alignment;
                let tolerance = 4. * f32::EPSILON as f64 * offset.max(1.);
                if gap + approach * h < -tolerance {
                    return;
                }
                let landing = gap < -tolerance;
                let airborne = if landing { (-gap / approach).min(h) } else { 0. };
                // The ray samples the platform before free flight. Advance
                // the contact radius in the platform's translating frame.
                let current = if landing && rotating {
                    let travel = sub3(b.lin_vel, transport);
                    plane(sub3(relative, scale3(cross3(up, travel), rate * airborne)), up)
                } else {
                    plane(relative, up)
                };
                let grip_rate = traction.coefficient * stand / b.mass;
                let grip = grip_rate * h;
                // Stand force supplies a contact impulse, but timed steering
                // cannot spend the airborne part of the step accelerating.
                // An untimed drive may use the impulse even at final contact.
                let grounded = (h - airborne).max(0.);
                let budget = |rate: f64| {
                    if rate.is_infinite() { grip } else { (rate * grounded).min(grip) }
                };
                let accel = budget(acceleration_limit);
                let brake = budget(braking_limit);
                let delta = sub3(desired, current);
                let distance = len3(delta);
                let mut limit = accel;
                if accel != brake && distance > 0. {
                    // Along current + t*delta the speed falls until the
                    // velocity is perpendicular to delta. This can happen
                    // inside a turn even when both endpoints have equal speed.
                    let projection = -dot3(current, delta);
                    if projection > 0. {
                        let slowing = projection / distance;
                        limit = if slowing >= distance || slowing >= brake {
                            brake
                        } else {
                            slowing + accel * (1. - slowing / brake)
                        };
                    }
                }
                let change = if distance > limit {
                    scale3(delta, limit / distance)
                } else {
                    delta
                };
                // Compute the response at contact, not at the beginning
                // of a step that was partly spent in free fall.
                // Predict the floor height under the next footprint, so
                // climbing a ramp does not lag a full substep behind it.
                let lateral = add3(current, change);
                let slope_rate = -dot3(lateral, normal) / alignment;
                // While lifting, only gravity can brake the ascent.
                let braking = gravity * up[1];
                let mut correction = if landing { 0. } else { gap / h };
                if gap > 0. && braking > 0. {
                    let half_step = 0.5 * braking * h;
                    let safe =
                        (half_step * half_step + 2. * braking * gap.abs()).sqrt() - half_step;
                    correction = correction.clamp(-safe, safe);
                }
                let rise = (correction + slope_rate).clamp(-lift, lift);
                let dv = (rise - dot3(relative, up)).clamp(0., stand * h / b.mass);
                let requested = add3(change, scale3(up, dv));
                // A vertical stand impulse includes an uphill component on
                // inclines. The floor can only supply that component through
                // traction. Keep the normal correction so a slipping rider
                // follows the plane instead of falling through it.
                let response = if alignment < 1. - 1e-9 {
                    let load = dot3(requested, normal).max(0.);
                    let tangent = bounded(plane(requested, normal), traction.coefficient * load);
                    add3(scale3(normal, load), tangent)
                } else {
                    requested
                };
                let incoming = b.lin_vel;
                b.lin_vel = add3(b.lin_vel, response);
                // A planted foot follows the rotating velocity field. Sweep
                // the chord through collision detection and keep the exit
                // tangent for the next step, including an immediate jump.
                let angle = rate * grounded;
                if rotating && gap <= tolerance && traction.coefficient > 0. {
                    let v = plane(sub3(b.lin_vel, transport), up);
                    // A timed drive can still have grip left before it reaches
                    // the requested speed. Only slip that exhausts the budget
                    // prevents the support from bending the current trajectory.
                    self.follow_arc(b, up, angle, v, grip - len3(change));
                }
                if landing {
                    // Blend the free-flight and supported displacements,
                    // retaining the exit tangent for the following step.
                    let exit = self.arc.take().map_or(b.lin_vel, |(_, tangent)| tangent);
                    b.lin_vel = add3(b.lin_vel, scale3(sub3(incoming, b.lin_vel), airborne / h));
                    self.arc = Some((b.lin_vel, exit));
                }
            }
        }
    }

    fn turn_body(&self, b: &mut SimulatedAssembly, rot: [f64; 9], h: f64, turn_limit: f64, keep_spin: bool) {
        let up = self.up;
        let current_up = [rot[1], rot[4], rot[7]];
        let mut axis = cross3(current_up, up);
        let sine = len3(axis);
        let angle = sine.atan2(dot3(current_up, up));
        if angle > 3. && sine <= f32::EPSILON as f64 {
            // At inversion any horizontal axis can restore balance. Roll
            // about the heading so balance alone cannot reverse the look.
            axis = plane([-rot[2], -rot[5], -rot[8]], up);
        }
        let tilt = scale3(normalize3(axis), (angle / h).min(self.balance));
        let mut impulse = bounded(
            b.momentum(sub3(tilt, plane(b.ang_vel, up))),
            self.torque * h,
        );
        if !keep_spin || self.facing != [0.; 3] {
            let rate = if self.facing == [0.; 3] {
                // Brake toward rest, never interpret signed zero as a half turn.
                0.
            } else {
                let mut look = plane([-rot[2], -rot[5], -rot[8]], up);
                if dot3(look, look) <= (f32::EPSILON as f64).powi(2) {
                    // A vertical CFrame can retain float32 pitch roundoff.
                    // Recover the heading that leveling about right would give.
                    look = cross3(up, [rot[0], rot[3], rot[6]]);
                }
                let yaw = dot3(up, cross3(look, self.facing)).atan2(dot3(look, self.facing));
                (yaw / h).clamp(-self.turn, self.turn)
            };
            let change = scale3(up, rate - dot3(b.ang_vel, up));
            impulse = add3(impulse, bounded(b.momentum(change), turn_limit * h));
        }
        b.ang_vel = add3(b.ang_vel, b.spin(impulse));
    }

    fn swim_turn(&self, b: &mut SimulatedAssembly, rot: &[f64; 9], h: f64, rates: V, torques: V) {
        // Pitch and roll are limited in the root's local axes, not world X/Z.
        let inverse = transpose_mat(rot);
        let [x, y, z] = mul_mat_vec(&inverse, self.facing);
        let [ux, uy, _] = mul_mat_vec(&inverse, self.up);
        // At a pole, float32 CFrame roundoff can flip the sign of the
        // projected axis and request a half turn instead of no rotation.
        let horizontal = x.hypot(z);
        let yaw = if horizontal > f32::EPSILON as f64 {
            (-x).atan2(-z)
        } else {
            0.
        };
        let roll = if ux.hypot(uy) > f32::EPSILON as f64 {
            (-ux).atan2(uy)
        } else {
            0.
        };
        let angles = [y.atan2(horizontal), yaw, roll];
        let local: V = std::array::from_fn(|i| (angles[i] / h).clamp(-rates[i], rates[i]));
        let change = sub3(mul_mat_vec(rot, local), b.ang_vel);
        let impulse = mul_mat_vec(&inverse, b.momentum(change));
        let limited = std::array::from_fn(|i| impulse[i].clamp(-torques[i] * h, torques[i] * h));
        b.ang_vel = add3(b.ang_vel, b.spin(mul_mat_vec(rot, limited)));
    }
}

#[cfg(test)]
mod checks {
    use super::*;
    const SETUP: &str = r#"
        local v=Vector3.new
        local p=Instance.new("Part",workspace)
        p.Size=v(2,2,2)
        p.Position=v(0,3,0)
        local m=Instance.new("ControllerManager",workspace)
        m.RootPart=p
        m.FacingDirection=v(0,0,-1)
        m.MovingDirection=v(1,0,0)
        m.BaseMoveSpeed=12
        local a=Instance.new("AirController",m)
        local g=Instance.new("GroundController",m)
        local s=Instance.new("ControllerPartSensor",p)
        s.SearchDistance=5
        m.GroundSensor=s
        g.GroundOffset=3
        g.MoveSpeedFactor=.5
    "#;
    fn run(body: &str) {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(format!("{SETUP}\n{body}")).exec().unwrap();
    }
    #[test]
    fn controller_and_collision_queries_require_live_ancestry() {
        let (lua, ctx, _) = tests::setup_world(vec![
            json!({"id":"rig","class_name":"Model","name":"Rig","parent":"ws"}),
            json!({"id":"drivers","class_name":"Folder","name":"Drivers","parent":"ws"}),
        ]);
        lua.load(format!(r#"{SETUP}
            p.Parent = workspace.Rig
            m.Parent = workspace.Drivers
            m.ActiveController = a
            local floor = workspace.Baseplate
            function checkRoots(active, collidable)
                assert(a.Active == active, "controller activity")
                local ok, result = pcall(function() return p:CanCollideWith(floor) end)
                assert(ok == collidable and (not ok or result), "collision membership")
            end
            checkRoots(true, true)
        "#)).exec().unwrap();
        for (id, expected) in [
            ("drivers", "checkRoots(false, true)"),
            ("rig", "checkRoots(false, false)"),
        ] {
            ctx.borrow_mut().nodes.get_mut(id).unwrap().destroyed = true;
            lua.load(expected).exec().unwrap();
            ctx.borrow_mut().nodes.get_mut(id).unwrap().destroyed = false;
            lua.load("checkRoots(true, true)").exec().unwrap();
        }
        ctx.borrow_mut().nodes.get_mut("rig").unwrap().parent = Some("rig".into());
        lua.load("checkRoots(false, false)").exec().unwrap();
    }

    #[test]
    fn manager_climb_catches_truss_during_fall_only_with_automatic_sensor() {
        for mode in ["Manual", "OnRead"] {
            run(&format!(
                r#"
                local c=Instance.new("ClimbController",m)
                p.Position=v(0,9,0)
                m.ActiveController=c
                s.SensorMode=Enum.SensorMode.Ladder
                s.UpdateType=Enum.SensorUpdateType.{mode}
                s.LadderSearchOffset=1
                s.LadderSearchHeight=2
                m.ClimbSensor=s
                local ladder=Instance.new("TrussPart",workspace)
                ladder.Anchored=true
                ladder.Size=v(2,4,2)
                ladder.Position=v(0,2,-2.5)
                m.MovingDirection=Vector3.zero
                assert(not c.Active)
                workspace:StepPhysics(.35)
                if s.UpdateType==Enum.SensorUpdateType.Manual then
                    assert(not c.Active and p.Position.Y<2,tostring(p.Position))
                else
                    assert(c.Active and p.Position.Y>3,tostring(p.Position))
                    assert(math.abs(p.AssemblyLinearVelocity.Y)<.01)
                end
            "#
            ))
        }
    }
    #[test]
    fn manager_climb_releases_at_top_within_one_long_step() {
        run(r#"
            local c=Instance.new("ClimbController",m)
            m.ActiveController=c
            s.SensorMode=Enum.SensorMode.Ladder
            s.LadderSearchOffset=1
            s.LadderSearchHeight=2
            m.ClimbSensor=s
            local ladder=Instance.new("TrussPart",workspace)
            ladder.Anchored=true
            ladder.Size=v(2,4,2)
            ladder.Position=v(0,2,-2.5)
            m.MovingDirection=Vector3.yAxis
            workspace:StepPhysics(.25)
            assert(p.Position.Y<5.7,tostring(p.Position))
            assert(p.AssemblyLinearVelocity.Y<0,tostring(p.AssemblyLinearVelocity))
        "#)
    }

    #[test]
    fn air_controller_crossing_respects_rail_turnaround() {
        run(r#"
            workspace.Gravity=0
            m.ActiveController=a
            m.MovingDirection=-Vector3.zAxis
            m.BaseMoveSpeed=120
            a.MoveMaxForce=1e6
            local base=Instance.new("Part",workspace)
            base.Anchored,base.CanCollide=true,false
            base.Position=v(0,50,0)
            local q=Instance.new("Part",workspace)
            p.Size,q.Size=Vector3.one*.25,Vector3.one*.25
            local rail=Instance.new("PrismaticConstraint",workspace)
            rail.Attachment0=Instance.new("Attachment",base)
            rail.Attachment1=Instance.new("Attachment",q)
            rail.LimitsEnabled,rail.Restitution=true,1
            rail.LowerLimit,rail.UpperLimit=-1,1
            q.CFrame=base.CFrame
            q.AssemblyLinearVelocity=v(120,0,0)
            p.Position=v(1.5,50,1.5)
            workspace:StepPhysics(1/60)
            assert((q.Position-base.Position).Magnitude<.001,tostring(q.Position))
            assert((p.Position-v(1.5,50,-.5)).Magnitude<.001,tostring(p.Position))
        "#)
    }

    #[test]
    fn adaptive_stepping_previews_controller_force_and_turn_caps() {
        let (lua,ctx,_) = tests::setup_world(vec![]);
        world::set_engine_property(&ctx,"ws","PhysicsSteppingMethod",
            json!({"$enum":{"type":"PhysicsSteppingMethod","value":2}}),None).unwrap();
        let scenario = r#"
            workspace.Gravity=144
            p.Size=Vector3.one
            p.CanCollide=false
            m.ActiveController=a
            m.BaseMoveSpeed=300
            m.BaseTurnSpeed=300
            for _,turn in {false,true} do
                m.FacingDirection=turn and Vector3.zAxis or -Vector3.zAxis
                m.MovingDirection=turn and Vector3.zero or Vector3.xAxis
                for i,speed in {30,90,150} do
                    p.CFrame=CFrame.new(0,50,0)
                    p.AssemblyLinearVelocity=Vector3.zero
                    p.AssemblyAngularVelocity=Vector3.zero
                    a.MoveMaxForce=p:GetMass()*speed*60
                    a.TurnMaxTorque=p:GetMass()*speed*60/6
                    workspace:StepPhysics(1/60)
                    local steps=2^(i-1)
                    local drop=144/3600*(steps+1)/(2*steps)
                    local label=tostring(turn).." "..speed.." "..tostring(p.Position)
                    assert(math.abs(p.Position.Y-(50-drop))<.0001,label)
                    local actual=turn and math.abs(p.AssemblyAngularVelocity.Y) or p.AssemblyLinearVelocity.X
                    assert(math.abs(actual-speed)<.001,label.." "..actual)
                end
            end
        "#;
        lua.load(format!("{SETUP}\n{scenario}")).exec().unwrap();
    }

    #[test]
    fn climbing_rotating_truss_preserves_standoff_and_exit_tangent() {
        run(r#"
            workspace.Gravity=0
            local c=Instance.new("ClimbController",m)
            m.ActiveController=c
            s.SensorMode=Enum.SensorMode.Ladder
            m.ClimbSensor=s
            m.MovingDirection=Vector3.zero
            m.BaseTurnSpeed=20
            c.MoveMaxForce=100000
            local ladder=Instance.new("TrussPart",workspace)
            ladder.Size=v(2,30,2)
            ladder.Position=v(0,15,-2.5)
            ladder.AssemblyLinearVelocity=v(3,0,0)
            ladder.AssemblyAngularVelocity=v(0,2,0)
            workspace:StepPhysics(.5)
            local arm=v(2.5*math.sin(1),-12,2.5*math.cos(1))
            local expected=v(3,0,0)+v(0,2,0):Cross(arm)
            assert((p.Position-ladder.Position-arm).Magnitude<.005,tostring(p.Position))
            assert((p.AssemblyLinearVelocity-expected).Magnitude<.005,tostring(p.AssemblyLinearVelocity))
            assert(c.Active)
        "#)
    }

    #[test]
    fn rotating_truss_steering_spends_only_remaining_climb_force() {
        run(r#"
            workspace.Gravity=0
            local c=Instance.new("ClimbController",m)
            m.ActiveController=c
            s.SensorMode=Enum.SensorMode.Ladder
            m.ClimbSensor=s
            c.MoveSpeedFactor=.5
            local ladder=Instance.new("TrussPart",workspace)
            ladder.Anchored=true
            ladder.Size=v(2,30,2)
            ladder.Position=v(0,15,-2.5)
            local h=1/240
            for _, spin in {-4,4} do
                ladder.AssemblyAngularVelocity=v(0,spin,0)
                for _, cap in {.25,.55,2} do
                    p.CFrame=CFrame.new(0,3,0)
                    p.AssemblyAngularVelocity=Vector3.zero
                    m.MovingDirection=v(.8,.6,0)
                    local target=v(2.5*spin+4.8,3.6,0)
                    local incoming=target-v(.5,0,0)
                    p.AssemblyLinearVelocity=incoming
                    c.MoveMaxForce=p.AssemblyMass*cap/h
                    workspace:StepPhysics(h)
                    local speed=incoming.X+math.min(.5,cap)
                    local angle=math.sign(spin)*math.min(math.abs(spin)*h,math.max(0,cap-.5)/math.abs(speed))
                    local exit=v(speed*math.cos(angle),3.6,-speed*math.sin(angle))
                    assert((p.AssemblyLinearVelocity-exit).Magnitude<.0001,
                        tostring(p.AssemblyLinearVelocity).." expected "..tostring(exit))
                    assert((p.AssemblyLinearVelocity-incoming).Magnitude<=cap+.0001)
                    local chord=angle==0 and exit or v(speed*math.sin(angle)/angle,3.6,speed*(math.cos(angle)-1)/angle)
                    assert((p.Position-v(0,3,0)-chord*h).Magnitude<.00001,tostring(p.Position))
                end
            end
        "#)
    }

    #[test]
    fn manager_climb_requires_contact_and_tracks_moving_truss() {
        run(r#"
            local c=Instance.new("ClimbController",m)
            m.ActiveController=c
            assert(not c.Active)
            s.SensorMode=Enum.SensorMode.Ladder
            m.ClimbSensor=s
            assert(not c.Active)
            local ladder=Instance.new("TrussPart",workspace)
            ladder.Anchored=true
            ladder.Size=v(2,30,2)
            ladder.Position=v(0,15,-2.5)
            ladder.AssemblyLinearVelocity=v(0,2,0)
            c.MoveSpeedFactor=.5
            c.AccelerationTime=100
            m.MovingDirection=Vector3.yAxis
            assert(c.Active)
            workspace:StepPhysics(.25)
            assert((p.Position-v(0,5,0)).Magnitude<.01,tostring(p.Position))
            m.MovingDirection=Vector3.zero
            workspace:StepPhysics(.25)
            assert(math.abs(p.AssemblyLinearVelocity.Y-2)<.01)
            c.MoveMaxForce=0
            workspace:StepPhysics(.05)
            assert(p.AssemblyLinearVelocity.Y<0)
            ladder:Destroy()
            assert(not c.Active)
        "#)
    }

    #[test]
    fn manager_swim_tracks_three_axes_pitch_and_release() {
        run(r#"
            workspace.Terrain:FillBlock(CFrame.new(0,24,0),v(32,32,32),Enum.Material.Water)
            p.Position=v(0,24,0)
            local swim=Instance.new("SwimController",m)
            m.ActiveController=swim
            m.BaseTurnSpeed=2
            swim.PitchSpeedFactor=.5
            swim.MoveSpeedFactor=.75
            m.MovingDirection=v(0,3,-4).Unit
            m.FacingDirection=m.MovingDirection
            assert(swim.Active)
            workspace:StepPhysics(.25)
            assert((p.AssemblyLinearVelocity-v(0,5.4,-7.2)).Magnitude<.01,tostring(p.AssemblyLinearVelocity))
            assert(math.abs(p.CFrame.LookVector.Y-math.sin(.25))<.01,tostring(p.CFrame))
            workspace:StepPhysics(.6)
            assert(p.CFrame.LookVector:Dot(m.FacingDirection)>.999)
            m.MovingDirection=Vector3.zero
            workspace:StepPhysics(.1)
            assert(p.AssemblyLinearVelocity.Magnitude<.001)
            m.ActiveController=nil
            assert(not swim.Active)
        "#)
    }

    #[test]
    fn rigid_swim_parallel_up_aligns_facing_without_twist() {
        run(r#"
            workspace.Gravity=0
            local swim=Instance.new("SwimController",m)
            swim.BalanceRigidityEnabled=true
            m.ActiveController=swim
            m.MovingDirection=Vector3.zero
            m.UpDirection=v(1,2,-3).Unit
            for _, sign in {-1,1} do
                p.CFrame=CFrame.new(0,12,0)*CFrame.Angles(.3,-.7,.4)
                p.AssemblyAngularVelocity=Vector3.zero
                local before=p.CFrame.LookVector
                m.FacingDirection=m.UpDirection*sign
                workspace:StepPhysics(1/240)
                assert((p.CFrame.LookVector-m.FacingDirection).Magnitude<.001,tostring(p.CFrame))
                assert(math.abs(p.AssemblyAngularVelocity:Dot(before))<.001)
                local right=p.CFrame.RightVector
                workspace:StepPhysics(1/240)
                assert(p.AssemblyAngularVelocity.Magnitude<.001)
                m.FacingDirection=-m.FacingDirection
                workspace:StepPhysics(1/240)
                assert((p.CFrame.LookVector-m.FacingDirection).Magnitude<.001)
                assert((p.CFrame.RightVector-right).Magnitude<.001)
            end
        "#)
    }

    #[test]
    fn rigid_swim_reaches_combined_orientation_in_one_substep() {
        run(r#"
            workspace.Gravity=0
            local swim=Instance.new("SwimController",m)
            swim.BalanceRigidityEnabled=true
            m.ActiveController=swim
            m.MovingDirection=Vector3.zero
            for _, target in {
                CFrame.Angles(.35,-.4,.25),
                CFrame.Angles(-.2,.5,-.3),
                CFrame.fromAxisAngle(v(1,2,3).Unit,math.pi)
            } do
                p.CFrame=CFrame.new(0,12,0)
                p.AssemblyAngularVelocity=Vector3.zero
                m.FacingDirection=target.LookVector
                m.UpDirection=target.UpVector+target.LookVector*.3
                workspace:StepPhysics(1/240)
                assert((p.CFrame.LookVector-target.LookVector).Magnitude<.001,tostring(p.CFrame))
                assert((p.CFrame.UpVector-target.UpVector).Magnitude<.001,tostring(p.CFrame))
                workspace:StepPhysics(1/240)
                assert(p.AssemblyAngularVelocity.Magnitude<.001,tostring(p.AssemblyAngularVelocity))
            end
        "#)
    }

    #[test]
    fn manager_swim_vertical_start_can_pitch_forward_without_yaw() {
        run(r#"
            workspace.Gravity=0
            local swim=Instance.new("SwimController",m)
            m.ActiveController=swim
            m.MovingDirection=Vector3.zero
            m.BaseTurnSpeed=4
            swim.PitchSpeedFactor=1
            swim.PitchMaxTorque=10000
            for _, sign in {-1,1} do
                p.CFrame=CFrame.new(0,12,0)*CFrame.Angles(sign*math.pi/2,0,0)
                p.AssemblyAngularVelocity=Vector3.zero
                m.FacingDirection=-Vector3.zAxis
                workspace:StepPhysics(1/240)
                local omega=p.AssemblyAngularVelocity
                assert((omega+Vector3.xAxis*sign*4).Magnitude<.001,tostring(omega))
            end
        "#)
    }

    #[test]
    fn manager_swim_vertical_heading_preserves_roll_and_responds_to_tilt() {
        run(r#"
            workspace.Gravity=0
            local swim=Instance.new("SwimController",m)
            m.ActiveController=swim
            m.MovingDirection=Vector3.zero
            m.BaseTurnSpeed=4
            swim.RollSpeedFactor=1
            swim.RollMaxTorque=10000
            for _, sign in {-1,1} do
                p.CFrame=CFrame.new(0,12,0)*CFrame.Angles(sign*math.pi/2,0,0)
                p.AssemblyAngularVelocity=Vector3.zero
                m.FacingDirection=Vector3.yAxis*sign
                workspace:StepPhysics(1/240)
                assert(p.AssemblyAngularVelocity.Magnitude<.001,tostring(p.AssemblyAngularVelocity))
                m.UpDirection=Vector3.yAxis+Vector3.xAxis*.0001
                workspace:StepPhysics(1/240)
                assert(p.CFrame.UpVector.X>.01,tostring(p.CFrame.UpVector))
                m.UpDirection=Vector3.yAxis
            end
        "#)
    }

    #[test]
    fn manager_swim_roll_respects_local_torque() {
        run(r#"
            local swim=Instance.new("SwimController",m)
            m.ActiveController=swim
            m.MovingDirection=Vector3.zero
            p.CFrame=CFrame.new(0,12,0)*CFrame.Angles(0,0,.6)
            swim.RollMaxTorque=0
            workspace:StepPhysics(.25)
            assert(math.abs(p.CFrame.UpVector.X+math.sin(.6))<.01)
            swim.RollMaxTorque=10000
            workspace:StepPhysics(.25)
            assert(p.CFrame.UpVector.Y>.999,tostring(p.CFrame.UpVector))
        "#)
    }

    #[test]
    fn filtered_step_samples_and_publishes_only_selected_controller_assemblies() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        lua.load(format!("{SETUP}\n{}", r#"
            ground, sensor, body = g, s, p
            m.ActiveController = g
            limb = Instance.new("Part", workspace)
            limb.Position = p.Position
            limb.CanCollide, limb.Massless = false, true
            local weld = Instance.new("WeldConstraint", p)
            weld.Part0, weld.Part1 = p, limb
        "#)).exec().unwrap();
        let id = |key: &str| world::instance_id(&lua.globals().get::<Value>(key).unwrap()).unwrap();
        let (sensor, ground) = (id("sensor"), id("ground"));
        // The Luau getters resample on demand. Inspect published state instead.
        let sample = || (read_ref(&ctx, &sensor, "SensedPart"), read_bool(&ctx, &ground, "Active") == Some(true));
        let before = sample();
        lua.load("workspace:StepPhysics(.01, {workspace.Baseplate})").exec().unwrap();
        assert_eq!(sample(), before);
        lua.load("workspace:StepPhysics(.01, {limb})").exec().unwrap();
        assert_eq!(sample(), (Some("floor".into()), true));
        lua.load("sensor.SearchDistance = 1; workspace:StepPhysics(.01, {})").exec().unwrap();
        assert_eq!(sample(), (Some("floor".into()), true));
        lua.load("workspace:StepPhysics(.01, {body})").exec().unwrap();
        assert_eq!(sample(), (None, false));
    }

    #[test]
    fn manager_ground_manual_active_events_follow_contact_loss() {
        let (lua, ctx, sched) = tests::setup_world(vec![]);
        lua.load(format!(
            "{SETUP}\n{}",
            r#"
            count=0
            g.Changed:Connect(function(key)
                if key=="Active" then count+=1 end
            end)
            m.ActiveController=g
            assert(g.Active)
            workspace:StepPhysics(.01)
            workspace:StepPhysics(.01)
            s.SearchDistance=1
            assert(not g.Active)
            workspace:StepPhysics(.01)
        "#
        ))
        .exec()
        .unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1. / 60.);
        lua.load("assert(count==2,tostring(count))").exec().unwrap();
    }
    #[test]
    fn manager_automatic_active_events_only_on_transitions() {
        let (lua, ctx, sched) = tests::setup_world(vec![]);
        lua.load(format!(
            "{SETUP}\n{}",
            r#"
            manager=m; body=p; air=a; ground=g
            changes={}
            local function watch(c,name)
                c:GetPropertyChangedSignal("Active"):Connect(function()
                    table.insert(changes,name..tostring(c.Active))
                end)
            end
            watch(g,"g")
            watch(a,"a")
            m.ActiveController=g
        "#
        ))
        .exec()
        .unwrap();
        let step = || tests::pump_frames(&lua, &ctx, &sched, 4, 1. / 60.);
        step();
        lua.load("assert(#changes==1 and changes[1]=='gtrue',table.concat(changes,',')); manager.ActiveController=air").exec().unwrap();
        step();
        lua.load("assert(#changes==3,table.concat(changes,',')); body.Anchored=true")
            .exec()
            .unwrap();
        step();
        lua.load("table.sort(changes); assert(table.concat(changes,',')=='afalse,atrue,gfalse,gtrue',table.concat(changes,','))").exec().unwrap();
    }
    #[test]
    fn zero_walk_speed_retains_ground_traction_relative_to_platform() {
        run(r#"
            m.ActiveController=g
            local belt=workspace.Baseplate
            g.DecelerationTime=.5
            for _, zeroBase in {true,false} do
                m.BaseMoveSpeed=zeroBase and 0 or 12
                g.MoveSpeedFactor=zeroBase and .5 or 0
                for _, speed in {0,5} do
                    belt.AssemblyLinearVelocity=v(speed,0,0)
                    p.AssemblyLinearVelocity=v(-3,0,0)
                    workspace:StepPhysics(.6)
                    assert(math.abs(p.AssemblyLinearVelocity.X-speed)<.001,tostring(p.AssemblyLinearVelocity))
                end
            end
            belt.CustomPhysicalProperties=PhysicalProperties.new(1,0,0,1,1)
            g.Friction=0
            p.AssemblyLinearVelocity=v(-3,0,0)
            workspace:StepPhysics(.1)
            assert(math.abs(p.AssemblyLinearVelocity.X+3)<.001)
        "#)
    }

    #[test]
    fn right_angle_ground_turn_changes_rate_at_minimum_relative_speed() {
        run(r#"
            m.ActiveController=g
            g.AccelerationTime=1
            g.DecelerationTime=.25
            m.MovingDirection=Vector3.zAxis
            local belt=v(2,0,-3)
            workspace.Baseplate.AssemblyLinearVelocity=belt
            local start=v(6,0,0)
            local delta=v(-6,0,6)
            local half=delta.Magnitude/2
            local function check(t)
                local travelled=math.min(t*24,half)+math.max(0,t-half/24)*6
                local expected=belt+start+delta.Unit*travelled
                assert((p.AssemblyLinearVelocity-expected).Magnitude<.002,
                    tostring(p.AssemblyLinearVelocity).." vs "..tostring(expected))
            end
            p.AssemblyLinearVelocity=belt+start
            workspace:StepPhysics(.1)
            check(.1)
            workspace:StepPhysics(.15)
            check(.25)
            p.AssemblyLinearVelocity=belt+start
            workspace:StepPhysics(.25)
            check(.25)
        "#)
    }

    #[test]
    fn partial_release_and_reversal_brake_relative_to_the_floor() {
        run(r#"
            m.ActiveController=g
            g.AccelerationTime=1
            g.DecelerationTime=.25
            local function step(t, expected)
                workspace:StepPhysics(t)
                assert(math.abs(p.AssemblyLinearVelocity.X-expected)<.002,
                    tostring(p.AssemblyLinearVelocity).." vs "..expected)
            end
            for _, belt in {0,4} do
                workspace.Baseplate.AssemblyLinearVelocity=v(belt,0,0)
                p.AssemblyLinearVelocity=v(belt+6,0,0)
                m.MovingDirection=v(.125,0,0)
                step(.125,belt+3)
                step(.125,belt+.75)
                m.MovingDirection=v(-.5,0,0)
                step(.125,belt-.28125)
                step(.125,belt-.65625)
            end
        "#)
    }

    #[test]
    fn ground_analog_input_ramps_to_requested_speed_then_brakes_at_full_rate() {
        run(r#"
            m.ActiveController=g
            m.MovingDirection=v(.3,0,.4)
            g.AccelerationTime=.5
            g.DecelerationTime=.5
            local function check(seconds, expected)
                workspace:StepPhysics(seconds)
                assert((p.AssemblyLinearVelocity-expected).Magnitude<.002,
                    tostring(p.AssemblyLinearVelocity).." vs "..tostring(expected))
            end
            check(.25,v(.9,0,1.2))
            check(.25,v(1.8,0,2.4))
            m.MovingDirection=Vector3.zero
            check(.125,v(.9,0,1.2))
            check(.125,Vector3.zero)
        "#)
    }

    #[test]
    fn manager_automatic_steps_turn_accelerate_and_release() {
        let (lua, ctx, sched) = tests::setup_world(vec![]);
        lua.load(format!("{SETUP}\n manager=m; ground=g; body=p; m.ActiveController=g; g.AccelerationTime=.5; m.FacingDirection=Vector3.xAxis; m.BaseTurnSpeed=2")).exec().unwrap();
        let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1. / 60.);
        step(15);
        lua.load(r#"
            assert(math.abs(body.AssemblyLinearVelocity.X-3)<.01,tostring(body.AssemblyLinearVelocity))
            assert(math.abs(body.CFrame.LookVector.X-math.sin(.5))<.01,tostring(body.CFrame))
            manager.MovingDirection=Vector3.zero
            ground.DecelerationTime=.5
        "#).exec().unwrap();
        step(16);
        lua.load(
            r#"
            assert(body.AssemblyLinearVelocity.Magnitude<.01,tostring(body.AssemblyLinearVelocity))
            manager.ActiveController=nil
        "#,
        )
        .exec()
        .unwrap();
        step(10);
        lua.load("assert(not ground.Active and body.Position.Y<2,tostring(body.Position))")
            .exec()
            .unwrap();
    }
    #[test]
    fn long_step_reuses_welded_mesh_sensor_geometry() {
        for touch in [true, false] {
            part_sensor::MESH_LOADS.with(|n| n.set(0));
            part_sensor::STEP_LOADS.with(|n| n.set(0));
            run(&format!(r#"
                local model=Instance.new("Model")
                for _,x in {{-2,2}} do
                    local part=Instance.new("Part",model)
                    part.Size=v(2,1,2)
                    part.Position=v(x,3,0)
                end
                local foot=game:GetService("GeometryService"):BakeToMeshAsync(model)
                foot.CanCollide,foot.CanTouch,foot.Anchored=false,{touch},false
                foot.Parent=workspace
                local weld=Instance.new("WeldConstraint",p)
                weld.Part0,weld.Part1=p,foot
                s.Parent=foot
                m.ActiveController=g
                workspace:StepPhysics(.25)
                assert(p.Position.X>.1 and math.abs(p.Position.Y-3)<.1,tostring(p.Position))
            "#));
            let loads = part_sensor::MESH_LOADS.with(|n| n.get());
            let fallback = part_sensor::STEP_LOADS.with(|n| n.get());
            assert_eq!(fallback, usize::from(!touch), "touch={touch}");
            assert!(loads - fallback <= 2, "sensor loaded geometry {loads} times, touch={touch}");
        }
    }

    #[test]
    fn manager_ground_welded_sensor_leaves_ledge_before_root() {
        run(r#"
            local ledge=Instance.new("Part",workspace)
            ledge.Size=v(6,1,6)
            ledge.Anchored=true
            ledge.Position=v(0,.5,0)
            p.Position=v(0,4,0)
            local foot=Instance.new("Part",workspace)
            foot.Size=v(.2,.2,.2)
            foot.Position=v(2,4,0)
            foot.CanCollide=false
            local weld=Instance.new("WeldConstraint",p)
            weld.Part0,weld.Part1=p,foot
            s.Parent=foot
            s.SearchDistance=3.5
            m.ActiveController=g
            assert(g.Active and s.SensedPart==ledge)
            workspace:StepPhysics(.28)
            assert(p.Position.X<2 and p.Position.Y<3.6,tostring(p.Position))
        "#)
    }
    #[test]
    fn manager_ground_uses_selected_frame_on_rotated_weld() {
        run(r#"
            local q=Instance.new("Part",workspace)
            q.Size=v(1,1,1)
            q.RootPriority=100
            q.CFrame=CFrame.new(0,5,0)*CFrame.Angles(0,math.pi/2,0)
            local weld=Instance.new("WeldConstraint",p)
            weld.Part0,weld.Part1=p,q
            m.MovingDirection=Vector3.zero
            m.ActiveController=g
            assert(p.AssemblyRootPart==q and g.Active)
            workspace:StepPhysics(.35)
            assert((p.Position-v(0,3,0)).Magnitude<.01,tostring(p.Position))
            assert((p.CFrame.LookVector-v(0,0,-1)).Magnitude<.01,tostring(p.CFrame))
            q.Anchored=true
            assert(not g.Active)
            weld.Enabled=false
            assert(g.Active)
        "#)
    }
    #[test]
    fn offset_air_turn_respects_force_budget_and_free_vertical_motion() {
        run(r#"
            workspace.Gravity=0
            local q=Instance.new("Part",workspace)
            q.Position=p.Position+v(4,0,0)
            local weld=Instance.new("WeldConstraint",p)
            weld.Part0,weld.Part1=p,q
            m.BaseTurnSpeed=10
            m.FacingDirection=Vector3.xAxis
            m.ActiveController=a
            a.TurnMaxTorque=100000
            a.MoveMaxForce=p.AssemblyMass*2
            p.AssemblyLinearVelocity=v(0,3,0)
            workspace:StepPhysics(.01)
            local velocity=p.AssemblyLinearVelocity
            assert(math.abs(velocity.Y-3)<.001,tostring(velocity))
            assert((velocity-v(0,3,0)).Magnitude<=.0201,tostring(velocity))
            assert(p.AssemblyAngularVelocity.Magnitude>1)
        "#)
    }

    #[test]
    fn turning_offset_controller_keeps_selected_root_on_its_path() {
        for mode in ["GroundController", "SwimController"] {
            run(&format!(r#"
                local q=Instance.new("Part",workspace)
                q.Size=p.Size
                q.RootPriority=100
                q.Position=p.Position+v(4,0,0)
                local weld=Instance.new("WeldConstraint",p)
                weld.Part0,weld.Part1=p,q
                assert(p.AssemblyRootPart==q)
                local drive=if "{mode}"=="GroundController" then g else Instance.new("SwimController",m)
                m.ActiveController=drive
                drive.MoveSpeedFactor=.5
                m.BaseTurnSpeed=2
                m.FacingDirection=Vector3.xAxis
                m.MovingDirection=Vector3.zero
                workspace:StepPhysics(.25)
                assert((p.Position-v(0,3,0)).Magnitude<.002,tostring(p.Position))
                assert(p:GetVelocityAtPosition(p.Position).Magnitude<.002,tostring(p.Velocity))
                assert(math.abs(p.CFrame.LookVector.X-math.sin(.5))<.002)
                m.MovingDirection=Vector3.xAxis
                workspace:StepPhysics(.25)
                assert((p.Position-v(1.5,3,0)).Magnitude<.002,tostring(p.Position))
                assert((p:GetVelocityAtPosition(p.Position)-v(6,0,0)).Magnitude<.002,tostring(p.Velocity))
            "#))
        }
    }

    #[test]
    fn manager_swim_uses_selected_weld_axes() {
        run(r#"
            local q=Instance.new("Part",workspace)
            q.Size=v(1,1,1)
            q.RootPriority=100
            q.CFrame=CFrame.new(0,5,0)*CFrame.Angles(0,0,math.pi/2)
            local weld=Instance.new("WeldConstraint",p)
            weld.Part0,weld.Part1=p,q
            m.MovingDirection=Vector3.zero
            m.ActiveController=Instance.new("SwimController",m)
            workspace:StepPhysics(.2)
            assert((p.CFrame.UpVector-Vector3.yAxis).Magnitude<.01,tostring(p.CFrame))
            assert((p.Position-v(0,3,0)).Magnitude<.01,tostring(p.Position))
        "#)
    }
    #[test]
    fn manager_ground_lands_and_walks_in_one_step() {
        for steps in [1, 60] {
            run(&format!(
                r#"
                p.Position=v(0,10,0)
                m.ActiveController=g
                assert(not g.Active)
                workspace:StepPhysics(.1)
                assert(not g.Active and math.abs(p.Position.X)<.001)
                for i=1,{steps} do workspace:StepPhysics(.5/{steps}) end
                assert(g.Active)
                assert(p.Position.X>1.8 and p.Position.X<2.5,tostring(p.Position))
                assert(math.abs(p.Position.Y-3)<.05,tostring(p.Position))
            "#
            ))
        }
    }
    #[test]
    fn ground_controller_does_not_catch_or_steer_above_hover_height() {
        for (height, speed) in [(4., -50.), (4.9, -150.), (3., 12.)] {
            run(&format!(r#"
                workspace.Gravity=0
                p.Position=v(0,{height},0)
                p.AssemblyLinearVelocity=v(-2,{speed},0)
                workspace.Baseplate.AssemblyLinearVelocity=v(10,0,0)
                m.ActiveController=g
                assert(s.SensedPart==workspace.Baseplate and g.Active)
                workspace:StepPhysics(.01)
                local expected=v(-2,{speed},0)
                assert((p.AssemblyLinearVelocity-expected).Magnitude<.001,tostring(p.AssemblyLinearVelocity))
                assert((p.Position-v(0,{height},0)-expected*.01).Magnitude<.001,tostring(p.Position))
            "#))
        }
    }

    #[test]
    fn rotating_floor_landing_uses_impact_radius_and_remaining_time() {
        run(r#"
            workspace.Gravity=0
            m.MovingDirection=Vector3.zero
            m.ActiveController=g
            local belt=workspace.Baseplate
            local h=1/240
            g.StandForce=p.AssemblyMass*500/h
            for _, rate in {-12,12} do
                belt.AssemblyAngularVelocity=v(0,rate,0)
                for _, fraction in {.25,.5,.75} do
                    local fall=h*fraction
                    p.Position=v(6,3+24*fall,0)
                    p.AssemblyLinearVelocity=v(48,-24,0)
                    workspace:StepPhysics(h)
                    local angle=rate*(h-fall)
                    local radius=v(math.cos(angle),0,-math.sin(angle))*(6+48*fall)
                    local exit=v(0,rate,0):Cross(radius)
                    assert((p.Position-v(0,3,0)-radius).Magnitude<.0001,tostring(p.Position))
                    assert((p.AssemblyLinearVelocity-exit).Magnitude<.001,tostring(p.AssemblyLinearVelocity))
                end
            end
        "#)
    }

    #[test]
    fn timed_ground_drive_uses_only_contact_time_on_a_moving_belt() {
        run(r#"
            workspace.Gravity=0
            m.ActiveController=g
            local h=1/240
            local belt=workspace.Baseplate
            belt.AssemblyLinearVelocity=v(4,0,0)
            g.StandForce=p.AssemblyMass*100/h
            g.AccelerationTime=1
            g.DecelerationTime=.25
            for _, fraction in {.25,.5,.75} do
                local ground=h*(1-fraction)
                for _, start in {0,9,-.025} do
                    p.Position=v(0,3+24*h*fraction,0)
                    p.AssemblyLinearVelocity=v(4+start,-24,0)
                    workspace:StepPhysics(h)
                    local exit
                    if start>6 then
                        exit=start-24*ground
                    elseif start<0 then
                        local stop=-start/24
                        exit=math.min(0,start+24*ground)+6*math.max(0,ground-stop)
                    else
                        exit=6*ground
                    end
                    assert(math.abs(p.AssemblyLinearVelocity.X-4-exit)<.0001,
                        tostring(p.AssemblyLinearVelocity).." expected "..(4+exit))
                    assert(math.abs(p.Position.X-(4+start)*h*fraction-(4+exit)*ground)<.00001)
                end
            end
        "#)
    }

    #[test]
    fn halfway_landing_keeps_exit_velocity_separate_from_travel() {
        run(r#"
            workspace.Gravity=0
            m.MovingDirection=Vector3.zero
            m.ActiveController=g
            workspace.Baseplate.AssemblyLinearVelocity=v(8,0,0)
            workspace.Baseplate.CustomPhysicalProperties=PhysicalProperties.new(1,1,0,1,1)
            g.Friction=1
            local h=1/240
            for _, cap in {100,4} do
                p.Position=v(0,3+6*h,0)
                p.AssemblyLinearVelocity=v(0,-12,0)
                g.StandForce=p.AssemblyMass*cap/h
                workspace:StepPhysics(h)
                local exit=v(math.min(8,cap),-12+math.min(12,cap),0)
                local expected=v(0,3,0)+exit*h/2
                assert((p.Position-expected).Magnitude<.0001,tostring(p.Position))
                assert((p.AssemblyLinearVelocity-exit).Magnitude<.001,tostring(p.AssemblyLinearVelocity))
            end
        "#)
    }

    #[test]
    fn rising_platform_picks_up_rider_only_after_closing_the_gap() {
        run(r#"
            workspace.Gravity=0
            local platform=Instance.new("Part",workspace)
            platform.Size=v(30,1,12)
            platform.Position=v(0,2,0)
            platform.AssemblyLinearVelocity=v(4,10,0)
            p.Position=v(0,6.5,0)
            m.MovingDirection=Vector3.zero
            m.ActiveController=g
            assert(g.Active and s.SensedPart==platform)
            workspace:StepPhysics(.05)
            assert(p.AssemblyLinearVelocity.Magnitude<.001,tostring(p.AssemblyLinearVelocity))
            workspace:StepPhysics(.2)
            assert((p.AssemblyLinearVelocity-v(4,10,0)).Magnitude<.01,tostring(p.AssemblyLinearVelocity))
            assert(math.abs(p.Position.Y-platform.Position.Y-3.5)<.03,tostring(p.Position))
            assert(math.abs(p.Position.X-.6)<.05,tostring(p.Position))
        "#)
    }

    #[test]
    fn ground_controller_limits_slope_hold_by_surface_traction() {
        for (friction, input) in [(0., 0), (0.25, 0), (1., 0), (1., 1)] {
            run(&format!(r#"
                workspace.Gravity=20
                local angle=math.pi/6
                local ramp=Instance.new("Part",workspace)
                ramp.Size=v(40,1,20)
                ramp.Anchored=true
                ramp.CFrame=CFrame.new(0,10,0)*CFrame.Angles(0,0,angle)*CFrame.new(0,-.5,0)
                ramp.CustomPhysicalProperties=PhysicalProperties.new(1,{friction},0,1,1)
                p.Position=v(0,13,0)
                g.Friction={friction}
                m.MovingDirection=v({input},0,0)
                m.ActiveController=g
                assert(s.SensedPart==ramp and g.Active)
                workspace:StepPhysics(.3)
                local velocity=p.AssemblyLinearVelocity
                local slide=math.max(0,math.sin(angle)-{friction}*math.cos(angle))*20*.3
                if {input}==0 then
                    assert((velocity+ramp.CFrame.RightVector*slide).Magnitude<.03,tostring(velocity))
                else
                    assert(velocity.X>1 and velocity.Y>0,tostring(velocity))
                end
                assert(math.abs(p.Position.Y-13-p.Position.X*math.tan(angle))<.02,tostring(p.Position))
            "#))
        }
    }

    #[test]
    fn ground_controller_custom_up_does_not_push_sideways_on_ice() {
        run(r#"
            workspace.Gravity=20
            local up=v(.6,.8,0)
            m.UpDirection=up
            m.MovingDirection=Vector3.zero
            m.ActiveController=g
            g.Friction=0
            workspace.Baseplate.CustomPhysicalProperties=PhysicalProperties.new(1,0,0,1,1)
            p.Position=up*g.GroundOffset
            workspace:StepPhysics(.3)
            assert((p.CFrame.UpVector-up).Magnitude<.001,tostring(p.CFrame.UpVector))
            assert((p.Position-up*g.GroundOffset).Magnitude<.001,tostring(p.Position))
            assert(p.AssemblyLinearVelocity.Magnitude<.001,tostring(p.AssemblyLinearVelocity))
        "#)
    }

    #[test]
    fn ground_controller_blends_conveyor_traction_by_weight() {
        for (controller, floor, expected) in [(0, 1, 0.), (1, 3, 1.), (1, 0, 4.), (0, 0, 2.)] {
            run(&format!(r#"
                workspace.Gravity=10
                local belt=workspace.Baseplate
                belt.CustomPhysicalProperties=PhysicalProperties.new(1,0,0,{floor},1)
                belt.AssemblyLinearVelocity=v(20,0,0)
                m.MovingDirection=Vector3.zero
                m.ActiveController=g
                g.StandForce=p.AssemblyMass*20
                g.Friction=2
                g.FrictionWeight={controller}
                workspace:StepPhysics(.1)
                assert(math.abs(p.AssemblyLinearVelocity.X-{expected})<.01,tostring(p.AssemblyLinearVelocity))
            "#))
        }
    }

    #[test]
    fn manager_ground_releases_sliding_platform_and_follows_moving_support() {
        // The platform itself slides freely over the baseplate. A controller
        // needs sufficient weight to grip that same low-friction surface.
        for (friction, weight) in [(0, 100), (2, 100), (2, 1)] {
            run(&format!(
                r#"
                local floor=Instance.new("Part",workspace)
                floor.Size=v(2,1,6)
                floor.CustomPhysicalProperties=PhysicalProperties.new(1,0,0,100,100)
                workspace.Baseplate.CustomPhysicalProperties=PhysicalProperties.new(1,0,0,100,100)
                floor.Position=v(0,.5,0)
                floor.AssemblyLinearVelocity=v(12,0,0)
                p.Position=v(0,4,0)
                s.SearchDistance=3.5
                m.MovingDirection=Vector3.zero
                m.ActiveController=g
                g.Friction={friction}
                g.FrictionWeight={weight}
                assert(g.Active and s.SensedPart==floor)
                workspace:StepPhysics(.35)
                assert(floor.Position.X>3.9,tostring(floor.Position))
                if g.Friction==0 then
                    assert(p.Position.Y<3.6,tostring(p.Position))
                elseif g.FrictionWeight==1 then
                    assert(p.Position.X>0 and p.Position.X<floor.Position.X-1,tostring(p.Position))
                    assert(s.SensedPart~=floor)
                else
                    assert((p.Position-floor.Position-v(0,3.5,0)).Magnitude<.1,tostring(p.Position))
                end
            "#
            ))
        }
    }
    #[test]
    fn spinning_controller_platform_translates_its_center_without_curving_its_travel() {
        run(r#"
            workspace.Gravity=0
            local belt=Instance.new("Part",workspace)
            belt.Size=v(24,2,24)
            belt.Position=v(0,5,0)
            belt.AssemblyLinearVelocity=v(12,0,0)
            belt.AssemblyAngularVelocity=v(0,3,0)
            p.Position=v(6,9,0)
            m.ActiveController=g
            m.MovingDirection=Vector3.zero
            g.StandForce=100000
            workspace:StepPhysics(.5)
            local radius=v(6*math.cos(1.5),4,-6*math.sin(1.5))
            assert((p.Position-belt.Position-radius).Magnitude<.004,tostring(p.Position))
            local velocity=v(12,0,0)+v(0,3,0):Cross(radius)
            assert((p.AssemblyLinearVelocity-velocity).Magnitude<.004,tostring(p.AssemblyLinearVelocity))
        "#)
    }

    #[test]
    fn timed_turntable_reversal_preserves_support_motion_during_steering() {
        run(r#"
            workspace.Gravity=0
            local belt=workspace.Baseplate
            belt.CustomPhysicalProperties=PhysicalProperties.new(1,1,0,1,1)
            m.ActiveController=g
            m.MovingDirection=Vector3.xAxis
            g.AccelerationTime=1
            g.DecelerationTime=.25
            g.Friction=1
            local h=1/240
            for _, spin in {-6,6} do
                belt.AssemblyAngularVelocity=v(0,spin,0)
                for _, cap in {.12, 4} do
                    g.StandForce=p.AssemblyMass*cap/h
                    for _, initial in {0,-.05,9} do
                        p.Position=v(6,3,0)
                        p.AssemblyLinearVelocity=v(initial,0,-6*spin)
                        workspace:StepPhysics(h)
                        local after=initial==0 and 6*h or initial==9 and 9-24*h or 6*(h-.05/24)
                        local tangent=v(after,0,-6*spin)
                        local remaining=cap-math.abs(after-initial)
                        local angle=math.sign(spin)*math.min(math.abs(spin)*h,remaining/tangent.Magnitude)
                        local exit=CFrame.Angles(0,angle,0)*tangent
                        local chord=(tangent*math.sin(angle)+Vector3.yAxis:Cross(tangent)*(1-math.cos(angle)))/angle
                        assert((p.AssemblyLinearVelocity-exit).Magnitude<.0001,
                            tostring(p.AssemblyLinearVelocity).." expected "..tostring(exit))
                        assert((p.Position-v(6,3,0)-chord*h).Magnitude<.00001,tostring(p.Position))
                    end
                end
            end
        "#)
    }

    #[test]
    fn controller_turntable_spends_one_traction_budget_on_pickup_and_turning() {
        for pickup in [0., 0.1] {
            run(&format!(r#"
                workspace.Gravity=0
                local belt=workspace.Baseplate
                belt.CustomPhysicalProperties=PhysicalProperties.new(1,1,0,1,1)
                belt.AssemblyAngularVelocity=v(0,4,0)
                p.Position=v(6,3,0)
                local initial=v(0,0,-24+{pickup})
                p.AssemblyLinearVelocity=initial
                m.ActiveController=g
                m.MovingDirection=Vector3.zero
                g.Friction=1
                g.StandForce=p.AssemblyMass*10
                workspace:StepPhysics(.01)
                local delta=p.AssemblyLinearVelocity-initial
                assert(delta.Magnitude<=.1001,tostring(delta))
                if {pickup}==0 then
                    assert(delta.X<-.099,tostring(delta))
                    assert(math.abs(p.Position.X-5.9995)<.0001,tostring(p.Position))
                else
                    assert(delta.Z<-.099 and math.abs(delta.X)<.001,tostring(delta))
                end
                workspace:StepPhysics(.3)
                assert((p.Position-v(0,3,0)).Magnitude>8,tostring(p.Position))
            "#))
        }
    }

    #[test]
    fn offset_foot_on_turntable_preserves_root_orbit_after_release() {
        run(r#"
            workspace.Gravity=0
            local belt=workspace.Baseplate
            belt.AssemblyAngularVelocity=v(0,3,0)
            local foot=Instance.new("Part",workspace)
            foot.Size=v(.2,.2,.2)
            foot.CanCollide=false
            foot.Massless=true
            p.Position=v(6,3,0)
            foot.Position=v(8,3,0)
            local weld=Instance.new("WeldConstraint",p)
            weld.Part0,weld.Part1=p,foot
            s.Parent=foot
            m.ActiveController=g
            m.MovingDirection=Vector3.zero
            g.StandForce=100000
            workspace:StepPhysics(.25)
            local pos=v(6*math.cos(.75),3,-6*math.sin(.75))
            local tangent=v(0,3,0):Cross(pos)
            assert((p.Position-pos).Magnitude<.003,tostring(p.Position))
            assert((p.AssemblyLinearVelocity-tangent).Magnitude<.003,tostring(p.AssemblyLinearVelocity))
            belt:Destroy()
            workspace:StepPhysics(.1)
            assert(not g.Active)
            assert((p.Position-pos-tangent*.1).Magnitude<.004,tostring(p.Position))
        "#)
    }

    #[test]
    fn controller_turntable_preserves_radius_and_exit_tangent() {
        for steps in [1, 30] {
            run(&format!(r#"
                local belt=workspace.Baseplate
                belt.AssemblyAngularVelocity=v(0,3,0)
                p.Position=v(6,3,0)
                m.ActiveController=g
                m.MovingDirection=Vector3.zero
                for i=1,{steps} do workspace:StepPhysics(.5/{steps}) end
                local endPoint=v(6*math.cos(1.5),3,-6*math.sin(1.5))
                local tangent=v(0,3,0):Cross(endPoint)
                assert((p.Position-endPoint).Magnitude<.003,tostring(p.Position))
                assert((p.AssemblyLinearVelocity-tangent).Magnitude<.003,tostring(p.AssemblyLinearVelocity))
                m.ActiveController=nil
                workspace.Gravity=0
                workspace:StepPhysics(.05)
                assert((p.Position-endPoint-tangent*.05).Magnitude<.004,tostring(p.Position))
            "#))
        }
    }

    #[test]
    fn sensor_filter_tracks_weld_and_collision_group_edits_between_steps() {
    crate::rust_host::services::allow_collision_group_definitions();
        run(r#"
            workspace.Gravity=0
            local physics=game:GetService("PhysicsService")
            physics:RegisterCollisionGroup("SensorSkip")
            local floor=workspace.Baseplate
            floor.CollisionGroup="SensorSkip"
            floor.AssemblyLinearVelocity=v(3,0,0)
            local foot,link
            for i=1,12 do
                local piece=Instance.new("Part",workspace)
                piece.Size=v(.2,.2,.2)
                piece.Position=p.Position+v((i-1)*.4,-1.5,0)
                piece.Massless=true
                local weld=Instance.new("WeldConstraint",p)
                weld.Part0,weld.Part1=p,piece
                if i==1 then foot,link=piece,weld end
            end
            m.ActiveController=g
            m.MovingDirection=Vector3.zero
            workspace:StepPhysics(.1)
            assert(s.SensedPart==floor and math.abs(p.Position.X-.3)<.01,tostring(p.Position))
            physics:CollisionGroupSetCollidable("Default","SensorSkip",false)
            p.AssemblyLinearVelocity=Vector3.zero
            workspace:StepPhysics(.1)
            assert(not s.SensedPart and not g.Active)
            link:Destroy()
            foot.Anchored=true
            foot.Position=v(p.Position.X,.5,0)
            g.GroundOffset=2.4
            workspace:StepPhysics(.1)
            assert(s.SensedPart==foot and g.Active,tostring(s.SensedPart))
            assert(math.abs(p.Position.Y-3)<.01,tostring(p.Position))
        "#)
    }

    #[test]
    fn simultaneous_riders_sample_one_platform_before_controller_impulses() {
        run(r#"
            workspace.Gravity=0
            local platform=Instance.new("Part",workspace)
            platform.Size=v(30,2,20)
            platform.Position=v(0,5,0)
            local driver=Instance.new("ControllerManager",workspace)
            driver.RootPart=platform
            driver.FacingDirection=-Vector3.zAxis
            driver.MovingDirection=Vector3.xAxis
            local motor=Instance.new("AirController",driver)
            motor.MoveMaxForce=platform.AssemblyMass*24
            driver.ActiveController=motor
            local second=Instance.new("Part",workspace)
            second.Size=p.Size
            local manager=Instance.new("ControllerManager",workspace)
            manager.RootPart=second
            manager.GroundSensor=Instance.new("ControllerPartSensor",second)
            manager.GroundSensor.SearchDistance=5
            manager.FacingDirection=-Vector3.zAxis
            local ground=Instance.new("GroundController",manager)
            ground.GroundOffset=3
            manager.ActiveController=ground
            m.ActiveController=g
            m.MovingDirection=Vector3.zero
            for i,body in {p,second} do
                body.Position=v(0,9,6*i-9)
                local foot=Instance.new("Part",workspace)
                foot.Size=v(1,.25,1)
                foot.Position=body.Position-v(0,1.5,0)
                local weld=Instance.new("WeldConstraint",body)
                weld.Part0,weld.Part1=body,foot
            end
            workspace:StepPhysics(.25)
            assert(s.SensedPart==platform and manager.GroundSensor.SensedPart==platform)
            assert(math.abs(platform.AssemblyLinearVelocity.X-6)<.01)
            for _,body in {p,second} do
                assert(math.abs(body.Position.Y-9)<.001,tostring(body.Position))
                assert(math.abs(body.AssemblyLinearVelocity.X-5.6)<.01,tostring(body.AssemblyLinearVelocity))
            end
        "#)
    }

    #[test]
    fn manual_support_rechecks_rigid_membership_on_weld_changes() {
        for climb in [false, true] {
            run(&format!(r#"
                workspace.Gravity=0
                local support=Instance.new("Part",workspace)
                support.Position=v(0,3,-8)
                support.CanCollide=false
                local link=Instance.new("Part",workspace)
                link.Position=v(0,3,-4)
                link.CanCollide=false
                local function weld(a,b)
                    local w=Instance.new("WeldConstraint",a)
                    w.Part0,w.Part1=a,b
                    return w
                end
                weld(p,link)
                local controller=g
                s.UpdateType=Enum.SensorUpdateType.Manual
                if {climb} then
                    controller=Instance.new("ClimbController",m)
                    m.ClimbSensor=s
                    s.SensorMode=Enum.SensorMode.Ladder
                end
                s.SensedPart=support
                s.HitFrame=CFrame.new()
                s.HitNormal={climb} and Vector3.zAxis or Vector3.yAxis
                m.ActiveController=controller
                assert(controller.Active,"independent support")
                local joint=weld(link,support)
                assert(not controller.Active,"indirect self contact")
                workspace:StepPhysics(.05)
                assert(p.AssemblyLinearVelocity.Magnitude<.001,"self propulsion")
                assert(s.SensedPart==support,"manual sample lost")
                joint.Enabled=false
                assert(controller.Active,"released support")
                joint.Enabled=true
                assert(not controller.Active,"rejoined support")
                joint:Destroy()
                assert(controller.Active,"destroyed weld")
            "#))
        }
    }

    #[test]
    fn manual_climb_recovers_as_ladder_rotates_out_of_horizontal() {
        for steps in [1, 4, 60] {
            let dt = 0.25 / steps as f64;
            let first = dt / substep_count(dt) as f64;
            run(&format!(r#"
                workspace.Gravity=0
                local ladder=Instance.new("Part",workspace)
                ladder.Size=v(2,2,2)
                ladder.Position=v(0,10,0)
                ladder.CanCollide=false
                p.Position=ladder.Position
                local c=Instance.new("ClimbController",m)
                c.MoveSpeedFactor=.5
                c.MoveMaxForce=100000
                s.UpdateType=Enum.SensorUpdateType.Manual
                s.SensorMode=Enum.SensorMode.Ladder
                s.SensedPart=ladder
                s.HitFrame=ladder.CFrame
                s.HitNormal=Vector3.yAxis
                m.ClimbSensor=s
                m.ActiveController=c
                assert(not c.Active)
                ladder.AssemblyAngularVelocity=v(math.pi*2,0,0)
                for i=1,{steps} do workspace:StepPhysics(.25/{steps}) end
                assert(c.Active)
                -- Only the first substep has no climbable face.
                assert(math.abs(p.Position.X-6*(.25-{first}))<.001,tostring(p.Position))
                assert((p.AssemblyLinearVelocity-v(6,0,0)).Magnitude<.001,tostring(p.AssemblyLinearVelocity))
                assert(s.HitNormal==Vector3.yAxis)
            "#))
        }
    }

    #[test]
    fn inactive_manual_drive_sleeps_and_wakes_when_support_recovers() {
        let (lua, ctx, sched) = tests::setup_world(vec![]);
        lua.load(format!("{SETUP}\n{}", r#"
            workspace.Gravity=0
            s.UpdateType=Enum.SensorUpdateType.Manual
            s.SensedPart=workspace.Baseplate
            s.HitFrame=CFrame.identity
            s.HitNormal=-Vector3.yAxis
            m.ActiveController=g
            sensor=s
            body=p
            assert(not g.Active)
        "#)).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 4, 1./60.);
        let before = simulation_runs(&lua);
        tests::pump_frames(&lua, &ctx, &sched, 12, 1./60.);
        assert_eq!(simulation_runs(&lua), before, "inactive controller kept solver awake");
        lua.load("sensor.HitNormal=Vector3.yAxis").exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
        lua.load("assert(body.Position.X>.1, tostring(body.Position))").exec().unwrap();
    }

    #[test]
    fn manual_controller_recovers_when_floor_turns_upright_mid_step() {
        for steps in [1, 4, 60] {
            run(&format!(r#"
                workspace.Gravity=0
                local floor=Instance.new("Part",workspace)
                floor.Size=v(2,2,2)
                floor.Position=v(0,10,0)
                floor.CanCollide=false
                p.Position=v(0,13,0)
                s.UpdateType=Enum.SensorUpdateType.Manual
                s.SensedPart=floor
                s.HitFrame=CFrame.new(0,10,0)
                s.HitNormal=Vector3.yAxis
                m.MovingDirection=Vector3.zero
                m.ActiveController=g
                workspace:StepPhysics(.01)
                floor.CFrame=CFrame.new(0,10,0)*CFrame.Angles(math.pi,0,0)
                floor.AssemblyAngularVelocity=v(4*math.pi,0,0)
                workspace.Gravity=20
                assert(not g.Active)
                m.MovingDirection=Vector3.xAxis
                for i=1,{steps} do workspace:StepPhysics(.25/{steps}) end
                assert(g.Active,"support did not return")
                assert(p.Position.X>0 and p.Position.X<.8,tostring(p.Position))
                assert(p.AssemblyLinearVelocity.X>0,tostring(p.AssemblyLinearVelocity))
                assert(s.HitNormal==Vector3.yAxis)
            "#))
        }
    }

    #[test]
    fn manual_floor_rotates_with_manager_up_before_contact_validation() {
        for anchored in [false, true] {
            run(&format!(r#"
                workspace.Gravity=0
                local floor=Instance.new("Part",workspace)
                floor.Size=v(12,1,12)
                floor.Position=v(0,10,0)
                floor.Anchored={anchored}
                p.Position=v(0,13.5,0)
                s.UpdateType=Enum.SensorUpdateType.Manual
                s.SensedPart=floor
                s.HitFrame=CFrame.new(0,10.5,0)
                s.HitNormal=Vector3.yAxis
                m.MovingDirection=Vector3.zero
                m.ActiveController=g
                workspace:StepPhysics(.01)
                floor.CFrame=CFrame.new(0,10,0)*CFrame.Angles(0,0,-math.pi/2)
                p.Position=v(3.5,10,0)
                assert(not g.Active,"vertical floor")
                m.UpDirection=Vector3.xAxis
                m.MovingDirection=Vector3.zAxis
                assert(g.Active,"new up direction matches rotated support")
                workspace:StepPhysics(.05)
                assert(math.abs(p.AssemblyLinearVelocity.Z-6)<.001,tostring(p.AssemblyLinearVelocity))
                assert(s.HitNormal==Vector3.yAxis)
            "#))
        }
    }

    #[test]
    fn anchored_manual_floor_carries_contact_across_pose_and_anchor_changes() {
        for anchored in [false, true] {
            run(&format!(r#"
                workspace.Gravity=0
                local floor=Instance.new("Part",workspace)
                floor.Size=v(12,1,12)
                floor.Position=v(0,10,0)
                floor.Anchored={anchored}
                p.Position=v(0,13.5,0)
                s.UpdateType=Enum.SensorUpdateType.Manual
                s.SensedPart=floor
                s.HitFrame=CFrame.new(0,10.5,0)
                s.HitNormal=Vector3.yAxis
                m.MovingDirection=Vector3.zero
                m.ActiveController=g
                workspace:StepPhysics(.01)
                floor.Anchored=true
                floor.CFrame=CFrame.new(0,10,0)*CFrame.Angles(math.pi,0,0)
                m.MovingDirection=Vector3.xAxis
                assert(not g.Active,"flipped floor still active")
                workspace:StepPhysics(.05)
                assert(p.AssemblyLinearVelocity.Magnitude<.001,"inactive floor drove rider")
                floor.CFrame=CFrame.new(0,11,0)
                assert(g.Active,"upright support not restored")
                workspace:StepPhysics(.1)
                assert(p.Position.Y>14.45 and p.Position.X>.4,tostring(p.Position))
                assert(s.HitFrame.Position==v(0,10.5,0))
            "#))
        }
    }

    #[test]
    fn manual_floor_active_tracks_tilt_without_consuming_notifications() {
        let (lua, _, sched) = tests::setup_world(vec![]);
        lua.load(format!("{SETUP}\n{}", r#"
            workspace.Gravity=0
            floor=Instance.new("Part",workspace)
            floor.Size=v(4,1,4)
            floor.Position=v(0,10,0)
            p.Position=v(0,13.5,0)
            s.UpdateType=Enum.SensorUpdateType.Manual
            s.SensedPart=floor
            s.HitFrame=CFrame.new(0,10.5,0)
            s.HitNormal=Vector3.yAxis
            m.MovingDirection=Vector3.zero
            m.ActiveController=g
            workspace:StepPhysics(.01)
            assert(g.Active)
            ground=g
            readings={}
            g:GetPropertyChangedSignal("Active"):Connect(function()
                table.insert(readings,tostring(g.Active))
            end)
        "#)).exec().unwrap();
        for angle in [180, 180, 0] {
            lua.load(format!(r#"
                floor.CFrame=CFrame.new(0,10,0)*CFrame.Angles(0,0,math.rad({angle}))
                assert(ground.Active==({angle}==0),"stale support normal")
                workspace:StepPhysics(.01)
                assert(ground.Active==({angle}==0))
            "#)).exec().unwrap();
            let report = crate::rust_host::scheduler::step(
                &lua, &sched, std::time::Instant::now(), std::time::Duration::from_millis(100),
            );
            assert!(report.errors.is_empty(), "{:?}", report.errors);
        }
        lua.load("assert(table.concat(readings,',')=='false,true',table.concat(readings,','))").exec().unwrap();
    }

    #[test]
    fn manual_contact_survives_unrelated_edits_and_retires_on_detach() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(format!("{SETUP}\n{}", r#"
            workspace.Gravity=0
            local floor=Instance.new("Part",workspace)
            floor.Size=v(30,1,30)
            floor.Position=v(0,10,0)
            floor.AssemblyLinearVelocity=v(4,10,0)
            p.Position=v(0,14.5,0)
            s.UpdateType=Enum.SensorUpdateType.Manual
            s.SensedPart=floor
            s.HitFrame=CFrame.new(0,10.5,0)
            s.HitNormal=Vector3.yAxis
            m.MovingDirection=Vector3.zero
            m.ActiveController=g
            g.StandForce=p.AssemblyMass*10000
            workspace:StepPhysics(.05)
            s.Name="Elevator"
            s.SearchDistance=8
            workspace:StepPhysics(.1)
            assert((p.Position-v(.2,15,0)).Magnitude<.002,tostring(p.Position))
            sensor=s
            elevator=floor
        "#)).exec().unwrap();
        let state = ensure_state(&lua);
        assert_eq!(state.borrow().manual_samples.len(), 1);
        lua.load("sensor.SensedPart=nil").exec().unwrap();
        assert!(state.borrow().manual_samples.is_empty());
        lua.load("sensor.SensedPart=elevator; workspace:StepPhysics(.01)").exec().unwrap();
        assert_eq!(state.borrow().manual_samples.len(), 1);
        lua.load("elevator.Parent=nil").exec().unwrap();
        assert!(state.borrow().manual_samples.is_empty());
    }

    #[test]
    fn manual_elevator_closes_the_gap_before_carrying_the_rider() {
        for steps in [1, 5, 60] {
            run(&format!(r#"
            workspace.Gravity=0
            local floor=Instance.new("Part",workspace)
            floor.Size=v(30,1,30)
            floor.Position=v(0,10,0)
            floor.AssemblyLinearVelocity=v(4,10,0)
            p.Position=v(0,14.5,0)
            s.UpdateType=Enum.SensorUpdateType.Manual
            s.SensedPart=floor
            s.HitFrame=CFrame.new(0,10.5,0)
            s.HitNormal=Vector3.yAxis
            m.MovingDirection=Vector3.zero
            m.ActiveController=g
            g.StandForce=p.AssemblyMass*10000
            for i=1,{steps} do workspace:StepPhysics(.25/{steps}) end
            -- One stud of clearance: 0.1 s airborne, 0.15 s of carriage.
            assert((p.Position-v(.6,16,0)).Magnitude<.002,tostring(p.Position))
            assert((p.AssemblyLinearVelocity-v(4,10,0)).Magnitude<.002,tostring(p.AssemblyLinearVelocity))
            assert(s.HitFrame.Position==v(0,10.5,0) and s.HitNormal==Vector3.yAxis)
            s.HitFrame=CFrame.new(0,8,0)
            p.AssemblyLinearVelocity=Vector3.zero
            workspace:StepPhysics(.01)
            assert(p.AssemblyLinearVelocity.Magnitude<.001,"stale manual support")
        "#))
        }
    }

    #[test]
    fn manual_floor_tracks_translating_rotation_without_moving_hit_frame() {
        run(r#"
            workspace.Gravity=0
            local floor=Instance.new("Part",workspace)
            floor.Size=v(30,1,30)
            floor.Position=v(0,10,0)
            floor.AssemblyLinearVelocity=v(5,0,-2)
            floor.AssemblyAngularVelocity=v(0,3,0)
            p.Position=v(6,13.5,0)
            p.AssemblyLinearVelocity=v(5,0,-20)
            s.UpdateType=Enum.SensorUpdateType.Manual
            s.SensedPart=floor
            s.HitFrame=CFrame.new(0,10.5,0)
            s.HitNormal=Vector3.yAxis
            m.MovingDirection=Vector3.zero
            m.ActiveController=g
            workspace:StepPhysics(.5)
            local arm=v(6*math.cos(1.5),3.5,-6*math.sin(1.5))
            local exit=v(5,0,-2)+v(0,3,0):Cross(arm)
            assert((p.Position-floor.Position-arm).Magnitude<.002,tostring(p.Position))
            assert((p.AssemblyLinearVelocity-exit).Magnitude<.002,tostring(p.AssemblyLinearVelocity))
            assert(s.HitFrame.Position==v(0,10.5,0))
        "#)
    }

    #[test]
    fn manual_sensors_preserve_samples_while_following_rotation() {
        for climb in [false, true] {
            run(&format!(r#"
                workspace.Gravity=0
                local floor=workspace.Baseplate
                local controller=g
                m.MovingDirection=Vector3.zero
                s.UpdateType=Enum.SensorUpdateType.Manual
                s.HitFrame=CFrame.new(1,0,0)
                s.HitNormal=Vector3.yAxis
                if {climb} then
                    controller=Instance.new("ClimbController",m)
                    controller.MoveMaxForce=100000
                    m.ClimbSensor=s
                    s.SensorMode=Enum.SensorMode.Ladder
                    s.HitNormal=Vector3.zAxis
                end
                g.StandForce=100000
                s.SensedPart=floor
                m.ActiveController=controller
                for _, rate in {{-2,2}} do
                    p.Position=v(6,3,0)
                    floor.AssemblyAngularVelocity=v(0,rate,0)
                    p.AssemblyLinearVelocity=v(0,0,-6*rate)
                    workspace:StepPhysics(.25)
                    local arm=v(6*math.cos(rate*.25),3,-6*math.sin(rate*.25))
                    local exit=v(0,rate,0):Cross(arm)
                    assert((p.Position-arm).Magnitude<.001,tostring(p.Position))
                    assert((p.AssemblyLinearVelocity-exit).Magnitude<.001,tostring(p.AssemblyLinearVelocity))
                    assert(s.HitFrame.Position==v(1,0,0) and s.SensedPart==floor)
                end
            "#))
        }
    }

    #[test]
    fn manager_ground_conveyor_support_and_manual_sensor() {
        run(r#"
            m.ActiveController=g
            m.MovingDirection=Vector3.zero
            workspace.Baseplate.AssemblyLinearVelocity=v(5,0,0)
            s.UpdateType=Enum.SensorUpdateType.Manual
            assert(not g.Active)
            s.SensedPart=workspace.Baseplate
            s.HitFrame=CFrame.new(0,0,0)
            s.HitNormal=Vector3.yAxis
            workspace:StepPhysics(.4)
            assert(g.Active)
            assert((p.Position-v(2,3,0)).Magnitude<.01,tostring(p.Position))
            local elsewhere=Instance.new("WorldModel",workspace)
            m.Parent=elsewhere
            assert(not g.Active)
        "#)
    }
    #[test]
    fn manager_ground_and_air_switch() {
        run(r#"
            m.ActiveController=g
            workspace:StepPhysics(.5)
            assert(g.Active and not a.Active)
            assert((p.Position-v(3,3,0)).Magnitude<.01,tostring(p.Position))
            s.SearchDistance=1
            assert(not g.Active and m.ActiveController==g)
            workspace:StepPhysics(.05)
            assert(p.Position.Y<2.9,tostring(p.Position))
            m.ActiveController=a
            a.MoveMaxForce=10000
            workspace:StepPhysics(.05)
            assert(a.Active and not g.Active)
            assert(math.abs(p.AssemblyLinearVelocity.X-12)<.01,tostring(p.AssemblyLinearVelocity))
            m.ActiveController=nil
            assert(not a.Active)
        "#)
    }
    #[test]
    fn manager_direction_properties_publish_normalized_values_and_ignore_invalid_up() {
        let (lua, ctx, sched) = tests::setup_world(vec![]);
        lua.load(format!("{SETUP}\n{}", r#"
            changes=0
            m:GetPropertyChangedSignal("UpDirection"):Connect(function()
                changes+=1
                assert(m.UpDirection==v(0,.6,.8))
            end)
            m.UpDirection=v(0,3,4)
            m.UpDirection=v(0,6,8)
            m.UpDirection=Vector3.zero
            m.UpDirection=v(1,math.huge,2)
            m.UpDirection=v(0/0,0,0)
            assert(m.UpDirection==v(0,.6,.8))
            assert(not pcall(function() m.UpDirection=3 end))
            m.FacingDirection=v(1e30,0,0)
            assert(m.FacingDirection==Vector3.xAxis)
            m.FacingDirection=v(0,0,-1e-25)
            assert(m.FacingDirection==-Vector3.zAxis)
            m.MovingDirection=v(3,4,0)
            assert(m.MovingDirection==v(.6,.8,0))
            m.MovingDirection=v(.25,0,0)
            assert(m.MovingDirection==v(.25,0,0))
            m.MovingDirection=Vector3.zero
            assert(m.MovingDirection==Vector3.zero)
        "#)).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 1, 1. / 60.);
        lua.load("assert(changes==1,tostring(changes))").exec().unwrap();
    }

    #[test]
    fn air_controller_vertical_input_preserves_lateral_momentum() {
        run(r#"
            workspace.Gravity=0
            m.ActiveController=a
            m.UpDirection=v(0,1,1)
            m.FacingDirection=Vector3.xAxis
            p.CFrame=CFrame.lookAt(v(0,12,0),v(1,12,0),m.UpDirection)
            a.MaintainLinearMomentum=true
            for _, sign in {-1,1} do
                m.MovingDirection=m.UpDirection*sign
                p.AssemblyLinearVelocity=v(4,0,0)
                workspace:StepPhysics(.1)
                assert(math.abs(p.AssemblyLinearVelocity.X-4)<.001,tostring(p.AssemblyLinearVelocity))
            end
            m.MovingDirection=v(.0001,0,0)
            workspace:StepPhysics(.1)
            assert(math.abs(p.AssemblyLinearVelocity.X-.0012)<.0001)
        "#)
    }

    #[test]
    fn inverted_air_balance_preserves_heading_with_turning_disabled() {
        run(r#"
            workspace.Gravity=0
            m.ActiveController=a
            m.MovingDirection=Vector3.zero
            a.TurnMaxTorque=0
            a.BalanceSpeed=16
            for _, rigid in {true,false} do
                a.BalanceRigidityEnabled=rigid
                for _, sign in {-1,1} do
                    p.CFrame=CFrame.new(0,12,0)*CFrame.Angles(0,.6,0)*CFrame.Angles(sign*math.pi,0,0)
                    p.AssemblyAngularVelocity=Vector3.zero
                    local heading=p.CFrame.LookVector
                    m.FacingDirection=heading
                    workspace:StepPhysics(if rigid then 1/240 else .25)
                    assert(p.CFrame.UpVector.Y>.999)
                    assert(p.CFrame.LookVector:Dot(heading)>.999,tostring(p.CFrame.LookVector))
                end
            end
        "#)
    }

    #[test]
    fn air_controller_steers_from_vertical_look_using_body_right() {
        run(r#"
            workspace.Gravity=0
            m.ActiveController=a
            m.MovingDirection=Vector3.zero
            m.BaseTurnSpeed=5
            a.TurnMaxTorque=10000
            for _, pitch in {-math.pi/2,math.pi/2} do
                for _, sign in {-1,1} do
                    p.CFrame=CFrame.new(0,12,0)*CFrame.Angles(pitch,0,0)
                    p.AssemblyAngularVelocity=Vector3.zero
                    m.FacingDirection=Vector3.xAxis*sign
                    workspace:StepPhysics(1/240)
                    local yaw=p.AssemblyAngularVelocity.Y
                    assert(math.abs(yaw+sign*5)<.001,tostring(yaw))
                end
            end
        "#)
    }

    #[test]
    fn air_controller_vertical_facing_does_not_command_yaw() {
        run(r#"
            workspace.Gravity=0
            m.ActiveController=a
            m.MovingDirection=Vector3.zero
            a.TurnMaxTorque=10000
            for _, up in {Vector3.yAxis, Vector3.xAxis, v(0,.6,.8)} do
                m.UpDirection=up
                local look=up:Cross(Vector3.zAxis).Unit
                for _, sign in {-1,1} do
                    p.CFrame=CFrame.lookAt(v(0,12,0),v(0,12,0)+look,up)
                    m.FacingDirection=up*sign
                    p.AssemblyAngularVelocity=up*3
                    a.MaintainAngularMomentum=true
                    workspace:StepPhysics(.1)
                    assert((p.AssemblyAngularVelocity-up*3).Magnitude<.001,tostring(p.AssemblyAngularVelocity))
                    a.MaintainAngularMomentum=false
                    workspace:StepPhysics(.1)
                    assert(p.AssemblyAngularVelocity.Magnitude<.001,tostring(p.AssemblyAngularVelocity))
                    m.FacingDirection=look+up
                    workspace:StepPhysics(.2)
                    assert(p.CFrame.LookVector:Dot(look)>.999)
                end
            end
        "#)
    }

    #[test]
    fn air_controller_released_facing_coasts_or_brakes_without_turning() {
        run(r#"
            workspace.Gravity=0
            p.CFrame=CFrame.new(0,12,0)*CFrame.Angles(0,1,0)
            m.MovingDirection=Vector3.zero
            m.FacingDirection=Vector3.zero
            m.ActiveController=a
            p.AssemblyAngularVelocity=v(0,3,0)
            a.MaintainAngularMomentum=true
            workspace:StepPhysics(.1)
            assert(math.abs(p.AssemblyAngularVelocity.Y-3)<.001)
            a.MaintainAngularMomentum=false
            a.TurnMaxTorque=0
            workspace:StepPhysics(.1)
            assert(math.abs(p.AssemblyAngularVelocity.Y-3)<.001)
            a.TurnMaxTorque=10000
            workspace:StepPhysics(.1)
            assert(p.AssemblyAngularVelocity.Magnitude<.001,tostring(p.AssemblyAngularVelocity))
        "#)
    }

    #[test]
    fn manager_air_respects_force_and_momentum() {
        run(r#"
            workspace.Gravity=0
            m.ActiveController=a
            a.MoveMaxForce=p.AssemblyMass*10
            workspace:StepPhysics(.2)
            assert(math.abs(p.AssemblyLinearVelocity.X-2)<.01,tostring(p.AssemblyLinearVelocity))
            m.MovingDirection=Vector3.zero
            workspace:StepPhysics(.2)
            assert(math.abs(p.AssemblyLinearVelocity.X-2)<.01)
            a.MaintainLinearMomentum=false
            workspace:StepPhysics(.2)
            assert(p.AssemblyLinearVelocity.Magnitude<.01)
        "#)
    }
}
