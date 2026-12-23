//! Non-kinematic animation joints. Kinematic links stay in the rigid pose graph.
use super::*;

#[derive(Debug,Clone,Copy)]
pub(crate) struct Spring {
    omega: f64,
    damping: f64,
    pub(super) limit: f64,
}

impl Spring {
    pub(crate) fn received(strength:f64, damping:f64, limit:f64) -> Self {
        Self { omega:std::f64::consts::TAU*(strength.max(0.)*60.),
            damping:damping.max(0.),limit:limit.max(0.) }
    }

    fn read(ctx: &world::WorldRef, id: &str, strength: &str, damping: &str, limit: &str) -> Self {
        Self::received(read_number(ctx,id,strength).unwrap_or(1.),
            read_number(ctx,id,damping).unwrap_or(1.),
            read_number_allow_inf(ctx,id,limit).unwrap_or(10000.))
    }

    pub(crate) fn active(&self) -> bool {
        self.omega > 0. && self.limit > 0.
    }

    // Backward Euler for a damped oscillator in relative coordinates.
    // Strength is frequency / 60 Hz, damping is the critical damping ratio.
    pub(super) fn delta(&self, error: [f64; 3], relative: [f64; 3], h: f64) -> [f64; 3] {
        let x = h * self.omega;
        let drag = x * (2. * self.damping + x);
        scale3(
            sub3(scale3(error, x * self.omega), scale3(relative, drag)),
            1. / (1. + drag),
        )
    }
}

#[derive(Clone)]
pub(super) struct Drive {
    pos: [f64; 3],
    rot: [f64; 9],
    linear: Spring,
    angular: Spring,
}

impl Drive {
    pub(super) fn enabled(ctx: &world::WorldRef, id: &str) -> bool {
        read_bool(ctx, id, "IsKinematic") != Some(true)
    }

    pub(super) fn read(ctx: &world::WorldRef, id: &str) -> Option<Self> {
        if !Self::enabled(ctx, id) {
            return None;
        }
        let linear = Spring::read(ctx, id, "LinearStrength", "LinearDamping", "MaxForce");
        let angular = Spring::read(ctx, id, "AngularStrength", "AngularDamping", "MaxTorque");
        if !linear.active() && !angular.active() {
            return None;
        }
        let (pos, rot) = read_cframe_prop(ctx, id, "Transform").unwrap_or(([0.; 3], IDENTITY_ROT));
        Some(Self {
            pos,
            rot,
            linear,
            angular,
        })
    }

    pub(super) fn wants_wake(&self, p: [f64; 3], r: [f64; 9], q: [f64; 3], s: [f64; 9]) -> bool {
        let (goal, basis) = compose_frame(p, r, self.pos, self.rot);
        (self.linear.active() && len3(sub3(goal, q)) > 1e-4)
            || (self.angular.active()
                && slider::rotation_error(&s, &basis).is_some_and(|(_, a)| a > 1e-4))
    }

    pub(super) fn support_load(
        &self,
        frame: [f64; 9],
        velocity: [f64; 3],
        angular: [f64; 3],
        reversed: bool,
        point_moves: impl FnOnce([f64; 3]) -> bool,
    ) -> bool {
        if self.angular.active() && non_zero_vec3(angular) {
            return true;
        }
        // Transform offsets the goal on Attachment0 only. A spinning
        // support can therefore translate the goal even at a fixed socket.
        self.linear.active() && point_moves(if reversed {
            velocity
        } else {
            add3(velocity, cross3(angular, mul_mat_vec(&frame, self.pos)))
        })
    }

    fn linear_impulse(&self, mc: &MechanicalConstraintSpec, bodies: &[SimulatedAssembly],
        goal: [f64;3], q: [f64;3], relative: [f64;3], h: f64) -> Option<[f64;3]> {
        let delta = self.linear.delta(sub3(goal, q), relative, h);
        let response = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]].map(|axis| {
            add3(mc.ep0.point_delta(bodies, goal, axis), mc.ep1.point_delta(bodies, q, axis))
        });
        let raw = geometry::assembly_inertia::solve(response, delta).ok()?;
        Some(align::cap(raw, self.linear.limit * h))
    }

    pub(super) fn sweep_impulse(&self, mc: &MechanicalConstraintSpec, bodies: &[SimulatedAssembly],
        h: f64, gravity: f64) -> Option<[f64;3]> {
        if !self.linear.active() { return None; }
        let (p, r, v, w, ..) = eval_endpoint(&mc.ep0, bodies);
        let (q, _, u, ..) = eval_endpoint(&mc.ep1, bodies);
        let offset = mul_mat_vec(&r, self.pos);
        let mut relative = sub3(u, add3(v, cross3(w, offset)));
        relative[1] += slider::relative_gravity(mc, bodies, 1., gravity * h);
        self.linear_impulse(mc, bodies, add3(p, offset), q, relative, h)
    }

    pub(super) fn apply(
        &self,
        mc: &MechanicalConstraintSpec,
        bodies: &mut [SimulatedAssembly],
        h: f64,
    ) {
        let (p, r, v, w, ..) = eval_endpoint(&mc.ep0, bodies);
        let (q, s, u, other_spin, ..) = eval_endpoint(&mc.ep1, bodies);
        let (goal, basis) = compose_frame(p, r, self.pos, self.rot);
        if self.linear.active() {
            let velocity = add3(v, cross3(w, sub3(goal, p)));
            if let Some(impulse) = self.linear_impulse(mc, bodies, goal, q, sub3(u, velocity), h) {
                mc.ep0.push(bodies, goal, scale3(impulse, -1.));
                mc.ep1.push(bodies, q, impulse);
            }
        }
        if self.angular.active() {
            let error =
                slider::rotation_error(&s, &basis).map_or([0.; 3], |(axis, a)| scale3(axis, a));
            let a = mc.ep0.body();
            let b = mc.ep1.body();
            // The linear impulse above may have changed either dynamic
            // body's spin. Static endpoints retain their supplied motion.
            let spin_a = a.map_or(w, |i| bodies[i].ang_vel);
            let spin_b = b.map_or(other_spin, |i| bodies[i].ang_vel);
            let delta = self.angular.delta(error, sub3(spin_b, spin_a), h);
            let cap = self.angular.limit * h;
            if let Some(j) = b {
                physics_angular::drive(bodies, j, a, add3(spin_b, delta), cap);
            } else if let Some(i) = a {
                physics_angular::drive(bodies, i, None, sub3(spin_a, delta), cap);
            }
        }
    }
}
