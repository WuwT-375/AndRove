//! Motorized rope behavior is separate from the unilateral maximum length.
//! An inactive or slack rope must not behave like a rod.
use super::*;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Winch {
    target: f64,
    speed: f64,
    force: f64,
    response: f64,
}

impl Winch {
    pub(super) fn read(ctx: &world::WorldRef, id: &str, length: f64) -> Option<Self> {
        if read_bool(ctx, id, "WinchEnabled") != Some(true) {
            return None;
        }
        let speed = read_number(ctx, id, "WinchSpeed").unwrap_or(2.);
        let force = read_number_allow_inf(ctx, id, "WinchForce").unwrap_or(10000.);
        let response = read_number(ctx, id, "WinchResponsiveness").unwrap_or(45.);
        let target = read_number(ctx, id, "WinchTarget").unwrap_or(5.);
        Self::new(length,target,speed,force,response)
    }

    pub(crate) fn new(length:f64,target:f64,speed:f64,force:f64,response:f64) -> Option<Self> {
        if speed <= 0. || force <= 0. || response <= 0. { return None; }
        let target = target.clamp(0.,length);
        Some(Self {
            target,
            speed,
            force,
            response,
        })
    }
    pub(super) fn holding_force(self, distance: f64) -> f64 {
        if self.error(distance) == 0. { self.force } else { 0. }
    }

    fn error(self, distance: f64) -> f64 {
        // Subtracting two world positions can leave a fractional target a
        // few ulps away. Do not keep commanding a residual reel velocity.
        let error = self.target - distance;
        // Bound the tolerance relative to the target as well: even a
        // subnanostud reel command must not turn into a stationary brake.
        let tolerance = 1e-9 * self.target.min(1.);
        if error.abs() <= tolerance { 0. } else { error }
    }

    pub(super) fn wants_wake(self, distance: f64) -> bool {
        // A sleeping motor must wake for the same displacement that would
        // command motion during an explicit physics step.
        self.error(distance) != 0.
    }

    pub(super) fn command(self, distance: f64, h: f64) -> (f64, f64) {
        let desired =
            (self.error(distance) * self.response.min(1. / h)).clamp(-self.speed, self.speed);
        (desired, self.force * h)
    }

    pub(super) fn sample(
        self,
        mc: &MechanicalConstraintSpec,
        bodies: &[SimulatedAssembly],
        h: f64,
        gravity_kick: f64,
    ) -> Option<([f64;3], [f64;3], [f64;3])> {
        let (p0, _, v0, ..) = eval_endpoint(&mc.ep0, bodies);
        let (p1, _, v1, ..) = eval_endpoint(&mc.ep1, bodies);
        let diff = sub3(p1, p0);
        let distance = len3(diff);
        let mut relative = sub3(v1, v0);
        if gravity_kick != 0. {
            relative[1] += slider::relative_gravity(mc, bodies, 1., gravity_kick);
        }
        let axis = separation_axis(diff, distance, relative);
        let inv = mc.ep0.response(bodies, p0, axis) + mc.ep1.response(bodies, p1, axis);
        if inv <= 0. {
            return None;
        }
        // Slow down near the target without commanding a step past it.
        let (desired, cap) = self.command(distance, h);
        let current = dot3(relative, axis);
        let impulse = scale3(axis, ((desired - current) / inv).clamp(-cap, cap));
        Some((p0, p1, impulse))
    }

    pub(super) fn apply(
        self,
        mc: &MechanicalConstraintSpec,
        bodies: &mut [SimulatedAssembly],
        h: f64,
    ) {
        let Some((p0, p1, impulse)) = self.sample(mc, bodies, h, 0.) else { return };
        mc.ep0.push(bodies, p0, scale3(impulse, -1.));
        mc.ep1.push(bodies, p1, impulse);
    }
}

#[cfg(test)]
mod tests {
    use super::Winch;

    #[test]
    fn tiny_winch_travel_is_not_roundoff() {
        let distance = 2f64.powi(-35);
        for target in [0., distance * 0.5, distance * 2.] {
            let motor = Winch::new(1., target, 2., 100., 45.).unwrap();
            assert_eq!(motor.holding_force(distance), 0.);
            assert!(motor.wants_wake(distance));
            assert!(!motor.wants_wake(target));
            assert_eq!(motor.command(distance, 1. / 240.).0, (target - distance) * 45.);
            assert_eq!(motor.holding_force(target), 100.);
        }
    }
}
