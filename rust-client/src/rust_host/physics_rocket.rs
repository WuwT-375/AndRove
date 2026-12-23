//! Legacy homing mover. TargetOffset is world-relative, including on
//! rotating targets. Use bounded velocity feedback and the gyro motor.
use super::*;

pub(super) fn install(ctx: &world::WorldRef) {
    for name in ["Fire", "fire", "Abort"] {
        world::register_method_closure(ctx, "RocketPropulsion", name, move |lua, ctx, id, _| {
            // Fire explicitly starts another flight even if Active stays true.
            let fire = name != "Abort";
            let restart = fire && read_bool(ctx, id, "Active") == Some(true);
            world::set_property(lua, ctx, id, "Active", json!(fire))?;
            if restart {
                ctx.borrow_mut().rocket_arrivals.remove(id);
            }
            Ok(MultiValue::new())
        });
    }
}

#[derive(Clone)]
pub(super) struct Drive {
    id: String,
    arrived: bool,
    pub offset: [f64; 3],
    pub rotation: [f64; 9],
    target: Option<String>,
    target_offset: [f64; 3],
    goal: [f64; 3],
    speed: f64,
    thrust: f64,
    radius: f64,
    p: f64,
    d: f64,
    turn: f64,
    damping: f64,
    torque: [f64; 3],
}

impl Drive {
    fn thrust_change(&self, body: &SimulatedAssembly, source: [f64;3], error: [f64;3], h: f64) -> [f64;3] {
        let desired = desired_velocity(error, self.p, self.d, self.speed, h);
        let point_velocity = add3(body.lin_vel, cross3(body.ang_vel, sub3(source, body.center())));
        align::cap(sub3(desired, point_velocity), self.thrust * h / body.mass)
    }

    pub(super) fn sweep_travel(&self, body: &SimulatedAssembly, dt: f64, travel: &mut Aabb3) {
        let source = add3(body.pos, mul_mat_vec(&body.rot, self.offset));
        let arm = sub3(source, body.center());
        if self.target.is_some() || arm != [0.;3] {
            // A moving goal or rotating launch point can redirect the thrust.
            let speed = self.speed + len3(body.lin_vel) + len3(body.ang_vel) * len3(arm);
            let radius = [dt * speed.min(self.thrust * dt / body.mass); 3];
            travel.min = sub3(travel.min, radius);
            travel.max = add3(travel.max, radius);
        } else {
            let change = self.thrust_change(body, source, sub3(self.goal, source), dt);
            *travel = travel.swept(scale3(change, dt));
        }
    }

    pub fn read(ctx: &world::WorldRef, id: &str) -> Option<Self> {
        if read_bool(ctx, id, "Active") != Some(true) {
            return None;
        }
        let target = read_ref(ctx, id, "Target");
        let target_offset = read_vec3_prop(ctx, id, "TargetOffset").unwrap_or_default();
        let goal = match &target {
            Some(part) => add3(read_part_frame(ctx, part)?.0, target_offset),
            None => target_offset,
        };
        let n = |key, default| read_number(ctx, id, key).unwrap_or(default).max(0.);
        let factor = n("CartoonFactor", 0.7).min(1.);
        Some(Self {
            id: id.into(),
            arrived: ctx.borrow().rocket_arrivals.contains(id),
            offset: [0.; 3],
            rotation: IDENTITY_ROT,
            target,
            target_offset,
            goal,
            speed: n("MaxSpeed", 30.),
            thrust: read_number_allow_inf(ctx, id, "MaxThrust")
                .unwrap_or(4000.)
                .max(0.),
            radius: n("TargetRadius", 4.),
            p: n("ThrustP", 5.),
            d: n("ThrustD", 0.001),
            turn: factor * n("TurnP", 3000.),
            damping: factor * n("TurnD", 500.),
            torque: read_vec3_allow_inf(ctx, id, "MaxTorque").unwrap_or([400000., 400000., 0.]),
        })
    }
}

pub(super) struct Bound {
    body: usize,
    mover: usize,
    target: Option<(usize, [f64; 3])>,
    previous: [[f64; 3]; 2],
    reached: bool,
}

pub(super) fn bind(bodies: &mut [SimulatedAssembly], lookup: &MemberLookup<'_>) -> Vec<Bound> {
    let mut list = Vec::new();
    for (body, b) in bodies.iter().enumerate() {
        for (mover, spec) in b.movers.iter().enumerate() {
            let MoverSpec::Rocket(d) = spec else { continue };
            let target = d
                .target
                .as_deref()
                .and_then(|id| lookup.get(id))
                .map(|&(i, k)| (i, bodies[i].members.get(k).map_or([0.; 3], |m| m.rel_pos)));
            let mut bound = Bound {
                body,
                mover,
                target,
                previous: [[0.; 3]; 2],
                reached: false,
            };
            bound.previous = bound.points(bodies, d);
            list.push(bound);
        }
    }
    for bound in &list {
        if bound.drive(bodies).arrived {
            continue;
        }
        bodies[bound.body].walk_target = true;
        if let Some((target, _)) = bound.target {
            bodies[target].walk_target = true;
        }
    }
    list
}

// Reuse the two breakpoint buffers across every rocket and substep.
#[derive(Default)]
pub(super) struct Paths {
    source: Vec<(f64, [f64; 3])>,
    target: Vec<(f64, [f64; 3])>,
}

impl Paths {
    pub(super) fn reaches_fixed(&mut self, body: &SimulatedAssembly, offset: [f64;3],
        from: [f64;3], to: [f64;3], goal: [f64;3], h: f64, radius: f64) -> bool {
        spin::goal_breakpoints(body, offset, from, to, h, radius, &mut self.source);
        self.target.clear();
        // swept subtracts the source's deviation from the goal vector.
        swept(sub3(goal,from), sub3(goal,to), self, radius)
    }
}

fn crosses(from: [f64; 3], to: [f64; 3], radius: f64) -> bool {
    let delta = sub3(to, from);
    let t = (-dot3(from, delta) / dot3(delta, delta).max(1e-24)).clamp(0., 1.);
    let closest = add3(from, scale3(delta, t));
    dot3(closest, closest) <= radius * radius
}

// Each path stores deviations from its own straight chord. Sample both
// at the union of their breakpoints so motion stays synchronized.
fn swept(from: [f64; 3], to: [f64; 3], paths: &Paths, radius: f64) -> bool {
    let mut paths = [paths.source.as_slice(), paths.target.as_slice()];
    let mut last = [(0., [0.; 3]); 2];
    let mut previous = from;
    loop {
        let t = paths
            .iter()
            .filter_map(|p| p.first().map(|p| p.0))
            .fold(1., f64::min);
        if t >= 1. {
            return crosses(previous, to, radius);
        }
        let mut point = add3(from, scale3(sub3(to, from), t));
        for i in 0..2 {
            let (time, bend) = paths[i].first().copied().unwrap_or((1., [0.; 3]));
            let offset = if time <= t {
                last[i] = (time, bend);
                paths[i] = &paths[i][1..];
                bend
            } else {
                let (start, base) = last[i];
                add3(base, scale3(sub3(bend, base), (t - start) / (time - start)))
            };
            point = if i == 0 {
                sub3(point, offset)
            } else {
                add3(point, offset)
            };
        }
        if crosses(previous, point, radius) {
            return true;
        }
        previous = point;
    }
}

fn steering(rot: &[f64;9], error: [f64;3]) -> [f64;9] {
    let forward = [-rot[2], -rot[5], -rot[8]];
    let wanted = normalize3(error);
    let axis = cross3(forward, wanted);
    let angle = len3(axis).atan2(dot3(forward, wanted));
    let axis = if len3(axis) < 1e-10 {
        [rot[1], rot[4], rot[7]]
    } else {
        normalize3(axis)
    };
    axis_angle_matrix(axis, angle)
}

fn desired_velocity(error: [f64;3], p: f64, d: f64, speed: f64, h: f64) -> [f64;3] {
    scale3(align::cap(scale3(error, p.min(1. / h)), speed), 1. / (1. + d * h))
}

#[derive(Debug)]
pub(crate) struct OwnedRocket {
    pub follow: Option<(std::sync::Arc<str>, [f64;3])>,
    pub goal: [f64;3],
    pub motion: [f64;3],
    pub self_target: bool,
    pub speed: f64,
    pub thrust: f64,
    pub p: f64,
    pub d: f64,
    pub turn: f64,
    pub damping: f64,
    pub torque: [f64;3],
}

impl OwnedRocket {
    pub(crate) fn apply(&self, frame: &mut crate::owned_part_poses::PartFrame,
        mass: f64, inertia: super::physics_angular::SpinInertia<'_>, t: f64, h: f64,
        impulses: &mut Vec<[f64;3]>) -> Result<(), &'static str> {
        let error = if self.self_target { self.goal } else {
            sub3(add3(self.goal, scale3(self.motion,t)), frame.position)
        };
        let desired = desired_velocity(error,self.p,self.d,self.speed,h);
        frame.linear = add3(frame.linear,align::cap(sub3(desired,frame.linear),self.thrust*h/mass));
        if self.turn > 0. && self.torque != [0.;3] && len3(error) > 1e-9 {
            let rot = &frame.rotation;
            let drive = AngularDrive {
                target: AngularTarget::Orientation(mul_mat(&steering(rot,error),rot),self.damping),
                gain: self.turn, limits: self.torque, inverse_moments: inertia.0,
            };
            frame.angular = aligned_spin(rot,frame.angular,inertia.0,inertia.1,h,&[],Some(&drive),&[],impulses)?;
        }
        Ok(())
    }
}

impl Bound {
    fn drive<'a>(&self, bodies: &'a [SimulatedAssembly]) -> &'a Drive {
        let MoverSpec::Rocket(d) = &bodies[self.body].movers[self.mover] else {
            unreachable!()
        };
        d
    }
    fn points(&self, bodies: &[SimulatedAssembly], d: &Drive) -> [[f64; 3]; 2] {
        let goal = self.target.map_or(d.goal, |(i, offset)| {
            let target = &bodies[i];
            add3(
                add3(target.pos, mul_mat_vec(&target.rot, offset)),
                d.target_offset,
            )
        });
        let b = &bodies[self.body];
        [add3(b.pos, mul_mat_vec(&b.rot, d.offset)), goal]
    }
    pub fn apply(&self, bodies: &mut [SimulatedAssembly], h: f64) {
        let d = self.drive(bodies);
        let b = &bodies[self.body];
        let [source, goal] = self.points(bodies, d);
        let error = sub3(goal, source);
        let velocity = add3(b.lin_vel, d.thrust_change(b, source, error, h));
        if d.turn > 0. && len3(error) > 1e-9 {
            let rot = mul_mat(&b.rot, &d.rotation);
            let motor = b.legacy_motor(
                &MoverSpec::BodyGyro {
                    target_rot: mul_mat(&steering(&rot,error), &b.rot),
                    p: d.turn,
                    d: d.damping,
                    max_torque: d.torque,
                },
                h,
            );
            let inverse = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]].map(|axis| b.spin(axis));
            let impulse = motor.project(b, [0.; 3], 1., inverse);
            bodies[self.body].ang_vel = add3(b.ang_vel, b.spin(impulse));
        }
        bodies[self.body].lin_vel = velocity;
    }
    pub fn observe(&mut self, bodies: &[SimulatedAssembly], h: f64, paths: &mut Paths) {
        if self.reached || self.drive(bodies).arrived {
            return;
        }
        let d = self.drive(bodies);
        let [source, goal] = self.points(bodies, d);
        let [start, old_goal] = self.previous;
        spin::goal_breakpoints(
            &bodies[self.body],
            d.offset,
            start,
            source,
            h,
            d.radius,
            &mut paths.source,
        );
        if let Some((i, offset)) = self.target {
            spin::goal_breakpoints(
                &bodies[i],
                offset,
                sub3(old_goal, d.target_offset),
                sub3(goal, d.target_offset),
                h,
                d.radius,
                &mut paths.target,
            );
        } else {
            paths.target.clear();
        }
        self.reached = swept(sub3(old_goal, start), sub3(goal, source), paths, d.radius);
        self.previous = [source, goal];
    }
    pub fn publish(
        &self,
        lua: &Lua,
        ctx: &world::WorldRef,
        bodies: &[SimulatedAssembly],
    ) -> mlua::Result<()> {
        let id = &self.drive(bodies).id;
        if self.reached && ctx.borrow_mut().rocket_arrivals.insert(id.clone()) {
            signals::fire(lua, ctx, id, "ReachedTarget", MultiValue::new())?;
        }
        Ok(())
    }
}
