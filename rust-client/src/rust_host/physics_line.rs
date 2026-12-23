//! A LineForce applies a force, not a distance or position constraint.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Line {
    magnitude: f64,
    inverse_cap: Option<f64>,
    pub reaction: bool,
    pub centered: bool,
}

impl Line {
    pub(super) fn impulse(delta:[f64;3], magnitude:f64, inverse_cap:Option<f64>, h:f64) -> Option<[f64;3]> {
        let square = Self::separation(delta)?;
        let force = match inverse_cap {
            Some(cap) => (magnitude / square).clamp(-cap,cap),
            None => magnitude,
        };
        let impulse = scale3(delta,h*force/square.sqrt());
        impulse.iter().all(|x|x.is_finite()).then_some(impulse)
    }
    fn separation(delta: [f64; 3]) -> Option<f64> {
        let square = dot3(delta, delta);
        (square > 1.0e-20 && square.is_finite()).then_some(square)
    }

    pub(super) fn wants_wake(self, ctx: &world::WorldRef, a: &str, b: &str,
        check_later_samples: impl FnOnce() -> bool) -> bool {
        let point = |att: &str| {
            if !self.centered {
                return read_attachment_world_frame(ctx, att).map(|frame| frame.0);
            }
            let part = resolve_attachment_part(ctx, att)?;
            Self::center(ctx, &part)
        };
        let (Some(start), Some(end)) = (point(a), point(b)) else { return false };
        if Self::separation(sub3(end, start)).is_some() {
            return true;
        }
        if !check_later_samples() { return false; }
        // Coincident points can separate before the next substep. Spin
        // moves an offset socket, but never the assembly center itself.
        let motion = |att: &str, point| {
            let part = resolve_attachment_part(ctx, att)?;
            if ctx.borrow().nodes.class_name(&part) == Some("Terrain") {
                return None;
            }
            let linear = read_vec3_prop(ctx, &part, "AssemblyLinearVelocity").unwrap_or_default();
            let angular = if self.centered { [0.; 3] } else {
                read_vec3_prop(ctx, &part, "AssemblyAngularVelocity").unwrap_or_default()
            };
            if angular == [0.; 3] {
                return Some([linear, [0.; 3], [0.; 3]]);
            }
            // Translation can cancel the tangent at a rolling contact.
            // Compare curvature and its rotation as well: opposite spins
            // can share both instantaneous velocity and acceleration.
            let tangent = cross3(angular, sub3(point, Self::center(ctx, &part)?));
            let acceleration = cross3(angular, tangent);
            Some([add3(linear, tangent), acceleration, cross3(angular, acceleration)])
        };
        let first = motion(a, start).unwrap_or_default();
        let second = motion(b, end).unwrap_or_default();
        first.into_iter().zip(second).any(|(u, v)| non_zero_vec3(sub3(u, v)))
    }

    pub(super) fn center(ctx: &world::WorldRef, part: &str) -> Option<[f64; 3]> {
        if ctx.borrow().nodes.class_name(part) != Some("Terrain") {
            if let Some(center) = geometry::assembly_center_for_motion(ctx, part) {
                return Some(center);
            }
        }
        read_part_frame(ctx, part).map(|frame| frame.0)
    }

    pub(super) fn read(ctx: &world::WorldRef, id: &str) -> Option<Self> {
        let magnitude = read_number(ctx, id, "Magnitude").unwrap_or(1000.);
        if magnitude == 0. {
            return None;
        }
        let inverse_cap = if read_bool(ctx, id, "InverseSquareLaw") == Some(true) {
            let f = read_number_allow_inf(ctx, id, "MaxForce").unwrap_or(f64::INFINITY);
            if f <= 0. {
                return None;
            }
            Some(f)
        } else {
            None
        };
        Some(Self {
            magnitude,
            inverse_cap,
            reaction: read_bool(ctx, id, "ReactionForceEnabled") == Some(true),
            centered: read_bool(ctx, id, "ApplyAtCenterOfMass") == Some(true),
        })
    }

    pub(super) fn sample(
        self,
        mc: &MechanicalConstraintSpec,
        bodies: &[SimulatedAssembly],
        h: f64,
    ) -> Option<([f64;3], [f64;3], [f64;3])> {
        let start = mc.ep0.force_point(bodies, self.centered);
        let end = mc.ep1.force_point(bodies, self.centered);
        let delta = sub3(end, start);
        Some((start, end, Self::impulse(delta,self.magnitude,self.inverse_cap,h)?))
    }
}

impl ConstraintEndpoint {
    fn force_point(&self, bodies: &[SimulatedAssembly], centered: bool) -> [f64; 3] {
        match *self {
            Self::Assembly {
                asm_idx, local_pos, ..
            } => {
                let b = &bodies[asm_idx];
                if centered {
                    b.center()
                } else {
                    add3(b.pos, mul_mat_vec(&b.rot, local_pos))
                }
            }
            Self::Static { world_pos, .. } => world_pos,
        }
    }

    // Change in point velocity per unit impulse, including the lever arm.
    pub(super) fn response(
        &self,
        bodies: &[SimulatedAssembly],
        point: [f64; 3],
        axis: [f64; 3],
    ) -> f64 {
        let Self::Assembly { asm_idx, .. } = *self else {
            return 0.;
        };
        let b = &bodies[asm_idx];
        let moment = cross3(sub3(point, b.center()), axis);
        1. / b.mass + dot3(moment, b.spin(moment))
    }

    pub(super) fn push(
        &self,
        bodies: &mut [SimulatedAssembly],
        point: [f64; 3],
        impulse: [f64; 3],
    ) {
        let Self::Assembly { asm_idx, .. } = *self else {
            return;
        };
        let b = &mut bodies[asm_idx];
        b.lin_vel = add3(b.lin_vel, scale3(impulse, 1. / b.mass));
        let torque = cross3(sub3(point, b.center()), impulse);
        if torque != [0.; 3] {
            b.ang_vel = add3(b.ang_vel, b.spin(torque));
        }
    }
}
