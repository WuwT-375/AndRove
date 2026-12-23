//! predict our character locally from snapshots we actually received.
//! this only changes a detached prediction. it does not edit the received world
//! or send packets, and a prediction is not proof the server accepted anything.
//! collision and the Humanoid state machine are `humanoid_motion` over `collision_world`.

use std::{collections::HashMap, fmt, hash::{Hash, Hasher}, sync::Arc};

use crate::{
    collision_world::{Collider, CollisionWorld, ShapeKind},
    humanoid_motion,
    physics_properties as received,
    session_integrity::{PhysicsIntegrityCheck, SessionIntegrity},
};
use rove_client_core::{
    physics::{Aabb, BodyState, PhysicsError},
    session::SessionRecord,
    world::{ReadOnlyNode, WorldView},
};

const MAX_DELTA_SECONDS: f64 = 0.25;
pub(crate) const MAX_WALK_SPEED: f64 = 10_000.0;
pub(crate) const MAX_LOCAL_GRAVITY: f64 = 1_000_000.0;
#[path = "prediction_gravity.rs"]
mod prediction_gravity;
#[path = "prediction_move_target.rs"]
mod prediction_move_target;
#[path = "prediction_facing.rs"]
pub(crate) mod prediction_facing;
#[path = "prediction_rewind.rs"]
mod prediction_rewind;
const DEFAULT_WORLD_BOUNDS: [f32; 6] = [-1.0e6, -1.0e6, -1.0e6, 1.0e6, 1.0e6, 1.0e6];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvidenceSource {
    ServerReplication,
    VerifiedConstructorDefault,
    LocalDefault,
    LocalPrediction,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReceivedFlag {
    pub value: bool,
    pub source: EvidenceSource,
}

/// Identifies one binding of the local player, Character, root part and world.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnBinding {
    pub world_generation: u64,
    pub user_id: u64,
    pub character_id: u64,
    pub root_part_id: u64,
}

/// The evidence required before local prediction may advance.
///
/// The caller must build this from received state. A local default or guessed
/// owner value cannot satisfy the gate.
/// NetworkOwnerV3 value reserved for the server.
#[allow(dead_code)]
const SERVER_NETWORK_OWNER: u64 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnCharacterEvidence {
    pub binding: OwnBinding,
    pub own_player_confirmed: bool,
    pub character_model_confirmed: bool,
    pub humanoid_confirmed: bool,
    pub root_part_confirmed: bool,
    pub root_in_workspace_confirmed: bool,
    pub assembly_root_confirmed: bool,
    pub streaming_region_confirmed: bool,
    pub anchored: Option<ReceivedFlag>,
    pub network_owner_scope: Option<u64>,
    /// Session-local network id of the server (owner of Terrain).
    pub server_owner_id: Option<u64>,
    pub client_scope: Option<u64>,
    pub ownership_granted: Option<ReceivedFlag>,
    pub server_authority_mode: Option<ReceivedFlag>,
}

impl OwnCharacterEvidence {
    fn eligible(self) -> bool {
        self.own_player_confirmed
            && self.character_model_confirmed
            && self.humanoid_confirmed
            && self.root_part_confirmed
            && self.root_in_workspace_confirmed
            && self.assembly_root_confirmed
            && self.streaming_region_confirmed
            && matches!(
                self.anchored,
                Some(ReceivedFlag {
                    value: false,
                    source: EvidenceSource::ServerReplication
                        | EvidenceSource::VerifiedConstructorDefault
                })
            )
            && matches!(
                self.ownership_granted,
                Some(ReceivedFlag {
                    value: true,
                    source: EvidenceSource::ServerReplication
                })
            )
            && self.network_owner_scope.is_some_and(|owner| match self.server_owner_id {
                // Live worlds expose the server's id via Terrain: any other
                // owner is a client, and one of them is us.
                Some(server) => owner != server,
                // Without that hint (fixtures) fall back to the scope id.
                None => Some(owner) == self.client_scope,
            })
    }

    /// `Workspace.AuthorityMode = Server`: the server simulates the character
    /// from the replicated InputActions. The client still predicts it
    /// (`prediction_rewind`), but its physics are not sent.
    pub fn server_authority(self) -> bool {
        matches!(
            self.server_authority_mode,
            Some(ReceivedFlag { value: true, source: EvidenceSource::ServerReplication })
        )
    }
}

fn authority_mode_is_server(value: &serde_json::Value) -> Option<bool> {
    if let Some(name) = value.as_str() {
        return Some(name == "Server");
    }
    if let Some(number) = value.as_i64() {
        return Some(number == 0);
    }
    let item = value.get("$enum")?;
    item.get("value")
        .and_then(serde_json::Value::as_i64)
        .map(|n| n == 0)
        .or_else(|| item.get("name").and_then(serde_json::Value::as_str).map(|n| n == "Server"))
}

/// Physics values and collision geometry detached from the received world.
#[derive(Clone, Debug, PartialEq)]
pub struct ReceivedPhysicsSnapshot {
    pub evidence: OwnCharacterEvidence,
    pub revision: u64,
    pub received_at_monotonic: f64,
    pub body: BodyState,
    pub gravity: f64,
    pub walk_speed: f64,
    pub surfaces: Vec<Aabb>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MovementIntent {
    /// World-space input; Y is used when swimming. Strength is capped at one.
    pub direction: [f64; 3],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PredictionFrame {
    pub binding: OwnBinding,
    pub based_on_received_revision: u64,
    pub position: [f64; 3],
    pub rotation: [f64; 9],
    pub velocity: [f64; 3],
    pub grounded: bool,
    pub fixed_steps: usize,
    pub simulated_seconds: f64,
    pub dropped_seconds: f64,
    pub ground_contacts: usize,
    /// Always false: only a new received snapshot can establish server state.
    pub server_acceptance_confirmed: bool,
    /// This tick applied a script's CFrame write: the pose is new even with no step.
    pub pivoted: bool,
    /// The Humanoid state (HumanoidStateType value) the frame reports.
    pub humanoid_state: u8,
    /// A one-step state (Jumping, Landed) the Humanoid passed through since the
    /// previous frame; the sent frame reports it so the server sees it too.
    pub passed_state: Option<u8>,
}

impl PredictionFrame {
    /// The state byte for the sent physics frame.
    pub fn wire_humanoid_state(&self) -> u8 {
        self.passed_state.unwrap_or(self.humanoid_state)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LivePhysicsError {
    MissingOrUntrustedAuthorityEvidence,
    Invalidated,
    InvalidSnapshot,
    StaleSnapshot,
    BindingChanged,
    InvalidTime,
    InvalidIntent,
    InvalidWalkSpeed,
    InvalidPhysics,
}

impl fmt::Display for LivePhysicsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MissingOrUntrustedAuthorityEvidence => {
                "received own-character authority evidence is incomplete"
            }
            Self::Invalidated => "prediction binding has been invalidated and must be reseeded",
            Self::InvalidSnapshot => "received physics snapshot contains invalid values",
            Self::StaleSnapshot => "received physics snapshot revision or time is stale",
            Self::BindingChanged => "own-character binding changed; prediction must be reseeded",
            Self::InvalidTime => "monotonic frame time or delta is invalid",
            Self::InvalidIntent => "movement intent must be finite and bounded",
            Self::InvalidWalkSpeed => "received walk speed is outside supported bounds",
            Self::InvalidPhysics => "local physics step failed",
        })
    }
}

impl std::error::Error for LivePhysicsError {}

#[derive(Clone, Debug)]
struct PhysicsJobStatistics {
    smoothing: f64,
    world_bounds: [f32; 6],
    last_completion: Option<f64>,
    completed_jobs: u64,
    samples: u64,
    last_interval: Option<f64>,
    mean_interval: Option<f64>,
    variance: f64,
}

impl Default for PhysicsJobStatistics {
    fn default() -> Self {
        Self {
            smoothing: 0.05,
            world_bounds: DEFAULT_WORLD_BOUNDS,
            last_completion: None,
            completed_jobs: 0,
            samples: 0,
            last_interval: None,
            mean_interval: None,
            variance: 0.0,
        }
    }
}

impl PhysicsJobStatistics {
    fn completed(&mut self, now: f64, integrity: Option<&SessionIntegrity>) {
        if let Some(integrity) = integrity {
            integrity.observe_physics_comparison(
                PhysicsIntegrityCheck::Smoothing,
                (0.049..=0.051).contains(&self.smoothing),
            );
            integrity.observe_physics_comparison(
                PhysicsIntegrityCheck::WorldBounds,
                native_world_bounds_match(self.world_bounds),
            );
        }
        if let Some(last) = self.last_completion {
            let interval = now - last;
            let mean = self.mean_interval.map_or(interval, |mean| {
                self.smoothing * interval + (1.0 - self.smoothing) * mean
            });
            self.variance =
                (interval - mean).powi(2) * self.smoothing + (1.0 - self.smoothing) * self.variance;
            self.mean_interval = Some(mean);
            self.last_interval = Some(interval);
            self.samples = self.samples.saturating_add(1);
        }
        self.last_completion = Some(now);
        self.completed_jobs = self.completed_jobs.saturating_add(1);
    }

    fn report(&self) -> serde_json::Value {
        serde_json::json!({
            "source":"local_physics_job_completions",
            "completed_jobs":self.completed_jobs,
            "interval_samples":self.samples,
            "smoothing_coefficient":self.smoothing,
            "world_bounds":self.world_bounds,
            "last_interval_seconds":self.last_interval,
            "mean_interval_seconds":self.mean_interval,
            "interval_variance_seconds_squared":self.variance
        })
    }
}

fn native_world_bounds_match(bounds: [f32; 6]) -> bool {
    bounds[0] <= -950_000.0
        && bounds[1] <= -960_000.0
        && bounds[2] <= -970_000.0
        && bounds[3] >= 960_000.0
        && bounds[4] >= 970_000.0
}

#[derive(Clone, Debug)]
struct PhysicsJobScheduler {
    configured_interval_enabled: bool,
    configured_interval_seconds: f64,
    deadline_us: Option<u64>,
    last_clock_us: Option<u64>,
    admitted_jobs: u64,
    skipped_intervals: u64,
}

/// How often the local character's movement is predicted and sent to the server, per
/// second. 60 by default: a Roblox client sends its character once per frame at 60 FPS
/// (PhysicsSenderS2 runs in the per-frame "Allocate Bandwidth and Run Senders" job and
/// skips a mechanism with no new frame). `ROVE_PHYSICS_HZ` overrides it, clamped to 30..=240.
pub(crate) fn physics_hz() -> f64 {
    std::env::var("ROVE_PHYSICS_HZ")
        .ok()
        .and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|hz| hz.is_finite())
        .map_or(60.0, |hz| hz.clamp(30.0, 240.0))
}

impl Default for PhysicsJobScheduler {
    fn default() -> Self {
        Self {
            configured_interval_enabled: true,
            configured_interval_seconds: 1.0 / physics_hz(),
            deadline_us: None,
            last_clock_us: None,
            admitted_jobs: 0,
            skipped_intervals: 0,
        }
    }
}

impl PhysicsJobScheduler {
    fn admit(
        &mut self,
        now: f64,
        integrity: Option<&SessionIntegrity>,
    ) -> Result<bool, LivePhysicsError> {
        if !now.is_finite() || !(0.0..2.0f64.powi(44)).contains(&now) {
            return Err(LivePhysicsError::InvalidTime);
        }
        let now_us = (now * 1_000_000.0) as u64;
        if self.last_clock_us.is_some_and(|last| now_us < last) {
            return Err(LivePhysicsError::InvalidTime);
        }
        self.last_clock_us = Some(now_us);
        let deadline = *self.deadline_us.get_or_insert(now_us);
        let interval = if self.configured_interval_enabled {
            self.configured_interval_seconds
        } else {
            1.0 / 240.0
        };
        let interval_us = interval * 1_000_000.0;
        // Callers poll about once per interval with timer jitter; a poll that lands just
        // before the deadline would otherwise lose the whole interval. Up to 15% (at most
        // 2.5 ms) early is admitted; the deadline still advances by whole intervals, so
        // the average rate is unchanged.
        let tolerance_us = (interval_us * 0.15).min(2_500.0) as u64;
        if now_us + tolerance_us < deadline {
            return Ok(false);
        }
        let missed = (now_us.saturating_sub(deadline) as f64 / interval_us) as u64;
        self.deadline_us = Some(deadline + (interval_us * (missed + 1) as f64) as u64);
        self.skipped_intervals = self.skipped_intervals.saturating_add(missed);
        self.admitted_jobs = self.admitted_jobs.saturating_add(1);
        if let Some(integrity) = integrity {
            integrity.observe_physics_comparison(
                PhysicsIntegrityCheck::Scheduler,
                self.configured_interval_enabled,
            );
        }
        Ok(true)
    }

    fn report(&self) -> serde_json::Value {
        serde_json::json!({
            "source":"local_realtime_physics_job_scheduler",
            "configured_interval_enabled":self.configured_interval_enabled,
            "configured_interval_seconds":self.configured_interval_seconds,
            "effective_interval_seconds":if self.configured_interval_enabled {self.configured_interval_seconds} else {1.0/240.0},
            "admitted_jobs":self.admitted_jobs,
            "skipped_intervals":self.skipped_intervals
        })
    }
}

#[cfg(test)]
const NEARBY_COLLIDER_THRESHOLD: usize = 32;
/// Humanoid state changes each feedback repeats (more than fit between two VM frames).
const STATE_LOG_LEN: usize = 16;
/// Half the width of the level floor `step_once` keeps under the server's
/// last ground pose: wider than any distance walked within one reconcile.
const FLOOR_HALF_EXTENT: f64 = 256.0;
/// How long a server-authority jump request waits for the ground (0.5 s).
const JUMP_HOLD_TICKS: u32 = 30;
/// A body this little below the server's floor, not falling fast, stands on
/// it (a pose taken from the server can sit a hair under the floor's top,
/// and the ground sweep only catches surfaces from above).
const FLOOR_SNAP: f64 = 0.25;

#[derive(Clone, Copy, Debug)]
pub(crate) struct ContactPoint {
    pub position: [f64; 3],
    /// World Y rotation relative to the final posed rig.
    pub yaw: f64,
}

#[derive(Debug)]
struct RelativeSpin {
    relative: [f64;3],
    support: [f64;3],
    torque: f64,
    reference: Option<usize>,
}

#[derive(Debug)]
struct MotorGroup {
    free_yaw: bool,
    direct_local: Option<[f64;3]>,
    relative: Vec<RelativeSpin>,
    initial_rate: Option<[f64;3]>,
    references: Vec<Option<usize>>,
    initial: Vec<crate::rust_host::frame_phases::local_physics::ReactionState>,
    tensors: Vec<[[f64;3];3]>,
    inverse: [[f64; 3]; 3],
    orientations: Vec<crate::rust_host::frame_phases::local_physics::OwnedOrientation>,
    drives: Vec<crate::rust_host::frame_phases::local_physics::AngularDrive>,
}

#[derive(PartialEq, Eq)]
enum JumpContact { None, Stroke, Launch }

/// Predicts the received local character in memory; no transport is attached.
#[derive(Clone, Debug)]
pub struct LivePhysicsSimulator {
    binding: OwnBinding,
    received_revision: u64,
    received_at_monotonic: f64,
    state: BodyState,
    rotation: [f64; 9],
    facing: prediction_facing::Facing,
    free_motion: bool,
    flying: bool,
    active_state: Option<u8>,
    stroke_pending: bool,
    mover_velocity: Option<[f64; 3]>,
    mover_axes: humanoid_motion::MoverAxes,
    mover_max_accel: Option<humanoid_motion::MoverLimit>,
    vertical_accel: f64,
    motor_spin: Option<[f64; 3]>,
    motor_cost: Option<[[f64; 3]; 3]>,
    motor_rate: [f64; 3],
    motor_group: Option<Arc<MotorGroup>>,
    motor_impulses: Vec<[f64; 3]>,
    motor_elapsed: f64,
    reactions: Vec<crate::rust_host::frame_phases::local_physics::ReactionState>,
    orientation_rows: Vec<crate::rust_host::frame_phases::local_physics::OwnedCorrection>,
    velocity_pending: bool,
    launch_drift: [f64; 2],
    gravity: f64,
    walk_speed: f64,
    /// Collision geometry (oriented primitive shapes in a spatial grid).
    surfaces: Arc<CollisionWorld>,
    floor_motion: Arc<HashMap<u32, SurfaceMotion>>,
    streamed_water: Option<Arc<crate::save_game::terrain::Liquid>>,
    replay_water: Option<Option<Arc<prediction_rewind::WaterWindow>>>,
    replay_pool: Option<Option<Arc<CollisionWorld>>>,
    sampled_support: Option<SupportSample>,
    replay_support: Option<SupportSample>,
    sampled_transfer: Option<SupportSample>,
    sampled_takeoff: Option<SurfaceMotion>,
    replay_transfer: Option<SupportSample>,
    // Horizontal floor velocity at the end of the last simulated step.
    // The live motion map and character dimensions may already be newer.
    running_base: [f64; 2],
    // Unlike running feedback, inherited transport excludes wall impulses.
    exit_base: [f64; 2],
    /// The Humanoid controller's state machine and floor contact.
    motion: humanoid_motion::Motion,
    /// Hip height below the root (HipHeight; R6 adds its leg length).
    leg_height: f64,
    max_slope_angle: f64,
    scratch: Vec<u32>,
    stepper: humanoid_motion::Stepper,
    integrity: Option<SessionIntegrity>,
    job_statistics: PhysicsJobStatistics,
    job_scheduler: PhysicsJobScheduler,
    last_call_at: Option<f64>,
    last_frame_at: Option<f64>,
    contact_path: Vec<ContactPoint>,
    invalidated: bool,
}

impl LivePhysicsSimulator {
    /// Construct from an actual received own-character snapshot.
    pub fn from_received(snapshot: ReceivedPhysicsSnapshot) -> Result<Self, LivePhysicsError> {
        validate_snapshot_parts(
            &snapshot.body,
            snapshot.received_at_monotonic,
            snapshot.gravity,
            snapshot.walk_speed,
            snapshot.surfaces.len(),
        )?;
        let surfaces = Arc::new(CollisionWorld::from_aabbs(&snapshot.surfaces));
        Self::from_received_arc(
            snapshot.evidence,
            snapshot.revision,
            snapshot.received_at_monotonic,
            snapshot.body,
            snapshot.gravity,
            snapshot.walk_speed,
            surfaces,
        )
    }

    fn from_received_arc(
        evidence: OwnCharacterEvidence,
        revision: u64,
        received_at_monotonic: f64,
        body: BodyState,
        gravity: f64,
        walk_speed: f64,
        surfaces: Arc<CollisionWorld>,
    ) -> Result<Self, LivePhysicsError> {
        validate_snapshot_parts(
            &body,
            received_at_monotonic,
            gravity,
            walk_speed,
            surfaces.len(),
        )?;
        if !evidence.eligible() {
            return Err(LivePhysicsError::MissingOrUntrustedAuthorityEvidence);
        }
        let stepper = humanoid_motion::Stepper::new(gravity);
        let motion = humanoid_motion::Motion::new(body.center, body.velocity, body.grounded);
        Ok(Self {
            binding: evidence.binding,
            received_revision: revision,
            received_at_monotonic,
            state: body,
            rotation: crate::physics_sender::IDENTITY,
            facing: prediction_facing::Facing::default(),
            free_motion: false,
            flying: false,
            active_state: None,
            stroke_pending: false,
            mover_velocity: None,
            mover_axes: humanoid_motion::MoverAxes::Full,
            mover_max_accel: None,
            vertical_accel: 0.,
            motor_spin: None,
            motor_cost: None,
            motor_rate: [0.; 3],
            motor_group: None,
            motor_impulses: Vec::new(),
            motor_elapsed: 0.,
            reactions: Vec::new(),
            orientation_rows: Vec::new(),
            velocity_pending: false,
            launch_drift: [0.; 2],
            gravity,
            walk_speed,
            surfaces,
            floor_motion: Arc::default(),
            streamed_water: None,
            replay_water: None,
            replay_pool: None,
            sampled_support: None,
            replay_support: None,
            sampled_transfer: None,
            sampled_takeoff: None,
            replay_transfer: None,
            running_base: [0.; 2],
            exit_base: [0.; 2],
            motion,
            leg_height: 0.0,
            max_slope_angle: humanoid_motion::DEFAULT_MAX_SLOPE_ANGLE,
            scratch: Vec::new(),
            stepper,
            integrity: None,
            job_statistics: PhysicsJobStatistics::default(),
            job_scheduler: PhysicsJobScheduler::default(),
            last_call_at: None,
            last_frame_at: None,
            contact_path: Vec::new(),
            invalidated: false,
        })
    }

    pub fn set_integrity(&mut self, observer: SessionIntegrity) {
        self.integrity = Some(observer);
    }

    fn set_surfaces(&mut self, surfaces: Arc<CollisionWorld>) {
        if !Arc::ptr_eq(&self.surfaces, &surfaces) {
            self.surfaces = surfaces;
            if !self.floor_motion.is_empty() { self.floor_motion = Arc::default(); }
        }
    }

    /// The Humanoid's leg zone (HipHeight, plus the leg length for R6) and MaxSlopeAngle.
    fn set_humanoid_shape(&mut self, leg_height: f64, max_slope_angle: f64) {
        if leg_height.is_finite() && (0.0..=1_000.0).contains(&leg_height) {
            self.leg_height = leg_height.min(self.state.half_size[1] * 2.0);
        }
        if max_slope_angle.is_finite() {
            self.max_slope_angle = max_slope_angle;
        }
    }

    fn dimensions(&self) -> humanoid_motion::Dimensions {
        let leg = self.leg_height.min((self.state.half_size[1] - 1e-3).max(0.0));
        humanoid_motion::Dimensions {
            root_half: [self.state.half_size[0], self.state.half_size[1] - leg, self.state.half_size[2]],
            leg,
        }
    }

    /// The controller's input for one step: the move direction and the
    /// Humanoid settings and states that shape it.
    fn motion_input(&self, direction: [f64; 3], floor_hint: Option<(f64, [f64; 2], f64)>) -> humanoid_motion::Input {
        // A state held from outside: Lua/ChangeState (active_state), Sit, PlatformStand.
        let forced = self.active_state.filter(|state| *state != humanoid_motion::JUMPING).or_else(|| {
            if self.facing.sit {
                Some(humanoid_motion::SEATED)
            } else if self.facing.platform_stand {
                Some(humanoid_motion::PLATFORM_STANDING)
            } else {
                None
            }
        });
        let facing = {
            let (x, z) = (-self.rotation[2], -self.rotation[8]);
            let l = x.hypot(z);
            if l > 1e-9 { [x / l, z / l] } else { [0.0, -1.0] }
        };
        humanoid_motion::Input {
            move_dir: crate::movement_math::horizontal_input(direction),
            may_walk: self.facing.may_walk(self.active_state),
            forced,
            mover_velocity: self.mover_velocity,
            mover_axes: self.mover_axes,
            mover_max_accel: self.mover_max_accel,
            no_gravity: self.flying && self.vertical_accel == 0.,
            keep_velocity: self.free_motion || self.velocity_pending,
            facing,
            floor_hint,
        }
    }

    fn motion_params(&self) -> humanoid_motion::Params {
        let mut params = humanoid_motion::Params::new(self.walk_speed, self.stepper.gravity, self.max_slope_angle);
        if self.vertical_accel != 0. {
            params.gravity = if self.flying { 0. } else { params.gravity } - self.vertical_accel;
        }
        params
    }

    fn has_water(&self) -> bool {
        self.streamed_water.is_some() || self.replay_pool.as_ref().unwrap_or(&self.surfaces.water).is_some()
            || matches!(self.replay_water, Some(Some(_)))
    }

    fn immersion(&mut self, position: [f64; 3], half: [f64; 3]) -> f64 {
        let pool = self.replay_pool.as_ref().unwrap_or(&self.surfaces.water).as_ref();
        let (snapshot, wet_mesh) = pool.map_or((0., false),
            |pool| pool.water_fraction(position, half, &mut self.scratch));
        if snapshot >= 1. { return snapshot; }
        let lo = [0,1,2].map(|i| position[i] - half[i]);
        let hi = [0,1,2].map(|i| position[i] + half[i]);
        // The initial snapshot query already found every tank that can
        // overlap a streamed slab. Reuse short lists without re-querying
        // the spatial index or visiting the same tank thousands of times.
        let tanks = pool.filter(|_| !wet_mesh && self.scratch.len() <= 8);
        let mut cached = [([0.;3], [0.;3]); 8];
        let count = if let Some(p) = tanks {
            for (entry, &index) in cached.iter_mut().zip(&self.scratch) {
                let tank = p.collider(index);
                *entry = (tank.minimum, tank.maximum);
            }
            self.scratch.len()
        } else { 0 };
        // Streamed slabs are disjoint. Count only the portion of each
        // clipped slab that the snapshot doesn't already cover.
        let mut extra = |a,b,h| {
            let (start,end) = crate::rust_host::geometry::terrain_voxels::water::slab(a,b,h);
            let lower = [0,1,2].map(|i| lo[i].max(start[i]));
            let span = [0,1,2].map(|i| (hi[i].min(end[i])-lower[i])*0.5);
            if span.iter().any(|&x| x <= 0.) { return 0.; }
            let fraction = (0..3).map(|i| span[i]/half[i]).product::<f64>();
            if snapshot == 0. { return fraction; }
            if count != 0 {
                let mut uncovered = fraction;
                for (min,max) in &cached[..count] {
                    let overlap = (0..3).map(|i| {
                        let length = hi[i].min(end[i]).min(max[i]) - lower[i].max(min[i]);
                        length.max(0.) / (2.*half[i])
                    }).product::<f64>();
                    uncovered -= overlap;
                }
                return uncovered.max(0.);
            }
            let center = [0,1,2].map(|i| lower[i]+span[i]);
            let overlap = pool.map_or(0., |p| p.water_fraction(center, span, &mut self.scratch).0);
            fraction * (1. - overlap)
        };
        if let Some(window) = &self.replay_water {
            let Some(window) = window else { return snapshot };
            if let Some(depth) = window.sample(position,half,&mut extra) {
                return (snapshot + depth).min(1.);
            }
        }
        let Some(grid) = &self.streamed_water else { return snapshot };
        if !grid.may_overlap(lo, hi) { return snapshot; }
        let cells = |point: [f64;3]| point.map(|v| (v / 4.).floor() as i32);
        let mut depth = snapshot;
        // Use the aligned-box integral budget for simple tank intersections.
        // Keep the smaller mesh budget for expensive shell cuts.
        let budget = if count != 0 || snapshot == 0. { 16384 } else { 512 };
        if grid.visit(cells(lo), cells(hi), budget, |a,b,h| depth += extra(a,b,h)) {
            return depth.min(1.);
        }
        // Bound work for oversized roots on fragmented shores. Discard
        // the partial sum before falling back to the sampled integral.
        let sample = |center, size| crate::rust_host::geometry::terrain_voxels::water::received(
            grid, 1, center, &rove_client_core::physics::IDENTITY_ROTATION, size).fraction;
        let streamed = sample(position, half.map(|v| 2.*v));
        if snapshot == 0. || streamed == 0. || streamed >= 1. { return snapshot.max(streamed); }
        if count == 0 {
            let Some(p) = pool else { return streamed };
            let mut overlap = 0.;
            if wet_mesh {
                let mut cuts = 512;
                let volume = 8. * half[0] * half[1] * half[2];
                for shell in &p.pools {
                    let Some(shared) = shell.streamed_overlap(grid, lo, hi, &mut cuts) else {
                        return snapshot.max(streamed);
                    };
                    overlap += shared / volume;
                }
            }
            // Per-slab queries reuse scratch, so recover the original tank
            // list. Integrate each disjoint tank against just its own cells
            // with one shared budget, not one whole-grid scan per tank.
            p.query(lo, hi, &mut self.scratch);
            let mut remaining = 32768usize;
            for &index in &self.scratch {
                let tank = p.collider(index);
                let start = [0,1,2].map(|i| lo[i].max(tank.minimum[i]));
                let end = [0,1,2].map(|i| hi[i].min(tank.maximum[i]));
                if (0..3).any(|i| start[i] >= end[i]) || !grid.may_overlap(start,end) { continue; }
                let last = end.map(|v| ((v / 4.).ceil() as i32).saturating_sub(1));
                if !grid.visit(cells(start), last, remaining, |a,b,h| {
                    remaining -= 1;
                    let (lower,upper) = crate::rust_host::geometry::terrain_voxels::water::slab(a,b,h);
                    let min = [0,1,2].map(|i| start[i].max(lower[i]));
                    let max = [0,1,2].map(|i| end[i].min(upper[i]));
                    let fraction = (0..3).map(|i| {
                        (max[i]-min[i]).max(0.) / (2.*half[i])
                    }).product::<f64>();
                    // The shell pass already counted any three-way overlap.
                    overlap += if wet_mesh && fraction > 0. {
                        fraction * (1. - p.water_shell_fraction(min,max))
                    } else { fraction };
                }) {
                    // Never treat a partial intersection as the whole overlap.
                    return snapshot.max(streamed);
                }
            }
            return (snapshot + streamed - overlap).clamp(snapshot.max(streamed), 1.);
        }
        let mut overlap = 0.;
        for (min,max) in &cached[..count] {
            let start = [0,1,2].map(|i| lo[i].max(min[i]));
            let size = [0,1,2].map(|i| hi[i].min(max[i])-start[i]);
            if size.iter().any(|&v| v <= 0.) { continue; }
            let center = [0,1,2].map(|i| start[i]+0.5*size[i]);
            overlap += sample(center, size) * (0..3).map(|i| size[i]/(2.*half[i])).product::<f64>();
        }
        (snapshot + streamed - overlap).clamp(snapshot.max(streamed), 1.)
    }

    fn step_motion(&mut self, dims: &humanoid_motion::Dimensions, params: &humanoid_motion::Params,
        input: &humanoid_motion::Input, swim_y: f64, goal: Option<[f64; 3]>) {
        use crate::rust_host::frame_phases::local_physics::{deep_enough, SWIM_SPEED};
        let mut input = *input;
        let stroke = std::mem::take(&mut self.stroke_pending);
        if let Some(grip) = self.motion.grip {
            input.facing = grip;
        }
        let swimming = self.has_water() && input.forced.is_none()
            && !input.keep_velocity && input.mover_velocity.is_none()
            && self.motion.allows_state(humanoid_motion::SWIMMING)
            && deep_enough(self.motion.water_state(),
                self.immersion(self.motion.position, dims.root_half));
        if swimming {
            // Re-aim in three dimensions on every wet step, including
            // the first step inside water and steps replayed after a correction.
            let [x, mut y, z] = if let Some(target) = goal {
                let d = [0,1,2].map(|i| target[i] - self.motion.position[i]);
                let stride = params.walk_speed * SWIM_SPEED * self.stepper.step_seconds;
                let scale = d[0].hypot(d[2]).hypot(d[1]).max(stride);
                if scale > 1e-9 { d.map(|v| v / scale) } else { [0.;3] }
            } else {
                [input.move_dir[0], swim_y, input.move_dir[2]]
            };
            if stroke { y = 1.; }
            let speed = if input.may_walk {
                params.walk_speed * SWIM_SPEED / x.hypot(z).hypot(y).max(1.)
            } else { 0. };
            input.forced = Some(humanoid_motion::SWIMMING);
            input.mover_velocity = Some([x * speed, y * speed, z * speed]);
            input.mover_axes = humanoid_motion::MoverAxes::Full;
            input.mover_max_accel = None;
            input.floor_hint = None;
            self.motion.sliding = false;
            self.launch_drift = [0.; 2];
        }
        let climb = self.motion.allows_state(humanoid_motion::CLIMBING);
        // If this step finds no support, continue with the last contact's
        // velocity. A new support replaces it, and a jump samples its own.
        if self.motion.grounded && !swimming && !input.keep_velocity {
            self.inherit_floor_motion();
        }
        let mut params = *params;
        params.launch_drift = self.launch_drift;
        // Line movers also need the absolute steering base after the cast.
        let [x, z] = if input.mover_velocity.is_some() { self.launch_drift } else { [0.; 2] };
        let position = self.motion.position;
        let moving = &self.floor_motion;
        let sampled = &mut self.sampled_support;
        let replay = self.replay_support;
        let previous_state = self.motion.state;
        // The exit velocity of a rotating deck is known only after the
        // sweep. Keep the first wall inline and preserve corner hit order.
        let may_exit = !moving.is_empty() || replay.is_some_and(|s| s.motion.is_some());
        let mut first_wall = None;
        let mut other_walls = Vec::new();
        self.motion.step_with_contacts(&self.surfaces, dims, &params, &input, self.stepper.step_seconds,
            &mut self.scratch, climb, false, |floor| {
                if let Some(f) = floor {
                    let contact = SupportSample::resolve(f.collider, moving, replay);
                    *sampled = Some(contact);
                    if let Some(m) = contact.motion {
                        return (m.at(f.support_point(position, dims.root_half)), m.spin[1], [0.; 2]);
                    }
                }
                let base = if floor.is_none() { [x, 0., z] } else { [0.; 3] };
                (base, 0., [0.; 2])
            }, |_, hit| {
                if let Some(hit) = hit {
                    hit.clip_launch(&mut self.launch_drift);
                    if may_exit && hit.normal[1].abs() < 0.3 {
                        if first_wall.is_none() { first_wall = Some(hit); }
                        else { other_walls.push(hit); }
                    }
                }
            });
        if swimming {
            self.motion.grounded = false;
            self.motion.floor = None;
        }
        self.running_base = [0.; 2];
        self.exit_base = [0.; 2];
        self.sampled_transfer = None;
        let mut left_support = false;
        // Transport uses the starting contact. If its probe left that
        // collider, running feedback belongs to the new coplanar floor.
        if let Some(old) = self.motion.floor.filter(|f| f.collider != u32::MAX
            && (may_exit || self.replay_transfer.is_some()))
        {
            let c = self.surfaces.collider(old.collider);
            let point = old.support_point(self.motion.position, dims.root_half);
            // Rotated decks and curved tops leave empty corners inside
            // their world bounds. Only an unrotated block fills the box.
            let left_bounds = [0,2].into_iter().any(|i| point[i] < c.minimum[i] || point[i] > c.maximum[i]);
            let simple = c.kind == ShapeKind::Block && c.rotation == rove_client_core::physics::IDENTITY_ROTATION;
            if left_bounds || (!simple && !c.contains(point)) {
                let next = humanoid_motion::probe_floor(&self.surfaces, self.motion.position,
                    dims, &params, dims.leg + 1e-5, &mut self.scratch);
                if let Some(next) = next {
                    if (next.height-old.height).abs() <= 1e-5 {
                        self.motion.floor = Some(next);
                    }
                } else if input.forced.is_none() && input.floor_hint.is_none()
                    && matches!(self.motion.state, humanoid_motion::RUNNING | humanoid_motion::LANDED) {
                    // A horizontal face can end inside its world bounds.
                    // On a slope a missed same-height probe may instead
                    // mean the next contact lies downhill within snap range.
                    let flat_deck = old.normal[1] >= 1. - 1e-9
                        && (c.kind == ShapeKind::Block
                            || (c.kind == ShapeKind::Cylinder && c.rotation[3].abs() >= 1. - 1e-9));
                    left_support = left_bounds || flat_deck;
                }
            }
        }
        if let Some(floor) = self.motion.floor {
            // A motor may suppress transport, but running speed is still
            // relative to the floor. Record that contact for replay too.
            let contact = SupportSample::resolve(floor.collider, moving, self.replay_transfer
                .filter(|s| s.collider == floor.collider).or(replay));
            if sampled.is_some_and(|s| s.collider != floor.collider) {
                self.sampled_transfer = Some(contact);
            } else {
                *sampled = Some(contact);
            }
            if let Some(m) = contact.motion {
                let [vx, _, vz] = m.at(floor.support_point(self.motion.position, dims.root_half));
                self.running_base = [vx, vz];
                self.exit_base = self.running_base;
                // A wall hit on the previous belt must not cancel the
                // velocity of a newly contacted belt at the end of a step.
                if self.sampled_transfer.is_none() {
                    for hit in first_wall.iter().chain(&other_walls) {
                        hit.clip_launch(&mut self.exit_base);
                    }
                }
            }
            // The last foot has left the deck. Keep the belt contribution
            // for airborne steering, but don't publish a stale support.
            if left_support && contact.motion.is_some() {
                if !input.keep_velocity { self.inherit_floor_motion(); }
                self.running_base = [0.; 2];
                self.exit_base = [0.; 2];
                self.motion.clear_floor_after_pivot();
                self.motion.set_state(humanoid_motion::FREEFALL);
            }
        }
        if self.motion.state != previous_state {
            self.motion.record_entry_speed(self.gait_speed());
        }
        if self.motion.grounded || self.motion.state == humanoid_motion::CLIMBING {
            self.launch_drift = [0.; 2];
        }
    }

    /// The Humanoid state the controller is in.
    pub(crate) fn humanoid_state(&self) -> u8 {
        self.motion.state
    }

    fn gait_speed(&self) -> f64 {
        let [x, y, z] = self.motion.velocity;
        match self.motion.state {
            humanoid_motion::SWIMMING => x.hypot(z).hypot(y),
            humanoid_motion::CLIMBING => y,
            _ => 0.,
        }
    }

    /// Reconcile only a newer received pose with the same own-character binding.
    /// Callers must recreate the simulator after a player/Character/root/world change.
    pub fn reconcile_received(
        &mut self,
        snapshot: ReceivedPhysicsSnapshot,
    ) -> Result<(), LivePhysicsError> {
        validate_snapshot_parts(
            &snapshot.body,
            snapshot.received_at_monotonic,
            snapshot.gravity,
            snapshot.walk_speed,
            snapshot.surfaces.len(),
        )?;
        let surfaces = Arc::new(CollisionWorld::from_aabbs(&snapshot.surfaces));
        self.reconcile_received_arc(
            snapshot.evidence,
            snapshot.revision,
            snapshot.received_at_monotonic,
            snapshot.body,
            snapshot.gravity,
            snapshot.walk_speed,
            surfaces,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn reconcile_received_arc(
        &mut self,
        evidence: OwnCharacterEvidence,
        revision: u64,
        received_at_monotonic: f64,
        body: BodyState,
        gravity: f64,
        walk_speed: f64,
        surfaces: Arc<CollisionWorld>,
    ) -> Result<(), LivePhysicsError> {
        validate_snapshot_parts(
            &body,
            received_at_monotonic,
            gravity,
            walk_speed,
            surfaces.len(),
        )?;
        if !evidence.eligible() {
            self.invalidated = true;
            self.mover_velocity = None;
            return Err(LivePhysicsError::MissingOrUntrustedAuthorityEvidence);
        }
        if evidence.binding != self.binding {
            self.invalidated = true;
            self.mover_velocity = None;
            return Err(LivePhysicsError::BindingChanged);
        }
        if revision <= self.received_revision
            || received_at_monotonic < self.received_at_monotonic
        {
            return Err(LivePhysicsError::StaleSnapshot);
        }
        self.received_revision = revision;
        self.received_at_monotonic = received_at_monotonic;
        self.state = body;
        self.stroke_pending = false;
        self.running_base = [0.; 2];
        self.exit_base = [0.; 2];
        self.launch_drift = [0.; 2];
        self.velocity_pending = false;
        self.gravity = gravity;
        self.walk_speed = walk_speed;
        self.set_surfaces(surfaces);
        self.stepper = humanoid_motion::Stepper::new(gravity);
        self.motion.clear_floor_after_pivot();
        self.sync_motion_from_body();
        self.last_call_at = None;
        self.last_frame_at = None;
        Ok(())
    }

    /// Advance a bounded local prediction using elapsed monotonic time.
    pub fn advance(
        &mut self,
        now_monotonic: f64,
        intent: MovementIntent,
    ) -> Result<PredictionFrame, LivePhysicsError> {
        self.advance_with_policy(now_monotonic, intent, false, None)
    }

    fn advance_with_policy(
        &mut self,
        now_monotonic: f64,
        intent: MovementIntent,
        cap_late_frame: bool,
        mut walk: Option<&mut WalkWindow>,
    ) -> Result<PredictionFrame, LivePhysicsError> {
        if self.invalidated {
            return Err(LivePhysicsError::Invalidated);
        }
        if !now_monotonic.is_finite()
            || now_monotonic < self.received_at_monotonic
            || self.last_call_at.is_some_and(|last| now_monotonic <= last)
        {
            return Err(LivePhysicsError::InvalidTime);
        }
        let delta = self.last_frame_at.map_or(0.0, |last| now_monotonic - last);
        if delta > MAX_DELTA_SECONDS && !cap_late_frame {
            return Err(LivePhysicsError::InvalidTime);
        }
        let capped_delta = delta.min(MAX_DELTA_SECONDS);
        if !intent
            .direction
            .iter()
            .all(|v| v.is_finite() && v.abs() < 1.0e9)
        {
            return Err(LivePhysicsError::InvalidIntent);
        }
        let admitted = self
            .job_scheduler
            .admit(now_monotonic, self.integrity.as_ref())?;
        if !admitted {
            self.last_call_at = Some(now_monotonic);
            return Ok(self.current_frame());
        }
        if let Some(integrity) = self.integrity.as_ref() {
            integrity.observe_physics_comparison(
                PhysicsIntegrityCheck::Gravity,
                self.stepper.gravity == self.gravity,
            );
        }
        let mut input = self.motion_input(intent.direction, None);
        let [x, y, z] = intent.direction;
        let swim_y = y / x.hypot(z).max(1.);
        // Count only fixed steps ending by the deadline, including the
        // fractional step carried from the preceding frame.
        let steering_seconds = walk.as_ref().map_or(capped_delta, |w|
            (w.deadline - (now_monotonic - capped_delta)).clamp(0., capped_delta));
        let cutoff = (steering_seconds < capped_delta).then(||
            self.stepper.clone().advance(steering_seconds).fixed_steps);
        let clock = self.stepper.advance(capped_delta);
        let stride = self.walk_speed * self.stepper.step_seconds;
        let dims = self.dimensions();
        let params = self.motion_params();
        self.sync_motion_from_body();
        self.motion.contacts = 0;
        self.contact_path.clear();
        self.contact_path.push(ContactPoint { position:self.motion.position, yaw:0. });
        let initial = self.rotation;
        let mut swept_yaw = 0.;
        for step in 0..clock.fixed_steps {
            if cutoff == Some(step) {
                if let Some(window) = walk.as_mut() {
                    window.at_deadline = Some(WalkSample {
                        position: self.motion.position, grounded: self.motion.grounded, state: self.motion.state,
                    });
                }
                input.move_dir = [0.; 3];
            }
            let active = cutoff.is_none_or(|end| step < end);
            let goal = walk.as_ref().filter(|_| active).map(|w| w.goal);
            if let Some(target) = goal {
                input.move_dir = crate::movement_math::walk_steering(self.motion.position, target, stride);
            }
            self.step_motion(&dims, &params, &input, if active { swim_y } else { 0. }, goal);
            if let Some(target) = self.motor_spin {
                let before = self.rotation;
                self.advance_motor(target, self.stepper.step_seconds);
                let free_yaw = self.motor_group.as_ref().is_some_and(|g| g.free_yaw);
                if free_yaw {
                    self.rotation = self.facing.turn(self.rotation, input.move_dir, self.stepper.step_seconds,
                        self.active_state.or(Some(self.motion.state)), self.free_motion);
                }
                if !free_yaw && self.motor_rate[0] == 0. && self.motor_rate[2] == 0. {
                    swept_yaw += self.motor_rate[1] * self.stepper.step_seconds;
                } else if let (Some(a), Some(b)) = (prediction_facing::yaw_of(before), prediction_facing::yaw_of(self.rotation)) {
                    swept_yaw += (b-a).sin().atan2((b-a).cos());
                }
            } else { self.motor_rate = [0.; 3]; }
            self.contact_path.push(ContactPoint { position:self.motion.position, yaw:swept_yaw });
        }
        if self.flying {
            self.motion.grounded = false;
        }
        self.state.center = self.motion.position;
        self.state.velocity = self.motion.velocity;
        self.state.grounded = self.motion.grounded;
        let report = rove_client_core::physics::StepReport {
            fixed_steps: clock.fixed_steps,
            simulated_seconds: clock.simulated_seconds,
            dropped_seconds: clock.dropped_seconds,
            contacts: self.motion.contacts,
        };
        // AutoRotate: the Humanoid turns its root toward the move direction.
        if self.motor_spin.is_some() {
            for point in &mut self.contact_path { point.yaw -= swept_yaw; }
        } else {
            self.rotation = self.facing.turn(initial, intent.direction, steering_seconds,
                self.active_state.or(Some(self.motion.state)), self.free_motion);
        }
        if self.motor_spin.is_none() && initial != self.rotation && clock.fixed_steps > 0 {
            let yaw = prediction_facing::yaw_of;
            if let (Some(from),Some(to)) = (yaw(initial),yaw(self.rotation)) {
                let mut delta = (to-from).rem_euclid(std::f64::consts::TAU);
                if delta > std::f64::consts::PI { delta -= std::f64::consts::TAU; }
                self.contact_path[0].yaw = -delta;
                let gain = |s:f64| -(-prediction_facing::TURN_RATE*s).exp_m1();
                let total = gain(steering_seconds);
                if self.facing.camera_heading.is_none() && total > 0. {
                    for i in 1..clock.fixed_steps as usize {
                        let elapsed = capped_delta * i as f64 / clock.fixed_steps as f64;
                        self.contact_path[i].yaw = delta * (gain(elapsed.min(steering_seconds))/total - 1.);
                    }
                }
            }
        }
        self.contact_path.dedup_by(|a,b| a.position == b.position && a.yaw == b.yaw);
        if report.fixed_steps > 0 { self.velocity_pending=false; }
        self.job_statistics
            .completed(now_monotonic, self.integrity.as_ref());
        self.last_call_at = Some(now_monotonic);
        self.last_frame_at = Some(now_monotonic);
        let mut frame = self.current_frame();
        frame.fixed_steps = report.fixed_steps;
        frame.simulated_seconds = report.simulated_seconds;
        frame.dropped_seconds = report.dropped_seconds + delta - capped_delta;
        frame.ground_contacts = report.contacts;
        Ok(frame)
    }

    fn step_once(&mut self, direction: [f64; 3], jump: Option<f64>, floor: Option<(f64, [f64; 2])>)
        -> Result<bool, LivePhysicsError> {
        self.step_once_to(direction, jump, floor, None)
    }

    /// One fixed simulation step (1/240 s) of server-authority prediction
    /// (`prediction_rewind`), driven by a step's input instead of wall time.
    ///
    /// `jump` is the jump speed when the step's input asks for a jump; it
    /// takes effect only on the ground, as a Humanoid's Jump does. `floor` is
    /// the height and position where the server last stood the character:
    /// it counts as a floor for the controller (`Input::floor_hint`), so the
    /// prediction stays on the ground the server reported where Rove's
    /// colliders have none (meshes, terrain) or where the server's controller
    /// stands higher (Crossroads: 0.4-0.5 studs). Returns true when the step
    /// jumped.
    fn step_once_to(
        &mut self,
        direction: [f64; 3],
        jump: Option<f64>,
        floor: Option<(f64, [f64; 2])>,
        goal: Option<[f64; 3]>,
    ) -> Result<bool, LivePhysicsError> {
        if self.invalidated {
            return Err(LivePhysicsError::Invalidated);
        }
        if !direction.iter().all(|v| v.is_finite() && v.abs() < 1.0e9) {
            return Err(LivePhysicsError::InvalidIntent);
        }
        self.sync_motion_from_body();
        let mut jumped = false;
        if let Some(speed) = jump.filter(|s| s.is_finite() && *s > 0.0 && *s <= 100_000.0) {
            if self.motion.allows_state(humanoid_motion::JUMPING)
                && !self.free_motion
                && self.vertical_free()
                && self.facing.may_walk(self.active_state)
            {
                let contact = self.jump_contact();
                if contact == JumpContact::Stroke {
                    // Keep the held input available for takeoff at the surface.
                    self.stroke_pending = true;
                } else if self.state.grounded || contact == JumpContact::Launch {
                    // Uphill motion can give positive vertical speed on the ground.
                    let foot = self.state.center[1] - self.state.half_size[1];
                    let params = self.motion_params();
                    let support = self.motion.takeoff_support(&self.surfaces, &self.dimensions(),
                        &params, &mut self.scratch);
                    let jump_floor = floor.filter(|(top, _)| {
                        params.gravity > 0. || foot - top <= humanoid_motion::LAND_TOLERANCE
                    });
                    if contact == JumpContact::Launch || support.is_some()
                        || prediction_rewind::Rewind::matches_floor(jump_floor, self.state.center, foot)
                    {
                        let [x, y, z] = self.takeoff_velocity(support);
                        self.launch_drift = [x, z];
                        self.motion.jump(speed + y);
                        jumped = true;
                    } else {
                        self.inherit_floor_motion();
                        self.motion.grounded = false;
                        self.motion.floor = None;
                    }
                }
            }
        }
        let floor = floor.filter(|(top, xz)| top.is_finite() && xz.iter().all(|v| v.is_finite()));
        if let Some((top, center)) = floor {
            // A pose taken from the server can sit a hair under its floor's top.
            let foot = self.motion.position[1] - self.state.half_size[1];
            if !self.motion.grounded
                && !jumped
                && (-4.0..=0.0).contains(&self.motion.velocity[1])
                && (top - FLOOR_SNAP..top).contains(&foot)
                && humanoid_motion::inside_floor_hint(
                    self.motion.position[0], self.motion.position[2], center, FLOOR_HALF_EXTENT,
                )
            {
                self.motion.position[1] = top + self.state.half_size[1];
                self.motion.velocity[1] = 0.0;
                self.motion.grounded = true;
            }
        }
        let input = self.motion_input(direction, floor.map(|(top, xz)| (top, xz, FLOOR_HALF_EXTENT)));
        let dims = self.dimensions();
        let params = self.motion_params();
        let [x, y, z] = direction;
        self.step_motion(&dims, &params, &input, y / x.hypot(z).max(1.), goal);
        self.state.center = self.motion.position;
        self.state.velocity = self.motion.velocity;
        self.state.grounded = self.motion.grounded && !self.flying;
        if let Some(omega) = self.motor_spin {
            self.advance_motor(omega, self.stepper.step_seconds);
        } else {
            self.motor_rate = [0.; 3];
        }
        if self.motor_spin.is_none() || self.motor_group.as_ref().is_some_and(|g| g.free_yaw) {
            self.rotation = self.facing.turn(self.rotation, direction, self.stepper.step_seconds,
                self.active_state.or(Some(self.motion.state)), self.free_motion);
        }
        self.velocity_pending = false;
        Ok(jumped)
    }

    fn advance_motor(&mut self, omega: [f64; 3], seconds: f64) {
        let omega = if let Some(local) = self.motor_group.as_ref().and_then(|g| g.direct_local) {
            std::array::from_fn(|i| (0..3).map(|j| self.rotation[3*i+j]*local[j]).sum())
        } else if let Some(group) = &self.motor_group {
            self.orientation_rows.clear();
            if self.motor_elapsed == 0. {
                self.reactions.clone_from(&group.initial);
                if let Some(rate) = group.initial_rate { self.motor_rate = rate; }
            }
            for row in &group.relative {
                use crate::rust_host::frame_phases::local_physics::OwnedCorrection;
                self.orientation_rows.push(OwnedCorrection::relative_spin(
                    &self.rotation, &group.inverse, row.relative, row.support, self.motor_elapsed,
                    row.torque * seconds, row.reference.map(|k| (k, &self.reactions[k], &group.tensors[k]))));
            }
            for (d, reference) in group.orientations.iter().zip(&group.references) {
                let row = match *reference {
                    Some(k) => d.prepare_pair(self.motion.position, &self.rotation, seconds,
                        &group.inverse, k, &self.reactions[k], &group.tensors[k]),
                    None => d.prepare(self.motion.position, &self.rotation, seconds,
                        self.motor_elapsed, ([0.; 3], Some(&group.inverse))),
                };
                if let Some(row) = row {
                    self.orientation_rows.push(row);
                }
            }
            self.motor_elapsed += seconds;
            let rate = crate::rust_host::frame_phases::local_physics::reaction_spin(
                &self.rotation, self.motor_rate, [0.; 3], Some(&group.inverse), seconds,
                &self.orientation_rows, group.drives.first(), group.drives.get(1..).unwrap_or_default(),
                &mut self.motor_impulses, &mut self.reactions, &group.tensors,
            ).unwrap_or(self.motor_rate);
            for body in &mut self.reactions { body.advance(seconds); }
            rate
        } else { self.motor_cost.map_or(omega, |cost|
            crate::rust_host::frame_phases::local_physics::limited_spin(
                &self.rotation, cost, self.motor_rate, omega, seconds)) };
        self.motor_rate = omega;
        let speed = omega.iter().map(|v| v*v).sum::<f64>().sqrt();
        self.rotation = crate::rust_host::frame_phases::local_physics::spin_rotation(
            self.rotation, omega, seconds, speed,
        );
    }

    // A failed takeoff can discover lost support before the walking step.
    // Carry horizontal transport just as for a walk-off, without lift.
    fn inherit_floor_motion(&mut self) {
        if !self.free_motion && !self.velocity_pending && (self.vertical_free() || self.mover_axes.vertical_line())
            && matches!(self.motion.state, humanoid_motion::RUNNING | humanoid_motion::LANDED)
        {
            self.launch_drift = self.exit_base;
        }
    }

    // Sample the actual contact, not a cached index that may refer to a
    // different collider after streaming. Only a recorded takeoff can
    // supply motion for a missing floor during prediction replay.
    fn takeoff_velocity(&mut self, support: Option<humanoid_motion::Floor>) -> [f64; 3] {
        let center = self.motion.position;
        if support.is_some() || self.replay_support.is_some_and(|s| s.collider == u32::MAX) {
            self.sampled_takeoff = Some(SurfaceMotion { linear: [0.;3], spin: [0.;3], center });
        }
        if self.free_motion || !self.vertical_free() || self.velocity_pending
            || !matches!(self.motion.state, humanoid_motion::RUNNING | humanoid_motion::LANDED | humanoid_motion::FREEFALL)
        { return [0.; 3]; }
        let Some(floor) = support else {
            if let Some(motion) = self.replay_support.filter(|s| s.collider == u32::MAX)
                .and_then(|s| s.motion)
            {
                self.sampled_takeoff = Some(motion);
                return motion.at(center);
            }
            return [0.;3];
        };
        let contact = SupportSample::resolve(floor.collider, &self.floor_motion, self.replay_support);
        self.sampled_support = Some(contact);
        let Some(motion) = contact.motion else { return [0.; 3] };
        let linear = motion.at(floor.support_point(center, self.dimensions().root_half));
        // Anchor the foot probe's velocity at the original root so a corrected
        // root displacement still contributes spin × displacement after removal.
        self.sampled_takeoff = Some(SurfaceMotion { linear, spin: motion.spin, center });
        linear
    }

    /// Take off relative to the seat's velocity at the rider's root.
    fn jump_off_seat(&mut self, speed: f64) {
        self.apply_humanoid_state(8);
        self.sync_motion_from_body();
        let [x, y, z] = self.state.velocity;
        self.launch_drift = [x, z];
        self.motion.jump(speed + y);
        self.state.velocity[1] = speed + y;
        self.state.grounded = false;
    }

    // Both jump paths can run before the next movement step notices a
    // streamed-out ladder or a change in water level.
    fn jump_contact(&mut self) -> JumpContact {
        use crate::rust_host::frame_phases::local_physics::deep_enough;
        let state = self.motion.state;
        if !self.motion.allows_state(state) { return JumpContact::None; }
        let launch = match state {
            humanoid_motion::CLIMBING => {
                let [x,z] = self.motion.grip.unwrap_or_else(|| self.motion_input([0.;3], None).facing);
                humanoid_motion::ladder_ahead(&self.surfaces, self.motion.position, &self.dimensions(),
                    [x,0.,z], &mut self.scratch).is_some()
            }
            // ChangeState can hold Swimming independently of terrain.
            // Only automatically detected swimming needs a fresh sample.
            humanoid_motion::SWIMMING if self.active_state == Some(state) => true,
            humanoid_motion::SWIMMING if self.has_water() => {
                let depth = self.immersion(self.motion.position, self.dimensions().root_half);
                if deep_enough(humanoid_motion::JUMPING.into(), depth) {
                    return JumpContact::Stroke;
                }
                deep_enough(state.into(), depth)
            }
            _ => false,
        };
        if launch { JumpContact::Launch } else { JumpContact::None }
    }

    pub fn apply_jump(&mut self, speed: f64) -> Result<bool, LivePhysicsError> {
        if self.invalidated {
            return Err(LivePhysicsError::Invalidated);
        }
        if !speed.is_finite() || speed <= 0.0 || speed > 100_000.0 {
            return Err(LivePhysicsError::InvalidIntent);
        }
        if !self.motion.allows_state(humanoid_motion::JUMPING) || !self.vertical_free() {
            return Ok(false);
        }
        self.sync_motion_from_body();
        let dims = self.dimensions();
        let params = self.motion_params();
        let support = self.motion.takeoff_support(&self.surfaces, &dims, &params, &mut self.scratch);
        if matches!(self.motion.state, humanoid_motion::CLIMBING | humanoid_motion::SWIMMING) {
            match self.jump_contact() {
                JumpContact::Stroke => {
                    self.stroke_pending = true;
                    return Ok(true);
                }
                JumpContact::None if support.is_none() => return Ok(false),
                _ => {}
            }
        }
        let [x, y, z] = self.takeoff_velocity(support);
        let jumped = self.motion.jump_from_support(support, speed + y);
        if !jumped && self.state.grounded && !self.motion.grounded {
            self.inherit_floor_motion();
        }
        self.state.grounded = self.motion.grounded;
        if jumped {
            self.launch_drift = [x, z];
            self.state.velocity[1] = speed + y;
        }
        Ok(jumped)
    }

    /// The controller follows writes to the body (received poses, velocity
    /// writes, pivots) before it steps.
    fn sync_motion_from_body(&mut self) {
        self.motion.position = self.state.center;
        self.motion.velocity = self.state.velocity;
        self.motion.grounded = self.state.grounded;
    }

    /// Move only the detached, already-authorized local root. A later received
    /// correction still wins. Preserve velocity, as a pivot is a transform edit.
    fn apply_pivot(&mut self, position: [f64; 3], rotation: [f64; 9], now: f64) -> Result<(), LivePhysicsError> {
        if self.invalidated { return Err(LivePhysicsError::Invalidated); }
        if position.iter().any(|v|!v.is_finite() || v.abs()>=1e9)
            || !crate::physics_sender::validate_rotation(rotation)
            || !now.is_finite() || now<0.
            || self.last_call_at.is_some_and(|last|now<last)
        { return Err(LivePhysicsError::InvalidIntent); }
        self.state.center=position;
        self.running_base = [0.; 2];
        self.exit_base = [0.; 2];
        self.stroke_pending = false;
        self.launch_drift = [0.; 2];
        self.state.grounded=false;
        self.rotation=rotation;
        self.stepper=humanoid_motion::Stepper::new(self.gravity);
        self.sync_motion_from_body();
        self.motion.clear_floor_after_pivot();
        self.last_frame_at=Some(now);
        Ok(())
    }

    fn current_frame(&self) -> PredictionFrame {
        PredictionFrame {
            binding: self.binding,
            based_on_received_revision: self.received_revision,
            position: self.state.center,
            rotation: self.rotation,
            velocity: self.state.velocity,
            grounded: self.state.grounded,
            fixed_steps: 0,
            pivoted: false,
            simulated_seconds: 0.0,
            dropped_seconds: 0.0,
            ground_contacts: 0,
            server_acceptance_confirmed: false,
            humanoid_state: self.motion.state,
            passed_state: None,
        }
    }

    pub fn job_report(&self) -> serde_json::Value {
        serde_json::json!({
            "job_statistics":self.job_statistics.report(),
            "job_scheduler":self.job_scheduler.report()
        })
    }

    pub fn received_revision(&self) -> u64 {
        self.received_revision
    }

    pub fn binding(&self) -> OwnBinding {
        self.binding
    }

    pub fn position(&self) -> [f64; 3] {
        self.state.center
    }

    fn vertical_free(&self) -> bool {
        self.mover_velocity.is_none() || self.mover_axes.vertical_free()
    }

    pub fn mover_velocity(&self) -> Option<[f64; 3]> {
        self.mover_velocity
    }

    pub fn set_mover_velocity(
        &mut self,
        velocity: Option<[f64; 3]>,
    ) -> Result<(), LivePhysicsError> {
        self.set_mover_target(velocity, humanoid_motion::MoverAxes::Full)
    }

    fn release_mover(&mut self, direction: [f64; 3]) -> Result<(), LivePhysicsError> {
        let had_mover = self.mover_velocity.is_some();
        let axes = self.mover_axes;
        self.set_mover_velocity(None)?;
        if had_mover && !self.free_motion && !self.velocity_pending {
            let h = crate::movement_math::horizontal_input(direction);
            // Only release components the mover actually controlled.
            let v = self.state.velocity;
            self.state.velocity = axes.apply(v, [
                h[0] * self.walk_speed,
                v[1].min(0.),
                h[2] * self.walk_speed,
            ]);
            self.sync_motion_from_body();
        }
        Ok(())
    }

    fn set_mover_target(
        &mut self,
        velocity: Option<[f64; 3]>,
        axes: humanoid_motion::MoverAxes,
    ) -> Result<(), LivePhysicsError> {
        self.set_limited_mover(velocity, axes, None)
    }

    fn set_limited_mover(
        &mut self,
        velocity: Option<[f64; 3]>,
        axes: humanoid_motion::MoverAxes,
        limit: Option<humanoid_motion::MoverLimit>,
    ) -> Result<(), LivePhysicsError> {
        if self.invalidated {
            return Err(LivePhysicsError::Invalidated);
        }
        if let Some(v) = velocity {
            if v.iter().any(|c| !c.is_finite() || c.abs() > 1.0e6) {
                return Err(LivePhysicsError::InvalidIntent);
            }
            if limit.is_none() {
                let v = axes.apply(self.state.velocity, v);
                self.state.velocity = v;
                if v[1] > 0.0 {
                    if self.state.grounded && axes.vertical_line() {
                        self.inherit_floor_motion();
                    }
                    self.state.grounded = false;
                }
                self.sync_motion_from_body();
            }
        }
        if self.mover_velocity.is_some() {
            self.launch_drift = self.mover_axes.free_launch_motion(self.launch_drift);
        }
        if velocity.is_some() && (self.mover_velocity.is_none() || axes != self.mover_axes) {
            self.launch_drift = axes.free_launch_motion(self.launch_drift);
        }
        self.mover_velocity = velocity;
        self.mover_axes = axes;
        self.mover_max_accel = limit;
        Ok(())
    }

    fn apply_humanoid_state(&mut self, state: u64) {
        self.flying = state == 6;
        self.free_motion = matches!(state, 6 | 16);
        self.active_state = match state {
            0 | 1 | 4 | 6 | 12 | 13 | 14 | 15 | 16 | 18 => Some(state as u8),
            _ => None,
        };
        if self.flying {
            self.state.grounded = false;
            if self.state.velocity[1] < 0.0
                && !self.velocity_pending
                && self.mover_velocity.is_none()
            {
                self.state.velocity[1] = 0.0;
            }
        }
    }
}

struct StackInstanceKey {
    buf: [u8; 24],
    len: u8,
}

impl StackInstanceKey {
    fn new(key: u64) -> Self {
        use std::io::Write as _;
        let mut buf = [0u8; 24];
        let mut cursor = &mut buf[..];
        let _ = write!(cursor, "{}:{}", key >> 32, key as u32);
        let len = (24 - cursor.len()) as u8;
        Self { buf, len }
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len as usize]).expect("ascii instance key")
    }
}

fn hash_class_parents(parents: &HashMap<String, String>) -> u64 {
    let mut sum = parents.len() as u64;
    for (child, parent) in parents {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        child.hash(&mut h);
        parent.hash(&mut h);
        sum = sum.wrapping_add(h.finish().rotate_left(7));
    }
    sum
}

fn received_reference(value: Option<serde_json::Value>) -> Option<String> {
    value?.get("$ref")?.as_str().map(str::to_owned)
}

fn motor_group(intent: &serde_json::Value) -> Result<Option<Arc<MotorGroup>>, LivePhysicsError> {
    use crate::rust_host::frame_phases::local_physics::{AngularDrive, AngularTarget, inverse_wedge_tensor};
    let value = &intent["motor_group"];
    if value.is_null() { return Ok(None); }
    let invalid = || LivePhysicsError::InvalidIntent;
    use crate::rust_host::frame_phases::local_physics::SpinRow;
    let rows = value.as_array().filter(|rows| !rows.is_empty()).ok_or_else(invalid)?;
    let mut direct_local = None;
    let inertia = motor_cost(intent)?;
    let mut drives = Vec::with_capacity(rows.len());
    let mut orientations = Vec::new();
    let mut references = Vec::new();
    let mut initial = Vec::new();
    let mut tensors = Vec::new();
    let mut slots = std::collections::HashMap::new();
    let mut relative_rows = Vec::new();
    let mut initial_rate = None;
    let mut reference = |reaction: Option<(String, [[f64;3];3])>, support| {
        let Some((id, tensor)) = reaction else { return Ok(None) };
        if id.is_empty() || !(0..3).all(|i| tensor[i][i] > 0.) { return Err(invalid()); }
        let inv = inverse_wedge_tensor(tensor, 1.).map_err(|_| invalid())?;
        let k = *slots.entry(id).or_insert_with(|| {
            tensors.push(inv);
            initial.push(crate::rust_host::frame_phases::local_physics::ReactionState::new(support));
            initial.len()-1
        });
        Ok(Some(k))
    };
    for row in rows {
        let command = <SpinRow as serde::Deserialize>::deserialize(row).map_err(|_| invalid())?;
        let valid_speed = |v: [f64; 3]| v.iter().all(|x| x.abs() <= 1e6);
        let (target, gain, limits) = match command {
            SpinRow::Align { offset, attachment, goal, support, kind, look, gain, speed_cap, torque, reaction } => {
                if !(0..=5).contains(&kind) || !valid_speed(support)
                    || !crate::physics_sender::validate_rotation(attachment)
                    || !crate::physics_sender::validate_rotation(goal)
                    || gain.is_some_and(|v| v <= 0.) || speed_cap.is_some_and(|v| v < 0.)
                    || torque.is_some_and(|v| v <= 0.) { return Err(invalid()); }
                references.push(reference(reaction, support)?);
                orientations.push(crate::rust_host::frame_phases::local_physics::OwnedOrientation::new(
                    offset, attachment, goal, support, kind, look, gain.unwrap_or(f64::INFINITY),
                    speed_cap.unwrap_or(f64::INFINITY), torque.unwrap_or(f64::INFINITY)));
                continue;
            }
            SpinRow::Relative { relative, support, torque, reaction, initial, resolved } => {
                if ![relative, support, initial, resolved].into_iter().all(valid_speed)
                    || torque.is_some_and(|v| v <= 0.) { return Err(invalid()); }
                initial_rate.get_or_insert(initial);
                relative_rows.push(RelativeSpin { relative, support, torque: torque.unwrap_or(f64::INFINITY),
                    reference: reference(reaction, support)? });
                continue;
            }
            SpinRow::Local { local_spin, torque, initial, resolved } => {
                if ![local_spin, initial, resolved].into_iter().all(valid_speed)
                    || torque.is_some_and(|v| v <= 0.) { return Err(invalid()); }
                if rows.len() == 1 && torque.is_none() {
                    direct_local = Some(local_spin);
                    continue;
                }
                initial_rate.get_or_insert(initial);
                (AngularTarget::Constraint { target: local_spin, local: true,
                    max_torque: torque.unwrap_or(f64::INFINITY), reference_spin: [0.;3] }, 0., [Some(0.);3])
            }
            SpinRow::Constraint(target, cap) => {
                if !valid_speed(target) || cap.is_some_and(|v| v <= 0.) { return Err(invalid()); }
                (AngularTarget::Constraint { target, local: false, max_torque: cap.unwrap_or(f64::INFINITY),
                    reference_spin: [0.; 3] }, 0., [Some(0.); 3])
            }
            SpinRow::Speed { speed, gain, limits } if valid_speed(speed) =>
                (AngularTarget::Speed(speed), gain, limits),
            SpinRow::Gyro { rotation, gain, damping, limits }
                if damping >= 0. && crate::physics_sender::validate_rotation(rotation) =>
                (AngularTarget::Orientation(rotation, damping), gain, limits),
            _ => return Err(invalid()),
        };
        if gain < 0. || limits.iter().flatten().any(|v| *v < 0.) { return Err(invalid()); }
        drives.push(AngularDrive { target, gain, limits: limits.map(|v| v.unwrap_or(f64::INFINITY)),
            inverse_moments: [0.; 3] });
    }
    let inverse = if direct_local.is_some() { [[0.;3];3] } else {
        inverse_wedge_tensor(inertia.ok_or_else(invalid)?, 1.).map_err(|_| invalid())?
    };
    let free_yaw = intent["yaw_driven"] == false;
    if free_yaw && (direct_local.is_some() || !relative_rows.is_empty()
        || drives.iter().any(|d| matches!(d.target, AngularTarget::Constraint { .. }) || d.limits[1] > 0.)) {
        return Err(invalid());
    }
    Ok(Some(Arc::new(MotorGroup { free_yaw, direct_local, inverse, drives, orientations, references, initial, tensors,
        relative: relative_rows, initial_rate })))
}

fn motor_cost(intent: &serde_json::Value) -> Result<Option<[[f64; 3]; 3]>, LivePhysicsError> {
    let cost = &intent["motor_cost"];
    if cost.is_null() { return Ok(None); }
    let matrix = <[[f64; 3]; 3] as serde::Deserialize>::deserialize(cost)
        .map_err(|_| LivePhysicsError::InvalidIntent)?;
    if intent["motor_spin"].is_null() || !matrix.iter().flatten().all(|v| v.is_finite())
        || !(0..3).all(|i| matrix[i][i] > 0.) {
        return Err(LivePhysicsError::InvalidIntent);
    }
    Ok(Some(matrix))
}

fn motor_spin(intent: &serde_json::Value) -> Result<Option<[f64; 3]>, LivePhysicsError> {
    let locked = intent["yaw_driven"] == true;
    if intent["motor_spin"].is_null() { return Ok(locked.then_some([0.; 3])); }
    let spin = received_vector_ref(intent.get("motor_spin")).ok_or(LivePhysicsError::InvalidIntent)?;
    let tilt_only = intent["yaw_driven"] == false && intent["motor_group"].is_array() && spin == [0.;3];
    if (!locked && !tilt_only) || spin.iter().any(|v| !v.is_finite() || v.abs() > 1e6) {
        return Err(LivePhysicsError::InvalidIntent);
    }
    Ok(Some(spin))
}

fn mover_limit(intent: &serde_json::Value) -> Result<Option<humanoid_motion::MoverLimit>, LivePhysicsError> {
    let value = &intent["mover_max_accel"];
    if value.is_null() { return Ok(None); }
    let limit = <humanoid_motion::MoverLimit as serde::Deserialize>::deserialize(value)
        .map_err(|_| LivePhysicsError::InvalidIntent)?;
    limit.valid().then_some(Some(limit)).ok_or(LivePhysicsError::InvalidIntent)
}

fn mover_axes(intent: &serde_json::Value) -> Result<humanoid_motion::MoverAxes, LivePhysicsError> {
    let Some(raw) = intent.get("mover_axes") else { return Ok(humanoid_motion::MoverAxes::Full) };
    <humanoid_motion::MoverAxes as serde::Deserialize>::deserialize(raw)
        .ok().and_then(|axes| axes.normalized()).ok_or(LivePhysicsError::InvalidIntent)
}

fn received_vector_ref(value: Option<&serde_json::Value>) -> Option<[f64; 3]> {
    let value = value?;
    let values = value.get("$vector3").unwrap_or(value).as_array()?;
    if values.len() != 3 {
        return None;
    }
    let mut result = [0.0; 3];
    for (output, value) in result.iter_mut().zip(values) {
        *output = value.as_f64().filter(|value| value.is_finite())?;
    }
    Some(result)
}

fn received_vector(value: Option<serde_json::Value>) -> Option<[f64; 3]> {
    received_vector_ref(value.as_ref())
}

fn received_instance_key(id: &str) -> Option<u64> {
    let (scope, index) = id.split_once(':')?;
    Some((scope.parse::<u64>().ok()? << 32) | index.parse::<u64>().ok()?)
}

fn read_node_cframe(node: &ReadOnlyNode) -> Option<([f64; 3], Option<[f64; 9]>)> {
    let (frame, _) = received::node_frame_source(node, false)?;
    let position = received_vector_ref(frame.get("position"))?;
    let rotation = parse_frame_rotation_for_character(&frame);
    Some((position, rotation))
}

fn read_node_assembly_linear_velocity(node: &ReadOnlyNode) -> Option<[f64; 3]> {
    node.property_vec3("AssemblyLinearVelocity")
        .filter(|v| v.iter().all(|n| n.is_finite()))
        .or_else(|| received_vector(node.property("AssemblyLinearVelocity")))
}

/// Surface reads do not need velocities or other packet metadata.
fn read_surface_pose(node: &ReadOnlyNode) -> Option<([f64; 3], [f64; 9])> {
    if ["Position", "Orientation", "Rotation"].iter().any(|key| node.has_property(key)) {
        return weld_frame(received::node_frame(node)?);
    }
    let key = node.latest_key("CFrame", "ReplicationPV");
    if let Some((position, Some(rotation))) = node.property_cframe_with_axes(key) {
        return Some((position, rotation));
    }
    weld_frame(read_node_frame(node)?)
}

fn read_node_frame(node: &ReadOnlyNode) -> Option<serde_json::Value> {
    received::node_frame(node)
}

fn read_node_bool_with_default(view: &WorldView, node: &ReadOnlyNode, key: &str) -> Option<bool> {
    if node.has_property(key) {
        return node.property_bool(key);
    }
    received::property(view, node.id(), key).and_then(|v| v.as_bool())
}

fn read_node_vec3_with_default(
    view: &WorldView,
    node: &ReadOnlyNode,
    key: &str,
) -> Option<[f64; 3]> {
    let key = if key == "Size" { received::latest_key(node,key,"size") } else { key };
    if let Some(v) = node.property_vec3(key).filter(|v| v.iter().all(|n| n.is_finite())) {
        return Some(v);
    }
    if node.has_property(key) {
        return received_vector(node.property(key));
    }
    received_vector(received::property(view, node.id(), key))
}

fn read_node_owner_id(node: &ReadOnlyNode) -> Option<u64> {
    node.property_f64("NetworkOwnerV3")
        .filter(|v| v.is_finite() && *v >= 0.0 && v.fract() == 0.0)
        .map(|v| v as u64)
}

fn humanoid_state_name(state: u64) -> Option<&'static str> {
    match state {
        0 => Some("FallingDown"),
        1 => Some("Ragdoll"),
        2 => Some("GettingUp"),
        3 => Some("Jumping"),
        4 => Some("Swimming"),
        5 => Some("Freefall"),
        6 => Some("Flying"),
        7 => Some("Landed"),
        8 => Some("Running"),
        10 => Some("RunningNoPhysics"),
        11 => Some("StrafingNoPhysics"),
        12 => Some("Climbing"),
        13 => Some("Seated"),
        14 => Some("PlatformStanding"),
        15 => Some("Dead"),
        16 => Some("Physics"),
        18 => Some("None"),
        _ => None,
    }
}

use rove_client_core::physics::{axis_aligned_rotation as cframe_selector_matrix, pv_selector_matrix};

pub(crate) fn unpack_hex_quaternion_matrix(hex_str: &str) -> Option<[f64; 9]> {
    if hex_str.len() != 12 {
        return None;
    }
    let mut bytes = [0u8; 6];
    for (i, slot) in bytes.iter_mut().enumerate() {
        *slot = u8::from_str_radix(hex_str.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    rove_client_core::physics::packed_quaternion_matrix(bytes)
}

pub(crate) fn parse_frame_rotation(frame: &serde_json::Value) -> Option<[f64; 9]> {
    if let Some(rot) = frame.get("rotation") {
        if let Some(r) = rot.as_array() {
            if r.len() != 9 {
                return None;
            }
            let mut matrix = [0.0; 9];
            for (to, from) in matrix.iter_mut().zip(r) {
                *to = from.as_f64()?;
            }
            return crate::physics_sender::validate_rotation(matrix).then_some(matrix);
        }
        if let Some(selector) = rot.as_u64() {
            return pv_selector_matrix(selector);
        }
        if let Some(hex_str) = rot.as_str() {
            return unpack_hex_quaternion_matrix(hex_str);
        }
        return None;
    }
    let selector = frame.get("rotation_id")?.as_u64()?;
    if selector == 0 {
        return frame
            .get("packed_rotation")
            .and_then(serde_json::Value::as_str)
            .and_then(unpack_hex_quaternion_matrix);
    }
    cframe_selector_matrix(selector)
}

fn parse_frame_rotation_for_character(frame: &serde_json::Value) -> Option<[f64; 9]> {
    parse_frame_rotation(frame)
}

fn is_character_root_class(class: Option<&str>, parents: &HashMap<String, String>) -> bool {
    let Some(mut cur) = class else {
        return false;
    };
    if matches!(cur, "Part" | "BasePart" | "MeshPart") {
        return true;
    }
    for _ in 0..64 {
        if cur == "BasePart" {
            return true;
        }
        let Some(parent) = parents.get(cur) else {
            return false;
        };
        cur = parent;
    }
    false
}

#[derive(Clone, Debug)]
struct ResolvedSnapshotParts {
    evidence: OwnCharacterEvidence,
    revision: u64,
    body: BodyState,
    gravity: f64,
    walk_speed: f64,
    surfaces: Arc<CollisionWorld>,
    /// HipHeight (+ R6 leg length): how far the root stands above its floor.
    leg_height: f64,
    max_slope_angle: f64,
    root_id: String,
    workspace_id: String,
    received_rotation: Option<[f64; 9]>,
    rotation_revision: u64,
    /// The received root position as sent (`body.center` may be lifted out
    /// of a collider the body starts inside).
    received_center: [f64; 3],
    walk_speed_revision: u64,
    pose_revision: u64,
    cframe_won: bool,
}

/// Build a detached prediction snapshot only from properties in this received view.
pub fn received_snapshot(
    view: &WorldView,
    class_parents: &HashMap<String, String>,
    player_id: &str,
    user_id: u64,
    client_scope: u64,
    streaming_region_confirmed: bool,
    now_monotonic: f64,
) -> Option<ReceivedPhysicsSnapshot> {
    let parts = resolve_snapshot_parts(
        view,
        class_parents,
        player_id,
        user_id,
        client_scope,
        streaming_region_confirmed,
        None,
        None,
        |character, root, center, _, _, _| {
            let (surfaces, server_owner_id) =
                received_surfaces_near(view, class_parents, Some(character), Some(root), None,
                    &mut ColliderMemo::default(), Some(center));
            (Arc::new(CollisionWorld::new(surfaces)), server_owner_id)
        },
    )?;
    Some(ReceivedPhysicsSnapshot {
        evidence: parts.evidence,
        revision: parts.revision,
        received_at_monotonic: now_monotonic,
        body: parts.body,
        gravity: parts.gravity,
        walk_speed: parts.walk_speed,
        surfaces: parts.surfaces.aabbs(),
    })
}

#[allow(clippy::too_many_arguments)]
fn resolve_snapshot_parts(
    view: &WorldView,
    class_parents: &HashMap<String, String>,
    player_id: &str,
    user_id: u64,
    client_scope: u64,
    streaming_region_confirmed: bool,
    humanoid_hint: Option<&str>,
    character_children: Option<&[String]>,
    resolve_colliders: impl FnOnce(&str, &str, [f64; 3], Option<[f64; 9]>, bool, u64) -> (Arc<CollisionWorld>, Option<u64>),
) -> Option<ResolvedSnapshotParts> {
    if view.class_name(player_id) != Some("Player")
        || view
            .get_property(player_id, "UserId")
            .and_then(|value| value.as_f64())
            != Some(user_id as f64)
    {
        return None;
    }
    let character = received_reference(view.get_property(player_id, "Character"))?;
    if view.class_name(&character) != Some("Model") {
        return None;
    }
    let mut humanoid = humanoid_hint
        .filter(|id| {
            view.class_name(id) == Some("Humanoid") && view.parent(id) == Some(character.as_str())
        })
        .map(str::to_owned);
    if humanoid.is_none() {
        if let Some(children) = character_children {
            for id in children {
                if view.class_name(id) == Some("Humanoid")
                    && view.parent(id) == Some(character.as_str())
                {
                    humanoid = Some(id.clone());
                }
            }
        } else {
            view.for_each_node(|node| {
                if node.class_name() == "Humanoid"
                    && view.parent(node.id()) == Some(character.as_str())
                {
                    humanoid = Some(node.id().to_owned());
                }
            });
        }
    }
    let humanoid = humanoid?;
    let valid_root = |id: &str| {
        is_character_root_class(view.class_name(id), class_parents)
            && view.parent(id) == Some(character.as_str())
    };
    // Humanoid.RootPart is the character's HumanoidRootPart (Roblox derives
    // it; it is not replicated), the part the server gives this client
    // ownership of. Model.PrimaryPart is only a fallback: games set it to
    // another part (weird strict dad's R6 lobby characters: the Head), whose
    // received NetworkOwnerV3 stays the server's.
    let primary = received_reference(view.get_property(&character, "PrimaryPart"));
    let mut root = received_reference(view.get_property(&humanoid, "RootPart"))
        .filter(|id| valid_root(id));
    let named_root = |root: &mut Option<String>, candidate_name: &str| {
        if root.is_some() {
            return;
        }
        if let Some(children) = character_children {
            for id in children {
                if valid_root(id) && received::name_is(view, id, candidate_name) {
                    *root = Some(id.clone());
                    return;
                }
            }
        } else {
            view.for_each_node(|node| {
                if root.is_none()
                    && view.parent(node.id()) == Some(character.as_str())
                    && is_character_root_class(Some(node.class_name()), class_parents)
                    && received::name_is(view, node.id(), candidate_name)
                {
                    *root = Some(node.id().to_owned());
                }
            });
        }
    };
    named_root(&mut root, "HumanoidRootPart");
    if root.is_none() {
        root = primary.clone().filter(|id| valid_root(id));
    }
    named_root(&mut root, "Torso");
    named_root(&mut root, "UpperTorso");
    let root = root?;
    let root_node = view.read_only_node(&root)?;
    let (frame, cframe_won) = received::node_frame_source(&root_node, true)?;
    let position = received_vector_ref(frame.get("position"))?;
    let received_rotation = parse_frame_rotation_for_character(&frame);
    let mut half_size = read_node_vec3_with_default(view, &root_node, "Size")?.map(|v| v / 2.0);
    let mut leg_height = 0.0;
    let humanoid_node = view.read_only_node(&humanoid)?;
    if let Some(hip) = if humanoid_node.has_property("HipHeight") {
        humanoid_node.property_f64("HipHeight")
    } else {
        received::property(view, &humanoid, "HipHeight").and_then(|v| v.as_f64())
    }
    .filter(|v| v.is_finite() && *v >= 0.)
    {
        let rig = humanoid_node
            .property("RigType")
            .or_else(|| received::property(view, &humanoid, "RigType"))
            .and_then(|v| v.as_u64().or_else(|| v["$enum"]["value"].as_u64()));
        let mut r6_leg = None;
        if rig == Some(0) {
            let mut visit = |id: &str| {
                if view.parent(id) == Some(character.as_str())
                    && received::name_is(view, id, "Left Leg")
                {
                    r6_leg = received_vector(view.read_only_node(id).and_then(|node|
                        node.property(received::latest_key(&node,"Size","size"))))
                    .map(|v| v[1]);
                }
            };
            if let Some(children) = character_children {
                for id in children {
                    visit(id);
                }
            } else {
                view.for_each_node(|node| visit(node.id()));
            }
        }
        if rig == Some(1) || r6_leg.is_some() {
            half_size[1] += hip + r6_leg.unwrap_or(0.);
            // The legs below the root don't collide; the Humanoid stands this far up.
            leg_height = hip + r6_leg.unwrap_or(0.);
        }
    }
    // A newer motion update supersedes the creation velocity. Never copy
    // a discarded movement packet's speed onto a reliable teleport.
    let packet_velocity = || crate::owned_part_poses::packet_component(&frame, 0).ok();
    let explicit_velocity = || read_node_assembly_linear_velocity(&root_node);
    let velocity = if cframe_won {
        explicit_velocity()
    } else if root_node.latest_key("AssemblyLinearVelocity", "ReplicationPV") == "ReplicationPV" {
        packet_velocity().or_else(explicit_velocity)
    } else {
        explicit_velocity().or_else(packet_velocity)
    }.unwrap_or([0.; 3]);
    let workspace = received_workspace_id(view, &root)?.to_owned();
    let gravity =
        received::property(view, &workspace, "Gravity").and_then(|value| value.as_f64())?;
    let walk_speed = if humanoid_node.has_property("WalkSpeed") {
        humanoid_node.property_f64("WalkSpeed")?
    } else {
        received::property(view, &humanoid, "WalkSpeed").and_then(|value| value.as_f64())?
    };
    let walk_speed_revision = humanoid_node
        .metadata_u64("property_revisions", "WalkSpeed")
        .unwrap_or(0);
    let max_slope_angle = if humanoid_node.has_property("MaxSlopeAngle") {
        humanoid_node.property_f64("MaxSlopeAngle")
    } else {
        received::property(view, &humanoid, "MaxSlopeAngle").and_then(|v| v.as_f64())
    }
    .filter(|v| v.is_finite())
    .unwrap_or(humanoid_motion::DEFAULT_MAX_SLOPE_ANGLE);
    let network_owner_scope = read_node_owner_id(&root_node);
    // Workspace.AuthorityMode (Enum.AuthorityMode.Server = 0): the server
    // simulates every character from the players' InputActions
    // (input_sender) and ignores client physics frames, so the own character
    // follows the received pose.
    // (There is no replicated "ServerAuthorityMode" property.)
    let server_authority = view
        .get_property(&workspace, "AuthorityMode")
        .and_then(|value| authority_mode_is_server(&value))
        .map(|value| ReceivedFlag {
            value,
            source: EvidenceSource::ServerReplication,
        });
    let explicit_anchored = root_node.property("Anchored");
    let anchored = explicit_anchored
        .as_ref()
        .and_then(|v| v.as_bool())
        .map(|value| ReceivedFlag {
            value,
            source: EvidenceSource::ServerReplication,
        })
        .or_else(|| {
            if explicit_anchored.is_some() {
                return None;
            }
            received::property(view, &root, "Anchored")
                .and_then(|value| value.as_bool())
                .map(|value| ReceivedFlag {
                    value,
                    source: EvidenceSource::VerifiedConstructorDefault,
                })
        });
    let revision = |key| root_node.metadata_u64("property_revisions", key).unwrap_or(0);
    let cframe_revision = revision("CFrame");
    let pv_revision = revision("ReplicationPV");
    let mut rotation_revision = cframe_revision.max(pv_revision);
    for key in ["Orientation", "Rotation"] {
        if root_node.has_property(key) {
            rotation_revision = rotation_revision.max(revision(key));
        }
    }
    let reliable_pose_revision = cframe_revision.max(revision("Position"))
        .max(root_node.created_sequence().unwrap_or(0));
    let pose_revision = if server_authority.is_some_and(|flag| flag.value) {
        reliable_pose_revision
    } else {
        reliable_pose_revision.max(pv_revision)
    };
    let character_key = received_instance_key(&character)?;
    let root_part_key = received_instance_key(&root)?;
    let (surfaces, server_owner_id) = resolve_colliders(
        &character,
        &root,
        position,
        received_rotation,
        server_authority.is_some_and(|flag| flag.value),
        pose_revision,
    );
    // A root that starts inside geometry (spawn inside terrain) is lifted onto
    // that collider's top so the controller starts supported instead of sinking.
    let received_center = position;
    let mut position = position;
    let mut scratch = Vec::new();
    let dims = humanoid_motion::Dimensions {
        root_half: [half_size[0], (half_size[1] - leg_height).max(1e-3), half_size[2]],
        leg: leg_height.min(half_size[1] - 1e-3).max(0.0),
    };
    let mut embedded = false;
    surfaces.query(position, position, &mut scratch);
    let containing = scratch.iter().copied().find(|i| surfaces.collider(*i).contains(position));
    if let Some(index) = containing {
        let collider = *surfaces.collider(index);
        let above = [position[0], collider.maximum[1] + 1.0, position[2]];
        if let Some((distance, _)) = collider.raycast(above, [0.0, -1.0, 0.0], collider.maximum[1] - collider.minimum[1] + 2.0) {
            let top = above[1] - distance + dims.leg + dims.root_half[1];
            if position[1] < top {
                position[1] = top;
            }
            embedded = true;
        }
    }
    // Standing on (or just above) a walkable floor.
    let params = humanoid_motion::Params::new(walk_speed, gravity, max_slope_angle);
    let grounded = embedded
        || humanoid_motion::probe_floor(&surfaces, position, &dims, &params, dims.leg + 0.35, &mut scratch)
            .is_some_and(|floor| position[1] - dims.root_half[1] - dims.leg - floor.height >= -0.35);
    let raw_assembly = root_node.property("AssemblyRootPart");
    let assembly = received_reference(raw_assembly.clone());
    let raw_physics_rep = root_node.property("PhysicsRepRootPart");
    let physics_rep = received_reference(raw_physics_rep.clone());
    Some(ResolvedSnapshotParts {
        evidence: OwnCharacterEvidence {
            binding: OwnBinding {
                world_generation: client_scope,
                user_id,
                character_id: character_key,
                root_part_id: root_part_key,
            },
            own_player_confirmed: true,
            character_model_confirmed: true,
            humanoid_confirmed: true,
            root_part_confirmed: true,
            root_in_workspace_confirmed: true,
            assembly_root_confirmed: assembly.as_deref() == Some(root.as_str())
                || (raw_assembly.is_none()
                    && (raw_physics_rep.is_none()
                        || physics_rep.as_deref() == Some(root.as_str()))),
            streaming_region_confirmed,
            anchored,
            network_owner_scope,
            server_owner_id,
            client_scope: Some(client_scope),
            ownership_granted: Some(ReceivedFlag {
                value: network_owner_scope.is_some_and(|owner| match server_owner_id {
                    Some(server) => owner != server,
                    None => Some(owner) == Some(client_scope),
                }),
                source: EvidenceSource::ServerReplication,
            }),
            server_authority_mode: server_authority,
        },
        revision: view.sequence(),
        body: BodyState {
            center: position,
            velocity,
            half_size,
            grounded,
        },
        gravity,
        walk_speed,
        surfaces,
        leg_height: dims.leg,
        max_slope_angle,
        root_id: root,
        workspace_id: workspace,
        received_rotation,
        rotation_revision,
        received_center,
        walk_speed_revision,
        pose_revision,
        cframe_won,
    })
}

/// `is_descendant_of` for many instances in one pass over an unchanged view. `known` holds,
/// for nodes already passed, how many parent steps lie between them and `ancestor` (None:
/// their chain ends without it), so instances that share a model stop at the first known
/// ancestor and still get exactly the plain walk's answer, 64-step bound included. A walk
/// cut off by the bound learns nothing about the nodes it passed and records nothing.
fn is_descendant_memo<'v>(
    view: &'v WorldView,
    id: &str,
    ancestor: &str,
    known: &mut HashMap<&'v str, Option<usize>, foldhash::fast::RandomState>,
) -> bool {
    const BOUND: usize = 64;
    if id == ancestor {
        return true;
    }
    let mut path: Vec<&'v str> = Vec::new();
    let mut current = view.parent(id);
    // Parent steps from `id` to `ancestor`, once resolved.
    let mut resolved = None;
    for step in 1..=BOUND {
        let Some(parent) = current else {
            resolved = Some(None);
            break;
        };
        if parent == ancestor {
            resolved = Some(Some(step));
            break;
        }
        if let Some(&found) = known.get(parent) {
            resolved = Some(found.map(|rest| step + rest));
            break;
        }
        // Nested previews have their own physics space. This check comes
        // after the memo hit so shared containers only need one class read.
        if matches!(view.class_name(parent), Some("WorldModel" | "Workspace")) {
            known.insert(parent, None);
            resolved = Some(None);
            break;
        }
        path.push(parent);
        current = view.parent(parent);
    }
    let Some(distance) = resolved else { return false };
    for (index, parent) in path.into_iter().enumerate() {
        // path[index] is index + 1 steps above `id`.
        known.insert(parent, distance.map(|d| d - (index + 1)));
    }
    distance.is_some_and(|d| d <= BOUND)
}

fn is_descendant_of(view: &WorldView, id: &str, ancestor: &str) -> bool {
    if id == ancestor {
        return true;
    }
    let mut current = view.parent(id);
    for _ in 0..64 {
        let Some(parent) = current else {
            return false;
        };
        if parent == ancestor {
            return true;
        }
        current = view.parent(parent);
    }
    false
}

#[allow(dead_code)]
fn received_surfaces(view: &WorldView, parents: &HashMap<String, String>) -> Vec<Collider> {
    received_surfaces_excluding(view, parents, None, None)
}

fn received_surfaces_excluding(
    view: &WorldView,
    parents: &HashMap<String, String>,
    exclude_character: Option<&str>,
    exclude_root: Option<&str>,
) -> Vec<Collider> {
    received_surfaces_excluding_and_terrain(view, parents, exclude_character, exclude_root, None).0
}

/// `terrain_floor_top`: where to put ground for a Terrain whose extent was
/// not replicated. Rove does not decode terrain voxels, so without a value
/// (no terrain data received) Terrain adds no collider at all.
/// Per-part collider results from the last build, keyed by node id and valid
/// while the node keeps the same immutable record. Rebuilding colliders used
/// to decode every part's Anchored/CanCollide/CFrame/Size on each world
/// change (every packet); now only changed parts are decoded again.
///
/// Memory: an entry is 40 bytes; a collidable part adds its collider inputs
/// (128 bytes) and the build derives the bounds. The record is held by a weak
/// mark, so a replaced record's properties are freed at once instead of at
/// this memo's next build (which may be long after: no character, no builds).
#[derive(Default)]
pub(crate) struct ColliderMemo {
    parts: HashMap<Arc<str>, MemoEntry, foldhash::fast::RandomState>,
    /// Weld offsets by weld, from the record they were read from.
    welds: HashMap<Arc<str>, WeldMemo, foldhash::fast::RandomState>,
    /// Seat welds present at the last collision build, including at join.
    seat_welds: Vec<Arc<str>>,
    seat_mount: Option<SeatMount>,
    seat_center: Option<AttachedCenter>,
    floor_centers: HashMap<Arc<str>, Option<AttachedCenter>>,
    // Resolve newly created and edited links against the committed view,
    // after all endpoint updates in the batch have arrived.
    pending_links: std::collections::HashSet<Arc<str>, foldhash::fast::RandomState>,
    pending_parts: std::collections::HashSet<Arc<str>, foldhash::fast::RandomState>,
    pair_rules: std::collections::HashSet<Arc<str>>,
    physics_service: Option<Arc<str>>,
    terrain_ids: Vec<Arc<str>>,
    terrain_window: Option<([f64;3],f64)>,
    water_runs: Vec<Collider>,
    pools: Vec<crate::rust_host::geometry::terrain_voxels::water::PoolMesh>,
    floor_materials: Vec<u16>,
    floor_grids: Vec<crate::rust_host::geometry::FloorGrid>,
    // Moving a container can change collision space without a part delta.
    collider_parents: std::collections::HashSet<Arc<str>, foldhash::fast::RandomState>,
    floor_motion: Arc<HashMap<u32, SurfaceMotion>>,
    // Only welded roots need a one-to-many lookup. Direct indices fit
    // alongside the build stamp in the existing part memo.
    floor_members: HashMap<Arc<str>, FloorHub>,
    // Sorted by collider index. Only welded floors need component lookup.
    floor_components: Vec<(u32, u32)>,
    // Dense build-local component IDs; one bit per assembly. A joint
    // update must not scan every mesh face for each endpoint.
    floor_groups: Vec<u64>,
    // Preserve base indices during filtering and welding. Extra mesh
    // colliders are appended after all ordinary parts have been placed.
    mesh_floors: HashMap<u32, MeshFloor>,
    mesh_templates: MeshTemplates,
    #[cfg(test)]
    template_hits: usize,
    #[cfg(test)]
    disable_template: bool,
    #[cfg(test)]
    single_template: bool,
    // Only welded meshes can rotate without a change to their own record.
    welded_rotations: HashMap<u32, [f64;9]>,
    // Borrow the last build only while it is still in use. Never retain
    // another copy of the hulls or keep a discarded collision world alive.
    previous_world: std::sync::Weak<CollisionWorld>,
    #[cfg(test)]
    mesh_reuses: usize,
    // Attachment paths and missing part IDs that can complete a joint.
    socket_links: HashMap<Arc<str>, Vec<Arc<str>>, foldhash::fast::RandomState>,
    changed_floors: std::collections::HashSet<Arc<str>>,
    class_is_part: HashMap<Box<str>, bool, foldhash::fast::RandomState>,
    stamp: u32,
    /// The last build's surface and unanchored counts, to size this one.
    counts: [usize; 2],
}

struct WeldMemo {
    record: rove_client_core::world::RecordMark,
    offset: Option<WeldOffset>,
    stamp: u32,
}

// A world-space mass center belongs to the pose at which it was observed.
// Keep the offset in the source body's axes, not the passenger's axes.
pub(crate) struct AttachedCenter {
    id: Arc<str>,
    created: Option<u64>,
    revision: u64,
    offset: [f64; 3],
}

impl AttachedCenter {
    pub(crate) fn resolve(cache: &mut Option<Self>, node: &ReadOnlyNode,
        (origin, axes): crate::character_contacts::Frame) -> Option<[f64; 3]> {
        if !node.has_property("AssemblyCenterOfMass") {
            *cache = None;
            return None;
        }
        let created = node.created_sequence();
        let revision = node.metadata_u64("property_revisions", "AssemblyCenterOfMass").unwrap_or(0);
        if let Some(saved) = cache.as_ref().filter(|v| v.id.as_ref() == node.id()
            && v.created == created && v.revision == revision) {
            return Some(std::array::from_fn(|i| origin[i] +
                (0..3).map(|j| axes[i*3+j]*saved.offset[j]).sum::<f64>()));
        }
        *cache = None;
        let center = received_vector(node.property("AssemblyCenterOfMass"))?;
        let offset = crate::movement_math::part_offset(&axes,
            std::array::from_fn(|i| center[i]-origin[i]));
        *cache = Some(Self { id: node.shared_id(), created, revision, offset });
        Some(center)
    }
}

struct SeatBase {
    pose: crate::character_contacts::Frame,
    source: ReadOnlyNode,
    origin: [f64; 3],
    center: Option<[f64; 3]>,
}

impl SeatBase {
    fn rider_velocity(&self, view: &WorldView, position: [f64; 3]) -> [f64; 3] {
        SurfaceMotion::read(view, &self.source, self.origin, self.center, None).at(position)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct SupportSample {
    collider: u32,
    // A stationary contact must remain stationary if the belt later starts.
    motion: Option<SurfaceMotion>,
}

impl SupportSample {
    fn resolve(collider: u32, motions: &HashMap<u32, SurfaceMotion>, replay: Option<Self>) -> Self {
        replay.filter(|s| s.collider == collider)
            .unwrap_or_else(|| Self { collider, motion: motions.get(&collider).copied() })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SurfaceMotion {
    pub linear: [f64; 3],
    pub spin: [f64; 3],
    pub center: [f64; 3],
}

impl SurfaceMotion {
    fn floor(view: &WorldView, node: &ReadOnlyNode, pose: crate::character_contacts::Frame,
        centers: &mut HashMap<Arc<str>, Option<AttachedCenter>>) -> Option<Self> {
        let center = if node.has_property("AssemblyCenterOfMass") {
            let saved = centers.entry(node.shared_id()).or_default();
            AttachedCenter::resolve(saved, node, pose)
        } else {
            None
        };
        Self::placed(view, node, pose.0, center, Some(pose.1))
    }

    pub(crate) fn received(view: &WorldView, node: &ReadOnlyNode, origin: [f64; 3]) -> Option<Self> {
        Self::received_with_center(view, node, origin, None)
    }

    pub(crate) fn received_with_center(view: &WorldView, node: &ReadOnlyNode, origin: [f64; 3],
        center: Option<[f64; 3]>) -> Option<Self> {
        Self::placed(view, node, origin, center, None)
    }

    fn placed(view: &WorldView, node: &ReadOnlyNode, origin: [f64; 3],
        center: Option<[f64; 3]>, axes: Option<[f64; 9]>) -> Option<Self> {
        // Unlike an anchored conveyor, Terrain defines the fixed world frame.
        if node.class_name() == "Terrain" { return None; }
        if !node.has_property("AssemblyLinearVelocity") && !node.has_property("AssemblyAngularVelocity")
            && !node.has_property("Velocity") && !node.has_property("RotVelocity")
            && !node.has_property("ReplicationPV") { return None; }
        let motion = Self::read(view, node, origin, center, axes);
        motion.spin.iter().chain(&motion.linear).all(|v| v.is_finite() && v.abs() <= 1e6)
            .then_some(motion)
    }

    fn collect(out: &mut HashMap<u32, Self>, index: usize, motion: Option<Self>) {
        if let Some(motion) = motion.filter(|m| m.linear != [0.; 3] || m.spin != [0.; 3])
        {
            out.insert(index as u32, motion);
        }
    }

    fn read(view: &WorldView, node: &ReadOnlyNode, origin: [f64; 3], center: Option<[f64; 3]>,
        axes: Option<[f64; 9]>) -> Self {
        let created = node.created_sequence().unwrap_or(0);
        let revision = |key: &str| node.metadata_u64("property_revisions", key).unwrap_or(created);
        let pv = node.property("ReplicationPV");
        let decoded = |index| crate::owned_part_poses::packet_component(pv.as_ref()?, index).ok();
        // Select each component independently: changing spin must not
        // restore an older linear velocity from the same physics packet.
        let component = |modern, legacy, decoded: Option<[f64; 3]>| {
            let keys = if revision(legacy) > revision(modern) { [legacy,modern] } else { [modern,legacy] };
            for key in keys {
                if revision("ReplicationPV") > revision(key) {
                    if let Some(value) = decoded { return (value,false); }
                }
                if let Some(value) = received_vector(node.property(key)) {
                    return (value,key == legacy);
                }
            }
            (decoded.unwrap_or([0.;3]),false)
        };
        let (linear,at_part) = component("AssemblyLinearVelocity","Velocity",decoded(0));
        let (spin,_) = component("AssemblyAngularVelocity","RotVelocity",decoded(1));
        // Legacy Velocity is already evaluated at the part, not the assembly COM.
        let center = if at_part { origin } else {
            center.or_else(|| received_vector(node.property("AssemblyCenterOfMass"))).unwrap_or_else(|| {
                // Only spinning supports need a lever arm. The packet may
                // omit the COM even when the shape has an off-center mass.
                if spin == [0.;3] { origin } else {
                    crate::owned_part_scene::shape_center(view,node,origin,axes.map(|r| (origin,r)))
                }
            })
        };
        Self { linear, spin, center }
    }

    pub(crate) fn at(self, position: [f64; 3]) -> [f64; 3] {
        let Self { linear, spin, center } = self;
        let result = std::array::from_fn(|i| {
            let j = (i + 1) % 3;
            let k = (i + 2) % 3;
            linear[i] + spin[j] * (position[k] - center[k]) - spin[k] * (position[j] - center[j])
        });
        if result.iter().all(|v| v.is_finite() && v.abs() <= 1.0e6) { result } else { [0.; 3] }
    }
}

struct SeatMount {
    seat: String,
    reported_roots: [Option<String>; 2],
    // Weld IDs from the seat toward the anchored or replicated root.
    path: Vec<Arc<str>>,
}

impl ColliderMemo {
    fn finish_world(&mut self, surfaces: Vec<Collider>) -> Arc<CollisionWorld> {
        let mut world = CollisionWorld::new(surfaces);
        // A collision index is local to one build. Keep the compact source
        // key alongside each part, including all pieces of a mesh floor.
        if !self.parts.is_empty() && world.len() != 0 {
            for (id,part) in &self.parts {
                if part.floor_index == u32::MAX { continue; }
                let Some(key) = received_instance_key(id) else { continue };
                world.set_support_key(part.floor_index,key);
                if let Some(mesh) = self.mesh_floors.get(&part.floor_index) {
                    for i in mesh.extra.clone() { world.set_support_key(i,key); }
                }
            }
        }
        world.floor_grids = std::mem::take(&mut self.floor_grids);
        if !self.water_runs.is_empty() || !self.pools.is_empty() {
            let mut water = CollisionWorld::new(std::mem::take(&mut self.water_runs));
            if self.terrain_ids.len() > 1 && water.len() > 1 {
                water = water.disjoint_water();
            }
            water.pools = std::mem::take(&mut self.pools);
            crate::rust_host::geometry::terrain_voxels::water::PoolMesh::join_swimmer_pools(&mut water.pools);
            world.water = Some(Arc::new(water));
        }
        let world = Arc::new(world);
        if !self.mesh_floors.is_empty() {
            self.previous_world = Arc::downgrade(&world);
        }
        world
    }

    fn supports(&self, id: &str, floor: u32) -> bool {
        self.parts.get(id).is_some_and(|part| part.floor_index == floor
            || self.mesh_floors.get(&part.floor_index).is_some_and(|m| m.extra.contains(&floor))
            || (part.component != 0 && self.floor_components.binary_search_by_key(&floor, |p| p.0)
                .is_ok_and(|i| self.floor_components[i].1 == part.component)))
            || self.floor_members.get(id).is_some_and(|hub| hub.members.binary_search_by_key(&floor, |p| p.0).is_ok())
    }

    fn affects_support(&self, id: &str, floor: u32) -> bool {
        self.supports(id, floor)
            || self.welds.get(id).and_then(|entry| entry.offset.as_ref())
            .is_some_and(|link| self.supports(&link.part0, floor) || self.supports(&link.part1, floor))
    }

    // A velocity packet often repeats the exact pose. Only skip invalidation
    // when we know the source transform, never a derived welded deck pose.
    fn support_pose_changed(&self, id: &str, fields: &serde_json::Value) -> bool {
        if fields.get("CFrame").is_none() && fields.get("ReplicationPV").is_none() {
            return false;
        }
        let previous = self.floor_members.get(id).map(|hub| hub.pose).or_else(|| {
            let part = self.parts.get(id)?;
            if part.welded_floor { return None; }
            let c = part.collider.as_ref()?;
            Some((c.center, c.rotation))
        });
        ["CFrame", "ReplicationPV"].iter().filter_map(|key| fields.get(*key)).any(|value| {
            previous.is_none() || receipt_pose(value) != previous
        })
    }

    fn near_path(sim: &LivePhysicsSimulator, (center,rotation):crate::character_contacts::Frame, half:[f64;3]) -> bool {
        let t = COLLIDER_REUSE_SECONDS;
        (0..3).all(|i| {
            let extent = rotation[3*i].abs()*half[0] + rotation[3*i+1].abs()*half[1]
                + rotation[3*i+2].abs()*half[2];
            let delta = center[i]-sim.state.center[i];
            let reach = extent + sim.state.half_size[i] + 0.5;
            let travel = sim.state.velocity[i]*t;
            if i==1 {
                delta >= travel.min(0.) - 0.5*sim.gravity*t*t - reach && delta <= travel.max(0.) + reach
            } else {
                delta.abs() <= reach + travel.abs().max(sim.walk_speed*t)
            }
        })
    }

    fn queue_part(&mut self, id:&str) -> bool {
        if self.pending_parts.len() >= 4096 { return false; }
        self.pending_parts.insert(Arc::from(id));
        true
    }

    // Compact receipts can omit initial properties. Read the committed
    // part once after all creates and sets in this tick have landed.
    fn streamed_into_path(&mut self, sim:&LivePhysicsSimulator, view:&WorldView,
        parents:&HashMap<String,String>, character:Option<&str>) -> bool {
        if self.pending_parts.is_empty() { return false; }
        let workspace = character.and_then(|id| received_workspace_id(view,id));
        let mut pending = std::mem::take(&mut self.pending_parts);
        let changed = pending.drain().any(|id| {
            let Some(node) = view.read_only_node(&id) else { return false };
            if !is_base_part_class(parents,node.class_name()) { return false; }
            // Resolve split edits after the batch commits. A part can leave
            // the path (or lose its pose), not just stream into it.
            if self.floor_members.contains_key(&id)
                && ["Position","Orientation","Rotation"].iter().any(|key| node.has_property(key)) {
                // A distant hub can swing a welded deck into the path.
                // Check its resolved delta instead of rebuilding every deck.
                let fields = serde_json::json!({"CFrame":received::node_frame(&node)});
                if self.changes_path(&id,sim,Some(&fields)) { return true; }
            }
            let next = part_collider(view,&node);
            if let Some(entry) = self.parts.get(&id) {
                if let Some(old) = entry.collider.as_deref() {
                    if next.as_ref().is_some_and(|(c,_)| (c.center,c.rotation) == (old.center,old.rotation)
                        && c.half == old.half && c.kind == old.kind) { return false; }
                    if entry.floor_index != u32::MAX && (entry.welded_floor
                        || Self::near_path(sim,(old.center,old.rotation),old.half)) { return true; }
                }
            }
            let Some((c,_)) = next else { return false };
            Self::near_path(sim,(c.center,c.rotation),c.half)
                && received_workspace_id(view,&id) == workspace
                && !character.is_some_and(|ch| is_descendant_of(view,&id,ch))
        });
        self.pending_parts = pending;
        changed
    }

    // The support check only covers the current floor. During a fall, a
    // different part can enter or leave the path before the next full scan.
    fn changes_path(&self, id: &str, sim: &LivePhysicsSimulator, fields: Option<&serde_json::Value>) -> bool {
        let Some(entry) = self.parts.get(id) else { return false };
        let hub = self.floor_members.get(id);
        if entry.floor_index == u32::MAX && hub.is_none() { return false; }
        let near = |pose,half| Self::near_path(sim,pose,half);
        let welded_pose = |index:u32| {
            if let Some(&rotation) = self.welded_rotations.get(&index) {
                Some((self.mesh_floors[&index].center,rotation))
            } else if (index as usize) < sim.surfaces.len() {
                let c = sim.surfaces.collider(index);
                Some((c.center,c.rotation))
            } else { None }
        };
        if let Some(hub) = hub {
            // Apply the root delta to each resolved deck, not its stale
            // replicated CFrame. A hub need not have a collider of its own.
            let affects = |delta:Option<crate::character_contacts::Frame>| hub.members.iter().any(|(i,id)| {
                let Some(pose) = welded_pose(*i) else { return true };
                let Some(deck) = self.parts.get(id).and_then(|p|p.collider.as_ref()) else { return true };
                near(pose,deck.half) || near((deck.center,deck.rotation),deck.half) && delta.is_none()
                    || delta.is_some_and(|d| near(frame_mul(d,pose),deck.half))
            });
            let Some(fields) = fields else { return affects(None) || entry.floor_index != u32::MAX };
            if fields.get("Parent").is_some() && affects(None) { return true; }
            for value in ["CFrame","ReplicationPV"].iter().filter_map(|key| fields.get(*key)) {
                let Some(next) = receipt_pose(value) else { return true };
                if next != hub.pose && affects(Some(frame_mul(next,frame_inverse(hub.pose)))) { return true; }
            }
        }
        if entry.floor_index == u32::MAX { return false; }
        let Some(old) = entry.collider.as_deref() else { return false };
        let previous = || {
            if entry.welded_floor {
                welded_pose(entry.floor_index).is_none_or(|pose| near(pose,old.half))
            } else {
                near((old.center,old.rotation),old.half)
            }
        };
        let Some(fields) = fields else { return previous() };
        if fields.get("Parent").is_some() && previous() { return true; }
        if entry.welded_floor { return false; }
        ["CFrame","ReplicationPV"].iter().filter_map(|key| fields.get(*key)).any(|value| {
            let Some(next) = receipt_pose(value) else { return previous() };
            next != (old.center,old.rotation) && (previous() || near(next,old.half))
        })
    }

    fn queue_floor(&mut self, id: &str) {
        if let Some((key, entry)) = self.parts.get_key_value(id) {
            if (!entry.inherits_motion && entry.floor_index != u32::MAX) || self.floor_members.contains_key(id) {
                self.changed_floors.insert(key.clone());
            }
        }
    }

    // Material changes don't alter geometry or the identity of a support
    // during rewind. Update every hull, even on a welded child whose
    // velocity is inherited from a different part.
    fn set_floor_material(&mut self, id: &str, raw: &serde_json::Value) {
        let Some(index) = self.parts.get(id).map(|p| p.floor_index)
            .filter(|&index| index != u32::MAX) else { return };
        let code = surface_material(raw);
        let extra = self.mesh_floors.get(&index).map_or(0..0, |mesh| mesh.extra.clone());
        for i in std::iter::once(index).chain(extra) {
            record_material(&mut self.floor_materials, i as usize, code);
        }
    }

    fn refresh_floors(&mut self, view: &WorldView, simulator: &mut LivePhysicsSimulator) {
        if self.changed_floors.is_empty() { return; }
        // Drop our second reference before editing; don't copy the whole
        // velocity table on every packet.
        if Arc::ptr_eq(&simulator.floor_motion, &self.floor_motion) {
            simulator.floor_motion = Arc::default();
        }
        let motions = Arc::make_mut(&mut self.floor_motion);
        // Expanded hulls have their own axes. The mass offset belongs to
        // the parent mesh at its resolved weld pose, not the first hull.
        let placed_motion = |index, node: &ReadOnlyNode, centers: &mut HashMap<Arc<str>, Option<AttachedCenter>>| {
            let c = simulator.surfaces.collider(index);
            let center = self.mesh_floors.get(&index).map_or(c.center, |m| m.center);
            let axes = self.welded_rotations.get(&index).copied().unwrap_or(c.rotation);
            SurfaceMotion::floor(view, node, (center,axes), centers)
        };
        let mut update = |index, motion| {
            let extra = self.mesh_floors.get(&index).map_or(0..0, |m| m.extra.clone());
            for i in std::iter::once(index).chain(extra) {
                motions.remove(&i);
                SurfaceMotion::collect(motions, i as usize, motion);
            }
        };
        for id in self.changed_floors.drain() {
            let Some(entry) = self.parts.get(&id) else { continue };
            let motion = view.read_only_node(&id).and_then(|node| {
                if entry.welded_floor && entry.floor_index != u32::MAX {
                    return placed_motion(entry.floor_index, &node, &mut self.floor_centers);
                }
                if let Some(pose) = read_surface_pose(&node) {
                    return SurfaceMotion::floor(view, &node, pose, &mut self.floor_centers);
                }
                let origin = received_vector_ref(read_node_frame(&node)?.get("position"))?;
                SurfaceMotion::received(view, &node, origin)
            });
            if !entry.inherits_motion && entry.floor_index != u32::MAX {
                update(entry.floor_index,motion);
            }
            let Some(hub) = self.floor_members.get(&id) else { continue };
            for &(index, ref member) in &hub.members {
                // A hub's first velocity (even zero) supersedes any deck
                // fallback, regardless of the order of this batch.
                if let Some(deck) = self.parts.get_mut(member) {
                    deck.inherits_motion = motion.is_some();
                }
                let motion = motion.or_else(|| {
                    let node = view.read_only_node(member)?;
                    placed_motion(index, &node, &mut self.floor_centers)
                });
                update(index,motion);
            }
        }
    }

    // A constraint may arrive before either attachment. Keep the unresolved
    // ID in the same reverse index so its creation retries just those links.
    fn index_socket_links(
        links_by_node: &mut HashMap<Arc<str>, Vec<Arc<str>>, foldhash::fast::RandomState>,
        view: &WorldView, parents: &HashMap<String,String>, node: &ReadOnlyNode,
    ) {
        for key in ["Attachment0","Attachment1"] {
            let Some(endpoint) = received_reference(node.property(key)) else { continue };
            let mut current = endpoint.as_str();
            for _ in 0..256 {
                let ancestor = view.read_only_node(current);
                if ancestor.as_ref().is_some_and(|a| matches!(a.class_name(),"Workspace"|"WorldModel")
                    || is_base_part_class(parents,a.class_name())) { break; }
                let id = ancestor.as_ref().map_or_else(|| Arc::from(current), |a| a.shared_id());
                let links = links_by_node.entry(id).or_default();
                if links.last().is_some_and(|id| id.as_ref()==node.id()) { break; }
                links.push(node.shared_id());
                let Some(parent) = view.parent(current) else { break };
                current = parent;
            }
        }
    }

    // Keep incomplete welds out of the active graph. Both ends may be
    // missing, and either one can arrive in the next committed packet.
    fn missing_endpoints(
        links: &mut HashMap<Arc<str>, Vec<Arc<str>>, foldhash::fast::RandomState>,
        view:&WorldView, node:&ReadOnlyNode, link:&WeldOffset,
    ) -> bool {
        let mut missing = false;
        for id in [&link.part0,&link.part1] {
            if view.class_name(id).is_none() {
                missing = true;
                let waiting = links.entry(Arc::from(id.as_str())).or_default();
                if !waiting.last().is_some_and(|last| last.as_ref()==node.id()) {
                    waiting.push(node.shared_id());
                }
            }
        }
        missing
    }

    fn queue_socket_links(&mut self, id: &str) -> bool {
        let Some(links) = self.socket_links.get(id) else { return true };
        if self.pending_links.len() + links.len() > 4096 { return false; }
        self.pending_links.extend(links.iter().cloned());
        true
    }

    fn link_moves_floor(&self, link: &WeldOffset) -> bool {
        [&link.part0,&link.part1].into_iter().any(|id| {
            self.parts.get(id.as_str()).is_some_and(|part| {
                (part.floor_index != u32::MAX && part.collider.as_ref().is_some_and(|c| !c.anchored))
                    || self.floor_groups.get(part.component as usize / 64)
                        .is_some_and(|bits| bits & (1u64 << (part.component % 64)) != 0)
            })
        })
    }

    fn receive_links(&mut self, view: &WorldView, parents: &HashMap<String,String>, character:Option<&str>) -> bool {
        if self.pending_links.is_empty() { return false; }
        let mut pending = std::mem::take(&mut self.pending_links);
        let mut changed = false;
        for id in pending.drain() {
            let Some(node) = view.read_only_node(&id) else { continue };
            if !mount_link(node.class_name()) { continue; }
            let offset = weld_offset(view, parents, &node).filter(|link|
                !Self::missing_endpoints(&mut self.socket_links,view,&node,link));
            let previous = self.welds.get(id.as_ref());
            let old = previous.and_then(|w| w.offset.as_ref());
            // Swapping equal-pose sockets changes the ancestor index even
            // though neither the owning parts nor the offset changed.
            let reindex = socket_link(node.class_name()) && previous.is_none_or(|w| !w.record.is(&node));
            if !changed && (old != offset.as_ref() || reindex) {
                changed = old.into_iter().chain(offset.as_ref()).any(|link| self.link_moves_floor(link));
                // A newly streamed deck is absent from the last part memo.
                // Its reported pose may be far away from its welded pose.
                if !changed {
                    changed = offset.as_ref().is_some_and(|link| [&link.part0,&link.part1].into_iter().any(|id| {
                        !self.parts.contains_key(id.as_str()) && view.read_only_node(id).is_some_and(|part|
                            is_base_part_class(parents,part.class_name())
                                && !character.is_some_and(|ch| is_descendant_of(view,id,ch))
                                && received_workspace_id(view,id) == character.and_then(|ch| received_workspace_id(view,ch))
                                && part_collider(view,&part).is_some_and(|(_,anchored)| !anchored))
                    }));
                }
            }
            if !changed && reindex {
                Self::index_socket_links(&mut self.socket_links,view,parents,&node);
            }
            self.welds.insert(node.shared_id(), WeldMemo {
                record: node.record_mark(),
                offset,
                stamp: self.stamp,
            });
        }
        self.pending_links = pending;
        changed
    }

    fn seat_base(
        welds: &mut HashMap<Arc<str>, WeldMemo, foldhash::fast::RandomState>,
        mount_cache: &mut Option<SeatMount>,
        center_cache: &mut Option<AttachedCenter>,
        view: &WorldView,
        parents: &HashMap<String, String>,
        seat: &str,
    ) -> Option<SeatBase> {
        let mut direct = |id: &str| {
            let source = view.read_only_node(id)?;
            let pose = read_surface_pose(&source)?;
            let center = AttachedCenter::resolve(center_cache, &source, pose);
            Some(SeatBase { pose, source, origin: pose.0, center })
        };
        let anchored = |id: &str| view.read_only_node(id)
            .is_some_and(|node| node.property_bool("Anchored") == Some(true));
        if anchored(seat) {
            return direct(seat);
        }
        let reported_roots = ["PhysicsRepRootPart", "AssemblyRootPart"]
            .map(|key| received_reference(view.get_property(seat, key))
                .filter(|id| id != seat && view.class_name(id).is_some()));
        // A mount can be rewired before the next collision build. Refresh
        // only its cached path on ordinary ticks, rediscovering the route
        // when endpoints change. Keep disabled links on the path so a
        // subsequent re-enable is visible without a full rebuild.
        let mut reroute = mount_cache.as_ref().is_none_or(|mount|
            mount.seat != seat || mount.reported_roots != reported_roots);
        if let Some(mount) = mount_cache.as_ref().filter(|_| !reroute) {
            for id in &mount.path {
                let entry = welds.get_mut(id)?;
                let Some(node) = view.read_only_node(id) else { return direct(seat) };
                if entry.record.is(&node) && !socket_link(node.class_name()) { continue; }
                let Some(current) = weld_offset(view, parents, &node) else { return direct(seat) };
                reroute |= entry.offset.as_ref().is_none_or(|old|
                    current.part0 != old.part0 || current.part1 != old.part1);
                entry.offset = Some(current);
                entry.record = node.record_mark();
            }
        }
        if reroute {
            // Discover the chain once per topology change, never through
            // the occupant's own SeatWeld.
            let mut edges: HashMap<&str, Vec<(&str, &Arc<str>)>> = HashMap::new();
            for (id, entry) in welds.iter_mut() {
                let Some(node) = view.read_only_node(id) else { continue };
                if !entry.record.is(&node) || socket_link(node.class_name()) {
                    entry.offset = weld_offset(view, parents, &node);
                    entry.record = node.record_mark();
                }
                let Some(w) = &entry.offset else { continue };
                if received::name_is(view, id, "SeatWeld") { continue; }
                edges.entry(&w.part0).or_default().push((&w.part1, id));
                edges.entry(&w.part1).or_default().push((&w.part0, id));
            }
            let mut queue = std::collections::VecDeque::from([seat]);
            let mut previous = HashMap::new();
            let mut path = Vec::new();
            let mut source = None;
            while let Some(part) = queue.pop_front() {
                if anchored(part) {
                    source = Some(part);
                    break;
                }
                if reported_roots[0].as_deref() == Some(part)
                    || (source.is_none() && reported_roots[1].as_deref() == Some(part)) {
                    source = Some(part);
                }
                for &(next, id) in edges.get(part).into_iter().flatten() {
                    if next != seat && !previous.contains_key(next) {
                        previous.insert(next, (part, id));
                        queue.push_back(next);
                    }
                }
            }
            if let Some(mut part) = source {
                while part != seat {
                    let (parent, id): (&str, &Arc<str>) = previous[part];
                    path.push(Arc::clone(id));
                    part = parent;
                }
                path.reverse();
            }
            *mount_cache = Some(SeatMount { seat: seat.to_owned(), reported_roots, path });
        }
        let mut part = seat;
        let mut relative = ([0.; 3], [1., 0., 0., 0., 1., 0., 0., 0., 1.]);
        let workspace = received_workspace_id(view, seat)?;
        for id in &mount_cache.as_ref()?.path {
            // Ancestor moves can detach a mount between collider builds.
            if received_workspace_id(view, id) != Some(workspace) { return direct(seat); }
            let entry = welds.get(id)?;
            let w = entry.offset.as_ref()?;
            let offset = (w.position, w.rotation);
            let (parent, transform) = if w.part1 == part {
                (w.part0.as_str(), offset)
            } else {
                (w.part1.as_str(), frame_inverse(offset))
            };
            if received_workspace_id(view, parent) != Some(workspace) { return direct(seat); }
            relative = frame_mul(transform, relative);
            part = parent;
            if anchored(part) { break; }
        }
        if part != seat && (anchored(part)
            || (mount_cache.as_ref()?.reported_roots.iter().any(|id| id.as_deref() == Some(part))
                && pose_revision(view, part) >= pose_revision(view, seat)))
        {
            if let Some(mut base) = direct(part) {
                base.pose = frame_mul(base.pose, relative);
                return Some(base);
            }
        }
        direct(seat)
    }
}

struct FloorHub {
    pose: crate::character_contacts::Frame,
    members: Vec<(u32, Arc<str>)>,
}

struct MemoEntry {
    component: u32,
    // Welded decks without a received hub velocity use their own motion.
    welded_floor: bool,
    inherits_motion: bool,
    floor_index: u32,
    /// The record the result came from.
    record: rove_client_core::world::RecordMark,
    collider: Option<Box<MemoCollider>>,
    /// Build stamp of the last build that saw the part.
    stamp: u32,
}

// Repeated platforms and moving assemblies share a local-space tessellation.
// A small move-to-front list avoids a hash table and keeps repeated hits
// constant time. Charge every variant against the same per-scene budget.
#[derive(Default)]
struct MeshTemplates(Vec<MeshTemplate>);

impl MeshTemplates {
    const MAX_ENTRIES: usize = 16;
    const MAX_PIECES: usize = (65536 - Self::MAX_ENTRIES * std::mem::size_of::<MeshTemplate>())
        / std::mem::size_of::<LocalPiece>();

    fn get(&mut self, source: &Arc<crate::physical_config::Hulls>, half: [f64;3]) -> Option<&MeshTemplate> {
        let index = self.0.iter().position(|t|
            t.source.as_ptr() == Arc::as_ptr(source) && t.half == half)?;
        if index != 0 { self.0[..=index].rotate_right(1); }
        self.0.first()
    }

    fn insert(&mut self, template: MeshTemplate) {
        self.0.retain(|t| t.source.strong_count() != 0);
        let mut count = template.pieces.len();
        let keep = self.0.iter().take(Self::MAX_ENTRIES-1).take_while(|t| {
            count += t.pieces.len();
            count <= Self::MAX_PIECES
        }).count();
        self.0.truncate(keep);
        self.0.insert(0,template);
    }
}

struct MeshTemplate {
    source: std::sync::Weak<crate::physical_config::Hulls>,
    half: [f64;3],
    pieces: Box<[LocalPiece]>,
}

struct LocalPiece {
    kind: ShapeKind,
    center: [f64;3],
    rotation: [f64;9],
    half: [f64;3],
}

impl LocalPiece {
    fn placed(&self, parent: &Collider) -> Collider {
        let (center, rotation) = if parent.rotation == crate::physics_sender::IDENTITY {
            (std::array::from_fn(|i|parent.center[i]+self.center[i]),self.rotation)
        } else {
            crate::character_contacts::mul(&(parent.center,parent.rotation),&(self.center,self.rotation))
        };
        Collider::from_half(self.kind,center,rotation,self.half,false)
    }
}

impl MeshTemplate {
    // Stream large meshes straight to the scene. Only stage up to 64 KiB
    // of local shapes and leave the parent box intact on a partial decode.
    fn build_into(hulls: &Arc<crate::physical_config::Hulls>, parent: &Collider,
        surfaces: &mut Vec<Collider>, index: usize, cache: &mut MeshTemplates) -> Option<()> {
        const LIMIT: usize = MeshTemplates::MAX_PIECES;
        let half = parent.half;
        let frame = Collider::from_half(ShapeKind::Block,[0.;3],crate::physics_sender::IDENTITY,half,false);
        let pieces = crate::owned_part_scene::MeshPiece::from_hulls(hulls)?;
        let mut local = Vec::new();
        let mut first = None;
        let start = surfaces.len();
        let mut overflow = false;
        for piece in pieces {
            let valid = piece.walk(&frame,|c| {
                if first.is_some() && surfaces.len() >= 65_536 { overflow = true; return; }
                let p = LocalPiece {kind:c.kind, center:c.center, rotation:c.rotation, half:c.half};
                let collider = p.placed(parent);
                if first.is_none() { first = Some(collider); } else { surfaces.push(collider); }
                if local.len() < LIMIT { local.push(p); }
            });
            if overflow || valid.is_none() { surfaces.truncate(start); return None; }
        }
        surfaces[index] = first?;
        if surfaces.len()-start < LIMIT {
            cache.insert(Self {source:Arc::downgrade(hulls),half,pieces:local.into_boxed_slice()});
        }
        Some(())
    }
}

struct MeshFloor {
    center: [f64; 3],
    extra: std::ops::Range<u32>,
    // Cache eviction must not keep decoded vertex buffers alive.
    source: std::sync::Weak<crate::physical_config::Hulls>,
}

/// What `Collider::new` was given, which rebuilds the identical collider.
#[derive(PartialEq)]
struct MemoCollider {
    center: [f64; 3],
    rotation: [f64; 9],
    half: [f64; 3],
    kind: ShapeKind,
    climbable: bool,
    anchored: bool,
}

impl MemoCollider {
    fn dimensions_changed(&self, fields: &serde_json::Value) -> bool {
        for key in ["Size", "size"] {
            if let Some(value) = fields.get(key) {
                if received_vector_ref(Some(value)).map(|v| v.map(|x| x * 0.5)) != Some(self.half) {
                    return true;
                }
            }
        }
        for key in ["Shape", "shape"] {
            if let Some(value) = fields.get(key) {
                if ShapeKind::part_type(value).map(|n| ShapeKind::of("Part", Some(n))) != Some(self.kind) {
                    return true;
                }
            }
        }
        false
    }

    fn of(found: Option<(Collider, bool)>) -> Option<Box<Self>> {
        found.map(|(c, anchored)| Box::new(Self {
            center: c.center, rotation: c.rotation, half: c.half,
            kind: c.kind, climbable: c.climbable, anchored,
        }))
    }

    fn collider(&self) -> (Collider, bool) {
        (Collider::from_half(self.kind, self.center, self.rotation, self.half, self.climbable), self.anchored)
    }
}

impl std::fmt::Debug for ColliderMemo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ColliderMemo").field("parts", &self.parts.len()).finish()
    }
}

fn is_base_part_class<'a>(parents: &'a HashMap<String, String>, mut class: &'a str) -> bool {
    for _ in 0..64 {
        if class == "BasePart" {
            return true;
        }
        let Some(parent) = parents.get(class) else {
            return false;
        };
        class = parent;
    }
    false
}

/// The collider a collidable part contributes, from its own record: its real
/// primitive shape (Block, Wedge, CornerWedge, Cylinder, Ball) at its CFrame.
/// Mesh and union boxes expand to hulls after weld placement. The flag is Anchored.
fn part_collider(view: &WorldView, node: &rove_client_core::world::ReadOnlyNode) -> Option<(Collider, bool)> {
    if read_node_bool_with_default(view, node, "CanCollide") != Some(true) {
        return None;
    }
    let anchored = read_node_bool_with_default(view, node, "Anchored") == Some(true);
    let (position, rotation) = read_surface_pose(node)?;
    let size = read_node_vec3_with_default(view, node, "Size")?;
    let class = node.class_name();
    let part_type = ShapeKind::has_shape(class)
        .then(|| {
            let value = node.property(received::latest_key(node,"Shape","shape"))
                .or_else(|| received::property(view, node.id(), "Shape"))?;
            ShapeKind::part_type(&value)
        })
        .flatten();
    Collider::new(ShapeKind::of(class, part_type), position, rotation, size, class == "TrussPart")
        .map(|collider| (collider, anchored))
}

/// A rigid weld as received: `part1 = part0 * offset`.
#[derive(PartialEq)]
struct WeldOffset {
    part0: String,
    part1: String,
    position: [f64; 3],
    rotation: [f64; 9],
}

fn weld_frame(value: serde_json::Value) -> Option<([f64; 3], [f64; 9])> {
    receipt_pose(&value)
}

fn receipt_pose(value: &serde_json::Value) -> Option<crate::character_contacts::Frame> {
    let frame = value.get("$cframe").unwrap_or(value);
    Some((received_vector_ref(frame.get("position"))?, parse_frame_rotation(frame)?))
}

pub(crate) fn socket_link(class: &str) -> bool {
    matches!(class, "RigidConstraint" | "AnimationConstraint")
}

fn mount_link(class: &str) -> bool {
    matches!(class, "WeldConstraint" | "Weld" | "ManualWeld" | "Snap"
        | "Glue" | "ManualGlue" | "Motor" | "Motor6D") || socket_link(class)
}

pub(crate) fn socket_endpoint(
    view: &WorldView, parents: &HashMap<String, String>, endpoint: &str,
) -> Option<(String, crate::character_contacts::Frame)> {
    let mut id = endpoint;
    let mut pose = ([0.; 3], [1.,0.,0.,0.,1.,0.,0.,0.,1.]);
    for depth in 0..256 {
        let node = view.read_only_node(id)?;
        match node.class_name() {
            "Attachment" | "Bone" => {
                if node.class_name() == "Bone" {
                    if let Some(transform) = node.property("Transform") {
                        pose = frame_mul(weld_frame(transform)?, pose);
                    }
                }
                let rest = crate::rust_host::movement::physics_attachment_frame(&node,true)?;
                pose = frame_mul(rest, pose);
            }
            _ if depth == 0 => return None,
            class if is_base_part_class(parents, class) => return Some((id.to_owned(), pose)),
            "WorldModel" | "Workspace" => return None,
            _ => {}
        }
        id = view.parent(id)?;
    }
    None
}

pub(crate) fn rig_offset(view: &WorldView, parents: &HashMap<String, String>, node: &ReadOnlyNode)
    -> Option<(String, String, crate::character_contacts::Frame)>
{
    let link = weld_offset(view, parents, node)?;
    Some((link.part0, link.part1, (link.position, link.rotation)))
}

/// A WeldConstraint keeps the offset taken when it was welded (CFrame0, with
/// its parts replicated as Part0Internal/Part1Internal); a Weld keeps
/// C0 * C1:Inverse().
fn weld_offset(view: &WorldView, parents: &HashMap<String, String>, node: &ReadOnlyNode) -> Option<WeldOffset> {
    if node.property("Enabled").and_then(|v| v.as_bool()) == Some(false) {
        return None;
    }
    let reference = |key: &str| {
        node.property(key)
            .and_then(|v| v.get("$ref").and_then(serde_json::Value::as_str).map(str::to_owned))
    };
    let (part0, part1, (position, rotation)) = if socket_link(node.class_name()) {
        let animated = node.class_name() == "AnimationConstraint";
        if animated && node.property_bool("IsKinematic") != Some(true) { return None; }
        let (a, mut first) = socket_endpoint(view, parents, &reference("Attachment0")?)?;
        let (b, second) = socket_endpoint(view, parents, &reference("Attachment1")?)?;
        if a == b { return None; }
        if animated {
            if let Some(transform) = node.property("Transform") {
                first = frame_mul(first, weld_frame(transform)?);
            }
        }
        (a, b, frame_mul(first, frame_inverse(second)))
    } else if node.class_name() == "WeldConstraint" {
        let [first, second] = received::joint_keys(node);
        (
            reference(first)?,
            reference(second)?,
            weld_frame(node.property("CFrame0")?)?,
        )
    } else {
        let joint_frame = |key: &str| match node.property(key) {
            Some(value) => weld_frame(value),
            None => Some(([0.; 3], [1.,0.,0.,0.,1.,0.,0.,0.,1.])),
        };
        let mut c0 = joint_frame("C0")?;
        let c1 = joint_frame("C1")?;
        // Match the local joint pose solver. Motor transforms act in
        // joint space, before the inverse child offset. Missing local
        // animation fields leave the received rest pose intact.
        if node.class_name() == "Motor6D" {
            if let Some(transform) = node.property("Transform") {
                c0 = frame_mul(c0, weld_frame(transform)?);
            }
        }
        if matches!(node.class_name(), "Motor" | "Motor6D") {
            if let Some(value) = node.property("CurrentAngle") {
                let angle = value.as_f64().filter(|a| a.is_finite())?;
                if angle != 0. {
                    let (s,c) = angle.sin_cos();
                    c0 = frame_mul(c0, ([0.;3], [c,-s,0.,s,c,0.,0.,0.,1.]));
                }
            }
        }
        (reference("Part0")?, reference("Part1")?, frame_mul(c0, frame_inverse(c1)))
    };
    Some(WeldOffset { part0, part1, position, rotation })
}

fn frame_mul(a: ([f64; 3], [f64; 9]), b: ([f64; 3], [f64; 9])) -> ([f64; 3], [f64; 9]) {
    let (ap, ar) = a;
    let (bp, br) = b;
    let mut rotation = [0.0; 9];
    for i in 0..3 {
        for j in 0..3 {
            rotation[i * 3 + j] = (0..3).map(|k| ar[i * 3 + k] * br[k * 3 + j]).sum();
        }
    }
    let position = std::array::from_fn(|i| ap[i] + (0..3).map(|k| ar[i * 3 + k] * bp[k]).sum::<f64>());
    (position, rotation)
}

fn frame_inverse(a: ([f64; 3], [f64; 9])) -> ([f64; 3], [f64; 9]) {
    let (p, r) = a;
    let rotation = [r[0], r[3], r[6], r[1], r[4], r[7], r[2], r[5], r[8]];
    let position = std::array::from_fn(|i| -(0..3).map(|k| rotation[i * 3 + k] * p[k]).sum::<f64>());
    (position, rotation)
}

fn pose_revision(view: &WorldView, id: &str) -> Option<u64> {
    let node = view.read_only_node(id)?;
    Some(["CFrame", "ReplicationPV", "Position", "Orientation", "Rotation"].into_iter()
        .filter_map(|key| node.metadata_u64("property_revisions", key)).max().unwrap_or(0))
}

/// Where unanchored parts welded (through any chain of welds) to an anchored
/// part are: the anchored part's received CFrame times the welds' offsets.
/// The server replicates only the anchored part it moves; on Roblox setting a
/// part's CFrame moves its whole assembly, so a client places the rest from
/// the welds. weird strict dad opens a door by turning its anchored hinge,
/// and the leaf's collider stayed across the doorway.
fn welded_part_frames<'a>(
    view: &WorldView,
    welds: impl Iterator<Item = &'a WeldOffset>,
    loose: &'a [(Collider, Arc<str>)],
    parts: &mut HashMap<Arc<str>, MemoEntry, foldhash::fast::RandomState>,
) -> HashMap<&'a str, (&'a str, crate::character_contacts::Frame)> {
    let mut placed = HashMap::new();
    if loose.is_empty() {
        return placed;
    }
    let mut incident: HashMap<&str, Vec<&WeldOffset>> = HashMap::new();
    for weld in welds {
        incident.entry(&weld.part0).or_default().push(weld);
        incident.entry(&weld.part1).or_default().push(weld);
    }
    if incident.is_empty() { return placed; }
    let anchored = |id: &str| -> bool {
        view.read_only_node(id)
            .is_some_and(|node| read_node_bool_with_default(view, &node, "Anchored") == Some(true))
    };
    let pose = |id: &str| -> Option<([f64; 3], [f64; 9])> {
        let node = view.read_only_node(id)?;
        read_surface_pose(&node)
    };
    let mut roots: HashMap<&str, ([f64; 3], [f64; 9])> = HashMap::new();
    let mut queue = std::collections::VecDeque::new();
    // Assign build-local component numbers during the pose walks. This
    // includes intermediate parts with no collider of their own.
    let mut component_id = 0u32;
    for &id in incident.keys() {
        if anchored(id) {
            if let Some(frame) = pose(id) {
                roots.insert(id, frame);
                component_id += 1;
                if let Some(part) = parts.get_mut(id) { part.component = component_id; }
                queue.push_back((id, component_id));
            }
        }
    }
    while let Some((parent, group)) = queue.pop_front() {
        let Some((root, parent_frame)) = roots.get(parent).map(|&frame| (parent, frame))
            .or_else(|| placed.get(parent).copied()) else {
            continue;
        };
        for &weld in &incident[parent] {
            let (child, offset) = if weld.part0 == parent {
                (weld.part1.as_str(), (weld.position, weld.rotation))
            } else {
                (weld.part0.as_str(), frame_inverse((weld.position, weld.rotation)))
            };
            if roots.contains_key(child) || placed.contains_key(child) || placed.len() >= 65_536 {
                continue;
            }
            placed.insert(child, (root, frame_mul(parent_frame, offset)));
            if let Some(part) = parts.get_mut(child) { part.component = group; }
            queue.push_back((child, group));
        }
    }
    // A free assembly can receive just its root's pose. Index each requested
    // component once in relative coordinates, so following a reported root
    // never crosses disconnected links or requires a walk per collider.
    let mut relative = HashMap::new();
    // Cache the component-to-world transform only for this snapshot.
    let mut world_frames = HashMap::new();
    let mut pending = std::collections::VecDeque::new();
    for (_, id) in loose {
        let id = id.as_ref();
        if placed.contains_key(id) || !incident.contains_key(id) { continue; }
        let Some(node) = view.read_only_node(id) else { continue };
        for key in ["PhysicsRepRootPart", "AssemblyRootPart"] {
            let Some(root) = received_reference(node.property(key)) else { continue };
            if root == id { break; }
            if !incident.contains_key(root.as_str()) { continue; }
            if !relative.contains_key(id) {
                component_id += 1;
                relative.insert(id, (id, ([0.;3], [1.,0.,0.,0.,1.,0.,0.,0.,1.])));
                pending.push_back(id);
                while let Some(parent) = pending.pop_front() {
                    if let Some(part) = parts.get_mut(parent) { part.component = component_id; }
                    let (_, base) = relative[parent];
                    for &w in &incident[parent] {
                        let (child, offset) = if w.part0 == parent {
                            (w.part1.as_str(), (w.position, w.rotation))
                        } else {
                            (w.part0.as_str(), frame_inverse((w.position, w.rotation)))
                        };
                        if relative.len() >= 65_536 || relative.contains_key(child) { continue; }
                        relative.insert(child, (id, frame_mul(base, offset)));
                        pending.push_back(child);
                    }
                }
            }
            let (component, member) = relative[id];
            let Some((&root, &(owner, origin))) = relative.get_key_value(root.as_str()) else { continue };
            if component != owner { continue; }
            let (revision, base) = *world_frames.entry(root).or_insert_with(|| {
                (pose_revision(view, root), pose(root).map(|p| frame_mul(p, frame_inverse(origin))))
            });
            if revision < pose_revision(view, id) { break; }
            let Some(base) = base else { continue };
            placed.insert(id, (root, frame_mul(base, member)));
            break;
        }
    }
    placed
}

fn received_surfaces_excluding_and_terrain(
    view: &WorldView,
    parents: &HashMap<String, String>,
    exclude_character: Option<&str>,
    exclude_root: Option<&str>,
    terrain_floor_top: Option<f64>,
) -> (Vec<Collider>, Option<u64>) {
    received_surfaces_memo(view, parents, exclude_character, exclude_root, terrain_floor_top, &mut ColliderMemo::default())
}

fn received_surfaces_memo(
    view: &WorldView, parents: &HashMap<String,String>, character: Option<&str>,
    root: Option<&str>, top: Option<f64>, memo: &mut ColliderMemo,
) -> (Vec<Collider>, Option<u64>) {
    received_surfaces_near(view,parents,character,root,top,memo,None)
}

fn surface_material(value: &serde_json::Value) -> u16 {
    value["$enum"]["value"].as_u64().or_else(|| value.as_u64())
        .and_then(|v| u16::try_from(v).ok()).unwrap_or(256)
}

// Keep all-Plastic scenes allocation-free. Expanded hulls use their parent material.
fn record_material(materials: &mut Vec<u16>, index: usize, code: u16) {
    if let Some(slot) = materials.get_mut(index) {
        *slot = code;
    } else if code != 256 {
        materials.resize(index + 1, 256);
        materials[index] = code;
    }
}

fn received_surfaces_near(
    view: &WorldView,
    parents: &HashMap<String, String>,
    exclude_character: Option<&str>,
    exclude_root: Option<&str>,
    terrain_floor_top: Option<f64>,
    memo: &mut ColliderMemo,
    focus: Option<[f64;3]>,
) -> (Vec<Collider>, Option<u64>) {
    memo.terrain_window = None;
    memo.water_runs.clear();
    memo.pools.clear();
    memo.floor_grids.clear();
    let materials = &mut memo.floor_materials;
    materials.clear();
    let mut surfaces = Vec::with_capacity(memo.counts[0]);
    let mut terrain_owner = None;
    memo.stamp = memo.stamp.wrapping_add(1);
    memo.seat_mount = None;
    memo.pending_links.clear();
    memo.pending_parts.clear();
    memo.pair_rules.clear();
    memo.physics_service = view.physics_service_id().map(Arc::from);
    let mut blocked = std::collections::HashSet::new();
    memo.terrain_ids.clear();
    let mut terrain_ranges = Vec::new();
    let mut mesh_parts = Vec::new();
    let previous = std::mem::take(&mut memo.previous_world).upgrade();
    memo.floor_members.clear();
    memo.floor_components.clear();
    memo.floor_groups.clear();
    memo.socket_links.clear();
    memo.changed_floors.clear();
    // Simulator restarts can reuse the same geometry. Keep its sparse
    // motion table alive alongside it, never cloning the previous entries.
    if !memo.floor_motion.is_empty() {
        memo.floor_motion = Arc::default();
    }
    let floor_motion = Arc::make_mut(&mut memo.floor_motion);
    let stamp = memo.stamp;
    let parts = &mut memo.parts;
    let memo_welds = &mut memo.welds;
    let seat_welds = &mut memo.seat_welds;
    seat_welds.clear();
    let class_is_part = &mut memo.class_is_part;
    let mut in_character_known = HashMap::with_hasher(foldhash::fast::RandomState::default());
    // Only parts in the Workspace collide (not ReplicatedStorage, Lighting, ...).
    let workspace = exclude_root.and_then(|root| received_workspace_id(view, root));
    let groups = workspace.zip(exclude_root).and_then(|(ws, root)|
        crate::owned_part_scene::CharacterGroups::read(view, ws, root));
    let mut in_workspace_known = HashMap::with_hasher(foldhash::fast::RandomState::default());
    // Unanchored parts collide too (Natural Disaster Survival's maps are mostly
    // unanchored), except those of characters: a Model holding a Humanoid.
    let mut humanoid_models = std::collections::HashSet::<Arc<str>, foldhash::fast::RandomState>::default();
    let mut unanchored: Vec<(Collider, Arc<str>)> = Vec::with_capacity(memo.counts[1]);
    view.for_each_node(|node| {
        if node.class_name() == "NoCollisionConstraint" {
            let (Some(root), Some(ws)) = (exclude_root, workspace) else { return };
            memo.pair_rules.insert(node.shared_id());
            if node.property_bool("Enabled") == Some(false)
                || !is_descendant_memo(view, node.id(), ws, &mut in_workspace_known) { return; }
            if let (Some(a), Some(b)) = (received_reference(node.property("Part0")),
                received_reference(node.property("Part1"))) {
                if a == root { blocked.insert(b); }
                else if b == root { blocked.insert(a); }
            }
            return;
        }
        if node.class_name() == "Humanoid" {
            if let rove_client_core::world::ReadOnlyField::Value(parent) = node.parent() {
                humanoid_models.insert(Arc::from(parent));
            }
            return;
        }
        if mount_link(node.class_name()) {
            if workspace.is_some_and(|ws| !is_descendant_memo(view, node.id(), ws, &mut in_workspace_known)) {
                return;
            }
            // Socket offsets also depend on ancestor frames, not just the
            // constraint record. Re-evaluate those once per collider build.
            let entry = memo_welds.entry(node.shared_id()).or_insert_with(|| WeldMemo {
                record: node.record_mark(),
                offset: None,
                stamp,
            });
            if socket_link(node.class_name()) || entry.stamp == stamp || !entry.record.is(&node) {
                entry.offset = weld_offset(view, parents, &node);
                entry.record = node.record_mark();
            }
            // The joint and both endpoints must share the physics space.
            // An enclosing folder can move without touching any of their records.
            if let (Some(ws), Some(link)) = (workspace, &entry.offset) {
                if !is_descendant_memo(view, &link.part0, ws, &mut in_workspace_known)
                    || !is_descendant_memo(view, &link.part1, ws, &mut in_workspace_known)
                {
                    ColliderMemo::missing_endpoints(&mut memo.socket_links,view,&node,link);
                    memo_welds.remove(node.id());
                    return;
                }
            }
            entry.stamp = stamp;
            if socket_link(node.class_name()) {
                ColliderMemo::index_socket_links(&mut memo.socket_links,view,parents,&node);
            }
            if let (Some(character), "Weld", rove_client_core::world::ReadOnlyField::Value(seat)) =
                (exclude_character, node.class_name(), node.parent())
            {
                // Skip other characters' seats. Incomplete welds can still
                // receive their endpoints before the next collider build.
                if matches!(view.class_name(seat), Some("Seat" | "VehicleSeat"))
                    && received::name_is(view, node.id(), "SeatWeld")
                    && entry.offset.as_ref().is_none_or(|weld| {
                        let part = if weld.part0 == seat { &weld.part1 } else { &weld.part0 };
                        view.parent(part).is_none_or(|parent| parent == character || view.parent(parent) == Some(character))
                    })
                {
                    seat_welds.push(node.shared_id());
                }
            }
            return;
        }
        // The server's session-local network id: Terrain is always server-owned.
        if node.class_name() == "Terrain" {
            memo.terrain_ids.push(node.shared_id());
            if workspace.is_some_and(|ws| !is_descendant_memo(view, node.id(), ws, &mut in_workspace_known)) {
                return;
            }
            if terrain_owner.is_none() {
                terrain_owner = read_node_owner_id(&node);
            }
            if groups.as_ref().is_some_and(|g| g.excludes(&node)) { return; }
            if exclude_root.is_some_and(|root| node.id() == root) {
                return;
            }
            if node.property_bool("CanCollide") == Some(false) { return; }
            // A native grid supersedes the extent, even when entirely empty.
            // Never fill holes with an extent box if the grid exceeds budget.
            let geometry = node.property("CollisionGeometry");
            if let Some(data) = geometry.as_ref().filter(|v| matches!(v["kind"].as_str(),Some("triangle_mesh"|"voxel_grid"))) {
                let start = surfaces.len();
                let water_start = memo.water_runs.len();
                let limit = 65_536 - unanchored.len();
                let mesh = data["kind"] == "triangle_mesh";
                let pose = read_surface_pose(&node).and_then(|(origin,rotation)| {
                    Some((origin,rotation,read_node_vec3_with_default(view,&node,"Size")?))
                });
                if mesh && surface_material(&data["material"]) == 2048 {
                    use crate::rust_host::geometry::{received_water_shell, terrain_voxels::water};
                    if let Some(shell) = received_water_shell(data,pose) {
                        if let Some(tanks) = water::shell_tanks(&shell) {
                            if tanks.len() <= (limit-start).saturating_sub(water_start) {
                                memo.water_runs.extend(tanks.into_iter().filter_map(|(lo,hi)|
                                    Collider::from_aabb(Aabb::new(lo,hi).ok()?)));
                            }
                        } else if let Some(pool) = water::PoolMesh::from_shell(&shell) {
                            memo.pools.push(pool);
                        }
                    }
                    return;
                }
                // Avoid allocating the full wedge set for a large remote mesh.
                let oversized = mesh && data["triangles"].as_array()
                    .is_some_and(|faces| faces.len() > (limit-start)/2);
                for radius in [None,Some(256.),Some(64.),Some(16.)] {
                    if radius.is_none() && oversized && focus.is_some() { continue; }
                    let window = focus.zip(radius);
                    if radius.is_some() && window.is_none() { break; }
                    let ok = if mesh {
                        crate::rust_host::geometry::received_terrain_faces(data,pose,|face| {
                            if let Some((center,r)) = window {
                                if (0..3).any(|i| face.iter().all(|p| p[i]<center[i]-r)
                                    || face.iter().all(|p| p[i]>center[i]+r)) { return Some(()); }
                            }
                            crate::rust_host::frame_phases::local_physics::walk_triangle(face,|c| surfaces.push(c));
                            (surfaces.len() <= limit).then_some(())
                        }).is_some()
                    } else {
                        crate::rust_host::geometry::terrain_walk_grid(data,(limit-start).saturating_sub(water_start),window,|lo,hi,water| {
                            if let Some(bounds) = Aabb::new(lo,hi).ok().and_then(Collider::from_aabb) {
                                if water { memo.water_runs.push(bounds); } else { surfaces.push(bounds); }
                            }
                        })
                    };
                    if ok {
                        if mesh {
                            let code = surface_material(&data["material"]);
                            for i in start..surfaces.len() { record_material(materials, i, code); }
                        } else if surfaces.len() > start {
                            if let Some(grid) = crate::rust_host::geometry::FloorGrid::read(data,start..surfaces.len(),window) {
                                memo.floor_grids.push(grid);
                            }
                        }
                        if let Some((center,r)) = window {
                            let prior = memo.terrain_window.map_or(r,|(_,old)| old);
                            memo.terrain_window = Some((center,prior.min(r)));
                        }
                        break;
                    }
                    surfaces.truncate(start);
                    materials.truncate(start);
                    memo.water_runs.truncate(water_start);
                }
                terrain_ranges.push((node.shared_id(),start..surfaces.len()));
                return;
            }
            // Terrain is not a BasePart. With only a replicated extent, model it as
            // one unrotated box. Otherwise the old 2048x512x2048 guess put a
            // floor at y=256 on every place (bodies hovered there, e.g. 68
            // studs above Natural Disaster Survival's tower), so only add a
            // floor when terrain data arrived, at the height given.
            if surfaces.len() + unanchored.len() < 65_536 {
                let size = read_node_vec3_with_default(view, &node, "Size");
                let bounds = match (size, terrain_floor_top) {
                    (Some(size), _) => Aabb::new(
                        std::array::from_fn(|i| -size[i] / 2.),
                        std::array::from_fn(|i| size[i] / 2.),
                    )
                    .ok(),
                    (None, Some(top)) if top.is_finite() => {
                        Aabb::new([-16_384., top - 512., -16_384.], [16_384., top, 16_384.]).ok()
                    }
                    (None, _) => None,
                };
                if let Some(bounds) = bounds.and_then(Collider::from_aabb) {
                    terrain_ranges.push((node.shared_id(),surfaces.len()..surfaces.len()+1));
                    surfaces.push(bounds);
                }
            }
            return;
        }
        if exclude_root.is_some_and(|root| node.id() == root) {
            return;
        }
        let class = node.class_name();
        let is_part = match class_is_part.get(class) {
            Some(&known) => known,
            None => {
                let known = is_base_part_class(parents, class);
                class_is_part.insert(class.into(), known);
                known
            }
        };
        if !is_part {
            return;
        }
        let mut old_index = u32::MAX;
        let collider = match parts.get_mut(node.id()) {
            Some(entry) => {
                if !entry.record.is(&node) {
                    let updated = MemoCollider::of(part_collider(view, &node));
                    if previous.is_some() && entry.floor_index != u32::MAX
                        && memo.mesh_floors.get(&entry.floor_index).is_some_and(|mesh| {
                            updated == entry.collider && crate::owned_part_scene::MeshPiece::source(&node)
                                .is_some_and(|source| mesh.source.as_ptr() == Arc::as_ptr(&source))
                        })
                    {
                        old_index = entry.floor_index;
                    }
                    entry.collider = updated;
                    entry.record = node.record_mark();
                } else {
                    old_index = entry.floor_index;
                }
                entry.stamp = stamp;
                entry.floor_index = u32::MAX;
                entry.component = 0;
                entry.welded_floor = false;
                entry.inherits_motion = false;
                entry.collider.as_deref().map(MemoCollider::collider)
            }
            None => {
                let collider = part_collider(view, &node);
                parts.insert(node.shared_id(), MemoEntry {
                    component: 0,
                    welded_floor: false,
                    inherits_motion: false,
                    floor_index: u32::MAX,
                    record: node.record_mark(),
                    collider: MemoCollider::of(collider),
                    stamp,
                });
                collider
            }
        };
        if let Some((bounds, anchored)) = collider {
            // Keep excluded parts in the weld graph: a nonblocking root
            // can still place a collidable deck.
            if groups.as_ref().is_some_and(|g| g.excludes(&node)) { return; }
            // Membership in the character can change through an ancestor, so
            // it is checked on every build (only for colliders).
            let in_character = exclude_character.is_some_and(|char_id| {
                matches!(node.parent(), rove_client_core::world::ReadOnlyField::Value(p) if p == char_id)
                    || is_descendant_memo(view, node.id(), char_id, &mut in_character_known)
            });
            let in_workspace = workspace.is_none_or(|ws| is_descendant_memo(view, node.id(), ws, &mut in_workspace_known));
            if !in_character && in_workspace && surfaces.len() + unanchored.len() < 65_536 {
                if node.has_property("PhysicalConfigData") {
                    let reuse = if previous.is_some() {
                        memo.mesh_floors.get(&old_index).map(|m| (old_index,m.extra.clone(),m.source.clone()))
                    } else { None };
                    mesh_parts.push((node.shared_id(),reuse));
                }
                if anchored {
                    if let Some(raw) = node.property("Material") {
                        record_material(materials, surfaces.len(), surface_material(&raw));
                    }
                    parts.get_mut(node.id()).unwrap().floor_index = surfaces.len() as u32;
                    SurfaceMotion::collect(floor_motion, surfaces.len(),
                        SurfaceMotion::floor(view, &node, (bounds.center,bounds.rotation), &mut memo.floor_centers));
                    surfaces.push(bounds);
                } else {
                    unanchored.push((bounds, node.shared_id()));
                }
            }
        }
    });
    memo_welds.retain(|_, entry| entry.stamp == stamp);
    // Reuse the ancestry walk, including excluded containers that could
    // return to Workspace. Retain shared IDs only, not old node records.
    memo.collider_parents.clear();
    memo.collider_parents.extend(in_workspace_known.into_keys()
        .filter_map(|id| view.read_only_node(id).map(|node| node.shared_id())));
    if memo.collider_parents.capacity() > memo.collider_parents.len().saturating_mul(4).max(64) {
        memo.collider_parents.shrink_to_fit();
    }
    // Constraints may arrive after their endpoints. Compact anchored
    // surfaces before adding loose parts, preserving receipt order and
    // remapping both the velocity table and the cached floor indices.
    if !blocked.is_empty() {
        unanchored.retain(|(_, id)| !blocked.contains(id.as_ref()));
        let mut removed: Vec<_> = blocked.iter().filter_map(|id| {
            let part = parts.get(id.as_str())?;
            (part.stamp == stamp && part.floor_index != u32::MAX).then_some(part.floor_index)
        }).collect();
        for (id, range) in terrain_ranges {
            if blocked.contains(id.as_ref()) { removed.extend(range.map(|i| i as u32)); }
        }
        if !removed.is_empty() {
            removed.sort_unstable();
            let mut remap = Vec::with_capacity(surfaces.len());
            let mut skipped = 0;
            surfaces.retain(|_| {
                let old = remap.len() as u32;
                if removed.get(skipped) == Some(&old) {
                    skipped += 1;
                    remap.push(u32::MAX);
                    false
                } else {
                    remap.push(old - skipped as u32);
                    true
                }
            });
            for part in parts.values_mut() {
                if part.stamp == stamp && part.floor_index != u32::MAX {
                    part.floor_index = remap[part.floor_index as usize];
                }
            }
            memo.floor_grids.retain_mut(|grid| {
                // A terrain node is excluded as a whole.
                let first = remap[grid.range.start];
                if first == u32::MAX { return false; }
                let start = first as usize;
                grid.range = start..start+grid.range.len();
                true
            });
            let mut old_index = 0;
            materials.retain(|_| {
                old_index += 1;
                remap[old_index - 1] != u32::MAX
            });
            *floor_motion = floor_motion.drain().filter_map(|(old, motion)| {
                let new = remap[old as usize];
                (new != u32::MAX).then_some((new, motion))
            }).collect();
        }
    }
    let welds = memo_welds.values().filter_map(|entry| entry.offset.as_ref());
    let welded = welded_part_frames(view, welds, &unanchored, parts);
    // A noncolliding hub can be the only source of velocity for an entire
    // deck. Decode once per connected root, keeping its pivot in world space.
    let mut hub_motion = HashMap::new();
    memo.counts[1] = unanchored.len();
    for &(mut bounds, ref id) in &unanchored {
        let placement = welded.get(id.as_ref());
        if let Some((_, (position, rotation))) = placement {
            // The same part at its welded pose: its shape, size and flags are
            // the ones just read from its record.
            if position.iter().chain(rotation.iter()).all(|v| v.is_finite()) {
                bounds = Collider::from_half(bounds.kind, *position, *rotation, bounds.half, bounds.climbable);
            }
        }
        let mut current = view.parent(&id);
        let mut character = false;
        for _ in 0..16 {
            let Some(parent) = current else { break };
            if humanoid_models.contains(parent) {
                character = true;
                break;
            }
            current = view.parent(parent);
        }
        if !character {
            let inherited = placement.and_then(|&(root, _)| {
                *hub_motion.entry(root).or_insert_with(|| {
                    let node = view.read_only_node(root)?;
                    let (origin, rotation) = read_surface_pose(&node)?;
                    if let Some((key, _)) = parts.get_key_value(root) {
                        memo.floor_members.insert(key.clone(),FloorHub {
                            pose:(origin,rotation),members:Vec::new(),
                        });
                    }
                    SurfaceMotion::floor(view, &node, (origin,rotation), &mut memo.floor_centers)
                })
            });
            if let Some(hub) = placement.and_then(|&(root,_)| memo.floor_members.get_mut(root)) {
                hub.members.push((surfaces.len() as u32,id.clone()));
            }
            if let Some(part) = parts.get_mut(id) {
                part.inherits_motion = inherited.is_some();
                part.welded_floor = placement.is_some();
                part.floor_index = surfaces.len() as u32;
                if part.welded_floor && part.component != 0 {
                    memo.floor_components.push((part.floor_index, part.component));
                    let word = part.component as usize / 64;
                    if word >= memo.floor_groups.len() { memo.floor_groups.resize(word+1,0); }
                    memo.floor_groups[word] |= 1u64 << (part.component % 64);
                }
            }
            if let Some(raw) = view.read_only_node(id).and_then(|node| node.property("Material")) {
                record_material(materials, surfaces.len(), surface_material(&raw));
            }
            SurfaceMotion::collect(floor_motion, surfaces.len(), inherited.or_else(|| {
                SurfaceMotion::floor(view, &view.read_only_node(id)?, (bounds.center,bounds.rotation), &mut memo.floor_centers)
            }));
            surfaces.push(bounds);
        }
    }
    // Check final poses before replacing the old index maps. A collider
    // can move to a different index even if its geometry hasn't changed.
    if previous.is_some() {
        for (id,reuse) in &mut mesh_parts {
            let Some((old,_,_)) = reuse.as_ref() else { continue };
            let part = &parts[id];
            let rotation = memo.welded_rotations.get(old);
            if part.welded_floor != rotation.is_some() || rotation.is_some_and(|r| {
                let parent = &surfaces[part.floor_index as usize];
                *r != parent.rotation || memo.mesh_floors[old].center != parent.center
            }) {
                *reuse = None;
            }
        }
    }
    memo.welded_rotations.clear();
    memo.mesh_floors.clear();
    for (id,reuse) in mesh_parts {
        let Some(part) = parts.get(&id) else { continue };
        let index = part.floor_index;
        if index == u32::MAX { continue; }
        let parent = surfaces[index as usize];
        let start = surfaces.len();
        let source = if let (Some(world),Some((old,range,source))) = (&previous,reuse) {
            if start + range.len() > 65_536 { continue; }
            surfaces[index as usize] = *world.collider(old);
            surfaces.extend(range.map(|i| *world.collider(i)));
            #[cfg(test)]
            { memo.mesh_reuses += 1; }
            source
        } else {
            let Some(node) = view.read_only_node(&id) else { continue };
            let Some(hulls) = crate::owned_part_scene::MeshPiece::source(&node) else { continue };
            if rove_client_core::physics::OrientedBox::new(parent.center,parent.half,parent.rotation).is_err() {
                continue;
            }
            #[cfg(test)]
            if memo.disable_template { memo.mesh_templates.0.clear(); }
            #[cfg(test)]
            if memo.single_template { memo.mesh_templates.0.truncate(1); }
            if let Some(template) = memo.mesh_templates.get(&hulls,parent.half) {
                if start + template.pieces.len() - 1 > 65_536 { continue; }
                surfaces[index as usize] = template.pieces[0].placed(&parent);
                surfaces.extend(template.pieces[1..].iter().map(|p|p.placed(&parent)));
                #[cfg(test)]
                { memo.template_hits += 1; }
            } else if MeshTemplate::build_into(&hulls,&parent,&mut surfaces,index as usize,
                &mut memo.mesh_templates).is_none() {
                continue;
            }
            Arc::downgrade(&hulls)
        };
        let extra = start as u32..surfaces.len() as u32;
        let motion = floor_motion.get(&index).copied();
        let material = materials.get(index as usize).copied().unwrap_or(256);
        for i in extra.clone() {
            record_material(materials, i as usize, material);
            if part.welded_floor && part.component != 0 {
                memo.floor_components.push((i,part.component));
            }
            SurfaceMotion::collect(floor_motion,i as usize,motion);
        }
        memo.mesh_floors.insert(index,MeshFloor { center: parent.center, extra, source });
        if part.welded_floor { memo.welded_rotations.insert(index,parent.rotation); }
    }
    // Parts that are gone (or no longer parts) were not visited this build.
    memo.parts.retain(|_, entry| entry.stamp == stamp);
    memo.floor_centers.retain(|key, saved| saved.is_some() && memo.parts.contains_key(key));
    memo.counts[0] = surfaces.len();
    if materials.capacity() > materials.len().saturating_mul(4).max(64) {
        materials.shrink_to_fit();
    }
    (surfaces, terrain_owner)
}

fn received_workspace_id<'a>(view: &'a WorldView, root: &str) -> Option<&'a str> {
    let mut current = view.parent(root);
    for _ in 0..64 {
        let id = current?;
        match view.class_name(id) {
            Some("Workspace") => return Some(id),
            Some("WorldModel") => return None,
            _ => {}
        }
        current = view.parent(id);
    }
    None
}

pub fn received_humanoid_id(view: &WorldView, player_id: &str) -> Option<String> {
    let character = received_reference(view.get_property(player_id, "Character"))?;
    let mut result = None;
    view.for_each_node(|node| {
        if node.class_name() == "Humanoid" && view.parent(node.id()) == Some(character.as_str()) {
            result = Some(node.id().to_owned());
        }
    });
    result
}

pub(crate) fn camera_relative_direction(
    direction: [f64; 3],
    camera: Option<&serde_json::Value>,
) -> Option<[f64; 3]> {
    let rotation = camera?.get("rotation")?.as_array()?;
    if rotation.len() != 9 {
        return None;
    }
    let mut matrix = [0.0; 9];
    for (output, value) in matrix.iter_mut().zip(rotation) {
        *output = value.as_f64().filter(|value| value.is_finite())?;
    }
    for row in 0..3 {
        let values = &matrix[row * 3..row * 3 + 3];
        let length = values.iter().map(|value| value * value).sum::<f64>();
        if (length - 1.0).abs() > 0.001 {
            return None;
        }
        for other in 0..row {
            let dot = (0..3)
                .map(|column| matrix[row * 3 + column] * matrix[other * 3 + column])
                .sum::<f64>();
            if dot.abs() > 0.001 {
                return None;
            }
        }
    }
    let determinant = matrix[0] * (matrix[4] * matrix[8] - matrix[5] * matrix[7])
        - matrix[1] * (matrix[3] * matrix[8] - matrix[5] * matrix[6])
        + matrix[2] * (matrix[3] * matrix[7] - matrix[4] * matrix[6]);
    if (determinant - 1.0).abs() > 0.001 {
        return None;
    }
    // Use the camera's horizontal heading, not a foreshortened projection:
    // pitch must not turn a full stick input into a partial one. At a vertical
    // look direction, its right axis supplies a stable horizontal heading.
    let (mut cosine, mut sine) = (matrix[8], matrix[2]);
    let mut length = cosine.hypot(sine);
    if length < 1e-8 {
        (cosine, sine) = (matrix[0], -matrix[6]);
        length = cosine.hypot(sine);
    }
    if length < 1e-8 { return None; }
    cosine /= length;
    sine /= length;
    let input = crate::movement_math::horizontal_input(direction);
    Some([cosine * input[0] + sine * input[2], 0.0,
        cosine * input[2] - sine * input[0]])
}

fn jump_speed(settings: &serde_json::Value, gravity: f64) -> Option<f64> {
    let settings = settings.as_object()?;
    let boolean = |name, default| {
        settings
            .get(name)
            .map(serde_json::Value::as_bool)
            .unwrap_or(Some(default))
    };
    // A sitting Humanoid jumps: that is how it gets up (out of a seat too).
    if boolean("PlatformStand", false)? || boolean("Sit", false).is_none() {
        return None;
    }
    let number = |name, default| {
        settings
            .get(name)
            .map(serde_json::Value::as_f64)
            .unwrap_or(Some(default))
            .filter(|value| value.is_finite())
    };
    if number("Health", 100.0)? <= 0.0 {
        return None;
    }
    let use_power = boolean("UseJumpPower", true)?;
    let strength = if use_power {
        number("JumpPower", 50.0)?
    } else {
        number("JumpHeight", 7.2)?
    };
    if strength < 0.0 || (use_power && strength > 1000.0) {
        return None;
    }
    let speed = if use_power {
        strength
    } else {
        (2.0 * gravity * strength).sqrt()
    };
    speed.is_finite().then_some(speed)
}

#[derive(Clone, Copy)]
struct WalkSample {
    position: [f64; 3],
    grounded: bool,
    state: u8,
}

impl WalkSample {
    fn height_pending(self, goal_y: f64, feet: f64, climbed: bool) -> bool {
        let dy = goal_y - self.position[1];
        // A floor waypoint can be below the root by the standing height.
        // A falling or climbing character must still reach that floor.
        dy > 1. || dy < -feet - 1.
            || (!self.grounded && (climbed || self.state == humanoid_motion::CLIMBING || dy < -1.))
    }
}

struct WalkWindow {
    goal: [f64; 3],
    deadline: f64,
    at_deadline: Option<WalkSample>,
}

#[derive(Clone, Debug)]
struct MoveToState {
    pending_rotation: bool,
    climbed: bool,
    target: [f64; 3],
    part: Option<String>,
    local: Option<prediction_move_target::TargetPose>,
    started_at: f64,
    sequence: u64,
}

impl MoveToState {
    fn resolve(&mut self, view: &WorldView, parents: &HashMap<String, String>, workspace: &str) -> Option<[f64; 3]> {
        let Some(part) = self.part.as_deref() else { return Some(self.target); };
        let origin = self.target == [0.; 3];
        let mut bind = |rotation: &[f64; 9]| {
            if self.pending_rotation {
                self.target = crate::movement_math::part_offset(rotation, self.target);
                self.pending_rotation = false;
            }
            self.target
        };
        if let Some(local) = self.local.as_ref().filter(|pose| !pose.received) {
            if view.class_name(part).is_some() || local.workspace.as_deref()!=Some(workspace) { return None; }
            return local.resolve(bind(&local.frame?.1));
        }
        let mut class = view.class_name(part)?;
        for _ in 0..64 {
            if class == "BasePart" { break; }
            class = parents.get(class)?;
        }
        if class != "BasePart" || received_workspace_id(view, part) != Some(workspace) {
            return None;
        }
        if let Some(local) = self.local.as_ref().filter(|pose| !pose.stale(view,part)) {
            if local.workspace.as_deref()!=Some(workspace) { return None; }
            return local.resolve(bind(&local.frame?.1));
        }
        let frame = received::frame(view, part)?;
        let position = received_vector_ref(frame.get("position"))?;
        // The part origin is rotation-independent. A position-only update
        // can resolve it, but never substitute an identity for invalid data.
        if origin && frame.get("rotation").is_none()
            && frame.get("rotation_id").is_none() && frame.get("packed_rotation").is_none()
        {
            return position.iter().all(|v| v.is_finite() && v.abs() < 1e9).then_some(position);
        }
        let rotation = parse_frame_rotation(&frame)?;
        let offset = bind(&rotation);
        let goal = std::array::from_fn(|i| position[i]
            + (0..3).map(|j| rotation[i * 3 + j] * offset[j]).sum::<f64>());
        goal.iter().all(|v| v.is_finite() && v.abs() < 1e9).then_some(goal)
    }
}

#[derive(Clone, Debug)]
struct CachedColliderSet {
    world_generation: u64,
    world_sequence: u64,
    world_node_count: usize,
    class_parents_hash: u64,
    character_id: u64,
    root_part_id: u64,
    received_center: [f64; 3],
    player_shared_id: Arc<str>,
    surfaces: Arc<CollisionWorld>,
    server_owner_id: Option<u64>,
    built_at: f64,
}

/// How long colliders may be reused while only properties changed (same instance count).
/// Surfaces are anchored, collidable parts, which rarely move; parts arriving or leaving
/// change the count and rebuild at once. A full rebuild scans every received instance,
/// and a busy game sends ~70 batches a second.
const COLLIDER_REUSE_SECONDS: f64 = 0.2;
/// The least time between rebuilds when instances arrive or leave: a streaming game
/// changes the instance count in nearly every batch.
const COLLIDER_REBUILD_MIN_SECONDS: f64 = 0.05;

#[derive(Clone, Debug)]
struct CachedWorldState {
    world_generation: u64,
    world_sequence: u64,
    world_node_count: usize,
    class_parents_hash: u64,
    user_id: u64,
    player_id: Box<str>,
    player_shared_id: Arc<str>,
    character_id: Option<Box<str>>,
    humanoid_id: Option<Box<str>>,
    received_pose_revision: u64,
    terrain_voxels_received: bool,
    colliders_throttled: bool,
    snapshot_computed: bool,
    snapshot: Option<ResolvedSnapshotParts>,
}

/// A script can place its own character before its first simulation step.
/// Keep one validated pose, not the raw command (and never process it twice).
#[derive(Debug)]
struct SpawnPlacement {
    binding: OwnBinding,
    player: Box<str>,
    position: [f64; 3],
    rotation: [f64; 9],
    sequence: u64,
    received_sequence: u64,
}

impl SpawnPlacement {
    fn parse(
        intent: &serde_json::Value,
        player_id: &str,
        character: Option<&str>,
        user_id: u64,
        world_generation: u64,
        received_sequence: u64,
    ) -> Result<Option<Self>, LivePhysicsError> {
        let Some(character) = character else { return Ok(None) };
        if intent["player_id"] != player_id || intent["instance_id"] != character {
            return Ok(None);
        }
        let Some(character_id) = received_instance_key(character) else { return Ok(None) };
        let root = intent["root_id"].as_str().ok_or(LivePhysicsError::InvalidIntent)?;
        let Some(root_part_id) = received_instance_key(root) else { return Ok(None) };
        if StackInstanceKey::new(root_part_id).as_str() != root {
            return Ok(None);
        }
        let frame = &intent["cframe"]["$cframe"];
        let position = received_vector_ref(frame.get("position")).ok_or(LivePhysicsError::InvalidIntent)?;
        let raw = frame["rotation"].as_array().filter(|v| v.len() == 9).ok_or(LivePhysicsError::InvalidIntent)?;
        let mut rotation = [0.; 9];
        for (to, from) in rotation.iter_mut().zip(raw) {
            *to = from.as_f64().ok_or(LivePhysicsError::InvalidIntent)?;
        }
        if !crate::physics_sender::validate_rotation(rotation) || position.iter().any(|v| v.abs() >= 1e9) {
            return Err(LivePhysicsError::InvalidIntent);
        }
        Ok(Some(Self {
            binding: OwnBinding { world_generation, user_id, character_id, root_part_id },
            player: player_id.into(),
            position,
            rotation,
            sequence: intent["sequence"].as_u64().ok_or(LivePhysicsError::InvalidIntent)?,
            received_sequence: intent["received_sequence"].as_u64().unwrap_or(received_sequence),
        }))
    }

    fn can_wait(&self, view: &WorldView, last_binding: Option<OwnBinding>) -> bool {
        if last_binding == Some(self.binding) || self.received_sequence > view.sequence() {
            return false;
        }
        let root = StackInstanceKey::new(self.binding.root_part_id);
        let Some(node) = view.read_only_node(root.as_str()) else { return true };
        // A game may place a spawning body before initial ownership arrives.
        // Do not replay a blocked move after a newer loss of control.
        node.property_bool("Anchored") != Some(true)
            && !node.metadata_u64("property_revisions", "NetworkOwnerV3")
                .is_some_and(|revision| revision > self.received_sequence)
    }
}

#[derive(Debug)]
pub struct LocalPrediction {
    /// Set by the session when the server sent terrain cluster data.
    pub terrain_voxels_received: bool,
    /// Fallback terrain floor per `(character_id, root_part_id)`: just under
    /// where the server placed it (never above the old y=256 guess), refreshed
    /// on received teleports or root changes.
    terrain_floor: Option<(String, String, f64, [f64; 3])>,
    collider_memo: ColliderMemo,
    simulator: Option<LivePhysicsSimulator>,
    intent: MovementIntent,
    cursor: u64,
    frame: Option<PredictionFrame>,
    rejected_intents: u64,
    accepted_pivots: u64,
    camera_relative_intents: u64,
    received_state_dirty: bool,
    /// Script state permissions belong to the Humanoid, even while its
    /// root is not eligible for local simulation.
    enabled_states: u32,
    controller_owner: Option<(u64, u64, u64)>,
    accepted_velocities: u64,
    accepted_state_changes: u64,
    accepted_walk_speed_writes: u64,
    walk_speed_override: Option<f64>,
    last_received_walk_speed: Option<(f64, u64)>,
    gravity_setting: prediction_gravity::GravitySetting,
    accepted_jumps: u64,
    /// The controller's Humanoid state changes, numbered, newest last. Each
    /// feedback carries the recent ones so Lua and the server see every state
    /// in order even when feedback frames are coalesced.
    state_log: std::collections::VecDeque<(u64, u8, f32)>,
    state_sequence: u64,
    rejected_jumps: u64,
    move_to: Option<MoveToState>,
    completed_move_to: u64,
    expired_move_to: u64,
    move_to_result: Option<(u64, bool)>,
    move_to_expired_this_tick: bool,
    facing: prediction_facing::Facing,
    humanoid: Option<String>,
    last_received_pose: Option<([f64; 3], Option<[f64; 9]>, u64)>,
    last_rotation_revision: u64,
    last_received_velocity: Option<([f64; 3], u64)>,
    received_velocity_revision: u64,
    received_pose_revision: u64,
    received_reliable_pose_revision: u64,
    observed_world_revision: u64,
    character_children: crate::character_children::CharacterChildren,
    geometry: Arc<CollisionWorld>,
    cached_colliders: Option<CachedColliderSet>,
    cached_world: Option<CachedWorldState>,
    collider_builds: u64,
    fixed_steps: u64,
    simulated_seconds: f64,
    dropped_seconds: f64,
    ground_contacts: u64,
    last_reason: &'static str,
    /// The received evidence when prediction last refused to run.
    refused_evidence: Option<OwnCharacterEvidence>,
    /// Intents seen by kind (bounded), for the report.
    intent_kinds: std::collections::BTreeMap<String, u64>,
    /// Why prediction restarted or paused, by reason (diagnostics).
    resets: std::collections::BTreeMap<&'static str, u64>,
    /// The newest character pivot a script made before there was a body to
    /// move (a game's LocalScript places the character as it spawns): it
    /// applies when the body exists, as the move would on a Roblox client.
    deferred_pivot: Option<SpawnPlacement>,
    /// A temporary loss of control is not a new spawn.
    last_simulated_binding: Option<OwnBinding>,
    last_rejected: Option<serde_json::Value>,
    /// Welds created since the session began that may be a SeatWeld
    /// (the server's seat holding a root); bounded.
    seat_welds: Vec<String>,
    seat_rig: Option<Box<crate::character_contacts::CharacterPartsCache>>,
    /// The seat holding this character, while seated.
    seated_on: Option<String>,
    /// The SeatWeld holding it then.
    seat_weld: Option<String>,
    /// A SeatWeld this client let go of by jumping: a Roblox client breaks
    /// the weld on its side at once and asks the server to destroy it, so
    /// the jump is not held back until the server's removal arrives.
    released_seat_weld: Option<String>,
    /// Jumped out of the seat this tick: the jump's state stands.
    jumped_off_seat: bool,
    /// Server-authority prediction (`prediction_rewind`).
    rewind: prediction_rewind::Rewind,
    server_authority: bool,
    /// Set by the session each tick in server-authority places: the server
    /// step the input frame of this tick is for, and the tick's id.
    pub input_target: Option<(u32, u64)>,
    /// Set by the session before each ISR record: the packet's server step.
    pub isr_step: Option<u32>,
    received_pose_step: Option<Option<u32>>,
    received_reliable_pose: bool,
    /// A Jump request (speed, ticks left): like Humanoid.Jump it stays
    /// until the character jumps, for at most `JUMP_HOLD_TICKS`.
    jump_hold: Option<(f64, u32)>,
    last_tick_at: Option<f64>,
    /// When prediction last found no character to build colliders for.
    bodiless_since: Option<f64>,
}

/// How long prediction keeps its colliders with no character (respawning,
/// menus) before freeing them; the next build decodes every part again.
const BODILESS_RELEASE_SECONDS: f64 = 10.0;

impl LocalPrediction {
    /// No character: after a while drop the collision geometry and the
    /// per-part memo (every part in the world), which only a body uses.
    fn release_colliders_while_bodiless(&mut self, now: f64) {
        let has_geometry = self.geometry.len() != 0 || self.geometry.water.is_some();
        let since = *self.bodiless_since.get_or_insert(now);
        if !(now - since >= BODILESS_RELEASE_SECONDS)
            || (self.collider_memo.parts.capacity() == 0
                && self.cached_colliders.is_none()
                && !has_geometry)
        {
            return;
        }
        self.collider_memo = ColliderMemo::default();
        self.cached_colliders = None;
        if has_geometry {
            self.geometry = Arc::new(CollisionWorld::default());
        }
    }

    // A replacement Humanoid can occupy the same moving root. Preserve its
    // physical pose, but don't replay the old controller's orders or signals.
    // Sequence counters stay monotonic across the handoff.
    fn reset_controller(&mut self) {
        self.intent = MovementIntent { direction: [0.; 3] };
        self.move_to = None;
        self.move_to_result = None;
        self.state_log.clear();
        self.enabled_states = u32::MAX;
        self.controller_owner = None;
        self.rewind.reset();
        if let Some(sim) = self.simulator.as_mut() {
            sim.motion = humanoid_motion::Motion::new(sim.state.center, sim.state.velocity, sim.state.grounded);
            sim.motion.clear_floor_after_pivot();
            sim.sync_motion_from_body();
        }
        self.received_state_dirty = true;
        self.facing = prediction_facing::Facing::default();
        self.walk_speed_override = None;
        self.last_received_walk_speed = None;
        self.jump_hold = None;
        self.seated_on = None;
        self.seat_rig = None;
        self.seat_weld = None;
        self.released_seat_weld = None;
        self.jumped_off_seat = false;
    }
}

impl Default for LocalPrediction {
    fn default() -> Self {
        Self {
            terrain_voxels_received: false,
            terrain_floor: None,
            collider_memo: ColliderMemo::default(),
            simulator: None,
            intent: MovementIntent {
                direction: [0.0; 3],
            },
            cursor: 0,
            frame: None,
            rejected_intents: 0,
            accepted_pivots: 0,
            camera_relative_intents: 0,
            received_state_dirty: true,
            enabled_states: u32::MAX,
            controller_owner: None,
            accepted_velocities: 0,
            accepted_state_changes: 0,
            accepted_walk_speed_writes: 0,
            walk_speed_override: None,
            last_received_walk_speed: None,
            gravity_setting: prediction_gravity::GravitySetting::default(),
            accepted_jumps: 0,
            state_log: std::collections::VecDeque::new(),
            state_sequence: 0,
            rejected_jumps: 0,
            move_to: None,
            completed_move_to: 0,
            expired_move_to: 0,
            move_to_result: None,
            move_to_expired_this_tick: false,
            facing: prediction_facing::Facing::default(),
            humanoid: None,
            last_received_pose: None,
            last_rotation_revision: 0,
            last_received_velocity: None,
            received_velocity_revision: 0,
            received_pose_revision: 0,
            received_reliable_pose_revision: 0,
            observed_world_revision: 0,
            character_children: crate::character_children::CharacterChildren::default(),
            geometry: Arc::new(CollisionWorld::default()),
            cached_colliders: None,
            cached_world: None,
            collider_builds: 0,
            fixed_steps: 0,
            simulated_seconds: 0.,
            dropped_seconds: 0.,
            ground_contacts: 0,
            last_reason: "waiting_for_received_character",
            refused_evidence: None,
            intent_kinds: Default::default(),
            resets: Default::default(),
            deferred_pivot: None,
            last_simulated_binding: None,
            last_rejected: None,
            seat_welds: Vec::new(),
            seat_rig: None,
            seated_on: None,
            seat_weld: None,
            released_seat_weld: None,
            jumped_off_seat: false,
            rewind: prediction_rewind::Rewind::default(),
            server_authority: false,
            input_target: None,
            isr_step: None,
            received_pose_step: None,
            received_reliable_pose: false,
            jump_hold: None,
            last_tick_at: None,
            bodiless_since: None,
        }
    }
}

impl LocalPrediction {
    fn note_weld(&mut self, id: &str) {
        if self.seat_welds.len() >= 64 {
            self.seat_welds.remove(0);
        }
        self.seat_welds.push(id.to_owned());
    }

    /// A repeated server pose is still a correction. Watch committed receipts
    /// for this root without expanding shared payloads or treating unrelated
    /// world updates as corrections to our local prediction.
    pub fn observe_replication(&mut self, record: &SessionRecord) {
        self.character_children.observe(record.world_sequence, record.world_delta.lifecycle_actions());
        // A floor sampled on the last step cannot authorize a jump once it
        // has moved or disappeared. Leave unrelated geometry on its normal
        // rebuild schedule, and keep velocity-only changes on the fast path.
        let support = self.simulator.as_ref().and_then(|sim| sim.motion.floor)
            .map(|f| f.collider).filter(|&index| index != u32::MAX);
        let own_root = self.simulator.as_ref().map(|sim| StackInstanceKey::new(sim.binding().root_part_id));
        if let Some(actions) = record.world_delta.lifecycle_actions() {
            for action in actions {
                let memo = &mut self.collider_memo;
                if memo.stamp != 0 {
                    match action["kind"].as_str() {
                        Some("create") if matches!(action["node"]["class_name"].as_str(),
                            Some("NoCollisionConstraint" | "Terrain")) => {
                            self.cached_colliders = None;
                        }
                        Some("create") if action["node"]["class_name"].as_str().is_some_and(mount_link) => {
                            if let Some(id) = action["node"]["id"].as_str() {
                                if memo.pending_links.len() < 4096 {
                                    memo.pending_links.insert(Arc::from(id));
                                } else {
                                    self.cached_colliders = None;
                                }
                                memo.seat_mount = None;
                            }
                        }
                        Some("create") => {
                            if let Some(id) = action["node"]["id"].as_str() {
                                if !memo.queue_socket_links(id) { self.cached_colliders = None; }
                                let class = action["node"]["class_name"].as_str().unwrap_or_default();
                                if self.cached_colliders.is_some() && memo.class_is_part.get(class) != Some(&false)
                                    && !memo.queue_part(id) { self.cached_colliders = None; }
                            }
                        }
                        Some("remove") => {
                            if let Some(id) = action["id"].as_str() {
                                if memo.pair_rules.contains(id) || memo.collider_parents.contains(id)
                                    || !memo.queue_socket_links(id)
                                    || memo.welds.get(id).and_then(|w| w.offset.as_ref())
                                        .is_some_and(|link| memo.link_moves_floor(link))
                                    || memo.terrain_ids.iter().any(|t| t.as_ref()==id)
                                    || (self.cached_colliders.is_some()
                                        && self.simulator.as_ref().is_some_and(|s| memo.changes_path(id,s,None)))
                                    || support.is_some_and(|floor| memo.affects_support(id, floor)) {
                                    self.cached_colliders = None;
                                }
                                memo.queue_floor(id);
                            }
                            if action["id"].as_str().is_some_and(|id| memo.welds.remove(id).is_some()) {
                                memo.seat_mount = None;
                            }
                        }
                        Some("set") => {
                            let fields = &action["fields"];
                            if let (Some(id), Some(material)) = (action["id"].as_str(), fields.get("Material")) {
                                memo.set_floor_material(id, material);
                            }
                            // A streamed part can get its first usable pose or
                            // size in a later packet, before the normal scan.
                            let split_pose = ["Position","Orientation","Rotation"].iter().any(|key| fields.get(*key).is_some());
                            if self.cached_colliders.is_some() && (split_pose || ["CFrame","ReplicationPV","Size","size","CanCollide","Parent"]
                                .iter().any(|key| fields.get(*key).is_some())) {
                                if let Some(id) = action["id"].as_str() {
                                    if !own_root.as_ref().is_some_and(|root| root.as_str()==id)
                                        && (split_pose || memo.parts.get(id).is_none_or(|entry| entry.collider.is_none()))
                                        && !memo.queue_part(id) { self.cached_colliders = None; }
                                }
                            }
                            if !memo.socket_links.is_empty() && self.cached_colliders.is_some() {
                                if let Some(id) = action["id"].as_str() {
                                    // A new parent can change the dependency path
                                    // even when both transforms happen to match.
                                    if (fields.get("Parent").is_some() && memo.socket_links.contains_key(id))
                                        || ((split_pose || fields.get("Axis").is_some() || fields.get("SecondaryAxis").is_some()
                                            || fields.get("Transform").is_some() || fields.get("CFrame").is_some())
                                            && !memo.queue_socket_links(id)) {
                                        self.cached_colliders = None;
                                    }
                                }
                            }
                            if let Some((id,_)) = action["id"].as_str().and_then(|id| memo.welds.get_key_value(id)) {
                                if ["Enabled","Part0","Part1","Part0Internal","Part1Internal","Attachment0",
                                    "Attachment1","IsKinematic","C0","C1","CFrame0","Transform","CurrentAngle"]
                                    .iter().any(|key| fields.get(*key).is_some()) {
                                    if memo.pending_links.len() < 4096 {
                                        memo.pending_links.insert(id.clone());
                                    } else {
                                        self.cached_colliders = None;
                                    }
                                }
                            }
                            if action["id"].as_str().is_some_and(|id| memo.pair_rules.contains(id)
                                || (self.cached_colliders.is_some()
                                    && (fields.get("CFrame").is_some() || fields.get("ReplicationPV").is_some()
                                        || fields.get("Parent").is_some())
                                    && self.simulator.as_ref().is_some_and(|s| memo.changes_path(id,s,Some(fields))))
                                // Turning collision back on can introduce a floor
                                // that had no surface index in the last build.
                                || fields.get("CanCollide").is_some_and(|value| {
                                    memo.parts.get(id).is_some_and(|part| match value.as_bool() {
                                        Some(false) => part.floor_index != u32::MAX,
                                        Some(true) => part.collider.is_none(),
                                        None => true,
                                    })
                                })
                                // A shape edit can fill or open a gap before the
                                // character touches it, including mesh box fallbacks.
                                || (["PhysicalConfigData","CollisionFidelity","Size","size","Shape","shape"]
                                    .iter().any(|key| fields.get(*key).is_some())
                                    && memo.parts.get(id).is_some_and(|part| part.floor_index != u32::MAX
                                        && (fields.get("PhysicalConfigData").is_some()
                                            || fields.get("CollisionFidelity").is_some()
                                            || part.collider.as_ref().is_none_or(|c| c.dimensions_changed(fields)))))
                                || (memo.terrain_ids.iter().any(|t| t.as_ref()==id)
                                    && (split_pose || ["Parent","CanCollide","CollisionGeometry","Size","size","CFrame","ReplicationPV","NetworkOwnerV3"]
                                        .iter().any(|key| fields.get(*key).is_some())))
                                || (fields.get("Parent").is_some() && memo.collider_parents.contains(id))) {
                                self.cached_colliders = None;
                            }
                            // Membership edits can introduce a previously
                            // filtered collider, not just remove support.
                            if ["CollisionGroup", "CollisionGroupReplicate", "CollisionGroupId",
                                "CollisionGroupData", "CollisionGroups"].iter().any(|key| fields.get(*key).is_some())
                            {
                                self.cached_colliders = None;
                            }
                            if let (Some(floor), Some(id)) = (support, action["id"].as_str()) {
                                if self.cached_colliders.is_some() && memo.affects_support(id, floor)
                                    && (memo.support_pose_changed(id, fields)
                                        || ["Parent", "Anchored", "AssemblyRootPart", "PhysicsRepRootPart",
                                        "Enabled", "Part0", "Part1", "Part0Internal", "Part1Internal",
                                        "Attachment0", "Attachment1", "IsKinematic", "C0", "C1", "CFrame0",
                                        "Transform", "CurrentAngle"].iter().any(|key| fields.get(*key).is_some()))
                                {
                                    self.cached_colliders = None;
                                }
                            }
                            if ["ReplicationPV", "AssemblyLinearVelocity", "AssemblyAngularVelocity",
                                "Velocity", "RotVelocity", "AssemblyCenterOfMass", "CenterOfMass",
                                "UnscaledCofm", "InitialSize", "UnscaledVolume", "Size", "size",
                                "Shape", "shape", "PhysicalConfigData", "CollisionFidelity"]
                                .iter().any(|key| fields.get(*key).is_some())
                            {
                                if let Some(id) = action["id"].as_str() { memo.queue_floor(id); }
                            }
                            if memo.seat_mount.is_some() && ["Enabled", "Part0", "Part1", "Part0Internal", "Part1Internal",
                                "Attachment0", "Attachment1", "IsKinematic"].iter().any(|key| fields.get(*key).is_some())
                                && action["id"].as_str().is_some_and(|id| memo.welds.contains_key(id))
                            {
                                memo.seat_mount = None;
                            }
                        }
                        _ => {}
                    }
                }
                if action["kind"] == "set" && (action["fields"].get("Part0").is_some()
                    || action["fields"].get("Part1").is_some()) {
                    if let Some(id) = action["id"].as_str() {
                        self.note_weld(id);
                    }
                } else if action["kind"] == "create" && action["node"]["class_name"] == "Weld" {
                    if let Some(id) = action["node"]["id"].as_str() {
                        self.note_weld(id);
                    }
                }
            }
        }
        let Some(simulator) = self.simulator.as_ref() else {
            return;
        };
        let root_key = StackInstanceKey::new(simulator.binding().root_part_id);
        let root_key = root_key.as_str();
        let Some(actions) = record.world_delta.lifecycle_actions() else {
            return;
        };
        let fresh = |action: &serde_json::Value| action["sequence"].as_u64()
            .unwrap_or(record.world_sequence)>self.observed_world_revision;
        if actions.iter().any(|action| fresh(action) && action["id"].as_str()==self.humanoid.as_deref()
            && action["fields"].get("HumanoidStateType").is_some()) {
            self.received_state_dirty=true;
        }
        let mut changed = false;
        let mut reliable_cframe = false;
        for action in actions {
            if !fresh(action) || action["id"].as_str() != Some(root_key) {
                continue;
            }
            match action["kind"].as_str() {
                Some("create") => {
                    changed = true;
                    if record.packet_kind != 161 {
                        reliable_cframe = true;
                    }
                }
                Some("remove") => {
                    changed = true;
                }
                Some("set") => {
                    let has_cframe = action["fields"].get("CFrame").is_some()
                        || action["fields"].get("Position").is_some();
                    let has_pv = action["fields"].get("ReplicationPV").is_some();
                    if has_cframe || has_pv {
                        changed = true;
                        if record.packet_kind != 161 && has_cframe {
                            reliable_cframe = true;
                        }
                    }
                }
                _ => {}
            }
        }
        if actions.iter().any(|action| fresh(action) && action["id"].as_str()==Some(root_key)
            && action["fields"].get("AssemblyLinearVelocity").is_some()) {
            self.received_velocity_revision=self.received_velocity_revision.max(record.world_sequence);
        }
        self.observed_world_revision=self.observed_world_revision.max(record.world_sequence);
        if changed {
            self.received_pose_revision = self.received_pose_revision.max(record.world_sequence);
            if reliable_cframe {
                self.received_reliable_pose = true;
                self.received_reliable_pose_revision =
                    self.received_reliable_pose_revision.max(record.world_sequence);
            }
            // ISR poses carry the server step they are for; a pose from
            // ordinary replication (spawn, teleport) has none.
            self.received_pose_step = Some(if record.packet_kind == 161 { self.isr_step } else { None });
        }
    }

    pub fn advance(
        &mut self,
        view: &WorldView,
        class_parents: &HashMap<String, String>,
        player_id: &str,
        user_id: u64,
        client_scope: u64,
        streaming_region_confirmed: bool,
        intents: &[serde_json::Value],
        now_monotonic: f64,
    ) -> Result<Option<PredictionFrame>, LivePhysicsError> {
        self.advance_with_water(None,view,class_parents,player_id,user_id,client_scope,
            streaming_region_confirmed,intents,now_monotonic)
    }

    pub(crate) fn advance_with_water(
        &mut self, water: Option<&Arc<crate::save_game::terrain::Liquid>>,
        view: &WorldView, class_parents: &HashMap<String, String>, player_id: &str,
        user_id: u64, client_scope: u64, streaming_region_confirmed: bool,
        intents: &[serde_json::Value], now_monotonic: f64,
    ) -> Result<Option<PredictionFrame>, LivePhysicsError> {
        let result = self.advance_frame(water,view,class_parents,player_id,user_id,client_scope,
            streaming_region_confirmed,intents,now_monotonic);
        // The packet receiver needs exclusive access between frames, even
        // after a failed prediction. Don't pin or duplicate the tile cache.
        if let Some(sim) = self.simulator.as_mut() { sim.streamed_water = None; }
        result
    }

    fn advance_frame(
        &mut self, water: Option<&Arc<crate::save_game::terrain::Liquid>>,
        view: &WorldView, class_parents: &HashMap<String, String>, player_id: &str,
        user_id: u64, client_scope: u64, streaming_region_confirmed: bool,
        intents: &[serde_json::Value], now_monotonic: f64,
    ) -> Result<Option<PredictionFrame>, LivePhysicsError> {
        if intents.len() > crate::movement_queue::BATCH_LIMIT {
            return Err(LivePhysicsError::InvalidIntent);
        }
        // Consume ordering even before a character exists. Only gravity and a
        // placement for the same spawning character can survive this interval.
        let mut cursor = self.cursor;
        for intent in intents {
            cursor = intent["sequence"].as_u64().filter(|sequence| *sequence > cursor)
                .ok_or(LivePhysicsError::InvalidIntent)?;
        }
        self.cursor = cursor;
        self.move_to_expired_this_tick = false;
        let can_cache = view.overlay_len() == 0;
        let player_shared_id = can_cache
            .then(|| view.read_only_node(player_id).map(|n| n.shared_id()))
            .flatten();
        let parents_hash = if player_shared_id.is_some() {
            hash_class_parents(class_parents)
        } else {
            0
        };
        let world_node_count = view.node_count();
        let world_cache_hit = player_shared_id.as_ref().is_some_and(|shared| {
            self.cached_world.as_ref().is_some_and(|cached| {
                cached.world_generation == client_scope
                    && cached.world_sequence == view.sequence()
                    && cached.world_node_count == world_node_count
                    && cached.class_parents_hash == parents_hash
                    && cached.user_id == user_id
                    && cached.player_id.as_ref() == player_id
                    && cached.received_pose_revision == self.received_pose_revision
                    && cached.terrain_voxels_received == self.terrain_voxels_received
                    && !self.received_reliable_pose
                    && Arc::ptr_eq(&cached.player_shared_id, shared)
            })
        });
        if !world_cache_hit {
            let character = received_reference(view.get_property(player_id, "Character"));
            let humanoid = self
                .humanoid
                .as_deref()
                .filter(|id| {
                    view.class_name(id) == Some("Humanoid")
                        && character
                            .as_deref()
                            .is_some_and(|character| view.parent(id) == Some(character))
                })
                .map(str::to_owned)
                .or_else(|| received_humanoid_id(view, player_id));
            if let Some(shared) = player_shared_id.clone() {
                self.cached_world = Some(CachedWorldState {
                    world_generation: client_scope,
                    world_sequence: view.sequence(),
                    world_node_count,
                    class_parents_hash: parents_hash,
                    user_id,
                    player_id: player_id.into(),
                    player_shared_id: shared,
                    character_id: character.map(String::into_boxed_str),
                    humanoid_id: humanoid.map(String::into_boxed_str),
                    received_pose_revision: self.received_pose_revision,
                    terrain_voxels_received: self.terrain_voxels_received,
                    colliders_throttled: false,
                    snapshot_computed: false,
                    snapshot: None,
                });
            } else {
                self.cached_world = None;
            }
        }
        let (character, humanoid) = if let Some(cached) = self.cached_world.as_ref() {
            (
                cached.character_id.as_deref().map(str::to_owned),
                cached.humanoid_id.as_deref().map(str::to_owned),
            )
        } else {
            let character = received_reference(view.get_property(player_id, "Character"));
            let humanoid = self
                .humanoid
                .as_deref()
                .filter(|id| {
                    view.class_name(id) == Some("Humanoid")
                        && character
                            .as_deref()
                            .is_some_and(|character| view.parent(id) == Some(character))
                })
                .map(str::to_owned)
                .or_else(|| received_humanoid_id(view, player_id));
            (character, humanoid)
        };
        let deferred = self.deferred_pivot.take().filter(|pivot| {
            pivot.binding.world_generation == client_scope && pivot.binding.user_id == user_id
                && pivot.player.as_ref() == player_id
                && character.as_deref() == Some(StackInstanceKey::new(pivot.binding.character_id).as_str())
        });
        let mut pending_pivots = Vec::new();
        pending_pivots.extend(deferred);
        for intent in intents.iter().filter(|intent| intent["kind"] == "PivotTo") {
            if let Some(pivot) = SpawnPlacement::parse(
                intent, player_id, character.as_deref(), user_id, client_scope, view.sequence(),
            )? {
                pending_pivots.push(pivot);
            } else {
                self.rejected_intents += 1;
                self.last_rejected = Some(serde_json::json!({"kind":"PivotTo","instance":intent["instance_id"],
                    "player_id":intent["player_id"],"player":player_id,"character":character}));
            }
        }
        let Some(humanoid) = humanoid else {
            if self.humanoid.take().is_some() {
                self.reset_controller();
            }
            self.simulator = None;
            self.frame = None;
            self.last_received_pose = None;
            self.release_colliders_while_bodiless(now_monotonic);
            self.last_received_velocity = None;
            self.received_pose_revision = 0;
            self.received_reliable_pose_revision = 0;
            if let Some(cached) = self.cached_world.as_mut() {
                cached.received_pose_revision = 0;
            }
            self.received_velocity_revision = 0;
            self.received_reliable_pose = false;
            self.intent = MovementIntent { direction: [0.; 3] };
            self.move_to = None;
            self.received_state_dirty = true;
            self.humanoid = None;
            self.last_reason = "waiting_for_received_character";
            *self.resets.entry("no_character").or_default() += 1;
            self.deferred_pivot = pending_pivots.into_iter().rev().find(|p| p.can_wait(view, self.last_simulated_binding));
            self.accept_gravity_without_body(view, intents, client_scope)?;
            return Ok(None);
        };
        let owner = character.as_deref().and_then(received_instance_key)
            .map(|id| (client_scope, user_id, id));
        if self.controller_owner != owner || self.humanoid.as_deref() != Some(humanoid.as_str()) {
            self.reset_controller();
            self.controller_owner = owner;
            self.humanoid = Some(humanoid.clone());
        }
        self.observed_world_revision = view.sequence();
        let mut controls = Vec::new();
        for intent in intents {
            let sequence = intent["sequence"].as_u64().unwrap();
            let kind = intent.get("kind").and_then(serde_json::Value::as_str);
            let label = kind.unwrap_or("?");
            if self.intent_kinds.len() < 32 || self.intent_kinds.contains_key(label) {
                *self.intent_kinds.entry(label.to_owned()).or_default() += 1;
            }
            // Isolated received parts have their own authority-checked sender.
            if matches!(kind,Some("OwnedPartCFrame"|"OwnedPartStop")) { continue; }
            if kind == Some("Gravity") {
                controls.push(intent);
                continue;
            }
            if kind == Some("Facing") {
                if intent["instance_id"].as_str() != Some(humanoid.as_str())
                    || intent["player_id"].as_str() != Some(player_id)
                    || intent["character_id"].as_str() != character.as_deref() {
                    self.rejected_intents += 1;
                    continue;
                }
                self.facing = prediction_facing::Facing::parse(&intent["facing"])?;
                continue;
            }
            if kind == Some("CancelMoveTo") {
                if intent["instance_id"].as_str() != Some(humanoid.as_str())
                    || intent["player_id"].as_str() != Some(player_id)
                    || intent["character_id"].as_str() != character.as_deref()
                    || !matches!(intent["property"].as_str(), Some("WalkToPoint" | "WalkToPart")) {
                    self.rejected_intents += 1;
                    continue;
                }
                if self.move_to.take().is_some() {
                    self.intent = MovementIntent { direction: [0.; 3] };
                }
                continue;
            }
            if kind == Some("MoveToTarget") {
                if let Some(target) = self.move_to.as_mut().filter(|target|
                    intent["instance_id"].as_str()==Some(humanoid.as_str())
                    && intent["request_sequence"].as_u64()==Some(target.sequence)
                    && intent["part_id"].as_str()==target.part.as_deref()) {
                    let pose = prediction_move_target::TargetPose::parse(intent, view)?;
                    if let Some(offset) = intent.get("bound_offset") {
                        // The VM may have observed a turn while its queue was full.
                        // Keep the first binding even if prediction saw a later pose.
                        target.target = received_vector_ref(Some(offset))
                            .filter(|v| v.iter().all(|x| x.abs() < 1e9))
                            .ok_or(LivePhysicsError::InvalidIntent)?;
                        target.pending_rotation = false;
                    }
                    target.local = pose;
                }
                continue;
            }
            if kind == Some("PivotTo") { continue; }
            if kind == Some("AssemblyLinearVelocity") {
                let valid = intent["player_id"].as_str()==Some(player_id)
                    && intent["character_id"].as_str()==character.as_deref()
                    && intent["instance_id"]==intent["root_id"];
                if !valid { self.rejected_intents+=1; continue; }
                let velocity=received_vector_ref(intent.get("vector")).ok_or(LivePhysicsError::InvalidIntent)?;
                if velocity.iter().any(|v|v.abs()>1e6) { return Err(LivePhysicsError::InvalidIntent); }
                controls.push(intent);
                continue;
            }
            if kind == Some("BodyMoverVelocity") {
                let valid = intent["player_id"].as_str() == Some(player_id)
                    && intent["character_id"].as_str() == character.as_deref()
                    && intent["root_id"].as_str().is_some_and(|id| !id.is_empty());
                if !valid {
                    self.rejected_intents += 1;
                    continue;
                }
                motor_spin(intent)?;
                motor_cost(intent)?;
                motor_group(intent)?;
                if intent.get("yaw_driven").is_some_and(|v| !v.is_boolean())
                    || intent.get("vertical_accel").is_some_and(|a| !a.as_f64().is_some_and(|v| v.abs() <= 1e6)) {
                    return Err(LivePhysicsError::InvalidIntent);
                }
                let raw = intent
                    .get("velocity")
                    .or_else(|| intent.get("vector"))
                    .ok_or(LivePhysicsError::InvalidIntent)?;
                if !raw.is_null() {
                    mover_axes(intent)?;
                    mover_limit(intent)?;
                    let v = received_vector_ref(Some(raw)).ok_or(LivePhysicsError::InvalidIntent)?;
                    if v.iter().any(|c| c.abs() > 1e6) {
                        return Err(LivePhysicsError::InvalidIntent);
                    }
                }
                controls.push(intent);
                continue;
            }
            if kind == Some("WalkSpeed") {
                let valid = intent["instance_id"].as_str() == Some(humanoid.as_str())
                    && intent["player_id"].as_str() == Some(player_id)
                    && intent["character_id"].as_str() == character.as_deref();
                if !valid { self.rejected_intents += 1; continue; }
                intent["value"].as_f64().filter(|v| v.is_finite() && (0.0..=MAX_WALK_SPEED).contains(v))
                    .ok_or(LivePhysicsError::InvalidIntent)?;
                intent["received_sequence"].as_u64().ok_or(LivePhysicsError::InvalidIntent)?;
                controls.push(intent);
                continue;
            }
            if kind != Some("Move") && kind != Some("Jump") && kind != Some("MoveTo")
                && kind != Some("ChangeState") && kind != Some("SetStateEnabled") {
                continue;
            }
            let receiver = intent
                .get("instance_id")
                .and_then(serde_json::Value::as_str)
                .ok_or(LivePhysicsError::InvalidIntent)?;
            if receiver != humanoid && receiver != player_id {
                self.rejected_intents = self.rejected_intents.saturating_add(1);
                self.last_rejected = Some(serde_json::json!({"kind":kind,"receiver":receiver,
                    "humanoid":humanoid,"player":player_id,"character":character}));
                continue;
            }
            if matches!(kind,Some("Jump" | "ChangeState" | "SetStateEnabled")) {
                if receiver != humanoid { self.rejected_intents+=1; continue; }
                controls.push(intent);
                continue;
            }
            if kind == Some("MoveTo") {
                let part = match intent.get("part_id") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(value) => Some(value.as_str().filter(|id| !id.is_empty() && id.len() <= 1024)
                        .ok_or(LivePhysicsError::InvalidIntent)?.to_owned()),
                };
                self.move_to = Some(MoveToState {
                    pending_rotation: intent["pending_rotation"] == true,
                    climbed: false,
                    target: received_vector_ref(intent.get("vector"))
                        .ok_or(LivePhysicsError::InvalidIntent)?,
                    part,
                    local: None,
                    started_at: now_monotonic,
                    sequence,
                });
                self.intent = MovementIntent {
                    direction: [0.0; 3],
                };
                continue;
            }
            // The VM attaches the Humanoid's facing settings to each Move, so the
            // per-frame ControlModule Move keeps shift lock and AutoRotate current.
            if let Some(facing) = intent.get("facing") {
                if facing["humanoid_id"].as_str() == Some(humanoid.as_str()) {
                    self.facing = prediction_facing::Facing::parse(facing)?;
                }
            }
            let relative_to_camera = intent
                .get("relative_to_camera")
                .and_then(serde_json::Value::as_bool)
                .ok_or(LivePhysicsError::InvalidIntent)?;
            let direction = received_vector_ref(intent.get("vector"))
                .ok_or(LivePhysicsError::InvalidIntent)?;
            // The default ControlModule calls Move(zero) every frame while
            // there is no input. As in Roblox, only real movement input
            // cancels a MoveTo; a zero Move leaves it walking.
            if self.move_to.is_some() && direction.iter().all(|v| *v == 0.0) {
                continue;
            }
            if self.move_to.take().is_some() {
                *self.resets.entry("move_to_cancelled_by_move").or_default() += 1;
            }
            let direction = if relative_to_camera {
                let mut horizontal = camera_relative_direction(direction, intent.get("camera"))
                    .ok_or(LivePhysicsError::InvalidIntent)?;
                // The camera helper caps X/Z. Scale the vertical stroke
                // by the same divisor so a large 3D input keeps its angle.
                horizontal[1] = direction[1] / direction[0].hypot(direction[2]).max(1.);
                horizontal
            } else {
                direction
            };
            self.camera_relative_intents = self
                .camera_relative_intents
                .saturating_add(u64::from(relative_to_camera));
            self.intent = MovementIntent { direction };
        }
        let char_children = character
            .as_deref()
            .and_then(|id| self.character_children.get(view, id));
        let focus = self.simulator.as_ref().map(|s| s.state.center);
        let recenter = self.collider_memo.terrain_window.is_some_and(|(old,r)| {
            let outside = |p: [f64;3]| (0..3).any(|i| (old[i]-p[i]).abs() > r*0.5);
            focus.is_some_and(outside) || pending_pivots.iter().any(|p| outside(p.position))
        });
        let links_changed = self.cached_colliders.is_some()
            && self.collider_memo.receive_links(view,class_parents,character.as_deref());
        let streamed = self.cached_colliders.is_some() && self.simulator.as_ref().is_some_and(|sim|
            self.collider_memo.streamed_into_path(sim,view,class_parents,character.as_deref()));
        if recenter || links_changed || streamed
            || self.collider_memo.physics_service.as_deref() != view.physics_service_id()
        {
            self.cached_colliders = None;
        }
        let collider_throttle_expired = self.cached_colliders.as_ref().is_none_or(|entry| {
            let age = now_monotonic - entry.built_at;
            !((0.0..COLLIDER_REUSE_SECONDS).contains(&age)
                && (entry.world_node_count == world_node_count
                    || (0.0..COLLIDER_REBUILD_MIN_SECONDS).contains(&age)))
        });
        let cached_ready = self.cached_world.as_ref().is_some_and(|cached| {
            !recenter && !links_changed && !streamed && cached.snapshot_computed && (!cached.colliders_throttled || !collider_throttle_expired)
        });
        let resolved = if cached_ready {
            self.cached_world
                .as_ref()
                .and_then(|cached| cached.snapshot.clone())
        } else {
            let cached_colliders = &mut self.cached_colliders;
            let collider_builds = &mut self.collider_builds;
            let terrain_voxels_received = self.terrain_voxels_received;
            let terrain_floor = &mut self.terrain_floor;
            let collider_memo = &mut self.collider_memo;
            let recent_welds = &mut self.seat_welds;
            let last_received_pose = self.last_received_pose;
            let received_pose_revision = self.received_pose_revision;
            let reliable_revision = self.received_reliable_pose_revision;
            let mut colliders_throttled = false;
            let computed = resolve_snapshot_parts(
                view,
                class_parents,
                player_id,
                user_id,
                client_scope,
                streaming_region_confirmed,
                Some(&humanoid),
                char_children,
                |char_str, root_str, received_center, _, is_server_authority, pose_revision| {
                    let char_key = received_instance_key(char_str).unwrap_or(u64::MAX);
                    let root_key = received_instance_key(root_str).unwrap_or(u64::MAX);
                    let terrain_floor_stale = terrain_voxels_received
                        && terrain_floor.as_ref().is_none_or(
                            |(owner_char, owner_root, _, origin_center)| {
                                owner_char != char_str
                                    || owner_root != root_str
                                    || (last_received_pose.is_none()
                                        && *origin_center != received_center)
                            },
                        );
                    let pose_changed = terrain_floor_stale
                        || match last_received_pose {
                            None => cached_colliders.as_ref().is_none_or(|entry| {
                                entry.character_id != char_key
                                    || entry.root_part_id != root_key
                                    || entry.received_center != received_center
                            }),
                            Some((prev_center, _, prev_rev)) => {
                                !is_server_authority
                                    && (prev_center, prev_rev) != (received_center, received_pose_revision)
                            }
                        };
                    if !pose_changed {
                        if let Some(shared) = player_shared_id.as_ref() {
                            if let Some(entry) = cached_colliders.as_ref().filter(|entry| {
                                let age = now_monotonic - entry.built_at;
                                entry.world_generation == client_scope
                                    && (entry.world_sequence == view.sequence()
                                        || ((0.0..COLLIDER_REUSE_SECONDS).contains(&age)
                                            && (entry.world_node_count == world_node_count
                                                || (0.0..COLLIDER_REBUILD_MIN_SECONDS).contains(&age))))
                                    && entry.class_parents_hash == parents_hash
                                    && entry.character_id == char_key
                                    && entry.root_part_id == root_key
                                    && Arc::ptr_eq(&entry.player_shared_id, shared)
                            }) {
                                if entry.world_sequence != view.sequence() {
                                    colliders_throttled = true;
                                }
                                return (Arc::clone(&entry.surfaces), entry.server_owner_id);
                            }
                        }
                    }
                    let terrain_top = terrain_voxels_received
                        .then(|| {
                            if !pose_changed {
                                if let Some((owner_char, owner_root, top, _)) =
                                    terrain_floor.as_ref()
                                {
                                    if owner_char == char_str && owner_root == root_str {
                                        return Some(*top);
                                    }
                                }
                            }
                            let top = (received_center[1] - 3.5).min(256.);
                            *terrain_floor = Some((
                                char_str.to_owned(),
                                root_str.to_owned(),
                                top,
                                received_center,
                            ));
                            Some(top)
                        })
                        .flatten();
                    let revision = pose_revision.max(if is_server_authority { reliable_revision } else { received_pose_revision });
                    let binding = OwnBinding { world_generation:client_scope, user_id,
                        character_id:char_key, root_part_id:root_key };
                    let center = pending_pivots.iter().rev().find(|p| p.binding == binding
                        && (revision..=view.sequence()).contains(&p.received_sequence))
                        .map(|p| p.position).unwrap_or_else(|| if pose_changed {
                            received_center
                        } else { focus.unwrap_or(received_center) });
                    let (vec_surfaces, server_owner_id) = received_surfaces_near(
                        view,
                        class_parents,
                        Some(char_str),
                        Some(root_str),
                        terrain_top,
                        collider_memo,
                        Some(center),
                    );
                    *collider_builds = collider_builds.saturating_add(1);
                    // The snapshot now covers every creation up to this tick.
                    recent_welds.clear();
                    let surfaces = collider_memo.finish_world(vec_surfaces);
                    if let Some(shared) = player_shared_id.clone() {
                        *cached_colliders = Some(CachedColliderSet {
                            world_generation: client_scope,
                            world_sequence: view.sequence(),
                            world_node_count,
                            class_parents_hash: parents_hash,
                            character_id: char_key,
                            root_part_id: root_key,
                            received_center,
                            player_shared_id: shared,
                            surfaces: Arc::clone(&surfaces),
                            server_owner_id,
                            built_at: now_monotonic,
                        });
                    } else {
                        *cached_colliders = None;
                    }
                    (surfaces, server_owner_id)
                },
            );
            if let Some(cached) = self.cached_world.as_mut() {
                cached.colliders_throttled = colliders_throttled;
                cached.snapshot_computed = true;
                cached.snapshot = computed.clone();
            }
            computed
        };
        // WalkSpeed belongs to the Humanoid, not to the transient root
        // simulator. Compare the property revision even for equal values.
        let observed_speed = resolved.as_ref().map(|s| (s.walk_speed, s.walk_speed_revision))
            .or_else(|| {
                let node = view.read_only_node(&humanoid)?;
                let speed = node.property_f64("WalkSpeed")
                    .or_else(|| received::property(view, &humanoid, "WalkSpeed")?.as_f64())?;
                Some((speed, node.metadata_u64("property_revisions", "WalkSpeed").unwrap_or(0)))
            });
        if self.last_received_walk_speed != observed_speed {
            self.walk_speed_override = None;
            self.last_received_walk_speed = observed_speed;
        }
        let Some(mut snapshot) = resolved else {
            self.expire_walk(now_monotonic);
            self.remember_state_settings(&controls)?;
            self.simulator = None;
            self.frame = None;
            self.last_received_pose = None;
            self.last_received_velocity = None;
            self.received_pose_revision = 0;
            self.received_reliable_pose_revision = 0;
            if let Some(cached) = self.cached_world.as_mut() {
                cached.received_pose_revision = 0;
            }
            self.received_velocity_revision = 0;
            self.received_reliable_pose = false;
            self.intent = MovementIntent { direction: [0.; 3] };
            self.received_state_dirty = true;
            self.last_reason = "waiting_for_received_physics_properties";
            *self.resets.entry("no_physics_properties").or_default() += 1;
            self.release_colliders_while_bodiless(now_monotonic);
            self.deferred_pivot = pending_pivots.into_iter().rev().find(|p| p.can_wait(view, self.last_simulated_binding));
            self.accept_gravity_without_body(view, intents, client_scope)?;
            return Ok(None);
        };
        snapshot.evidence.streaming_region_confirmed = streaming_region_confirmed;
        self.bodiless_since = None;
        if !Arc::ptr_eq(&self.geometry, &snapshot.surfaces) {
            self.geometry = Arc::clone(&snapshot.surfaces);
        }
        if !snapshot.evidence.eligible() {
            self.expire_walk(now_monotonic);
            self.remember_state_settings(&controls)?;
            self.refused_evidence = Some(snapshot.evidence);
            *self.resets.entry("ineligible").or_default() += 1;
            let had_pose = self.last_received_pose.take().is_some();
            self.simulator = None;
            self.frame = None;
            self.last_received_velocity = None;
            self.received_pose_revision = 0;
            self.received_reliable_pose_revision = 0;
            if let Some(cached) = self.cached_world.as_mut() {
                cached.received_pose_revision = 0;
                if had_pose {
                    cached.snapshot_computed = false;
                    cached.snapshot = None;
                }
            }
            self.received_velocity_revision = 0;
            self.received_reliable_pose = false;
            self.intent = MovementIntent { direction: [0.; 3] };
            self.received_state_dirty = true;
            self.last_reason = if snapshot.evidence.anchored.is_none() {
                "anchored_unknown"
            } else if snapshot.evidence.anchored.is_some_and(|v| v.value) {
                "anchored"
            } else if !snapshot
                .evidence
                .ownership_granted
                .is_some_and(|flag| flag.value)
            {
                "not_owned_by_this_session"
            } else if !snapshot.evidence.assembly_root_confirmed {
                "assembly_root_unknown"
            } else if !streaming_region_confirmed {
                "waiting_for_streaming_region"
            } else {
                "received_authority_incomplete"
            };
            self.deferred_pivot = pending_pivots.into_iter().rev().find(|p| p.binding == snapshot.evidence.binding
                && p.can_wait(view, self.last_simulated_binding));
            self.accept_gravity_without_body(view, intents, client_scope)?;
            return Ok(None);
        }
        self.last_simulated_binding = Some(snapshot.evidence.binding);
        let root_key = snapshot.root_id.as_str();
        let workspace = snapshot.workspace_id.as_str();
        let local_gravity = self.gravity_setting.effective(view, workspace, client_scope);
        let received_rotation = snapshot.received_rotation;
        let mut received_pose = (snapshot.received_center, received_rotation, self.received_pose_revision);
        let mut received_velocity = (snapshot.body.velocity, self.received_velocity_revision);
        // Position-only corrections retain the simulated heading. Conversely,
        // an explicit repeat of the old axes can correct a local turn.
        let reset_rotation = self.last_received_pose.is_none_or(|(_, axes, _)| axes != received_rotation)
            || self.last_rotation_revision != snapshot.rotation_revision
            || self.simulator.as_ref().is_none_or(|s| s.binding() != snapshot.evidence.binding);
        let server_authority = snapshot.evidence.server_authority();
        if server_authority != self.server_authority {
            self.rewind.reset();
            self.server_authority = server_authority;
        }
        // Server authority: a received pose is the server's state at its
        // step, reconciled by `rewind` instead of replacing the prediction.
        let received_reliable_pose = std::mem::take(&mut self.received_reliable_pose);
        let mut server_pose = None;
        let rebuilding = self.simulator.as_ref().is_none_or(|s| s.binding() != snapshot.evidence.binding);
        let mut reliable_server_pose = false;
        let mut created_simulator = false;
        match self.simulator.as_mut() {
            Some(simulator) if server_authority && simulator.binding() == snapshot.evidence.binding => {
                if self.last_received_pose != Some(received_pose)
                    && snapshot.revision > simulator.received_revision()
                {
                    let isr_step = self.received_pose_step.take().flatten();
                    let reliable_cframe = (received_reliable_pose
                        && !snapshot.cframe_won
                        && self.rewind.accepts_replication_pose())
                    .then(|| {
                        view.read_only_node(root_key).and_then(|node| {
                            read_node_cframe(&node).map(|(center, rotation)| {
                                (
                                    center,
                                    rotation,
                                    read_node_assembly_linear_velocity(&node).unwrap_or([0.0; 3]),
                                )
                            })
                        })
                    })
                    .flatten();
                    let (pose, reliable) = if received_reliable_pose && snapshot.cframe_won {
                        (
                            prediction_rewind::ServerPose {
                                step: None,
                                center: snapshot.received_center,
                                velocity: snapshot.body.velocity,
                                rotation: received_rotation,
                            },
                            true,
                        )
                    } else if let Some((center, rotation, velocity)) = reliable_cframe {
                        (
                            prediction_rewind::ServerPose {
                                step: None,
                                center,
                                velocity,
                                rotation,
                            },
                            true,
                        )
                    } else {
                        (
                            prediction_rewind::ServerPose {
                                step: isr_step,
                                center: snapshot.received_center,
                                velocity: snapshot.body.velocity,
                                rotation: received_rotation,
                            },
                            false,
                        )
                    };
                    server_pose = Some(pose);
                    reliable_server_pose = reliable;
                    simulator.received_revision = snapshot.revision;
                }
                simulator.gravity = snapshot.gravity;
                simulator.stepper.gravity = snapshot.gravity;
                simulator.walk_speed = snapshot.walk_speed;
                simulator.set_surfaces(Arc::clone(&snapshot.surfaces));
                simulator.state.half_size = snapshot.body.half_size;
            }
            Some(simulator) if simulator.binding() == snapshot.evidence.binding => {
                // A turn without a position receipt must not rewind the
                // character to the last observed center. Apply axes below.
                if self.last_received_pose.is_none_or(|(center, _, revision)|
                    center != received_pose.0 || revision != received_pose.2)
                    && snapshot.revision > simulator.received_revision()
                {
                    *self.resets.entry("reconciled").or_default() += 1;
                    simulator.reconcile_received_arc(
                        snapshot.evidence,
                        snapshot.revision,
                        now_monotonic,
                        snapshot.body,
                        snapshot.gravity,
                        snapshot.walk_speed,
                        Arc::clone(&snapshot.surfaces),
                    )?;
                } else {
                    // An unrelated world update is not a correction to this root.
                    simulator.gravity = snapshot.gravity;
                    simulator.stepper.gravity = snapshot.gravity;
                    simulator.walk_speed = snapshot.walk_speed;
                    simulator.set_surfaces(Arc::clone(&snapshot.surfaces));
                    simulator.state.half_size = snapshot.body.half_size;
                    if self.last_received_velocity != Some(received_velocity) {
                        // A velocity-only receipt must not teleport the body to
                        // the last separately received position.
                        simulator.state.velocity = snapshot.body.velocity;
                        simulator.launch_drift = [0.; 2];
                        simulator.velocity_pending = true;
                        if simulator.state.velocity[1] > 0. {
                            simulator.state.grounded = false;
                        }
                    }
                }
            }
            _ => {
                *self.resets.entry(if self.simulator.is_some() { "rebound" } else { "created" }).or_default() += 1;
                self.simulator = Some(LivePhysicsSimulator::from_received_arc(
                    snapshot.evidence,
                    snapshot.revision,
                    now_monotonic,
                    snapshot.body,
                    snapshot.gravity,
                    snapshot.walk_speed,
                    Arc::clone(&snapshot.surfaces),
                )?);
                self.received_state_dirty = true;
                self.received_pose_revision = 0;
                self.received_reliable_pose_revision = 0;
                if let Some(cached) = self.cached_world.as_mut() {
                    cached.received_pose_revision = 0;
                }
                self.received_velocity_revision = 0;
                received_pose.2 = 0;
                received_velocity.1 = 0;
                self.rewind.reset();
                self.received_pose_step = None;
                created_simulator = true;
                if server_authority {
                    server_pose = Some(prediction_rewind::ServerPose {
                        step: None,
                        center: snapshot.received_center,
                        velocity: snapshot.body.velocity,
                        rotation: received_rotation,
                    });
                    reliable_server_pose = true;
                }
            }
        }
        self.last_received_pose = Some(received_pose);
        self.last_rotation_revision = snapshot.rotation_revision;
        self.last_received_velocity = Some(received_velocity);
        let simulator = self.simulator.as_mut().unwrap();
        simulator.streamed_water = water.cloned();
        self.collider_memo.refresh_floors(view, simulator);
        if !self.collider_memo.floor_motion.is_empty()
            && !Arc::ptr_eq(&simulator.floor_motion, &self.collider_memo.floor_motion)
        {
            simulator.floor_motion = Arc::clone(&self.collider_memo.floor_motion);
        }
        simulator.motion.state_enabled = self.enabled_states;
        // Rebuilding a body is not a Humanoid transition. Keep the last
        // accepted state if the constructor's default cannot be entered.
        if rebuilding && !simulator.motion.allows_state(simulator.motion.state) {
            if let Some(&(_, prior, _)) = self.state_log.back() {
                if simulator.motion.allows_state(prior) {
                    simulator.motion.state = prior;
                }
            }
        }
        simulator.set_humanoid_shape(snapshot.leg_height, snapshot.max_slope_angle);
        if let Some(speed) = self.walk_speed_override { simulator.walk_speed = speed; }
        if let Some(gravity) = local_gravity {
            simulator.gravity = gravity;
            simulator.stepper.gravity = gravity;
        }
        if reset_rotation && !server_authority { if let Some(rotation)=received_rotation { simulator.rotation=rotation; } }
        let effective_pose_revision = if server_authority {
            snapshot
                .pose_revision
                .max(self.received_reliable_pose_revision)
        } else {
            snapshot
                .pose_revision
                .max(self.received_pose_revision)
        };
        let mut pivoted = false;
        let mut chosen = None;
        for pivot in pending_pivots {
            if pivot.binding == snapshot.evidence.binding && pivot.received_sequence >= effective_pose_revision && pivot.received_sequence <= view.sequence() {
                chosen = Some(pivot);
            } else {
                self.rejected_intents += 1;
            }
        }
        if let Some(pivot) = chosen {
            if pivot.binding == snapshot.evidence.binding {
                simulator.apply_pivot(pivot.position, pivot.rotation, now_monotonic)?;
                self.accepted_pivots+=1;
                pivoted = true;
                // A later MoveTo in the same batch belongs to the new pose.
                if self.move_to.as_ref().is_some_and(|target| target.sequence < pivot.sequence) {
                    self.move_to = None;
                    self.intent = MovementIntent { direction: [0.; 3] };
                }
            } else { self.rejected_intents+=1; }
        }
        if self.received_state_dirty {
            let value = view.get_property(&humanoid, "HumanoidStateType");
            let state = value
                .as_ref()
                .and_then(|v| v.as_i64().or_else(|| v["$enum"]["value"].as_i64()));
            if let Some(code) = state.and_then(|s| u64::try_from(s).ok()) {
                simulator.apply_humanoid_state(code);
            } else {
                simulator.free_motion = false;
                simulator.flying = false;
                simulator.active_state = None;
            }
            self.received_state_dirty = false;
        }
        // Resolve the mount before input: a moving vehicle can receive a
        // new pose on the very tick its passenger asks to jump.
        let welds = self.seat_welds.iter().rev().map(String::as_str)
            .chain(self.seat_weld.as_deref())
            .chain(self.collider_memo.seat_welds.iter().rev().map(AsRef::as_ref));
        let mut pose = seat_pose(view, welds, root_key, self.released_seat_weld.as_deref(),
            class_parents, &mut self.seat_rig, |seat| {
                ColliderMemo::seat_base(&mut self.collider_memo.welds, &mut self.collider_memo.seat_mount,
                    &mut self.collider_memo.seat_center, view, class_parents, seat)
            });
        for control in controls {
            match control["kind"].as_str() {
                Some("Gravity") => {
                    match self.gravity_setting.apply(view, control, client_scope, Some(workspace))? {
                        Some(gravity) => {
                            simulator.gravity = gravity;
                            simulator.stepper.gravity = gravity;
                        }
                        None => self.rejected_intents += 1,
                    }
                }
                Some("WalkSpeed") => {
                    let Some(speed) = current_walk_speed_write(control, self.last_received_walk_speed, view.sequence()) else {
                        self.rejected_intents += 1;
                        continue;
                    };
                    simulator.walk_speed = speed;
                    self.walk_speed_override = Some(speed);
                    self.accepted_walk_speed_writes += 1;
                }
                Some("AssemblyLinearVelocity") => {
                    if control["root_id"].as_str()!=Some(root_key) { self.rejected_intents+=1;continue; }
                    simulator.state.velocity=received_vector_ref(control.get("vector")).ok_or(LivePhysicsError::InvalidIntent)?;
                    simulator.launch_drift = [0.; 2];
                    simulator.velocity_pending=true;
                    if simulator.state.velocity[1]>0. {simulator.state.grounded=false;}
                    self.accepted_velocities+=1;
                }
                Some("BodyMoverVelocity") => {
                    if control["root_id"].as_str() != Some(root_key) {
                        self.rejected_intents += 1;
                        continue;
                    }
                    let raw = control
                        .get("velocity")
                        .or_else(|| control.get("vector"))
                        .ok_or(LivePhysicsError::InvalidIntent)?;
                    if raw.is_null() {
                        simulator.release_mover(self.intent.direction)?;
                    } else {
                        let v =
                            received_vector_ref(Some(raw)).ok_or(LivePhysicsError::InvalidIntent)?;
                        simulator.set_limited_mover(Some(v), mover_axes(control)?, mover_limit(control)?)?;
                    }
                    simulator.vertical_accel = control["vertical_accel"].as_f64().unwrap_or_default();
                    simulator.motor_spin = motor_spin(control)?;
                    simulator.motor_cost = motor_cost(control)?;
                    simulator.motor_group = motor_group(control)?;
                    simulator.reactions.clear();
                    simulator.motor_elapsed = 0.;
                    self.accepted_velocities += 1;
                }
                Some("SetStateEnabled") => {
                    self.enabled_states = updated_state_mask(self.enabled_states, control)?;
                    simulator.motion.state_enabled = self.enabled_states;
                    if !simulator.motion.allows_state(humanoid_motion::JUMPING) {
                        self.jump_hold = None;
                    }
                }
                Some("ChangeState") => {
                    let state = control["state_value"]
                        .as_u64()
                        .filter(|v| *v <= 18)
                        .ok_or(LivePhysicsError::InvalidIntent)?;
                    let name = humanoid_state_name(state).ok_or(LivePhysicsError::InvalidIntent)?;
                    if control["state"].as_str() != Some(name) {
                        return Err(LivePhysicsError::InvalidIntent);
                    }
                    let mask = 1u32 << state;
                    if simulator.motion.state_enabled & mask != 0 {
                        simulator.apply_humanoid_state(state);
                        if state == 3
                            && simulator.vertical_free()
                            && simulator.state.velocity[1] <= 0.0
                        {
                            let _ = simulator.apply_jump(50.0);
                        }
                        self.accepted_state_changes += 1;
                    } else {
                        self.rejected_intents += 1;
                    }
                }
                Some("Jump") => {
                    if !simulator.motion.allows_state(humanoid_motion::JUMPING) {
                        self.rejected_jumps += 1;
                        continue;
                    }
                    let empty=serde_json::json!({});
                    let settings=control.get("jump_settings").unwrap_or(&empty);
                    let accepted=match jump_speed(settings,simulator.gravity) {
                        // Server authority: the jump is part of this tick's
                        // input and happens at its step (`rewind`).
                        Some(speed) if speed>0. && !simulator.free_motion && server_authority => {
                            self.jump_hold=Some((speed, JUMP_HOLD_TICKS)); true
                        }
                        Some(speed) if speed>0. && pose.is_some() => {
                            // Jumping out of a seat (Roblox: the Seated state
                            // jumps, the client breaks its SeatWeld at once).
                            let (position, rotation, velocity, _, weld) = pose.take().unwrap();
                            self.released_seat_weld = Some(weld);
                            simulator.state.center = position;
                            simulator.rotation = rotation;
                            simulator.state.velocity = velocity;
                            self.jumped_off_seat = true;
                            // Up from the seat: no longer sitting, until the
                            // VM's next facing says otherwise.
                            self.facing.sit = false;
                            if self.facing.state == Some(humanoid_motion::SEATED) {
                                self.facing.state = None;
                            }
                            simulator.facing = self.facing;
                            simulator.jump_off_seat(speed);
                            true
                        }
                        Some(speed) if speed>0. && !simulator.free_motion => simulator.apply_jump(speed)?,
                        _=>false,
                    };
                    if accepted {self.accepted_jumps+=1;} else {
                        self.rejected_jumps+=1;
                    }
                }
                _=>unreachable!(),
            }
        }
        simulator.facing = self.facing;
        let expired = self.move_to.as_ref().is_some_and(|t| now_monotonic >= t.started_at + 8.);
        let server_cutoff = if server_authority && expired && !pivoted {
            self.input_target.and_then(|(step, _)| self.rewind.pending_walk_deadline(step))
        } else {
            None
        };
        let mut server_arrival = None;
        let mut walk_window = None;
        let mut walk_goal = None;
        if let Some(target) = self.move_to.as_mut().filter(|target| {
            let deadline = target.started_at + 8.;
            !expired || server_cutoff.is_some() || (!server_authority && !pivoted && simulator.last_frame_at.is_some_and(|last|
                last.max(now_monotonic - MAX_DELTA_SECONDS) < deadline))
        }) {
            if let Some(goal) = target.resolve(view, class_parents, workspace) {
                walk_goal = Some((target.sequence, goal));
                let position = simulator.position();
                let direction = [
                    goal[0] - position[0],
                    0.0,
                    goal[2] - position[2],
                ];
                let distance = direction[0].hypot(direction[2]);
                let pending = distance > 1.0 || (WalkSample {
                    position, grounded: simulator.state.grounded, state: simulator.motion.state,
                }).height_pending(goal[1], simulator.state.half_size[1], target.climbed);
                if pose.is_none() && (pending || !server_authority || simulator.has_water()) {
                    walk_window = Some(WalkWindow {
                        goal, deadline: target.started_at + 8., at_deadline: None,
                    });
                }
                self.intent = MovementIntent {
                    direction: if !pending || pose.is_some() { [0.; 3] } else { direction },
                };
            } else {
                // A streamed-out target has no observed goal. Stop steering until
                // its pose returns or the original MoveTo deadline expires.
                self.intent = MovementIntent { direction: [0.; 3] };
            }
        } else if self.move_to.is_some() {
            self.intent = MovementIntent { direction: [0.; 3] };
        }
        let started_climbing = simulator.motion.state == humanoid_motion::CLIMBING;
        let mut frame = if server_authority {
            let tick_seconds = self.last_tick_at.map_or(0.0, |last| now_monotonic - last);
            self.last_tick_at = Some(now_monotonic);
            let jump = self.jump_hold.map(|(speed, _)| speed);
            let mut on_teleport = |confirmed_center: [f64; 3], sim: &mut LivePhysicsSimulator| {
                let terrain_top = self.terrain_voxels_received.then(|| {
                    let top = (confirmed_center[1] - 3.5).min(256.);
                    if let Some(character_id) = character.as_deref() {
                        self.terrain_floor = Some((
                            character_id.to_owned(),
                            snapshot.root_id.clone(),
                            top,
                            confirmed_center,
                        ));
                    }
                    top
                });
                let (vec_surfaces, server_owner_id) = received_surfaces_near(
                    view,
                    class_parents,
                    character.as_deref(),
                    Some(snapshot.root_id.as_str()),
                    terrain_top,
                    &mut self.collider_memo,
                    Some(confirmed_center),
                );
                self.collider_builds = self.collider_builds.saturating_add(1);
                let surfaces = self.collider_memo.finish_world(vec_surfaces);
                if let Some(shared) = player_shared_id.clone() {
                    let char_key = character
                        .as_deref()
                        .and_then(received_instance_key)
                        .unwrap_or(u64::MAX);
                    let root_key_id =
                        received_instance_key(snapshot.root_id.as_str()).unwrap_or(u64::MAX);
                    self.cached_colliders = Some(CachedColliderSet {
                        world_generation: client_scope,
                        world_sequence: view.sequence(),
                        world_node_count,
                        class_parents_hash: parents_hash,
                        character_id: char_key,
                        root_part_id: root_key_id,
                        received_center: confirmed_center,
                        player_shared_id: shared,
                        surfaces: Arc::clone(&surfaces),
                        server_owner_id,
                        built_at: now_monotonic,
                    });
                } else {
                    self.cached_colliders = None;
                }
                self.geometry = Arc::clone(&surfaces);
                self.cached_world = None;
                sim.set_surfaces(surfaces);
            };
            match self.input_target {
                Some((target, tick)) => {
                    // A held input covers the gap up to this tick. The new
                    // input must not restart it beyond the deadline.
                    if expired && server_cutoff != Some(target) {
                        self.intent = MovementIntent { direction: [0.; 3] };
                    }
                    self.rewind.record_input(tick, target, prediction_rewind::StepInput {
                        direction: self.intent.direction,
                        jump,
                    });
                    if let (Some((_, goal)), Some(window)) = (walk_goal, &walk_window) {
                        if !expired || server_cutoff == Some(target) {
                            let steps = ((window.deadline - now_monotonic + 1e-12)
                                / simulator.stepper.step_seconds).floor() as u32;
                            self.rewind.record_walk_goal(goal, target.wrapping_add(steps));
                        }
                    }
                    if let (Some(speed), Some((position, rotation, velocity, _, _))) = (jump, &pose) {
                        self.rewind.record_seat_launch(prediction_rewind::SeatLaunch {
                            position: *position, rotation: *rotation, velocity: *velocity, speed,
                        });
                    }
                    let steps = self.rewind.advance_with_context(
                        simulator,
                        target,
                        server_pose,
                        tick_seconds,
                        created_simulator,
                        reliable_server_pose,
                        &mut on_teleport,
                    )?;
                    if let Some(cutoff) = server_cutoff {
                        server_arrival = self.rewind.walk_sample_at(cutoff);
                        if server_arrival.is_none() { walk_goal = None; }
                    }
                    if self.rewind.jumped {
                        if let Some((_, _, _, _, weld)) = pose.take() {
                            self.released_seat_weld = Some(weld);
                            self.jumped_off_seat = true;
                            self.facing.sit = false;
                            if self.facing.state == Some(humanoid_motion::SEATED) {
                                self.facing.state = None;
                            }
                            simulator.facing = self.facing;
                        }
                    }
                    self.jump_hold = match self.jump_hold {
                        _ if self.rewind.jumped => None,
                        Some((speed, ticks)) if ticks > 1 => Some((speed, ticks - 1)),
                        _ => None,
                    };
                    let mut frame = simulator.current_frame();
                    let offset = self.rewind.visual_offset();
                    for (axis, value) in frame.position.iter_mut().enumerate() {
                        *value += offset[axis];
                    }
                    frame.fixed_steps = steps;
                    frame.simulated_seconds = steps as f64 * simulator.stepper.step_seconds;
                    frame
                }
                None => {
                    // No server step yet (no input is sent before one): show
                    // the server's pose, refreshing terrain/colliders if a
                    // reliable teleport or jump arrives during early startup.
                    if let Some(pose) = server_pose {
                        if pose.is_valid() {
                            let before = simulator.state.center;
                            let dx = before[0] - pose.center[0];
                            let dy = before[1] - pose.center[1];
                            let dz = before[2] - pose.center[2];
                            let jumped = (dx * dx + dy * dy + dz * dz).sqrt()
                                > prediction_rewind::SUSPECT_DISTANCE;
                            simulator.state.center = pose.center;
                            simulator.state.velocity = pose.velocity;
                            if let Some(rotation) = pose.rotation {
                                simulator.rotation = rotation;
                            }
                            if !created_simulator && (reliable_server_pose || jumped) {
                                simulator.state.grounded = false;
                                on_teleport(pose.center, simulator);
                            }
                        } else {
                            self.rewind.reject_pose();
                        }
                    }
                    simulator.current_frame()
                }
            }
        } else {
            simulator.advance_with_policy(now_monotonic, self.intent, true, walk_window.as_mut())?
        };
        // Seated: the server's SeatWeld holds the root to the seat (Roblox
        // welds the occupant's root to it); the Humanoid neither walks nor
        // falls until the weld goes (a jump, Sit = false or the server).
        match pose {
            Some((position, rotation, velocity, seat, weld)) => {
                if self.seated_on.as_deref() != Some(seat.as_str()) {
                    *self.resets.entry("seated").or_default() += 1;
                    self.seated_on = Some(seat);
                }
                self.seat_weld = Some(weld);
                simulator.apply_humanoid_state(13);
                simulator.motion.set_state(humanoid_motion::SEATED);
                simulator.running_base = [0.; 2];
                simulator.exit_base = [0.; 2];
                simulator.launch_drift = [0.; 2];
                simulator.state.center = position;
                simulator.state.velocity = velocity;
                simulator.state.grounded = true;
                simulator.rotation = rotation;
                simulator.sync_motion_from_body();
                frame.position = position;
                frame.rotation = rotation;
                frame.velocity = velocity;
                frame.grounded = true;
                // A MoveTo stays pending while seated: it times out after its
                // 8 s (MoveToFinished(false)) unless the Humanoid gets up and
                // walks there first.
                self.intent = MovementIntent { direction: [0.0; 3] };
            }
            None if self.seated_on.take().is_some() => {
                self.seat_rig = None;
                self.seat_weld = None;
                // Out of the seat: the controller takes the body again from
                // where the seat left it (in the air when it jumped out).
                if !self.jumped_off_seat {
                    simulator.apply_humanoid_state(8);
                    simulator.motion.set_state(humanoid_motion::RUNNING);
                }
            }
            None => {}
        }
        self.jumped_off_seat = false;
        // A ladder can disappear under the climber. Freefall at the height
        // of the landing isn't a dismount, even if the horizontal gap is zero.
        if let Some(target) = self.move_to.as_mut() {
            target.climbed |= started_climbing || simulator.motion.state == humanoid_motion::CLIMBING
                || simulator.motion.transitions().iter().any(|&(s, _)| s == humanoid_motion::CLIMBING);
        }
        // Resolve arrival against the actual post-step root, not the
        // previous frame, an interpolated display pose, or a pre-weld pose.
        if let Some((sequence, goal)) = walk_goal.filter(|_| self.seated_on.is_none()) {
            let sample = server_arrival.or_else(|| walk_window.and_then(|window| window.at_deadline))
                .unwrap_or_else(|| WalkSample {
                    position: simulator.position(), grounded: simulator.state.grounded, state: simulator.motion.state,
                });
            let position = sample.position;
            let horizontal = (goal[0] - position[0]).hypot(goal[2] - position[2]);
            // A newly received body can have a zero-step first frame.
            // Detect immersion before declaring a vertical goal reached.
            let wet_spawn = frame.fixed_steps == 0 && simulator.has_water()
                && simulator.motion.allows_state(humanoid_motion::SWIMMING)
                && crate::rust_host::frame_phases::local_physics::deep_enough(
                    simulator.motion.water_state(), simulator.immersion(position, simulator.dimensions().root_half));
            let reached = if sample.state == humanoid_motion::SWIMMING || wet_spawn {
                horizontal.hypot(goal[1] - position[1]) <= 1.
            } else {
                horizontal <= 1. && !sample.height_pending(goal[1], simulator.state.half_size[1],
                    self.move_to.as_ref().is_some_and(|t| t.climbed))
            };
            if reached {
                self.move_to = None;
                self.intent = MovementIntent { direction: [0.; 3] };
                self.completed_move_to = self.completed_move_to.saturating_add(1);
                self.move_to_result = Some((sequence, true));
            }
        }
        frame.pivoted = pivoted;
        self.fixed_steps = self.fixed_steps.saturating_add(frame.fixed_steps as u64);
        self.simulated_seconds += frame.simulated_seconds;
        self.dropped_seconds += frame.dropped_seconds;
        self.ground_contacts = self
            .ground_contacts
            .saturating_add(frame.ground_contacts as u64);
        self.last_reason = "active";
        let mut transitions: Vec<_> = simulator.motion.drain_transitions().collect();
        if server_authority {
            // Rewind already discarded historical transitions. Preserve
            // new substeps, then fill gaps for direct state corrections.
            let now = simulator.humanoid_state();
            let mut last = self.state_log.back().map(|(_, state, _)| *state);
            if self.seated_on.is_some() {
                // The seat weld overrides the entire simulated path.
                transitions.clear();
            }
            transitions.retain(|&(state, _)| {
                let changed = last != Some(state);
                last = Some(state);
                changed
            });
            if transitions.is_empty() && self.rewind.jumped
                && !matches!(last, Some(humanoid_motion::JUMPING | humanoid_motion::FREEFALL)) {
                transitions.push((humanoid_motion::JUMPING, 0.));
                last = Some(humanoid_motion::JUMPING);
            }
            if last != Some(now) {
                if now == humanoid_motion::RUNNING
                    && simulator.motion.allows_state(humanoid_motion::LANDED)
                    && matches!(last, Some(humanoid_motion::FREEFALL | humanoid_motion::JUMPING))
                {
                    transitions.push((humanoid_motion::LANDED, 0.));
                }
                transitions.push((now, simulator.gait_speed() as f32));
            }
        }
        frame.humanoid_state = simulator.humanoid_state();
        frame.passed_state = transitions.iter().rev().map(|&(state, _)| state)
            .find(|state| matches!(*state, humanoid_motion::JUMPING | humanoid_motion::LANDED))
            .filter(|state| *state != frame.humanoid_state);
        for (state, speed) in transitions {
            self.state_sequence += 1;
            if self.state_log.len() >= STATE_LOG_LEN {
                self.state_log.pop_front();
            }
            self.state_log.push_back((self.state_sequence, state, speed));
        }
        self.frame = Some(frame);
        self.expire_walk(now_monotonic);
        Ok(self.frame)
    }

    fn expire_walk(&mut self, now: f64) {
        if let Some(target) = self.move_to.as_ref().filter(|t| now >= t.started_at + 8.) {
            self.move_to_result = Some((target.sequence, false));
            self.move_to_expired_this_tick = true;
            self.expired_move_to = self.expired_move_to.saturating_add(1);
            self.move_to = None;
            self.intent = MovementIntent { direction: [0.; 3] };
        }
    }

    fn remember_state_settings(&mut self, controls: &[&serde_json::Value]) -> Result<(), LivePhysicsError> {
        for control in controls {
            if control["kind"] == "SetStateEnabled" {
                self.enabled_states = updated_state_mask(self.enabled_states, control)?;
            } else if control["kind"] == "WalkSpeed" {
                if let Some(speed) = current_walk_speed_write(control, self.last_received_walk_speed, self.observed_world_revision) {
                    self.walk_speed_override = Some(speed);
                    self.accepted_walk_speed_writes += 1;
                } else {
                    self.rejected_intents += 1;
                }
            }
        }
        self.jump_hold = None;
        Ok(())
    }

    fn accept_gravity_without_body(&mut self, view: &WorldView,
        intents: &[serde_json::Value], scope: u64) -> Result<(), LivePhysicsError> {
        for intent in intents.iter().filter(|intent| intent["kind"] == "Gravity") {
            if self.gravity_setting.apply(view, intent, scope, None)?.is_none() {
                self.rejected_intents += 1;
            }
        }
        Ok(())
    }

    pub fn feedback(&self) -> Option<serde_json::Value> {
        let humanoid = self.humanoid.as_ref()?;
        let Some(frame) = self.frame else {
            if !self.move_to_expired_this_tick { return None; }
            let (sequence, reached) = self.move_to_result?;
            return Some(serde_json::json!({
                "humanoid_id":humanoid,
                "move_to_result":{"sequence":sequence,"reached":reached}
            }));
        };
        let root = format!(
            "{}:{}",
            frame.binding.root_part_id >> 32,
            frame.binding.root_part_id as u32
        );
        let code = self.simulator.as_ref().map_or(humanoid_motion::RUNNING, |s| s.humanoid_state());
        let (state_name, state_val) = (
            humanoid_state_name(u64::from(code)).unwrap_or("Running"),
            i32::from(code),
        );
        let [base_x, base_z] = self.simulator.as_ref()
            .filter(|sim| frame.grounded && sim.motion.floor.is_some())
            .map_or([0.; 2], |sim| sim.running_base);
        let floor_material = if !frame.grounded || self.seated_on.is_some() {
            1792
        } else {
            self.simulator.as_ref().and_then(|sim| {
                let floor = sim.motion.floor?;
                let index = floor.collider as usize;
                if let Some(grid) = sim.surfaces.floor_grids.iter().find(|g| g.range.contains(&index)) {
                    let support = sim.surfaces.collider(floor.collider);
                    let point = floor.support_point(sim.state.center,sim.dimensions().root_half);
                    return Some(grid.at(point, support.minimum, support.maximum));
                }
                self.collider_memo.floor_materials.get(index).copied()
            }).filter(|&code| crate::rust_host::enums::catalog_name("Material", code.into()).is_some())
                .unwrap_or(256)
        };
        let mut feedback = serde_json::json!({
            "humanoid_id":humanoid,
            "floor_material":floor_material,
            "state":{"name":state_name,"value":state_val},
            "state_transitions":self.state_log.iter().map(|&(sequence, state, speed)| {
                if matches!(state, humanoid_motion::SWIMMING | humanoid_motion::CLIMBING) {
                    serde_json::json!([sequence, state, speed])
                } else { serde_json::json!([sequence, state]) }
            }).collect::<Vec<_>>(),
            "running_speed":if self.seated_on.is_some() { 0. } else { (frame.velocity[0]-base_x).hypot(frame.velocity[2]-base_z) },
            "move_input":crate::movement_math::horizontal_input(self.intent.direction),
            "move_sequence":self.cursor,
            "motion":{"root_id":root,"linear_velocity":frame.velocity},
            "engine_poses":{
                "character_id":format!("{}:{}",frame.binding.character_id >> 32,frame.binding.character_id as u32),
                "root_id":root,"frames":[{"id":root,"cframe":{"$cframe":{
                    "position":frame.position,"rotation":frame.rotation}}}]
            }
        });
        if self.server_authority {
            // Received server poses of this root are older than the
            // prediction: the VM keeps showing the predicted pose.
            feedback["hold_pose"] = serde_json::json!(true);
        }
        if let Some((sequence, reached)) = self.move_to_result {
            feedback["move_to_result"] = serde_json::json!({"sequence":sequence,"reached":reached});
        }
        Some(feedback)
    }

    /// The newest predicted root pose, sent or not.
    pub fn last_frame(&self) -> Option<&PredictionFrame> {
        self.frame.as_ref()
    }

    // Use only physical movement from this tick, never a chord between
    // received poses or across a script pivot, seat weld or rewind.
    pub(crate) fn contact_path(&self) -> &[ContactPoint] {
        if self.server_authority || self.seated_on.is_some() { return &[]; }
        let Some(frame) = self.frame.as_ref().filter(|f| !f.pivoted && f.fixed_steps>0) else { return &[] };
        let Some(sim) = self.simulator.as_ref() else { return &[] };
        if sim.contact_path.last().map(|p|p.position) != Some(frame.position) || sim.rotation != frame.rotation { return &[]; }
        &sim.contact_path
    }

    /// The own character is in a `Workspace.AuthorityMode = Server` place:
    /// its prediction is local only (the server simulates it from input).
    pub fn server_authority(&self) -> bool {
        self.server_authority
    }

    /// The send loop stamped tick `tick`'s input frame for server step `step`.
    pub fn input_stamped(&mut self, tick: u64, step: u32) {
        self.rewind.restamp(tick, step);
    }

    pub fn report(&self) -> serde_json::Value {
        let mut report = serde_json::json!({
            "server_authority":self.server_authority,
            "rewind":self.rewind.report(),
            "active":self.simulator.is_some(),
            "status":self.last_reason,
            "fixed_steps":self.fixed_steps,
            "simulated_seconds":self.simulated_seconds,
            "dropped_seconds":self.dropped_seconds,
            "ground_contacts":self.ground_contacts,
            "ground_collider_count":self.geometry.len(),
            "character_header_scans":self.character_children.scans(),
            "collision_model":"oriented_primitive_shapes_humanoid_controller",
            "humanoid_state":self.simulator.as_ref().map(|s| s.humanoid_state()),
            "state_transitions":self.state_sequence,
            "server_acceptance_confirmed":false,
            "movement_cursor":self.cursor,
            "rejected_intents":self.rejected_intents,
            "accepted_pivots":self.accepted_pivots,
            "accepted_velocity_writes":self.accepted_velocities,
            "accepted_state_changes":self.accepted_state_changes,
            "accepted_walk_speed_writes":self.accepted_walk_speed_writes,
            "accepted_gravity_writes":self.gravity_setting.accepted,
            "gravity":self.simulator.as_ref().map(|s|s.gravity),
            "walk_speed":self.simulator.as_ref().map(|s|s.walk_speed),
            "physics_state":self.simulator.as_ref().is_some_and(|s|s.free_motion),
            "flying_state":self.simulator.as_ref().is_some_and(|s|s.flying),
            "mover_velocity":self.simulator.as_ref().and_then(|s|s.mover_velocity),
            "camera_relative_intents":self.camera_relative_intents,
            "accepted_jumps":self.accepted_jumps,
            "rejected_jumps":self.rejected_jumps,
            "completed_move_to":self.completed_move_to,
            "expired_move_to":self.expired_move_to,
            "move_to":self.move_to.as_ref().map(|target| serde_json::json!({
                "target":target.target,"part_id":target.part,"sequence":target.sequence,"started_at":target.started_at
            })),
            "frame":self.frame.map(|frame| serde_json::json!({
                "position":frame.position,"rotation":frame.rotation,"velocity":frame.velocity,"grounded":frame.grounded,
                "based_on_received_revision":frame.based_on_received_revision,
                "server_acceptance_confirmed":frame.server_acceptance_confirmed
            }))
        });
        report["intent_kinds"] = serde_json::json!(self.intent_kinds);
        report["resets"] = serde_json::json!(self.resets);
        report["last_rejected"] = serde_json::json!(self.last_rejected);
        report["refused_evidence"] = serde_json::json!(self.refused_evidence.map(|e| serde_json::json!({
            "anchored":e.anchored.map(|f| f.value),"owner":e.network_owner_scope,
            "server_owner":e.server_owner_id,"client_scope":e.client_scope,
            "granted":e.ownership_granted.map(|f| f.value),"assembly_root":e.assembly_root_confirmed,
            "streaming_region":e.streaming_region_confirmed})));
        report
    }
}

fn current_walk_speed_write(control: &serde_json::Value, received: Option<(f64, u64)>, world_sequence: u64) -> Option<f64> {
    let observed = control["received_sequence"].as_u64()?;
    let (_, revision) = received?;
    control["value"].as_f64().filter(|_| (revision..=world_sequence).contains(&observed))
}

fn updated_state_mask(current: u32, control: &serde_json::Value) -> Result<u32, LivePhysicsError> {
    let state = control["state_value"].as_u64().filter(|v| *v <= 18)
        .ok_or(LivePhysicsError::InvalidIntent)?;
    let name = humanoid_state_name(state).ok_or(LivePhysicsError::InvalidIntent)?;
    if control["state"].as_str() != Some(name) {
        return Err(LivePhysicsError::InvalidIntent);
    }
    let enabled = control["enabled"].as_bool().ok_or(LivePhysicsError::InvalidIntent)?;
    let mask = 1u32 << state;
    Ok(if enabled { current | mask } else { current & !mask })
}

/// Solve the weld in either direction, then undo any root-to-limb
/// transform to place the character root rather than the welded limb.
fn seat_pose<'a>(
    view: &WorldView,
    welds: impl Iterator<Item = &'a str>,
    root: &str,
    released: Option<&str>,
    parents: &HashMap<String, String>,
    rig: &mut Option<Box<crate::character_contacts::CharacterPartsCache>>,
    mut seat_base: impl FnMut(&str) -> Option<SeatBase>,
) -> Option<([f64; 3], [f64; 9], [f64; 3], String, String)> {
    use crate::character_contacts::{inverse, mul, parse_frame};
    for weld in welds {
        if view.class_name(weld) != Some("Weld")
            || !received::name_is(view, weld, "SeatWeld")
            || released == Some(weld)
            || view.get_property(weld, "Enabled").and_then(|v| v.as_bool()) == Some(false)
        {
            continue;
        }
        let part1 = received_reference(view.get_property(weld, "Part1"));
        let part0 = received_reference(view.get_property(weld, "Part0"));
        // Match the host's occupant resolution in either weld order. The
        // offset on the root side is always the one to invert.
        let (seat, part, seat_key, root_key) = match (part0, part1) {
            (Some(a), Some(b)) if view.parent(weld) == Some(a.as_str()) => (a, b, "C0", "C1"),
            (Some(a), Some(b)) if view.parent(weld) == Some(b.as_str()) => (b, a, "C1", "C0"),
            _ => continue,
        };
        if !matches!(view.class_name(&seat), Some("Seat" | "VehicleSeat")) {
            continue;
        }
        // Recently received welds can be considered before the next scan.
        if received_workspace_id(view, &seat) != received_workspace_id(view, root) {
            continue;
        }
        let limb = if part == root {
            None
        } else {
            let Some(character) = view.parent(root) else { continue };
            let Some(parent) = view.parent(&part) else { continue };
            if parent != character && !(matches!(view.class_name(parent), Some("Accessory" | "Hat"))
                && view.parent(parent) == Some(character)) { continue; }
            let Some(offset) = rig.get_or_insert_with(Default::default)
                .limb_offset(view, parents, character, root, &part) else { continue };
            Some(offset)
        };
        let Some(seat_offset) = view.get_property(weld, seat_key).as_ref().and_then(parse_frame) else { continue };
        let Some(root_offset) = view.get_property(weld, root_key).as_ref().and_then(parse_frame) else { continue };
        let Some(base) = seat_base(&seat) else { continue };
        let pose = mul(&mul(&base.pose, &seat_offset), &inverse(&root_offset));
        let pose = limb.map_or(pose, |offset| mul(&pose, &inverse(&offset)));
        return Some((pose.0, pose.1, base.rider_velocity(view, pose.0), seat, weld.to_owned()));
    }
    None
}

fn validate_snapshot_parts(
    body: &BodyState,
    received_at_monotonic: f64,
    gravity: f64,
    walk_speed: f64,
    surfaces_len: usize,
) -> Result<(), LivePhysicsError> {
    body.validate().map_err(map_physics_error)?;
    if !received_at_monotonic.is_finite()
        || received_at_monotonic < 0.0
        || !gravity.is_finite()
        || gravity < 0.0
        || !walk_speed.is_finite()
        || !(0.0..=MAX_WALK_SPEED).contains(&walk_speed)
        || surfaces_len > 65_536
    {
        return Err(
            if !walk_speed.is_finite() || !(0.0..=MAX_WALK_SPEED).contains(&walk_speed) {
                LivePhysicsError::InvalidWalkSpeed
            } else {
                LivePhysicsError::InvalidSnapshot
            },
        );
    }
    Ok(())
}

fn map_physics_error(_: PhysicsError) -> LivePhysicsError {
    LivePhysicsError::InvalidPhysics
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memo_never_caches_a_walk_cut_off_by_the_bound() {
        // A character with an 80-deep chain under it, and a sibling model outside it.
        let mut nodes = vec![
            serde_json::json!({"id":"ws","class_name":"Workspace","parent":null,"properties":{}}),
            serde_json::json!({"id":"char","class_name":"Model","parent":"ws","properties":{}}),
            serde_json::json!({"id":"other","class_name":"Model","parent":"ws","properties":{}}),
            serde_json::json!({"id":"o1","class_name":"Part","parent":"other","properties":{}}),
        ];
        for depth in 1..=80 {
            let parent = if depth == 1 { "char".to_owned() } else { format!("d{}", depth - 1) };
            nodes.push(serde_json::json!({"id":format!("d{depth}"),"class_name":"Folder","parent":parent,"properties":{}}));
        }
        let world = rove_client_core::world::WorldStore::from_snapshot(
            &serde_json::json!({"version":1,"sequence":1,"nodes":nodes}),
        )
        .unwrap();
        let view = world.view();
        let ids: Vec<String> = (1..=80).rev().map(|d| format!("d{d}"))
            .chain(["o1", "other", "char", "ws", "missing"].map(String::from)).collect();
        let mut known = HashMap::with_hasher(foldhash::fast::RandomState::default());
        // Deepest first: the cut-off walks must not poison the shallower nodes they pass.
        for id in &ids {
            assert_eq!(
                is_descendant_memo(&view, id, "char", &mut known),
                is_descendant_of(&view, id, "char"),
                "{id}"
            );
        }
        for id in ids.iter().rev() {
            assert_eq!(is_descendant_memo(&view, id, "char", &mut known), is_descendant_of(&view, id, "char"), "{id} again");
        }
    }

    fn received_world(owner: f64) -> rove_client_core::world::WorldStore {
        rove_client_core::world::WorldStore::from_snapshot(&serde_json::json!({
            "version":1,"sequence":10,"nodes":[
                {"id":"1:1","class_name":"Players","parent":null,"properties":{}},
                {"id":"1:2","class_name":"Player","parent":"1:1","properties":{
                    "UserId":42,"Character":{"$ref":"1:3"}}},
                {"id":"1:3","class_name":"Model","parent":"1:4","properties":{}},
                {"id":"1:4","class_name":"Workspace","parent":null,"properties":{"Gravity":196.2}},
                {"id":"1:5","class_name":"Humanoid","parent":"1:3","properties":{"WalkSpeed":16.0}},
                {"id":"1:6","class_name":"Part","name":"HumanoidRootPart","parent":"1:3","properties":{
                    "CFrame":{"$cframe":{"position":[0,2,0]}},"Size":{"$vector3":[2,4,2]},
                    "Anchored":false,"NetworkOwnerV3":owner,"AssemblyRootPart":{"$ref":"1:6"}}},
                {"id":"1:7","class_name":"SpawnLocation","parent":"1:4","properties":{
                    "Anchored":true,"CanCollide":true,"Size":{"$vector3":[20,1,20]},
                    "CFrame":{"position":[0,-0.5,0],"rotation_id":2}}}
            ]
        }))
        .unwrap()
    }

    #[test]
    fn predicted_no_collision_pairs_follow_both_orders_without_shifting_conveyors() {
        use serde_json::json;
        let mut source = received_world(7.).to_snapshot();
        source["nodes"].as_array_mut().unwrap().extend([
            json!({"id":"1:8","class_name":"Part","parent":"1:4","properties":{
                "Anchored":false,"CanCollide":true,"Size":{"$vector3":[3,1,3]},
                "CFrame":{"position":[50,0,0],"rotation_id":2}}}),
            json!({"id":"1:9","class_name":"Part","parent":"1:4","properties":{
                "Anchored":true,"CanCollide":true,"Size":{"$vector3":[3,1,3]},
                "AssemblyLinearVelocity":{"$vector3":[8,0,0]},
                "CFrame":{"position":[60,0,0],"rotation_id":2}}}),
            json!({"id":"1:10","class_name":"WorldModel","parent":"1:4","properties":{}}),
            json!({"id":"1:11","class_name":"NoCollisionConstraint","parent":"1:10","properties":{
                "Part0":{"$ref":"1:6"},"Part1":{"$ref":"1:9"}}}),
        ]);
        let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let mut p = LocalPrediction::default();
        let parents = test_parents();
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.).unwrap();
        for (seq, action, expected) in [
            (11,json!({"kind":"create","node":{"id":"1:12","class_name":"NoCollisionConstraint",
                "parent":"1:4","properties":{"Part0":{"$ref":"1:6"},"Part1":{"$ref":"1:7"}}}}),2),
            (12,json!({"kind":"set","id":"1:12","fields":{"Enabled":false}}),3),
            (13,json!({"kind":"set","id":"1:12","fields":{"Enabled":true,
                "Part0":{"$ref":"1:8"},"Part1":{"$ref":"1:6"}}}),2),
            (14,json!({"kind":"set","id":"1:12","fields":{"Part1":{"$ref":"1:7"}}}),3),
            (15,json!({"kind":"set","id":"1:12","fields":{"Part1":{"$ref":"1:6"}}}),2),
            (16,json!({"kind":"remove","id":"1:12"}),3),
            (17,json!({"kind":"create","node":{"id":"1:13","class_name":"Terrain",
                "parent":"1:4","properties":{"CollisionGeometry":{"kind":"voxel_grid",
                    "origin":[80,0,0],"cell_size":[4,4,4],"dimensions":[4,1,1],
                    "occupancy":[true,true,false,true]}}}}),5),
            (18,json!({"kind":"create","node":{"id":"1:14","class_name":"NoCollisionConstraint",
                "parent":"1:4","properties":{"Part0":{"$ref":"1:6"},"Part1":{"$ref":"1:13"}}}}),3),
            (19,json!({"kind":"remove","id":"1:14"}),5),
            (20,json!({"kind":"set","id":"1:13","fields":{"CanCollide":false}}),3),
            (21,json!({"kind":"set","id":"1:13","fields":{"CanCollide":true}}),5),
            (22,json!({"kind":"remove","id":"1:13"}),3),
        ] {
            let mut action = action;
            action["sequence"] = json!(seq);
            let delta = json!({"version":1,"delta":true,"sequence":seq,"actions":[action]});
            world.apply_delta(&delta).unwrap();
            p.observe_replication(&SessionRecord {
                packet_kind: 131, world_sequence: seq, world_delta: delta.into(),
                events: vec![], pings: vec![], tags: vec![], regions: vec![],
                metadata: vec![], property_changes: vec![],
            });
            p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1. + (seq-10) as f64 * 0.006).unwrap();
            let sim = p.simulator.as_ref().unwrap();
            assert_eq!(sim.surfaces.len(), expected, "seq {seq}");
            let (&index, motion) = sim.floor_motion.iter().next().unwrap();
            assert_eq!(sim.surfaces.collider(index).center, [60.,0.,0.]);
            assert_eq!(motion.linear, [8.,0.,0.]);
        }
    }

    #[test]
    fn prediction_tracks_service_collision_rules_across_streaming() {
        use serde_json::json;
        let mut world = received_world(7.);
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.).unwrap();
        assert_eq!(p.report()["ground_collider_count"], 1);
        let service = json!({"id":"1:8","class_name":"PhysicsService","properties":{
            "CollisionGroupData":{"$bytes_hex":"01010004000000000744656661756c74"}}});
        for (seq, mut action, expected) in [
            (11,json!({"kind":"create","node":service}),0),
            (12,json!({"kind":"set","id":"1:8","fields":{"CollisionGroups":"Default^0^-1"}}),1),
            (13,json!({"kind":"set","id":"1:8","fields":{"CollisionGroupData":
                {"$bytes_hex":"01010004000000000744656661756c74"}}}),0),
            (14,json!({"kind":"remove","id":"1:8"}),1),
            (15,json!({"kind":"create","node":service}),0),
            (16,json!({"kind":"set","id":"1:4","fields":{"CollisionGroups":""}}),1),
        ] {
            action["sequence"] = json!(seq);
            let delta = json!({"version":1,"delta":true,"sequence":seq,"actions":[action]});
            world.apply_delta(&delta).unwrap();
            p.observe_replication(&SessionRecord {
                packet_kind: 131, world_sequence: seq, world_delta: delta.into(),
                events: vec![], pings: vec![], tags: vec![], regions: vec![],
                metadata: vec![], property_changes: vec![],
            });
            p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1. + (seq-10) as f64 * 0.005).unwrap();
            assert_eq!(p.report()["ground_collider_count"], expected, "sequence {seq}");
        }
    }

    #[test]
    fn prediction_filters_received_groups_and_rechecks_cached_membership() {
        use serde_json::json;
        for (key, table) in [
            ("CollisionGroups", json!("Default^0^-1\\Players^1^-5\\Ghost^2^-1")),
            ("CollisionGroupData", json!({"$bytes_hex":
                "01030004ffffffff0744656661756c740104ffffffff07506c61796572730204fdffffff0547686f7374"})),
        ] {
            let mut world = received_world(7.);
            let mut p = LocalPrediction::default();
            let parents = test_parents();
            for (seq, id, fields, expected) in [
                (11,"1:4",json!({(key):table}),1),
                (12,"1:6",json!({"CollisionGroup":"Players"}),1),
                (13,"1:7",json!({"CollisionGroupId":2}),0),
                (14,"1:6",json!({"CollisionGroup":"Default"}),1),
                (15,"1:7",json!({"CollisionGroupReplicate":{"$bytes_hex":"0247686f7374"}}),1),
                (16,"1:6",json!({"CollisionGroup":"Players"}),0),
                (17,"1:7",json!({"CollisionGroupId":0}),1),
                (18,"1:7",json!({"CollisionGroup":"Ghost"}),0),
                (19,"1:7",json!({"CollisionGroupReplicate":"\u{0}Default"}),1),
                (20,"1:7",json!({"CollisionGroupId":2}),0),
                (21,"1:4",json!({"CollisionGroups":""}),1),
                (22,"1:4",json!({(key):table}),0),
                (23,"1:4",json!({"CollisionGroupData":""}),1),
            ] {
                let delta = json!({"version":1,"delta":true,"sequence":seq,"actions":[
                    {"kind":"set","sequence":seq,"id":id,"fields":fields}
                ]});
                world.apply_delta(&delta).unwrap();
                p.observe_replication(&SessionRecord {
                    packet_kind: 131, world_sequence: seq, world_delta: delta.into(),
                    events: vec![], pings: vec![], tags: vec![], regions: vec![],
                    metadata: vec![], property_changes: vec![],
                });
                p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1. + seq as f64 * 0.01).unwrap();
                assert_eq!(p.report()["ground_collider_count"], expected, "{key} at {seq}");
            }
        }
    }

    #[test]
    fn reparented_platform_model_loses_support_before_jump() {
        use serde_json::json;
        for target in ["storage","preview","1:3","unrelated"] {
            let mut source = received_world(7.).to_snapshot();
            let nodes = source["nodes"].as_array_mut().unwrap();
            nodes.iter_mut().find(|n| n["id"]=="1:7").unwrap()["parent"] = json!("inner");
            nodes.extend([
                json!({"id":"inner","class_name":"Folder","parent":"platform","properties":{}}),
                json!({"id":"platform","class_name":"Model","parent":"1:4","properties":{}}),
                json!({"id":"storage","class_name":"ReplicatedStorage","properties":{}}),
                json!({"id":"preview","class_name":"WorldModel","parent":"1:4","properties":{}}),
                json!({"id":"other","class_name":"Folder","parent":"1:4","properties":{}}),
            ]);
            let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
            let mut p = LocalPrediction::default();
            let parents = test_parents();
            for time in [1.,1.02] {
                assert!(p.advance(&world.view(),&parents,"1:2",42,7,true,&[],time).unwrap().unwrap().grounded);
            }
            let id = if target == "unrelated" { "other" } else { "platform" };
            let target = if id == "other" { "storage" } else { target };
            let delta = json!({"version":1,"delta":true,"sequence":11,"actions":[
                {"kind":"set","sequence":11,"id":id,"fields":{"Parent":{"$ref":target}}}
            ]});
            world.apply_delta(&delta).unwrap();
            p.observe_replication(&SessionRecord {
                packet_kind:131,world_sequence:11,world_delta:delta.into(),
                events:vec![],pings:vec![],tags:vec![],regions:vec![],metadata:vec![],property_changes:vec![],
            });
            let jump = json!({"sequence":1,"kind":"Jump","instance_id":"1:5","jump_settings":{"JumpPower":50}});
            let frame = p.advance(&world.view(),&parents,"1:2",42,7,true,&[jump],1.04).unwrap().unwrap();
            if id == "other" {
                assert!(frame.velocity[1]>0.);
                assert_eq!(p.collider_builds,1);
            } else {
                assert!(frame.velocity[1]<0., "{target}: {frame:?}");
            }
        }
    }

    #[test]
    fn streamed_socket_endpoints_restore_landing_before_the_next_scan() {
        use serde_json::json;
        for class in ["RigidConstraint","AnimationConstraint"] {
            for initial in [true,false] {
                let mut source = received_world(7.).to_snapshot();
                let nodes = source["nodes"].as_array_mut().unwrap();
                nodes.iter_mut().find(|n| n["id"]=="1:6").unwrap()["properties"]["CFrame"]["$cframe"]["position"] = json!([0,3,0]);
                let deck = nodes.iter_mut().find(|n| n["id"]=="1:7").unwrap();
                deck["properties"]["Anchored"] = json!(false);
                deck["properties"]["CFrame"]["position"] = json!([100,-0.5,0]);
                nodes.push(json!({"id":"hub","class_name":"Part","parent":"1:4","properties":{
                    "Anchored":true,"CanCollide":false,"CFrame":{"position":[0,-0.5,0],"rotation_id":2}}}));
                let link = json!({"id":"link","class_name":class,"parent":"hub","properties":{
                    "IsKinematic":true,"Attachment0":{"$ref":"socket"},"Attachment1":{"$ref":"deck_socket"}}});
                if initial { nodes.push(link.clone()); }
                let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
                let mut p = LocalPrediction::default();
                let parents = test_parents();
                p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.).unwrap();
                for (seq,node) in [
                    (11,link),
                    (12,json!({"id":"socket","class_name":"Attachment","parent":"hub","properties":{}})),
                    (13,json!({"id":"unused","class_name":"Attachment","parent":"hub","properties":{}})),
                    (14,json!({"id":"deck_socket","class_name":"Attachment","parent":"1:7","properties":{}})),
                ] {
                    if initial && seq==11 { continue; }
                    let actions = json!([{"kind":"create","sequence":seq,"node":node}]);
                    world.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":actions})).unwrap();
                    p.observe_replication(&make_session_record(131,seq,actions));
                    p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.+(seq-10) as f64*0.01).unwrap();
                    let hit = p.geometry.raycast([0.,4.,0.],[0.,-1.,0.],10.,&mut Vec::new());
                    assert_eq!(hit.is_some(),seq==14,"{class} initial={initial} seq={seq}");
                    assert_eq!(p.collider_builds,if seq==14 {2} else {1});
                }
                assert!(p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.14).unwrap().unwrap().grounded);
            }
        }
    }

    #[test]
    fn airborne_socket_edits_refresh_shared_bones_and_detached_endpoints() {
        use serde_json::json;
        for class in ["RigidConstraint","AnimationConstraint"] {
            let mut source = received_world(7.).to_snapshot();
            let nodes = source["nodes"].as_array_mut().unwrap();
            nodes.iter_mut().find(|n| n["id"]=="1:6").unwrap()["properties"]["CFrame"]["$cframe"]["position"] = json!([0,3,0]);
            let deck = nodes.iter_mut().find(|n| n["id"]=="1:7").unwrap();
            deck["properties"]["Anchored"] = json!(false);
            deck["properties"]["CFrame"]["position"] = json!([100,-0.5,0]);
            nodes.extend([
                json!({"id":"hub","class_name":"Part","parent":"1:4","properties":{
                    "Anchored":true,"CanCollide":false,"CFrame":{"position":[0,-0.5,0],"rotation_id":2}}}),
                json!({"id":"bone","class_name":"Bone","parent":"hub","properties":{}}),
                json!({"id":"socket","class_name":"Attachment","parent":"bone","properties":{}}),
                json!({"id":"deck_socket","class_name":"Attachment","parent":"1:7","properties":{}}),
                json!({"id":"link","class_name":class,"parent":"hub","properties":{
                    "IsKinematic":true,"Attachment0":{"$ref":"socket"},"Attachment1":{"$ref":"deck_socket"}}}),
                json!({"id":"second","class_name":"Part","parent":"1:4","properties":{
                    "Anchored":false,"CanCollide":true,"Size":[8,1,8],"CFrame":{"position":[150,-0.5,0],"rotation_id":2}}}),
                json!({"id":"replacement","class_name":"Attachment","parent":"hub","properties":{}}),
                json!({"id":"other","class_name":"Attachment","parent":"second","properties":{
                    "CFrame":{"position":[-40,0,0],"rotation_id":2}}}),
                json!({"id":"another","class_name":class,"parent":"hub","properties":{
                    "IsKinematic":true,"Attachment0":{"$ref":"socket"},"Attachment1":{"$ref":"other"}}}),
            ]);
            let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
            let mut p = LocalPrediction::default();
            let parents = test_parents();
            p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.).unwrap();
            for (seq,mut action,first,second,builds) in [
                (11,json!({"kind":"set","id":"bone","fields":{"Transform":{"position":[80,0,0],"rotation_id":2}}}),false,false,2),
                (12,json!({"kind":"set","id":"socket","fields":{"CFrame":{"position":[-80,0,0],"rotation_id":2}}}),true,true,3),
                (13,json!({"kind":"set","id":"deck_socket","fields":{"Parent":{"$ref":"1:4"}}}),false,true,4),
                (14,json!({"kind":"set","id":"deck_socket","fields":{"Parent":{"$ref":"1:7"}}}),true,true,5),
                (15,json!({"kind":"set","id":"bone","fields":{"Transform":{"position":[80,0,0],"rotation_id":2}}}),true,true,5),
                (16,json!({"kind":"set","id":"link","fields":{"Attachment0":{"$ref":"replacement"}}}),true,true,6),
                (17,json!({"kind":"set","id":"replacement","fields":{"CFrame":{"position":[80,0,0],"rotation_id":2}}}),false,true,7),
                (18,json!({"kind":"remove","id":"socket"}),false,false,8),
            ] {
                action["sequence"] = json!(seq);
                let actions = json!([action]);
                world.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":actions})).unwrap();
                p.observe_replication(&make_session_record(131,seq,actions));
                p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.+(seq-10) as f64*0.01).unwrap();
                for (x,solid) in [(0.,first),(40.,second)] {
                    let hit = p.geometry.raycast([x,4.,0.],[0.,-1.,0.],10.,&mut Vec::new());
                    assert_eq!(hit.is_some(),solid,"{class} seq={seq} x={x}");
                }
                assert_eq!(p.collider_builds,builds,"{class} seq={seq}");
            }
        }
    }

    #[test]
    fn socket_floor_rechecks_nested_attachment_motion_before_jump() {
        use serde_json::json;
        for class in ["RigidConstraint","AnimationConstraint"] {
            for (id,fields) in [
                ("bone",json!({"Transform":{"position":[100,0,0],"rotation_id":2}})),
                ("socket",json!({"CFrame":{"position":[100,0,0],"rotation_id":2}})),
                ("socket",json!({"Position":[100,0,0]})),
                ("bone",json!({"Position":{"$vector3":[100,0,0]}})),
                ("deck_socket",json!({"Parent":{"$ref":"1:4"}})),
            ] {
                let mut source = received_world(7.).to_snapshot();
                let nodes = source["nodes"].as_array_mut().unwrap();
                let deck = nodes.iter_mut().find(|n| n["id"]=="1:7").unwrap();
                deck["properties"]["Anchored"] = json!(false);
                deck["properties"]["CFrame"]["position"] = json!([100,-0.5,0]);
                nodes.extend([
                    json!({"id":"hub","class_name":"Part","parent":"1:4","properties":{
                        "Anchored":true,"CanCollide":false,"CFrame":{"position":[0,-0.5,0],"rotation_id":2}}}),
                    json!({"id":"bone","class_name":"Bone","parent":"hub","properties":{}}),
                    json!({"id":"socket","class_name":"Attachment","parent":"bone","properties":{}}),
                    json!({"id":"deck_socket","class_name":"Attachment","parent":"1:7","properties":{}}),
                    json!({"id":"link","class_name":class,"parent":"hub","properties":{
                        "IsKinematic":true,"Attachment0":{"$ref":"socket"},"Attachment1":{"$ref":"deck_socket"}}}),
                ]);
                let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
                let mut p = LocalPrediction::default();
                let parents = test_parents();
                for time in [1.,1.02] {
                    assert!(p.advance(&world.view(),&parents,"1:2",42,7,true,&[],time).unwrap().unwrap().grounded);
                }
                let delta = json!({"version":1,"delta":true,"sequence":11,"actions":[
                    {"kind":"set","sequence":11,"id":id,"fields":fields}
                ]});
                world.apply_delta(&delta).unwrap();
                p.observe_replication(&SessionRecord {
                    packet_kind:131,world_sequence:11,world_delta:delta.into(),
                    events:vec![],pings:vec![],tags:vec![],regions:vec![],metadata:vec![],property_changes:vec![],
                });
                let jump = json!({"sequence":1,"kind":"Jump","instance_id":"1:5","jump_settings":{"JumpPower":50}});
                let frame = p.advance(&world.view(),&parents,"1:2",42,7,true,&[jump],1.04).unwrap().unwrap();
                assert!(!frame.grounded && frame.velocity[1]<0., "{class} {id}: {frame:?}");
            }
        }
    }

    #[test]
    fn received_floor_loss_cancels_takeoff_inside_the_geometry_cache_window() {
        use serde_json::json;
        for (welded, action) in [
            (false, json!({"kind":"remove","sequence":11,"id":"1:7"})),
            (false, json!({"kind":"set","sequence":11,"id":"1:7","fields":{"CanCollide":false}})),
            (false, json!({"kind":"set","sequence":11,"id":"1:7","fields":{
                "CFrame":{"position":[100,-0.5,0],"rotation_id":2}}})),
            (true, json!({"kind":"set","sequence":11,"id":"1:9","fields":{"Enabled":false}})),
            (true, json!({"kind":"remove","sequence":11,"id":"1:9"})),
            (true, json!({"kind":"set","sequence":11,"id":"1:12","fields":{"Enabled":false}})),
            (true, json!({"kind":"remove","sequence":11,"id":"1:10"})),
            (true, json!({"kind":"set","sequence":11,"id":"1:8","fields":{
                "CFrame":{"position":[100,-0.5,0],"rotation_id":2}}})),
        ] {
            let mut source = received_world(7.).to_snapshot();
            if welded {
                let nodes = source["nodes"].as_array_mut().unwrap();
                let deck = nodes.iter_mut().find(|n| n["id"]=="1:7").unwrap();
                deck["properties"]["Anchored"] = json!(false);
                deck["properties"]["CFrame"]["position"] = json!([100,-0.5,0]);
                nodes.extend([
                    json!({"id":"1:8","class_name":"Part","parent":"1:4","properties":{
                        "Anchored":true,"CanCollide":false,"CFrame":{"position":[-3,-0.5,0],"rotation_id":2}}}),
                    json!({"id":"1:9","class_name":"WeldConstraint","parent":"1:8","properties":{
                        "Part0Internal":{"$ref":"1:8"},"Part1Internal":{"$ref":"1:10"},
                        "CFrame0":{"position":[1,0,0],"rotation_id":2}}}),
                    json!({"id":"1:10","class_name":"Part","parent":"1:4","properties":{
                        "Anchored":false,"CanCollide":false}}),
                    json!({"id":"1:11","class_name":"Part","parent":"1:4","properties":{
                        "Anchored":false,"CanCollide":false}}),
                    json!({"id":"1:12","class_name":"WeldConstraint","parent":"1:4","properties":{
                        "Part0Internal":{"$ref":"1:11"},"Part1Internal":{"$ref":"1:10"},
                        "CFrame0":{"position":[-1,0,0],"rotation_id":2}}}),
                    json!({"id":"1:13","class_name":"WeldConstraint","parent":"1:4","properties":{
                        "Part0Internal":{"$ref":"1:11"},"Part1Internal":{"$ref":"1:7"},
                        "CFrame0":{"position":[1,0,0],"rotation_id":2}}}),
                ]);
            }
            let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
            let mut p = LocalPrediction::default();
            let parents = test_parents();
            for time in [1., 1.02] {
                assert!(p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], time)
                    .unwrap().unwrap().grounded);
            }
            let delta = json!({"version":1,"delta":true,"sequence":11,"actions":[action]});
            world.apply_delta(&delta).unwrap();
            p.observe_replication(&SessionRecord {
                packet_kind: 131, world_sequence: 11, world_delta: delta.into(),
                events: vec![], pings: vec![], tags: vec![], regions: vec![],
                metadata: vec![], property_changes: vec![],
            });
            let jump = json!({"sequence":1,"kind":"Jump","instance_id":"1:5","jump_settings":{"JumpPower":50}});
            let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[jump], 1.04)
                .unwrap().unwrap();
            assert!(!frame.grounded && frame.velocity[1] < 0., "{action}: {frame:?}");
        }
    }

    #[test]
    fn cached_platform_follows_split_pose_before_next_scan() {
        use serde_json::json;
        let mut world = received_world(7.);
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        p.advance(&world.view(), &parents, "1:2",42,7,true,&[],1.).unwrap();
        for (seq,fields,hit,builds) in [
            (11,json!({"Position":[40,-0.5,0]}),false,2),
            (12,json!({"Position":[0,-0.5,0]}),true,3),
            (13,json!({"Orientation":[0,0,90]}),false,4),
            (14,json!({"Rotation":[0,0,0]}),true,5),
            (15,json!({"Position":[0,-0.5,0]}),true,5),
            (16,json!({"Position":[0,0]}),false,6),
            (17,json!({"CFrame":{"position":[0,-0.5,0],"rotation_id":2}}),true,7),
        ] {
            let actions = json!([{"kind":"set","sequence":seq,"id":"1:7","fields":fields}]);
            world.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":actions})).unwrap();
            p.observe_replication(&make_session_record(131,seq,actions));
            p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.+(seq-10) as f64*0.005).unwrap();
            let ray = p.geometry.raycast([5.,4.,0.],[0.,-1.,0.],10.,&mut Vec::new());
            assert_eq!(ray.is_some(),hit,"seq={seq}");
            assert_eq!(p.collider_builds,builds,"seq={seq}");
        }
    }

    #[test]
    fn cached_platform_shapes_follow_inherited_and_repeated_properties() {
        use serde_json::json;
        for class in ["Part","SpawnLocation","Seat","FlagStand","Platform","SkateboardPlatform"] {
            let mut parents = test_parents();
            if class != "Part" { parents.insert(class.into(),"Part".into()); }
            let mut source = received_world(7.).to_snapshot();
            let deck = source["nodes"].as_array_mut().unwrap().iter_mut().find(|n| n["id"]=="1:7").unwrap();
            deck["class_name"] = json!(class);
            deck["properties"]["Shape"] = json!(1);
            let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
            let mut p = LocalPrediction::default();
            p.advance(&world.view(), &parents, "1:2",42,7,true,&[],1.).unwrap();
            for (seq,fields,hit,builds) in [
                (11,json!({"shape":0}),false,2),
                (12,json!({"Shape":{"$enum":{"value":0}},"size":[20,1,20]}),false,2),
                (13,json!({"Shape":1}),true,3),
                (14,json!({"Size":{"$vector3":[20,1,20]},"shape":1}),true,3),
                (15,json!({"Size":[2,1,2]}),false,4),
            ] {
                let actions = json!([{"kind":"set","sequence":seq,"id":"1:7","fields":fields}]);
                world.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":actions})).unwrap();
                p.observe_replication(&make_session_record(131,seq,actions));
                p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.+(seq-10) as f64*0.01).unwrap();
                let ray = p.geometry.raycast([5.,4.,0.],[0.,-1.,0.],10.,&mut Vec::new());
                assert_eq!(ray.is_some(),hit,"{class} seq={seq}");
                assert_eq!(p.collider_builds,builds,"{class} seq={seq}");
            }
        }
    }

    #[test]
    fn stationary_support_updates_motion_without_rebuilding_colliders() {
        use serde_json::json;
        for welded in [false, true] {
            let mut source = received_world(7.).to_snapshot();
            let (id, x) = if welded {
                let nodes = source["nodes"].as_array_mut().unwrap();
                nodes.iter_mut().find(|n| n["id"]=="1:7").unwrap()["properties"]["Anchored"] = json!(false);
                nodes.extend([
                    json!({"id":"1:8","class_name":"Part","parent":"1:4","properties":{
                        "Anchored":true,"CanCollide":false,"CFrame":{"position":[-3,-0.5,0],"rotation_id":2}}}),
                    json!({"id":"1:9","class_name":"WeldConstraint","parent":"1:8","properties":{
                        "Part0Internal":{"$ref":"1:8"},"Part1Internal":{"$ref":"1:7"},
                        "CFrame0":{"position":[3,0,0],"rotation_id":2}}}),
                ]);
                ("1:8", -3.)
            } else { ("1:7", 0.) };
            let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
            let parents = test_parents();
            let mut p = LocalPrediction::default();
            for t in [1., 1.02] {
                p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], t).unwrap();
            }
            assert!(p.simulator.as_ref().unwrap().motion.floor.is_some());
            let sim = p.simulator.as_ref().unwrap();
            let index = sim.motion.floor.unwrap().collider as usize;
            assert_eq!(sim.surfaces.support_key(index as u32),received_instance_key("1:7").unwrap());
            for (seq, speed, spin) in [(11, 6., 0.), (12, -4., 0.), (13, 0., 0.),
                (14, 0., 2.), (15, 0., 0.), (16, 0., 0.)] {
                let pos = if seq == 16 { 100. } else { x };
                let actions = json!([{"kind":"set","sequence":seq,"id":id,"fields":{
                    "AssemblyCenterOfMass":[-3,-0.5,0],
                    "ReplicationPV":{"position":[pos,-0.5,0],"rotation":1,
                        "decoded_velocities":[[speed,0,0],[0,spin,0]]}}}]);
                world.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":actions})).unwrap();
                p.observe_replication(&make_session_record(161, seq, actions));
                let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[],
                    1.02 + (seq-10) as f64 * 0.02).unwrap().unwrap();
                assert_eq!(frame.grounded, seq != 16, "seq {seq}, welded={welded}");
                if spin != 0. {
                    assert!(frame.velocity[2] < -5., "welded={welded}: {frame:?}");
                } else {
                    assert_eq!(frame.velocity[0], speed, "seq {seq}, welded={welded}");
                }
                assert_eq!(p.collider_builds, if seq == 16 { 2 } else { 1 }, "seq {seq}, welded={welded}");
            }
        }
    }

    #[test]
    fn live_floor_velocity_changes_before_cached_geometry_expires() {
        use serde_json::json;
        for (welded, deck) in [(false,false),(true,false),(true,true)] {
            let mut source = received_world(7.).to_snapshot();
            let id = if welded {
                let nodes = source["nodes"].as_array_mut().unwrap();
                nodes.iter_mut().find(|n| n["id"]=="1:7").unwrap()["properties"]["Anchored"] = json!(false);
                nodes.extend([
                    json!({"id":"1:8","class_name":"Part","parent":"1:4","properties":{
                        "Anchored":true,"CanCollide":false,"CFrame":{"position":[-3,-0.5,0],"rotation_id":2}}}),
                    json!({"id":"1:9","class_name":"WeldConstraint","parent":"1:8","properties":{
                        "Part0Internal":{"$ref":"1:8"},"Part1Internal":{"$ref":"1:7"},
                        "CFrame0":{"position":[3,0,0],"rotation_id":2}}}),
                ]);
                if deck { "1:7" } else { "1:8" }
            } else { "1:7" };
            let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
            let mut p = LocalPrediction::default();
            let parents = test_parents();
            p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.).unwrap();
            for (seq, speed) in [(11,6.),(12,-9.),(13,0.),(14,3.),(15,7.),(16,8.),(17,0.),(18,4.)] {
                let id = if deck && matches!(seq,15|17) { "1:8" } else { id };
                let key = if seq==12 || seq==13 { "Velocity" } else { "AssemblyLinearVelocity" };
                let delta = json!({"version":1,"delta":true,"sequence":seq,"actions":[
                    {"kind":"set","sequence":seq,"id":id,"fields":{
                        (key):{"$vector3":[speed,0,0]}}}
                ]});
                world.apply_delta(&delta).unwrap();
                p.observe_replication(&SessionRecord {
                    packet_kind: 131, world_sequence: seq, world_delta: delta.into(),
                    events: vec![], pings: vec![], tags: vec![], regions: vec![],
                    metadata: vec![], property_changes: vec![],
                });
                let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[],
                    1. + (seq - 10) as f64 * 0.02).unwrap().unwrap();
                let expected = match (deck,seq) {
                    (true,16) => 7.,
                    (true,18) => 0.,
                    _ => speed,
                };
                assert_eq!(frame.velocity[0], expected, "seq {seq}, welded={welded}, deck={deck}");
                assert_eq!(p.collider_builds, 1);
            }
        }
    }

    #[test]
    fn welded_spinning_mesh_uses_placed_axes_for_mass_offset_and_refresh() {
        use serde_json::json;
        let mut source = received_world(7.).to_snapshot();
        let nodes = source["nodes"].as_array_mut().unwrap();
        let deck = nodes.iter_mut().find(|n| n["id"]=="1:7").unwrap();
        deck["class_name"] = json!("MeshPart");
        deck["properties"]["Anchored"] = json!(false);
        deck["properties"]["AssemblyAngularVelocity"] = json!([0,2,0]);
        deck["properties"]["InitialSize"] = json!([20,1,20]);
        deck["properties"]["UnscaledVolume"] = json!(100.);
        deck["properties"]["UnscaledCofm"] = json!([1,0,0]);
        nodes.extend([
            json!({"id":"1:8","class_name":"Part","parent":"1:4","properties":{
                "CanCollide":false,"Anchored":true,"CFrame":{"position":[0,-0.5,0],
                    "rotation":[0,0,1,0,1,0,-1,0,0]}}}),
            json!({"id":"1:9","class_name":"WeldConstraint","parent":"1:8","properties":{
                "Part0Internal":{"$ref":"1:8"},"Part1Internal":{"$ref":"1:7"},
                "CFrame0":{"position":[0,0,0],"rotation_id":2}}}),
        ]);
        let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let mut parents = test_parents();
        parents.insert("MeshPart".into(),"BasePart".into());
        let mut p = LocalPrediction::default();
        for seq in 10..=12 {
            if seq > 10 {
                let actions = json!([{"kind":"set","id":"1:7","sequence":seq,
                    "fields":{"UnscaledCofm":[seq-9,0,0]}}]);
                world.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":actions})).unwrap();
                p.observe_replication(&make_session_record(131,seq,actions));
            }
            p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.+(seq-10) as f64*0.01).unwrap();
            let motion = p.collider_memo.floor_motion.values().next().unwrap();
            assert_eq!(motion.at([0.;3]),[2.*(seq-9) as f64,0.,0.],"sequence {seq}");
            assert_eq!(p.collider_builds,1);
        }
    }

    #[test]
    fn spinning_mesh_floor_refreshes_its_pivot_on_late_mass_data() {
        use serde_json::json;
        let mut source = received_world(7.).to_snapshot();
        let floor = source["nodes"].as_array_mut().unwrap().iter_mut()
            .find(|n| n["id"]=="1:7").unwrap();
        floor["class_name"] = json!("MeshPart");
        floor["properties"]["AssemblyAngularVelocity"] = json!({"$vector3":[0,2,0]});
        let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let mut p = LocalPrediction::default();
        let mut parents = test_parents();
        parents.insert("MeshPart".into(),"BasePart".into());
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.).unwrap();
        for (seq, fields, x) in [
            (11,json!({"InitialSize":{"$vector3":[10,1,10]},"UnscaledVolume":100.,
                "UnscaledCofm":{"$vector3":[1,0,0]}}),2.),
            (12,json!({"InitialSize":{"$vector3":[20,1,10]}}),1.),
            (13,json!({"UnscaledCofm":{"$vector3":[-1,0,0]}}),-1.),
            (14,json!({"CenterOfMass":{"$vector3":[2,0,0]}}),2.),
            (15,json!({"UnscaledCofm":{"$vector3":[3,0,0]}}),3.),
            (16,json!({"CenterOfMass":[0,0,0]}),0.),
            (17,json!({"AssemblyCenterOfMass":{"$vector3":[5,-0.5,0]}}),5.),
            (18,json!({"UnscaledCofm":{"$vector3":[3,0,0]}}),5.),
            (19,json!({"Position":[2,-0.5,0]}),7.),
            (20,json!({"AssemblyAngularVelocity":[0,2,0]}),7.),
            (21,json!({"Orientation":[0,180,0]}),-3.),
        ] {
            let delta = json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":"1:7","fields":fields}
            ]});
            world.apply_delta(&delta).unwrap();
            p.observe_replication(&SessionRecord {
                packet_kind:131, world_sequence:seq, world_delta:delta.into(),
                events:vec![], pings:vec![], tags:vec![], regions:vec![],
                metadata:vec![], property_changes:vec![],
            });
            p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[],
                1. + (seq-10) as f64 * 0.01).unwrap();
            let motion = p.collider_memo.floor_motion.values().next().unwrap();
            assert_eq!(motion.at([0.;3]),[0.,0.,2.*x],"seq {seq}");
            assert_eq!(p.collider_builds,if seq < 19 {1} else if seq < 21 {2} else {3});
        }
    }

    #[test]
    fn welded_deck_inherits_motion_at_the_root_pivot_until_detached() {
        use serde_json::json;
        for pinned in [false, true] {
            let mut source = received_world(7.).to_snapshot();
            let deck = &mut source["nodes"].as_array_mut().unwrap().iter_mut()
                .find(|n| n["id"] == "1:7").unwrap()["properties"];
            deck["Anchored"] = json!(false);
            deck["AssemblyRootPart"] = json!({"$ref":"1:8"});
            source["nodes"].as_array_mut().unwrap().extend([
                json!({"id":"1:8","class_name":"Part","parent":"1:4","properties":{
                    "CanCollide":false,"Anchored":pinned,
                    "ReplicationPV":{"position":[-3,-0.5,0],"rotation_id":2,
                        "decoded_velocities":[[4,0,0],[0,2,0]]}}}),
                json!({"id":"1:9","class_name":"WeldConstraint","parent":"1:8","properties":{
                    "Part0Internal":{"$ref":"1:7"},"Part1Internal":{"$ref":"1:8"},
                    "CFrame0":{"position":[-3,0,0],"rotation_id":2}}}),
            ]);
            let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
            let mut memo = ColliderMemo::default();
            for (seq, id, fields, expected) in [
                (11,"1:9",json!({"Enabled":true}),[4.,0.,-6.]),
                (12,"1:8",json!({"AssemblyLinearVelocity":{"$vector3":[7,0,0]}}),[7.,0.,-6.]),
                (13,"1:8",json!({"RotVelocity":{"$vector3":[0,-2,0]}}),[7.,0.,6.]),
                (14,"1:9",json!({"Enabled":false}),[0.;3]),
            ] {
                world.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                    {"kind":"set","sequence":seq,"id":id,"fields":fields}
                ]})).unwrap();
                let (surfaces, _) = received_surfaces_memo(&world.view(), &test_parents(),
                    Some("1:3"), Some("1:6"), None, &mut memo);
                let index = surfaces.iter().position(|c| c.center == [0.,-0.5,0.]).unwrap() as u32;
                let actual = memo.floor_motion.get(&index).map_or([0.;3], |m| m.at([0.;3]));
                assert_eq!(actual, expected, "anchored={pinned}, seq={seq}");
            }
        }
    }

    #[test]
    fn moving_floor_jump_inherits_the_contact_velocity_once_in_both_prediction_modes() {
        use serde_json::json;
        let mut world = received_world(7.);
        world.apply_delta(&json!({"version":1,"delta":true,"sequence":11,"actions":[
            {"kind":"set","sequence":11,"id":"1:7","fields":{
                "AssemblyLinearVelocity":{"$vector3":[4,3,0]},
                "AssemblyAngularVelocity":{"$vector3":[0,2,0]},
                "AssemblyCenterOfMass":{"$vector3":[-3,0,0]}}}
        ]})).unwrap();
        let mut p = LocalPrediction::default();
        p.advance(&world.view(), &test_parents(), "1:2", 42, 7, true, &[], 1.).unwrap();
        for replay in [false, true] {
            let mut sim = p.simulator.clone().unwrap();
            let dt = sim.stepper.step_seconds;
            let dir = [1., 0., 0.];
            if !replay { assert!(sim.apply_jump(50.).unwrap()); }
            assert_eq!(sim.step_once(dir, replay.then_some(50.), None).unwrap(), replay);
            assert!((sim.state.velocity[1] - (53. - 196.2 * dt)).abs() < 1e-6);
            assert_eq!(sim.state.velocity[0], 20.);
            assert_eq!(sim.state.velocity[2], -6.);
            sim.set_surfaces(Arc::new(CollisionWorld::default()));
            for _ in 0..10 {
                assert!(!sim.step_once([0.; 3], Some(50.), None).unwrap());
                assert_eq!([sim.state.velocity[0], sim.state.velocity[2]], [4., -6.]);
            }
        }
    }

    #[test]
    fn partial_motion_packets_keep_the_valid_conveyor_or_turntable_component() {
        use serde_json::json;
        for (packed, expected) in [
            (json!([[64,0x7ff00000u32],[0,12]]), [8.,0.,0.]),
            (json!([[0,12],[32,0x7ff00]]), [0.,0.,-6.]),
        ] {
            let mut world = received_world(7.);
            world.apply_delta(&json!({"version":1,"delta":true,"sequence":11,"actions":[
                {"kind":"set","sequence":11,"id":"1:7","fields":{
                    "AssemblyCenterOfMass":[-3,0,0],
                    "ReplicationPV":{"position":[0,-0.5,0],"rotation":1,"packed_velocities":packed}}}
            ]})).unwrap();
            let view = world.view();
            let floor = view.read_only_node("1:7").unwrap();
            let motion = SurfaceMotion::received(&view, &floor, [0.,-0.5,0.]).unwrap();
            assert_eq!(motion.at([0.;3]), expected);
            let mut prediction = LocalPrediction::default();
            let parents = test_parents();
            for t in [1.,1.1] {
                let frame = prediction.advance(&view,&parents,"1:2",42,7,true,&[],t).unwrap().unwrap();
                assert!(frame.grounded);
                if t > 1. {
                    assert!((frame.velocity[0].hypot(frame.velocity[2]) -
                        expected[0].hypot(expected[2])).abs() < 1e-6);
                }
            }
        }
    }

    #[test]
    fn live_prediction_rides_conveyors_and_turntables_relative_to_the_floor() {
        use serde_json::json;
        for spinning in [false, true] {
            let mut world = received_world(7.);
            let fields = if spinning {
                json!({"AssemblyAngularVelocity":{"$vector3":[0,2,0]},
                    "AssemblyCenterOfMass":{"$vector3":[-3,0,0]}})
            } else {
                json!({"AssemblyLinearVelocity":{"$vector3":[6,0,0]}})
            };
            world.apply_delta(&json!({"version":1,"delta":true,"sequence":11,"actions":[
                {"kind":"set","sequence":11,"id":"1:7","fields":fields}
            ]})).unwrap();
            let mut p = LocalPrediction::default();
            let parents = test_parents();
            let tick = |p: &mut LocalPrediction, time| {
                p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], time).unwrap().unwrap()
            };
            let start = tick(&mut p, 1.);
            let end = tick(&mut p, 1.1);
            assert!(end.grounded);
            if spinning {
                assert!(end.position[2] < start.position[2] - 0.4, "{end:?}");
                assert!(((end.position[0]+3.).hypot(end.position[2])-3.).abs() < 1e-6);
                assert!((end.velocity[0]-2.*end.position[2]).abs() < 1e-6);
            } else {
                assert!(end.position[0] > start.position[0] + 0.4, "{end:?}");
                assert_eq!(end.velocity[0], 6.);
            }
            assert!(p.feedback().unwrap()["running_speed"].as_f64().unwrap() < 1e-6);
            p.simulator = None;
            tick(&mut p, 1.2);
            let resumed = tick(&mut p, 1.3);
            assert_eq!(p.collider_builds, 1);
            assert!((resumed.velocity[0].hypot(resumed.velocity[2]) - 6.).abs() < 1e-6);
            world.apply_delta(&json!({"version":1,"delta":true,"sequence":12,"actions":[
                {"kind":"set","sequence":12,"id":"1:7","fields":{
                    "AssemblyLinearVelocity":{"$vector3":[0,0,0]},
                    "AssemblyAngularVelocity":{"$vector3":[0,0,0]}}}
            ]})).unwrap();
            let stopped = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 3.)
                .unwrap().unwrap();
            assert_eq!(stopped.velocity, [0.; 3]);
            assert_eq!(p.collider_builds, 2);
        }
    }

    #[test]
    fn bodiless_character_releases_old_geometry_then_rebuilds_on_respawn() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.).unwrap().unwrap();
        assert_eq!(p.geometry.len(), 1);
        let old = Arc::downgrade(&p.geometry);
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":11,"actions":[
            {"kind":"set","sequence":11,"id":"1:2","fields":{"Character":null}}
        ]})).unwrap();
        for now in [2., 11.99] {
            assert!(p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], now).unwrap().is_none());
            assert!(old.upgrade().is_some(), "keep geometry through short respawns");
        }
        assert!(p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 12.).unwrap().is_none());
        assert!(old.upgrade().is_none(), "long menus must release collision data");
        assert_eq!(p.collider_memo.parts.capacity(), 0);
        assert!(p.cached_colliders.is_none());
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":12,"actions":[
            {"kind":"set","sequence":12,"id":"1:2","fields":{"Character":{"$ref":"1:3"}}}
        ]})).unwrap();
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 13.).unwrap().unwrap();
        assert_eq!(p.geometry.len(), 1);
        assert!(p.bodiless_since.is_none());
    }

    #[test]
    fn recovering_a_grounded_body_does_not_enter_disabled_running() {
        let world = received_world(7.);
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.).unwrap();
        let inputs = [
            serde_json::json!({"sequence":1,"kind":"SetStateEnabled","instance_id":"1:5",
                "state":"Running","state_value":8,"enabled":false}),
            serde_json::json!({"sequence":2,"kind":"Jump","instance_id":"1:5","jump_settings":{"JumpPower":50}}),
        ];
        for tick in 1..=20 {
            p.advance(&world.view(), &parents, "1:2", 42, 7, true,
                if tick == 1 { &inputs } else { &[] }, 1. + tick as f64 * 0.05).unwrap();
        }
        assert_eq!(p.last_frame().unwrap().humanoid_state, humanoid_motion::LANDED);
        p.advance(&world.view(), &parents, "1:2", 42, 7, false, &[], 2.1).unwrap();
        let restored = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 2.2).unwrap().unwrap();
        assert_eq!(restored.humanoid_state, humanoid_motion::LANDED);
    }

    #[test]
    fn walk_speed_tracks_humanoid_through_streaming_and_new_server_writes() {
        let mut world = received_world(7.);
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        let speed = |sequence, observed, value| serde_json::json!({
            "kind":"WalkSpeed","sequence":sequence,"instance_id":"1:5","player_id":"1:2",
            "character_id":"1:3","received_sequence":observed,"value":value
        });
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[speed(1, 10, 24.)], 1.).unwrap();
        assert!(p.advance(&world.view(), &parents, "1:2", 42, 7, false, &[], 1.1).unwrap().is_none());
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.2).unwrap();
        assert_eq!(p.simulator.as_ref().unwrap().walk_speed, 24.);
        assert!(p.advance(&world.view(), &parents, "1:2", 42, 7, false,
            &[speed(2, 10, 0.)], 1.3).unwrap().is_none());
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.4).unwrap();
        assert_eq!(p.simulator.as_ref().unwrap().walk_speed, 0.);
        let walk = serde_json::json!({"sequence":3,"kind":"Move","instance_id":"1:5",
            "vector":[1,0,0],"relative_to_camera":false});
        let paused = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[walk], 1.45).unwrap().unwrap();
        assert!(paused.fixed_steps > 0);
        assert_eq!(paused.position[0], 0.);
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":11,"actions":[
            {"kind":"set","sequence":11,"id":"1:5","fields":{"WalkSpeed":16.}}
        ]})).unwrap();
        p.advance(&world.view(), &parents, "1:2", 42, 7, false,
            &[speed(4, 10, 21.), speed(5, 12, 23.)], 1.5).unwrap();
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.6).unwrap();
        assert_eq!(p.simulator.as_ref().unwrap().walk_speed, 16.);
        assert_eq!(p.accepted_walk_speed_writes, 2);
        assert_eq!(p.rejected_intents, 2);
    }

    #[test]
    fn state_permissions_follow_the_humanoid_not_the_physics_binding() {
        let mut world = received_world(7.);
        let parents = test_parents();
        let disable = |sequence, name, value| serde_json::json!({
            "sequence":sequence,"kind":"SetStateEnabled","instance_id":"1:5",
            "state":name,"state_value":value,"enabled":false
        });
        let mut p = LocalPrediction::default();
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[disable(1, "Jumping", 3)], 1.).unwrap();
        assert!(p.advance(&world.view(), &parents, "1:2", 42, 7, false,
            &[disable(2, "Climbing", 12)], 1.1).unwrap().is_none());
        assert!(p.advance(&world.view(), &parents, "1:2", 42, 7, false, &[], 1.15).unwrap().is_none());
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.2).unwrap();
        let motion = &p.simulator.as_ref().unwrap().motion;
        assert!(!motion.allows_state(3) && !motion.allows_state(12));
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":12,"actions":[
            {"kind":"remove","sequence":11,"id":"1:5"},
            {"kind":"create","sequence":12,"node":{"id":"1:8","class_name":"Humanoid",
                "parent":"1:3","properties":{"WalkSpeed":12.0}}}
        ]})).unwrap();
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.3).unwrap();
        let motion = &p.simulator.as_ref().unwrap().motion;
        assert!(motion.allows_state(3) && motion.allows_state(12));
    }

    #[test]
    fn replacement_humanoid_does_not_inherit_previous_walk_or_jump_history() {
        let mut world = received_world(7.);
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.).unwrap();
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.1).unwrap();
        let actions = [
            serde_json::json!({"sequence":1,"kind":"MoveTo","instance_id":"1:5","vector":[20,0,0]}),
            serde_json::json!({"sequence":2,"kind":"Jump","instance_id":"1:5","jump_settings":{"JumpPower":50}}),
        ];
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &actions, 1.2).unwrap().unwrap();
        assert!(p.move_to.is_some());
        assert!(p.state_log.iter().any(|&(_, s, _)| s == humanoid_motion::JUMPING));
        let prior_sequence = p.state_sequence;
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":12,"actions":[
            {"kind":"remove","sequence":11,"id":"1:5"},
            {"kind":"create","sequence":12,"node":{"id":"1:8","class_name":"Humanoid",
                "parent":"1:3","properties":{"WalkSpeed":12.0}}}
        ]})).unwrap();
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.3).unwrap().unwrap();
        let feedback = p.feedback().unwrap();
        assert_eq!(feedback["humanoid_id"], "1:8");
        assert!(p.move_to.is_none());
        assert_eq!(p.intent.direction, [0.; 3]);
        assert!(p.state_log.iter().all(|&(seq, _, _)| seq > prior_sequence));
    }

    #[test]
    fn automatic_jump_feedback_skips_disabled_states_without_stopping_gravity() {
        for (disabled, name, expected) in [
            (5, "Freefall", vec![3, 7, 8]),
            (7, "Landed", vec![3, 5, 8]),
            (8, "Running", vec![3, 5, 7]),
        ] {
            let world = received_world(7.);
            let parents = test_parents();
            let mut p = LocalPrediction::default();
            let toggle = |sequence, enabled| serde_json::json!({
                "sequence":sequence, "kind":"SetStateEnabled", "instance_id":"1:5",
                "state":name, "state_value":disabled, "enabled":enabled
            });
            let controls = [toggle(1, false), serde_json::json!({
                "sequence":2, "kind":"Jump", "instance_id":"1:5", "jump_settings":{"JumpPower":50}
            })];
            p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.).unwrap();
            for tick in 1..=60 {
                let inputs: &[_] = if tick == 1 { &controls } else { &[] };
                let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true,
                    inputs, 1. + tick as f64 / 60.).unwrap().unwrap();
                assert_ne!(frame.wire_humanoid_state(), disabled, "{name}");
            }
            assert!(p.last_frame().unwrap().grounded);
            assert_eq!(p.state_log.iter().map(|&(_, s, _)| s).collect::<Vec<_>>(), expected, "{name}");
            p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[toggle(3, true)], 2.02).unwrap();
            assert_eq!(p.feedback().unwrap()["state"]["value"], 8);
        }
    }

    #[test]
    fn jump_and_landing_states_reach_the_sent_frames_and_feedback_in_order() {
        let world = received_world(7.0);
        let parents = test_parents();
        let mut prediction = LocalPrediction::default();
        let jump = [serde_json::json!({"sequence":1,"kind":"Jump","instance_id":"1:5",
            "jump_settings":{"JumpPower":50}})];
        prediction.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0).unwrap();
        let mut wire = Vec::new();
        for tick in 1..=90 {
            let now = 1.0 + tick as f64 / 60.0;
            let intents: &[serde_json::Value] = if tick == 20 { &jump } else { &[] };
            let frame = prediction.advance(&world.view(), &parents, "1:2", 42, 7, true, intents, now).unwrap().unwrap();
            if wire.last() != Some(&frame.wire_humanoid_state()) {
                wire.push(frame.wire_humanoid_state());
            }
        }
        // Standing, then the jump: Jumping and Landed each last one 240 Hz step, yet
        // the sent frames report both, in order.
        assert_eq!(wire, vec![8, 3, 5, 7, 8]);
        let feedback = prediction.feedback().unwrap();
        let states: Vec<u64> = feedback["state_transitions"].as_array().unwrap().iter()
            .map(|row| row[1].as_u64().unwrap()).collect();
        assert_eq!(states, vec![3, 5, 7, 8]);
        assert_eq!(feedback["state"]["value"], 8);
    }

    #[test]
    fn workspace_authority_mode_server_is_enum_value_zero() {
        // Enum.AuthorityMode: Server = 0, Automatic = 1 (API dump). There is no
        // replicated "ServerAuthorityMode" property.
        let enum_item = |value: i64, name: &str| serde_json::json!({"$enum":{"enum":"AuthorityMode","value":value,"name":name}});
        assert_eq!(authority_mode_is_server(&enum_item(0, "Server")), Some(true));
        assert_eq!(authority_mode_is_server(&enum_item(1, "Automatic")), Some(false));
        assert_eq!(authority_mode_is_server(&serde_json::json!(0)), Some(true));
        assert_eq!(authority_mode_is_server(&serde_json::json!("Automatic")), Some(false));
        assert_eq!(authority_mode_is_server(&serde_json::json!(true)), None);
        let mut evidence = evidence();
        assert!(evidence.eligible());
        evidence.server_authority_mode = Some(ReceivedFlag { value: true, source: EvidenceSource::ServerReplication });
        // Server authority: the client still predicts its character (and
        // reconciles with the server's poses) but sends no physics.
        assert!(evidence.eligible());
        assert!(evidence.server_authority());
    }

    #[test]
    fn predicted_root_turns_like_a_humanoid_and_feedback_matches_the_sent_frame() {
        let world = received_world(7.0);
        let view = world.view();
        let mut prediction = LocalPrediction::default();
        let mut sequence = 0u64;
        let mut now = 1.0;
        let mut run = |prediction: &mut LocalPrediction, intents: Vec<serde_json::Value>, seconds: f64| {
            let first_walk = sequence == 0;
            let mut saw_turn = false;
            let mut intents = intents;
            let mut frame = None;
            for step in 0..(seconds * 120.0).round() as usize {
                let batch: Vec<_> = if step == 0 { std::mem::take(&mut intents) } else { Vec::new() };
                let batch: Vec<_> = batch.into_iter().map(|mut intent| {
                    sequence += 1;
                    intent["sequence"] = serde_json::json!(sequence);
                    intent
                }).collect();
                frame = prediction.advance(&view, &test_parents(), "1:2", 42, 7, true, &batch, now).unwrap();
                if first_walk {
                    let path = prediction.contact_path();
                    if frame.as_ref().unwrap().fixed_steps == 0 {
                        assert!(path.is_empty());
                    } else {
                        assert!(path[0].yaw > 0.);
                        assert_eq!(path.last().unwrap().yaw, 0.);
                        saw_turn = true;
                    }
                }
                now += 1.0 / 120.0;
            }
            assert!(!first_walk || saw_turn);
            frame.unwrap()
        };
        let yaw = |frame: &PredictionFrame| prediction_facing::yaw_of(frame.rotation).unwrap().to_degrees();
        let facing = |extra: serde_json::Value| {
            let mut value = serde_json::json!({"humanoid_id":"1:5","auto_rotate":true,"sit":false,"platform_stand":false,"state":8,"camera":null});
            for (key, item) in extra.as_object().unwrap() { value[key] = item.clone(); }
            value
        };
        let walk = |vector: [f64; 3], extra: serde_json::Value| serde_json::json!({"kind":"Move","instance_id":"1:5",
            "vector":vector,"relative_to_camera":false,"facing":facing(extra)});
        // Walking +X from facing -Z turns toward yaw -90, fast but not at once.
        let first = run(&mut prediction, vec![walk([1., 0., 0.], serde_json::json!({}))], 0.1);
        assert!((-70.0..-30.0).contains(&yaw(&first)), "{}", yaw(&first));
        let settled = run(&mut prediction, vec![], 0.9);
        assert!((yaw(&settled) + 90.0).abs() < 0.1, "{}", yaw(&settled));
        // What Lua sees in HumanoidRootPart.CFrame is the frame that is sent.
        let feedback = prediction.feedback().unwrap();
        let pose = &feedback["engine_poses"]["frames"][0]["cframe"]["$cframe"]["rotation"];
        assert_eq!(pose, &serde_json::json!(settled.rotation));
        assert_eq!(prediction.report()["frame"]["rotation"], serde_json::json!(settled.rotation));
        // The sent root frame carries that rotation: packed, and decoded the way Rove
        // decodes other clients' frames, it is the same turned orientation.
        let packed = crate::physics_sender::encode_rotation(settled.rotation).unwrap();
        let payload = crate::physics_sender::encode_root_frame_with_rotation(settled.binding.root_part_id,
            1, 1, settled.position, settled.rotation, settled.velocity, settled.grounded).unwrap();
        assert!(payload.windows(6).any(|w| w == packed));
        let hex: String = packed.iter().map(|b| format!("{b:02x}")).collect();
        let decoded = unpack_hex_quaternion_matrix(&hex).unwrap();
        for (a, b) in decoded.iter().zip(settled.rotation) { assert!((a - b).abs() < 1e-3, "{decoded:?}"); }
        // Standing still keeps the facing.
        let idle = run(&mut prediction, vec![walk([0.; 3], serde_json::json!({}))], 0.5);
        assert!((yaw(&idle) + 90.0).abs() < 0.1);
        // AutoRotate off: walking does not turn the root.
        let off = run(&mut prediction, vec![walk([-1., 0., 0.], serde_json::json!({"auto_rotate":false}))], 0.5);
        assert!((yaw(&off) + 90.0).abs() < 0.1 && off.position[0] < settled.position[0]);
        // Turning it back on through a Facing write resumes the turn (short way round).
        let on = run(&mut prediction, vec![serde_json::json!({"kind":"Facing","instance_id":"1:5","player_id":"1:2",
            "character_id":"1:3","facing":facing(serde_json::json!({}))})], 1.0);
        assert!((yaw(&on).abs() - 90.0).abs() < 0.1, "{}", yaw(&on));
        // Seated and PlatformStand Humanoids do not turn, and do not walk either
        // (an observer saw a seated Rove character walk at WalkSpeed 16).
        let before_sit = run(&mut prediction, vec![], 0.2);
        let seated = run(&mut prediction, vec![walk([0., 0., 1.], serde_json::json!({"sit":true,"state":13}))], 0.3);
        assert!((yaw(&seated) - 90.0).abs() < 0.1);
        let moved = |a: &PredictionFrame, b: &PredictionFrame| (a.position[0] - b.position[0]).hypot(a.position[2] - b.position[2]);
        assert!(moved(&seated, &before_sit) < 0.05, "seated moved {}", moved(&seated, &before_sit));
        let standing = run(&mut prediction, vec![walk([0., 0., 1.], serde_json::json!({"platform_stand":true}))], 0.3);
        assert!((yaw(&standing) - 90.0).abs() < 0.1);
        assert!(moved(&standing, &seated) < 0.05, "platform-standing moved {}", moved(&standing, &seated));
        // Standing up again walks at once.
        let walking = run(&mut prediction, vec![walk([0., 0., 1.], serde_json::json!({"auto_rotate":false}))], 0.3);
        assert!(moved(&walking, &standing) > 3.0, "walked only {}", moved(&walking, &standing));
        // Shift lock (RotationType CameraRelative): face the camera at once, even idle.
        let camera = [0., 0., -1., 0., 1., 0., 1., 0., 0.]; // CFrame.Angles(0, -pi/2, 0): looking along +X
        let locked = run(&mut prediction, vec![walk([0.; 3], serde_json::json!({"camera":camera}))], 1.0 / 120.0);
        let expected = prediction_facing::yaw_of(camera).unwrap().to_degrees();
        assert!((yaw(&locked) - expected).abs() < 1e-6, "{} {}", yaw(&locked), expected);
        // A foreign Facing target is rejected.
        let before = prediction.report()["rejected_intents"].as_u64().unwrap();
        run(&mut prediction, vec![serde_json::json!({"kind":"Facing","instance_id":"1:9","player_id":"1:2",
            "character_id":"1:3","facing":facing(serde_json::json!({"auto_rotate":false}))})], 1.0 / 120.0);
        assert_eq!(prediction.report()["rejected_intents"].as_u64().unwrap(), before + 1);
    }

    #[test]
    fn interrupted_walk_resumes_on_recovery_and_accepts_cancellation_while_waiting() {
        let world = received_world(7.);
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        let walk = serde_json::json!({"sequence":1,"kind":"MoveTo","instance_id":"1:5","vector":[6,0,0]});
        p.advance(&world.view(), &parents, "1:2", 42, 7, false, &[walk], 1.).unwrap();
        assert!(p.feedback().is_none());
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 2.).unwrap();
        let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 2.1).unwrap().unwrap();
        assert!(frame.position[0] > 1.);
        let cancel = serde_json::json!({"sequence":2,"kind":"Move","instance_id":"1:5",
            "vector":[-1,0,0],"relative_to_camera":false});
        p.advance(&world.view(), &parents, "1:2", 42, 7, false, &[cancel], 3.).unwrap();
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 10.).unwrap();
        assert!(p.move_to.is_none() && p.move_to_result.is_none());
    }

    #[test]
    fn walk_timeout_samples_the_deadline_without_stopping_a_body_mover() {
        let world = received_world(7.);
        let parents = test_parents();
        for (goal, reached) in [(2., true), (4., false)] {
            let mut p = LocalPrediction::default();
            let walk = serde_json::json!({"sequence":1,"kind":"MoveTo","instance_id":"1:5","vector":[goal,0,0]});
            p.advance(&world.view(), &parents, "1:2", 42, 7, false, &[walk], 1.).unwrap();
            let mover = serde_json::json!({"sequence":2,"kind":"BodyMoverVelocity","root_id":"1:6",
                "player_id":"1:2","character_id":"1:3","velocity":[20.,0.,0.]});
            p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[mover], 8.9).unwrap();
            let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 9.1).unwrap().unwrap();
            assert!((frame.position[0] - 4.).abs() < 1e-6, "{:?}", frame.position);
            assert_eq!(p.move_to_result, Some((1, reached)));
        }
    }

    #[test]
    fn walk_deadline_splits_a_late_frame_before_reporting_arrival() {
        let world = received_world(7.);
        let parents = test_parents();
        for (x, reached) in [(2., true), (3., false)] {
            let mut p = LocalPrediction::default();
            let walk = serde_json::json!({"sequence":1,"kind":"MoveTo","instance_id":"1:5","vector":[x,0,0]});
            p.advance(&world.view(), &parents, "1:2", 42, 7, false, &[walk], 1.).unwrap();
            p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 8.9).unwrap();
            let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 9.1).unwrap().unwrap();
            assert_eq!(frame.fixed_steps, 48);
            assert!((frame.position[0] - 1.6).abs() < 1e-6, "{:?}", frame.position);
            assert_eq!(p.move_to_result, Some((1, reached)));
            assert_eq!(p.feedback().unwrap()["move_input"], serde_json::json!([0., 0., 0.]));
            p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 9.2).unwrap();
            assert_eq!((p.completed_move_to, p.expired_move_to), (reached as u64, (!reached) as u64));
        }
    }

    #[test]
    fn walk_arrival_on_last_frame_before_timeout_is_not_lost() {
        let world = received_world(7.);
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        let walk = serde_json::json!({"sequence":1,"kind":"MoveTo","instance_id":"1:5","vector":[2,0,0]});
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[walk], 1.).unwrap();
        p.advance(&world.view(), &parents, "1:2", 42, 7, false, &[], 8.).unwrap();
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 8.85).unwrap();
        let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 8.95).unwrap().unwrap();
        assert!((frame.position[0] - 2.).abs() <= 1.);
        assert_eq!(p.move_to_result, Some((1, true)));
        assert_eq!(p.feedback().unwrap()["move_input"], serde_json::json!([0., 0., 0.]));
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 9.05).unwrap();
        assert_eq!((p.completed_move_to, p.expired_move_to), (1, 0));
    }

    #[test]
    fn seated_walk_does_not_finish_at_the_pre_weld_spawn_pose() {
        let world = head_primary_world(7, true);
        let mut p = LocalPrediction::default();
        let walk = serde_json::json!({"sequence":1,"kind":"MoveTo","instance_id":"1:5","vector":[0,0,0]});
        let frame = p.advance(&world.view(), &test_parents(), "1:2", 42, 7, true, &[walk], 1.).unwrap().unwrap();
        assert_eq!(frame.position, [10., 3., 10.]);
        assert!(p.move_to.is_some() && p.move_to_result.is_none());
    }

    #[test]
    fn server_walk_deadline_limits_held_input_across_step_wrap() {
        let mut world = received_world(7.);
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":11,"actions":[
            {"kind":"set","sequence":11,"id":"1:4","fields":{"AuthorityMode":0}}
        ]})).unwrap();
        let parents = test_parents();
        for (x, reached) in [(2., true), (3., false)] {
            let mut p = LocalPrediction::default();
            let walk = serde_json::json!({"sequence":1,"kind":"MoveTo","instance_id":"1:5","vector":[x,0,0]});
            p.advance(&world.view(), &parents, "1:2", 42, 7, false, &[walk], 1.).unwrap();
            p.input_target = Some((u32::MAX - 15, 1));
            p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 8.9).unwrap();
            p.input_target = Some((32, 2));
            let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 9.1).unwrap().unwrap();
            assert_eq!(frame.fixed_steps, 48);
            assert!((frame.position[0] - 1.6).abs() < 1e-6, "{:?}", frame.position);
            assert_eq!(p.move_to_result, Some((1, reached)));
            assert_eq!(p.feedback().unwrap()["move_input"], serde_json::json!([0., 0., 0.]));
        }
    }

    #[test]
    fn server_walk_overshoot_during_catch_up() {
        let mut world = received_world(7.);
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":11,"actions":[
            {"kind":"set","sequence":11,"id":"1:4","fields":{"AuthorityMode":0}}
        ]})).unwrap();
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        p.input_target = Some((100, 1));
        let walk = [serde_json::json!({"sequence":1,"kind":"MoveTo","instance_id":"1:5","vector":[2,0,0]})];
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &walk, 1.).unwrap();
        for tick in 2..=3 {
            p.input_target = Some((100 + 60 * (tick - 1) as u32, tick));
            let now = 1. + (tick - 1) as f64 * 0.25;
            let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], now).unwrap().unwrap();
            assert!((frame.position[0] - 2.).abs() < 1e-6, "{:?}", frame.position);
            assert_eq!(p.move_to_result, Some((1, true)));
        }
    }

    #[test]
    fn coarse_walk_corrects_for_sideways_conveyor_during_the_frame() {
        use serde_json::json;
        let mut world = received_world(7.);
        world.apply_delta(&json!({"version":1,"delta":true,"sequence":11,"actions":[
            {"kind":"set","sequence":11,"id":"1:7","fields":{
                "AssemblyLinearVelocity":{"$vector3":[0,0,6]}}}
        ]})).unwrap();
        let mut p = LocalPrediction::default();
        let parents = test_parents();
        let walk = json!({"sequence":1,"kind":"MoveTo","instance_id":"1:5","vector":[2,0,0]});
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[walk], 1.).unwrap();
        let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.25).unwrap().unwrap();
        assert!((frame.position[0] - 2.).hypot(frame.position[2]) < 0.1, "{:?}", frame.position);
        assert_eq!(p.move_to_result, Some((1, true)));
        let next = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.35).unwrap().unwrap();
        assert!((next.position[2] - frame.position[2] - 0.6).abs() < 1e-5);
    }

    #[test]
    fn coarse_frames_reach_walk_target_without_clamping_manual_motion() {
        let world = received_world(7.);
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        let walk = [serde_json::json!({"sequence":1,"kind":"MoveTo","instance_id":"1:5","vector":[6,0,0]})];
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &walk, 1.).unwrap();
        for i in 1..=4 {
            let now = 1. + i as f64 * 0.25;
            let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], now).unwrap().unwrap();
            assert!(frame.position[0] <= 6.0001, "overshot goal at {:?}", frame.position);
        }
        assert_eq!(p.move_to_result, Some((1, true)));
        assert_eq!(p.completed_move_to, 1);
        let manual = [serde_json::json!({"sequence":2,"kind":"Move","instance_id":"1:5",
            "vector":[-1,0,0],"relative_to_camera":false})];
        let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &manual, 2.25).unwrap().unwrap();
        assert!((frame.position[0] - 2.).abs() < 0.001, "{:?}", frame.position);
    }

    #[test]
    fn move_to_turns_the_root_toward_its_target() {
        let world = received_world(7.0);
        let view = world.view();
        let mut prediction = LocalPrediction::default();
        let mut now = 1.0;
        let intent = serde_json::json!({"sequence":1,"kind":"MoveTo","instance_id":"1:5","vector":[0,0,30]});
        let mut frame = prediction.advance(&view, &test_parents(), "1:2", 42, 7, true, &[intent], now).unwrap();
        for _ in 0..75 {
            now += 1.0 / 120.0;
            frame = prediction.advance(&view, &test_parents(), "1:2", 42, 7, true, &[], now).unwrap();
        }
        // Target is +Z: yaw 180, reached by turning (0.62 s closes all but ~1.3 degrees).
        let frame = frame.unwrap();
        assert!(frame.position[2] > 5.0);
        let yaw = prediction_facing::yaw_of(frame.rotation).unwrap().to_degrees();
        assert!(yaw.abs() > 177.5, "{yaw}");
    }

    fn test_parents() -> HashMap<String, String> {
        HashMap::from([
            ("Part".into(), "BasePart".into()),
            ("SpawnLocation".into(), "Part".into()),
        ])
    }

    #[test]
    fn preview_edges_and_terrain_cannot_move_workspace_colliders() {
        use serde_json::json;
        for (root, joint, x) in [("1:4","1:4",22.), ("1:8","1:4",40.), ("1:4","1:8",40.)] {
            let mut snapshot = received_world(7.).to_snapshot();
            snapshot["nodes"].as_array_mut().unwrap().extend([
                json!({"id":"1:8","class_name":"WorldModel","parent":"1:4","properties":{}}),
                json!({"id":"1:9","class_name":"Terrain","parent":"1:8","properties":{
                    "Size":{"$vector3":[100,100,100]}}}),
                json!({"id":"1:10","class_name":"Part","parent":root,"properties":{
                    "Anchored":true,"CanCollide":false,"CFrame":{"position":[20,4,0],"rotation_id":2}}}),
                json!({"id":"1:11","class_name":"Part","parent":"1:4","properties":{
                    "Anchored":false,"CanCollide":true,"Size":{"$vector3":[1,1,1]},
                    "CFrame":{"position":[40,4,0],"rotation_id":2}}}),
                json!({"id":"1:12","class_name":"Weld","parent":joint,"properties":{
                    "Part0":{"$ref":"1:10"},"Part1":{"$ref":"1:11"},
                    "C0":{"position":[2,0,0],"rotation_id":2},"C1":{"position":[0,0,0],"rotation_id":2}}}),
            ]);
            let world = rove_client_core::world::WorldStore::from_snapshot(&snapshot).unwrap();
            let surfaces = received_surfaces_excluding(&world.view(), &test_parents(), Some("1:3"), Some("1:6"));
            assert!(surfaces.iter().any(|c| c.center==[x,4.,0.]), "root {root} joint {joint}");
            assert_eq!(surfaces.len(), 2, "preview terrain");
        }
    }

    #[test]
    fn preview_seat_cannot_capture_a_workspace_character() {
        let mut source = head_primary_world(7, true).to_snapshot();
        let nodes = source["nodes"].as_array_mut().unwrap();
        nodes.push(serde_json::json!({"id":"1:88","class_name":"WorldModel","parent":"1:4","properties":{}}));
        nodes.iter_mut().find(|node| node["id"]=="1:30").unwrap()["parent"] = serde_json::json!("1:88");
        let world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let mut p = LocalPrediction::default();
        p.note_weld("1:31");
        p.advance(&world.view(), &test_parents(), "1:2", 42, 7, true, &[], 1.).unwrap().unwrap();
        assert!(p.seated_on.is_none());
    }

    #[test]
    fn nested_preview_is_not_a_received_floor_or_walk_target() {
        let mut snapshot = received_world(7.).to_snapshot();
        let nodes = snapshot["nodes"].as_array_mut().unwrap();
        nodes.push(serde_json::json!({"id":"1:8","class_name":"WorldModel","parent":"1:4","properties":{}}));
        nodes.push(serde_json::json!({"id":"1:9","class_name":"Folder","parent":"1:8","properties":{}}));
        nodes.push(serde_json::json!({"id":"1:10","class_name":"Part","parent":"1:9","properties":{
            "Anchored":true,"CanCollide":true,"Size":{"$vector3":[10,1,10]},
            "CFrame":{"position":[0,3,0],"rotation_id":2}
        }}));
        let world = rove_client_core::world::WorldStore::from_snapshot(&snapshot).unwrap();
        let parents = test_parents();
        let view = world.view();
        let surfaces = received_surfaces_excluding(&view, &parents, Some("1:3"), Some("1:6"));
        assert_eq!(surfaces.len(), 1, "preview floor shouldn't collide");
        let mut target = MoveToState { pending_rotation: false, climbed: false, target: [0.;3], part: Some("1:10".into()), local: None, started_at: 1., sequence: 1 };
        assert!(target.resolve(&view, &parents, "1:4").is_none());
    }

    #[test]
    fn relative_move_to_binds_the_first_received_rotation_once() {
        let mut world = received_world(7.);
        let mut target = MoveToState { pending_rotation: true, climbed: false,
            target: [0.,2.,0.], part: Some("1:7".into()), local: None, started_at: 1., sequence: 1 };
        for (sequence, selector, expected) in [
            (11, 3, [8.,4.,-3.]), (12, 2, [8.,2.,-5.])
        ] {
            world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":sequence,"actions":[
                {"kind":"set","sequence":sequence,"id":"1:7","fields":{
                    "CFrame":{"position":[8,2,-3],"rotation_id":selector}
                }}
            ]})).unwrap();
            assert_eq!(target.resolve(&world.view(), &test_parents(), "1:4"), Some(expected));
            assert_eq!(target.target, [0.,0.,-2.]);
        }
    }

    #[test]
    fn relative_move_to_tracks_components_between_vm_samples() {
        let mut world = received_world(7.);
        let mut target = MoveToState { pending_rotation: true, climbed: false,
            target: [0.,2.,0.], part: Some("1:7".into()), local: None, started_at: 1., sequence: 1 };
        for (sequence, fields, expected) in [
            (11, serde_json::json!({"CFrame":{"position":[1,2,3]}}), None),
            (12, serde_json::json!({"Position":{"$vector3":[8,2,-3]}}), None),
            (13, serde_json::json!({"Orientation":[90,0,0]}), Some([8.,4.,-3.])),
            (14, serde_json::json!({"Rotation":[0,90,0]}), Some([6.,2.,-3.])),
            (15, serde_json::json!({"Position":[4,2,1]}), Some([2.,2.,1.])),
            (16, serde_json::json!({"ReplicationPV":{"position":[1,2,3],"rotation_id":2}}), Some([1.,2.,1.])),
            (17, serde_json::json!({"Orientation":[0,0]}), None),
        ] {
            world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":sequence,"actions":[
                {"kind":"set","sequence":sequence,"id":"1:7","fields":fields}
            ]})).unwrap();
            assert_eq!(target.resolve(&world.view(), &test_parents(), "1:4"), expected, "step {sequence}");
            assert_eq!(target.pending_rotation, sequence < 13);
        }
    }

    #[test]
    fn relative_move_to_center_works_before_rotation_arrives() {
        let mut world = received_world(7.);
        let mut target = MoveToState { pending_rotation: false, climbed: false, target: [0.;3], part: Some("1:7".into()),
            local: None, started_at: 1., sequence: 1 };
        let parents = test_parents();
        let resolve = |target: &mut MoveToState, world: &rove_client_core::world::WorldStore|
            target.resolve(&world.view(), &parents, "1:4");
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":11,"actions":[
            {"kind":"set","sequence":11,"id":"1:7","fields":{"CFrame":{"position":[7,2,-3]}}}
        ]})).unwrap();
        assert_eq!(resolve(&mut target, &world), Some([7.,2.,-3.]));
        assert_eq!(target.resolve(&world.view(), &parents, "other"), None);
        target.target = [1.,0.,0.];
        assert_eq!(resolve(&mut target, &world), None);
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":12,"actions":[
            {"kind":"set","sequence":12,"id":"1:7","fields":{"CFrame":{"position":[8,2,-3],"rotation_id":2}}}
        ]})).unwrap();
        assert_eq!(resolve(&mut target, &world), Some([9.,2.,-3.]));
        target.target = [0.;3];
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":13,"actions":[
            {"kind":"set","sequence":13,"id":"1:7","fields":{"CFrame":{"position":[8,2,-3],"rotation":[0,0,0]}}}
        ]})).unwrap();
        assert_eq!(resolve(&mut target, &world), None);
    }

    #[test]
    fn relative_move_to_requires_a_valid_received_part_pose_in_the_same_workspace() {
        let mut world = received_world(7.);
        let mut target = MoveToState { pending_rotation: false, climbed: false, target: [2., 3., 4.], part: Some("1:7".into()), local: None, started_at: 1., sequence: 1 };
        assert_eq!(target.resolve(&world.view(), &test_parents(), "1:4"), Some([2., 2.5, 4.]));
        assert_eq!(target.resolve(&world.view(), &test_parents(), "other"), None);
        target.part = Some("1:3".into());
        assert_eq!(target.resolve(&world.view(), &test_parents(), "1:4"), None);
        target.part = Some("1:7".into());
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":11,"actions":[
            {"kind":"set","sequence":11,"id":"1:7","fields":{"CFrame":{"position":[0,0,0],"rotation":[0,0,0,0,0,0,0,0,0]}}}
        ]})).unwrap();
        assert_eq!(target.resolve(&world.view(), &test_parents(), "1:4"), None);
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":12,"actions":[
            {"kind":"remove","sequence":12,"id":"1:7"}
        ]})).unwrap();
        assert_eq!(target.resolve(&world.view(), &test_parents(), "1:4"), None);
    }

    #[test]
    fn unrelated_world_updates_do_not_reset_local_motion() {
        let world = received_world(7.0);
        let mut prediction = LocalPrediction::default();
        let intent = serde_json::json!({"sequence":1,"kind":"Move","instance_id":"1:5",
            "vector":[1,0,0],"relative_to_camera":false});
        prediction
            .advance(
                &world.view(),
                &test_parents(),
                "1:2",
                42,
                7,
                true,
                &[intent],
                1.0,
            )
            .unwrap();
        let mut source = world.to_snapshot();
        source["sequence"] = serde_json::json!(11);
        let updated = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let first = prediction
            .advance(
                &updated.view(),
                &test_parents(),
                "1:2",
                42,
                7,
                true,
                &[],
                1.05,
            )
            .unwrap()
            .unwrap();
        assert!(first.position[0] > 0.6);
        source["sequence"] = serde_json::json!(12);
        let updated = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let second = prediction
            .advance(
                &updated.view(),
                &test_parents(),
                "1:2",
                42,
                7,
                true,
                &[],
                1.10,
            )
            .unwrap()
            .unwrap();
        assert!(second.position[0] > first.position[0] + 0.6);
        assert!(prediction.report()["fixed_steps"].as_u64().unwrap() > 0);
        // Losing ownership must immediately stop producing frames.
        assert!(prediction
            .advance(
                &received_world(8.).view(),
                &test_parents(),
                "1:2",
                42,
                7,
                true,
                &[],
                1.12
            )
            .unwrap()
            .is_none());
    }

    #[test]
    fn streamed_raw_properties_use_verified_defaults_without_modifying_the_world() {
        let mut source = received_world(7.).to_snapshot();
        for node in source["nodes"].as_array_mut().unwrap() {
            match node["id"].as_str().unwrap() {
                "1:3" => node["properties"]["PrimaryPart"] = serde_json::json!({"$ref":"1:6"}),
                "1:4" => {
                    node["top_container_flags"] = serde_json::json!([true, false]);
                }
                "1:5" => {
                    node["received_creation_complete"] = serde_json::json!(true);
                }
                "1:6" => {
                    node["received_creation_complete"] = serde_json::json!(true);
                    node.as_object_mut().unwrap().remove("name");
                    node["properties"]["Name"] =
                        serde_json::json!({"$bytes_hex":"48756d616e6f6964526f6f7450617274"});
                    let properties = node["properties"].as_object_mut().unwrap();
                    properties.remove("Anchored");
                    properties.remove("AssemblyRootPart");
                    let size = properties.remove("Size").unwrap();
                    properties.insert("size".into(), size);
                    properties.remove("CFrame");
                    properties.insert(
                        "ReplicationPV".into(),
                        serde_json::json!({"position":[0,5,0],"rotation":1}),
                    );
                }
                _ => {}
            }
        }
        let world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let before = world.to_snapshot();
        let snapshot =
            received_snapshot(&world.view(), &test_parents(), "1:2", 42, 7, true, 1.).unwrap();
        assert!(snapshot.evidence.eligible());
        assert_eq!(
            snapshot.evidence.anchored.unwrap().source,
            EvidenceSource::VerifiedConstructorDefault
        );
        assert_eq!(snapshot.body.center, [0., 5., 0.]);
        assert!(snapshot.gravity > 190.);
        assert_eq!(world.to_snapshot(), before);
        // Workspace resolves its pinned default Gravity (196.2) even without
        // explicit Gravity or top_container_flags.
        let mut default_ws = source.clone();
        for node in default_ws["nodes"].as_array_mut().unwrap() {
            if node["id"] == "1:4" {
                node.as_object_mut().unwrap().remove("top_container_flags");
                node["properties"]
                    .as_object_mut()
                    .unwrap()
                    .remove("Gravity");
            }
        }
        let default_ws = rove_client_core::world::WorldStore::from_snapshot(&default_ws).unwrap();
        let ws_snapshot =
            received_snapshot(&default_ws.view(), &test_parents(), "1:2", 42, 7, true, 1.)
                .unwrap();
        assert!((ws_snapshot.gravity - 196.2).abs() < 1e-9);

        // Incomplete creation on non-Workspace instances still withholds defaults.
        let mut unknown = source.clone();
        for node in unknown["nodes"].as_array_mut().unwrap() {
            if node["id"] == "1:5" {
                node.as_object_mut()
                    .unwrap()
                    .remove("received_creation_complete");
                node["properties"]
                    .as_object_mut()
                    .unwrap()
                    .remove("WalkSpeed");
            }
        }
        let unknown = rove_client_core::world::WorldStore::from_snapshot(&unknown).unwrap();
        assert!(
            received_snapshot(&unknown.view(), &test_parents(), "1:2", 42, 7, true, 1.).is_none()
        );
    }

    #[test]
    fn live_hitch_caps_simulation_and_counts_dropped_time() {
        let world = received_world(7.);
        let mut prediction = LocalPrediction::default();
        prediction
            .advance(&world.view(), &test_parents(), "1:2", 42, 7, true, &[], 1.)
            .unwrap();
        let frame = prediction
            .advance(&world.view(), &test_parents(), "1:2", 42, 7, true, &[], 3.)
            .unwrap()
            .unwrap();
        assert!(frame.simulated_seconds <= 0.25 + 1e-9);
        assert!(frame.dropped_seconds >= 1.75);
    }

    #[test]
    fn position_only_receipt_preserves_heading_but_repeated_axes_correct_it() {
        use serde_json::json;
        let mut world = received_world(7.);
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        let turned = [0.,0.,1.,0.,1.,0.,-1.,0.,0.];
        let original = [1.,0.,0.,0.,1.,0.,0.,0.,1.];
        for (seq, fields, expected) in [
            (11,json!({"CFrame":{"position":[0,2,0],"rotation_id":2}}),original),
            (12,json!({"Position":[3,2,0]}),turned),
            (13,json!({"Orientation":[0,0,0]}),original),
            (14,json!({"Position":[4,2,0]}),turned),
            (15,json!({"Orientation":[0,0,0]}),original),
            (16,json!({"CFrame":{"position":[5,2,0],"rotation_id":2}}),original),
        ] {
            if let Some(sim) = p.simulator.as_mut() {
                sim.rotation = turned;
            }
            let actions = json!([{"kind":"set","sequence":seq,"id":"1:6","fields":fields}]);
            world.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":actions})).unwrap();
            p.observe_replication(&make_session_record(131,seq,actions));
            let frame = p.advance(&world.view(),&parents,"1:2",42,7,true,&[],
                1. + (seq-11) as f64 * 0.01).unwrap().unwrap();
            assert_eq!(frame.rotation,expected,"sequence {seq}");
        }
    }

    #[test]
    fn split_character_turn_keeps_motion_and_position_receipts_correct_it() {
        use serde_json::json;
        let mut world = received_world(7.);
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        let intent = json!({"sequence":1,"kind":"Move","instance_id":"1:5",
            "vector":[1,0,0],"relative_to_camera":false});
        p.advance(&world.view(),&parents,"1:2",42,7,true,&[intent],1.).unwrap();
        let first = p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.05).unwrap().unwrap();
        assert!(first.position[0] > 0.6);
        let builds = p.collider_builds;
        for (seq,fields) in [
            (11,json!({"Orientation":[0,90,0]})),
            (12,json!({"Position":{"$vector3":[5,2,0]}})),
            (13,json!({"Position":[5,2,0]})),
        ] {
            let actions = json!([{"kind":"set","sequence":seq,"id":"1:6","fields":fields}]);
            world.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":actions})).unwrap();
            p.observe_replication(&make_session_record(131,seq,actions));
            let frame = p.advance(&world.view(),&parents,"1:2",42,7,true,&[],
                1.05 + (seq-10) as f64 * 0.05).unwrap().unwrap();
            assert_eq!(p.last_received_pose.unwrap().1, Some([0.,0.,1.,0.,1.,0.,-1.,0.,0.]));
            if seq == 11 {
                assert!(frame.position[0] > first.position[0]+0.6);
                assert!(!p.resets.contains_key("reconciled"));
                assert_eq!(p.collider_builds, builds);
            } else {
                assert_eq!(p.last_received_pose.unwrap().0, [5.,2.,0.]);
                assert_eq!(p.resets["reconciled"],seq-11);
            }
        }
    }

    #[test]
    fn character_receipts_choose_current_velocity_and_reliable_pose_on_ties() {
        use serde_json::json;
        let mut world = received_world(7.);
        for (seq, fields, x, speed) in [
            (11, json!({"AssemblyLinearVelocity":[1,0,0]}), 0., 1.),
            (12, json!({"ReplicationPV":{"position":[2,2,0],"rotation":1,
                "decoded_velocities":[[3,0,0],[0,0,0]]}}), 2., 3.),
            (13, json!({"AssemblyLinearVelocity":[4,0,0]}), 2., 4.),
            (14, json!({"CFrame":{"position":[5,2,0],"rotation_id":2},
                "ReplicationPV":{"position":[9,2,0],"rotation":1,"decoded_velocities":[[6,0,0],[0,0,0]]},
                "AssemblyLinearVelocity":[7,0,0]}), 5., 7.),
            (15, json!({"ReplicationPV":{"position":[6,2,0],"rotation":1,
                "packed_velocities":[[32,0x7ff00000u32],null]}}), 6., 2.),
            (16, json!({"Rotation":[0,90,0]}), 6., 2.),
            (17, json!({"Position":[7,2,0]}), 7., 7.),
        ] {
            world.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":"1:6","fields":fields}
            ]})).unwrap();
            let snap = received_snapshot(&world.view(), &test_parents(), "1:2", 42, 7, true, 1.).unwrap();
            assert_eq!(snap.body.center[0], x, "sequence {seq}");
            assert_eq!(snap.body.velocity[0], speed, "sequence {seq}");
        }
    }

    #[test]
    fn received_character_snapshot_drives_detached_prediction() {
        let world = received_world(7.0);
        let snapshot =
            received_snapshot(&world.view(), &test_parents(), "1:2", 42, 7, true, 1.0).unwrap();
        assert!(snapshot.evidence.assembly_root_confirmed);
        assert!(snapshot.body.grounded);
        assert_eq!(snapshot.body.half_size, [1.0, 2.0, 1.0]);
        assert_eq!(
            snapshot.surfaces,
            vec![Aabb::new([-10.0, -1.0, -10.0], [10.0, 0.0, 10.0]).unwrap()]
        );
        let mut simulator = LivePhysicsSimulator::from_received(snapshot).unwrap();
        simulator
            .advance(
                1.0,
                MovementIntent {
                    direction: [0.0; 3],
                },
            )
            .unwrap();
        let frame = simulator
            .advance(
                1.02,
                MovementIntent {
                    direction: [3.0, 0.0, 0.0],
                },
            )
            .unwrap();
        assert!(frame.position[0] > 0.0);
        assert!(!frame.server_acceptance_confirmed);

        let wrong_owner = received_world(8.0);
        let snapshot = received_snapshot(
            &wrong_owner.view(),
            &test_parents(),
            "1:2",
            42,
            7,
            true,
            1.0,
        )
        .unwrap();
        assert_eq!(
            LivePhysicsSimulator::from_received(snapshot).unwrap_err(),
            LivePhysicsError::MissingOrUntrustedAuthorityEvidence
        );
    }

    #[test]
    fn ordered_move_records_drive_only_the_received_humanoid() {
        let world = received_world(7.0);
        let mut prediction = LocalPrediction::default();
        let intents = [serde_json::json!({"sequence":1,"kind":"Move",
            "instance_id":"1:5","vector":[3,0,0],"relative_to_camera":false})];
        prediction
            .advance(
                &world.view(),
                &test_parents(),
                "1:2",
                42,
                7,
                true,
                &intents,
                1.0,
            )
            .unwrap();
        let frame = prediction
            .advance(
                &world.view(),
                &test_parents(),
                "1:2",
                42,
                7,
                true,
                &[],
                1.02,
            )
            .unwrap()
            .unwrap();
        assert!(frame.position[0] > 0.0);
        assert_eq!(prediction.report()["movement_cursor"], 1);

        let player_move = [serde_json::json!({"sequence":2,"kind":"Move",
            "instance_id":"1:2","vector":[0,0,-1],"relative_to_camera":false})];
        prediction
            .advance(
                &world.view(),
                &test_parents(),
                "1:2",
                42,
                7,
                true,
                &player_move,
                1.04,
            )
            .unwrap();
        assert_eq!(prediction.report()["movement_cursor"], 2);
        assert_eq!(prediction.report()["rejected_intents"], 0);

        let rejected = [serde_json::json!({"sequence":3,"kind":"Move",
            "instance_id":"other","vector":[3,0,0],"relative_to_camera":false})];
        prediction
            .advance(
                &world.view(),
                &test_parents(),
                "1:2",
                42,
                7,
                true,
                &rejected,
                1.06,
            )
            .unwrap();
        assert_eq!(prediction.report()["rejected_intents"], 1);
        assert!(prediction
            .advance(
                &world.view(),
                &test_parents(),
                "1:2",
                42,
                7,
                true,
                &rejected,
                1.08
            )
            .is_err());
    }

    #[test]
    fn camera_pitch_and_vertical_fallback_preserve_partial_input_strength() {
        let half = 0.5_f64;
        let vertical = (3.0_f64).sqrt() / 2.0;
        for rotation in [
            [0., vertical, half, 0., half, -vertical, -1., 0., 0.],
            [0., 1., 0., 0., 0., -1., -1., 0., 0.],
        ] {
            let camera = serde_json::json!({"rotation":rotation});
            let output = camera_relative_direction([0., 500., -0.25], Some(&camera)).unwrap();
            assert!((output[0] + 0.25).abs() < 1e-12);
            assert_eq!(output[1], 0.);
            assert!(output[2].abs() < 1e-12);
            let diagonal = camera_relative_direction([3., 0., -4.], Some(&camera)).unwrap();
            assert!((diagonal[0].hypot(diagonal[2]) - 1.).abs() < 1e-12);
        }
    }

    #[test]
    fn camera_relative_move_uses_captured_horizontal_orientation() {
        let world = received_world(7.0);
        let mut prediction = LocalPrediction::default();
        let intent = serde_json::json!({"sequence":1,"kind":"Move","instance_id":"1:5",
            "vector":[1,0,-1],"relative_to_camera":true,"camera":{
                "rotation":[1,0,0,0,1,0,0,0,1]}});
        prediction
            .advance(
                &world.view(),
                &test_parents(),
                "1:2",
                42,
                7,
                true,
                &[intent],
                1.0,
            )
            .unwrap();
        let frame = prediction
            .advance(
                &world.view(),
                &test_parents(),
                "1:2",
                42,
                7,
                true,
                &[],
                1.02,
            )
            .unwrap()
            .unwrap();
        assert!(frame.position[0] > 0.0 && frame.position[2] < 0.0);
        assert_eq!(prediction.report()["camera_relative_intents"], 1);

        let mut rotated = LocalPrediction::default();
        let intent = serde_json::json!({"sequence":1,"kind":"Move","instance_id":"1:5",
            "vector":[0,0,-1],"relative_to_camera":true,"camera":{
                "rotation":[0,0,1,0,1,0,-1,0,0]}});
        rotated
            .advance(
                &world.view(),
                &test_parents(),
                "1:2",
                42,
                7,
                true,
                &[intent],
                1.0,
            )
            .unwrap();
        let frame = rotated
            .advance(
                &world.view(),
                &test_parents(),
                "1:2",
                42,
                7,
                true,
                &[],
                1.02,
            )
            .unwrap()
            .unwrap();
        assert!(frame.position[0] < 0.0 && frame.position[2].abs() < 1e-9);

        let invalid = serde_json::json!({"sequence":1,"kind":"Move","instance_id":"1:5",
            "vector":[1,0,0],"relative_to_camera":true,"camera":{"rotation":vec![0;9]}});
        assert_eq!(
            LocalPrediction::default()
                .advance(
                    &world.view(),
                    &test_parents(),
                    "1:2",
                    42,
                    7,
                    true,
                    &[invalid],
                    1.0
                )
                .unwrap_err(),
            LivePhysicsError::InvalidIntent
        );
    }

    #[test]
    fn spawn_reach_ends_after_pivot_or_first_step_but_actual_contact_still_counts() {
        let mut spawn = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        assert_eq!(spawn.apply_jump(50.), Ok(true));
        let mut moved = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        moved.apply_pivot([1., 1., 0.], moved.rotation, 1.).unwrap();
        assert_eq!(moved.apply_jump(50.), Ok(false));
        moved.apply_pivot([1., 0.5, 0.], moved.rotation, 1.).unwrap();
        assert_eq!(moved.apply_jump(50.), Ok(true));
        let mut falling = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        falling.step_once([0.; 3], None, None).unwrap();
        assert_eq!(falling.apply_jump(50.), Ok(false));
    }

    #[test]
    fn weightless_jump_requires_contact_after_support_moves() {
        for balanced in [false, true] {
            let mut body = snapshot();
            body.body.center[1] = 0.5;
            body.body.grounded = true;
            if !balanced { body.gravity = 0.; }
            let mut sim = LivePhysicsSimulator::from_received(body.clone()).unwrap();
            if balanced { sim.vertical_accel = sim.gravity; }
            sim.step_once([0.; 3], None, None).unwrap();
            assert!(sim.motion.floor.is_some());
            assert!(sim.clone().apply_jump(50.).unwrap());
            for hint in [false, true] {
                let mut moved = sim.clone();
                body.surfaces.clear();
                if !hint {
                    body.surfaces.push(Aabb::new([-10., -1., -10.], [10., -0.1, 10.]).unwrap());
                }
                moved.set_surfaces(LivePhysicsSimulator::from_received(body.clone()).unwrap().surfaces);
                let floor = hint.then_some((-0.1, [0.; 2]));
                assert!(!moved.clone().apply_jump(50.).unwrap());
                assert!(!moved.step_once([0.; 3], Some(50.), floor).unwrap());
                assert!(!moved.state.grounded);
                assert_eq!(moved.state.velocity[1], 0.);
            }
        }
    }

    #[test]
    fn local_jump_rechecks_sampled_floor_after_streaming() {
        for top in [None, Some(-0.5), Some(0.)] {
            let mut body = snapshot();
            let mut sim = LivePhysicsSimulator::from_received(body.clone()).unwrap();
            sim.advance(1., idle()).unwrap();
            for tick in 1..=10 {
                sim.advance(1. + tick as f64 * 0.02, idle()).unwrap();
            }
            assert!(sim.state.grounded && sim.motion.floor.is_some());
            body.surfaces.clear();
            if let Some(y) = top {
                body.surfaces.push(Aabb::new([-10., -1., -10.], [10., y, 10.]).unwrap());
            }
            sim.set_surfaces(LivePhysicsSimulator::from_received(body).unwrap().surfaces);
            let supported = top == Some(0.);
            assert_eq!(sim.apply_jump(50.), Ok(supported), "top={top:?}");
            assert!(!sim.state.grounded && sim.motion.floor.is_none());
            let frame = sim.advance(1.22, idle()).unwrap();
            assert!(!frame.grounded);
            assert_eq!(frame.velocity[1] > 0., supported);
        }
    }

    #[test]
    fn moving_a_running_character_into_open_air_does_not_grant_a_jump() {
        let mut initial = snapshot();
        initial.body.grounded = true;
        let mut simulator = LivePhysicsSimulator::from_received(initial).unwrap();
        simulator.apply_pivot([0., 40., 0.], simulator.rotation, 1.).unwrap();
        assert_eq!(simulator.apply_jump(50.), Ok(false));
        assert_eq!(simulator.state.velocity[1], 0.);
    }

    #[test]
    fn disabled_jumping_rejects_requests_and_cancels_pending_takeoff() {
        let world = received_world(7.);
        let mut prediction = LocalPrediction::default();
        let toggle = |sequence, enabled| serde_json::json!({
            "sequence":sequence,"kind":"SetStateEnabled","instance_id":"1:5",
            "state":"Jumping","state_value":3,"enabled":enabled
        });
        let jump = |sequence| serde_json::json!({
            "sequence":sequence,"kind":"Jump","instance_id":"1:5","jump_settings":{"JumpPower":50}
        });
        prediction.jump_hold = Some((50., 2));
        prediction.advance(&world.view(), &test_parents(), "1:2", 42, 7, true,
            &[toggle(1, false), jump(2)], 1.).unwrap();
        assert_eq!(prediction.rejected_jumps, 1);
        assert!(prediction.jump_hold.is_none());
        let sim = prediction.simulator.as_mut().unwrap();
        assert_eq!(sim.apply_jump(50.), Ok(false));
        assert!(!sim.step_once([0.; 3], Some(50.), None).unwrap());
        prediction.advance(&world.view(), &test_parents(), "1:2", 42, 7, true,
            &[toggle(3, true), jump(4)], 1.02).unwrap();
        assert_eq!(prediction.accepted_jumps, 1);
    }

    #[test]
    fn walk_above_a_truss_does_not_finish_at_its_base() {
        use serde_json::json;
        for (server, drop_ladder) in [(false,false), (true,false), (false,true), (true,true)] {
            let mut source = received_world(7.).to_snapshot();
            if server {
                let ws = source["nodes"].as_array_mut().unwrap().iter_mut().find(|n| n["id"] == "1:4").unwrap();
                ws["properties"]["AuthorityMode"] = json!(0);
            }
            source["nodes"].as_array_mut().unwrap().push(json!({
                "id":"1:8","class_name":"TrussPart","parent":"1:4","properties":{
                    "Anchored":true,"CanCollide":true,"Size":{"$vector3":[2,10,2]},
                    "CFrame":{"position":[0,5,-2],"rotation_id":2}}}));
            let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
            let mut parents = test_parents();
            parents.insert("TrussPart".into(), "BasePart".into());
            let mut p = LocalPrediction::default();
            let walk = json!({"sequence":1,"kind":"MoveTo","instance_id":"1:5","vector":[0,10,-0.75]});
            if server { p.input_target = Some((100,1)); }
            p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[walk], 1.).unwrap();
            assert!(p.move_to_result.is_none(), "early arrival server={server}");
            if server { p.input_target = Some((124,2)); }
            let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.1).unwrap().unwrap();
            assert!(frame.position[1] > 2.5, "server={server} {:?}", frame.position);
            assert!(p.move_to_result.is_none());
            for tick in 2..=20 {
                if drop_ladder && tick == 8 {
                    world.apply_delta(&json!({"version":1,"delta":true,"sequence":11,"actions":[
                        {"kind":"set","sequence":11,"id":"1:8","fields":{"CanCollide":false}}
                    ]})).unwrap();
                }
                if server { p.input_target = Some((100 + 24 * tick, u64::from(tick) + 1)); }
                let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[],
                    1. + f64::from(tick) / 10.).unwrap().unwrap();
                if drop_ladder && tick == 8 {
                    assert!(!frame.grounded && (frame.position[1] - 10.).abs() <= 1.,
                        "expected an airborne crossing server={server} {:?}", frame.position);
                }
                if p.move_to_result.is_some() {
                    assert!(!drop_ladder, "midair arrival server={server} tick={tick} {:?}", frame.position);
                    assert!(frame.grounded && (frame.position[1] - 12.).abs() < 0.05,
                        "server={server} tick={tick} {:?} grounded={}", frame.position, frame.grounded);
                    break;
                }
            }
            assert_eq!(p.move_to_result, (!drop_ladder).then_some((1,true)), "server={server} {:?}", p.simulator.unwrap().position());
        }
    }

    #[test]
    fn disabled_climbing_blocks_trusses_in_both_prediction_modes() {
        for server in [false, true] {
            let mut body = snapshot();
            body.body.center = [0., 3., 0.5];
            body.body.half_size = [1., 3., 0.5];
            body.body.grounded = true;
            let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
            sim.set_humanoid_shape(2., 45.);
            let truss = Collider::new(ShapeKind::Block, [0., 10., -2.], sim.rotation, [2., 20., 2.], true).unwrap();
            let floor = Collider::from_aabb(snapshot().surfaces[0]).unwrap();
            sim.set_surfaces(Arc::new(CollisionWorld::new(vec![floor, truss])));
            let direction = [0., 0., -1.];
            sim.advance(1., idle()).unwrap();
            for tick in 1..=2 {
                sim.motion.state_enabled = if tick == 1 { !(1 << humanoid_motion::CLIMBING) } else { u32::MAX };
                if server {
                    sim.step_once(direction, None, None).unwrap();
                } else {
                    sim.advance(1. + tick as f64 * 0.02, MovementIntent { direction }).unwrap();
                }
                assert_eq!(sim.humanoid_state() == humanoid_motion::CLIMBING, tick == 2, "server={server}");
            }
        }
    }

    #[test]
    fn predicted_climber_rechecks_grip_for_direct_and_queued_jumps() {
        for queued in [false, true] {
            for keep in [false, true] {
                let mut body = snapshot();
                body.body.center = [0., 9., 0.];
                body.body.half_size = [1., 3., 0.5];
                body.body.grounded = false;
                let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
                sim.set_humanoid_shape(2., 45.);
                let truss = Collider::new(ShapeKind::Block, [2.25,10.,0.], sim.rotation,
                    [2.,20.,2.], true).unwrap();
                sim.set_surfaces(Arc::new(CollisionWorld::new(vec![truss])));
                sim.step_once([1.,0.,0.], None, None).unwrap();
                assert_eq!(sim.motion.state, humanoid_motion::CLIMBING);
                if !keep {
                    sim.set_surfaces(Arc::new(CollisionWorld::new(vec![])));
                }
                let jumped = if queued {
                    sim.step_once([0.;3], Some(50.), None).unwrap()
                } else {
                    sim.apply_jump(50.).unwrap()
                };
                assert_eq!(jumped, keep, "queued={queued} keep={keep}");
                assert_eq!(sim.state.velocity[1] > 40., keep);
            }
        }
    }

    #[test]
    fn predicted_climber_jumps_clear_of_a_truss_without_a_floor() {
        let mut body = snapshot();
        body.body.center = [0., 9., 0.5];
        body.body.half_size = [1., 3., 0.5];
        body.body.grounded = false;
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        sim.set_humanoid_shape(2., 45.);
        let truss = Collider::new(ShapeKind::Block, [0., 10., -2.], sim.rotation, [2., 20., 2.], true).unwrap();
        sim.set_surfaces(Arc::new(CollisionWorld::new(vec![truss])));
        let forward = [0., 0., -1.];
        sim.step_once(forward, None, None).unwrap();
        assert_eq!(sim.motion.state, humanoid_motion::CLIMBING);
        assert!(!sim.state.grounded);
        assert!(sim.step_once(forward, Some(50.), None).unwrap());
        assert!(sim.state.velocity[1] > 49.);
        assert!(!sim.step_once(forward, Some(50.), None).unwrap());
        assert_eq!(sim.motion.state, humanoid_motion::FREEFALL);
    }

    #[test]
    fn jumps_require_ground_and_use_native_strength_modes() {
        let mut snapshot = snapshot();
        snapshot.body.grounded = true;
        let mut simulator = LivePhysicsSimulator::from_received(snapshot).unwrap();
        assert_eq!(simulator.apply_jump(50.0), Ok(true));
        simulator.advance(1.0, idle()).unwrap();
        let frame = simulator.advance(1.02, idle()).unwrap();
        assert!(frame.position[1] > 1.0 && frame.velocity[1] > 0.0);
        assert_eq!(simulator.apply_jump(50.0), Ok(false));

        let height = serde_json::json!({"UseJumpPower":false,"JumpHeight":2.0});
        assert!((jump_speed(&height, 10.0).unwrap() - 40.0f64.sqrt()).abs() < 1e-12);
        assert!(jump_speed(&serde_json::json!({"Health":0}), 10.0).is_none());
        assert!(jump_speed(&serde_json::json!({"JumpPower":1001}), 10.0).is_none());

        let world = received_world(7.0);
        let jump = [
            serde_json::json!({"sequence":1,"kind":"Jump","instance_id":"1:5",
            "jump_settings":{"JumpPower":50}}),
        ];
        let mut prediction = LocalPrediction::default();
        prediction
            .advance(
                &world.view(),
                &test_parents(),
                "1:2",
                42,
                7,
                true,
                &jump,
                1.0,
            )
            .unwrap();
        assert_eq!(prediction.report()["accepted_jumps"], 1);
        assert_eq!(prediction.report()["rejected_jumps"], 0);
    }

    #[test]
    fn move_to_delayed_offset_applies_only_to_matching_walk() {
        let world = received_world(7.);
        let mut prediction = LocalPrediction::default();
        let start = serde_json::json!({"sequence":1,"kind":"MoveTo","instance_id":"1:5",
            "part_id":"1:7","vector":[8,0,0],"pending_rotation":true});
        let update = |sequence, request, offset| serde_json::json!({
            "sequence":sequence,"request_sequence":request,"kind":"MoveToTarget",
            "instance_id":"1:5","part_id":"1:7","received_sequence":10,
            "use_received":true,"bound_offset":offset
        });
        for (time, command, expected) in [
            (1., start, [8.,0.,0.]),
            (1.02, update(2,1,[0.,0.,-8.]), [0.,0.,-8.]),
            (1.04, update(3,0,[0.,0.,8.]), [0.,0.,-8.]),
        ] {
            prediction.advance(&world.view(), &test_parents(), "1:2", 42, 7, true,
                &[command], time).unwrap();
            assert_eq!(prediction.move_to.as_ref().unwrap().target, expected);
        }
    }

    #[test]
    fn move_to_tracks_targets_arrival_and_move_cancellation() {
        let world = received_world(7.0);
        let target = [
            serde_json::json!({"sequence":1,"kind":"MoveTo","instance_id":"1:5",
            "vector":[2,0,0],"relative_to_camera":false}),
        ];
        let mut prediction = LocalPrediction::default();
        prediction
            .advance(
                &world.view(),
                &test_parents(),
                "1:2",
                42,
                7,
                true,
                &target,
                1.0,
            )
            .unwrap();
        let frame = prediction
            .advance(
                &world.view(),
                &test_parents(),
                "1:2",
                42,
                7,
                true,
                &[],
                1.02,
            )
            .unwrap()
            .unwrap();
        assert!(frame.position[0] > 0.0);
        assert_eq!(prediction.report()["move_to"]["sequence"], 1);

        // The default controls send Move(zero) every frame: MoveTo keeps going.
        let idle = [
            serde_json::json!({"sequence":2,"kind":"Move","instance_id":"1:5",
            "vector":[0,0,0],"relative_to_camera":false}),
        ];
        prediction
            .advance(&world.view(), &test_parents(), "1:2", 42, 7, true, &idle, 1.03)
            .unwrap();
        assert_eq!(prediction.report()["move_to"]["sequence"], 1);

        // Real movement input cancels it.
        let cancel = [
            serde_json::json!({"sequence":3,"kind":"Move","instance_id":"1:5",
            "vector":[0,0,1],"relative_to_camera":false}),
        ];
        let frame = prediction
            .advance(
                &world.view(),
                &test_parents(),
                "1:2",
                42,
                7,
                true,
                &cancel,
                1.04,
            )
            .unwrap()
            .unwrap();
        assert!(prediction.report()["move_to"].is_null());
        assert_eq!(frame.velocity[0], 0.0);
        assert!(frame.velocity[2] > 0.0);

        let mut reached = LocalPrediction::default();
        let near = [
            serde_json::json!({"sequence":1,"kind":"MoveTo","instance_id":"1:5",
            "vector":[0.5,0,0],"relative_to_camera":false}),
        ];
        reached
            .advance(
                &world.view(),
                &test_parents(),
                "1:2",
                42,
                7,
                true,
                &near,
                1.0,
            )
            .unwrap();
        assert_eq!(reached.report()["completed_move_to"], 1);
        assert!(reached.report()["move_to"].is_null());
    }

    fn evidence() -> OwnCharacterEvidence {
        OwnCharacterEvidence {
            binding: OwnBinding {
                world_generation: 7,
                user_id: 42,
                character_id: 100,
                root_part_id: 101,
            },
            own_player_confirmed: true,
            character_model_confirmed: true,
            humanoid_confirmed: true,
            root_part_confirmed: true,
            root_in_workspace_confirmed: true,
            assembly_root_confirmed: true,
            streaming_region_confirmed: true,
            anchored: Some(ReceivedFlag {
                value: false,
                source: EvidenceSource::ServerReplication,
            }),
            network_owner_scope: Some(9),
            server_owner_id: Some(1),
            client_scope: Some(9),
            ownership_granted: Some(ReceivedFlag {
                value: true,
                source: EvidenceSource::ServerReplication,
            }),
            server_authority_mode: Some(ReceivedFlag {
                value: false,
                source: EvidenceSource::ServerReplication,
            }),
        }
    }

    fn snapshot() -> ReceivedPhysicsSnapshot {
        ReceivedPhysicsSnapshot {
            evidence: evidence(),
            revision: 10,
            received_at_monotonic: 1.0,
            body: BodyState {
                center: [0.0, 1.0, 0.0],
                velocity: [0.0; 3],
                half_size: [0.5; 3],
                grounded: false,
            },
            gravity: 196.2,
            walk_speed: 10.0,
            surfaces: vec![Aabb::new([-10.0, -1.0, -10.0], [10.0, 0.0, 10.0]).unwrap()],
        }
    }

    fn idle() -> MovementIntent {
        MovementIntent {
            direction: [0.0; 3],
        }
    }

    #[test]
    fn rejects_unconfirmed_or_non_server_ownership_and_readiness() {
        let mut no_owner = snapshot();
        no_owner.evidence.ownership_granted = None;
        assert_eq!(
            LivePhysicsSimulator::from_received(no_owner).unwrap_err(),
            LivePhysicsError::MissingOrUntrustedAuthorityEvidence
        );

        let mut guessed_owner = snapshot();
        guessed_owner.evidence.ownership_granted = Some(ReceivedFlag {
            value: true,
            source: EvidenceSource::LocalDefault,
        });
        assert_eq!(
            LivePhysicsSimulator::from_received(guessed_owner).unwrap_err(),
            LivePhysicsError::MissingOrUntrustedAuthorityEvidence
        );

        let mut unready = snapshot();
        unready.evidence.humanoid_confirmed = false;
        assert_eq!(
            LivePhysicsSimulator::from_received(unready).unwrap_err(),
            LivePhysicsError::MissingOrUntrustedAuthorityEvidence
        );

        let mut anchored = snapshot();
        anchored.evidence.anchored = Some(ReceivedFlag {
            value: true,
            source: EvidenceSource::ServerReplication,
        });
        assert_eq!(
            LivePhysicsSimulator::from_received(anchored).unwrap_err(),
            LivePhysicsError::MissingOrUntrustedAuthorityEvidence
        );
    }

    #[test]
    fn reconciles_newer_received_snapshot_for_same_character() {
        let mut simulator = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        let mut received = snapshot();
        received.revision = 11;
        received.received_at_monotonic = 1.1;
        received.body.center = [3.0, 2.0, 4.0];
        received.body.velocity = [1.0, 2.0, 3.0];
        simulator.reconcile_received(received).unwrap();
        assert_eq!(simulator.received_revision(), 11);
        let frame = simulator.advance(1.1, idle()).unwrap();
        assert_eq!(frame.position, [3.0, 2.0, 4.0]);
        assert_eq!(frame.velocity[1], 2.0);
        assert_eq!(frame.based_on_received_revision, 11);
        assert!(!frame.server_acceptance_confirmed);
    }

    #[test]
    fn gravity_falls_onto_received_floor() {
        let mut simulator = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        simulator.advance(1.0, idle()).unwrap();
        let frame = simulator.advance(1.1, idle()).unwrap();
        assert!(frame.fixed_steps > 0);
        assert!(frame.ground_contacts > 0);
        assert!(frame.grounded);
        assert!((frame.position[1] - 0.5).abs() < 1.0e-6);
        assert_eq!(frame.velocity[1], 0.0);
    }

    fn server_pose(step: u32, center: [f64; 3], vy: f64) -> prediction_rewind::ServerPose {
        prediction_rewind::ServerPose { step: Some(step), center, velocity: [0.0, vy, 0.0], rotation: None }
    }

    #[test]
    fn floor_snap_only_corrects_poses_inside_the_reported_footprint() {
        for (x,z,inside) in [(256.,-256.,true),(256.01,0.,false),(0.,-256.01,false)] {
            let mut body = snapshot();
            body.surfaces.clear();
            body.body.center = [x, 0.4, z];
            body.body.velocity[1] = -2.;
            let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
            sim.step_once([0.;3], None, Some((0., [0.;2]))).unwrap();
            if inside {
                assert!(sim.state.grounded && sim.state.center[1] == 0.5);
            } else {
                assert!(sim.state.center[1] < 0.4 && sim.state.velocity[1] < -2., "{:?}", sim.state);
            }
        }
    }

    #[test]
    fn hinted_floor_does_not_pull_a_falling_body_back_up_from_below() {
        for (height, vy) in [(0.15, -1.), (0.4, -12.)] {
            let mut body = snapshot();
            body.surfaces.clear();
            body.body.center = [0., height, 0.];
            body.body.velocity[1] = vy;
            let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
            sim.step_once([0.; 3], None, Some((0., [0.; 2]))).unwrap();
            assert!(!sim.state.grounded && sim.state.center[1] < height, "{:?}", sim.state);
        }
    }

    #[test]
    fn server_ahead_grounded_reset_moves_the_predicted_floor_to_the_new_pose() {
        let mut body = snapshot();
        body.surfaces.clear();
        body.body.center = [0., 0.5, 0.];
        body.body.grounded = true;
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        let mut rewind = prediction_rewind::Rewind::default();
        rewind.advance(&mut sim, 100, Some(server_pose(99, [0.,0.5,0.],0.)), 0., |_, _| {}).unwrap();
        rewind.advance(&mut sim, 110, Some(server_pose(110, [0.,10.5,0.],0.)), 0., |_, _| {}).unwrap();
        rewind.advance(&mut sim, 120, Some(server_pose(120, [0.,10.5,0.],0.)), 0., |_, _| {}).unwrap();
        assert!(sim.state.grounded);
        rewind.advance(&mut sim, 128, None, 0., |_, _| {}).unwrap();
        assert!(sim.state.grounded && sim.state.center[1] == 10.5, "{:?}",sim.state);
    }

    #[test]
    fn corner_support_samples_turntable_at_the_foot_for_riding_feedback_and_takeoff() {
        let mut body = snapshot();
        body.body.center = [0.,0.5,0.];
        body.body.grounded = true;
        // Only the +X,+Z corner of the footprint rests on this platform.
        body.surfaces = vec![Aabb::new([0.3,-1.,0.3],[1.,0.,1.]).unwrap()];
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        let motion = SurfaceMotion { linear:[0.;3], spin:[0.,2.,4.], center:[0.;3] };
        sim.floor_motion = Arc::new(HashMap::from([(0,motion)]));
        let mut jumping = sim.clone();
        sim.step_once([0.;3], None, None).unwrap();
        assert!(sim.state.grounded);
        let [x,_,z] = sim.state.center;
        let velocity = motion.at([x+0.45,0.,z+0.45]);
        for axis in [0,2] {
            assert!((sim.state.velocity[axis]-velocity[axis]).abs()<1e-7,"{:?}",sim.state);
        }
        let mut frame = sim.current_frame();
        frame.position[0] += 0.25;
        let mut prediction = LocalPrediction::default();
        prediction.humanoid = Some("1:5".into());
        prediction.frame = Some(frame);
        prediction.simulator = Some(sim);
        assert!(prediction.feedback().unwrap()["running_speed"].as_f64().unwrap()<1e-7);
        assert!(jumping.step_once([0.;3],Some(50.),None).unwrap());
        let [vx,vy,vz] = jumping.state.velocity;
        assert!((vx-0.9).abs()<1e-7 && (vz+0.9).abs()<1e-7);
        assert!((vy-(51.8-jumping.gravity*jumping.stepper.step_seconds)).abs()<1e-7);
    }

    #[test]
    fn corrected_last_grounded_step_preserves_belt_speed_for_departure() {
        let mut body = snapshot();
        body.body.center = [0., 0.5, 0.];
        body.body.grounded = true;
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        sim.floor_motion = Arc::new(HashMap::from([(0, SurfaceMotion {
            linear: [12., 0., 0.], spin: [0.; 3], center: [0.; 3],
        })]));
        let mut rewind = prediction_rewind::Rewind::default();
        rewind.advance(&mut sim, 100, Some(server_pose(96, [0., 0.5, 0.], 0.)), 0., |_, _| {}).unwrap();
        rewind.advance(&mut sim, 108, None, 0., |_, _| {}).unwrap();
        let mut pose = server_pose(108, sim.state.center, 0.);
        pose.center[2] += 1.;
        pose.velocity[0] = 12.;
        rewind.advance(&mut sim, 108, Some(pose), 0., |_, _| {}).unwrap();
        assert_eq!(sim.state.center[2], 1.);
        sim.set_surfaces(Arc::new(CollisionWorld::default()));
        sim.step_once([0.; 3], None, None).unwrap();
        assert!(!sim.state.grounded);
        assert_eq!(sim.state.velocity[0], 12.);
    }

    #[test]
    fn rejected_jump_on_departure_matches_stepping_off_a_moving_floor() {
        let mut body = snapshot();
        body.body.center = [0., 0.5, 0.];
        body.body.grounded = true;
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        sim.floor_motion = Arc::new(HashMap::from([(0, SurfaceMotion {
            linear: [12., 6., -3.], spin: [0.; 3], center: [0.; 3],
        })]));
        sim.step_once([1., 0., 0.], None, None).unwrap();
        assert_eq!(sim.state.velocity[0], 22.);
        sim.set_surfaces(Arc::new(CollisionWorld::default()));
        let mut reference = sim.clone();
        reference.step_once([0.; 3], None, None).unwrap();
        assert_eq!(reference.state.velocity[0], 12.);
        assert!(reference.state.velocity[1] < 0.);
        for queued in [true, false] {
            let mut rider = sim.clone();
            if !queued { assert!(!rider.apply_jump(50.).unwrap()); }
            assert!(!rider.step_once([0.; 3], queued.then_some(50.), None).unwrap());
            assert_eq!(rider.state, reference.state, "queued={queued}");
            assert!(!rider.apply_jump(50.).unwrap());
            rider.step_once([0.; 3], None, None).unwrap();
            assert_eq!(rider.launch_drift, [12., -3.]);
        }
    }

    #[test]
    fn belt_exit_releases_diagonal_edges_and_circular_rims_inside_bounds() {
        let h = 0.5_f64.sqrt();
        let diagonal = Collider::new(ShapeKind::Block, [-5.*h,-0.5,-5.*h],
            [h,0.,-h, 0.,1.,0., h,0.,h], [10.,1.,20.], false).unwrap();
        let disk = Collider::new(ShapeKind::Cylinder, [0.,-0.5,0.],
            [0.,-1.,0., 1.,0.,0., 0.,0.,1.], [1.,10.,10.], false).unwrap();
        for (deck, start) in [(diagonal,-0.25), (disk,3.25)] {
            let mut body = snapshot();
            body.body.center = [start,0.5,start];
            body.body.grounded = true;
            let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
            sim.set_surfaces(Arc::new(CollisionWorld::new(vec![deck])));
            sim.floor_motion = Arc::new(HashMap::from([(0, SurfaceMotion {
                linear:[120.,0.,120.], spin:[0.;3], center:[0.;3],
            })]));
            sim.step_once([0.;3],None,None).unwrap();
            assert!(sim.state.grounded, "rear corner still supported on {:?}", deck.kind);
            sim.step_once([0.;3],None,None).unwrap();
            assert!(sim.state.center[0] < deck.maximum[0] && sim.state.center[2] < deck.maximum[2]);
            assert!(!sim.state.grounded && sim.motion.floor.is_none(), "{:?}", deck.kind);
            assert_eq!(sim.motion.state, humanoid_motion::FREEFALL);
            assert_eq!(sim.launch_drift, [120.,120.]);
        }
    }

    #[test]
    fn belt_exit_releases_last_foot_on_crossing_step_and_replays_drift() {
        use prediction_rewind::Rewind;
        let mut body = snapshot();
        body.body.center = [-0.25,0.5,0.];
        body.body.grounded = true;
        body.surfaces = vec![Aabb::new([-10.,-1.,-10.],[0.,0.,10.]).unwrap()];
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        sim.floor_motion = Arc::new(HashMap::from([(0, SurfaceMotion {
            linear:[120.,0.,0.], spin:[0.;3], center:[0.;3],
        })]));
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,101,None,0.,|_,_|{}).unwrap();
        assert!(sim.state.grounded, "rear corners still supported");
        rewind.advance(&mut sim,102,None,0.,|_,_|{}).unwrap();
        assert_eq!(sim.state.center[0],0.75);
        assert!(!sim.state.grounded && sim.motion.floor.is_none());
        assert_eq!(sim.motion.state, humanoid_motion::FREEFALL);
        assert_eq!(sim.launch_drift, [120.,0.]);
        rewind.advance(&mut sim,104,None,0.,|_,_|{}).unwrap();
        let expected = sim.state;
        sim.floor_motion = Arc::default();
        rewind.advance(&mut sim,104,Some(server_pose(100,[-0.25,0.5,1.],0.)),0.,|_,_|{}).unwrap();
        assert_eq!(sim.state.center[..2],expected.center[..2]);
        assert_eq!(sim.state.center[2],1.);
        assert_eq!(sim.state.velocity,expected.velocity);
    }

    #[test]
    fn walking_off_a_belt_retains_transport_but_not_released_steering() {
        let mut body = snapshot();
        body.body.center = [0., 4., 0.];
        body.body.grounded = true;
        body.surfaces = vec![Aabb::new([-5., 2., -5.], [0.1, 3.5, 5.]).unwrap()];
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        sim.floor_motion = Arc::new(HashMap::from([(0, SurfaceMotion {
            linear: [12., 0., 3.], spin: [0.; 3], center: [0.; 3],
        })]));
        for _ in 0..20 {
            sim.step_once([1., 0., 0.], None, None).unwrap();
            if !sim.state.grounded { break; }
        }
        assert!(!sim.state.grounded);
        assert_eq!(sim.state.velocity[0], 22.);
        for _ in 0..3 {
            sim.step_once([0.; 3], None, None).unwrap();
            assert_eq!([sim.state.velocity[0], sim.state.velocity[2]], [12., 3.]);
        }
    }

    #[test]
    fn replay_jump_from_removed_belt_keeps_takeoff_speed_change() {
        check_removed_deck_jump(0.);
    }

    #[test]
    fn replay_jump_from_removed_turntable_uses_corrected_radius() {
        check_removed_deck_jump(2.);
    }

    fn check_removed_deck_jump(spin: f64) {
        use prediction_rewind::{Rewind, StepInput};
        let mut body = snapshot();
        body.body.center = [0.,0.5,0.];
        body.body.grounded = true;
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim,100,Some(server_pose(96,[0.,0.5,0.],0.)),0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,102,None,0.,|_,_|{}).unwrap();
        let pose = server_pose(102,[0.,0.5,1.],0.);
        sim.floor_motion = Arc::new(HashMap::from([(0, SurfaceMotion {
            linear:[12.,3.,-7.], spin:[0.,spin,0.], center:[0.;3],
        })]));
        rewind.record_input(1,103,StepInput { direction:[0.;3], jump:Some(50.) });
        rewind.advance(&mut sim,104,None,0.,|_,_|{}).unwrap();
        sim.set_surfaces(Arc::new(CollisionWorld::default()));
        rewind.advance(&mut sim,110,None,0.,|_,_|{}).unwrap();
        let expected = sim.state;
        assert_eq!(expected.velocity[0],12.);
        rewind.advance(&mut sim,110,Some(pose),0.,|_,_|{}).unwrap();
        assert_eq!(sim.state.velocity[0],12.+spin);
        assert_eq!(sim.state.velocity[1..],expected.velocity[1..]);
        assert!((sim.state.center[0]-expected.center[0]-spin*8./240.).abs()<1e-6);
        assert_eq!(sim.state.center[1],expected.center[1]);
        assert!((sim.state.center[2]-expected.center[2]-1.).abs()<1e-6);
    }

    #[test]
    fn removed_turntable_replays_rotation_at_corrected_contact_until_release() {
        use prediction_rewind::Rewind;
        let run = |correct: bool| {
            let mut body = snapshot();
            body.body.center = [0.,0.5,if correct {0.} else {1.}];
            body.body.grounded = true;
            let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
            let mut rewind = Rewind::default();
            let start = sim.state.center;
            rewind.advance(&mut sim,100,Some(server_pose(96,start,0.)),0.,|_,_|{}).unwrap();
            rewind.advance(&mut sim,102,None,0.,|_,_|{}).unwrap();
            for (step,spin) in [(105,3.),(108,-2.)] {
                sim.floor_motion = Arc::new(HashMap::from([(0,SurfaceMotion {
                    linear:[2.,0.,0.], spin:[0.,spin,0.], center:[0.;3],
                })]));
                rewind.advance(&mut sim,step,None,0.,|_,_|{}).unwrap();
            }
            sim.set_surfaces(Arc::new(CollisionWorld::default()));
            rewind.advance(&mut sim,112,None,0.,|_,_|{}).unwrap();
            if correct {
                rewind.advance(&mut sim,112,Some(server_pose(102,[0.,0.5,1.],0.)),0.,|_,_|{}).unwrap();
            }
            assert!(!sim.state.grounded);
            sim.state
        };
        let expected = run(false);
        let actual = run(true);
        for i in 0..3 {
            assert!((expected.center[i]-actual.center[i]).abs()<1e-6,"{expected:?} vs {actual:?}");
            assert!((expected.velocity[i]-actual.velocity[i]).abs()<1e-6);
        }
    }

    #[test]
    fn earlier_ground_correction_replays_belt_until_removal_not_beyond() {
        use prediction_rewind::Rewind;
        let mut body = snapshot();
        body.body.center = [0.,0.5,0.];
        body.body.grounded = true;
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        let belt = |speed| Arc::new(HashMap::from([(0, SurfaceMotion {
            linear:[speed,0.,0.], spin:[0.;3], center:[0.;3],
        })]));
        sim.floor_motion = belt(12.);
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim,100,Some(server_pose(96,[0.,0.5,0.],0.)),0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,102,None,0.,|_,_|{}).unwrap();
        let mut pose = server_pose(102,sim.state.center,0.);
        pose.center[2] += 1.;
        pose.velocity = sim.state.velocity;
        rewind.advance(&mut sim,104,None,0.,|_,_|{}).unwrap();
        sim.floor_motion = belt(6.);
        rewind.advance(&mut sim,106,None,0.,|_,_|{}).unwrap();
        sim.set_surfaces(Arc::new(CollisionWorld::default()));
        rewind.advance(&mut sim,110,None,0.,|_,_|{}).unwrap();
        let expected = sim.state;
        assert!(!expected.grounded);
        rewind.advance(&mut sim,110,Some(pose),0.,|_,_|{}).unwrap();
        assert!(!sim.state.grounded, "{:?}",sim.state);
        assert_eq!(sim.state.velocity,expected.velocity);
        assert_eq!(sim.state.center[..2],expected.center[..2]);
        assert_eq!(sim.state.center[2],1.);
    }

    #[test]
    fn delayed_ground_correction_does_not_recreate_removed_belt() {
        use prediction_rewind::Rewind;
        let mut body = snapshot();
        body.body.center = [0.,0.5,0.];
        body.body.grounded = true;
        body.surfaces.push(Aabb::new([0.52,-1.,-10.],[0.75,10.,10.]).unwrap());
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        sim.floor_motion = Arc::new(HashMap::from([(0, SurfaceMotion {
            linear:[12.,0.,7.], spin:[0.;3], center:[0.;3],
        })]));
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim,100,Some(server_pose(96,[0.,0.5,0.],0.)),0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,102,None,0.,|_,_|{}).unwrap();
        let mut pose = server_pose(102,sim.state.center,0.);
        pose.center[2] += 1.;
        pose.velocity = sim.state.velocity;
        sim.set_surfaces(Arc::new(CollisionWorld::default()));
        rewind.advance(&mut sim,106,None,0.,|_,_|{}).unwrap();
        let expected = sim.state;
        assert!(!expected.grounded);
        rewind.advance(&mut sim,106,Some(pose),0.,|_,_|{}).unwrap();
        assert!(!sim.state.grounded, "{:?}",sim.state);
        assert_eq!(sim.state.velocity,expected.velocity);
        assert!((sim.state.center[2]-expected.center[2]-1.).abs() < 1e-6);
    }

    #[test]
    fn disappearing_belt_keeps_only_unblocked_transport_after_grounded_wall_hit() {
        let mut body = snapshot();
        body.body.center = [0.,0.5,0.];
        body.body.grounded = true;
        body.surfaces.push(Aabb::new([0.52,-1.,-10.],[0.75,10.,10.]).unwrap());
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        sim.floor_motion = Arc::new(HashMap::from([(0, SurfaceMotion {
            linear:[12.,0.,7.], spin:[0.;3], center:[0.;3],
        })]));
        for _ in 0..2 {
            sim.step_once([0.;3],None,None).unwrap();
            assert!(sim.state.grounded && sim.state.velocity[0].abs() < 1e-6);
            assert_eq!(sim.running_base, [12.,7.]);
        }
        sim.set_surfaces(Arc::new(CollisionWorld::default()));
        sim.step_once([0.;3],None,None).unwrap();
        assert!(!sim.state.grounded);
        assert!(sim.state.velocity[0].abs() < 1e-6, "{:?}", sim.state);
        assert!((sim.state.velocity[2] - 7.).abs() < 1e-6);
    }

    #[test]
    fn conveyor_exit_wall_does_not_restore_blocked_transport() {
        let mut body = snapshot();
        body.body.center = [-0.25,0.5,0.];
        body.body.grounded = true;
        body.surfaces = vec![
            Aabb::new([-10.,-1.,-10.],[0.,0.,10.]).unwrap(),
            Aabb::new([1.25,-1.,-10.],[1.5,10.,10.]).unwrap(),
        ];
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        sim.floor_motion = Arc::new(HashMap::from([(0, SurfaceMotion {
            linear:[360.,0.,7.], spin:[0.;3], center:[0.;3],
        })]));
        sim.step_once([0.;3],None,None).unwrap();
        assert!(!sim.state.grounded && sim.state.velocity[0].abs() < 1e-6, "{:?}", sim.state);
        sim.set_surfaces(Arc::new(CollisionWorld::default()));
        sim.step_once([0.;3],None,None).unwrap();
        assert!(sim.state.velocity[0].abs() < 1e-6, "{:?}", sim.state);
        assert!((sim.state.velocity[2] - 7.).abs() < 1e-6);
    }

    #[test]
    fn airborne_wall_hit_does_not_restore_launch_speed_after_wall_disappears() {
        for speed in [12., 360.] {
            let mut body = snapshot();
            body.body.center = [0., 8., 0.];
            body.surfaces = vec![Aabb::new([0.52, 0., -5.], [0.7, 20., 5.]).unwrap()];
            let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
            sim.launch_drift = [speed, 7.];
            sim.step_once([0.; 3], None, None).unwrap();
            assert!(!sim.state.grounded);
            assert!(sim.state.velocity[0].abs() < 1e-6);
            sim.set_surfaces(Arc::new(CollisionWorld::default()));
            sim.step_once([0.; 3], None, None).unwrap();
            assert!(sim.state.velocity[0].abs() < 1e-6, "{:?}", sim.state);
            assert!((sim.state.velocity[2] - 7.).abs() < 1e-6);
        }
    }

    #[test]
    fn launch_drift_lasts_until_the_exact_landing_instant() {
        for belt in [0., -4.] {
            let mut sim = LivePhysicsSimulator::from_received(snapshot()).unwrap();
            let half = sim.stepper.step_seconds / 2.;
            sim.state.center[1] = 0.5 + 10. * half + 0.5 * sim.gravity * half * half;
            sim.state.velocity = [12., -10., 0.];
            sim.launch_drift = [12., 0.];
            sim.floor_motion = Arc::new(HashMap::from([(0, SurfaceMotion {
                linear: [belt, 0., 0.], spin: [0.; 3], center: [0.; 3],
            })]));
            sim.step_once([0.; 3], None, None).unwrap();
            assert!(sim.state.grounded);
            assert!((sim.state.center[0] - (12. + belt) * half).abs() < 1e-7, "{:?}", sim.state);
            assert_eq!(sim.state.velocity[0], belt);
            assert_eq!(sim.launch_drift, [0.; 2]);
        }
    }

    #[test]
    fn launch_drift_can_reach_a_ledge_outside_the_initial_footprint() {
        let mut body = snapshot();
        body.surfaces = vec![Aabb::new([0.6, -1., -2.], [4., 0., 2.]).unwrap()];
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        let half = sim.stepper.step_seconds / 2.;
        sim.state.center[1] = 0.5 + 10. * half + 0.5 * sim.gravity * half * half;
        sim.state.velocity = [360., -10., 0.];
        sim.launch_drift = [360., 0.];
        sim.step_once([0.; 3], None, None).unwrap();
        assert!(sim.state.grounded, "{:?}", sim.state);
        assert!((sim.state.center[0] - 360. * half).abs() < 1e-7, "{:?}", sim.state);
        assert_eq!(sim.state.velocity[0], 0.);
    }

    #[test]
    fn running_feedback_uses_the_simulated_belt_until_the_next_step() {
        use prediction_rewind::Rewind;
        let mut body = snapshot();
        body.body.center = [0.,0.5,0.];
        body.body.grounded = true;
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        let mut rewind = Rewind::default();
        let belt = |speed| Arc::new(HashMap::from([(0, SurfaceMotion {
            linear:[speed,0.,0.], spin:[0.;3], center:[0.;3],
        })]));
        sim.floor_motion = belt(6.);
        rewind.advance(&mut sim,100,Some(server_pose(96,[0.,0.5,0.],0.)),0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,108,None,0.,|_,_|{}).unwrap();
        sim.floor_motion = belt(-12.);
        let mut prediction = LocalPrediction::default();
        prediction.humanoid = Some("1:5".into());
        for (step,pose,expected) in [
            (108,None,6.),
            (108,Some(server_pose(100,[0.,0.5,1.],0.)),6.),
            (109,None,-12.),
        ] {
            rewind.advance(&mut sim,step,pose,0.,|_,_|{}).unwrap();
            assert_eq!(sim.state.velocity[0],expected);
            prediction.frame = Some(sim.current_frame());
            prediction.simulator = Some(sim.clone());
            assert_eq!(prediction.feedback().unwrap()["running_speed"],0.);
        }
    }

    #[test]
    fn replay_crosses_diagonal_conveyor_seam_inside_both_bounds() {
        use prediction_rewind::Rewind;
        let mut body = snapshot();
        body.body.center = [-0.75,0.5,0.];
        body.body.grounded = true;
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        let h = 0.5_f64.sqrt();
        let rot = [h,0.,-h, 0.,1.,0., h,0.,h];
        let belts = [-5.,5.].map(|d| Collider::new(ShapeKind::Block,
            [d*h,-0.5,d*h],rot,[10.,1.,20.],false).unwrap());
        sim.set_surfaces(Arc::new(CollisionWorld::new(belts.to_vec())));
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        sim.floor_motion = Arc::new(HashMap::from([
            (0, SurfaceMotion { linear:[360.,0.,0.], spin:[0.;3], center:[0.;3] }),
            (1, SurfaceMotion { linear:[0.,0.,8.], spin:[0.;3], center:[0.;3] }),
        ]));
        rewind.advance(&mut sim,101,None,0.,|_,_|{}).unwrap();
        assert_eq!(sim.motion.floor.unwrap().collider, 1);
        assert_eq!(sim.running_base, [0.,8.]);
        sim.floor_motion = Arc::default();
        rewind.advance(&mut sim,101,Some(server_pose(100,[-1.75,0.5,1.],0.)),0.,|_,_|{}).unwrap();
        assert_eq!(sim.state.center, [-0.25,0.5,1.]);
        assert_eq!(sim.motion.floor.unwrap().collider, 1);
        assert_eq!(sim.running_base, [0.,8.]);
    }

    #[test]
    fn replay_keeps_both_conveyors_on_a_single_step_transfer() {
        use prediction_rewind::Rewind;
        let mut body = snapshot();
        body.body.center = [-0.75,0.5,0.];
        body.body.grounded = true;
        body.surfaces = vec![
            Aabb::new([-10.,-1.,-10.],[0.,0.,10.]).unwrap(),
            Aabb::new([0.,-1.,-10.],[10.,0.,10.]).unwrap(),
        ];
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        let belts = |x,y| Arc::new(HashMap::from([
            (0, SurfaceMotion { linear:[x,0.,0.], spin:[0.;3], center:[0.;3] }),
            (1, SurfaceMotion { linear:[y,0.,0.], spin:[0.;3], center:[0.;3] }),
        ]));
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        sim.floor_motion = belts(360.,6.);
        rewind.advance(&mut sim,101,None,0.,|_,_|{}).unwrap();
        assert_eq!(sim.motion.floor.unwrap().collider, 1);
        assert_eq!(sim.running_base, [6.,0.]);
        let expected = sim.state;
        sim.floor_motion = belts(-12.,-20.);
        rewind.advance(&mut sim,101,Some(server_pose(100,[-0.75,0.5,1.],0.)),0.,|_,_|{}).unwrap();
        assert_eq!(sim.state.center[0], expected.center[0]);
        assert_eq!(sim.state.velocity, expected.velocity);
        assert_eq!(sim.running_base, [6.,0.]);
    }

    #[test]
    fn replay_rejects_replacement_conveyor_with_identical_geometry() {
        use prediction_rewind::Rewind;
        let mut body = snapshot();
        body.body.center = [0.,0.5,0.];
        body.body.grounded = true;
        let floor = body.surfaces[0];
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        let mut rewind = Rewind::default();
        let scene = |id:u64| {
            let mut scene = CollisionWorld::from_aabbs(&[floor]);
            scene.set_support_key(0,id);
            Arc::new(scene)
        };
        sim.set_surfaces(scene(11));
        sim.floor_motion = Arc::new(HashMap::from([(0,SurfaceMotion {
            linear:[12.,0.,0.], spin:[0.;3], center:[0.;3],
        })]));
        rewind.advance(&mut sim,100,Some(server_pose(96,[0.,0.5,0.],0.)),0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,104,None,0.,|_,_|{}).unwrap();
        sim.set_surfaces(scene(11 | (1<<52)));
        rewind.advance(&mut sim,104,Some(server_pose(100,[0.,0.5,1.],0.)),0.,|_,_|{}).unwrap();
        assert_eq!(sim.state.center,[0.,0.5,1.]);
        assert_eq!(sim.state.velocity,[0.;3]);
    }

    #[test]
    fn replay_preserves_takeoff_when_elevator_moves_after_launch() {
        use prediction_rewind::{Rewind, StepInput};
        for rise in [-0.125,0.125] {
            let mut body = snapshot();
            body.body.center = [0.,0.5,0.];
            body.body.grounded = true;
            let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
            let lift = |height| {
                let mut scene = CollisionWorld::from_aabbs(&[
                    Aabb::new([-8.,height-0.0625,-8.],[8.,height,8.]).unwrap()
                ]);
                scene.set_support_key(0,42);
                Arc::new(scene)
            };
            sim.set_surfaces(lift(0.));
            sim.floor_motion = Arc::new(HashMap::from([(0, SurfaceMotion {
                linear:[3.,rise*24.,0.], spin:[0.;3], center:[0.;3],
            })]));
            let mut rewind = Rewind::default();
            rewind.advance(&mut sim,100,Some(server_pose(96,[0.,0.5,0.],0.)),0.,|_,_|{}).unwrap();
            rewind.advance(&mut sim,104,None,0.,|_,_|{}).unwrap();
            let mut pose = server_pose(104,sim.state.center,0.);
            pose.center[2] += 1.;
            rewind.record_input(1,105,StepInput { direction:[0.;3], jump:Some(50.) });
            rewind.advance(&mut sim,112,None,0.,|_,_|{}).unwrap();
            let expected = sim.state;
            assert!(expected.velocity[1]>35.);
            sim.set_surfaces(lift(rise));
            rewind.advance(&mut sim,112,Some(pose),0.,|_,_|{}).unwrap();
            assert_eq!(sim.state.velocity,expected.velocity,"rise={rise}");
            assert_eq!(sim.state.center[..2],expected.center[..2]);
            assert_eq!(sim.state.center[2],1.);
        }
    }

    #[test]
    fn replay_preserves_takeoff_on_spinning_rollers_and_balls() {
        use prediction_rewind::{Rewind, StepInput};
        for kind in [ShapeKind::Cylinder, ShapeKind::Ball] {
            let run = |rotate: bool| {
                let mut body = snapshot();
                body.body.center = [0.,0.5,0.];
                body.body.grounded = true;
                let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
                let scene = |rot| {
                    let floor = Collider::new(kind,[0.,-8.,0.],rot,[16.;3],false).unwrap();
                    let mut world = CollisionWorld::new(vec![floor]);
                    world.set_support_key(0,87);
                    Arc::new(world)
                };
                sim.set_surfaces(scene([1.,0.,0.,0.,1.,0.,0.,0.,1.]));
                sim.floor_motion = Arc::new(HashMap::from([(0,SurfaceMotion {
                    linear:[4.,0.,0.], spin:[0.5,0.,0.], center:[0.,-8.,0.],
                })]));
                let mut rewind = Rewind::default();
                let origin = sim.state.center;
                rewind.advance(&mut sim,100,Some(server_pose(96,origin,0.)),0.,|_,_|{}).unwrap();
                rewind.advance(&mut sim,104,None,0.,|_,_|{}).unwrap();
                let mut pose = server_pose(104,sim.state.center,0.);
                pose.center[0] += 0.25;
                rewind.record_input(1,105,StepInput { direction:[0.;3], jump:Some(50.) });
                rewind.advance(&mut sim,112,None,0.,|_,_|{}).unwrap();
                if rotate {
                    let (s,c) = 0.03_f64.sin_cos();
                    sim.set_surfaces(scene(if kind == ShapeKind::Cylinder {
                        [1.,0.,0.,0.,c,-s,0.,s,c]
                    } else {
                        [c,0.,s,0.,1.,0.,-s,0.,c]
                    }));
                }
                sim.floor_motion = Arc::default();
                rewind.advance(&mut sim,112,Some(pose),0.,|_,_|{}).unwrap();
                sim.state
            };
            let expected = run(false);
            assert!(expected.velocity[0] > 3. && expected.velocity[2] > 3., "{kind:?}: {expected:?}");
            let actual = run(true);
            for i in 0..3 {
                assert!((actual.velocity[i]-expected.velocity[i]).abs()<1e-8, "{kind:?}: {actual:?} vs {expected:?}");
                assert!((actual.center[i]-expected.center[i]).abs()<1e-8);
            }
        }
    }

    #[test]
    fn replay_tracks_rotating_block_and_cylinder_decks_across_rebuilds() {
        use prediction_rewind::Rewind;
        for kind in [ShapeKind::Block,ShapeKind::Cylinder] {
            let run = |correct: bool| {
                let mut body = snapshot();
                body.body.center = [0.,0.5,if correct {0.} else {1.}];
                body.body.grounded = true;
                let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
                let mut rewind = Rewind::default();
                for (tick,yaw,spin) in [(104,0_f64,4.),(108,0.06,-2.),(112,0.03,0.)] {
                    let (s,c) = yaw.sin_cos();
                    let (rot,size) = if kind==ShapeKind::Block {
                        ([c,0.,s,0.,1.,0.,-s,0.,c],[20.,1.,12.])
                    } else {
                        ([0.,-c,s,1.,0.,0.,0.,s,c],[1.,16.,16.])
                    };
                    let deck = Collider::new(kind,[0.,-0.5,0.],rot,size,false).unwrap();
                    let mut scene = CollisionWorld::new(vec![deck]);
                    scene.set_support_key(0,77);
                    sim.set_surfaces(Arc::new(scene));
                    sim.floor_motion = Arc::new(HashMap::from([(0,SurfaceMotion {
                        linear:[0.;3],spin:[0.,spin,0.],center:[0.;3],
                    })]));
                    if tick==104 {
                        let start = sim.state.center;
                        rewind.advance(&mut sim,100,Some(server_pose(96,start,0.)),0.,|_,_|{}).unwrap();
                    }
                    rewind.advance(&mut sim,tick,None,0.,|_,_|{}).unwrap();
                }
                if correct {
                    rewind.advance(&mut sim,112,Some(server_pose(100,[0.,0.5,1.],0.)),0.,|_,_|{}).unwrap();
                }
                sim.state
            };
            let expected = run(false);
            let actual = run(true);
            assert!(expected.center[0]>0.03);
            for i in 0..3 {
                assert!((expected.center[i]-actual.center[i]).abs()<1e-8,"{kind:?}: {expected:?} vs {actual:?}");
            }
        }
    }

    #[test]
    fn replay_tracks_the_same_translating_floor_across_speed_changes() {
        use prediction_rewind::Rewind;
        let mut body = snapshot();
        body.body.center = [0.,0.5,0.];
        body.body.grounded = true;
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        let mut rewind = Rewind::default();
        for (tick,x,speed) in [(104,0.,12.),(108,0.25,-6.),(112,0.125,9.)] {
            let mut scene = CollisionWorld::from_aabbs(&[
                Aabb::new([x-10.,-1.,-10.],[x+10.,0.,10.]).unwrap()
            ]);
            scene.set_support_key(0,77);
            sim.set_surfaces(Arc::new(scene));
            sim.floor_motion = Arc::new(HashMap::from([(0,SurfaceMotion {
                linear:[speed,0.,0.],spin:[0.;3],center:[x,0.,0.],
            })]));
            if tick == 104 {
                rewind.advance(&mut sim,100,Some(server_pose(96,[0.,0.5,0.],0.)),0.,|_,_|{}).unwrap();
            }
            rewind.advance(&mut sim,tick,None,0.,|_,_|{}).unwrap();
        }
        let expected = sim.state;
        rewind.advance(&mut sim,112,Some(server_pose(100,[0.,0.5,1.],0.)),0.,|_,_|{}).unwrap();
        assert_eq!(sim.state.velocity,expected.velocity);
        assert!((sim.state.center[0]-expected.center[0]).abs()<1e-9,"{:?} vs {:?}",sim.state,expected);
        assert_eq!(sim.state.center[1],expected.center[1]);
        assert_eq!(sim.state.center[2],1.);
    }

    #[test]
    fn replay_rebinds_conveyor_after_unrelated_scene_rebuild() {
        use prediction_rewind::Rewind;
        for delayed in [false,true] {
            let mut body = snapshot();
            body.body.center = [0.,0.5,0.];
            body.body.grounded = true;
            let floor = body.surfaces[0];
            let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
            let mut rewind = Rewind::default();
            let belt = |id,speed| Arc::new(HashMap::from([(id,SurfaceMotion {
                linear:[speed,0.,0.], spin:[0.;3], center:[0.;3],
            })]));
            sim.floor_motion = belt(0,12.);
            rewind.advance(&mut sim,100,Some(server_pose(96,[0.,0.5,0.],0.)),0.,|_,_|{}).unwrap();
            rewind.advance(&mut sim,104,None,0.,|_,_|{}).unwrap();
            let old = Arc::downgrade(&sim.surfaces);
            sim.set_surfaces(Arc::new(CollisionWorld::from_aabbs(&[
                Aabb::new([20.;3],[21.;3]).unwrap(),floor,
            ])));
            assert!(old.upgrade().is_none());
            sim.floor_motion = belt(1,-6.);
            let step = if delayed {108} else {104};
            rewind.advance(&mut sim,step,None,0.,|_,_|{}).unwrap();
            let expected = sim.state;
            rewind.advance(&mut sim,step,Some(server_pose(100,[0.,0.5,1.],0.)),0.,|_,_|{}).unwrap();
            assert_eq!(sim.state.center[..2],expected.center[..2],"delayed={delayed}");
            assert_eq!(sim.state.center[2],1.);
            assert_eq!(sim.state.velocity,expected.velocity);
        }
    }

    #[test]
    fn replay_samples_original_conveyor_and_takeoff_motion() {
        use prediction_rewind::{Rewind, StepInput};
        for (stationary, tick) in [(false,100), (true,100), (false,104), (true,104)] {
            let mut body = snapshot();
            body.body.center = [0.,0.5,0.];
            body.body.grounded = true;
            let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
            let mut rewind = Rewind::default();
            let belt = |x,y| Arc::new(HashMap::from([(0, SurfaceMotion {
                linear:[x,y,0.], spin:[0.;3], center:[0.;3],
            })]));
            if !stationary { sim.floor_motion = belt(6.,0.); }
            rewind.advance(&mut sim,100,Some(server_pose(96,[0.,0.5,0.],0.)),0.,|_,_|{}).unwrap();
            rewind.advance(&mut sim,104,None,0.,|_,_|{}).unwrap();
            if !stationary { sim.floor_motion = belt(12.,3.); }
            rewind.record_input(1,105,StepInput { direction:[0.;3], jump:Some(50.) });
            rewind.advance(&mut sim,112,None,0.,|_,_|{}).unwrap();
            let before = sim.state;
            assert_eq!(before.velocity[0],if stationary {0.} else {12.});
            assert!(before.velocity[1]>40.);
            sim.floor_motion = belt(-20.,-5.);
            // At 104, replay must take off without an intervening walking step.
            let x = if stationary || tick == 100 { 0. } else { 4. * 6. / 240. };
            rewind.advance(&mut sim,112,Some(server_pose(tick,[x,0.5,1.],0.)),0.,|_,_|{}).unwrap();
            assert_eq!(sim.state.velocity,before.velocity);
            assert_eq!(sim.state.center[..2],before.center[..2]);
            assert_eq!(sim.state.center[2],1.);
            assert!(sim.replay_support.is_none());
            assert_eq!(sim.floor_motion[&0].linear[0],-20.);
        }
    }

    #[test]
    fn server_authority_prediction_moves_and_jumps_at_once() {
        use prediction_rewind::{Rewind, StepInput};
        let mut body = snapshot();
        body.body.center = [0.0, 0.5, 0.0];
        body.body.grounded = true;
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        let mut rewind = Rewind::default();
        rewind.record_input(1, 1000, StepInput::default());
        rewind.advance(&mut sim, 1000, Some(server_pose(960, [0.0, 0.5, 0.0], 0.0)), 0.0, |_, _| {}).unwrap();
        // Walk +X: the predicted character moves in the same tick.
        rewind.record_input(2, 1004, StepInput { direction: [1.0, 0.0, 0.0], jump: None });
        assert_eq!(rewind.advance(&mut sim, 1004, None, 1.0 / 60.0, |_, _| {}).unwrap(), 4);
        assert!((sim.state.center[0] - 1.0 * 10.0 / 240.0).abs() < 1e-9, "{:?}", sim.state.center);
        // Jump: up at once, before any server pose shows it.
        rewind.record_input(3, 1008, StepInput { direction: [1.0, 0.0, 0.0], jump: Some(50.0) });
        rewind.advance(&mut sim, 1008, None, 1.0 / 60.0, |_, _| {}).unwrap();
        assert!(rewind.jumping && sim.state.velocity[1] > 0.0 && sim.state.center[1] > 0.5);
    }

    #[test]
    fn server_walk_deadline_survives_restamping_and_correction_replay() {
        use prediction_rewind::{Rewind, StepInput};
        let mut body = snapshot();
        body.body.center = [0., 0.5, 0.];
        body.body.grounded = true;
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        let mut rewind = Rewind::default();
        rewind.record_input(1, 100, StepInput { direction: [1., 0., 0.], jump: None });
        rewind.record_walk_goal([20., 0., 0.], 124);
        rewind.restamp(1, 102);
        rewind.advance(&mut sim, 100, Some(server_pose(60, [0., 0.5, 0.], 0.)), 0., |_, _| {}).unwrap();
        rewind.advance(&mut sim, 160, None, 0.25, |_, _| {}).unwrap();
        assert!((sim.state.center[0] - 23. * 10. / 240.).abs() < 1e-8);
        rewind.advance(&mut sim, 160, Some(server_pose(110, [-1.5, 0.5, 0.], 0.)), 0., |_, _| {}).unwrap();
        assert_eq!(rewind.report()["replayed_steps"], 50);
        assert!((sim.state.center[0] + 1.5 - 14. * 10. / 240.).abs() < 1e-8, "{:?}", sim.state.center);
        assert_eq!(rewind.walk_sample_at(124).map(|s| s.position), Some(sim.state.center));
    }

    #[test]
    fn server_walk_replays_from_corrected_position_then_yields_to_manual_input() {
        use prediction_rewind::{Rewind, StepInput};
        let mut body = snapshot();
        body.body.center = [0., 0.5, 0.];
        body.body.grounded = true;
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        let mut rewind = Rewind::default();
        let walk = StepInput { direction: [1., 0., 0.], jump: None };
        rewind.record_input(1, 100, walk);
        rewind.record_walk_goal([1.25, 0., 0.], 200);
        rewind.restamp(1, 102);
        rewind.advance(&mut sim, 100, Some(server_pose(60, [0., 0.5, 0.], 0.)), 0., |_, _| {}).unwrap();
        rewind.advance(&mut sim, 160, None, 0.25, |_, _| {}).unwrap();
        assert!((sim.state.center[0] - 1.25).abs() < 1e-8);
        // Replay from a lateral correction with enough steps to reach the goal.
        rewind.advance(&mut sim, 160, Some(server_pose(110, [0., 0.5, 1.5], 0.)), 0., |_, _| {}).unwrap();
        assert_eq!(rewind.report()["replayed_steps"], 50);
        assert!((sim.state.center[0] - 1.25).hypot(sim.state.center[2]) < 1e-8, "{:?}", sim.state.center);
        rewind.record_input(2, 161, walk);
        rewind.record_walk_goal([1.3, 0., 0.], 200);
        rewind.record_input(2, 161, walk);
        rewind.advance(&mut sim, 185, None, 0.1, |_, _| {}).unwrap();
        assert!((sim.state.center[0] - 1.25 - 25. * 10. / 240.).abs() < 1e-8);
    }

    #[test]
    fn server_authority_reconcile_resets_to_the_server_step_and_replays_inputs() {
        use prediction_rewind::{Rewind, StepInput};
        let mut body = snapshot();
        body.body.center = [0.0, 0.5, 0.0];
        body.body.grounded = true;
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        let mut rewind = Rewind::default();
        let walk = StepInput { direction: [1.0, 0.0, 0.0], jump: None };
        rewind.record_input(1, 100, walk);
        rewind.advance(&mut sim, 100, Some(server_pose(60, [0.0, 0.5, 0.0], 0.0)), 0.0, |_, _| {}).unwrap();
        for tick in 2..=10u64 {
            rewind.record_input(tick, 100 + 4 * (tick as u32 - 1), walk);
            rewind.advance(&mut sim, 100 + 4 * (tick as u32 - 1), None, 1.0 / 60.0, |_, _| {}).unwrap();
        }
        // 36 steps of walking at 10 studs/s from x = 0.
        let speed = 10.0 / 240.0;
        assert!((sim.state.center[0] - 36.0 * speed).abs() < 1e-9);
        // The server agrees at step 120 (x = 20 steps of walking): no change.
        rewind.advance(&mut sim, 136, Some(server_pose(120, [20.0 * speed, 0.5, 0.0], 0.0)), 1.0 / 60.0, |_, _| {}).unwrap();
        assert!((sim.state.center[0] - 36.0 * speed).abs() < 1e-9);
        // The server was blocked: at step 124 it is 2 studs behind. The
        // prediction restarts there and replays the 12 later steps.
        rewind.advance(&mut sim, 136, Some(server_pose(124, [24.0 * speed - 2.0, 0.5, 0.0], 0.0)), 0.0, |_, _| {}).unwrap();
        assert!((sim.state.center[0] - (36.0 * speed - 2.0)).abs() < 1e-9, "{:?}", sim.state.center);
        // The shown pose eases toward it instead of jumping 2 studs.
        assert!((rewind.visual_offset()[0] - 2.0).abs() < 1e-9);
        rewind.advance(&mut sim, 140, None, 0.1, |_, _| {}).unwrap();
        assert!(rewind.visual_offset()[0].abs() < 0.3);
    }

    #[test]
    fn server_authority_idle_body_stays_grounded_through_reconciles() {
        use prediction_rewind::{Rewind, StepInput};
        let mut body = snapshot();
        body.surfaces = vec![Aabb::new([-50.0, -1.0, -50.0], [50.0, 0.4, 50.0]).unwrap()];
        body.body.center = [0.0, 3.0, 0.0];
        body.body.grounded = true;
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        let mut rewind = Rewind::default();
        rewind.record_input(1, 100, StepInput::default());
        rewind.advance(&mut sim, 100, Some(server_pose(50, [0.0, 3.0, 0.0], 0.0)), 0.0, |_, _| {}).unwrap();
        let mut target = 100;
        for tick in 0..200u32 {
            target += 4;
            // Server poses with the small vertical jitter seen live.
            let vy = [0.0, 0.1, -0.4, 0.1][(tick % 4) as usize];
            let pose = (tick % 2 == 0).then(|| server_pose(target - 44, [0.0, 3.0, 0.0], vy));
            rewind.advance(&mut sim, target, pose, 1.0 / 60.0, |_, _| {}).unwrap();
            assert!(sim.state.grounded && (sim.state.center[1] - 3.0).abs() < 1e-9, "tick {tick}: {:?}", sim.state);
        }
    }

    #[test]
    fn server_authority_stops_at_a_wall_the_server_stopped_at() {
        use prediction_rewind::{Rewind, StepInput};
        let mut body = snapshot();
        body.body.center = [0.0, 0.5, 0.0];
        body.body.grounded = true;
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        let mut rewind = Rewind::default();
        let walk = StepInput { direction: [1.0, 0.0, 0.0], jump: None };
        rewind.record_input(1, 100, walk);
        rewind.advance(&mut sim, 100, Some(server_pose(56, [0.0, 0.5, 0.0], 0.0)), 0.0, |_, _| {}).unwrap();
        // The server walks 0.5 studs and is stopped at x = 0.5 (a wall Rove
        // has no collider for); its poses lag the prediction by 40 steps.
        let speed = 10.0 / 240.0;
        let mut target = 100;
        for _ in 0..60 {
            target += 4;
            let step = target - 40;
            let x = ((step as f64 - 100.0) * speed).clamp(0.0, 0.5);
            rewind.advance(&mut sim, target, Some(server_pose(step, [x, 0.5, 0.0], 0.0)), 1.0 / 60.0, |_, _| {}).unwrap();
        }
        assert!((sim.state.center[0] - 0.5).abs() < 1e-6, "{:?}", sim.state.center);
        // Walking back is not blocked.
        rewind.record_input(2, target, StepInput { direction: [-1.0, 0.0, 0.0], jump: None });
        rewind.advance(&mut sim, target + 24, None, 1.0 / 60.0, |_, _| {}).unwrap();
        assert!(sim.state.center[0] < 0.5 - 20.0 * speed);
    }

    #[test]
    fn replay_preserves_takeoff_on_laterally_shifted_ramp() {
        use prediction_rewind::{Rewind, StepInput};
        let mut body = snapshot();
        body.body.center = [10.,8.,0.];
        body.body.half_size = [1.,3.,0.5];
        body.body.grounded = true;
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        sim.set_humanoid_shape(2.,45.);
        let ramp = |z| {
            let rot = [0.,0.,1.,0.,1.,0.,-1.,0.,0.];
            let wedge = Collider::new(ShapeKind::Wedge,[10.,5.,z],rot,[10.,10.,20.],false).unwrap();
            let mut scene = CollisionWorld::new(vec![wedge]);
            scene.set_support_key(0,123);
            Arc::new(scene)
        };
        sim.set_surfaces(ramp(0.));
        sim.floor_motion = Arc::new(HashMap::from([(0,SurfaceMotion {
            linear:[0.,0.,6.],spin:[0.;3],center:[10.,5.,0.],
        })]));
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim,100,Some(server_pose(96,[10.,8.,0.],0.)),0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,104,None,0.,|_,_|{}).unwrap();
        let mut pose = server_pose(104,sim.state.center,0.);
        pose.center[2] += 1.;
        rewind.record_input(1,105,StepInput { direction:[0.;3],jump:Some(50.) });
        rewind.advance(&mut sim,112,None,0.,|_,_|{}).unwrap();
        let expected = sim.state;
        assert_eq!(expected.velocity[2],6.);
        sim.set_surfaces(ramp(0.25));
        rewind.advance(&mut sim,112,Some(pose),0.,|_,_|{}).unwrap();
        assert_eq!(sim.state.velocity,expected.velocity);
        assert!((sim.state.center[2]-expected.center[2]-1.).abs()<1e-8);
    }

    #[test]
    fn predicted_takeoff_works_while_running_up_and_down_a_ramp() {
        use prediction_rewind::{Rewind, StepInput};
        for x in [1., -1.] {
            let rot = [0., 0., 1., 0., 1., 0., -1., 0., 0.];
            let wedge = Collider::new(ShapeKind::Wedge, [10., 5., 0.], rot, [10., 10., 20.], false).unwrap();
            let mut body = snapshot();
            body.body.center = [10., 8., 0.];
            body.body.half_size = [1., 3., 0.5];
            body.body.grounded = true;
            body.walk_speed = 24.;
            let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
            sim.set_humanoid_shape(2., 45.);
            sim.set_surfaces(Arc::new(CollisionWorld::new(vec![wedge])));
            let mut rewind = Rewind::default();
            let direction = [x, 0., 0.];
            rewind.record_input(1, 100, StepInput { direction, jump: None });
            rewind.advance(&mut sim, 100, Some(server_pose(96, [10., 8., 0.], 0.)), 0., |_, _| {}).unwrap();
            rewind.advance(&mut sim, 115, None, 0., |_, _| {}).unwrap();
            assert!(sim.state.grounded && sim.state.velocity[1] * x > 0., "{:?}", sim.state);
            rewind.record_input(2, 116, StepInput { direction, jump: Some(50.) });
            rewind.advance(&mut sim, 116, None, 0., |_, _| {}).unwrap();
            assert!(rewind.jumped && !sim.state.grounded && sim.state.velocity[1] > 45., "{:?}", sim.state);
        }
    }

    #[test]
    fn predicted_takeoff_respects_the_server_only_floor_bounds() {
        use prediction_rewind::{Rewind, StepInput};
        for (x, y, supported) in [
            (FLOOR_HALF_EXTENT, 0.5, true),
            (FLOOR_HALF_EXTENT + 0.1, 0.5, false),
            (0., 1., false),
        ] {
            let mut body = snapshot();
            body.surfaces.clear();
            body.body.center = [0., 0.5, 0.];
            body.body.grounded = true;
            let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
            let mut rewind = Rewind::default();
            rewind.advance(&mut sim, 100, Some(server_pose(96, [0., 0.5, 0.], 0.)), 0., |_, _| {}).unwrap();
            // The previous step's grounded flag survives a position correction.
            sim.state.center = [x, y, 0.];
            rewind.record_input(1, 101, StepInput { direction: [0.; 3], jump: Some(50.) });
            rewind.advance(&mut sim, 101, None, 0., |_, _| {}).unwrap();
            assert_eq!(rewind.jumped, supported, "x={x} y={y}");
            assert_eq!(sim.state.velocity[1] > 0., supported);
        }
    }

    #[test]
    fn locally_predicted_landing_needs_support_before_the_next_server_pose() {
        use prediction_rewind::{Rewind, StepInput};
        for remove in [true, false] {
            let mut body = snapshot();
            let mut sim = LivePhysicsSimulator::from_received(body.clone()).unwrap();
            let mut rewind = Rewind::default();
            rewind.advance(&mut sim, 100, Some(server_pose(96, body.body.center, -1.)), 0., |_, _| {}).unwrap();
            rewind.advance(&mut sim, 124, None, 0., |_, _| {}).unwrap();
            assert!(sim.state.grounded);
            if remove {
                body.surfaces.clear();
                sim.set_surfaces(LivePhysicsSimulator::from_received(body).unwrap().surfaces);
            }
            rewind.record_input(1, 125, StepInput { direction: [0.; 3], jump: Some(50.) });
            rewind.advance(&mut sim, 125, None, 0., |_, _| {}).unwrap();
            assert_eq!(rewind.jumped, !remove);
            assert!(!sim.state.grounded);
            assert_eq!(sim.state.velocity[1] > 0., !remove);
        }
    }

    #[test]
    fn predicted_jump_requires_current_support_after_platform_streaming() {
        use prediction_rewind::{Rewind, StepInput};
        for (mapped, replacement, can_jump) in [
            (true, None, false),
            (true, Some(-0.5), false),
            (true, Some(0.0), true),
            (false, None, true),
        ] {
            let mut body = snapshot();
            body.body.center = [0., 0.5, 0.];
            body.body.grounded = true;
            if !mapped {
                body.surfaces.clear();
            }
            let mut sim = LivePhysicsSimulator::from_received(body.clone()).unwrap();
            let mut rewind = Rewind::default();
            rewind.advance(&mut sim, 100, Some(server_pose(96, [0., 0.5, 0.], 0.)), 0., |_, _| {}).unwrap();
            body.surfaces.clear();
            if let Some(top) = replacement {
                body.surfaces.push(Aabb::new([-10., -1., -10.], [10., top, 10.]).unwrap());
            }
            sim.set_surfaces(LivePhysicsSimulator::from_received(body).unwrap().surfaces);
            rewind.record_input(1, 101, StepInput { direction: [0.; 3], jump: Some(50.) });
            rewind.advance(&mut sim, 101, None, 0., |_, _| {}).unwrap();
            assert_eq!(rewind.jumped, can_jump, "mapped={mapped} replacement={replacement:?}");
            assert!(!sim.state.grounded);
            assert_eq!(sim.state.velocity[1] > 0., can_jump);
        }
    }

    #[test]
    fn streamed_platform_replaces_the_fallback_before_the_next_server_pose() {
        use prediction_rewind::{Rewind, StepInput};
        let mut body = snapshot();
        let platform = LivePhysicsSimulator::from_received(body.clone()).unwrap().surfaces;
        body.surfaces.clear();
        body.body.center = [9.5, 0.5, 0.];
        body.body.grounded = true;
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        let mut rewind = Rewind::default();
        rewind.record_input(1, 100, StepInput { direction: [1., 0., 0.], jump: None });
        rewind.advance(&mut sim, 100, Some(server_pose(96, [9.5,0.5,0.],0.)), 0., |_, _| {}).unwrap();
        rewind.advance(&mut sim, 104, None, 0., |_, _| {}).unwrap();
        assert!(sim.state.grounded);
        sim.set_surfaces(platform);
        rewind.advance(&mut sim, 144, None, 0., |_, _| {}).unwrap();
        assert!(!sim.state.grounded && sim.state.velocity[1] < 0., "{:?}",sim.state);
    }

    #[test]
    fn server_ground_pose_on_a_known_ledge_does_not_bridge_the_drop() {
        use prediction_rewind::{Rewind, StepInput};
        let mut body = snapshot();
        body.surfaces.push(Aabb::new([-20., -5., -20.], [20., -4., 20.]).unwrap());
        body.body.center = [9.5, 0.5, 0.];
        body.body.grounded = true;
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        let mut rewind = Rewind::default();
        rewind.record_input(1, 100, StepInput { direction: [1., 0., 0.], jump: None });
        rewind.advance(&mut sim, 100, Some(server_pose(96, [9.5,0.5,0.],0.)), 0., |_, _| {}).unwrap();
        rewind.advance(&mut sim, 108, Some(server_pose(100, [9.5,0.5,0.],0.)), 0., |_, _| {}).unwrap();
        assert!(sim.state.grounded);
        rewind.advance(&mut sim, 144, None, 0., |_, _| {}).unwrap();
        assert!(!sim.state.grounded && sim.state.velocity[1] < 0., "{:?}",sim.state);
        rewind.advance(&mut sim, 208, None, 0., |_, _| {}).unwrap();
        assert!(sim.state.grounded && (sim.state.center[1]+3.5).abs()<1e-6, "{:?}",sim.state);
    }

    #[test]
    fn server_authority_keeps_the_ground_the_server_stood_on() {
        use prediction_rewind::{Rewind, StepInput};
        // No collider under the character at all (a mesh Rove cannot see):
        // the server's two grounded poses at y = 3 make that height a floor,
        // so the prediction walks on instead of falling.
        let mut body = snapshot();
        body.surfaces = vec![Aabb::new([100.0, -1.0, 100.0], [101.0, 0.0, 101.0]).unwrap()];
        body.body.center = [0.0, 3.0, 0.0];
        let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
        let mut rewind = Rewind::default();
        let walk = StepInput { direction: [1.0, 0.0, 0.0], jump: None };
        rewind.record_input(1, 100, walk);
        rewind.advance(&mut sim, 100, Some(server_pose(56, [0.0, 3.0, 0.0], 0.0)), 0.0, |_, _| {}).unwrap();
        rewind.advance(&mut sim, 104, Some(server_pose(60, [0.0, 3.0, 0.0], 0.0)), 0.0, |_, _| {}).unwrap();
        for target in (108..400).step_by(4) {
            rewind.advance(&mut sim, target, None, 1.0 / 60.0, |_, _| {}).unwrap();
        }
        assert!((sim.state.center[1] - 3.0).abs() < 1e-9 && sim.state.grounded, "{:?}", sim.state);
        // A jump lands back on that floor.
        rewind.record_input(2, 400, StepInput { direction: [1.0, 0.0, 0.0], jump: Some(50.0) });
        rewind.advance(&mut sim, 404, None, 1.0 / 60.0, |_, _| {}).unwrap();
        assert!(sim.state.center[1] > 3.0);
        rewind.record_input(3, 408, walk);
        for target in (408..800).step_by(4) {
            rewind.advance(&mut sim, target, None, 1.0 / 60.0, |_, _| {}).unwrap();
        }
        assert!((sim.state.center[1] - 3.0).abs() < 1e-9 && sim.state.grounded && !rewind.jumping);
    }

    #[test]
    fn movement_intent_is_normalized_and_rejects_invalid_bounds() {
        let mut simulator = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        simulator.advance(1.0, idle()).unwrap();
        let frame = simulator
            .advance(
                1.1,
                MovementIntent {
                    direction: [3.0, 900.0, 4.0],
                },
            )
            .unwrap();
        assert!((frame.velocity[0] - 6.0).abs() < 1.0e-9);
        assert!((frame.velocity[2] - 8.0).abs() < 1.0e-9);
        assert_eq!(frame.velocity[1], 0.0);

        let mut simulator = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        simulator.advance(1.0, idle()).unwrap();
        assert_eq!(
            simulator.advance(
                1.1,
                MovementIntent {
                    direction: [f64::NAN, 0.0, 0.0],
                }
            ),
            Err(LivePhysicsError::InvalidIntent)
        );

        let mut simulator = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        simulator.advance(1.0, idle()).unwrap();
        assert_eq!(
            simulator.advance(1.3, idle()),
            Err(LivePhysicsError::InvalidTime)
        );
    }

    #[test]
    fn respawn_or_session_change_invalidates_old_prediction() {
        let changes: [fn(&mut OwnBinding); 3] = [
            |binding: &mut OwnBinding| binding.character_id += 1,
            |binding: &mut OwnBinding| binding.root_part_id += 1,
            |binding: &mut OwnBinding| binding.world_generation += 1,
        ];
        for change in changes {
            let mut simulator = LivePhysicsSimulator::from_received(snapshot()).unwrap();
            let mut received = snapshot();
            received.revision += 1;
            received.received_at_monotonic += 0.1;
            change(&mut received.evidence.binding);
            assert_eq!(
                simulator.reconcile_received(received),
                Err(LivePhysicsError::BindingChanged)
            );
            assert_eq!(
                simulator.advance(1.1, idle()),
                Err(LivePhysicsError::Invalidated)
            );
        }

        let mut simulator = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        let mut lost_ownership = snapshot();
        lost_ownership.revision += 1;
        lost_ownership.received_at_monotonic += 0.1;
        lost_ownership.evidence.ownership_granted = Some(ReceivedFlag {
            value: false,
            source: EvidenceSource::ServerReplication,
        });
        assert_eq!(
            simulator.reconcile_received(lost_ownership),
            Err(LivePhysicsError::MissingOrUntrustedAuthorityEvidence)
        );
        assert_eq!(
            simulator.advance(1.1, idle()),
            Err(LivePhysicsError::Invalidated)
        );
    }

    #[test]
    fn scheduler_skips_early_calls_and_checks_only_completed_jobs() {
        let integrity = SessionIntegrity::new();
        let mut simulator = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        simulator.set_integrity(integrity.clone());
        simulator.advance(1.0, idle()).unwrap();
        let skipped = simulator.advance(1.005, idle()).unwrap();
        assert_eq!(skipped.fixed_steps, 0);
        assert_eq!(skipped.simulated_seconds, 0.0);
        assert_eq!(simulator.job_report()["job_scheduler"]["admitted_jobs"], 1);
        assert_eq!(
            simulator.job_report()["job_statistics"]["completed_jobs"],
            1
        );
        assert_eq!(
            integrity.report()["physics_comparison_checks"]["physics_gravity_consistency"],
            1
        );

        simulator.advance(1.02, idle()).unwrap();
        assert_eq!(simulator.job_report()["job_scheduler"]["admitted_jobs"], 2);
        assert_eq!(
            simulator.job_report()["job_statistics"]["completed_jobs"],
            2
        );
        assert_eq!(integrity.wire_status(), Ok(0));
        for producer in [
            "physics_interval_smoothing",
            "physics_gravity_consistency",
            "physics_scheduler_mode",
            "physics_world_bounds",
        ] {
            assert_eq!(integrity.report()["physics_comparison_checks"][producer], 2);
        }
    }

    #[test]
    fn physics_configuration_mismatches_are_sticky_and_not_repaired() {
        let integrity = SessionIntegrity::new();
        let mut gravity = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        gravity.set_integrity(integrity.clone());
        gravity.stepper.gravity = 25.0;
        gravity.advance(1.0, idle()).unwrap();
        assert_eq!(gravity.stepper.gravity, 25.0);
        assert_eq!(integrity.wire_status(), Ok(0x80));
        gravity.stepper.gravity = gravity.gravity;
        gravity.advance(1.1, idle()).unwrap();
        assert_eq!(integrity.wire_status(), Ok(0x80));

        let integrity = SessionIntegrity::new();
        let mut smoothing = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        smoothing.set_integrity(integrity.clone());
        smoothing.job_statistics.smoothing = 0.2;
        smoothing.advance(1.0, idle()).unwrap();
        assert_eq!(smoothing.job_statistics.smoothing, 0.2);
        assert_eq!(integrity.wire_status(), Ok(0x80));

        let integrity = SessionIntegrity::new();
        let mut bounds = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        bounds.set_integrity(integrity.clone());
        bounds.job_statistics.world_bounds[0] = 0.0;
        bounds.advance(1.0, idle()).unwrap();
        assert_eq!(integrity.wire_status(), Ok(0x80));

        let integrity = SessionIntegrity::new();
        let mut scheduler = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        scheduler.set_integrity(integrity.clone());
        scheduler.job_scheduler.configured_interval_enabled = false;
        scheduler.advance(1.0, idle()).unwrap();
        assert!(!scheduler.job_scheduler.configured_interval_enabled);
        assert_eq!(integrity.wire_status(), Ok(0x20_0000));
    }

    #[test]
    fn job_statistics_use_native_average_recurrence_and_first_sample_rule() {
        let mut statistics = PhysicsJobStatistics::default();
        assert_eq!(statistics.report()["interval_samples"], 0);
        for now in [1.0, 1.1, 1.3, 1.6] {
            statistics.completed(now, None);
        }
        let report = statistics.report();
        assert_eq!(report["completed_jobs"], 4);
        assert_eq!(report["interval_samples"], 3);
        assert!((report["last_interval_seconds"].as_f64().unwrap() - 0.3).abs() < 1.0e-12);
        assert!((report["mean_interval_seconds"].as_f64().unwrap() - 0.11475).abs() < 1.0e-12);
        assert!(
            (report["interval_variance_seconds_squared"]
                .as_f64()
                .unwrap()
                - 0.002144565625)
                .abs()
                < 1.0e-12
        );
    }

    #[test]
    fn collider_memo_matches_a_fresh_build_after_moves_toggles_and_removals() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        let mut memo = ColliderMemo::default();
        let check = |world: &rove_client_core::world::WorldStore, memo: &mut ColliderMemo| {
            let view = world.view();
            let cached = received_surfaces_memo(&view, &parents, Some("1:3"), Some("1:6"), None, memo).0;
            let fresh = received_surfaces_excluding_and_terrain(&view, &parents, Some("1:3"), Some("1:6"), None).0;
            assert_eq!(format!("{cached:?}"), format!("{fresh:?}"));
            cached
        };
        let first = check(&world, &mut memo);
        assert!(!first.is_empty());
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":11,"actions":[
            {"kind":"set","sequence":11,"id":"1:7","fields":{"CFrame":{"position":[5,-3,1],"rotation_id":1}}}
        ]})).unwrap();
        let moved = check(&world, &mut memo);
        assert_ne!(format!("{first:?}"), format!("{moved:?}"));
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":12,"actions":[
            {"kind":"set","sequence":12,"id":"1:7","fields":{"CanCollide":false}}
        ]})).unwrap();
        check(&world, &mut memo);
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":13,"actions":[
            {"kind":"set","sequence":13,"id":"1:7","fields":{"CanCollide":true}}
        ]})).unwrap();
        check(&world, &mut memo);
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":14,"actions":[
            {"kind":"remove","sequence":14,"id":"1:7"}
        ]})).unwrap();
        check(&world, &mut memo);
    }

    /// weird strict dad's door: the leaf is welded (WeldConstraint) to an
    /// anchored hinge, a handle is welded (Weld) to the leaf. The server turns
    /// the hinge 90 degrees and replicates only the hinge; the leaf's and the
    /// handle's colliders follow it, as on Roblox, where setting the hinge's
    /// CFrame moves its assembly.
    #[test]
    fn welded_parts_follow_their_anchored_root_in_the_colliders() {
        for class in ["Weld", "Glue", "ManualGlue"] {
            check_anchored_handle(class);
        }
    }

    fn check_anchored_handle(class: &str) {
        let mut source = received_world(7.0).to_snapshot();
        source["nodes"].as_array_mut().unwrap().extend([
            serde_json::json!({"id":"1:300","class_name":"Part","parent":"1:4","properties":{
                "Anchored":true,"CanCollide":true,"Size":{"$vector3":[0.5,8,0.5]},
                "CFrame":{"position":[20,4,0],"rotation_id":2}}}),
            serde_json::json!({"id":"1:301","class_name":"Part","parent":"1:4","properties":{
                "Anchored":false,"CanCollide":true,"Size":{"$vector3":[5,8,0.5]},
                "CFrame":{"position":[22.5,4,0],"rotation_id":2}}}),
            serde_json::json!({"id":"1:302","class_name":"WeldConstraint","parent":"1:301","properties":{
                "Part0Internal":{"$ref":"1:300"},"Part1Internal":{"$ref":"1:301"},"Enabled":true,
                "CFrame0":{"position":[2.5,0,0],"rotation_id":2}}}),
            serde_json::json!({"id":"1:303","class_name":"Part","parent":"1:4","properties":{
                "Anchored":false,"CanCollide":true,"Size":{"$vector3":[0.5,1,1]},
                "CFrame":{"position":[24.5,4,0.5],"rotation_id":2}}}),
            serde_json::json!({"id":"1:304","class_name":class,"parent":"1:303","properties":{
                "Part0":{"$ref":"1:301"},"Part1":{"$ref":"1:303"},"Enabled":true,
                "C0":{"position":[2,0,0.5],"rotation_id":2},"C1":{"position":[0,0,0],"rotation_id":2}}}),
        ]);
        let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let parents = test_parents();
        let near = |c: &Collider, min: [f64; 3], max: [f64; 3]| {
            (0..3).all(|i| (c.minimum[i] - min[i]).abs() < 1e-3 && (c.maximum[i] - max[i]).abs() < 1e-3)
        };
        let closed = received_surfaces_excluding_and_terrain(&world.view(), &parents, None, None, None).0;
        assert!(closed.iter().any(|c| near(c, [20., 0., -0.25], [25., 8., 0.25])), "closed leaf: {closed:?}");
        // The server turns the hinge 90 degrees about Y (rotation id 32).
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":11,"actions":[
            {"kind":"set","sequence":11,"id":"1:300","fields":{"CFrame":{"position":[20,4,0],"rotation_id":32}}}
        ]})).unwrap();
        let open = received_surfaces_excluding_and_terrain(&world.view(), &parents, None, None, None).0;
        assert!(!open.iter().any(|c| near(c, [20., 0., -0.25], [25., 8., 0.25])), "the leaf still closes the doorway: {open:?}");
        assert!(open.iter().any(|c| near(c, [19.75, 0., -5.], [20.25, 8., 0.])), "open leaf: {open:?}");
        // The handle sits 2 studs along the leaf and 0.5 out: now at (20.5, 4, -4.5).
        assert!(open.iter().any(|c| near(c, [20.0, 3.5, -4.75], [21.0, 4.5, -4.25])), "handle: {open:?}");
    }

    #[test]
    fn loose_colliders_follow_connected_roots_through_reversed_links_and_newer_receipts() {
        use serde_json::json;
        for key in ["AssemblyRootPart", "PhysicsRepRootPart"] {
            let mut source = received_world(7.).to_snapshot();
            let frame = |x| json!({"position":[x,0,0],"rotation_id":2});
            source["nodes"].as_array_mut().unwrap().extend([
                json!({"id":"1:300","class_name":"Part","parent":"1:4","properties":{
                    "Anchored":false,"CanCollide":false,"CFrame":frame(20)}}),
                json!({"id":"1:301","class_name":"Part","parent":"1:4","properties":{
                    "Anchored":false,"CanCollide":true,"Size":{"$vector3":[1,1,1]},
                    "CFrame":frame(10),(key):{"$ref":"1:300"}}}),
                json!({"id":"1:302","class_name":"Part","parent":"1:4","properties":{
                    "Anchored":false,"CanCollide":true,"Size":{"$vector3":[2,1,1]},
                    "CFrame":frame(40),(key):{"$ref":"1:300"}}}),
                json!({"id":"1:303","class_name":"Weld","parent":"1:300","properties":{
                    "Part0":{"$ref":"1:300"},"Part1":{"$ref":"1:301"},"C0":frame(2),"C1":frame(0)}}),
                json!({"id":"1:304","class_name":"Weld","parent":"1:301","properties":{
                    "Part0":{"$ref":"1:302"},"Part1":{"$ref":"1:301"},"C0":frame(-1),"C1":frame(0)}}),
            ]);
            let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
            let mut memo = ColliderMemo::default();
            for (seq,id,fields,expected) in [
                (11,"1:300",json!({"ReplicationPV":{"position":[25,3,10],"rotation_id":32}}),[25.,3.,7.]),
                (12,"1:302",json!({"CFrame":frame(50)}),[50.,0.,0.]),
                (13,"1:300",json!({"CFrame":frame(30)}),[33.,0.,0.]),
                (14,"1:303",json!({"Enabled":false}),[50.,0.,0.]),
                (15,"1:303",json!({"Enabled":true}),[33.,0.,0.]),
                (16,"1:302",json!({(key):{"$ref":"1:7"}}),[50.,0.,0.]),
            ] {
                world.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                    {"kind":"set","sequence":seq,"id":id,"fields":fields}
                ]})).unwrap();
                let surfaces = received_surfaces_memo(&world.view(), &test_parents(), Some("1:3"), Some("1:6"), None, &mut memo).0;
                assert!(surfaces.iter().any(|c| c.center==expected), "{key} at {seq}: {surfaces:?}");
                // The intermediate part shares the cached root but has its own
                // revision and stays attached when only the leaf changes root.
                let middle = match seq {
                    11 | 12 => [25.,3.,8.],
                    14 => [10.,0.,0.],
                    _ => [32.,0.,0.],
                };
                assert!(surfaces.iter().any(|c| c.center == middle), "{key} middle at {seq}: {surfaces:?}");
            }
        }
    }

    #[test]
    fn received_socket_colliders_follow_nested_bones_and_release_nonkinematic_links() {
        use serde_json::json;
        for class in ["RigidConstraint", "AnimationConstraint"] {
            let mut source = received_world(7.0).to_snapshot();
            let frame = |x: i32| json!({"position":[x,0,0],"rotation_id":2});
            source["nodes"].as_array_mut().unwrap().extend([
                json!({"id":"1:300","class_name":"Part","parent":"1:4","properties":{
                    "Anchored":true,"CanCollide":false,"CFrame":frame(20)}}),
                json!({"id":"1:301","class_name":"Part","parent":"1:4","properties":{
                    "Anchored":false,"CanCollide":true,"Size":{"$vector3":[1,1,1]},"CFrame":frame(40)}}),
                json!({"id":"1:302","class_name":"Bone","parent":"1:300","properties":{
                    "CFrame":frame(2),"Transform":{"position":[0,1,0],"rotation":[0,-1,0,1,0,0,0,0,1]}}}),
                json!({"id":"1:303","class_name":"Attachment","parent":"1:302","properties":{"CFrame":frame(3)}}),
                json!({"id":"1:304","class_name":"Attachment","parent":"1:301","properties":{"CFrame":frame(1)}}),
                json!({"id":"1:305","class_name":class,"parent":"1:300","properties":{
                    "Enabled":true,"Attachment0":{"$ref":"1:303"},"Attachment1":{"$ref":"1:304"},
                    "IsKinematic":true,"Transform":frame(4)}}),
            ]);
            let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
            let parents = test_parents();
            let mut memo = ColliderMemo::default();
            let mut check = |world: &rove_client_core::world::WorldStore, center: [f64; 3]| {
                let surfaces = received_surfaces_memo(&world.view(), &parents, None, None, None, &mut memo).0;
                assert!(surfaces.iter().any(|c| c.center==center), "{class}: {center:?}");
            };
            let y = if class=="RigidConstraint" {3.} else {7.};
            check(&world, [22.,y,0.]);
            world.apply_delta(&json!({"version":1,"delta":true,"sequence":11,"actions":[
                {"kind":"set","sequence":11,"id":"1:303","fields":{"CFrame":frame(6)}}
            ]})).unwrap();
            check(&world, [22.,y+3.,0.]);
            let release = if class=="RigidConstraint" {json!({"Enabled":false})} else {json!({"IsKinematic":false})};
            world.apply_delta(&json!({"version":1,"delta":true,"sequence":12,"actions":[
                {"kind":"set","sequence":12,"id":"1:305","fields":release}
            ]})).unwrap();
            check(&world, [40.,0.,0.]);
        }
    }

    #[test]
    fn motor_collider_follows_joint_edits_without_a_root_update() {
        for class in ["Motor", "Motor6D"] {
            let mut source = received_world(7.0).to_snapshot();
            source["nodes"].as_array_mut().unwrap().extend([
                serde_json::json!({"id":"1:300","class_name":"Part","parent":"1:4","properties":{
                    "Anchored":true,"CanCollide":false,"Size":{"$vector3":[1,1,1]},
                    "CFrame":{"position":[20,4,0],"rotation_id":2}}}),
                serde_json::json!({"id":"1:301","class_name":"Part","parent":"1:4","properties":{
                    "Anchored":false,"CanCollide":true,"Size":{"$vector3":[4,1,1]},
                    "CFrame":{"position":[30,4,0],"rotation_id":2}}}),
                serde_json::json!({"id":"1:302","class_name":class,"parent":"1:300","properties":{
                    "Part0":{"$ref":"1:300"},"Part1":{"$ref":"1:301"},"Enabled":true,
                    "C0":{"position":[1,0,0],"rotation_id":2},"C1":{"position":[-2,0,0],"rotation_id":2}}}),
            ]);
            let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
            let parents = test_parents();
            let mut prediction = LocalPrediction::default();
            let mut now = 1.;
            let mut check = |world: &rove_client_core::world::WorldStore, center: [f64;3], half: [f64;3]| {
                prediction.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], now).unwrap().unwrap();
                now += COLLIDER_REUSE_SECONDS + 0.01;
                let surfaces = &prediction.cached_colliders.as_ref().unwrap().surfaces;
                assert!((0..surfaces.len()).map(|i| surfaces.collider(i as u32)).any(|c| (0..3).all(|i|
                    (c.center[i]-center[i]).abs()<1e-4 && (c.maximum[i]-c.center[i]-half[i]).abs()<1e-4
                )), "{class} at {center:?}");
            };
            check(&world, [23.,4.,0.], [2.,0.5,0.5]);
            let fields = if class=="Motor6D" {
                serde_json::json!({"Transform":{"position":[0,1,0],"rotation":[0,-1,0,1,0,0,0,0,1]}})
            } else {
                serde_json::json!({"CurrentAngle":std::f64::consts::FRAC_PI_2})
            };
            world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":11,"actions":[
                {"kind":"set","sequence":11,"id":"1:302","fields":fields}
            ]})).unwrap();
            check(&world, [21.,if class=="Motor6D" {7.} else {6.},0.], [0.5,2.,0.5]);
            world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":12,"actions":[
                {"kind":"set","sequence":12,"id":"1:302","fields":{"Enabled":false}}
            ]})).unwrap();
            check(&world, [30.,4.,0.], [2.,0.5,0.5]);
        }
    }

    #[test]
    #[ignore = "manual collision rebuild timing"]
    fn benchmark_mesh_floor_reuse() {
        use serde_json::json;
        let mut parents = test_parents();
        parents.insert("MeshPart".into(),"BasePart".into());
        for (anchored,welded,velocity,moving,variants) in [
            (true,false,false,false,1),(false,false,false,false,1),(false,true,false,false,1),
            (true,false,true,false,1),(true,false,false,true,1),(true,false,false,true,8),
        ] {
            let mut source = received_world(7.).to_snapshot();
            let nodes = source["nodes"].as_array_mut().unwrap();
            let config = crate::physical_config::tests::platform_hex(5);
            for i in 0..128 {
                nodes.push(json!({"id":format!("mesh{i}"),"class_name":"MeshPart","parent":"1:4",
                    "properties":{"Anchored":anchored,"CanCollide":true,"Size":[24+i%variants,2,4],
                        "CFrame":{"position":[i%16*30,5,i/16*10],"rotation_id":2},
                        "PhysicalConfigData":{"$bytes_hex":config}}}));
                if welded {
                    nodes.push(json!({"id":format!("weld{i}"),"class_name":"WeldConstraint","parent":"1:4",
                        "properties":{"Part0Internal":{"$ref":"1:7"},"Part1Internal":{"$ref":format!("mesh{i}")},
                            "CFrame0":{"position":[i%16*30,6,i/16*10],"rotation_id":2}}}));
                }
            }
            let mut store = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
            let mut memo = ColliderMemo::default();
            let build = |memo:&mut ColliderMemo, view:&rove_client_core::world::WorldView| {
                let (surfaces,_) = received_surfaces_memo(view,&parents,None,None,None,memo);
                memo.finish_world(surfaces)
            };
            let mut world = build(&mut memo,&store.view());
            let mut times = [Vec::new(),Vec::new()];
            for i in 0..20 {
                if velocity || moving {
                    let seq = 11 + i*128;
                    let actions:Vec<_> = (0..128).map(|j| json!({
                        "sequence":seq+j,"kind":"set","id":format!("mesh{j}"),
                        "fields":if moving {
                            json!({"CFrame":{"position":[j%16*30,6+i,j/16*10],"rotation_id":2}})
                        } else { json!({"AssemblyLinearVelocity":[i+1,0,0]}) }
                    })).collect();
                    store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq+127,"actions":actions})).unwrap();
                }
                let view = store.view();
                let cached = (i+i/2)%2;
                memo.disable_template = cached==0 && variants==1;
                memo.single_template = cached==0 && variants>1;
                let hits = memo.template_hits;
                if cached==0 { memo.previous_world = std::sync::Weak::new(); }
                let start = std::time::Instant::now();
                let next = build(&mut memo,&view);
                times[cached].push(start.elapsed().as_micros());
                if moving && cached==1 { assert!(memo.template_hits-hits >= 128-variants); }
                assert_eq!(next.len(),world.len());
                world = next;
            }
            let [baseline,cached] = times.map(|mut t| { t.sort_unstable(); (t[4]+t[5])/2 });
            assert_eq!(memo.mesh_reuses,if moving {0} else {1280});
            if moving && variants==1 { assert_eq!(memo.template_hits,127+1280); }
            eprintln!("anchored={anchored} welded={welded} velocity={velocity} moving={moving} variants={variants} shapes={} baseline_us={baseline} cached_us={cached} hits={}",
                world.len(),memo.mesh_reuses);
        }
    }

    #[test]
    fn mesh_templates_share_budget_and_evict_cold_or_expired_shapes() {
        let value = serde_json::json!({"$bytes_hex":crate::physical_config::tests::platform_hex(5)});
        let hulls = crate::physical_config::collision_hulls(&value,None).unwrap();
        let mut cache = MeshTemplates::default();
        let add = |cache:&mut MeshTemplates, source:&Arc<crate::physical_config::Hulls>, x:f64| {
            let parent = Collider::from_half(ShapeKind::Block,[0.;3],crate::physics_sender::IDENTITY,[x,1.,2.],false);
            let mut surfaces = vec![parent];
            MeshTemplate::build_into(source,&parent,&mut surfaces,0,cache).unwrap();
            let template = cache.get(source,parent.half).unwrap();
            assert_eq!(template.pieces.len(),surfaces.len());
            for (p,c) in template.pieces.iter().zip(surfaces) { assert_eq!(p.placed(&parent),c); }
            assert!(cache.0.len()<=MeshTemplates::MAX_ENTRIES);
            assert!(cache.0.iter().map(|t|t.pieces.len()).sum::<usize>()<=MeshTemplates::MAX_PIECES);
        };
        for i in 1..=32 {
            add(&mut cache,&hulls,i as f64);
            assert!(cache.get(&hulls,[1.,1.,2.]).is_some());
        }
        assert!(cache.get(&hulls,[2.,1.,2.]).is_none());
        assert!(cache.get(&hulls,[32.,1.,2.]).is_some());
        let mut many = (*hulls).clone();
        many.hulls = (0..12).flat_map(|_| hulls.hulls.iter().cloned()).collect();
        let many = Arc::new(many);
        add(&mut cache,&many,1.);
        assert_ne!(cache.get(&many,[1.,1.,2.]).unwrap().pieces.len(),
            cache.get(&hulls,[1.,1.,2.]).unwrap().pieces.len());
        add(&mut cache,&many,2.);
        assert!(cache.get(&many,[1.,1.,2.]).is_none());
        drop(many);
        add(&mut cache,&hulls,33.);
        assert!(cache.0.iter().all(|t| t.source.as_ptr()==Arc::as_ptr(&hulls)));
    }

    #[test]
    fn mesh_template_rotates_gaps_and_limits_staging() {
        let value = serde_json::json!({"$bytes_hex":crate::physical_config::tests::platform_hex(5)});
        let hulls = crate::physical_config::collision_hulls(&value,None).unwrap();
        let parent = Collider::from_half(ShapeKind::Block,[30.,5.,0.],
            [0.,0.,1.,0.,1.,0.,-1.,0.,0.],[12.,1.,2.],false);
        let mut cache = MeshTemplates::default();
        let mut surfaces = vec![parent];
        MeshTemplate::build_into(&hulls,&parent,&mut surfaces,0,&mut cache).unwrap();
        assert_eq!(cache.get(&hulls,parent.half).unwrap().pieces.len(),surfaces.len());
        for z in [-8.,0.,8.] {
            let hit = surfaces.iter().any(|c| c.raycast([30.,9.,z],[0.,-1.,0.],10.).is_some());
            assert_eq!(hit,z!=0.);
        }
        let mut many = (*hulls).clone();
        many.hulls = (0..32).flat_map(|_| hulls.hulls.iter().cloned()).collect();
        let mut cache = MeshTemplates::default();
        let mut large = vec![parent];
        MeshTemplate::build_into(&Arc::new(many),&parent,&mut large,0,&mut cache).unwrap();
        assert_eq!(large.len(),32*surfaces.len());
        assert!(cache.0.is_empty());
        let mut full = vec![parent;65_535];
        assert!(MeshTemplate::build_into(&hulls,&parent,&mut full,0,&mut cache).is_none());
        assert_eq!(full.len(),65_535);
        assert_eq!(full[0],parent);
        assert!(cache.0.is_empty());
    }

    #[test]
    fn loose_mesh_cache_respects_weld_creation_and_release() {
        use serde_json::json;
        let mut source = received_world(7.).to_snapshot();
        source["nodes"].as_array_mut().unwrap().push(json!({
            "id":"1:8","class_name":"MeshPart","parent":"1:4","properties":{
                "Anchored":false,"CanCollide":true,"Size":[24,2,4],
                "CFrame":{"position":[0,5,0],"rotation_id":2},
                "PhysicalConfigData":{"$bytes_hex":crate::physical_config::tests::platform_hex(5)}
            }
        }));
        let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let mut parents = test_parents();
        parents.insert("MeshPart".into(),"BasePart".into());
        let mut memo = ColliderMemo::default();
        let build = |memo:&mut ColliderMemo, world:&rove_client_core::world::WorldStore| {
            let (surfaces,_) = received_surfaces_memo(&world.view(),&parents,None,None,None,memo);
            memo.finish_world(surfaces)
        };
        let mut current = build(&mut memo,&world);
        for (seq, action, hits) in [
            (11,json!({"kind":"set","id":"1:7","fields":{"Name":"base"}}),1),
            (12,json!({"kind":"create","node":{"id":"1:9","class_name":"WeldConstraint","parent":"1:4",
                "properties":{"Part0Internal":{"$ref":"1:7"},"Part1Internal":{"$ref":"1:8"},
                    "CFrame0":{"position":[40,4,0],"rotation_id":2}}}}),1),
            (13,json!({"kind":"set","id":"1:7","fields":{"AssemblyLinearVelocity":[5,0,0]}}),2),
            (14,json!({"kind":"set","id":"1:9","fields":{"CFrame0":{"position":[40,4,0],
                "rotation":[0,0,1,0,1,0,-1,0,0]}}}),2),
            (15,json!({"kind":"set","id":"1:7","fields":{"Name":"floor"}}),3),
            (16,json!({"kind":"set","id":"1:7","fields":{"CFrame":{"position":[20,0,0],"rotation_id":2}}}),3),
            (17,json!({"kind":"remove","id":"1:9"}),3),
            (18,json!({"kind":"set","id":"1:7","fields":{"Name":"base"}}),4),
        ] {
            let mut action = action;
            action["sequence"] = json!(seq);
            world.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[action]})).unwrap();
            let next = build(&mut memo,&world);
            assert_eq!(memo.mesh_reuses,hits,"{seq}");
            assert_eq!(memo.template_hits,match seq {11=>0,12|13=>1,14|15=>2,16=>3,_=>4},"{seq}");
            let fresh = build(&mut ColliderMemo::default(),&world);
            assert_eq!(next.len(),fresh.len());
            for i in 0..next.len() as u32 { assert_eq!(next.collider(i),fresh.collider(i)); }
            assert_eq!(current.collider(1)==next.collider(1),matches!(seq,11|13|15|18));
            if seq == 13 {
                for i in 1..next.len() as u32 {
                    assert_eq!(memo.floor_motion[&i].linear,[5.,0.,0.]);
                }
            }
            current = next;
        }
    }

    #[test]
    fn anchored_mesh_reuses_only_current_geometry_across_rebuilds() {
        use serde_json::json;
        let mut source = received_world(7.).to_snapshot();
        source["nodes"].as_array_mut().unwrap().push(json!({
            "id":"1:8","class_name":"MeshPart","parent":"1:4","properties":{
                "Anchored":true,"CanCollide":true,"Size":[24,2,4],
                "CFrame":{"position":[0,5,0],"rotation_id":2},
                "PhysicalConfigData":{"$bytes_hex":crate::physical_config::tests::platform_hex(5)}
            }
        }));
        let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let mut parents = test_parents();
        parents.insert("MeshPart".into(),"BasePart".into());
        let mut memo = ColliderMemo::default();
        let build = |memo:&mut ColliderMemo, world:&rove_client_core::world::WorldStore| {
            let (surfaces,_) = received_surfaces_memo(&world.view(),&parents,None,None,None,memo);
            memo.finish_world(surfaces)
        };
        let before = build(&mut memo,&world);
        let old = Arc::downgrade(&before);
        world.apply_delta(&json!({"version":1,"delta":true,"sequence":11,"actions":[
            {"kind":"remove","sequence":11,"id":"1:7"}
        ]})).unwrap();
        let after = build(&mut memo,&world);
        assert_eq!(memo.mesh_reuses,1);
        assert_eq!(before.len(),after.len()+1);
        let fresh = build(&mut ColliderMemo::default(),&world);
        assert_eq!(fresh.len(),after.len());
        for i in 0..fresh.len() as u32 { assert_eq!(fresh.collider(i),after.collider(i)); }
        drop(before);
        assert!(old.upgrade().is_none());
        world.apply_delta(&json!({"version":1,"delta":true,"sequence":12,"actions":[
            {"kind":"set","sequence":12,"id":"1:8","fields":{"AssemblyLinearVelocity":[7,0,0]}}
        ]})).unwrap();
        let moving = build(&mut memo,&world);
        assert_eq!(memo.mesh_reuses,2);
        assert_eq!(moving.len(),after.len());
        for i in 0..moving.len() as u32 {
            assert_eq!(moving.collider(i),after.collider(i));
            assert_eq!(memo.floor_motion[&i].linear,[7.,0.,0.]);
        }
        let mut current = moving;
        for (seq,fields) in [
            (13,json!({"PhysicalConfigData":{"$bytes_hex":crate::physical_config::tests::platform_hex(3)}})),
            (14,json!({"Size":[12,4,5]})),
            (15,json!({"CFrame":{"position":[0,6,2],"rotation_id":2}})),
        ] {
            world.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":"1:8","fields":fields}
            ]})).unwrap();
            let next = build(&mut memo,&world);
            assert_eq!(memo.mesh_reuses,2,"{seq}");
            assert_eq!(memo.template_hits,usize::from(seq==15),"{seq}");
            let fresh = build(&mut ColliderMemo::default(),&world);
            assert_eq!(next.len(),fresh.len());
            for i in 0..next.len() as u32 { assert_eq!(next.collider(i),fresh.collider(i)); }
            assert!(current.len()!=next.len() || (0..next.len() as u32).any(|i| current.collider(i)!=next.collider(i)));
            current = next;
        }
        world.apply_delta(&json!({"version":1,"delta":true,"sequence":16,"actions":[
            {"kind":"set","sequence":16,"id":"1:8","fields":{"CollisionFidelity":2}}
        ]})).unwrap();
        let simplified = build(&mut memo,&world);
        assert_eq!(simplified.len(),1);
        assert_eq!(memo.mesh_reuses,2);
    }

    #[test]
    fn airborne_prediction_refreshes_platform_openings_before_landing() {
        use serde_json::json;
        let mut parents = test_parents();
        parents.insert("MeshPart".into(),"BasePart".into());
        let data = json!({"$bytes_hex":crate::physical_config::tests::platform_hex(5)});
        for (class,initial,fields,open) in [
            ("MeshPart",json!({"PhysicalConfigData":data}),json!({"CollisionFidelity":2}),false),
            ("MeshPart",json!({"PhysicalConfigData":data,"CollisionFidelity":2}),json!({"CollisionFidelity":0}),true),
            ("MeshPart",json!({}),json!({"PhysicalConfigData":data}),true),
            ("Part",json!({}),json!({"CanCollide":false}),true),
            ("Part",json!({"CanCollide":false}),json!({"CanCollide":true}),false),
            ("Part",json!({"CFrame":{"position":[8,-1,0],"rotation_id":2}}),json!({"Size":[4,2,4]}),true),
            ("Part",json!({"CFrame":{"position":[8,-1,0],"rotation_id":2},"Size":[4,2,4]}),
                json!({"Size":[24,2,4]}),false),
            ("Part",json!({"CFrame":{"position":[8,-1,0],"rotation_id":2}}),json!({"Shape":0}),true),
            ("Part",json!({"CFrame":{"position":[8,-1,0],"rotation_id":2}}),json!({"size":[4,2,4]}),true),
            ("Part",json!({"CFrame":{"position":[8,-1,0],"rotation_id":2}}),json!({"shape":0}),true),
            ("Part",json!({}),json!({"CFrame":{"position":[100,-1,0],"rotation_id":2}}),true),
            ("Part",json!({"CFrame":{"position":[100,-1,0],"rotation_id":2}}),
                json!({"ReplicationPV":{"position":[0,-1,0],"rotation_id":2}}),false),
            ("Part",json!({"CFrame":{"position":[100,-1,0],"rotation_id":2}}),
                json!({"CFrame":{"position":[0,-1,0],"rotation_id":2},
                    "ReplicationPV":{"position":[100,-1,0],"rotation":1}}),false),
            ("Part",json!({"CFrame":{"position":[8,-1,0],"rotation_id":2}}),
                json!({"CFrame":{"$cframe":{"position":[8,-1,0],"rotation_id":32}}}),true),
        ] {
            let mut source = received_world(7.).to_snapshot();
            let nodes = source["nodes"].as_array_mut().unwrap();
            let root = nodes.iter_mut().find(|n| n["id"]=="1:6").unwrap();
            root["properties"]["CFrame"]["$cframe"]["position"] = json!([0,3,0]);
            let deck = nodes.iter_mut().find(|n| n["id"]=="1:7").unwrap();
            deck["class_name"] = json!(class);
            deck["properties"]["Size"] = json!([24,2,4]);
            deck["properties"]["CFrame"]["position"] = json!([0,-1,0]);
            deck["properties"].as_object_mut().unwrap().extend(initial.as_object().unwrap().clone());
            let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
            let mut p = LocalPrediction::default();
            let gap = |p:&LocalPrediction| p.simulator.as_ref().unwrap().surfaces
                .raycast([0.,4.,0.],[0.,-1.,0.],10.,&mut Vec::new()).is_none();
            p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.).unwrap();
            assert!(p.simulator.as_ref().unwrap().motion.floor.is_none());
            assert_eq!(gap(&p),!open);
            let actions = json!([{"kind":"set","sequence":11,"id":"1:7","fields":fields}]);
            world.apply_delta(&json!({"version":1,"delta":true,"sequence":11,"actions":actions})).unwrap();
            p.observe_replication(&make_session_record(131,11,actions));
            p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.02).unwrap();
            assert_eq!(gap(&p),open,"{fields}");
            let frame = p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.14).unwrap().unwrap();
            assert_eq!(frame.grounded,!open,"{fields}: {frame:?}");
        }
    }

    #[test]
    fn airborne_prediction_tracks_welded_platforms_through_noncolliding_hubs() {
        use serde_json::json;
        let mut parents = test_parents();
        parents.insert("MeshPart".into(),"BasePart".into());
        for (mesh,split) in [(false,false),(true,false),(false,true),(true,true)] {
            let mut source = received_world(7.).to_snapshot();
            let nodes = source["nodes"].as_array_mut().unwrap();
            nodes.iter_mut().find(|n| n["id"]=="1:6").unwrap()["properties"]["CFrame"]["$cframe"]["position"] = json!([0,3,0]);
            let deck = nodes.iter_mut().find(|n| n["id"]=="1:7").unwrap();
            deck["properties"]["Anchored"] = json!(false);
            deck["properties"]["Size"] = json!([24,2,4]);
            deck["properties"]["CFrame"]["position"] = json!([200,-1,0]);
            if mesh {
                deck["class_name"] = json!("MeshPart");
                deck["properties"]["PhysicalConfigData"] = json!({"$bytes_hex":crate::physical_config::tests::platform_hex(1)});
            }
            nodes.extend([
                json!({"id":"1:8","class_name":"Part","parent":"1:4","properties":{
                    "CanCollide":false,"Anchored":true,"CFrame":{"position":[100,-1,0],"rotation_id":2}}}),
                json!({"id":"1:9","class_name":"WeldConstraint","parent":"1:4","properties":{
                    "Part0Internal":{"$ref":"1:8"},"Part1Internal":{"$ref":"1:7"},
                    "CFrame0":{"position":[32,0,0],"rotation_id":2}}}),
            ]);
            let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
            let mut p = LocalPrediction::default();
            p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.).unwrap();
            for (seq,position,rot,solid,builds) in [
                (11,[120,-1,0],2,false,1),
                (12,[-24,-1,0],2,true,2),
                (13,[-24,-1,0],32,false,3),
                (14,[0,-1,24],32,true,4),
            ] {
                let fields = if split && seq != 13 {
                    json!({"Position":position})
                } else {
                    json!({"ReplicationPV":{"position":position,"rotation_id":rot}})
                };
                let actions = json!([{"kind":"set","id":"1:8","sequence":seq,"fields":fields}]);
                world.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":actions})).unwrap();
                p.observe_replication(&make_session_record(131,seq,actions));
                p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.+(seq-10) as f64*0.01).unwrap();
                assert_eq!(p.collider_builds,builds,"mesh={mesh} seq={seq}");
                let hit = p.geometry.raycast([0.,4.,0.],[0.,-1.,0.],10.,&mut Vec::new());
                assert_eq!(hit.is_some(),solid,"mesh={mesh} seq={seq}");
            }
            assert!(p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.14).unwrap().unwrap().grounded);
        }
    }

    #[test]
    fn airborne_weld_edits_refresh_the_deck_before_contact() {
        use serde_json::json;
        let mut source = received_world(7.).to_snapshot();
        let nodes = source["nodes"].as_array_mut().unwrap();
        nodes.iter_mut().find(|n| n["id"]=="1:6").unwrap()["properties"]["CFrame"]["$cframe"]["position"] = json!([0,3,0]);
        let deck = nodes.iter_mut().find(|n| n["id"]=="1:7").unwrap();
        deck["properties"]["Anchored"] = json!(false);
        deck["properties"]["CFrame"]["position"] = json!([90,-0.5,0]);
        nodes.push(json!({"id":"1:8","class_name":"Part","parent":"1:4","properties":{
            "CanCollide":false,"Anchored":true,"CFrame":{"position":[-30,-0.5,0],"rotation_id":2}}}));
        let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let mut p = LocalPrediction::default();
        let parents = test_parents();
        p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.).unwrap();
        let create = |id:&str| json!({"kind":"create","node":{"id":id,"class_name":"WeldConstraint",
            "parent":"1:4","properties":{"Part0Internal":{"$ref":"1:8"},"Part1Internal":{"$ref":"1:7"},
                "CFrame0":{"position":[30,0,0],"rotation_id":2}}}});
        for (seq,mut action,solid) in [
            (11,create("1:9"),true),
            (12,json!({"kind":"set","id":"1:9","fields":{"Enabled":false}}),false),
            (13,json!({"kind":"set","id":"1:9","fields":{"Enabled":true}}),true),
            (14,json!({"kind":"set","id":"1:9","fields":{"CFrame0":{"position":[80,0,0],"rotation_id":2}}}),false),
            (15,json!({"kind":"set","id":"1:9","fields":{"CFrame0":{"position":[30,0,0],"rotation_id":2}}}),true),
            (16,json!({"kind":"remove","id":"1:9"}),false),
            (17,create("1:10"),true),
            (18,json!({"kind":"set","id":"1:10","fields":{"CFrame0":{"position":[30,0,0],"rotation_id":2}}}),true),
            (19,json!({"kind":"set","id":"1:10","fields":{"Part1Internal":{"$ref":"1:8"}}}),false),
            (20,json!({"kind":"set","id":"1:10","fields":{"Part1Internal":{"$ref":"1:7"}}}),true),
        ] {
            action["sequence"] = json!(seq);
            let actions = json!([action]);
            world.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":actions})).unwrap();
            p.observe_replication(&make_session_record(131,seq,actions));
            p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.+(seq-10) as f64*0.01).unwrap();
            let hit = p.geometry.raycast([0.,4.,0.],[0.,-1.,0.],10.,&mut Vec::new());
            assert_eq!(hit.is_some(),solid,"seq={seq}");
            assert_eq!(p.collider_builds,seq-9-u64::from(seq>=18),"seq={seq}");
        }
        assert!(p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.14).unwrap().unwrap().grounded);
    }

    #[test]
    fn streamed_welded_platform_resolves_late_parts_before_contact() {
        use serde_json::json;
        for late in ["deck","hub","both","reverse","together","link_last"] {
            let mut source = received_world(7.).to_snapshot();
            let nodes = source["nodes"].as_array_mut().unwrap();
            nodes.iter_mut().find(|n| n["id"]=="1:6").unwrap()["properties"]["CFrame"]["$cframe"]["position"] = json!([0,2.1,0]);
            nodes.retain(|n| n["id"]!="1:7");
            let hub = json!({"id":"hub","class_name":"Part","parent":"1:4","properties":{
                "CanCollide":false,"Anchored":true,"CFrame":{"position":[-40,-0.5,0],"rotation_id":2}}});
            let deck = json!({"id":"deck","class_name":"Part","parent":"1:4","properties":{
                "CanCollide":true,"Anchored":false,"Size":[12,1,8],"CFrame":{"position":[150,-0.5,0],"rotation_id":2}}});
            let link = json!({"id":"joint","class_name":"WeldConstraint","parent":"1:4","properties":{
                "Part0Internal":{"$ref":"hub"},"Part1Internal":{"$ref":"deck"},
                "CFrame0":{"position":[40,0,0],"rotation_id":2}}});
            if late=="deck" { nodes.push(hub.clone()); }
            if late=="hub" { nodes.push(deck.clone()); }
            if !matches!(late,"together"|"link_last") { nodes.push(link.clone()); }
            let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
            let mut p = LocalPrediction::default();
            let parents = test_parents();
            p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.).unwrap();
            let batches = match late {
                "deck"=>vec![vec![deck]],
                "hub"=>vec![vec![hub]],
                "both"=>vec![vec![hub],vec![deck]],
                "reverse"=>vec![vec![deck],vec![hub]],
                "link_last"=>vec![vec![deck,hub],vec![link]],
                _=>vec![vec![hub,deck,link]],
            };
            let mut seq = 10;
            let final_seq = seq + batches.iter().map(|batch| batch.len() as u64).sum::<u64>();
            for batch in batches {
                let actions:Vec<_> = batch.into_iter().map(|node| {
                    seq+=1;
                    json!({"kind":"create","sequence":seq,"node":node})
                }).collect();
                world.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":actions})).unwrap();
                p.observe_replication(&make_session_record(131,seq,json!(actions)));
                p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.+(seq-10) as f64*0.005).unwrap();
                let hit = p.geometry.raycast([0.,4.,0.],[0.,-1.,0.],10.,&mut Vec::new());
                assert_eq!(hit.is_some(),seq==final_seq,"{late} seq={seq}");
            }
            assert_eq!(p.collider_builds,2,"{late}");
            assert!(p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.048).unwrap().unwrap().grounded);
        }
    }

    #[test]
    fn streamed_landing_checks_committed_nearby_parts_before_the_throttle_expires() {
        use serde_json::json;
        for (split,initial) in [(false,false),(true,false),(true,true)] {
            let mut source = received_world(7.).to_snapshot();
            let nodes = source["nodes"].as_array_mut().unwrap();
            nodes.iter_mut().find(|n| n["id"]=="1:6").unwrap()["properties"]["CFrame"]["$cframe"]["position"] = json!([0,2.1,0]);
            nodes.iter_mut().find(|n| n["id"]=="1:7").unwrap()["properties"]["CanCollide"] = json!(false);
            nodes.push(json!({"id":"preview","class_name":"WorldModel","parent":"1:4","properties":{}}));
            if initial {
                nodes.push(json!({"id":"deck","class_name":"Part","parent":"1:4",
                    "properties":{"CanCollide":true,"Anchored":true,"Size":[20,1,20]}}));
            }
            let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
            let mut p = LocalPrediction::default();
            let parents = test_parents();
            p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.).unwrap();
            let platform = |id:&str,parent:&str,x:i32,solid:bool| json!({"kind":"create","node":{
                "id":id,"class_name":"Part","parent":parent,"properties":{
                    "Anchored":true,"CanCollide":solid,"Size":[20,1,20],
                    "CFrame":{"position":[x,-0.5,0],"rotation_id":2}}}});
            let mut deck = platform("deck","1:4",0,true);
            let frame = deck["node"]["properties"]["CFrame"].take();
            if !split { deck["node"]["properties"]["CFrame"] = frame.clone(); }
            for (i,mut action) in [
                platform("far","1:4",400,true),platform("ghost","1:4",0,false),
                platform("decoy","preview",0,true),platform("limb","1:3",0,true),
                deck,json!({"kind":"set","id":"deck","fields":{"CFrame":frame}}),
            ].into_iter().enumerate() {
                if !split && i==5 { break; }
                if initial && i==4 { continue; }
                let seq = i as u64+11;
                action["sequence"] = json!(seq);
                let actions = json!([action]);
                world.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":actions})).unwrap();
                p.observe_replication(&make_session_record(131,seq,actions));
                p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.+(i+1) as f64*0.004).unwrap();
                assert_eq!(p.collider_builds,if i==4+usize::from(split) {2} else {1},"split={split} seq={seq}");
            }
            assert!(p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.048).unwrap().unwrap().grounded);
        }
    }

    #[test]
    fn airborne_prediction_keeps_distant_and_unchanged_poses_cached() {
        use serde_json::json;
        let mut source = received_world(7.).to_snapshot();
        let nodes = source["nodes"].as_array_mut().unwrap();
        nodes.iter_mut().find(|n| n["id"]=="1:6").unwrap()["properties"]["CFrame"]["$cframe"]["position"] = json!([0,3,0]);
        nodes.push(json!({"id":"1:8","class_name":"Part","parent":"1:4","properties":{
            "CanCollide":true,"Size":[12,2,4],"CFrame":{"position":[100,-1,0],"rotation_id":2}}}));
        let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let mut p = LocalPrediction::default();
        let parents = test_parents();
        p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.).unwrap();
        for (seq,action) in [
            (11,json!({"kind":"set","id":"1:8","fields":{"CFrame":{"position":[110,-1,0],"rotation_id":2}}})),
            (12,json!({"kind":"set","id":"1:7","fields":{"ReplicationPV":{"position":[0,-0.5,0],"rotation_id":2,
                "decoded_velocities":[[3,0,0],[0,0,0]]}}})),
            (13,json!({"kind":"remove","id":"1:8"})),
            (14,json!({"kind":"remove","id":"1:7"})),
        ] {
            let mut action = action;
            action["sequence"] = json!(seq);
            let actions = json!([action]);
            world.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":actions})).unwrap();
            p.observe_replication(&make_session_record(131,seq,actions));
            p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.+(seq-10) as f64*0.01).unwrap();
            assert_eq!(p.collider_builds,if seq==14 {2} else {1},"{seq}");
        }
        assert_eq!(p.geometry.len(),0);
    }

    #[test]
    fn repeated_collision_flags_do_not_rebuild_geometry() {
        use serde_json::json;
        for enabled in [false,true] {
            let mut source = received_world(7.).to_snapshot();
            let deck = source["nodes"].as_array_mut().unwrap().iter_mut().find(|n| n["id"]=="1:7").unwrap();
            deck["properties"]["CanCollide"] = json!(enabled);
            let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
            let mut p = LocalPrediction::default();
            let parents = test_parents();
            p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.).unwrap();
            let actions = json!([{"kind":"set","sequence":11,"id":"1:7","fields":{"CanCollide":enabled}}]);
            world.apply_delta(&json!({"version":1,"delta":true,"sequence":11,"actions":actions})).unwrap();
            p.observe_replication(&make_session_record(131,11,actions));
            p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.02).unwrap();
            assert_eq!(p.collider_builds,1);
        }
    }

    #[test]
    fn predicted_mesh_platforms_keep_gaps_slopes_and_motion() {
        use serde_json::json;
        let mut parents = test_parents();
        for class in ["MeshPart","UnionOperation"] {
            parents.insert(class.into(),"BasePart".into());
            for kind in [1,3,5] {
                let mut source = received_world(7.).to_snapshot();
                let deck = source["nodes"].as_array_mut().unwrap().iter_mut().find(|n| n["id"]=="1:7").unwrap();
                deck["class_name"] = json!(class);
                deck["properties"]["Size"] = json!([24,2,4]);
                deck["properties"]["CFrame"]["position"] = json!([0,-1,0]);
                deck["properties"]["PhysicalConfigData"] = json!({"$bytes_hex":crate::physical_config::tests::platform_hex(kind)});
                let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
                let mut p = LocalPrediction::default();
                p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.).unwrap();
                let sim = p.simulator.as_ref().unwrap();
                let ray = |x| sim.surfaces.raycast([x,4.,0.],[0.,-1.,0.],10.,&mut Vec::new());
                assert!(ray(0.).is_none(),"{class} {kind}");
                assert!(ray(-8.).unwrap().position[1].abs()<1e-6);
                let right = ray(8.).unwrap_or_else(|| panic!("{class} {kind}, surfaces {}",sim.surfaces.len()));
                let y = if kind==3 {-1.} else {0.};
                assert!((right.position[1]-y).abs()<1e-6,"{right:?}");
                let delta = json!({"version":1,"delta":true,"sequence":11,"actions":[
                    {"kind":"set","sequence":11,"id":"1:7","fields":{"AssemblyLinearVelocity":[4,0,0],"Material":1088}}
                ]});
                world.apply_delta(&delta).unwrap();
                p.observe_replication(&SessionRecord {
                    packet_kind:131,world_sequence:11,world_delta:delta.into(),
                    events:vec![],pings:vec![],tags:vec![],regions:vec![],metadata:vec![],property_changes:vec![],
                });
                p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.02).unwrap();
                let sim = p.simulator.as_ref().unwrap();
                assert_eq!(sim.floor_motion[&right.collider].linear,[4.,0.,0.]);
                assert_eq!(p.collider_memo.floor_materials[right.collider as usize],1088);
                assert!(p.collider_memo.supports("1:7",right.collider));
                assert_eq!(p.collider_builds,1);
                let delta = json!({"version":1,"delta":true,"sequence":12,"actions":[
                    {"kind":"create","sequence":12,"node":{"id":"1:8","class_name":"NoCollisionConstraint",
                        "parent":"1:4","properties":{"Part0":{"$ref":"1:6"},"Part1":{"$ref":"1:7"}}}}
                ]});
                world.apply_delta(&delta).unwrap();
                p.observe_replication(&SessionRecord {
                    packet_kind:131,world_sequence:12,world_delta:delta.into(),
                    events:vec![],pings:vec![],tags:vec![],regions:vec![],metadata:vec![],property_changes:vec![],
                });
                p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.04).unwrap();
                let sim = p.simulator.as_ref().unwrap();
                assert_eq!(sim.surfaces.len(),0);
                assert!(sim.floor_motion.is_empty());
            }
        }
    }

    #[test]
    fn dense_terrain_collision_merges_equivalent_solids() {
        use serde_json::json;
        let mut faces = vec![[0,1,2];32_768];
        faces.push([2,1,0]);
        let materials: Vec<_> = (0..65_537).map(|i| if i%2==0 {256} else {1280}).collect();
        for (geometry,expected) in [
            (json!({"kind":"triangle_mesh","vertices":[[-10,0,-10],[10,0,-10],[0,0,10]],
                "triangles":faces}),2),
            (json!({"kind":"voxel_grid","dimensions":[65537,1,1],
                "origin":[-8.,-4.,-4.],"cell_size":[0.000244140625,4,8],
                "materials":materials,"occupancy":vec![true;65537]}),1),
        ] {
            let mut source = received_world(7.).to_snapshot();
            let nodes = source["nodes"].as_array_mut().unwrap();
            nodes.retain(|n| n["id"]!="1:7");
            nodes.push(json!({"id":"1:99","class_name":"Terrain","parent":"1:4",
                "properties":{"CollisionGeometry":geometry}}));
            let world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
            let mut p = LocalPrediction::default();
            let frame = p.advance(&world.view(),&test_parents(),"1:2",42,7,true,&[],1.).unwrap().unwrap();
            assert!(frame.grounded,"{expected} colliders expected: {frame:?}");
            assert_eq!(p.simulator.as_ref().unwrap().surfaces.len(),expected);
        }
    }

    #[test]
    fn oversized_terrain_grid_preserves_nearby_solids() {
        use serde_json::json;
        let mut source = received_world(7.).to_snapshot();
        let nodes = source["nodes"].as_array_mut().unwrap();
        nodes.retain(|n| n["id"]!="1:7");
        let occupancy: Vec<_> = (0..131_073).map(|i| i%2==0).collect();
        nodes.push(json!({"id":"1:99","class_name":"Terrain","parent":"1:4","properties":{
            "CollisionGeometry":{"kind":"voxel_grid","dimensions":[131073,1,1],
                "origin":[-2,-4,-2],"cell_size":[4,4,4],"occupancy":occupancy}}}));
        let world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let mut p = LocalPrediction::default();
        let frame = p.advance(&world.view(),&test_parents(),"1:2",42,7,true,&[],1.).unwrap().unwrap();
        assert!(frame.grounded);
        assert_eq!(p.simulator.as_ref().unwrap().surfaces.len(),33);
    }

    #[test]
    fn oversized_terrain_moves_its_collision_window_with_prediction() {
        use serde_json::json;
        let mut source = received_world(7.).to_snapshot();
        let nodes = source["nodes"].as_array_mut().unwrap();
        nodes.retain(|n| n["id"]!="1:7");
        let mut faces = vec![[0,1,2];32_768];
        faces.extend([[3,4,5],[6,7,8]]);
        nodes.push(json!({"id":"1:99","class_name":"Terrain","parent":"1:4","properties":{
            "CollisionGeometry":{"kind":"triangle_mesh","vertices":[
                [5000,0,0],[5004,0,0],[5000,0,4],
                [-10,0,-10],[10,0,-10],[0,0,10],
                [990,0,-10],[1010,0,-10],[1000,0,10]],"triangles":faces}}}));
        let world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let mut p = LocalPrediction::default();
        let parents = test_parents();
        for (i,x) in [0.,0.,1000.,1000.,0.].into_iter().enumerate() {
            if let Some(sim) = p.simulator.as_mut() {
                sim.state.center = [x,2.,0.];
                sim.motion.clear_floor_after_pivot();
            }
            let frame = p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.+0.02*i as f64)
                .unwrap().unwrap();
            assert!(frame.grounded,"{i}: {frame:?}");
            assert_eq!(p.simulator.as_ref().unwrap().surfaces.len(),2);
        }
        assert_eq!(p.collider_builds,3);
    }

    #[test]
    fn scaled_terrain_faces_follow_movement_in_cached_prediction() {
        use serde_json::json;
        let mut source = received_world(7.).to_snapshot();
        let nodes = source["nodes"].as_array_mut().unwrap();
        nodes.retain(|n| n["id"] != "1:7");
        nodes.push(json!({"id":"1:99","class_name":"Terrain","parent":"1:4",
            "properties":{"Size":[4,2,4],"CFrame":{"position":[2,1,0],"rotation_id":2},
                "CollisionGeometry":{"kind":"triangle_mesh","local_scaled":true,
                    "vertices":[[0,0,0],[1,1,0],[0,0,1]],"material":256,"triangles":[[2,1,0]]}}}));
        let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let mut prediction = LocalPrediction::default();
        let parents = test_parents();
        for (time, x) in [(1.,3.), (1.02,23.)] {
            if time > 1. {
                let actions = json!([{"kind":"set","sequence":11,"id":"1:99",
                    "fields":{"ReplicationPV":{"position":[22,1,0],"rotation":1}}}]);
                world.apply_delta(&json!({"version":1,"delta":true,"sequence":11,"actions":actions})).unwrap();
                prediction.observe_replication(&make_session_record(131,11,actions));
            }
            prediction.advance(&world.view(),&parents,"1:2",42,7,true,&[],time).unwrap();
            let surfaces = &prediction.simulator.as_ref().unwrap().surfaces;
            let ray = |x| surfaces.raycast([x,6.,1.],[0.,-1.,0.],10.,&mut Vec::new());
            assert!((ray(x).unwrap().position[1] - 1.5).abs() < 1e-6);
            assert!(ray(26. - x).is_none());
        }
    }

    #[test]
    fn predicted_terrain_mesh_preserves_slope_and_open_edges() {
        use serde_json::json;
        for scaled in [false,true] {
            for material in [256,1792,2048] {
                let mut source = received_world(7.).to_snapshot();
                let nodes = source["nodes"].as_array_mut().unwrap();
                nodes.retain(|n| n["id"]!="1:7");
                let vertices = if scaled { json!([[0,0,0],[1,1,0],[0,0,1]]) }
                    else { json!([[2,1,0],[6,3,0],[2,1,4]]) };
                nodes.push(json!({"id":"1:99","class_name":"Terrain","parent":"1:4",
                    "properties":{"Size":[4,2,4],"CFrame":{"position":[2,1,0],"rotation_id":2},
                        "CollisionGeometry":{"kind":"triangle_mesh","local_scaled":scaled,
                            "vertices":vertices,"material":material,
                            "triangles":(if scaled {[[2,1,0]]} else {[[0,1,2]]})}}}));
                let world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
                let (surfaces,_) = received_surfaces_excluding_and_terrain(&world.view(),&test_parents(),None,None,Some(50.));
                if material != 256 {
                    assert!(surfaces.is_empty());
                    continue;
                }
                let collision = CollisionWorld::new(surfaces);
                let mut scratch = Vec::new();
                for x in [2.5,3.,4.] {
                    let hit = collision.raycast([x,6.,1.],[0.,-1.,0.],10.,&mut scratch).unwrap();
                    assert!((hit.position[1]-x*0.5).abs()<1e-6);
                    assert!(hit.normal[1] > 0.89 && hit.normal[0] < -0.44);
                }
                assert!(collision.raycast([5.,6.,3.],[0.,-1.,0.],10.,&mut scratch).is_none());
            }
        }
    }

    #[test]
    fn server_catch_up_preserves_short_swim_once_despite_replay() {
        use serde_json::json;
        let mut source = received_world(7.).to_snapshot();
        let nodes = source["nodes"].as_array_mut().unwrap();
        nodes.retain(|n| n["id"]!="1:7");
        nodes.iter_mut().find(|n| n["id"]=="1:4").unwrap()["properties"]["AuthorityMode"] = json!(0);
        nodes.push(json!({"id":"1:99","class_name":"Terrain","parent":"1:4",
            "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[-2,-6,-8],
                "cell_size":[4,16,16],"dimensions":[1,1,1],
                "occupancy":[true],"materials":[2048]}}}));
        let world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        let swim = json!({"sequence":1,"kind":"Move","instance_id":"1:5",
            "vector":[1,0,0],"relative_to_camera":false});
        p.input_target = Some((100,1));
        p.advance(&world.view(),&parents,"1:2",42,7,true,&[swim],1.).unwrap();
        assert!(p.server_authority());
        p.input_target = Some((160,2));
        p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.25).unwrap();
        let feedback = p.feedback().unwrap();
        let rows = feedback["state_transitions"].as_array().unwrap();
        let swims: Vec<_> = rows.iter().filter(|r| r[1] == 4).collect();
        assert_eq!(swims.len(),1,"{rows:?}");
        assert_eq!(swims[0][2],14.);
        assert_eq!(rows.last().unwrap()[1],humanoid_motion::FREEFALL);
        let sim = p.simulator.as_mut().unwrap();
        p.rewind.advance(sim,160,Some(server_pose(100,[0.,2.,1.],0.)),0.,|_,_|{}).unwrap();
        assert_eq!(p.rewind.report()["replayed_steps"],60);
        assert!(sim.motion.transitions().is_empty());
        p.input_target = Some((164,3));
        p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.27).unwrap();
        assert_eq!(p.feedback().unwrap()["state_transitions"],feedback["state_transitions"]);
    }

    #[test]
    fn swim_move_to_keeps_vertical_goal_across_spawn_and_replay() {
        use serde_json::json;
        use prediction_rewind::{Rewind, StepInput};
        let mut source = received_world(7.).to_snapshot();
        let nodes = source["nodes"].as_array_mut().unwrap();
        nodes.retain(|n| n["id"]!="1:7");
        nodes.push(json!({"id":"1:99","class_name":"Terrain","parent":"1:4",
            "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[-8,-6,-8],
                "cell_size":[16,16,16],"dimensions":[1,1,1],
                "occupancy":[true],"materials":[2048]}}}));
        let world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        let target = json!({"sequence":1,"kind":"MoveTo","instance_id":"1:5",
            "vector":[0,5,0],"relative_to_camera":false});
        p.advance(&world.view(),&parents,"1:2",42,7,true,&[target],1.).unwrap().unwrap();
        assert!(p.move_to.is_some());
        let mut sim = p.simulator.clone().unwrap();
        let frame = p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.1).unwrap().unwrap();
        assert!((frame.position[1]-3.4).abs()<1e-7, "{frame:?}");
        assert_eq!(p.feedback().unwrap()["state_transitions"][0][2], 14.);
        assert!(p.move_to.is_some());
        let frame = p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.3).unwrap().unwrap();
        assert_eq!(frame.position,[0.,5.,0.]);
        assert_eq!(frame.velocity,[0.;3]);
        assert_eq!(p.move_to_result,Some((1,true)));

        let mut rewind = Rewind::default();
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        rewind.record_input(1,101,StepInput::default());
        rewind.record_walk_goal([0.,5.,0.],200);
        rewind.advance(&mut sim,124,None,0.,|_,_|{}).unwrap();
        assert!((sim.position()[1]-3.4).abs()<1e-7);
        rewind.advance(&mut sim,124,Some(server_pose(100,[1.,2.,0.],0.)),0.,|_,_|{}).unwrap();
        assert!(sim.position()[0] < 1. && sim.position()[0] > 0.);
        rewind.advance(&mut sim,168,None,0.,|_,_|{}).unwrap();
        assert_eq!(sim.position(),[0.,5.,0.]);
        assert_eq!(sim.state.velocity,[0.;3]);
    }

    #[test]
    fn sloping_water_shell_samples_the_submerged_volume_not_its_bounds() {
        use serde_json::json;
        let mut source = received_world(7.).to_snapshot();
        let nodes = source["nodes"].as_array_mut().unwrap();
        nodes.retain(|n| n["id"]!="1:7");
        // Water from y=-2 to y=x+2, extruded between z=-4 and z=4.
        nodes.push(json!({"id":"1:99","class_name":"Terrain","parent":"1:4","properties":{
            "CollisionGeometry":{"kind":"triangle_mesh","material":2048,
                "vertices":[[-4,-2,-4],[4,-2,-4],[4,6,-4],[-4,-2,4],[4,-2,4],[4,6,4]],
                "triangles":[[0,2,1],[3,4,5],[0,1,4],[0,4,3],[1,2,5],[1,5,4],[2,0,3],[2,3,5]]}}}));
        let world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let mut p = LocalPrediction::default();
        for t in [1.,1.02] {
            p.advance(&world.view(),&test_parents(),"1:2",42,7,true,&[],t).unwrap().unwrap();
        }
        let sim = p.simulator.as_mut().unwrap();
        assert_eq!(sim.humanoid_state(),humanoid_motion::SWIMMING);
        assert_eq!(sim.surfaces.len(),0);
        for (pos,expected) in [
            ([0.,2.,0.],0.5), ([0.,3.,0.],0.125), ([0.,1.,0.],0.875),
            ([-2.,3.,0.],0.), ([2.,1.,0.],1.), ([0.,2.,4.],0.25),
        ] {
            let fraction = sim.immersion(pos,[1.;3]);
            assert!((fraction-expected).abs()<1e-9,"{pos:?}: {fraction}");
        }
        // A streamed tile fills x >= 0 here. The snapshot's diagonal
        // overlaps it on the right, but also wets part of the left half.
        let raw = [1u8,0,0,0,0,129,7,0];
        let compressed = zstd::bulk::compress(&raw,1).unwrap();
        let mut packet = vec![141,1,1,0,0,0];
        packet.extend((compressed.len() as u32).to_le_bytes());
        packet.extend((raw.len() as u32).to_le_bytes());
        packet.extend(compressed);
        let mut grid = crate::save_game::terrain::Liquid::default();
        grid.receive(&packet);
        let window = Arc::new(prediction_rewind::WaterWindow::capture(&grid, [0.,2.,2.]));
        // A snapshot tank covering the same half as the streamed tile
        // must add only the area outside the sloping shell.
        let mut water = CollisionWorld::new(vec![
            Collider::from_aabb(Aabb::new([0.,0.,0.],[8.,8.,8.]).unwrap()).unwrap()
        ]);
        water.pools = sim.surfaces.water.as_ref().unwrap().pools.clone();
        let mut scene = CollisionWorld::default();
        scene.water = Some(Arc::new(water));
        let scene = Arc::new(scene);
        let grid = Arc::new(grid);
        for mixed in [false,true] {
            sim.replay_water = None;
            if mixed {
                sim.set_surfaces(scene.clone());
                let depth = sim.immersion([0.,2.,2.],[1.;3]);
                assert!((depth-0.625).abs()<1e-9,"mixed snapshot: {depth}");
            }
            sim.streamed_water = Some(grid.clone());
            for replay in [false, true] {
                if replay {
                    sim.streamed_water = None;
                    sim.replay_water = Some(Some(window.clone()));
                }
                for (y, expected) in [(1.,0.875), (2.,0.625), (3.,0.5), (4.,0.5)] {
                    let actual = sim.immersion([0.,y,2.],[1.;3]);
                    assert!((actual-expected).abs()<1e-9, "mixed={mixed}, replay={replay}, y={y}: {actual}");
                }
            }
        }
    }

    #[test]
    fn live_water_mesh_keeps_dry_gaps_and_rejects_open_shells() {
        use serde_json::json;
        for scaled in [false,true] {
            let mut vertices = Vec::new();
            let mut faces = Vec::new();
            for x in [0.,16.] {
                let base = vertices.len();
                for [dx,y,z] in [[-4.,-4.,-4.],[4.,-4.,-4.],[4.,8.,-4.],[-4.,8.,-4.],
                                  [-4.,-4.,4.],[4.,-4.,4.],[4.,8.,4.],[-4.,8.,4.]] {
                    let point = [x+dx,y,z];
                    vertices.push(if scaled { [(point[0]-8.)/24.,(y-2.)/12.,z/8.] } else { point });
                }
                for face in [[0,2,1],[0,3,2],[4,5,6],[4,6,7],[0,1,5],[0,5,4],
                             [3,7,6],[3,6,2],[0,4,7],[0,7,3],[1,2,6],[1,6,5]] {
                    faces.push(face.map(|i| i+base));
                }
            }
            for open in [false,true] {
                if open { faces.pop(); }
                let mut source = received_world(7.).to_snapshot();
                let nodes = source["nodes"].as_array_mut().unwrap();
                nodes.retain(|n| n["id"]!="1:7");
                nodes.push(json!({"id":"1:99","class_name":"Terrain","parent":"1:4","properties":{
                    "Size":[24,12,8],"CFrame":{"position":[8,2,0],"rotation_id":2},
                    "CollisionGeometry":{"kind":"triangle_mesh","material":2048,"local_scaled":scaled,
                        "vertices":vertices,"triangles":faces}}}));
                let world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
                let mut p = LocalPrediction::default();
                for t in [1.,1.02] {
                    p.advance(&world.view(),&test_parents(),"1:2",42,7,true,&[],t).unwrap().unwrap();
                }
                let sim = p.simulator.as_mut().unwrap();
                assert_eq!(sim.surfaces.len(),0);
                assert_eq!(sim.humanoid_state()==humanoid_motion::SWIMMING,!open,"scaled={scaled}");
                assert_eq!(sim.immersion([8.,2.,0.],[1.;3]),0.);
                assert_eq!(sim.immersion([16.,2.,0.],[1.;3]),if open {0.} else {1.});
                assert_eq!(sim.immersion([4.,2.,0.],[1.;3]),if open {0.} else {0.5});
            }
        }
    }

    #[test]
    fn streamed_water_is_shared_for_one_frame_and_drains_on_next_packet() {
        use serde_json::json;
        let packet = |raw: &[u8]| {
            let compressed = zstd::bulk::compress(raw,1).unwrap();
            let mut bytes = vec![141,1,1,0,0,0];
            bytes.extend((compressed.len() as u32).to_le_bytes());
            bytes.extend((raw.len() as u32).to_le_bytes());
            bytes.extend(compressed);
            bytes
        };
        let mut source = received_world(7.).to_snapshot();
        let nodes = source["nodes"].as_array_mut().unwrap();
        nodes.retain(|n| n["id"]!="1:7");
        nodes.iter_mut().find(|n| n["id"]=="1:6").unwrap()["properties"]["CFrame"]
            = json!({"position":[4,4,4],"rotation_id":2});
        let world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        let mut owner = crate::owned_part_poses::OwnedPartPoses::default();
        owner.receive_water(&packet(&[1,0,0,0,0,129,7,0]));
        for t in [1.,1.02] {
            p.advance_with_water(owner.water_grid(),&world.view(),&parents,"1:2",42,7,true,&[],t).unwrap().unwrap();
            assert_eq!(Arc::strong_count(owner.water_grid().unwrap()),1);
        }
        let frame = p.last_frame().unwrap();
        assert_eq!(frame.humanoid_state,humanoid_motion::SWIMMING);
        assert_eq!(frame.velocity,[0.;3]);
        let mut sim = p.simulator.clone().unwrap();
        let mut rewind = prediction_rewind::Rewind::default();
        sim.streamed_water = owner.water_grid().cloned();
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,112,None,0.,|_,_|{}).unwrap();
        sim.streamed_water = None;
        assert_eq!(Arc::strong_count(owner.water_grid().unwrap()),1);
        owner.receive_water(&packet(&[1,0,0,0,1,0]));
        assert!(owner.water_grid().is_none());
        let dry = p.advance_with_water(owner.water_grid(),&world.view(),&parents,"1:2",42,7,true,&[],1.04)
            .unwrap().unwrap();
        assert_eq!(dry.humanoid_state,humanoid_motion::FREEFALL);
        assert!(dry.velocity[1]<0.);
        rewind.advance(&mut sim,116,None,0.,|_,_|{}).unwrap();
        let expected = sim.state;
        rewind.advance(&mut sim,116,Some(server_pose(100,[5.,4.,4.],0.)),0.,|_,_|{}).unwrap();
        assert_eq!(rewind.report()["replayed_steps"],16);
        assert_eq!(sim.state.velocity,expected.velocity);
        assert_eq!(sim.state.center[1],expected.center[1]);
        assert!(sim.replay_water.is_none());
        rewind.advance(&mut sim,116,Some(server_pose(104,[10.,4.,4.],0.)),0.,|_,_|{}).unwrap();
        assert!(sim.state.velocity[1] < expected.velocity[1]);
        assert!(sim.state.center[1] < expected.center[1]);
    }

    #[test]
    fn fragmented_stream_and_snapshot_combine_across_large_swimmers() {
        let mut raw = vec![6,0,0,0,0];
        for _ in 0..1024 { raw.extend([193,128,255]); }
        raw.push(0);
        let mut grid = crate::save_game::terrain::Liquid::default();
        for z in 0..5 {
            raw[3] = z;
            let compressed = zstd::bulk::compress(&raw,1).unwrap();
            let mut packet = vec![141,1,1,0,0,0];
            packet.extend((compressed.len() as u32).to_le_bytes());
            packet.extend((raw.len() as u32).to_le_bytes());
            packet.extend(compressed);
            grid.receive(&packet);
        }
        assert!(!grid.visit([0;3],[63;3],512,|_,_,_|{}));
        assert!(!grid.visit([0;3],[63,63,319],16384,|_,_,_|{}));
        let mut sim = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        sim.streamed_water = Some(Arc::new(grid));
        // The right half has a partial layer in every cell. The full
        // snapshot extends from the left to various points in that layer.
        for (edge, sections) in [(0.,1), (64.,1), (192.,1), (256.,1), (0.,16), (64.,16), (192.,16)] {
            let tanks = (0..sections).map(|i| {
                let x = |n| -256. + (256. + edge) * f64::from(n) / f64::from(sections);
                Collider::from_aabb(Aabb::new([x(i),0.,0.],[x(i+1),256.,1280.]).unwrap()).unwrap()
            }).collect();
            let mut scene = CollisionWorld::default();
            let mut water = CollisionWorld::new(tanks);
            if sections == 16 || edge == 64. {
                use crate::rust_host::geometry::{received_water_shell, terrain_voxels::water::PoolMesh};
                let data = serde_json::json!({"kind":"triangle_mesh","material":2048,
                    "vertices":[[500,0,0],[508,0,0],[508,8,0],[500,0,8],[508,0,8],[508,8,8]],
                    "triangles":[[0,2,1],[3,4,5],[0,1,4],[0,4,3],[1,2,5],[1,5,4],[2,0,3],[2,3,5]]});
                let shell = received_water_shell(&data, None).unwrap();
                water.pools.push(PoolMesh::from_shell(&shell).unwrap());
            }
            scene.water = Some(Arc::new(water));
            sim.set_surfaces(Arc::new(scene));
            let expected = (256. + edge + (256. - edge)*128./255.) / 512.;
            for z in [128.,640.] {
                let depth = sim.immersion([0.,128.,z],[256.,128.,z]);
                assert!((depth-expected).abs() < 1e-9, "edge={edge}, z={z}, sections={sections}: {depth} vs {expected}");
            }
        }
        // The sloped pool spans x = 2*y-128 .. 128. Only its positive
        // half intersects streamed water, and only in the first 32 studs of Z.
        use crate::rust_host::geometry::{received_water_shell, terrain_voxels::water::PoolMesh};
        let data = serde_json::json!({"kind":"triangle_mesh","material":2048,
            "vertices":[[-128,0,0],[128,0,0],[128,128,0],[-128,0,32],[128,0,32],[128,128,32]],
            "triangles":[[0,2,1],[3,4,5],[0,1,4],[0,4,3],[1,2,5],[1,5,4],[2,0,3],[2,3,5]]});
        let shell = received_water_shell(&data, None).unwrap();
        let layer = 4. * 128. / 255.;
        let overlap_area = (0..32).map(|i| {
            let y = f64::from(i)*4. + layer/2.;
            layer * (256. - 2.*y).min(128.)
        }).sum::<f64>();
        // Adding a tank wholly inside the slope must not change immersion,
        // even when the streamed intersection exceeds the direct budget.
        for nested in [false,true] {
            let mut water = if nested {
                CollisionWorld::new(vec![Collider::from_aabb(
                    Aabb::new([0.,0.,0.],[128.,64.,32.]).unwrap()).unwrap()])
            } else { CollisionWorld::default() };
            water.pools.push(PoolMesh::from_shell(&shell).unwrap());
            let mut scene = CollisionWorld::default();
            scene.water = Some(Arc::new(water));
            sim.set_surfaces(Arc::new(scene));
            for z in [128.,640.] {
                let depth = sim.immersion([0.,128.,z],[256.,128.,z]);
                let expected = 0.5*128./255. + (128.*128. - overlap_area)*32./(512.*256.*2.*z);
                assert!((depth-expected).abs() < 1e-9, "nested={nested} z={z}: {depth} vs {expected}");
            }
        }
    }

    #[test]
    fn overlapping_sloped_water_sources_share_volume_in_prediction_and_replay() {
        use crate::rust_host::geometry::{received_water_shell, terrain_voxels::water::{PoolMesh, ReplayShell}};
        let ramp = |x: f64, reverse: bool| {
            let vertices = vec![[x,0.,0.],[x+4.,0.,0.],[x+4.,4.,0.],
                [x,0.,4.],[x+4.,0.,4.],[x+4.,4.,4.]];
            let mut faces = vec![[0,2,1],[3,4,5],[0,1,4],[0,4,3],[1,2,5],[1,5,4],[2,0,3],[2,3,5]];
            if reverse { for f in &mut faces { f.swap(1,2); } }
            let data = serde_json::json!({"kind":"triangle_mesh","material":2048,
                "vertices":vertices,"triangles":faces});
            PoolMesh::from_shell(&received_water_shell(&data,None).unwrap()).unwrap()
        };
        for shift in [0.,2.] {
            for reversed in [false,true] {
                let mut memo = ColliderMemo::default();
                memo.pools = vec![ramp(0.,false),ramp(shift,true),ramp(10.,false)];
                if reversed { memo.pools.reverse(); }
                let scene = memo.finish_world(Vec::new());
                let water = scene.water.as_ref().unwrap();
                let mut sim = LivePhysicsSimulator::from_received(snapshot()).unwrap();
                sim.set_surfaces(scene.clone());
                for replay in [false,true] {
                    if replay {
                        let mut restored = CollisionWorld::default();
                        restored.pools = ReplayShell::capture(&water.pools).unwrap().restore();
                        sim.replay_pool = Some(Some(Arc::new(restored)));
                    }
                    let wet = sim.immersion([3.,2.,2.],[3.,2.,2.]);
                    let expected = if shift==0. {8./24.} else {14./24.};
                    assert!((wet-expected).abs()<1e-9,"shift={shift} replay={replay}: {wet}");
                    assert_eq!(sim.immersion([8.,2.,2.],[1.;3]),0.);
                    assert!((sim.immersion([12.,2.,2.],[2.;3])-0.5).abs()<1e-9);
                }
            }
        }
    }

    #[test]
    fn overlapping_water_sources_count_shared_tanks_once() {
        let mut sim = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        for reverse in [false,true] {
            let mut memo = ColliderMemo::default();
            let mut boxes = [
                ([0.;3],[6.,4.,4.]),
                ([2.,2.,2.],[8.,6.,6.]),
                ([2.,2.,2.],[8.,6.,6.]),
            ];
            if reverse { boxes.reverse(); }
            memo.terrain_ids = vec!["a".into(), "b".into(), "c".into()];
            for (lo,hi) in boxes {
                memo.water_runs.push(Collider::from_aabb(Aabb::new(lo,hi).unwrap()).unwrap());
            }
            sim.set_surfaces(memo.finish_world(Vec::new()));
            let wet = sim.immersion([4.;3],[4.;3]);
            assert!((wet-(96.+96.-16.)/512.).abs()<1e-12,"reverse={reverse}: {wet}");
            assert_eq!(sim.immersion([4.,3.,3.],[1.;3]),1.);
            assert_eq!(sim.immersion([1.,5.,5.],[1.;3]),0.);
        }
    }

    #[test]
    fn predicted_swim_jump_requires_current_water_contact() {
        let mut body = snapshot();
        body.body.center = [0., 9., 0.];
        body.body.half_size = [1., 3., 0.5];
        body.body.grounded = false;
        let mut swimmer = LivePhysicsSimulator::from_received(body).unwrap();
        swimmer.set_humanoid_shape(2., 45.);
        let pool = |top: f64| {
            let water = Collider::new(ShapeKind::Block, [0.,top/2.,0.],
                rove_client_core::physics::IDENTITY_ROTATION, [16.,top,16.], false).unwrap();
            let mut scene = CollisionWorld::default();
            scene.water = Some(Arc::new(CollisionWorld::new(vec![water])));
            Arc::new(scene)
        };
        swimmer.set_surfaces(pool(10.));
        swimmer.step_once([0.;3], None, None).unwrap();
        assert_eq!(swimmer.motion.state, humanoid_motion::SWIMMING);
        for queued in [false, true] {
            let mut sim = swimmer.clone();
            sim.set_surfaces(pool(16.));
            if queued {
                assert!(!sim.step_once([0.;3], Some(50.), None).unwrap(),
                    "a stroke must not consume a queued surface jump");
            } else {
                assert!(sim.apply_jump(50.).unwrap());
                assert_eq!(sim.motion.state, humanoid_motion::SWIMMING);
                sim.step_once([0.;3], None, None).unwrap();
            }
            assert_eq!(sim.motion.state, humanoid_motion::SWIMMING);
            assert!((sim.state.velocity[1] - sim.walk_speed * 0.875).abs() < 1e-6);
            sim.step_once([0.;3], None, None).unwrap();
            assert_eq!(sim.state.velocity[1], 0., "stroke leaked into the next step");
        }
        for queued in [false, true] {
            for (top, enabled, expected) in [(2.,true,false), (8.49,true,false),
                (8.5,true,true), (9.,false,false), (9.,true,true)] {
                let mut sim = swimmer.clone();
                sim.set_surfaces(pool(top));
                if !enabled { sim.motion.state_enabled &= !(1 << humanoid_motion::SWIMMING); }
                let jumped = if queued {
                    sim.step_once([0.;3], Some(50.), None).unwrap()
                } else {
                    sim.apply_jump(50.).unwrap()
                };
                assert_eq!(jumped, expected, "queued={queued} top={top} enabled={enabled}");
                assert_eq!(sim.state.velocity[1] > 40., expected);
            }
        }
    }

    #[test]
    fn received_water_swims_in_both_predictors_and_drains() {
        use serde_json::json;
        let mut source = received_world(7.).to_snapshot();
        let nodes = source["nodes"].as_array_mut().unwrap();
        nodes.retain(|n| n["id"]!="1:7");
        let grid = |occupied| json!({"kind":"voxel_grid","origin":[-8,-6,-8],
            "cell_size":[16,16,16],"dimensions":[1,1,1],
            "occupancy":[occupied],"materials":[2048]});
        nodes.push(json!({"id":"1:99","class_name":"Terrain","parent":"1:4",
            "properties":{"CollisionGeometry":grid(true)}}));
        let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        for time in [1.,1.02] {
            p.advance(&world.view(),&parents,"1:2",42,7,true,&[],time).unwrap().unwrap();
        }
        let sim = p.simulator.as_ref().unwrap();
        assert_eq!(sim.motion.state, humanoid_motion::SWIMMING);
        assert!(!sim.state.grounded);
        assert_eq!(sim.state.velocity,[0.;3]);
        assert_eq!(p.geometry.len(),0);
        let mut idle = LocalPrediction::default();
        idle.geometry = p.geometry.clone();
        idle.release_colliders_while_bodiless(1.);
        idle.release_colliders_while_bodiless(1. + BODILESS_RELEASE_SECONDS);
        assert!(idle.geometry.water.is_none());
        let mut server = sim.clone();
        let mut local = sim.clone();
        let direction = [3.,4.,0.];
        server.step_once(direction,None,None).unwrap();
        local.advance(1.04, MovementIntent { direction }).unwrap();
        assert_eq!(server.state.velocity,local.state.velocity);
        assert!((server.state.velocity[0]-8.4).abs()<1e-8);
        assert!((server.state.velocity[1]-11.2).abs()<1e-8);
        let stroke = json!({"sequence":1,"kind":"Move","instance_id":"1:5",
            "vector":[3,4,0],"relative_to_camera":true,
            "camera":{"rotation":[1,0,0,0,1,0,0,0,1]}});
        let frame = p.advance(&world.view(),&parents,"1:2",42,7,true,&[stroke],1.04).unwrap().unwrap();
        assert_eq!(frame.velocity,server.state.velocity);
        server.motion.state_enabled &= !(1 << humanoid_motion::SWIMMING);
        server.step_once([0.;3],None,None).unwrap();
        assert_eq!(server.motion.state,humanoid_motion::FREEFALL);
        let delta = json!({"version":1,"delta":true,"sequence":11,"actions":[
            {"kind":"set","sequence":11,"id":"1:99","fields":{"CollisionGeometry":grid(false)}}
        ]});
        world.apply_delta(&delta).unwrap();
        p.observe_replication(&SessionRecord {
            packet_kind:131,world_sequence:11,world_delta:delta.into(),
            events:vec![],pings:vec![],tags:vec![],regions:vec![],metadata:vec![],property_changes:vec![],
        });
        let frame = p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.14).unwrap().unwrap();
        assert!(frame.velocity[1]<0. && !frame.grounded);
        assert_eq!(frame.humanoid_state,humanoid_motion::FREEFALL);
    }

    #[test]
    fn material_edits_preserve_other_floors_and_replay_scene() {
        use serde_json::json;
        let mut source = received_world(7.).to_snapshot();
        let nodes = source["nodes"].as_array_mut().unwrap();
        nodes.push(json!({"id":"1:19","class_name":"Part","parent":"1:4","properties":{
            "Anchored":true,"CanCollide":true,"Material":512,"Size":[2,1,2],
            "CFrame":{"position":[24,-0.5,0],"rotation_id":2}}}));
        let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.).unwrap();
        let scene = p.simulator.as_ref().unwrap().surfaces.clone();
        for (seq, code) in [(11,848),(12,256),(13,1088)] {
            let delta = json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":"1:7","fields":{"Material":code,"AssemblyLinearVelocity":[4,0,0]}}
            ]});
            world.apply_delta(&delta).unwrap();
            p.observe_replication(&SessionRecord {
                packet_kind:131,world_sequence:seq,world_delta:delta.into(),
                events:vec![],pings:vec![],tags:vec![],regions:vec![],metadata:vec![],property_changes:vec![],
            });
            let frame = p.advance(&world.view(),&parents,"1:2",42,7,true,&[],
                1.+(seq-10) as f64 * 0.02).unwrap().unwrap();
            assert_eq!(frame.velocity[0],4.);
            assert_eq!(p.feedback().unwrap()["floor_material"],code);
            let other = p.collider_memo.parts["1:19"].floor_index;
            assert_eq!(p.collider_memo.floor_materials[other as usize],512);
            assert!(Arc::ptr_eq(&scene,&p.simulator.as_ref().unwrap().surfaces));
            assert_eq!(p.collider_builds,1);
        }
    }

    #[test]
    fn predicted_floor_material_tracks_material_only_edits_and_takeoff() {
        use serde_json::json;
        let mut world = received_world(7.);
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        for time in [1.,1.02] {
            p.advance(&world.view(),&parents,"1:2",42,7,true,&[],time).unwrap();
        }
        assert_eq!(p.feedback().unwrap()["floor_material"],256);
        let delta = json!({"version":1,"delta":true,"sequence":11,"actions":[
            {"kind":"set","sequence":11,"id":"1:7","fields":{"Material":{"$enum":{"type":"Material","value":848}}}}
        ]});
        world.apply_delta(&delta).unwrap();
        p.observe_replication(&SessionRecord {
            packet_kind:131,world_sequence:11,world_delta:delta.into(),
            events:vec![],pings:vec![],tags:vec![],regions:vec![],metadata:vec![],property_changes:vec![],
        });
        p.advance(&world.view(),&parents,"1:2",42,7,true,&[],1.04).unwrap();
        assert_eq!(p.feedback().unwrap()["floor_material"],848);
        assert_eq!(p.collider_builds,1);
        let jump = json!({"sequence":1,"kind":"Jump","instance_id":"1:5","jump_settings":{"JumpPower":50}});
        p.advance(&world.view(),&parents,"1:2",42,7,true,&[jump],1.06).unwrap();
        assert_eq!(p.feedback().unwrap()["floor_material"],1792);
    }

    #[test]
    fn received_terrain_grid_tracks_holes_water_and_lost_support() {
        use serde_json::json;
        let mut source = received_world(7.).to_snapshot();
        let nodes = source["nodes"].as_array_mut().unwrap();
        nodes.retain(|n| n["id"]!="1:7");
        let grid = |center| json!({"kind":"voxel_grid","origin":[-10,-4,-2],
            "cell_size":[4,4,4],"dimensions":[5,1,1],
            "occupancy":[true,false,center,true,true],"materials":[256,256,896,2048,1792]});
        nodes.push(json!({"id":"1:99","class_name":"Terrain","parent":"1:4",
            "properties":{"Size":[20,8,20],"CollisionGeometry":grid(true)}}));
        let mut world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let parents = test_parents();
        let (surfaces,_) = received_surfaces_excluding_and_terrain(&world.view(),&parents,None,None,Some(30.));
        assert_eq!(surfaces.len(),2);
        assert_eq!(surfaces[0].center,[-8.,-2.,0.]);
        assert_eq!(surfaces[1].center,[0.,-2.,0.]);
        let mut p = LocalPrediction::default();
        for time in [1.,1.02] {
            assert!(p.advance(&world.view(),&parents,"1:2",42,7,true,&[],time).unwrap().unwrap().grounded);
        }
        assert_eq!(p.feedback().unwrap()["floor_material"],896);
        let delta = json!({"version":1,"delta":true,"sequence":11,"actions":[
            {"kind":"set","sequence":11,"id":"1:99","fields":{"CollisionGeometry":grid(false)}}
        ]});
        world.apply_delta(&delta).unwrap();
        p.observe_replication(&SessionRecord {
            packet_kind:131,world_sequence:11,world_delta:delta.into(),
            events:vec![],pings:vec![],tags:vec![],regions:vec![],metadata:vec![],property_changes:vec![],
        });
        let jump = json!({"sequence":1,"kind":"Jump","instance_id":"1:5","jump_settings":{"JumpPower":50}});
        let frame = p.advance(&world.view(),&parents,"1:2",42,7,true,&[jump],1.04).unwrap().unwrap();
        assert!(!frame.grounded && frame.velocity[1]<0., "{frame:?}");
    }

    #[test]
    fn terrain_without_extent_or_voxels_adds_no_floor_at_256() {
        // Natural Disaster Survival: an empty Terrain (no Size, no cluster
        // data). The old 2048x512x2048 guess floated bodies at y=259.44.
        let mut source = received_world(7.0).to_snapshot();
        source["nodes"].as_array_mut().unwrap().push(serde_json::json!({
            "id":"1:99","class_name":"Terrain","parent":"1:4",
            "properties":{"NetworkOwnerV3":1}
        }));
        let world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let view = world.view();
        let parents = test_parents();
        let none = received_surfaces_excluding_and_terrain(&view, &parents, None, None, None).0;
        assert!(none.iter().all(|b| b.maximum[1] < 200.), "{none:?}");
        let floor = received_surfaces_excluding_and_terrain(&view, &parents, None, None, Some(4.0)).0;
        assert!(floor.iter().any(|b| b.maximum[1] == 4.0));
    }

    #[test]
    fn cached_colliders_match_fresh_snapshots_and_reuse_arc_across_60hz_substeps() {
        let mut source = received_world(7.0).to_snapshot();
        {
            let nodes = source["nodes"].as_array_mut().unwrap();
            nodes.push(serde_json::json!({
                "id":"1:99",
                "class_name":"Terrain",
                "parent":"1:4",
                "properties":{"Size":{"$vector3":[4096,64,4096]},"NetworkOwnerV3":1}
            }));
            for idx in 0..80_u32 {
                let x = (idx as f64) * 18.0 - 200.0;
                let z = ((idx % 8) as f64) * 18.0 - 60.0;
                nodes.push(serde_json::json!({
                    "id":format!("1:{}", 200 + idx),
                    "class_name":"Part",
                    "parent":"1:4",
                    "properties":{
                        "Anchored":true,
                        "CanCollide":true,
                        "Size":{"$vector3":[16,2,16]},
                        "CFrame":{"position":[x,-1.0,z],"rotation_id":2}
                    }
                }));
            }
        }
        let world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let view = world.view();
        let parents = test_parents();
        let uncached_initial = received_snapshot(&view, &parents, "1:2", 42, 7, true, 1.0).unwrap();
        assert!(uncached_initial.surfaces.len() > NEARBY_COLLIDER_THRESHOLD);
        let mut uncached_sim = LivePhysicsSimulator::from_received(uncached_initial).unwrap();

        let mut prediction = LocalPrediction::default();
        let move_intent = [serde_json::json!({
            "sequence":1,"kind":"Move","instance_id":"1:5",
            "vector":[1,0,0.25],"relative_to_camera":false
        })];
        let first_cached = prediction
            .advance(&view, &parents, "1:2", 42, 7, true, &move_intent, 1.0)
            .unwrap()
            .unwrap();
        let first_ref = uncached_sim
            .advance_with_policy(
                1.0,
                MovementIntent {
                    direction: [1.0, 0.0, 0.25],
                },
                true,
                None,
            )
            .unwrap();
        assert_eq!(first_cached.position, first_ref.position);
        let cached_sim = prediction.simulator.as_ref().unwrap();
        uncached_sim.set_humanoid_shape(cached_sim.leg_height, cached_sim.max_slope_angle);
        assert_eq!(prediction.collider_builds, 1);
        let initial_arc = Arc::clone(&prediction.geometry);
        assert!(Arc::ptr_eq(
            &initial_arc,
            &prediction.simulator.as_ref().unwrap().surfaces
        ));

        // Step across >120 60Hz ticks (crossing grid cells) with unchanged world sequence:
        // the cached geometry gives exactly the uncached simulator's motion.
        for tick in 1..=120_u32 {
            let now = 1.0 + (tick as f64) / 60.0;
            let cached_frame = prediction
                .advance(&view, &parents, "1:2", 42, 7, true, &[], now)
                .unwrap()
                .unwrap();
            let reference = uncached_sim
                .advance_with_policy(now, MovementIntent { direction: [1.0, 0.0, 0.25] }, true, None)
                .unwrap();
            assert_eq!(cached_frame.position, reference.position);
            assert_eq!(cached_frame.velocity, reference.velocity);
            assert_eq!(cached_frame.grounded, reference.grounded);
            assert_eq!(cached_frame.fixed_steps, reference.fixed_steps);
            assert_eq!(cached_frame.ground_contacts, reference.ground_contacts);
        }
        assert_eq!(prediction.collider_builds, 1);
        assert!(Arc::ptr_eq(
            &initial_arc,
            &prediction.simulator.as_ref().unwrap().surfaces
        ));
    }

    #[test]
    fn collider_cache_invalidates_on_world_sequence_binding_and_overlay_changes() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        let mut prediction = LocalPrediction::default();
        let move_intent = [serde_json::json!({
            "sequence":1,"kind":"Move","instance_id":"1:5",
            "vector":[1,0,0],"relative_to_camera":false
        })];
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &move_intent, 1.0)
            .unwrap();
        assert_eq!(prediction.collider_builds, 1);
        assert_eq!(prediction.report()["ground_collider_count"], 1);

        // Multiple 60Hz ticks at the same world sequence do not rebuild colliders.
        for tick in 1..=5_u32 {
            prediction
                .advance(
                    &world.view(),
                    &parents,
                    "1:2",
                    42,
                    7,
                    true,
                    &[],
                    1.0 + (tick as f64) / 60.0,
                )
                .unwrap();
        }
        assert_eq!(prediction.collider_builds, 1);

        // Advancing world sequence (< 0.5s later) immediately invalidates & rebuilds colliders.
        world
            .apply_delta(&serde_json::json!({
                "version":1,"delta":true,"sequence":11,"actions":[
                    {"kind":"create","sequence":11,"node":{
                        "id":"1:88","class_name":"Part","parent":"1:4",
                        "properties":{
                            "Anchored":true,"CanCollide":true,
                            "Size":{"$vector3":[40,1,40]},
                            "CFrame":{"position":[25,-0.5,0],"rotation_id":2}
                        }
                    }}
                ]
            }))
            .unwrap();
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.12)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.collider_builds, 2);
        assert_eq!(prediction.report()["ground_collider_count"], 2);

        // Changing client_scope (world_generation) invalidates cached colliders immediately.
        let mut world_gen_8 = received_world(8.0);
        let _ = prediction
            .advance(&world_gen_8.view(), &parents, "1:2", 42, 8, true, &[], 1.15)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.collider_builds, 3);
        assert_eq!(prediction.report()["ground_collider_count"], 1);

        // Mutating a WorldView overlay without changing sequence bypasses the base world cache.
        let mut overlay = world_gen_8.view();
        overlay
            .set_property("1:6", "NetworkOwnerV3", serde_json::json!(99))
            .unwrap();
        assert!(prediction
            .advance(&overlay, &parents, "1:2", 42, 8, true, &[], 1.18)
            .unwrap()
            .is_none());

        // Removing the floor collider on sequence advance updates collider count to 0.
        world_gen_8
            .apply_delta(&serde_json::json!({
                "version":1,"delta":true,"sequence":11,"actions":[
                    {"kind":"remove","sequence":11,"id":"1:7"}
                ]
            }))
            .unwrap();
        prediction
            .advance(&world_gen_8.view(), &parents, "1:2", 42, 8, true, &[], 1.20)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.report()["ground_collider_count"], 0);
    }

    #[test]
    fn decodes_all_24_axis_aligned_orientations_and_supports_rotated_floors() {
        let mut valid_selectors = Vec::new();
        for selector in 1..=36_u64 {
            if let Some(matrix) = cframe_selector_matrix(selector) {
                assert!(crate::physics_sender::validate_rotation(matrix));
                valid_selectors.push(selector);
            }
        }
        assert_eq!(valid_selectors.len(), 24);
        assert_eq!(cframe_selector_matrix(2), Some(crate::physics_sender::IDENTITY));
        for pv_sel in 1..=24_u64 {
            let matrix = pv_selector_matrix(pv_sel).unwrap();
            assert!(crate::physics_sender::validate_rotation(matrix));
        }
        assert_eq!(pv_selector_matrix(1), Some(crate::physics_sender::IDENTITY));

        // SpawnLocation of local Size [1, 40, 20] rotated 90 deg about Z (`rotation_id: 7`,
        // first=+Y, second=+X, cross=-Z) becomes a flat horizontal floor of world extent [40, 1, 20]!
        let mut source = received_world(7.0).to_snapshot();
        for node in source["nodes"].as_array_mut().unwrap() {
            if node["id"] == "1:6" {
                node["properties"]["CFrame"] =
                    serde_json::json!({"position":[0,4,0],"rotation_id":17});
            }
            if node["id"] == "1:7" {
                node["properties"]["Size"] = serde_json::json!({"$vector3":[1,40,20]});
                node["properties"]["CFrame"] =
                    serde_json::json!({"position":[0,-0.5,0],"rotation_id":7});
            }
        }
        let world = rove_client_core::world::WorldStore::from_snapshot(&source).unwrap();
        let snap = received_snapshot(&world.view(), &test_parents(), "1:2", 42, 7, true, 1.0)
            .expect("rotated SpawnLocation snapshot");
        assert_eq!(
            snap.surfaces,
            vec![Aabb::new([-20.0, -1.0, -10.0], [20.0, 0.0, 10.0]).unwrap()]
        );

        let mut prediction = LocalPrediction::default();
        let first = prediction
            .advance(&world.view(), &test_parents(), "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .unwrap();
        assert_eq!(first.rotation, cframe_selector_matrix(17).unwrap());
        let settled = prediction
            .advance(&world.view(), &test_parents(), "1:2", 42, 7, true, &[], 1.25)
            .unwrap()
            .unwrap();
        assert!(settled.grounded);
        assert!((settled.position[1] - 2.0).abs() < 1e-5);

        // MoveToState::resolve also decodes non-identity rotation_id on target BaseParts.
        let mut rel = MoveToState {
            pending_rotation: false,
            climbed: false,
            target: [1.0, 2.0, 3.0],
            part: Some("1:7".into()),
            local: None,
            started_at: 1.0,
            sequence: 1,
        };
        let rot7 = cframe_selector_matrix(7).unwrap();
        let expected_goal: [f64; 3] = std::array::from_fn(|i| {
            [0.0, -0.5, 0.0][i]
                + (0..3)
                    .map(|j| rot7[i * 3 + j] * [1.0, 2.0, 3.0][j])
                    .sum::<f64>()
        });
        assert_eq!(
            rel.resolve(&world.view(), &test_parents(), "1:4"),
            Some(expected_goal)
        );
    }

    #[test]
    fn r6_torso_and_upper_torso_fallback_resolve_without_humanoid_root_part() {
        for root_name in ["Torso", "UpperTorso"] {
            let world = rove_client_core::world::WorldStore::from_snapshot(&serde_json::json!({
                "version":1,"sequence":5,"nodes":[
                    {"id":"1:1","class_name":"Players","parent":null,"properties":{}},
                    {"id":"1:2","class_name":"Player","parent":"1:1","properties":{
                        "UserId":42,"Character":{"$ref":"1:3"}}},
                    {"id":"1:3","class_name":"Model","parent":"1:4","properties":{}},
                    {"id":"1:4","class_name":"Workspace","parent":null,"properties":{}},
                    {"id":"1:5","class_name":"Humanoid","parent":"1:3","received_creation_complete":true,"properties":{}},
                    {"id":"1:6","class_name":"Part","name":root_name,"parent":"1:3","received_creation_complete":true,"properties":{
                        "CFrame":{"position":[0,3,0],"rotation_id":2},
                        "Size":{"$vector3":[2,2,1]},
                        "NetworkOwnerV3":7}},
                    {"id":"1:8","class_name":"Part","name":"Left Leg","parent":"1:3","received_creation_complete":true,"properties":{
                        "Size":{"$vector3":[1,2,1]}}},
                    {"id":"1:7","class_name":"SpawnLocation","parent":"1:4","received_creation_complete":true,"properties":{
                        "Anchored":true,"Size":{"$vector3":[20,1,20]},
                        "CFrame":{"position":[0,-0.5,0],"rotation_id":2}}}
                ]
            }))
            .unwrap();
            let mut prediction = LocalPrediction::default();
            let frame = prediction
                .advance(&world.view(), &test_parents(), "1:2", 42, 7, true, &[], 1.0)
                .unwrap()
                .expect(root_name);
            assert_eq!(frame.binding.root_part_id, (1u64 << 32) | 6);
            assert!(frame.grounded);
            assert!((prediction.report()["gravity"].as_f64().unwrap() - 196.2).abs() < 1e-9);
        }
    }

    /// weird strict dad's lobby character: R6, Model.PrimaryPart = Head, and
    /// only the HumanoidRootPart carries this client's network owner (the
    /// limbs keep the server's). Optionally a SeatWeld holds the root to a seat.
    fn head_primary_world(root_owner: u64, seated: bool) -> rove_client_core::world::WorldStore {
        let part = |id: &str, name: &str, y: f64, size: [f64; 3], owner: u64| serde_json::json!({
            "id": id, "class_name": "Part", "name": name, "parent": "1:3", "received_creation_complete": true,
            "properties": {"CFrame": {"position": [0, y, 0], "rotation_id": 2}, "Size": {"$vector3": size}, "NetworkOwnerV3": owner}});
        let mut nodes = vec![
            serde_json::json!({"id":"1:1","class_name":"Players","parent":null,"properties":{}}),
            serde_json::json!({"id":"1:2","class_name":"Player","parent":"1:1","properties":{"UserId":42,"Character":{"$ref":"1:3"}}}),
            serde_json::json!({"id":"1:3","class_name":"Model","parent":"1:4","properties":{"PrimaryPart":{"$ref":"1:8"}}}),
            serde_json::json!({"id":"1:4","class_name":"Workspace","parent":null,"properties":{}}),
            serde_json::json!({"id":"1:5","class_name":"Humanoid","parent":"1:3","received_creation_complete":true,"properties":{"HipHeight":0,"RigType":0}}),
            part("1:6", "HumanoidRootPart", 3.0, [2., 2., 1.], root_owner),
            part("1:7", "Torso", 3.0, [2., 2., 1.], 2),
            part("1:8", "Head", 4.5, [2., 1., 1.], 2),
            part("1:9", "Left Leg", 1.0, [1., 2., 1.], 2),
            serde_json::json!({"id":"1:20","class_name":"SpawnLocation","parent":"1:4","received_creation_complete":true,"properties":{
                "Anchored":true,"Size":{"$vector3":[40,1,40]},"CFrame":{"position":[0,-0.5,0],"rotation_id":2}}}),
        ];
        if seated {
            nodes.push(serde_json::json!({"id":"1:30","class_name":"Seat","parent":"1:4","received_creation_complete":true,"properties":{
                "Anchored":true,"Size":{"$vector3":[2,1,2]},"CFrame":{"position":[10,1,10],"rotation_id":2}}}));
            nodes.push(serde_json::json!({"id":"1:31","class_name":"Weld","name":"SeatWeld","parent":"1:30","received_creation_complete":true,"properties":{
                "Part0":{"$ref":"1:30"},"Part1":{"$ref":"1:6"},
                "C0":{"position":[0,0.5,0],"rotation_id":2},"C1":{"position":[0,-1.5,0],"rotation_id":2}}}));
        }
        rove_client_core::world::WorldStore::from_snapshot(&serde_json::json!({"version":1,"sequence":5,"nodes":nodes})).unwrap()
    }

    #[test]
    fn the_humanoid_root_part_is_the_root_even_when_the_primary_part_is_the_head() {
        // Binding the Head (the PrimaryPart, server-owned) left the character
        // unsimulated for the whole session: "not_owned_by_this_session".
        let world = head_primary_world(7, false);
        let mut prediction = LocalPrediction::default();
        let frame = prediction
            .advance(&world.view(), &test_parents(), "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .expect("the root is owned by this client");
        assert_eq!(frame.binding.root_part_id, (1u64 << 32) | 6);
        assert_eq!(prediction.report()["status"], "active");
    }

    #[test]
    fn a_pivot_made_before_the_body_exists_applies_when_it_does() {
        // A game's LocalScript places the character as it spawns, before this
        // client owns it; the move must still happen once it does.
        let pivot = serde_json::json!({"sequence":1,"kind":"PivotTo","instance_id":"1:3","player_id":"1:2","root_id":"1:6",
            "cframe":{"$cframe":{"position":[5.0,3.0,6.0],"rotation":[1.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,1.0]}}});
        let mut prediction = LocalPrediction::default();
        let unowned = head_primary_world(2, false);
        assert!(prediction.advance(&unowned.view(), &test_parents(), "1:2", 42, 7, true, &[pivot], 1.0).unwrap().is_none());
        let owned = head_primary_world(7, false);
        let frame = prediction
            .advance(&owned.view(), &test_parents(), "1:2", 42, 7, true, &[], 1.1)
            .unwrap()
            .expect("owned now");
        assert!((frame.position[0] - 5.0).abs() < 1e-6 && (frame.position[2] - 6.0).abs() < 1e-6, "{:?}", frame.position);
        assert_eq!(prediction.report()["accepted_pivots"], 1);
    }

    #[test]
    fn position_only_correction_keeps_launch_motion_cancelled_by_steering() {
        use prediction_rewind::{Rewind, SeatLaunch, StepInput};
        let mut sim = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim, 100, None, 0., |_, _| {}).unwrap();
        rewind.record_input(1, 101, StepInput { direction: [-1., 0., 0.], jump: Some(50.) });
        rewind.record_seat_launch(SeatLaunch {
            position: [0., 10., 0.], rotation: sim.rotation, velocity: [10., 0., 0.], speed: 50.,
        });
        rewind.record_input(2, 106, StepInput::default());
        rewind.advance(&mut sim, 104, None, 0., |_, _| {}).unwrap();
        assert_eq!(sim.state.velocity[0], 0.);
        let mut corrected = sim.state.center;
        corrected[2] += 1.;
        let pose = server_pose(104, corrected, sim.state.velocity[1]);
        rewind.advance(&mut sim, 110, None, 0., |_, _| {}).unwrap();
        let before = sim.state;
        assert_eq!(before.velocity[0], 10.);
        rewind.advance(&mut sim, 110, Some(pose), 0., |_, _| {}).unwrap();
        assert_eq!(rewind.report()["replayed_steps"], 6);
        assert_eq!(sim.state.velocity[0], before.velocity[0]);
        assert!((sim.state.center[0] - before.center[0]).abs() < 1e-7);
        assert_eq!(sim.state.center[2], corrected[2]);
    }

    #[test]
    fn midair_vehicle_correction_preserves_only_the_server_confirmed_drift() {
        use prediction_rewind::{Rewind, SeatLaunch, StepInput};
        let mut sim = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim, 100, None, 0., |_, _| {}).unwrap();
        rewind.record_input(1, 101, StepInput { direction: [1., 0., 0.], jump: Some(50.) });
        rewind.record_seat_launch(SeatLaunch {
            position: [0., 10., 0.], rotation: sim.rotation, velocity: [6., 0., 0.], speed: 50.,
        });
        rewind.record_input(2, 106, StepInput::default());
        rewind.advance(&mut sim, 110, None, 0., |_, _| {}).unwrap();
        assert_eq!(sim.state.velocity[0], 6.);
        // The server saw 10 studs/s walking plus 4 studs/s of vehicle motion.
        // The rider stopped steering at step 106, after this correction.
        let mut pose = server_pose(104, [1., 10.8, 0.], 47.);
        pose.velocity[0] = 14.;
        rewind.advance(&mut sim, 110, Some(pose), 0., |_, _| {}).unwrap();
        assert_eq!(rewind.report()["replayed_steps"], 6);
        assert_eq!(sim.state.velocity[0], 4.);
        assert!((sim.state.center[0] - 1. - (14. + 5. * 4.) / 240.).abs() < 1e-6);
        assert!(!rewind.jumped);
        // An authoritative stop must cancel the retained launch velocity.
        let stopped_x = sim.state.center[0] - 8. / 240.;
        let stop = server_pose(108, [stopped_x, 11.55, 0.], 43.73);
        rewind.advance(&mut sim, 110, Some(stop), 0., |_, _| {}).unwrap();
        assert_eq!(sim.state.velocity[0], 0.);
        assert_eq!(sim.state.center[0], stopped_x);
        assert_eq!(rewind.report()["replayed_steps"], 8);
    }

    #[test]
    fn server_prediction_releases_a_moving_seat_once_at_the_jump_step() {
        let mut world = head_primary_world(7, true);
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":7,"actions":[
            {"kind":"set","sequence":6,"id":"1:4","fields":{"AuthorityMode":0}},
            {"kind":"set","sequence":7,"id":"1:30","fields":{"CFrame":{"position":[5,8,5],"rotation_id":2},
                "AssemblyLinearVelocity":{"$vector3":[6,5,0]}}}
        ]})).unwrap();
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        p.input_target = Some((100, 1));
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.).unwrap();
        assert!(p.server_authority() && p.seated_on.is_some());
        let jump = serde_json::json!({"sequence":1,"kind":"Jump","instance_id":"1:5",
            "jump_settings":{"JumpPower":50,"Sit":true}});
        p.input_target = Some((104, 2));
        let launch = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[jump], 1.02).unwrap().unwrap();
        assert!(p.rewind.jumped && p.seated_on.is_none(), "{launch:?}");
        assert!((launch.position[0] - 5.025).abs() < 1e-6 && launch.position[1] > 10.);
        assert!(launch.velocity[1] > 54. && launch.velocity[0] == 6.);
        p.input_target = Some((108, 3));
        let next = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.04).unwrap().unwrap();
        assert!(!p.rewind.jumped && next.position[1] > launch.position[1]);
        assert!(next.velocity[1] < launch.velocity[1] && next.velocity[0] == 6.);
        let sim = p.simulator.as_mut().unwrap();
        let before = sim.state;
        let correction = server_pose(102, [6., 10., 5.], 5.);
        p.rewind.advance(sim, 108, Some(correction), 0., |_, _| {}).unwrap();
        assert_eq!(p.rewind.report()["replayed_steps"], 6);
        assert_eq!(sim.state.center, before.center);
        assert_eq!(sim.state.velocity, before.velocity);
        assert!(!p.rewind.jumped, "replaying an old launch must not signal a new jump");
        p.rewind.restamp(2, 105);
        p.rewind.advance(sim, 108, Some(server_pose(103, [7., 10., 5.], 5.)), 0., |_, _| {}).unwrap();
        assert_eq!(p.rewind.report()["replayed_steps"], 11);
        assert!((sim.state.center[0] - 5.1).abs() < 1e-6);
        assert!(!p.rewind.jumped);
    }

    #[test]
    fn rotated_per_axis_drive_limits_follow_the_attachment() {
        let mut sim = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        sim.state.center = [0.,100.,0.];
        sim.state.velocity = [2.,0.,1.];
        let limit = mover_limit(&serde_json::json!({"mover_max_accel":{
            "basis":[[0,1,0],[-1,0,0],[0,0,1]],"caps":[240,null,0]
        }})).unwrap();
        sim.set_limited_mover(Some([50.,80.,0.]), humanoid_motion::MoverAxes::Plane([0.,0.,1.]), limit).unwrap();
        sim.step_once([0.;3], None, None).unwrap();
        let v = sim.state.velocity;
        assert!((v[0]-50.).abs() < 1e-8 && (v[2]-1.).abs() < 1e-8, "{v:?}");
        assert!((v[1]-(240.-sim.gravity)*sim.stepper.step_seconds).abs() < 1e-8, "{v:?}");
        assert!(mover_limit(&serde_json::json!({"mover_max_accel":{
            "basis":[[1,0,0],[1,0,0],[0,0,1]],"caps":[1,2,3]
        }})).is_err());
    }

    #[test]
    fn finite_mover_acceleration_is_shared_with_gravity_compensation() {
        use humanoid_motion::MoverAxes;
        let mut sim = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        sim.state.center = [0.,100.,0.];
        let dt = sim.stepper.step_seconds;
        sim.set_limited_mover(Some([100.,0.,0.]), MoverAxes::Line([1.,0.,0.]), Some(humanoid_motion::MoverLimit::Magnitude(24.))).unwrap();
        assert_eq!(sim.state.velocity, [0.;3]);
        for i in 1..=10 {
            sim.step_once([0.;3], None, None).unwrap();
            assert!((sim.state.velocity[0] - 24.*dt*i as f64).abs() < 1e-8);
            assert!((sim.state.velocity[1] + sim.gravity*dt*i as f64).abs() < 1e-8);
        }
        sim.state.velocity = [0.;3];
        sim.set_limited_mover(Some([0.;3]), MoverAxes::Full, Some(humanoid_motion::MoverLimit::Magnitude(50.))).unwrap();
        sim.step_once([0.;3], None, None).unwrap();
        assert!((sim.state.velocity[1] + (sim.gravity-50.)*dt).abs() < 1e-8);
        assert!(mover_limit(&serde_json::json!({"mover_max_accel":-1})).is_err());
    }

    #[test]
    fn line_drive_switches_free_axis_transport_at_touchdown() {
        use humanoid_motion::MoverAxes;
        for steer in [0., 1.] {
            for belt in [0., -4.] {
                let mut sim = LivePhysicsSimulator::from_received(snapshot()).unwrap();
                let half = sim.stepper.step_seconds / 2.;
                sim.state.center[1] = 0.5 + 10. * half + 0.5 * sim.gravity * half * half;
                sim.state.velocity = [6., -10., 12.];
                sim.set_mover_target(Some([6., 0., 0.]), MoverAxes::Line([1., 0., 0.])).unwrap();
                sim.launch_drift = [40., 12.];
                sim.floor_motion = Arc::new(HashMap::from([(0, SurfaceMotion {
                    linear: [-20., 0., belt], spin: [0.; 3], center: [0.; 3],
                })]));
                sim.step_once([0., 0., steer], None, None).unwrap();
                let walk = steer * sim.walk_speed;
                assert!(sim.state.grounded);
                assert!((sim.state.center[0] - 12. * half).abs() < 1e-7);
                assert!((sim.state.center[2] - (12. + belt + 2. * walk) * half).abs() < 1e-7,
                    "steer={steer} belt={belt} {:?}", sim.state);
                assert_eq!(sim.state.velocity, [6., 0., walk + belt]);
            }
        }
    }

    #[test]
    fn vertical_lift_keeps_belt_motion_through_steering_and_release() {
        use humanoid_motion::MoverAxes;
        for jump_first in [false, true] {
            let mut body = snapshot();
            body.body.center[1] = 0.5;
            body.body.grounded = true;
            let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
            sim.floor_motion = Arc::new(HashMap::from([(0, SurfaceMotion {
                linear: [12., 0., 3.], spin: [0.; 3], center: [0.; 3],
            })]));
            sim.step_once([0.; 3], None, None).unwrap();
            if jump_first { assert!(sim.step_once([0.; 3], Some(50.), None).unwrap()); }
            sim.set_mover_target(Some([0., 20., 0.]), MoverAxes::Line([0., 1., 0.])).unwrap();
            sim.step_once([0.; 3], None, None).unwrap();
            assert_eq!(sim.state.velocity, [12., 20., 3.]);
            sim.step_once([1., 0., 0.], None, None).unwrap();
            assert_eq!(sim.state.velocity, [22., 20., 3.], "jump_first={jump_first}");
            sim.release_mover([0.; 3]).unwrap();
            sim.step_once([0.; 3], None, None).unwrap();
            assert_eq!([sim.state.velocity[0], sim.state.velocity[2]], [12., 3.]);
        }
    }

    #[test]
    fn line_updates_and_release_preserve_only_uncontrolled_launch_motion() {
        use humanoid_motion::MoverAxes;
        let line = MoverAxes::Line([1., 0., 0.]);
        for update in [None, Some(6.), Some(9.)] {
            let mut body = snapshot();
            body.body.center[1] = 0.5;
            body.body.grounded = true;
            let mut sim = LivePhysicsSimulator::from_received(body).unwrap();
            sim.floor_motion = Arc::new(HashMap::from([(0, SurfaceMotion {
                linear: [12., 0., 3.], spin: [0.; 3], center: [0.; 3],
            })]));
            sim.set_mover_target(Some([6., 0., 0.]), line).unwrap();
            assert!(sim.step_once([0.; 3], Some(50.), None).unwrap());
            if let Some(speed) = update {
                sim.set_mover_target(Some([speed, 0., 0.]), line).unwrap();
            }
            sim.step_once([0., 0., 1.], None, None).unwrap();
            assert_eq!(sim.state.velocity[0], update.unwrap_or(6.));
            assert_eq!(sim.state.velocity[2], 13., "update={update:?}");
            sim.release_mover([0.; 3]).unwrap();
            sim.step_once([0.; 3], None, None).unwrap();
            assert_eq!([sim.state.velocity[0], sim.state.velocity[2]], [0., 3.]);
        }
    }

    #[test]
    fn horizontal_line_inherits_only_free_platform_motion() {
        use humanoid_motion::MoverAxes;
        let mut sim = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        sim.state.center[1] = 0.5;
        sim.state.grounded = true;
        sim.floor_motion = Arc::new(HashMap::from([(0, SurfaceMotion {
            linear: [12., 2., 3.], spin: [0.; 3], center: [0.; 3],
        })]));
        sim.set_mover_target(Some([6.,0.,0.]), MoverAxes::Line([1.,0.,0.])).unwrap();
        for _ in 0..3 {
            sim.step_once([0.;3], None, None).unwrap();
            assert_eq!(sim.state.velocity, [6.,0.,3.]);
        }
        // Takeoff samples the current platform speed, not the last grounded one.
        Arc::make_mut(&mut sim.floor_motion).get_mut(&0).unwrap().linear[2] = 5.;
        assert!(sim.step_once([0.;3], Some(50.), None).unwrap());
        assert!((sim.state.velocity[1] - (52. - sim.gravity * sim.stepper.step_seconds)).abs() < 1e-6);
        for _ in 0..3 {
            sim.step_once([0.;3], None, None).unwrap();
            assert_eq!([sim.state.velocity[0],sim.state.velocity[2]], [6.,5.]);
        }
        sim.step_once([0.,0.,1.], None, None).unwrap();
        assert_eq!([sim.state.velocity[0],sim.state.velocity[2]], [6.,15.]);
    }

    #[test]
    fn horizontal_drive_keeps_jump_and_sideways_control() {
        use humanoid_motion::MoverAxes;
        for queued in [false, true] {
            let mut sim = LivePhysicsSimulator::from_received(snapshot()).unwrap();
            sim.state.center[1] = 0.5;
            sim.state.grounded = true;
            sim.set_mover_target(Some([6.,0.,0.]), MoverAxes::Line([1.,0.,0.])).unwrap();
            if !queued { assert!(sim.apply_jump(50.).unwrap()); }
            let jumped = sim.step_once([0.,0.,1.], queued.then_some(50.), None).unwrap();
            assert_eq!(jumped, queued);
            assert!(sim.state.velocity[1] > 0., "{:?}", sim.state);
            assert_eq!([sim.state.velocity[0],sim.state.velocity[2]], [6.,10.]);
        }
    }

    #[test]
    fn velocity_override_does_not_restore_old_vehicle_drift() {
        let mut sim = LivePhysicsSimulator::from_received(snapshot()).unwrap();
        sim.state.center = [0., 10., 0.];
        sim.state.velocity = [12., 0., 3.];
        sim.jump_off_seat(50.);
        sim.step_once([0.; 3], None, None).unwrap();
        assert_eq!(sim.state.velocity[0], 12.);
        sim.set_mover_velocity(Some([0., 5., 0.])).unwrap();
        sim.step_once([0.; 3], None, None).unwrap();
        sim.set_mover_velocity(None).unwrap();
        sim.step_once([0.; 3], None, None).unwrap();
        assert_eq!([sim.state.velocity[0], sim.state.velocity[2]], [0.; 2]);
    }

    #[test]
    fn seat_jump_samples_the_current_vehicle_and_keeps_launch_motion_until_landing() {
        let mut world = head_primary_world(7, true);
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.).unwrap();
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":6,"actions":[
            {"kind":"set","sequence":6,"id":"1:30","fields":{
                "CFrame":{"position":[5,3,5],"rotation_id":32},
                "AssemblyLinearVelocity":{"$vector3":[10,5,0]},
                "AssemblyAngularVelocity":{"$vector3":[0,0,2]}}}
        ]})).unwrap();
        let jump = serde_json::json!({"sequence":1,"kind":"Jump","instance_id":"1:5",
            "jump_settings":{"JumpPower":50,"Sit":true}});
        let launch = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[jump], 1.02).unwrap().unwrap();
        assert!((launch.position[0] - 5. - 6. * launch.simulated_seconds).abs() < 1e-6, "{launch:?}");
        assert!((launch.velocity[1] - (55. - 196.2 * launch.simulated_seconds)).abs() < 1e-5);
        assert_eq!(launch.velocity[0], 6.);
        let free = head_primary_world(7, false);
        let air = p.advance(&free.view(), &parents, "1:2", 42, 7, true, &[], 1.1).unwrap().unwrap();
        assert_eq!(air.velocity[0], 6.);
        for tick in 1..=18 {
            p.advance(&free.view(), &parents, "1:2", 42, 7, true, &[], 1.1 + tick as f64 * 0.05).unwrap();
        }
        let landed = p.last_frame().unwrap();
        assert!(landed.grounded && landed.velocity[0] == 0., "{landed:?}");
    }

    #[test]
    fn seated_motion_uses_vehicle_point_velocity_without_reporting_running() {
        let mut world = head_primary_world(7, true);
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        for (seq, fields, expected) in [
            (6, serde_json::json!({"AssemblyLinearVelocity":{"$vector3":[5,1,2]},
                "AssemblyAngularVelocity":{"$vector3":[0,0,2]},
                "AssemblyCenterOfMass":{"$vector3":[9,1,10]}}), [1.,3.,2.]),
            (7, serde_json::json!({"ReplicationPV":{"position":[10,1,10],"rotation_id":2,
                "decoded_velocities":[[6,0,0],[0,1,0]]}}), [6.,0.,-1.]),
            (8, serde_json::json!({"AssemblyLinearVelocity":{"$vector3":[0,0,0]}}), [0.,0.,-1.]),
            (9, serde_json::json!({"Position":[15,1,10]}), [0.,0.,-1.]),
            (10, serde_json::json!({"Orientation":[0,90,0]}), [-1.,0.,0.]),
            (11, serde_json::json!({"AssemblyCenterOfMass":[13,1,10]}), [0.,0.,-2.]),
            (12, serde_json::json!({"Position":[17,1,10]}), [0.,0.,-2.]),
            (13, serde_json::json!({"AssemblyCenterOfMass":null}), [0.;3]),
        ] {
            world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":"1:30","fields":fields}
            ]})).unwrap();
            let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1. + seq as f64 * 0.02)
                .unwrap().unwrap();
            assert_eq!(frame.velocity, expected);
            let feedback = p.feedback().unwrap();
            assert_eq!(feedback["motion"]["linear_velocity"], serde_json::json!(expected));
            assert_eq!(feedback["running_speed"], 0.);
        }
    }

    #[test]
    fn loose_vehicle_uses_only_a_connected_received_root_and_the_newest_pose() {
        for key in ["AssemblyRootPart", "PhysicsRepRootPart"] {
            let mut world = head_primary_world(7, true);
            world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":8,"actions":[
                {"kind":"set","sequence":6,"id":"1:30","fields":{"Anchored":false,(key):{"$ref":"1:40"}}},
                {"kind":"create","sequence":7,"node":{"id":"1:40","class_name":"Part","parent":"1:4",
                    "properties":{"Anchored":false,"CFrame":{"position":[20,1,10],"rotation_id":2}}}},
                {"kind":"create","sequence":8,"node":{"id":"1:41","class_name":"Weld","parent":"1:40",
                    "properties":{"Part0":{"$ref":"1:30"},"Part1":{"$ref":"1:40"},
                        "C0":{"position":[-2,0,0],"rotation_id":2},"C1":{"position":[0,0,0],"rotation_id":2}}}}
            ]})).unwrap();
            let parents = test_parents();
            let mut p = LocalPrediction::default();
            for (seq, id, fields, expected) in [
                (9, "1:40", serde_json::json!({"ReplicationPV":{"position":[25,1,10],"rotation_id":32,
                    "decoded_velocities":[[10,0,0],[0,2,0]]}}), [25.,3.,8.]),
                (10, "1:30", serde_json::json!({"CFrame":{"position":[12,1,10],"rotation_id":2}}), [12.,3.,10.]),
                (11, "1:40", serde_json::json!({"ReplicationPV":{"position":[30,1,10],"rotation_id":2}}), [32.,3.,10.]),
                (12, "1:30", serde_json::json!({(key):{"$ref":"1:20"}}), [12.,3.,10.]),
                (13, "1:30", serde_json::json!({"PhysicsRepRootPart":{"$ref":"1:20"},
                    "AssemblyRootPart":{"$ref":"1:40"}}), [32.,3.,10.]),
            ] {
                world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":seq,"actions":[
                    {"kind":"set","sequence":seq,"id":id,"fields":fields}
                ]})).unwrap();
                let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1. + seq as f64 * 0.01)
                    .unwrap().unwrap();
                assert_eq!(frame.position, expected, "{key} at {seq}");
                if seq == 9 { assert_eq!(frame.velocity, [6., 0., 0.]); }
                if seq == 10 { assert_eq!(frame.velocity, [0.; 3]); }
            }
            assert_eq!(p.collider_builds, 1);
        }
    }

    #[test]
    fn occupied_seat_tracks_socket_edits_between_collision_builds() {
        let mut world = head_primary_world(7, true);
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":10,"actions":[
            {"kind":"set","sequence":6,"id":"1:30","fields":{"Anchored":false}},
            {"kind":"create","sequence":7,"node":{"id":"1:40","class_name":"Part","parent":"1:4",
                "properties":{"Anchored":true,"CFrame":{"position":[20,1,10],"rotation_id":2}}}},
            {"kind":"create","sequence":8,"node":{"id":"1:41","class_name":"Attachment","parent":"1:40",
                "properties":{"CFrame":{"position":[2,0,0],"rotation_id":2}}}},
            {"kind":"create","sequence":9,"node":{"id":"1:42","class_name":"Attachment","parent":"1:30","properties":{}}},
            {"kind":"create","sequence":10,"node":{"id":"1:43","class_name":"RigidConstraint","parent":"1:40",
                "properties":{"Attachment0":{"$ref":"1:42"},"Attachment1":{"$ref":"1:41"}}}}
        ]})).unwrap();
        let mut parents = test_parents();
        parents.insert("Seat".into(), "Part".into());
        let mut p = LocalPrediction::default();
        let first = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.).unwrap().unwrap();
        assert_eq!(first.position, [22.,3.,10.]);
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":11,"actions":[
            {"kind":"set","sequence":11,"id":"1:41","fields":{"CFrame":{"position":[5,0,0],"rotation_id":2}}}
        ]})).unwrap();
        let moved = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.02).unwrap().unwrap();
        assert_eq!(moved.position, [25.,3.,10.]);
        assert_eq!(p.collider_builds, 1);
    }

    #[test]
    fn seated_prediction_receives_late_and_initially_disabled_mounts() {
        use serde_json::json;
        let mut world = head_primary_world(7, true);
        world.apply_delta(&json!({"version":1,"delta":true,"sequence":7,"actions":[
            {"kind":"set","sequence":6,"id":"1:30","fields":{"Anchored":false}},
            {"kind":"create","sequence":7,"node":{"id":"1:40","class_name":"Part","parent":"1:4",
                "properties":{"Anchored":true,"CFrame":{"position":[20,1,10],"rotation_id":2}}}}
        ]})).unwrap();
        let mut p = LocalPrediction::default();
        let parents = test_parents();
        let advance = |p: &mut LocalPrediction, view: &WorldView, t| {
            p.advance(view, &parents, "1:2", 42, 7, true, &[], t).unwrap().unwrap().position
        };
        assert_eq!(advance(&mut p, &world.view(), 1.), [10.,3.,10.]);
        for (seq, action, x) in [
            (8,json!({"kind":"create","sequence":8,"node":{"id":"1:41","class_name":"WeldConstraint","parent":"1:40",
                "properties":{"Part0Internal":{"$ref":"1:40"},"Part1Internal":{"$ref":"1:30"},
                    "CFrame0":{"position":[2,0,0],"rotation_id":2},"Enabled":false}}}),10.),
            (9,json!({"kind":"set","sequence":9,"id":"1:41","fields":{"Enabled":true}}),22.),
            (10,json!({"kind":"remove","sequence":10,"id":"1:41"}),10.),
            (11,json!({"kind":"create","sequence":11,"node":{"id":"1:42","class_name":"Weld","parent":"1:40",
                "properties":{"Part0":{"$ref":"1:40"},"Part1":{"$ref":"1:30"},
                    "C0":{"position":[4,0,0],"rotation_id":2},"C1":{"position":[0,0,0],"rotation_id":2}}}}),24.),
        ] {
            let delta = json!({"version":1,"delta":true,"sequence":seq,"actions":[action]});
            world.apply_delta(&delta).unwrap();
            p.observe_replication(&SessionRecord {
                packet_kind: 131, world_sequence: seq, world_delta: delta.into(),
                events: vec![], pings: vec![], tags: vec![], regions: vec![],
                metadata: vec![], property_changes: vec![],
            });
            assert_eq!(advance(&mut p, &world.view(), 1. + (seq - 7) as f64 * 0.001),
                [x,3.,10.], "sequence {seq}");
        }
        assert_eq!(p.collider_builds, 1);
    }

    #[test]
    fn seat_switches_chassis_when_a_mount_is_rewired_between_builds() {
        use serde_json::json;
        let mut world = head_primary_world(7, true);
        world.apply_delta(&json!({"version":1,"delta":true,"sequence":9,"actions":[
            {"kind":"set","sequence":6,"id":"1:30","fields":{"Anchored":false}},
            {"kind":"create","sequence":7,"node":{"id":"1:40","class_name":"Part","parent":"1:4",
                "properties":{"Anchored":true,"CFrame":{"position":[20,1,10],"rotation_id":2}}}},
            {"kind":"create","sequence":8,"node":{"id":"1:42","class_name":"Part","parent":"1:4",
                "properties":{"Anchored":true,"CFrame":{"position":[35,1,10],"rotation_id":2}}}},
            {"kind":"create","sequence":9,"node":{"id":"1:41","class_name":"WeldConstraint","parent":"1:40",
                "properties":{"Part0Internal":{"$ref":"1:40"},"Part1Internal":{"$ref":"1:30"},
                    "CFrame0":{"position":[2,0,0],"rotation_id":2},"Enabled":true}}}
        ]})).unwrap();
        let mut p = LocalPrediction::default();
        let parents = test_parents();
        for (seq, fields, x) in [
            (10,json!({"Enabled":true}),22.),
            (11,json!({"Part0Internal":{"$ref":"1:42"}}),37.),
            (12,json!({"Part0Internal":{"$ref":"1:30"},"Part1Internal":{"$ref":"1:42"}}),33.),
            (13,json!({"Enabled":false}),10.),
            (14,json!({"Enabled":true}),33.),
            (15,json!({"Part1":{"$ref":"1:40"}}),18.),
            (16,json!({"Part1":null}),10.),
            (17,json!({"Part1Internal":{"$ref":"1:42"}}),33.),
            (18,json!({"Part0":null}),10.),
            (19,json!({"Part0":{"$ref":"1:30"}}),33.),
            (20,json!({"Part0Internal":null}),10.),
        ] {
            world.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":"1:41","fields":fields}
            ]})).unwrap();
            let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1. + seq as f64 * 0.01)
                .unwrap().unwrap();
            assert_eq!(frame.position, [x,3.,10.], "sequence {seq}");
        }
        assert_eq!(p.collider_builds, 1);
    }

    #[test]
    fn occupied_seat_tracks_chassis_rotation_between_collision_builds() {
        let mut world = head_primary_world(7, true);
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":8,"actions":[
            {"kind":"set","sequence":6,"id":"1:30","fields":{"Anchored":false}},
            {"kind":"create","sequence":7,"node":{"id":"1:40","class_name":"Part","parent":"1:4",
                "properties":{"Anchored":true,"CFrame":{"position":[20,1,10],"rotation_id":2}}}},
            {"kind":"create","sequence":8,"node":{"id":"1:41","class_name":"WeldConstraint","parent":"1:40",
                "properties":{"Part0Internal":{"$ref":"1:40"},"Part1Internal":{"$ref":"1:30"},
                    "CFrame0":{"position":[2,0,0],"rotation_id":2},"Enabled":true}}}
        ]})).unwrap();
        let parents = test_parents();
        let mut p = LocalPrediction::default();
        let first = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.).unwrap().unwrap();
        assert_eq!(first.position, [22., 3., 10.]);
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":9,"actions":[
            {"kind":"set","sequence":9,"id":"1:40","fields":{"CFrame":{"position":[25,1,10],"rotation_id":32}}}
        ]})).unwrap();
        let turned = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.02).unwrap().unwrap();
        assert_eq!(turned.position, [25., 3., 8.]);
        assert_ne!(first.rotation, turned.rotation);
        assert_eq!(p.collider_builds, 1);
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":10,"actions":[
            {"kind":"set","sequence":10,"id":"1:41","fields":{"CFrame0":{"position":[4,0,0],"rotation_id":2}}}
        ]})).unwrap();
        let moved = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.03).unwrap().unwrap();
        assert_eq!(moved.position, [25., 3., 6.]);
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":11,"actions":[
            {"kind":"set","sequence":11,"id":"1:41","fields":{"Enabled":false}}
        ]})).unwrap();
        let detached = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.04).unwrap().unwrap();
        assert_eq!(detached.position, [10., 3., 10.]);
    }

    #[test]
    fn existing_seat_weld_survives_unrelated_weld_traffic_without_an_initial_create() {
        let world = head_primary_world(7, true);
        let mut p = LocalPrediction::default();
        let parents = test_parents();
        for tick in 0..=1 {
            if tick == 1 {
                for index in 0..80 {
                    p.note_weld(&format!("2:{index}"));
                }
            }
            let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1. + tick as f64 * 0.02)
                .unwrap().unwrap();
            assert_eq!(frame.position, [10., 3., 10.]);
            assert_eq!(p.seat_weld.as_deref(), Some("1:31"));
            assert_eq!(p.collider_memo.seat_welds.len(), 1);
        }
        assert_eq!(p.collider_builds, 1);
    }

    #[test]
    fn seat_weld_to_a_character_limb_uses_the_joint_offset_even_without_touch() {
        let mut world = head_primary_world(7, true);
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":8,"actions":[
            {"kind":"set","sequence":6,"id":"1:31","fields":{"Part1":{"$ref":"1:9"}}},
            {"kind":"set","sequence":7,"id":"1:9","fields":{"CanTouch":false}},
            {"kind":"create","sequence":8,"node":{"id":"1:33","class_name":"Motor6D","parent":"1:6",
                "properties":{"Part0":{"$ref":"1:6"},"Part1":{"$ref":"1:9"},
                "C0":{"position":[0,-1,0],"rotation_id":2},"C1":{"position":[0,0,0],"rotation_id":2}}}}
        ]})).unwrap();
        let mut parents = test_parents();
        parents.insert("Motor6D".into(), "JointInstance".into());
        let mut p = LocalPrediction::default();
        p.note_weld("1:31");
        for (seq, dy) in [(8, 1.), (9, 2.)] {
            if seq == 9 {
                world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":9,"actions":[
                    {"kind":"set","sequence":9,"id":"1:33","fields":{"C0":{"position":[0,-2,0],"rotation_id":2}}}
                ]})).unwrap();
            }
            let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], seq as f64).unwrap().unwrap();
            assert_eq!(frame.position, [10., 3. + dy, 10.]);
            assert_eq!(frame.humanoid_state, 13);
        }
        world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":10,"actions":[
            {"kind":"set","sequence":10,"id":"1:31","fields":{"Part1":{"$ref":"1:20"}}}
        ]})).unwrap();
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 10.).unwrap();
        assert!(p.seated_on.is_none());
    }

    #[test]
    fn disabled_seat_weld_releases_the_root_and_can_reattach() {
        let mut world = head_primary_world(7, true);
        let mut p = LocalPrediction::default();
        p.note_weld("1:31");
        let parents = test_parents();
        p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.).unwrap();
        assert_eq!(p.seated_on.as_deref(), Some("1:30"));
        for (sequence, enabled) in [(6, false), (7, true)] {
            world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":sequence,"actions":[
                {"kind":"set","sequence":sequence,"id":"1:31","fields":{"Enabled":enabled}}
            ]})).unwrap();
            let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[],
                1. + (sequence - 5) as f64 * 0.05).unwrap().unwrap();
            assert_eq!(p.seated_on.is_some(), enabled);
            assert_eq!(frame.humanoid_state == humanoid_motion::SEATED, enabled);
            if enabled {
                assert_eq!(frame.position, [10., 3., 10.]);
            }
        }
    }

    #[test]
    fn seat_contact_reports_immediate_entry_and_enabled_release_in_both_weld_orders() {
        for reverse in [false, true] {
            let mut world = head_primary_world(7, true);
            if reverse {
                world.apply_delta(&serde_json::json!({"version":1,"delta":true,"sequence":7,"actions":[
                    {"kind":"remove","sequence":6,"id":"1:31"},
                    {"kind":"create","sequence":7,"node":{"id":"1:32","class_name":"Weld","name":"SeatWeld","parent":"1:30",
                        "properties":{"Part0":{"$ref":"1:6"},"Part1":{"$ref":"1:30"},
                            "C0":{"position":[0,-1.5,0],"rotation_id":2},"C1":{"position":[0,0.5,0],"rotation_id":2}}}}
                ]})).unwrap();
            }
            let mut p = LocalPrediction::default();
            p.note_weld(if reverse { "1:32" } else { "1:31" });
            let parents = test_parents();
            let toggle = |sequence, enabled| serde_json::json!({
                "sequence":sequence,"kind":"SetStateEnabled","instance_id":"1:5",
                "state":"Running","state_value":8,"enabled":enabled
            });
            let frame = p.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.).unwrap().unwrap();
            assert_eq!(frame.position, [10., 3., 10.]);
            assert_eq!(frame.wire_humanoid_state(), 13);
            assert_eq!(p.state_log.back().unwrap().1, 13);
            let free = head_primary_world(7, false);
            let frame = p.advance(&free.view(), &parents, "1:2", 42, 7, true, &[toggle(1, false)], 1.02).unwrap().unwrap();
            assert_ne!(frame.humanoid_state, 8);
            assert!(p.seated_on.is_none());
            p.advance(&free.view(), &parents, "1:2", 42, 7, true, &[toggle(2, true)], 1.04).unwrap();
            assert_eq!(p.state_log.iter().map(|&(_, state, _)| state).collect::<Vec<_>>(), [13, 8]);
        }
    }

    #[test]
    fn a_seat_weld_holds_the_root_on_the_seat_and_seats_the_humanoid() {
        let world = head_primary_world(7, true);
        let mut prediction = LocalPrediction::default();
        prediction.note_weld("1:31");
        let mut frame = None;
        for step in 0..5 {
            frame = prediction
                .advance(&world.view(), &test_parents(), "1:2", 42, 7, true, &[], 1.0 + step as f64 * 0.05)
                .unwrap();
        }
        let frame = frame.expect("simulated");
        // seat (10, 1, 10) * C0 (0, 0.5, 0) * C1^-1 (0, 1.5, 0)
        assert!((frame.position[0] - 10.0).abs() < 1e-6 && (frame.position[1] - 3.0).abs() < 1e-6 && (frame.position[2] - 10.0).abs() < 1e-6,
            "{:?}", frame.position);
        assert_eq!(frame.velocity, [0.0; 3]);
        assert_eq!(frame.wire_humanoid_state(), 13);
        // The weld goes (a jump, or the server): the character stands again.
        let free = head_primary_world(7, false);
        let frame = prediction
            .advance(&free.view(), &test_parents(), "1:2", 42, 7, true, &[], 1.5)
            .unwrap()
            .expect("simulated");
        assert_ne!(frame.wire_humanoid_state(), 13);
    }

    #[test]
    fn a_move_to_given_while_seated_times_out_after_eight_seconds() {
        // A script's MoveTo while the character sits: it does not walk, and
        // MoveToFinished(false) still comes after the 8 s timeout (a script
        // waiting on it would otherwise wait forever).
        let world = head_primary_world(7, true);
        let mut prediction = LocalPrediction::default();
        prediction.note_weld("1:31");
        let walk = [serde_json::json!({"sequence":1,"kind":"MoveTo","instance_id":"1:5",
            "vector":[40,0,40],"relative_to_camera":false})];
        prediction.advance(&world.view(), &test_parents(), "1:2", 42, 7, true, &walk, 1.0).unwrap();
        let mut finished = None;
        for step in 1..200 {
            let at = 1.0 + step as f64 * 0.05;
            let frame = prediction
                .advance(&world.view(), &test_parents(), "1:2", 42, 7, true, &[], at)
                .unwrap()
                .expect("simulated");
            assert_eq!(frame.wire_humanoid_state(), 13);
            if let Some(result) = prediction.feedback().and_then(|f| f.get("move_to_result").cloned()) {
                finished = Some((at, result));
                break;
            }
        }
        let (at, result) = finished.expect("MoveToFinished");
        assert_eq!(result["reached"], false);
        assert!(at >= 9.0 - 1e-9 && at < 9.2, "{at}");
    }

    #[test]
    fn a_jump_leaves_the_seat_at_once_while_the_server_weld_is_still_there() {
        let world = head_primary_world(7, true);
        let mut prediction = LocalPrediction::default();
        prediction.note_weld("1:31");
        for step in 0..5 {
            prediction
                .advance(&world.view(), &test_parents(), "1:2", 42, 7, true, &[], 1.0 + step as f64 * 0.05)
                .unwrap();
        }
        assert_eq!(prediction.last_frame().unwrap().wire_humanoid_state(), 13);
        // Jump: the client lets go of the weld itself (the server's removal
        // comes a round trip later) and the body takes off from the seat.
        // The Humanoid sits (Sit true) when it asks: sitting does not stop a jump.
        let jump = [serde_json::json!({"sequence":1,"kind":"Jump","instance_id":"1:5",
            "jump_settings":{"JumpPower":50,"Sit":true}})];
        let frame = prediction
            .advance(&world.view(), &test_parents(), "1:2", 42, 7, true, &jump, 1.3)
            .unwrap()
            .expect("simulated");
        assert_ne!(frame.wire_humanoid_state(), 13);
        let mut top = frame.position[1];
        for step in 1..6 {
            let frame = prediction
                .advance(&world.view(), &test_parents(), "1:2", 42, 7, true, &[], 1.3 + step as f64 * 0.05)
                .unwrap()
                .expect("simulated");
            assert_ne!(frame.wire_humanoid_state(), 13);
            top = top.max(frame.position[1]);
        }
        assert!(top > 3.0 + 1.0, "rose to {top}");
    }

    #[test]
    fn vertical_force_intent_lifts_then_coasts_after_release() {
        let world = received_world(7.);
        let parents = test_parents();
        let mut pred = LocalPrediction::default();
        let lift = |sequence, accel: f64| serde_json::json!({
            "sequence":sequence,"kind":"BodyMoverVelocity","root_id":"1:6",
            "player_id":"1:2","character_id":"1:3","velocity":null,"vertical_accel":accel
        });
        pred.advance(&world.view(), &parents, "1:2", 42, 7, true, &[lift(1,396.2)], 1.).unwrap();
        let raised = pred.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.1).unwrap().unwrap();
        assert!(raised.velocity[1] > 15., "{:?}", raised.velocity);
        let coast = pred.advance(&world.view(), &parents, "1:2", 42, 7, true, &[lift(2,0.)], 1.15).unwrap().unwrap();
        assert!(coast.velocity[1] > 0. && coast.velocity[1] < raised.velocity[1]);
        assert!(coast.position[1] > raised.position[1]);
    }

    #[test]
    fn full_humanoid_states_flying_zero_gravity_and_body_mover_velocity_work() {
        let world = received_world(7.0);
        let parents = test_parents();
        let mut prediction = LocalPrediction::default();

        // Exercise SetStateEnabled & ChangeState across the full HumanoidStateType set.
        let mut seq = 0u64;
        for (val, name) in [
            (0, "FallingDown"),
            (1, "Ragdoll"),
            (2, "GettingUp"),
            (3, "Jumping"),
            (4, "Swimming"),
            (5, "Freefall"),
            (7, "Landed"),
            (10, "RunningNoPhysics"),
            (11, "StrafingNoPhysics"),
            (12, "Climbing"),
            (13, "Seated"),
            (14, "PlatformStanding"),
            (15, "Dead"),
            (18, "None"),
            (8, "Running"),
        ] {
            seq += 1;
            let enable = serde_json::json!({
                "sequence":seq,"kind":"SetStateEnabled","instance_id":"1:5",
                "state":name,"state_value":val,"enabled":true
            });
            seq += 1;
            let change = serde_json::json!({
                "sequence":seq,"kind":"ChangeState","instance_id":"1:5",
                "state":name,"state_value":val
            });
            prediction
                .advance(&world.view(), &parents, "1:2", 42, 7, true, &[enable, change], 1.0 + (seq as f64) * 0.001)
                .unwrap();
        }
        assert_eq!(prediction.report()["accepted_state_changes"], 15);
        assert_eq!(prediction.report()["rejected_intents"], 0);

        // Flying (6) suppresses gravity pull and reports Flying state feedback.
        let mut fly_pred = LocalPrediction::default();
        let fly_intents = [
            serde_json::json!({
                "sequence":1,"kind":"ChangeState","instance_id":"1:5",
                "state":"Flying","state_value":6
            }),
            serde_json::json!({
                "sequence":2,"kind":"AssemblyLinearVelocity","instance_id":"1:6",
                "root_id":"1:6","player_id":"1:2","character_id":"1:3",
                "vector":[10.0,20.0,-4.0]
            }),
        ];
        fly_pred
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &fly_intents, 1.0)
            .unwrap()
            .unwrap();
        let flying_frame = fly_pred
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.1)
            .unwrap()
            .unwrap();
        assert!((flying_frame.position[0] - 1.0).abs() < 1e-5);
        assert!((flying_frame.position[1] - 4.0).abs() < 1e-5);
        assert!((flying_frame.position[2] + 0.4).abs() < 1e-5);
        assert_eq!(flying_frame.velocity, [10.0, 20.0, -4.0]);
        assert_eq!(fly_pred.feedback().unwrap()["state"]["name"], "Flying");
        assert_eq!(fly_pred.feedback().unwrap()["state"]["value"], 6);

        // Hovering in Flying with zero velocity maintains altitude with zero gravity sag.
        let stop_vel = [serde_json::json!({
            "sequence":3,"kind":"AssemblyLinearVelocity","instance_id":"1:6",
            "root_id":"1:6","player_id":"1:2","character_id":"1:3",
            "vector":[0.0,0.0,0.0]
        })];
        let hover1 = fly_pred
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &stop_vel, 1.2)
            .unwrap()
            .unwrap();
        let hover2 = fly_pred
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.35)
            .unwrap()
            .unwrap();
        assert!((hover2.position[1] - hover1.position[1]).abs() < 1e-9);

        // Sustained BodyMoverVelocity overrides velocity & suppresses gravity until cleared (null).
        let mut mover_pred = LocalPrediction::default();
        let mover_on = [serde_json::json!({
            "sequence":1,"kind":"BodyMoverVelocity",
            "root_id":"1:6","player_id":"1:2","character_id":"1:3",
            "velocity":[12.0,30.0,0.0]
        })];
        mover_pred
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &mover_on, 1.0)
            .unwrap()
            .unwrap();
        let m1 = mover_pred
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.1)
            .unwrap()
            .unwrap();
        let m2 = mover_pred
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.2)
            .unwrap()
            .unwrap();
        assert!((m1.position[1] - 5.0).abs() < 1e-5);
        assert!((m2.position[1] - 8.0).abs() < 1e-5);
        assert_eq!(m2.velocity, [12.0, 30.0, 0.0]);

        // Changing to a horizontal line must not discard the upward velocity
        // from the previous drive. Gravity acts during subsequent steps.
        let mut partial = LocalPrediction::default();
        partial.advance(&world.view(), &parents, "1:2", 42, 7, true, &mover_on, 1.0)
            .unwrap().unwrap();
        let line = [serde_json::json!({
            "sequence":2,"kind":"BodyMoverVelocity",
            "root_id":"1:6","player_id":"1:2","character_id":"1:3",
            "velocity":[6.,0.,0.],"mover_axes":{"Line":[1.,0.,0.]}
        })];
        let start = partial.advance(&world.view(), &parents, "1:2", 42, 7, true, &line, 1.05)
            .unwrap().unwrap();
        let next = partial.advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.1)
            .unwrap().unwrap();
        assert_eq!(next.velocity[0], 6.);
        assert!(start.velocity[1] > next.velocity[1] && next.velocity[1] > 0.,
            "{:?} -> {:?}", start.velocity, next.velocity);
        assert!(mover_axes(&serde_json::json!({"mover_axes":{"Plane":[0.,0.,0.]}})).is_err());
        let release = [serde_json::json!({
            "sequence":3,"kind":"BodyMoverVelocity","root_id":"1:6",
            "player_id":"1:2","character_id":"1:3","velocity":null
        })];
        let released = partial.advance(&world.view(), &parents, "1:2", 42, 7, true, &release, 1.11)
            .unwrap().unwrap();
        assert!(released.velocity[1] > 0. && released.velocity[1] <= next.velocity[1],
            "horizontal mover release interrupted ascent: {:?}", released.velocity);

        // Clearing BodyMoverVelocity with null restores gravity pull immediately.
        let mover_off = [serde_json::json!({
            "sequence":2,"kind":"BodyMoverVelocity",
            "root_id":"1:6","player_id":"1:2","character_id":"1:3",
            "velocity":null
        })];
        mover_pred
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &mover_off, 1.22)
            .unwrap()
            .unwrap();
        let falling = mover_pred
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.32)
            .unwrap()
            .unwrap();
        assert!(falling.velocity[1] < -10.0);
        assert!(mover_pred.report()["mover_velocity"].is_null());
    }

    #[test]
    fn map_destroy_at_old_embedded_spawn_does_not_snap_character_back() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 11,
                "actions": [{
                    "sequence": 11, "kind": "create", "id": "1:8",
                    "node": {
                        "id": "1:8", "class_name": "Part", "parent": "1:4",
                        "properties": {
                            "Anchored": true, "CanCollide": true,
                            "Size": {"$vector3": [10, 3, 10]},
                            "CFrame": {"position": [0, 1.5, 0], "rotation_id": 2}
                        }
                    }
                }]
            }))
            .unwrap();
        let mut prediction = LocalPrediction::default();
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .unwrap();
        let move_right = [serde_json::json!({
            "sequence": 1, "kind": "Move", "instance_id": "1:5",
            "vector": [1.0, 0.0, 0.0], "relative_to_camera": false
        })];
        let mut last = prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &move_right, 1.0 + 1.0 / 60.0)
            .unwrap()
            .unwrap();
        for tick in 2..=60 {
            last = prediction
                .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0 + tick as f64 / 60.0)
                .unwrap()
                .unwrap();
        }
        assert!(last.position[0] > 8.0, "expected walked position > 8, got {:?}", last.position);

        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 12,
                "actions": [{"sequence": 12, "kind": "remove", "id": "1:8"}]
            }))
            .unwrap();
        let after_destroy = prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 2.3)
            .unwrap()
            .unwrap();
        assert!(
            after_destroy.position[0] > 8.0,
            "destroying map collider at old received spawn must not snap character back to spawn; got {:?}",
            after_destroy.position
        );
    }

    #[test]
    fn terrain_floor_refreshes_on_received_teleport_from_high_lobby_to_low_map() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 12,
                "actions": [
                    {
                        "sequence": 11, "kind": "create", "id": "1:10",
                        "node": {
                            "id": "1:10", "class_name": "Terrain", "parent": "1:4",
                            "properties": {"NetworkOwnerV3": 1}
                        }
                    },
                    {
                        "sequence": 12, "kind": "set", "id": "1:6",
                        "fields": {"CFrame": {"$cframe": {"position": [0.0, 100.0, 0.0]}}}
                    }
                ]
            }))
            .unwrap();
        let mut prediction = LocalPrediction::default();
        prediction.terrain_voxels_received = true;
        let lobby = prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .unwrap();
        assert!(lobby.position[1] >= 98.0, "lobby={:?}", lobby.position);

        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 13,
                "actions": [{
                    "sequence": 13, "kind": "set", "id": "1:6",
                    "fields": {"CFrame": {"$cframe": {"position": [50.0, 10.0, 0.0]}}}
                }]
            }))
            .unwrap();
        let map_frame = prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.02)
            .unwrap()
            .unwrap();
        assert!(
            map_frame.position[1] < 20.0,
            "stale lobby terrain_floor must not launch character into sky after low-Y teleport; got {:?}",
            map_frame.position
        );
    }

    #[test]
    fn teleport_bypasses_collider_throttle_and_cached_world_unpins_throttled_colliders() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        let mut prediction = LocalPrediction::default();
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.collider_builds, 1);

        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 12,
                "actions": [
                    {
                        "sequence": 11, "kind": "create", "id": "1:8",
                        "node": {
                            "id": "1:8", "class_name": "Part", "parent": "1:4",
                            "properties": {
                                "Anchored": true, "CanCollide": true,
                                "Size": {"$vector3": [20, 1, 20]},
                                "CFrame": {"position": [100, 9.5, 0], "rotation_id": 2}
                            }
                        }
                    },
                    {
                        "sequence": 12, "kind": "set", "id": "1:6",
                        "fields": {"CFrame": {"$cframe": {"position": [100.0, 12.0, 0.0]}}}
                    }
                ]
            }))
            .unwrap();
        let mut frame = prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.01)
            .unwrap()
            .unwrap();
        assert_eq!(
            prediction.collider_builds,
            2,
            "received teleport must bypass collider rebuild throttle immediately"
        );
        for tick in 1..=30 {
            frame = prediction
                .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.01 + tick as f64 / 60.0)
                .unwrap()
                .unwrap();
        }
        assert!(
            frame.position[1] >= 11.5,
            "character must land on newly spawned map floor after immediate teleport rebuild; got {:?}",
            frame.position
        );

        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 13,
                "actions": [{
                    "sequence": 13, "kind": "create", "id": "1:9",
                    "node": {
                        "id": "1:9", "class_name": "Part", "parent": "1:4",
                        "properties": {
                            "Anchored": true, "CanCollide": true,
                            "Size": {"$vector3": [10, 1, 10]},
                            "CFrame": {"position": [200, 0, 0], "rotation_id": 2}
                        }
                    }
                }]
            }))
            .unwrap();
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 2.0)
            .unwrap()
            .unwrap();
        let builds_at_2_0 = prediction.collider_builds;
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 14,
                "actions": [{
                    "sequence": 14, "kind": "create", "id": "1:10",
                    "node": {
                        "id": "1:10", "class_name": "Part", "parent": "1:4",
                        "properties": {
                            "Anchored": true, "CanCollide": true,
                            "Size": {"$vector3": [10, 1, 10]},
                            "CFrame": {"position": [220, 0, 0], "rotation_id": 2}
                        }
                    }
                }]
            }))
            .unwrap();
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 2.01)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.collider_builds, builds_at_2_0);
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 2.15)
            .unwrap()
            .unwrap();
        assert_eq!(
            prediction.collider_builds,
            builds_at_2_0 + 1,
            "CachedWorldState must not pin a time-throttled CollisionWorld after the throttle expires"
        );
    }

    #[test]
    fn stale_pivot_cannot_overwrite_newer_server_teleport_across_five_teleports() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        let mut prediction = LocalPrediction::default();
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .unwrap();

        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        for i in 1..=5u64 {
            let seq = 10 + i;
            let target_x = (i * 100) as f64;
            world
                .apply_delta(&serde_json::json!({
                    "version": 1, "delta": true, "sequence": seq,
                    "actions": [{
                        "sequence": seq, "kind": "set", "id": "1:6",
                        "fields": {"CFrame": {"$cframe": {"position": [target_x, 20.0, 0.0]}}}
                    }]
                }))
                .unwrap();
            let stale_pivot = [serde_json::json!({
                "sequence": i,
                "kind": "PivotTo",
                "instance_id": "1:3",
                "player_id": "1:2",
                "root_id": "1:6",
                "received_sequence": seq - 1,
                "cframe": {"$cframe": {"position": [-999.0, 20.0, 0.0], "rotation": identity}}
            })];
            let frame = prediction
                .advance(&world.view(), &parents, "1:2", 42, 7, true, &stale_pivot, 1.0 + i as f64)
                .unwrap()
                .unwrap();
            assert!(
                (frame.position[0] - target_x).abs() < 1e-3,
                "teleport #{i}: stale PivotTo overwrote newer server teleport; got {:?}",
                frame.position
            );
            assert_eq!(prediction.report()["rejected_intents"], i);
        }

        let fresh_pivot = [serde_json::json!({
            "sequence": 6,
            "kind": "PivotTo",
            "instance_id": "1:3",
            "player_id": "1:2",
            "root_id": "1:6",
            "received_sequence": 15,
            "cframe": {"$cframe": {"position": [525.0, 20.0, 0.0], "rotation": identity}}
        })];
        let frame = prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &fresh_pivot, 7.0)
            .unwrap()
            .unwrap();
        assert!((frame.position[0] - 525.0).abs() < 1e-3, "got {:?}", frame.position);
        assert_eq!(prediction.report()["accepted_pivots"], 1);
    }

    #[test]
    fn pivot_after_unrelated_world_delta_is_accepted() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        let mut prediction = LocalPrediction::default();
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .unwrap();

        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 100,
                "actions": [{
                    "sequence": 100, "kind": "set", "id": "1:6",
                    "fields": {"CFrame": {"$cframe": {"position": [100.0, 20.0, 0.0]}}}
                }]
            }))
            .unwrap();
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 101,
                "actions": [{
                    "sequence": 101, "kind": "set", "id": "1:7",
                    "fields": {"Name": "UnrelatedDelta"}
                }]
            }))
            .unwrap();
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let pivot = [serde_json::json!({
            "sequence": 1,
            "kind": "PivotTo",
            "instance_id": "1:3",
            "player_id": "1:2",
            "root_id": "1:6",
            "received_sequence": 100,
            "cframe": {"$cframe": {"position": [140.0, 20.0, 0.0], "rotation": identity}}
        })];
        let frame = prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &pivot, 1.05)
            .unwrap()
            .unwrap();
        assert!(
            (frame.position[0] - 140.0).abs() < 1e-3,
            "unrelated global delta 101 must not reject PivotTo stamped at teleport sequence 100; got {:?}",
            frame.position
        );
        assert_eq!(prediction.report()["accepted_pivots"], 1);
    }

    #[test]
    fn anchored_ineligible_ticks_reuse_cached_colliders_without_60hz_rebuild() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        let mut prediction = LocalPrediction::default();
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 11,
                "actions": [{
                    "sequence": 11, "kind": "set", "id": "1:6",
                    "fields": {"Anchored": true}
                }]
            }))
            .unwrap();
        assert!(prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .is_none());
        let builds_after_anchor = prediction.collider_builds;
        assert_eq!(builds_after_anchor, 1);

        for i in 1..=5u64 {
            world
                .apply_delta(&serde_json::json!({
                    "version": 1, "delta": true, "sequence": 11 + i,
                    "actions": [{
                        "sequence": 11 + i, "kind": "set", "id": "1:7",
                        "fields": {"Name": format!("Unrelated{i}")}
                    }]
                }))
                .unwrap();
            assert!(prediction
                .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0 + i as f64 * 0.016)
                .unwrap()
                .is_none());
        }
        assert_eq!(
            prediction.collider_builds, builds_after_anchor,
            "Anchored ticks at the same received pose must reuse CachedColliderSet within reuse window"
        );
    }

    fn make_session_record(packet_kind: u8, world_sequence: u64, actions: serde_json::Value) -> SessionRecord {
        SessionRecord {
            packet_kind,
            world_sequence,
            world_delta: rove_client_core::session::SessionDelta::from(serde_json::json!({
                "version": 1,
                "delta": true,
                "sequence": world_sequence,
                "actions": actions,
            })),
            events: Vec::new(),
            pings: Vec::new(),
            tags: Vec::new(),
            regions: Vec::new(),
            metadata: Vec::new(),
            property_changes: Vec::new(),
        }
    }

    #[test]
    fn reliable_cframe_followed_by_isr_in_same_tick_preserves_reliable_marker() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 13,
                "actions": [
                    {"sequence": 11, "kind": "set", "id": "1:4", "fields": {"AuthorityMode": 0}},
                    {
                        "sequence": 12, "kind": "create", "id": "1:10",
                        "node": {
                            "id": "1:10", "class_name": "Terrain", "parent": "1:4",
                            "properties": {"NetworkOwnerV3": 1}
                        }
                    },
                    {
                        "sequence": 13, "kind": "set", "id": "1:6",
                        "fields": {"CFrame": {"$cframe": {"position": [0.0, 100.0, 0.0]}}}
                    }
                ]
            }))
            .unwrap();
        let mut prediction = LocalPrediction::default();
        prediction.terrain_voxels_received = true;
        prediction.input_target = Some((100, 1));
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.collider_builds, 1);
        assert_eq!(prediction.terrain_floor.as_ref().map(|(_, _, y, _)| *y), Some(96.5));

        let reliable_actions = serde_json::json!([{
            "sequence": 14, "kind": "set", "id": "1:6",
            "fields": {"CFrame": {"$cframe": {"position": [60.0, 12.0, 0.0]}}}
        }]);
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 14,
                "actions": reliable_actions
            }))
            .unwrap();
        prediction.observe_replication(&make_session_record(131, 14, reliable_actions));
        assert!(prediction.received_reliable_pose);

        // A valid ID_ISR ReplicationPV at the old Lobby arriving in the same tick
        // after a reliable CFrame teleport while ISR is quiet must not discard the
        // reliable CFrame teleport or leak stale decoded_velocities into ServerPose.
        let isr_actions = serde_json::json!([{
            "sequence": 15, "kind": "set", "id": "1:6",
            "fields": {"ReplicationPV": {
                "$cframe": {"position": [0.0, 100.0, 0.0]},
                "decoded_velocities": [[0.0, -5000.0, 0.0]]
            }}
        }]);
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 15,
                "actions": isr_actions
            }))
            .unwrap();
        prediction.isr_step = Some(100);
        prediction.observe_replication(&make_session_record(161, 15, isr_actions));
        assert!(prediction.received_reliable_pose);

        prediction.input_target = Some((104, 2));
        let frame = prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.016)
            .unwrap()
            .unwrap();
        assert!(!prediction.received_reliable_pose);
        assert!(
            (frame.position[0] - 60.0).abs() < 1e-3 && frame.position[1] < 20.0,
            "reliable CFrame teleport should win over same-tick stale ISR while ISR is quiet; got {:?}",
            frame.position
        );
        assert!(
            frame.velocity[1].abs() < 50.0,
            "reliable CFrame rescue must not inherit stale ReplicationPV decoded_velocities; got {:?}",
            frame.velocity
        );
        assert_eq!(prediction.collider_builds, 2);
        assert_eq!(prediction.terrain_floor.as_ref().map(|(_, _, y, _)| *y), Some(8.5));
    }

    #[test]
    fn unconfirmed_server_authority_isr_outlier_does_not_overwrite_terrain_floor_or_rebuild_colliders() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 13,
                "actions": [
                    {"sequence": 11, "kind": "set", "id": "1:4", "fields": {"AuthorityMode": 0}},
                    {
                        "sequence": 12, "kind": "create", "id": "1:10",
                        "node": {
                            "id": "1:10", "class_name": "Terrain", "parent": "1:4",
                            "properties": {"NetworkOwnerV3": 1}
                        }
                    },
                    {
                        "sequence": 13, "kind": "set", "id": "1:6",
                        "fields": {"CFrame": {"$cframe": {"position": [0.0, 10.0, 0.0]}}}
                    }
                ]
            }))
            .unwrap();
        let mut prediction = LocalPrediction::default();
        prediction.terrain_voxels_received = true;
        prediction.input_target = Some((100, 1));
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.collider_builds, 1);
        assert_eq!(prediction.terrain_floor.as_ref().map(|(_, _, y, _)| *y), Some(6.5));

        let outlier_actions = serde_json::json!([{
            "sequence": 14, "kind": "set", "id": "1:6",
            "fields": {"ReplicationPV": {"$cframe": {"position": [0.0, 200.0, 0.0]}}}
        }]);
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 14,
                "actions": outlier_actions
            }))
            .unwrap();
        prediction.isr_step = Some(100);
        prediction.observe_replication(&make_session_record(161, 14, outlier_actions));
        prediction.input_target = Some((104, 2));
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.016)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.collider_builds, 1);
        assert_eq!(prediction.terrain_floor.as_ref().map(|(_, _, y, _)| *y), Some(6.5));

        // 4 confirming ISR poses at a new destination adopt the teleport, refresh
        // terrain_floor, and rebuild colliders before simulation on the confirmation tick.
        let mut seq = 14u64;
        let mut target_step = 104u32;
        for i in 0..4u32 {
            seq += 1;
            let actions = serde_json::json!([{
                "sequence": seq, "kind": "set", "id": "1:6",
                "fields": {"ReplicationPV": {"$cframe": {"position": [120.0, 40.0, 0.0]}}}
            }]);
            world
                .apply_delta(&serde_json::json!({
                    "version": 1, "delta": true, "sequence": seq,
                    "actions": actions
                }))
                .unwrap();
            prediction.isr_step = Some(target_step);
            prediction.observe_replication(&make_session_record(161, seq, actions));
            target_step = target_step.wrapping_add(4);
            prediction.input_target = Some((target_step, u64::from(i) + 3));
            prediction
                .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.032 + f64::from(i) * 0.016)
                .unwrap()
                .unwrap();
        }
        assert_eq!(prediction.terrain_floor.as_ref().map(|(_, _, y, _)| *y), Some(36.5));
        assert_eq!(prediction.collider_builds, 2);
        assert!(prediction.cached_colliders.is_some());

        target_step = target_step.wrapping_add(4);
        prediction.input_target = Some((target_step, 7));
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.12)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.collider_builds, 2);
        assert_eq!(prediction.terrain_floor.as_ref().map(|(_, _, y, _)| *y), Some(36.5));
    }

    #[test]
    fn anchored_toggle_refreshes_terrain_floor_and_non_cframe_replication_does_not_mark_reliable() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 13,
                "actions": [
                    {"sequence": 11, "kind": "set", "id": "1:4", "fields": {"AuthorityMode": 0}},
                    {
                        "sequence": 12, "kind": "create", "id": "1:10",
                        "node": {
                            "id": "1:10", "class_name": "Terrain", "parent": "1:4",
                            "properties": {"NetworkOwnerV3": 1}
                        }
                    },
                    {
                        "sequence": 13, "kind": "set", "id": "1:6",
                        "fields": {"CFrame": {"$cframe": {"position": [0.0, 100.0, 0.0]}}}
                    }
                ]
            }))
            .unwrap();
        let mut prediction = LocalPrediction::default();
        prediction.terrain_voxels_received = true;
        prediction.input_target = Some((100, 1));
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.terrain_floor.as_ref().map(|(_, _, y, _)| *y), Some(96.5));

        let pv_only_131 = serde_json::json!([{
            "sequence": 14, "kind": "set", "id": "1:6",
            "fields": {"ReplicationPV": {"$cframe": {"position": [0.0, 100.0, 0.0]}}}
        }]);
        prediction.observe_replication(&make_session_record(131, 14, pv_only_131));
        assert!(!prediction.received_reliable_pose);
        let rm_131 = serde_json::json!([{"sequence": 15, "kind": "remove", "id": "1:6"}]);
        prediction.observe_replication(&make_session_record(131, 15, rm_131));
        assert!(!prediction.received_reliable_pose);

        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 17,
                "actions": [
                    {"sequence": 16, "kind": "set", "id": "1:6", "fields": {"Anchored": true}},
                    {"sequence": 17, "kind": "set", "id": "1:6", "fields": {"CFrame": {"$cframe": {"position": [0.0, 10.0, 0.0]}}}}
                ]
            }))
            .unwrap();
        assert!(prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.02)
            .unwrap()
            .is_none());
        assert_eq!(prediction.cached_world.as_ref().unwrap().received_pose_revision, 0);

        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 18,
                "actions": [{"sequence": 18, "kind": "set", "id": "1:6", "fields": {"Anchored": false}}]
            }))
            .unwrap();
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.04)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.terrain_floor.as_ref().map(|(_, _, y, _)| *y), Some(6.5));
        assert_eq!(prediction.cached_world.as_ref().unwrap().received_pose_revision, 0);
    }

    #[test]
    fn confirmed_high_to_low_isr_teleport_refreshes_floor_and_colliders_before_simulation() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 13,
                "actions": [
                    {"sequence": 11, "kind": "set", "id": "1:4", "fields": {"AuthorityMode": 0}},
                    {
                        "sequence": 12, "kind": "create", "id": "1:10",
                        "node": {
                            "id": "1:10", "class_name": "Terrain", "parent": "1:4",
                            "properties": {"NetworkOwnerV3": 1}
                        }
                    },
                    {
                        "sequence": 13, "kind": "set", "id": "1:6",
                        "fields": {"CFrame": {"$cframe": {"position": [0.0, 100.0, 0.0]}}}
                    }
                ]
            }))
            .unwrap();
        let mut prediction = LocalPrediction::default();
        prediction.terrain_voxels_received = true;
        prediction.input_target = Some((100, 1));
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.collider_builds, 1);
        assert_eq!(prediction.terrain_floor.as_ref().map(|(_, _, y, _)| *y), Some(96.5));

        let mut seq = 13u64;
        let mut target_step = 100u32;
        let mut tick = 1u64;
        let mut last_frame = None;
        for i in 0..4u32 {
            seq += 1;
            let actions = serde_json::json!([{
                "sequence": seq, "kind": "set", "id": "1:6",
                "fields": {"ReplicationPV": {"$cframe": {"position": [200.0, 10.0, 0.0]}}}
            }]);
            world
                .apply_delta(&serde_json::json!({
                    "version": 1, "delta": true, "sequence": seq,
                    "actions": actions
                }))
                .unwrap();
            prediction.isr_step = Some(target_step);
            prediction.observe_replication(&make_session_record(161, seq, actions));
            target_step = target_step.wrapping_add(4);
            tick += 1;
            prediction.input_target = Some((target_step, tick));
            last_frame = prediction
                .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.016 + f64::from(i) * 0.016)
                .unwrap();
        }
        let frame = last_frame.unwrap();
        assert!(
            frame.position[1] < 20.0,
            "high->low confirmed ISR teleport must not step against stale y=96.5 terrain_floor on confirmation tick; got {:?}",
            frame.position
        );
        assert_eq!(prediction.terrain_floor.as_ref().map(|(_, _, y, _)| *y), Some(6.5));
        assert_eq!(prediction.collider_builds, 2);
    }

    #[test]
    fn ignored_reliable_cframe_during_active_isr_does_not_overwrite_terrain_floor_or_rebuild_colliders() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 13,
                "actions": [
                    {"sequence": 11, "kind": "set", "id": "1:4", "fields": {"AuthorityMode": 0}},
                    {
                        "sequence": 12, "kind": "create", "id": "1:10",
                        "node": {
                            "id": "1:10", "class_name": "Terrain", "parent": "1:4",
                            "properties": {"NetworkOwnerV3": 1}
                        }
                    },
                    {
                        "sequence": 13, "kind": "set", "id": "1:6",
                        "fields": {"CFrame": {"$cframe": {"position": [0.0, 10.0, 0.0]}}}
                    }
                ]
            }))
            .unwrap();
        let mut prediction = LocalPrediction::default();
        prediction.terrain_voxels_received = true;
        prediction.input_target = Some((100, 1));
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.collider_builds, 1);
        assert_eq!(prediction.terrain_floor.as_ref().map(|(_, _, y, _)| *y), Some(6.5));

        // Establish active ISR flow at y = 10.0 so ticks_since_isr < 30.
        let isr_actions = serde_json::json!([{
            "sequence": 14, "kind": "set", "id": "1:6",
            "fields": {"ReplicationPV": {"$cframe": {"position": [0.0, 10.0, 0.0]}}}
        }]);
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 14,
                "actions": isr_actions
            }))
            .unwrap();
        prediction.isr_step = Some(100);
        prediction.observe_replication(&make_session_record(161, 14, isr_actions));
        prediction.input_target = Some((104, 2));
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.016)
            .unwrap()
            .unwrap();

        // A reliable 131 CFrame at y = 100.0 while ISR is actively flowing is ignored by Rewind
        // and must NOT speculatively overwrite terrain_floor or rebuild colliders.
        let ignored_cframe = serde_json::json!([{
            "sequence": 15, "kind": "set", "id": "1:6",
            "fields": {"CFrame": {"$cframe": {"position": [0.0, 100.0, 0.0]}}}
        }]);
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 15,
                "actions": ignored_cframe
            }))
            .unwrap();
        prediction.observe_replication(&make_session_record(131, 15, ignored_cframe));
        prediction.input_target = Some((108, 3));
        let frame = prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.032)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.terrain_floor.as_ref().map(|(_, _, y, _)| *y), Some(6.5));
        assert_eq!(prediction.collider_builds, 1);
        assert!(
            frame.position[1] < 20.0,
            "ignored 131 CFrame during active ISR must keep character near y=10; got {:?}",
            frame.position
        );
    }

    #[test]
    fn early_startup_teleport_without_input_target_and_first_step_none_refresh_terrain_floor() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 13,
                "actions": [
                    {"sequence": 11, "kind": "set", "id": "1:4", "fields": {"AuthorityMode": 0}},
                    {
                        "sequence": 12, "kind": "create", "id": "1:10",
                        "node": {
                            "id": "1:10", "class_name": "Terrain", "parent": "1:4",
                            "properties": {"NetworkOwnerV3": 1}
                        }
                    },
                    {
                        "sequence": 13, "kind": "set", "id": "1:6",
                        "fields": {"CFrame": {"$cframe": {"position": [0.0, 100.0, 0.0]}}}
                    }
                ]
            }))
            .unwrap();
        let mut prediction = LocalPrediction::default();
        prediction.terrain_voxels_received = true;
        // Tick 1 with input_target == None spawns at High Lobby (y=100).
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.collider_builds, 1);
        assert_eq!(prediction.terrain_floor.as_ref().map(|(_, _, y, _)| *y), Some(96.5));

        // Tick 2: still input_target == None, reliable teleport arrives for Low Map (y=10).
        let map_tp = serde_json::json!([{
            "sequence": 14, "kind": "set", "id": "1:6",
            "fields": {"CFrame": {"$cframe": {"position": [40.0, 10.0, 0.0]}}}
        }]);
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 14,
                "actions": map_tp
            }))
            .unwrap();
        prediction.observe_replication(&make_session_record(131, 14, map_tp));
        let frame = prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.016)
            .unwrap()
            .unwrap();
        assert!((frame.position[1] - 10.0).abs() < 1e-3);
        assert_eq!(prediction.collider_builds, 2);
        assert_eq!(prediction.terrain_floor.as_ref().map(|(_, _, y, _)| *y), Some(6.5));

        // Tick 3: first tick where input_target transitions from None -> Some(...) concurrently
        // with another teleport back up to y=50 must trigger on_teleport inside Rewind::advance.
        let high_tp = serde_json::json!([{
            "sequence": 15, "kind": "set", "id": "1:6",
            "fields": {"CFrame": {"$cframe": {"position": [80.0, 50.0, 0.0]}}}
        }]);
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 15,
                "actions": high_tp
            }))
            .unwrap();
        prediction.observe_replication(&make_session_record(131, 15, high_tp));
        prediction.input_target = Some((100, 1));
        let frame3 = prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.032)
            .unwrap()
            .unwrap();
        assert!((frame3.position[1] - 50.0).abs() < 1e-3);
        assert_eq!(prediction.collider_builds, 3);
        assert_eq!(prediction.terrain_floor.as_ref().map(|(_, _, y, _)| *y), Some(46.5));
    }

    #[test]
    fn early_startup_unstepped_isr_jitter_avoids_collider_rebuild_and_transition_short_teleport_rebuilds() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 13,
                "actions": [
                    {"sequence": 11, "kind": "set", "id": "1:4", "fields": {"AuthorityMode": 0}},
                    {
                        "sequence": 12, "kind": "create", "id": "1:10",
                        "node": {
                            "id": "1:10", "class_name": "Terrain", "parent": "1:4",
                            "properties": {"NetworkOwnerV3": 1}
                        }
                    },
                    {
                        "sequence": 13, "kind": "set", "id": "1:6",
                        "fields": {"CFrame": {"$cframe": {"position": [0.0, 100.0, 0.0]}}}
                    }
                ]
            }))
            .unwrap();
        let mut prediction = LocalPrediction::default();
        prediction.terrain_voxels_received = true;
        // Tick 1 with input_target == None spawns at y=100.
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.collider_builds, 1);
        assert_eq!(prediction.terrain_floor.as_ref().map(|(_, _, y, _)| *y), Some(96.5));

        // Three un-stepped 161 ISR packets (isr_step == None, small jitter) must NOT trigger
        // on_teleport or rebuild colliders on every tick.
        for i in 1..=3u64 {
            let seq = 13 + i;
            let actions = serde_json::json!([{
                "sequence": seq, "kind": "set", "id": "1:6",
                "fields": {"ReplicationPV": {"$cframe": {"position": [0.05 * i as f64, 100.0, 0.0]}}}
            }]);
            world
                .apply_delta(&serde_json::json!({
                    "version": 1, "delta": true, "sequence": seq,
                    "actions": actions
                }))
                .unwrap();
            prediction.isr_step = None;
            prediction.observe_replication(&make_session_record(161, seq, actions));
            prediction
                .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0 + 0.016 * i as f64)
                .unwrap()
                .unwrap();
            assert_eq!(prediction.collider_builds, 1);
        }

        // Next tick: input_target transitions None -> Some concurrently with a short (3.0-stud)
        // reliable 131 CFrame teleport; must trigger on_teleport and refresh terrain_floor.
        let short_tp = serde_json::json!([{
            "sequence": 17, "kind": "set", "id": "1:6",
            "fields": {"CFrame": {"$cframe": {"position": [3.0, 100.0, 0.0]}}}
        }]);
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 17,
                "actions": short_tp
            }))
            .unwrap();
        prediction.observe_replication(&make_session_record(131, 17, short_tp));
        prediction.input_target = Some((100, 1));
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.064)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.collider_builds, 2);
        assert_eq!(
            prediction.terrain_floor.as_ref().map(|(_, _, _, origin)| *origin),
            Some([3.0, 100.0, 0.0])
        );
    }

    #[test]
    fn input_target_none_rejects_excessive_server_velocity() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 13,
                "actions": [
                    {"sequence": 11, "kind": "set", "id": "1:4", "fields": {"AuthorityMode": 0}},
                    {
                        "sequence": 13, "kind": "set", "id": "1:6",
                        "fields": {"CFrame": {"$cframe": {"position": [0.0, 10.0, 0.0]}}}
                    }
                ]
            }))
            .unwrap();
        let mut prediction = LocalPrediction::default();
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .unwrap();

        let bad_isr = serde_json::json!([{
            "sequence": 14, "kind": "set", "id": "1:6",
            "fields": {
                "ReplicationPV": {
                    "$cframe": {"position": [100.0, 100.0, 0.0]},
                    "decoded_velocities": [[0.0, -5000.0, 0.0]]
                },
                "AssemblyLinearVelocity": {"$vector3": [0.0, -5000.0, 0.0]}
            }
        }]);
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 14,
                "actions": bad_isr
            }))
            .unwrap();
        prediction.isr_step = None;
        prediction.observe_replication(&make_session_record(161, 14, bad_isr));
        let frame = prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.016)
            .unwrap()
            .unwrap();
        assert!((frame.position[0]).abs() < 1e-3);
        assert!((frame.position[1] - 10.0).abs() < 1e-3);
        assert_eq!(prediction.rewind.report()["rejected_poses"], 1);
    }

    #[test]
    fn same_batch_fresh_pivot_then_stale_pivot_applies_fresh_and_rejects_only_stale() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        let mut prediction = LocalPrediction::default();
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .unwrap();

        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 15,
                "actions": [{
                    "sequence": 15, "kind": "set", "id": "1:6",
                    "fields": {"CFrame": {"$cframe": {"position": [100.0, 20.0, 0.0]}}}
                }]
            }))
            .unwrap();

        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let batch = [
            serde_json::json!({
                "sequence": 1,
                "kind": "PivotTo",
                "instance_id": "1:3",
                "player_id": "1:2",
                "root_id": "1:6",
                "received_sequence": 15,
                "cframe": {"$cframe": {"position": [250.0, 20.0, 0.0], "rotation": identity}}
            }),
            serde_json::json!({
                "sequence": 2,
                "kind": "PivotTo",
                "instance_id": "1:3",
                "player_id": "1:2",
                "root_id": "1:6",
                "received_sequence": 14,
                "cframe": {"$cframe": {"position": [-999.0, 20.0, 0.0], "rotation": identity}}
            }),
        ];
        let frame = prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &batch, 1.05)
            .unwrap()
            .unwrap();
        assert!(
            (frame.position[0] - 250.0).abs() < 1e-3,
            "fresh PivotTo must apply even when followed by a stale PivotTo in the same batch; got {:?}",
            frame.position
        );
        assert_eq!(prediction.report()["accepted_pivots"], 1);
        assert_eq!(prediction.report()["rejected_intents"], 1);
    }

    #[test]
    fn rebind_resets_received_pose_revision_so_new_character_pivot_is_accepted() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        let mut prediction = LocalPrediction::default();
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .unwrap();

        let respawn_actions = serde_json::json!([
            {
                "sequence": 52, "kind": "create", "id": "1:20",
                "node": {"id": "1:20", "class_name": "Model", "parent": "1:4", "properties": {"PrimaryPart": {"$ref": "1:22"}}}
            },
            {
                "sequence": 53, "kind": "create", "id": "1:21",
                "node": {"id": "1:21", "class_name": "Humanoid", "parent": "1:20", "properties": {"WalkSpeed": 16.0}}
            },
            {
                "sequence": 54, "kind": "create", "id": "1:22",
                "node": {
                    "id": "1:22", "class_name": "Part", "name": "HumanoidRootPart", "parent": "1:20",
                    "properties": {
                        "CFrame": {"$cframe": {"position": [10.0, 20.0, 0.0]}},
                        "Size": {"$vector3": [2.0, 4.0, 2.0]},
                        "Anchored": false,
                        "NetworkOwnerV3": 7,
                        "AssemblyRootPart": {"$ref": "1:22"}
                    }
                }
            },
            {"sequence": 55, "kind": "set", "id": "1:2", "fields": {"Character": {"$ref": "1:20"}}}
        ]);
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 55,
                "actions": respawn_actions
            }))
            .unwrap();
        prediction.observe_replication(&make_session_record(131, 55, respawn_actions));

        let old_root_remove = serde_json::json!([
            {"sequence": 56, "kind": "remove", "id": "1:6"}
        ]);
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 56,
                "actions": old_root_remove
            }))
            .unwrap();
        prediction.observe_replication(&make_session_record(131, 56, old_root_remove));
        assert_eq!(prediction.received_pose_revision, 56);

        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let pivot = [serde_json::json!({
            "sequence": 1,
            "kind": "PivotTo",
            "instance_id": "1:20",
            "player_id": "1:2",
            "root_id": "1:22",
            "received_sequence": 55,
            "cframe": {"$cframe": {"position": [80.0, 20.0, 0.0], "rotation": identity}}
        })];
        let frame = prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &pivot, 1.05)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.received_pose_revision, 0);
        assert_eq!(prediction.received_velocity_revision, 0);
        assert!(
            (frame.position[0] - 80.0).abs() < 1e-3,
            "rebind must clear old root1 pose revision so char2 PivotTo at seq 55 is accepted; got {:?}",
            frame.position
        );
        assert_eq!(prediction.report()["accepted_pivots"], 1);
        assert_eq!(prediction.report()["rejected_intents"], 0);
    }

    #[test]
    fn server_authority_routine_isr_does_not_reject_script_pivot_to() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 11,
                "actions": [
                    {"sequence": 11, "kind": "set", "id": "1:4", "fields": {"AuthorityMode": 0}}
                ]
            }))
            .unwrap();
        let mut prediction = LocalPrediction::default();
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .unwrap();

        // A routine 161 ReplicationPV packet commits at sequence 20 after a
        // script observed the world at sequence 11 and queued PivotTo.
        let isr_actions = serde_json::json!([{
            "sequence": 20, "kind": "set", "id": "1:6",
            "fields": {
                "ReplicationPV": {
                    "position": [0.1, 10.0, 0.0],
                    "velocity": [0.0, 0.0, 0.0],
                    "orientation": [0.0, 0.0, 0.0, 1.0]
                }
            }
        }]);
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 20,
                "actions": isr_actions
            }))
            .unwrap();
        prediction.observe_replication(&make_session_record(161, 20, isr_actions));

        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let pivot = [serde_json::json!({
            "sequence": 1,
            "kind": "PivotTo",
            "instance_id": "1:3",
            "player_id": "1:2",
            "root_id": "1:6",
            "received_sequence": 11,
            "cframe": {"$cframe": {"position": [80.0, 20.0, 0.0], "rotation": identity}}
        })];
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &pivot, 1.016)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.report()["accepted_pivots"], 1);
        assert_eq!(prediction.report()["rejected_intents"], 0);
    }

    #[test]
    fn world_cache_invalidates_on_terrain_arrival_and_eligibility_bounce() {
        let mut world = received_world(7.0);
        let parents = test_parents();
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 12,
                "actions": [
                    {"sequence": 11, "kind": "set", "id": "1:4", "fields": {"AuthorityMode": 0}},
                    {"sequence": 12, "kind": "set", "id": "1:6", "fields": {"CFrame": {"$cframe": {"position": [0.0, 100.0, 0.0]}}}}
                ]
            }))
            .unwrap();
        let mut prediction = LocalPrediction::default();
        prediction.input_target = Some((100, 1));
        // Tick 1: cached_world populated before terrain voxels arrive.
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.0)
            .unwrap()
            .unwrap();
        assert!(prediction.terrain_floor.is_none());

        // Cluster packet arrives without advancing world_sequence: world_cache_hit must miss
        // and build terrain_floor at 100.0 - 3.5 = 96.5.
        prediction.terrain_voxels_received = true;
        prediction.input_target = Some((101, 2));
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.016)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.terrain_floor.as_ref().map(|(_, _, top, _)| *top), Some(96.5));

        // Teleport to y=10 while streaming_region_confirmed temporarily drops false -> true
        // at the same world_sequence: terrain_floor must refresh to 10.0 - 3.5 = 6.5.
        let teleport_actions = serde_json::json!([{
            "sequence": 13, "kind": "set", "id": "1:6",
            "fields": {
                "CFrame": {"$cframe": {"position": [0.0, 10.0, 0.0]}}
            }
        }]);
        world
            .apply_delta(&serde_json::json!({
                "version": 1, "delta": true, "sequence": 13,
                "actions": teleport_actions
            }))
            .unwrap();
        prediction.input_target = Some((102, 3));
        assert!(prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, false, &[], 1.032)
            .unwrap()
            .is_none());
        prediction.input_target = Some((103, 4));
        prediction
            .advance(&world.view(), &parents, "1:2", 42, 7, true, &[], 1.048)
            .unwrap()
            .unwrap();
        assert_eq!(prediction.terrain_floor.as_ref().map(|(_, _, top, _)| *top), Some(6.5));
    }
}
