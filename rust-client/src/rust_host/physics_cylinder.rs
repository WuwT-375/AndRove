//! Shared angular drive for fixed hinges and inclined sliding joints.
use super::*;

type Frame = [f64; 9];
fn inclination(ctx: &world::WorldRef, id: &str) -> Frame {
    let angle = read_number(ctx, id, "InclinationAngle")
        .unwrap_or(0.)
        .to_radians();
    axis_angle_matrix([0., 0., 1.], angle)
}

pub(super) fn current_angle(ctx: &world::WorldRef, id: &str, a: &Frame, b: &Frame) -> f64 {
    hinge_angle_rad(&mul_mat(a, &inclination(ctx, id)), b)
}

pub(super) fn world_axis(
    lua: &Lua,
    ctx: &world::WorldRef,
    id: &str,
    _: &str,
) -> mlua::Result<Option<Value>> {
    let Some((_, r)) =
        read_ref(ctx, id, "Attachment0").and_then(|att| read_attachment_world_frame(ctx, &att))
    else {
        return Ok(None);
    };
    let axis = col0(&mul_mat(&r, &inclination(ctx, id)));
    world::value_from_json(lua, ctx, &json!({"$vector3":axis})).map(Some)
}

#[derive(Debug,Clone)]
pub(crate) struct Spin {
    pub(super) incline: Frame,
    mode: i64,
    torque: f64,
    acceleration: f64,
    speed: f64,
    target: f64,
    gain: f64,
    pub(super) limits: Option<(f64, f64, f64)>,
}

pub(super) struct AngularImpact {
    swing: bool,
    axis: [f64; 3],
    rate: f64,
    end: f64,
    target: f64,
    outgoing: f64,
}

impl AngularImpact {
    pub(super) fn enabled(kind: &ConstraintKind) -> bool {
        Self::limits(kind).is_some()
            || matches!(kind, ConstraintKind::Socket(s) if s.swing_limits().is_some())
            || matches!(kind, ConstraintKind::Torsion(s) if s.swing_limits().is_some())
    }

    pub(super) fn planar_swing(socket: physics_socket::Socket, a: &Frame, b: &Frame,
        relative: [f64; 3]) -> Option<(f64, f64)> {
        let rate = len3(relative);
        if rate <= 1e-10 { return None; }
        let axis = scale3(relative, rate.recip());
        let angle = Self::swing_angle(axis, col0(a), col0(b))?;
        socket.planar(a, b, axis).then_some((angle, rate))
    }

    pub(super) fn torsion_swing(a: &Frame, b: &Frame, relative: [f64; 3]) -> Option<(f64, f64)> {
        let rate = len3(relative);
        if rate <= 1e-10 { return None; }
        let angle = Self::swing_angle(scale3(relative, rate.recip()), col1(a), col1(b))?;
        Some((angle, rate))
    }

    fn swing_angle(axis: [f64; 3], x: [f64; 3], y: [f64; 3]) -> Option<f64> {
        if dot3(axis, x).abs() > 1e-6 || dot3(axis, y).abs() > 1e-6 { return None; }
        Some(dot3(axis, cross3(x, y)).atan2(dot3(x, y)))
    }

    pub(super) fn limits(kind: &ConstraintKind) -> Option<(f64, f64, f64)> {
        match kind {
            ConstraintKind::Hinge(spin) | ConstraintKind::Prismatic { spin: Some(spin), .. } => spin.limits,
            ConstraintKind::Socket(socket) => socket.twist_limits(),
            _ => None,
        }
    }

    fn reference(kind: &ConstraintKind, a: &Frame, b: &Frame) -> Option<Frame> {
        match kind {
            ConstraintKind::Prismatic { spin: Some(spin), .. } => Some(mul_mat(a, &spin.incline)),
            ConstraintKind::Socket(socket) => socket.twist_reference(a, b),
            _ => Some(*a),
        }
    }

    pub(super) fn resolve(self, mc: &MechanicalConstraintSpec, bodies: &mut [SimulatedAssembly]) {
        let (_, a, _, w, ..) = eval_endpoint(&mc.ep0, bodies);
        let (_, b, _, z, ..) = eval_endpoint(&mc.ep1, bodies);
        let angle = if self.swing {
            let direction = if matches!(mc.kind, ConstraintKind::Torsion(_)) { col1 } else { col0 };
            let Some(angle) = Self::swing_angle(self.axis, direction(&a), direction(&b)) else { return };
            angle
        } else {
            let Some(reference) = Self::reference(&mc.kind, &a, &b) else { return };
            if len3(sub3(col0(&b), self.axis)) > 1e-6
                || len3(sub3(col0(&reference), self.axis)) > 1e-6 { return; }
            hinge_angle_rad(&reference, &b)
        };
        // Reject trajectories changed by contact or free precession.
        if (dot3(sub3(z, w), self.axis) - self.rate).abs() > 1e-6
            || wrap_pi(angle - self.end).abs() > 1e-6 { return; }
        let response = |ep: &ConstraintEndpoint| ep.body().map_or(0., |i|
            dot3(self.axis, bodies[i].spin(self.axis)));
        let sum = response(&mc.ep0) + response(&mc.ep1);
        if sum > 0. {
            if let ConstraintKind::Socket(socket) = mc.kind {
                if socket.pinned_impact(mc, bodies, self.axis, self.end - self.target, self.outgoing) {
                    return;
                }
            }
            physics_socket::Socket::rotate(mc, bodies, self.axis,
                self.end - self.target, (self.rate - self.outgoing) / sum);
        }
    }

    // Float attachment frames can put an exact stop slightly outside the
    // interval. Snap only the impact calculation, not free-flight checks.
    pub(super) fn rebound(angle: f64, rate: f64, h: f64, limits: (f64, f64, f64))
        -> Option<(f64, f64)> {
        if limits.0 >= limits.1 { return None; }
        let start = angle.clamp(limits.0, limits.1);
        if (angle - start).abs() > 1e-7 { return None; }
        slider::rebound(start, rate, h, limits, 0.)
    }

    pub(super) fn predict(mc: &MechanicalConstraintSpec, bodies: &[SimulatedAssembly], h: f64)
        -> Option<Self> {
        // On an inclined cylinder the first body carries the rail. If
        // it can rotate, twist and translation must be solved together.
        if mc.ep0.body().is_some() && matches!(&mc.kind,
            ConstraintKind::Prismatic { spin: Some(spin), .. } if spin.incline != IDENTITY_ROT)
        { return None; }
        let (_, a, _, w, ..) = eval_endpoint(&mc.ep0, bodies);
        let (_, b, _, z, ..) = eval_endpoint(&mc.ep1, bodies);
        // A planar swing traces a signed interval across both sides of
        // the cone. This also covers crossing the center before impact.
        let relative = sub3(z, w);
        let swing = match mc.kind {
            ConstraintKind::Socket(s) => s.swing_limits().zip(Self::planar_swing(s, &a, &b, relative)),
            ConstraintKind::Torsion(s) => s.swing_limits().zip(Self::torsion_swing(&a, &b, relative)),
            _ => None,
        };
        if let Some((limits, (angle, rate))) = swing {
            let axis = scale3(relative, rate.recip());
            if non_zero_vec3(cross3(axis, w)) { return None; }
            let (target, outgoing) = Self::rebound(angle, rate, h, limits)?;
            return Some(Self { swing: true, axis, rate, end: angle + rate*h, target, outgoing });
        }
        let limits = Self::limits(&mc.kind)?;
        let reference = Self::reference(&mc.kind, &a, &b)?;
        let axis = normalize3(col0(&reference));
        let transverse = |omega| len3(cross3(axis, omega)) > 1e-6 * len3(omega).max(1.);
        if len3(sub3(axis, col0(&b))) > 1e-6
            || transverse(w) || transverse(z) { return None; }
        let angle = hinge_angle_rad(&reference, &b);
        let rate = dot3(sub3(z, w), axis);
        let (target, outgoing) = Self::rebound(angle, rate, h, limits)?;
        Some(Self { swing: false, axis, rate, end: angle + rate*h, target, outgoing })
    }
}

impl Spin {
    pub(super) fn powered(&self) -> bool {
        self.torque > 0. && (self.mode != 1 || self.acceleration > 0.)
    }

    pub(super) fn surface(
        ctx: &world::WorldRef, id: &str, cls: &str, part: &str,
        clock: Option<&mut dyn FnMut(f64, f64, f64) -> f64>,
    ) -> Self {
        if cls == "Rotate" { return Self::passive_hinge(); }
        let Some((_, frame)) = physics_joints::rotate_offset(ctx, id, "C0") else {
            return Self::passive_hinge();
        };
        let axis = col0(&frame);
        let shape = geometry::simulation_shape(&ctx.borrow(),part);
        let i = geometry::surface_joints::surface_axis(shape,axis);
        let face = ["Right","Top","Back","Left","Bottom","Front"][i];
        let param = |suffix, default| read_number(ctx, part, &format!("{face}Param{suffix}")).unwrap_or(default);
        let input = match read_enum_val(ctx, part, &format!("{face}SurfaceInput")) {
            Some(12) => param("B", 0.5),
            Some(13) => {
                let (a,b) = (param("A", -0.5),param("B", 0.5));
                // Wake checks need to keep oscillators alive at zero crossings.
                if clock.is_none() && a != 0. && b != 0. {
                    return Self::wheel(1., f64::INFINITY);
                }
                let base = read_number(ctx,id,"BaseAngle").unwrap_or(0.);
                let t = clock.map_or(0., |now| now(a,b,base));
                return Self::surface_input(cls, a * (t * b).sin(), base);
            }
            _ => return Self::passive_hinge(),
        };
        Self::surface_input(cls,input,read_number(ctx,id,"BaseAngle").unwrap_or(0.))
    }

    pub(crate) fn received_surface(cls:&str,shape:u8,axis:[f64;3],base:f64,
        field:impl Fn(&str)->Option<serde_json::Value>,time:impl FnOnce()->Option<f64>,start:f64)
        -> (Self,Option<[f64;3]>) {
        if cls=="Rotate" { return (Self::passive_hinge(),None); }
        let face = ["Right","Top","Back","Left","Bottom","Front"][geometry::surface_joints::surface_axis(shape,axis)];
        let param = |suffix,default|field(&format!("{face}Param{suffix}")).and_then(|v|v.as_f64()).unwrap_or(default);
        let input = match field(&format!("{face}SurfaceInput")).and_then(|v|
            v.as_i64().or_else(||v["$enum"]["value"].as_i64()).or_else(||v["$enum"].as_i64())) {
            Some(12) => param("B",0.5),
            Some(13) => {
                let (a,b) = (param("A",-0.5),param("B",0.5));
                // An explicit workspace clock is a fixed override. Otherwise
                // keep the oscillator parameters for each physics substep.
                let Some(t) = time() else {
                    return (Self::surface_input(cls,0.,base),Some([a,b,start]));
                };
                a*(t*b).sin()
            }
            _ => return (Self::passive_hinge(),None),
        };
        (Self::surface_input(cls,input,base),None)
    }

    pub(super) fn oscillating(&self,[a,b,start]:[f64;3],elapsed:f64) -> Self {
        let cls = if self.mode==1 {"RotateV"} else {"RotateP"};
        Self::surface_input(cls,a*((start+elapsed)*b).sin(),self.target)
    }

    pub(super) fn surface_input(cls:&str,input:f64,base:f64) -> Self {
        if !input.is_finite() { return Self::passive_hinge(); }
        if cls == "RotateV" {
            Self::wheel(input * 60., f64::INFINITY)
        } else {
            Self {
                mode: 2,
                target: base + input,
                speed: f64::INFINITY,
                torque: f64::INFINITY,
                gain: 60.,
                ..Self::passive_hinge()
            }
        }
    }

    pub(super) fn wheel(speed: f64, torque: f64) -> Self {
        Self {
            mode: 1,
            speed,
            torque,
            acceleration: f64::INFINITY,
            ..Self::passive_hinge()
        }
    }

    pub(super) fn free_bearing(&self) -> bool {
        self.limits.is_none() && (self.mode == 0 || self.torque == 0.)
    }

    pub(super) fn has_stops(&self) -> bool {
        self.limits.is_some()
    }

    pub(super) fn read(ctx: &world::WorldRef, id: &str) -> Self {
        Self::settings(ctx, id, false)
    }

    pub(super) fn hinge(ctx: &world::WorldRef, id: &str) -> Self {
        Self::settings(ctx, id, true)
    }

    // Rotate has neither modern actuator properties nor angular stops.
    pub(super) fn passive_hinge() -> Self {
        Self {
            incline: IDENTITY_ROT,
            mode: 0,
            torque: 0.,
            acceleration: 0.,
            speed: 0.,
            target: 0.,
            gain: 0.,
            limits: None,
        }
    }

    fn settings(ctx: &world::WorldRef, id: &str, hinge: bool) -> Self {
        let mode = read_enum_val(
            ctx,
            id,
            if hinge {
                "ActuatorType"
            } else {
                "AngularActuatorType"
            },
        )
        .unwrap_or(0);
        let limits = read_bool(ctx,id,if hinge {"LimitsEnabled"} else {"AngularLimitsEnabled"})==Some(true);
        Self::from_fields(hinge,mode,limits,if hinge {IDENTITY_ROT} else {inclination(ctx,id)},
            |key|read_number_allow_inf(ctx,id,key))
    }

    pub(crate) fn received_hinge(mode:i64,field:impl Fn(&str)->Option<serde_json::Value>) -> Self {
        Self::received(true,mode,field)
    }

    pub(super) fn received(hinge:bool,mode:i64,field:impl Fn(&str)->Option<serde_json::Value>) -> Self {
        let limits = field(if hinge {"LimitsEnabled"} else {"AngularLimitsEnabled"}).and_then(|v|v.as_bool())==Some(true);
        let incline = if hinge {IDENTITY_ROT} else {
            let angle = field("InclinationAngle").and_then(|v|v.as_f64()).unwrap_or(0.);
            axis_angle_matrix([0.,0.,1.],angle.to_radians())
        };
        Self::from_fields(hinge, mode, limits, incline, |key| parse_number_json(&field(key)?))
    }

    fn from_fields(hinge:bool,mode:i64,limits:bool,incline:Frame,number:impl Fn(&str)->Option<f64>) -> Self {
        let n = |key,d|number(key).filter(|x|x.is_finite()).unwrap_or(d);
        let cap = |key,d|number(key).unwrap_or(d).max(0.);
        Self {
            incline,
            mode,
            torque: match mode {
                1 => cap("MotorMaxTorque", 0.),
                2 => cap("ServoMaxTorque", 0.),
                _ => 0.,
            },
            acceleration: cap(
                if hinge {
                    "MotorMaxAcceleration"
                } else {
                    "MotorMaxAngularAcceleration"
                },
                500000.,
            ),
            speed: if mode == 1 {
                n("AngularVelocity", 0.)
            } else {
                cap("AngularSpeed", 0.)
            },
            target: n("TargetAngle", 0.).to_radians(),
            gain: n("AngularResponsiveness", 45.).max(0.),
            limits: limits.then(|| {
                let a = n("LowerAngle", -45.).to_radians();
                let b = n("UpperAngle", 45.).to_radians();
                (
                    a.min(b),
                    a.max(b),
                    n(
                        if hinge {
                            "Restitution"
                        } else {
                            "AngularRestitution"
                        },
                        0.,
                    )
                    .clamp(0., 1.),
                )
            }),
        }
    }

    pub(super) fn angle(&self, a: &Frame, b: &Frame) -> f64 {
        hinge_angle_rad(&mul_mat(a, &self.incline), b)
    }

    pub(super) fn angular_stop(&self, a: &Frame, b: &Frame) -> Option<physics_socket::AngularStop> {
        let (lo, hi, _) = self.limits?;
        physics_socket::AngularStop::at(self.angle(a, b), lo, hi)
    }

    const REST_ANGLE: f64 = 1e-9;

    pub(super) fn wake(&self, a: &Frame, b: &Frame) -> bool {
        let angle = self.angle(a, b);
        len3(sub3(col0(&mul_mat(a, &self.incline)), col0(b))) > JOINT_REST_ANGLE
            || self
                .limits
                .is_some_and(|(lo, hi, _)| angle < lo - Self::REST_ANGLE || angle > hi + Self::REST_ANGLE)
            || (self.torque > 0. && self.speed != 0. && match self.mode {
                1 => self.acceleration > 0. && !self.blocked(angle, self.speed),
                2 => {
                    let error = self.servo_error(angle);
                    self.gain > 0. && error != 0. && !self.blocked(angle, error)
                }
                _ => false,
            })
    }

    pub(super) fn spin_load(&self, a: &Frame, b: &Frame, relative: [f64; 3]) -> bool {
        let axis = col0(&mul_mat(a, &self.incline));
        let rate = dot3(relative, axis);
        non_zero_vec3(cross3(axis, relative))
            || self.limits.is_some_and(|(lo, hi, _)| {
                physics_socket::AngularStop::at(self.angle(a, b), lo, hi)
                    .is_some_and(|side| side.blocks(rate))
            })
            || (self.torque > 0.
                && match self.mode {
                    1 => self.acceleration > 0. && (self.speed - rate).abs() > 1e-6,
                    2 => rate.abs() > 1e-6,
                    _ => false,
                })
    }

    pub(super) fn pair_motion(
        &self,
        mc: &MechanicalConstraintSpec,
        left: &SimulatedAssembly,
        right: &SimulatedAssembly,
        h: f64,
        a: &Frame,
        b: &Frame,
        pivot: [f64; 3],
    ) -> Option<slider::PairMotion> {
        if self.torque == 0. {
            return None;
        }
        let axis = col0(&mul_mat(a, &self.incline));
        let speed = dot3(sub3(right.ang_vel, left.ang_vel), axis);
        let change = self.change(speed, h, a, b);
        if change == 0. {
            return None;
        }
        // Eliminate unconstrained travel: the angular motor cannot supply
        // linear impulse along a free rail.
        let rail = match mc.kind {
            ConstraintKind::Prismatic {
                limits_enabled,
                lower_limit,
                upper_limit,
                ..
            } if !limits_enabled || lower_limit != upper_limit => col0(a),
            _ => [0.; 3],
        };
        let project = |v| sub3(v, scale3(rail, dot3(rail, v)));
        let total = left.mass + right.mass;
        let mu = left.mass * right.mass / total;
        let r = sub3(right.center(), left.center());
        let tangent = project(cross3(axis, sub3(right.center(), pivot)));
        // Find the common rotation that keeps total angular momentum
        // unchanged for one unit of relative angular speed.
        let inertia = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]].map(|n| {
            add3(
                add3(left.momentum(n), right.momentum(n)),
                scale3(cross3(r, project(cross3(n, r))), mu),
            )
        });
        let spin = right.momentum(axis);
        let coupling = add3(spin, scale3(cross3(r, tangent), mu));
        let response = geometry::assembly_inertia::solve(inertia, coupling).ok()?;
        let effective = dot3(axis, spin) + mu * dot3(tangent, tangent) - dot3(coupling, response);
        if effective <= 0. {
            return None;
        }
        let cap = h * self.torque / effective;
        let delta = change.clamp(-cap, cap);
        let common = scale3(response, -delta);
        let dv = add3(project(cross3(common, r)), scale3(tangent, delta));
        Some(slider::PairMotion { dv, common, twist: scale3(axis, delta) })
    }

    pub(super) fn request(&self, speed: f64, h: f64, a: &Frame, b: &Frame) -> (f64, f64) {
        if self.torque > 0. {
            (self.change(speed, h, a, b), self.torque * h)
        } else {
            (0., 0.)
        }
    }

    fn blocked(&self, angle: f64, direction: f64) -> bool {
        self.limits.and_then(|(lo, hi, _)| physics_socket::AngularStop::at(angle, lo, hi))
            .is_some_and(|stop| stop.blocks(direction))
    }

    fn servo_error(&self, angle: f64) -> f64 {
        let error = self.target - angle;
        let error = if self.limits.is_none() { wrap_pi(error) } else { error };
        if error.abs() <= Self::REST_ANGLE { 0. } else { error }
    }

    fn change(&self, speed: f64, h: f64, a: &Frame, b: &Frame) -> f64 {
        let angle = if self.mode == 1 && self.limits.is_none() { 0. } else { self.angle(a, b) };
        let (wanted, cap) = if self.mode == 1 {
            (self.speed, self.acceleration * h)
        } else {
            let wanted = self.servo_error(angle) * self.gain.min(1. / h);
            (wanted.clamp(-self.speed, self.speed), f64::INFINITY)
        };
        // The stop owns incoming motion for this substep. A brake must
        // not consume the velocity used to calculate restitution.
        if self.blocked(angle, speed) {
            return 0.;
        }
        let target = if self.blocked(angle, wanted) { 0. } else { wanted };
        (target - speed).clamp(-cap, cap)
    }

    // A hinge has a fixed pivot; a cylinder can also slide along the rail.
    // Eliminate the free slide before computing inertia about the pivot.
    pub(super) fn fixed_drive(
        &self,
        mc: &MechanicalConstraintSpec,
        bodies: &mut [SimulatedAssembly],
        h: f64,
        gravity: f64,
        rail_position: Option<slider::Stop>,
    ) {
        if let Some((i, linear, angular)) = self.fixed_motion(mc, bodies, h, gravity, rail_position, false) {
            bodies[i].ang_vel = angular;
            bodies[i].lin_vel = linear;
        }
    }

    // Sweep planning reads pre-gravity velocity. The live pass already
    // includes gravity and any other impulses accumulated this substep.
    pub(super) fn fixed_motion(
        &self, mc: &MechanicalConstraintSpec, bodies: &[SimulatedAssembly],
        h: f64, gravity: f64, rail_position: Option<slider::Stop>, preview: bool,
    ) -> Option<(usize, [f64;3], [f64;3])> {
        let (i, sign) = match (mc.ep0.body(), mc.ep1.body()) {
            (None, Some(i)) => (i, 1.),
            (Some(i), None) => (i, -1.),
            _ => return None,
        };
        let (p, a, v0, w0, ..) = eval_endpoint(&mc.ep0, bodies);
        let (q, b, v1, w1, ..) = eval_endpoint(&mc.ep1, bodies);
        let (pivot_velocity, support_spin) = if sign > 0. { (v0, w0) } else { (v1, w1) };
        let body = &bodies[i];
        let mut linear = body.lin_vel;
        if preview && !body.humanoid_flying { linear[1] -= gravity * h; }
        let axis = if sign < 0. {
            col0(&b)
        } else {
            col0(&mul_mat(&a, &self.incline))
        };
        let station = if rail_position.is_some() {
            scale3(col0(&a), dot3(sub3(q, p), col0(&a)))
        } else {
            [0.; 3]
        };
        let rail = if matches!(rail_position, Some(slider::Stop::Free)) {
            col0(&a)
        } else {
            [0.; 3]
        };
        // Spin is around Attachment1 even when the rail is the moving body.
        let pivot = if sign > 0. { q } else { add3(p, station) };
        let arm = sub3(body.center(), pivot);
        let tangent = cross3(axis, arm);
        let lever = dot3(rail, tangent);
        let tangent = sub3(tangent, scale3(rail, lever));
        let inertia = dot3(axis, body.momentum(axis)) + body.mass * dot3(tangent, tangent);
        if inertia <= 0. {
            return None;
        }
        // Project relative to the support's rigid motion. A passive hinge
        // transmits transverse spin but cannot drive the free axis.
        let support_arm = if sign > 0. { add3(arm, station) } else { arm };
        let carried = add3(pivot_velocity, cross3(support_spin, support_arm));
        let center_speed = sign * dot3(rail, sub3(linear, carried));
        let mut carried = add3(carried, scale3(rail, sign * center_speed));
        let momentum = dot3(axis, body.momentum(sub3(body.ang_vel, support_spin)))
            + body.mass * dot3(tangent, sub3(linear, carried));
        let mut speed = sign * momentum / inertia;
        // At an engaged angular stop, the weight of an offset arm is
        // supported by the pin. Only incoming motion can cause a bounce.
        // Use the same reduced lever as the drive for a sliding cylinder.
        let mut supported = 0.;
        if gravity != 0. && !body.humanoid_flying && tangent[1] != 0. {
            if let Some(stop) = self.angular_stop(&a, &b) {
                let kick = -sign * body.mass * tangent[1] * gravity * h / inertia;
                if stop.blocks(kick) && stop.blocks(speed) {
                    let incident = speed - kick;
                    if stop.blocks(incident) {
                        speed = incident;
                    } else {
                        supported = speed;
                        speed = 0.;
                    }
                }
            }
        }
        let (mut angular, cap) = self.request(speed, h, &a, &b);
        // Leaving a loaded stop requires enough motor impulse to first
        // cancel the supported weight. Keep the acceleration cap intact.
        if supported * angular < 0. {
            let limit = self.acceleration * h;
            angular = (angular - supported).clamp(-limit, limit);
        }
        let drive = matches!(rail_position, Some(slider::Stop::Free))
            .then(|| slider::drive_limits(&mc.kind, dot3(station, rail), h))
            .flatten();
        if let Some(drive) = drive {
            let slide = center_speed - lever * speed;
            let kick = if body.humanoid_flying { 0. } else { -sign * rail[1] * (gravity * h) };
            let ds = drive.change_under_load(slide, kick);
            let (j, delta) = slider::coupled_drive(
                1. / body.mass,
                inertia,
                lever,
                (ds, drive.max_impulse),
                (angular, cap),
                (slide, drive.stop),
                speed,
                self.angular_stop(&a, &b),
            );
            speed += delta;
            carried = add3(carried, scale3(rail, sign * j / body.mass));
        } else if self.torque > 0. {
            speed += angular.clamp(-cap / inertia, cap / inertia);
        }
        if supported * speed < 0. {
            speed = if speed.abs() > supported.abs() { speed + supported } else { 0. };
        }
        Some((i, add3(carried, scale3(tangent, sign * speed)),
            add3(support_spin, scale3(axis, sign * speed))))
    }

    // A rail impulse acts at Attachment1, so it cannot change angular
    // momentum about that pivot unless an angular stop also reacts.
    pub(super) fn rail_impact(
        &self,
        mc: &MechanicalConstraintSpec,
        bodies: &mut [SimulatedAssembly],
        rail: [f64; 3],
        slide_change: f64,
    ) {
        if slide_change == 0. {
            return;
        }
        let (i, sign) = match (mc.ep0.body(), mc.ep1.body()) {
            (None, Some(i)) => (i, 1.),
            (Some(i), None) => (i, -1.),
            _ => return,
        };
        let (_, a, _, w0, ..) = eval_endpoint(&mc.ep0, bodies);
        let (pivot, b, _, w1, ..) = eval_endpoint(&mc.ep1, bodies);
        let axis = col0(&b);
        let body = &mut bodies[i];
        let tangent = cross3(axis, sub3(body.center(), pivot));
        let inertia = dot3(axis, body.momentum(axis)) + body.mass * dot3(tangent, tangent);
        if inertia <= 0. {
            return;
        }
        let mut change = -body.mass * dot3(tangent, rail) * slide_change / inertia;
        if let Some((lo, hi, _)) = self.limits {
            if let Some(stop) = physics_socket::AngularStop::at(self.angle(&a, &b), lo, hi) {
                let speed = dot3(sub3(w1, w0), axis);
                if stop.blocks(speed + change) {
                    change = -speed;
                }
            }
        }
        body.ang_vel = add3(body.ang_vel, scale3(axis, sign * change));
        body.lin_vel = add3(body.lin_vel, scale3(tangent, sign * change));
    }

    pub(super) fn hinge_project(
        &self,
        mc: &MechanicalConstraintSpec,
        bodies: &mut [SimulatedAssembly],
    ) {
        self.project(mc, bodies);
        let (i, anchor, point) = match (mc.ep0.body(), mc.ep1.body()) {
            (None, Some(i)) => (i, &mc.ep0, &mc.ep1),
            (Some(i), None) => (i, &mc.ep1, &mc.ep0),
            _ => {
                physics_socket::pin(mc, bodies);
                return;
            }
        };
        let (pivot, frame, velocity, angular, ..) = eval_endpoint(anchor, bodies);
        let (position, ..) = eval_endpoint(point, bodies);
        let body = &mut bodies[i];
        body.pos = add3(body.pos, sub3(pivot, position));
        let axis = col0(&frame);
        body.ang_vel = add3(
            angular,
            scale3(axis, dot3(axis, sub3(body.ang_vel, angular))),
        );
        body.lin_vel = add3(velocity, cross3(body.ang_vel, sub3(body.center(), pivot)));
    }

    pub(super) fn project(&self, mc: &MechanicalConstraintSpec, bodies: &mut [SimulatedAssembly]) {
        use physics_socket::Socket;
        let (_, a, ..) = eval_endpoint(&mc.ep0, bodies);
        let (_, b, ..) = eval_endpoint(&mc.ep1, bodies);
        let reference = mul_mat(&a, &self.incline);
        let (x, y) = (col0(&reference), col0(&b));
        let cross = cross3(x, y);
        let len = len3(cross);
        let error = len.atan2(dot3(x, y));
        if error > 1e-10 {
            let axis = if len < 1e-10 {
                col1(&reference)
            } else {
                scale3(cross, 1. / len)
            };
            Socket::rotate(mc, bodies, axis, error, 0.);
        }
        let (_, a, _, w0, ..) = eval_endpoint(&mc.ep0, bodies);
        let (_, b, _, w1, ..) = eval_endpoint(&mc.ep1, bodies);
        let axis = col0(&mul_mat(&a, &self.incline));
        let spin = scale3(axis, dot3(sub3(w1, w0), axis));
        // Remove only transverse relative rotation; keep the common rotation.
        if let Some(i) = mc.ep1.body() {
            physics_angular::drive(bodies, i, mc.ep0.body(), add3(w0, spin), f64::INFINITY);
        } else if let Some(i) = mc.ep0.body() {
            physics_angular::drive(bodies, i, None, sub3(w1, spin), f64::INFINITY);
        }
        if let Some((lo, hi, bounce)) = self.limits {
            let angle = self.angle(&a, &b);
            if let Some(stop) = physics_socket::AngularStop::at(angle, lo, hi) {
                Socket::correct(
                    mc,
                    bodies,
                    axis,
                    angle - angle.clamp(lo, hi),
                    Some((stop, bounce)),
                );
            }
        }
    }
}
