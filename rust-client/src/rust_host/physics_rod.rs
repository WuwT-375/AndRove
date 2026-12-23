//! Fixed separation and optional independent cones at the rod ends.
use super::*;

// First exit from the allowed interval in the frame of the pin's center.
// For a load at rest in that frame the squared separation is a sinusoid,
// even when the load lies outside the plane of the orbit.
pub(super) fn orbital_catch(delta: [f64;3], tangent: [f64;3], angular: [f64;3],
                          lo: f64, hi: f64, dt: f64) -> Option<f64> {
    let omega = len3(angular);
    let start = dot3(delta,delta);
    if omega <= 1e-8 || start < lo*lo || start > hi*hi { return None; }
    let axis = scale3(angular, 1./omega);
    let arm = scale3(cross3(tangent,axis), 1./omega);
    let center_to_load = add3(delta,arm);
    // d²(t) - d²(0) = a*(1-cos(theta)) + b*sin(theta).
    let a = 2.*dot3(center_to_load,arm);
    let b = -2.*dot3(delta,tangent)/omega;
    let amplitude = a.hypot(b);
    let mut first = dt;
    for (length, direction) in [(hi,-1.),(lo,1.)] {
        let target = length*length - start - a;
        if length <= 0. || target.abs() >= amplitude { continue; }
        // The positive phase is the inward crossing, negative outward.
        let phase = b.atan2(-a) + direction * (target/amplitude).acos();
        let time = phase.rem_euclid(std::f64::consts::TAU)/omega;
        if time > 0. && time < first { first = time; }
    }
    (first < dt).then_some(first)
}

// Relative ballistic flight against a revolving pin. A chord differs
// from the curve by at most max_acceleration * duration² / 8. Discard
// intervals wholly inside the allowed shell and search the rest in
// time order, including excursions that return before the frame ends.
pub(super) fn ballistic_catch(delta: [f64;3], tangent: [f64;3], angular: [f64;3],
    drift: [f64;3], gravity: f64, limits: (f64,f64), dt: f64) -> Option<f64> {
    let (lo,hi) = limits;
    if gravity == 0. && drift == [0.;3] {
        return orbital_catch(delta,tangent,angular,lo,hi,dt);
    }
    let omega = len3(angular);
    let distance = len3(delta);
    if omega <= 1e-8 || distance < lo || distance > hi { return None; }
    // A separating contact can cross the same stop again. Only defer
    // to the resting solver when motion is already blocked at t=0.
    let radial = dot3(delta,sub3(drift,tangent));
    if (distance == hi && radial >= 0.) || (lo > 0. && distance == lo && radial <= 0.) {
        return None;
    }
    let axis = scale3(angular,1./omega);
    let arm = scale3(cross3(tangent,axis),1./omega);
    let acceleration = gravity.abs() + omega*len3(tangent);
    let position = |t: f64| {
        let (sin,cos) = (omega*t).sin_cos();
        let mut p = add3(delta,scale3(drift,t));
        p[1] -= 0.5*gravity*t*t;
        sub3(add3(p,scale3(arm,1.-cos)),scale3(tangent,sin/omega))
    };
    curve_catch(delta, limits, dt, acceleration, position)
}

fn curve_catch(delta: [f64;3], (lo,hi): (f64,f64), dt: f64,
    acceleration: f64, position: impl Fn(f64) -> [f64;3]) -> Option<f64> {
    let distance = len3(delta);
    if distance < lo || distance > hi { return None; }
    // Bound work for nearly grazing or very fast orbits.
    let mut stack = [(0.,[0.;3]); 52];
    let mut depth = 1;
    stack[0] = (dt,position(dt));
    let (mut start,mut a) = (0.,delta);
    for _ in 0..256 {
        let (end,b) = stack[depth-1];
        let h = end-start;
        let error = acceleration*h*h/8.;
        let outside = dot3(b,b) > hi*hi || dot3(b,b) < lo*lo;
        // At a releasing endpoint the uniform error bound can never
        // clear the first interval. At fraction u the chord error is
        // bounded by 4*error*u*(1-u), so a sufficient inward margin
        // at b proves separation throughout. For the lower limit use
        // the supporting plane perpendicular to the initial radius.
        let releasing = start == 0. && (
            (distance == hi && len3(b)+4.*error < hi && (lo == 0. || dot3(a,b) > hi*(lo+4.*error)))
            || (lo > 0. && distance == lo && dot3(a,b) > lo*(lo+4.*error)
                && distance.max(len3(b))+error < hi)
        );
        let clear = releasing || (!outside && len3(a).max(len3(b))+error < hi && (lo == 0. || {
            let chord = sub3(b,a);
            let t = (-dot3(a,chord)/dot3(chord,chord).max(f64::MIN_POSITIVE)).clamp(0.,1.);
            len3(add3(a,scale3(chord,t))) > lo+error
        }));
        if clear || depth == stack.len() || h <= dt*1e-14 {
            if outside { return Some(end); }
            depth -= 1;
            if depth == 0 { return None; }
            (start,a) = (end,b);
        } else {
            let mid = start+h*0.5;
            stack[depth] = (mid,position(mid));
            depth += 1;
        }
    }
    None
}

// A rope can rebound repeatedly and a passive spring can hit its
// opposite stop. Predict from the post-impulse velocity at each hit.
// These times only subdivide the step; the solver rechecks the actual
// geometry at every boundary, including after intervening collisions.
pub(super) fn rebound_boundaries(mut delta: [f64;3], mut tangent: [f64;3], angular: [f64;3],
    mut drift: [f64;3], gravity: f64, limits: (f64,f64), restitution: f64, dt: f64,
    first: f64, boundaries: &mut Vec<f64>, cap: usize) {
    let (lo,hi) = limits;
    if lo >= hi || (lo == 0. && restitution == 0.) { return; }
    let omega = len3(angular);
    let axis = scale3(angular,1./omega);
    let mut elapsed = 0.;
    let mut h = first;
    // Shared times must not remove the bound on prediction work.
    for _ in 0..cap {
        if boundaries.len() >= cap { break; }
        elapsed += h;
        if dt-elapsed <= 1e-9 { break; }
        let next = mul_mat_vec(&axis_angle_matrix(axis,omega*h),tangent);
        let travel = scale3(cross3(axis,sub3(tangent,next)),1./omega);
        delta = add3(delta,sub3(scale3(drift,h),travel));
        delta[1] -= 0.5*gravity*h*h;
        drift[1] -= gravity*h;
        tangent = next;
        let n = normalize3(delta);
        let rate = dot3(sub3(drift,tangent),n);
        let bounce = if rate > BOUNCE_VELOCITY_THRESHOLD { restitution } else { 0. };
        drift = sub3(drift,scale3(n,rate*(1.+bounce)));
        let next_limits = if bounce > 0. {
            // The crossing search returns the first outside sample.
            // Restart just inside the shell to absorb roundoff.
            delta = scale3(n,hi*(1.-4.*f64::EPSILON));
            limits
        } else {
            // An inelastic impact has zero radial speed. Only continue a
            // free flight when radial acceleration separates the contact.
            if lo == 0. { break; }
            let relative = sub3(drift,tangent);
            let accel = dot3(relative,relative)/len3(delta)
                - gravity*n[1] - dot3(n,cross3(angular,tangent));
            if rate*accel >= 0. { break; }
            if rate > 0. { (lo,f64::INFINITY) } else { (0.,hi) }
        };
        let Some(time) = ballistic_catch(delta,tangent,angular,drift,gravity,next_limits,dt-elapsed)
            else { break };
        if time <= 1e-9 { break; }
        insert_boundary(boundaries,elapsed+time);
        h = time;
    }
}

pub(super) fn passive_limits(kind: &ConstraintKind) -> Option<(f64, f64)> {
    match *kind {
        ConstraintKind::Spring {
            limits_enabled: true, min_length, max_length, stiffness, damping, max_force, ..
        } if max_force == 0. || (stiffness == 0. && damping == 0.) => Some((min_length, max_length)),
        _ => None,
    }
}

// With both stops at the same radius there is no free flight between
// impacts. Integrate the bilateral constraint along the arc instead.
pub(super) fn fixed_radius(kind: &ConstraintKind) -> Option<f64> {
    match *kind {
        ConstraintKind::Rod { length, limits: None } => Some(length),
        _ => passive_limits(kind).and_then(|(lo, hi)| (lo == hi && hi >= 1e-6).then_some(hi)),
    }
}

// Reverse the orbital frame when the spinning attachment belongs to the
// load. Only predict contact time: the regular point impulse solver must
// use the rotated lever arm, not the center-of-mass rebound formula.
pub(super) fn spinning_load_catch(
    mc: &MechanicalConstraintSpec, bodies: &[SimulatedAssembly], gravity: f64, dt: f64,
    pin_linear: Option<[f64;3]>, after_split: bool,
) -> Option<f64> {
    let (lo, hi) = match mc.kind {
        ConstraintKind::Rope { length, winch: None, .. } => (0., length),
        _ => passive_limits(&mc.kind)?,
    };
    if lo >= hi { return None; }
    for (load, other) in [(&mc.ep0, &mc.ep1), (&mc.ep1, &mc.ep0)] {
        let Some(i) = load.body() else { continue };
        let body = &bodies[i];
        if body.ang_vel == [0.; 3] || body.joint_count != 1 || !body.movers.is_empty()
            || body.controller_driven || body.humanoid_id.is_some() { continue; }
        let (point, ..) = eval_endpoint(load, bodies);
        let tangent = cross3(body.ang_vel, sub3(point, body.center()));
        if tangent == [0.; 3] { continue; }
        let (target, _, speed, spin, ..) = eval_endpoint(other, bodies);
        let (linear, relative_g) = if let Some(j) = other.body() {
            let peer = &bodies[j];
            if peer.joint_count != 1 || !peer.movers.is_empty() || peer.controller_driven
                || peer.humanoid_id.is_some() { continue; }
            (peer.lin_vel, 0.)
        } else {
            (pin_linear.unwrap_or(speed), -gravity)
        };
        let delta = sub3(target, point);
        // A tangential release can separate only cubically in time. Give
        // the just-solved stop its rest tolerance so the bounded search
        // does not exhaust its work there. Keep the opposite stop exact.
        let distance = len3(delta);
        let margin = |limit| {
            let band = distance_stop_tolerance(limit).min((hi-lo)*1e-6);
            if after_split && (distance-limit).abs() <= band { band } else { 0. }
        };
        let (lo, hi) = ((lo-margin(lo)).max(0.), hi+margin(hi));
        if !after_split {
            // A point already moving into the stop must react before
            // rotation carries it back inside the permitted interval.
            let radial = dot3(delta, sub3(speed, add3(body.lin_vel, tangent)));
            if (distance == hi && radial > 0.) || (distance == lo && lo > 0. && radial < 0.) {
                return Some(0.);
            }
        }
        let drift = sub3(linear, body.lin_vel);
        let second = sub3(speed, linear);
        if second == [0.;3] || spin == body.ang_vel {
            return ballistic_catch(delta, sub3(tangent, second), body.ang_vel,
                drift, relative_g, (lo, hi), dt);
        }
        // Independent spin axes: integrate each rotating point velocity
        // separately. Their acceleration magnitudes bound relative curvature.
        let travel = |w, v| {
            let rate = len3(w);
            let arm = scale3(cross3(v, w), 1. / (rate * rate));
            move |t: f64| {
                let (sin, cos) = (rate*t).sin_cos();
                add3(scale3(arm, cos-1.), scale3(v, sin/rate))
            }
        };
        if len3(spin) <= 1e-8 || len3(body.ang_vel) <= 1e-8 { continue; }
        let a = travel(body.ang_vel, tangent);
        let b = travel(spin, second);
        let acceleration = relative_g.abs() + len3(body.ang_vel)*len3(tangent) + len3(spin)*len3(second);
        return curve_catch(delta, (lo, hi), dt, acceleration, |t| {
            let mut offset = add3(delta, scale3(drift, t));
            offset[1] -= 0.5*relative_g*t*t;
            add3(offset, sub3(b(t), a(t)))
        });
    }
    None
}

pub(super) fn passive(mc: &MechanicalConstraintSpec, bodies: &[SimulatedAssembly]) -> bool {
    [&mc.ep0, &mc.ep1].into_iter().all(|ep| match ep {
        ConstraintEndpoint::Static { velocity, angular, .. } =>
            (!non_zero_vec3(*velocity) && !non_zero_vec3(*angular))
                // Uniform translation cancels out of the relative angular
                // trajectory. The end-pin pass still advances the pivot.
                || (*angular == [0.; 3] && matches!(mc.kind, ConstraintKind::Rope { .. }
                    | ConstraintKind::Hinge(_) | ConstraintKind::Socket(_)
                    | ConstraintKind::Rod { limits: None, .. }
                    | ConstraintKind::Spring { limits_enabled: true, .. }
                    | ConstraintKind::Prismatic { limits_enabled: true, .. })),
        ConstraintEndpoint::Assembly { .. } => true,
    }) && passive_load(mc, bodies)
}

pub(super) fn passive_load(mc: &MechanicalConstraintSpec, bodies: &[SimulatedAssembly]) -> bool {
    // A fixed hinge or prismatic rail has a single degree of freedom
    // even when mounted at the edge. The hinge drive includes orbital
    // inertia; a prismatic rail locks rotation and translates as a unit.
    // Socket impacts also solve the pin reaction at the corrected arm.
    // AngularImpact checks planarity and rejects changed trajectories.
    let offset_allowed = matches!(mc.kind, ConstraintKind::Hinge(_) | ConstraintKind::Socket(_)
        | ConstraintKind::Prismatic { spin: None, .. })
        && (mc.ep0.body().is_none() != mc.ep1.body().is_none());
    [&mc.ep0, &mc.ep1].into_iter().all(|ep| match ep {
        ConstraintEndpoint::Static { .. } => true,
        ConstraintEndpoint::Assembly { asm_idx, local_pos, .. } => {
            let body = &bodies[*asm_idx];
            let center = body.inertia.as_ref().map_or([0.; 3], |mass| mass.center);
            // The slider sweep accounts for gravity per endpoint. A flying
            // humanoid on a rail has no ground reaction or walking solver.
            let flying_rail = body.humanoid_flying && matches!(mc.kind, ConstraintKind::Prismatic { .. });
            body.joint_count == 1 && body.movers.is_empty() && (body.humanoid_id.is_none() || flying_rail)
                && !body.controller_driven && (offset_allowed || matches!(mc.kind, ConstraintKind::Torsion(_))
                    || len3(sub3(*local_pos, center)) < 1e-8)
        }
    })
}

// Split a polynomial at its turning points so a brief crossing with
// both endpoints on the same side isn't missed. Times are fractions of
// one frame. Only sign-changing roots matter; grazing needs no impulse.
fn roots(c: &[f64], out: &mut [f64; 4]) -> usize {
    let degree = c.len() - 1;
    if degree == 0 { return 0; }
    if c[degree] == 0. { return roots(&c[..degree], out); }
    if degree == 1 {
        let t = -c[0] / c[1];
        if t > 0. && t < 1. { out[0] = t; return 1; }
        return 0;
    }
    if degree == 2 {
        let disc = c[1]*c[1] - 4.*c[2]*c[0];
        if disc <= 0. { return 0; }
        let q = -0.5 * (c[1] + disc.sqrt().copysign(c[1]));
        let (a, b) = (q / c[2], c[0] / q);
        let mut count = 0;
        for t in [a.min(b), a.max(b)] {
            if t > 0. && t < 1. {
                out[count] = t;
                count += 1;
            }
        }
        return count;
    }
    let mut derivative = [0.; 4];
    for i in 1..=degree { derivative[i-1] = c[i] * i as f64; }
    let mut cuts = [0.; 4];
    let n = roots(&derivative[..degree], &mut cuts);
    cuts[n] = 1.;
    let value = |t: f64| c.iter().rev().fold(0., |v, a| v*t+a);
    let mut count = 0;
    let mut left = 0.;
    for &right in &cuts[..=n] {
        let first = value(left);
        let last = value(right);
        if (first < 0. && last > 0.) || (first > 0. && last < 0.) {
            let (mut lo, mut hi) = (left, right);
            // Try Newton inside the bracket. Keep a bounded bisection
            // fallback for flat derivatives and nearly grazing contacts.
            let mut t = (lo + hi) * 0.5;
            for iteration in 0..60 {
                let error = value(t);
                if error == 0. { hi = t; break; }
                if (error < 0.) == (first < 0.) { lo = t; } else { hi = t; }
                if iteration < 12 {
                    let slope = derivative[..degree].iter().rev().fold(0., |v, a| v*t+a);
                    let next = t - error / slope;
                    if next == t { hi = t; break; }
                    if next > lo && next < hi {
                        t = next;
                        continue;
                    }
                }
                t = (lo + hi) * 0.5;
            }
            out[count] = hi;
            count += 1;
            // Only the top-level distance polynomial needs a hit time.
            // Its derivatives must still supply every turning point.
            if degree == 4 { return count; }
        }
        left = right;
    }
    count
}

// Pure vertical travel intersects a sphere at two fixed heights, even
// when the attachment starts off-axis. Solve for both in constant time.
fn vertical_crossing(delta: [f64; 3], travel: f64, drop: f64, radius: f64) -> Option<f64> {
    let height2 = radius * radius - (delta[0] * delta[0] + delta[2] * delta[2]);
    if height2 <= 0. { return None; }
    let height = height2.sqrt();
    let mut first = 1.;
    for target in [height, -height] {
        let gap = delta[1] - target;
        let disc = travel * travel - 4. * drop * gap;
        if disc <= 0. { continue; }
        // Use the product of roots for the near hit to avoid cancellation.
        let q = -0.5 * (travel + disc.sqrt().copysign(travel));
        for t in [q / drop, gap / q] {
            if t > 0. && t < first { first = t; }
        }
    }
    (first < 1.).then_some(first)
}

fn accelerated_stop(delta: [f64;3], velocity: [f64;3], drop: f64, dt: f64,
    min: f64, max: f64) -> Option<f64> {
    let travel = scale3(velocity, dt);
    let distance = len3(delta);
    let reach = len3(travel) + drop.abs();
    if distance + reach < max && (min <= 0. || distance - reach > min) { return None; }
    // |delta + travel*t + Y*drop*t²|² = radius².
    let hit = |radius: f64| {
        if travel[0] == 0. && travel[2] == 0. && drop != 0. {
            return vertical_crossing(delta, travel[1], drop, radius).map(|t| t * dt);
        }
        let c = [dot3(delta, delta) - radius*radius, 2.*dot3(delta, travel),
            dot3(travel, travel) + 2.*delta[1]*drop, 2.*travel[1]*drop, drop*drop];
        let mut times = [0.; 4];
        (roots(&c, &mut times) > 0).then_some(times[0] * dt)
    };
    // A launch away from an engaged stop can return to that same
    // boundary. The root at t=0 is excluded by roots().
    let radial = dot3(delta, travel);
    let outer = ((distance < max || (distance == max && radial < 0.)) && distance + reach >= max)
        .then(|| hit(max)).flatten();
    let inner = (min > 0. && (distance > min || (distance == min && radial > 0.))
        && distance - reach <= min).then(|| hit(min)).flatten();
    match (outer, inner) {
        (Some(a), Some(b)) => Some(a.min(b)),
        _ => outer.or(inner),
    }
}

#[test]
fn stationary_rope_has_no_crossing_at_a_rounded_radius() {
    assert!(crossing([1. + f64::EPSILON, 0., 0.], [0.; 3], 1., 1./60.).is_none());
}

#[test]
fn diagonal_crossing_uses_first_of_multiple_hits() {
    // At t=1/4 the point is (3,4,0), moving outward through radius 5.
    // At t=1 it is back inside, so endpoint tests alone miss both hits.
    let start = [2.75, 1., 0.];
    let speed = [1., 16., 0.];
    let hit = accelerated_stop(start, speed, -16., 1., 0., 5.).unwrap();
    assert!((hit - 0.25).abs() < 1e-12);
}

#[test]
fn vertical_crossing_checks_both_heights_and_skips_tangencies() {
    // At a horizontal offset of 3 the radius-5 boundary lies at y=±4.
    for sign in [-1., 1.] {
        let start = [3., 2. * sign, 0.];
        let t = vertical_crossing(start, -8. * sign, -8. * sign, 5.).unwrap();
        assert!((t - 0.5).abs() < 1e-12);
        assert_eq!(vertical_crossing(start, 8. * sign, -8. * sign, 5.), None);
    }
    assert_eq!(vertical_crossing([3., 4., 0.], -2., 4., 5.), Some(0.5));
}

#[test]
fn accelerated_stop_separates_grazing_from_short_crossings() {
    let start = [0., 3., 0.];
    let speed = [0., 4., 0.];
    assert_eq!(accelerated_stop(start, speed, -4., 1., 0., 4.), None);
    let depth = 1e-10;
    let hit = accelerated_stop(start, speed, -4., 1., 0., 4. - depth).unwrap();
    assert!((hit - (0.5 - depth.sqrt()/2.)).abs() < 1e-9);
}

#[test]
fn accelerated_stop_finds_first_crossing_even_if_the_endpoint_returns() {
    // y = 3 + 8t(1-t) crosses 4 twice; y = 3 - 8t(1-t) crosses 2 twice.
    let first = (1. - 0.5_f64.sqrt()) / 2.;
    for sign in [-1., 1.] {
        let t = accelerated_stop([0., 3., 0.], [0., 8.*sign, 0.], -8.*sign, 1., 2., 4.);
        assert!((t.unwrap() - first).abs() < 1e-12);
    }
}

// A single chord can cut inside the orbit and miss a narrow obstacle.
// Bound its sagitta by a fraction of the bob's smallest half extent.
pub(super) fn sweep_steps(
    mc: &MechanicalConstraintSpec, bodies: &[SimulatedAssembly], colliders: Colliders<'_>,
    sensors: Option<&Passives<'_>>, dt: f64, gravity: f64, catches: &mut Vec<f64>, forces: &Travel,
    catch_cap: usize,
) -> usize {
    let ends = [mc.ep0.body(), mc.ep1.body()];
    let active = |b: &SimulatedAssembly| b.can_collide || (sensors.is_some() && b.can_touch);
    // A free-flight bounce needs the gravity kick at the instant of
    // impact, even if no collider or touch sensor observes the route.
    let ballistic = gravity != 0. && ends[0].is_some() != ends[1].is_some()
        && matches!(mc.kind, ConstraintKind::Rope { restitution, winch: None, .. } if restitution > 0.);
    if !ballistic && !ends.iter().flatten().any(|&i| active(&bodies[i])) { return 1; }
    let length = match mc.kind {
        ConstraintKind::Rod { length, .. } | ConstraintKind::Rope { length, .. } => length,
        ConstraintKind::Spring { max_length, .. } => max_length,
        _ => return 1,
    };
    if length < 1e-6 { return 1; }
    let (p, _, v, _, ma, _) = eval_endpoint(&mc.ep0, bodies);
    let (q, _, u, _, mb, _) = eval_endpoint(&mc.ep1, bodies);
    if ma + mb <= 0. { return 1; }
    let delta = sub3(q, p);
    let distance = len3(delta);
    let gap = length - distance;
    let mut speed = sub3(u, v);
    // A spring can reach a stop from rest. Predict the same implicit
    // drive as the substep, including gravity in the damper velocity.
    // Centered endpoints share the impulse according to inverse mass.
    if matches!(mc.kind, ConstraintKind::Spring { .. }) && passive_limits(&mc.kind).is_none() {
        let fall = [0., gravity * dt, 0.];
        let va = if ma > 0. { sub3(v, fall) } else { v };
        let vb = if mb > 0. { sub3(u, fall) } else { u };
        if let Some(impulse) = spring_impulse(mc, bodies, dt, p, q, va, vb) {
            speed = add3(speed, scale3(impulse, ma + mb));
        }
    }
    let accel = if ma == 0. { -gravity } else if mb == 0. { gravity } else { 0. };
    let winch = matches!(mc.kind, ConstraintKind::Rope { winch: Some(_), .. });
    if let ConstraintKind::Rope { winch: Some(motor), .. } = mc.kind {
        let mut free = speed;
        free[1] += accel * dt;
        let distance = len3(delta);
        let axis = separation_axis(delta, distance, free);
        let (desired, cap) = motor.command(distance, dt);
        let budget = cap * (ma + mb);
        let change = (desired - dot3(free, axis)).clamp(-budget, budget);
        speed = add3(speed, scale3(axis, change));
    }
    let launch_speed = len3(speed);
    let mut catch = None;
    let slack = gap > (length * 1e-5).min(1e-5);
    let fixed = fixed_radius(&mc.kind).is_some();
    // A closing launch can cross the entire diameter in one step. Split
    // at the far stop even for a straight path with no angular travel.
    let releasing = !fixed && !slack && dot3(delta, speed) < -1e-6 * length
        && (gap >= 0. || rounded_stop(p, q, distance, length));
    let delta = if releasing && gap < 0. { scale3(delta, length / distance) } else { delta };
    let passive = passive_limits(&mc.kind).is_some();
    let gravity_factor = if winch || (matches!(mc.kind, ConstraintKind::Spring { .. }) && !passive) {
        1.
    } else {
        0.5
    };
    let spring_min = match mc.kind {
        ConstraintKind::Spring { min_length, .. } if !fixed && (!passive || slack || releasing) =>
            Some(min_length),
        _ => None,
    };
    if accel != 0. && (spring_min.is_some()
        || (matches!(mc.kind, ConstraintKind::Rope { .. }) && (slack || releasing))) {
        let kick = accel * dt * gravity_factor;
        catch = accelerated_stop(delta, speed, kick * dt, dt, spring_min.unwrap_or(0.), length);
        if catch.is_none() { return 1; }
        speed[1] += kick;
    } else if let Some(min_length) = spring_min {
        if min_length > 0. {
            catch = springs::compression(delta, speed, min_length, dt).map(|(time, _)| time);
        }
        if catch.is_none() {
            let Some((time, _)) = crossing(delta, speed, length, dt) else { return 1 };
            catch = Some(time);
        }
    } else if releasing || gap.abs() > (length * 1e-5).min(1e-5) {
        if (gap < 0. && !releasing) || !matches!(mc.kind, ConstraintKind::Rope { .. }) { return 1; }
        let Some((time, _)) = crossing(delta, speed, length, dt) else { return 1 };
        catch = Some(time);
    }
    // An initially taut elastic rope can also start a return flight at t=0.
    let elastic = match mc.kind {
        ConstraintKind::Rope { restitution, winch: None, .. } => restitution,
        _ => 0.,
    };
    if elastic > 0. && catch.is_none() && !slack && dot3(delta, speed) > 0.
        && (gap >= 0. || rounded_stop(p, q, distance, length)) {
        catch = if gap <= 0. { Some(0.) } else if accel != 0. {
            accelerated_stop(delta, speed, 0.5 * accel * dt * dt, dt, 0., length)
        } else { crossing(delta, speed, length, dt).map(|x| x.0) };
    }
    let angle = len3(cross3(delta, speed)) * dt / (length * length);
    let drift = scale3(add3(scale3(v, mb), scale3(u, ma)), dt / (ma + mb));
    // With two free ends gravity moves the orbit's center, not its
    // relative angle. Bound both the tangent and the accelerated path,
    // including upward launches that reverse before the end of the step.
    let free_pair = ma > 0. && mb > 0.;
    let mut translation = Aabb3::from_center_extents([0.; 3], [0.; 3]).swept(drift);
    if free_pair {
        translation = translation.swept([0., -gravity * dt * dt * gravity_factor, 0.]);
    }
    let mut required = 0;
    for (end, inverse) in ends.into_iter().zip([ma, mb]) {
        let Some(i) = end else { continue };
        let bob = &bodies[i];
        if !active(bob) { continue; }
        let radius = length * inverse / (ma + mb);
        let half = bob.collision_half();
        let tolerance = 0.25 * half[0].min(half[1]).min(half[2]).max(1e-5);
        // R(1 - cos(theta/2)) <= R theta²/8.
        let steps = ((angle * (radius / (8. * tolerance)).sqrt()).ceil() as usize).max(1);
        if steps <= required || (steps == 1 && catch.is_none()) { continue; }
        let extent = len3(half) + len3(sub3(bob.center(), bob.pos));
        let reach = if catch.is_some() {
            // The acceleration can cancel the launch by the end of the
            // frame, even when the intermediate sweep reaches a stop.
            launch_speed.max(len3(speed)) * dt * inverse / (ma + mb)
        } else { angle.min(2.) * radius } + extent;
        let mut area = Aabb3::from_center_extents(bob.center(), [reach; 3]);
        area.min = add3(area.min, translation.min);
        area.max = add3(area.max, translation.max);
        // A small anchor inside the orbit should not subdivide the whole
        // world. Keep candidates on the chord: those need subdivision too
        // to avoid reporting a collision through the empty interior.
        let inner = if fixed {
            let turn = if free_pair { angle } else { angle + gravity.abs() * dt * dt / length };
            radius * (1. - turn * turn / 8.) - extent - TOUCH_MARGIN
        } else { 0. };
        let origin = add3(p, scale3(delta, ma / (ma + mb)));
        let intersects = |bounds: &Aabb3| {
            if !area.overlaps(bounds, TOUCH_MARGIN) { return false; }
            if inner <= 0. { return true; }
            // Bound the farthest corner in the translating orbit frame.
            let mut far2 = 0.;
            for k in 0..3 {
                let lo = bounds.min[k] - origin[k] - translation.max[k];
                let hi = bounds.max[k] - origin[k] - translation.min[k];
                far2 += (lo * lo).max(hi * hi);
            }
            far2 >= inner * inner
        };
        if sweep_candidate(bob, bodies, ends, colliders, sensors, dt, gravity, forces, area, intersects) {
            required = steps;
        }
    }
    if let Some(mut time) = catch.filter(|_| required > 0 || ballistic) {
        if time > 0. { insert_boundary(catches,time); }
        if elastic > 0. && accel != 0. {
            let mut velocity = sub3(u, v);
            let mut point = delta;
            let mut flight = time;
            for _ in 0..catch_cap.saturating_sub(catches.len()) {
                point = add3(point, scale3(velocity, flight));
                point[1] += 0.5 * accel * flight * flight;
                velocity[1] += accel * flight;
                let normal = normalize3(point);
                let radial = dot3(normal, velocity);
                if radial <= BOUNCE_VELOCITY_THRESHOLD { break; }
                velocity = sub3(velocity, scale3(normal, radial * (1. + elastic)));
                point = scale3(normal, length);
                // The flight starts on the sphere. Factor out the t=0
                // root so roundoff cannot masquerade as the next impact.
                let remaining = dt - time;
                let travel = scale3(velocity, remaining);
                let drop = 0.5 * accel * remaining * remaining;
                let coefficients = [2. * dot3(point, travel),
                    dot3(travel, travel) + 2. * point[1] * drop,
                    2. * travel[1] * drop, drop * drop];
                let mut hits = [0.; 4];
                if roots(&coefficients, &mut hits) == 0 { break; }
                flight = remaining * hits[0];
                if flight <= TIME_EPS { break; }
                time += flight;
                insert_boundary(catches, time);
            }
        } else if elastic > 0. {
            // Each chord preserves tangential speed. Its incoming radial
            // speed is the previous rebound's outgoing radial speed.
            let tangent = len3(cross3(delta, speed)) / length;
            let mut radial = dot3(add3(delta, scale3(speed, time)), speed) / length;
            for _ in 0..catch_cap.saturating_sub(catches.len()) {
                if radial <= BOUNCE_VELOCITY_THRESHOLD { break; }
                radial *= elastic;
                let next = time + 2. * length * radial / (tangent*tangent + radial*radial);
                if next >= dt || next <= time { break; }
                insert_boundary(catches, next);
                time = next;
            }
        }
    }
    required.max(1)
}

// Build once per frame, not once per candidate pair. A world force has
// a known direction; a thrust in a turning frame can point anywhere.
pub(super) fn force_travel(bodies: &[SimulatedAssembly], constraints: &[MechanicalConstraintSpec],
                           dt: f64, gravity: f64) -> Travel {
    let mut travel = Vec::new();
    let zero = Aabb3 { min: [0.;3], max: [0.;3] };
    for mc in constraints {
        let (first, reaction) = match mc.kind {
            ConstraintKind::Hinge(_) | ConstraintKind::Prismatic { .. }
                if mc.ep0.body().is_some() && mc.ep1.body().is_some() => {
                let a = &bodies[mc.ep0.body().unwrap()];
                let b = &bodies[mc.ep1.body().unwrap()];
                let (p, r, ..) = eval_endpoint(&mc.ep0, bodies);
                let (q, s, ..) = eval_endpoint(&mc.ep1, bodies);
                let Some(motion) = slider::pair_motion(mc, a, b, &r, &s, p, q, dt, gravity, true)
                    else { continue };
                if motion.dv == [0.;3] { continue; }
                (scale3(motion.dv, -a.mass * b.mass / (a.mass + b.mass)), true)
            }
            ConstraintKind::Hinge(_) | ConstraintKind::Prismatic { spin: Some(_), .. }
                if (mc.ep0.body().is_none() || mc.ep1.body().is_none())
                    && fixed_axis_drive(mc).is_some_and(|(spin, _)| spin.powered()) => {
                let (spin, rail) = fixed_axis_drive(mc).unwrap();
                if let Some((i, velocity, _)) = spin.fixed_motion(mc, bodies, dt, gravity, rail, true) {
                    let mut free = bodies[i].lin_vel;
                    if !bodies[i].humanoid_flying { free[1] -= gravity * dt; }
                    let change = sub3(velocity, free);
                    if change != [0.;3] {
                        if travel.is_empty() { travel.resize(bodies.len(), zero); }
                        travel[i] = travel[i].swept(scale3(change, dt));
                    }
                }
                continue;
            }
            ConstraintKind::Rope { winch: Some(motor), .. } => {
                let Some((_, _, impulse)) = motor.sample(mc, bodies, dt, gravity * dt) else { continue };
                (scale3(impulse, -1.), true)
            }
            ConstraintKind::Animation(ref drive) => {
                let Some(impulse) = drive.sweep_impulse(mc, bodies, dt, gravity) else { continue };
                (scale3(impulse, -1.), true)
            }
            ConstraintKind::Prismatic { actuator_type: 1 | 2, limits_enabled, lower_limit, upper_limit, .. }
                if !limits_enabled || lower_limit != upper_limit => {
                let (p, r, v, _, ma, _) = eval_endpoint(&mc.ep0, bodies);
                let (q, _, u, _, mb, _) = eval_endpoint(&mc.ep1, bodies);
                let axis = normalize3(col0(&r));
                let station = dot3(sub3(q, p), axis);
                let Some(drive) = slider::drive_limits(&mc.kind, station, dt) else { continue };
                let inverse = ma + mb;
                if inverse <= 0. { continue; }
                // Gravity is swept separately. Add only the motor impulse,
                // split between the endpoints according to inverse mass.
                let kick = slider::relative_gravity(mc, bodies, axis[1], gravity * dt);
                let speed = dot3(sub3(u, v), axis) + kick;
                let change = drive.applied_change(speed, inverse, kick);
                if change == 0. { continue; }
                (scale3(axis, -change / inverse), true)
            }
            ConstraintKind::Line(line) => {
                let Some((_, _, impulse)) = line.sample(mc, bodies, dt) else { continue };
                (impulse, line.reaction)
            }
            ConstraintKind::Spring { .. } => {
                let (p0, _, v0, ..) = eval_endpoint(&mc.ep0, bodies);
                let (p1, _, v1, ..) = eval_endpoint(&mc.ep1, bodies);
                let Some(impulse) = spring_impulse(mc, bodies, dt, p0, p1, v0, v1) else { continue };
                (scale3(impulse, -1.), true)
            }
            _ => continue,
        };
        for (endpoint, sign) in [(mc.ep0.body(), 1.), (mc.ep1.body().filter(|_| reaction), -1.)] {
            let Some(i) = endpoint else { continue };
            if travel.is_empty() { travel.resize(bodies.len(), zero); }
            travel[i] = travel[i].swept(scale3(first, sign * dt / bodies[i].mass));
        }
    }
    for (i,body) in bodies.iter().enumerate() {
        for mover in &body.movers {
            // Sample the solver without applying impulses or updating servo telemetry.
            if let MoverSpec::Rocket(drive) = mover {
                if travel.is_empty() { travel.resize(bodies.len(), zero); }
                drive.sweep_travel(body, dt, &mut travel[i]);
                continue;
            }
            if let MoverSpec::BodyPosition(servo) = mover {
                if servo.powered() {
                    let impulse = servo.project(body, dt, [0.; 3], 1.);
                    if travel.is_empty() { travel.resize(bodies.len(), zero); }
                    travel[i] = travel[i].swept(scale3(impulse, dt / body.mass));
                }
                continue;
            }
            if let MoverSpec::AlignPosition(drive) = mover {
                if let Some(push) = drive.impulse(bodies, i, dt) {
                    if travel.is_empty() { travel.resize(bodies.len(), zero); }
                    push.sweep_travel(bodies, dt, &mut travel);
                }
                continue;
            }
            if let MoverSpec::LinearVelocity(drive) = mover {
                if travel.is_empty() { travel.resize(bodies.len(),zero); }
                drive.sweep_travel(i,bodies,dt,&mut travel);
                continue;
            }
            if let MoverSpec::BodyVelocity { velocity, max_force, p } = mover {
                if travel.is_empty() { travel.resize(bodies.len(),zero); }
                let scale = dt/body.mass;
                let gain = (p*scale).min(1.);
                let delta = std::array::from_fn(|k| {
                    let cap = max_force[k].max(0.)*scale;
                    ((velocity[k]-body.lin_vel[k])*gain).clamp(-cap,cap)*dt
                });
                travel[i] = travel[i].swept(delta);
                continue;
            }
            let MoverSpec::Force { force,frame,.. } = mover else { continue };
            if travel.is_empty() { travel.resize(bodies.len(),zero); }
            let delta = scale3(*force,dt*dt/body.mass);
            if frame.fixed_world() {
                travel[i] = travel[i].swept(mul_mat_vec(&frame.basis(&body.rot),delta));
            } else {
                let radius = [len3(delta);3];
                travel[i].min = sub3(travel[i].min,radius);
                travel[i].max = add3(travel[i].max,radius);
            }
        }
    }
    Travel { forces: travel, paths: Default::default() }
}

// Fixed colliders often satisfy the query before any moving paths are
// needed. Build the moving index lazily and only for larger scenes.
pub(super) struct Travel {
    forces: Vec<Aabb3>,
    paths: std::cell::OnceCell<PathIndex>,
}

impl Travel {
    pub(super) fn extend(&mut self, i: usize, count: usize, dv: [f64;3], dt: f64) {
        if dv == [0.; 3] { return; }
        if self.forces.is_empty() {
            self.forces.resize(count, Aabb3 { min: [0.;3], max: [0.;3] });
        }
        self.forces[i] = self.forces[i].swept(scale3(dv, dt));
    }

    // Sweep each fluid impulse separately so an opposing current cannot
    // hide travel. Initial velocity and gravity are handled by moving_path.
    pub(super) fn include_fluids(&mut self, ctx: &world::WorldRef, air: Option<&air::Air>,
        mut water: Option<&mut physics_water::Water<'_>>, bodies: &mut [SimulatedAssembly],
        dt: f64, t: f64, gravity: f64, observe: bool) {
        let count = bodies.len();
        let mut cursor = 0;
        for (i, body) in bodies.iter_mut().enumerate() {
            if !body.can_collide && !(observe && body.can_touch) {
                // Water volumes are indexed by non-character member, not body.
                if body.humanoid_id.is_none() { cursor += body.members.len().max(1); }
                continue;
            }
            let mut load = AppliedLoad::external(body);
            if let Some(air) = air {
                if let Some((dv, _)) = air.preview(ctx, body, gravity, dt, t, &mut load) {
                    self.extend(i, count, dv, dt);
                }
            }
            if let Some(water) = water.as_deref_mut() {
                let (dv, _) = water.velocity_change(ctx, body, gravity, dt, &mut cursor, load);
                self.extend(i, count, dv, dt);
            }
        }
    }
}

struct PathIndex {
    axis: usize,
    // Bounds sorted by lower edge, with a monotonic prefix of upper edges.
    rows: Vec<(Aabb3, usize, f64)>,
}

impl PathIndex {
    fn new(mut rows: Vec<(Aabb3, usize, f64)>) -> Self {
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for (path, ..) in &rows {
            for k in 0..3 {
                lo[k] = lo[k].min(path.min[k]);
                hi[k] = hi[k].max(path.min[k]);
            }
        }
        let span = sub3(hi, lo);
        let axis = (0..3).max_by(|&a,&b| span[a].total_cmp(&span[b])).unwrap();
        rows.sort_unstable_by(|a,b| a.0.min[axis].total_cmp(&b.0.min[axis]));
        let mut high = f64::NEG_INFINITY;
        for (path, _, prefix) in &mut rows {
            high = high.max(path.max[axis]);
            *prefix = high;
        }
        Self { axis, rows }
    }

    fn nearby(&self, area: Aabb3) -> &[(Aabb3, usize, f64)] {
        let k = self.axis;
        let end = self.rows.partition_point(|r| area.max[k] >= r.0.min[k] - TOUCH_MARGIN);
        let start = self.rows[..end].partition_point(|r| area.min[k] > r.2 + TOUCH_MARGIN);
        &self.rows[start..end]
    }
}

#[test]
fn moving_path_index_matches_full_scan() {
    for axis in 0..3 {
        let mut rows = Vec::new();
        for j in 0..512 {
            let mut center = [0.;3];
            center[axis] = ((j*73)%257) as f64 - 128.;
            center[(axis+1)%3] = (j%5) as f64;
            let radius = if j%57 == 0 { 20. } else { 0.5 };
            rows.push((Aabb3::from_center_extents(center,[radius;3]),j,0.));
        }
        let index = PathIndex::new(rows.clone());
        assert_eq!(index.axis,axis);
        let mut visits = 0;
        for n in -160..160 {
            let mut center = [1.;3];
            center[axis] = n as f64 + TOUCH_MARGIN;
            let area = Aabb3::from_center_extents(center,[0.5;3]);
            let hits = |slice: &[(Aabb3,usize,f64)]| {
                let mut ids = slice.iter().filter(|r| area.overlaps(&r.0,TOUCH_MARGIN))
                    .map(|r| r.1).collect::<Vec<_>>();
                ids.sort_unstable();
                ids
            };
            let nearby = index.nearby(area);
            visits += nearby.len();
            assert_eq!(hits(nearby), hits(&rows));
        }
        assert!(visits < 320*rows.len()/10);
    }
}

fn moving_path(other: &SimulatedAssembly, dt: f64, gravity: f64, force: Option<&Aabb3>) -> Aabb3 {
    let center = other.center();
    let extent = len3(other.collision_half()) + len3(sub3(center, other.pos));
    let mut path = Aabb3::from_center_extents(center, [extent; 3]).swept(scale3(other.lin_vel, dt));
    // Combining gravity with the initial tangent can hide the apex.
    if !other.humanoid_flying {
        let fall = gravity * dt * dt;
        path.min[1] -= fall.max(0.);
        path.max[1] -= fall.min(0.);
    }
    if let Some(force) = force {
        path.min = add3(path.min,force.min);
        path.max = add3(path.max,force.max);
    }
    path
}

pub(super) fn sweep_candidate(
    bob: &SimulatedAssembly, bodies: &[SimulatedAssembly], ends: [Option<usize>; 2],
    colliders: Colliders<'_>, sensors: Option<&Passives<'_>>, dt: f64, gravity: f64, travel: &Travel,
    area: Aabb3, intersects: impl Fn(&Aabb3) -> bool,
) -> bool {
    let observe = sensors.is_some() && bob.can_touch;
    let relevant = |solid, touch| (bob.can_collide && solid) || (observe && touch);
    let mut passive_hit = false;
    if let Some(passive) = sensors.filter(|_| observe) {
        passive.visit(area, |_, bounds| {
            passive_hit = intersects(&bounds);
            !passive_hit
        });
    }
    passive_hit || colliders.nearby(area).any(|(_, c)|
        relevant(c.can_collide, c.can_touch) && intersects(&c.bounds))
        || {
            let eligible = |j: usize| {
                let other = &bodies[j];
                relevant(other.can_collide, other.can_touch) && !ends.contains(&Some(j))
            };
            let path = |j: usize| moving_path(&bodies[j], dt, gravity, travel.forces.get(j));
            if bodies.len() < 32 {
                (0..bodies.len()).any(|j| eligible(j) && intersects(&path(j)))
            } else {
                let paths = travel.paths.get_or_init(|| PathIndex::new(
                    (0..bodies.len()).map(|j| (path(j), j, 0.)).collect()));
                paths.nearby(area).iter().any(|(bounds, j, _)| eligible(*j) && intersects(bounds))
            }
        }
}

pub(super) fn radial_rate(length:f64, distance:f64, tangent:[f64;3], h:f64) -> Option<f64> {
    let travel2 = dot3(tangent,tangent)*h*h;
    if travel2 >= length*length { return None; }
    // Rationalize sqrt(L² - travel²) - L for short steps.
    let inward = travel2 / (length + (length*length-travel2).sqrt());
    Some((length-distance-inward)/h)
}

pub(super) struct Impact {
    pub(super) end: [f64; 3],
    pub(super) speed: [f64; 3],
    pub(super) change: [f64; 3],
    pub(super) shift: [f64; 3],
}

// A Vector3 subtraction may leave a nominally taut link just outside
// its legal range. Only admit errors compatible with the radial component
// of world-coordinate rounding, capped relative to the link itself.
pub(super) fn rounded_stop(p: [f64; 3], q: [f64; 3], distance: f64, length: f64) -> bool {
    let error = (distance - length).abs();
    if distance <= 0. || error > length * 1e-6 { return false; }
    let scale = (0..3).map(|i| (q[i]-p[i]).abs() * (p[i].abs()+q[i].abs())).sum::<f64>();
    error * distance <= scale * f32::EPSILON as f64
}

pub(super) fn impact(
    mc: &MechanicalConstraintSpec, bodies: &[SimulatedAssembly], h: f64,
) -> Option<Impact> {
    let ConstraintKind::Rope { length, restitution, .. } = mc.kind else { return None };
    if length <= 0. { return None; }
    let (p, _, v, ..) = eval_endpoint(&mc.ep0, bodies);
    let (q, _, u, ..) = eval_endpoint(&mc.ep1, bodies);
    endpoint_extension(p, q, sub3(u, v), length, restitution, h)
}

pub(super) fn endpoint_extension(
    p: [f64; 3], q: [f64; 3], speed: [f64; 3], length: f64, restitution: f64, h: f64,
) -> Option<Impact> {
    let delta = sub3(q, p);
    let distance = len3(delta);
    if distance > length && rounded_stop(p, q, distance, length) {
        // Predict on the sphere, but validate against the actual free flight.
        let start = scale3(delta, length / distance);
        let mut hit = extension(start, speed, length, restitution, h)?;
        hit.end = add3(delta, scale3(speed, h));
        hit.shift = add3(hit.shift, sub3(start, delta));
        return Some(hit);
    }
    extension(delta, speed, length, restitution, h)
}

// Solve |delta + speed*t| = length for the outward crossing. The
// rationalized root avoids cancellation when the rope is almost taut.
fn crossing(delta: [f64; 3], speed: [f64; 3], length: f64, h: f64) -> Option<(f64, f64)> {
    let end = add3(delta, scale3(speed, h));
    let slack = length * length - dot3(delta, delta);
    if slack < -8. * f64::EPSILON * length * length || dot3(end, end) <= length * length { return None; }
    let slack = slack.max(0.);
    let a = dot3(speed, speed);
    if a == 0. || length <= 0. { return None; }
    let b = dot3(delta, speed);
    let root = (b*b + a*slack).sqrt();
    let outward = root / length;
    let time = if b > 0. { slack / (root + b) } else { (root - b) / a };
    // A scheduled end-of-step catch must see the second gravity half-kick
    // before restitution. A few ulps of overshoot are not a mid-step hit.
    if time >= h * (1. - 16. * f64::EPSILON) { return None; }
    Some((time, outward))
}

pub(super) fn extension(
    delta: [f64; 3], speed: [f64; 3], length: f64, restitution: f64, h: f64,
) -> Option<Impact> {
    let (time, outward) = crossing(delta, speed, length, h)?;
    let end = add3(delta, scale3(speed, h));
    let mut point = add3(delta, scale3(speed, time));
    let mut velocity = speed;
    let mut remaining = (h - time).max(0.);
    let mut radial = outward;
    // The inward speed at one end of a chord is the outward speed at
    // the other. Bound work for nearly elastic, grazing trajectories;
    // the ordinary position solver handles any outstanding violation.
    for _ in 0..32 {
        let normal = scale3(point, length.recip());
        let inward = if radial > BOUNCE_VELOCITY_THRESHOLD { restitution * radial } else { 0. };
        velocity = sub3(velocity, scale3(normal, radial + inward));
        if inward == 0. {
            // Once radial motion is arrested, travel along the sphere.
            // Rotating position and velocity together preserves angular
            // momentum instead of shortening the tangent by projection.
            let axis = cross3(normal, velocity);
            let tangent = len3(axis);
            if tangent > 0. {
                let turn = axis_angle_matrix(scale3(axis, tangent.recip()), remaining * tangent / length);
                point = mul_mat_vec(&turn, point);
                velocity = mul_mat_vec(&turn, velocity);
            }
            remaining = 0.;
            break;
        }
        let chord = 2. * length * inward / dot3(velocity, velocity);
        if chord >= remaining || chord <= 0. { break; }
        if restitution == 1. {
            // Equal chords rotate both the hit point and the reflected
            // velocity by the same angle. Skip whole chords in O(1).
            let count = (remaining / chord).floor();
            let axis = cross3(normal, velocity);
            let tangent = len3(axis);
            if tangent <= 1e-12 * inward {
                if count % 2. == 1. {
                    point = scale3(point, -1.);
                    velocity = scale3(velocity, -1.);
                }
            } else {
                let turn = axis_angle_matrix(scale3(axis, tangent.recip()),
                    count * 2. * inward.atan2(tangent));
                point = mul_mat_vec(&turn, point);
                velocity = mul_mat_vec(&turn, velocity);
            }
            remaining %= chord;
            break;
        }
        point = add3(point, scale3(velocity, chord));
        remaining -= chord;
        radial = inward;
    }
    let shift = sub3(add3(point, scale3(velocity, remaining)), end);
    Some(Impact { end, speed, change: sub3(velocity, speed), shift })
}

impl Impact {
    // When a reversal cannot get its own substep, sweep the chord
    // between legal stations, not a straight flight through the stop.
    // Keep center-of-mass motion and restore outgoing speed only if
    // the sweep was not interrupted by another collision.
    pub(super) fn sweep_chord(&mut self, mc: &MechanicalConstraintSpec,
                              bodies: &mut [SimulatedAssembly], h: f64) {
        if h <= 0. || self.shift == [0.;3] { return; }
        let [ma,mb] = [&mc.ep0,&mc.ep1].map(|ep|
            ep.body().map_or(0., |i| bodies[i].mass.recip()));
        if ma + mb <= 0. { return; }
        let correction = scale3(self.shift, h.recip());
        for (ep,weight) in [(&mc.ep0,-ma),(&mc.ep1,mb)] {
            if let Some(i) = ep.body() {
                bodies[i].lin_vel = add3(bodies[i].lin_vel,scale3(correction,weight/(ma+mb)));
            }
        }
        self.end = add3(self.end,self.shift);
        self.speed = add3(self.speed,correction);
        self.change = sub3(self.change,correction);
        self.shift = [0.;3];
    }

    pub(super) fn resolve(self, mc: &MechanicalConstraintSpec, bodies: &mut [SimulatedAssembly]) {
        let (p, _, v, _, ma, _) = eval_endpoint(&mc.ep0, bodies);
        let (q, _, u, _, mb, _) = eval_endpoint(&mc.ep1, bodies);
        // A collision or speed clamp invalidates the predicted free flight.
        // In that case leave the stop to the ordinary position solver.
        if ma + mb <= 0. || len3(sub3(sub3(q, p), self.end)) > 1e-8
            || len3(sub3(sub3(u, v), self.speed)) > 1e-8 { return; }
        for (ep, weight) in [(&mc.ep0, -ma), (&mc.ep1, mb)] {
            if let Some(i) = ep.body() {
                let fraction = weight / (ma + mb);
                bodies[i].lin_vel = add3(bodies[i].lin_vel, scale3(self.change, fraction));
                bodies[i].pos = add3(bodies[i].pos, scale3(self.shift, fraction));
            }
        }
    }
}

// Drift between gravity half-kicks. Integrate the circular arc in the
// relative frame, using its chord for the ordinary collision sweep.
pub(super) fn drift(
    mc: &MechanicalConstraintSpec, bodies: &mut [SimulatedAssembly], h: f64, gravity: f64,
) -> Option<Impact> {
    let (length, rope) = match mc.kind {
        ConstraintKind::Rope { length, .. } => (length, true),
        ConstraintKind::Rod { length, limits: None } => (length, false),
        _ => {
            let (lo, hi) = passive_limits(&mc.kind)?;
            (hi, lo < hi)
        }
    };
    let state = |ep: &ConstraintEndpoint| match *ep {
        ConstraintEndpoint::Static { world_pos, velocity, .. } => (world_pos, velocity, 0.),
        ConstraintEndpoint::Assembly { asm_idx, .. } => {
            let body = &bodies[asm_idx];
            (body.center(), body.lin_vel, body.mass.recip())
        }
    };
    let (p, v, ma) = state(&mc.ep0);
    let (q, u, mb) = state(&mc.ep1);
    if ma + mb <= 0. { return None; }
    let delta = sub3(q, p);
    let relative = sub3(u, v);
    let distance = len3(delta);
    if length < 1e-6 || (distance - length).abs() > (length * 1e-5).min(1e-5) { return None; }
    let axis = scale3(delta, distance.recip());
    let radial = dot3(relative, axis);
    // Leave an actual outward impact to the restitution solver. A resting
    // bob's first half-kick is not an impact, even at high gravity.
    let relative_g = if matches!(mc.kind, ConstraintKind::Rope { winch: Some(_), .. }) {
        0. // Motor has already reacted to the full gravity impulse.
    } else if ma == 0. { gravity } else if mb == 0. { -gravity } else { 0. };
    if matches!(mc.kind, ConstraintKind::Rope { restitution, .. } if restitution > 0.)
        && radial + axis[1] * relative_g * h * 0.5 > BOUNCE_VELOCITY_THRESHOLD {
        return None;
    }
    let tangent = sub3(relative, scale3(axis, radial));
    let speed = len3(tangent);
    // A rope cannot push. An inward launch follows a straight line
    // until the next outward crossing, even on a long step.
    if rope && radial + axis[1] * relative_g * h * 0.5 < -1e-6 { return None; }
    let angle = speed * h / length;
    let (chord, after) = if angle < 1e-5 {
        let target = radial_rate(length, distance, tangent, h)?;
        if rope && radial <= target { return None; }
        (add3(tangent, scale3(axis, target)), None)
    } else {
        if rope && radial < 0. && len3(add3(delta, scale3(relative, h))) <= length {
            return None;
        }
        let (sin, cos) = angle.sin_cos();
        let chord = add3(scale3(axis, (length*cos - distance)/h), scale3(tangent, sin/angle));
        let after = sub3(scale3(tangent, cos), scale3(axis, speed*sin));
        (chord, Some(after))
    };
    let impulse = scale3(sub3(chord, relative), (ma + mb).recip());
    for (ep, weight) in [(&mc.ep0, -ma), (&mc.ep1, mb)] {
        if let Some(i) = ep.body() {
            bodies[i].lin_vel = add3(bodies[i].lin_vel, scale3(impulse, weight));
        }
    }
    after.map(|velocity| Impact {
        end: add3(delta, scale3(chord, h)), speed: chord,
        change: sub3(velocity, chord), shift: [0.; 3],
    })
}

pub(super) fn limits(ctx: &world::WorldRef, id: &str) -> Option<[f64; 2]> {
    (read_bool(ctx, id, "LimitsEnabled") == Some(true)).then(|| {
        ["LimitAngle0", "LimitAngle1"].map(|key| {
            read_number(ctx, id, key)
                .unwrap_or(90.)
                .clamp(0., 180.)
                .to_radians()
        })
    })
}

pub(super) fn outside(delta: [f64; 3], a: &[f64; 9], b: &[f64; 9], angles: [f64; 2]) -> bool {
    dot3(delta, delta) > 1e-18
        && (cone_error(delta, a, angles[0]) > JOINT_REST_ANGLE
            || cone_error(scale3(delta, -1.), b, angles[1]) > JOINT_REST_ANGLE)
}

// A cosine tolerance loses resolution near both 0 and 180 degrees.
// Use the signed angular gap for wake, projection and velocity stops.
fn cone_error(delta: [f64; 3], frame: &[f64; 9], limit: f64) -> f64 {
    if limit >= std::f64::consts::PI {
        return 0.;
    }
    let axis = col0(frame);
    len3(cross3(axis, delta)).atan2(dot3(axis, delta)) - limit
}

// A fixed end can only pivot the rod itself. At a movable end, rotate
// around the attachment rather than the part origin to preserve length.
fn cone_pose(
    end: &ConstraintEndpoint,
    other: &ConstraintEndpoint,
    bodies: &mut [SimulatedAssembly],
    limit: f64,
) -> bool {
    let (p, r, ..) = eval_endpoint(end, bodies);
    let (q, ..) = eval_endpoint(other, bodies);
    let Some((normal,excess)) = cone_turn(sub3(q,p),&r,limit) else { return false };
    if let Some(i) = end.body() {
        let body = &mut bodies[i];
        let turn = axis_angle_matrix(normal, excess);
        body.pos = add3(p, mul_mat_vec(&turn, sub3(body.pos, p)));
        body.rot = orthonormalize(mul_mat(&turn, &body.rot));
        body.step_extents = world_extents(&body.rot, body.collision_half());
    } else if let Some(i) = other.body() {
        let target = mul_mat_vec(&axis_angle_matrix(normal, -excess), sub3(q, p));
        bodies[i].pos = add3(bodies[i].pos, sub3(target, sub3(q, p)));
    }
    excess > 1e-8
}

pub(super) fn cone_turn(delta:[f64;3],r:&[f64;9],limit:f64) -> Option<([f64;3],f64)> {
    let excess = cone_error(delta, r, limit);
    if excess <= 0. { return None; }
    let dir = normalize3(delta);
    let axis = col0(&r);
    let cross = cross3(axis, dir);
    let len = len3(cross);
    let normal = if len > 1e-10 {
        scale3(cross, 1. / len)
    } else {
        col1(&r)
    };
    Some((normal,excess))
}

// Both impulses act on the same line of action. Measuring at the opposite
// endpoint includes rotation of the reference frame as well as translation.
fn constrain(
    end: &ConstraintEndpoint,
    other: &ConstraintEndpoint,
    bodies: &mut [SimulatedAssembly],
    q: [f64; 3],
    axis: [f64; 3],
    speed: f64,
) {
    if speed.abs() < 1e-10 {
        return;
    }
    let inverse = end.response(bodies, q, axis) + other.response(bodies, q, axis);
    if inverse > 0. {
        let impulse = scale3(axis, speed / inverse);
        end.push(bodies, q, impulse);
        other.push(bodies, q, scale3(impulse, -1.));
    }
}

fn cone_speed(
    end: &ConstraintEndpoint,
    other: &ConstraintEndpoint,
    bodies: &mut [SimulatedAssembly],
    limit: f64,
) -> bool {
    if limit >= std::f64::consts::PI {
        return false;
    }
    let (p, r, v, w, ..) = eval_endpoint(end, bodies);
    let (q, _, u, ..) = eval_endpoint(other, bodies);
    let delta = sub3(q, p);
    let relative = sub3(sub3(u, v), cross3(w, delta));
    let (tangent, speed) = cone_rate(delta, &r, relative, limit);
    if speed > 0. {
        constrain(end, other, bodies, q, tangent, speed);
    }
    speed > 1e-8
}

// Use the same outward velocity test during wake detection and projection.
pub(super) fn cone_rate(
    delta: [f64; 3],
    r: &[f64; 9],
    relative: [f64; 3],
    limit: f64,
) -> ([f64; 3], f64) {
    if limit >= std::f64::consts::PI || cone_error(delta, r, limit) < -1e-8 {
        return ([0.; 3], 0.);
    }
    let dir = normalize3(delta);
    let axis = col0(r);
    let cosine = dot3(axis, dir);
    let tangent = if limit < 1e-8 {
        normalize3(sub3(relative, scale3(dir, dot3(relative, dir))))
    } else {
        normalize3(sub3(scale3(dir, cosine), axis))
    };
    (tangent, dot3(relative, tangent))
}

#[test]
fn cone_stops_only_at_the_boundary_near_parallel_and_opposite_axes() {
    use std::f64::consts::PI;
    let frame = [1., 0., 0., 0., 1., 0., 0., 0., 1.];
    for limit in [0.00005, PI - 0.00005] {
        let direction = |angle: f64| [angle.cos(), angle.sin(), 0.];
        let outward = [-limit.sin(), limit.cos(), 0.];
        let inside = direction(limit - 0.00002);
        assert_eq!(cone_rate(inside, &frame, outward, limit).1, 0.);
        assert!(cone_rate(direction(limit), &frame, outward, limit).1 > 0.99999);
        let beyond = direction(limit + 0.00002);
        assert!(outside(beyond, &frame, &frame, [limit, PI]));
        let (_, turn) = cone_turn(beyond, &frame, limit).unwrap();
        assert!((turn - 0.00002).abs() < 1e-12);
    }
}

pub(super) fn project(
    mc: &MechanicalConstraintSpec,
    bodies: &mut [SimulatedAssembly],
    length: f64,
    limits: Option<[f64; 2]>,
) -> bool {
    if length == 0. {
        return physics_socket::pin(mc, bodies);
    }
    let (a, b) = (&mc.ep0, &mc.ep1);
    let (p, r, _, _, ma, _) = eval_endpoint(a, bodies);
    let (q, _, _, _, mb, _) = eval_endpoint(b, bodies);
    if ma + mb <= 0. {
        return false;
    }
    let delta = sub3(q, p);
    let dist = len3(delta);
    let dir = if dist > 0. {
        scale3(delta, 1. / dist)
    } else {
        col0(&r)
    };
    for (ep, weight) in [(a, ma), (b, -mb)] {
        if let Some(i) = ep.body() {
            let shift = scale3(dir, (dist - length) * weight / (ma + mb));
            bodies[i].pos = add3(bodies[i].pos, shift);
            if shift[1] > 1e-4 {
                bodies[i].grounded = false;
            }
        }
    }
    let mut changed = (dist - length).abs() > 1e-8;
    if let Some([lo, hi]) = limits {
        if b.body().is_none() {
            changed |= cone_pose(b, a, bodies, hi);
            changed |= cone_pose(a, b, bodies, lo);
        } else {
            changed |= cone_pose(a, b, bodies, lo);
            changed |= cone_pose(b, a, bodies, hi);
        }
        changed |= cone_speed(a, b, bodies, lo);
        changed |= cone_speed(b, a, bodies, hi);
    }
    let (p, _, v, ..) = eval_endpoint(a, bodies);
    let (q, _, u, ..) = eval_endpoint(b, bodies);
    let delta = sub3(q, p);
    let dir = separation_axis(delta, len3(delta), sub3(u, v));
    let speed = dot3(sub3(u, v), dir);
    constrain(a, b, bodies, q, dir, speed);
    changed || speed.abs() > 1e-8
}
