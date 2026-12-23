//! The local character's Humanoid controller: floor sensing, walking, jumping,
//! climbing and the Humanoid state machine, against a [`CollisionWorld`].
//!
//! The model is Roblox's classic Humanoid:
//! - The root part and the body above it collide (a column of spheres around
//!   the root's vertical axis, up to the head). The legs do not: the Humanoid
//!   holds the root `HipHeight` (R6: the leg length) above the floor it finds with
//!   rays cast down from the root. So any ledge lower than the hip height is
//!   stepped onto, and anything taller stops the body.
//! - A floor counts only if its normal is within `MaxSlopeAngle` of up.
//! - While grounded the root follows the floor up at once (step-up) and down
//!   with gravity as long as the floor stays within [`GROUND_SNAP`] below the
//!   legs (stairs and ramps down keep Running).
//! - Horizontal velocity takes the move direction times WalkSpeed, on the
//!   ground and in the air (Roblox's Humanoid has full air control).
//! - States: Running, Jumping (until the body leaves its floor's range),
//!   Freefall, Landed (the touchdown step, then Running), Climbing (TrussParts),
//!   Seated, PlatformStanding, and states forced from outside (ChangeState,
//!   Dead, ...). Every change is logged in order (`take_transitions`) so none is
//!   lost between the simulation and Lua.
//!
//! The step is deterministic and only reads its inputs, so it can be replayed
//! (prediction/reconcile) from any saved [`Motion`].

use crate::collision_world::{CollisionWorld, Vec3};

pub(crate) const JUMPING: u8 = 3;
pub(crate) const SWIMMING: u8 = 4;
pub(crate) const FREEFALL: u8 = 5;
pub(crate) const LANDED: u8 = 7;
pub(crate) const RUNNING: u8 = 8;
pub(crate) const CLIMBING: u8 = 12;
pub(crate) const SEATED: u8 = 13;
pub(crate) const PLATFORM_STANDING: u8 = 14;

/// How far below the legs a floor still holds a grounded Humanoid (it then
/// follows the floor down instead of entering Freefall).
pub(crate) const GROUND_SNAP: f64 = 1.5;
/// Roundoff allowance for an airborne crossing. Ground snap only applies
/// after contact; a gap must not start conveyor transport or clear a fall.
pub(crate) const LAND_TOLERANCE: f64 = 1e-6;
/// Height of the head above the root part's top (R6: Head 1 stud on a
/// 2-stud Torso level with the root; R15's head top is ~1 stud above the root too).
pub(crate) const HEAD_ABOVE_ROOT: f64 = 1.0;
/// Climb speed as a fraction of WalkSpeed (Roblox: 0.7).
pub(crate) const CLIMB_SPEED_FACTOR: f64 = 0.7;
/// Velocity cap, as Rove's stepper had.
pub(crate) const TERMINAL_SPEED: f64 = 512.0;
/// Per-axis bound shared by motion, contact reporting and scene queries.
pub(crate) const AXIS_SPEED_LIMIT: f64 = TERMINAL_SPEED * 4.;
/// Roblox's default MaxSlopeAngle (degrees).
pub(crate) const DEFAULT_MAX_SLOPE_ANGLE: f64 = 89.0;

/// The character's collision dimensions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Dimensions {
    /// Root part half size (x, y, z), unrotated.
    pub root_half: Vec3,
    /// Distance from the root's bottom to the floor while standing
    /// (HipHeight; R6 adds the leg length).
    pub leg: f64,
}

/// The per-step settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Params {
    /// World-space horizontal velocity inherited at takeoff, until touchdown.
    pub launch_drift: [f64; 2],
    pub walk_speed: f64,
    pub gravity: f64,
    /// cos(MaxSlopeAngle): a floor whose normal's Y is below this is too steep.
    pub max_slope_cos: f64,
}

impl Params {
    pub(crate) fn new(walk_speed: f64, gravity: f64, max_slope_angle_degrees: f64) -> Self {
        let angle = if max_slope_angle_degrees.is_finite() { max_slope_angle_degrees.clamp(0.0, 89.9) } else { DEFAULT_MAX_SLOPE_ANGLE };
        Self { walk_speed, gravity, max_slope_cos: angle.to_radians().cos(), launch_drift: [0.; 2] }
    }
}

/// A line stores the driven axis; a plane stores the one free axis.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum MoverAxes {
    #[default]
    Full,
    Line(Vec3),
    Plane(Vec3),
}

impl MoverAxes {
    pub(crate) fn world_axes(enabled: [bool; 3]) -> Option<Self> {
        match enabled.iter().filter(|&&on| on).count() {
            0 => None,
            1 => Some(Self::Line(enabled.map(|on| if on { 1. } else { 0. }))),
            2 => Some(Self::Plane(enabled.map(|on| if on { 0. } else { 1. }))),
            _ => Some(Self::Full),
        }
    }

    pub(crate) fn vertical_line(self) -> bool {
        matches!(self, Self::Line([x, _, z]) if x == 0. && z == 0.)
    }

    /// A lift leaves both horizontal axes free; a horizontal line leaves one.
    pub(crate) fn free_launch_motion(self, drift: [f64; 2]) -> [f64; 2] {
        if self.vertical_line() { return drift; }
        if !self.vertical_free() || drift == [0.; 2] {
            return [0.; 2];
        }
        let [x, _, z] = self.apply([drift[0], 0., drift[1]], [0.; 3]);
        [x, z]
    }

    pub(crate) fn vertical_free(self) -> bool {
        match self {
            Self::Full => false,
            Self::Line(a) => a[1].abs() < 1e-7,
            Self::Plane(a) => a[0].hypot(a[2]) < 1e-7,
        }
    }

    // Apply only the horizontal part of the walk command that cannot
    // change the mover target. Steering must not inject vertical speed.
    fn steer(self, v: &mut Vec3, x: f64, z: f64) {
        let (dx, dz) = (x - v[0], z - v[2]);
        match self {
            Self::Line([a, _, b]) => {
                let length_sq = a*a + b*b;
                if length_sq < 1e-14 {
                    v[0] = x;
                    v[2] = z;
                } else {
                    let along = (a*dz - b*dx) / length_sq;
                    v[0] -= b * along;
                    v[2] += a * along;
                }
            }
            Self::Plane([a, y, b]) if y.abs() < 1e-7 => {
                let along = a*dx + b*dz;
                v[0] += a * along;
                v[2] += b * along;
            }
            _ => {}
        }
    }

    pub(crate) fn normalized(self) -> Option<Self> {
        let axis = match self {
            Self::Full => return Some(self),
            Self::Line(a) | Self::Plane(a) => a,
        };
        let length = axis[0].hypot(axis[1]).hypot(axis[2]);
        if !length.is_finite() || length < 1e-8 { return None; }
        let unit = axis.map(|x| x / length);
        Some(if matches!(self, Self::Line(_)) { Self::Line(unit) } else { Self::Plane(unit) })
    }

    pub(crate) fn apply(self, velocity: Vec3, target: Vec3) -> Vec3 {
        let (axis, base, other) = match self {
            Self::Full => return target,
            Self::Line(a) => (a, velocity, target),
            Self::Plane(a) => (a, target, velocity),
        };
        let amount: f64 = (0..3).map(|i| (other[i] - base[i]) * axis[i]).sum();
        std::array::from_fn(|i| base[i] + amount * axis[i])
    }
}

/// Acceleration budget in the drive's own coordinate frame. A null cap
/// is unlimited; zero disables the axis. Keep scalar commands wire-compatible.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub(crate) enum MoverLimit {
    Magnitude(f64),
    // First two directions share a plane drive's magnitude budget.
    PlaneAndLine { normal: Vec3, plane: f64, line: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")] line_gain: Option<f64> },
    Axes { basis: [Vec3; 3], caps: [Option<f64>; 3],
        #[serde(default, skip_serializing_if = "Option::is_none")] gains: Option<Vec3> },
}

impl MoverLimit {
    // Only an independent world-Y budget can be integrated as a scalar
    // ramp. A shared force cap or a tilted basis couples it to lateral motion.
    fn vertical_ramp_cap(self, axes: MoverAxes, dt: f64) -> Option<f64> {
        if !matches!(axes, MoverAxes::Full | MoverAxes::Plane([_, 0., _])) && !axes.vertical_line() {
            return None;
        }
        let vertical = |[x, _, z]: Vec3| x == 0. && z == 0.;
        let responsive = |gain: f64| gain == 0. || gain * dt >= 1.;
        match self {
            Self::Magnitude(cap) if axes.vertical_line() => Some(cap),
            Self::PlaneAndLine { normal, line, line_gain, .. }
                if vertical(normal) && line_gain.is_none_or(responsive) => line,
            Self::Axes { basis, caps, gains } => {
                let i = basis.into_iter().position(vertical)?;
                caps[i].filter(|_| gains.is_none_or(|g| responsive(g[i])))
            }
            _ => None,
        }
    }

    pub(crate) fn valid(self) -> bool {
        match self {
            Self::Magnitude(a) => a.is_finite() && a >= 0.,
            Self::PlaneAndLine { normal, plane, line, line_gain } => {
                line_gain.is_none_or(|g| g.is_finite() && g > 0.) &&
                (dot_axis(normal, normal) - 1.).abs() < 1e-4 && plane.is_finite() && plane >= 0.
                    && line.is_none_or(|a| a.is_finite() && a >= 0.)
            }
            Self::Axes { basis, caps, gains } => {
                gains.is_none_or(|g| g.iter().all(|x| x.is_finite() && *x >= 0.)) &&
                caps.iter().flatten().all(|a| a.is_finite() && *a >= 0.) &&
                basis.iter().enumerate().all(|(i, axis)| {
                    let norm = dot_axis(*axis, *axis);
                    (norm - 1.).abs() < 1e-4 &&
                        basis[..i].iter().all(|prev| dot_axis(*prev, *axis).abs() < 1e-4)
                })
            }
        }
    }

    pub(crate) fn drive(self, v: &mut Vec3, acceleration: &mut Vec3, driven: Vec3, free: Vec3, dt: f64) {
        let dv: Vec3 = std::array::from_fn(|i| driven[i] - v[i]);
        let da: Vec3 = std::array::from_fn(|i| free[i] - acceleration[i]);
        let impulse: Vec3 = std::array::from_fn(|i| dv[i] + da[i] * dt);
        // A saturated drive accelerates throughout the step. Applying even
        // part of it as an initial speed makes a weak lift leave the floor
        // before gravity has acted, and makes travel depend on step size.
        // When the target is reachable, solve |dv/t + da| = limit for
        // the ramp duration. Preserve both end speed and integrated distance
        // in the stepper's constant-acceleration representation.
        let factors = |amount: f64, limit: f64, speed_sq: f64, bias: f64, gravity_sq: f64| {
            if amount > limit * dt { return (0., Some(limit / amount), 0.); }
            if speed_sq == 0. || dt <= 0. { return (1., None, 0.); }
            let spare = limit*limit - gravity_sq;
            let root = (bias*bias + spare*speed_sq).max(0.).sqrt();
            let time = if bias < 0. {
                speed_sq / (root - bias)
            } else if spare > 0. {
                (bias + root) / spare
            } else {
                dt
            };
            let fraction = (time/dt).clamp(0., 1.);
            (1.-fraction, None, fraction/dt)
        };
        let vector = |delta: Vec3, compensation: Vec3, required: Vec3, limit: f64| {
            // If the drive can sustain the target, compensate gravity for
            // the entire ramp, not just for the current integration step.
            if dot_axis(required, required) > (limit * dt).powi(2) {
                if let Some(time) = ramp_time(delta, compensation, limit).filter(|&t| t > dt) {
                    return (0., None, 1. / time);
                }
            }
            factors(required[0].hypot(required[1]).hypot(required[2]), limit,
                dot_axis(delta, delta), dot_axis(delta, compensation), dot_axis(compensation, compensation))
        };
        let scalar = |delta: f64, compensation: f64, required: f64, cap: Option<f64>, gain: f64| {
            // BodyVelocity.P / mass scales the error after external forces.
            // A zero entry denotes a modern axis with no proportional gain.
            if gain > 0. && gain * dt < 1. {
                let rate = cap.map_or(gain, |a| gain.min(a / required.abs()));
                return (0., Some(rate), 0.);
            }
            cap.map_or((1.,None,0.), |limit| factors(required.abs(),limit,
                delta*delta,delta*compensation,compensation*compensation))
        };
        match self {
            Self::Magnitude(limit) => {
                let (s, rate, ramp) = vector(dv, da, impulse, limit);
                for i in 0..3 {
                    v[i] += dv[i] * s;
                    acceleration[i] += rate.map_or_else(|| da[i] + dv[i]*ramp, |r| impulse[i]*r);
                }
            }
            Self::PlaneAndLine { normal, plane, line, line_gain } => {
                let along = dot_axis(impulse, normal);
                let planar: Vec3 = std::array::from_fn(|i| impulse[i] - normal[i]*along);
                let dl = dot_axis(dv, normal);
                let gl = dot_axis(da, normal);
                let dp = std::array::from_fn(|i| dv[i] - normal[i]*dl);
                let gp = std::array::from_fn(|i| da[i] - normal[i]*gl);
                let (p, pr, pt) = vector(dp, gp, planar, plane);
                let (l, lr, lt) = scalar(dl, gl, along, line, line_gain.unwrap_or_default());
                let a_line = lr.map_or_else(|| gl + dl*lt, |r| along*r);
                for i in 0..3 {
                    v[i] += p*dp[i] + normal[i]*dl*l;
                    let a_plane = pr.map_or_else(|| gp[i] + dp[i]*pt, |r| planar[i]*r);
                    acceleration[i] += a_plane + normal[i]*a_line;
                }
            }
            Self::Axes { basis, caps, gains } => {
                for ((axis, cap), gain) in basis.into_iter().zip(caps).zip(gains.unwrap_or_default()) {
                    if cap == Some(0.) { continue; }
                    let amount = dot_axis(impulse, axis);
                    let delta = dot_axis(dv, axis);
                    let compensation = dot_axis(da, axis);
                    let (s, rate, ramp) = scalar(delta, compensation, amount, cap, gain);
                    let velocity = delta * s;
                    let gravity = rate.map_or_else(|| compensation + delta*ramp, |r| amount*r);
                    for i in 0..3 {
                        v[i] += axis[i] * velocity;
                        acceleration[i] += axis[i] * gravity;
                    }
                }
            }
        }
    }
}

pub(crate) fn ramp_time(delta: Vec3, bias: Vec3, limit: f64) -> Option<f64> {
    let spare = limit * limit - dot_axis(bias, bias);
    if spare <= 0. { return None; }
    let cross = dot_axis(delta, bias);
    let dist = dot_axis(delta, delta);
    let root = (cross * cross + spare * dist).sqrt();
    Some(if cross < 0. { dist / (root - cross) } else { (cross + root) / spare })
}

fn dot_axis(a: Vec3, b: Vec3) -> f64 {
    a[0]*b[0] + a[1]*b[1] + a[2]*b[2]
}

/// What drives one step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Input {
    /// Horizontal move direction, length <= 1.
    pub move_dir: Vec3,
    /// Whether the move input may move the body (not Seated / PlatformStand).
    pub may_walk: bool,
    /// A state held from outside (ChangeState, received state, Sit,
    /// PlatformStand, Dead ...). The controller keeps it and only moves the body.
    pub forced: Option<u8>,
    /// A velocity set by a body mover, restricted to its driven axes.
    pub mover_velocity: Option<Vec3>,
    pub mover_axes: MoverAxes,
    pub mover_max_accel: Option<MoverLimit>,
    /// Flying: no gravity.
    pub no_gravity: bool,
    /// Physics state / velocity written by a script: keep the velocity this step.
    pub keep_velocity: bool,
    /// Horizontal facing (unit x, z) of the root, for climbing.
    pub facing: [f64; 2],
    /// A level floor known from elsewhere (server-authority prediction: the
    /// height and x, z where the server last stood the character, and the
    /// half width it covers). It counts like any other floor under the root.
    pub floor_hint: Option<(f64, [f64; 2], f64)>,
}

pub(crate) fn inside_floor_hint(x: f64, z: f64, center: [f64; 2], half: f64) -> bool {
    (x - center[0]).abs() <= half && (z - center[1]).abs() <= half
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Floor {
    pub height: f64,
    pub normal: Vec3,
    pub collider: u32,
    // Zero is the center ray; 1..=4 index floor_corners.
    probe: u8,
}

impl Floor {
    pub(crate) fn support_point(self, position: Vec3, root_half: Vec3) -> Vec3 {
        Self::probe_point(self.probe, position, root_half, self.height)
    }

    pub(crate) fn probe_point(probe: u8, position: Vec3, root_half: Vec3, height: f64) -> Vec3 {
        let (dx, dz) = match probe {
            0 => (0., 0.),
            i => floor_corners(root_half)[i as usize - 1],
        };
        [position[0] + dx, height, position[2] + dz]
    }

    fn touchdown_time(self, height: f64, dims: &Dimensions, vy: f64, end_vy: f64, dt: f64) -> f64 {
        // Invert the trapezoidal fall, including the controller's speed cap.
        let y = self.height + dims.leg + dims.root_half[1];
        let distance = (height - y).max(0.);
        let down = -vy;
        let accel = (vy - end_vy) / dt;
        let speed = (down * down + 2. * accel * distance).max(0.).sqrt();
        if distance == 0. { 0. } else if down + speed > 0. {
            (2. * distance / (down + speed)).min(dt)
        } else {
            dt // Within landing tolerance without a downward crossing.
        }
    }

    fn touchdown(self, origin: Vec3, dims: &Dimensions, mut velocity: Vec3, end_vy: f64, dt: f64) -> BodyContact {
        let y = self.height + dims.leg + dims.root_half[1];
        let elapsed = self.touchdown_time(origin[1], dims, velocity[1], end_vy, dt);
        let fraction = elapsed / dt;
        // The falling foot probes follow capped horizontal motion, not
        // the raw mover command. Preserve their path for corner hits too.
        for axis in [0, 2] {
            velocity[axis] = velocity[axis].clamp(-AXIS_SPEED_LIMIT, AXIS_SPEED_LIMIT);
        }
        velocity[1] += (end_vy - velocity[1]) * fraction;
        let position = [origin[0] + velocity[0] * elapsed, y, origin[2] + velocity[2] * elapsed];
        BodyContact {
            point: self.support_point(position, dims.root_half),
            normal: self.normal, velocity, fraction, position,
        }
    }
}

/// The controller's own state; `Clone` so a predictor can save and replay it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Motion {
    pub position: Vec3,
    pub velocity: Vec3,
    pub state: u8,
    pub(crate) state_enabled: u32,
    pub grounded: bool,
    pub floor: Option<Floor>,
    // Horizontal approach at contact, independent of avatar turn lag.
    pub(crate) grip: Option<[f64; 2]>,
    /// Ground contacts (touchdowns and supported steps) in the last call.
    pub contacts: usize,
    transitions: Vec<(u8, f32)>,
    /// The body is sliding on a surface too steep to stand on: the Humanoid's
    /// walk control does not hold it there.
    pub(crate) sliding: bool,
    // Only the first received pose can be waiting for its initial floor
    // sample. Ordinary freefall must not get the same extra reach.
    settling: bool,
}

const MAX_TRANSITIONS: usize = 64;

pub(crate) struct BodyContact {
    pub point: Vec3,
    pub normal: Vec3,
    pub position: Vec3,
    pub velocity: Vec3,
    pub fraction: f64,
}

impl BodyContact {
    /// Remove only the inherited speed actually stopped by a wall. Steering
    /// away can already be cancelling part of the launch contribution.
    pub(crate) fn clip_launch(&self, drift: &mut [f64; 2]) {
        let [x, y, z] = self.normal;
        if y.abs() >= 0.3 || *drift == [0.; 2] { return; }
        let into = self.velocity[0] * x + self.velocity[2] * z;
        let inherited = drift[0] * x + drift[1] * z;
        if into < 0. && inherited < 0. {
            let removed = into.max(inherited) / (x * x + z * z);
            drift[0] -= removed * x;
            drift[1] -= removed * z;
        }
    }
}

impl Motion {
    pub(crate) fn new(position: Vec3, velocity: Vec3, grounded: bool) -> Self {
        Self {
            position,
            velocity,
            state: if grounded { RUNNING } else { FREEFALL },
            state_enabled: u32::MAX,
            grounded,
            floor: None,
            grip: None,
            contacts: 0,
            transitions: Vec::new(),
            sliding: false,
            settling: !grounded,
        }
    }

    // A jump without a floor enters Freefall immediately. Keep the
    // takeoff immersion threshold while rising through the surface.
    pub(crate) fn water_state(&self) -> i32 {
        if self.state == FREEFALL && self.velocity[1] > 0. {
            JUMPING.into()
        } else { self.state.into() }
    }

    pub(crate) fn allows_state(&self, state: u8) -> bool {
        state < u32::BITS as u8 && self.state_enabled & (1 << state) != 0
    }

    pub(crate) fn set_state(&mut self, state: u8) {
        // Contact and gravity still resolve when a state is disabled. A
        // skipped landing goes directly to the normal ground state.
        let state = if state == LANDED && !self.allows_state(LANDED) { RUNNING } else { state };
        if !self.allows_state(state) {
            return;
        }
        if self.state != state {
            if state != CLIMBING { self.grip = None; }
            self.state = state;
            if self.transitions.len() >= MAX_TRANSITIONS {
                self.transitions.remove(0);
            }
            self.transitions.push((state, 0.));
        }
    }

    /// Entry speeds are sampled after collision resolution, before later
    /// substeps can replace the velocity with another gait's speed.
    pub(crate) fn transitions(&self) -> &[(u8, f32)] {
        &self.transitions
    }

    pub(crate) fn record_entry_speed(&mut self, speed: f64) {
        if let Some((_, value)) = self.transitions.last_mut() {
            *value = speed as f32;
        }
    }

    pub(crate) fn drain_transitions(&mut self) -> std::vec::Drain<'_, (u8, f32)> {
        self.transitions.drain(..)
    }

    #[cfg(test)]
    pub(crate) fn take_transitions(&mut self) -> Vec<u8> {
        self.transitions.drain(..).map(|(state, _)| state).collect()
    }

    pub(crate) fn takeoff_support(&self, world: &CollisionWorld, dims: &Dimensions, params: &Params, scratch: &mut Vec<u32>) -> Option<Floor> {
        // Neither downhill following nor spawn settling can close a gap
        // without downward acceleration.
        let gap = if params.gravity <= 0. { LAND_TOLERANCE }
            else if self.grounded { GROUND_SNAP }
            else if self.settling { 2.5 } else { LAND_TOLERANCE };
        if !self.grounded && self.velocity[1] > 0.0 { return None; }
        probe_floor(world, self.position, dims, params, dims.leg + gap, scratch)
            .filter(|f| {
                let feet = self.position[1] - dims.root_half[1] - dims.leg;
                // Downhill motion lags the sampled surface. Compare
                // with its last height, not just the moving feet.
                let reference = self.floor.filter(|old| self.grounded && old.collider != u32::MAX)
                    .map_or(feet, |old| feet.min(old.height));
                f.height <= feet + 0.25
                    && (!self.grounded || f.height >= reference - 0.2)
            })
    }

    /// Jump at `speed` if the Humanoid can (standing, landed, climbing, seated,
    /// or settling onto a floor within 2.5 studs at spawn):
    /// the take-off velocity applies at once and the state becomes Jumping.
    #[cfg(test)]
    pub(crate) fn request_jump(&mut self, world: &CollisionWorld, dims: &Dimensions, params: &Params, speed: f64, scratch: &mut Vec<u32>) -> bool {
        let support = self.takeoff_support(world, dims, params, scratch);
        self.jump_from_support(support, speed)
    }

    pub(crate) fn jump_from_support(&mut self, support: Option<Floor>, speed: f64) -> bool {
        if !self.allows_state(JUMPING) { return false; }
        let can = match self.state {
            CLIMBING | SEATED | SWIMMING => true,
            RUNNING | LANDED | FREEFALL => {
                // Trust a received grounded pose before its first sample.
                // A sampled contact, however, belongs to the previous step:
                // the supporting surface may have moved or streamed out.
                if self.grounded && self.floor.is_none() {
                    true
                } else {
                    let supported = support.is_some();
                    if !supported {
                        self.grounded = false;
                        self.floor = None;
                    }
                    supported
                }
            }
            _ => false,
        };
        if can {
            self.jump(speed);
        }
        can
    }

    /// Take off at `speed` now (the caller decided the Humanoid may jump).
    pub(crate) fn jump(&mut self, speed: f64) {
        if !self.allows_state(JUMPING) { return; }
        self.settling = false;
        self.velocity[1] = speed;
        self.grounded = false;
        self.floor = None;
        self.set_state(JUMPING);
    }

    pub(crate) fn clear_floor_after_pivot(&mut self) {
        self.grip = None;
        self.settling = false;
        self.floor = None;
        self.grounded = false;
        self.sliding = false;
    }

    /// One fixed step of `dt` seconds.
    #[cfg(test)]
    pub(crate) fn step(&mut self, world: &CollisionWorld, dims: &Dimensions, params: &Params, input: &Input, dt: f64, scratch: &mut Vec<u32>) {
        let _ = self.step_with_contacts(world, dims, params, input, dt, scratch, true, false, |_| ([0.; 3], 0., [0.; 2]), |_,_| {});
    }

    /// Local simulation reports touches to scripts. Prediction needs only
    /// the motion, so it supplies a no-op instead of storing a contact list.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn step_with_contacts(
        &mut self, world: &CollisionWorld, dims: &Dimensions, params: &Params,
        input: &Input, dt: f64, scratch: &mut Vec<u32>, can_climb: bool, report_landing: bool,
        mut support_velocity: impl FnMut(Option<Floor>) -> (Vec3, f64, [f64; 2]), mut touch: impl FnMut(u32, Option<BodyContact>),
    ) -> Option<BodyContact> {
        // A rejected state must not suppress normal movement transitions.
        let requested = input.forced.filter(|&state| self.allows_state(state));
        if let Some(state) = requested {
            self.set_state(state);
        }
        self.settling = false;
        let forced = requested.is_some();
        let mut acceleration = [0., if input.no_gravity { 0. } else { -params.gravity }, 0.];
        let mut v = self.velocity;
        let mut independent_lift = false;
        let mut rising_cap = None;
        if let Some(target) = input.mover_velocity {
            let driven = input.mover_axes.apply(v, target);
            let free = input.mover_axes.apply(acceleration, [0.; 3]);
            if let Some(limit) = input.mover_max_accel {
                limit.drive(&mut v, &mut acceleration, driven, free, dt);
                // The equivalent full-step ramp preserves displacement but
                // shifts impact times. Retain the actual acceleration until
                // the lift reaches its target, then coast for the rest.
                if let Some(cap) = limit.vertical_ramp_cap(input.mover_axes, dt)
                    .filter(|_| target[1] > self.velocity[1].max(0.) && target[1] <= AXIS_SPEED_LIMIT)
                {
                    let rate = cap + if input.no_gravity { 0. } else { -params.gravity };
                    independent_lift = rate > 0.;
                    if rate * dt > target[1] - self.velocity[1] {
                        v[1] = self.velocity[1];
                        acceleration[1] = rate;
                        if v[1] >= 0. { rising_cap = Some(target[1]); }
                    }
                }
            } else {
                v = driven;
                acceleration = free;
            }
        }
        let gravity = -acceleration[1];
        let lifting = (input.mover_velocity.is_some() || gravity < 0.)
            && (v[1] > 1e-6 || v[1] - gravity*dt > 1e-6);
        let was_grounded = self.grounded && !lifting;
        let speed_limit = AXIS_SPEED_LIMIT;
        v[1] = v[1].clamp(-speed_limit, speed_limit);

        // Probe exactly as far as the airborne integrator will move, including
        // this frame's mover command, acceleration and terminal speed.
        let end_vy = if !input.keep_velocity || gravity != 0.0 {
            (v[1] - gravity * dt).max(-TERMINAL_SPEED)
        } else {
            v[1]
        };
        // A lift may arrest a fall and rise again in one step. Cast feet
        // only to the minimum height, where the downward path ends.
        let reversing = lifting && v[1] < 0. && end_vy > 0.;
        let fall_dt = if reversing { dt * (-v[1] / (end_vy - v[1])) } else { dt };
        let fall_end = if reversing { 0. } else { end_vy };
        let fall = (-(v[1] + fall_end) * 0.5 * fall_dt).max(0.0);

        // Floor under the root.
        let rising = (v[1] > 1e-6 || (lifting && v[1] >= 0.)) && !was_grounded;
        let support_at = |pos: Vec3, reach: f64, scratch: &mut Vec<u32>| {
            let floor = probe_floor(world, pos, dims, params, reach, scratch);
            if let Some((top, xz, half)) = input.floor_hint {
                let inside = inside_floor_hint(pos[0], pos[2], xz, half);
                // This is a one-sided prediction surface, not solid geometry.
                // A small server pose correction is handled before integration.
                let bottom = pos[1] - dims.root_half[1];
                let reachable = top <= bottom - dims.leg + LAND_TOLERANCE && bottom - top <= reach;
                if top.is_finite() && inside && reachable && floor.is_none_or(|f| top > f.height) {
                    return Some(Floor { height: top, normal: [0., 1., 0.], collider: u32::MAX, probe: 0 });
                }
            }
            floor
        };
        let bottom = self.position[1] - dims.root_half[1];
        // A grounded flag describes the previous step. If the footprint
        // has cleared the edge, cast the full fall (including lateral
        // transport) instead of limiting this step to stair snap distance.
        let support = if was_grounded {
            // Stair following needs downward acceleration. Without it a
            // lower belt could carry a hovering rider indefinitely. Let
            // the falling cast handle any remaining downward velocity.
            let snap = if gravity > 0. { GROUND_SNAP } else { LAND_TOLERANCE };
            support_at(self.position, dims.leg + snap, scratch)
        } else { None };
        let was_grounded = support.is_some();

        // Climbing: a truss in front of the body, pushed toward.
        // An upward jump should clear the ladder even if the player is
        // still holding forward. Climbing itself has positive Y velocity.
        let jumping_away = rising && matches!(self.state, JUMPING | FREEFALL);
        let climb = (can_climb && self.allows_state(CLIMBING) && !forced && !jumping_away && input.mover_velocity.is_none())
            .then(|| truss_ahead(world, self.position, dims, input, self.state == CLIMBING, scratch))
            .flatten();

        // Horizontal control.
        let vertical_line = input.mover_velocity.is_some() && input.mover_axes.vertical_line();
        let mut steering = None;
        if !input.keep_velocity && !self.sliding {
            let speed = if input.may_walk { params.walk_speed } else { 0.0 };
            let walk = matches!(self.state, RUNNING | LANDED | JUMPING | FREEFALL | CLIMBING | SWIMMING | SEATED | PLATFORM_STANDING)
                || !forced;
            if walk && input.mover_velocity.is_none() {
                v[0] = input.move_dir[0] * speed;
                v[2] = input.move_dir[2] * speed;
            } else if walk && input.may_walk
                && (was_grounded || input.move_dir[0] != 0. || input.move_dir[2] != 0.)
            {
                input.mover_axes.steer(&mut v, input.move_dir[0] * speed, input.move_dir[2] * speed);
                steering = Some([input.move_dir[0] * speed, input.move_dir[2] * speed]);
            }
        }

        // Include inherited velocity in the falling foot cast and side sweep,
        // not just the endpoint. A landing replaces it partway through dt.
        let partial_ride = input.mover_velocity.is_some()
            && matches!(input.mover_axes, MoverAxes::Line(_))
            && input.mover_axes.vertical_free();
        let mut launch = [0.; 2];
        if !was_grounded && climb.is_none() && !input.keep_velocity && !self.sliding {
            if input.mover_velocity.is_none() || vertical_line {
                launch = params.launch_drift;
                // An idle lift already carries the incoming world velocity.
                // Still track its inherited part for removal at touchdown.
                if !vertical_line || steering.is_some() {
                    v[0] += launch[0];
                    v[2] += launch[1];
                }
            } else if partial_ride && (steering.is_some() || self.state == JUMPING) {
                // Set the free component absolutely: on takeoff the old
                // platform speed may already be present in the body.
                let [x, z] = params.launch_drift;
                let [sx, sz] = steering.unwrap_or_default();
                input.mover_axes.steer(&mut v, sx + x, sz + z);
            }
        }
        // Tilted constraints project some gravity horizontally. Use the same
        // mean velocity for the foot cast, wall probe and integrated endpoint.
        // Keep the other half of the velocity change for the final tangent.
        let mut lateral_half = [0.; 2];
        if acceleration[0] != 0. || acceleration[2] != 0. {
            let elapsed = if input.mover_max_accel.is_none() && gravity > 0. {
                ((v[1] - end_vy) / gravity).clamp(0., dt)
            } else { dt };
            for (i, axis) in [0, 2].into_iter().enumerate() {
                let initial = v[axis].clamp(-speed_limit, speed_limit);
                let end = (initial + acceleration[axis] * elapsed).clamp(-speed_limit, speed_limit);
                lateral_half[i] = (end - initial) * 0.5;
                v[axis] = initial + lateral_half[i];
            }
        }
        let floor_along = |origin: Vec3, v: Vec3, end_vy: f64, dt: f64, fall: f64, reach: f64,
                           falling: bool, scratch: &mut Vec<u32>| {
            let feet = origin[1] - dims.root_half[1] - dims.leg;
            let diagonal = falling && (v[0] != 0. || v[2] != 0.);
            // Skip the footprint rays entirely when falling through empty air.
            let empty = if diagonal && input.floor_hint.is_none() {
                let [x, y, z] = origin;
                let dx = v[0].clamp(-speed_limit, speed_limit) * dt;
                let dz = v[2].clamp(-speed_limit, speed_limit) * dt;
                world.query([x + dx.min(0.) - dims.root_half[0], feet - fall - LAND_TOLERANCE, z + dz.min(0.) - dims.root_half[2]],
                            [x + dx.max(0.) + dims.root_half[0], y, z + dz.max(0.) + dims.root_half[2]], scratch);
                scratch.is_empty()
            } else { false };
            let mut floor = if empty { None } else { support_at(origin, reach, scratch) };
            if falling && !empty && floor.is_none_or(|f| f.height < feet)
                && (diagonal || floor.is_some_and(|f| f.probe == 0 && (world.len() > 1 || input.floor_hint.is_some()))) {
                let dx = v[0].clamp(-speed_limit, speed_limit) * dt;
                let dz = v[2].clamp(-speed_limit, speed_limit) * dt;
                let [x, y, z] = origin;
                let linear = [dx, v[1] * dt, dz];
                let bend = (end_vy - v[1]) * dt * 0.5;
                let cast = |ox: f64, oz: f64, probe: u8, scratch: &mut Vec<u32>| {
                    world.falling_foot([x + ox, feet, z + oz], linear, bend, params.max_slope_cos, scratch)
                        .map(|(_, hit)| Floor { height: hit.position[1], normal: hit.normal, collider: hit.collider, probe })
                };
                if diagonal {
                    floor = cast(0., 0., 0, scratch);
                }
                // The center remains authoritative on a single continuous
                // slope. A separate raised lip can intercept a corner sooner.
                let center = floor;
                let check_corners = center.is_none_or(|f| {
                    if world.len() == 1 && f.collider != u32::MAX { return false; }
                    let (hx, hz) = floor_corners(dims.root_half)[0];
                    world.query(
                        [x + dx.min(0.) - hx, f.height, z + dz.min(0.) - hz],
                        [x + dx.max(0.) + hx, feet, z + dz.max(0.) + hz],
                        scratch,
                    );
                    scratch.iter().any(|&i| i != f.collider && world.collider(i).maximum[1] > f.height + 1e-7)
                });
                if check_corners {
                    for (i, (ox, oz)) in floor_corners(dims.root_half).into_iter().enumerate() {
                        if let Some(hit) = cast(ox, oz, i as u8 + 1, scratch) {
                            if center.is_some_and(|f| f.collider == hit.collider)
                                || floor.is_some_and(|f| hit.height <= f.height + 1e-7) {
                                continue;
                            }
                            let t = hit.touchdown_time(y, dims, v[1], end_vy, dt) / dt;
                            if !world.point_inside([x + dx*t + ox, y + hit.height - feet, z + dz*t + oz], scratch) {
                                floor = Some(hit);
                            }
                        }
                    }
                }
                // A hinted floor has no collider. Check it at its own crossing.
                if let Some((height, center, half)) = input.floor_hint {
                    let hint = Floor { height, normal: [0.,1.,0.], collider: u32::MAX, probe: 0 };
                    if height <= feet && height >= feet - fall - LAND_TOLERANCE && floor.is_none_or(|f| height > f.height) {
                        let t = hint.touchdown_time(y, dims, v[1], end_vy, dt) / dt;
                        if inside_floor_hint(x + dx*t, z + dz*t, center, half) {
                            floor = Some(hint);
                        }
                    }
                }
                if floor.is_none() {
                    floor = support_at([x + dx, y - fall, z + dz], dims.leg + LAND_TOLERANCE, scratch)
                        .filter(|f| f.height <= feet - fall + 1e-7);
                }
            }
            floor
        };
        let mut floor = if was_grounded || rising { support } else {
            floor_along(self.position, v, fall_end, fall_dt, fall,
                dims.leg + LAND_TOLERANCE + fall, fall > 0., scratch)
        };
        // The foot cast assumes uninterrupted horizontal travel. Before
        // committing to a fast landing, check for walls that divert it.
        // Recast from each impact with the remaining tangent and fall time.
        let diverted_floor = |mut origin: Vec3, velocity: Vec3, end_vy: f64, mut remaining: f64,
                              mut floor: Option<Floor>, scratch: &mut Vec<u32>| {
            let mut flight_probe = None;
            let mut path = velocity.map(|s| s.clamp(-speed_limit, speed_limit));
            for _ in 0..MAX_SIDE_HITS {
                let (until, height) = match floor {
                    Some(f) => (f.touchdown_time(origin[1], dims, path[1], end_vy, remaining),
                        f.height + dims.leg + dims.root_half[1]),
                    None => (remaining, origin[1] + (path[1] + end_vy) * 0.5 * remaining),
                };
                let lateral_sq = (path[0] * path[0] + path[2] * path[2]) * until * until;
                if !needs_side_sweep(lateral_sq, height - origin[1], body_radius(dims)) {
                    break;
                }
                let target = [origin[0] + path[0] * until, height, origin[2] + path[2] * until];
                let bend = 0.5 * (end_vy - path[1]) * until * (until / remaining);
                let result = first_side_hit(world, origin, target, path, dims, scratch, bend);
                let result = if flight_probe.is_none() {
                    &flight_probe.insert(FlightProbe { start: origin, end: target, bend, hit: result }).hit
                } else {
                    &result
                };
                let Some((_, hit)) = result else { break };
                let elapsed = until * hit.fraction;
                let vy = path[1] + (end_vy - path[1]) * (elapsed / remaining);
                origin[1] += (path[1] + vy) * 0.5 * elapsed;
                path[1] = vy;
                let n = hit.normal;
                let into = (path[0] * n[0] + path[2] * n[2]) / (n[0] * n[0] + n[2] * n[2]);
                for axis in [0, 2] {
                    origin[axis] = hit.position[axis] + n[axis] * 1e-6;
                    path[axis] -= into * n[axis];
                }
                remaining -= elapsed;
                if remaining <= 1e-10 { break; }
                let drop = -(path[1] + end_vy) * 0.5 * remaining;
                floor = floor_along(origin, path, end_vy, remaining, drop,
                    dims.leg + LAND_TOLERANCE + drop, true, scratch);
            }
            (floor, flight_probe)
        };
        let mut flight_probe = None;
        let multiple_surfaces = world.len() > 1 || input.floor_hint.is_some();
        if !was_grounded && fall > 0. && fall_dt > 0. && multiple_surfaces {
            (floor, flight_probe) = diverted_floor(self.position, v, fall_end, fall_dt, floor, scratch);
        }
        // If the floor interrupts braking, the downward speed is lost
        // immediately. The drive still lifts for the rest of the frame.
        let mut lift_start = None;
        let mut end_vy = end_vy;
        // A positive lift can still be braking at the end of the free
        // trajectory. Floor contact cancels the downward speed earlier.
        // A hover or downward target must not rebound from braking alone.
        let interrupted = floor.is_some() && gravity < 0. && v[1] < 0.
            && input.mover_velocity.is_none_or(|target| (vertical_line || independent_lift) && target[1] > 0.);
        let lift_initial = if let Some(cap) = rising_cap {
            end_vy = cap;
            lift_start = Some((0., self.position, v[1], cap));
            v[1]
        } else { 0. };
        if (reversing || interrupted) && dt > 0. {
            let (fraction, position, impact_speed) = if let Some(surface) = floor.take() {
                let contact = surface.touchdown(self.position, dims, v, end_vy, dt);
                let result = (contact.fraction, contact.position, contact.velocity[1]);
                if surface.collider != u32::MAX {
                    touch(surface.collider, Some(contact));
                }
                self.contacts += 1;
                result
            } else {
                let mut low = self.position;
                low[1] -= fall;
                for axis in [0, 2] {
                    low[axis] += v[axis].clamp(-speed_limit, speed_limit) * fall_dt;
                }
                (fall_dt / dt, low, 0.)
            };
            end_vy = (-gravity * dt * (1. - fraction)).min(speed_limit);
            if vertical_line || independent_lift {
                if let Some(target) = input.mover_velocity.filter(|target| target[1] > 0.) {
                    end_vy = end_vy.min(target[1]);
                }
            }
            lift_start = Some((fraction, position, impact_speed, end_vy));
        }
        let mut grounded = false;
        let mut target_y = None;
        // Vertical speed at the start of an airborne step (exact ballistic move).
        let mut airborne_vy = None;
        if let Some(floor) = floor {
            let gap = bottom - (floor.height + dims.leg);
            // Airborne: touch down when this step's fall reaches the floor.
            let gap = if was_grounded { gap } else { gap - fall };
            let limit = if was_grounded { GROUND_SNAP } else { LAND_TOLERANCE };
            if gap <= limit && (was_grounded || v[1] <= 1e-6) {
                grounded = true;
                target_y = Some(floor.height + dims.leg + dims.root_half[1]);
            }
        }

        // Climbing down onto a floor ends the climb.
        let mut landing = None;
        let mut return_fraction = None;
        let incoming_y = v[1];
        let climb = climb.filter(|n| !(grounded && -(input.move_dir[0] * n[0] + input.move_dir[2] * n[2]) <= 0.0));
        if let Some(climb_normal) = climb {
            if self.state != CLIMBING {
                let [x, _, z] = input.move_dir;
                let len = x.hypot(z);
                self.grip = Some(if len > 1e-3 { [x/len, z/len] } else { input.facing });
            }
            // Up the truss at 0.7 WalkSpeed while pushing toward it, down while
            // pulling away; it hangs on without input.
            let toward = -(input.move_dir[0] * climb_normal[0] + input.move_dir[2] * climb_normal[2]);
            v[1] = if input.may_walk { toward * params.walk_speed * CLIMB_SPEED_FACTOR } else { 0.0 };
            // It stays on the truss: no motion to or from it, only along it.
            let along = v[0] * climb_normal[0] + v[2] * climb_normal[2];
            v[0] -= along * climb_normal[0];
            v[2] -= along * climb_normal[2];
            if !forced {
                self.set_state(CLIMBING);
            }
            grounded = false;
            target_y = None;
        } else if grounded {
            if report_landing && !was_grounded && dt > 0. {
                landing = floor.map(|f| f.touchdown(self.position, dims, v, end_vy, dt));
            }
            if input.mover_velocity.is_none() || input.mover_axes.vertical_free() || vertical_line {
                v[1] = 0.0;
                if !forced {
                    if self.state == FREEFALL || self.state == JUMPING {
                        self.set_state(LANDED);
                    } else if self.state != RUNNING {
                        self.set_state(RUNNING);
                    }
                }
            }
        } else {
            airborne_vy = Some(v[1]);
            v[1] = end_vy;
            if !forced {
                // Jumping lasts until the body rises out of its floor's range
                // (~30 ms at JumpPower 50): real clients' Jumping and Freefall
                // reach the server in the same packet (NDS, 2 Dec 2026: median
                // 1 ms apart, 90% within 74 ms; Crossroads' server: median 18 ms,
                // 90% within 43 ms).
                let leaving = self.state == JUMPING
                    && v[1] > 0.0
                    && probe_floor(world, self.position, dims, params, dims.leg + GROUND_SNAP, scratch).is_some();
                if !leaving {
                    self.set_state(FREEFALL);
                }
            }
        }
        // Walking velocity is relative to the contact. Apply transport
        // before resolving walls, so a belt cannot carry a body through
        // one. Height still follows the supporting surface, not the
        // vertical velocity of the belt.
        // A vertical drive leaves both horizontal directions free. Only
        // inherit transport on contact, not while hovering above a belt.
        let can_ride = climb.is_none() && (input.mover_velocity.is_none() || partial_ride || (vertical_line && grounded))
            && !input.keep_velocity && !self.sliding;
        let mut carry_start = None;
        let mut rotating_landing = None;
        let frame_origin = self.position;
        let integrate = |start: Vec3, mut v: Vec3, carry_dt: f64, yaw: f64, drift: [f64; 2]| {
            for c in &mut v {
                *c = c.clamp(-speed_limit, speed_limit);
            }

            // Move.
            let mut p = [start[0] + v[0] * carry_dt, start[1], start[2] + v[2] * carry_dt];
            if yaw.abs() > 1e-8 && yaw.is_finite() {
                // With constant walking input and a fixed floor velocity field,
                // horizontal velocity rotates at the floor's yaw rate. Integrate
                // the arc, then clip its final tangent against contact normals.
                let (sin, cos) = yaw.sin_cos();
                let along = sin / yaw;
                let across = (1. - cos) / yaw;
                // A moving platform translates its rotation center. Only
                // the velocity relative to that center follows the arc.
                let x = v[0] - drift[0];
                let z = v[2] - drift[1];
                p[0] = start[0] + (drift[0] + along * x + across * z) * carry_dt;
                p[2] = start[2] + (drift[1] + along * z - across * x) * carry_dt;
                v[0] = drift[0] + cos * x + sin * z;
                v[2] = drift[1] + cos * z - sin * x;
                // Even a fixed center can rotate diagonal motion onto one
                // axis. Keep both the arc endpoint and tangent in budget.
                let limit = speed_limit * dt;
                for axis in [0, 2] {
                    p[axis] = p[axis].clamp(frame_origin[axis] - limit, frame_origin[axis] + limit);
                    v[axis] = v[axis].clamp(-speed_limit, speed_limit);
                }
            }
            (p,v)
        };
        let mut horizontal = |mut v: Vec3, surface: Option<Floor>, impact: Option<&BodyContact>| {
            let mut yaw = 0.;
            let mut drift = [0.; 2];
            let mut start = self.position;
            let mut carry_dt = dt;
            if can_ride {
                let (mut base, spin, translation) = support_velocity(surface);
                rotating_landing = None;
                if let Some(f) = surface.filter(|_| !was_grounded && dt > 0.
                    && (partial_ride || launch != [0.; 2] || spin != 0. || base[0] != 0. || base[2] != 0. || impact.is_some()))
                {
                    let (elapsed, dx, dz) = if let Some(hit) = impact {
                        (hit.fraction * dt, hit.position[0] - start[0], hit.position[2] - start[2])
                    } else {
                        let t = f.touchdown_time(start[1], dims, incoming_y, end_vy, dt);
                        (t, v[0].clamp(-speed_limit, speed_limit) * t, v[2].clamp(-speed_limit, speed_limit) * t)
                    };
                    start[0] += dx;
                    start[2] += dz;
                    v[0] -= launch[0];
                    v[2] -= launch[1];
                    if elapsed > 0. {
                        let y = f.height + dims.root_half[1] + dims.leg;
                        carry_start = Some(([start[0], y, start[2]], elapsed / dt));
                        if spin != 0. && !partial_ride {
                            rotating_landing = Some((start, [v[0] + base[0], v[2] + base[2]], spin, translation));
                        }
                    }
                    base[0] += spin * dz;
                    base[2] -= spin * dx;
                    carry_dt -= elapsed;
                }
                if partial_ride {
                    // A fixed world line cannot turn with the platform. Sample
                    // its tangent at contact and take only the free component.
                    // In flight the callback provides the absolute base,
                    // not a second impulse on top of the probe velocity.
                    if surface.is_some() || steering.is_some() || self.state == JUMPING {
                        let [x, z] = steering.unwrap_or_default();
                        input.mover_axes.steer(&mut v, x + base[0], z + base[2]);
                    }
                } else {
                    drift = translation;
                    yaw = spin * carry_dt;
                    v[0] += base[0];
                    v[2] += base[2];
                }
            }
            let arc = (surface.is_some() && yaw.is_finite() && yaw.abs() > 1e-8)
                .then_some((v, carry_dt, yaw, drift));
            let (p, v) = integrate(start, v, carry_dt, yaw, drift);
            (p, v, arc)
        };
        let surface = if grounded { floor } else { None };
        let incoming = v;
        let (mut p, mut v, mut ride_arc) = horizontal(v, surface, None);
        if airborne_vy.is_some() || input.mover_max_accel.is_some() {
            v[0] += lateral_half[0];
            v[2] += lateral_half[1];
        }
        let vy_move = airborne_vy.map_or(v[1], |vy0| (vy0 + v[1]) * 0.5);
        p[1] += vy_move * dt;
        if let Some(y) = target_y {
            if self.position[1] <= y || !was_grounded {
                // Touchdown, step up or standing: the root sits at hip height.
                // Walking up a ramp it reports the climb rate as its velocity.
                p[1] = y;
                v[1] = if was_grounded {
                    ((y - self.position[1]) / dt).clamp(0.0, params.walk_speed * 2.0)
                } else {
                    0.0
                };
            } else {
                // Above the floor (stairs and ramps down): follow it down with gravity.
                let fall = (self.velocity[1].min(0.0) - params.gravity * dt).max(-TERMINAL_SPEED);
                p[1] = (self.position[1] + fall * dt).max(y);
                v[1] = if p[1] > y { fall } else { 0.0 };
            }
        }
        // The supporting floor is sampled before moving. Check clearance
        // at the next footprint before accepting horizontal motion onto a
        // ledge: after snapping up, the body may already be above a thin
        // ceiling and a penetration test would push it the wrong way.
        let radius = body_radius(dims);
        let offset = dims.root_half[1] + HEAD_ABOVE_ROOT - radius;
        let center = |pos: Vec3| [pos[0], pos[1] + offset, pos[2]];
        if grounded && world.len() > 1 && (v[0] != 0.0 || v[2] != 0.0) {
            let height = dims.root_half[1] + dims.leg;
            if let Some(step) = world.raycast(p, [0., -1., 0.], height, scratch) {
                let lift = height - step.distance;
                if step.normal[1] >= params.max_slope_cos && lift > 1e-6 {
                    let mut raised = center(p);
                    raised[1] += lift - 1e-6;
                    if let Some(roof) = world.sweep_head(center(p), raised, radius, scratch) {
                        touch(step.collider, None);
                        touch(roof.collider, None);
                        p[0] = self.position[0];
                        p[2] = self.position[2];
                        v[0] = 0.;
                        v[2] = 0.;
                        ride_arc = None;
                    }
                }
            }
        }
        // Sweep even a short rise: penetration at the final pose cannot
        // recover the time of impact or a roof grazed at the jump apex.
        let rise = p[1] - self.position[1];
        let mut turnaround = lift_start;
        let mut ascent_probe = None;
        let mut lift_ceiling = None;
        let mut lift_clear_until = 0.;
        if !grounded && (lift_start.is_some() || rise > 0. || airborne_vy.is_some_and(|vy| vy > 0.)) {
            let start = center(self.position);
            let mut roof_velocity = v;
            let mut impact = if let Some((at, low, _, speed)) = lift_start {
                // Losing downward speed at contact can let the lift hit
                // its target early. Sweep acceleration and coast separately.
                let remaining = dt * (1. - at);
                let ramp = ((speed - lift_initial) / -gravity).min(remaining);
                let share = if remaining > 0. { ramp / remaining } else { 1. };
                let ramp_rise = 0.5 * (lift_initial + speed) * ramp;
                let split = at + (1. - at) * share;
                p[1] = low[1] + ramp_rise + speed * (remaining - ramp);
                // A wall on the way down can keep the entire rise under
                // a different roof. Follow each slide up to the next wall.
                let mut path = incoming.map(|s| s.clamp(-speed_limit, speed_limit));
                let lateral = (p[0] - self.position[0]).powi(2) + (p[2] - self.position[2]).powi(2);
                let check_walls = multiple_surfaces
                    && needs_side_sweep(lateral, self.position[1].max(p[1]) - low[1], radius);
                let mut from = self.position;
                let mut time = 0.;
                let mut blocked = false;
                let mut roof = None;
                for (until, height, accel, rising) in [
                    (at, low[1], -gravity, false),
                    (split, low[1] + ramp_rise, -gravity, true),
                    (1., p[1], 0., true),
                ] {
                    if until <= time { continue; }
                    for _ in 0..=MAX_SIDE_HITS {
                        let seconds = dt * (until - time);
                        let curvature = 0.5 * accel * seconds * seconds;
                        let mut to = from;
                        for axis in [0, 2] { to[axis] += path[axis] * seconds; }
                        to[1] = height;
                        if rising {
                            let linear = [to[0] - from[0], height - from[1] - curvature, to[2] - from[2]];
                            roof = world.jump_head(center(from), linear, curvature, radius, scratch)
                                .map(|(t, hit)| (time + (until - time) * t, hit));
                        }
                        let wall = if !check_walls { None } else if !rising && flight_probe.as_ref()
                            .is_some_and(|q| q.start == from && q.end == to && q.bend == curvature)
                        {
                            flight_probe.as_ref().and_then(|q| q.hit.as_ref().map(|(_, c)| (c.fraction, c.normal, c.position)))
                        } else {
                            first_side_hit(world, from, to, path, dims, scratch, curvature)
                                .map(|(_, c)| (c.fraction, c.normal, c.position))
                        };
                        let Some((t, n, pos)) = wall else {
                            if check_walls && !blocked { lift_clear_until = until; }
                            from = to;
                            time = until;
                            break;
                        };
                        let next = time + (until - time) * t;
                        if roof.as_ref().is_some_and(|(at, _)| *at <= next) { break; }
                        blocked = true;
                        let into = (path[0] * n[0] + path[2] * n[2]) / (n[0] * n[0] + n[2] * n[2]);
                        for axis in [0, 2] {
                            from[axis] = pos[axis] + n[axis] * 1e-6;
                            path[axis] -= into * n[axis];
                            roof_velocity[axis] = path[axis];
                        }
                        from[1] += (height - from[1]) * t - curvature * t * (1. - t);
                        time = next;
                    }
                    if roof.is_some() { break; }
                }
                roof
            } else if let Some(initial) = airborne_vy.filter(|&vy| vy >= 0. && vy != v[1]) {
                let linear = [p[0] - start[0], initial * dt, p[2] - start[2]];
                world.jump_head(start, linear, (v[1] - initial) * dt * 0.5, radius, scratch)
            } else {
                world.sweep_head(start, center(p), radius, scratch).map(|hit| {
                    (((hit.position[1] - start[1]) / rise).clamp(0., 1.), hit)
                })
            };
            if let Some(initial) = airborne_vy.filter(|&vy| multiple_surfaces && lift_start.is_none()
                && vy >= 0. && dt > 0. && (vy > 0. || v[1] > 0.))
            {
                // A wall can hide a roof or keep us under one. Trace only
                // as far as the first overhead contact, then recast the
                // remaining rise along the wall if it intervenes first.
                let apex = if v[1] < 0. { initial / (initial - v[1]) } else { 1. };
                let delta = v[1] - initial;
                let mut from = self.position;
                let mut at = 0.;
                let mut path = incoming.map(|s| s.clamp(-speed_limit, speed_limit));
                for _ in 0..MAX_SIDE_HITS {
                    let until = impact.as_ref().map_or(apex, |(t, _)| *t);
                    let span = until - at;
                    if span <= 0. { break; }
                    let mut to = from;
                    for axis in [0, 2] { to[axis] += path[axis] * dt * span; }
                    to[1] = self.position[1] + (initial + 0.5 * delta * until) * dt * until;
                    let lateral = (to[0] - from[0]).powi(2) + (to[2] - from[2]).powi(2);
                    if !needs_side_sweep(lateral, to[1] - from[1], radius) { break; }
                    let bend = 0.5 * delta * dt * span * span;
                    let Some((_, wall)) = first_side_hit(world, from, to, path, dims, scratch, bend) else {
                        if at == 0. {
                            ascent_probe = Some(FlightProbe { start: from, end: to, bend, hit: None });
                        }
                        break;
                    };
                    at += wall.fraction * span;
                    let n = wall.normal;
                    let into = (path[0] * n[0] + path[2] * n[2]) / (n[0] * n[0] + n[2] * n[2]);
                    for axis in [0, 2] {
                        from[axis] = wall.position[axis] + n[axis] * 1e-6;
                        path[axis] -= into * n[axis];
                        roof_velocity[axis] = path[axis];
                    }
                    from[1] = self.position[1] + (initial + 0.5 * delta * at) * dt * at;
                    let rest = apex - at;
                    let linear = [path[0], initial + delta * at, path[2]].map(|s| s * dt * rest);
                    impact = world.jump_head(center(from), linear, 0.5 * delta * dt * rest * rest, radius, scratch)
                        .map(|(t, hit)| (at + rest * t, hit));
                }
            }
            let descent = if let Some((fraction, hit)) = impact {
                let mut velocity = roof_velocity;
                if let Some((at, _, _, speed)) = lift_start {
                    velocity[1] = (lift_initial - gravity * dt * (fraction - at)).min(speed);
                    lift_ceiling = Some((fraction, hit.position[1] - offset));
                } else if let Some(initial) = airborne_vy {
                    velocity[1] = initial + (v[1] - initial) * fraction;
                }
                let position = [hit.position[0], hit.position[1] - offset, hit.position[2]];
                touch(hit.collider, Some(BodyContact {
                    point: std::array::from_fn(|k| hit.position[k] - radius * hit.normal[k]),
                    normal: hit.normal, fraction, velocity,
                    position,
                }));
                p[1] = position[1].max(lift_start.map_or(self.position[1], |(_, low, _, _)| low[1]));
                v[1] = 0.;
                // The response pass clips the original trajectory once.
                // Only the reported contact uses the redirected X/Z.
                let mut peak = position;
                if lift_start.is_none() {
                    for axis in [0, 2] {
                        peak[axis] = self.position[axis] + (p[axis] - self.position[axis]) * fraction;
                    }
                }
                Some((fraction, peak, (-gravity * dt * (1. - fraction)).clamp(-TERMINAL_SPEED, 0.)))
            } else if let Some(initial) = airborne_vy.filter(|&vy| vy > 0. && v[1] < 0.) {
                // A short jump can cross its own takeoff height again in
                // this step. Split the speed-limited arc at zero velocity
                // so the downward sweep cannot pick the takeoff contact.
                let fraction = initial / (initial - v[1]);
                let mut apex = self.position;
                for axis in [0, 2] {
                    apex[axis] += (p[axis] - apex[axis]) * fraction;
                }
                apex[1] += initial * dt * fraction * 0.5;
                Some((fraction, apex, v[1]))
            } else {
                None
            };
            if let Some((fraction, position, end)) = descent {
                if let Some(initial) = airborne_vy {
                    turnaround = Some((fraction, position, initial + (end_vy - initial) * fraction, end));
                }
                let remaining = dt * (1. - fraction);
                if airborne_vy.is_some() && end < 0. && remaining > 0. {
                    v[1] = 0.;
                    let drop = -0.5 * end * remaining;
                    let feet = position[1] - dims.root_half[1] - dims.leg;
                    // The normal landing probe includes snap tolerance.
                    // A split arc needs a real crossing within this step.
                    // Select support on the wall-clipped path. Keep the
                    // uncut contact for the response pass below, which
                    // applies clipping once and reports each impact.
                    let mut peak = position;
                    let mut path = v;
                    let lateral = (peak[0] - self.position[0]).powi(2)
                        + (peak[2] - self.position[2]).powi(2);
                    if multiple_surfaces && ascent_probe.is_none() && needs_side_sweep(lateral, peak[1] - self.position[1], radius) {
                        let bend = 0.5 * (turnaround.unwrap().2 - incoming_y) * dt * fraction;
                        let hit = first_side_hit(world, self.position, peak, path, dims, scratch, bend);
                        if hit.is_none() {
                            ascent_probe = Some(FlightProbe { start: self.position, end: peak, bend, hit });
                        } else {
                            let mut probe = FlightProbe { start: self.position, end: peak, bend, hit };
                            sweep_body_sides(world, self.position, &mut peak, &mut path, dims, scratch,
                                Some(&mut probe), bend, &mut |_, _| {});
                        }
                    }
                    let mut support = floor_along(peak, path, end, remaining, drop, dims.leg + drop, true, scratch);
                    if multiple_surfaces {
                        (support, flight_probe) = diverted_floor(peak, path, end, remaining, support, scratch);
                    }
                    let support = support.filter(|f| f.height <= feet + 1e-7 && f.height >= feet - drop - 1e-7);
                    if let Some(surface) = support {
                        let mut contact = surface.touchdown(position, dims, v, end, remaining);
                        contact.fraction = fraction + (1. - fraction) * contact.fraction;
                        return_fraction = Some(contact.fraction);
                        if can_ride {
                            // Replace takeoff transport at touchdown. The
                            // support callback samples at the original root pose.
                            let mut relative = incoming;
                            relative[1] = 0.;
                            (p, v, ride_arc) = horizontal(relative, Some(surface), Some(&contact));
                        }
                        if report_landing {
                            landing = Some(contact);
                        }
                        floor = Some(surface);
                        grounded = true;
                        p[1] = surface.height + dims.root_half[1] + dims.leg;
                        if !forced {
                            self.set_state(LANDED);
                        }
                    } else {
                        p[1] = position[1] - drop;
                        v[1] = end;
                        if !forced {
                            self.set_state(FREEFALL);
                        }
                    }
                }
            }
        }
        // A fast body can cross the center of a thin wall in one step.
        // Ordinary strides stay on the inexpensive penetration path.
        let stride_sq = (p[0] - self.position[0]).powi(2) + (p[2] - self.position[2]).powi(2);
        let rise = if was_grounded { 0. } else { p[1] - self.position[1] };
        let sweep_stride = needs_side_sweep(stride_sq, rise, radius);
        // Even without belt transport the path bends at touchdown.
        // Use the clamped displacement so retained velocity and mover
        // commands follow the same sweep as ordinary walking.
        if carry_start.is_none() && sweep_stride && grounded && !was_grounded && dt > 0. {
            if let Some(surface) = floor {
                let fraction = return_fraction.unwrap_or_else(|| {
                    surface.touchdown_time(self.position[1], dims, incoming_y, end_vy, dt) / dt
                });
                if fraction > 0. {
                    let mut at = p;
                    for axis in [0, 2] {
                        at[axis] = self.position[axis] + (p[axis] - self.position[axis]) * fraction;
                    }
                    carry_start = Some((at, fraction));
                }
            }
        }
        let ballistic = airborne_vy.filter(|_| !grounded && v[1] == end_vy).map(|vy| (vy, end_vy));
        let correct_side = |id, mut hit: Option<BodyContact>, speeds: Option<(f64, f64)>, start: f64, duration: f64| {
            if let (Some((vy, last)), Some(c)) = (speeds, &mut hit) {
                // The sweep restores ballistic height. A braking lift
                // can also change acceleration during this frame.
                let t = c.fraction;
                let (lift, speed) = if let Some((at, low, _, cap)) = lift_start {
                    // The chord can cross both the floor and speed limit
                    // when a roof interrupts the lift. Use absolute time.
                    let fraction = start + duration * t;
                    let (height, speed) = if fraction < at {
                        let elapsed = dt * fraction;
                        let speed = incoming_y - gravity * elapsed;
                        (self.position[1] + 0.5 * (incoming_y + speed) * elapsed, speed)
                    } else if let Some((_, height)) = lift_ceiling.filter(|(end, _)| fraction >= *end) {
                        (height, 0.)
                    } else {
                        let elapsed = dt * (fraction - at);
                        let ramp = elapsed.min((cap - lift_initial) / -gravity);
                        let speed = lift_initial - gravity * ramp;
                        (low[1] + speed * elapsed - 0.5 * (speed - lift_initial) * ramp, speed)
                    };
                    (height - c.position[1], speed)
                } else {
                    (0., vy + (last - vy) * t)
                };
                c.position[1] += lift;
                if c.normal[1] == 0. {
                    let shape = world.collider(id);
                    c.point[1] = (c.point[1] + lift).clamp(shape.minimum[1], shape.maximum[1]);
                }
                c.velocity[1] = speed;
            }
            hit
        };
        // The chord of a turn can cross a central obstacle or miss an
        // outside rail. Bound the chord error by acceleration * dt² / 8.
        let arc_plan = |(velocity, seconds, yaw, drift): (Vec3, f64, f64, [f64; 2])| {
            let relative = (velocity[0].clamp(-speed_limit, speed_limit) - drift[0])
                .hypot(velocity[2].clamp(-speed_limit, speed_limit) - drift[1]);
            let error = relative * seconds * yaw.abs() / 8.;
            let steps = ((error / (radius * 0.01)).sqrt().ceil() as usize).clamp(1, 32);
            (steps > 1).then_some((velocity, seconds, yaw, drift, steps, relative))
        };
        let mut ride_plan = ride_arc.and_then(arc_plan);
        let fast = sweep_stride || ride_plan.is_some()
            || turnaround.is_some_and(|(_, peak, _, _)| {
                let excursion = (self.position[1] - peak[1]).abs().max((p[1] - peak[1]).abs());
                needs_side_sweep(stride_sq, excursion, radius)
            })
            || carry_start.is_some_and(|(at, _)| {
            [self.position, p].iter().any(|q| {
                let lateral_sq = (q[0] - at[0]).powi(2) + (q[2] - at[2]).powi(2);
                needs_side_sweep(lateral_sq, q[1] - at[1], radius)
            })
        });
        if fast {
            // A falling body does not travel along the chord from its
            // airborne pose to the end of the grounded stride. Split even with
            // no summary listeners, using the solver's actual touchdown.
            let (mut start, mut offset) = (self.position, 0.);
            let mut flight = incoming.map(|speed| speed.clamp(-speed_limit, speed_limit));
            let mut remaining_arc = ballistic;
            if let Some((at, low, _, cap)) = lift_start {
                // A braking lift can return to its original height while
                // crossing a rail twice. Split at every velocity change,
                // bounding chord error just as for a rotating platform.
                let mut blocked = false;
                let roof = lift_ceiling.map_or(1., |(t, _)| t);
                let ramp = (at + (cap - lift_initial) / (-gravity * dt)).min(roof);
                let seconds = dt * (ramp - at);
                let ramp_height = low[1] + seconds * (lift_initial - 0.5 * gravity * seconds);
                for (until, height, accel) in [
                    (at, low[1], -gravity), (ramp, ramp_height, -gravity),
                    (roof, p[1], 0.), (1., p[1], 0.),
                ] {
                    if until <= offset { continue; }
                    let duration = until - offset;
                    let bend = 0.5 * accel * (dt * duration).powi(2);
                    let mut end = start;
                    for axis in [0, 2] {
                        end[axis] += flight[axis] * dt * duration;
                    }
                    end[1] = height;
                    if until <= lift_clear_until && offset < roof {
                        start = end;
                        offset = until;
                        continue;
                    }
                    sweep_body_sides(world, start, &mut end, &mut flight, dims, scratch, flight_probe.as_mut(), bend, &mut |id, hit| {
                        blocked = true;
                        let mut hit = correct_side(id, hit, Some((incoming_y, end_vy)), offset, duration);
                        if let Some(c) = &mut hit { c.fraction = offset + duration * c.fraction; }
                        touch(id, hit);
                    });
                    start = end;
                    offset = until;
                }
                // A clear sweep must keep the integrated final tangent,
                // not the mean velocity used for the lateral casts.
                if blocked {
                    for axis in [0, 2] {
                        p[axis] = start[axis];
                        v[axis] = flight[axis];
                    }
                }
            } else if let Some((fraction, peak, up, down)) = turnaround {
                // A single chord across the apex cuts through low obstacles.
                // Carry any lateral clipping on the rise into the descent.
                let mut clipped = peak;
                let before = flight;
                let bend = 0.5 * (up - incoming_y) * dt * fraction;
                sweep_body_sides(world, start, &mut clipped, &mut flight, dims, scratch, ascent_probe.as_mut(), bend, &mut |id, hit| {
                    let mut hit = correct_side(id, hit, Some((incoming_y, up)), 0., fraction);
                    if let Some(c) = &mut hit { c.fraction *= fraction; }
                    touch(id, hit);
                });
                let until = carry_start.map_or(1., |(_, t)| t);
                for axis in [0, 2] {
                    let shift = clipped[axis] - peak[axis]
                        + (flight[axis] - before[axis]) * dt * (until - fraction);
                    p[axis] += shift;
                    if let Some((at, _)) = &mut carry_start {
                        at[axis] += shift;
                    } else {
                        v[axis] = flight[axis];
                    }
                    if let Some(c) = &mut landing {
                        c.point[axis] += shift;
                    }
                }
                start = clipped;
                offset = fraction;
                remaining_arc = Some((0., down));
            }
            if let Some((at, fraction)) = carry_start {
                let mut clipped = at;
                let duration = fraction - offset;
                let speeds = if let Some((_, _, _, down)) = turnaround {
                    (offset < 1.).then(|| (0., down * duration / (1. - offset)))
                } else {
                    Some((incoming_y, incoming_y + (end_vy - incoming_y) * fraction))
                };
                let probe = flight_probe.as_mut();
                let bend = speeds.map_or(0., |(a, b)| 0.5 * (b - a) * dt * duration);
                sweep_body_sides(world, start, &mut clipped, &mut flight, dims, scratch, probe, bend, &mut |id, hit| {
                    let mut hit = correct_side(id, hit, speeds, offset, duration);
                    if let Some(c) = &mut hit { c.fraction = offset + duration * c.fraction; }
                    touch(id, hit);
                });
                // A passive body carries the clipped airborne velocity
                // through the rest of this frame. Walking and commanded
                // movers can drive into the wall again after touchdown.
                let passive = input.mover_velocity.is_none() && (input.keep_velocity || self.sliding);
                if let Some((_, base, spin, drift)) = rotating_landing
                    .filter(|(q, ..)| q[0] != clipped[0] || q[2] != clipped[2])
                {
                    // A wall changed the landing radius. Sample the same
                    // velocity field at the actual impact, then re-integrate
                    // the remaining rotation without querying the host again.
                    let remaining = dt * (1. - fraction);
                    let velocity = [
                        base[0] + spin * (clipped[2] - self.position[2]),
                        v[1],
                        base[1] - spin * (clipped[0] - self.position[0]),
                    ];
                    (p, v) = integrate(clipped, velocity, remaining, spin * remaining, drift);
                    ride_plan = arc_plan((velocity, remaining, spin * remaining, drift));
                } else {
                    for axis in [0, 2] {
                        if passive {
                            v[axis] = flight[axis];
                            p[axis] = clipped[axis] + flight[axis] * dt * (1. - fraction);
                        } else {
                            p[axis] += clipped[axis] - at[axis];
                        }
                    }
                }
                if let Some(c) = &mut landing {
                    for axis in [0, 2] {
                        c.point[axis] += clipped[axis] - at[axis];
                        c.position[axis] = clipped[axis];
                        c.velocity[axis] = flight[axis];
                    }
                }
                start = clipped;
                offset = fraction;
                remaining_arc = None;
            }
            if let Some((velocity, seconds, yaw, drift, steps, relative)) = ride_plan {
                let origin = start;
                let mut previous = origin;
                let mut last_wall = None;
                // Bound the whole ride by its maximum travel. A clear
                // box leaves the already integrated endpoint untouched.
                // If blocked, query each segment normally: a slide may
                // carry the body outside the original arc.
                let mut lo = origin;
                let mut hi = origin;
                for axis in [0, 2] {
                    let reach = seconds * (relative + drift[axis / 2].abs());
                    let cap = speed_limit * dt;
                    lo[axis] = (origin[axis] - reach).clamp(frame_origin[axis] - cap, frame_origin[axis] + cap)
                        .min(origin[axis]) - radius;
                    hi[axis] = (origin[axis] + reach).clamp(frame_origin[axis] - cap, frame_origin[axis] + cap)
                        .max(origin[axis]) + radius;
                }
                let (bottom, top, _) = body_capsule(origin, dims);
                lo[1] = bottom - radius + (p[1] - origin[1]).min(0.);
                hi[1] = top + radius + (p[1] - origin[1]).max(0.);
                #[cfg(test)]
                SIDE_QUERIES.with(|n| n.set(n.get() + 1));
                world.query(lo, hi, scratch);
                let segments = if scratch.is_empty() { 0 } else { steps };
                for i in 1..=segments {
                    let u = i as f64 / steps as f64;
                    let (mut target, mut tangent) = integrate(origin, velocity, seconds*u, yaw*u, drift);
                    target[1] = origin[1] + (p[1] - origin[1]) * u;
                    tangent[1] = v[1];
                    // Carry the correction from earlier rail contacts into
                    // the next segment rather than snapping back onto the arc.
                    let mut end = std::array::from_fn(|k| start[k] + (target[k] - previous[k]));
                    let mut wall = None;
                    sweep_body_sides(world, start, &mut end, &mut tangent, dims, scratch, None, 0., &mut |id, hit| {
                        wall = Some(id);
                        if last_wall == Some(id) { return; }
                        let hit = hit.map(|mut c| {
                            let f = (i as f64 - 1. + c.fraction) / steps as f64;
                            c.fraction = offset + (1. - offset) * f;
                            let (_, at_hit) = integrate(origin, velocity, seconds*f, yaw*f, drift);
                            c.velocity[0] = at_hit[0];
                            c.velocity[2] = at_hit[2];
                            c
                        });
                        touch(id, hit);
                    });
                    last_wall = wall;
                    start = end;
                    previous = target;
                    v = tangent;
                }
                if segments != 0 { p = start; }
            } else if lift_start.is_none() {
                let probe = flight_probe.as_mut().filter(|_| carry_start.is_none());
                let bend = remaining_arc.map_or(0., |(a, b)| 0.5 * (b - a) * dt * (1. - offset));
                let probe = probe.or(ascent_probe.as_mut());
                sweep_body_sides(world, start, &mut p, &mut v, dims, scratch, probe, bend, &mut |id, hit| {
                    let mut hit = correct_side(id, hit, remaining_arc, offset, 1. - offset);
                    if let Some(c) = &mut hit { c.fraction = offset + (1. - offset) * c.fraction; }
                    touch(id, hit);
                });
            }
        }
        // Resolution visits the deepest overlap first, not necessarily
        // the first impact. Replay once, matching each wall by collider.
        let mut replay = report_landing && stride_sq > 1e-16 && !fast;
        let mut impacts = None;
        let incoming = v;
        let (resolved, landed_on_body, steep) = resolve_body(world, p, &mut v, dims, params, grounded, scratch, |id, hit, scratch| {
            if replay && hit.as_ref().is_some_and(|c| c.normal[1].abs() < 0.3) {
                replay = false;
                let rows = impacts.insert([const { None }; MAX_SIDE_HITS]);
                let mut slots = rows.iter_mut();
                let mut segment = |start, mut end, mut velocity, offset: f64, duration: f64, initial: Option<(f64, f64)>| {
                    let bend = initial.map_or(0., |(a, b)| 0.5 * (b - a) * dt * duration);
                    sweep_body_sides(world, start, &mut end, &mut velocity, dims, scratch, None, bend, &mut |other, contact| {
                        let contact = correct_side(other, contact, initial, offset, duration);
                        if let (Some(slot), Some(mut c)) = (slots.next(), contact) {
                            c.fraction = offset + duration * c.fraction;
                            *slot = Some((other, c));
                        }
                    });
                };
                // Split at the roof or apex, then at touchdown. A ceiling
                // cancels upward speed and a belt only acts after landing.
                let floor = landing.as_ref().filter(|c| c.fraction > 0.);
                if let Some((at, peak, up, down)) = turnaround {
                    let (end, until, last) = floor.map_or((p, 1., down), |c| (c.position, c.fraction, c.velocity[1]));
                    let flight = floor.map_or(incoming, |c| c.velocity);
                    if at > 0. {
                        segment(self.position, peak, flight, 0., at, Some((incoming_y, up)));
                    }
                    if until > at {
                        segment(peak, end, flight, at, until - at, Some((0., last)));
                    }
                } else if let Some(c) = floor {
                    segment(self.position, c.position, c.velocity, 0., c.fraction, Some((incoming_y, c.velocity[1])));
                } else {
                    segment(self.position, p, incoming, 0., 1., ballistic);
                }
                if let Some(c) = floor.filter(|c| c.fraction < 1.) {
                    segment(c.position, p, incoming, c.fraction, 1. - c.fraction, None);
                }
            }
            if let Some(rows) = &mut impacts {
                if let Some((_, c)) = rows.iter_mut().find_map(|row| row.take_if(|(other, _)| *other == id)) {
                    touch(id, Some(c));
                    return;
                }
            }
            touch(id, hit);
        });
        p = resolved;
        self.sliding = steep && !grounded && !landed_on_body && climb.is_none();
        if landed_on_body && !grounded && v[1] <= 0.0 && climb.is_none() {
            // The root itself rests on a walkable surface (a ledge edge the rays miss).
            grounded = true;
            if !forced && (self.state == FREEFALL || self.state == JUMPING) {
                self.set_state(LANDED);
            }
        }
        if grounded && !was_grounded {
            self.contacts += 1;
        }
        self.position = p;
        self.velocity = v;
        self.grounded = grounded;
        self.floor = if grounded { floor } else { None };
        landing
    }
}

/// Fixed 240 Hz steps with a bounded catch-up, as Rove's stepper had.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Stepper {
    pub gravity: f64,
    pub step_seconds: f64,
    pub max_catch_up_steps: usize,
    accumulator: f64,
}

pub(crate) struct StepClock {
    pub fixed_steps: usize,
    pub simulated_seconds: f64,
    /// Whole steps discarded beyond the catch-up cap.
    pub dropped_seconds: f64,
}

impl Stepper {
    pub(crate) fn new(gravity: f64) -> Self {
        Self { gravity, step_seconds: 1.0 / 240.0, max_catch_up_steps: 64, accumulator: 0.0 }
    }

    /// Whole steps due after `frame_seconds` more time.
    pub(crate) fn advance(&mut self, frame_seconds: f64) -> StepClock {
        self.accumulator += frame_seconds.max(0.0);
        let available = ((self.accumulator + 1e-12) / self.step_seconds).floor() as usize;
        let fixed_steps = available.min(self.max_catch_up_steps);
        let simulated_seconds = fixed_steps as f64 * self.step_seconds;
        self.accumulator = (self.accumulator - simulated_seconds).max(0.0);
        let mut dropped_seconds = 0.0;
        if self.accumulator + 1e-12 >= self.step_seconds {
            dropped_seconds = ((self.accumulator + 1e-12) / self.step_seconds).floor() * self.step_seconds;
            self.accumulator = (self.accumulator - dropped_seconds).max(0.0);
        }
        StepClock { fixed_steps, simulated_seconds, dropped_seconds }
    }
}

/// How far above the root's bottom a surface under a footprint corner may be
/// and still hold the root up. A round body falling onto a ledge's edge rests
/// with its bottom a little under the ledge's top (Crossroads, 6 Dec 2026:
/// 0.06-0.16 under, the root then hung on the edge in Freefall until it slid
/// off); a quarter stud keeps edges within ~0.56 of the body's axis, while a
/// wall the body is pressed against, its top 0.6 above the bottom, stays out.
pub(crate) const CORNER_FLOOR_SLACK: f64 = 0.25;

pub(crate) fn floor_corners(root_half: Vec3) -> [(f64, f64); 4] {
    let (hx, hz) = (root_half[0] * 0.9, root_half[2] * 0.9);
    [(hx, hz), (hx, -hz), (-hx, hz), (-hx, -hz)]
}

/// Highest walkable floor hit by the rays under the root (centre first, then
/// the footprint's corners for edges), within `reach` below the root's bottom.
///
/// A corner counts only where the root could rest on what it finds, as on
/// Roblox, whose floor rays search under the root part's box, which collides:
/// the corner's ray must start in free space (the footprint's corners reach
/// past the round body, into a wall or door frame the body is pressed
/// against), and the surface must not be above the root's bottom (that is in
/// front of the body, not under it). Without these a jump against a closed
/// door landed on the frame's top beside the body: the root was lifted to hip
/// height above it, into the wall above the doorway, and pushed out through
/// the ceiling (weird strict dad, 6 Dec 2026).
pub(crate) fn probe_floor(world: &CollisionWorld, position: Vec3, dims: &Dimensions, params: &Params, reach: f64, scratch: &mut Vec<u32>) -> Option<Floor> {
    let length = dims.root_half[1] + reach.max(0.0);
    let cast = |dx: f64, dz: f64, probe: u8, scratch: &mut Vec<u32>| {
        world
            .raycast([position[0] + dx, position[1], position[2] + dz], [0.0, -1.0, 0.0], length, scratch)
            .filter(|hit| hit.normal[1] >= params.max_slope_cos)
            .map(|hit| Floor { height: hit.position[1], normal: hit.normal, collider: hit.collider, probe })
    };
    let bottom = position[1] - dims.root_half[1];
    let feet = bottom - dims.leg;
    let center = cast(0., 0., 0, scratch);
    // Keep a corner already supporting the feet when a lower surface
    // comes within snap range. Never promote an adjacent step above them.
    if center.is_some_and(|f| world.len() == 1 || f.height >= feet - 1e-6) {
        return center;
    }
    let mut best = center;
    for (i, (dx, dz)) in floor_corners(dims.root_half).into_iter().enumerate() {
        if world.point_inside([position[0] + dx, position[1], position[2] + dz], scratch) {
            continue;
        }
        if let Some(hit) = cast(dx, dz, i as u8 + 1, scratch).filter(|hit| hit.height <= bottom + CORNER_FLOOR_SLACK) {
            if center.is_some_and(|f| f.collider == hit.collider || (hit.height - feet).abs() > 1e-5) {
                continue;
            }
            if best.is_none_or(|b| hit.height > b.height) {
                best = Some(hit);
            }
        }
    }
    best
}

pub(crate) fn body_radius(dims: &Dimensions) -> f64 {
    ((dims.root_half[0] + dims.root_half[2]) * 0.5).clamp(0.25, 4.0).min(dims.root_half[1].max(0.25))
}

/// Vertical capsule axis endpoints and radius (root bottom to head top).
fn body_capsule(p: Vec3, dims: &Dimensions) -> (f64, f64, f64) {
    let r = body_radius(dims);
    let bottom = p[1] - dims.root_half[1] + r;
    let top = (p[1] + dims.root_half[1] + HEAD_ABOVE_ROOT - r).max(bottom);
    (bottom, top, r)
}

const MAX_SIDE_HITS: usize = 4;

// Reuse only the same arc, including its curvature and clipped origin.
struct FlightProbe {
    start: Vec3,
    end: Vec3,
    bend: f64,
    hit: Option<(u32, BodyContact)>,
}

#[cfg(test)]
thread_local! {
    static SIDE_QUERIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// An airborne body can clear a rail vertically even when the lateral
// stride is short. Pure vertical travel has no side velocity to clip.
fn needs_side_sweep(lateral_sq: f64, rise: f64, radius: f64) -> bool {
    lateral_sq >= 1e-16 && lateral_sq + rise * rise >= radius * radius
}

fn first_side_hit(
    world: &CollisionWorld, start: Vec3, end: Vec3, velocity: Vec3,
    dims: &Dimensions, scratch: &mut Vec<u32>, bend: f64,
) -> Option<(u32, BodyContact)> {
    let delta: Vec3 = std::array::from_fn(|i| end[i] - start[i]);
    let horizontal = delta[0] * delta[0] + delta[2] * delta[2];
    if horizontal < 1e-16 { return None; }
    let (low, high, radius) = body_capsule(start, dims);
    let mut lo = std::array::from_fn(|i| start[i].min(end[i]) - radius);
    let mut hi = std::array::from_fn(|i| start[i].max(end[i]) + radius);
    lo[1] = low + delta[1].min(0.) - radius - 0.25 * bend.max(0.);
    hi[1] = high + delta[1].max(0.) + radius - 0.25 * bend.min(0.);
    #[cfg(test)]
    SIDE_QUERIES.with(|n| n.set(n.get() + 1));
    world.query(lo, hi, scratch);
    if scratch.is_empty() { return None; }
    if bend.abs() <= 0.04 * radius {
        return side_chord(world, start, end, velocity, dims, scratch);
    }
    // Reuse the whole arc's candidates. The largest deviation from
    // each chord is |bend| / (4 * steps²).
    let steps = ((bend.abs() / (0.04 * radius)).sqrt().ceil() as usize).clamp(1, 32);
    let mut from = start;
    for i in 1..=steps {
        let u = i as f64 / steps as f64;
        let mut to = std::array::from_fn(|k| start[k] + delta[k] * u);
        to[1] -= bend * u * (1. - u);
        if let Some((id, mut hit)) = side_chord(world, from, to, velocity, dims, scratch) {
            hit.fraction = (i as f64 - 1. + hit.fraction) / steps as f64;
            return Some((id, hit));
        }
        from = to;
    }
    None
}

fn side_chord(
    world: &CollisionWorld, start: Vec3, end: Vec3, velocity: Vec3,
    dims: &Dimensions, scratch: &[u32],
) -> Option<(u32, BodyContact)> {
    let delta: Vec3 = std::array::from_fn(|i| end[i] - start[i]);
    let length = (delta[0].powi(2) + delta[2].powi(2) + delta[1].powi(2)).sqrt();
    if length == 0. { return None; }
    let dir = delta.map(|d| d / length);
    let (low, high, radius) = body_capsule(start, dims);
    let mut limit = length;
    let mut best = None;
    for &id in scratch.iter() {
        let shape = world.collider(id);
        // Sweeping a vertical capsule against a yawed box is equivalent
        // to sweeping one sphere against the box extended by the capsule
        // axis. This closes gaps between samples on thin rails and avoids
        // repeating the same cast up a tall wall.
        if shape.kind == crate::collision_world::ShapeKind::Block
            && shape.rotation[1] == 0. && shape.rotation[7] == 0.
        {
            let half_axis = 0.5 * (high - low);
            let mut extended = *shape;
            extended.half[1] += half_axis;
            let mut center = [start[0], low + half_axis, start[2]];
            if let Some((t, n)) = extended.sphere_impact(center, dir, radius, limit) {
                if n[1].abs() < 0.3 && dir[0] * n[0] + dir[2] * n[2] < -1e-9 {
                    // Map the hit on the extended face back to the actual
                    // collider so contact forces use the correct lever arm.
                    let y = center[1] + dir[1] * t - radius * n[1];
                    center[1] += y.clamp(shape.minimum[1], shape.maximum[1]) - y;
                    limit = t;
                    best = Some((id, center, n));
                }
            }
            continue;
        }
        let bottom = [start[0], low, start[2]];
        if let Some((t, n, y)) = shape.capsule_impact(bottom, high - low, dir, radius, limit) {
            if n[1].abs() < 0.3 && dir[0] * n[0] + dir[2] * n[2] < -1e-9 {
                limit = t;
                best = Some((id, [start[0], y, start[2]], n));
            }
        }
    }
    let (id, center, normal) = best?;
    Some((id, BodyContact {
        point: std::array::from_fn(|i| center[i] + dir[i] * limit - radius * normal[i]),
        position: std::array::from_fn(|i| start[i] + dir[i] * limit),
        normal, velocity, fraction: limit / length,
    }))
}

/// Clip only lateral motion. Floor probes and the head sweep own vertical
/// motion. Recast the remaining tangent so the next wall can stop a slide.
#[allow(clippy::too_many_arguments)]
fn sweep_body_sides(
    world: &CollisionWorld, mut start: Vec3, end: &mut Vec3, velocity: &mut Vec3,
    dims: &Dimensions, scratch: &mut Vec<u32>, mut probe: Option<&mut FlightProbe>,
    bend: f64,
    touch: &mut impl FnMut(u32, Option<BodyContact>),
) {
    let mut elapsed: f64 = 0.;
    let initial_y = start[1];
    for _ in 0..MAX_SIDE_HITS {
        let result = match probe.take().filter(|q| q.start == start && q.end == *end && q.bend == bend) {
            Some(q) => q.hit.take(),
            None => first_side_hit(world, start, *end, *velocity, dims, scratch, bend * (1. - elapsed).powi(2)),
        };
        let Some((id, mut hit)) = result else { return };
        hit.velocity = *velocity;
        elapsed += (1. - elapsed) * hit.fraction;
        hit.fraction = elapsed;
        start = hit.position;
        let y = initial_y + (end[1] - initial_y) * elapsed - bend * elapsed * (1. - elapsed);
        if hit.normal[1] == 0. {
            let shape = world.collider(id);
            hit.point[1] = (hit.point[1] + (y - start[1])).clamp(shape.minimum[1], shape.maximum[1]);
        }
        start[1] = y;
        hit.position[1] = y;
        let normal = hit.normal;
        touch(id, Some(hit));
        let h = normal[0].hypot(normal[2]);
        let n = [normal[0] / h, 0., normal[2] / h];
        let remaining = (end[0] - start[0]) * n[0] + (end[2] - start[2]) * n[2];
        let into = (velocity[0] * n[0] + velocity[2] * n[2]).min(0.);
        for i in [0, 2] {
            start[i] += n[i] * 1e-6;
            end[i] += n[i] * (1e-6 - remaining);
            velocity[i] -= n[i] * into;
        }
    }
    // Do not advance through untested geometry after exhausting the clip budget.
    end[0] = start[0];
    end[2] = start[2];
}

/// Push the body out of the world; removes velocity into each contact.
/// Returns the new position, whether the body rests on a walkable surface and
/// whether it touched one too steep to stand on.
#[allow(clippy::too_many_arguments)]
fn resolve_body(world: &CollisionWorld, mut p: Vec3, v: &mut Vec3, dims: &Dimensions, params: &Params, grounded: bool, scratch: &mut Vec<u32>, mut touch: impl FnMut(u32, Option<BodyContact>, &mut Vec<u32>)) -> (Vec3, bool, bool) {
    let mut supported = false;
    let mut steep = false;
    for _ in 0..4 {
        let (low, high, r) = body_capsule(p, dims);
        if let Some((contact, y)) = world.capsule_contact([p[0], low, p[2]], high, r, scratch) {
            let center = [p[0], y, p[2]];
            touch(contact.collider, Some(BodyContact {
                point: std::array::from_fn(|k| center[k] + (contact.depth - r) * contact.normal[k]),
                normal: contact.normal, position: p, velocity: *v, fraction: 1.,
            }), scratch);
            let mut n = contact.normal;
            // The root is a flat-bottomed box: a walkable surface right under
            // it holds it up. Edges and steep faces met while walking only stop
            // it (no climbing over a ledge taller than the hip); in the air
            // the body slides off them.
            let walkable = n[1] >= params.max_slope_cos;
            if walkable && n[1] >= 0.7 && y == low {
                supported = true;
            } else if !walkable && n[1] >= 0.3 && !grounded {
                steep = true;
            } else if n[1] > -0.7 && (grounded || n[1].abs() < 0.3) {
                let h = (n[0] * n[0] + n[2] * n[2]).sqrt();
                if h > 1e-9 {
                    n = [n[0] / h, 0.0, n[2] / h];
                }
            }
            let depth = contact.depth.min(r * 2.0) + 1e-6;
            p[0] += n[0] * depth;
            p[1] += n[1] * depth;
            p[2] += n[2] * depth;
            let into = v[0] * n[0] + v[1] * n[1] + v[2] * n[2];
            if into < 0.0 {
                v[0] -= into * n[0];
                v[1] -= into * n[1];
                v[2] -= into * n[2];
            }
        } else {
            break;
        }
    }
    (p, supported, steep)
}

/// Rays up the body in front of it, this far apart (studs).
const LADDER_RAY_SPACING: f64 = 0.25;
/// Gaps between rungs a Humanoid climbs (studs). Real players in Natural
/// Disaster Survival (2 Dec 2026) climbed ladders of 1x1 rungs with 1-stud gaps
/// (and some 2-stud gaps); a single missed ray (0.25) is a seam, not a gap.
pub(crate) const LADDER_MAX_GAP: f64 = 2.0;
pub(crate) const LADDER_MIN_GAP: f64 = 0.3;

/// Slice the sphere by the vertical scan plane. Each point on the resulting
/// circle maps back to launch height by subtracting the ray's rise.
pub(crate) fn ball_rung(
    origin: Vec3, dir: Vec3, reach: f64, center: Vec3, half: Vec3,
    mut cut: impl FnMut(f64) -> bool,
) -> bool {
    let radius = half[0].min(half[1]).min(half[2]);
    let horizontal = dir[0].hypot(dir[2]);
    let x = center[0]-origin[0];
    let z = center[2]-origin[2];
    if horizontal < 1e-10 {
        let square = radius*radius-x*x-z*z;
        if square < 0. { return true; }
        let edge = square.sqrt().copysign(dir[1]);
        return cut(center[1]-edge) && cut(center[1]-edge-reach*dir[1]);
    }
    let depth = (x*dir[0]+z*dir[2])/horizontal;
    let lateral = (x*dir[2]-z*dir[0])/horizontal;
    let square = radius*radius-lateral*lateral;
    if square <= 0. { return true; }
    let slope = dir[1]/horizontal;
    let mid = center[1]-depth*slope;
    let span = square.sqrt()*slope.hypot(1.);
    if !cut(mid-span) || !cut(mid+span) { return false; }
    // The surface crosses the normal threshold at ±half the sphere
    // radius, not half the (possibly much smaller) section radius.
    let limit = radius*0.5;
    if square > limit*limit {
        let near = (square-limit*limit).sqrt();
        for y in [-limit,limit] {
            if near > y*slope && !cut(mid+y+near*slope) { return false; }
            if -near > y*slope && !cut(mid+y-near*slope) { return false; }
        }
    }
    // A finite ray may start inside the ball or stop before a tangent.
    for t in [0.,reach] {
        let d = t*horizontal-depth;
        if d*d >= square { continue; }
        let dy = (square-d*d).sqrt();
        let y = center[1]-t*dir[1];
        if !cut(y-dy) || !cut(y+dy) { return false; }
    }
    true
}

/// Launch heights tangent to the barrel and at its climbable-normal limits.
/// The signed distance between ray and axis varies linearly with launch height.
/// Near an end cap or the reach limit, fall back to the clipped box scan.
pub(crate) fn cylinder_rung(
    origin: Vec3, dir: Vec3, reach: f64, center: Vec3, rot: [f64;9], half: Vec3,
) -> Option<impl Iterator<Item=f64>> {
    let a = [rot[0],rot[3],rot[6]];
    let n = [dir[1]*a[2]-dir[2]*a[1], dir[2]*a[0]-dir[0]*a[2], dir[0]*a[1]-dir[1]*a[0]];
    if n[1].abs() < 1e-8 { return None; }
    let x = origin[0]-center[0];
    let z = origin[2]-center[2];
    let mid = -(x*n[0]+z*n[2])/n[1];
    let norm2 = n[0]*n[0]+n[1]*n[1]+n[2]*n[2];
    let span = half[1].min(half[2])*norm2.sqrt()/n[1].abs();
    let cosine = dir[0]*a[0]+dir[1]*a[1]+dir[2]*a[2];
    for y in [mid-span,mid+span] {
        let along = x*a[0]+y*a[1]+z*a[2];
        let depth = (along*cosine-(x*dir[0]+y*dir[1]+z*dir[2]))/norm2;
        if !(0. ..=reach).contains(&depth) || (along+depth*cosine).abs()>half[0] {
            return None;
        }
    }
    let y = center[1]+mid;
    // In the barrel cross section u is the signed lateral offset in radii.
    // The entering normal's vertical component is b*u - c*sqrt(1-u²).
    // Split at ±0.5 so a grid cut through the axis cannot leave both
    // midpoint samples on the ungrippable shoulders of a round rung.
    let norm = norm2.sqrt();
    let b = n[1]/norm;
    let c = (dir[1]-cosine*a[1])/norm;
    let amp2 = b*b+c*c;
    let mut edges = [y-span,y+span,0.,0.];
    let mut len = 2;
    if amp2 > 0.25 {
        let delta = (amp2-0.25).sqrt();
        for v in [-0.5,0.5] {
            for w in [-delta,delta] {
                // Keep only the entering half of the circle.
                if b*w-c*v > 0. && len < edges.len() {
                    let u = (b*v+c*w)/amp2;
                    edges[len] = y+span*b.signum()*u;
                    len += 1;
                }
            }
        }
    }
    Some(edges.into_iter().take(len))
}

/// Intersect the ladder scan plane with each of the capsule's three
/// quadrics. In scaled part coordinates a ray is p + y*up + t*d, where
/// y is launch height relative to the part center. Keep only roots on
/// the exposed section and within reach, including the two barrel seams.
pub(crate) fn capsule_rung(
    origin: Vec3, dir: Vec3, reach: f64, center: Vec3, rot: [f64;9], half: Vec3,
    mut cut: impl FnMut(f64) -> bool,
) -> bool {
    let r = half[0].min(half[1]).min(half[2]);
    if r<=0. {return true;}
    let span = half[1]-r;
    let local = |v:Vec3| -> Vec3 {
        std::array::from_fn(|i| v[0]*rot[i]+v[1]*rot[3+i]+v[2]*rot[6+i])
    };
    let base = local([origin[0]-center[0],0.,origin[2]-center[2]]);
    let step = local(dir);
    let rise = [rot[3],rot[4],rot[5]];
    let plus = |a:Vec3,b:Vec3,t:f64| -> Vec3 {std::array::from_fn(|i|a[i]+b[i]*t)};
    // Intersections of a line and a unit sphere (or a unit circle when
    // the axial component has been zeroed).
    let roots = |p:Vec3,v:Vec3| {
        let a = dot_axis(v,v);
        if a==0. {return None;}
        let mid = -dot_axis(p,v)/a;
        let q = plus(p,v,mid);
        let gap = 1.-dot_axis(q,q);
        if gap<0. {return None;}
        let radius = (gap/a).sqrt();
        Some([mid-radius,mid+radius])
    };
    for side in [0.,-1.,1.] {
        if span==0. && side==0. {continue;}
        let scale = [1./half[0],if side==0. {0.} else {1./r},1./half[2]];
        let scaled = |v:Vec3| -> Vec3 {std::array::from_fn(|i|v[i]*scale[i])};
        let p = scaled([base[0],base[1]-side*span,base[2]]);
        let u = scaled(rise);
        let d = scaled(step);
        let mut emit = |y:f64,t:f64| {
            if t < -1e-8 || t>reach+1e-8 {return true;}
            let axial = base[1]+rise[1]*y+step[1]*t;
            if (side==0. && axial.abs()>span+1e-8) || (side!=0. && side*axial<span-1e-8) {
                return true;
            }
            cut(center[1]+y)
        };
        for t in [0.,reach] {
            if let Some(ys) = roots(plus(p,d,t),u) {
                for y in ys { if !emit(y,t) {return false;} }
            }
        }
        // Tangent rays and the point of horizontal surface normal have
        // affine constraints on (y,t). The latter splits a very thin
        // climbable band even when the cap is stretched.
        let mut line = |a:f64,b:f64,c:f64| {
            if a==0. && b==0. {return true;}
            let (y,t,dy,dt) = if a.abs()>b.abs() {(-c/a,0.,-b/a,1.)}
                else {(0.,-c/b,1.,-a/b)};
            let start = plus(plus(p,u,y),d,t);
            let v = plus(plus([0.;3],u,dy),d,dt);
            if let Some(ts) = roots(start,v) {
                for k in ts { if !emit(y+dy*k,t+dt*k) {return false;} }
            }
            true
        };
        for axis in [d,u] {
            if !line(dot_axis(u,axis),dot_axis(d,axis),dot_axis(p,axis)) {return false;}
        }
        if side==0. {
            for end in [-span,span] {
                if !line(rise[1],step[1],base[1]-end) {return false;}
            }
        }
    }
    true
}

/// Launch heights that enter a near-vertical box face. In part space the
/// distance to each face is affine in launch height. Clip it to the ray
/// length and the other two slabs, without allocating a polygon.
pub(crate) fn rung_faces(
    origin: Vec3, dir: Vec3, reach: f64, center: Vec3, rot: [f64;9], half: Vec3,
) -> impl Iterator<Item = [f64;2]> {
    let local = |v: Vec3| -> Vec3 {
        std::array::from_fn(|i| rot[i]*v[0] + rot[i+3]*v[1] + rot[i+6]*v[2])
    };
    let start = local([origin[0]-center[0], 0., origin[2]-center[2]]);
    let ray = local(dir);
    (0..3).filter_map(move |i| {
        if rot[i+3].abs() >= 0.5 || ray[i].abs() < 1e-10 { return None; }
        let t = (-half[i]*ray[i].signum() - start[i]) / ray[i];
        let slope = -rot[i+3] / ray[i];
        let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
        for j in 0..3 {
            let (v, k, extent) = if i == j {
                (t - reach*0.5, slope, reach*0.5)
            } else {
                (start[j] + ray[j]*t, rot[j+3] + ray[j]*slope, half[j])
            };
            if k.abs() < 1e-12 {
                if v.abs() > extent { return None; }
            } else {
                let a = (-extent-v)/k;
                let b = (extent-v)/k;
                lo = lo.max(a.min(b));
                hi = hi.min(a.max(b));
                if lo >= hi { return None; }
            }
        }
        Some([center[1]+lo, center[1]+hi])
    })
}

/// The broad phase already checked the X and Z axes of the segment's
/// bounds. The remaining separating axis is perpendicular to the path.
/// Vertical ray pitch doesn't change this horizontal projection.
pub(crate) fn ladder_strip_overlaps(
    origin: Vec3, dir: Vec3, center: Vec3, extent: Vec3,
) -> bool {
    let across = (center[0] - origin[0]) * dir[2] - (center[2] - origin[2]) * dir[0];
    let radius = extent[0] * dir[2].abs() + extent[2] * dir[0].abs();
    across.abs() <= radius + 1e-8
}

/// Reserve the fixed scan budget for distinct boundaries, including the
/// regular grid. Coincident faces should never crowd out a later thin rung.
pub(crate) fn insert_ladder_cut(cuts: &mut [f64], n: &mut usize, y: f64) -> bool {
    if !(y > cuts[0] && y < cuts[*n - 1]) { return true; }
    let Err(i) = cuts[..*n].binary_search_by(|v| v.total_cmp(&y)) else { return true };
    if *n == cuts.len() { return false; }
    cuts.copy_within(i..*n, i + 1);
    cuts[i] = y;
    *n += 1;
    true
}

/// Shared bottom-up scan for humanoid normals and controller hit records.
/// Keep the first valid rung pair while checking for a visible truss.
pub(crate) struct LadderScan<T> {
    lower: Option<T>,
    selected: Option<T>,
    gap: f64,
    has_truss: bool,
}

impl<T> LadderScan<T> {
    pub(crate) fn new(has_truss: bool) -> Self {
        Self { lower: None, selected: None, gap: 0., has_truss }
    }

    pub(crate) fn sample(&mut self, spacing: f64, hit: Option<(T, bool)>) -> Option<T> {
        let Some((surface, truss)) = hit else {
            self.gap += spacing;
            return None;
        };
        if truss { return Some(surface); }
        if self.selected.is_some() { return None; }
        if self.lower.is_none() || self.gap > LADDER_MIN_GAP {
            if self.gap <= LADDER_MAX_GAP + 1e-9 {
                self.selected = self.lower.take();
            }
            self.lower = Some(surface);
        }
        self.gap = 0.;
        if self.has_truss { None } else { self.selected.take() }
    }

    pub(crate) fn finish(self) -> Option<T> { self.selected }
}

/// Prefer a visible truss, otherwise use the lower surface of the first
/// climbable gap, matching the controller's bottom-up rung scan.
pub(crate) fn ladder_ahead(world: &CollisionWorld, p: Vec3, dims: &Dimensions, dir: Vec3, scratch: &mut Vec<u32>) -> Option<Vec3> {
    let reach = body_radius(dims) + 0.75;
    let foot = p[1] - dims.root_half[1] - dims.leg;
    let top = p[1] + dims.root_half[1] + HEAD_ABOVE_ROOT;
    // All rays share the same horizontal extent. Query the grid once,
    // including the whole body even for tall avatars.
    let x = p[0] + dir[0] * reach;
    let z = p[2] + dir[2] * reach;
    world.query([p[0].min(x), foot, p[2].min(z)], [p[0].max(x), top, p[2].max(z)], scratch);
    if dir[0] != 0. && dir[2] != 0. {
        scratch.retain(|&id| {
            let c = world.collider(id);
            let extent = std::array::from_fn(|i| (c.maximum[i] - c.minimum[i]) * 0.5);
            ladder_strip_overlaps(p, dir, c.center, extent)
        });
    }
    if scratch.is_empty() { return None; }
    let count = (((top - foot) / LADDER_RAY_SPACING).ceil() as usize).clamp(2, 64);
    let mut cuts = [0.; 129];
    for (i, y) in cuts[..=count].iter_mut().enumerate() {
        *y = foot + (top - foot) * i as f64 / count as f64;
    }
    // Preserve regular samples for curved faces, but split intervals at
    // collider edges so thin rungs cannot disappear between samples.
    let mut n = count + 1;
    for &id in scratch.iter() {
        let c = world.collider(id);
        let tilted = c.rotation[3].abs().max(c.rotation[5].abs()) > 1e-7;
        let mut add = |y| { insert_ladder_cut(&mut cuts, &mut n, y); };
        if c.kind == crate::collision_world::ShapeKind::Ball {
            if !ball_rung(p,dir,reach,c.center,c.half,|y| insert_ladder_cut(&mut cuts,&mut n,y)) {
                break;
            }
        } else if c.kind == crate::collision_world::ShapeKind::Capsule {
            if !capsule_rung(p,dir,reach,c.center,c.rotation,c.half,|y| insert_ladder_cut(&mut cuts,&mut n,y)) {
                break;
            }
        } else if c.kind == crate::collision_world::ShapeKind::Cylinder {
            if let Some(edges) = cylinder_rung(p,dir,reach,c.center,c.rotation,c.half) {
                edges.for_each(add);
            } else {
                add(c.minimum[1]);
                add(c.maximum[1]);
            }
        } else if matches!(c.kind, crate::collision_world::ShapeKind::Wedge | crate::collision_world::ShapeKind::CornerWedge) {
            if !c.wedge_scan(p,dir,reach,|y| insert_ladder_cut(&mut cuts,&mut n,y)) {
                break;
            }
        } else if tilted && c.kind == crate::collision_world::ShapeKind::Block {
            for y in rung_faces(p, dir, reach, c.center, c.rotation, c.half).flatten() {
                add(y);
            }
        } else {
            add(c.minimum[1]);
            add(c.maximum[1]);
        }
        if n == cuts.len() { break; }
    }
    let cuts = &mut cuts[..n];
    let mut scan = LadderScan::new(scratch.iter().any(|&id| world.collider(id).climbable));
    for pair in cuts.windows(2) {
        if pair[1] - pair[0] <= 1e-9 { continue; }
        let y = (pair[0] + pair[1]) * 0.5;
        let hit = world
            .strip_ray([p[0], y, p[2]], dir, reach, scratch)
            .filter(|hit| hit.normal[1].abs() < 0.5);
        let sample = hit.map(|h| (h.normal, world.collider(h.collider).climbable));
        if let Some(normal) = scan.sample(pair[1] - pair[0], sample) {
            return Some(normal);
        }
    }
    scan.finish()
}

/// The outward normal of a climbable surface (a TrussPart, or rungs like a
/// ladder) right in front of the body, when the Humanoid climbs it.
fn truss_ahead(world: &CollisionWorld, p: Vec3, dims: &Dimensions, input: &Input, climbing: bool, scratch: &mut Vec<u32>) -> Option<Vec3> {
    let mv = [input.move_dir[0], 0.0, input.move_dir[2]];
    let len = (mv[0] * mv[0] + mv[2] * mv[2]).sqrt();
    // A climbing Humanoid faces what it climbs; otherwise it must walk into it.
    let dir = if len > 1e-3 && !climbing { [mv[0] / len, 0.0, mv[2] / len] } else { [input.facing[0], 0.0, input.facing[1]] };
    if !dir.iter().all(|v| v.is_finite()) || dir[0] == 0.0 && dir[2] == 0.0 {
        return None;
    }
    if !climbing && len <= 1e-3 {
        return None;
    }
    let normal = ladder_ahead(world, p, dims, dir, scratch)?;
    let toward = -(mv[0] * normal[0] + mv[2] * normal[2]);
    (climbing || toward > 0.2).then_some(normal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collision_world::{Collider, ShapeKind};
    const DEAD: u8 = 15;
    const I: [f64; 9] = [1., 0., 0., 0., 1., 0., 0., 0., 1.];
    const DT: f64 = 1.0 / 240.0;

    fn r15() -> Dimensions {
        Dimensions { root_half: [1.0, 1.0, 0.5], leg: 2.0 }
    }
    fn params() -> Params {
        Params::new(16.0, 196.2, DEFAULT_MAX_SLOPE_ANGLE)
    }
    fn input(dir: Vec3) -> Input {
        Input { move_dir: dir, may_walk: true, forced: None, mover_velocity: None, mover_axes: MoverAxes::Full, mover_max_accel: None, no_gravity: false, keep_velocity: false, facing: [0.0, -1.0], floor_hint: None }
    }
    fn block(center: Vec3, size: Vec3) -> Collider {
        Collider::new(ShapeKind::Block, center, I, size, false).unwrap()
    }
    fn floor_world(extra: Vec<Collider>) -> CollisionWorld {
        let mut c = vec![block([0.0, -0.5, 0.0], [400.0, 1.0, 400.0])];
        c.extend(extra);
        CollisionWorld::new(c)
    }
    fn run(world: &CollisionWorld, m: &mut Motion, inp: Input, seconds: f64) -> Vec<u8> {
        let mut s = Vec::new();
        let mut states = Vec::new();
        for _ in 0..(seconds / DT).round() as usize {
            m.step(world, &r15(), &params(), &inp, DT, &mut s);
            states.extend(m.take_transitions());
        }
        states
    }

    #[test]
    fn partial_movers_leave_free_axes_and_gravity_intact() {
        let world = CollisionWorld::new(Vec::new());
        let fall = params().gravity * DT;
        for (axes, expected) in [
            (MoverAxes::Line([1.,0.,0.]), [8.,2.-fall,3.]),
            (MoverAxes::Line([0.,1.,0.]), [1.,9.,3.]),
            (MoverAxes::Plane([0.,1.,0.]), [8.,2.-fall,10.]),
            (MoverAxes::Plane([1.,1.,0.]), [1.-fall*0.5,2.-fall*0.5,10.]),
        ] {
            let mut m = Motion::new([0.,100.,0.], [1.,2.,3.], false);
            let mut cmd = input([0.;3]);
            cmd.mover_velocity = Some([8.,9.,10.]);
            cmd.mover_axes = axes.normalized().unwrap();
            m.step(&world, &r15(), &params(), &cmd, DT, &mut vec![]);
            for i in 0..3 {
                assert!((m.velocity[i] - expected[i]).abs() < 1e-8, "{axes:?}: {:?}", m.velocity);
            }
        }
    }

    #[test]
    fn zero_budget_cannot_cancel_gravity() {
        for limit in [
            MoverLimit::Magnitude(0.),
            MoverLimit::PlaneAndLine { normal: [0.,1.,0.], plane: 0., line: Some(0.), line_gain: None },
        ] {
            let mut v = [0.;3];
            let mut acceleration = [0., -196.2, 0.];
            limit.drive(&mut v, &mut acceleration, [10.;3], [0.;3], DT);
            assert_eq!(v, [0.;3]);
            assert_eq!(acceleration, [0.,-196.2,0.]);
        }
    }

    #[test]
    fn legacy_gain_round_trips_and_applies_once_per_prediction_step() {
        let mut limit: MoverLimit = serde_json::from_str(
            r#"{"basis":[[1,0,0],[0,1,0],[0,0,1]],"caps":[null,0,12]}"#).unwrap();
        assert!(limit.valid());
        assert!(serde_json::to_value(limit).unwrap().get("gains").is_none());
        let MoverLimit::Axes { gains, .. } = &mut limit else { panic!() };
        *gains = Some([6.,0.,3.]);
        let restored: MoverLimit = serde_json::from_value(serde_json::to_value(limit).unwrap()).unwrap();
        assert_eq!(restored, limit);
        let mut cmd = input([0.;3]);
        cmd.mover_velocity = Some([12.,0.,20.]);
        cmd.mover_axes = MoverAxes::Plane([0.,1.,0.]);
        cmd.mover_max_accel = Some(restored);
        let mut m = Motion::new([0.,3.,0.], [0.;3], true);
        let world = floor_world(vec![]);
        for i in 1..=12 {
            m.step(&world, &r15(), &params(), &cmd, 1./60., &mut vec![]);
            assert!((m.velocity[0] - 12.*(1.-0.9_f64.powi(i))).abs() < 1e-8);
            assert!((m.velocity[2] - 0.2*i as f64).abs() < 1e-8);
        }
    }

    #[test]
    fn capped_drive_reaches_speed_mid_step_then_coasts() {
        let world = CollisionWorld::new(Vec::new());
        for steps in [1, 2, 7, 24] {
            for (axis, cap) in [([1.,0.,0.],40.), ([0.,1.,0.],params().gravity+40.)] {
                let mut m = Motion::new([0.,100.,0.], [0.;3], false);
                let mut cmd = input([0.;3]);
                cmd.mover_velocity = Some(axis.map(|a| a*2.));
                cmd.mover_axes = MoverAxes::Line(axis);
                cmd.mover_max_accel = Some(MoverLimit::Magnitude(cap));
                for _ in 0..steps {
                    m.step(&world, &r15(), &params(), &cmd, 0.1/steps as f64, &mut vec![]);
                }
                // 50 ms ramp at 40 studs/s² followed by 50 ms at 2 studs/s.
                let distance = dot_axis(m.position, axis) - 100.*axis[1];
                assert!((distance - 0.15).abs() < 1e-8, "{steps} {axis:?}: {distance}");
                assert!((dot_axis(m.velocity, axis) - 2.).abs() < 1e-8);
            }
        }
    }

    #[test]
    fn force_limited_drives_need_net_lift_and_integrate_over_the_whole_step() {
        let world = floor_world(vec![]);
        for n in [1, 6, 24] {
            for (target, cap, accel) in [
                ([0.,100.,0.], 150., [0.,0.,0.]),
                ([0.,100.,0.], params().gravity, [0.,0.,0.]),
                ([0.,100.,0.], params().gravity + 40., [0.,40.,0.]),
                ([100.,0.,0.], 30., [30.,0.,0.]),
            ] {
                let mut m = Motion::new([0.,3.,0.], [0.;3], true);
                let mut cmd = input([0.;3]);
                cmd.mover_velocity = Some(target);
                cmd.mover_axes = MoverAxes::Line(target).normalized().unwrap();
                cmd.mover_max_accel = Some(MoverLimit::Magnitude(cap));
                for _ in 0..n {
                    m.step(&world, &r15(), &params(), &cmd, 0.1/n as f64, &mut vec![]);
                    assert_eq!(m.grounded, accel[1] == 0., "cap={cap}, n={n}: {:?}", m.position);
                }
                for i in 0..3 {
                    let expected = [0.,3.,0.][i] + 0.005*accel[i];
                    assert!((m.position[i]-expected).abs() < 1e-8, "cap={cap} n={n}: {:?}",m.position);
                    assert!((m.velocity[i]-0.1*accel[i]).abs() < 1e-8);
                }
            }
        }
    }

    #[test]
    fn combined_movers_keep_independent_line_and_plane_budgets() {
        let limit = MoverLimit::PlaneAndLine { normal: [0.,1.,0.], plane: 50., line: Some(250.), line_gain: None };
        assert!(limit.valid());
        let mut v = [0.;3];
        let mut gravity = [0.,-200.,0.];
        limit.drive(&mut v, &mut gravity, [30.,50.,40.], [0.;3], 0.1);
        let end: Vec3 = std::array::from_fn(|i| v[i] + gravity[i]*0.1);
        for (actual, expected) in end.into_iter().zip([3.,5.,4.]) {
            assert!((actual-expected).abs() < 1e-8, "{end:?}");
        }
    }

    #[test]
    fn walking_only_steers_unconstrained_horizontal_directions() {
        let world = CollisionWorld::new(Vec::new());
        for (axes, expected) in [
            (MoverAxes::Line([0.,1.,0.]), [16.,4.,0.]),
            (MoverAxes::Line([1.,0.,1.]), [11.,-params().gravity*DT,-5.]),
            (MoverAxes::Plane([1.,0.,0.]), [16.,4.,3.]),
            (MoverAxes::Full, [3.,4.,3.]),
        ] {
            let mut m = Motion::new([0.,100.,0.], [0.;3], false);
            let mut cmd = input([1.,0.,0.]);
            cmd.mover_axes = axes.normalized().unwrap();
            cmd.mover_velocity = Some([3.,4.,3.]);
            m.step(&world, &r15(), &params(), &cmd, DT, &mut vec![]);
            for i in 0..3 {
                assert!((m.velocity[i] - expected[i]).abs() < 1e-8, "{axes:?}: {:?}", m.velocity);
            }
        }
    }

    #[test]
    fn tilted_mover_flight_is_independent_of_step_count() {
        let world = CollisionWorld::new(Vec::new());
        let duration = 0.25;
        for axes in [MoverAxes::Plane([1.,1.,0.]), MoverAxes::Line([0.,1.,-1.])] {
            let mut cmd = input([0.;3]);
            cmd.mover_axes = axes.normalized().unwrap();
            cmd.mover_velocity = Some([0.;3]);
            let a = cmd.mover_axes.apply([0.,-params().gravity,0.], [0.;3]);
            for steps in [1, 8, 60] {
                let start = [0.,100.,0.];
                let mut m = Motion::new(start, [0.;3], false);
                for _ in 0..steps {
                    m.step(&world, &r15(), &params(), &cmd, duration / steps as f64, &mut vec![]);
                }
                for i in 0..3 {
                    let expected = start[i] + 0.5 * a[i] * duration * duration;
                    assert!((m.position[i] - expected).abs() < 1e-8,
                        "{axes:?}, {steps} steps: {:?} axis {i} expected {expected}", m.position);
                    assert!((m.velocity[i] - a[i] * duration).abs() < 1e-8);
                }
            }
        }
    }

    #[test]
    fn unobstructed_rotating_rides_skip_segment_scans() {
        let world = floor_world(vec![block([50., 3., 0.], [1., 5., 5.])]);
        for yaw in [0.5, std::f64::consts::PI, std::f64::consts::TAU] {
            let spin = yaw / DT;
            let mut m = Motion::new([1., 3., 0.], [0.; 3], true);
            SIDE_QUERIES.with(|n| n.set(0));
            m.step_with_contacts(&world, &r15(), &params(), &input([0.; 3]), DT,
                &mut vec![], false, true, |_| ([8., 0., -spin], spin, [8., 0.]), |_, _| {});
            assert!((m.position[0] - yaw.cos() - 8.*DT).abs() < 1e-9);
            assert!((m.position[2] + yaw.sin()).abs() < 1e-9);
            assert_eq!(SIDE_QUERIES.with(|n| n.get()), 1);
        }
    }

    #[test]
    fn spinning_floor_full_turn_checks_walls_but_slow_turns_skip_extra_queries() {
        let world = floor_world(vec![block([0., 3., -1.3], [12., 6., 0.1])]);
        for yaw in [0.01, std::f64::consts::TAU] {
            let spin = yaw / DT;
            let mut m = Motion::new([1., 3., 0.], [0.; 3], true);
            let mut hits = Vec::new();
            SIDE_QUERIES.with(|n| n.set(0));
            m.step_with_contacts(&world, &r15(), &params(), &input([0.; 3]), DT,
                &mut vec![], false, true, |_| ([0., 0., -spin], spin, [0.; 2]),
                |id, hit| if id == 1 { hits.push(hit.unwrap().fraction); });
            let queries = SIDE_QUERIES.with(|n| n.get());
            if yaw < 1. {
                assert!(hits.is_empty());
                assert_eq!(queries, 0);
            } else {
                assert_eq!(hits.len(), 1);
                assert!((hits[0] - 1./12.).abs() < 0.002);
                assert!(queries <= 1 + 32 * MAX_SIDE_HITS);
            }
        }
    }

    #[test]
    fn moving_spinner_checks_walls_beyond_its_rotation_radius() {
        for sign in [-1., 1.] {
            let world = floor_world(vec![block([sign * 5., 3., 0.], [0.1, 6., 8.])]);
            let mut m = Motion::new([0., 3., 0.], [0.; 3], true);
            let spin = std::f64::consts::FRAC_PI_2 / DT;
            let drift = 1440. * sign;
            let mut hits = Vec::new();
            m.step_with_contacts(&world, &r15(), &params(), &input([0.; 3]), DT,
                &mut vec![], false, true, |_| ([drift, 0., spin], spin, [drift, 0.]),
                |id, hit| if id == 1 { hits.push(hit.unwrap().fraction); });
            assert_eq!(hits.len(), 1);
            assert!((m.position[0] - sign * 4.2).abs() < 1e-5);
            assert!(m.velocity[0].abs() < 1e-8);
        }
    }

    #[test]
    fn spinning_platform_checks_arc_instead_of_cutting_across_center() {
        for sign in [-1., 1.] {
            let spin = sign * std::f64::consts::PI / DT;
            let run = |wall| {
                let world = floor_world(vec![wall]);
                let mut m = Motion::new([2., 3., 0.], [0.; 3], true);
                let mut hits = Vec::new();
                m.step_with_contacts(&world, &r15(), &params(), &input([0.; 3]), DT,
                    &mut vec![], false, true, |_| ([0., 0., -2.*spin], spin, [0.; 2]),
                    |id, hit| if id == 1 { hits.push(hit.unwrap()); });
                (m, hits)
            };
            let (m, hits) = run(block([0., 3., 0.], [0.1, 6., 0.1]));
            assert!(hits.is_empty() && (m.position[0] + 2.).abs() < 1e-9, "{m:?}");
            let (_, hits) = run(block([0., 3., -1.8*sign], [12., 6., 0.1]));
            let first = hits.first().unwrap();
            assert!((first.fraction - 1./6.).abs() < 0.002, "{}", first.fraction);
            assert!((first.position[2] + sign).abs() < 1e-6);
            assert!((first.velocity[2] + 3f64.sqrt()*spin).abs() < 5.);
        }
    }

    #[test]
    fn rotating_diagonal_transport_respects_axis_limits_even_without_drift() {
        let world = floor_world(vec![]);
        let limit = TERMINAL_SPEED * 4.;
        for sign in [-1., 1.] {
            for drift in [[0.; 2], [0.001, 0.]] {
                let mut m = Motion::new([0., 3., 0.], [0.; 3], true);
                let spin = sign * std::f64::consts::FRAC_PI_4 / DT;
                m.step_with_contacts(&world, &r15(), &params(), &input([0.; 3]), DT,
                    &mut vec![], false, false, |_| ([limit, 0., limit], spin, drift), |_, _| {});
                let axis = if sign > 0. { 0 } else { 2 };
                assert_eq!(m.velocity[axis], limit);
                assert_eq!(m.position[axis], limit * DT);
                assert!(m.velocity[2 - axis].abs() < 0.01);
            }
        }
    }

    #[test]
    fn walking_and_fast_motion_stop_at_the_same_thin_rail_clearance() {
        for kind in [ShapeKind::Block, ShapeKind::Ball, ShapeKind::Cylinder] {
            let cross = [0., 0., -1., 0., 1., 0., 1., 0., 0.];
            let part = Collider::new(kind, [2.05, 3.125, 0.], cross, [6., 0.1, 0.1], false).unwrap();
            let world = floor_world(vec![part]);
            let mut m = Motion::new([1.25, 3., 0.], [0.; 3], true);
            run(&world, &mut m, input([1., 0., 0.]), 0.25);
            assert!((m.position[0] - 1.25).abs() < 1e-5, "{kind:?}: {m:?}");
            assert!(m.velocity[0].abs() < 1e-6 && m.grounded);
            run(&world, &mut m, input([-1., 0., 0.]), 0.125);
            assert!((m.position[0] + 0.75).abs() < 1e-5);
        }
    }

    #[test]
    fn fast_mover_grazes_a_tilted_rail_but_stops_on_a_direct_hit() {
        let rotation = [0.8, -0.6, 0., 0.6, 0.8, 0., 0., 0., 1.];
        let rail = Collider::new(ShapeKind::Block, [0., 3., 0.], rotation, [0.4, 0.2, 6.], false).unwrap();
        let world = floor_world(vec![rail]);
        let mut cmd = input([0.; 3]);
        cmd.mover_velocity = Some([0., 0., 1200.]);
        for clearance in [0., 1e-8] {
            let x = rail.maximum[0] + body_radius(&r15()) + clearance;
            let mut m = Motion::new([x, 3., -6.], [0.; 3], true);
            m.step(&world, &r15(), &params(), &cmd, DT, &mut vec![]);
            assert!((m.position[0] - x).abs() < 1e-9 && m.velocity[0].abs() < 1e-9, "{m:?}");
            assert!((m.position[2] + 1.).abs() < 1e-9);
        }
        let mut m = Motion::new([0., 3., -6.], [0.; 3], true);
        m.step(&world, &r15(), &params(), &cmd, DT, &mut vec![]);
        assert!((m.position[2] + 3.75).abs() < 1e-5 && m.velocity[2].abs() < 1e-5, "{m:?}");
    }

    #[test]
    fn fast_capsule_hits_round_and_tilted_obstacles_between_samples() {
        let c = std::f64::consts::FRAC_1_SQRT_2;
        let tilt = [1., 0., 0., 0., c, -c, 0., c, c];
        let cross = [0., 0., -1., 0., 1., 0., 1., 0., 0.];
        for (kind, rot, size) in [
            (ShapeKind::Ball, I, [0.1; 3]),
            (ShapeKind::Cylinder, cross, [6., 0.1, 0.1]),
            (ShapeKind::Block, tilt, [0.1, 0.05, 0.05]),
        ] {
            let part = Collider::new(kind, [2.05, 3.125, 0.], rot, size, false).unwrap();
            let world = floor_world(vec![part]);
            let mut cmd = input([0.; 3]);
            cmd.mover_velocity = Some([1200., 0., 0.]);
            let mut m = Motion::new([0., 3., 0.], [0.; 3], true);
            m.step(&world, &r15(), &params(), &cmd, DT, &mut vec![]);
            assert!((m.position[0] - 1.25).abs() < 1e-5, "{kind:?}: {m:?}");
            assert!(m.velocity[0].abs() < 1e-5);
        }
    }

    #[test]
    fn fast_mover_hits_rotated_rails_between_body_samples_but_clears_a_door() {
        let c = std::f64::consts::FRAC_1_SQRT_2;
        let rot = [c, 0., -c, 0., 1., 0., c, 0., c];
        let rail = Collider::new(ShapeKind::Block, [2.05 * c, 3.125, 2.05 * c],
            rot, [0.1, 0.05, 16.], false).unwrap();
        let mut cmd = input([0.; 3]);
        cmd.mover_velocity = Some([1200. * c, 0., 1200. * c]);
        let mut m = Motion::new([0., 3., 0.], [0.; 3], true);
        let mut rail_hit = None;
        m.step_with_contacts(&floor_world(vec![rail]), &r15(), &params(), &cmd, DT, &mut vec![],
            false, false, |_| ([0.; 3], 0., [0.; 2]), |id, hit| {
                if id == 1 { rail_hit = hit; }
            });
        let hit = rail_hit.unwrap();
        assert!((3.1 - 1e-8..=3.15 + 1e-8).contains(&hit.point[1]));
        assert!((hit.fraction - 0.25).abs() < 1e-6);
        assert!((m.position[0] - 1.25 * c).abs() < 1e-5, "{m:?}");
        assert!((m.position[2] - 1.25 * c).abs() < 1e-5);

        let door = floor_world(vec![
            block([2., 3., -1.26], [0.1, 6., 1.]),
            block([2., 3., 1.26], [0.1, 6., 1.]),
            block([2., 5.51, 0.], [0.1, 1., 2.]),
        ]);
        cmd.mover_velocity = Some([1200., 0., 0.]);
        let mut m = Motion::new([0., 3., 0.], [0.; 3], true);
        m.step(&door, &r15(), &params(), &cmd, DT, &mut vec![]);
        assert_eq!(m.position, [5., 3., 0.]);
    }

    #[test]
    fn fast_mover_slides_along_thin_walls_and_stops_in_a_corner() {
        let wall = block([2.05, 4., 0.], [0.1, 8., 20.]);
        let mut cmd = input([0.; 3]);
        cmd.mover_velocity = Some([1200., 0., 960.]);
        for corner in [false, true] {
            let mut obstacles = vec![wall];
            if corner {
                obstacles.push(block([0., 4., 3.05], [20., 8., 0.1]));
            }
            let world = floor_world(obstacles);
            let mut m = Motion::new([0., 3., 0.], [0.; 3], true);
            let mut hits = Vec::new();
            m.step_with_contacts(&world, &r15(), &params(), &cmd, DT, &mut vec![], false, false,
                |_| ([0.; 3], 0., [0.; 2]), |id, hit| {
                    if let Some(hit) = hit { hits.push((id, hit.fraction)); }
                });
            assert!((m.position[0] - 1.25).abs() < 1e-5, "{m:?}");
            assert!((m.position[2] - if corner { 2.25 } else { 4. }).abs() < 1e-5);
            assert_eq!(m.velocity, [0., 0., if corner { 0. } else { 960. }]);
            assert!(hits.iter().any(|&(i, t)| i == 1 && (t - 0.25).abs() < 1e-6), "{hits:?}");
            if corner {
                assert!(hits.iter().any(|&(i, t)| i == 2 && (t - 0.5625).abs() < 1e-6), "{hits:?}");
            }
        }
    }

    #[test]
    fn fast_fall_reuses_wall_probe_without_losing_contact_velocity() {
        let world = floor_world(vec![block([2.05, 8., 0.], [0.1, 16., 10.])]);
        let fast = Params::new(240., 0., DEFAULT_MAX_SLOPE_ANGLE);
        let mut m = Motion::new([0., 10., 0.], [240., -240., 0.], false);
        let mut hits = Vec::new();
        SIDE_QUERIES.with(|n| n.set(0));
        m.step_with_contacts(&world, &r15(), &fast, &input([1., 0., 0.]), 1./60.,
            &mut vec![], false, true, |_| ([0.; 3], 0., [0.; 2]),
            |id, hit| if let Some(c) = hit { hits.push((id, c)); });
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, 1);
        assert_eq!(hits[0].1.velocity, [240., -240., 0.]);
        assert!((hits[0].1.fraction - 1.25/4.).abs() < 1e-6);
        assert!((m.position[0] - 1.25).abs() < 1e-5);
        assert_eq!(SIDE_QUERIES.with(|n| n.get()), 1);
    }

    #[test]
    fn unobstructed_fast_fall_queries_each_flight_segment_once() {
        let world = floor_world(vec![block([100., 5., 0.], [1., 10., 10.])]);
        let fast = Params::new(240., 0., DEFAULT_MAX_SLOPE_ANGLE);
        for (height, expected) in [(10., 1), (5., 2)] {
            let mut m = Motion::new([0., height, 0.], [240., -240., 0.], false);
            SIDE_QUERIES.with(|n| n.set(0));
            m.step(&world, &r15(), &fast, &input([1., 0., 0.]), 1./60., &mut vec![]);
            assert_eq!(m.position, [4., (height - 4.).max(3.), 0.]);
            assert_eq!(SIDE_QUERIES.with(|n| n.get()), expected);
        }
    }

    #[test]
    fn wall_redirects_jump_head_away_from_unreachable_roofs() {
        let mut cfg = params();
        cfg.gravity = 4000.;
        for overhead in [true, false] {
            let roof_x = if overhead { 1. } else { 4. };
            let world = CollisionWorld::new(vec![
                block([1.8, 12., 0.], [0.1, 16., 4.]),
                block([roof_x, 17.3, 0.], [1., 1., 4.]),
            ]);
            let mut m = Motion::new([0., 10., 0.], [100., 200., 0.], false);
            let mut cmd = input([0.; 3]);
            cmd.keep_velocity = true;
            let mut roof = None;
            m.step_with_contacts(&world, &r15(), &cfg, &cmd, 0.1,
                &mut vec![], false, true, |_| ([0.; 3], 0., [0.; 2]), |id, hit| {
                    if id == 1 { roof = hit; }
                });
            assert_eq!(roof.is_some(), overhead, "{m:?}");
            if let Some(hit) = roof {
                assert!((hit.fraction - 0.4).abs() < 1e-6);
                assert!((hit.position[0] - 1.).abs() < 1e-4);
                assert!(hit.velocity[0].abs() < 1e-6);
            }
            assert!((m.position[0] - 1.).abs() < 1e-4);
            assert!((m.position[1] - if overhead { 7.6 } else { 10. }).abs() < 1e-5);
        }
    }

    #[test]
    fn clear_jump_reuses_both_wall_probes() {
        let world = floor_world(vec![block([100., 10., 0.], [1., 1., 4.])]);
        let mut cfg = params();
        cfg.gravity = 4000.;
        let mut m = Motion::new([0., 10., 0.], [100., 200., 0.], false);
        let mut cmd = input([0.; 3]);
        cmd.keep_velocity = true;
        SIDE_QUERIES.with(|n| n.set(0));
        m.step(&world, &r15(), &cfg, &cmd, 0.1, &mut vec![]);
        assert_eq!(SIDE_QUERIES.with(|n| n.get()), 2);
    }

    #[test]
    fn jump_lands_only_on_the_ledge_reachable_after_a_wall_hit() {
        let mut cfg = params();
        cfg.gravity = 4000.;
        for stop in [2.5, 6.] {
            for reachable in [true, false] {
                let deck = if reachable { stop } else { 9. };
                let world = CollisionWorld::new(vec![
                    block([stop + 0.8, 12., 0.], [0.1, 16., 4.]),
                    block([deck, 8.3, 0.], [0.6, 1., 4.]),
                ]);
                let mut m = Motion::new([0., 10., 0.], [100., 200., 0.], false);
                let mut cmd = input([0.; 3]);
                cmd.keep_velocity = true;
                let landing = m.step_with_contacts(&world, &r15(), &cfg, &cmd, 0.1,
                    &mut vec![], false, true, |_| ([0.; 3], 0., [0.; 2]), |_, _| {});
                assert_eq!(m.grounded, reachable, "{stop}: {m:?}");
                assert!((m.position[0] - stop).abs() < 1e-4, "{m:?}");
                if reachable {
                    let hit = landing.expect("ledge landing");
                    assert_eq!(m.floor.unwrap().collider, 1);
                    assert!((hit.fraction - 0.9).abs() < 1e-6);
                    assert!((hit.position[0] - stop).abs() < 1e-4);
                    assert!(hit.velocity[0].abs() < 1e-6);
                } else {
                    assert!(landing.is_none());
                }
            }
        }
    }

    #[test]
    fn wall_keeps_a_falling_character_over_a_narrow_ledge() {
        let world = CollisionWorld::new(vec![
            block([2.05, 5., 0.], [0.1, 12., 10.]),
            block([1.25, 1.5, 0.], [0.5, 1., 10.]),
        ]);
        let mut m = Motion::new([0., 9., 0.], [240., -240., 0.], false);
        let fast = Params::new(240., 0., DEFAULT_MAX_SLOPE_ANGLE);
        m.step(&world, &r15(), &fast, &input([1., 0., 0.]), 1./30., &mut vec![]);
        assert!(m.grounded && (m.position[1] - 5.).abs() < 1e-6, "{m:?}");
        assert_eq!(m.floor.unwrap().collider, 1);
    }

    #[test]
    fn wall_blocks_landing_on_a_distant_deck_and_reveals_lower_support() {
        for lower in [false, true] {
            let wall = block([2.05, 5., 0.], [0.1, 12., 10.]);
            let deck = block([4., 1.5, 0.], [1., 1., 10.]);
            let world = if lower { floor_world(vec![wall, deck]) }
                else { CollisionWorld::new(vec![wall, deck]) };
            let mut m = Motion::new([0., 9., 0.], [240., -240., 0.], false);
            let fast = Params::new(240., 0., DEFAULT_MAX_SLOPE_ANGLE);
            let hit = m.step_with_contacts(&world, &r15(), &fast, &input([1., 0., 0.]), 1./30.,
                &mut vec![], false, true, |_| ([0.; 3], 0., [0.; 2]), |_, _| {});
            assert_eq!(m.grounded, lower, "{m:?}");
            assert!((m.position[0] - 1.25).abs() < 1e-5);
            if lower {
                let c = hit.unwrap();
                assert_eq!(m.floor.unwrap().collider, 0);
                assert!((c.fraction - 0.75).abs() < 1e-6);
                assert!((c.point[0] - 1.25).abs() < 1e-5);
                assert_eq!(c.velocity, [0., -240., 0.]);
            } else {
                assert!(hit.is_none());
                assert!((m.position[1] - 1.).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn short_strides_only_sweep_during_fast_diagonal_flight() {
        let world = floor_world(vec![block([100., 5., 0.], [1., 10., 10.])]);
        for (grounded, vx, vy, expected) in [
            (true, 16., 0., 0), (false, 16., -16., 0),
            (false, 0., -480., 0), (false, 16., -480., 1),
        ] {
            let y = if grounded { 3. } else { 10. };
            let mut m = Motion::new([0., y, 0.], [vx, vy, 0.], grounded);
            let mut cmd = input([0.; 3]);
            cmd.keep_velocity = true;
            cmd.no_gravity = true;
            SIDE_QUERIES.with(|n| n.set(0));
            m.step(&world, &r15(), &params(), &cmd, DT, &mut vec![]);
            assert_eq!(SIDE_QUERIES.with(|n| n.get()), expected, "{vx} {vy}");
        }
    }

    #[test]
    fn short_stride_fall_clips_a_high_rail_before_landing() {
        // A normal walking stride is shorter than the body radius. At
        // terminal speed the head still passes the whole rail in one tick.
        let wall = block([0.81, 5.55, 0.], [0.1, 0.5, 10.]);
        let world = floor_world(vec![wall]);
        let mut cmd = input([0.; 3]);
        cmd.keep_velocity = true;
        cmd.no_gravity = true;
        for report in [false, true] {
            let mut m = Motion::new([0., 4.9, 0.], [16., -480., 4.], false);
            let mut hits = Vec::new();
            let landing = m.step_with_contacts(&world, &r15(), &params(), &cmd, DT,
                &mut vec![], false, report, |_| ([0.; 3], 0., [0.; 2]),
                |id, contact| if id == 1 { hits.push(contact.unwrap()); });
            assert!(m.grounded && (m.position[0] - 0.01).abs() < 1e-5, "{m:?}");
            assert_eq!(m.velocity, [0., 0., 4.]);
            assert!((m.position[2] - 4. * DT).abs() < 1e-9);
            assert_eq!(hits.len(), 1);
            assert!((hits[0].fraction - 0.15).abs() < 1e-8);
            assert_eq!(landing.is_some(), report);
            if let Some(c) = landing {
                assert!((c.position[0] - 0.01).abs() < 1e-5);
                assert_eq!(c.velocity, [0., -480., 4.]);
            }
        }
    }

    #[test]
    fn falling_past_a_high_wall_does_not_restore_blocked_momentum_at_landing() {
        let wall = block([2.05, 9., 0.], [0.1, 2., 10.]);
        let world = floor_world(vec![wall]);
        let mut m = Motion::new([0., 9., 0.], [240., -240., 0.], false);
        let mut cmd = input([0.; 3]);
        cmd.keep_velocity = true;
        let fast = Params::new(240., 0., DEFAULT_MAX_SLOPE_ANGLE);
        let landing = m.step_with_contacts(&world, &r15(), &fast, &cmd, 1./30.,
            &mut vec![], false, true, |_| ([0.; 3], 0., [0.; 2]), |_, _| {}).unwrap();
        assert!((landing.position[0] - 1.25).abs() < 1e-5 && landing.velocity[0].abs() < 1e-6);
        assert!((m.position[0] - 1.25).abs() < 1e-5 && m.velocity[0].abs() < 1e-6, "{m:?}");
    }

    #[test]
    fn passive_wall_slide_matches_a_step_split_at_touchdown() {
        let world = floor_world(vec![block([2.05, 9., 0.], [0.1, 2., 10.])]);
        let fast = Params::new(240., 0., DEFAULT_MAX_SLOPE_ANGLE);
        let mut cmd = input([0.; 3]);
        cmd.keep_velocity = true;
        for tangent in [-60., 60.] {
            let mut whole = Motion::new([0., 9., 0.], [240., -240., tangent], false);
            let mut split = whole.clone();
            let step = |m: &mut Motion, dt| m.step_with_contacts(&world, &r15(), &fast, &cmd, dt,
                &mut vec![], false, false, |_| ([0.; 3], 0., [0.; 2]), |_, _| {});
            step(&mut whole, 1./30.);
            step(&mut split, 1./40.);
            step(&mut split, 1./120.);
            assert!(whole.grounded && split.grounded);
            assert!((whole.position[2] - tangent / 30.).abs() < 1e-8);
            assert_eq!(whole.velocity, [0., 0., tangent]);
            assert_eq!(whole.velocity, split.velocity);
            for axis in 0..3 {
                assert!((whole.position[axis] - split.position[axis]).abs() < 1e-8);
            }
        }
    }

    #[test]
    fn commanded_motion_resumes_below_a_high_wall() {
        let world = floor_world(vec![block([2.05, 9., 0.], [0.1, 2., 10.])]);
        let fast = Params::new(240., 0., DEFAULT_MAX_SLOPE_ANGLE);
        for mover in [false, true] {
            let mut m = Motion::new([0., 9., 0.], [240., -240., 0.], false);
            let mut cmd = input([1., 0., 0.]);
            if mover { cmd.mover_velocity = Some(m.velocity); }
            m.step(&world, &r15(), &fast, &cmd, 1./30., &mut vec![]);
            assert!(m.grounded && (m.position[0] - 3.25).abs() < 1e-5);
            assert_eq!(m.velocity[0], 240.);
        }
    }

    #[test]
    fn translating_spinner_matches_two_steps_when_a_wall_shortens_the_fall() {
        let world = floor_world(vec![block([2.05, 9., 0.], [0.1, 2., 10.])]);
        let fast = Params::new(240., 0., DEFAULT_MAX_SLOPE_ANGLE);
        let mut whole = Motion::new([0., 9., 0.], [240., -240., 0.], false);
        let mut split = whole.clone();
        let step = |m: &mut Motion, dt: f64| {
            let [x, _, z] = m.position;
            let mut samples = 0;
            m.step_with_contacts(&world, &r15(), &fast, &input([1., 0., 0.]), dt,
                &mut vec![], false, false, |_| {
                    samples += 1;
                    ([10. + 24.*z, 0., -15. - 24.*x], 24., [10., -15.])
                }, |_, _| {});
            assert_eq!(samples, 1);
        };
        step(&mut whole, 1./30.);
        step(&mut split, 1./40.);
        step(&mut split, 1./120.);
        for i in [0, 2] {
            assert!((whole.position[i] - split.position[i]).abs() < 1e-8);
            assert!((whole.velocity[i] - split.velocity[i]).abs() < 1e-8);
        }
    }

    #[test]
    fn spinning_floor_uses_the_wall_clipped_landing_point() {
        let world = floor_world(vec![block([2.05, 9., 0.], [0.1, 2., 10.])]);
        let fast = Params::new(240., 0., DEFAULT_MAX_SLOPE_ANGLE);
        for spin in [-24., 24.] {
            for report in [false, true] {
                let mut m = Motion::new([0., 9., 0.], [240., -240., 0.], false);
                let hit = m.step_with_contacts(&world, &r15(), &fast, &input([1., 0., 0.]), 1./30.,
                    &mut vec![], false, report, |_| ([0.; 3], spin, [0.; 2]), |_, _| {});
                // The fall lasts 1/40 s; a rail shortens the flight from
                // six studs to 1.25. Only the last 1/120 s is on the floor.
                let x = 1.25 - 1e-6;
                let (s, c) = (spin / 120.).sin_cos();
                let expected = [x*c + 240.*s/spin, 3., -x*s - 240.*(1.-c)/spin];
                let velocity = [240.*c - x*spin*s, 0., -240.*s - x*spin*c];
                for i in [0, 2] {
                    assert!((m.position[i] - expected[i]).abs() < 1e-7, "{m:?}");
                    assert!((m.velocity[i] - velocity[i]).abs() < 1e-7);
                }
                assert_eq!(hit.is_some(), report);
                if let Some(hit) = hit {
                    assert!((hit.position[0] - x).abs() < 1e-8);
                    assert_eq!(hit.velocity, [0., -240., 0.]);
                }
            }
        }
    }

    #[test]
    fn reversing_belt_does_not_hide_an_airborne_wall_hit() {
        let wall = block([2.05, 3., 0.], [0.1, 6., 10.]);
        let world = floor_world(vec![wall]);
        let mut m = Motion::new([0., 5., 0.], [0., -240., 0.], false);
        let mut cmd = input([1., 0., 0.]);
        cmd.no_gravity = true;
        let mut hits = Vec::new();
        let fast = Params::new(240., 0., DEFAULT_MAX_SLOPE_ANGLE);
        // Without the wall the body moves two studs outward and back.
        let landing = m.step_with_contacts(&world, &r15(), &fast, &cmd, 1./60., &mut vec![], false, true,
            |_| ([-480., 0., 0.], 0., [0.; 2]), |id, hit| {
                if id == 1 { hits.push(hit.unwrap()); }
            }).unwrap();
        assert_eq!(hits.len(), 1);
        assert!((hits[0].fraction - 1.25/4.).abs() < 1e-6);
        assert_eq!(hits[0].velocity, [240., -240., 0.]);
        assert!((landing.position[0] - 1.25).abs() < 1e-5);
        assert_eq!(landing.velocity, [0., -240., 0.]);
        assert!((m.position[0] + 0.75).abs() < 1e-5, "{m:?}");
    }

    #[test]
    fn fast_ceiling_return_clears_low_rail_and_hits_wall_while_falling() {
        let roof = block([0., 7.25, 0.], [20., 0.5, 10.]);
        let rail = block([4.05, 3.6, 0.], [0.1, 0.2, 10.]);
        let wall = block([6.05, 3., 0.], [0.1, 6., 10.]);
        let world = floor_world(vec![roof, rail, wall]);
        let fast = Params::new(360., 180., DEFAULT_MAX_SLOPE_ANGLE);
        for watched in [false, true] {
            let mut m = Motion::new([0., 3., 0.], [360., 360., 0.], false);
            let mut hits = Vec::new();
            m.step_with_contacts(&world, &r15(), &fast, &input([1., 0., 0.]), 1./60.,
                &mut vec![], false, watched, |_| ([0.; 3], 0., [0.; 2]),
                |id, hit| if let Some(c) = hit { hits.push((id, c)); });
            assert!((m.position[0] - 5.25).abs() < 1e-5, "{m:?}");
            assert_eq!(hits.len(), 2);
            assert_eq!((hits[0].0, hits[1].0), (1, 3));
            let wall = &hits[1].1;
            let fall = (0.875 - hits[0].1.fraction) / 60.;
            assert!((wall.fraction - 0.875).abs() < 1e-6);
            assert!((wall.velocity[1] + 180. * fall).abs() < 1e-5);
            assert!((wall.position[1] - (5. - 90. * fall * fall)).abs() < 1e-5);
        }
    }

    #[test]
    fn fast_fall_clears_overhead_rail_after_touchdown_on_fixed_floor() {
        let rail = block([4.05, 5.3, 0.], [0.1, 0.2, 10.]);
        let wall = block([6.05, 3., 0.], [0.1, 6., 10.]);
        let world = floor_world(vec![rail, wall]);
        let fast = Params::new(360., 0., DEFAULT_MAX_SLOPE_ANGLE);
        for watched in [false, true] {
            for preserve in [false, true] {
                let mut m = Motion::new([0., 5., 0.], [360., -480., 0.], false);
                let mut cmd = input([1., 0., 0.]);
                cmd.keep_velocity = preserve;
                let mut hits = Vec::new();
                m.step_with_contacts(&world, &r15(), &fast, &cmd, 1./60., &mut vec![], false, watched,
                    |_| ([0.; 3], 0., [0.; 2]), |id, hit| if let Some(c) = hit { hits.push((id, c.fraction)); });
                assert!((m.position[0] - 5.25).abs() < 1e-5, "{m:?} {hits:?}");
                assert_eq!(hits.len(), 1);
                assert_eq!(hits[0].0, 2);
                assert!((hits[0].1 - 0.875).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn fast_belt_only_sweeps_at_floor_height_after_a_vertical_fall() {
        for watched in [false, true] {
            let rail = block([1.25, 5.7, 0.], [0.1, 0.2, 10.]);
            let wall = block([2.8, 3., 0.], [0.1, 6., 10.]);
            let world = floor_world(vec![rail, wall]);
            let mut m = Motion::new([0., 5., 0.], [0., -240., 0.], false);
            let mut cmd = input([0.; 3]);
            cmd.no_gravity = true;
            let mut contacts = Vec::new();
            m.step_with_contacts(&world, &r15(), &params(), &cmd, 1./60., &mut vec![], false, watched,
                |floor| if floor.is_some() { ([360., 0., 0.], 0., [0.; 2]) } else { ([0.; 3], 0., [0.; 2]) },
                |id, hit| if let Some(hit) = hit { contacts.push((id, hit.fraction)); });
            assert!((m.position[0] - 2.).abs() < 1e-5, "{m:?} {contacts:?}");
            assert_eq!(contacts.len(), 1);
            assert_eq!(contacts[0].0, 2);
            assert!((contacts[0].1 - 5./6.).abs() < 1e-6, "{contacts:?}");
        }
    }

    #[test]
    fn landing_report_matches_capped_airborne_path_on_both_axes() {
        let world = floor_world(vec![]);
        for sign in [-1., 1.] {
            let mut m = Motion::new([0., 5., 0.], [0.; 3], false);
            let mut cmd = input([0.; 3]);
            cmd.mover_velocity = Some([sign * 5000., -240., -sign * 3000.]);
            let hit = m.step_with_contacts(&world, &r15(), &params(), &cmd, 1./60.,
                &mut vec![], false, true, |_| ([0.; 3], 0., [0.; 2]), |_, _| {}).unwrap();
            assert!((hit.fraction - 0.5).abs() < 1e-6);
            for axis in [0, 2] {
                assert!((hit.point[axis] - m.position[axis] * hit.fraction).abs() < 1e-6,
                    "axis {axis}: {:?} vs {:?}", hit.point, m.position);
                assert_eq!(hit.position[axis], hit.point[axis]);
                assert_eq!(hit.velocity[axis], m.velocity[axis]);
            }
        }
    }

    #[test]
    fn landing_uses_current_mover_command_not_previous_vertical_speed() {
        let world = floor_world(vec![block([0., 4.95, 0.], [10., 0.1, 10.])]);
        let mut cmd = input([0.; 3]);
        cmd.mover_velocity = Some([0., -480., 0.]);
        let mut m = Motion::new([0., 14., 0.], [0., 20., 0.], false);
        m.step(&world, &r15(), &params(), &cmd, 1. / 60., &mut vec![]);
        assert!(m.grounded && (m.position[1] - 8.).abs() < 1e-6, "{m:?}");
        assert_eq!(m.velocity[1], 0.);
        cmd.mover_velocity = Some([0., 60., 0.]);
        m.step(&world, &r15(), &params(), &cmd, 1. / 60., &mut vec![]);
        assert!(!m.grounded && (m.position[1] - 9.).abs() < 1e-6, "{m:?}");
    }

    #[test]
    fn landing_uses_integrated_fall_distance() {
        let world = floor_world(vec![]);
        let mut m = Motion::new([0., 3.1, 0.], [0.; 3], false);
        let mut gravity = params();
        gravity.gravity = 900.;
        m.step(&world, &r15(), &gravity, &input([0.; 3]), 1. / 60., &mut vec![]);
        assert!(m.grounded && (m.position[1] - 3.).abs() < 1e-6, "{m:?}");
        assert_eq!(m.velocity[1], 0.);
    }

    #[test]
    fn stands_at_hip_height_and_walks_at_walk_speed() {
        let world = floor_world(vec![]);
        let mut m = Motion::new([0.0, 3.0, 0.0], [0.0; 3], true);
        run(&world, &mut m, input([0.0; 3]), 0.2);
        assert!((m.position[1] - 3.0).abs() < 1e-9 && m.grounded && m.state == RUNNING);
        run(&world, &mut m, input([1.0, 0.0, 0.0]), 1.0);
        assert!((m.position[0] - 16.0).abs() < 0.1, "{:?}", m.position);
        assert!((m.position[1] - 3.0).abs() < 1e-9);
    }

    #[test]
    fn jump_reports_jumping_freefall_landed_running_in_order() {
        let world = floor_world(vec![]);
        let mut m = Motion::new([0.0, 3.0, 0.0], [0.0; 3], true);
        let mut s = Vec::new();
        run(&world, &mut m, input([0.0; 3]), 0.1);
        assert!(m.request_jump(&world, &r15(), &params(), 50.0, &mut s));
        let states = run(&world, &mut m, input([0.0; 3]), 1.0);
        assert_eq!(states, vec![JUMPING, FREEFALL, LANDED, RUNNING]);
        // Peak height v^2 / 2g = 6.37 studs; total air time 2v/g = 0.51 s.
        assert!((m.position[1] - 3.0).abs() < 1e-9);
        // No double jump in the air.
        assert!(m.request_jump(&world, &r15(), &params(), 50.0, &mut s));
        run(&world, &mut m, input([0.0; 3]), 0.1);
        assert!(!m.request_jump(&world, &r15(), &params(), 50.0, &mut s));
    }

    #[test]
    fn descending_jump_cannot_restart_inside_spawn_settling_range() {
        let world = floor_world(vec![]);
        let mut m = Motion::new([0., 3., 0.], [0.; 3], true);
        let mut scratch = Vec::new();
        assert!(m.request_jump(&world, &r15(), &params(), 50., &mut scratch));
        run(&world, &mut m, input([0.; 3]), 0.48);
        assert_eq!(m.state, FREEFALL);
        assert!((3.01..5.5).contains(&m.position[1]) && m.velocity[1] < 0.);
        let before = m.velocity;
        assert!(!m.request_jump(&world, &r15(), &params(), 50., &mut scratch));
        assert_eq!(m.velocity, before);
        run(&world, &mut m, input([0.; 3]), 0.1);
        assert!(m.grounded);
        assert!(m.request_jump(&world, &r15(), &params(), 50., &mut scratch));
    }

    #[test]
    fn jumping_lasts_until_the_body_leaves_its_floor() {
        let world = floor_world(vec![]);
        let mut m = Motion::new([0.0, 3.0, 0.0], [0.0; 3], true);
        let mut s = Vec::new();
        assert!(m.request_jump(&world, &r15(), &params(), 50.0, &mut s));
        let mut jumping_steps = 0;
        while m.state == JUMPING {
            m.step(&world, &r15(), &params(), &input([0.0; 3]), DT, &mut s);
            jumping_steps += 1;
        }
        // 1.5 studs of ground snap at ~50 studs/s: about 30 ms (7-8 steps).
        assert!((6..=9).contains(&jumping_steps), "{jumping_steps}");
        assert_eq!(m.take_transitions(), vec![JUMPING, FREEFALL]);
    }

    #[test]
    fn a_body_placed_with_its_feet_in_the_floor_stands_up_onto_it() {
        // Live MM2 (2 Dec 2026): after a PivotTo the received pose left the
        // feet 1e-4 under the lobby floor's top (float rounding), and a round
        // spawn put the root 1.8 studs too low over the map floor; the old
        // top-face stepper skipped such embedded starts and fell forever.
        let world = floor_world(vec![]);
        for sunk in [1e-4, 1.8] {
            let mut m = Motion::new([0.0, 3.0 - sunk, 0.0], [0.0; 3], false);
            run(&world, &mut m, input([0.0; 3]), 0.5);
            assert!(m.grounded && (m.position[1] - 3.0).abs() < 1e-6, "sunk {sunk}: {:?}", m.position);
        }
    }

    #[test]
    fn steps_up_ledges_lower_than_the_hip_and_is_stopped_by_taller_ones() {
        // A 1.5-stud step at x=5 (hip height 2): walked onto.
        let world = floor_world(vec![block([10.0, 0.75, 0.0], [10.0, 1.5, 40.0])]);
        let mut m = Motion::new([0.0, 3.0, 0.0], [0.0; 3], true);
        let states = run(&world, &mut m, input([1.0, 0.0, 0.0]), 0.8);
        assert!(m.position[0] > 10.0 && (m.position[1] - 4.5).abs() < 1e-6, "{:?}", m.position);
        assert!(!states.contains(&FREEFALL));
        // A 3-stud wall: the body stops at it (root radius 0.75 from the face).
        let world = floor_world(vec![block([10.0, 1.5, 0.0], [10.0, 3.0, 40.0])]);
        let mut m = Motion::new([0.0, 3.0, 0.0], [0.0; 3], true);
        run(&world, &mut m, input([1.0, 0.0, 0.0]), 1.0);
        assert!((m.position[0] - 4.25).abs() < 0.01, "{:?}", m.position);
        assert!((m.position[1] - 3.0).abs() < 1e-6);
    }

    #[test]
    fn weightless_step_down_waits_for_real_conveyor_contact() {
        let world = floor_world(vec![]);
        let settings = Params::new(16., 0., 89.);
        for vy in [0., -60.] {
            let mut m = Motion::new([0., 3.5, 0.], [0., vy, 0.], true);
            let hit = m.step_with_contacts(&world, &r15(), &settings, &input([0.; 3]),
                1. / 60., &mut vec![], false, true, |floor| {
                    let speed = if floor.is_some() { 12. } else { 0. };
                    ([speed, 0., 0.], 0., [0.; 2])
                }, |_, _| {});
            if vy == 0. {
                assert!(!m.grounded && m.floor.is_none() && hit.is_none(), "{m:?}");
                assert_eq!(m.position, [0., 3.5, 0.]);
                assert_eq!(m.velocity, [0.; 3]);
            } else {
                assert!(m.grounded);
                assert!((hit.unwrap().fraction - 0.5).abs() < 1e-8);
                assert!((m.position[0] - 0.1).abs() < 1e-8);
                assert_eq!(m.velocity, [12., 0., 0.]);
            }
        }
    }

    #[test]
    fn first_unsupported_step_casts_past_snap_and_switches_belts_at_contact() {
        let world = floor_world(vec![]);
        let mut settings = Params::new(16., 0., 89.);
        settings.launch_drift = [12., 0.];
        let mut m = Motion::new([0., 5., 0.], [12., -180., 0.], true);
        let dt = 1. / 60.;
        let contact = m.step_with_contacts(&world, &r15(), &settings, &input([0.; 3]),
            dt, &mut vec![], false, true, |floor| {
                let x = if floor.is_some() { -6. } else { 0. };
                ([x, 0., 0.], 0., [0.; 2])
            }, |_, _| {}).expect("crossed a floor beyond ground snap");
        assert!((contact.fraction - 2. / 3.).abs() < 1e-8);
        assert_eq!(contact.velocity, [12., -180., 0.]);
        assert!((m.position[0] - 0.1).abs() < 1e-8, "{m:?}");
        assert_eq!(m.position[1], 3.);
        assert_eq!(m.velocity, [-6., 0., 0.]);
        assert!(m.grounded);
    }

    #[test]
    fn walks_down_stairs_without_freefall_and_falls_off_tall_ledges() {
        // Stairs: 1-stud steps down every 2 studs.
        let mut steps = vec![];
        for i in 0..5 {
            steps.push(block([i as f64 * 2.0 + 1.0, 5.0 - i as f64 - 0.5 - 4.5, 0.0], [2.0, 10.0, 10.0]));
        }
        let world = CollisionWorld::new(steps);
        let top = 5.0 - 0.5 - 4.5 + 5.0; // top of the first step
        let mut m = Motion::new([1.0, top + 3.0, 0.0], [0.0; 3], true);
        let states = run(&world, &mut m, input([1.0, 0.0, 0.0]), 0.5);
        assert!(!states.contains(&FREEFALL), "{states:?}");
        assert!(m.position[1] < top + 3.0 - 2.0);
        // A 5-stud drop: Freefall, then Landed, Running.
        let world = floor_world(vec![block([0.0, 2.5, 0.0], [10.0, 5.0, 10.0])]);
        let mut m = Motion::new([0.0, 8.0, 0.0], [0.0; 3], true);
        let states = run(&world, &mut m, input([1.0, 0.0, 0.0]), 1.0);
        assert_eq!(states, vec![FREEFALL, LANDED, RUNNING]);
        assert!((m.position[1] - 3.0).abs() < 1e-6);
    }

    #[test]
    fn takeoff_follows_a_running_character_up_and_down_a_ramp() {
        let rot = [0., 0., 1., 0., 1., 0., -1., 0., 0.];
        let wedge = Collider::new(ShapeKind::Wedge, [10., 5., 0.], rot, [10., 10., 20.], false).unwrap();
        let world = floor_world(vec![wedge]);
        for direction in [-1., 1.] {
            let mut m = Motion::new([10., 8., 0.], [0.; 3], true);
            run(&world, &mut m, input([direction, 0., 0.]), 0.04);
            assert!(m.grounded && m.floor.is_some());
            assert!(m.request_jump(&world, &r15(), &params(), 50., &mut Vec::new()), "{m:?}");
            assert_eq!(m.state, JUMPING);
        }
    }

    #[test]
    fn walks_up_and_down_a_wedge_ramp() {
        // Wedge 20 long, 10 high, rising toward +Z; rotated so it rises toward +X.
        let rot = [0.0, 0.0, 1.0, 0.0, 1.0, 0.0, -1.0, 0.0, 0.0];
        let wedge = Collider::new(ShapeKind::Wedge, [10.0, 5.0, 0.0], rot, [10.0, 10.0, 20.0], false).unwrap();
        let world = floor_world(vec![wedge]);
        let mut m = Motion::new([-2.0, 3.0, 0.0], [0.0; 3], true);
        let mut s = Vec::new();
        let mut states = Vec::new();
        for _ in 0..240 {
            m.step(&world, &r15(), &params(), &input([1.0, 0.0, 0.0]), DT, &mut s);
            states.extend(m.take_transitions());
            if m.position[0] > 1.0 && m.position[0] < 19.0 {
                // On the 26.6 degree slope the root keeps hip height above the slope.
                let slope = m.position[0] * 0.5;
                assert!((m.position[1] - (slope + 3.0)).abs() < 0.3, "{:?}", m.position);
            }
        }
        assert!(!states.contains(&FREEFALL), "{states:?}");
        assert!(m.position[0] > 13.5);
        // Too steep with MaxSlopeAngle 20: it can't stand on the ramp.
        let steep = Params::new(16.0, 196.2, 20.0);
        let mut m = Motion::new([10.0, 8.5, 0.0], [0.0; 3], false);
        for _ in 0..120 {
            m.step(&world, &r15(), &steep, &input([0.0; 3]), DT, &mut s);
        }
        assert!(m.position[0] < 9.0, "slides down: {:?}", m.position);
    }

    #[test]
    fn rotated_parts_cylinders_and_balls_are_their_real_shapes() {
        // A 45-degree rotated block: its bounding box would cover (6, 6) but the part doesn't.
        let c = std::f64::consts::FRAC_1_SQRT_2;
        let rot = [c, 0.0, c, 0.0, 1.0, 0.0, -c, 0.0, c];
        let diamond = Collider::new(ShapeKind::Block, [0.0, 2.5, 0.0], rot, [8.0, 5.0, 8.0], false).unwrap();
        let world = floor_world(vec![diamond]);
        let mut m = Motion::new([6.0, 3.0, 6.0], [0.0; 3], true);
        run(&world, &mut m, input([0.0; 3]), 0.2);
        assert!((m.position[1] - 3.0).abs() < 1e-6, "{:?}", m.position);
        // Standing on a lying cylinder's top (radius 2 at y=0, axis X).
        let world = CollisionWorld::new(vec![Collider::new(ShapeKind::Cylinder, [0.0, 0.0, 0.0], I, [20.0, 4.0, 4.0], false).unwrap()]);
        let mut m = Motion::new([0.0, 6.0, 0.0], [0.0; 3], false);
        run(&world, &mut m, input([0.0; 3]), 0.5);
        assert!((m.position[1] - 5.0).abs() < 1e-6 && m.grounded, "{:?}", m.position);
        // A ball doesn't fill its bounding box: past its curve the body falls to the floor.
        let world = floor_world(vec![Collider::new(ShapeKind::Ball, [0.0, 5.0, 0.0], I, [10.0, 10.0, 10.0], false).unwrap()]);
        let mut m = Motion::new([4.5, 13.0, 4.5], [0.0; 3], false);
        run(&world, &mut m, input([0.0; 3]), 2.0);
        assert!((m.position[1] - 3.0).abs() < 1e-6, "{:?}", m.position);
        // On its top it stands.
        let mut m = Motion::new([0.0, 13.5, 0.0], [0.0; 3], false);
        run(&world, &mut m, input([0.0; 3]), 1.0);
        assert!((m.position[1] - 13.0).abs() < 1e-6 && m.grounded, "{:?}", m.position);
    }

    #[test]
    fn disabling_jump_prevents_launch_and_preserves_support() {
        let world = floor_world(vec![]);
        let mut m = Motion::new([0., 3., 0.], [0.; 3], true);
        m.step(&world, &r15(), &params(), &input([0.; 3]), DT, &mut vec![]);
        m.state_enabled &= !(1 << JUMPING);
        let before = m.clone();
        assert!(!m.request_jump(&world, &r15(), &params(), 50., &mut vec![]));
        m.jump(50.);
        assert_eq!(m, before);
        m.state_enabled |= 1 << JUMPING;
        assert!(m.request_jump(&world, &r15(), &params(), 50., &mut vec![]));
        assert_eq!(m.state, JUMPING);
        assert_eq!(m.velocity[1], 50.);
    }

    #[test]
    fn disabled_climb_does_not_move_the_body_up_the_truss() {
        let truss = Collider::new(ShapeKind::Block, [0., 10., -2.], I, [2., 20., 2.], true).unwrap();
        let world = floor_world(vec![truss]);
        let mut m = Motion::new([0., 3., 0.5], [0.; 3], true);
        m.state_enabled &= !(1 << CLIMBING);
        let forward = input([0., 0., -1.]);
        run(&world, &mut m, forward, 0.25);
        assert!(m.grounded && (m.position[1] - 3.).abs() < 1e-8, "{m:?}");
        assert_eq!(m.state, RUNNING);
        m.state_enabled |= 1 << CLIMBING;
        run(&world, &mut m, forward, 0.25);
        assert!(m.position[1] > 3. && m.state == CLIMBING);
    }

    #[test]
    fn unknown_state_ids_do_not_alias_valid_states() {
        let mut m = Motion::new([0., 3., 0.], [0.; 3], true);
        for state in [32, 32 + FREEFALL, u8::MAX] {
            assert!(!m.allows_state(state));
            m.set_state(state);
            assert_eq!(m.state, RUNNING);
        }
        assert!(m.transitions().is_empty());
    }

    #[test]
    fn disabled_landing_keeps_floor_contact_and_skips_to_running() {
        let world = floor_world(vec![]);
        let mut m = Motion::new([0., 3.01, 0.], [0., -5., 0.], false);
        m.state_enabled &= !(1 << LANDED);
        m.step(&world, &r15(), &params(), &input([0.; 3]), DT, &mut vec![]);
        assert!(m.grounded && m.floor.is_some());
        assert_eq!(m.state, RUNNING);
        assert_eq!(m.take_transitions(), [RUNNING]);
    }

    #[test]
    fn disabled_forced_state_does_not_suppress_landing() {
        let world = floor_world(vec![]);
        let mut m = Motion::new([0., 3.01, 0.], [0., -5., 0.], false);
        m.state_enabled &= !(1 << SEATED);
        let mut cmd = input([0.; 3]);
        cmd.forced = Some(SEATED);
        m.step(&world, &r15(), &params(), &cmd, DT, &mut vec![]);
        assert!(m.grounded);
        assert_eq!(m.state, LANDED);
        assert_eq!(m.take_transitions(), [LANDED]);
    }

    #[test]
    fn climbs_a_truss_and_holds_without_input() {
        let truss = Collider::new(ShapeKind::Block, [0.0, 10.0, -2.0], I, [2.0, 20.0, 2.0], true).unwrap();
        let world = floor_world(vec![truss]);
        let mut m = Motion::new([0.0, 3.0, 0.5], [0.0; 3], true);
        let states = run(&world, &mut m, input([0.0, 0.0, -1.0]), 1.0);
        assert_eq!(states.first(), Some(&CLIMBING));
        // 0.7 * 16 = 11.2 studs per second.
        assert!((m.position[1] - 3.0 - 11.2).abs() < 0.6, "{:?}", m.position);
        // No input: it hangs on the truss; backward input climbs down.
        let y = m.position[1];
        run(&world, &mut m, input([0.0; 3]), 0.5);
        assert!((m.position[1] - y).abs() < 1e-9 && m.state == CLIMBING, "{:?}", m.position);
        run(&world, &mut m, input([0.0, 0.0, 1.0]), 0.5);
        assert!((m.position[1] - (y - 5.6)).abs() < 0.2 && m.state == CLIMBING, "{:?}", m.position);
        assert!((m.position[2] - 0.75).abs() < 0.3, "stays on the truss: {:?}", m.position);
        // At the bottom it stands and walks away.
        let states = run(&world, &mut m, input([0.0, 0.0, 1.0]), 1.0);
        assert!(states.contains(&RUNNING) && m.position[2] > 5.0, "{states:?} {:?}", m.position);
    }

    #[test]
    fn ladder_normal_belongs_to_the_reachable_rungs_not_a_low_side_wall() {
        let dir = [0.1_f64, 0., -0.99_f64.sqrt()];
        let side = block([0.55, 0.25, -0.5], [1., 0.5, 1.]);
        let rung = |y| block([0., y, -1.5], [3., 0.25, 0.5]);
        let world = floor_world(vec![side, rung(3.), rung(4.)]);
        let p = [0., 3., 0.];
        let mut scratch = Vec::new();
        let expected = Some([0., 0., 1.]);
        assert_eq!(ladder_ahead(&world, p, &r15(), dir, &mut scratch), expected);
        assert_eq!(truss_ahead(&world, p, &r15(), &input(dir), false, &mut scratch), expected);
    }

    #[test]
    fn tapered_rungs_use_the_thin_end_at_the_character() {
        for (kind,sign) in [(ShapeKind::Wedge,1.),(ShapeKind::CornerWedge,-1.)] {
            let rot = [0.,0.,sign,0.,1.,0.,-sign,0.,0.];
            let rung = |y| Collider::new(kind,[0.,y,-1.25],rot,[0.25,1.,2.],false).unwrap();
            let world = floor_world(vec![rung(1.5),rung(2.5)]);
            for (x,expected) in [(-0.94,true),(0.94,false),(-1.01,false)] {
                let hit = ladder_ahead(&world,[x,3.,0.],&r15(),[0.,0.,-1.],&mut vec![]);
                assert_eq!(hit.is_some(),expected,"{kind:?} at {x}");
            }
        }
    }

    #[test]
    fn round_rungs_remain_climbable_across_vertical_motion() {
        for kind in [ShapeKind::Cylinder, ShapeKind::Ball] {
            let rung = |y| Collider::new(kind,[0.,y,-1.25],I,[4.,0.125,0.125],false).unwrap();
            let world = floor_world(vec![rung(1.),rung(2.)]);
            for i in -8..=8 {
                let pos = [0.,3.+i as f64/128.,0.];
                assert!(ladder_ahead(&world,pos,&r15(),[0.,0.,-1.],&mut vec![]).is_some(),"{kind:?} offset {i}");
            }
        }
    }

    #[test]
    fn slanted_capsule_rungs_follow_the_character_across_the_barrel() {
        let (s,c) = 0.4_f64.sin_cos();
        let rot = [s,c,0.,-c,s,0.,0.,0.,1.];
        for width in [0.0625,0.125] {
            let rung = |y| Collider::new(ShapeKind::Capsule,[0.,y,-1.25],rot,[width,8.,0.0625],false).unwrap();
            for (gap, expected) in [(1.,true), (0.25,false), (2.25,false)] {
                let world = floor_world(vec![rung(1.),rung(1.+gap)]);
                for x in [0.,0.5,-0.5,0.13] {
                    let hit = ladder_ahead(&world,[x,3.,0.],&r15(),[0.,0.,-1.],&mut vec![]);
                    assert_eq!(hit.is_some(),expected,"x={x} spacing={gap} width={width}");
                }
            }
        }
    }

    #[test]
    fn slanted_cylinder_rungs_follow_the_axis_at_the_character() {
        let (s,c) = 0.4_f64.sin_cos();
        let rot = [c,-s,0.,s,c,0.,0.,0.,1.];
        let rung = |y| Collider::new(ShapeKind::Cylinder,[0.,y,-1.25],rot,[8.,0.0625,0.0625],false).unwrap();
        for (gap, expected) in [(1.,true), (0.25,false), (2.25,false)] {
            let world = floor_world(vec![rung(1.),rung(1.+gap)]);
            for x in [0.,0.5,-0.5] {
                let hit = ladder_ahead(&world,[x,3.,0.],&r15(),[0.,0.,-1.],&mut vec![]);
                assert_eq!(hit.is_some(),expected,"x={x} spacing={gap}");
            }
        }
    }

    #[test]
    fn slanted_rungs_use_the_height_at_the_avatar() {
        let (s,c) = 0.4_f64.sin_cos();
        let rot = [c,-s,0.,s,c,0.,0.,0.,1.];
        let rung = |y| Collider::new(ShapeKind::Block,[0.,y,-1.5],rot,[8.,0.0625,0.5],false).unwrap();
        for (spacing, expected) in [(1.,true),(0.25,false),(2.25,false)] {
            let world = floor_world(vec![rung(1.), rung(1.+spacing)]);
            for x in [-0.5,0.,0.5] {
                let hit = ladder_ahead(&world,[x,3.,0.],&r15(),[0.,0.,-1.],&mut vec![]);
                assert_eq!(hit.is_some(), expected, "x={x} spacing={spacing}");
            }
        }
    }

    #[test]
    fn diagonal_ladder_scan_skips_side_clutter() {
        let dir = [0.6, 0., -0.8];
        let mut parts: Vec<_> = (0..100).map(|i|
            block([0.8, 3. + i as f64 * 0.015, -0.1], [0.1, 0.01, 0.1])
        ).collect();
        for y in [1.,2.] {
            parts.push(block([0.6,y,-0.8], [1.,0.0625,0.25]));
        }
        let world = floor_world(parts);
        assert_eq!(ladder_ahead(&world, [0.,3.,0.], &r15(), dir, &mut vec![]), Some([0.,0.,1.]));
    }

    #[test]
    fn thin_ladder_rungs_survive_motion_and_respect_gap_limits() {
        let forward = [0., 0., -1.];
        let rung = |y| block([0., y, -1.75], [3., 0.0625, 1.]);
        for gap in [0.25, 0.3125, 1., 2., 2.0625] {
            let world = floor_world(vec![rung(1.), rung(1.0625 + gap)]);
            for y in [3., 3.07, 3.125, 3.23] {
                let hit = ladder_ahead(&world, [0., y, 0.], &r15(), forward, &mut vec![]);
                assert_eq!(hit.is_some(), gap > 0.3 && gap <= 2., "gap={gap}, y={y}");
            }
        }
        let mut rungs: Vec<_> = (1..20).map(|i| rung(i as f64)).collect();
        let wall = block([0., 10., -1.], [4., 20., 0.25]);
        rungs.push(wall);
        let covered = floor_world(rungs.clone());
        assert!(ladder_ahead(&covered, [0.,3.,0.], &r15(), forward, &mut vec![]).is_none());
        rungs.pop();
        let mut m = Motion::new([0., 3., 0.], [0.; 3], true);
        let states = run(&floor_world(rungs), &mut m, input(forward), 1.);
        assert_eq!(states.first(), Some(&CLIMBING), "{states:?}");
        assert!(m.position[1] > 10., "{:?}", m.position);
    }

    #[test]
    fn climbs_ladder_rungs_but_not_a_plain_wall() {
        // NDS-style ladder: 3x1x1 rungs every 2 studs, in front of the body (-Z).
        let mut rungs = vec![];
        for i in 0..10 {
            rungs.push(block([0.0, 1.5 + 2.0 * i as f64, -1.75], [3.0, 1.0, 1.0]));
        }
        let world = floor_world(rungs);
        let mut m = Motion::new([0.0, 3.0, 0.0], [0.0; 3], true);
        let states = run(&world, &mut m, input([0.0, 0.0, -1.0]), 1.0);
        assert_eq!(states.first(), Some(&CLIMBING), "{states:?}");
        assert!(m.position[1] > 10.0, "{:?}", m.position);
        // A solid wall of the same size stops the body; it stays Running.
        let world = floor_world(vec![block([0.0, 10.0, -1.75], [3.0, 20.0, 1.0])]);
        let mut m = Motion::new([0.0, 3.0, 0.0], [0.0; 3], true);
        let states = run(&world, &mut m, input([0.0, 0.0, -1.0]), 1.0);
        assert!(states.is_empty() && m.state == RUNNING && (m.position[1] - 3.0).abs() < 1e-9, "{states:?} {:?}", m.position);
    }

    #[test]
    fn seated_and_platform_standing_do_not_walk_and_forced_states_hold() {
        let world = floor_world(vec![]);
        let mut m = Motion::new([0.0, 3.0, 0.0], [0.0; 3], true);
        let mut inp = input([1.0, 0.0, 0.0]);
        inp.may_walk = false;
        inp.forced = Some(SEATED);
        let states = run(&world, &mut m, inp, 0.5);
        assert_eq!(states, vec![SEATED]);
        assert!(m.position[0].abs() < 1e-9);
        let mut inp = input([0.0; 3]);
        inp.forced = Some(DEAD);
        run(&world, &mut m, inp, 0.5);
        assert_eq!(m.state, DEAD);
    }

    #[test]
    fn floor_interrupts_braking_before_lift_would_reverse_in_free_air() {
        let world = floor_world(vec![]);
        let mut cmd = input([0.; 3]);
        cmd.mover_velocity = Some([0., 100., 0.]);
        cmd.mover_axes = MoverAxes::Line([0., 1., 0.]);
        cmd.mover_max_accel = Some(MoverLimit::Magnitude(params().gravity + 100.));
        // At 20 ms the floor cancels the remaining -2 studs/s. A free
        // body would still be descending at the end of a 30 ms step.
        for steps in [1, 3] {
            let mut m = Motion::new([0., 3.06, 0.], [0., -4., 0.], false);
            for _ in 0..steps {
                m.step(&world, &r15(), &params(), &cmd, 0.03 / steps as f64, &mut vec![]);
            }
            assert!((m.position[1] - 3.005).abs() < 1e-7, "{m:?}");
            assert!((m.velocity[1] - 1.).abs() < 1e-7);
            assert!(!m.grounded);
        }
    }

    #[test]
    fn jumping_body_hits_high_rails_before_and_after_the_apex() {
        let mut cfg = params();
        cfg.gravity = 4000.;
        for fraction in [0.25, 0.75] {
            let x = 10. * fraction;
            let rail = block([x + 0.76, 14.85, 0.], [0.02, 0.2, 4.]);
            let mut m = Motion::new([0., 10., 0.], [100., 200., 0.], false);
            let mut cmd = input([0.; 3]);
            cmd.keep_velocity = true;
            let mut wall = None;
            m.step_with_contacts(&CollisionWorld::new(vec![rail]), &r15(), &cfg, &cmd, 0.1,
                &mut vec![], false, true, |_| ([0.; 3], 0., [0.; 2]), |_, hit| {
                    if hit.as_ref().is_some_and(|c| c.normal[0] < -0.99) { wall = hit; }
                });
            assert!((m.position[0] - x).abs() < 0.001, "{fraction}: {:?}", m.position);
            let hit = wall.expect("rail contact");
            assert!((hit.fraction - fraction).abs() < 1e-6);
            assert!((hit.position[1] - 13.75).abs() < 1e-6);
            assert!((hit.velocity[1] - (200. - 400. * fraction)).abs() < 1e-6);
        }
    }

    #[test]
    fn rising_lift_reports_ceiling_time_during_acceleration_and_coast() {
        for initial in [0., 4.] {
            for time in [0.001, 0.004] {
                let ramp = f64::min(time, (10. - initial) / 4000.);
                let speed = initial + 4000. * ramp;
                let rise = (initial + speed) * 0.5 * ramp + speed * (time - ramp);
                let roof = block([0., 5.1 + rise, 0.], [4., 0.2, 4.]);
                let mut m = Motion::new([0., 3., 0.], [0., initial, 0.], initial == 0.);
                let mut cmd = input([0.; 3]);
                cmd.mover_velocity = Some([0., 10., 0.]);
                cmd.mover_axes = MoverAxes::Line([0., 1., 0.]);
                cmd.mover_max_accel = Some(MoverLimit::Magnitude(params().gravity + 4000.));
                let mut first = None;
                m.step_with_contacts(&floor_world(vec![roof]), &r15(), &params(), &cmd, DT,
                    &mut vec![], false, true, |_| ([0.; 3], 0., [0.; 2]), |id, hit| {
                        if id == 1 && first.is_none() { first = hit; }
                    });
                let hit = first.expect("lift reached roof");
                assert!((hit.fraction * DT - time).abs() < 1e-8, "{initial}: {}", hit.fraction * DT);
                assert!((hit.velocity[1] - speed).abs() < 1e-6);
                assert!((m.position[1] - 3. - rise).abs() < 2e-6);
            }
        }
    }

    #[test]
    fn independent_vertical_budgets_preserve_the_true_reversal_and_coast() {
        let cap = params().gravity + 4000.;
        let world = CollisionWorld::new(vec![block([0., 10.3, 0.], [10., 0.2, 10.])]);
        for limit in [
            MoverLimit::Axes {
                basis: [[0., 0., 1.], [1., 0., 0.], [0., -1., 0.]],
                caps: [Some(1.), Some(2.), Some(cap)], gains: None,
            },
            MoverLimit::PlaneAndLine {
                normal: [0., -1., 0.], plane: 5., line: Some(cap), line_gain: None,
            },
        ] {
            for axes in [MoverAxes::Full, MoverAxes::Line([0., 1., 0.])] {
                let mut cmd = input([0.; 3]);
                cmd.mover_velocity = Some([0., 100., 0.]);
                cmd.mover_axes = axes;
                cmd.mover_max_accel = Some(limit);
                // Start beside the roof and move beneath it during the drop.
                let mut m = Motion::new([-6., 10., 0.], [60., -200., 0.], false);
                let mut roof = None;
                m.step_with_contacts(&world, &r15(), &params(), &cmd, 0.1,
                    &mut vec![], false, true, |_| ([0.; 3], 0., [0.; 2]), |_, hit| {
                        if roof.is_none() && hit.as_ref().is_some_and(|c| c.normal[1] < -0.99) { roof = hit; }
                    });
                // 50 ms to stop at y=5, 25 ms to reach y=6.25, then 19.5 ms at 100.
                let hit = roof.expect("ceiling on the coast");
                assert!((hit.fraction - 0.945).abs() < 1e-6, "{axes:?} {limit:?}: {}", hit.fraction);
                assert!((hit.velocity[1] - 100.).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn braking_lift_follows_wall_slide_when_checking_roof_clearance() {
        for (stop, cap, height, clear) in [(3., 1000., 8.2, 10.), (6., 1000., 8.2, 10.), (7.6, 100., 7.75, 8.75)] {
            for overhead in [true, false] {
                let roof_x = if overhead { stop } else { 9. };
                let world = CollisionWorld::new(vec![
                    block([stop + 0.8, 8., 0.], [0.1, 16., 4.]),
                    block([roof_x, height + 2.1, 0.], [0.6, 0.2, 4.]),
                ]);
                let mut cmd = input([0.; 3]);
                cmd.mover_velocity = Some([0., cap, 0.]);
                cmd.mover_axes = MoverAxes::Line([0., 1., 0.]);
                cmd.mover_max_accel = Some(MoverLimit::Magnitude(params().gravity + 4000.));
                let mut m = Motion::new([0., 10., 0.], [100., -200., 0.], false);
                let mut roof = None;
                m.step_with_contacts(&world, &r15(), &params(), &cmd, 0.1,
                    &mut vec![], false, true, |_| ([0.; 3], 0., [0.; 2]), |id, hit| {
                        if id == 1 && roof.is_none() && hit.as_ref().is_some_and(|c| c.normal[1] < -0.99) { roof = hit; }
                    });
                assert_eq!(roof.is_some(), overhead, "{stop}: {m:?}");
                if let Some(hit) = roof {
                    assert!((hit.fraction - 0.9).abs() < 1e-6, "{stop}: {} {:?}", hit.fraction, hit.position);
                    assert!((hit.position[0] - stop).abs() < 1e-4);
                    assert!(hit.velocity[0].abs() < 1e-6);
                }
                assert!((m.position[1] - if overhead { height } else { clear }).abs() < 1e-5, "{stop}: {m:?}");
            }
        }
    }

    #[test]
    fn clear_braking_lift_queries_once_per_leg() {
        let world = CollisionWorld::new(vec![block([100., 6., 0.], [1., 2., 4.])]);
        let mut cmd = input([0.; 3]);
        cmd.mover_velocity = Some([0., 1000., 0.]);
        cmd.mover_axes = MoverAxes::Line([0., 1., 0.]);
        cmd.mover_max_accel = Some(MoverLimit::Magnitude(params().gravity + 4000.));
        let mut m = Motion::new([0., 10., 0.], [100., -200., 0.], false);
        SIDE_QUERIES.with(|n| n.set(0));
        m.step(&world, &r15(), &params(), &cmd, 0.1, &mut vec![]);
        assert_eq!(SIDE_QUERIES.with(|n| n.get()), 2);
        assert_eq!(m.position, [10., 10., 0.]);
    }

    #[test]
    fn braking_lift_hits_thin_rails_on_both_legs_of_the_arc() {
        for fraction in [0.25, 0.75] {
            let x = 10. * fraction;
            let rail = block([x + 0.76, 6.1, 0.], [0.02, 0.2, 4.]);
            let mut cmd = input([0.; 3]);
            cmd.mover_velocity = Some([0., 1000., 0.]);
            cmd.mover_axes = MoverAxes::Line([0., 1., 0.]);
            cmd.mover_max_accel = Some(MoverLimit::Magnitude(params().gravity + 4000.));
            let mut m = Motion::new([0., 10., 0.], [100., -200., 0.], false);
            let mut wall = None;
            m.step_with_contacts(&CollisionWorld::new(vec![rail]), &r15(), &params(), &cmd, 0.1,
                &mut vec![], false, true, |_| ([0.; 3], 0., [0.; 2]), |_, hit| {
                    if wall.is_none() { wall = hit; }
                });
            assert!((m.position[0] - x).abs() < 0.001, "{fraction}: {:?}", m.position);
            let hit = wall.expect("rail contact");
            assert!((hit.fraction - fraction).abs() < 1e-6);
            assert!((hit.position[1] - 6.25).abs() < 1e-6);
        }
    }

    #[test]
    fn braking_lift_wall_reports_follow_the_floor_ramp_and_coast() {
        for speed in [10., 100.] {
            for (time, height, vy) in [
                (0.01, 3.025, -3.), (0.022, 3.0002, 0.2), (0.027, 3.00225, 0.5)
            ] {
                let wall = block([speed * time + 0.8, 4., 0.], [0.1, 10., 8.]);
                let mut cmd = input([0.; 3]);
                cmd.mover_velocity = Some([0., 0.5, 0.]);
                cmd.mover_axes = MoverAxes::Line([0., 1., 0.]);
                cmd.mover_max_accel = Some(MoverLimit::Magnitude(params().gravity + 100.));
                let mut m = Motion::new([0., 3.06, 0.], [speed, -4., 0.], false);
                let mut wall_hit = None;
                m.step_with_contacts(&floor_world(vec![wall]), &r15(), &params(), &cmd, 0.03,
                    &mut vec![], false, true, |_| ([0.; 3], 0., [0.; 2]), |id, hit| {
                        if id == 1 && wall_hit.is_none() { wall_hit = hit; }
                    });
                let hit = wall_hit.expect("wall impact");
                assert!((hit.fraction * 0.03 - time).abs() < 1e-7);
                assert!((hit.velocity[1] - vy).abs() < 1e-7, "{time}: {}", hit.velocity[1]);
                assert!((hit.position[1] - height).abs() < 1e-7, "{time}: {}", hit.position[1]);
            }
        }
    }

    #[test]
    fn interrupted_lift_coasts_at_target_and_reports_ceiling_time() {
        let mut cmd = input([0.; 3]);
        cmd.mover_velocity = Some([0., 0.5, 0.]);
        cmd.mover_axes = MoverAxes::Line([0., 1., 0.]);
        cmd.mover_max_accel = Some(MoverLimit::Magnitude(params().gravity + 100.));
        for roof in [false, true] {
            let blocks = if roof { vec![block([0., 5.2525, 0.], [8., 0.5, 8.])] } else { vec![] };
            let mut m = Motion::new([0., 3.06, 0.], [0., -4., 0.], false);
            let mut ceiling = None;
            m.step_with_contacts(&floor_world(blocks), &r15(), &params(), &cmd, 0.03,
                &mut vec![], false, true, |_| ([0.; 3], 0., [0.; 2]), |id, hit| {
                    if id == 1 { ceiling = hit; }
                });
            // 20 ms falling, 5 ms accelerating, then up to 5 ms at 0.5.
            if roof {
                let hit = ceiling.unwrap();
                assert!((hit.fraction * 0.03 - 0.0275).abs() < 1e-7);
                assert!((hit.velocity[1] - 0.5).abs() < 1e-7);
            } else {
                assert!((m.position[1] - 3.00375).abs() < 1e-7, "{m:?}");
                assert_eq!(m.velocity[1], 0.5);
            }
        }
    }

    #[test]
    fn braking_lift_can_touch_floor_then_ceiling_in_one_step() {
        // Speed -4, acceleration +100: floor at 20 ms (speed -2),
        // then 0.18 studs of lift to the ceiling over another 60 ms.
        for hint in [false, true] {
            for roof in [false, true] {
                let blocks = if roof { vec![block([0., 5.43, 0.], [8., 0.5, 8.])] } else { vec![] };
                let world = if hint { CollisionWorld::new(blocks) } else { floor_world(blocks) };
                let mut cmd = input([0.; 3]);
                cmd.floor_hint = hint.then_some((0., [0.; 2], 4.));
                cmd.mover_velocity = Some([0., 100., 0.]);
                cmd.mover_axes = MoverAxes::Line([0., 1., 0.]);
                cmd.mover_max_accel = Some(MoverLimit::Magnitude(params().gravity + 100.));
                let mut m = Motion::new([0., 3.06, 0.], [2., -4., 0.], false);
                let mut hits = vec![];
                m.step_with_contacts(&world, &r15(), &params(), &cmd, 0.1,
                    &mut vec![], false, true, |_| ([0.; 3], 0., [0.; 2]), |_, contact| {
                        if let Some(c) = contact { hits.push((c.fraction, c.velocity[1])); }
                    });
                assert_eq!(hits.len(), (!hint as usize) + roof as usize, "{hits:?}");
                if !hint {
                    assert!((hits[0].0 - 0.2).abs() < 1e-8 && (hits[0].1 + 2.).abs() < 1e-8);
                }
                if roof {
                    let (t, vy) = hits.pop().unwrap();
                    assert!((t - 0.8).abs() < 1e-8 && (vy - 6.).abs() < 1e-8, "{t} {vy}");
                }
                assert!(!m.grounded && m.floor.is_none());
                assert!((m.position[1] - if roof { 3.18 } else { 3.32 }).abs() < 1e-8);
                assert!((m.velocity[1] - if roof { 0. } else { 8. }).abs() < 1e-8);
            }
        }
    }

    #[test]
    fn lift_from_rest_hits_ceiling_at_half_time_and_stays_in_contact() {
        let world = CollisionWorld::new(vec![block([0., 5.375, 0.], [8., 0.5, 8.])]);
        let mut cmd = input([0.; 3]);
        cmd.mover_velocity = Some([0., 100., 0.]);
        cmd.mover_axes = MoverAxes::Line([0., 1., 0.]);
        cmd.mover_max_accel = Some(MoverLimit::Magnitude(params().gravity + 100.));
        for horizontal in [0., 2.] {
            let mut m = Motion::new([0., 3., 0.], [horizontal, 0., 0.], false);
            for (fraction, speed) in [(0.5, 5.), (0., 0.), (0., 0.)] {
                let mut head = None;
                m.step_with_contacts(&world, &r15(), &params(), &cmd, 0.1,
                    &mut vec![], false, true, |_| ([0.; 3], 0., [0.; 2]), |_, contact| {
                        if let Some(c) = contact.filter(|c| c.normal[1] < -0.9) {
                            head = Some((c.fraction, c.velocity[1]));
                        }
                    });
                let (t, vy) = head.expect("lift must contact roof");
                assert!((t - fraction).abs() < 1e-8 && (vy - speed).abs() < 1e-8, "{t} {vy}");
                assert!((m.position[1] - 3.125).abs() < 1e-8);
                assert_eq!(m.velocity[1], 0.);
            }
        }
    }

    #[test]
    fn predicted_jump_returns_to_hinted_floor_after_ceiling_hit() {
        let world = CollisionWorld::new(vec![block([0., 5.375, 0.], [8., 0.5, 8.])]);
        let mut m = Motion::new([0., 3., 0.], [0.; 3], true);
        let mut inp = input([0.; 3]);
        inp.floor_hint = Some((0., [0.; 2], 4.));
        m.jump(120.);
        m.step(&world, &r15(), &Params::new(16., 1800., 89.), &inp, 1./60., &mut Vec::new());
        assert!(m.grounded && m.state == LANDED);
        assert_eq!(m.floor.unwrap().collider, u32::MAX);
        assert_eq!(m.position[1], 3.);
        assert_eq!(m.velocity[1], 0.);
    }

    #[test]
    fn a_floor_hint_holds_the_body_where_the_world_has_no_floor() {
        let world = CollisionWorld::new(vec![]);
        let mut m = Motion::new([0.0, 3.0, 0.0], [0.0; 3], true);
        let mut inp = input([1.0, 0.0, 0.0]);
        inp.floor_hint = Some((0.0, [0.0, 0.0], 256.0));
        let states = run(&world, &mut m, inp, 0.5);
        assert!(states.is_empty() && (m.position[1] - 3.0).abs() < 1e-9 && m.grounded, "{states:?} {:?}", m.position);
        // Past its edge the body falls.
        let mut inp = input([0.0; 3]);
        inp.floor_hint = Some((0.0, [100.0, 0.0], 10.0));
        run(&world, &mut m, inp, 0.2);
        assert!(m.position[1] < 3.0 && m.state == FREEFALL);
    }

    /// Weird strict dad's BedroomDoor, part for part (sizes and positions
    /// read in the live round, 6 Dec 2026), moved so the floor top is y=0 and
    /// the door leaf's face toward the hallway is at x=-0.05: a 2-stud wall
    /// with a 6x10 doorway, a 3-stud header over it, door frame posts and top
    /// (1.11 deep, sticking out 0.23 past the leaf), the 0.44-stud leaf
    /// (9.43 tall, its top 0.55 under the frame's) and the ceiling at y=13.
    fn wsd_door_world() -> CollisionWorld {
        let bx = |min: Vec3, max: Vec3| {
            let center = [(min[0] + max[0]) / 2., (min[1] + max[1]) / 2., (min[2] + max[2]) / 2.];
            block(center, [max[0] - min[0], max[1] - min[1], max[2] - min[2]])
        };
        CollisionWorld::new(vec![
            bx([-100., -1., -100.], [100., 0., 100.]),
            bx([-0.25, 0., -60.], [1.75, 13., -3.01]),
            bx([-0.25, 0., 2.99], [1.75, 13., 60.]),
            bx([-0.25, 10., -3.01], [1.75, 13., 2.99]),
            bx([-100., 13., -100.], [100., 14., 100.]),
            bx([-0.28, 9.485, -3.05], [0.83, 10.035, 3.05]),
            bx([-0.28, 0.055, -3.045], [0.83, 9.485, -2.495]),
            bx([-0.28, 0.055, 2.495], [0.83, 9.485, 3.045]),
            bx([-0.05, 0.055, -2.495], [0.39, 9.485, 2.495]),
        ])
    }

    #[test]
    fn jumping_into_a_closed_door_stops_at_it_and_never_lands_on_its_frame() {
        // Rove AI walked and jumped into closed doors in weird strict dad and
        // was left standing 10-11 studs up, above the door, or on the roof: a
        // footprint corner (0.9 studs out, past the 0.75-stud body) found the
        // frame's top beside the body, inside the wall above the doorway, and
        // the airborne root was lifted to hip height above it. On Roblox the
        // R6 root and Torso are 2x2x1 boxes that collide (legs don't): the
        // floor under them can't be in front of them, and a jump (6.4 studs at
        // JumpPower 50, 7.2 at JumpHeight 7.2) can't lift the Torso over the
        // 9.5-stud leaf, so the character stays in the hallway.
        let world = wsd_door_world();
        let dims = Dimensions { root_half: [1.0, 1.0, 0.5], leg: 2.0 };
        let p = params();
        let mut s = Vec::new();
        for speed in [50.0, (2.0f64 * 196.2 * 7.2).sqrt()] {
            for (z, dir) in [(0.0, [1.0, 0.0, 0.0]), (1.5, [1.0, 0.0, 0.0]), (2.6, [1.0, 0.0, 0.0]), (-2.0, [0.8, 0.0, 0.6]), (2.0, [0.8, 0.0, -0.6])] {
                let mut m = Motion::new([-4.0, 3.0, z], [0.0; 3], true);
                let inp = Input { facing: [dir[0], dir[2]], ..input(dir) };
                for i in 0..(5 * 240) {
                    if i % 24 == 0 {
                        m.request_jump(&world, &dims, &p, speed, &mut s);
                    }
                    m.step(&world, &dims, &p, &inp, DT, &mut s);
                    let case = format!("speed {speed:.2} z {z} dir {dir:?} step {i}: {:?} {:?}", m.position, m.floor);
                    assert!(m.position[0] < -0.79, "went into the doorway: {case}");
                    assert!(m.position[1] < 12.0, "rose above the door: {case}");
                    assert!(!m.grounded || m.floor.is_some_and(|f| f.height.abs() < 1e-6), "stood on something above the floor: {case}");
                }
                run(&world, &mut m, input([0.0; 3]), 1.5);
                assert!(m.grounded && (m.position[1] - 3.0).abs() < 1e-6 && m.position[0] < -0.79, "speed {speed} z {z}: {:?}", m.position);
            }
        }
    }

    #[test]
    fn footprint_corners_inside_a_wall_or_above_the_root_find_no_floor() {
        let dims = Dimensions { root_half: [1.0, 1.0, 0.5], leg: 2.0 };
        let mut s = Vec::new();
        // A lone 9-stud wall, 0.4 thick, the body pressed against it (its
        // round body 0.75 from the face, the footprint corner 0.15 over it).
        let wall = floor_world(vec![block([0.2, 4.5, 0.0], [0.4, 9.0, 20.0])]);
        // At a jump's peak with the root's bottom under the wall's top: the
        // top is in front of the body, not under it.
        assert_eq!(probe_floor(&wall, [-0.751, 9.4, 0.0], &dims, &params(), 2.05, &mut s), None);
        // With the root's bottom above it, the wall's top holds the root.
        let floor = probe_floor(&wall, [-0.751, 11.5, 0.0], &dims, &params(), 2.05, &mut s);
        assert!(floor.is_some_and(|f| (f.height - 9.0).abs() < 1e-9), "{floor:?}");
        // Weird strict dad's door at a jump's peak: the corner starts inside
        // the wall above the doorway; the frame top it found is inside it.
        assert_eq!(probe_floor(&wsd_door_world(), [-1.03, 10.2, 0.0], &dims, &params(), 2.05, &mut s), None);
        // A ledge edge the centre ray misses still holds the body by a corner.
        let ledge = floor_world(vec![block([0.0, 2.5, 0.0], [10.0, 5.0, 10.0])]);
        let floor = probe_floor(&ledge, [5.5, 8.0, 0.0], &dims, &params(), 2.05, &mut s);
        assert!(floor.is_some_and(|f| (f.height - 5.0).abs() < 1e-9), "{floor:?}");
        // A body that fell onto that edge, resting a little under its top,
        // is held by it too.
        let floor = probe_floor(&ledge, [5.5, 5.94, 0.0], &dims, &params(), 2.05, &mut s);
        assert!(floor.is_some_and(|f| (f.height - 5.0).abs() < 1e-9), "{floor:?}");
    }

    #[test]
    fn steps_are_deterministic_for_replay() {
        let world = floor_world(vec![block([10.0, 0.75, 0.0], [10.0, 1.5, 40.0])]);
        let mut a = Motion::new([0.0, 3.0, 0.0], [0.0; 3], true);
        run(&world, &mut a, input([1.0, 0.0, 0.0]), 0.3);
        let saved = a.clone();
        run(&world, &mut a, input([0.6, 0.0, 0.8]), 0.4);
        let mut b = saved;
        run(&world, &mut b, input([0.6, 0.0, 0.8]), 0.4);
        assert_eq!(a, b);
    }
}

