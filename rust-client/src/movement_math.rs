//! Small deterministic horizontal kinematics helpers.
//!
//! This models local intent only. It does not implement Roblox character
//! control, collision, ownership, replication, or server-confirmed movement.

use std::fmt;

pub(crate) fn euler_rotation(x: f64, y: f64, z: f64, yxz: bool) -> [f64; 9] {
    // Roblox takes NaN and infinite angles too; the result is NaN.
    // G3D Matrix3::fromEulerAnglesXYZ / YXZ: X*Y*Z or Y*X*Z, with
    // float32 angles, sines and cosines.
    // Roblox takes sinf/cosf of the float angle (glibc's float functions);
    // rounding the double results differs by an ulp on ~11% of angles.
    let sc = |a: f64| {
        let a = a as f32;
        (a.sin() as f64, a.cos() as f64)
    };
    let (sx, cx) = sc(x);
    let (sy, cy) = sc(y);
    let (sz, cz) = sc(z);
    // The expanded products in float32, in G3D's operand order; this also
    // gives Roblox's signed zeros (Angles(0, 0.2, 0.3) has a -0).
    let (sx, cx, sy, cy, sz, cz) = (sx as f32, cx as f32, sy as f32, cy as f32, sz as f32, cz as f32);
    let rot: [f32; 9] = if yxz {
        [
            cy * cz + (sy * sx) * sz,
            (sy * sx) * cz - cy * sz,
            sy * cx,
            cx * sz,
            cx * cz,
            -sx,
            (cy * sx) * sz - sy * cz,
            sy * sz + (cy * sx) * cz,
            cy * cx,
        ]
    } else {
        [
            cy * cz,
            -(cy * sz),
            sy,
            cx * sz + (sx * sy) * cz,
            cx * cz - (sx * sy) * sz,
            -(sx * cy),
            sx * sz - (cx * sy) * cz,
            sx * cz + (cx * sy) * sz,
            cx * cy,
        ]
    };
    rot.map(|v| v as f64)
}

/// CFrames are float32 (like Roblox's), so a rotation is orthonormal only to
/// ~1e-7. The convex solvers need it exact: re-orthonormalize in float64
/// (Gram-Schmidt over the columns), which moves it by at most that much.
pub(crate) fn orthonormal_rotation(r: [f64; 9]) -> [f64; 9] {
    // Float32 noise on an axis-aligned rotation (sin(pi) is -8.7e-8): snap it
    // to zero so faces that are parallel stay exactly parallel for GJK.
    let r = r.map(|v| if v.abs() < 1e-6 { 0. } else { v });
    let col = |i: usize| [r[i], r[3 + i], r[6 + i]];
    let norm = |v: [f64; 3]| {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        if l > 0. && l.is_finite() { Some([v[0] / l, v[1] / l, v[2] / l]) } else { None }
    };
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let (Some(x), y0) = (norm(col(0)), col(1)) else { return r };
    let d = dot(x, y0);
    let Some(y) = norm([y0[0] - d * x[0], y0[1] - d * x[1], y0[2] - d * x[2]]) else { return r };
    let z = [x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0]];
    // Keep a reflection a reflection (validate_rotation decides about it).
    let z = if dot(z, col(2)) < 0. { [-z[0], -z[1], -z[2]] } else { z };
    [x[0], y[0], z[0], x[1], y[1], z[1], x[2], y[2], z[2]]
}

const MAX_COMPONENT: f64 = 1.0e9;
const MAX_SPEED: f64 = 1.0e4;
const MAX_FRAME_SECONDS: f64 = 5.0;
const MIN_STEP_SECONDS: f64 = 1.0e-4;
const MAX_STEP_SECONDS: f64 = 0.25;
const MAX_CATCH_UP_STEPS: usize = 256;
const STEP_EPSILON: f64 = 1.0e-12;

/// Convert a world displacement once the target's initial basis is known.
pub(crate) fn part_offset(r: &[f64; 9], d: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|j| (0..3).map(|i| r[i * 3 + j] * d[i]).sum())
}

/// Callers validate finite, bounded components first. Preserve analog strength
/// below one and cap diagonal/oversized input at the full horizontal speed.
pub(crate) fn horizontal_input(direction: [f64; 3]) -> [f64; 3] {
    let divisor = direction[0].hypot(direction[2]).max(1.0);
    [direction[0] / divisor, 0.0, direction[2] / divisor]
}

/// Aim from the current fixed-step position. Shorten only the final commanded
/// stride; contacts and moving floors still contribute their full displacement.
pub(crate) fn walk_steering(position: [f64; 3], goal: [f64; 3], stride: f64) -> [f64; 3] {
    let dx = goal[0] - position[0];
    let dz = goal[2] - position[2];
    let scale = dx.hypot(dz).max(stride);
    if scale > 1e-9 { [dx / scale, 0., dz / scale] } else { [0.; 3] }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vec3 {
    x: f64,
    y: f64,
    z: f64,
}

impl Vec3 {
    pub fn new(x: f64, y: f64, z: f64) -> Result<Self, MovementError> {
        if ![x, y, z].into_iter().all(valid_component) {
            return Err(MovementError::InvalidVector);
        }
        Ok(Self { x, y, z })
    }

    pub const fn zero() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        }
    }

    pub const fn components(self) -> [f64; 3] {
        [self.x, self.y, self.z]
    }

    pub fn horizontal_unit(self) -> Self {
        let length = self.x.hypot(self.z);
        if length == 0.0 {
            Self::zero()
        } else {
            Self {
                x: self.x / length,
                y: 0.0,
                z: self.z / length,
            }
        }
    }

    fn add_scaled(self, other: Self, scale: f64) -> Self {
        Self {
            x: self.x + other.x * scale,
            y: self.y + other.y * scale,
            z: self.z + other.z * scale,
        }
    }
}

fn valid_component(value: f64) -> bool {
    value.is_finite() && value.abs() <= MAX_COMPONENT
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MovementError {
    InvalidVector,
    InvalidSpeed,
    InvalidTimeStep,
    InvalidCatchUpLimit,
    InvalidFrameDuration,
}

impl fmt::Display for MovementError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidVector => "vector components must be finite and bounded",
            Self::InvalidSpeed => "walk speed must be finite and between 0 and 10000",
            Self::InvalidTimeStep => "fixed step must be between 0.0001 and 0.25 seconds",
            Self::InvalidCatchUpLimit => "catch-up step limit must be between 1 and 256",
            Self::InvalidFrameDuration => {
                "frame duration must be finite and between 0 and 5 seconds"
            }
        })
    }
}

impl std::error::Error for MovementError {}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AdvanceReport {
    pub position: Vec3,
    pub velocity: Vec3,
    pub steps: usize,
    pub simulated_seconds: f64,
    /// Whole fixed steps discarded after exceeding the catch-up limit.
    pub dropped_seconds: f64,
}

/// Integrates horizontal move intent with a fixed time step and bounded catch-up.
#[derive(Clone, Debug)]
pub struct MovementIntegrator {
    position: Vec3,
    direction: Vec3,
    walk_speed: f64,
    step_seconds: f64,
    max_catch_up_steps: usize,
    accumulator: f64,
}

impl MovementIntegrator {
    pub fn new(
        position: Vec3,
        walk_speed: f64,
        step_seconds: f64,
        max_catch_up_steps: usize,
    ) -> Result<Self, MovementError> {
        if !walk_speed.is_finite() || !(0.0..=MAX_SPEED).contains(&walk_speed) {
            return Err(MovementError::InvalidSpeed);
        }
        if !step_seconds.is_finite()
            || !(MIN_STEP_SECONDS..=MAX_STEP_SECONDS).contains(&step_seconds)
        {
            return Err(MovementError::InvalidTimeStep);
        }
        if !(1..=MAX_CATCH_UP_STEPS).contains(&max_catch_up_steps) {
            return Err(MovementError::InvalidCatchUpLimit);
        }
        Ok(Self {
            position,
            direction: Vec3::zero(),
            walk_speed,
            step_seconds,
            max_catch_up_steps,
            accumulator: 0.0,
        })
    }

    pub fn position(&self) -> Vec3 {
        self.position
    }

    pub fn velocity(&self) -> Vec3 {
        self.direction.with_scale(self.walk_speed)
    }

    pub fn set_direction(&mut self, direction: Vec3) {
        let [x, y, z] = horizontal_input(direction.components());
        self.direction = Vec3 { x, y, z };
    }

    pub fn stop(&mut self) {
        self.direction = Vec3::zero();
    }

    pub fn advance(&mut self, frame_seconds: f64) -> Result<AdvanceReport, MovementError> {
        if !frame_seconds.is_finite() || !(0.0..=MAX_FRAME_SECONDS).contains(&frame_seconds) {
            return Err(MovementError::InvalidFrameDuration);
        }

        self.accumulator += frame_seconds;
        let available = ((self.accumulator + STEP_EPSILON) / self.step_seconds).floor() as usize;
        let steps = available.min(self.max_catch_up_steps);
        let simulated_seconds = steps as f64 * self.step_seconds;
        let velocity = self.velocity();
        for _ in 0..steps {
            self.position = self.position.add_scaled(velocity, self.step_seconds);
        }
        self.accumulator = (self.accumulator - simulated_seconds).max(0.0);

        let mut dropped_seconds = 0.0;
        if self.accumulator + STEP_EPSILON >= self.step_seconds {
            let dropped_steps = ((self.accumulator + STEP_EPSILON) / self.step_seconds).floor();
            dropped_seconds = dropped_steps * self.step_seconds;
            self.accumulator = (self.accumulator - dropped_seconds).max(0.0);
        }

        Ok(AdvanceReport {
            position: self.position,
            velocity,
            steps,
            simulated_seconds,
            dropped_seconds,
        })
    }
}

impl Vec3 {
    fn with_scale(self, scale: f64) -> Self {
        Self {
            x: self.x * scale,
            y: self.y * scale,
            z: self.z * scale,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec3(x: f64, y: f64, z: f64) -> Vec3 {
        Vec3::new(x, y, z).unwrap()
    }

    fn integrator(speed: f64, step: f64, cap: usize) -> MovementIntegrator {
        MovementIntegrator::new(Vec3::zero(), speed, step, cap).unwrap()
    }

    #[test]
    fn fractional_input_preserves_strength_through_fixed_step_integration() {
        let mut movement = integrator(16.0, 0.01, 16);
        movement.set_direction(vec3(0.3, 100.0, -0.4));
        let velocity = movement.velocity().components();
        assert!((velocity[0] - 4.8).abs() < 1e-12);
        assert_eq!(velocity[1], 0.0);
        assert!((velocity[2] + 6.4).abs() < 1e-12);
        let report = movement.advance(0.1).unwrap();
        assert!((report.position.components()[0] - 0.48).abs() < 1e-12);
        assert!((report.position.components()[2] + 0.64).abs() < 1e-12);
        movement.set_direction(vec3(0.0, 100.0, 0.0));
        assert_eq!(movement.velocity(), Vec3::zero());
    }

    #[test]
    fn direction_is_horizontal_and_normalized() {
        let mut movement = integrator(16.0, 1.0 / 60.0, 8);
        movement.set_direction(vec3(3.0, 800.0, 4.0));
        let velocity = movement.velocity().components();
        assert!((velocity[0] - 9.6).abs() < 1e-12);
        assert_eq!(velocity[1], 0.0);
        assert!((velocity[2] - 12.8).abs() < 1e-12);
    }

    #[test]
    fn integration_uses_elapsed_fixed_steps() {
        let mut movement = integrator(10.0, 0.01, 16);
        movement.set_direction(vec3(0.0, 0.0, 1.0));
        let report = movement.advance(0.035).unwrap();
        assert_eq!(report.steps, 3);
        assert!((report.position.components()[2] - 0.3).abs() < 1e-12);
        assert!((report.simulated_seconds - 0.03).abs() < 1e-12);
    }

    #[test]
    fn bounded_catch_up_reports_discarded_whole_steps() {
        let mut movement = integrator(6.0, 0.01, 4);
        movement.set_direction(vec3(1.0, 0.0, 0.0));
        let report = movement.advance(0.105).unwrap();
        assert_eq!(report.steps, 4);
        assert!((report.simulated_seconds - 0.04).abs() < 1e-12);
        assert!((report.dropped_seconds - 0.06).abs() < 1e-12);
        assert!((report.position.components()[0] - 0.24).abs() < 1e-12);
    }

    #[test]
    fn substep_time_is_carried_to_the_next_advance() {
        let mut movement = integrator(2.0, 0.02, 8);
        movement.set_direction(vec3(0.0, 0.0, -1.0));
        assert_eq!(movement.advance(0.01).unwrap().steps, 0);
        let report = movement.advance(0.01).unwrap();
        assert_eq!(report.steps, 1);
        assert!((report.position.components()[2] + 0.04).abs() < 1e-12);
    }

    #[test]
    fn frame_partitioning_matches_when_no_catch_up_is_dropped() {
        let mut granular = integrator(7.5, 0.01, 64);
        let mut batched = integrator(7.5, 0.01, 64);
        let direction = vec3(1.0, 900.0, -2.0);
        granular.set_direction(direction);
        batched.set_direction(direction);
        for _ in 0..50 {
            granular.advance(0.01).unwrap();
        }
        batched.advance(0.5).unwrap();
        for (a, b) in granular
            .position()
            .components()
            .into_iter()
            .zip(batched.position().components())
        {
            assert!((a - b).abs() < 1e-10);
        }
    }

    #[test]
    fn stop_removes_velocity_without_resetting_position() {
        let mut movement = integrator(3.0, 0.01, 8);
        movement.set_direction(vec3(1.0, 0.0, 0.0));
        movement.advance(0.02).unwrap();
        let before = movement.position();
        movement.stop();
        assert_eq!(movement.velocity(), Vec3::zero());
        let report = movement.advance(0.02).unwrap();
        assert_eq!(report.position, before);
    }

    #[test]
    fn invalid_vectors_speeds_timestep_and_duration_are_rejected() {
        assert_eq!(
            Vec3::new(f64::NAN, 0.0, 0.0),
            Err(MovementError::InvalidVector)
        );
        assert_eq!(
            Vec3::new(MAX_COMPONENT * 2.0, 0.0, 0.0),
            Err(MovementError::InvalidVector)
        );
        assert!(matches!(
            MovementIntegrator::new(Vec3::zero(), f64::INFINITY, 0.01, 8),
            Err(MovementError::InvalidSpeed)
        ));
        assert!(matches!(
            MovementIntegrator::new(Vec3::zero(), 4.0, 0.0, 8),
            Err(MovementError::InvalidTimeStep)
        ));
        assert!(matches!(
            MovementIntegrator::new(Vec3::zero(), 4.0, 0.01, 0),
            Err(MovementError::InvalidCatchUpLimit)
        ));
        let mut movement = integrator(4.0, 0.01, 8);
        assert_eq!(
            movement.advance(f64::NAN),
            Err(MovementError::InvalidFrameDuration)
        );
        assert_eq!(
            movement.advance(MAX_FRAME_SECONDS + 1.0),
            Err(MovementError::InvalidFrameDuration)
        );
    }

    #[test]
    fn zero_horizontal_direction_stays_still_even_with_vertical_input() {
        let mut movement = integrator(10.0, 0.01, 8);
        movement.set_direction(vec3(0.0, 100.0, 0.0));
        assert_eq!(movement.velocity(), Vec3::zero());
        assert_eq!(movement.advance(0.1).unwrap().position, Vec3::zero());
    }
}
