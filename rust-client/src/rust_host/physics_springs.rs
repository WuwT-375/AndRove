//! Simultaneous implicit spring forces. A row is a signed pair of point
//! forces or pure torques. Both contribute to shared angular velocity.
use super::*;

type V = [f64; 3];
#[derive(Clone, Copy, Default)]
struct Motion {
    linear: V,
    angular: V,
}

#[derive(Default)]
struct Row {
    index: usize,
    points: [V; 2],
    axis: V,
    angular: bool,
    partner: usize,
    compliance: f64,
    // Engaged distance stop: sign points out of the permitted interval.
    stop: f64,
    bias: f64,
    cap: f64,
    force: f64,
    residual: f64,
    direction: f64,
    product: f64,
}

#[derive(Default)]
pub(super) struct System {
    primary: usize,
    rows: Vec<Row>,
    motion: Vec<Motion>,
}

// A stop cancels motion into the forbidden region but cannot pull the
// load back toward itself. Apply the spring's force cap before this step:
// the hard stop's reaction is independent of the actuator budget.
pub(super) fn at_stop(sign: f64, speed: f64, response: f64, change: f64) -> f64 {
    if response > 0. && sign * (speed + response * change) > 0. {
        -speed / response
    } else {
        change
    }
}

pub(super) fn loaded_stop(
    mc: &MechanicalConstraintSpec, bodies: &[SimulatedAssembly],
) -> Option<(f64, bool)> {
    let ConstraintKind::Spring { min_length, max_length, .. } = mc.kind else { return None };
    let (p, _, v, ..) = eval_endpoint(&mc.ep0, bodies);
    let (q, _, u, ..) = eval_endpoint(&mc.ep1, bodies);
    let delta = sub3(q, p);
    let upper = dot3(delta, sub3(u, v)) > 0.;
    let length = if upper { max_length } else { min_length };
    let distance = len3(delta);
    let outside = if upper { distance > length } else { distance < length };
    (length > 0. && (distance == length || (outside && rod::rounded_stop(p, q, distance, length))))
        .then_some((length, upper))
}

pub(super) fn impact(
    mc: &MechanicalConstraintSpec, bodies: &[SimulatedAssembly], h: f64,
) -> Option<rod::Impact> {
    let ConstraintKind::Spring { min_length, max_length, .. } = mc.kind else { return None };
    let (p, _, v, ..) = eval_endpoint(&mc.ep0, bodies);
    let (q, _, u, ..) = eval_endpoint(&mc.ep1, bodies);
    let delta = sub3(q, p);
    let speed = sub3(u, v);
    if min_length > 0. {
        if let Some((time, change)) = compression(delta, speed, min_length, h) {
            let remaining = h - time;
            let point = add3(delta, scale3(speed, time));
            let mut hit = rod::Impact {
                end: add3(delta, scale3(speed, h)), speed, change,
                shift: scale3(change, remaining),
            };
            if let Some(outer) = rod::extension(point, add3(speed, change), max_length, 0., remaining) {
                hit.shift = add3(hit.shift, outer.shift);
                hit.change = add3(hit.change, outer.change);
            }
            return Some(hit);
        }
    }
    rod::endpoint_extension(p, q, speed, max_length, 0., h)
}

// A positive minimum excludes a sphere in relative space. Both ends of
// a step can be outside even when the path passes through the sphere.
pub(super) fn compression(delta: V, speed: V, min_length: f64, h: f64) -> Option<(f64, V)> {
    let approach = -dot3(delta, speed);
    if approach <= 0. { return None; }
    let radius2 = min_length * min_length;
    let gap = dot3(delta, delta) - radius2;
    if gap < 0. || gap > 2. * approach * h { return None; }
    // Cross product form avoids subtracting nearly equal large terms
    // on head-on approaches to a very small minimum length.
    let moment = cross3(delta, speed);
    let disc = radius2 * dot3(speed, speed) - dot3(moment, moment);
    if disc <= 0. { return None; }
    let root = disc.sqrt();
    let time = gap / (approach + root);
    if time > h { return None; }
    // Reconstruct the hit point from its transverse and axial components
    // so subtracting the full travel cannot erase a tiny radius.
    let normal = scale3(sub3(cross3(speed, moment), scale3(speed, root)),
        1. / (dot3(speed, speed) * min_length));
    let change = scale3(normal, root / min_length);
    Some((time, change))
}

impl System {
    pub(super) fn prepare(joints: &[MechanicalConstraintSpec], count: usize) -> Self {
        let active = |mc: &MechanicalConstraintSpec| match mc.kind {
            ConstraintKind::Spring {
                stiffness,
                damping,
                max_force,
                ..
            } => max_force > 0. && (stiffness > 0. || damping > 0.),
            ConstraintKind::Torsion(t) => t.cap > 0. && (t.stiffness > 0. || t.damping > 0.),
            _ => false,
        };
        let mut system = Self::default();
        if joints.iter().filter(|j| active(j)).nth(1).is_none() {
            return system;
        }
        let mut counts = vec![0u8; count];
        for mc in joints.iter().filter(|j| active(j)) {
            for i in [mc.ep0.body(), mc.ep1.body()].into_iter().flatten() {
                counts[i] = counts[i].saturating_add(1);
            }
        }
        for (index, mc) in joints.iter().enumerate() {
            if active(mc)
                && [mc.ep0.body(), mc.ep1.body()]
                    .into_iter()
                    .flatten()
                    .any(|i| counts[i] > 1)
            {
                system.rows.push(Row {
                    index,
                    ..Row::default()
                });
            }
        }
        system.primary = system.rows.len();
        if !system.rows.is_empty() {
            system.motion.resize(count, Motion::default());
        }
        system
    }

    pub(super) fn indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.rows[..self.primary].iter().map(|r| r.index)
    }

    pub(super) fn solve(
        &mut self,
        joints: &[MechanicalConstraintSpec],
        bodies: &mut [SimulatedAssembly],
        loads: &mut loads::Readings,
        h: f64,
    ) {
        if self.rows.is_empty() {
            return;
        }
        // Keep one primary row per joint for the actuator skip list.
        // At alignment both perpendicular swing directions can receive
        // torque from neighboring joints, even from rest.
        self.rows.truncate(self.primary);
        let mut has_stop = false;
        for i in 0..self.primary {
            let row = &mut self.rows[i];
            let mc = &joints[row.index];
            if let ConstraintKind::Torsion(t) = mc.kind {
                let (_, a, _, wa, ..) = eval_endpoint(&mc.ep0, bodies);
                let (_, b, _, wb, ..) = eval_endpoint(&mc.ep1, bodies);
                let relative = sub3(wb, wa);
                let axis = torsion::axis(&a, &b, relative);
                let angle = torsion::angle(&a, &b);
                let compliance = 1. / (t.damping + h * t.stiffness);
                let index = row.index;
                *row = Row {
                    index,
                    axis,
                    angular: true,
                    compliance,
                    cap: t.cap,
                    residual: -(t.stiffness * compliance * angle + dot3(axis, relative)),
                    ..Row::default()
                };
                if angle < 1e-10 {
                    let normal = normalize3(cross3(col1(&a), axis));
                    self.rows[i].partner = self.rows.len();
                    self.rows.push(Row {
                        index,
                        axis: normal,
                        angular: true,
                        compliance,
                        cap: t.cap,
                        residual: -dot3(normal, relative),
                        ..Row::default()
                    });
                }
                continue;
            }
            let ConstraintKind::Spring {
                stiffness,
                damping,
                free_length,
                max_force,
                ..
            } = mc.kind
            else {
                unreachable!()
            };
            let (p, _, u, ..) = eval_endpoint(&mc.ep0, bodies);
            let (q, _, v, ..) = eval_endpoint(&mc.ep1, bodies);
            let d = sub3(q, p);
            let length = len3(d);
            let relative = sub3(v, u);
            let axis = separation_axis(d, length, relative);
            let compliance = 1. / (damping + h * stiffness);
            let stop = chain::stop(mc, length).map_or(0., |(_, sign, _)| sign);
            has_stop |= stop != 0.;
            let bias = stiffness * compliance * (free_length - length);
            *row = Row {
                index: row.index,
                points: [p, q],
                axis,
                compliance,
                cap: max_force,
                stop,
                bias,
                residual: bias - dot3(axis, relative),
                ..Row::default()
            };
        }
        // Solve (compliance + h J M^-1 J^T) F = -extension*k/drag - Jv.
        // Restart conjugate gradients whenever a force hits a bound.
        let mut previous = 0.;
        let mut hit_bound = false;
        for _ in 0..(self.rows.len() * 3).min(32) {
            let norm: f64 = self.rows.iter().map(|r| r.gradient().powi(2)).sum();
            if norm < 1e-24 || !norm.is_finite() {
                break;
            }
            let beta = if previous > 0. { norm / previous } else { 0. };
            let mut bound = f64::INFINITY;
            for r in &mut self.rows {
                r.direction = r.gradient() + beta * r.direction;
                if r.direction != 0. {
                    bound = bound.min((r.cap.copysign(r.direction) - r.force) / r.direction);
                }
                r.accumulate(r.direction, joints, bodies, &mut self.motion);
            }
            let mut quadratic = 0.;
            for r in &mut self.rows {
                let product =
                    r.compliance * r.direction + h * r.project(joints, bodies, &self.motion);
                r.product = product;
                quadratic += product * r.direction;
            }
            for r in &self.rows {
                let mc = &joints[r.index];
                for i in [mc.ep0.body(), mc.ep1.body()].into_iter().flatten() {
                    self.motion[i] = Motion::default();
                }
            }
            if quadratic <= 0. || !quadratic.is_finite() {
                break;
            }
            let step = (norm / quadratic).min(bound);
            if !step.is_finite() {
                break;
            }
            hit_bound |= step == bound;
            previous = if step == bound { 0. } else { norm };
            for r in &mut self.rows {
                // Snap the limiting row exactly to its bound. Rounding just
                // inside it would leave the same row active on the restart.
                let limit = r.cap.copysign(r.direction);
                r.force = if r.direction != 0. && (limit - r.force) / r.direction == step {
                    limit
                } else {
                    (r.force + step * r.direction).clamp(-r.cap, r.cap)
                };
                r.residual -= step * r.product;
            }
        }
        // Each distinct cap can consume a whole CG iteration. If the
        // bounded solve stalled, a projected sweep can clamp many rows
        // at once without scaling the iteration budget with joint count.
        let unfinished = hit_bound && self.rows.iter().any(|r| r.gradient().abs() > 1e-12);
        let clipped_swing = self.rows.len() > self.primary
            && self.rows[..self.primary]
                .iter()
                .any(|r| r.partner != 0 && r.force.hypot(self.rows[r.partner].force) > r.cap);
        if unfinished || clipped_swing || has_stop {
            self.refine_limits(joints, bodies, h);
        }
        for r in &self.rows {
            let mc = &joints[r.index];
            let impulse = scale3(r.axis, h * r.force);
            loads::solve(
                loads.get_mut(r.index).map(|s| &mut s.1),
                mc,
                bodies,
                h,
                |b| {
                    if r.angular {
                        for (ep, sign) in [(&mc.ep0, -1.), (&mc.ep1, 1.)] {
                            if let Some(i) = ep.body() {
                                let delta = b[i].spin(scale3(impulse, sign));
                                b[i].ang_vel = add3(b[i].ang_vel, delta);
                            }
                        }
                        return;
                    }
                    mc.ep0.push(b, r.points[0], scale3(impulse, -1.));
                    mc.ep1.push(b, r.points[1], impulse);
                },
            );
        }
    }

    // A clipped force or torque changes the speeds seen by other springs.
    // Refine the box solution with projected block Gauss-Seidel. Scratch
    // motion holds only changes since CG; residual tracks compliance changes.
    fn refine_limits(
        &mut self,
        joints: &[MechanicalConstraintSpec],
        bodies: &[SimulatedAssembly],
        h: f64,
    ) {
        for k in 0..self.rows.len() {
            let r = &self.rows[k];
            let mut diagonal = r.compliance;
            let mut coupling = 0.;
            r.each(&joints[r.index], bodies, |i, axis, arm| {
                let spin = bodies[i].spin(arm);
                diagonal += h * (dot3(axis, axis) / bodies[i].mass + dot3(arm, spin));
                if r.partner != 0 {
                    // Both angular rows have the same endpoint signs.
                    let sign = dot3(arm, r.axis).signum();
                    coupling += h * sign * dot3(self.rows[r.partner].axis, spin);
                }
            });
            // Reuse CG scratch for the symmetric swing response block.
            self.rows[k].product = diagonal;
            self.rows[k].direction = coupling;
        }
        for _ in 0..32 {
            let mut largest = 0_f64;
            for i in 0..self.primary {
                let r = &self.rows[i];
                let j = r.partner;
                let residual =
                    |row: &Row| row.residual - h * row.project(joints, bodies, &self.motion);
                let [x, y] = if j == 0 {
                    let error = residual(r);
                    let mut force = (r.force + error / r.product).clamp(-r.cap, r.cap);
                    if r.stop != 0. {
                        // Re-evaluate the remaining reaction as neighbors change.
                        let response = r.product - r.compliance;
                        let speed = r.bias - r.compliance * r.force - error;
                        force = r.force + at_stop(r.stop, speed, response, force - r.force);
                    }
                    [force, 0.]
                } else {
                    let other = &self.rows[j];
                    // Remove this pair's contribution, keeping every other
                    // spring fixed while solving both swing axes together.
                    let coupling = r.direction;
                    let drive = [
                        residual(r) + r.product * r.force + coupling * other.force,
                        residual(other) + other.product * other.force + coupling * r.force,
                    ];
                    torsion::swing_torque(r.product, other.product, coupling, drive, r.cap)
                };
                for (k, force) in [(i, x), (j, y)] {
                    let row = &mut self.rows[k];
                    let delta = force - row.force;
                    if delta != 0. {
                        largest = largest.max(delta.abs());
                        row.force = force;
                        row.residual -= row.compliance * delta;
                        row.accumulate(delta, joints, bodies, &mut self.motion);
                    }
                    if j == 0 {
                        break;
                    }
                }
            }
            if largest < 1e-9 {
                break;
            }
        }
        for r in &self.rows[..self.primary] {
            let mc = &joints[r.index];
            for i in [mc.ep0.body(), mc.ep1.body()].into_iter().flatten() {
                self.motion[i] = Motion::default();
            }
        }
    }
}

impl Row {
    fn accumulate(
        &self,
        force: f64,
        joints: &[MechanicalConstraintSpec],
        bodies: &[SimulatedAssembly],
        motion: &mut [Motion],
    ) {
        self.each(&joints[self.index], bodies, |i, axis, arm| {
            let m = &mut motion[i];
            m.linear = add3(m.linear, scale3(axis, force / bodies[i].mass));
            m.angular = add3(m.angular, bodies[i].spin(scale3(arm, force)));
        });
    }

    fn project(
        &self,
        joints: &[MechanicalConstraintSpec],
        bodies: &[SimulatedAssembly],
        motion: &[Motion],
    ) -> f64 {
        let mut sum = 0.;
        self.each(&joints[self.index], bodies, |i, axis, arm| {
            let m = motion[i];
            sum += dot3(axis, m.linear) + dot3(arm, m.angular);
        });
        sum
    }

    fn gradient(&self) -> f64 {
        if self.force.abs() >= self.cap && self.force * self.residual > 0. {
            0.
        } else {
            self.residual
        }
    }
    fn each(
        &self,
        mc: &MechanicalConstraintSpec,
        bodies: &[SimulatedAssembly],
        mut f: impl FnMut(usize, V, V),
    ) {
        for (ep, p, sign) in [
            (&mc.ep0, self.points[0], -1.),
            (&mc.ep1, self.points[1], 1.),
        ] {
            if let Some(i) = ep.body() {
                let axis = scale3(self.axis, sign);
                if self.angular {
                    f(i, [0.; 3], axis);
                } else {
                    f(i, axis, cross3(sub3(p, bodies[i].center()), axis));
                }
            }
        }
    }
}
