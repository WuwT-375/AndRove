//! Angular velocity feedback for orientation constraints. Restrict only the
//! angular degrees of freedom selected by AlignType.
use super::*;

#[derive(Clone)]
pub(super) struct Drive {
    pub frame: velocity::Frame,
    pub rotation: [f64; 9],
    pub offset: [f64; 3],
    goal: [f64; 9],
    look: Option<[f64; 3]>,
    kind: i64,
    gain: f64,
    speed: f64,
    torque: f64,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Target {
    All([f64; 3]),
    Angle([f64; 3], f64),
    FreeTwist([f64; 3], [f64; 3]),
}

impl Target {
    // Map angular error to impulse only in the constrained subspace.
    // On a tilted, asymmetric body, projecting velocity alone still lets
    // the inertia tensor introduce torque about a free axis.
    pub(super) fn response(
        self,
        body: &SimulatedAssembly,
        other: Option<&SimulatedAssembly>,
    ) -> [[f64; 3]; 3] {
        let spin = |axis| {
            let dw = body.spin(axis);
            other.map_or(dw, |b| add3(dw, b.spin(axis)))
        };
        self.response_with(spin, |axis| body.momentum(axis), other.is_some())
    }

    fn response_with(self, spin: impl Fn([f64;3])->[f64;3], momentum: impl Fn([f64;3])->[f64;3],
        coupled: bool) -> [[f64;3];3] {
        let unit = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
        if let Self::Angle(axis, _) = self {
            let inverse = dot3(axis, spin(axis));
            if inverse <= 0. {
                return [[0.; 3]; 3];
            }
            return axis.map(|component| scale3(axis, component / inverse));
        }
        let mut mass = if coupled {
            let inverse = unit.map(spin);
            unit.map(|axis| geometry::assembly_inertia::solve(inverse, axis).unwrap_or_default())
        } else {
            unit.map(momentum)
        };
        if let Self::FreeTwist(axis, _) = self {
            // Let the twist rate change just enough to give zero axial impulse.
            let axial = geometry::assembly_inertia::multiply(mass, axis);
            let inertia = dot3(axis, axial);
            if inertia > 0. {
                for (column, component) in mass.iter_mut().zip(axial) {
                    *column = sub3(*column, scale3(axial, component / inertia));
                }
            }
        }
        mass
    }

    pub(super) fn correction(self, relative: [f64; 3]) -> [f64; 3] {
        match self {
            Self::All(speed) => sub3(speed, relative),
            Self::Angle(axis, speed) => scale3(axis, speed - dot3(relative, axis)),
            Self::FreeTwist(axis, speed) => {
                add3(sub3(speed, relative), scale3(axis, dot3(relative, axis)))
            }
        }
    }
}

impl Drive {
    pub(super) fn prediction_row(&self, ctx: &world::WorldRef) -> Option<SpinRow> {
        let reaction = self.frame.prediction_reaction(ctx)?;
        let goal = if self.frame.has_reference() { self.frame.basis(&IDENTITY_ROT) } else { self.goal };
        let finite = |v: f64| v.is_finite().then_some(v);
        Some(SpinRow::Align {
            offset: self.offset, attachment: self.rotation, goal, support: self.frame.support_velocity(),
            kind: self.kind, look: self.look, gain: finite(self.gain), speed_cap: finite(self.speed),
            torque: finite(self.torque), reaction,
        })
    }

    pub(super) fn read(
        ctx: &world::WorldRef,
        id: &str,
        offset: [f64; 3],
        rotation: [f64; 9],
        att: Option<&str>,
        in_scope: &impl Fn(&str) -> bool,
    ) -> Option<Self> {
        let two = read_enum_val(ctx, id, "Mode").unwrap_or(1) == 1;
        let frame = velocity::Frame::read(
            ctx,
            id,
            rotation,
            att,
            in_scope,
            if two { 1 } else { 2 },
            velocity::ReferenceKind::Angular,
        )?;
        let rigid = read_bool(ctx, id, "RigidityEnabled") == Some(true);
        let torque = if rigid {
            f64::INFINITY
        } else {
            read_number_allow_inf(ctx, id, "MaxTorque").unwrap_or(10000.)
        };
        if torque <= 0. {
            return None;
        }
        let mut kind = read_enum_val(ctx, id, "AlignType").unwrap_or(5);
        if kind == 5 && read_bool(ctx, id, "PrimaryAxisOnly") == Some(true) {
            kind = 2;
        }
        let look = if kind == 4 && !two {
            Some(read_vec3_prop(ctx, id, "LookAtPosition").unwrap_or_default())
        } else {
            None
        };
        let goal = read_cframe_prop(ctx, id, "CFrame").map_or(IDENTITY_ROT, |(_, r)| r);
        Some(Self {
            frame,
            offset,
            rotation,
            goal,
            look,
            kind,
            torque,
            gain: if rigid {
                f64::INFINITY
            } else {
                read_number(ctx, id, "Responsiveness")
                    .unwrap_or(10.)
                    .clamp(1., 200.)
                    * 0.5
            },
            speed: if rigid {
                f64::INFINITY
            } else {
                read_number_allow_inf(ctx, id, "MaxAngularVelocity")
                    .unwrap_or(f64::INFINITY)
                    .max(0.)
            },
        })
    }

    pub(super) fn impulse(
        &self,
        bodies: &[SimulatedAssembly],
        i: usize,
        h: f64,
    ) -> Option<(Option<usize>, [f64; 3])> {
        let body = &bodies[i];
        let bound = self.frame.bound_body();
        if bound == Some(i) {
            return None;
        }
        let other = bound.filter(|_| self.frame.reaction_part().is_some());
        let reference = bound.map_or_else(|| self.frame.support_velocity(), |j| bodies[j].ang_vel);
        let (target, cap) = self.target(body, h)?;
        let delta = target.correction(sub3(body.ang_vel, reference));
        let impulse = if matches!(target, Target::All(_)) {
            physics_angular::drive_impulse(bodies, i, other, delta)
        } else {
            let mass = target.response(body, other.map(|j| &bodies[j]));
            geometry::assembly_inertia::multiply(mass, delta)
        };
        Some((other, align::cap(impulse, cap)))
    }

    // Geometry stays fixed during velocity iterations; the free components
    // of relative spin must still be sampled on every iteration.
    pub(super) fn target(&self, body: &SimulatedAssembly, h: f64) -> Option<(Target, f64)> {
        self.target_at(body.pos, &body.rot, h)
    }

    pub(super) fn constrains_yaw(&self, pos: [f64; 3], rot: &[f64; 9]) -> bool {
        // AutoRotate turns about world Y. Use the same angular subspace as
        // the solver, including rebased and two-attachment frames. The step
        // length affects speed and impulse limits, not the constrained axes.
        match self.target_at(pos, rot, 1.).map(|(target, _)| target) {
            Some(Target::All(_)) => true,
            Some(Target::Angle(axis, _)) => axis[1].abs() > 1e-6,
            Some(Target::FreeTwist(axis, _)) => axis[0].hypot(axis[2]) > 1e-6,
            None => false,
        }
    }

    fn target_at(&self, pos: [f64;3], rot: &[f64;9], h: f64) -> Option<(Target,f64)> {
        let goal = if self.frame.has_reference() {
            self.frame.basis(rot)
        } else {
            self.goal
        };
        self.target_for_goal(pos,rot,goal,h)
    }

    fn target_for_goal(&self,pos:[f64;3],rot:&[f64;9],goal:[f64;9],h:f64) -> Option<(Target,f64)> {
        let from = mul_mat(rot, &self.rotation);
        let rate = |angle: f64| (angle * self.gain.min(1. / h)).clamp(-self.speed, self.speed);
        let desired = if self.kind == 5 {
            Target::All(slider::rotation_error(&from, &goal)
                .map_or([0.; 3], |(axis, angle)| scale3(axis, rate(angle))))
        } else {
            let x = col0(&from);
            let y = if let Some(point) = self.look {
                let vector = sub3(point, add3(pos, mul_mat_vec(rot, self.offset)));
                if len3(vector) < 1e-9 {
                    return None;
                }
                normalize3(vector)
            } else {
                col0(&goal)
            };
            let cross = cross3(x, y);
            let sine = len3(cross);
            let axis = if sine < 1e-9 {
                col1(&from)
            } else {
                scale3(cross, 1. / sine)
            };
            let angle = sine.atan2(dot3(x, y));
            if matches!(self.kind, 1 | 3) {
                // Only the rate changing the angle between the axes is constrained.
                let speed = rate(angle - std::f64::consts::FRAC_PI_2);
                Target::Angle(axis, speed)
            } else {
                Target::FreeTwist(x, scale3(axis, rate(angle)))
            }
        };
        Some((desired, self.torque * h))
    }
}

pub(crate) struct OwnedOrientation {
    drive: Drive,
    support: [f64;3],
}

impl std::fmt::Debug for OwnedOrientation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OwnedOrientation").field("kind",&self.drive.kind).finish()
    }
}

impl OwnedOrientation {
    pub(crate) fn pair(&self, a: &crate::owned_part_poses::PartFrame, inv_a: physics_angular::SpinInertia<'_>,
        b: &crate::owned_part_poses::PartFrame, inv_b: physics_angular::SpinInertia<'_>, h: f64, old: [f64;3], relax: f64)
        -> Result<([f64;3],[f64;3],[f64;3]), &'static str> {
        let goal = mul_mat(&b.rotation,&self.drive.goal);
        let (target,limit) = self.drive.target_for_goal(a.position,&a.rotation,goal,h)
            .ok_or("alignment_target_invalid")?;
        let spin = physics_angular::spin_response;
        let first = |v| spin(&a.rotation,inv_a,v);
        let second = |v| spin(&b.rotation,inv_b,v);
        let matrix = target.response_with(|v| add3(first(v),second(v)), |_| unreachable!(),true);
        let delta = target.correction(sub3(a.angular,b.angular));
        let impulse = geometry::assembly_inertia::multiply(matrix,delta);
        let next = align::cap(add3(old,scale3(impulse,relax)),limit);
        let change = sub3(next,old);
        Ok((next,first(change),second(change)))
    }

    pub(crate) fn new(offset: [f64;3], rotation: [f64;9], goal: [f64;9], support: [f64;3],
        kind: i64, look: Option<[f64;3]>, gain: f64, speed: f64, torque: f64) -> Self {
        Self { drive: Drive { frame: velocity::Frame::simple(false), offset, rotation, goal,
            kind, look, gain, speed, torque }, support }
    }

    pub(crate) fn prepare(&self, pos: [f64;3], rot: &[f64;9], h: f64, elapsed: f64, inverse: physics_angular::SpinInertia<'_>)
        -> Option<OwnedCorrection> {
        // The supplied basis is the attachment at the start of this
        // interval. Advance it in world space before measuring drift;
        // project() accounts for the reference rate during the next h.
        let mut goal = self.drive.goal;
        if elapsed > 0. && self.support != [0.;3] {
            let rate = len3(self.support);
            if rate > 1e-12 {
                let turn = axis_angle_matrix(scale3(self.support,rate.recip()),rate*elapsed);
                goal = mul_mat(&turn,&goal);
            }
        }
        let (target,cap) = self.drive.target_for_goal(pos,rot,goal,h)?;
        let momentum = |v| {
            let local = mul_mat_vec(&transpose_mat(rot),v);
            mul_mat_vec(rot,std::array::from_fn(|i|local[i]/inverse.0[i]))
        };
        let matrix = target.response_with(|v|physics_angular::spin_response(rot,inverse,v),momentum,inverse.1.is_some());
        Some(OwnedCorrection { target, matrix, cap, support: self.support, reaction: None })
    }

    pub(crate) fn prepare_pair(&self, pos: [f64;3], rot: &[f64;9], h: f64,
        inverse: &[[f64;3];3], index: usize, body: &ReactionState, other: &[[f64;3];3])
        -> Option<OwnedCorrection> {
        let goal = mul_mat(&body.turn, &self.drive.goal);
        let (target, cap) = self.drive.target_for_goal(pos,rot,goal,h)?;
        let spin = physics_angular::spin_response;
        let matrix = target.response_with(|v| add3(
            spin(rot, ([0.;3],Some(inverse)), v),
            spin(&body.turn, ([0.;3],Some(other)), v)), |_| unreachable!(), true);
        Some(OwnedCorrection { target, matrix, cap, support: [0.;3], reaction: Some(index) })
    }
}

// The initial tensor and attachment basis are already in world coordinates.
// Accumulate only the subsequent turn, shared by every row on this assembly.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ReactionState {
    pub(crate) turn: [f64;9],
    pub(crate) rate: [f64;3],
}

impl ReactionState {
    pub(crate) fn new(rate: [f64;3]) -> Self {
        Self { turn: IDENTITY_ROT, rate }
    }

    pub(crate) fn advance(&mut self, h: f64) {
        self.turn = spin_rotation(self.turn, self.rate, h, len3(self.rate));
    }
}

#[derive(Clone, Debug)]
pub(crate) struct OwnedCorrection {
    pub(super) reaction: Option<usize>,
    target: Target,
    matrix: [[f64;3];3],
    cap: f64,
    support: [f64;3],
}

impl OwnedCorrection {
    pub(crate) fn relative_spin(rot: &[f64;9], inverse: &[[f64;3];3], relative: [f64;3],
        support: [f64;3], elapsed: f64, cap: f64,
        reaction: Option<(usize, &ReactionState, &[[f64;3];3])>) -> Self {
        let spin = physics_angular::spin_response;
        let (turn, support) = match reaction {
            Some((_, body, _)) => (body.turn, [0.;3]),
            None => (spin_rotation(IDENTITY_ROT, support, elapsed, len3(support)), support),
        };
        let target = Target::All(mul_mat_vec(&turn, relative));
        let matrix = target.response_with(|v| {
            let own = spin(rot, ([0.;3],Some(inverse)), v);
            reaction.map_or(own, |(_, body, other)|
                add3(own, spin(&body.turn, ([0.;3],Some(other)), v)))
        }, |_| unreachable!(), true);
        Self { target, matrix, cap, support, reaction: reaction.map(|r| r.0) }
    }

    pub(super) fn project(&self, speed: [f64;3], previous: [f64;3], relaxation: f64) -> [f64;3] {
        let delta = self.target.correction(sub3(speed,self.support));
        let impulse = geometry::assembly_inertia::multiply(self.matrix,delta);
        align::cap(add3(previous,scale3(impulse,relaxation)),self.cap)
    }
}
