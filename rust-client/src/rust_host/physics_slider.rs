//! Sliding pairs share a rotation and a relative slide. A cylinder also
//! permits relative spin around the second attachment's axis.
use super::*;

#[derive(Clone)]
pub(crate) struct Rail(pub(super) ConstraintKind);

impl std::fmt::Debug for Rail {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("Rail") }
}

impl Rail {
    pub(super) const DEFAULT_RESPONSE: f64 = 45.;
    pub(super) const REST_DISTANCE: f64 = 1e-9;

    pub(super) fn servo_error(target: f64, station: f64) -> f64 {
        let error = target - station;
        if error.abs() <= Self::REST_DISTANCE { 0. } else { error }
    }

    pub(super) fn local(ctx: &world::WorldRef, id: &str, cylinder: bool) -> Self {
        Self::from_fields(
            read_enum_val(ctx, id, "ActuatorType").unwrap_or(0),
            cylinder.then(|| Box::new(cylinder::Spin::read(ctx, id))),
            read_bool(ctx, id, "LimitsEnabled").unwrap_or(false),
            |key| read_number_allow_inf(ctx, id, key),
        )
    }

    pub(crate) fn received(mode:i64,angular:Option<i64>,field:impl Fn(&str)->Option<serde_json::Value>) -> Self {
        Self::from_fields(
            mode,
            angular.map(|m| Box::new(cylinder::Spin::received(false, m, &field))),
            field("LimitsEnabled").and_then(|v| v.as_bool()).unwrap_or(false),
            |key| parse_number_json(&field(key)?),
        )
    }

    // Sparse snapshots omit constructor defaults. Both solvers must produce
    // the same command, including when a finite cap is explicitly zero.
    fn from_fields(
        actuator_type: i64,
        spin: Option<Box<cylinder::Spin>>,
        limits_enabled: bool,
        number: impl Fn(&str) -> Option<f64>,
    ) -> Self {
        let n = |key, default| number(key).filter(|v| v.is_finite()).unwrap_or(default);
        let cap = |key, default| number(key).unwrap_or(default).max(0.);
        Self(ConstraintKind::Prismatic {
            spin,
            actuator_type,
            velocity: n("Velocity", 0.),
            speed: cap("Speed", 0.),
            motor_max_force: cap("MotorMaxForce", 0.),
            motor_max_accel: cap("MotorMaxAcceleration", f64::INFINITY),
            servo_max_force: cap("ServoMaxForce", 0.),
            target_position: n("TargetPosition", 0.),
            responsiveness: n("LinearResponsiveness", Self::DEFAULT_RESPONSE).max(0.),
            limits_enabled,
            lower_limit: n("LowerLimit", 0.),
            upper_limit: n("UpperLimit", 5.),
            restitution: n("Restitution", 0.).clamp(0., 1.),
        })
    }
}

#[derive(Clone, Copy)]
pub(super) enum Stop {
    Free,
    Lower,
    Upper,
    Locked,
}

impl Stop {
    pub(super) fn permits(self, direction: f64) -> bool {
        match self {
            Self::Locked => false,
            Self::Lower => direction >= 0.,
            Self::Upper => direction <= 0.,
            Self::Free => true,
        }
    }

    pub(super) fn at(position: f64, lo: f64, hi: f64) -> Self {
        if lo == hi {
            Self::Locked
        } else if position <= lo {
            Self::Lower
        } else if position >= hi {
            Self::Upper
        } else {
            Self::Free
        }
    }

    // A zero-width rail has no travel in which to rebound.
    pub(super) fn target(self, speed: f64, bounce: f64) -> Option<f64> {
        match self {
            Self::Locked => Some(0.),
            Self::Free => None,
            Self::Lower if speed >= 0. => None,
            Self::Upper if speed <= 0. => None,
            _ if speed.abs() > BOUNCE_VELOCITY_THRESHOLD => Some(-bounce * speed),
            _ => Some(0.),
        }
    }
}

pub(super) fn relative_gravity(
    mc: &MechanicalConstraintSpec, bodies: &[SimulatedAssembly], axis_y: f64, gravity: f64,
) -> f64 {
    // Match free velocity integration: flying bodies have inertia but no weight.
    let falls = |ep: &ConstraintEndpoint| ep.body().is_some_and(|i| !bodies[i].humanoid_flying);
    match (falls(&mc.ep0), falls(&mc.ep1)) {
        (false, true) => -gravity * axis_y,
        (true, false) => gravity * axis_y,
        _ => 0.,
    }
}

// Subtracting two Vector3 world positions can put an endpoint just
// outside a stop. Bound that error along the rail only, and never snap
// legal travel or treat a substantial fraction of a short rail as noise.
fn rail_station(p: [f64; 3], q: [f64; 3], axis: [f64; 3], lo: f64, hi: f64) -> f64 {
    let station = dot3(sub3(q, p), axis);
    if station < lo || station > hi {
        let stop = if station < lo { lo } else { hi };
        let scale = (0..3).map(|i| axis[i].abs() * (p[i].abs() + q[i].abs())).sum::<f64>();
        let tolerance = (scale * f32::EPSILON as f64).min((hi - lo) * 1e-6);
        if (station - stop).abs() <= tolerance { return stop; }
    }
    station
}

// Schedule each change of direction before collision sweeps. A stop at
// the beginning of a step is handled by release_stop instead.
pub(super) fn crossings(
    mc: &MechanicalConstraintSpec, bodies: &[SimulatedAssembly], dt: f64, gravity: f64,
    times: &mut Vec<f64>, cap: usize, colliders: Colliders<'_>, sensors: Option<&Passives<'_>>,
    forces: &rod::Travel,
) {
    let ConstraintKind::Prismatic { lower_limit, upper_limit, restitution, .. } = mc.kind
        else { return };
    let observe = sensors.is_some();
    if !mc.recipients().any(|i| bodies[i].can_collide || (observe && bodies[i].can_touch)) { return; }
    let (p, r, v, _, ma, _) = eval_endpoint(&mc.ep0, bodies);
    let (q, _, u, _, mb, _) = eval_endpoint(&mc.ep1, bodies);
    let axis = normalize3(col0(&r));
    let initial = dot3(sub3(u, v), axis);
    let (lo, hi) = (lower_limit.min(upper_limit), lower_limit.max(upper_limit));
    let station = rail_station(p, q, axis, lo, hi);
    if station < lo || station > hi || hi == lo { return; }
    // The motor acts after gravity. Only equal accelerations cancel.
    let acceleration = relative_gravity(mc, bodies, axis[1], gravity);
    let driven_rate = |h| {
        let incoming = initial + acceleration * h;
        drive_limits(&mc.kind, station, h).map_or(incoming, |drive| {
            incoming + drive.applied_change(incoming, ma + mb, acceleration * h)
        })
    };
    // Before reaching the requested speed a saturated drive adds a
    // constant acceleration of either sign. Check each possible peak
    // of s(t) = initial*t + a*t² against the actual drive, since braking
    // or gravity can erase an earlier crossing by the end of the frame.
    let mut horizon = dt;
    if initial != 0. {
        let distance = if initial > 0. { hi - station } else { station - lo };
        let limit = drive_limits(&mc.kind, station, dt).map_or(0., |d| {
            d.max_change.min(d.max_impulse * (ma + mb)) / dt
        });
        for a in [acceleration - limit, acceleration + limit] {
            if initial * a < 0. {
                let peak = -0.5 * initial / a;
                if peak > 0. && peak < horizon && driven_rate(peak) * initial.signum() * peak >= distance {
                    horizon = peak;
                }
            }
            if limit == 0. { break; }
        }
    }
    let rate = driven_rate(horizon);
    if rate == 0. { return; }
    let travel = (if rate > 0. { hi } else { lo }) - station;
    let mut time = travel / rate;
    if time >= dt { return; }
    // Include both the unconstrained sweep and possible rebound travel.
    // A free pair can also collide with its other end, so only cull
    // isolated rails with one prescribed support.
    let ends = [mc.ep0.body(), mc.ep1.body()];
    if let [Some(i), None] | [None, Some(i)] = ends {
        let body = &bodies[i];
        let extent = len3(body.collision_half()) + len3(sub3(body.center(), body.pos));
        let motor = rate - (initial + acceleration * horizon);
        let change = if ends[0].is_some() { -motor } else { motor };
        let mut driven = add3(body.lin_vel, scale3(axis, change));
        // Use the same gravity state as the rail crossing time. Otherwise
        // a flying body's upward sweep and return path can both vanish.
        if !body.humanoid_flying {
            driven[1] -= gravity * horizon;
        }
        // The rebound changes the axial speed relative to the rail.
        // A moving stop can launch a body whose own sweep is empty.
        let relative_rate = if ends[0].is_some() { -rate } else { rate };
        let area = Aabb3::from_center_extents(body.center(), [extent; 3])
            .swept(scale3(driven, dt))
            .swept(scale3(axis, -relative_rate * dt * (1. + restitution)));
        if !rod::sweep_candidate(body, bodies, ends, colliders, sensors, dt, gravity, forces, area,
            |bounds| area.overlaps(bounds, TOUCH_MARGIN)) { return; }
    }
    // A shorter step also shortens the acceleration and impulse budgets.
    // Find the time at which the actual drive first covers the distance.
    if time > 0. && driven_rate(time) != rate {
        let (mut left, mut right) = (0., horizon);
        for _ in 0..32 {
            let mid = (left + right) * 0.5;
            if driven_rate(mid) * mid * rate.signum() >= travel.abs() {
                right = mid;
            } else {
                left = mid;
            }
        }
        time = right;
    }
    let mut speed = if time > 0. { driven_rate(time).abs() } else { rate.abs() };
    // Duplicate times don't consume slots, so bound the number of
    // predictions separately for short rails with elastic rebounds.
    for _ in 0..=cap {
        if time >= dt || times.len() >= cap { break; }
        if time > 0. { insert_boundary(times,time); }
        if speed <= BOUNCE_VELOCITY_THRESHOLD || restitution == 0. { break; }
        speed *= restitution;
        let next = time + (hi - lo) / speed;
        if next <= time { break; }
        time = next;
    }
}

pub(super) fn release_stop(
    mc: &MechanicalConstraintSpec, bodies: &mut [SimulatedAssembly], gravity_step: f64,
) {
    let ConstraintKind::Prismatic { lower_limit, upper_limit, restitution, .. } = mc.kind
        else { return };
    let (p, r, v, w, ma, _) = eval_endpoint(&mc.ep0, bodies);
    let (q, _, u, _, mb, _) = eval_endpoint(&mc.ep1, bodies);
    let axis = normalize3(col0(&r));
    if ma + mb <= 0. || non_zero_vec3(cross3(axis, w)) { return; }
    let (lo, hi) = (lower_limit.min(upper_limit), lower_limit.max(upper_limit));
    let station = rail_station(p, q, axis, lo, hi);
    let rate = dot3(sub3(u, v), axis);
    // A rotated axis or subtraction of world positions can put a
    // projected stop a few ulps inside the rail on the next substep.
    let epsilon = (16. * f64::EPSILON * (1. + len3(p) + len3(q)))
        .min(if hi > lo { (hi - lo) * 0.25 } else { f64::INFINITY });
    let at = if (station - lo).abs() <= epsilon { lo }
        else if (station - hi).abs() <= epsilon { hi }
        else { return };
    let stop = Stop::at(at, lo, hi);
    if stop.permits(rate) { return; }
    // Gravity pushing into an already engaged stop is a support load,
    // not impact speed. Still cancel the full kick in the reaction.
    let kick = relative_gravity(mc, bodies, axis[1], gravity_step);
    let incident = if stop.permits(kick) { rate } else { rate - kick };
    let target = stop.target(incident, restitution).unwrap_or(0.);
    let impulse = scale3(axis, (target - rate) / (ma + mb));
    for (ep, weight) in [(&mc.ep0, -ma), (&mc.ep1, mb)] {
        if let Some(i) = ep.body() {
            bodies[i].lin_vel = add3(bodies[i].lin_vel, scale3(impulse, weight));
        }
    }
}

// Axial travel is independent on a fixed prismatic rail and on centered
// sliders whose spin leaves the rail direction unchanged.
pub(super) fn impact(
    mc: &MechanicalConstraintSpec, bodies: &[SimulatedAssembly], h: f64,
) -> Option<rod::Impact> {
    let ConstraintKind::Prismatic { lower_limit, upper_limit, restitution: e, ref spin, .. } = mc.kind
        else { return None };
    let (p, r, v, w, ..) = eval_endpoint(&mc.ep0, bodies);
    let (q, second, u, z, ..) = eval_endpoint(&mc.ep1, bodies);
    // An initial alignment correction can move an offset attachment
    // independently of the predicted linear travel.
    if spin.is_none() && rotation_error(&r, &second).is_some() { return None; }
    let axis = normalize3(col0(&r));
    // Allow for roundoff when the world axis came through a Luau Vector3.
    let transverse = |omega| len3(cross3(axis, omega)) > 1e-6 * len3(omega).max(1.);
    if transverse(w) { return None; }
    if transverse(z) {
        let spin = spin.as_ref()?;
        let twist = col0(&mul_mat(&r, &spin.incline));
        if mc.ep0.body().is_some() || len3(sub3(twist, col0(&second))) > 1e-6
            || len3(cross3(twist, z)) > 1e-6 * len3(z).max(1.) { return None; }
    }
    let delta = sub3(q, p);
    let speed = sub3(u, v);
    let rate = dot3(speed, axis);
    let (lo, hi) = (lower_limit.min(upper_limit), lower_limit.max(upper_limit));
    let station = rail_station(p, q, axis, lo, hi);
    let (target, outgoing) = rebound(station, rate, h, (lo, hi, e), BOUNCE_VELOCITY_THRESHOLD)?;
    let end = add3(delta, scale3(speed, h));
    Some(rod::Impact {
        end, speed,
        change: scale3(axis, outgoing - rate),
        shift: scale3(axis, target - dot3(end, axis)),
    })
}

pub(super) fn rebound(
    station: f64, rate: f64, h: f64, (lo, hi, e): (f64, f64, f64), threshold: f64,
) -> Option<(f64, f64)> {
    if rate.abs() <= threshold || station < lo || station > hi || lo >= hi { return None; }
    let stop = if rate > 0. { hi } else { lo };
    let time = h - (stop - station) / rate;
    if time <= 0. { return None; }

    // Full traversals take width/(speed*e^k) seconds. Invert the sum
    // to skip them together, even for a very narrow elastic rail.
    let width = hi - lo;
    let travel = time * rate.abs();
    let (count, residual, factor) = if travel * e < width {
        (0., travel * e, 1.)
    } else if e == 1. {
        ((travel / width).floor(), travel % width, 1.)
    } else {
        let log = -e.ln();
        let possible = ((travel / width * (1. - e)).ln_1p() / log).floor();
        // Don't count crossings after the first non-bouncing impact:
        // each extra crossing would switch which end holds the part.
        let cutoff = if threshold == 0. { f64::INFINITY }
            else { ((rate.abs() / threshold).ln() / log).ceil() };
        let n = possible.min(cutoff);
        let spent = width * (n * log).exp_m1() / (1. - e);
        let factor = if n == cutoff { 0. } else { (-n * log).exp() };
        (n, (travel - spent).max(0.) * factor * e, factor)
    };
    let odd = count % 2. == 1.;
    let direction = if odd { rate.signum() } else { -rate.signum() };
    let last = if direction > 0. { lo } else { hi };
    let stopped = rate.abs() * factor <= threshold;
    let target = if stopped { last } else { last + direction * residual };
    let outgoing = if stopped { 0. } else { direction * rate.abs() * factor * e };
    Some((target, outgoing))
}

pub(super) fn align(mc: &MechanicalConstraintSpec, bodies: &mut [SimulatedAssembly]) {
    let (_, a, ..) = eval_endpoint(&mc.ep0, bodies);
    let (_, b, ..) = eval_endpoint(&mc.ep1, bodies);
    if let Some((axis, angle)) = rotation_error(&a, &b) {
        physics_socket::Socket::rotate(mc, bodies, axis, angle, 0.);
    }
}

pub(super) fn rotation_error(a: &[f64; 9], b: &[f64; 9]) -> Option<([f64; 3], f64)> {
    let r = mul_mat(b, &transpose_mat(a));
    let skew = [r[7] - r[5], r[2] - r[6], r[3] - r[1]];
    let sine = len3(skew) * 0.5;
    let cosine = (r[0] + r[4] + r[8] - 1.) * 0.5;
    if sine < 1e-10 && cosine > 0. {
        return None;
    }
    let axis = if sine < 1e-7 && cosine < 0. {
        // For a half turn, R + I projects onto the rotation axis.
        let mut best = [0.; 3];
        for i in 0..3 {
            let mut row = [r[i * 3], r[i * 3 + 1], r[i * 3 + 2]];
            row[i] += 1.;
            if dot3(row, row) > dot3(best, best) {
                best = row;
            }
        }
        if dot3(best, skew) < 0. {
            best = scale3(best, -1.);
        }
        normalize3(best)
    } else {
        normalize3(skew)
    };
    Some((axis, sine.atan2(cosine)))
}

pub(super) struct Drive {
    target: f64,
    max_change: f64,
    pub(super) max_impulse: f64,
    pub(super) stop: Stop,
}

impl Drive {
    pub(super) fn applied_change(&self, speed: f64, inverse_mass: f64, kick: f64) -> f64 {
        let cap = self.max_impulse * inverse_mass;
        self.change_under_load(speed, kick).clamp(-cap, cap)
    }

    pub(super) fn change(&self, speed: f64) -> f64 {
        self.change_under_load(speed, 0.)
    }

    pub(super) fn change_under_load(&self, speed: f64, kick: f64) -> f64 {
        // Resolve an existing impact before any motor command, even a
        // zero-speed brake. Separating motion can still be braked to rest.
        // Gravity alone is not an impact. Keep it in the requested
        // change so lifting still costs the full supporting impulse.
        if !self.stop.permits(speed) && !self.stop.permits(speed - kick) {
            return 0.;
        }
        let target = if self.stop.permits(self.target) { self.target } else { 0. };
        (target - speed).clamp(-self.max_change, self.max_change)
    }
}

pub(super) fn drive_limits(kind: &ConstraintKind, station: f64, h: f64) -> Option<Drive> {
    let ConstraintKind::Prismatic {
        actuator_type,
        velocity,
        motor_max_force,
        motor_max_accel,
        servo_max_force,
        speed,
        responsiveness,
        target_position,
        limits_enabled,
        lower_limit,
        upper_limit,
        ..
    } = *kind
    else {
        return None;
    };
    let stop = if limits_enabled {
        Stop::at(station, lower_limit.min(upper_limit), lower_limit.max(upper_limit))
    } else {
        Stop::Free
    };
    let (target, max_change, max_impulse) = match actuator_type {
        1 if motor_max_force > 0. => (velocity, motor_max_accel * h, motor_max_force * h),
        2 if servo_max_force > 0. => {
            let request = Rail::servo_error(target_position, station) * responsiveness.min(1. / h);
            (
                request.clamp(-speed, speed),
                f64::INFINITY,
                servo_max_force * h,
            )
        }
        // Even without a linear motor an inclined spin motor can push
        // against the rail. Include the stop in the coupled solve.
        _ if matches!(stop, Stop::Lower | Stop::Upper)
            && matches!(kind, ConstraintKind::Prismatic { spin: Some(_), .. }) =>
            (0., 0., 0.),
        _ => return None,
    };
    Some(Drive { target, max_change, max_impulse, stop })
}

// After eliminating common rotation, slide and twist obey
// ds = inverse*J - lever*dw, inertia*dw = K - lever*J.
// Return the slide impulse J and twist change dw, respecting both budgets.
pub(super) fn coupled_drive(
    inverse: f64,
    inertia: f64,
    lever: f64,
    (change, max_impulse): (f64, f64),
    (angular, cap): (f64, f64),
    (slide, rail): (f64, Stop),
    rate: f64,
    stop: Option<physics_socket::AngularStop>,
) -> (f64, f64) {
    let linear = |dw: f64| ((change + lever * dw) / inverse).clamp(-max_impulse, max_impulse);
    let mut impulse = linear(angular);
    let wanted = inertia * angular + lever * impulse;
    let torque = wanted.clamp(-cap, cap);
    if torque != wanted {
        let free = inverse + lever * lever / inertia;
        impulse = ((change + lever * torque / inertia) / free).clamp(-max_impulse, max_impulse);
    }
    let mut delta = (torque - lever * impulse) / inertia;
    if stop.is_some_and(|s| !s.blocks(rate) && s.blocks(rate + delta)) {
        delta = -rate;
        impulse = linear(delta);
    }
    if rail.permits(slide) && !rail.permits(slide + inverse * impulse - lever * delta) {
        // Enforce ds = -slide. The rail supplies the reaction beyond the
        // motor budget, while the spin motor still has its torque limit.
        let fixed = inertia + lever * lever / inverse;
        let bias = lever * slide / inverse;
        let torque = (fixed * angular - bias).clamp(-cap, cap);
        delta = (torque + bias) / fixed;
        if stop.is_some_and(|s| !s.blocks(rate) && s.blocks(rate + delta)) {
            delta = -rate;
        }
        impulse = (lever * delta - slide) / inverse;
    }
    (impulse, delta)
}

// Response to a unit slide impulse. Eliminate axial translation first,
// then solve common rotation and (for cylinders) independent twist.
// Both the sweep planner and the live step need the same relative
// velocity change, including the motion induced by off-center pivots.
pub(super) struct PairMotion {
    pub(super) dv: [f64;3],
    pub(super) common: [f64;3],
    pub(super) twist: [f64;3],
}

impl PairMotion {
    pub(super) fn apply(self, a: &mut SimulatedAssembly, b: &mut SimulatedAssembly) {
        let total = a.mass + b.mass;
        a.lin_vel = sub3(a.lin_vel, scale3(self.dv, b.mass / total));
        b.lin_vel = add3(b.lin_vel, scale3(self.dv, a.mass / total));
        a.ang_vel = add3(a.ang_vel, self.common);
        b.ang_vel = add3(b.ang_vel, add3(self.common, self.twist));
    }
}

pub(super) fn pair_motion(
    mc: &MechanicalConstraintSpec, a: &SimulatedAssembly, b: &SimulatedAssembly,
    r0: &[f64;9], r1: &[f64;9], p0: [f64;3], point: [f64;3],
    h: f64, gravity: f64, preview: bool,
) -> Option<PairMotion> {
    let (spin, locked) = match &mc.kind {
        ConstraintKind::Hinge(spin) => return spin.pair_motion(mc, a, b, h, r0, r1, point),
        ConstraintKind::Prismatic { spin, limits_enabled, lower_limit, upper_limit, .. } =>
            (spin.as_deref(), *limits_enabled && lower_limit == upper_limit),
        _ => return None,
    };
    let mut axis = normalize3(col0(r0));
    if axis == [0.;3] { axis = [1.,0.,0.]; }
    let station = dot3(sub3(point, p0), axis);
    let Some(drive) = drive_limits(&mc.kind, station, h).filter(|_| !locked) else {
        return spin?.pair_motion(mc, a, b, h, r0, r1, point);
    };
    let pivot = spin.map(|spin| {
        let axis = col0(r1);
        let rate = dot3(axis, sub3(b.ang_vel, a.ang_vel));
        let pivot = Pivot { point, axis, stop: spin.angular_stop(r0, r1) };
        (pivot, spin.request(rate, h, r0, r1))
    });
    let kick = match (a.humanoid_flying, b.humanoid_flying) {
        (true, false) => -gravity * h * axis[1],
        (false, true) => gravity * h * axis[1],
        _ => 0.,
    };
    drive_pair(a, b, axis, point, pivot, drive, kick, preview)
}

fn drive_pair(
    a: &SimulatedAssembly,
    b: &SimulatedAssembly,
    axis: [f64; 3],
    point: [f64; 3],
    pivot: Option<(Pivot, (f64, f64))>,
    drive: Drive,
    kick: f64,
    preview: bool,
) -> Option<PairMotion> {
    let total = a.mass + b.mass;
    let mu = a.mass * b.mass / total;
    let r = sub3(b.center(), a.center());
    let project = |v| sub3(v, scale3(axis, dot3(axis, v)));
    let c = cross3(r, axis);
    let arm = sub3(b.center(), point);
    let relative = sub3(b.ang_vel, a.ang_vel);
    let drift = add3(cross3(a.ang_vel, r), cross3(relative, arm));
    let speed = dot3(axis, sub3(sub3(b.lin_vel, a.lin_vel), drift)) + if preview { kick } else { 0. };
    let change = drive.change_under_load(speed, kick);
    if change == 0. && pivot.as_ref().is_none_or(|(_, (dw, _))| *dw == 0.) {
        return None;
    }
    let inertia = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]].map(|n| {
        add3(
            add3(a.momentum(n), b.momentum(n)),
            scale3(cross3(r, project(cross3(n, r))), mu),
        )
    });
    let mut omega = geometry::assembly_inertia::solve(inertia, scale3(c, -1.)).ok()?;
    let inverse = 1. / mu - dot3(c, omega);
    if inverse <= 0. {
        return None;
    }
    let max_impulse = drive.max_impulse;
    let mut impulse = (change / inverse).clamp(-max_impulse, max_impulse);
    let mut twist = [0.; 3];
    let mut reaction = [0.; 3];
    if let Some((p, (angular, cap))) = pivot {
        let tangent = cross3(p.axis, arm);
        let spin = b.momentum(p.axis);
        let coupling = add3(spin, scale3(cross3(r, project(tangent)), mu));
        if let Ok(response) = geometry::assembly_inertia::solve(inertia, coupling) {
            let effective = dot3(p.axis, spin) + mu * dot3(tangent, project(tangent))
                - dot3(coupling, response);
            if effective > 0. {
                let lever = dot3(tangent, axis) + dot3(coupling, omega);
                let (j, delta) = coupled_drive(
                    inverse,
                    effective,
                    lever,
                    (change, max_impulse),
                    (angular, cap),
                    (speed, drive.stop),
                    dot3(relative, p.axis),
                    p.stop,
                );
                impulse = j;
                reaction = scale3(response, delta);
                twist = scale3(p.axis, delta);
            }
        }
    }
    omega = sub3(scale3(omega, impulse), reaction);
    let motion = add3(cross3(omega, r), cross3(twist, arm));
    let dv = add3(scale3(axis, impulse / mu), project(motion));
    Some(PairMotion { dv, common: omega, twist })
}

#[derive(Clone, Copy)]
pub(super) struct Impact {
    pub rail: Stop,
    pub slide: f64,
    pub rate: f64,
    pub target: f64,
    pub angular: physics_socket::AngularStop,
}

impl Impact {
    // Test each single-stop impulse before enforcing both targets.
    // A unilateral stop cannot pull a separating body back toward it.
    pub fn resolve(self, rebound: f64, mass: f64, coupling: f64, inertia: f64) -> (f64, f64) {
        let ds = self.target - self.slide;
        let dw = rebound - self.rate;
        if !self.rail.permits(self.slide) && inertia > 0.
            && !self.angular.blocks(-coupling * ds / inertia - dw)
        {
            return (self.target, self.rate - coupling * ds / inertia);
        }
        // The side of the rail, not the incoming speed, determines
        // whether the angular impulse alone clears the linear stop.
        if mass > 0. && self.rail.permits(-coupling * dw / mass - ds) {
            return (self.slide - coupling * dw / mass, rebound);
        }
        (self.target, rebound)
    }
}

pub(super) struct Pivot {
    pub point: [f64; 3],
    pub axis: [f64; 3],
    pub stop: Option<physics_socket::AngularStop>,
}

// Solve the three angular momentum equations in the pair's center-of-mass
// frame. Eliminate the free slide speed unless a stop prescribes it.
pub(super) fn velocity(
    a: &mut SimulatedAssembly,
    b: &mut SimulatedAssembly,
    axis: [f64; 3],
    position_error: [f64; 3],
    stop: Stop,
    bounce: f64,
    pivot: Option<Pivot>,
    simultaneous: Option<Impact>,
) {
    let total = a.mass + b.mass;
    let mu = a.mass * b.mass / total;
    let r = sub3(b.center(), a.center());
    let dv = sub3(b.lin_vel, a.lin_vel);
    // The angular solver has already applied the motor and angular stops.
    // Preserve its relative spin, including the velocity of an offset COM.
    let (mut twist, mut drift) = if let Some(ref pivot) = pivot {
        let twist = sub3(b.ang_vel, a.ang_vel);
        (twist, cross3(twist, sub3(b.center(), pivot.point)))
    } else {
        ([0.; 3], [0.; 3])
    };
    let axial = dot3(axis, sub3(dv, drift));
    let c = cross3(r, axis);
    let momentum = add3(
        add3(a.momentum(a.ang_vel), b.momentum(sub3(b.ang_vel, twist))),
        // The positional correction is not an external torque. Preserve
        // the momentum measured before the two centers were shifted.
        scale3(
            sub3(cross3(add3(r, position_error), dv), cross3(r, drift)),
            mu,
        ),
    );
    let basis = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
    let inertia = basis.map(|n| {
        add3(
            add3(a.momentum(n), b.momentum(n)),
            scale3(cross3(r, cross3(n, r)), mu),
        )
    });
    let free = basis.map(|n| scale3(c, mu * dot3(c, n)));
    let reduced = std::array::from_fn(|i| sub3(inertia[i], free[i]));
    let Ok(mut omega) =
        geometry::assembly_inertia::solve(reduced, sub3(momentum, scale3(c, mu * axial)))
    else {
        return;
    };
    let mut slide = axial - dot3(c, omega);
    if let (Some(hit), Some(p)) = (simultaneous, pivot.as_ref()) {
        let tangent = cross3(p.axis, sub3(b.center(), p.point));
        let spin = b.momentum(p.axis);
        let coupling = add3(spin, scale3(cross3(r, tangent), mu));
        if let (Ok(rot), Ok(axial)) = (
            geometry::assembly_inertia::solve(inertia, coupling),
            geometry::assembly_inertia::solve(inertia, c),
        ) {
            let rate = dot3(twist, p.axis);
            let (target, rebound) = hit.resolve(rate,
                mu * (1. - mu * dot3(c, axial)),
                mu * (dot3(tangent, axis) - dot3(c, rot)),
                dot3(p.axis, spin) + mu * dot3(tangent, tangent) - dot3(coupling, rot));
            let change = rebound - rate;
            omega = sub3(sub3(omega, scale3(axial, mu * (target - slide))), scale3(rot, change));
            twist = add3(twist, scale3(p.axis, change));
            drift = add3(drift, scale3(tangent, change));
            slide = target;
        }
    } else if let Some(target) = stop.target(slide, bounce) {
        let Ok(mut locked) =
            geometry::assembly_inertia::solve(inertia, sub3(momentum, scale3(c, mu * target)))
        else {
            return;
        };
        // A slide impact cannot supply torque about the cylinder's free
        // axis. Eliminate common rotation from the twist momentum equation,
        // then apply its equal and opposite reaction to the pair.
        if let Some(p) = pivot.filter(|_| matches!(stop, Stop::Lower | Stop::Upper)) {
            let tangent = cross3(p.axis, sub3(b.center(), p.point));
            let spin = b.momentum(p.axis);
            let coupling = add3(spin, scale3(cross3(r, tangent), mu));
            if let Ok(response) = geometry::assembly_inertia::solve(inertia, coupling) {
                let effective =
                    dot3(p.axis, spin) + mu * dot3(tangent, tangent) - dot3(coupling, response);
                if effective > 0. {
                    let loss = dot3(coupling, sub3(omega, locked))
                        + mu * dot3(tangent, axis) * (slide - target);
                    let mut change = loss / effective;
                    let rate = dot3(twist, p.axis);
                    if p.stop.is_some_and(|s| s.blocks(rate + change)) {
                        change = -rate;
                    }
                    locked = sub3(locked, scale3(response, change));
                    twist = add3(twist, scale3(p.axis, change));
                    drift = add3(drift, scale3(tangent, change));
                }
            }
        }
        slide = target;
        omega = locked;
    }
    let relative = add3(add3(cross3(omega, r), scale3(axis, slide)), drift);
    let correction = sub3(dv, relative);
    a.lin_vel = add3(a.lin_vel, scale3(correction, b.mass / total));
    b.lin_vel = sub3(b.lin_vel, scale3(correction, a.mass / total));
    a.ang_vel = omega;
    b.ang_vel = add3(omega, twist);
}
