//! Own-character prediction in `Workspace.AuthorityMode = Server` places.
//!
//! The server simulates every character from the input frames its players
//! send (`input_sender`): a frame stamped for server step S applies from step
//! S until the next frame. A Roblox client does not wait for the result. It
//! predicts its character from the same inputs, keeps the inputs and the
//! predicted states by step, and on each authoritative pose for step N
//! "resets to the server's authoritative state and resimulates" from N with
//! the inputs it buffered for the steps after N (Roblox, Server Authority).
//!
//! [`Rewind`] does that with Rove's character simulation
//! (`LivePhysicsSimulator::step_once`, one 240 Hz step per server step):
//! - the predicted present is the step the newest input frame is stamped for
//!   (server step estimate + the send lead), so a key press moves the local
//!   character at once, a round trip before the server's pose shows it;
//! - inputs are keyed by the step the send loop actually stamped them with
//!   ([`Rewind::restamp`]), the same step the server applies them at;
//! - a server pose (ISR packet timestamp = server step) is compared with the
//!   predicted state at that step; past a small tolerance the state is reset
//!   to the server's and the buffered steps are replayed;
//! - vertical state follows the server: its pose and velocity are taken as
//!   they come, and where the server stood the character on the ground, that
//!   height stays a floor for the prediction (Rove's colliders are axis
//!   aligned boxes and miss or misplace many surfaces), so a collider gap
//!   cannot make the prediction fall while the server walks on;
//! - the corrected pose is what scripts read; the visible change of a small
//!   correction is spread over a few frames ([`Rewind::visual_offset`]).
use std::collections::VecDeque;

use super::{LivePhysicsError, LivePhysicsSimulator};

/// Predicted states kept: 3 s of 240 Hz steps, longer than any round trip
/// plus send lead the input sender uses (at most 120 steps).
const HISTORY_STEPS: usize = 720;
const MAX_INPUTS: usize = 512;
/// The most steps simulated in one tick; a larger gap (a stalled loop)
/// moves the predicted step forward without simulating the missed steps.
const MAX_CATCH_UP: u32 = 120;
/// A server pose this close to the prediction for its step is a match.
pub(super) const POSITION_TOLERANCE: f64 = 0.15;
/// A larger difference in vertical speed is a mismatch (a jump or a landing
/// the prediction did not have).
const VERTICAL_SPEED_TOLERANCE: f64 = 4.0;
/// Corrections larger than this are shown at once (a teleport, a respawn).
const SMOOTH_LIMIT: f64 = 6.0;
/// Time constant of the visual correction.
const SMOOTH_SECONDS: f64 = 0.05;
/// Vertical speed under which two server poses at the same height are a
/// character standing on the ground (at a jump's apex the speed changes by
/// gravity * 4 steps, over 3 studs/s, between two poses).
const GROUND_SPEED: f64 = 1.0;
const GROUND_HEIGHT: f64 = 0.05;
/// A pose this close to the floor and slower than this vertically is on it.
const FLOOR_SNAP: f64 = 0.2;
const SETTLE_SPEED: f64 = 4.0;
/// Steps around a pose's step searched for the predicted state it matches:
/// live ISR labels were off by whole simulation ticks (4 steps), up to 4.
const MATCH_WINDOW: usize = 16;
/// Farther from the prediction than this, a pose needs confirmation.
pub(crate) const SUSPECT_DISTANCE: f64 = 6.0;
/// Poses in a row, each consistent with the last, that confirm a jump.
const CONFIRMATIONS: usize = 4;
/// Speed (studs/s) that consecutive confirming poses may imply.
const CONFIRM_SPEED: f64 = 150.0;
/// Faster than this (studs/s) a pose is not a character's.
const MAX_SERVER_SPEED: f64 = 2000.0;
/// Steps an input must have been held before the server's response to it
/// counts as steady (walking starts within a few steps).
const BLOCK_STEADY_STEPS: i32 = 24;
/// Ticks without an ISR pose after which a pose from ordinary replication
/// is used (0.5 s at 60 Hz).
const ISR_QUIET_TICKS: u32 = 30;

fn ahead(a: u32, b: u32) -> i32 {
    a.wrapping_sub(b) as i32
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct StepInput {
    /// World-space move direction (the Humanoid:Move the ControlModule makes
    /// from MoveAction and the camera).
    pub direction: [f64; 3],
    /// Jump speed while the input asks for a jump.
    pub jump: Option<f64>,
}

#[derive(Clone, Debug)]
struct Predicted {
    consumed_jump: Option<u64>,
    motion_state: u8,
    real_support: bool,
    grip: Option<[f64; 2]>,
    sliding: bool,
    reactions: Option<Box<[crate::rust_host::frame_phases::local_physics::ReactionState]>>,
    step: u32,
    motor_rate: [f64; 3],
    motor_elapsed: f64,
    body: rove_client_core::physics::BodyState,
    rotation: [f64; 9],
    /// Ground contact velocity or airborne launch drift, excluding steering.
    transport: [f32; 2],
    exit_base: [f32; 2],
}

#[derive(Debug)]
pub(super) struct SeatLaunch {
    pub position: [f64; 3],
    pub rotation: [f64; 9],
    pub velocity: [f64; 3],
    pub speed: f64,
}

/// An authoritative pose of the own character from the server.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ServerPose {
    /// The server step it is for (the ISR packet timestamp); None for a pose
    /// from ordinary replication (a teleport or spawn), applied at once.
    pub step: Option<u32>,
    pub center: [f64; 3],
    pub velocity: [f64; 3],
    pub rotation: Option<[f64; 9]>,
}

#[derive(Debug)]
struct RecordedInput {
    step: u32,
    tick: u64,
    input: StepInput,
    stamped: bool,
    launch: Option<Box<SeatLaunch>>,
    goal: Option<WalkGoal>,
}

#[derive(Clone, Copy, Debug)]
struct WalkGoal {
    position: [f64; 3],
    last_step: u32,
}

impl RecordedInput {
    fn at(&self, step: u32) -> StepInput {
        if self.goal.is_some_and(|goal| ahead(step, goal.last_step) > 0) {
            StepInput { direction: [0.; 3], ..self.input }
        } else {
            self.input
        }
    }
}

impl ServerPose {
    pub(crate) fn is_valid(&self) -> bool {
        self.center
            .iter()
            .chain(self.velocity.iter())
            .all(|v| v.is_finite())
            && self.velocity.iter().all(|v| v.abs() <= MAX_SERVER_SPEED)
    }
}

type Mover = Option<([f64; 3], crate::humanoid_motion::MoverAxes, Option<crate::humanoid_motion::MoverLimit>)>;

fn current_mover(simulator: &LivePhysicsSimulator) -> Mover {
    simulator.mover_velocity.map(|v| (v, simulator.mover_axes, simulator.mover_max_accel))
}

fn restore_mover(simulator: &mut LivePhysicsSimulator, mover: Mover) {
    // A rewind restores the command, not a new velocity write. Leave the
    // corrected body's unconstrained components and launch drift intact.
    simulator.mover_velocity = mover.map(|(v, _, _)| v);
    simulator.mover_axes = mover.map(|(_, axes, _)| axes).unwrap_or_default();
    simulator.mover_max_accel = mover.and_then(|(_, _, limit)| limit);
}

// Settings are sampled on simulation boundaries, not when an input packet
// is stamped. Restoring them must not repeat one-time ChangeState effects.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Controller {
    facing: super::prediction_facing::Facing,
    half_size: [f64; 3],
    leg_height: f64,
    walk_speed: f64,
    gravity: f64,
    max_slope_angle: f64,
    state_enabled: u32,
    active_state: Option<u8>,
    free_motion: bool,
    flying: bool,
}

impl Controller {
    fn read(sim: &LivePhysicsSimulator) -> Self {
        Self {
            facing: sim.facing, walk_speed: sim.walk_speed, gravity: sim.stepper.gravity,
            half_size: sim.state.half_size, leg_height: sim.leg_height,
            max_slope_angle: sim.max_slope_angle, state_enabled: sim.motion.state_enabled,
            active_state: sim.active_state, free_motion: sim.free_motion, flying: sim.flying,
        }
    }

    fn restore(self, sim: &mut LivePhysicsSimulator) {
        sim.facing = self.facing;
        sim.state.half_size = self.half_size;
        sim.leg_height = self.leg_height;
        sim.walk_speed = self.walk_speed;
        sim.stepper.gravity = self.gravity;
        sim.max_slope_angle = self.max_slope_angle;
        sim.motion.state_enabled = self.state_enabled;
        sim.active_state = self.active_state;
        sim.free_motion = self.free_motion;
        sim.flying = self.flying;
    }
}

// A compact local sample of streamed water, never a reference to the
// mutable packet cache. Corrected paths are clipped against actual slabs.
#[derive(Debug)]
pub(super) struct WaterWindow {
    revision: u64,
    center: [f64;3],
    requested: [f64;3],
    low: [i32;3],
    high: [i32;3],
    data: WaterData,
}

#[derive(Debug)]
enum WaterData {
    // Tile-sized offsets leave room for 512 exact intervals in 4 KiB.
    Runs(Box<[([u8;3],[u8;3],[u8;2])]>),
    Large(Box<[([i32;3],[i32;3],[u8;2])]>),
    Cells(Box<[[u8;2]]>),
}

impl WaterWindow {
    #[cfg(test)]
    pub(super) fn capture(grid: &crate::save_game::terrain::Liquid, center: [f64;3]) -> Self {
        Self::around(grid,center,[0.;3])
    }

    fn around(grid: &crate::save_game::terrain::Liquid, center: [f64;3], half: [f64;3]) -> Self {
        // Keep six studs of movement room even for a scaled root. Store
        // actual voxel bounds so corrections can use the edge cells too.
        let radius = half.map(|v| (v+6.).max(12.));
        let low = [0,1,2].map(|i| ((center[i]-radius[i])/4.).floor() as i32);
        let high = [0,1,2].map(|i| ((center[i]+radius[i])/4.).floor() as i32);
        // Fragmented shores must not turn history into a second terrain cache.
        let spans = [0,1,2].map(|i| i64::from(high[i])-i64::from(low[i])+1);
        let count = spans.into_iter().fold(1i64,i64::saturating_mul);
        let data = if spans.iter().all(|&n| n<=256) {
            let mut runs = Vec::new();
            let limit = if count>2048 {512} else {16};
            let offset = |p:[i32;3]| [0,1,2].map(|i| (p[i]-low[i]) as u8);
            grid.visit(low,high,limit,|a,b,h| runs.push((offset(a),offset(b),h)))
                .then(|| WaterData::Runs(runs.into_boxed_slice()))
        } else {
            let mut slabs = Vec::new();
            grid.visit(low,high,16,|a,b,h| slabs.push((a,b,h)))
                .then(|| WaterData::Large(slabs.into_boxed_slice()))
        };
        let data = if let Some(data) = data { data } else {
            if count > 2048 {
                let mut local = Self::around(grid,center,[0.;3]);
                local.requested = radius;
                return local;
            }
            let mut values = Vec::with_capacity(count as usize);
            for x in low[0]..=high[0] { for y in low[1]..=high[1] { for z in low[2]..=high[2] {
                values.push(grid.cell([x,y,z]).unwrap_or_default());
            }}}
            WaterData::Cells(values.into_boxed_slice())
        };
        Self { revision:grid.revision, center, requested:radius, low, high, data }
    }

    pub(super) fn sample(&self, p: [f64;3], half: [f64;3],
        mut volume: impl FnMut([i32;3], [i32;3], [u8;2]) -> f64) -> Option<f64> {
        if (0..3).any(|i| p[i]-half[i] < f64::from(self.low[i])*4.
            || p[i]+half[i] > (f64::from(self.high[i])+1.)*4.) { return None; }
        let mut wet = 0.;
        match &self.data {
        WaterData::Cells(cells) => {
            let low = self.low;
            let size = [0,1,2].map(|i| (self.high[i]-low[i]+1) as usize);
            let index = |i:usize,v:f64| ((v/4.).floor() as i32).clamp(low[i],self.high[i])-low[i];
            let [xs,ys,zs] = [0,1,2].map(|i| index(i,p[i]-half[i])..=index(i,p[i]+half[i]));
            for x in xs { for y in ys.clone() { for z in zs.clone() {
                let h = cells[(x as usize*size[1]+y as usize)*size[2]+z as usize];
                if h[1] <= h[0] { continue; }
                let cell = [low[0]+x,low[1]+y,low[2]+z];
                wet += volume(cell,cell,h);
            }}}
        }
        WaterData::Runs(runs) => {
            let point = |v:[u8;3]| [0,1,2].map(|i| self.low[i]+i32::from(v[i]));
            for &(a,b,h) in runs {
                let (a,b) = (point(a),point(b));
                if (0..3).any(|i| f64::from(a[i])*4. >= p[i]+half[i]
                    || (f64::from(b[i])+1.)*4. <= p[i]-half[i]) {continue;}
                wet += volume(a,b,h);
            }
        }
        WaterData::Large(slabs) => {
            for &(a,b,h) in slabs { wet += volume(a,b,h); }
        }
        }
        Some(wet.min(1.))
    }
}

type PoolIndex = std::sync::Arc<crate::collision_world::CollisionWorld>;

// Fragmented grids reuse the same axis intervals across many runs. Keep
// their exact endpoints: rounding a shoreline can change the swimming state.
#[derive(Debug)]
struct GridFrame {
    intervals: Box<[[f64;2]]>,
    runs: Box<[[u8;3]]>,
    shell: Option<crate::rust_host::geometry::terrain_voxels::water::ReplayShell>,
}

impl GridFrame {
    fn capture(boxes: &[rove_client_core::physics::Aabb],
        shell: Option<crate::rust_host::geometry::terrain_voxels::water::ReplayShell>) -> Option<Self> {
        let mut intervals = Vec::new();
        let mut runs = Vec::with_capacity(boxes.len());
        for b in boxes {
            let mut run = [0;3];
            for (i,slot) in run.iter_mut().enumerate() {
                let pair = [b.minimum[i],b.maximum[i]];
                let index = match intervals.iter().position(|v| *v == pair) {
                    Some(index) => index,
                    None => {
                        if intervals.len() == 64 { return None; }
                        intervals.push(pair);
                        intervals.len()-1
                    }
                };
                *slot = index as u8;
            }
            runs.push(run);
        }
        Some(Self { intervals: intervals.into_boxed_slice(), runs: runs.into_boxed_slice(), shell })
    }

    fn restore(&self) -> Option<PoolIndex> {
        use crate::collision_world::{Collider, CollisionWorld};
        use rove_client_core::physics::Aabb;
        let mut tanks = Vec::with_capacity(self.runs.len());
        for run in &self.runs {
            let pairs = run.map(|v| self.intervals[v as usize]);
            let bounds = Aabb::new(pairs.map(|p|p[0]),pairs.map(|p|p[1])).ok()?;
            tanks.push(Collider::from_aabb(bounds)?);
        }
        let mut water = CollisionWorld::new(tanks);
        if let Some(shell) = &self.shell { water.pools = shell.restore(); }
        Some(std::sync::Arc::new(water))
    }
}

#[derive(Debug)]
enum PoolFrame {
    Dry,
    Index(PoolIndex),
    Tanks(Box<[rove_client_core::physics::Aabb]>),
    Grid(Box<GridFrame>),
    Mixed(Box<(Box<[rove_client_core::physics::Aabb]>,
        crate::rust_host::geometry::terrain_voxels::water::ReplayShell)>),
    Expired,
}

impl PoolFrame {
    fn compact(index: &PoolIndex) -> Self {
        // Bound both the work per eviction and the retained history size.
        // Only merge complete coincident faces: never bridge a dry channel
        // or turn a stepped shoreline into a solid rectangular pool.
        if index.pools.len() > 8 || index.len() > 256 {
            return Self::Expired;
        }
        let mut boxes = index.aabbs();
        for axis in 0..3 {
            if boxes.len() <= 1 || index.len() <= 8 { break; }
            let u = (axis + 1) % 3;
            let v = (axis + 2) % 3;
            boxes.sort_unstable_by(|a,b| {
                a.minimum[u].total_cmp(&b.minimum[u])
                    .then_with(|| a.maximum[u].total_cmp(&b.maximum[u]))
                    .then_with(|| a.minimum[v].total_cmp(&b.minimum[v]))
                    .then_with(|| a.maximum[v].total_cmp(&b.maximum[v]))
                    .then_with(|| a.minimum[axis].total_cmp(&b.minimum[axis]))
            });
            boxes.dedup_by(|next, prior| {
                if prior.maximum[axis] == next.minimum[axis]
                    && [u,v].into_iter().all(|i| prior.minimum[i] == next.minimum[i]
                        && prior.maximum[i] == next.maximum[i])
                {
                    prior.maximum[axis] = next.maximum[axis];
                    true
                } else {
                    false
                }
            });
        }
        let shell = if index.pools.is_empty() { None } else {
            use crate::rust_host::geometry::terrain_voxels::water::ReplayShell;
            let Some(shell) = ReplayShell::capture(&index.pools) else { return Self::Expired };
            Some(shell)
        };
        if boxes.len() > 8 {
            return GridFrame::capture(&boxes,shell)
                .map_or(Self::Expired, |frame| Self::Grid(Box::new(frame)));
        }
        let bounds = boxes.into_boxed_slice();
        if let Some(shell) = shell {
            return Self::Mixed(Box::new((bounds, shell)));
        }
        Self::Tanks(bounds)
    }

    fn restore(&self) -> Option<Option<PoolIndex>> {
        match self {
            Self::Dry => Some(None),
            Self::Index(pool) => Some(Some(pool.clone())),
            Self::Grid(frame) => frame.restore().map(Some),
            Self::Mixed(scene) => {
                let mut water = crate::collision_world::CollisionWorld::from_aabbs(&scene.0);
                water.pools = scene.1.restore();
                Some(Some(std::sync::Arc::new(water)))
            }
            Self::Tanks(bounds) => Some(Some(std::sync::Arc::new(
                crate::collision_world::CollisionWorld::from_aabbs(bounds)))),
            Self::Expired => None,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Rewind {
    // Only the immutable water index, never the entire solid scene.
    pools: VecDeque<(u32, PoolFrame)>,
    water: VecDeque<(u32, Option<std::sync::Arc<WaterWindow>>)>,
    step: Option<u32>,
    inputs: VecDeque<RecordedInput>,
    history: VecDeque<Predicted>,
    controllers: VecDeque<(u32, Controller)>,
    // Keep only changes to the contacted surface, never a whole moving-world
    // map per tick. Collider indices are valid only within one scene.
    supports: VecDeque<(u32, Option<super::SupportSample>)>,
    transfers: VecDeque<(u32, super::SupportSample)>,
    // Sparse impulses survive scene replacement without retaining colliders.
    takeoffs: VecDeque<(u32, super::SurfaceMotion)>,
    // A removed turntable's velocity depends on the corrected contact.
    // Store only changes, without retaining the old scene or collider IDs.
    turns: VecDeque<(u32, Option<super::SurfaceMotion>)>,
    support_scene: std::sync::Weak<crate::collision_world::CollisionWorld>,
    // Only recently contacted shapes, never an owning reference to the scene.
    support_shapes: VecDeque<(u32, crate::collision_world::Collider, u64)>,
    // Sparse change points on simulation steps, independent of input restamping.
    movers: VecDeque<(u32, Mover, f64, Option<[f64; 3]>, Option<[[f64; 3]; 3]>, Option<std::sync::Arc<super::MotorGroup>>)>,
    /// Ground height and position of the server's last grounded pose.
    floor: Option<(f64, [f64; 2])>,
    /// A matching local collider supplies its own edges, slopes and holes.
    /// Keep the server height for settling, but don't extend it into space.
    mapped_floor: bool,
    fallback_scene: std::sync::Weak<crate::collision_world::CollisionWorld>,
    /// (step, center, vertical speed) of the last server pose.
    last_server: Option<(u32, [f64; 3], f64)>,
    pub jumping: bool,
    // A held input may span multiple simulation steps. Retry until takeoff,
    // then consume that tick once, even if the host keeps Swimming active.
    consumed_jump: Option<u64>,
    /// The last `advance` simulated a jump in its new steps.
    pub jumped: bool,
    visual_offset: [f64; 3],
    // Report.
    server_poses: u64,
    matched: u64,
    corrections: u64,
    hard_resets: u64,
    stale_poses: u64,
    replayed_steps: u64,
    predicted_steps: u64,
    skipped_steps: u64,
    last_error: f64,
    max_error: f64,
    /// Predicted step minus the step of the last server pose.
    last_lag: i32,
    /// Along the predicted walking velocity, how many steps the server's
    /// pose is ahead of the prediction for its step (sum, samples): zero
    /// when the poses' steps and the input steps line up.
    step_offset: (f64, u64),
    /// The latest reconciles: (server step, predicted step, error, server
    /// center, predicted center, server vy, grounded, corrected).
    trace: VecDeque<serde_json::Value>,
    /// Far-off poses waiting for confirmation (step, center).
    candidates: Vec<(u32, [f64; 3])>,
    rejected_poses: u64,
    /// Steps where a move input started, as stamped, and steps where the
    /// server's pose started moving: how late the server applies input.
    input_starts: VecDeque<u32>,
    server_starts: VecDeque<u32>,
    server_moving: bool,
    /// A direction the server does not let the character walk, and a point
    /// on the stopping plane (`observe_block`).
    block: Option<([f64; 2], [f64; 3])>,
    blocks: u64,
    block_votes: u32,
    /// Ticks since the last ISR pose (one with a step).
    ticks_since_isr: u32,
    replication_poses_ignored: u64,
}

const TRACE_LEN: usize = 64;

impl Rewind {
    /// Forget all history (new character or binding).
    pub fn reset(&mut self) {
        let keep = (
            self.server_poses, self.matched, self.corrections, self.hard_resets, self.stale_poses,
            self.replayed_steps, self.predicted_steps, self.skipped_steps, self.max_error, self.step_offset,
        );
        let rejected = self.rejected_poses;
        let trace = std::mem::take(&mut self.trace);
        *self = Self::default();
        (
            self.server_poses, self.matched, self.corrections, self.hard_resets, self.stale_poses,
            self.replayed_steps, self.predicted_steps, self.skipped_steps, self.max_error, self.step_offset,
        ) = keep;
        self.trace = trace;
        self.rejected_poses = rejected;
        self.ticks_since_isr = ISR_QUIET_TICKS;
    }

    pub(crate) fn reject_pose(&mut self) {
        self.rejected_poses += 1;
    }

    /// The input of tick `tick`, provisionally for `step` (the send loop
    /// stamps the real step later, [`Self::restamp`]).
    pub fn record_input(&mut self, tick: u64, step: u32, input: StepInput) {
        let mut step = step;
        if let Some(last) = self.inputs.back_mut() {
            if last.tick == tick || (!last.stamped && ahead(step, last.step) <= 0) {
                // Same tick, or an unsent tick for no newer step: the newer
                // input replaces it (the sender updates its newest frame the
                // same way); a jump request stays.
                last.tick = tick;
                last.goal = None;
                last.input = StepInput { jump: input.jump.or(last.input.jump), ..input };
                return;
            }
            if ahead(step, last.step) < 0 {
                step = last.step;
            }
        }
        self.inputs.push_back(RecordedInput {
            step, tick, input, stamped: false, launch: None, goal: None,
        });
        while self.inputs.len() > MAX_INPUTS {
            self.inputs.pop_front();
        }
    }

    pub fn record_walk_goal(&mut self, goal: [f64; 3], last_step: u32) {
        if let Some(entry) = self.inputs.back_mut() {
            entry.goal = Some(WalkGoal { position: goal, last_step });
        }
    }

    /// A late frame can span the deadline. Only use a sample belonging to
    /// this advance, never an older walk or a gap skipped by catch-up.
    pub fn pending_walk_deadline(&self, target: u32) -> Option<u32> {
        let current = self.step?;
        let goal = self.inputs.iter().rev().find(|e| ahead(current, e.step) >= 0)?.goal?;
        (ahead(goal.last_step, current) >= 0 && ahead(target, goal.last_step) >= 0)
            .then_some(goal.last_step)
    }

    pub(super) fn walk_sample_at(&self, step: u32) -> Option<super::WalkSample> {
        self.history.iter().rev().find(|p| p.step == step).map(|p| super::WalkSample {
            position: p.body.center, grounded: p.body.grounded, state: p.motion_state,
        })
    }

    /// Keep the mount sample on the input so restamping moves both.
    pub fn record_seat_launch(&mut self, sample: SeatLaunch) {
        if let Some(entry) = self.inputs.back_mut() {
            entry.launch = Some(Box::new(sample));
        }
    }

    /// The send loop stamped tick `tick`'s frame for server step `step`.
    pub fn restamp(&mut self, tick: u64, step: u32) {
        let Some(index) = self.inputs.iter().position(|entry| entry.tick == tick) else {
            return;
        };
        let moving = |input: &StepInput| input.direction[0].hypot(input.direction[2]) > 1e-6;
        if moving(&self.inputs[index].input) && (index == 0 || !moving(&self.inputs[index - 1].input)) {
            self.input_starts.push_back(step);
            if self.input_starts.len() > 16 {
                self.input_starts.pop_front();
            }
        }
        if self.inputs[index].step == step && self.inputs[index].stamped {
            return;
        }
        self.inputs[index].step = step;
        self.inputs[index].stamped = true;
        // Keep the order by step, then tick: of two ticks stamped for one
        // step the later one is what the server got (the sender replaced
        // its frame), and `input_at` finds it first. A tick not stamped yet
        // sorts before stamped ones of its step (it will move on when it is
        // stamped), and none is dropped.
        let base = self.inputs[0].step;
        self.inputs.make_contiguous().sort_by_key(|entry| (ahead(entry.step, base), entry.stamped, entry.tick));
    }

    fn input_at(&self, step: u32) -> StepInput {
        self.inputs
            .iter()
            .rev()
            .find(|entry| ahead(step, entry.step) >= 0)
            .map(|entry| entry.at(step))
            .unwrap_or_default()
    }

    fn snapshot(&self, step: u32, simulator: &LivePhysicsSimulator) -> Predicted {
        Predicted {
            consumed_jump: self.consumed_jump,
            motion_state: simulator.motion.state,
            real_support: simulator.motion.floor.is_some_and(|f| f.collider != u32::MAX
                || simulator.replay_support.is_some_and(|s| s.collider == u32::MAX && s.motion.is_some())),
            grip: simulator.motion.grip,
            sliding: simulator.motion.sliding,
            step, body: simulator.state, rotation: simulator.rotation,
            motor_rate: simulator.motor_rate,
            motor_elapsed: simulator.motor_elapsed,
            reactions: (!simulator.reactions.is_empty()).then(|| simulator.reactions.clone().into_boxed_slice()),
            exit_base: simulator.exit_base.map(|v| v as f32),
            transport: if simulator.state.grounded { simulator.running_base }
                else { simulator.launch_drift }.map(|v| v as f32),
        }
    }

    fn mover_at(&self, step: u32) -> Mover {
        self.movers.iter().rev().find(|(at, ..)| ahead(step, *at) >= 0)
            .and_then(|(_, mover, ..)| *mover)
    }

    fn clear_history(&mut self) {
        self.pools.clear();
        self.water.clear();
        self.history.clear();
        self.movers.clear();
        self.controllers.clear();
        self.supports.clear();
        self.transfers.clear();
        self.takeoffs.clear();
        self.turns.clear();
        self.support_scene = Default::default();
        self.support_shapes.clear();
        self.support_shapes.shrink_to(16);
    }

    fn rebind_supports(&mut self, simulator: &mut LivePhysicsSimulator) {
        let scene = &simulator.surfaces;
        if self.support_scene.as_ptr() == std::sync::Arc::as_ptr(scene) { return; }
        self.support_scene = std::sync::Arc::downgrade(scene);
        // A cached but expired shape must not compete for the same slot
        // as an active one. Normally we defer this work between rebuilds.
        self.prune_support_shapes(true);
        if self.support_shapes.is_empty() { return; }
        // Resolve against the new spatial index. A reused slot, a changed
        // shape, or multiple coincident candidates is not a safe match.
        let mut small = [(u32::MAX,u32::MAX);16];
        let mut large;
        let remap = if self.support_shapes.len() <= small.len() {
            &mut small[..]
        } else {
            large = vec![(u32::MAX,u32::MAX);self.support_shapes.len()];
            &mut large[..]
        };
        let mut count = 0;
        self.support_shapes.retain_mut(|(id,shape,key)| {
            // Thin elevator decks can move farther than their thickness
            // while still within the controller's floor tolerance.
            let mut low = shape.center;
            let mut high = shape.center;
            if *key != 0 {
                low[1] -= FLOOR_SNAP;
                high[1] += FLOOR_SNAP;
            }
            scene.query(low,high,&mut simulator.scratch);
            let mut matches = simulator.scratch.iter().copied().filter(|&i| {
                if scene.support_key(i) != *key { return false; }
                let candidate = scene.collider(i);
                if candidate == shape { return true; }
                if *key == 0 || candidate.kind != shape.kind || candidate.half != shape.half
                    || candidate.climbable != shape.climbable
                    || (candidate.center[1]-shape.center[1]).abs() >= FLOOR_SNAP {
                    return false;
                }
                // A level deck may translate or yaw between builds. Its
                // vertical axis is local Y for a block, X for a cylinder.
                // Check both frames so a tilted edge cannot become a deck.
                use crate::collision_world::ShapeKind;
                // Rotation alone cannot change a sphere, or a roller spun
                // about its own local X axis. Compare the whole axis (up
                // to sign), not just its height or projected bounds.
                if candidate.center == shape.center {
                    if shape.kind == ShapeKind::Ball { return true; }
                    if shape.kind == ShapeKind::Cylinder && [1., -1.].into_iter().any(|sign|
                        [0,3,6].into_iter().all(|i|
                            (shape.rotation[i] - sign * candidate.rotation[i]).abs() < 1e-7))
                    {
                        return true;
                    }
                }
                let upright = |r: &[f64;9],axis:usize| r[axis].abs()<1e-7 && r[6+axis].abs()<1e-7
                    && (r[3+axis].abs()-1.).abs()<1e-7;
                let axis = usize::from(shape.kind == ShapeKind::Block);
                if matches!(shape.kind,ShapeKind::Block | ShapeKind::Cylinder)
                    && upright(&shape.rotation,axis) && upright(&candidate.rotation,axis) {
                    return candidate.contains([shape.center[0],candidate.center[1],shape.center[2]])
                        && shape.contains([candidate.center[0],shape.center[1],candidate.center[2]]);
                }
                // A translating ramp can retain its supporting plane even
                // when its center lies outside the other solid. Check both
                // footprints and reject changes in face or contact height.
                if !matches!(shape.kind,ShapeKind::Block | ShapeKind::Wedge | ShapeKind::CornerWedge)
                    || shape.rotation != candidate.rotation { return false; }
                let top = shape.maximum[1].max(candidate.maximum[1]) + 1.;
                let reach = top - shape.minimum[1].min(candidate.minimum[1]);
                [shape.center,candidate.center].into_iter().all(|[x,_,z]| {
                    let hit = |c: &crate::collision_world::Collider|
                        c.raycast([x,top,z],[0.,-1.,0.],reach);
                    matches!((hit(shape),hit(candidate)),(Some((a,n)),Some((b,m)))
                        if n==m && n[1]>0. && (a-b).abs()<FLOOR_SNAP)
                })
            });
            let Some(new) = matches.next() else { return false; };
            if matches.next().is_some() { return false; }
            remap[count] = (*id,new);
            count += 1;
            *id = new;
            *shape = *scene.collider(new);
            true
        });
        // A unique destination for each old shape isn't enough: two
        // coincident floors can collapse into one after streaming. Discard
        // every claim on that slot, including the first, before replay.
        let remap = &mut remap[..count];
        if count > 1 {
            remap.sort_unstable_by_key(|row| row.1);
            let mut unique = 0;
            for i in 0..count {
                let id = remap[i].1;
                if (i == 0 || remap[i-1].1 != id) && (i+1 == count || remap[i+1].1 != id) {
                    remap[unique] = remap[i];
                    unique += 1;
                }
            }
            if unique != count {
                self.support_shapes.retain(|row|
                    remap[..unique].binary_search_by_key(&row.0, |pair| pair.1).is_ok());
                count = unique;
            }
        }
        let remap = &mut remap[..count];
        if count > 16 { remap.sort_unstable_by_key(|row| row.0); }
        let update = |contact: &mut super::SupportSample| {
            let index = if count > 16 {
                remap.binary_search_by_key(&contact.collider, |row| row.0).ok()
            } else {
                remap.iter().position(|row| row.0 == contact.collider)
            };
            let Some(index) = index else { return false };
            contact.collider = remap[index].1;
            true
        };
        for (_,sample) in &mut self.supports {
            if sample.as_mut().is_some_and(|s| !update(s)) { *sample = None; }
        }
        self.transfers.retain_mut(|(_,s)|update(s));
        self.trim_support_capacity();
    }

    fn seed_history(&mut self, step: u32, simulator: &LivePhysicsSimulator) {
        // A drive may already be active when the first pose arrives or
        // history is reset. A release before the next step needs its axes.
        self.record_mover(step, simulator);
        self.push_history(self.snapshot(step, simulator));
    }

    fn record_mover(&mut self, step: u32, simulator: &LivePhysicsSimulator) {
        let settings = Controller::read(simulator);
        if self.controllers.back().is_none_or(|(_, previous)| *previous != settings) {
            self.controllers.push_back((step, settings));
        }
        let live = current_mover(simulator);
        let lift = simulator.vertical_accel;
        let yaw = simulator.motor_spin;
        let cost = simulator.motor_cost;
        let group = &simulator.motor_group;
        let last = self.movers.back();
        if last.map(|row| (row.1, row.2, row.3, row.4)).unwrap_or_default() != (live, lift, yaw, cost)
            || last.and_then(|row| row.5.as_ref()).map(std::sync::Arc::as_ptr)
                != group.as_ref().map(std::sync::Arc::as_ptr) {
            self.movers.push_back((step, live, lift, yaw, cost, group.clone()));
        }
    }

    fn push_history(&mut self, predicted: Predicted) {
        self.history.push_back(predicted);
        while self.history.len() > HISTORY_STEPS {
            self.history.pop_front();
        }
        // Inputs before the oldest kept step are needed only for that step.
        if let Some(oldest) = self.history.front().map(|p| p.step) {
            while self.pools.len() > 1 && ahead(oldest,self.pools[1].0) >= 0 {
                self.pools.pop_front();
            }
            while self.water.len() > 1 && ahead(oldest,self.water[1].0) >= 0 {
                self.water.pop_front();
            }
            while self.controllers.len() > 1 && ahead(oldest, self.controllers[1].0) >= 0 {
                self.controllers.pop_front();
            }
            while self.supports.len() > 1 && ahead(oldest, self.supports[1].0) >= 0 {
                self.supports.pop_front();
            }
            while self.transfers.front().is_some_and(|row| ahead(oldest,row.0) >= 0) {
                self.transfers.pop_front();
            }
            while self.takeoffs.front().is_some_and(|row| ahead(oldest,row.0) >= 0) {
                self.takeoffs.pop_front();
            }
            while self.turns.len() > 1 && ahead(oldest,self.turns[1].0) >= 0 {
                self.turns.pop_front();
            }
            while self.movers.len() > 1 && ahead(oldest, self.movers[1].0) >= 0 {
                self.movers.pop_front();
            }
            while self.inputs.len() > 1 && ahead(oldest, self.inputs[1].step) >= 0 {
                self.inputs.pop_front();
            }
        }
    }

    // Keep geometry for every distinct contact still in the rewind window.
    // Compact in batches so crossing a seam doesn't rescan history each tick.
    fn prune_support_shapes(&mut self, rebuilding: bool) {
        let slots = self.supports.len() + self.transfers.len();
        let len = self.support_shapes.len();
        if len == 0 || (!rebuilding && (len <= 16 || len <= slots + 8)) { return; }
        let contacts = self.supports.iter()
            .filter_map(|(_,sample)| sample.map(|s| s.collider))
            .chain(self.transfers.iter().map(|(_,sample)| sample.collider));
        if len <= 16 {
            self.support_shapes.retain(|row| contacts.clone().any(|id| id == row.0));
        } else {
            let mut active: Vec<_> = contacts.collect();
            active.sort_unstable();
            self.support_shapes.retain(|row| active.binary_search(&row.0).is_ok());
        }
        self.trim_support_capacity();
    }

    fn trim_support_capacity(&mut self) {
        if self.support_shapes.capacity() > 2 * self.support_shapes.len().max(16) {
            self.support_shapes.shrink_to(16);
        }
    }

    /// Simulate one step with its input; true when it jumped.
    fn simulate(&mut self, simulator: &mut LivePhysicsSimulator, step: u32,
        transition: Option<Mover>) -> Result<bool, LivePhysicsError> {
        let entry = self.inputs.iter().rev().find(|entry| ahead(step, entry.step) >= 0);
        let mut input = entry.map(|entry| entry.at(step)).unwrap_or_default();
        if entry.is_some_and(|e| Some(e.tick) == self.consumed_jump) {
            input.jump = None;
        }
        // Recompute steering from the replayed position, not the position at
        // receipt. Limit the last stride without clipping external motion.
        let goal = entry.and_then(|entry| entry.goal)
            .filter(|goal| ahead(step, goal.last_step) <= 0).map(|goal| goal.position);
        if let Some(target) = goal {
            let stride = simulator.walk_speed * simulator.stepper.step_seconds;
            input.direction = crate::movement_math::walk_steering(simulator.state.center, target, stride);
        }
        // Live commands have already changed the body. On replay, apply
        // their one-time effects only at the original transition step.
        match transition {
            Some(Some((velocity, axes, limit))) => simulator.set_limited_mover(Some(velocity), axes, limit)?,
            Some(None) => simulator.release_mover(input.direction)?,
            None => {}
        }
        let hint = if self.mapped_floor { None } else { self.floor };
        simulator.sampled_support = None;
        simulator.sampled_transfer = None;
        simulator.sampled_takeoff = None;
        let jumped = if let Some(RecordedInput { step: at, launch: Some(sample), .. }) = entry {
            // Unlike movement, the seat release is a one-step event.
            let release = *at == step && simulator.motion.allows_state(crate::humanoid_motion::JUMPING);
            if release {
                simulator.state.center = sample.position;
                simulator.state.velocity = sample.velocity;
                simulator.rotation = sample.rotation;
                simulator.facing.sit = false;
                simulator.jump_off_seat(sample.speed);
            }
            simulator.step_once(input.direction, None, hint)?;
            release
        } else {
            simulator.step_once_to(input.direction, input.jump, hint, goal)?
        };
        if jumped {
            self.consumed_jump = entry.map(|e| e.tick);
            if let Some(motion) = simulator.sampled_takeoff {
                self.takeoffs.push_back((step,motion));
            }
        }
        self.apply_block(simulator, &input);
        // Keep the recorded clipped velocity for walls and seam transfers:
        // a substitute floor cannot reconstruct those contacts.
        let turn = simulator.sampled_support.and_then(|s|s.motion).filter(|m|
            m.spin != [0.;3] && simulator.sampled_transfer.is_none()
                && simulator.running_base == simulator.exit_base && simulator.state.grounded);
        if self.turns.back().and_then(|row|row.1) != turn {
            self.turns.push_back((step,turn));
        }
        self.rebind_supports(simulator);
        for sample in [simulator.sampled_support,simulator.sampled_transfer].into_iter().flatten() {
            let id = sample.collider;
            if id == u32::MAX || self.support_shapes.back().is_some_and(|row|row.0==id) {continue;}
            if let Some(i) = self.support_shapes.iter().position(|row|row.0==id) {
                self.support_shapes.remove(i);
            }
            let key = simulator.surfaces.support_key(id);
            self.support_shapes.push_back((id,*simulator.surfaces.collider(id),key));
        }
        if self.supports.back().and_then(|row| row.1) != simulator.sampled_support {
            self.supports.push_back((step, simulator.sampled_support));
        }
        if let Some(contact) = simulator.sampled_transfer {
            self.transfers.push_back((step, contact));
        }
        if jumped {
            self.jumping = true;
        }
        if simulator.state.grounded && simulator.state.velocity[1] <= 0.0 {
            self.jumping = false;
        }
        self.push_history(self.snapshot(step, simulator));
        self.prune_support_shapes(false);
        Ok(jumped)
    }

    /// Whether the server stood the character on the ground at this pose:
    /// no vertical speed, at the height of its previous pose.
    fn server_grounded(&self, step: u32, pose: &ServerPose) -> bool {
        pose.velocity[1].abs() < GROUND_SPEED
            && self.last_server.is_some_and(|(last_step, center, vy)| {
                let gap = ahead(step, last_step);
                (1..=240).contains(&gap)
                    && vy.abs() < GROUND_SPEED
                    && (center[1] - pose.center[1]).abs() < GROUND_HEIGHT
            })
    }

    /// Notice a wall: Rove's colliders only hold the character up, so the
    /// prediction walks through walls the server stops it at. When the
    /// server, walking on the ground with the same input for a while,
    /// covers under a quarter of the distance the input asks for, the
    /// prediction stops at the plane through the server's pose across that
    /// direction until the input turns or the server moves on.
    fn observe_block(&mut self, step: u32, pose: &ServerPose, grounded: bool, walk_speed: f64) {
        let Some((last_step, last_center, _)) = self.last_server else { return };
        let steps = ahead(step, last_step);
        if !(2..=60).contains(&steps) {
            return;
        }
        let input = self.input_at(step);
        let want = crate::movement_math::horizontal_input(input.direction);
        let want_speed = want[0].hypot(want[2]) * walk_speed;
        let held = self.inputs.iter().rev().find(|entry| ahead(step, entry.step) >= 0)
            .is_some_and(|entry| ahead(step, entry.step) >= BLOCK_STEADY_STEPS);
        if want_speed < 4.0 {
            self.block = None;
            self.block_votes = 0;
            return;
        }
        let dir = [want[0] / want[0].hypot(want[2]), want[2] / want[0].hypot(want[2])];
        let got = ((pose.center[0] - last_center[0]) * dir[0] + (pose.center[2] - last_center[2]) * dir[1])
            / (f64::from(steps as u32) / 240.0);
        if grounded && held && got < 0.25 * want_speed {
            // Two poses in a row: one repeated pose is not a wall.
            self.block_votes += 1;
            if self.block_votes >= 2 {
                if self.block.is_none() {
                    self.blocks += 1;
                }
                self.block = Some((dir, pose.center));
            }
        } else {
            self.block_votes = 0;
            if got > 0.6 * want_speed {
                self.block = None;
            }
        }
    }

    /// Keep the body behind a wall the server stopped it at.
    fn apply_block(&mut self, simulator: &mut LivePhysicsSimulator, input: &StepInput) {
        let Some((dir, point)) = self.block else { return };
        let want = crate::movement_math::horizontal_input(input.direction);
        let length = want[0].hypot(want[2]);
        if length < 1e-6 || (want[0] * dir[0] + want[2] * dir[1]) / length < 0.7 {
            return;
        }
        let state = &mut simulator.state;
        let over = (state.center[0] - point[0]) * dir[0] + (state.center[2] - point[2]) * dir[1];
        if over > 0.0 {
            state.center[0] -= over * dir[0];
            state.center[2] -= over * dir[1];
        }
        let into = state.velocity[0] * dir[0] + state.velocity[2] * dir[1];
        if into > 0.0 {
            state.velocity[0] -= into * dir[0];
            state.velocity[2] -= into * dir[1];
        }
    }

    fn remember_floor(&mut self, simulator: &mut LivePhysicsSimulator, pose: &ServerPose) {
        let foot = pose.center[1] - simulator.state.half_size[1];
        self.floor = Some((foot, [pose.center[0], pose.center[2]]));
        self.check_floor_geometry(simulator, pose.center, foot);
    }

    fn has_support(simulator: &mut LivePhysicsSimulator, center: [f64; 3], foot: f64) -> bool {
        let dims = simulator.dimensions();
        let params = simulator.motion_params();
        crate::humanoid_motion::probe_floor(
            &simulator.surfaces, center, &dims, &params,
            dims.leg + FLOOR_SNAP, &mut simulator.scratch,
        ).is_some_and(|hit| (hit.height - foot).abs() < FLOOR_SNAP)
    }

    fn check_floor_geometry(&mut self, simulator: &mut LivePhysicsSimulator, center: [f64; 3], foot: f64) {
        self.mapped_floor = Self::has_support(simulator, center, foot);
        self.fallback_scene = if self.mapped_floor { Default::default() }
            else { std::sync::Arc::downgrade(&simulator.surfaces) };
    }

    pub(super) fn matches_floor(floor: Option<(f64, [f64; 2])>, position: [f64; 3], foot: f64) -> bool {
        floor.is_some_and(|(top, center)| {
            (foot - top).abs() < FLOOR_SNAP
                && crate::humanoid_motion::inside_floor_hint(
                    position[0], position[2], center, super::FLOOR_HALF_EXTENT,
                )
        })
    }

    /// A pose resting on the server's floor: a settling body bounces by a
    /// few studs/s (seen live after landings), which is not a fall.
    fn on_floor(&self, pose: &ServerPose, half_height: f64) -> bool {
        pose.velocity[1].abs() < SETTLE_SPEED
            && Self::matches_floor(self.floor, pose.center, pose.center[1] - half_height)
    }

    /// Put the simulator in the server's state.
    fn adopt(&mut self, simulator: &mut LivePhysicsSimulator, pose: &ServerPose, grounded: bool, fallback_rotation: [f64; 9]) {
        simulator.state.center = pose.center;
        simulator.motion.clear_floor_after_pivot();
        simulator.running_base = [0.; 2];
        simulator.exit_base = [0.; 2];
        simulator.launch_drift = [0.; 2];
        simulator.state.velocity = pose.velocity;
        simulator.state.grounded = grounded;
        if grounded {
            simulator.state.velocity[1] = 0.0;
        }
        simulator.velocity_pending = false;
        simulator.rotation = pose.rotation.unwrap_or(fallback_rotation);
        self.jumping = !grounded && pose.velocity[1] > 0.0;
    }

    fn trace_pose(&mut self, kind: &str, step: u32, current: u32, pose: &ServerPose, error: f64) {
        let r = |v: [f64; 3]| v.map(|x| (x * 100.0).round() / 100.0);
        self.trace.push_back(serde_json::json!([kind, step, current, (error * 1000.0).round() / 1000.0, r(pose.center)]));
        if self.trace.len() > TRACE_LEN {
            self.trace.pop_front();
        }
    }

    fn correct_view(&mut self, before: [f64; 3], after: [f64; 3]) {
        let shown = [0, 1, 2].map(|i| before[i] + self.visual_offset[i]);
        let offset = [0, 1, 2].map(|i| shown[i] - after[i]);
        let size = (offset[0] * offset[0] + offset[1] * offset[1] + offset[2] * offset[2]).sqrt();
        self.visual_offset = if size.is_finite() && size <= SMOOTH_LIMIT { offset } else { [0.0; 3] };
    }

    /// Reconcile with one server pose.
    fn reconcile(
        &mut self,
        simulator: &mut LivePhysicsSimulator,
        pose: ServerPose,
        mut on_teleport: impl FnMut([f64; 3], &mut LivePhysicsSimulator),
    ) -> Result<(), LivePhysicsError> {
        self.server_poses += 1;
        let before = simulator.state.center;
        if !pose.is_valid() {
            // Not a character pose (a misdecoded record).
            self.rejected_poses += 1;
            return Ok(());
        }
        let Some(server_step) = pose.step else {
            if self.ticks_since_isr < ISR_QUIET_TICKS {
                // While ISR poses flow they are the server's state. Live,
                // ordinary replication also sent other root CFrames (4.5
                // studs lower in Crossroads) between them; following both
                // made the character bounce.
                self.replication_poses_ignored += 1;
                return Ok(());
            }
            // A pose from ordinary replication (spawn, teleport) has no step:
            // it holds from now on.
            let rotation = simulator.rotation;
            self.adopt(simulator, &pose, false, rotation);
            on_teleport(pose.center, simulator);
            self.clear_history();
            self.floor = None;
            self.mapped_floor = false;
            self.block = None;
            self.block_votes = 0;
            self.last_server = None;
            self.server_moving = false;
            self.candidates.clear();
            self.hard_resets += 1;
            if let Some(step) = self.step {
                self.seed_history(step, simulator);
            }
            self.correct_view(before, simulator.state.center);
            return Ok(());
        };
        if self.last_server.is_some_and(|(last, ..)| ahead(server_step, last) <= 0)
            || self.candidates.last().is_some_and(|(step, _)| ahead(server_step, *step) <= 0)
        {
            // Older than a pose already used or a newer teleport candidate (reordered datagram).
            self.stale_poses += 1;
            return Ok(());
        }
        let Some(current) = self.step else {
            return Ok(());
        };
        let distance = |a: [f64; 3], b: [f64; 3]| {
            ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
        };
        let index = self.history.iter().rposition(|p| p.step == server_step);
        let Some(index) = index else {
            if ahead(server_step, current) > 0 || self.history.is_empty() {
                self.ticks_since_isr = 0;
                // The server is ahead of the prediction (a lead shorter than
                // the round trip): take its state as the present.
                let prev = self.last_server.map_or(before, |(_, prev, _)| prev);
                let jumped = distance(prev, pose.center) > SUSPECT_DISTANCE;
                self.candidates.clear();
                if jumped {
                    self.last_server = None;
                    self.server_moving = false;
                    self.floor = None;
                    self.block = None;
                    self.block_votes = 0;
                }
                let grounded = self.server_grounded(server_step, &pose);
                if grounded {
                    self.remember_floor(simulator, &pose);
                }
                self.last_server = Some((server_step, pose.center, pose.velocity[1]));
                let rotation = simulator.rotation;
                self.adopt(simulator, &pose, grounded, rotation);
                if jumped {
                    on_teleport(pose.center, simulator);
                }
                self.clear_history();
                self.step = Some(server_step);
                self.seed_history(server_step, simulator);
                self.hard_resets += 1;
                self.correct_view(before, simulator.state.center);
            } else {
                // Older than the kept predictions (the first round trip of
                // a character): still the server's ground, unless far from the
                // current body (a stale pre-teleport pose after a reset).
                if distance(before, pose.center) > SUSPECT_DISTANCE {
                    self.stale_poses += 1;
                    return Ok(());
                }
                self.ticks_since_isr = 0;
                self.stale_poses += 1;
                if self.server_grounded(server_step, &pose) {
                    self.remember_floor(simulator, &pose);
                }
                self.last_server = Some((server_step, pose.center, pose.velocity[1]));
            }
            return Ok(());
        };
        self.last_lag = ahead(current, server_step);
        // The pose's step label is only accurate to a few simulation ticks:
        // the best match near it counts.
        let (mut best, mut error) = (index, distance(pose.center, self.history[index].body.center));
        let low = index.saturating_sub(MATCH_WINDOW);
        let high = (index + MATCH_WINDOW).min(self.history.len() - 1);
        for i in low..=high {
            let e = distance(pose.center, self.history[i].body.center);
            if e < error {
                (best, error) = (i, e);
            }
        }
        let predicted = self.history[best].body;
        // A pose far from the prediction is taken only once CONFIRMATIONS
        // consistent server poses arrive (filtering lone misdecoded outliers
        // while allowing real teleports back to spawn, seen areas, or origin).
        let mut confirmed_teleport = false;
        if error > SUSPECT_DISTANCE {
            let consistent = self.candidates.last().is_some_and(|(step, center)| {
                let seconds = f64::from(ahead(server_step, *step).max(0) as u32) / 240.0;
                distance(*center, pose.center) <= 2.0 + seconds * CONFIRM_SPEED
            });
            if !consistent {
                self.candidates.clear();
            }
            self.candidates.push((server_step, pose.center));
            if self.candidates.len() < CONFIRMATIONS {
                self.trace_pose("suspect", server_step, current, &pose, error);
                self.rejected_poses += 1;
                return Ok(());
            }
            confirmed_teleport = true;
        }
        self.candidates.clear();
        self.ticks_since_isr = 0;
        if confirmed_teleport {
            self.floor = None;
            self.block = None;
            self.block_votes = 0;
            self.last_server = None;
            self.server_moving = false;
        }
        if let Some((last_step, last_center, _)) = self.last_server {
            let steps = f64::from(ahead(server_step, last_step).max(1) as u32);
            let speed = (pose.center[0] - last_center[0]).hypot(pose.center[2] - last_center[2]) / steps * 240.0;
            let was = self.server_moving;
            self.server_moving = speed > 2.0;
            if self.server_moving && !was {
                self.server_starts.push_back(server_step);
                if self.server_starts.len() > 16 {
                    self.server_starts.pop_front();
                }
            }
        }
        // Infer the foot position and probe support with the shape at the
        // server step. Even a matched pose can update the remembered floor.
        let live_controller = Controller::read(simulator);
        let mut controller_change = self.controllers.partition_point(|(at, _)| ahead(server_step, *at) >= 0);
        if !confirmed_teleport {
            if let Some((_, settings)) = self.controllers.get(controller_change.wrapping_sub(1)) {
                settings.restore(simulator);
            }
        }
        // A swimmer can hold the exact same height without a floor. Neither
        // that sample nor its predecessor can establish ground by height.
        let floating = |p: &Predicted| p.motion_state == crate::humanoid_motion::SWIMMING;
        let was_swimming = !confirmed_teleport && (floating(&self.history[index])
            || self.last_server.is_some_and(|(step,_,_)| self.history.iter().rev()
                .find(|p| p.step == step).is_some_and(floating)));
        let level = self.server_grounded(server_step, &pose);
        let settled = !was_swimming && !level && self.on_floor(&pose, simulator.state.half_size[1]);
        let grounded = if was_swimming {
            self.floor = None;
            level && Self::has_support(simulator,pose.center,pose.center[1]-simulator.state.half_size[1])
        } else { settled || level };
        self.observe_block(server_step, &pose, grounded, simulator.walk_speed);
        self.last_server = Some((server_step, pose.center, pose.velocity[1]));
        let mut pose = pose;
        // A removed deck may have supported several steps after the
        // correction. Limit its substitute to the recorded level run.
        let mut deck_end = None;
        let mut deck_jump = None;
        if grounded && !confirmed_teleport && error <= SMOOTH_LIMIT
            && self.history[index].real_support
            && (pose.center[1] - self.history[index].body.center[1]).abs() < FLOOR_SNAP
        {
            let height = self.history[index].body.center[1];
            let end = self.history.iter().enumerate().skip(index + 1).find(|(_,p)|
                !p.real_support || !p.body.grounded || (p.body.center[1]-height).abs() > 1e-5);
            if let Some((i, next)) = end {
                let jump = self.takeoffs.iter().rev().find(|row| row.0 == next.step).copied();
                if !next.body.grounded && (next.motion_state == crate::humanoid_motion::FREEFALL || jump.is_some())
                    && !Self::has_support(simulator, pose.center, pose.center[1]-simulator.state.half_size[1])
                {
                    deck_end = Some(i);
                    deck_jump = jump;
                }
            }
        }
        match self.floor {
            _ if deck_end.is_some() => {
                self.floor = None;
                self.mapped_floor = false;
                self.fallback_scene = Default::default();
            }
            // Settling on the floor: put it on the floor's top.
            Some((top, _)) if settled => pose.center[1] = top + simulator.state.half_size[1],
            _ if grounded => {
                self.remember_floor(simulator, &pose);
            }
            _ => {}
        }
        self.last_error = error;
        let d = [0, 1, 2].map(|i| pose.center[i] - self.history[index].body.center[i]);
        let v = self.history[index].body.velocity;
        let speed2 = v[0] * v[0] + v[2] * v[2];
        if !confirmed_teleport && speed2 > 16.0 && error < 8.0 {
            let along = (d[0] * v[0] + d[2] * v[2]) / speed2 * 240.0;
            if along.is_finite() {
                self.step_offset.0 += along;
                self.step_offset.1 += 1;
            }
        }
        if error.is_finite() {
            self.max_error = self.max_error.max(error);
        }
        let vertical_mismatch = (pose.velocity[1] - predicted.velocity[1]).abs() > VERTICAL_SPEED_TOLERANCE
            || (grounded && !predicted.grounded);
        // A rider can be stopped before the position error grows. Compare
        // against the labeled step, since nearby steps can have other input.
        let at_step = &self.history[index];
        let launch_mismatch = !at_step.body.grounded && at_step.transport != [0.; 2] && [0, 2].into_iter().any(|axis| {
            (pose.velocity[axis] - at_step.body.velocity[axis]).abs() > 0.1
        });
        // A motor can be turning in place. Compare against the labeled
        // step (not a nearby position match) and ignore sub-degree noise.
        // Ordinary walking retains its locally controlled facing.
        let motor_mismatch = pose.rotation.as_mut().is_some_and(|r| {
            let Some(row) = self.movers.iter().rev().find(|(at, ..)| ahead(server_step, *at) >= 0)
                else { return false };
            if row.3.is_none() || !crate::physics_sender::validate_rotation(*r) { return false; }
            // A tilt-only motor leaves yaw to the Humanoid. Merge the
            // labeled heading even when a position error also needs replay.
            // Teleports explicitly replace the whole pose.
            if !confirmed_teleport && row.5.as_ref().is_some_and(|g| g.free_yaw) {
                *r = super::prediction_facing::preserve_yaw(*r, at_step.rotation);
            }
            let delta = r.iter().zip(at_step.rotation).map(|(a,b)| (a-b).powi(2)).sum::<f64>();
            // Squared Frobenius distance between rotations = 8 sin²(angle/2).
            delta > 8. * (0.5_f64.to_radians().sin()).powi(2)
        });
        let correct = error > POSITION_TOLERANCE || vertical_mismatch || launch_mismatch || motor_mismatch;
        let r = |v: [f64; 3]| v.map(|x| (x * 100.0).round() / 100.0);
        self.trace.push_back(serde_json::json!([server_step, current, best as i64 - index as i64, (error * 1000.0).round() / 1000.0,
            r(pose.center), r(predicted.center), (pose.velocity[1] * 10.0).round() / 10.0, grounded,
            correct, predicted.grounded, (predicted.velocity[1] * 10.0).round() / 10.0,
            self.floor.map(|f| (f.0 * 100.0).round() / 100.0)]));
        if self.trace.len() > TRACE_LEN {
            self.trace.pop_front();
        }
        if !correct {
            live_controller.restore(simulator);
            self.matched += 1;
            return Ok(());
        }
        // Reset to the server's state at its step and replay the inputs of
        // every later step.
        self.corrections += 1;
        // At the pose's own step: resetting at the matched step instead
        // would feed the label error back into every later comparison.
        let step_at = server_step;
        let at_step = at_step.clone();
        let deck = deck_end.map(|end| {
            let mut change = self.turns.partition_point(|(at,_)| ahead(step_at,*at)>=0);
            self.history.range(index+1..end).map(|p| {
                if self.turns.get(change).is_some_and(|row|row.0==p.step) { change+=1; }
                let [x,z] = p.exit_base;
                self.turns.get(change.wrapping_sub(1)).and_then(|row|row.1)
                    .unwrap_or(super::SurfaceMotion {
                        linear:[f64::from(x),0.,f64::from(z)],spin:[0.;3],center:[0.;3],
                    })
            }).collect::<Vec<_>>()
        }).unwrap_or_default();
        self.adopt(simulator, &pose, grounded, at_step.rotation);
        let live_rate = simulator.motor_rate;
        let live_elapsed = simulator.motor_elapsed;
        let live_reactions = simulator.reactions.clone();
        if !confirmed_teleport {
            // Replay may start directly on a jump. Its takeoff uses the
            // state before that input, not the airborne state at receipt.
            // Keep the floor cleared: the corrected footprint can differ.
            simulator.motion.state = at_step.motion_state;
            simulator.motion.grip = at_step.grip;
            self.consumed_jump = at_step.consumed_jump;
            simulator.motion.sliding = !grounded && at_step.sliding;
            simulator.reactions.clear();
            simulator.reactions.extend_from_slice(at_step.reactions.as_deref().unwrap_or_default());
        }
        if !confirmed_teleport { simulator.motor_elapsed = at_step.motor_elapsed; }
        if !confirmed_teleport { simulator.motor_rate = at_step.motor_rate; }
        // A correction after launch won't replay the release input. Remove
        // the walking contribution from that step (not the current input)
        // so replay adds steering exactly once. Never create launch drift
        // on a normal jump or carry it through a landing or teleport.
        if !confirmed_teleport && grounded && at_step.body.grounded && error <= SMOOTH_LIMIT {
            simulator.running_base = at_step.transport.map(f64::from);
            simulator.exit_base = at_step.exit_base.map(f64::from);
        }
        if !confirmed_teleport && !grounded && !at_step.body.grounded && at_step.transport != [0.; 2]
            && error <= SMOOTH_LIMIT && self.mover_at(step_at)
                .is_none_or(|(_, axes, _)| axes.vertical_free() || axes.vertical_line())
            && !simulator.free_motion
        {
            simulator.launch_drift = [0, 2].map(|axis| {
                let old = f64::from(at_step.transport[axis / 2]);
                // A matching zero can be steering against the launch.
                // Only a change to zero is an authoritative stop.
                let stopped = pose.velocity[axis] == 0. && at_step.body.velocity[axis] != 0.;
                let steering = at_step.body.velocity[axis] - old;
                let drift = pose.velocity[axis] - steering;
                if stopped || !drift.is_finite() || drift.abs() > 1.0e6 {
                    0.
                } else {
                    drift
                }
            });
        }
        if confirmed_teleport {
            on_teleport(pose.center, simulator);
            self.clear_history();
            self.record_mover(step_at, simulator);
            controller_change = self.controllers.len();
        } else {
            self.history.truncate(index);
            while self.takeoffs.back().is_some_and(|row| ahead(row.0, step_at) > 0) {
                self.takeoffs.pop_back();
            }
            while self.turns.back().is_some_and(|row| ahead(row.0, step_at) > 0) {
                self.turns.pop_back();
            }
        }
        self.push_history(self.snapshot(step_at, simulator));
        let live = current_mover(simulator);
        let live_lift = simulator.vertical_accel;
        let live_yaw = simulator.motor_spin;
        let live_cost = simulator.motor_cost;
        let live_group = simulator.motor_group.clone();
        let mut change = self.movers.partition_point(|(at, ..)| ahead(step_at, *at) >= 0);
        if !confirmed_teleport {
            restore_mover(simulator, self.mover_at(step_at));
            let previous = self.movers.get(change.wrapping_sub(1));
            simulator.vertical_accel = previous.map_or(0., |row| row.2);
            simulator.motor_spin = previous.and_then(|row| row.3);
            simulator.motor_cost = previous.and_then(|row| row.4);
            simulator.motor_group = previous.and_then(|row| row.5.clone());
        }
        // Rebuild the affected contact history. A corrected path can land
        // on a different collider; only reuse samples on the original one.
        self.rebind_supports(simulator);
        let split = self.supports.partition_point(|(at, _)| ahead(step_at, *at) >= 0);
        let mut changes = self.supports.split_off(split);
        let mut support = self.supports.back().and_then(|row| row.1);
        let split = self.transfers.partition_point(|(at,_)| ahead(step_at,*at) >= 0);
        let mut transfers = self.transfers.split_off(split);
        let mut water_change = self.water.partition_point(|(at,_)| ahead(step_at,*at) >= 0);
        let mut pool_change = self.pools.partition_point(|(at,_)| ahead(step_at,*at) >= 0);
        let mut restored_pool = None;
        let mut step = step_at;
        while ahead(current, step) > 0 {
            step = step.wrapping_add(1);
            if self.pools.get(pool_change).is_some_and(|row| row.0 == step) {
                pool_change += 1;
                restored_pool = None;
            }
            if self.water.get(water_change).is_some_and(|row| row.0 == step) {
                water_change += 1;
            }
            if let Some(&(at, settings)) = self.controllers.get(controller_change) {
                if at == step {
                    settings.restore(simulator);
                    controller_change += 1;
                }
            }
            let mut transition = None;
            if let Some(&(at, mover, lift, yaw, cost, ref group)) = self.movers.get(change) {
                if at == step {
                    simulator.vertical_accel = lift;
                    simulator.motor_spin = yaw;
                    simulator.motor_cost = cost;
                    if simulator.motor_group.as_ref().map(std::sync::Arc::as_ptr) != group.as_ref().map(std::sync::Arc::as_ptr) {
                        simulator.motor_elapsed = 0.;
                        simulator.reactions.clear();
                        simulator.motor_group = group.clone();
                    }
                    if mover != current_mover(simulator) { transition = Some(mover); }
                    change += 1;
                }
            }
            if changes.front().is_some_and(|row| row.0 == step) {
                support = changes.pop_front().unwrap().1;
            }
            simulator.replay_support = support;
            let deck_motion = deck_jump.filter(|row| row.0 == step).map(|row| row.1)
                .or_else(|| deck.get(step.wrapping_sub(step_at).wrapping_sub(1) as usize).copied());
            if let Some(motion) = deck_motion {
                self.floor = Some((pose.center[1]-simulator.state.half_size[1], [pose.center[0],pose.center[2]]));
                simulator.replay_support = Some(super::SupportSample {
                    collider: u32::MAX,
                    motion: Some(motion),
                });
            }
            if transfers.front().is_some_and(|row| row.0 == step) {
                simulator.replay_transfer = transfers.pop_front().map(|row| row.1);
            }
            if !confirmed_teleport {
                // Reconciliation runs before recording this frame's scene.
                // No entries means all previous steps were dry, even when
                // a pool arrived in the same frame as the correction.
                simulator.replay_pool = if self.pools.is_empty() {
                    Some(None)
                } else {
                    restored_pool.get_or_insert_with(|| {
                        self.pools.get(pool_change.wrapping_sub(1)).and_then(|row| row.1.restore())
                    }).clone()
                };
                simulator.replay_water = Some(self.water.get(water_change.wrapping_sub(1))
                    .and_then(|row| row.1.clone()));
            }
            let result = self.simulate(simulator, step, transition);
            if deck_motion.is_some() { self.floor = None; }
            simulator.replay_pool = None;
            simulator.replay_water = None;
            simulator.replay_support = None;
            simulator.replay_transfer = None;
            if let Err(error) = result {
                live_controller.restore(simulator);
                simulator.vertical_accel = live_lift;
                simulator.motor_spin = live_yaw;
                simulator.motor_cost = live_cost;
                simulator.motor_group = live_group;
                simulator.motor_rate = live_rate;
                simulator.motor_elapsed = live_elapsed;
                simulator.reactions = live_reactions;
                restore_mover(simulator, live);
                return Err(error);
            }
            self.replayed_steps += 1;
        }
        // A release received after the last simulated step already changed
        // the live body before reconciliation. Replay overwrote that velocity.
        // Unlike a persistent target, a release won't reapply on the next step.
        live_controller.restore(simulator);
        simulator.vertical_accel = live_lift;
        simulator.motor_spin = live_yaw;
        simulator.motor_cost = live_cost;
        if simulator.motor_group.as_ref().map(std::sync::Arc::as_ptr) != live_group.as_ref().map(std::sync::Arc::as_ptr) {
            simulator.reactions = live_reactions;
        }
        simulator.motor_group = live_group;
        simulator.motor_elapsed = live_elapsed;
        if live.is_none() && simulator.mover_velocity.is_some() {
            simulator.release_mover(self.input_at(current.wrapping_add(1)).direction)?;
        } else {
            restore_mover(simulator, live);
        }
        self.correct_view(before, simulator.state.center);
        Ok(())
    }

    /// Whether the next `advance` tick will accept an ordinary-replication
    /// (`step: None`) pose because ISR has been quiet long enough.
    pub fn accepts_replication_pose(&self) -> bool {
        self.ticks_since_isr.saturating_add(1) >= ISR_QUIET_TICKS
    }

    /// Advance the prediction to `target` (the step the newest input frame is
    /// for), reconciling with `server` first. `tick_seconds` is the wall time
    /// since the last tick (visual smoothing only).
    #[cfg(test)]
    pub fn advance(
        &mut self,
        simulator: &mut LivePhysicsSimulator,
        target: u32,
        server: Option<ServerPose>,
        tick_seconds: f64,
        on_teleport: impl FnMut([f64; 3], &mut LivePhysicsSimulator),
    ) -> Result<usize, LivePhysicsError> {
        self.advance_with_context(
            simulator,
            target,
            server,
            tick_seconds,
            false,
            false,
            on_teleport,
        )
    }

    pub(crate) fn advance_with_context(
        &mut self,
        simulator: &mut LivePhysicsSimulator,
        target: u32,
        server: Option<ServerPose>,
        tick_seconds: f64,
        created_simulator: bool,
        reliable_server_pose: bool,
        mut on_teleport: impl FnMut([f64; 3], &mut LivePhysicsSimulator),
    ) -> Result<usize, LivePhysicsError> {
        if self.step.is_none() {
            // First tick for this character: start from its received pose.
            if let Some(pose) = server.as_ref() {
                if !pose.is_valid() {
                    self.rejected_poses += 1;
                    self.step = Some(target);
                    self.seed_history(target, simulator);
                    return Ok(0);
                }
                let dx = simulator.state.center[0] - pose.center[0];
                let dy = simulator.state.center[1] - pose.center[1];
                let dz = simulator.state.center[2] - pose.center[2];
                let jumped = (dx * dx + dy * dy + dz * dz).sqrt() > SUSPECT_DISTANCE;
                let teleport = !created_simulator && (reliable_server_pose || jumped);
                let grounded = if teleport { false } else { simulator.state.grounded };
                if pose.velocity[1].abs() < GROUND_SPEED && grounded {
                    self.remember_floor(simulator, pose);
                } else if teleport {
                    self.floor = None;
                }
                let rotation = simulator.rotation;
                self.adopt(simulator, pose, grounded, rotation);
                if teleport {
                    on_teleport(pose.center, simulator);
                }
                if let Some(step) = pose.step {
                    self.ticks_since_isr = 0;
                    self.last_server = Some((step, pose.center, pose.velocity[1]));
                }
            }
            self.step = Some(target);
            self.seed_history(target, simulator);
            return Ok(0);
        }
        self.ticks_since_isr = self.ticks_since_isr.saturating_add(1);
        // Retire a fallback when its geometry streams in. Do not resurrect
        // a known platform after removal without fresh server evidence.
        if let Some((top, [x, z])) = self.floor.filter(|_| !self.mapped_floor
            && self.fallback_scene.as_ptr() != std::sync::Arc::as_ptr(&simulator.surfaces)) {
            self.check_floor_geometry(simulator, [x, top + simulator.state.half_size[1], z], top);
        }
        if let Some(pose) = server {
            let result = self.reconcile(simulator, pose, on_teleport);
            // Replayed changes belong to the already presented timeline.
            // Clear them here, before genuine new steps can enter and
            // leave a movement state within the same catch-up frame.
            drop(simulator.motion.drain_transitions());
            result?;
        }
        let mut current = self.step.unwrap();
        let gap = ahead(target, current);
        if gap > MAX_CATCH_UP as i32 {
            let skip = target.wrapping_sub(MAX_CATCH_UP);
            self.skipped_steps += u64::from(skip.wrapping_sub(current));
            current = skip;
            self.clear_history();
            self.seed_history(current, simulator);
        }
        let mut stepped = 0;
        self.jumped = false;
        if ahead(target, current) > 0 {
            self.record_mover(current.wrapping_add(1), simulator);
            let pool = &simulator.surfaces.water;
            let prior = self.pools.back().and_then(|(_, old)| match old {
                PoolFrame::Index(index) => Some(index),
                _ => None,
            });
            if prior.map(std::sync::Arc::as_ptr) != pool.as_ref().map(std::sync::Arc::as_ptr) {
                // Allocate no water history for permanently dry scenes.
                if self.pools.is_empty() {
                    self.pools.push_back((self.history.front().map_or(current, |p| p.step), PoolFrame::Dry));
                }
                self.pools.push_back((current.wrapping_add(1),
                    pool.clone().map_or(PoolFrame::Dry, PoolFrame::Index)));
                // Retain at most eight complete scene indices. Older small
                // rectangular pools need only their bounds until history
                // expires. Rebuild once per replay interval, not per step.
                if let Some(i) = self.pools.len().checked_sub(9) {
                    let frame = &mut self.pools[i].1;
                    if let PoolFrame::Index(index) = frame {
                        *frame = PoolFrame::compact(index);
                    }
                }
            }
        }
        while ahead(target, current) > 0 {
            current = current.wrapping_add(1);
            let prior = self.water.back().and_then(|row| row.1.as_ref());
            if let Some(grid) = simulator.streamed_water.as_ref() {
                let p = simulator.state.center;
                let half = simulator.dimensions().root_half;
                if prior.is_none_or(|old| old.revision != grid.revision ||
                    (0..3).any(|i| (p[i]-old.center[i]).abs() > 6. || half[i]+6. > old.requested[i])) {
                    let window = WaterWindow::around(grid,p,half);
                    self.water.push_back((current,Some(std::sync::Arc::new(window))));
                }
            } else if prior.is_some() {
                self.water.push_back((current,None));
            }
            self.jumped |= self.simulate(simulator, current, None)?;
            stepped += 1;
        }
        self.predicted_steps += stepped as u64;
        self.step = Some(current);
        let decay = if tick_seconds.is_finite() && tick_seconds > 0.0 {
            (-tick_seconds / SMOOTH_SECONDS).exp()
        } else {
            1.0
        };
        self.visual_offset = self.visual_offset.map(|v| if (v * decay).abs() < 1e-4 { 0.0 } else { v * decay });
        Ok(stepped)
    }

    /// Added to the predicted pose for display while a correction settles.
    pub fn visual_offset(&self) -> [f64; 3] {
        self.visual_offset
    }

    pub fn report(&self) -> serde_json::Value {
        serde_json::json!({
            "step":self.step,
            "server_poses":self.server_poses,
            "matched":self.matched,
            "corrections":self.corrections,
            "hard_resets":self.hard_resets,
            "stale_poses":self.stale_poses,
            "rejected_poses":self.rejected_poses,
            "replication_poses_ignored":self.replication_poses_ignored,
            "walls":self.blocks,
            "input_move_starts":self.input_starts,
            "server_move_starts":self.server_starts,
            "predicted_steps":self.predicted_steps,
            "replayed_steps":self.replayed_steps,
            "skipped_steps":self.skipped_steps,
            "last_error":self.last_error,
            "max_error":self.max_error,
            "last_lag_steps":self.last_lag,
            "walking_step_offset":(self.step_offset.1 > 0).then(|| self.step_offset.0 / self.step_offset.1 as f64),
            "walking_step_offset_samples":self.step_offset.1,
            "floor":self.floor.map(|f| f.0),
            "inputs":self.inputs.len(),
            "history":self.history.len(),
            "trace":self.trace,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilt_only_motor_reconciles_roll_without_replacing_local_heading() {
        for (roll, offset, replay) in [(0_f64,0.,false),(0.005,0.,false),(0.4,0.,true),(0.4,2.,true)] {
            let mut sim = test_simulator([0.,100.,0.]);
            sim.motor_spin = Some([0.;3]);
            sim.motor_group = super::super::motor_group(&serde_json::json!({
                "yaw_driven":false, "motor_spin":[0.,0.,0.],
                "motor_cost":[[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]],
                "motor_group":[{"speed":[0.,0.,0.],"gain":1000.,"limits":[0.,0.,60.]}]
            })).unwrap();
            let mut rewind = Rewind::default();
            sim.rotation = [0.,0.,1., 0.,1.,0., -1.,0.,0.];
            rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
            let (s,c) = roll.sin_cos();
            let pose = ServerPose { step: Some(100), center:[offset,100.,0.], velocity:[0.;3],
                rotation:Some([c,-s,0., s,c,0., 0.,0.,1.]) };
            rewind.advance(&mut sim,104,None,0.,|_,_|{}).unwrap();
            rewind.advance(&mut sim,104,Some(pose),0.,|_,_|{}).unwrap();
            assert_eq!(rewind.replayed_steps,if replay {4} else {0});
            assert!((sim.rotation[2]-1.).abs()<1e-7);
            assert!((sim.rotation[3]-if replay {s} else {0.}).abs()<1e-7);
            assert!((sim.state.center[0]-offset).abs()<1e-7);
        }
    }

    #[test]
    fn tilt_only_motor_preserves_walking_yaw_in_both_prediction_paths() {
        let mut sim = test_simulator([0.,100.,0.]);
        let intent = serde_json::json!({
            "yaw_driven":false, "motor_spin":[0.,0.,0.],
            "motor_cost":[[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]],
            "motor_group":[{"speed":[0.,0.,3.],"gain":1000.,"limits":[0.,0.,60.]}]
        });
        sim.motor_spin = super::super::motor_spin(&intent).unwrap();
        sim.motor_group = super::super::motor_group(&intent).unwrap();
        let mut local = sim.clone();
        let direction = [1.,0.,0.];
        let walk = super::super::MovementIntent { direction };
        local.advance(0.,walk).unwrap();
        let frame = local.advance(0.05,walk).unwrap();
        assert_eq!(frame.fixed_steps,12);
        let mut rewind = Rewind::default();
        rewind.record_input(1,100,StepInput { direction, jump: None });
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,112,None,0.,|_,_|{}).unwrap();
        for body in [&sim,&local] {
            assert!(body.rotation[2] < -0.4,"missing yaw {:?}",body.rotation);
            assert!(body.rotation[3] > 0.03,"missing tilt {:?}",body.rotation);
        }
        let before = sim.rotation;
        let pose = ServerPose { step: Some(100), center: [0.,100.,3.], velocity: [0.;3], rotation: None };
        rewind.advance(&mut sim,112,Some(pose),0.,|_,_|{}).unwrap();
        assert_eq!(rewind.replayed_steps,12);
        assert_eq!(sim.rotation,before);
    }

    #[test]
    fn motor_spin_replay_reverses_and_restores_pending_speed() {
        let mut sim = test_simulator([0.,100.,0.]);
        let mut rewind = Rewind::default();
        let start = sim.rotation;
        sim.motor_spin = Some([0.,6.,0.]);
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,112,None,0.,|_,_|{}).unwrap();
        assert!((sim.rotation[2] - 0.3_f64.sin()).abs()<1e-7);
        sim.motor_spin = Some([0.,-3.,0.]);
        rewind.advance(&mut sim,124,None,0.,|_,_|{}).unwrap();
        let turned = sim.rotation;
        assert!((turned[2] - 0.15_f64.sin()).abs()<1e-7);
        sim.motor_spin = Some([12.,0.,0.]);
        let pose = ServerPose { step: Some(100), center: [0.,100.,3.], velocity: [0.;3], rotation: Some(start) };
        rewind.advance(&mut sim,124,Some(pose),0.,|_,_|{}).unwrap();
        assert_eq!(rewind.replayed_steps,24);
        assert_eq!(sim.rotation,turned);
        rewind.advance(&mut sim,125,None,0.,|_,_|{}).unwrap();
        assert!((sim.rotation[7] - 0.05_f64.sin()).abs()<1e-7);
    }

    #[test]
    fn yaw_drive_replay_preserves_release_and_pending_lock() {
        let mut sim = test_simulator([0.,100.,0.]);
        sim.state.grounded = false;
        let mut rewind = Rewind::default();
        let start = sim.rotation;
        sim.motor_spin = Some([0.; 3]);
        rewind.record_input(1,100,StepInput { direction: [1.,0.,0.], jump: None });
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,112,None,0.,|_,_|{}).unwrap();
        assert_eq!(sim.rotation,start);
        assert!(sim.state.center[0] > 0.);
        sim.motor_spin = None;
        rewind.advance(&mut sim,124,None,0.,|_,_|{}).unwrap();
        let turned = sim.rotation;
        assert_ne!(turned,start);
        sim.motor_spin = Some([0.; 3]);
        let pose = ServerPose { step: Some(100), center: [0.,100.,3.], velocity: [0.;3], rotation: Some(start) };
        rewind.advance(&mut sim,124,Some(pose),0.,|_,_|{}).unwrap();
        assert_eq!(rewind.replayed_steps,24);
        assert_eq!(sim.rotation,turned);
        rewind.advance(&mut sim,125,None,0.,|_,_|{}).unwrap();
        assert_eq!(sim.rotation,turned);
    }

    #[test]
    fn replay_restores_vertical_force_changes_and_pending_release() {
        let mut sim = test_simulator([0.,100.,0.]);
        sim.state.grounded = false;
        let mut rewind = Rewind::default();
        sim.vertical_accel = sim.gravity;
        rewind.advance(&mut sim, 100, None, 0., |_, _| {}).unwrap();
        rewind.advance(&mut sim, 112, None, 0., |_, _| {}).unwrap();
        assert_eq!(sim.state.center[1], 100.);
        sim.vertical_accel += 120.;
        rewind.advance(&mut sim, 124, None, 0., |_, _| {}).unwrap();
        assert!((sim.state.velocity[1] - 6.).abs() < 1e-7);
        let before = sim.state;
        sim.vertical_accel = 0.;
        let pose = ServerPose { step: Some(100), center: [0.,100.,3.], velocity: [0.;3], rotation: None };
        rewind.advance(&mut sim, 124, Some(pose), 0., |_, _| {}).unwrap();
        assert_eq!(rewind.replayed_steps, 24);
        assert_eq!(sim.state.velocity, before.velocity);
        assert_eq!(sim.state.center[1], before.center[1]);
        assert_eq!(sim.vertical_accel, 0.);
        rewind.advance(&mut sim, 125, None, 0., |_, _| {}).unwrap();
        assert!((sim.state.velocity[1] - (6. - sim.gravity/240.)).abs() < 1e-7);
    }

    #[test]
    fn replay_preserves_gain_changes_and_pending_gain_across_wrap() {
        use crate::humanoid_motion::{MoverAxes, MoverLimit};
        let mut sim = test_simulator([0.,100.,0.]);
        sim.state.grounded = false;
        let mut rewind = Rewind::default();
        let set = |s: &mut LivePhysicsSimulator, gain| {
            let limit = MoverLimit::Axes {
                basis: [[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]],
                caps: [None,Some(0.),Some(0.)], gains: Some([gain,0.,0.]),
            };
            s.set_limited_mover(Some([12.,0.,0.]), MoverAxes::Line([1.,0.,0.]), Some(limit)).unwrap();
        };
        set(&mut sim, 6.);
        let start = u32::MAX - 9;
        rewind.advance(&mut sim, start, None, 0., |_, _| {}).unwrap();
        rewind.advance(&mut sim, 0, None, 0., |_, _| {}).unwrap();
        set(&mut sim, 24.);
        rewind.advance(&mut sim, 10, None, 0., |_, _| {}).unwrap();
        let before = sim.state;
        set(&mut sim, 48.);
        let pose = ServerPose { step: Some(start), center: [0.,100.,3.], velocity: [0.;3], rotation: None };
        rewind.advance(&mut sim, 10, Some(pose), 0., |_, _| {}).unwrap();
        assert_eq!(rewind.replayed_steps, 20);
        assert_eq!(sim.state.velocity, before.velocity);
        assert_eq!(sim.state.center[0], before.center[0]);
        let expected = 12. * (1. - 0.975_f64.powi(10) * 0.9_f64.powi(10));
        assert!((sim.state.velocity[0] - expected).abs() < 1e-8);
        rewind.advance(&mut sim, 11, None, 0., |_, _| {}).unwrap();
        assert!((sim.state.velocity[0] - (expected + 0.2*(12.-expected))).abs() < 1e-8);
    }

    #[test]
    fn releasing_a_drive_present_at_spawn_survives_first_correction() {
        let mut sim = test_simulator([0.,100.,0.]);
        sim.state.grounded = false;
        sim.set_mover_velocity(Some([0.,48.,0.])).unwrap();
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim, 100, None, 0., |_, _| {}).unwrap();
        sim.release_mover([0.;3]).unwrap();
        rewind.advance(&mut sim, 105, None, 0., |_, _| {}).unwrap();
        let before = sim.state;
        let pose = ServerPose { step: Some(100), center: [0.,100.,3.], velocity: [0.,48.,0.], rotation: None };
        rewind.advance(&mut sim, 105, Some(pose), 0., |_, _| {}).unwrap();
        assert_eq!(rewind.replayed_steps, 5);
        assert_eq!(sim.state.velocity, before.velocity);
        assert_eq!(sim.state.center[1], before.center[1]);
    }

    #[test]
    fn resized_character_uses_historical_feet_for_matched_and_corrected_poses() {
        for shift in [0., 3.] {
            let mut sim = test_simulator([0.,2.,0.]);
            sim.leg_height = 1.;
            let mut rewind = Rewind::default();
            let pose = |step, x| ServerPose {
                step: Some(step), center: [x,2.,0.], velocity: [0.;3], rotation: None,
            };
            rewind.advance(&mut sim,100,Some(pose(100,0.)),0.,|_,_|{}).unwrap();
            rewind.advance(&mut sim,108,None,0.,|_,_|{}).unwrap();
            sim.state.half_size = [1.5,3.,1.5];
            sim.leg_height = 2.;
            rewind.advance(&mut sim,112,None,0.,|_,_|{}).unwrap();
            // A pending third size must not affect either simulated interval.
            sim.state.half_size = [2.,4.,2.];
            sim.leg_height = 2.5;
            let pending = Controller::read(&sim);
            rewind.advance(&mut sim,112,Some(pose(104,shift)),0.,|_,_|{}).unwrap();
            assert_eq!(rewind.floor.unwrap().0,0.);
            assert_eq!(rewind.replayed_steps,if shift == 0. { 0 } else { 8 });
            assert_eq!(Controller::read(&sim),pending);
            for p in &rewind.history {
                assert_eq!(p.body.half_size, if p.step <= 108 { [1.,2.,1.] } else { [1.5,3.,1.5] });
            }
        }
    }

    #[test]
    fn snapshot_fill_does_not_retroactively_float_a_falling_body() {
        for correction_at_fill in [false, true] {
            check_snapshot_fill(correction_at_fill);
        }
    }

    fn check_snapshot_fill(correction_at_fill: bool) {
        use crate::collision_world::{Collider, CollisionWorld, ShapeKind};
        use std::sync::Arc;
        let mut sim = test_simulator([0.,10.,0.]);
        sim.state.grounded = false;
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,112,None,0.,|_,_|{}).unwrap();
        assert_eq!(rewind.pools.capacity(), 0);
        let dry_height = sim.state.center[1];
        let mut scene = CollisionWorld::default();
        let pool = Collider::new(ShapeKind::Block,[0.,10.,0.],sim.rotation,[16.;3],false).unwrap();
        scene.water = Some(Arc::new(CollisionWorld::new(vec![pool])));
        sim.set_surfaces(Arc::new(scene));
        let pose = ServerPose { step:Some(100), center:[2.,10.,0.], velocity:[0.;3], rotation:None };
        if correction_at_fill {
            rewind.advance(&mut sim,112,Some(pose),0.,|_,_|{}).unwrap();
            assert_eq!(rewind.replayed_steps,12);
            assert_eq!(sim.state.center[1], dry_height);
            assert_ne!(sim.motion.state, crate::humanoid_motion::SWIMMING);
            return;
        }
        rewind.advance(&mut sim,116,None,0.,|_,_|{}).unwrap();
        let expected = sim.state.center[1];
        assert!(expected < 9.9);
        rewind.advance(&mut sim,116,Some(pose),0.,|_,_|{}).unwrap();
        assert_eq!(rewind.replayed_steps,16);
        assert_eq!(sim.state.center[1],expected);
        assert_eq!(sim.motion.state,crate::humanoid_motion::SWIMMING);
    }

    #[test]
    fn compact_replay_preserves_sloped_water_and_separate_tanks() {
        use crate::collision_world::CollisionWorld;
        use crate::rust_host::geometry::{received_water_shell, terrain_voxels::water::PoolMesh};
        use rove_client_core::physics::Aabb;
        use std::sync::Arc;
        let data = serde_json::json!({"kind":"triangle_mesh","material":2048,
            "vertices":[[-4,-2,-4],[4,-2,-4],[4,6,-4],[-4,-2,4],[4,-2,4],[4,6,4]],
            "triangles":[[0,2,1],[3,4,5],[0,1,4],[0,4,3],[1,2,5],[1,5,4],[2,0,3],[2,3,5]]});
        let shell = received_water_shell(&data, None).unwrap();
        let mut water = CollisionWorld::from_aabbs(&[Aabb::new([8.,0.,0.],[12.,4.,4.]).unwrap()]);
        water.pools.push(PoolMesh::from_shell(&shell).unwrap());
        // A second, oppositely wound shell shares the frame's geometry
        // budget. Its slope must not cancel the first pool's volume.
        let mut other = data.clone();
        for point in other["vertices"].as_array_mut().unwrap() {
            point[0] = serde_json::json!(point[0].as_i64().unwrap() - 16);
        }
        for face in other["triangles"].as_array_mut().unwrap() {
            face.as_array_mut().unwrap().swap(0, 1);
        }
        let second = received_water_shell(&other, None).unwrap();
        water.pools.push(PoolMesh::from_shell(&second).unwrap());
        let original = Arc::new(water);
        let frame = PoolFrame::compact(&original);
        assert_eq!(Arc::strong_count(&original), 1);
        let restored = frame.restore().expect("lost sloped pool").unwrap();
        assert_eq!(restored.pools.len(), 2);
        for (p, expected) in [([0.,2.,0.],0.5), ([0.,3.,0.],0.125),
            ([-16.,2.,0.],0.5), ([-16.,3.,0.],0.125), ([-8.,2.,0.],0.),
            ([0.,1.,0.],0.875), ([6.,2.,2.],0.), ([10.,2.,2.],1.)] {
            let (fraction, _) = restored.water_fraction(p, [1.;3], &mut Vec::new());
            assert!((fraction - expected).abs() < 1e-9, "{p:?}: {fraction}");
        }
    }

    #[test]
    fn replay_preserves_tiled_pools_and_dry_channels() {
        use crate::collision_world::CollisionWorld;
        use rove_client_core::physics::Aabb;
        use std::sync::Arc;
        let mut sim = test_simulator([0.,10.,0.]);
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        for tick in 101..=110 {
            let mut tiles = Vec::new();
            for z in (0..4).rev() {
                for y in 0..2 {
                    for x in [-8., 2., -5., 5.] {
                        let start = [x, 2.+8.*y as f64, -8.+4.*z as f64];
                        tiles.push(Aabb::new(start, [x+3.,start[1]+8.,start[2]+4.]).unwrap());
                    }
                }
            }
            let mut scene = CollisionWorld::default();
            scene.water = Some(Arc::new(CollisionWorld::from_aabbs(&tiles)));
            sim.set_surfaces(Arc::new(scene));
            rewind.advance(&mut sim,tick,None,0.,|_,_|{}).unwrap();
        }
        let frame = &rewind.pools.iter().find(|row| row.0 == 101).unwrap().1;
        let pool = frame.restore().expect("lost tiled scene").unwrap();
        assert_eq!(pool.len(), 2);
        for (x, fraction) in [(-5.,1.), (0.,0.), (2.,0.5), (5.,1.)] {
            assert_eq!(pool.water_fraction([x,10.,0.], [1.;3], &mut Vec::new()).0, fraction);
        }
    }

    #[test]
    fn wide_streamed_replay_preserves_partial_channels_beyond_dense_budget() {
        let mut raw = vec![5u8,0,0,0,0];
        // Alternating shallow and dry columns, with a gap in every Y cell.
        for _ in 0..16384 { raw.extend([193,128,0,128,0]); }
        raw.push(0);
        let compressed = zstd::bulk::compress(&raw,1).unwrap();
        let mut packet = vec![141,1,1,0,0,0];
        packet.extend((compressed.len() as u32).to_le_bytes());
        packet.extend((raw.len() as u32).to_le_bytes());
        packet.extend(compressed);
        let mut grid = crate::save_game::terrain::Liquid::default();
        grid.receive(&packet);
        assert_eq!(grid.cell([0,0,0]),Some([0,128]));
        let window = WaterWindow::around(&grid,[64.;3],[60.,6.,60.]);
        drop(grid);
        for x in [4.,64.,124.] {
            let half = if x==64. {60.} else {4.};
            let depth = window.sample([x,64.,64.],[half,4.,60.],|a,b,h| {
                let (lo,hi) = crate::rust_host::geometry::terrain_voxels::water::slab(a,b,h);
                let widths = [half,4.,60.];
                let p = [x,64.,64.];
                (0..3).map(|i| {
                    (hi[i].min(p[i]+widths[i])-lo[i].max(p[i]-widths[i])).max(0.)/(2.*widths[i])
                }).product()
            }).expect("lost wide replay window");
            assert!((depth-64./255.).abs()<1e-10,"x={x}: {depth}");
        }
    }

    #[test]
    fn streamed_window_refreshes_for_resize_and_preserves_fragmented_edges() {
        use std::sync::Arc;
        let mut raw = vec![3u8,0,0,0,0];
        // Gaps in Y and Z prevent the four channels from merging into
        // fewer than 17 slabs. Keep both rows around z=16 wet.
        for y in 0..8 {
            for z in 0..8 {
                if y%2==0 && z!=2 {
                    for _ in 0..4 { raw.extend([129,0,128,0]); }
                } else {
                    raw.extend([128,7]);
                }
            }
        }
        raw.push(0);
        let compressed = zstd::bulk::compress(&raw,1).unwrap();
        let mut packet = vec![141,1,1,0,0,0];
        packet.extend((compressed.len() as u32).to_le_bytes());
        packet.extend((raw.len() as u32).to_le_bytes());
        packet.extend(compressed);
        let mut grid = crate::save_game::terrain::Liquid::default();
        grid.receive(&packet);
        let mut sim = test_simulator([16.;3]);
        sim.streamed_water = Some(Arc::new(grid));
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,101,None,0.,|_,_|{}).unwrap();
        sim.state.half_size[0] = 14.;
        rewind.advance(&mut sim,103,None,0.,|_,_|{}).unwrap();
        assert_eq!(rewind.water.len(),2);
        let window = rewind.water.back().unwrap().1.as_ref().unwrap();
        assert!(matches!(window.data,WaterData::Cells(_)));
        for x in 0..8 {
            let p = [2.+4.*f64::from(x),18.,16.];
            let depth = window.sample(p,[1.;3],|a,b,h| {
                assert_eq!(a,b);
                assert_eq!(a[0],x);
                assert_eq!(h,[0,255]);
                0.5
            });
            assert_eq!(depth,Some(if x%2==0 {1.} else {0.}));
        }
    }

    #[test]
    fn replay_keeps_wide_streamed_swimmer_wet_after_drain() {
        use std::sync::Arc;
        let raw = [3u8,0,0,0,0,129,255,129,255,0];
        let compressed = zstd::bulk::compress(&raw,1).unwrap();
        let mut packet = vec![141,1,1,0,0,0];
        packet.extend((compressed.len() as u32).to_le_bytes());
        packet.extend((raw.len() as u32).to_le_bytes());
        packet.extend(compressed);
        let mut grid = crate::save_game::terrain::Liquid::default();
        grid.receive(&packet);
        let mut sim = test_simulator([16.;3]);
        sim.state.half_size = [14.,2.,1.];
        sim.state.grounded = false;
        sim.streamed_water = Some(Arc::new(grid));
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,112,None,0.,|_,_|{}).unwrap();
        assert_eq!(sim.motion.state, crate::humanoid_motion::SWIMMING);
        sim.streamed_water = None;
        rewind.advance(&mut sim,116,None,0.,|_,_|{}).unwrap();
        let expected = sim.state;
        let pose = ServerPose { step:Some(100), center:[18.,16.,16.], velocity:[0.;3], rotation:None };
        rewind.advance(&mut sim,116,Some(pose),0.,|_,_|{}).unwrap();
        assert_eq!(rewind.replayed_steps,16);
        assert_eq!(sim.state.velocity,expected.velocity);
        assert_eq!(sim.state.center[1],expected.center[1]);
    }

    #[test]
    fn support_rebind_preserves_long_routes_through_reordered_platforms() {
        use crate::collision_world::CollisionWorld;
        use rove_client_core::physics::Aabb;
        use std::sync::Arc;
        let mut floors: Vec<_> = (0..40).map(|i| {
            let x = f64::from(i) * 10.;
            Aabb::new([x-4.,-1.,-4.],[x+4.,0.,4.]).unwrap()
        }).collect();
        let mut sim = test_simulator([0.,2.,0.]);
        sim.set_surfaces(Arc::new(CollisionWorld::from_aabbs(&floors)));
        let mut rewind = Rewind::default();
        // A transfer into the oldest snapshot is already applied. Keep
        // the preceding pose so all forty transfers are replayable.
        rewind.seed_history(99,&sim);
        for i in 0..40 {
            sim.state.center = [f64::from(i)*10.,2.,0.];
            rewind.simulate(&mut sim,100+i,None).unwrap();
            let sample = rewind.supports.back().unwrap().1.unwrap();
            assert_eq!(sample.collider,i);
            rewind.transfers.push_back((100+i,sample));
        }
        floors.reverse();
        sim.set_surfaces(Arc::new(CollisionWorld::from_aabbs(&floors)));
        rewind.rebind_supports(&mut sim);
        assert_eq!(rewind.transfers.len(),40);
        for (i,(_,sample)) in rewind.supports.iter().enumerate() {
            assert_eq!(sample.unwrap().collider,39-i as u32);
            assert_eq!(rewind.transfers[i].1,sample.unwrap());
        }
        for step in 140..=140+HISTORY_STEPS as u32 {
            rewind.simulate(&mut sim,step,None).unwrap();
        }
        assert!(rewind.transfers.is_empty());
        assert!(rewind.support_shapes.len()<=16);
        assert!(rewind.support_shapes.capacity()<=32);
        assert_eq!(rewind.support_shapes.back().unwrap().0,0);
    }

    #[test]
    fn support_rebind_distinguishes_axle_spin_from_tilt_or_displacement() {
        use crate::collision_world::{Collider, CollisionWorld, ShapeKind};
        use std::sync::Arc;
        let identity = [1.,0.,0.,0.,1.,0.,0.,0.,1.];
        let scene = |rot, center| {
            let roller = Collider::new(ShapeKind::Cylinder,center,rot,[10.,4.,4.],false).unwrap();
            let mut world = CollisionWorld::new(vec![roller]);
            world.set_support_key(0,87);
            Arc::new(world)
        };
        let (s,c) = 0.03_f64.sin_cos();
        for (rotation, center, keep) in [
            ([1.,0.,0.,0.,c,-s,0.,s,c], [0.;3], true),
            ([-1.,0.,0.,0.,1.,0.,0.,0.,-1.], [0.;3], true),
            ([c,-s,0.,s,c,0.,0.,0.,1.], [0.;3], false),
            ([c,0.,s,0.,1.,0.,-s,0.,c], [0.;3], false),
            (identity, [0.,0.,0.1], false),
        ] {
            let mut sim = test_simulator([0.,4.,0.]);
            sim.set_surfaces(scene(identity,[0.;3]));
            let mut rewind = Rewind::default();
            let sample = super::super::SupportSample { collider:0, motion:None };
            rewind.supports.push_back((1,Some(sample)));
            rewind.transfers.push_back((2,sample));
            rewind.support_shapes.push_back((0,*sim.surfaces.collider(0),87));
            sim.set_surfaces(scene(rotation,center));
            rewind.rebind_supports(&mut sim);
            assert_eq!(rewind.supports[0].1.is_some(),keep);
            assert_eq!(!rewind.transfers.is_empty(),keep);
        }
    }

    #[test]
    fn expired_floor_does_not_compete_with_active_contacts_on_rebuild() {
        use crate::collision_world::CollisionWorld;
        use rove_client_core::physics::Aabb;
        use std::sync::Arc;
        let floor = Aabb::new([-4.,-1.,-4.],[4.,0.,4.]).unwrap();
        for transfer_only in [false,true] {
            let mut sim = test_simulator([0.,2.,0.]);
            sim.set_surfaces(Arc::new(CollisionWorld::from_aabbs(&[floor,floor])));
            let mut rewind = Rewind::default();
            let sample = |collider| super::super::SupportSample { collider, motion:None };
            for id in 0..2 {
                rewind.support_shapes.push_back((id,*sim.surfaces.collider(id),0));
            }
            rewind.supports.push_back((0,Some(sample(0))));
            rewind.supports.push_back((1,(!transfer_only).then(|| sample(1))));
            rewind.transfers.push_back((2,sample(1)));
            for step in 0..=HISTORY_STEPS as u32 {
                rewind.push_history(rewind.snapshot(step,&sim));
            }
            assert_eq!(rewind.supports.front().unwrap().0,1);
            sim.set_surfaces(Arc::new(CollisionWorld::from_aabbs(&[floor])));
            rewind.rebind_supports(&mut sim);
            assert_eq!(rewind.support_shapes.len(),1);
            assert_eq!(rewind.transfers.front(),Some(&(2,sample(0))));
            assert_eq!(rewind.supports[0].1,(!transfer_only).then(|| sample(0)));
        }
    }

    #[test]
    fn support_rebind_rejects_many_to_one_matches_without_losing_neighbors() {
        use crate::collision_world::CollisionWorld;
        use rove_client_core::physics::Aabb;
        use std::sync::Arc;
        for neighbors in [1, 20] {
            let floor = |x: f64| Aabb::new([x-2.,-1.,-2.],[x+2.,0.,2.]).unwrap();
            let mut old = vec![floor(0.),floor(0.),floor(0.)];
            old.extend((1..=neighbors).map(|i| floor(i as f64 * 8.)));
            let mut sim = test_simulator([0.,2.,0.]);
            sim.set_surfaces(Arc::new(CollisionWorld::from_aabbs(&old)));
            let mut rewind = Rewind::default();
            for id in 0..old.len() as u32 {
                let sample = super::super::SupportSample {
                    collider:id,
                    motion:Some(super::super::SurfaceMotion {
                        linear:[f64::from(id),0.,0.], spin:[0.;3], center:[0.;3],
                    }),
                };
                rewind.support_shapes.push_back((id,*sim.surfaces.collider(id),0));
                rewind.supports.push_back((id,Some(sample)));
                rewind.transfers.push_back((id,sample));
            }
            for _ in 0..2 {
                sim.set_surfaces(Arc::new(CollisionWorld::from_aabbs(&old[2..])));
                rewind.rebind_supports(&mut sim);
                assert!(rewind.supports.iter().take(3).all(|row| row.1.is_none()));
                assert_eq!(rewind.support_shapes.len(),neighbors);
                assert_eq!(rewind.transfers.len(),neighbors);
                for (i, &(step, sample)) in rewind.transfers.iter().enumerate() {
                    assert_eq!(sample.collider, i as u32 + 1);
                    assert_eq!(sample.motion.unwrap().linear[0], f64::from(step));
                    assert_eq!(rewind.supports[step as usize].1, Some(sample));
                }
            }
        }
    }

    #[test]
    fn support_rebind_rejects_changed_or_ambiguous_geometry() {
        use crate::collision_world::CollisionWorld;
        use rove_client_core::physics::Aabb;
        use std::sync::Arc;
        let floor = Aabb::new([-10.,-1.,-10.],[10.,0.,10.]).unwrap();
        let smaller = Aabb::new([-8.,-1.,-8.],[8.,0.,8.]).unwrap();
        for replacement in [vec![smaller],vec![floor,floor]] {
            let mut sim = test_simulator([0.,2.,0.]);
            sim.set_surfaces(Arc::new(CollisionWorld::from_aabbs(&[floor])));
            let mut rewind = Rewind::default();
            let contact = super::super::SupportSample {collider:0,motion:None};
            rewind.supports.push_back((1,Some(contact)));
            rewind.transfers.push_back((2,contact));
            rewind.support_shapes.push_back((0,*sim.surfaces.collider(0),0));
            sim.set_surfaces(Arc::new(CollisionWorld::from_aabbs(&replacement)));
            rewind.rebind_supports(&mut sim);
            assert_eq!(rewind.supports[0].1,None);
            assert!(rewind.transfers.is_empty());
        }
    }

    #[test]
    fn replay_keeps_fragmented_water_after_the_scene_drains() {
        use crate::collision_world::CollisionWorld;
        use rove_client_core::physics::Aabb;
        use std::sync::Arc;
        let mut sim = test_simulator([0.,10.,0.]);
        sim.state.grounded = false;
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        let mut tiles = Vec::new();
        for x in -8..8 {
            for z in -8..8 {
                let (x,z) = (x as f64*24.,z as f64*24.);
                tiles.push(Aabb::new([x-8.,2.,z-8.],[x+8.,18.,z+8.]).unwrap());
            }
        }
        for tick in 101..=112 {
            let mut scene = CollisionWorld::default();
            scene.water = Some(Arc::new(CollisionWorld::from_aabbs(&tiles)));
            sim.set_surfaces(Arc::new(scene));
            rewind.advance(&mut sim,tick,None,0.,|_,_|{}).unwrap();
        }
        sim.set_surfaces(Arc::new(CollisionWorld::default()));
        rewind.advance(&mut sim,116,None,0.,|_,_|{}).unwrap();
        let frame = &rewind.pools.iter().find(|row| row.0 == 101).unwrap().1;
        let pool = frame.restore().expect("lost fragmented water").unwrap();
        assert_eq!(pool.len(),256);
        for (x,wet) in [(0.,1.), (12.,0.), (168.,1.), (-192.,1.), (-184.,0.5)] {
            assert_eq!(pool.water_fraction([x,10.,0.],[1.;3],&mut Vec::new()).0,wet);
        }
        let expected = sim.state;
        let pose = ServerPose { step:Some(100), center:[2.,10.,0.], velocity:[0.;3], rotation:None };
        rewind.advance(&mut sim,116,Some(pose),0.,|_,_|{}).unwrap();
        assert_eq!(rewind.replayed_steps,16);
        assert_eq!(sim.state.center[1],expected.center[1]);
        assert_eq!(sim.state.velocity,expected.velocity);
    }

    #[test]
    fn replay_keeps_early_swimming_steps_across_repeated_pool_rebuilds() {
        use crate::collision_world::{Collider, CollisionWorld, ShapeKind};
        use std::sync::Arc;
        let mut sim = test_simulator([0.,10.,0.]);
        sim.state.grounded = false;
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        for tick in 101..=112 {
            let pool = Collider::new(ShapeKind::Block, [0.,10.,0.], sim.rotation,
                [tick as f64,16.,16.], false).unwrap();
            let mut scene = CollisionWorld::default();
            scene.water = Some(Arc::new(CollisionWorld::new(vec![pool])));
            sim.set_surfaces(Arc::new(scene));
            rewind.advance(&mut sim,tick,None,0.,|_,_|{}).unwrap();
        }
        assert_eq!(sim.motion.state, crate::humanoid_motion::SWIMMING);
        sim.set_surfaces(Arc::new(CollisionWorld::default()));
        rewind.advance(&mut sim,116,None,0.,|_,_|{}).unwrap();
        assert_eq!(rewind.pools.iter().filter(|(_, f)| matches!(f, PoolFrame::Tanks(_))).count(), 5);
        assert!(rewind.pools.iter().filter(|(_, f)| matches!(f, PoolFrame::Index(_))).count() <= 8);
        let expected = sim.state;
        let pose = ServerPose { step:Some(100), center:[2.,10.,0.], velocity:[0.;3], rotation:None };
        rewind.advance(&mut sim,116,Some(pose),0.,|_,_|{}).unwrap();
        assert_eq!(rewind.replayed_steps,16);
        assert_eq!(sim.state.center[1],expected.center[1]);
        assert_eq!(sim.state.velocity,expected.velocity);
    }

    #[test]
    fn held_swim_jump_replays_before_a_snapshot_pool_drains() {
        use crate::collision_world::{Collider, CollisionWorld, ShapeKind};
        use std::sync::Arc;
        let mut sim = test_simulator([0.,10.,0.]);
        sim.state.grounded = false;
        sim.leg_height = 1.;
        let mut scene = CollisionWorld::default();
        let pool = Collider::new(ShapeKind::Block, [0.,5.375,0.], sim.rotation,
            [12.,10.75,12.], false).unwrap();
        scene.water = Some(Arc::new(CollisionWorld::new(vec![pool])));
        sim.set_surfaces(Arc::new(scene));
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,101,None,0.,|_,_|{}).unwrap();
        let before = sim.state;
        rewind.record_input(1,102,StepInput { direction:[0.;3], jump:Some(50.) });
        rewind.advance(&mut sim,104,None,0.,|_,_|{}).unwrap();
        assert!(!rewind.jumped);
        assert_eq!(sim.state.velocity[1],14.);
        rewind.advance(&mut sim,112,None,0.,|_,_|{}).unwrap();
        assert!(rewind.jumped);
        sim.set_surfaces(Arc::new(CollisionWorld::default()));
        rewind.advance(&mut sim,116,None,0.,|_,_|{}).unwrap();
        let expected = sim.state;
        assert!(expected.velocity[1] > 40., "lost takeoff: {expected:?}");
        let pose = ServerPose { step:Some(101), center:[2.,before.center[1],0.],
            velocity:before.velocity, rotation:None };
        rewind.advance(&mut sim,116,Some(pose),0.,|_,_|{}).unwrap();
        assert_eq!(rewind.replayed_steps,15);
        assert_eq!(sim.state.velocity,expected.velocity);
        assert_eq!(sim.state.center[1],expected.center[1]);
        assert!(!rewind.jumped);
        assert!(!sim.has_water());
    }

    #[test]
    fn swimming_jump_is_consumed_once_across_replay() {
        let mut sim = test_simulator([0.,100.,0.]);
        sim.state.grounded = false;
        sim.apply_humanoid_state(crate::humanoid_motion::SWIMMING.into());
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,101,None,0.,|_,_|{}).unwrap();
        rewind.record_input(1,102,StepInput { direction:[0.;3], jump:Some(50.) });
        rewind.advance(&mut sim,109,None,0.,|_,_|{}).unwrap();
        assert!(rewind.jumped);
        let expected = 50. - 8. * sim.stepper.step_seconds * sim.stepper.gravity;
        assert!((sim.state.velocity[1] - expected).abs() < 1e-8);
        for step in [101,105] {
            let body = rewind.history.iter().find(|p| p.step == step).unwrap().body;
            let mut center = body.center;
            center[2] += 2.;
            let pose = ServerPose { step:Some(step), center, velocity:body.velocity, rotation:None };
            rewind.advance(&mut sim,109,Some(pose),0.,|_,_|{}).unwrap();
            assert_eq!(sim.state.center[2],center[2]);
            assert!(!rewind.jumped);
            assert!((sim.state.velocity[1] - expected).abs() < 1e-8);
        }
    }

    #[test]
    fn replay_uses_historical_camera_turning_speed_and_gravity() {
        let mut sim = test_simulator([0.,100.,0.]);
        let mut rewind = Rewind::default();
        rewind.record_input(1,100,StepInput { direction: [1.,0.,0.], jump: None });
        let start = sim.rotation;
        sim.facing.camera_heading = Some([1.,0.]);
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,108,None,0.,|_,_|{}).unwrap();
        assert_eq!(rewind.controllers.len(),1);
        sim.facing.auto_rotate = false;
        sim.facing.camera_heading = None;
        sim.walk_speed = 4.;
        sim.stepper.gravity = 50.;
        rewind.advance(&mut sim,120,None,0.,|_,_|{}).unwrap();
        assert_eq!(rewind.controllers.len(),2);
        let before = sim.state;
        let turned = sim.rotation;
        assert_ne!(turned,start);
        sim.facing.auto_rotate = true;
        sim.facing.camera_heading = Some([-1.,0.]);
        sim.stepper.gravity = 0.;
        sim.walk_speed = 32.;
        let pending = Controller::read(&sim);
        let pose = ServerPose { step: Some(100), center:[0.,100.,3.], velocity:[0.;3], rotation:Some(start) };
        rewind.advance(&mut sim,120,Some(pose),0.,|_,_|{}).unwrap();
        assert_eq!(rewind.replayed_steps,20);
        assert_eq!(sim.rotation,turned);
        assert_eq!(sim.state.velocity,before.velocity);
        assert_eq!(sim.state.center[..2],before.center[..2]);
        assert_eq!(Controller::read(&sim),pending);
        rewind.advance(&mut sim,121,None,0.,|_,_|{}).unwrap();
        assert!(sim.rotation[2]>0.99);
    }

    #[test]
    fn mover_changes_expire_with_history_across_step_wrap() {
        let mut sim = test_simulator([0.,100.,0.]);
        let mut rewind = Rewind::default();
        for i in 0..(HISTORY_STEPS as u32 + 16) {
            let step = i.wrapping_sub(20);
            sim.walk_speed = i as f64;
            sim.set_mover_velocity(Some([i as f64,0.,0.])).unwrap();
            rewind.record_mover(step, &sim);
            rewind.push_history(rewind.snapshot(step, &sim));
        }
        assert_eq!(rewind.movers.len(), HISTORY_STEPS);
        assert_eq!(rewind.controllers.len(), HISTORY_STEPS);
        assert_eq!(rewind.controllers.front().unwrap().1.walk_speed,16.);
        assert_eq!(rewind.mover_at(u32::MAX).unwrap().0[0], 19.);
        assert_eq!(rewind.mover_at(0).unwrap().0[0], 20.);
        rewind.clear_history();
        assert!(rewind.movers.is_empty());
        assert!(rewind.controllers.is_empty());
    }

    #[test]
    fn correction_does_not_resurrect_a_released_lift_before_its_next_step() {
        for gap in [0, 1] {
            let mut sim = test_simulator([0.,100.,0.]);
            sim.state.grounded = false;
            let mut rewind = Rewind::default();
            rewind.advance(&mut sim, 100, None, 0., |_, _| {}).unwrap();
            sim.set_mover_velocity(Some([0.,48.,0.])).unwrap();
            rewind.advance(&mut sim, 110, None, 0., |_, _| {}).unwrap();
            sim.release_mover([0.;3]).unwrap();
            let pose = ServerPose { step: Some(105), center: [0.,101.,3.],
                velocity: [0.,48.,0.], rotation: None };
            rewind.advance(&mut sim, 110 + gap, Some(pose), 0., |_, _| {}).unwrap();
            assert_eq!(rewind.replayed_steps, 5);
            assert_eq!(sim.mover_velocity, None);
            assert!(sim.state.velocity[1] <= 0., "gap={gap}: {:?}", sim.state);
            rewind.advance(&mut sim, 112, None, 0., |_, _| {}).unwrap();
            assert!((sim.state.velocity[1] + 2. * 196.2 / 240.).abs() < 1e-8);
            assert!(matches!(rewind.movers.back(), Some((111, None, 0., None, None, None))));
        }
    }

    #[test]
    fn replay_releases_vertical_drive_at_the_original_step() {
        let mut sim = test_simulator([0.,100.,0.]);
        sim.state.grounded = false;
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim, 100, None, 0., |_, _| {}).unwrap();
        sim.set_mover_velocity(Some([0.,48.,0.])).unwrap();
        rewind.advance(&mut sim, 110, None, 0., |_, _| {}).unwrap();
        sim.release_mover([0.;3]).unwrap();
        rewind.advance(&mut sim, 120, None, 0., |_, _| {}).unwrap();
        let before = sim.state;
        assert!(before.velocity[1] < 0.);
        let pose = ServerPose { step: Some(105), center: [0.,101.,3.],
            velocity: [0.,48.,0.], rotation: None };
        rewind.advance(&mut sim, 120, Some(pose), 0., |_, _| {}).unwrap();
        assert_eq!(rewind.replayed_steps, 15);
        assert_eq!(sim.mover_velocity, None);
        assert!((sim.state.center[1] - before.center[1]).abs() < 1e-8);
        assert_eq!(sim.state.velocity, before.velocity);
    }

    #[test]
    fn replay_uses_historical_drives_not_the_next_pending_command() {
        use crate::humanoid_motion::MoverAxes;
        let mut sim = test_simulator([0.,100.,0.]);
        sim.state.grounded = false;
        let mut rewind = Rewind::default();
        rewind.advance(&mut sim, 100, None, 0., |_, _| {}).unwrap();
        assert_eq!(rewind.movers.capacity(), 0);
        sim.set_mover_velocity(Some([24.,0.,0.])).unwrap();
        rewind.advance(&mut sim, 110, None, 0., |_, _| {}).unwrap();
        sim.set_mover_target(Some([0.,0.,48.]), MoverAxes::Line([0.,0.,1.])).unwrap();
        rewind.advance(&mut sim, 120, None, 0., |_, _| {}).unwrap();
        assert_eq!(rewind.movers.len(), 2);
        let before = sim.state;
        sim.set_mover_velocity(Some([-60.,0.,0.])).unwrap();
        let pose = ServerPose { step: Some(100), center: [0.,100.,3.],
            velocity: [0.;3], rotation: None };
        rewind.advance(&mut sim, 120, Some(pose), 0., |_, _| {}).unwrap();
        assert_eq!(rewind.replayed_steps, 20);
        assert_eq!(sim.mover_velocity, Some([-60.,0.,0.]));
        assert_eq!(sim.mover_axes, MoverAxes::Full);
        assert!((sim.state.center[0] - before.center[0]).abs() < 1e-8);
        assert!((sim.state.center[2] - before.center[2] - 3.).abs() < 1e-8);
        assert_eq!(sim.state.velocity, before.velocity);
        rewind.advance(&mut sim, 121, None, 0., |_, _| {}).unwrap();
        assert_eq!(sim.state.velocity, [-60.,0.,0.]);
    }

    #[test]
    fn inputs_follow_their_stamped_steps() {
        let mut rewind = Rewind::default();
        let walk = StepInput { direction: [1.0, 0.0, 0.0], jump: None };
        let stop = StepInput::default();
        rewind.record_input(1, 100, stop);
        rewind.record_input(2, 104, walk);
        rewind.record_input(3, 108, stop);
        assert_eq!(rewind.input_at(103), stop);
        assert_eq!(rewind.input_at(104), walk);
        assert_eq!(rewind.input_at(107), walk);
        // The send loop stamped tick 2 a tick later than predicted.
        rewind.restamp(2, 108);
        rewind.restamp(3, 112);
        assert_eq!(rewind.input_at(107), stop);
        assert_eq!(rewind.input_at(108), walk);
        assert_eq!(rewind.input_at(112), stop);
        // Two ticks stamped for one step: the later one is what was sent.
        rewind.restamp(3, 108);
        assert_eq!(rewind.input_at(108), stop);
        assert_eq!(rewind.input_at(104), stop);
        // The same tick recorded again replaces its input.
        rewind.record_input(4, 116, walk);
        rewind.record_input(4, 116, stop);
        assert_eq!(rewind.input_at(200), stop);
    }

    #[test]
    fn local_motor_spin_follows_rotation_only_correction_during_replay() {
        for limited in [false,true] {
            let mut sim = test_simulator([0.,100.,0.]);
            let mut rewind = Rewind::default();
            sim.motor_spin = Some([6.,0.,0.]);
            sim.motor_group = super::super::motor_group(&serde_json::json!({
                "motor_spin":[6.,0.,0.],
                "motor_cost":limited.then_some([[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]]),
                "motor_group":[{"local_spin":[6.,0.,0.],"torque":limited.then_some(240.),
                    "initial":[0.,0.,0.],"resolved":[6.,0.,0.]}]
            })).unwrap();
            rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
            let pose = ServerPose { step: Some(100), center: sim.state.center,
                velocity: sim.state.velocity, rotation: Some([0.,0.,1.,0.,1.,0.,-1.,0.,0.]) };
            rewind.advance(&mut sim,103,None,0.,|_,_|{}).unwrap();
            let speed = if limited { 3. } else { 6. };
            assert!((sim.motor_rate[0]-speed).abs()<1e-7);
            rewind.advance(&mut sim,103,Some(pose),0.,|_,_|{}).unwrap();
            assert_eq!(rewind.replayed_steps,3);
            assert!((sim.motor_rate[2]+speed).abs()<1e-7,"{:?}", sim.motor_rate);
            assert!(sim.motor_rate[0].abs()<1e-7);
        }
    }

    #[test]
    fn relative_motor_spin_turns_with_support_and_replays() {
        let mut sim = test_simulator([0.,100.,0.]);
        let mut rewind = Rewind::default();
        sim.motor_spin = Some([6.,2.,0.]);
        sim.motor_group = super::super::motor_group(&serde_json::json!({
            "motor_spin":[6.,2.,0.],"motor_cost":[[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]],
            "motor_group":[{"relative":[6.,0.,0.],"support":[0.,2.,0.],"torque":null,
                "initial":[0.,0.,0.],"resolved":[6.,2.,0.],"reaction":null}]
        })).unwrap();
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,112,None,0.,|_,_|{}).unwrap();
        let mut center = sim.state.center;
        center[2] += 3.;
        let pose = ServerPose { step: Some(112), center, velocity: sim.state.velocity, rotation: Some(sim.rotation) };
        rewind.advance(&mut sim,124,None,0.,|_,_|{}).unwrap();
        let angle = 2_f64 * 23. / 240.;
        let before = sim.motor_rate;
        assert!((before[0]-6.*angle.cos()).abs()<1e-7,"{before:?}");
        assert!((before[1]-2.).abs()<1e-7);
        assert!((before[2]+6.*angle.sin()).abs()<1e-7);
        rewind.advance(&mut sim,124,Some(pose),0.,|_,_|{}).unwrap();
        assert_eq!(rewind.replayed_steps,12);
        assert_eq!(sim.motor_rate,before);
    }

    #[test]
    fn relative_motor_spin_caps_each_impulse_and_preserves_momentum() {
        let mut sim = test_simulator([0.,100.,0.]);
        sim.motor_group = super::super::motor_group(&serde_json::json!({
            "motor_spin":[0.,14./3.,0.],"motor_cost":[[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]],
            "motor_group":[{"relative":[0.,6.,0.],"support":[0.,2.,0.],"torque":24.,
                "initial":[0.,-2.,0.],"resolved":[0.,14./3.,0.],
                "reaction":["support",[[2.,0.,0.],[0.,2.,0.],[0.,0.,2.]]]}]
        })).unwrap();
        for step in 1..=80 {
            sim.advance_motor([0.;3],1./240.);
            let rate=sim.motor_rate[1];
            assert!((rate-(-2.+step as f64*0.1).min(14./3.)).abs()<1e-7,"{step}: {rate}");
            assert!((rate+2.*sim.reactions[0].rate[1]-2.).abs()<1e-7);
        }
    }

    #[test]
    fn orientation_prediction_shares_reaction_torque_and_rewinds_both_bodies() {
        let mut sim = test_simulator([0.,100.,0.]);
        let mut rewind = Rewind::default();
        let start = sim.rotation;
        sim.motor_spin = Some([0.;3]);
        let row = serde_json::json!({"offset":[0.,0.,0.],"attachment":start,"goal":start,
            "support":[0.,4.,0.],"kind":5,"look":null,"gain":null,"speed_cap":null,"torque":null,
            "reaction":["support",[[3.,0.,0.],[0.,3.,0.],[0.,0.,3.]]]});
        sim.motor_group = super::super::motor_group(&serde_json::json!({
            "motor_spin":[0.,0.,0.],"motor_cost":[[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]],
            "motor_group":[row,row]
        })).unwrap();
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,112,None,0.,|_,_|{}).unwrap();
        assert_eq!(sim.reactions.len(),1);
        assert!((sim.motor_rate[1]-3.).abs()<1e-7, "{:?}",sim.motor_rate);
        assert!((sim.reactions[0].rate[1]-3.).abs()<1e-7);
        let mut center = sim.state.center;
        center[2] += 3.;
        let pose = ServerPose { step: Some(112), center, velocity: sim.state.velocity, rotation: Some(sim.rotation) };
        rewind.advance(&mut sim,124,None,0.,|_,_|{}).unwrap();
        let before = sim.rotation;
        let reference = sim.reactions.clone();
        assert!((before[2]-0.3_f64.sin()).abs()<1e-6,"{before:?}");
        rewind.advance(&mut sim,124,Some(pose),0.,|_,_|{}).unwrap();
        assert_eq!(rewind.replayed_steps,12);
        assert_eq!(sim.rotation,before);
        assert_eq!(sim.reactions,reference);
    }

    #[test]
    fn orientation_prediction_tracks_rotating_reference_across_replay() {
        let mut sim = test_simulator([0.,100.,0.]);
        let mut rewind = Rewind::default();
        let start = sim.rotation;
        sim.motor_spin = Some([0.;3]);
        sim.motor_group = super::super::motor_group(&serde_json::json!({
            "motor_spin":[0.,0.,0.],"motor_cost":[[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]],
            "motor_group":[{"offset":[0.,0.,0.],"attachment":start,"goal":start,
                "support":[0.,3.,0.],"kind":5,"look":null,"gain":null,"speed_cap":null,"torque":null}]
        })).unwrap();
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,112,None,0.,|_,_|{}).unwrap();
        let mut center = sim.state.center;
        center[2] += 3.;
        let pose = ServerPose { step: Some(112), center, velocity: sim.state.velocity, rotation: Some(sim.rotation) };
        rewind.advance(&mut sim,124,None,0.,|_,_|{}).unwrap();
        let before = sim.rotation;
        assert!((before[2]-0.3_f64.sin()).abs()<1e-6,"{before:?}");
        rewind.advance(&mut sim,124,Some(pose),0.,|_,_|{}).unwrap();
        assert_eq!(rewind.replayed_steps,12);
        assert_eq!(sim.rotation,before);
        rewind.advance(&mut sim,132,None,0.,|_,_|{}).unwrap();
        assert!((sim.rotation[2]-0.4_f64.sin()).abs()<1e-6);
    }

    #[test]
    fn legacy_motor_prediction_replays_speed_then_gyro_braking() {
        let mut sim = test_simulator([0.,100.,0.]);
        let mut rewind = Rewind::default();
        let start = sim.rotation;
        let group = |row: serde_json::Value| super::super::motor_group(&serde_json::json!({
            "motor_spin":[0.,0.,0.], "motor_cost":[[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]],
            "motor_group":[row]
        })).unwrap();
        sim.motor_spin = Some([0.; 3]);
        sim.motor_group = group(serde_json::json!({"speed":[8.,10.,0.],"gain":1000.,"limits":[0.,60.,0.]}));
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,112,None,0.,|_,_|{}).unwrap();
        assert!((sim.motor_rate[1]-3.).abs()<1e-7,"{:?}",sim.motor_rate);
        assert_eq!(sim.motor_rate[0],0.);
        sim.motor_group = group(serde_json::json!({"rotation":start,"gain":800.,"damping":40.,"limits":[0.,null,0.]}));
        rewind.advance(&mut sim,124,None,0.,|_,_|{}).unwrap();
        assert!(sim.motor_rate[1]<0.,"{:?}",sim.motor_rate);
        let before = sim.rotation;
        let pose = ServerPose { step: Some(100), center: [0.,100.,3.], velocity: [0.;3], rotation: Some(start) };
        rewind.advance(&mut sim,124,Some(pose),0.,|_,_|{}).unwrap();
        assert_eq!(rewind.replayed_steps,24);
        assert_eq!(sim.rotation,before);
    }

    #[test]
    fn competing_motor_budgets_survive_replay_and_pending_removal() {
        let mut sim = test_simulator([0.,100.,0.]);
        let mut rewind = Rewind::default();
        let start = sim.rotation;
        let group = |second: f64| super::super::motor_group(&serde_json::json!({
            "motor_spin":[0.,12.,0.], "motor_cost":[[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]],
            "motor_group":[[[0.,12.,0.],60.],[[0.,second,0.],20.]]
        })).unwrap();
        sim.motor_spin = Some([0.,12.,0.]);
        sim.motor_group = group(12.);
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,112,None,0.,|_,_|{}).unwrap();
        assert!((sim.motor_rate[1]-4.).abs()<1e-7,"{:?}",sim.motor_rate);
        sim.motor_group = group(-12.);
        rewind.advance(&mut sim,124,None,0.,|_,_|{}).unwrap();
        assert!((sim.motor_rate[1]-6.).abs()<1e-7);
        let before = sim.rotation;
        sim.motor_group = None;
        let pose = ServerPose { step: Some(100), center: [0.,100.,3.], velocity: [0.;3], rotation: Some(start) };
        rewind.advance(&mut sim,124,Some(pose),0.,|_,_|{}).unwrap();
        assert_eq!(rewind.replayed_steps,24);
        assert_eq!(sim.rotation,before);
        assert!(sim.motor_group.is_none());
        rewind.advance(&mut sim,125,None,0.,|_,_|{}).unwrap();
        assert_eq!(sim.motor_rate,[0.,12.,0.]);
    }

    #[test]
    fn finite_motor_rewinds_from_mid_ramp_and_brakes_without_overshoot() {
        let mut sim = test_simulator([0.,100.,0.]);
        let mut rewind = Rewind::default();
        sim.motor_spin = Some([0.,12.,0.]);
        sim.motor_cost = Some([[1.,0.,0.],[0.,1./60.,0.],[0.,0.,1.]]);
        rewind.advance(&mut sim,100,None,0.,|_,_|{}).unwrap();
        rewind.advance(&mut sim,112,None,0.,|_,_|{}).unwrap();
        assert!((sim.motor_rate[1]-3.).abs()<1e-8);
        let mut center = sim.state.center;
        center[2] += 3.;
        let pose = ServerPose { step: Some(112), center, velocity: sim.state.velocity, rotation: Some(sim.rotation) };
        rewind.advance(&mut sim,124,None,0.,|_,_|{}).unwrap();
        sim.motor_spin = Some([0.;3]);
        rewind.advance(&mut sim,132,None,0.,|_,_|{}).unwrap();
        assert!((sim.motor_rate[1]-4.).abs()<1e-8);
        let before = sim.rotation;
        rewind.advance(&mut sim,132,Some(pose),0.,|_,_|{}).unwrap();
        assert_eq!(rewind.replayed_steps,20);
        assert_eq!(sim.rotation,before);
        rewind.advance(&mut sim,152,None,0.,|_,_|{}).unwrap();
        assert_eq!(sim.motor_rate,[0.;3]);
    }

    fn test_simulator(center: [f64; 3]) -> LivePhysicsSimulator {
        use crate::collision_world::CollisionWorld;
        use rove_client_core::physics::BodyState;
        use std::sync::Arc;
        let evidence = super::super::OwnCharacterEvidence {
            binding: super::super::OwnBinding {
                world_generation: 7,
                user_id: 42,
                character_id: 3,
                root_part_id: 6,
            },
            own_player_confirmed: true,
            character_model_confirmed: true,
            humanoid_confirmed: true,
            root_part_confirmed: true,
            root_in_workspace_confirmed: true,
            assembly_root_confirmed: true,
            streaming_region_confirmed: true,
            anchored: Some(super::super::ReceivedFlag {
                value: false,
                source: super::super::EvidenceSource::ServerReplication,
            }),
            network_owner_scope: Some(7),
            server_owner_id: Some(1),
            client_scope: Some(7),
            ownership_granted: Some(super::super::ReceivedFlag {
                value: true,
                source: super::super::EvidenceSource::ServerReplication,
            }),
            server_authority_mode: Some(super::super::ReceivedFlag {
                value: true,
                source: super::super::EvidenceSource::ServerReplication,
            }),
        };
        LivePhysicsSimulator::from_received_arc(
            evidence,
            1,
            0.0,
            BodyState {
                center,
                velocity: [0.0; 3],
                half_size: [1.0, 2.0, 1.0],
                grounded: true,
            },
            196.2,
            16.0,
            Arc::new(CollisionWorld::default()),
        )
        .unwrap()
    }

    fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
        ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
    }

    #[test]
    fn confirmed_teleports_work_across_five_round_trips_including_spawn_seen_and_origin() {
        let lobby = [10.0, 5.0, 10.0];
        let map1 = [100.0, 5.0, 0.0];
        let origin_pad = [0.0, 1.0, 0.0];
        let map2 = [-200.0, 20.0, 50.0];
        let mut sim = test_simulator(lobby);
        let mut rewind = Rewind::default();
        let mut step = 100u32;

        rewind
            .advance(
                &mut sim,
                step,
                Some(ServerPose { step: Some(step), center: lobby, velocity: [0.0; 3], rotation: None }),
                1.0 / 60.0,
                |_, _| {},
            )
            .unwrap();

        let hold_at = |rewind: &mut Rewind, sim: &mut LivePhysicsSimulator, step: &mut u32, center: [f64; 3], ticks: u32| {
            for _ in 0..ticks {
                *step = step.wrapping_add(4);
                let pose = ServerPose { step: Some(step.wrapping_sub(4)), center, velocity: [0.0; 3], rotation: None };
                rewind.advance(sim, *step, Some(pose), 1.0 / 60.0, |_, _| {}).unwrap();
            }
        };

        hold_at(&mut rewind, &mut sim, &mut step, lobby, 40);
        let rejected_before = rewind.rejected_poses;
        step = step.wrapping_add(4);
        rewind
            .advance(
                &mut sim,
                step,
                Some(ServerPose { step: Some(step.wrapping_sub(4)), center: [500.0, 5.0, 0.0], velocity: [0.0; 3], rotation: None }),
                1.0 / 60.0,
                |_, _| {},
            )
            .unwrap();
        assert_eq!(rewind.rejected_poses, rejected_before + 1);
        assert!(dist(sim.state.center, lobby) < 1.0);

        for (index, target) in [map1, lobby, origin_pad, map1, map2].into_iter().enumerate() {
            for _ in 0..CONFIRMATIONS {
                step = step.wrapping_add(4);
                let pose = ServerPose {
                    step: Some(step.wrapping_sub(4)),
                    center: target,
                    velocity: [0.0; 3],
                    rotation: None,
                };
                rewind.advance(&mut sim, step, Some(pose), 1.0 / 60.0, |_, _| {}).unwrap();
            }
            assert!(
                dist(sim.state.center, target) < 2.0,
                "teleport #{} to {:?} was not adopted; sim at {:?} (rejected={}, candidates={})",
                index + 1,
                target,
                sim.state.center,
                rewind.rejected_poses,
                rewind.candidates.len()
            );
            assert!(rewind.candidates.is_empty());
            hold_at(&mut rewind, &mut sim, &mut step, target, 40);
        }
    }

    #[test]
    fn confirmed_teleport_and_hard_reset_clear_stale_floor_and_wall_block() {
        let lobby = [0.0, 100.0, 0.0];
        let mut sim = test_simulator(lobby);
        let mut rewind = Rewind::default();
        let mut step = 100u32;
        let walk_x = StepInput { direction: [1.0, 0.0, 0.0], jump: None };

        rewind.record_input(1, step, walk_x);
        rewind.restamp(1, step);
        rewind
            .advance(
                &mut sim,
                step,
                Some(ServerPose { step: Some(step), center: lobby, velocity: [0.0; 3], rotation: None }),
                1.0 / 60.0,
                |_, _| {},
            )
            .unwrap();

        for _ in 0..12 {
            step = step.wrapping_add(4);
            let pose = ServerPose { step: Some(step.wrapping_sub(4)), center: lobby, velocity: [0.0; 3], rotation: None };
            rewind.advance(&mut sim, step, Some(pose), 1.0 / 60.0, |_, _| {}).unwrap();
        }
        assert!(rewind.floor.is_some(), "expected Lobby floor to be established");
        assert!(rewind.block.is_some(), "expected Lobby wall block to be established");

        let map_pos = [200.0, 10.0, 0.0];
        let mut adopted = Vec::new();
        for _ in 0..CONFIRMATIONS {
            step = step.wrapping_add(4);
            let pose = ServerPose {
                step: Some(step.wrapping_sub(4)),
                center: map_pos,
                velocity: [0.0, -5.0, 0.0],
                rotation: None,
            };
            rewind.advance(&mut sim, step, Some(pose), 1.0 / 60.0, |c, _| adopted.push(c)).unwrap();
        }
        assert_eq!(adopted, vec![map_pos]);
        assert!(rewind.floor.is_none(), "Lobby floor leaked across confirmed teleport: {:?}", rewind.floor);
        assert!(rewind.block.is_none(), "Lobby wall block leaked across confirmed teleport: {:?}", rewind.block);
        assert_eq!(rewind.block_votes, 0);

        for _ in 0..12 {
            step = step.wrapping_add(4);
            let pose = ServerPose { step: Some(step.wrapping_sub(4)), center: map_pos, velocity: [0.0; 3], rotation: None };
            rewind.advance(&mut sim, step, Some(pose), 1.0 / 60.0, |_, _| {}).unwrap();
        }
        assert!(rewind.floor.is_some());
        assert!(rewind.block.is_some());

        for _ in 0..ISR_QUIET_TICKS {
            step = step.wrapping_add(4);
            rewind.advance(&mut sim, step, None, 1.0 / 60.0, |_, _| {}).unwrap();
        }
        step = step.wrapping_add(4);
        let mut step_none_adopted = None;
        rewind
            .advance(
                &mut sim,
                step,
                Some(ServerPose { step: None, center: [300.0, 20.0, 0.0], velocity: [0.0; 3], rotation: None }),
                1.0 / 60.0,
                |c, _| step_none_adopted = Some(c),
            )
            .unwrap();
        assert_eq!(step_none_adopted, Some([300.0, 20.0, 0.0]));
        assert!(rewind.floor.is_none());
        assert!(rewind.block.is_none(), "wall block survived step:None teleport");
        assert_eq!(rewind.block_votes, 0);

        let pos3 = [300.0, 20.0, 0.0];
        for _ in 0..12 {
            step = step.wrapping_add(4);
            let pose = ServerPose { step: Some(step.wrapping_sub(4)), center: pos3, velocity: [0.0; 3], rotation: None };
            rewind.advance(&mut sim, step, Some(pose), 1.0 / 60.0, |_, _| {}).unwrap();
        }
        assert!(rewind.floor.is_some());
        assert!(rewind.block.is_some());

        let ahead_step = step.wrapping_add(40);
        let mut ahead_adopted = None;
        rewind
            .advance(
                &mut sim,
                ahead_step,
                Some(ServerPose { step: Some(ahead_step), center: [400.0, 5.0, 0.0], velocity: [0.0, -5.0, 0.0], rotation: None }),
                1.0 / 60.0,
                |c, _| ahead_adopted = Some(c),
            )
            .unwrap();
        assert_eq!(ahead_adopted, Some([400.0, 5.0, 0.0]));
        assert!(rewind.floor.is_none(), "floor survived server-ahead jump");
        assert!(rewind.block.is_none(), "wall block survived server-ahead jump");
        assert_eq!(rewind.block_votes, 0);
    }

    #[test]
    fn rejected_isr_outliers_do_not_suppress_ordinary_replication_teleports() {
        let start = [10.0, 5.0, 10.0];
        let mut sim = test_simulator(start);
        let mut rewind = Rewind::default();
        let mut step = 100u32;

        rewind
            .advance(
                &mut sim,
                step,
                Some(ServerPose { step: Some(step), center: start, velocity: [0.0; 3], rotation: None }),
                1.0 / 60.0,
                |_, _| {},
            )
            .unwrap();

        for i in 0..ISR_QUIET_TICKS {
            step = step.wrapping_add(4);
            let outlier = if i % 2 == 0 { [900.0, 5.0, 0.0] } else { [-900.0, 5.0, 0.0] };
            rewind
                .advance(
                    &mut sim,
                    step,
                    Some(ServerPose { step: Some(step.wrapping_sub(4)), center: outlier, velocity: [0.0; 3], rotation: None }),
                    1.0 / 60.0,
                    |_, _| {},
                )
                .unwrap();
        }

        let target = [50.0, 10.0, 0.0];
        step = step.wrapping_add(4);
        rewind
            .advance(
                &mut sim,
                step,
                Some(ServerPose { step: None, center: target, velocity: [0.0; 3], rotation: None }),
                1.0 / 60.0,
                |_, _| {},
            )
            .unwrap();
        assert!(
            dist(sim.state.center, target) < 2.0,
            "rejected ISR outliers suppressed step:None replication teleport; sim at {:?}",
            sim.state.center
        );
    }

    #[test]
    fn residual_lobby_pose_within_match_window_after_confirmed_teleport_cannot_snap_back() {
        let lobby = [0.0, 50.0, 0.0];
        let map_pos = [200.0, 10.0, 0.0];
        let mut sim = test_simulator(lobby);
        let mut rewind = Rewind::default();
        let mut step = 100u32;

        rewind
            .advance(
                &mut sim,
                step,
                Some(ServerPose { step: Some(step), center: lobby, velocity: [0.0; 3], rotation: None }),
                1.0 / 60.0,
                |_, _| {},
            )
            .unwrap();
        for _ in 0..20 {
            step = step.wrapping_add(4);
            let pose = ServerPose { step: Some(step.wrapping_sub(4)), center: lobby, velocity: [0.0; 3], rotation: None };
            rewind.advance(&mut sim, step, Some(pose), 1.0 / 60.0, |_, _| {}).unwrap();
        }

        let mut adopted = None;
        for _ in 0..CONFIRMATIONS {
            step = step.wrapping_add(4);
            let pose = ServerPose { step: Some(step.wrapping_sub(4)), center: map_pos, velocity: [0.0; 3], rotation: None };
            rewind.advance(&mut sim, step, Some(pose), 1.0 / 60.0, |c, _| adopted = Some(c)).unwrap();
        }
        assert_eq!(adopted, Some(map_pos));
        assert!(dist(sim.state.center, map_pos) < 2.0);
        assert!(!rewind.server_moving);

        // One residual Lobby ISR pose arriving right after the confirmed teleport
        // must NOT match pre-teleport Lobby history via MATCH_WINDOW and snap back.
        step = step.wrapping_add(4);
        let rejected_before = rewind.rejected_poses;
        rewind
            .advance(
                &mut sim,
                step,
                Some(ServerPose { step: Some(step.wrapping_sub(4)), center: lobby, velocity: [0.0; 3], rotation: None }),
                1.0 / 60.0,
                |_, _| {},
            )
            .unwrap();
        assert_eq!(rewind.rejected_poses, rejected_before + 1);
        assert!(
            dist(sim.state.center, map_pos) < 2.0,
            "residual Lobby pose snapped character back after confirmed teleport: {:?}",
            sim.state.center
        );
    }

    #[test]
    fn duplicate_and_reordered_server_steps_cannot_confirm_teleport() {
        let lobby = [0.0, 10.0, 0.0];
        let outlier = [500.0, 10.0, 0.0];
        let mut sim = test_simulator(lobby);
        let mut rewind = Rewind::default();
        let mut step = 100u32;

        rewind
            .advance(
                &mut sim,
                step,
                Some(ServerPose { step: Some(step), center: lobby, velocity: [0.0; 3], rotation: None }),
                1.0 / 60.0,
                |_, _| {},
            )
            .unwrap();
        for _ in 0..10 {
            step = step.wrapping_add(4);
            let pose = ServerPose { step: Some(step.wrapping_sub(4)), center: lobby, velocity: [0.0; 3], rotation: None };
            rewind.advance(&mut sim, step, Some(pose), 1.0 / 60.0, |_, _| {}).unwrap();
        }

        let dup_step = step;
        for _ in 0..(CONFIRMATIONS + 2) {
            step = step.wrapping_add(4);
            let pose = ServerPose { step: Some(dup_step), center: outlier, velocity: [0.0; 3], rotation: None };
            rewind.advance(&mut sim, step, Some(pose), 1.0 / 60.0, |_, _| {}).unwrap();
        }
        assert!(
            dist(sim.state.center, lobby) < 2.0,
            "duplicate server_step packets must not confirm teleport; sim at {:?}",
            sim.state.center
        );
        assert_eq!(rewind.candidates.len(), 1);
        assert!(rewind.stale_poses >= (CONFIRMATIONS + 1) as u64);

        // An out-of-order older packet during a valid streak must be ignored without clearing the streak.
        let s1 = dup_step.wrapping_add(4);
        let s2 = dup_step.wrapping_add(8);
        let s3 = dup_step.wrapping_add(12);
        step = step.wrapping_add(4);
        rewind
            .advance(&mut sim, step, Some(ServerPose { step: Some(s1), center: outlier, velocity: [0.0; 3], rotation: None }), 1.0 / 60.0, |_, _| {})
            .unwrap();
        assert_eq!(rewind.candidates.len(), 2);
        step = step.wrapping_add(4);
        rewind
            .advance(&mut sim, step, Some(ServerPose { step: Some(dup_step), center: outlier, velocity: [0.0; 3], rotation: None }), 1.0 / 60.0, |_, _| {})
            .unwrap();
        assert_eq!(rewind.candidates.len(), 2);
        step = step.wrapping_add(4);
        rewind
            .advance(&mut sim, step, Some(ServerPose { step: Some(s2), center: outlier, velocity: [0.0; 3], rotation: None }), 1.0 / 60.0, |_, _| {})
            .unwrap();
        assert_eq!(rewind.candidates.len(), 3);
        step = step.wrapping_add(4);
        rewind
            .advance(&mut sim, step, Some(ServerPose { step: Some(s3), center: outlier, velocity: [0.0; 3], rotation: None }), 1.0 / 60.0, |_, _| {})
            .unwrap();
        assert!(dist(sim.state.center, outlier) < 2.0);
        assert!(rewind.candidates.is_empty());
    }

    #[test]
    fn out_of_order_lobby_isr_older_than_candidates_does_not_wipe_confirmation_streak() {
        let lobby = [0.0, 10.0, 0.0];
        let map_pos = [200.0, 10.0, 0.0];
        let mut sim = test_simulator(lobby);
        let mut rewind = Rewind::default();
        let mut step = 100u32;

        rewind
            .advance(
                &mut sim,
                step,
                Some(ServerPose { step: Some(step), center: lobby, velocity: [0.0; 3], rotation: None }),
                1.0 / 60.0,
                |_, _| {},
            )
            .unwrap();
        for _ in 0..10 {
            step = step.wrapping_add(4);
            let pose = ServerPose { step: Some(step.wrapping_sub(4)), center: lobby, velocity: [0.0; 3], rotation: None };
            rewind.advance(&mut sim, step, Some(pose), 1.0 / 60.0, |_, _| {}).unwrap();
        }

        // Advance history ahead so s_old_lobby < s_map1 < s_map2 are all in history.
        let s_old_lobby = step;
        let s_map1 = step.wrapping_add(4);
        let s_map2 = step.wrapping_add(8);
        let s_map3 = step.wrapping_add(12);
        let s_map4 = step.wrapping_add(16);
        for _ in 0..6 {
            step = step.wrapping_add(4);
            rewind.advance(&mut sim, step, None, 1.0 / 60.0, |_, _| {}).unwrap();
        }

        step = step.wrapping_add(4);
        rewind
            .advance(&mut sim, step, Some(ServerPose { step: Some(s_map1), center: map_pos, velocity: [0.0; 3], rotation: None }), 1.0 / 60.0, |_, _| {})
            .unwrap();
        step = step.wrapping_add(4);
        rewind
            .advance(&mut sim, step, Some(ServerPose { step: Some(s_map2), center: map_pos, velocity: [0.0; 3], rotation: None }), 1.0 / 60.0, |_, _| {})
            .unwrap();
        assert_eq!(rewind.candidates.len(), 2);

        // Out-of-order pre-teleport Lobby packet matching Lobby prediction must be treated as stale
        // instead of clearing the newer Map teleport candidates.
        let stale_before = rewind.stale_poses;
        step = step.wrapping_add(4);
        rewind
            .advance(&mut sim, step, Some(ServerPose { step: Some(s_old_lobby), center: lobby, velocity: [0.0; 3], rotation: None }), 1.0 / 60.0, |_, _| {})
            .unwrap();
        assert_eq!(rewind.stale_poses, stale_before + 1);
        assert_eq!(rewind.candidates.len(), 2);

        let mut adopted = None;
        for s in [s_map3, s_map4] {
            step = step.wrapping_add(4);
            rewind
                .advance(&mut sim, step, Some(ServerPose { step: Some(s), center: map_pos, velocity: [0.0; 3], rotation: None }), 1.0 / 60.0, |c, _| adopted = Some(c))
                .unwrap();
        }
        assert_eq!(adopted, Some(map_pos));
        assert!(dist(sim.state.center, map_pos) < 2.0);
        assert!(rewind.candidates.is_empty());
    }

    #[test]
    fn older_than_history_far_isr_after_step_none_teleport_cannot_resurrect_lobby_floor() {
        let lobby = [0.0, 100.0, 0.0];
        let map_pos = [300.0, 10.0, 0.0];
        let mut sim = test_simulator(lobby);
        let mut rewind = Rewind::default();
        let mut step = 100u32;

        rewind
            .advance(
                &mut sim,
                step,
                Some(ServerPose { step: Some(step), center: lobby, velocity: [0.0; 3], rotation: None }),
                1.0 / 60.0,
                |_, _| {},
            )
            .unwrap();
        for _ in 0..ISR_QUIET_TICKS {
            step = step.wrapping_add(4);
            rewind.advance(&mut sim, step, None, 1.0 / 60.0, |_, _| {}).unwrap();
        }

        step = step.wrapping_add(4);
        let teleport_step = step;
        let mut adopted = None;
        rewind
            .advance(
                &mut sim,
                step,
                Some(ServerPose { step: None, center: map_pos, velocity: [0.0; 3], rotation: None }),
                1.0 / 60.0,
                |c, _| adopted = Some(c),
            )
            .unwrap();
        assert_eq!(adopted, Some(map_pos));
        assert!(rewind.floor.is_none());
        assert!(rewind.last_server.is_none());

        // Two older-than-history Lobby ISR poses arriving right after the step:None teleport
        // must NOT resurrect the Lobby floor or reset ticks_since_isr / last_server.
        let quiet_before = rewind.ticks_since_isr;
        for offset in [12u32, 8u32] {
            step = step.wrapping_add(4);
            let stale_lobby = ServerPose {
                step: Some(teleport_step.wrapping_sub(offset)),
                center: lobby,
                velocity: [0.0; 3],
                rotation: None,
            };
            rewind.advance(&mut sim, step, Some(stale_lobby), 1.0 / 60.0, |_, _| {}).unwrap();
        }
        assert!(rewind.floor.is_none(), "stale older-than-history Lobby poses resurrected floor: {:?}", rewind.floor);
        assert!(rewind.last_server.is_none(), "stale older-than-history Lobby poses polluted last_server");
        assert!(rewind.ticks_since_isr > quiet_before);
        assert!(rewind.stale_poses >= 2);
    }

    #[test]
    fn non_jumped_server_ahead_hard_reset_clears_candidates_and_initial_step_none_jump_fires_on_teleport() {
        let lobby = [0.0, 100.0, 0.0];
        let map_pos = [50.0, 10.0, 0.0];

        // 1. Initial advance (step == None) transitioning across a >SUSPECT_DISTANCE jump must invoke
        //    on_teleport and clear grounded rather than inheriting stale Lobby grounded state.
        let mut sim = test_simulator(lobby);
        sim.state.grounded = true;
        let mut rewind = Rewind::default();
        let mut teleported = None;
        rewind
            .advance(
                &mut sim,
                100,
                Some(ServerPose {
                    step: None,
                    center: map_pos,
                    velocity: [0.0; 3],
                    rotation: None,
                }),
                1.0 / 60.0,
                |c, _| teleported = Some(c),
            )
            .unwrap();
        assert_eq!(teleported, Some(map_pos));
        assert!(!sim.state.grounded);
        assert!(rewind.floor.is_none());

        // 2. Non-jumped server-ahead hard reset clears any earlier unconfirmed candidates.
        // Push one outlier candidate at [500, 10, 0] for an existing step 100 in history.
        rewind
            .advance(
                &mut sim,
                102,
                Some(ServerPose {
                    step: Some(100),
                    center: [500.0, 10.0, 0.0],
                    velocity: [0.0; 3],
                    rotation: None,
                }),
                1.0 / 60.0,
                |_, _| {},
            )
            .unwrap();
        assert_eq!(rewind.candidates.len(), 1);

        // Now a valid server-ahead pose arrives near map_pos (jumped == false, step 110 > current 102).
        rewind
            .advance(
                &mut sim,
                102,
                Some(ServerPose {
                    step: Some(110),
                    center: [map_pos[0] + 1.0, map_pos[1], map_pos[2]],
                    velocity: [0.0; 3],
                    rotation: None,
                }),
                1.0 / 60.0,
                |_, _| {},
            )
            .unwrap();
        assert!(
            rewind.candidates.is_empty(),
            "non-jumped server-ahead hard reset must clear stale outlier candidates"
        );
    }

    #[test]
    fn step_none_validates_pose_and_respects_created_simulator_and_resets_isr_quiet_ticks() {
        let origin = [0.0, 10.0, 0.0];

        // 1. Bogus excessive server velocity on initial step.is_none() is rejected.
        let mut sim = test_simulator(origin);
        let mut rewind = Rewind::default();
        let mut teleported = false;
        rewind
            .advance_with_context(
                &mut sim,
                100,
                Some(ServerPose {
                    step: Some(100),
                    center: [50.0, 100.0, 0.0],
                    velocity: [0.0, -5000.0, 0.0],
                    rotation: None,
                }),
                1.0 / 60.0,
                false,
                false,
                |_, _| teleported = true,
            )
            .unwrap();
        assert_eq!(rewind.rejected_poses, 1);
        assert!(!teleported);
        assert_eq!(sim.state.center, origin);

        // 2. created_simulator == true does not treat an embedded lift (> SUSPECT_DISTANCE)
        //    as a teleport or clear spawn groundedness.
        let mut sim = test_simulator([0.0, 18.0, 0.0]);
        sim.state.grounded = true;
        let mut rewind = Rewind::default();
        let mut teleported = false;
        rewind
            .advance_with_context(
                &mut sim,
                100,
                Some(ServerPose {
                    step: None,
                    center: origin,
                    velocity: [0.0; 3],
                    rotation: None,
                }),
                1.0 / 60.0,
                true,
                true,
                |_, _| teleported = true,
            )
            .unwrap();
        assert!(!teleported);
        assert!(sim.state.grounded);

        // 3. !created_simulator with a short (<= 6.0 stud) reliable teleport triggers on_teleport
        //    and clears grounded/floor even when jumped == false.
        let mut sim = test_simulator(origin);
        sim.state.grounded = true;
        let mut rewind = Rewind::default();
        rewind.floor = Some((6.5, [0.0, 0.0]));
        let mut adopted = None;
        let short_tp = [3.0, 10.0, 0.0];
        rewind
            .advance_with_context(
                &mut sim,
                100,
                Some(ServerPose {
                    step: None,
                    center: short_tp,
                    velocity: [0.0; 3],
                    rotation: None,
                }),
                1.0 / 60.0,
                false,
                true,
                |c, _| adopted = Some(c),
            )
            .unwrap();
        assert_eq!(adopted, Some(short_tp));
        assert!(!sim.state.grounded);
        assert!(rewind.floor.is_none());

        // 4. After Rewind::reset(), an initial step:Some pose resets ticks_since_isr = 0 so
        //    an immediate step:None pose on tick 2 is ignored rather than slipping through.
        let mut sim = test_simulator(origin);
        let mut rewind = Rewind::default();
        rewind.reset();
        rewind
            .advance_with_context(
                &mut sim,
                100,
                Some(ServerPose {
                    step: Some(100),
                    center: origin,
                    velocity: [0.0; 3],
                    rotation: None,
                }),
                1.0 / 60.0,
                true,
                false,
                |_, _| {},
            )
            .unwrap();
        rewind
            .advance_with_context(
                &mut sim,
                101,
                Some(ServerPose {
                    step: None,
                    center: [0.0, 4.0, 0.0],
                    velocity: [0.0; 3],
                    rotation: None,
                }),
                1.0 / 60.0,
                false,
                true,
                |_, _| {},
            )
            .unwrap();
        assert_eq!(rewind.replication_poses_ignored, 1);
    }

    #[test]
    fn confirmed_teleport_between_six_and_eight_studs_skips_walking_step_offset() {
        let mut sim = test_simulator([0.0, 10.0, 0.0]);
        let mut rewind = Rewind::default();
        let mut step = 100u32;
        rewind.record_input(1, step, StepInput { direction: [1.0, 0.0, 0.0], jump: None });
        rewind
            .advance(
                &mut sim,
                step,
                Some(ServerPose { step: Some(step), center: [0.0, 10.0, 0.0], velocity: [0.0; 3], rotation: None }),
                1.0 / 60.0,
                |_, _| {},
            )
            .unwrap();
        for tick in 2..=8 {
            step = step.wrapping_add(4);
            rewind.record_input(tick, step, StepInput { direction: [1.0, 0.0, 0.0], jump: None });
            rewind.advance(&mut sim, step, None, 1.0 / 60.0, |_, _| {}).unwrap();
        }
        // Confirm a teleport 7.5 studs away (> SUSPECT_DISTANCE=6.0 even across MATCH_WINDOW, < 8.0) while walking fast.
        let samples_before = rewind.step_offset.1;
        let mut teleports = 0usize;
        let base_step = step.wrapping_sub(12);
        for i in 0..CONFIRMATIONS as u32 {
            let s = base_step.wrapping_add(i);
            let target_idx = rewind.history.iter().position(|p| p.step == s);
            let base = if let Some(idx) = target_idx {
                rewind.history[idx].body.center
            } else {
                sim.state.center
            };
            step = step.wrapping_add(4);
            rewind.record_input(10 + u64::from(i), step, StepInput { direction: [1.0, 0.0, 0.0], jump: None });
            rewind
                .advance(
                    &mut sim,
                    step,
                    Some(ServerPose {
                        step: Some(s),
                        center: [base[0] + 7.5, base[1], base[2]],
                        velocity: [0.0; 3],
                        rotation: None,
                    }),
                    1.0 / 60.0,
                    |_, _| {
                        teleports += 1;
                    },
                )
                .unwrap();
        }
        assert_eq!(teleports, 1, "teleport must confirm before checking step_offset");
        assert_eq!(rewind.corrections, 1);
        assert_eq!(rewind.step_offset.1, samples_before);
    }
}
