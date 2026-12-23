//! Angular impulse response in assembly coordinates. Keep a tensor only
//! for bodies that need one, including freely tumbling asymmetric shapes.
use super::*;
use geometry::assembly_inertia;

pub(crate) type SpinInertia<'a> = ([f64;3],Option<&'a [[f64;3];3]>);

pub(super) fn spin_response(rot:&[f64;9],(diagonal,tensor):SpinInertia<'_>,impulse:[f64;3]) -> [f64;3] {
    let local = mul_mat_vec(&transpose_mat(rot),impulse);
    mul_mat_vec(rot,match tensor {
        Some(t) => assembly_inertia::multiply(*t,local),
        None => std::array::from_fn(|i|local[i]*diagonal[i]),
    })
}

pub(crate) fn pair_spin(
    a: (&[f64;9], SpinInertia<'_>, [f64;3]), b: (&[f64;9], SpinInertia<'_>, [f64;3]),
    target: [f64;3], limit: f64, old: [f64;3], relax: f64,
) -> Result<([f64;3],[f64;3],[f64;3]), &'static str> {
    let response = spin_response;
    let matrix = [[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]].map(|axis|
        add3(response(a.0,a.1,axis),response(b.0,b.1,axis)));
    let delta = sub3(mul_mat_vec(b.0,target),sub3(a.2,b.2));
    let impulse = assembly_inertia::solve(matrix,delta).map_err(|_| "pair_inertia_invalid")?;
    let next = align::cap(add3(old,scale3(impulse,relax)),limit);
    let change = sub3(next,old);
    Ok((next,response(a.0,a.1,change),response(b.0,b.1,change)))
}

pub(crate) fn aligned_spin(
    rot: &[f64;9], free: [f64;3], inverse_moments: [f64;3], tensor:Option<&[[f64;3];3]>, h: f64,
    corrections: &[orientation::OwnedCorrection], first: Option<&AngularDrive>,
    others: &[AngularDrive], impulses: &mut Vec<[f64;3]>,
) -> Result<[f64;3], &'static str> {
    reaction_spin(rot,free,inverse_moments,tensor,h,corrections,first,others,impulses,&mut [],&[])
}

pub(crate) fn reaction_spin(
    rot: &[f64;9], free: [f64;3], inverse_moments: [f64;3], tensor:Option<&[[f64;3];3]>, h: f64,
    corrections: &[orientation::OwnedCorrection], first: Option<&AngularDrive>,
    others: &[AngularDrive], impulses: &mut Vec<[f64;3]>,
    bodies: &mut [ReactionState], tensors: &[[[f64;3];3]],
) -> Result<[f64;3], &'static str> {
    let inverse = if let Some(t) = tensor {
        std::array::from_fn(|i| {
            let axis = [rot[3*i],rot[3*i+1],rot[3*i+2]];
            mul_mat_vec(rot,assembly_inertia::multiply(*t,axis))
        })
    } else {
        std::array::from_fn(|i| std::array::from_fn(|j| {
            (0..3).map(|k| rot[3*i+k]*rot[3*j+k]*inverse_moments[k]).sum()
        }))
    };
    let n = corrections.len() + usize::from(first.is_some()) + others.len();
    if n == 1 && !corrections.is_empty() && bodies.is_empty() {
        return Ok(add3(free, assembly_inertia::multiply(inverse,corrections[0].project(free,[0.;3],1.))));
    }
    impulses.clear();
    impulses.resize(n,[0.;3]);
    let relax = 1./n as f64;
    let mut current = free;
    for _ in 0..96 {
        let mut largest = 0_f64;
        let mut sum = [0.;3];
        for (i,old) in impulses.iter_mut().enumerate() {
            let next = if let Some(c) = corrections.get(i) {
                let relative = c.reaction.map_or(current, |k| sub3(current, bodies[k].rate));
                c.project(relative,*old,relax)
            } else {
                let j = i-corrections.len();
                let d = if j == 0 { first.ok_or("missing_angular_drive")? } else { &others[j-1] };
                match d.target {
                    AngularTarget::Constraint { target,local,max_torque,.. } => {
                        let goal = if local { mul_mat_vec(rot,target) } else { target };
                        let error = mul_mat_vec(&transpose_mat(rot),sub3(goal,current));
                        let impulse = if let Some(t) = tensor {
                            assembly_inertia::solve(*t,error).map_err(|_|"angular_drive_singular")?
                        } else { std::array::from_fn(|k|error[k]/inverse_moments[k]) };
                        let change = mul_mat_vec(rot,impulse);
                        align::cap(add3(*old,scale3(change,relax)),max_torque*h)
                    }
                    _ => {
                        let base = sub3(current,assembly_inertia::multiply(inverse,*old));
                        let wish = d.motor(rot,h).solve_free(base,inverse).ok_or("angular_drive_unresolved")?;
                        add3(*old,scale3(sub3(wish,*old),relax))
                    }
                }
            };
            let change = sub3(next,*old);
            if let Some(k) = corrections.get(i).and_then(|c| c.reaction) {
                let body = &mut bodies[k];
                let response = spin_response(&body.turn, ([0.;3],Some(&tensors[k])), change);
                body.rate = sub3(body.rate, response);
                largest = largest.max(dot3(response,response));
            }
            largest = largest.max(dot3(change,change));
            sum = add3(sum,change);
            *old = next;
        }
        let delta = assembly_inertia::multiply(inverse,sum);
        current = add3(current,delta);
        if largest.max(dot3(delta,delta)) < 1e-22 { break; }
    }
    Ok(current)
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum AngularTarget {
    Constraint { target: [f64;3], local: bool, max_torque: f64, reference_spin: [f64;3] },
    Speed([f64; 3]),
    Orientation([f64; 9], f64),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct AngularDrive {
    pub target: AngularTarget,
    pub gain: f64,
    pub limits: [f64; 3],
    pub inverse_moments: [f64; 3],
}

impl AngularDrive {
    pub(crate) fn rotating_reference(&self) -> bool {
        matches!(self.target, AngularTarget::Constraint { reference_spin, .. } if reference_spin != [0.;3])
    }

    // Resolve once per substep, outside the coupled impulse iterations.
    // The absolute target includes the reference spin, which is unchanged
    // by a rotation about its own axis.
    pub(crate) fn at_time(mut self, end:f64) -> Self {
        if let AngularTarget::Constraint { ref mut target, reference_spin, .. } = self.target {
            let rate = len3(reference_spin);
            if rate > 1e-12 {
                let turn = axis_angle_matrix(scale3(reference_spin,rate.recip()),rate*end);
                *target = mul_mat_vec(&turn,*target);
            }
        }
        self
    }

    fn motor(&self, rot: &[f64; 9], h: f64) -> LegacyMotor {
        let spec = match self.target {
            AngularTarget::Constraint { .. } => unreachable!("magnitude-limited drive"),
            AngularTarget::Speed(ang_vel) => MoverSpec::BodyAngularVelocity {
                ang_vel, p: self.gain, max_torque: self.limits,
            },
            AngularTarget::Orientation(target_rot, d) => MoverSpec::BodyGyro {
                target_rot, d, p: self.gain, max_torque: self.limits,
            },
        };
        LegacyMotor::from_mover(rot, &spec, h)
    }

    pub(crate) fn local_acceleration(
        &self, rot: &[f64; 9], speed: [f64; 3], external: [f64; 3], h: f64,
        others: &[Self], scratch: &mut Vec<LegacyMotor>, impulses: &mut Vec<[f64;3]>,
        tensor: Option<&[[f64;3];3]>,
    ) -> Result<[f64; 3], &'static str> {
        let free = add3(speed, scale3(mul_mat_vec(rot, external), h));
        if tensor.is_some() {
            let current = aligned_spin(rot,free,self.inverse_moments,tensor,h,&[],Some(self),others,impulses)?;
            return Ok(scale3(mul_mat_vec(&transpose_mat(rot),sub3(current,speed)),1./h));
        }
        if let AngularTarget::Constraint { target, local, max_torque, .. } = self.target {
            let target = if local { mul_mat_vec(rot,target) } else { target };
            let transpose = transpose_mat(rot);
            let momentum = |delta| {
                let local = mul_mat_vec(&transpose, delta);
                mul_mat_vec(rot, std::array::from_fn(|i| local[i]/self.inverse_moments[i]))
            };
            let cap = max_torque*h;
            if !others.iter().any(|d| matches!(d.target,AngularTarget::Constraint { .. })) {
                let mut required = momentum(sub3(target,free));
                for drive in others {
                    required = sub3(required, drive.motor(rot,h).at_speed(target));
                }
                if len3(required) <= cap {
                    return Ok(scale3(mul_mat_vec(&transpose,sub3(target,speed)),1./h));
                }
                if others.is_empty() {
                    let local = mul_mat_vec(&transpose,align::cap(required,cap));
                    return Ok(std::array::from_fn(|i| external[i]+local[i]*self.inverse_moments[i]/h));
                }
            }
            let current = aligned_spin(rot,free,self.inverse_moments,None,h,&[],Some(self),others,impulses)?;
            return Ok(scale3(mul_mat_vec(&transpose,sub3(current,speed)),1./h));
        }
        let motor = self.motor(rot, h);
        if !others.is_empty() {
            let inertia = std::array::from_fn(|i| std::array::from_fn(|j| {
                (0..3).map(|k| rot[3*i+k] * rot[3*j+k] / self.inverse_moments[k]).sum()
            }));
            scratch.clear();
            scratch.extend(std::iter::once(motor).chain(others.iter().map(|d| d.motor(rot,h))));
            let delta = combined_spin(scratch, inertia, free)?;
            return Ok(add3(external, scale3(mul_mat_vec(&transpose_mat(rot), delta), 1./h)));
        }
        // Rotate the diagonal inverse inertia into world axes for torque caps.
        let inverse = std::array::from_fn(|i| std::array::from_fn(|j| {
            (0..3).map(|k| rot[3*i+k] * self.inverse_moments[k] * rot[3*j+k]).sum()
        }));
        let impulse = motor.solve_free(free, inverse).ok_or("angular_drive_unresolved")?;
        let local = mul_mat_vec(&transpose_mat(rot), impulse);
        Ok(std::array::from_fn(|i| external[i] + local[i]*self.inverse_moments[i]/h))
    }
}

// Each drive reacts to the same final angular speed. Solve in world space
// because individual world-axis limits can couple all three local axes.
fn combined_spin(motors: &[LegacyMotor], inertia: [[f64;3];3], free: [f64;3])
    -> Result<[f64;3], &'static str> {
    let residual = |delta: [f64;3]| {
        let mut matrix = inertia;
        let mut error = assembly_inertia::multiply(inertia, delta);
        let speed = add3(free, delta);
        for motor in motors {
            let applied = motor.at_speed(speed);
            error = sub3(error, applied);
            for i in 0..3 {
                if applied[i].abs() < motor.limits[i] {
                    matrix[i][i] += motor.damping;
                }
            }
        }
        (error, matrix)
    };
    let mut delta = [0.;3];
    for _ in 0..32 {
        let (error, matrix) = residual(delta);
        let step = assembly_inertia::solve(matrix, error).map_err(|_| "angular_drive_singular")?;
        if len3(step) <= 1e-11 * (1. + len3(delta)) {
            return Ok(sub3(delta, step));
        }
        // A Newton step can jump across both torque caps. Along this
        // direction the residual projection is monotone, so bracket its zero.
        let next = sub3(delta, step);
        if dot3(residual(next).0, step) < -1e-12 * dot3(error, step) {
            let (mut lo, mut hi) = (0., 1.);
            for _ in 0..36 {
                let mid = (lo + hi) * 0.5;
                if dot3(residual(sub3(delta, scale3(step, mid))).0, step) > 0. {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            delta = sub3(delta, scale3(step, hi));
        } else {
            delta = next;
        }
    }
    Err("angular_drive_unresolved")
}

#[test]
fn owned_opposed_stiff_drives_cross_both_caps_without_oscillating() {
    let motors = [1., 1., 1.].map(|target| LegacyMotor {
        drive: [target*1e6,0.,0.], damping: 1e6, limits: [100.,0.,0.],
    });
    let inertia = [[2.,1.,0.],[1.,2.,0.],[0.,0.,3.]];
    // No applied Y impulse: y = -x/2. The effective X inertia is 1.5.
    let delta = combined_spin(&motors,inertia,[0.;3]).unwrap();
    let expected = 3e6/(3e6+1.5);
    assert!((delta[0]-expected).abs()<1e-10 && (delta[1]+0.5*expected).abs()<1e-10);
}

pub(crate) struct LegacyMotor {
    drive: [f64; 3],
    damping: f64,
    limits: [f64; 3],
}

impl LegacyMotor {
    pub(super) fn at_speed(&self, speed: [f64; 3]) -> [f64; 3] {
        std::array::from_fn(|i| {
            let value = self.drive[i] - self.damping * speed[i];
            value.clamp(-self.limits[i], self.limits[i])
        })
    }

    pub(super) fn project(
        &self,
        body: &SimulatedAssembly,
        previous: [f64; 3],
        relaxation: f64,
        inverse: [[f64; 3]; 3],
    ) -> [f64; 3] {
        // Remove only this motor's old impulse. Other drives and external
        // torques remain in the free angular velocity for implicit damping.
        let free = sub3(body.ang_vel, assembly_inertia::multiply(inverse, previous));
        let impulse = self.solve_free(free, inverse).unwrap_or_default();
        add3(previous, scale3(sub3(impulse, previous), relaxation))
    }

    fn solve_free(&self, free: [f64; 3], inverse: [[f64; 3]; 3]) -> Option<[f64; 3]> {
        let rhs = sub3(self.drive, scale3(free, self.damping));
        let mut matrix = inverse.map(|axis| scale3(axis, self.damping));
        for (i, row) in matrix.iter_mut().enumerate() {
            row[i] += 1.;
        }
        align::bounded_impulse(matrix, rhs, self.limits)
    }
}

#[derive(Clone, Copy)]
pub(super) struct FreeSpin {
    pub(super) rotation: [f64; 9],
    inverse: [[f64; 3]; 3],
    momentum: [f64; 3],
    speed: f64,
    bound: f64,
}

/// Local to one cast. Only complete integration steps can be shared;
/// a fractional endpoint must never become the start of the next sample.
#[derive(Default)]
pub(super) struct SpinCursor {
    steps: usize,
    rotation: [f64; 9],
    momentum: [f64; 3],
    #[cfg(test)]
    evaluations: usize,
}

impl FreeSpin {
    // Euler's equation: |d omega/dt| <= ||I^-1|| |L| |omega|.
    pub(super) fn angular_bounds(&self) -> (f64, f64) {
        // A symmetric top has constant axial and transverse speed, so
        // the magnitude of Euler acceleration is constant too.
        let m = self.inverse;
        if m[0][1] == 0. && m[0][2] == 0. && m[1][2] == 0. {
            for i in 0..3 {
                let j = (i + 1) % 3;
                let k = (i + 2) % 3;
                if m[j][j] == m[k][k] {
                    let transverse = self.momentum[j].hypot(self.momentum[k]) * m[j][j];
                    let rate = self.momentum[i] * (m[i][i] - m[j][j]);
                    return (self.bound, transverse * rate.abs());
                }
            }
        }
        let norm = self
            .inverse
            .iter()
            .map(|row| row.iter().map(|x| x.abs()).sum::<f64>())
            .fold(0., f64::max);
        (self.bound, norm * len3(self.momentum) * self.bound)
    }

    /// Implicit midpoint for body-frame momentum M' = M x omega. The
    /// corresponding Cayley rotation transports M back to the same world
    /// vector and preserves rotational energy, including off-diagonal inertia.
    pub(super) fn new(body: &SimulatedAssembly, speed: f64) -> Option<Self> {
        let Some(mass) = &body.inertia else {
            return None;
        };
        Self::from_tensor(body.rot, body.ang_vel, mass.tensor, speed)
    }

    pub(super) fn from_tensor(before: [f64; 9], angular: [f64; 3], tensor: [[f64; 3]; 3], speed: f64) -> Option<Self> {
        let omega = mul_mat_vec(&transpose_mat(&before), angular);
        let momentum = assembly_inertia::multiply(tensor, omega);
        if len3(cross3(momentum, omega)) <= 1e-7 * speed * len3(momentum) {
            return None;
        }
        // Symmetry lets us use the three solved columns as rows, once
        // per flight instead of factoring the tensor at every iteration.
        let mut inverse = [[0.; 3]; 3];
        for (i, row) in inverse.iter_mut().enumerate() {
            let mut axis = [0.; 3];
            axis[i] = 1.;
            let Ok(column) = assembly_inertia::solve(tensor, axis) else {
                return None;
            };
            *row = column;
        }
        // Bound omega using energy and momentum. For every eigenvalue
        // x of inverse inertia in [lo,hi], x² <= (lo+hi)x - lo*hi.
        let mut lo = f64::INFINITY;
        let mut hi = 0f64;
        for (i, row) in inverse.iter().enumerate() {
            let radius = row[(i + 1) % 3].abs() + row[(i + 2) % 3].abs();
            lo = lo.min(row[i] - radius);
            hi = hi.max(row[i] + radius);
        }
        let bound = ((lo + hi) * dot3(momentum, omega) - lo * hi * dot3(momentum, momentum))
            .sqrt()
            .max(speed);
        Some(Self {
            rotation: before,
            inverse,
            momentum,
            speed,
            bound,
        })
    }

    pub(super) fn tip_bound(&self, offset: [f64; 3], rotation: &[f64; 9], size: [f64; 3]) -> f64 {
        let radius = len3(offset) + 0.5 * len3(size);
        let mut bound = self.bound * radius;
        // For a symmetric top the axial and transverse spin magnitudes
        // are constant. Axial roll only sweeps the cross-section of a beam.
        let m = self.inverse;
        if m[0][1] == 0. && m[0][2] == 0. && m[1][2] == 0. {
            for i in 0..3 {
                let j = (i + 1) % 3;
                let k = (i + 2) % 3;
                if m[j][j] != m[k][k] {
                    continue;
                }
                let axis = [self.rotation[i], self.rotation[i + 3], self.rotation[i + 6]];
                let mut width = len3(cross3(axis, offset));
                for n in 0..3 {
                    width += 0.5
                        * size[n]
                        * len3(cross3(
                            axis,
                            [rotation[n], rotation[n + 3], rotation[n + 6]],
                        ));
                }
                let axial = (self.momentum[i] * m[i][i]).abs();
                let transverse = self.momentum[j].hypot(self.momentum[k]) * m[j][j];
                bound = bound.min(axial * width + transverse * radius);
            }
        }
        bound
    }

    pub(super) fn sample(&self, h: f64) -> Option<([f64; 9], [f64; 3])> {
        self.sample_from(h, &mut SpinCursor::default())
    }

    pub(super) fn sample_from(
        &self,
        h: f64,
        cursor: &mut SpinCursor,
    ) -> Option<([f64; 9], [f64; 3])> {
        let inverse = self.inverse;
        let speed = self.speed;
        // Bound the midpoint iteration on fast spins. Never commit a
        // partially advanced pose if an ill-conditioned tensor fails.
        let steps = ((speed * h / 0.25).ceil() as usize).clamp(1, 128);
        // Use the same prefix for every sample, even across step boundaries.
        let base = 0.25 / speed;
        let dt = base.max(h / 128.);
        // The capped path changes its step size with h; it has no shared prefix.
        let reuse = dt == base && cursor.steps > 0 && cursor.steps < steps;
        let (start, mut rotation, mut momentum) = if reuse {
            (cursor.steps, cursor.rotation, cursor.momentum)
        } else {
            (0, self.rotation, self.momentum)
        };
        for i in start..steps {
            let half = 0.5 * dt.min(h - i as f64 * dt);
            if half <= 0. {
                break;
            }
            let mut mid = momentum;
            #[cfg(test)]
            {
                cursor.evaluations += 1;
            }
            let mut converged = false;
            for _ in 0..16 {
                let w = assembly_inertia::multiply(inverse, mid);
                let next = add3(momentum, scale3(cross3(mid, w), half));
                if len3(sub3(next, mid)) <= 1e-11 * len3(momentum) {
                    let norm = len3(w);
                    if !norm.is_finite() || norm == 0. {
                        return None;
                    }
                    let turn = axis_angle_matrix(scale3(w, 1. / norm), 2. * (half * norm).atan());
                    rotation = mul_mat(&rotation, &turn);
                    momentum = sub3(scale3(next, 2.), momentum);
                    converged = true;
                    break;
                }
                mid = next;
            }
            if !converged {
                return None;
            }
            if dt == base && half == 0.5 * base {
                cursor.steps = i + 1;
                cursor.rotation = rotation;
                cursor.momentum = momentum;
            }
        }
        let final_spin = assembly_inertia::multiply(inverse, momentum);
        let omega = mul_mat_vec(&rotation, final_spin);
        if !omega.iter().all(|v| v.is_finite()) {
            return None;
        }
        Some((orthonormalize(rotation), omega))
    }
}

#[test]
fn sweep_cursor_preserves_samples_and_skips_completed_steps() {
    let spin = FreeSpin {
        rotation: IDENTITY_ROT,
        inverse: [[1., 0., 0.], [0., 0.5, 0.], [0., 0., 0.4]],
        momentum: [60., 160., 0.],
        speed: 100.,
        bound: 110.,
    };
    let mut cursor = SpinCursor::default();
    let mut baseline = 0;
    for i in 1..=96 {
        let h = i as f64 / 960.;
        let mut fresh = SpinCursor::default();
        let expected = spin.sample_from(h, &mut fresh).unwrap();
        baseline += fresh.evaluations;
        assert_eq!(spin.sample_from(h, &mut cursor).unwrap(), expected);
    }
    assert!(
        cursor.evaluations * 10 < baseline,
        "{} vs {}",
        cursor.evaluations,
        baseline
    );
    for h in [0.07, 0.002, 0.34, 0.38, 0.016, 0.] {
        assert_eq!(
            spin.sample_from(h, &mut cursor).unwrap(),
            spin.sample(h).unwrap()
        );
    }
}

impl SimulatedAssembly {
    pub(super) fn integrate_free_spin(&mut self, h: f64, speed: f64) -> bool {
        let Some((rot, omega)) = FreeSpin::new(self, speed).and_then(|spin| spin.sample(h)) else {
            return false;
        };
        let before = self.rot;
        self.rot = rot;
        self.ang_vel = omega;
        self.keep_center(before);
        true
    }

    pub(super) fn legacy_motor(&self, mover: &MoverSpec, h: f64) -> LegacyMotor {
        LegacyMotor::from_mover(&self.rot, mover, h)
    }
}

impl LegacyMotor {
    fn from_mover(rotation: &[f64; 9], mover: &MoverSpec, h: f64) -> Self {
        let (drive, damping, limits) = match mover {
            MoverSpec::BodyGyro { target_rot, max_torque, p, d } => {
                let error = slider::rotation_error(rotation, target_rot)
                    .map_or([0.; 3], |(axis, angle)| scale3(axis, angle));
                (scale3(error, *p), d + p * h, *max_torque)
            }
            MoverSpec::BodyAngularVelocity { ang_vel, max_torque, p } => {
                (scale3(*ang_vel, *p), *p, *max_torque)
            }
            _ => unreachable!(),
        };
        LegacyMotor {
            drive: scale3(drive, h),
            damping: damping * h,
            limits: limits.map(|v| v.max(0.) * h),
        }
    }

}

impl SimulatedAssembly {
    pub(super) fn ensure_inertia(&mut self, ctx: &world::WorldRef) {
        if self.inertia.is_some() || !self.members.is_empty() {
            return;
        }
        let shape = geometry::part_mass_properties::shape(ctx, &self.root_id).unwrap_or(1);
        let mut acc = assembly_inertia::Accumulator::default();
        let size = scale3(self.half_size, 2.);
        if acc
            .add((ctx, &self.root_id), self.mass, size, shape, [0.; 3], IDENTITY_ROT)
            .is_ok()
        {
            self.inertia = acc.finish().ok().map(Box::new);
        }
    }

    pub(super) fn center(&self) -> [f64; 3] {
        self.inertia.as_ref().map_or(self.pos, |mass| {
            add3(self.pos, mul_mat_vec(&self.rot, mass.center))
        })
    }

    pub(super) fn keep_center(&mut self, old_rotation: [f64; 9]) {
        if let Some(mass) = &self.inertia {
            if mass.center != [0.; 3] && old_rotation != self.rot {
                self.pos = add3(
                    self.pos,
                    sub3(
                        mul_mat_vec(&old_rotation, mass.center),
                        mul_mat_vec(&self.rot, mass.center),
                    ),
                );
            }
        }
    }

    pub(super) fn spin(&self, impulse: [f64; 3]) -> [f64; 3] {
        let Some(mass) = &self.inertia else {
            return [0.; 3];
        };
        let local = mul_mat_vec(&transpose_mat(&self.rot), impulse);
        let dw = assembly_inertia::solve(mass.tensor, local).unwrap_or_default();
        mul_mat_vec(&self.rot, dw)
    }

    pub(super) fn momentum(&self, delta: [f64; 3]) -> [f64; 3] {
        let Some(mass) = &self.inertia else {
            return [0.; 3];
        };
        let local = mul_mat_vec(&transpose_mat(&self.rot), delta);
        mul_mat_vec(&self.rot, assembly_inertia::multiply(mass.tensor, local))
    }
}

pub(super) fn drive(
    bodies: &mut [SimulatedAssembly],
    i: usize,
    other: Option<usize>,
    target: [f64; 3],
    cap: f64,
) -> [f64; 3] {
    let delta = sub3(target, bodies[i].ang_vel);
    let impulse = align::cap(drive_impulse(bodies, i, other, delta), cap);
    apply_impulse(bodies, i, other, impulse);
    impulse
}

pub(super) fn drive_impulse(
    bodies: &[SimulatedAssembly],
    i: usize,
    other: Option<usize>,
    delta: [f64; 3],
) -> [f64; 3] {
    if let Some(j) = other {
        // For coupled motors the effective inverse inertia is I0^-1 + I1^-1.
        let axes = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
        let inverse = axes.map(|axis| add3(bodies[i].spin(axis), bodies[j].spin(axis)));
        assembly_inertia::solve(inverse, delta).unwrap_or_default()
    } else {
        bodies[i].momentum(delta)
    }
}

pub(super) fn apply_impulse(
    bodies: &mut [SimulatedAssembly],
    i: usize,
    other: Option<usize>,
    impulse: [f64; 3],
) {
    bodies[i].ang_vel = add3(bodies[i].ang_vel, bodies[i].spin(impulse));
    if let Some(j) = other {
        bodies[j].ang_vel = sub3(bodies[j].ang_vel, bodies[j].spin(impulse));
    }
}

impl MoverSpec {
    pub(super) fn needs_inertia(&self) -> bool {
        matches!(
            self,
            Self::Force {
                location: Some(_),
                ..
            } | Self::Torque { .. }
                | Self::AngularVelocity(_)
                | Self::BodyGyro { .. }
                | Self::Rocket(_)
                | Self::BodyAngularVelocity { .. }
                | Self::AlignPosition(_)
                | Self::AlignOrientation(_)
        )
    }

    pub(super) fn rebase(&mut self, p: [f64; 3], r: [f64; 9]) {
        let position = |v: &mut [f64; 3]| *v = add3(p, mul_mat_vec(&r, *v));
        match self {
            Self::Rocket(d) => {d.offset=p; d.rotation=r;}
            Self::BodyGyro { target_rot, .. } => {
                *target_rot = mul_mat(target_rot, &transpose_mat(&r));
            }
            Self::LinearVelocity(d) | Self::AngularVelocity(d) => d.frame.rebase(&r),
            Self::Force {
                frame, location, ..
            } => {
                frame.rebase(&r);
                if let Some(v) = location {
                    position(v);
                }
            }
            Self::Torque { frame, .. } => frame.rebase(&r),
            Self::BodyPosition(s) => s.offset = p,
            Self::AlignPosition(d) => {
                position(&mut d.offset);
                d.rotation = mul_mat(&r, &d.rotation);
            }
            Self::AlignOrientation(d) => {
                position(&mut d.offset);
                d.rotation = mul_mat(&r, &d.rotation);
            }
            _ => {}
        }
    }
}
