//! Bounded local 3D `PathfindingService` and `Path` implementation.
//!
//! Queries live `Workspace` collidable `BasePart`s, `PathfindingModifier`s,
//! `PathfindingLink`s and `Terrain` without expanding untouched part stubs.

#[path = "pathfinding_links.rs"]
mod links;
#[path = "pathfinding_monitor.rs"]
mod monitor;
pub(super) use monitor::refresh;
pub(super) use monitor::Monitor as NavigationMonitor;
#[path = "pathfinding_terrain.rs"]
mod terrain;

use super::{
    cframe::CFrameValue,
    enums,
    sequences::PathWaypoint,
    signals,
    world::{self, World, WorldRef},
};
use mlua::{Lua, MultiValue, Table, Value, Vector};
use serde_json::{json, Value as Json};
use std::{
    cell::RefCell,
    cmp::Ordering,
    collections::{BTreeSet, BinaryHeap, HashMap, HashSet},
    rc::{Rc, Weak},
};

#[cfg(test)]
thread_local! {
    static ROUTE_EXPANSIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
const MAX_EXPANDED_NODES: usize = 16_384;
const MAX_SEARCH_DISTANCE: f64 = 1_024.0;
const MAX_OBSTACLES_IN_QUERY: usize = 8_192;
const MAX_TERRAIN_TRIANGLES: usize = 16_384;
const MAX_WAYPOINTS: usize = 4_096;
const MAX_COST_ENTRIES: usize = 256;
const MAX_LABEL_BYTES: usize = 128;
const MAX_LIVE_PATHS: usize = 512;
/// Start probing weak handles at this population and repeat at least
/// every 32 creations, even without an observed collection.
const PRUNE_THRESHOLD_PATHS: usize = 32;

const STEP_CLIMB: f64 = 2.5;
/// The tallest rise a path walks up without a Jump waypoint. On a Roblox
/// server a box 1.0 stud tall is walked onto and one 1.1 to 5 studs tall
/// needs a Jump (NoPath with AgentCanJump false).
const MAX_STEP_UP: f64 = 1.05;
const MAX_JUMP_HEIGHT: f64 = 7.2;
const MAX_SAFE_DROP: f64 = 48.0;
const BUCKET_SIZE: f64 = 8.0;
// A column has at most one top per obstacle. Reserve distinct keys for
// synthetic goals and off-grid link stops outside that range.
const GOAL_LAYER: u16 = u16::MAX - 1;

const ACTION_WALK: i32 = 0;
const ACTION_JUMP: i32 = 1;
const ACTION_CUSTOM: i32 = 2;
// Private traversal kinds retain the geometry used to find the path. Luau
// sees Walk for each of these; none is a floor segment to interpolate.
const TRUSS: i32 = 3;
const DROP: i32 = 4;
const LEAVE_COLUMN: i32 = 5;
const ENTER_COLUMN: i32 = 6;

/// How far a query endpoint is looked for walkable ground, along each axis:
/// Roblox snaps an endpoint 63 studs above a floor or 63 studs past its edge
/// and gives NoPath at 66 (checked on a Roblox server).
const SNAP_EXTENT: f64 = 64.0;
/// A walkable surface straight above or below an endpoint counts as this much
/// closer than it is. On Roblox a start inside a 20-stud cube snaps to the
/// cube's top while it is up to ~17.2 studs below it, and to the floor beside
/// the cube (10 studs away) from deeper, which puts this between 6.9 and 7.2.
const SNAP_VERTICAL_ALLOWANCE: f64 = 7.0;

// Roblox's ComputeAsync never reports FailStartNotEmpty or FailFinishNotEmpty
// any more: an endpoint inside a part snaps to walkable ground (checked on a
// Roblox server). The values stay so the enum reads like Roblox's.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PathStatusKind {
    Success = 0,
    ClosestOutOfRange = 2,
    FailStartNotEmpty = 3,
    FailFinishNotEmpty = 4,
    NoPath = 5,
}

impl PathStatusKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Success => "Success",
            Self::ClosestOutOfRange => "ClosestOutOfRange",
            Self::FailStartNotEmpty => "FailStartNotEmpty",
            Self::FailFinishNotEmpty => "FailFinishNotEmpty",
            Self::NoPath => "NoPath",
        }
    }

    fn to_json(self) -> Json {
        json!({
            "$enum": {
                "type": "PathStatus",
                "name": self.as_str(),
                "value": self as i32
            }
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AgentParameters {
    radius: f64,
    pub(super) height: f64,
    max_step: f64,
    min_surface_up: f64,
    configuration: Option<Rc<str>>,
    coverage: Option<Rc<Vec<GeneratorRegion>>>,
    materials: Option<Rc<MaterialFilter>>,
    can_jump: bool,
    can_climb: bool,
    navigation_links: bool,
    traversal_types: Option<Rc<BTreeSet<String>>>,
    waypoint_spacing: f64,
    costs: HashMap<String, f64>,
}

impl Default for AgentParameters {
    fn default() -> Self {
        Self {
            radius: 2.0,
            height: 5.0,
            max_step: MAX_STEP_UP,
            min_surface_up: 0.,
            configuration: None,
            coverage: None,
            materials: None,
            can_jump: true,
            can_climb: false,
            navigation_links: false,
            traversal_types: None,
            waypoint_spacing: 4.0,
            costs: HashMap::new(),
        }
    }
}

impl AgentParameters {
    // Nearby step faces may overlap the lower body during an ascent.
    // Keep the upper clearance check even for oversized step settings.
    fn step_band(&self) -> f64 {
        let ordinary = STEP_CLIMB.min(self.height * 0.6);
        // Reserve room for both 0.02 surface tolerances and a nonempty
        // head probe. A shorter agent must not lose a configured step
        // just because it extends above the ordinary leg clearance.
        let configured = self.max_step.min(self.height - 0.08);
        ordinary.max(configured)
    }

    pub(super) fn navigation_default() -> Self {
        Self { navigation_links: true, ..Self::default() }
    }

    pub(super) fn off_route(&self, ctx: &WorldRef, monitor: &mut NavigationMonitor,
        position: [f64; 3], points: &[NavigationWaypoint]) -> bool {
        let xz = |p: [f64; 3]| [p[0], p[2]];
        let p = xz(position);
        // Allow small steering corrections. Test the nearest upcoming
        // segment first, so ordinary updates only examine one segment.
        let limit = (self.radius * 3.).max(6.).powi(2);
        let mut near_column = false;
        for (i, point) in points.iter().enumerate() {
            let a = point.position;
            let b = points.get(i+1).map_or(a, |next| next.position);
            if dist_sq_point_segment_2d(p, xz(a), xz(b)) > limit { continue; }
            near_column = true;
            // Vertical links, stairs and sloped segments cover a range of
            // heights. Normal steering never needs a separate floor query.
            if position[1] >= a[1].min(b[1]) - STEP_CLIMB
                && position[1] <= a[1].max(b[1]) + STEP_CLIMB {
                return false;
            }
        }
        if !near_column { return !points.is_empty(); }

        // A vertical separation alone may just be a jump. Unlike endpoint
        // snapping, require a supporting surface directly under the feet.
        let [x, y, z] = position;
        if monitor.in_clear_air(position) {
            return false;
        }
        let bounds = Bounds {
            low: [x - self.radius, y - MAX_STEP_UP, z - self.radius],
            high: [x + self.radius, y + self.height, z + self.radius],
        };
        #[cfg(test)]
        LANDING_PROBES.with(|count| count.set(count.get() + 1));
        NavWorld::build_for(ctx, self, bounds, Some(&[])).is_some_and(|nav| {
            // Cache only a proven empty volume, never a negative search
            // caused by agent height, costs or clearance. The point probe
            // needs a solid directly under the feet, regardless of radius.
            // Reuse the horizontal area already collected by NavWorld.
            // Stay inside its edges to exclude tangencies outside the query.
            let reach = (2. * self.radius + 1.).min(12.);
            let mut air = Bounds {
                low: [x - reach, y - 12., z - reach],
                high: [x + reach, y + 12., z + reach],
            };
            for solid in &nav.solids {
                let b = solid.bounds;
                if b.high[0] < air.low[0] - 1e-4 || b.low[0] > air.high[0] + 1e-4
                    || b.high[2] < air.low[2] - 1e-4 || b.low[2] > air.high[2] + 1e-4 {
                    continue;
                }
                // Clip around nearby walls and ledges without treating
                // them as a landing directly under the current follower.
                if b.high[0] < x - 1e-4 {
                    air.low[0] = air.low[0].max(b.high[0] + 1e-4);
                } else if b.low[0] > x + 1e-4 {
                    air.high[0] = air.high[0].min(b.low[0] - 1e-4);
                } else if b.high[2] < z - 1e-4 {
                    air.low[2] = air.low[2].max(b.high[2] + 1e-4);
                } else if b.low[2] > z + 1e-4 {
                    air.high[2] = air.high[2].min(b.low[2] - 1e-4);
                } else if b.high[1] < y - MAX_STEP_UP {
                    air.low[1] = air.low[1].max(b.high[1] + MAX_STEP_UP + 1e-4);
                } else if b.low[1] > y + 0.08 {
                    air.high[1] = air.high[1].min(b.low[1] - 0.08 - 1e-4);
                } else {
                    return nav.supporting_storey(position, MAX_STEP_UP, 0.08, self).is_some();
                }
            }
            monitor.remember_air(air);
            false
        })
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static LANDING_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Debug, PartialEq)]
struct ComputedWaypoint {
    position: [f64; 3],
    action: i32,
    label: Vec<u8>,
}

struct PathRecord {
    world: Weak<RefCell<World>>,
    params: Rc<AgentParameters>,
    status: PathStatusKind,
    // Clones share immutable geometry. Recomputing replaces the entire
    // route while occlusion state and subscriptions stay per instance.
    waypoints: Rc<[ComputedWaypoint]>,
    occluded: Vec<monitor::Block>,
    checked: u64,
}

#[derive(Default)]
struct PathRegistryState {
    queries: Vec<RouteQuery>,
    query_epoch: u64,
    query_cursor: Option<(world::SyncCursor, world::HeaderMark)>,
    query_rigs: Option<Box<monitor::RigFilter>>,
    #[cfg(test)]
    query_rig_builds: usize,
    #[cfg(test)]
    searches: usize,
    prune_marker: Option<(usize, u64, Table)>,
    #[cfg(test)]
    handle_probes: usize,
    #[cfg(test)]
    registry_visits: usize,
    next_id: u64,
    paths: HashMap<(usize, String), PathRecord>,
    monitor: monitor::Monitor,
}

type PathRegistry = Rc<RefCell<PathRegistryState>>;

impl PathRegistryState {
    fn prune_queries(&mut self) {
        self.queries.retain(|q| self.paths.contains_key(&q.key));
        if self.queries.is_empty() {
            self.query_cursor = None;
            self.query_rigs = None;
        }
    }
}

// Count retained route and monitor buffers, not temporary search grids.
pub(super) fn storage_bytes(lua: &Lua, ctx: &WorldRef) -> usize {
    use std::mem::size_of;
    let Some(reg) = lua.app_data_ref::<PathRegistry>() else { return 0 };
    let Ok(state) = reg.try_borrow() else { return 0 };
    let mut seen_params = HashSet::new();
    let mut seen_routes = HashSet::new();
    let rigs = state.query_rigs.as_ref().filter(|_| state.queries.last()
        .is_some_and(|q| q.key.0 == world_key(ctx))).map_or(0, |r| r.storage_bytes());
    rigs + state.monitor.storage_bytes(world_key(ctx)) + state.paths.iter().filter(|((owner, _), route)| {
        *owner == world_key(ctx) && std::ptr::eq(route.world.as_ptr(), Rc::as_ptr(ctx))
    }).map(|(_, route)| {
        let mut bytes = route.occluded.capacity() * size_of::<monitor::Block>();
        if Rc::strong_count(&route.params) == 1 || seen_params.insert(Rc::as_ptr(&route.params)) {
            let costs = &route.params.costs;
            bytes += costs.capacity() * size_of::<(String, f64)>()
                + costs.keys().map(String::capacity).sum::<usize>();
        }
        if Rc::strong_count(&route.waypoints) == 1 || seen_routes.insert(route.waypoints.as_ptr()) {
            bytes += route.waypoints.len() * size_of::<ComputedWaypoint>()
                + route.waypoints.iter().map(|p| p.label.capacity()).sum::<usize>();
        }
        bytes
    }).sum::<usize>()
}

pub(super) fn forget(lua: &Lua, ctx: &WorldRef, id: &str) {
    let Some(reg) = lua.app_data_ref::<PathRegistry>() else { return };
    let mut state = reg.borrow_mut();
    state.paths.remove(&(world_key(ctx), id.to_owned()));
    state.prune_queries();
    if state.paths.is_empty() {
        state.queries = Vec::new();
        state.prune_marker = None;
        state.monitor = monitor::Monitor::default();
    }
    if state.paths.capacity() > state.paths.len().saturating_mul(4).max(16) {
        state.paths.shrink_to_fit();
    }
}

fn err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(message.into())
}

fn world_key(ctx: &WorldRef) -> usize {
    Rc::as_ptr(ctx) as usize
}

fn registry(lua: &Lua) -> mlua::Result<PathRegistry> {
    if let Some(reg) = lua.app_data_ref::<PathRegistry>() {
        return Ok(reg.clone());
    }
    let reg = Rc::new(RefCell::new(PathRegistryState::default()));
    lua.set_app_data(reg.clone());
    Ok(reg)
}

fn read_vec3(value: &Value, name: &str) -> mlua::Result<[f64; 3]> {
    match value {
        Value::Vector(v) => {
            let coords = [v.x() as f64, v.y() as f64, v.z() as f64];
            if coords.iter().all(|c| c.is_finite() && c.abs() <= 1_000_000.0) {
                Ok(coords)
            } else {
                Err(err(format!("{name} must have finite coordinates")))
            }
        }
        _ => Err(err(format!("{name} must be a Vector3"))),
    }
}

fn parse_agent_parameters(value: Option<Value>) -> mlua::Result<AgentParameters> {
    let mut params = AgentParameters::default();
    let Some(value) = value else {
        return Ok(params);
    };
    if matches!(value, Value::Nil) {
        return Ok(params);
    }
    let Value::Table(table) = value else {
        return Err(err("agentParameters must be a table or nil"));
    };

    let read_positive_finite = |table: &Table, key: &str| -> mlua::Result<Option<f64>> {
        let raw: Value = table.get(key)?;
        match raw {
            Value::Nil => Ok(None),
            Value::Number(n) if n.is_finite() && n > 0.0 => Ok(Some(n)),
            Value::Integer(n) if n > 0 => Ok(Some(n as f64)),
            _ => Err(err(format!("{key} must be a finite positive number"))),
        }
    };

    if let Some(radius) = read_positive_finite(&table, "AgentRadius")? {
        if radius > 128.0 {
            return Err(err("AgentRadius exceeds maximum supported size"));
        }
        params.radius = radius;
    }
    if let Some(height) = read_positive_finite(&table, "AgentHeight")? {
        if height > 256.0 {
            return Err(err("AgentHeight exceeds maximum supported size"));
        }
        params.height = height;
    }
    match table.get::<Value>("AgentCanJump")? {
        Value::Nil => {}
        Value::Boolean(b) => params.can_jump = b,
        _ => return Err(err("AgentCanJump must be a boolean")),
    }
    match table.get::<Value>("AgentCanClimb")? {
        Value::Nil => {}
        Value::Boolean(b) => params.can_climb = b,
        _ => return Err(err("AgentCanClimb must be a boolean")),
    }
    match table.get::<Value>("WaypointSpacing")? {
        Value::Nil => {}
        Value::Number(n) if !n.is_nan() && n > 0.0 => params.waypoint_spacing = n,
        Value::Integer(n) if n > 0 => params.waypoint_spacing = n as f64,
        _ => return Err(err("WaypointSpacing must be a positive number or math.huge")),
    }
    match table.get::<Value>("Costs")? {
        Value::Nil => {}
        Value::Table(costs_table) => {
            params.costs = parse_navigation_costs(&costs_table)?;
        }
        _ => return Err(err("Costs must be a table")),
    }
    Ok(params)
}

#[test]
fn object_value_keeps_computed_path_alive_until_last_reference_is_removed() -> mlua::Result<()> {
    let (lua, ctx, _sched) = super::pathfinding_tests::setup();
    lua.load(r#"
        service=game:GetService("PathfindingService")
        workspace.Terrain:FillBlock(CFrame.new(0,-2,0),Vector3.new(64,4,16),Enum.Material.Grass)
        local path=service:CreatePath()
        path:ComputeAsync(Vector3.new(-20,1,0),Vector3.new(20,1,0))
        assert(path.Status==Enum.PathStatus.Success)
        count=#path:GetWaypoints()
        first=Instance.new("ObjectValue",workspace)
        first.Value=path
        second=first:Clone()
        function churn()
            for i=1,64 do service:CreatePath() end
        end
    "#).exec()?;
    let collect = || -> mlua::Result<()> {
        lua.gc_collect()?;
        lua.gc_collect()?;
        lua.load("churn()").exec()
    };
    collect()?;
    lua.load(r#"
        assert(first.Value and first.Value==second.Value,"lost referenced path")
        assert(#first.Value:GetWaypoints()==count)
        first.Value=nil
    "#).exec()?;
    collect()?;
    lua.load(r#"
        assert(second.Value and second.Value.Status==Enum.PathStatus.Success)
        assert(second.Value:CheckOcclusionAsync(1)==-1)
        second.Value=service:CreatePath()
    "#).exec()?;
    let replacement = registry(&lua)?.borrow().next_id;
    collect()?;
    assert!(!ctx.borrow().nodes.is_live("__path_1"));
    lua.load("assert(second.Value.Status==Enum.PathStatus.NoPath); second:Destroy()").exec()?;
    collect()?;
    assert!(!ctx.borrow().nodes.is_live(&format!("__path_{replacement}")));
    Ok(())
}

#[test]
fn alternating_routes_reuse_searches_without_reusing_recomputed_sources() -> mlua::Result<()> {
    let (lua,ctx,_sched) = super::pathfinding_tests::setup();
    lua.load(r#"
        floor=Instance.new("Part",workspace)
        floor.Anchored=true
        floor.Size=Vector3.new(256,1,20)
        floor.Position=Vector3.new(0,-.5,0)
        service=game:GetService("PathfindingService")
        function compute(p,x)
            p:ComputeAsync(Vector3.new(x,1,0),Vector3.new(-x,1,0))
            local w=p:GetWaypoints()
            assert(w[1].Position.X==x and w[#w].Position.X==-x)
        end
        routes={}
        for i=1,32 do
            routes[i]=service:CreatePath()
            compute(routes[i],i%2==0 and 100 or -100)
        end
    "#).exec()?;
    let reg=registry(&lua)?;
    assert_eq!(reg.borrow().searches,2);
    assert_eq!(reg.borrow().queries.len(),2);
    let before=storage_bytes(&lua,&ctx);
    lua.load(r#"
        compute(routes[31],-20)
        compute(routes[32],20)
        compute(routes[1],-100)
        compute(routes[2],100)
        assert(routes[31]:GetWaypoints()[1].Position.X==-20)
        for i=3,14 do compute(routes[i],i*2) end
    "#).exec()?;
    assert_eq!(reg.borrow().queries.len(),MAX_RECENT_QUERIES);
    let searches = reg.borrow().searches;
    lua.load("compute(routes[15],28); compute(routes[16],6)").exec()?;
    assert_eq!(reg.borrow().searches,searches+1,"newest route should hit, oldest should miss");
    lua.load(r#"
        floor:Destroy()
        for i=1,2 do
            local x=i==1 and 28 or 6
            routes[i]:ComputeAsync(Vector3.new(x,1,0),Vector3.new(-x,1,0))
            assert(routes[i].Status==Enum.PathStatus.NoPath)
        end
    "#).exec()?;
    assert!(storage_bytes(&lua,&ctx)>before);
    let state = reg.borrow();
    assert_eq!(state.queries.len(),2);
    assert!(state.queries.iter().all(|q|
        state.paths[&q.key].status == PathStatusKind::NoPath));
    Ok(())
}

#[test]
fn blocked_route_retries_notice_opening_and_closing_a_passage() -> mlua::Result<()> {
    let (lua,_ctx,_sched) = super::pathfinding_tests::setup();
    lua.load(r#"
        local floor=Instance.new("Part",workspace)
        floor.Anchored=true
        floor.Size=Vector3.new(128,1,20)
        floor.Position=Vector3.new(0,-.5,0)
        wall=Instance.new("Part",workspace)
        wall.Anchored=true
        wall.Size=Vector3.new(6,32,40)
        wall.Position=Vector3.new(0,14,0)
        local service=game:GetService("PathfindingService")
        paths={}
        function retry(open)
            for i=1,8 do
                local p=paths[i] or service:CreatePath()
                paths[i]=p
                p:ComputeAsync(Vector3.new(-40,1,0),Vector3.new(40,1,0))
                assert(p.Status==(open and Enum.PathStatus.Success or Enum.PathStatus.NoPath))
                assert((#p:GetWaypoints()>0)==open)
            end
        end
        retry(false)
    "#).exec()?;
    let reg=registry(&lua)?;
    assert_eq!(reg.borrow().searches,1);
    lua.load("wall.Position=Vector3.new(0,14,60); retry(true)").exec()?;
    assert_eq!(reg.borrow().searches,2);
    lua.load("wall.Position=Vector3.new(0,14,0); retry(false)").exec()?;
    assert_eq!(reg.borrow().searches,3);
    Ok(())
}

#[test]
fn independently_computed_routes_share_only_unchanged_queries() -> mlua::Result<()> {
    let (lua,ctx,_sched) = super::pathfinding_tests::setup();
    lua.load(r#"
        floor=Instance.new("Part",workspace)
        floor.Anchored=true
        floor.Size=Vector3.new(256,1,20)
        floor.Position=Vector3.new(0,-.5,0)
        service=game:GetService("PathfindingService")
        function route(cost)
            local p=service:CreatePath({Costs={Ice=cost,Mud=3},WaypointSpacing=2})
            p:ComputeAsync(Vector3.new(-100,1,0),Vector3.new(100,1,0))
            return p
        end
        rig=Instance.new("Model",workspace)
        Instance.new("Humanoid",rig)
        limb=Instance.new("Part",rig)
        limb.Anchored=true
        limb.Size=Vector3.new(4,20,30)
        paths={route(math.huge)}
        assert(#paths[1]:GetWaypoints()>=90)
    "#).exec()?;
    let one = storage_bytes(&lua,&ctx);
    lua.load("for i=2,33 do paths[i]=route(math.huge) end").exec()?;
    assert_eq!(storage_bytes(&lua,&ctx),one);
    assert_eq!(registry(&lua)?.borrow().searches,1);
    lua.load(r#"
        for i=1,16 do
            floor.Color=Color3.fromRGB(i,0,0)
            floor.Transparency=i/20
            paths[1]:ComputeAsync(Vector3.new(-100,1,0),Vector3.new(100,1,0))
            assert(paths[1].Status==Enum.PathStatus.Success)
        end
    "#).exec()?;
    assert_eq!(registry(&lua)?.borrow().searches,1,"cosmetic changes forced new searches");
    lua.load(r#"
        for i=1,16 do
            limb.Position=Vector3.new(i,5,0)
            paths[1]:ComputeAsync(Vector3.new(-100,1,0),Vector3.new(100,1,0))
            assert(paths[1].Status==Enum.PathStatus.Success)
        end
    "#).exec()?;
    assert_eq!(registry(&lua)?.borrow().searches,1,"rig motion forced new searches");
    assert_eq!(registry(&lua)?.borrow().query_rig_builds,1,"rebuilt rigs every frame");
    assert!(storage_bytes(&lua,&ctx)>one);
    lua.load("paths[1]:Destroy(); paths[1]=paths[33]; paths[33]=nil").exec()?;
    assert!(registry(&lua)?.borrow().query_rigs.is_none());
    assert_eq!(storage_bytes(&lua,&ctx),one);
    lua.load(r#"
        local socket=Instance.new("Attachment",limb)
        local link=Instance.new("PathfindingLink",workspace)
        link.Attachment0=socket
        link.Attachment1=Instance.new("Attachment",floor)
        assert(route(math.huge).Status==Enum.PathStatus.Success)
        limb.Position=Vector3.new(17,5,0)
        assert(route(math.huge).Status==Enum.PathStatus.Success)
        socket.Position=Vector3.xAxis
        assert(route(math.huge).Status==Enum.PathStatus.Success)
        link:Destroy()
    "#).exec()?;
    assert_eq!(registry(&lua)?.borrow().searches,4,"moving link reused an old search");
    lua.load(r#"
        limb.Parent=workspace
        assert(route(math.huge).Status==Enum.PathStatus.NoPath)
        limb.Parent=rig
        assert(route(math.huge).Status==Enum.PathStatus.Success)
        floor.Material=Enum.Material.Ice
        floor.Transparency=0
        assert(route(math.huge).Status==Enum.PathStatus.NoPath)
        assert(route(1).Status==Enum.PathStatus.Success)
        assert(route(math.huge).Status==Enum.PathStatus.NoPath)
        assert(paths[1].Status==Enum.PathStatus.Success)
        paths[1]:ComputeAsync(Vector3.new(-100,1,0),Vector3.new(100,1,0))
        assert(paths[1].Status==Enum.PathStatus.NoPath)
        assert(paths[2].Status==Enum.PathStatus.Success)
        local a,b=Vector3.new(-20,1,0),Vector3.new(20,1,0)
        local smooth=service:FindPathAsync(a,b)
        assert(smooth.Status==Enum.PathStatus.Success)
        local short=service:ComputeSmoothPathAsync(a,b,10)
        assert(short.Status==Enum.PathStatus.ClosestOutOfRange)
        local reverse=service:FindPathAsync(b,a)
        assert(reverse:GetWaypoints()[1].Position.X==20)
        assert(service:FindPathAsync(a,b):GetWaypoints()[1].Position.X==-20)
    "#).exec()
}

#[test]
fn cloned_route_buffers_are_shared_until_recomputed() -> mlua::Result<()> {
    let (lua,ctx,_sched) = super::pathfinding_tests::setup();
    lua.load(r#"
        local floor=Instance.new("Part",workspace)
        floor.Anchored=true
        floor.Size=Vector3.new(256,1,20)
        floor.Position=Vector3.new(0,-.5,0)
        p=game:GetService("PathfindingService"):CreatePath({
            Costs={Ice=math.huge,Mud=3},WaypointSpacing=2
        })
        p:ComputeAsync(Vector3.new(-100,1,0),Vector3.new(100,1,0))
        n=#p:GetWaypoints()
        assert(n>=90,tostring(n))
    "#).exec()?;
    let one = storage_bytes(&lua,&ctx);
    assert!(one>0);
    lua.load("copies={}; for i=1,32 do copies[i]=p:Clone() end").exec()?;
    let many = storage_bytes(&lua,&ctx);
    assert_eq!(many,one,"clones duplicated navigation buffers");
    {
        let reg = registry(&lua)?;
        let state = reg.borrow();
        let original = state.paths.values().next().unwrap();
        assert_eq!(Rc::strong_count(&original.waypoints),33);
        assert_eq!(Rc::strong_count(&original.params),33);
    }
    lua.load(r#"
        p:Destroy()
        copies[1]:ComputeAsync(Vector3.new(-5,1,0),Vector3.new(5,1,0))
        assert(#copies[1]:GetWaypoints()<n and #copies[2]:GetWaypoints()==n)
    "#).exec()?;
    assert!(storage_bytes(&lua,&ctx)>one);
    lua.load("copies[1]:Destroy()").exec()?;
    assert_eq!(storage_bytes(&lua,&ctx),one);
    lua.load("for i=2,32 do copies[i]:Destroy() end").exec()?;
    assert_eq!(storage_bytes(&lua,&ctx),0);
    Ok(())
}

#[test]
fn cloned_paths_survive_object_references_and_obey_subtree_limits() -> mlua::Result<()> {
    let (lua, ctx, _sched) = super::pathfinding_tests::setup();
    lua.load(r#"
        service=game:GetService("PathfindingService")
        holder=Instance.new("ObjectValue",workspace)
        holder.Value=service:CreatePath():Clone()
    "#).exec()?;
    lua.gc_collect()?;
    lua.gc_collect()?;
    lua.load(r#"
        kept={}
        for i=1,510 do kept[i]=service:CreatePath() end
        assert(holder.Value and #holder.Value:GetWaypoints()==0)
        folder=Instance.new("Folder")
        kept[1].Parent=folder
        kept[2].Parent=folder
        local ok,reason=pcall(function() folder:Clone() end)
        assert(not ok and string.find(reason,"Path instance limit exceeded"))
    "#).exec()?;
    assert_eq!(registry(&lua)?.borrow().paths.len(),511);
    assert_eq!(ctx.borrow().nodes.class_ids("Path").len(),511);
    lua.load(r#"
        kept[3]:Destroy()
        local copy=folder:Clone()
        assert(#copy:GetChildren()==2)
        assert(not pcall(function() service:CreatePath() end))
    "#).exec()?;
    Ok(())
}

#[test]
fn held_path_bursts_bound_handle_probes_and_recover_after_gc() -> mlua::Result<()> {
    let (lua, ctx, _sched) = super::pathfinding_tests::setup();
    lua.gc_stop();
    lua.load(r#"
        service=game:GetService("PathfindingService")
        kept={}
        for i=1,256 do kept[i]=service:CreatePath() end
    "#).exec()?;
    let reg = registry(&lua)?;
    let probes = reg.borrow().handle_probes;
    assert_eq!(probes,(32..256).step_by(32).sum::<usize>());
    assert_eq!(reg.borrow().registry_visits, probes);
    // A collection between periodic sweeps must reclaim dropped handles
    // promptly, without waiting for another 32 creations or the path limit.
    lua.load("kept[257]=service:CreatePath(); kept[258]=service:CreatePath(); kept[258]=nil").exec()?;
    lua.gc_collect()?;
    lua.gc_collect()?;
    lua.load("kept[258]=service:CreatePath()").exec()?;
    assert_eq!(reg.borrow().paths.len(),258);
    lua.load(r#"
        for i=259,512 do kept[i]=service:CreatePath() end
        assert(not pcall(function() service:CreatePath() end))
        for i=2,512 do kept[i]=nil end
    "#).exec()?;
    lua.gc_restart();
    lua.gc_collect()?;
    lua.gc_collect()?;
    lua.load("kept[2]=service:CreatePath(); assert(kept[1].Status==Enum.PathStatus.NoPath)").exec()?;
    assert_eq!(reg.borrow().paths.len(),2);
    assert_eq!(ctx.borrow().nodes.class_ids("Path").len(),2);
    Ok(())
}

pub(super) fn protect_object_references(world: &World, class: &str, removable: &mut Vec<String>) {
    if removable.is_empty() { return; }
    let mut protected = HashSet::new();
    for holder in world.nodes.class_ids_unordered(&["ObjectValue"]) {
        if !world.nodes.is_live(&holder) { continue; }
        let Some(value) = read_prop_non_materializing(world, &holder, "ObjectValue", "Value")
            else { continue };
        let Some(id) = value.as_str().or_else(|| value.get("$ref")?.as_str())
            else { continue };
        if world.nodes.live_class_name(id) == Some(class) { protected.insert(id.to_owned()); }
    }
    if !protected.is_empty() {
        removable.retain(|id| !protected.contains(id));
    }
}

fn prune_paths(lua: &Lua, ctx: &WorldRef, reg: &PathRegistry, incoming: usize) -> mlua::Result<()> {
    if incoming > MAX_LIVE_PATHS { return Err(err("Path instance limit exceeded")); }
    let wkey = world_key(ctx);
    // The registry length bounds every world's count. Only pay for an
    // exact count when sweeping or when a world might be at its limit.
    let marker = {
        let state = reg.borrow();
        if state.paths.len() < PRUNE_THRESHOLD_PATHS && state.paths.len()+incoming <= MAX_LIVE_PATHS {
            return Ok(());
        }
        if let Some((owner,last,table)) = &state.prune_marker {
            if *owner == wkey && state.paths.len()+incoming <= MAX_LIVE_PATHS
                && state.next_id.saturating_sub(*last) < PRUNE_THRESHOLD_PATHS as u64
                && !table.raw_get::<Value>(1)?.is_nil()
            {
                return Ok(());
            }
            table.clone()
        } else {
            let table = lua.create_table()?;
            let meta = lua.create_table()?;
            meta.set("__mode","v")?;
            table.set_metatable(Some(meta))?;
            table
        }
    };
    marker.raw_set(1,lua.create_table()?)?;
    let mut candidate_ids = Vec::new();
    {
        let mut state = reg.borrow_mut();
        let world_borrow = ctx.borrow();
        #[cfg(test)]
        { state.registry_visits += state.paths.len(); }
        state.paths.retain(|(owner, id), record| {
            if record.world.strong_count() == 0 {
                return false;
            }
            if *owner != wkey {
                return true;
            }
            let live = world_borrow.nodes.is_live(id);
            if live { candidate_ids.push(id.clone()); }
            live
        });
    }

    let mut world_count = candidate_ids.len();
    if world_count >= PRUNE_THRESHOLD_PATHS || world_count+incoming > MAX_LIVE_PATHS {
        let mut removable = Vec::new();
        #[cfg(test)]
        { reg.borrow_mut().handle_probes += candidate_ids.len(); }
        let cache = world::instance_cache_table(lua, ctx)?;
        for id in candidate_ids {
            let cached = cache.raw_get_existing_str::<Value>(id.as_bytes())?;
            if world::instance_belongs_to(&cached, ctx) {
                continue;
            }
            let unparented = ctx.borrow().nodes.parent(&id).flatten().is_none();
            if !unparented {
                continue;
            }
            let has_listeners = signals::has_listeners(lua, ctx, &id, "Blocked")?
                || signals::has_listeners(lua, ctx, &id, "Unblocked")?
                || signals::has_listeners(lua, ctx, &id, "Changed")?
                || signals::has_listeners(lua, ctx, &id, "property:Status")?;
            if !has_listeners && ctx.borrow().live_children(&id).is_empty() {
                removable.push(id);
            }
        }
        // ObjectValue holds an instance ID, not a Lua handle. Check the
        // indexed holders once per sweep, only if we might delete a path.
        protect_object_references(&ctx.borrow(), "Path", &mut removable);
        if !removable.is_empty() {
            world_count -= removable.len();
            let mut state = reg.borrow_mut();
            let mut world_borrow = ctx.borrow_mut();
            for id in &removable {
                state.paths.remove(&(wkey, id.clone()));
            }
            world_borrow.forget_unreferenced_paths(&removable);
            if state.paths.capacity() > state.paths.len().saturating_mul(2).max(16) {
                state.paths.shrink_to_fit();
            }
        }
    }
    let mut state = reg.borrow_mut();
    state.prune_queries();
    state.prune_marker = Some((wkey,state.next_id,marker));
    if world_count+incoming > MAX_LIVE_PATHS {
        return Err(err("Path instance limit exceeded"));
    }
    Ok(())
}

// Install the entire subtree's path state after clone validation, before
// publishing any nodes. Never share subscriptions or previous block events.
pub(super) fn clone_paths(lua: &Lua, ctx: &WorldRef, copies: &[(&str,&str)]) -> mlua::Result<()> {
    if copies.is_empty() { return Ok(()); }
    let reg = registry(lua)?;
    prune_paths(lua,ctx,&reg,copies.len())?;
    let owner = world_key(ctx);
    let mut state = reg.borrow_mut();
    for &(source,destination) in copies {
        let original = state.paths.get(&(owner,source.to_owned()));
        let copy = PathRecord {
            world: Rc::downgrade(ctx),
            params: original.map(|r| r.params.clone()).unwrap_or_default(),
            status: original.map_or(PathStatusKind::NoPath,|r| r.status),
            waypoints: original.map(|r| r.waypoints.clone()).unwrap_or_default(),
            occluded: Vec::new(),
            checked: 0,
        };
        state.paths.insert((owner,destination.to_owned()),copy);
    }
    state.next_id = state.next_id.saturating_add(copies.len() as u64);
    Ok(())
}

fn create_path_instance(
    lua: &Lua,
    ctx: &WorldRef,
    params: AgentParameters,
) -> mlua::Result<(String, Value)> {
    let reg = registry(lua)?;
    prune_paths(lua, ctx, &reg, 1)?;
    let wkey = world_key(ctx);

    let id = {
        let mut state = reg.borrow_mut();
        state.next_id = state.next_id.saturating_add(1);
        format!("__path_{}", state.next_id)
    };

    let mut properties = serde_json::Map::new();
    properties.insert("Archivable".into(), json!(true));
    properties.insert("Status".into(), PathStatusKind::NoPath.to_json());
    let node = world::Node {
        id: id.clone(),
        class_name: "Path".into(),
        name: "Path".into(),
        parent: None,
        destroyed: false,
        parent_locked: false,
        server_owned: false,
        received_creation_complete: false,
        attributes_known: true,
        collection_tags_known: true,
        projected: None,
        data: world::NodeData {
            properties: properties.into(),
            local_overrides: Default::default(),
            attributes: Default::default(),
            revisions: Default::default(),
            local_revision: 0,
            collection_tags: Default::default(),
        }
        .pack(),
    };
    {
        let mut world = ctx.borrow_mut();
        let before = world.nodes.nonvisual_epoch();
        world.nodes.insert(id.clone(), node);
        world.record_order(&id);
        // A fresh, unparented Path has no navigation geometry. Do not
        // advance across any other edit, including callbacks or pruning.
        let mut state = reg.borrow_mut();
        if state.query_epoch == before {
            state.query_epoch = world.nodes.nonvisual_epoch();
        }
    }
    reg.borrow_mut().paths.insert(
        (wkey, id.clone()),
        PathRecord {
            world: Rc::downgrade(ctx),
            params: Rc::new(params),
            status: PathStatusKind::NoPath,
            waypoints: Rc::default(),
            occluded: Vec::new(),
            checked: 0,
        },
    );
    let inst = world::instance(lua, ctx, &id)?;
    Ok((id, inst))
}

const MAX_RECENT_QUERIES: usize = 8;
struct RouteQuery {
    key: (usize,String),
    start: [f64;3],
    finish: [f64;3],
    max_distance: f64,
    smooth: bool,
}

fn compute_route(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    start: [f64;3],
    finish: [f64;3],
    max_distance: f64,
    smooth: bool,
) -> mlua::Result<()> {
    let reg = registry(lua)?;
    let wkey = world_key(ctx);
    let key = (wkey,id.to_owned());
    let (params,shared) = {
        let mut state = reg.borrow_mut();
        let world = ctx.borrow();
        if !state.queries.is_empty() && state.query_epoch != world.nodes.nonvisual_epoch()
            && !state.query_cursor.is_some_and(|(cursor, header)|
                monitor::only_character_changes(&world, cursor, header, &mut state))
        {
            state.queries.clear();
            state.query_rigs = None;
        }
        let params = state.paths.get(&key)
            .ok_or_else(|| err("Path state is unavailable"))?.params.clone();
        let shared = state.queries.iter().enumerate().rev().find_map(|(index,q)| {
            if q.key.0 != wkey || q.start != start || q.finish != finish
                || q.max_distance != max_distance || q.smooth != smooth { return None; }
            let r = state.paths.get(&q.key)?;
            (r.params == params).then(|| (index,r.status,r.waypoints.clone(),r.params.clone()))
        });
        // Promote hits by replacing the source with the new path below.
        // Recomputing a source must also retire its old query on a miss.
        if let Some((index,..)) = &shared { state.queries.remove(*index); }
        state.queries.retain(|q| q.key != key);
        let shared = shared.map(|(_,status,points,params)| (status,points,params));
        (params,shared)
    };
    let (status,waypoints,params) = shared.unwrap_or_else(|| {
        #[cfg(test)]
        { reg.borrow_mut().searches += 1; }
        let (status,points) = run_compute(ctx,&params,start,finish,max_distance,smooth);
        (status,points.into(),params)
    });
    let changed = {
        let mut state = reg.borrow_mut();
        let Some(record) = state.paths.get_mut(&key) else {
            return Err(err("Path state is unavailable"));
        };
        let prev = record.status;
        record.status = status;
        record.params = params;
        record.waypoints = waypoints;
        record.occluded.clear();
        record.checked = 0;
        prev != status
    };
    if let Some(node) = ctx.borrow_mut().nodes.get_mut(id) {
        node.properties.insert("Status".into(), status.to_json());
    }
    {
        let mut state = reg.borrow_mut();
        let world = ctx.borrow();
        state.query_epoch = world.nodes.nonvisual_epoch();
        // Exhausting a blocked search can cost more than finding a path.
        // Reuse it under the same world checks, but don't evict a search
        // for a cheap distance rejection. Fresh Path defaults aren't queries.
        if matches!(status, PathStatusKind::Success | PathStatusKind::NoPath) {
            if state.queries.len() == MAX_RECENT_QUERIES { state.queries.remove(0); }
            state.queries.push(RouteQuery { key,start,finish,max_distance,smooth });
        }
        state.query_cursor = (!state.queries.is_empty())
            .then(|| (world.nodes.sync_cursor(), world.nodes.header_mark()));
        if state.queries.is_empty() { state.query_rigs = None; }
    }
    if changed {
        world::emit_property_changed(lua, ctx, id, "Status")?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Non-materializing World & Obstacle Geometry Extraction
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Bounds {
    low: [f64; 3],
    high: [f64; 3],
}

impl Bounds {
    fn with_snap_margin(mut self, params: &AgentParameters, start: [f64; 3], finish: [f64; 3]) -> Self {
        let reach = SNAP_EXTENT + params.radius;
        for axis in [0, 2] {
            self.low[axis] = self.low[axis].min(start[axis].min(finish[axis]) - reach);
            self.high[axis] = self.high[axis].max(start[axis].max(finish[axis]) + reach);
        }
        self.low[1] = self.low[1].min(start[1].min(finish[1]) - SNAP_EXTENT);
        self.high[1] = self.high[1].max(start[1].max(finish[1]) + SNAP_EXTENT);
        self
    }

    fn navigation_region(self, params: &AgentParameters) -> Self {
        let pad = params.radius + 2.;
        Self {
            low: [self.low[0]-pad,self.low[1]-16.,self.low[2]-pad],
            high: [self.high[0]+pad,self.high[1]+params.height+16.,self.high[2]+pad],
        }
    }

    fn with_clearance(mut self, radius: f64, scale: f32) -> Self {
        let extra = radius * (f64::from(scale) - 1.).max(0.);
        for axis in [0, 2] {
            self.low[axis] -= extra;
            self.high[axis] += extra;
        }
        self
    }

    fn overlaps(&self, other: &Self) -> bool {
        (0..3).all(|i| self.low[i] <= other.high[i] && other.low[i] <= self.high[i])
    }
}

#[derive(Clone)]
enum ShapeGeometry {
    // Triangles supply the walkable surfaces. The shell only rejects
    // samples inside solid material; it must not invent a new floor.
    Interior(std::rc::Rc<super::geometry::FixedGeometry>),
    MeshZone(std::rc::Rc<super::geometry::FixedGeometry>),
    Hull {
        mesh: std::rc::Rc<super::geometry::FixedGeometry>,
        index: usize,
        floors: std::cell::OnceCell<Box<[[[f64;3];3]]>>,
    },
    AxisAlignedYBox {
        center: [f64; 3],
        rot_xz: [f64; 4], // [r00, r02, r20, r22] mapping local (x, z) <-> world (x, z)
        half: [f64; 3],
    },
    Polyhedron {
        frame: CFrameValue,
        half: [f64; 3],
        shape: i64, // 1 = Block, 3 = Wedge, 4 = CornerWedge
        vertices: Vec<[f64; 3]>,
        edges: &'static [(usize, usize)],
    },
    Curved {
        frame: CFrameValue,
        half: [f64; 3],
        shape: i64, // 0 = Ball, 2 = Cylinder
    },
    Triangle {
        pts: [[f64; 3]; 3],
        shell: Option<std::rc::Rc<super::geometry::FixedGeometry>>,
        upper: std::cell::OnceCell<bool>,
    },
}

struct SolidObstacle {
    clearance_scale: f32,
    bounds: Bounds,
    geom: ShapeGeometry,
    cost_mult: f64,
    label: String,
    is_truss: bool,
}

struct ModifierZone {
    clearance_scale: f32,
    bounds: Bounds,
    geom: ShapeGeometry,
    cost_mult: f64,
    label: String,
}

#[derive(Clone, Copy, PartialEq)]
enum ModifierMode {
    Legacy,
    PassThrough,
    Obstacle,
    Ignored,
    Excluded,
}

#[derive(Clone)]
struct ModifierInfo {
    clearance_scale: f32,
    mode: ModifierMode,
    label: String,
}

static BLOCK_EDGES: &[(usize, usize)] = &[
    (0, 1),
    (2, 3),
    (4, 5),
    (6, 7),
    (0, 2),
    (1, 3),
    (4, 6),
    (5, 7),
    (0, 4),
    (1, 5),
    (2, 6),
    (3, 7),
];

static WEDGE_EDGES: &[(usize, usize)] = &[
    (0, 1),
    (2, 3),
    (4, 5),
    (0, 2),
    (1, 3),
    (2, 4),
    (3, 5),
    (0, 4),
    (1, 5),
];

static CORNER_WEDGE_EDGES: &[(usize, usize)] = &[
    (0, 1),
    (1, 3),
    (3, 2),
    (2, 0),
    (0, 4),
    (1, 4),
    (2, 4),
    (3, 4),
];

fn material_names() -> &'static HashMap<i64, String> {
    static MAP: std::sync::OnceLock<HashMap<i64, String>> = std::sync::OnceLock::new();
    MAP.get_or_init(|| {
        enums::catalog_items("Material")
            .unwrap_or_default()
            .into_iter()
            .map(|(name, val)| (val as i64, name))
            .collect()
    })
}

fn material_name_from_json(value: &Json) -> Option<String> {
    if let Some(name) = value
        .get("$enum")
        .and_then(|e| e.get("name"))
        .and_then(Json::as_str)
    {
        return Some(name.to_owned());
    }
    let code = value
        .get("$enum")
        .and_then(|e| e.get("value"))
        .or(Some(value))
        .and_then(Json::as_i64)?;
    material_names().get(&code).cloned()
}

fn read_prop_non_materializing(world: &World, id: &str, class: &str, key: &str) -> Option<Json> {
    if world.nodes.is_materialized(id) {
        return world::get_property_from_world(world, id, key).ok();
    }
    if let Some(projected) = world.nodes.projected(id) {
        if let Ok(Some(value)) = projected.property(key) {
            if !value.is_null() {
                return Some(value);
            }
        }
        if key == "CFrame" {
            if let Ok(Some(pos)) = projected.property("Position") {
                if let Some(arr) = pos.get("$vector3").and_then(Json::as_array) {
                    if arr.len() == 3 {
                        return Some(json!({
                            "$cframe": {
                                "position": arr,
                                "rotation": [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]
                            }
                        }));
                    }
                }
            }
        }
    }
    world::constructor_default(class, key).ok().map(|(v, _)| v)
}

fn parse_size(value: &Json) -> Option<[f64; 3]> {
    let arr = value.get("$vector3")?.as_array()?;
    if arr.len() != 3 {
        return None;
    }
    let mut out = [0.0; 3];
    for i in 0..3 {
        let v = arr[i].as_f64()?;
        if !v.is_finite() || v <= 0.0 || v > f32::MAX as f64 {
            return None;
        }
        out[i] = v;
    }
    Some(out)
}

fn parse_cframe(value: &Json) -> Option<CFrameValue> {
    let cf = value.get("$cframe")?;
    let pos_arr = cf.get("position")?.as_array()?;
    if pos_arr.len() != 3 {
        return None;
    }
    let mut pos = [0.0; 3];
    for i in 0..3 {
        let v = pos_arr[i].as_f64()?;
        if !v.is_finite() || v.abs() > f32::MAX as f64 {
            return None;
        }
        pos[i] = v;
    }
    let mut rot = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
    // A received part's CFrame often names its rotation (a rotation id for
    // the 24 axis-aligned rotations, or a packed quaternion) instead of
    // listing nine numbers. Read as unrotated, weird strict dad's house walls
    // (turned 90 degrees) lay across its rooms and closed every path.
    if !cf.get("rotation").is_some_and(Json::is_array) {
        if let Some(wire) = cf.as_object().and_then(super::cframe::wire_rotation) {
            rot = wire;
        }
    }
    if let Some(rot_arr) = cf.get("rotation").and_then(Json::as_array) {
        if rot_arr.len() != 9 {
            return None;
        }
        for i in 0..9 {
            let v = rot_arr[i].as_f64()?;
            if !v.is_finite() {
                return None;
            }
            rot[i] = v;
        }
    }
    Some(CFrameValue::new(pos, rot))
}

fn mul_rot(r: &[f64; 9], v: [f64; 3]) -> [f64; 3] {
    [
        r[0] * v[0] + r[1] * v[1] + r[2] * v[2],
        r[3] * v[0] + r[4] * v[1] + r[5] * v[2],
        r[6] * v[0] + r[7] * v[1] + r[8] * v[2],
    ]
}

fn mul_rot_t(r: &[f64; 9], v: [f64; 3]) -> [f64; 3] {
    [
        r[0] * v[0] + r[3] * v[1] + r[6] * v[2],
        r[1] * v[0] + r[4] * v[1] + r[7] * v[2],
        r[2] * v[0] + r[5] * v[1] + r[8] * v[2],
    ]
}

fn build_shape_geometry(frame: CFrameValue, half: [f64; 3], shape: i64) -> (Bounds, ShapeGeometry) {
    let half = super::geometry::collision_half(half, shape);
    // Fast exact path for unrotated or pure Y-rotated blocks (r[4] == +1).
    let y_aligned = shape == 1
        && (frame.rotation[4] - 1.0).abs() < 1e-6
        && frame.rotation[1].abs() < 1e-6
        && frame.rotation[3].abs() < 1e-6
        && frame.rotation[5].abs() < 1e-6
        && frame.rotation[7].abs() < 1e-6;
    if y_aligned {
        let ex = frame.rotation[0].abs() * half[0] + frame.rotation[2].abs() * half[2];
        let ez = frame.rotation[6].abs() * half[0] + frame.rotation[8].abs() * half[2];
        let bounds = Bounds {
            low: [
                frame.position[0] - ex,
                frame.position[1] - half[1],
                frame.position[2] - ez,
            ],
            high: [
                frame.position[0] + ex,
                frame.position[1] + half[1],
                frame.position[2] + ez,
            ],
        };
        let geom = ShapeGeometry::AxisAlignedYBox {
            center: frame.position,
            rot_xz: [
                frame.rotation[0],
                frame.rotation[2],
                frame.rotation[6],
                frame.rotation[8],
            ],
            half,
        };
        return (bounds, geom);
    }

    if matches!(shape, 1 | 3 | 4) {
        let local_verts: Vec<[f64; 3]> = match shape {
            3 => vec![
                [-half[0], -half[1], -half[2]],
                [half[0], -half[1], -half[2]],
                [-half[0], -half[1], half[2]],
                [half[0], -half[1], half[2]],
                [-half[0], half[1], half[2]],
                [half[0], half[1], half[2]],
            ],
            4 => vec![
                [-half[0], -half[1], -half[2]],
                [half[0], -half[1], -half[2]],
                [-half[0], -half[1], half[2]],
                [half[0], -half[1], half[2]],
                [half[0], half[1], -half[2]],
            ],
            _ => vec![
                [-half[0], -half[1], -half[2]],
                [half[0], -half[1], -half[2]],
                [-half[0], -half[1], half[2]],
                [half[0], -half[1], half[2]],
                [-half[0], half[1], -half[2]],
                [half[0], half[1], -half[2]],
                [-half[0], half[1], half[2]],
                [half[0], half[1], half[2]],
            ],
        };
        let mut low = [f64::INFINITY; 3];
        let mut high = [f64::NEG_INFINITY; 3];
        let mut vertices = Vec::with_capacity(local_verts.len());
        for lv in local_verts {
            let rv = mul_rot(&frame.rotation, lv);
            let wv = [
                frame.position[0] + rv[0],
                frame.position[1] + rv[1],
                frame.position[2] + rv[2],
            ];
            for i in 0..3 {
                low[i] = low[i].min(wv[i]);
                high[i] = high[i].max(wv[i]);
            }
            vertices.push(wv);
        }
        let edges = match shape {
            3 => WEDGE_EDGES,
            4 => CORNER_WEDGE_EDGES,
            _ => BLOCK_EDGES,
        };
        return (
            Bounds { low, high },
            ShapeGeometry::Polyhedron {
                frame,
                half,
                shape,
                vertices,
                edges,
            },
        );
    }

    let ex = frame.rotation[0].abs() * half[0]
        + frame.rotation[1].abs() * half[1]
        + frame.rotation[2].abs() * half[2];
    let ey = frame.rotation[3].abs() * half[0]
        + frame.rotation[4].abs() * half[1]
        + frame.rotation[5].abs() * half[2];
    let ez = frame.rotation[6].abs() * half[0]
        + frame.rotation[7].abs() * half[1]
        + frame.rotation[8].abs() * half[2];
    (
        Bounds {
            low: [
                frame.position[0] - ex,
                frame.position[1] - ey,
                frame.position[2] - ez,
            ],
            high: [
                frame.position[0] + ex,
                frame.position[1] + ey,
                frame.position[2] + ez,
            ],
        },
        ShapeGeometry::Curved { frame, half, shape },
    )
}

#[cfg(test)]
mod curved_clearance_tests {
    use super::*;

    fn curved(position: [f64; 3], half: [f64; 3], shape: i64) -> ShapeGeometry {
        let frame = CFrameValue::new(position, [1., 0., 0., 0., 1., 0., 0., 0., 1.]);
        build_shape_geometry(frame, half, shape).1
    }

    #[test]
    fn thin_curves_grazing_the_agent_between_sample_heights_block_travel() {
        for obstacle in [
            curved([0., 0.5, 1.099], [0.1; 3], 0),
            curved([0., 0.5, 1.099], [2., 0.1, 0.1], 2),
        ] {
            assert!(obstacle.intersects_cylinder(0., 0., 1., 0., 6.));
            assert!(!obstacle.intersects_cylinder(0., 0., 0.98, 0., 6.));
            assert!(!obstacle.intersects_cylinder(0., 0., 1., 0.61, 6.));
        }
    }

    #[test]
    fn near_vertical_cylinder_clips_the_column_at_the_side_and_cap() {
        let (s, c) = 0.0000005_f64.sin_cos();
        let frame = CFrameValue::new([0., 100., 0.], [s, -c, 0., c, s, 0., 0., 0., 1.]);
        let cylinder = build_shape_geometry(frame, [1000., 1., 1.], 2).1;
        // At local X=500, local Y=-1, the vertical line enters the side.
        let x = 500. * s + c;
        let (lo, hi) = cylinder.vertical_span_at(x, 0.).unwrap();
        assert!((lo - (100. + 500. * c - s)).abs() < 1e-6);
        assert!((hi - (100. + (1000. - x * s) / c)).abs() < 1e-6);
        assert!(cylinder.vertical_span_at(1.001, 0.).is_none());
    }

    #[test]
    fn curved_support_normals_change_from_crown_to_rim() {
        for shape in [0, 2] {
            let floor = curved([0.; 3], [5.; 3], shape);
            for (z, expected) in [(0., 1.), (3., 0.8), (5., 0.)] {
                let (lo, hi, up) = floor.column::<true>(0., z).unwrap();
                assert!((up - expected).abs() < 1e-9);
                assert_eq!(floor.vertical_span_at(0., z), Some((lo, hi)));
            }
        }
    }

    #[test]
    fn triangle_support_slope_is_independent_of_winding() {
        let mut pts = [[0.; 3], [2., 2., 0.], [0., 4., 2.]];
        for _ in 0..2 {
            let floor = ShapeGeometry::triangle(pts,None);
            let (_, height, up) = floor.column::<true>(0.5, 0.5).unwrap();
            assert_eq!(height, 1.5);
            assert!((up - 1. / 6_f64.sqrt()).abs() < 1e-9);
            pts.swap(1, 2);
        }
    }

    #[test]
    fn small_curved_floors_keep_their_height_at_large_elevations() {
        for shape in [0, 2] {
            let y = 10_000_000.;
            let obstacle = curved([0., y, 0.], [0.125; 3], shape);
            let (lo, hi) = obstacle.vertical_span_at(0., 0.075).unwrap();
            assert!((lo - (y - 0.1)).abs() < 1e-8);
            assert!((hi - (y + 0.1)).abs() < 1e-8);
            assert!(obstacle.vertical_span_at(0., 0.13).is_none());
        }
    }

    #[test]
    fn nonuniform_curves_use_physics_radii_for_floors_and_clearance() {
        for obstacle in [
            curved([0.; 3], [1., 3., 4.], 0),
            curved([0.; 3], [2., 1., 4.], 2),
        ] {
            assert_eq!(obstacle.vertical_span_at(0., 0.), Some((-1., 1.)));
            assert_eq!(obstacle.vertical_span_at(0., 2.), None);
            assert!(!obstacle.intersects_cylinder(0., 2., 0.5, -1., 1.));
        }
    }
}

fn poly_planes(half: [f64;3], shape: i64, mut accept: impl FnMut([f64;3], f64) -> bool) -> bool {
    for axis in 0..3 {
        let mut n = [0.;3];
        n[axis] = 1.;
        if !accept(n, half[axis]) { return false; }
        n[axis] = -1.;
        if !accept(n, half[axis]) { return false; }
    }
    match shape {
        3 => accept([0., 1./half[1], -1./half[2]], 0.),
        4 => accept([-1./half[0], 1./half[1], 0.], 0.)
            && accept([0., 1./half[1], 1./half[2]], 0.),
        _ => true,
    }
}

impl ShapeGeometry {
    fn triangle(pts: [[f64;3];3], shell: Option<std::rc::Rc<super::geometry::FixedGeometry>>) -> Self {
        Self::Triangle { pts, shell, upper: Default::default() }
    }

    // An upper face of a closed shell isn't a floating slab. Check both
    // sides at its centroid without assuming a particular winding.
    fn shell_top(&self) -> bool {
        let Self::Triangle { pts: [a,b,c], shell: Some(mesh), upper } = self else { return false };
        *upper.get_or_init(|| {
            let mut p = [0,1,2].map(|k| (a[k]+b[k]+c[k])/3.);
            p[1] -= 1e-6;
            if !mesh.interior(p) { return false; }
            p[1] += 2e-6;
            !mesh.interior(p)
        })
    }

    fn poly_crossings(&self, mid: [f64;3], delta: [f64;3], band: f64, min_up: f64,
        mut visit: impl FnMut(f64,f64) -> bool) -> bool {
        let Self::Polyhedron { frame, half, shape, .. } = self else { return false };
        // At parameter t, the vertical displacement y from the
        // walk to a face satisfies up*y = gap + rate*t.
        // Clip each upper face against the remaining half-spaces
        // and the same foot-height band as a horizontal floor.
        let local = mul_rot_t(&frame.rotation, [0,1,2].map(|k| mid[k]-frame.position[k]));
        let step = mul_rot_t(&frame.rotation, delta);
        let vertical = [frame.rotation[3], frame.rotation[4], frame.rotation[5]];
        let mut faces = [(0.,0.,0.,true); 8];
        let mut count = 0;
        poly_planes(*half, *shape, |n,e| {
            let dot = |v:[f64;3]| n[0]*v[0]+n[1]*v[1]+n[2]*v[2];
            let up = dot(vertical);
            faces[count] = (up, e-dot(local), -dot(step),
                min_up == 0. || up >= (min_up-1e-7)*dot(n).sqrt());
            count += 1;
            true
        });
        let faces = &faces[..count];
        for &(up,gap,rate,walkable) in faces {
            if up <= 1e-12 || !walkable { continue; }
            let (a,b) = (gap/up, rate/up);
            let (mut lo,mut hi) = (-0.5_f64,0.5_f64);
            let mut clip = |x:f64,d:f64| {
                if d > 0. { lo = lo.max(-x/d); }
                else if d < 0. { hi = hi.min(-x/d); }
                else if x < 0. { return false; }
                lo <= hi
            };
            if clip(band+a,b) && clip(band-a,-b)
                && faces.iter().all(|&(u,g,r,_)| clip(g-u*a+1e-10,r-u*b)) {
                if visit(lo,hi) { return true; }
            }
        }
        false
    }

    // Split at the projected outline and both edges of the foot-height
    // band. Between consecutive roots the upper surface is either always
    // inside the band or always outside it, even on an inclined cylinder.
    fn curved_crossings(&self, mid: [f64;3], delta: [f64;3], band: f64, min_up: f64,
        mut visit: impl FnMut(f64,f64) -> bool) -> bool {
        let Self::Curved { frame, half, shape } = self else { return false };
        let rel = [0,1,2].map(|k| mid[k]-frame.position[k]);
        // Two endpoints, eight band roots, two side tangencies, four rim
        // roots and two crossings of the configured slope threshold.
        let mut cuts = [-0.5; 18];
        let threshold = (min_up-1e-7).max(0.);
        cuts[1] = 0.5;
        let mut count = 2;
        let mut add = |t: f64| {
            if t > -0.5 && t < 0.5 {
                cuts[count] = t;
                count += 1;
            }
        };
        let circle = |p:[f64;2], v:[f64;2], r:f64, emit:&mut dyn FnMut(f64)| {
            let speed = v[0]*v[0]+v[1]*v[1];
            if speed == 0. { return; }
            let cross = p[0]*v[1]-p[1]*v[0];
            let disc = r*r*speed-cross*cross;
            if disc < 0. { return; }
            let center = -(p[0]*v[0]+p[1]*v[1])/speed;
            let span = disc.sqrt()/speed;
            emit(center-span);
            emit(center+span);
        };
        if *shape == 0 {
            let r = half[0];
            circle([rel[0],rel[2]], [delta[0],delta[2]], r, &mut add);
            if threshold > 0. {
                circle([rel[0],rel[2]], [delta[0],delta[2]], r*(1.-threshold*threshold).sqrt(), &mut add);
            }
            let speed = delta.iter().map(|x| x*x).sum::<f64>();
            if speed > 0. {
                for edge in [-band,band] {
                    let p = [rel[0],rel[1]+edge,rel[2]];
                    let t = -(0..3).map(|k| p[k]*delta[k]).sum::<f64>()/speed;
                    let d2 = (0..3).map(|k| (p[k]+t*delta[k]).powi(2)).sum::<f64>();
                    if d2 <= r*r {
                        let span = ((r*r-d2)/speed).sqrt();
                        add(t-span);
                        add(t+span);
                    }
                }
            }
        } else {
            let p = mul_rot_t(&frame.rotation, rel);
            let v = mul_rot_t(&frame.rotation, delta);
            let u = [frame.rotation[3],frame.rotation[4],frame.rotation[5]];
            let r = half[1];
            for edge in [-band,band] {
                circle([p[1]+edge*u[1],p[2]+edge*u[2]], [v[1],v[2]], r, &mut add);
                if v[0] != 0. {
                    for cap in [-half[0],half[0]] { add((cap-p[0]-edge*u[0])/v[0]); }
                }
            }
            let cross = |a:[f64;3]| a[1]*u[2]-a[2]*u[1];
            if cross(v) != 0. {
                let limit = r*u[1].hypot(u[2]);
                for side in [-limit,limit] { add((side-cross(p))/cross(v)); }
                // On the curved wall, up² = |vertical_yz|² - (cross/r)².
                let slope_sq = u[1]*u[1]+u[2]*u[2]-threshold*threshold;
                if threshold > 0. && slope_sq > 0. {
                    let edge = r*slope_sq.sqrt();
                    for side in [-edge,edge] { add((side-cross(p))/cross(v)); }
                }
            }
            // Eliminate vertical displacement at each cap without dividing
            // by a nearly horizontal axis. Horizontal caps were cut above.
            if u[0] != 0. {
                for cap in [-half[0],half[0]] {
                    circle([1,2].map(|k| p[k]*u[0]+(cap-p[0])*u[k]),
                        [1,2].map(|k| v[k]*u[0]-v[0]*u[k]), r*u[0].abs(), &mut add);
                }
            }
        }
        cuts[..count].sort_unstable_by(f64::total_cmp);
        cuts[..count].windows(2).any(|pair| {
            let t = (pair[0]+pair[1])*0.5;
            pair[0] < pair[1] && self.column::<true>(mid[0]+t*delta[0],mid[2]+t*delta[2])
                .is_some_and(|(_,top,up)| up >= threshold && (top-mid[1]-t*delta[1]).abs() <= band)
                && visit(pair[0],pair[1])
        })
    }

    /// Exact vertical interval `[y_bottom, y_top]` where `(x, *, z)` lies inside this shape.
    fn vertical_span_at(&self, x: f64, z: f64) -> Option<(f64, f64)> {
        self.column::<false>(x,z).map(|(lo,hi,_)| (lo,hi))
    }

    // The upper clipping plane supplies the support normal. Skip normal
    // calculations for ordinary span queries and unrestricted agents.
    fn column<const SLOPE: bool>(&self, x: f64, z: f64) -> Option<(f64, f64, f64)> {
        match self {
            Self::Interior(_) | Self::MeshZone(_) => None,
            Self::Hull { mesh, index, .. } => mesh.hull_column(*index,x,z),
            Self::AxisAlignedYBox {
                center,
                rot_xz,
                half,
            } => {
                let dx = x - center[0];
                let dz = z - center[2];
                let lx = rot_xz[0] * dx + rot_xz[2] * dz;
                let lz = rot_xz[1] * dx + rot_xz[3] * dz;
                if lx.abs() <= half[0] + 1e-7 && lz.abs() <= half[2] + 1e-7 {
                    Some((center[1] - half[1], center[1] + half[1], 1.))
                } else {
                    None
                }
            }
            Self::Polyhedron {
                frame, half, shape, ..
            } => {
                // Intersect world vertical line p(y) = (x, y, z) with local planes.
                let o = mul_rot_t(
                    &frame.rotation,
                    [
                        x - frame.position[0],
                        -frame.position[1],
                        z - frame.position[2],
                    ],
                );
                let d = [frame.rotation[3], frame.rotation[4], frame.rotation[5]];
                let mut y_lo = f64::NEG_INFINITY;
                let mut y_hi = f64::INFINITY;
                let mut up = 1.;
                let clip_plane = |n: [f64; 3], e: f64| -> bool {
                    let den = n[0] * d[0] + n[1] * d[1] + n[2] * d[2];
                    let gap = e - (n[0] * o[0] + n[1] * o[1] + n[2] * o[2]);
                    if den.abs() < 1e-12 {
                        return gap >= -1e-7;
                    }
                    let y = gap / den;
                    if den > 0.0 {
                        if SLOPE && y < y_hi {
                            up = den / (n[0]*n[0] + n[1]*n[1] + n[2]*n[2]).sqrt();
                        }
                        y_hi = y_hi.min(y);
                    } else {
                        y_lo = y_lo.max(y);
                    }
                    y_lo <= y_hi + 1e-7
                };
                if !poly_planes(*half, *shape, clip_plane) {
                    return None;
                }
                if y_lo.is_finite() && y_hi.is_finite() {
                    Some((y_lo.min(y_hi), y_hi.max(y_lo), up))
                } else {
                    None
                }
            }
            Self::Curved { frame, half, shape } => {
                // Solve relative to the obstacle's center: world elevation
                // must not dominate the squared radius of a small floor.
                let [px, py, pz] = frame.position;
                let (dx, dz) = (x - px, z - pz);
                if *shape == 0 {
                    let span_sq = half[0] * half[0] - (dx * dx + dz * dz);
                    if span_sq < 0. {
                        return None;
                    }
                    let span = span_sq.sqrt();
                    return Some((py - span, py + span, if SLOPE { span / half[0] } else { 1. }));
                }

                // Clip the vertical line against the cylinder's end caps
                // and circular cross section in local coordinates.
                let o = mul_rot_t(&frame.rotation, [dx, 0., dz]);
                let d = [frame.rotation[3], frame.rotation[4], frame.rotation[5]];
                let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
                if d[0] != 0. {
                    let a = (-half[0] - o[0]) / d[0];
                    let b = (half[0] - o[0]) / d[0];
                    lo = a.min(b);
                    hi = a.max(b);
                } else if o[0].abs() > half[0] {
                    return None;
                }
                let speed_sq = d[1] * d[1] + d[2] * d[2];
                let mut up = d[0].abs();
                let radius_sq = half[1] * half[1];
                if speed_sq > 0. {
                    // The perpendicular distance avoids subtracting two
                    // large squared lengths on long, thin cylinders.
                    let cross = o[1] * d[2] - o[2] * d[1];
                    let chord_sq = radius_sq - cross * cross / speed_sq;
                    if chord_sq < 0. {
                        return None;
                    }
                    let mid = -(o[1] * d[1] + o[2] * d[2]) / speed_sq;
                    let span = (chord_sq / speed_sq).sqrt();
                    lo = lo.max(mid - span);
                    if SLOPE && mid + span < hi {
                        up = span * speed_sq / half[1];
                    }
                    hi = hi.min(mid + span);
                } else if o[1] * o[1] + o[2] * o[2] > radius_sq {
                    return None;
                }
                (lo <= hi && lo.is_finite() && hi.is_finite()).then_some((py + lo, py + hi, up))
            }
            Self::Triangle { pts, .. } => {
                // Vertical ray through (x, z) hitting triangle pts.
                let ax = pts[0][0];
                let az = pts[0][2];
                let v0x = pts[1][0] - ax;
                let v0z = pts[1][2] - az;
                let v1x = pts[2][0] - ax;
                let v1z = pts[2][2] - az;
                let det = v0x * v1z - v0z * v1x;
                if det.abs() < 1e-9 {
                    return None;
                }
                let px = x - ax;
                let pz = z - az;
                let u = (px * v1z - pz * v1x) / det;
                let v = (v0x * pz - v0z * px) / det;
                if u >= -1e-6 && v >= -1e-6 && u + v <= 1.0 + 1e-6 {
                    let y = pts[0][1] + u * (pts[1][1] - pts[0][1]) + v * (pts[2][1] - pts[0][1]);
                    let up = if SLOPE {
                        let dy0 = pts[1][1] - pts[0][1];
                        let dy1 = pts[2][1] - pts[0][1];
                        let nx = dy0 * v1z - v0z * dy1;
                        let nz = v0x * dy1 - dy0 * v1x;
                        det.abs() / (nx*nx + det*det + nz*nz).sqrt()
                    } else { 1. };
                    Some((y - 0.15, y, up))
                } else {
                    None
                }
            }
        }
    }

    /// Exact intersection between vertical cylinder `Disk((cx, cz), radius) x [y_lo, y_hi]` and `self`.
    fn intersects_cylinder(&self, cx: f64, cz: f64, radius: f64, y_lo: f64, y_hi: f64) -> bool {
        if y_lo > y_hi {
            return false;
        }
        match self {
            Self::Interior(mesh) => mesh.interior([cx,(y_lo+y_hi)*0.5,cz]),
            Self::MeshZone(mesh) => mesh.clearance_blocked(None,cx,cz,radius,y_lo,y_hi),
            Self::Hull { mesh, index, .. } => mesh.clearance_blocked(Some(*index),cx,cz,radius,y_lo,y_hi),
            Self::AxisAlignedYBox {
                center,
                rot_xz,
                half,
            } => {
                if y_hi < center[1] - half[1] || y_lo > center[1] + half[1] {
                    return false;
                }
                let dx = cx - center[0];
                let dz = cz - center[2];
                let lx = rot_xz[0] * dx + rot_xz[2] * dz;
                let lz = rot_xz[1] * dx + rot_xz[3] * dz;
                let ox = (lx.abs() - half[0]).max(0.0);
                let oz = (lz.abs() - half[2]).max(0.0);
                ox * ox + oz * oz <= radius * radius
            }
            Self::Polyhedron {
                vertices, edges, ..
            } => {
                let mut pts = [[0.0; 2]; 32];
                let mut count = 0usize;
                for v in vertices {
                    if v[1] >= y_lo && v[1] <= y_hi && count < pts.len() {
                        pts[count] = [v[0], v[2]];
                        count += 1;
                    }
                }
                for &(ia, ib) in *edges {
                    let a = vertices[ia];
                    let b = vertices[ib];
                    let dy = b[1] - a[1];
                    if dy.abs() < 1e-12 {
                        continue;
                    }
                    for plane_y in [y_lo, y_hi] {
                        if (a[1] < plane_y && b[1] > plane_y) || (b[1] < plane_y && a[1] > plane_y) {
                            let t = ((plane_y - a[1]) / dy).clamp(0.0, 1.0);
                            if count < pts.len() {
                                pts[count] = [a[0] + t * (b[0] - a[0]), a[2] + t * (b[2] - a[2])];
                                count += 1;
                            }
                        }
                    }
                }
                if count == 0 {
                    return false;
                }
                polygon_disk_intersects(&mut pts[..count], [cx, cz], radius)
            }
            Self::Curved { frame, half, shape } => {
                let radius = radius.max(0.);
                if *shape == 0 {
                    // Distance from the ball center to the finite agent cylinder.
                    let [x, y, z] = frame.position;
                    let radial = ((x - cx).hypot(z - cz) - radius).max(0.);
                    let vertical = y - y.clamp(y_lo, y_hi);
                    return radial * radial + vertical * vertical <= half[0] * half[0];
                }
                use super::geometry::{primitives_overlap, PosedPrimitive};
                let obstacle = PosedPrimitive {
                    position: frame.position,
                    rotation: frame.rotation,
                    size: half.map(|h| h * 2.),
                    shape: *shape,
                };
                // Cylinder length runs along local X. Rotate it onto world Y.
                let diameter = (2. * radius).max(1e-9);
                let agent = PosedPrimitive {
                    position: [cx, (y_lo + y_hi) * 0.5, cz],
                    rotation: [0., -1., 0., 1., 0., 0., 0., 0., 1.],
                    size: [(y_hi - y_lo).max(1e-9), diameter, diameter],
                    shape: 2,
                };
                primitives_overlap(&obstacle, &agent).unwrap_or(true)
            }
            Self::Triangle { pts, .. } => {
                let mut clipped = [[0.0; 2]; 12];
                let mut count = 0usize;
                for v in pts {
                    if v[1] >= y_lo && v[1] <= y_hi {
                        clipped[count] = [v[0], v[2]];
                        count += 1;
                    }
                }
                for (ia, ib) in [(0, 1), (1, 2), (2, 0)] {
                    let a = pts[ia];
                    let b = pts[ib];
                    let dy = b[1] - a[1];
                    if dy.abs() < 1e-12 {
                        continue;
                    }
                    for plane_y in [y_lo, y_hi] {
                        if (a[1] < plane_y && b[1] > plane_y) || (b[1] < plane_y && a[1] > plane_y) {
                            let t = ((plane_y - a[1]) / dy).clamp(0.0, 1.0);
                            clipped[count] = [a[0] + t * (b[0] - a[0]), a[2] + t * (b[2] - a[2])];
                            count += 1;
                        }
                    }
                }
                if count == 0 {
                    return false;
                }
                polygon_disk_intersects(&mut clipped[..count], [cx, cz], radius)
            }
        }
    }
}

fn cross_2d(o: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

fn dist_sq_point_segment_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let abx = b[0] - a[0];
    let abz = b[1] - a[1];
    let len_sq = abx * abx + abz * abz;
    if len_sq <= 1e-12 {
        return (p[0] - a[0]).powi(2) + (p[1] - a[1]).powi(2);
    }
    let t = (((p[0] - a[0]) * abx + (p[1] - a[1]) * abz) / len_sq).clamp(0.0, 1.0);
    let qx = a[0] + t * abx;
    let qz = a[1] + t * abz;
    (p[0] - qx).powi(2) + (p[1] - qz).powi(2)
}

/// Exact 2D convex-hull vs disk `(center, radius)` overlap test with zero heap allocation.
fn polygon_disk_intersects(pts: &mut [[f64; 2]], center: [f64; 2], radius: f64) -> bool {
    let r2 = radius * radius;
    for p in pts.iter() {
        if (p[0] - center[0]).powi(2) + (p[1] - center[1]).powi(2) <= r2 {
            return true;
        }
    }
    if pts.len() == 1 {
        return false;
    }
    pts.sort_unstable_by(|a, b| a[0].total_cmp(&b[0]).then_with(|| a[1].total_cmp(&b[1])));
    let mut hull = [[0.0; 2]; 34];
    let mut k = 0usize;
    for &p in pts.iter() {
        while k >= 2 && cross_2d(hull[k - 2], hull[k - 1], p) <= 1e-12 {
            k -= 1;
        }
        hull[k] = p;
        k += 1;
    }
    let lower_len = k;
    for &p in pts.iter().rev().skip(1) {
        while k > lower_len && cross_2d(hull[k - 2], hull[k - 1], p) <= 1e-12 {
            k -= 1;
        }
        hull[k] = p;
        k += 1;
    }
    let n = if k > 1 { k - 1 } else { k };
    if n == 1 {
        return (hull[0][0] - center[0]).powi(2) + (hull[0][1] - center[1]).powi(2) <= r2;
    }
    if n == 2 {
        return dist_sq_point_segment_2d(center, hull[0], hull[1]) <= r2;
    }
    let mut inside = true;
    for i in 0..n {
        let a = hull[i];
        let b = hull[(i + 1) % n];
        if dist_sq_point_segment_2d(center, a, b) <= r2 {
            return true;
        }
        if cross_2d(a, b, center) < -1e-9 {
            inside = false;
        }
    }
    inside
}

#[test]
fn navigation_membership_survives_deep_paths_and_skips_leaf_storage() {
    let mut nodes = vec![
        json!({"id":"ws","class_name":"Workspace"}),
        json!({"id":"shallow","class_name":"Part","parent":"n2"}),
        json!({"id":"cycle","class_name":"Folder","parent":"cycle"}),
        json!({"id":"lost","class_name":"Part","parent":"cycle"}),
    ];
    for i in 0..4100 {
        let parent = if i == 0 { "ws".to_owned() } else { format!("n{}", i - 1) };
        nodes.push(json!({"id":format!("n{i}"),"class_name":"Folder","parent":parent}));
    }
    let world = World::from_snapshot(&json!({"version":1,"sequence":1,"nodes":nodes}), None).unwrap();
    let mut memo = HashMap::new();
    assert!(in_workspace_root(&world, "n4099", "ws", &mut memo));
    assert!(in_workspace_root(&world, "shallow", "ws", &mut memo));
    assert!(!memo.contains_key("shallow"));
    assert!(!in_workspace_root(&world, "lost", "ws", &mut memo));
    let roots = HashSet::from(["n0".to_owned()]);
    let mut characters = HashMap::<&str, bool>::new();
    assert!(under_any(&world, "n4099", &roots, &mut characters));
    assert!(under_any(&world, "shallow", &roots, &mut characters));
    assert!(!under_any(&world, "lost", &roots, &mut characters));
}

use super::world::ancestor_match;

fn in_workspace_root<'w>(
    world: &'w World,
    id: &str,
    workspace_id: &str,
    memo: &mut HashMap<&'w str, bool>,
) -> bool {
    let Some((class, true, parent)) = world.nodes.ancestry_ref(id) else { return false };
    if matches!(class, "Workspace" | "WorldModel") { return false; }
    ancestor_match(world, parent, memo, |node, class| match class {
        "Workspace" => Some(node == workspace_id),
        "WorldModel" => Some(false),
        _ => None,
    })
}

fn character_roots(world: &World, workspace_id: &str) -> HashSet<String> {
    world.nodes.class_ids_unordered(&["Humanoid"]).iter()
        .filter_map(|id| world.nodes.live_parent(id))
        .filter(|parent| parent != workspace_id)
        .collect()
}

/// Whether `id` is a descendant of any of `roots` (memoized per ancestor).
fn under_any<'w, K>(
    world: &'w World,
    id: &str,
    roots: &HashSet<String>,
    memo: &mut HashMap<K, bool>,
) -> bool
where
    // The monitor retains owned keys between frames; a single build borrows.
    K: From<&'w str> + std::borrow::Borrow<str> + Eq + std::hash::Hash,
{
    let Some((_, true, parent)) = world.nodes.ancestry_ref(id) else { return false };
    ancestor_match(world, parent, memo, |node, _| roots.contains(node).then_some(true))
}

#[derive(Debug, PartialEq)]
struct MaterialFilter {
    source: String,
    names: BTreeSet<&'static str>,
}

impl AgentParameters {
    fn surface_cost(&self, label: &str, material: Option<&str>) -> f64 {
        if let Some(filter) = &self.materials {
            if !material.is_some_and(|name| filter.names.contains(name)) {
                // Keep the geometry solid, including unsupported walls and ceilings.
                return f64::INFINITY;
            }
        }
        resolve_cost(&self.costs, label, material)
    }
}

fn resolve_cost(costs: &HashMap<String, f64>, label: &str, material: Option<&str>) -> f64 {
    let mut mult = 1.0;
    let label_cost = if !label.is_empty() {
        costs.get(label).copied()
    } else {
        None
    };
    if let Some(lc) = label_cost {
        if lc.is_infinite() {
            return f64::INFINITY;
        }
        mult *= lc;
    }
    if let Some(mat) = material {
        if let Some(&mc) = costs.get(mat) {
            if mc.is_infinite() {
                return f64::INFINITY;
            }
            mult *= mc;
        } else if mat == "Water" {
            mult *= 4.0;
        }
    }
    mult
}

fn bounded_label(value: Option<Json>) -> String {
    let Some(Json::String(mut label)) = value else {
        return String::new();
    };
    if label.len() > MAX_LABEL_BYTES {
        let mut end = MAX_LABEL_BYTES;
        while !label.is_char_boundary(end) {
            end -= 1;
        }
        label.truncate(end);
    }
    label
}

struct NavWorld {
    forbidden_floors: bool,
    priced_floors: bool,
    discounted_floors: bool,
    priced_zones: bool,
    links: Vec<links::Link>,
    solids: Vec<SolidObstacle>,
    zones: Vec<ModifierZone>,
    bucket_origin: [f64; 2],
    bucket_dims: [usize; 2],
    solid_buckets: Vec<Vec<u16>>,
    reduced_clearance: Vec<f32>,
    zone_buckets: Vec<Vec<u16>>,
}

// Keep the same minimum footprint when standing in a zone and when
// crossing it between waypoints, including during flight.
const MIN_ZONE_RADIUS: f64 = 0.25;

fn zone_radius(radius: f64, scale: f32) -> f64 {
    (radius * 0.5 * f64::from(scale)).max(MIN_ZONE_RADIUS)
}

impl ModifierZone {
    fn covers(&self, [x,y,z]: [f64;3], params: &AgentParameters) -> bool {
        self.bounds.high[1] >= y-0.1 && self.bounds.low[1] <= y+params.height
            && self.geom.intersects_cylinder(x,z,zone_radius(params.radius,self.clearance_scale),
                y-0.05,y+params.height)
    }
}

#[test]
fn shortcut_checks_use_the_combined_rate_on_a_thin_strip() {
    let (lua, ctx, _) = super::pathfinding_tests::setup();
    lua.load(r#"
        local v=Vector3.new
        local floor=Instance.new("Part",workspace)
        floor.Anchored,floor.Size,floor.Position=true,v(48,1,32),v(0,-.5,0)
        local zone=Instance.new("Part",workspace)
        zone.Anchored,zone.CanCollide,zone.Size,zone.Position=true,false,v(48,4,32),v(0,2,0)
        Instance.new("PathfindingModifier",zone).Label="District"
        local ice=Instance.new("Part",workspace)
        ice.Anchored,ice.Size,ice.Position=true,v(.06,1,8),v(.37,-.5,0)
        ice.Material=Enum.Material.Ice
    "#).exec().unwrap();
    let mut params = AgentParameters::default();
    params.costs.insert("Ice".into(),50.);
    for price in [100.,0.25] {
        params.costs.insert("District".into(),price);
        let nav = NavWorld::build(&ctx,&params,Bounds { low: [-20.;3], high: [20.;3] }).unwrap();
        for z in [0.,8.] {
            assert_eq!(walk_los_clear(&nav,&params,[-16.,0.,z],[16.,0.,z],price,"District"),
                z==8., "zone rate {price}, z={z}");
        }
    }
}

#[test]
fn walk_and_smoothing_check_slope_between_supported_samples() {
    for kind in ["block","mesh","hull","cylinder","ball"] {
        let (lua, ctx, _) = super::pathfinding_tests::setup();
        lua.globals().set("kind",kind).unwrap();
        lua.load(r#"
            local v=Vector3.new
            for _,x in {-15.8,16.8} do
                local p=Instance.new("Part",workspace)
                p.Anchored,p.Size,p.Position=true,v(32,1,10),v(x,-.5,0)
            end
            local bridge=Instance.new("Part")
            bridge.Size=v(.8,.1,6)
            if kind=="mesh" or kind=="hull" then
                local g=game:GetService("GeometryService")
                bridge=if kind=="mesh" then g:BakeToMeshAsync(bridge)
                    else g:BakeToMeshAsync(bridge,{CollisionFidelity=Enum.CollisionFidelity.Hull})
            end
            bridge.Anchored,bridge.Parent=true,workspace
            if kind=="cylinder" or kind=="ball" then
                bridge.Shape=if kind=="ball" then Enum.PartType.Ball else Enum.PartType.Cylinder
                bridge.Size=if kind=="ball" then v(1,1,1) else v(.8,1,1)
                bridge.Position=v(.5,-.4,.3)
            else
                bridge.CFrame=CFrame.new(.5,-.12,0)*CFrame.Angles(math.pi/4,0,0)
            end
        "#).exec().unwrap();
        let mut params=AgentParameters::navigation_default();
        let nav=NavWorld::build(&ctx,&params,Bounds { low:[-8.;3],high:[8.;3] }).unwrap();
        for (angle,allowed) in [(60_f64,true),(20.,false)] {
            params.min_surface_up=angle.to_radians().cos();
            for (a,b) in [([0.;3],[2.,0.,0.]),([2.,0.,0.],[0.;3])] {
                assert_eq!(check_walk_step(&nav,&params,a,b),allowed,"walk {kind} {angle}");
                assert_eq!(walk_los_clear(&nav,&params,a,b,1.,""),allowed,"smooth {kind} {angle}");
            }
        }
    }
}

#[test]
fn floor_boundaries_charge_distance_in_either_direction() {
    let (lua, ctx, _) = super::pathfinding_tests::setup();
    lua.load(r#"
        for _,side in {-1,1} do
            local p=Instance.new("Part",workspace)
            p.Anchored,p.Size,p.Position=true,Vector3.new(4,1,8),Vector3.new(side*2,-.5,0)
            p.Material=if side<0 then Enum.Material.Ice else Enum.Material.Mud
        end
    "#).exec().unwrap();
    let mut params = AgentParameters::navigation_default();
    for (ice,mud) in [(1.,5.),(0.25,1.),(0.25,0.75),(0.5,3.)] {
        params.costs.insert("Ice".into(),ice);
        params.costs.insert("Mud".into(),mud);
        let nav = NavWorld::build(&ctx,&params,Bounds { low: [-5.;3], high: [5.;3] }).unwrap();
        // One quarter ice, three quarters mud. The destination alone
        // must not determine how much the entire step costs.
        let expected = (0.25*ice+0.75*mud) as f32;
        for (x,y) in [(-0.5,1.5),(1.5,-0.5)] {
            let (cost,_) = nav.evaluate_standing(y,0.,0.,&params).unwrap();
            assert_eq!(nav.edge_price([x,0.,0.],[y,0.,0.],cost as f32,&params),expected);
        }
        // At the exact seam standing sees both floors. Only the surface
        // with positive travel distance should contribute.
        let (seam,_) = nav.evaluate_standing(0.,0.,0.,&params).unwrap();
        assert_eq!(nav.edge_price([-1.,0.,0.],[0.;3],seam as f32,&params),ice as f32);
    }
}

#[test]
fn overlapping_floor_costs_charge_only_the_highest_rate_per_interval() {
    let (lua, ctx, _sched) = super::pathfinding_tests::setup();
    lua.load(r#"
        for _,x in {-.25,-.25,.25} do
            local p=Instance.new("Part",workspace)
            p.Anchored,p.Size,p.Position=true,Vector3.new(1,1,4),Vector3.new(x,-.5,0)
            p.Material=if x<0 then Enum.Material.Ice else Enum.Material.Mud
        end
    "#).exec().unwrap();
    let mut params = AgentParameters::navigation_default();
    params.costs.insert("Ice".into(), 3.);
    params.costs.insert("Mud".into(), 5.);
    let nav = NavWorld::build(&ctx, &params, Bounds { low: [-4.; 3], high: [4.; 3] }).unwrap();
    // Half a stud clear, half at 3x and one at 5x, in either direction.
    for x in [-1., 1.] {
        assert_eq!(nav.walk_cost([x,0.,0.], [-x,0.,0.], 1.), 3.5);
        assert_eq!(nav.walk_cost([x,4.,0.], [-x,4.,0.], 1.), 1.);
    }
}

#[test]
fn discounted_zone_prices_are_symmetric_at_boundaries_and_overlaps() {
    let (lua, ctx, _) = super::pathfinding_tests::setup();
    lua.load(r#"
        local v=Vector3.new
        local floor=Instance.new("Part",workspace)
        floor.Anchored,floor.Size,floor.Position=true,v(10,1,10),v(0,-.5,0)
        local function zone(name,x)
            local p=Instance.new("Part",workspace)
            p.Anchored,p.CanCollide,p.Size,p.Position=true,false,v(1.5,2,4),v(x,1,0)
            Instance.new("PathfindingModifier",p).Label=name
        end
        zone("Road",1)
        zone("Danger",2)
    "#).exec().unwrap();
    let mut params = AgentParameters::navigation_default();
    params.radius = 0.5;
    params.costs.insert("Road".into(),0.25);
    for (danger,expected) in [(1.,0.625),(4.,1.5625)] {
        params.costs.insert("Danger".into(),danger);
        let nav = NavWorld::build(&ctx,&params,Bounds { low: [-5.;3], high: [5.;3] }).unwrap();
        let price = |a,b| {
            let (cost,_) = nav.evaluate_standing(b,0.,0.,&params).unwrap();
            nav.edge_price([a,0.,0.],[b,0.,0.],cost as f32,&params)
        };
        // Road covers [0,2], danger covers [1,3], with a shared stud.
        assert_eq!(price(-0.5,0.5),0.625);
        assert_eq!(price(0.5,-0.5),0.625);
        assert_eq!(price(-0.5,3.5),expected);
        assert_eq!(price(3.5,-0.5),expected);
    }
    // Both discounts together underflow even in f64. The undiscounted
    // quarter of the edge still costs 3x for its ice floor.
    lua.load("workspace.Part.Material=Enum.Material.Ice").exec().unwrap();
    params.costs.insert("Ice".into(),3.);
    params.costs.insert("Road".into(),1e-200);
    params.costs.insert("Danger".into(),1e-200);
    let nav = NavWorld::build(&ctx,&params,Bounds { low: [-5.;3], high: [5.;3] }).unwrap();
    assert_eq!(nav.edge_price([-0.5,0.,0.],[1.5,0.,0.],0.,&params),0.75);
}

#[test]
fn floor_and_zone_prices_multiply_only_on_their_shared_interval() {
    let (lua, ctx, _) = super::pathfinding_tests::setup();
    lua.load(r#"
        local v=Vector3.new
        local floor=Instance.new("Part",workspace)
        floor.Anchored,floor.Size,floor.Position=true,v(8,1,8),v(0,-.5,0)
        local ice=Instance.new("Part",workspace)
        ice.Anchored,ice.Size,ice.Position=true,v(1,1,4),v(-1,-.5,0)
        ice.Material=Enum.Material.Ice
        zone=Instance.new("Part",workspace)
        zone.Anchored,zone.CanCollide,zone.Size=true,false,v(.5,2,4)
        Instance.new("PathfindingModifier",zone).Label="Danger"
    "#).exec().unwrap();
    let mut params = AgentParameters::navigation_default();
    params.radius = 0.5;
    params.costs.insert("Ice".into(), 3.);
    params.costs.insert("Danger".into(), 5.);
    // Four studs of travel, one stud each of ice and danger. Their
    // overlap is zero, half a stud, then a full stud.
    for (center, expected) in [(1.,2.5),(-0.5,3.5),(-1.,4.5)] {
        lua.load(format!("zone.Position=Vector3.new({center},1,0)")).exec().unwrap();
        let nav = NavWorld::build(&ctx,&params,Bounds { low: [-5.;3], high: [5.;3] }).unwrap();
        for x in [-2.,2.] {
            assert_eq!(nav.edge_price([x,0.,0.],[-x,0.,0.],1.,&params),expected);
        }
    }
}

#[test]
fn stacked_walk_probes_only_evaluate_the_reachable_storey() {
    let (lua, ctx, _) = super::pathfinding_tests::setup();
    lua.load(r#"
        for i=0,30 do
            local floor=Instance.new("Part",workspace)
            floor.Anchored,floor.Size,floor.Position=true,Vector3.new(40,1,20),Vector3.new(0,8*i-.5,0)
        end
    "#).exec().unwrap();
    let params = AgentParameters::navigation_default();
    let nav = NavWorld::build(&ctx,&params,Bounds { low: [-20.;3], high: [20.,250.,20.] }).unwrap();
    assert_eq!(nav.layers_at(0.,0.,&params).len(),31);
    let mut surfaces = Vec::new();
    FLOOR_SPILLS.with(|count| count.set(0));
    nav.visit_standing(0.,0.,0.,184.,&params,|y, cost, label| surfaces.push((y,cost,label)));
    assert_eq!(surfaces.len(),24);
    assert_eq!(FLOOR_SPILLS.with(|count| count.get()),0);
    surfaces.clear();
    nav.visit_standing(0.,0.,0.,240.,&params,|y, cost, label| surfaces.push((y,cost,label)));
    assert_eq!(surfaces.len(),31);
    assert_eq!(surfaces.last().unwrap().0,240.);
    assert_eq!(FLOOR_SPILLS.with(|count| count.get()),1);
    let a = [-1.,120.,0.];
    let b = [1.,120.,0.];
    FLOOR_CHECKS.with(|count| count.set(0));
    FLOOR_CANDIDATES.with(|count| count.set(0));
    assert!(check_walk_step(&nav,&params,a,b));
    assert!(walk_los_clear(&nav,&params,a,b,1.,""));
    assert_eq!(FLOOR_CHECKS.with(|count| count.get()),3);
    assert_eq!(FLOOR_CANDIDATES.with(|count| count.get()),3);
    // A top just beyond the band can hide an otherwise valid floor.
    // Keep the same deduplication result as an unrestricted query.
    lua.load(r#"
        local p=Instance.new("Part",workspace)
        p.Anchored,p.Size,p.Position=true,Vector3.new(40,.25,20),Vector3.new(0,120.125,0)
    "#).exec().unwrap();
    let nav = NavWorld::build(&ctx,&params,Bounds { low: [-20.;3], high: [20.,250.,20.] }).unwrap();
    assert!(nav.layers_between(0.,0.,&params,119.9,120.1).is_empty());
    assert_eq!(nav.layers_between(0.,0.,&params,120.2,120.3)[0].y,120.25);
}

#[cfg(test)]
thread_local! {
    static FLOOR_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static FLOOR_CANDIDATES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static FLOOR_SPILLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[test]
fn ledge_drop_cannot_cross_a_low_exclusion_at_takeoff() {
    let (lua, ctx, _) = super::pathfinding_tests::setup();
    lua.load(r#"
        local deck=Instance.new("Part",workspace)
        deck.Anchored,deck.Size,deck.Position=true,Vector3.new(12,2,12),Vector3.new(-6,2,0)
        local ground=Instance.new("Part",workspace)
        ground.Anchored,ground.Size,ground.Position=true,Vector3.new(12,2,12),Vector3.new(6,-1,0)
        local zone=Instance.new("Part",workspace)
        zone.Anchored,zone.CanCollide=true,false
        zone.Size,zone.Position=Vector3.new(.1,1,16),Vector3.new(-.5,3.5,0)
        modifier=Instance.new("NavigationModifier",zone)
        modifier.Mode=Enum.NavigationModifierMode.Excluded
    "#).exec().unwrap();
    let mut params = AgentParameters::navigation_default();
    params.max_step = 3.;
    let allowed = || {
        let nav = NavWorld::build(&ctx, &params, Bounds { low: [-12.;3], high: [12.;3] }).unwrap();
        check_walk_step(&nav, &params, [-2.,3.,0.], [2.,0.,0.])
    };
    assert!(!allowed(), "drop crossed a foot-height exclusion");
    lua.load("modifier.Mode=Enum.NavigationModifierMode.Ignored").exec().unwrap();
    assert!(allowed());
}

#[test]
fn climb_checks_thin_exclusions_at_approach_lip_and_landing() {
    let (lua, ctx, _) = super::pathfinding_tests::setup();
    lua.load(r#"
        local truss=Instance.new("TrussPart",workspace)
        truss.Anchored,truss.Size,truss.Position=true,Vector3.new(2,16,2),Vector3.new(3,8,0)
        zone=Instance.new("Part",workspace)
        zone.Anchored,zone.CanCollide=true,false
        zone.Size=Vector3.new(.1,.05,8)
        local modifier=Instance.new("NavigationModifier",zone)
        modifier.Mode=Enum.NavigationModifierMode.Excluded
        modifier.ClearanceScale=.1
    "#).exec().unwrap();
    let mut params = AgentParameters::navigation_default();
    params.can_climb = true;
    for (x,y,allowed) in [(3.,15.,true),(0.,0.025,false),(3.,16.025,false),
                          (6.,16.025,false),(6.,17.,false),(6.,22.,true)] {
        lua.load(format!("zone.Position=Vector3.new({x},{y},0)")).exec().unwrap();
        let nav = NavWorld::build(&ctx, &params, Bounds { low: [-8.;3], high: [24.;3] }).unwrap();
        assert_eq!(check_climb_step(&nav,&params,[0.;3],[6.,16.,0.]),allowed,"zone at {x}, {y}");
    }
}

#[test]
fn jump_exclusions_apply_at_both_feet_but_allow_clear_flight() {
    let (lua, ctx, _) = super::pathfinding_tests::setup();
    lua.load(r#"
        zone=Instance.new("Part",workspace)
        zone.Anchored,zone.CanCollide=true,false
        zone.Size=Vector3.new(.2,1,8)
        local modifier=Instance.new("NavigationModifier",zone)
        modifier.Mode=Enum.NavigationModifierMode.Excluded
    "#).exec().unwrap();
    let params = AgentParameters::navigation_default();
    for (x, y, allowed) in [(0., 0.5, true), (-4., 0.5, false), (4., 0.5, false),
                             (-4., -1., true), (4., -1., true)] {
        lua.load(format!("zone.Position=Vector3.new({x},{y},0)")).exec().unwrap();
        let nav = NavWorld::build(&ctx, &params, Bounds { low: [-12.;3], high: [12.;3] }).unwrap();
        assert_eq!(check_jump_arc(&nav, &params, [-4.,0.,0.], [4.,0.,0.]), allowed,
            "zone at {x}, {y}");
    }
}

#[test]
fn narrow_excluded_zones_block_walks_and_flights_until_ignored() {
    let (lua, ctx, _sched) = super::pathfinding_tests::setup();
    lua.load(r#"
        local floor=Instance.new("Part",workspace)
        floor.Anchored,floor.Size,floor.Position=true,Vector3.new(32,2,12),Vector3.new(0,-1,0)
        local zone=Instance.new("Part",workspace)
        zone.Anchored,zone.CanCollide=true,false
        zone.Size,zone.Position=Vector3.new(.05,20,32),Vector3.new(.45,9,0)
        modifier=Instance.new("NavigationModifier",zone)
        modifier.Mode=Enum.NavigationModifierMode.Excluded
        modifier.ClearanceScale=.01
    "#).exec().unwrap();
    let params = AgentParameters::navigation_default();
    let start = [-8., 0., 0.];
    let finish = [8., 0., 0.];
    let nav = NavWorld::build(&ctx, &params, Bounds { low: [-20.; 3], high: [20.; 3] }).unwrap();
    assert!(!check_walk_step(&nav, &params, start, finish), "walk crossed exclusion");
    assert!(!check_jump_arc(&nav, &params, [-3.,0.,0.], [3.,0.,0.]), "flight crossed exclusion");
    assert_eq!(navigation_compute(&ctx, &params, start, finish).0, "NoPath");
    lua.load("modifier.Mode=Enum.NavigationModifierMode.Ignored").exec().unwrap();
    assert_eq!(navigation_compute(&ctx, &params, start, finish).0, "Success");
}

#[test]
fn reduced_navigation_clearance_does_not_open_a_solid_wall() {
    let (lua, ctx, _sched) = super::pathfinding_tests::setup();
    lua.load(r#"
        local floor=Instance.new("Part",workspace)
        floor.Anchored,floor.Size,floor.Position=true,Vector3.new(32,2,12),Vector3.new(0,-1,0)
        wall=Instance.new("Part",workspace)
        wall.Anchored,wall.Size,wall.Position=true,Vector3.new(.05,20,32),Vector3.new(.35,9,0)
        Instance.new("NavigationModifier",wall).ClearanceScale=.025
    "#).exec().unwrap();
    let params = AgentParameters::navigation_default();
    let start = [-8., 0., 0.];
    let finish = [8., 0., 0.];
    let nav = NavWorld::build(&ctx, &params, Bounds { low: [-20.; 3], high: [20.; 3] }).unwrap();
    assert!(!check_walk_step(&nav, &params, start, finish));
    assert!(!check_jump_arc(&nav, &params, [-3.,0.,0.], [3.,0.,0.]));
    assert_eq!(navigation_compute(&ctx, &params, start, finish).0, "NoPath");
    lua.load("wall.Position=Vector3.new(0,9,24)").exec().unwrap();
    assert_eq!(navigation_compute(&ctx, &params, start, finish).0, "Success");
}

#[test]
fn navigation_large_clearance_only_expands_relevant_obstacles() {
    let (lua, ctx, _sched) = super::pathfinding_tests::setup();
    lua.load(r#"
        for i = 1, 2 do
            local wall = Instance.new("Part", workspace)
            wall.Anchored, wall.Size = true, Vector3.new(1,20,10)
            wall.Position = Vector3.new(i*40,0,0)
            if i == 1 then
                Instance.new("NavigationModifier", wall).ClearanceScale = 64
            end
        end
    "#).exec().unwrap();
    let params = AgentParameters::navigation_default();
    let bounds = Bounds { low: [-4.; 3], high: [4.; 3] };
    let nav = NavWorld::build(&ctx, &params, bounds).unwrap();
    assert_eq!(nav.solids.len(), 1);
    assert_eq!(nav.bucket_dims, [2, 2]);
    assert!(!nav.cylinder_air_clear(0., 0., params.radius, 0., 4.));
}

// Visit just the perimeter. Preserve x-major order because the first
// equally good candidate wins when projecting an endpoint.
fn snap_ring(ring: i32) -> impl Iterator<Item = (i32, i32)> {
    (-ring..=ring).flat_map(move |x| {
        let stride = if x.abs() == ring { 1 } else { (2 * ring) as usize };
        (-ring..=ring).step_by(stride).map(move |z| (x, z))
    })
}

#[test]
fn flat_route_compares_link_fares_to_the_actual_floor_rate() {
    let (lua, ctx, _) = super::pathfinding_tests::setup();
    lua.load(r#"
        local floor=Instance.new("Part",workspace)
        floor.Anchored,floor.Size,floor.Position=true,Vector3.new(128,2,32),Vector3.new(0,-1,0)
        floor.Material=Enum.Material.Mud
        local function stop(x)
            local a=Instance.new("Attachment",floor)
            a.Position=Vector3.new(x,1,0)
            return a
        end
        local link=Instance.new("PathfindingLink",workspace)
        link.Attachment0,link.Attachment1,link.Label=stop(-40),stop(40),"Shuttle"
        link.IsBidirectional=false
    "#).exec().unwrap();
    let mut params=AgentParameters::default();
    params.costs.insert("Mud".into(),3.);
    for (fare, sign, direct) in [(4.,1.,true),(2.,1.,false),(0.1,-1.,true),(0.1,1.,false)] {
        params.costs.insert("Shuttle".into(),fare);
        ROUTE_EXPANSIONS.with(|n| n.set(0));
        let (status, points) = navigation_compute(&ctx,&params,[-48.*sign,0.,0.],[48.*sign,0.,0.]);
        assert_eq!(status,"Success");
        assert_eq!(points.iter().any(|p| p.action=="Custom" && p.label=="Shuttle"),!direct);
        assert_eq!(ROUTE_EXPANSIONS.with(|n| n.get())==0,direct,"fare {fare}, direction {sign}");
    }
}

#[test]
fn flat_walk_skips_remote_exclusions_but_keeps_discounted_detours() {
    let (lua, ctx, _) = super::pathfinding_tests::setup();
    lua.load(r#"
        local floor=Instance.new("Part",workspace)
        floor.Anchored,floor.Size,floor.Position=true,Vector3.new(128,2,64),Vector3.new(0,-1,0)
        strip=Instance.new("Part",workspace)
        strip.Anchored,strip.CanCollide=true,false
        strip.Size,strip.Position=Vector3.new(72,8,4),Vector3.new(0,4,10)
        local modifier=Instance.new("PathfindingModifier",strip)
        modifier.PassThrough,modifier.Label=true,"Road"
    "#).exec().unwrap();
    let check = |cost, direct| {
        let mut params=AgentParameters::default();
        params.can_jump=false;
        params.costs.insert("Road".into(),cost);
        ROUTE_EXPANSIONS.with(|n| n.set(0));
        let (status, points) = navigation_compute(&ctx,&params,[-48.,0.,0.],[48.,0.,0.]);
        assert_eq!(status,"Success");
        assert_eq!(ROUTE_EXPANSIONS.with(|n| n.get())==0,direct);
        points
    };
    check(f64::INFINITY,true);
    check(2.,true);
    assert!(check(0.1,false).iter().any(|p| p.label=="Road"));
    lua.load("strip.Position=Vector3.new(0,4,2.5)").exec().unwrap();
    assert!(check(f64::INFINITY,false).iter().any(|p| p.position[2]<0.));
}

#[test]
fn flat_route_skips_remote_walls_but_respects_body_clearance() {
    let (lua, ctx, _) = super::pathfinding_tests::setup();
    lua.load(r#"
        local floor=Instance.new("Part",workspace)
        floor.Anchored,floor.Size,floor.Position=true,Vector3.new(128,2,128),Vector3.new(0,-1,0)
        wall=Instance.new("Part",workspace)
        wall.Anchored,wall.Size,wall.Position=true,Vector3.new(2,20,2),Vector3.new(-24,10,24)
    "#).exec().unwrap();
    let mut params=AgentParameters::default();
    params.can_jump=false;
    let check = |direct| {
        ROUTE_EXPANSIONS.with(|n| n.set(0));
        let (status, _) = navigation_compute(&ctx,&params,[-40.,0.,-40.],[40.,0.,40.]);
        assert_eq!(status,"Success");
        assert_eq!(ROUTE_EXPANSIONS.with(|n| n.get())==0,direct);
    };
    check(true);
    // The centerline misses this corner, but the agent's radius does not.
    lua.load("wall.Position=Vector3.new(-2,10,2)").exec().unwrap();
    check(false);
    lua.load("wall.Position=Vector3.new(0,16,0)").exec().unwrap();
    check(true);
    lua.load("wall.Position=Vector3.new(0,14,0)").exec().unwrap();
    check(false);
}

#[test]
fn tile_seams_skip_search_but_missing_tiles_and_walls_do_not() {
    let (lua, ctx, _) = super::pathfinding_tests::setup();
    lua.load(r#"
        tiles={}
        for i=-4,4 do
            local p=Instance.new("Part",workspace)
            p.Anchored,p.Size,p.Position=true,Vector3.new(16,2,24),Vector3.new(i*16,-1,0)
            tiles[i]=p
        end
    "#).exec().unwrap();
    let mut params = AgentParameters::default();
    params.can_jump=false;
    let check = |expected, direct| {
        for sign in [-1.,1.] {
            ROUTE_EXPANSIONS.with(|n| n.set(0));
            let (status, _) = navigation_compute(&ctx, &params,
                [-64.*sign,0.,-8.*sign], [64.*sign,0.,8.*sign]);
            assert_eq!(status,expected);
            assert_eq!(ROUTE_EXPANSIONS.with(|n| n.get())==0,direct);
        }
    };
    check("Success",true);
    lua.load("tiles[0].Parent=nil").exec().unwrap();
    check("NoPath",false);
    lua.load("tiles[0].Size=Vector3.new(16,24,24); tiles[0].Parent=workspace").exec().unwrap();
    check("NoPath",false);
}

#[test]
fn maximum_length_flat_route_keeps_both_endpoints_without_grid_search() {
    let (lua, ctx, _) = super::pathfinding_tests::setup();
    lua.load(r#"
        local p=Instance.new("Part",workspace)
        p.Anchored,p.Size,p.Position=true,Vector3.new(1100,2,40),Vector3.new(0,-1,0)
    "#).exec().unwrap();
    let mut params = AgentParameters::default();
    params.waypoint_spacing = 4.;
    ROUTE_EXPANSIONS.with(|n| n.set(0));
    let (status, points) = navigation_compute(&ctx, &params, [-512.,2.,0.], [512.,2.,0.]);
    assert_eq!(status, "Success");
    assert_eq!(points.len(),257);
    for (i,point) in points.iter().enumerate() {
        assert_eq!(point.position, [i as f64 * 4. - 512., 0., 0.]);
        assert_eq!(point.action,"Walk");
    }
    assert_eq!(ROUTE_EXPANSIONS.with(|n| n.get()),0);
}

#[test]
fn snap_rings_keep_original_tie_order_without_interior_points() {
    for ring in 1..=32i32 {
        let reference = (-ring..=ring).flat_map(|x| {
            (-ring..=ring).filter_map(move |z| {
                (x.abs() == ring || z.abs() == ring).then_some((x, z))
            })
        });
        assert!(snap_ring(ring).eq(reference));
    }
}

// Clip a horizontal walk projection against the three barycentric
// half-spaces, returning the face height and its rate along the walk.
fn triangle_walk([a,b,c]: &[[f64;3];3], mid: [f64;3], delta: [f64;3], tolerance: f64,
    mut clip: impl FnMut(f64,f64) -> bool) -> Option<(f64,f64)> {
    let u = [0,1,2].map(|k| b[k]-a[k]);
    let v = [0,1,2].map(|k| c[k]-a[k]);
    let det = u[0]*v[2]-u[2]*v[0];
    if det.abs() < 1e-9 { return None; }
    let coords = |x:f64,z:f64| ((x*v[2]-z*v[0])/det,(z*u[0]-x*u[2])/det);
    let (s,t) = coords(mid[0]-a[0],mid[2]-a[2]);
    let (ds,dt) = coords(delta[0],delta[2]);
    if !clip(s+tolerance,ds) || !clip(t+tolerance,dt) || !clip(1.-s-t+tolerance,-ds-dt) {
        return None;
    }
    Some((a[1]+s*u[1]+t*v[1],ds*u[1]+dt*v[1]))
}

fn triangle_support(pts: &[[f64;3];3], mid: [f64;3], delta: [f64;3], band: f64, min_up: f64) -> Option<(f64,f64)> {
    let (mut lo,mut hi) = (-0.5_f64,0.5_f64);
    let mut inside = |a:f64,d:f64| {
        if d > 0. { lo = lo.max(-a/d); }
        else if d < 0. { hi = hi.min(-a/d); }
        else if a < 0. { return false; }
        lo <= hi
    };
    let (height,slope) = triangle_walk(pts,mid,delta,1e-6,&mut inside)?;
    if min_up > 0. {
        let [a,b,c] = pts;
        let u = [0,1,2].map(|k| b[k]-a[k]);
        let v = [0,1,2].map(|k| c[k]-a[k]);
        let nx = u[1]*v[2]-u[2]*v[1];
        let ny = u[2]*v[0]-u[0]*v[2];
        let nz = u[0]*v[1]-u[1]*v[0];
        if ny.abs() < (min_up-1e-7)*(nx*nx+ny*ny+nz*nz).sqrt() { return None; }
    }
    let gap = mid[1]-height;
    let rate = delta[1]-slope;
    (inside(band+gap,rate) && inside(band-gap,-rate)).then_some((lo,hi))
}

impl NavWorld {
    // The upper-body cylinder leaves room for steps. A low, narrow wall
    // can fit in that space and between two foot probes. Check the actual
    // rotated footprint before trusting a clear pair of samples.
    fn hidden_step(&self, from: [f64;3], to: [f64;3], samples: usize, params: &AgentParameters) -> bool {
        if self.solids.len() < 2 { return false; }
        let delta = [0,1,2].map(|k| (to[k]-from[k])/samples as f64);
        for i in 0..samples {
            let mid = [0,1,2].map(|k| from[k]+(i as f64+0.5)*delta[k]);
            let Some(bucket) = self.bucket_index(mid[0],mid[2]) else { continue };
            let feet = mid[1]+delta[1].abs()*0.5;
            for &id in &self.solid_buckets[bucket] {
                let solid = &self.solids[id as usize];
                if solid.bounds.high[1] <= feet+params.max_step+1e-5
                    || solid.bounds.low[1] >= feet+params.height-0.02 { continue; }
                let ShapeGeometry::AxisAlignedYBox { center, half, rot_xz:r } = &solid.geom
                    else {
                        // A long diagonal strip can cross only a tiny part
                        // of the step even when its bounds cover both probes.
                        let b = solid.bounds;
                        if [0,2].into_iter().any(|k| {
                            let radius = delta[k].abs()*0.5;
                            mid[k]+radius < b.low[k] || mid[k]-radius > b.high[k]
                        }) { continue; }
                        let low = feet+params.max_step+1e-5;
                        let high = feet+params.height-0.02;
                        if high <= low { continue; }
                        let center = [mid[0],(low+high)*0.5,mid[2]];
                        let step = [delta[0],0.,delta[2]];
                        let band = (high-low)*0.5;
                        // Adjacent faces and curved surface cuts belong to
                        // one obstacle. A seam isn't a separate hidden step.
                        let (mut lo,mut hi) = (0.5_f64,-0.5_f64);
                        let mut include = |a:f64,b:f64| {
                            if a < b {
                                lo = lo.min(a);
                                hi = hi.max(b);
                            }
                            lo <= -0.5 || hi >= 0.5
                        };
                        let mut raised = |pts: &[[f64;3];3]| triangle_support(pts,center,step,band,0.)
                            .is_some_and(|(a,b)| include(a,b));
                        match &solid.geom {
                            ShapeGeometry::Polyhedron { .. } =>
                                solid.geom.poly_crossings(center,step,band,0.,include),
                            ShapeGeometry::Curved { .. } =>
                                solid.geom.curved_crossings(center,step,band,0.,include),
                            ShapeGeometry::Triangle { pts, .. } => raised(pts),
                            ShapeGeometry::Hull { mesh,index,floors } => floors
                                .get_or_init(|| mesh.navigation_hull_faces(*index)).iter().any(raised),
                            _ => false,
                        };
                        if lo > -0.5 && hi < 0.5 && lo < hi { return true; }
                        continue;
                    };
                let (mut lo,mut hi) = (-0.5_f64,0.5_f64);
                for (x,z,h) in [(r[0],r[2],half[0]),(r[1],r[3],half[2])] {
                    let a = x*(mid[0]-center[0])+z*(mid[2]-center[2]);
                    let d = x*delta[0]+z*delta[2];
                    if d == 0. {
                        if a.abs() > h { hi = -1.; break; }
                    } else {
                        let (p,q) = ((-h-a)/d,(h-a)/d);
                        lo = lo.max(p.min(q));
                        hi = hi.min(p.max(q));
                    }
                }
                // Steps reaching a probe are resolved by the usual layer
                // solver, which knows the preceding stair height.
                if lo > -0.5 && hi < 0.5 && lo < hi { return true; }
            }
        }
        false
    }

    // A point sample on either bank does not prove the space between
    // them is supported. Reject uncovered intervals, leaving actual
    // standing height and slope checks to the ordinary layer probes.
    fn spans_gap(&self, from: [f64;3], to: [f64;3], samples: usize, band: f64, min_up: f64) -> bool {
        if self.solids.len() == 1 && matches!(self.solids[0].geom, ShapeGeometry::AxisAlignedYBox { .. }) {
            return false;
        }
        let delta = [0,1,2].map(|k| (to[k]-from[k])/samples as f64);
        let mut spans = Vec::new();
        for i in 0..samples {
            let mid = [0,1,2].map(|k| from[k]+(i as f64+0.5)*delta[k]);
            // Buckets include half a stud of padding; each probe spans
            // at most one stud horizontally.
            let Some(index) = self.bucket_index(mid[0],mid[2]) else { return true };
            let mut reach = -0.5_f64;
            spans.clear();
            for &id in &self.solid_buckets[index] {
                let solid = &self.solids[id as usize];
                let b = solid.bounds;
                let margin = band + delta[1].abs()*0.5;
                if b.high[1] < mid[1]-margin || b.low[1] > mid[1]+margin { continue; }
                let mut cover = |lo:f64,hi:f64| {
                    if hi > reach {
                        if lo <= reach { reach = hi; }
                        else { spans.push((lo,hi)); }
                    }
                    reach >= 0.5
                };
                let (mut lo,mut hi) = (-0.5_f64,0.5_f64);
                let mut clip = |a:f64,d:f64,h:f64| {
                    let h = h+1e-5;
                    if d == 0. { return a.abs() <= h; }
                    let (p,q) = ((-h-a)/d,(h-a)/d);
                    lo = lo.max(p.min(q));
                    hi = hi.min(p.max(q));
                    lo <= hi
                };
                if let ShapeGeometry::Triangle { pts, .. } = &solid.geom {
                    let Some(span) = triangle_support(pts,mid,delta,band,min_up) else { continue };
                    (lo,hi) = span;
                } else if matches!(solid.geom, ShapeGeometry::Interior(_)) {
                    // The shell tests containment, not support. Only the
                    // mesh's individual faces can bridge an opening.
                    continue;
                } else if let ShapeGeometry::AxisAlignedYBox {center,half,rot_xz:r} = &solid.geom {
                    if b.high[1] > mid[1]+margin { continue; }
                    let mut axis = |x:f64,z:f64,h:f64| clip(
                        x*(mid[0]-center[0])+z*(mid[2]-center[2]),x*delta[0]+z*delta[2],h);
                    if !axis(r[0],r[2],half[0]) || !axis(r[1],r[3],half[2]) { continue; }
                } else {
                    // Cull the whole subsegment before solving individual surfaces.
                    if ![0,2].into_iter().all(|k| clip(mid[k]-(b.low[k]+b.high[k])*0.5,
                        delta[k],(b.high[k]-b.low[k])*0.5)) { continue; }
                    if matches!(solid.geom, ShapeGeometry::Curved { .. }) {
                        if solid.geom.curved_crossings(mid,delta,band,min_up,cover) { break; }
                        continue;
                    }
                    if matches!(solid.geom, ShapeGeometry::Polyhedron { .. }) {
                        if solid.geom.poly_crossings(mid,delta,band,min_up,cover) { break; }
                        continue;
                    }
                    if let ShapeGeometry::Hull { mesh, index, floors } = &solid.geom {
                        let faces = floors.get_or_init(|| mesh.navigation_hull_faces(*index));
                        if !faces.is_empty() {
                            if faces.iter().filter_map(|pts| triangle_support(pts,mid,delta,band,min_up))
                                .any(|(a,b)| cover(a,b)) { break; }
                            continue;
                        }
                    }
                }
                if cover(lo,hi) { break; }
            }
            if reach >= 0.5 { continue; }
            spans.sort_unstable_by(|a,b| a.0.total_cmp(&b.0));
            for &(lo,hi) in &spans {
                if lo > reach { return true; }
                reach = reach.max(hi);
            }
            if reach < 0.5 { return true; }
        }
        false
    }

    // Conservatively clip the centerline against an obstacle expanded
    // by the agent's footprint. A miss proves the entire walk is clear.
    fn outside_walk(b: Bounds, from: [f64;3], to: [f64;3], height: f64, radius: f64) -> bool {
        if b.low[1] > from[1] + height + 1e-4 || b.high[1] < from[1] - 0.12 {
            return true;
        }
        let pad = radius.max(0.05) + 1e-4;
        let (mut lo, mut hi) = (0_f64, 1_f64);
        for axis in [0,2] {
            let d = to[axis] - from[axis];
            let near = b.low[axis] - pad - from[axis];
            let far = b.high[axis] + pad - from[axis];
            if d == 0. {
                if near > 0. || far < 0. { return true; }
            } else {
                let (a,b) = (near/d, far/d);
                lo = lo.max(a.min(b));
                hi = hi.min(a.max(b));
                if lo > hi { return true; }
            }
        }
        false
    }

    // Clip the route to each horizontal rectangle in its own XZ axes.
    // A clear line is only sufficient when the union supports every
    // point and all surfaces have the same cost and waypoint label.
    fn flat_walk(&self, from: [f64;3], to: [f64;3], cost: f64, label: &str, params: &AgentParameters) -> bool {
        // Zone costs multiply the surface rate. Even an off-route
        // discount may be cheaper than walking straight to the goal.
        for zone in &self.zones {
            let radius = zone_radius(params.radius, zone.clearance_scale);
            if zone.cost_mult < 1. || !Self::outside_walk(zone.bounds, from, to, params.height, radius) {
                return false;
            }
        }
        if self.solids.len() == 1 {
            return matches!(self.solids[0].geom, ShapeGeometry::AxisAlignedYBox { .. });
        }
        let mut spans = Vec::new();
        let mut reach = 0_f64;
        for solid in &self.solids {
            // Even a distant discount can make a detour preferable.
            if solid.cost_mult < cost { return false; }
            let radius = params.radius * f64::from(solid.clearance_scale);
            if Self::outside_walk(solid.bounds, from, to, params.height, radius) { continue; }
            let ShapeGeometry::AxisAlignedYBox { center, half, rot_xz: r } = &solid.geom else {
                return false;
            };
            if center[1] + half[1] != from[1] || solid.cost_mult != cost || solid.label != label {
                return false;
            }
            if reach >= 1. { continue; }
            let (mut lo, mut hi) = (0_f64, 1_f64);
            for (x,z,h) in [(r[0],r[2],half[0]), (r[1],r[3],half[2])] {
                let a = x*(from[0]-center[0]) + z*(from[2]-center[2]);
                let d = x*(to[0]-from[0]) + z*(to[2]-from[2]);
                if d == 0. {
                    if a.abs() > h { hi = -1.; break; }
                } else {
                    let near = (-h-a)/d;
                    let far = (h-a)/d;
                    lo = lo.max(near.min(far));
                    hi = hi.min(near.max(far));
                }
            }
            if hi <= lo || hi <= reach { continue; }
            if lo <= reach { reach = hi; } else { spans.push((lo,hi)); }
        }
        if reach >= 1. { return true; }
        spans.sort_unstable_by(|a,b| a.0.total_cmp(&b.0));
        for (lo,hi) in spans {
            if lo > reach { return false; }
            reach = reach.max(hi);
        }
        reach >= 1.
    }

    fn build(
        ctx: &WorldRef,
        params: &AgentParameters,
        query_bounds: Bounds,
    ) -> Option<Self> {
        Self::build_for(ctx, params, query_bounds, None)
    }

    // None builds a search graph. A known route needs only its crossings;
    // ground probes and ordinary walks need no links at all.
    fn build_for(
        ctx: &WorldRef,
        params: &AgentParameters,
        query_bounds: Bounds,
        route: Option<&[ComputedWaypoint]>,
    ) -> Option<Self> {
        let world = ctx.borrow();
        let workspace_id = world
            .services
            .get("Workspace")
            .filter(|id| world.nodes.is_live(id))
            .cloned()
            .or_else(|| world.nodes.first_live_id_of_class("Workspace"))?;

        let mut ws_memo = HashMap::new();
        let mut is_basepart_cache: HashMap<String, bool> = HashMap::new();

        // Cached class lists keep these passes independent of the size of
        // the static map on repeated navigation queries.
        let mut part_modifiers: HashMap<String, ModifierInfo> = HashMap::new();
        let mut model_modifiers: HashMap<String, ModifierInfo> = HashMap::new();
        let mut link_ids = Vec::new();
        let need_links = route.is_none_or(|points| points.windows(2).any(|p| p[0].action == ACTION_CUSTOM));
        let modifiers = world.nodes.class_ids_any(match (params.navigation_links, need_links) {
            (true, true) => &["PathfindingModifier", "PathfindingLink", "NavigationLink", "NavigationModifier"],
            (false, true) => &["PathfindingModifier", "PathfindingLink"],
            (true, false) => &["PathfindingModifier", "NavigationModifier"],
            (false, false) => &["PathfindingModifier"],
        });
        for mod_id in modifiers.iter().map(String::as_str) {
            if !in_workspace_root(&world, mod_id, &workspace_id, &mut ws_memo) {
                continue;
            }
            if matches!(world.nodes.class_name(mod_id), Some("PathfindingLink" | "NavigationLink")) {
                link_ids.push(mod_id);
                continue;
            }
            let Some(class) = world.nodes.class_name(mod_id) else { continue };
            let prop = |key| read_prop_non_materializing(&world, mod_id, class, key);
            let mode = if class == "NavigationModifier" {
                let value = prop("Mode").unwrap_or_default();
                let code = value["$enum"]["value"].as_i64().or_else(|| value.as_i64());
                let name = value["$enum"]["name"].as_str().or_else(|| value.as_str());
                match (code, name) {
                    (Some(1), _) | (_, Some("Ignored")) => ModifierMode::Ignored,
                    (Some(2), _) | (_, Some("Excluded")) => ModifierMode::Excluded,
                    _ => ModifierMode::Obstacle,
                }
            } else if prop("PassThrough").and_then(|v| v.as_bool()).unwrap_or(false) {
                ModifierMode::PassThrough
            } else {
                ModifierMode::Legacy
            };
            // Treat the schema's zero default as inherited clearance. Bound
            // the resulting radius by the same limit as an explicit agent.
            let clearance_scale = if class == "NavigationModifier" {
                prop("ClearanceScale").and_then(|v| v.as_f64())
                    .filter(|s| s.is_finite() && *s > 0.)
                    .map_or(1., |s| s.min(128. / params.radius) as f32)
            } else { 1. };
            let info = ModifierInfo { mode, clearance_scale, label: bounded_label(prop("Label")) };
            if let Some(parent_id) = world.nodes.live_parent(mod_id) {
                if let Some(p_cls) = world.nodes.class_name(&parent_id) {
                    let is_bp = *is_basepart_cache
                        .entry(p_cls.to_owned())
                        .or_insert_with(|| {
                            p_cls != "Terrain"
                                && (p_cls == "BasePart"
                                    || world::class_chain(p_cls).iter().any(|c| c == "BasePart"))
                        });
                    if is_bp {
                        part_modifiers.insert(parent_id, info);
                    } else if p_cls != "Workspace" {
                        model_modifiers.insert(parent_id, info);
                    }
                }
            }
        }

        let expanded_bounds = query_bounds.navigation_region(params);
        let max_scale = part_modifiers.values().chain(model_modifiers.values())
            .filter(|m| m.mode != ModifierMode::Ignored)
            .fold(1_f32, |s, m| s.max(m.clearance_scale));
        // Only the broad phase needs the largest clearance. Keep the grid,
        // terrain extraction and unmodified parts inside the local region.
        let candidates = expanded_bounds.with_clearance(params.radius, max_scale);

        let mut solids = Vec::new();
        let mut zones = Vec::new();

        // Roblox's navigation mesh leaves out characters: every part under a
        // model that holds a Humanoid, at any depth (checked on a Roblox
        // server: a path starting at a rig's HumanoidRootPart starts on the
        // floor under it, and a wall inside a Humanoid model doesn't block).
        // So an agent's own character never blocks its path.
        let character_roots = character_roots(&world, &workspace_id);
        let mut character_memo = HashMap::<&str, bool>::new();
        // Share nearest-ancestor lookups across sibling obstacles, including
        // misses. Keep this cache local so reparenting takes effect next scan.
        let mut inherited = HashMap::new();
        let mut ancestors = Vec::new();

        // Select after expanding for modifier clearance. Nearby route checks
        // can then reuse the same rows, including moved and streamed parts.
        let (rows, windowed) = super::geometry::RayCache::spatial_rows(
            &world, candidates.low, candidates.high,
        );
        let mut mesh_work = 0;
        let mut mesh_index_budget = 256 * 1024;
        let mut pending_meshes = Vec::new();
        for id in rows.spatial_candidates(windowed, candidates.low, candidates.high) {
            if !world.nodes.is_live(id) {
                continue;
            }
            let Some(cls) = world.nodes.class_name(id) else {
                continue;
            };
            if cls == "Terrain" {
                if !in_workspace_root(&world, id, &workspace_id, &mut ws_memo) {
                    continue;
                }
                terrain::collect(ctx, id, params, expanded_bounds, &mut solids)?;
                Self::collect_terrain(
                    ctx,
                    id,
                    params,
                    &expanded_bounds,
                    &mut solids,
                )?;
                continue;
            }
            let is_bp = if let Some(&cached) = is_basepart_cache.get(cls) {
                cached
            } else {
                let v = cls == "BasePart"
                    || world::class_chain(cls).iter().any(|c| c == "BasePart");
                is_basepart_cache.insert(cls.to_owned(), v);
                v
            };
            if !is_bp || !in_workspace_root(&world, id, &workspace_id, &mut ws_memo) {
                continue;
            }
            if !character_roots.is_empty()
                && under_any(&world, id, &character_roots, &mut character_memo)
            {
                continue;
            }

            let modifier = part_modifiers.get(id).or_else(|| {
                if model_modifiers.is_empty() {
                    return None;
                }
                // in_workspace_root already validated this chain.
                let mut cur = world.nodes.live_parent_str(id);
                let found = loop {
                    let Some(pid) = cur else { break None };
                    if pid == workspace_id { break None; }
                    if let Some(m) = model_modifiers.get(pid.as_ref()) {
                        break Some(m);
                    }
                    if let Some(&cached) = inherited.get(pid.as_ref()) {
                        break cached;
                    }
                    cur = world.nodes.live_parent_str(&pid);
                    ancestors.push(pid);
                };
                inherited.extend(ancestors.drain(..).map(|parent| (parent, found)));
                found
            });

            let can_collide = read_prop_non_materializing(&world, id, cls, "CanCollide")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let mode = modifier.as_ref().map_or(ModifierMode::Legacy, |m| m.mode);
            if mode == ModifierMode::Ignored { continue; }
            let clearance_scale = modifier.as_ref().map_or(1., |m| m.clearance_scale);
            let expanded_bounds = expanded_bounds.with_clearance(params.radius, clearance_scale);
            if !can_collide && modifier.is_none() {
                continue;
            }

            let Some(size_json) = read_prop_non_materializing(&world, id, cls, "Size") else {
                continue;
            };
            let Some(size) = parse_size(&size_json) else {
                continue;
            };
            let Some(cf_json) = read_prop_non_materializing(&world, id, cls, "CFrame") else {
                continue;
            };
            let Some(frame) = parse_cframe(&cf_json) else {
                continue;
            };

            let half = [size[0] * 0.5, size[1] * 0.5, size[2] * 0.5];
            // Fast bounding-sphere / conservative extent pre-cull before building vertices.
            let max_extent = half[0] + half[1] + half[2];
            if frame.position[0] + max_extent < expanded_bounds.low[0]
                || frame.position[0] - max_extent > expanded_bounds.high[0]
                || frame.position[1] + max_extent < expanded_bounds.low[1]
                || frame.position[1] - max_extent > expanded_bounds.high[1]
                || frame.position[2] + max_extent < expanded_bounds.low[2]
                || frame.position[2] - max_extent > expanded_bounds.high[2]
            {
                continue;
            }

            let shape = super::geometry::simulation_shape(&world,id) as i64;

            let (bounds, geom) = build_shape_geometry(frame, half, shape);
            if !bounds.overlaps(&expanded_bounds) {
                continue;
            }

            let mesh = super::geometry::fixed_mesh(&world, id);
            let mat_name = mesh.then(|| super::geometry::part_hit_material(&world, id).ok())
                .flatten().and_then(|code| material_names().get(&code).cloned())
                .or_else(|| read_prop_non_materializing(&world, id, cls, "Material")
                    .and_then(|v| material_name_from_json(&v)));
            let label = modifier
                .as_ref()
                .map(|m| m.label.clone())
                .unwrap_or_default();
            let cost_mult = if mode == ModifierMode::Excluded {
                f64::INFINITY
            } else if mode == ModifierMode::PassThrough || (mode == ModifierMode::Legacy && !can_collide) {
                resolve_cost(&params.costs, &label, mat_name.as_deref())
            } else {
                params.surface_cost(&label, mat_name.as_deref())
            };

            if matches!(mode, ModifierMode::PassThrough | ModifierMode::Excluded)
                || (mode == ModifierMode::Legacy && !can_collide)
            {
                if !label.is_empty() || cost_mult != 1.0 {
                    if zones.len() >= MAX_OBSTACLES_IN_QUERY { return None; }
                    // One modifier per part, independent of triangle count.
                    let geom = if super::geometry::fixed_mesh(&world, id) {
                        super::geometry::FixedGeometry::navigation_mesh(ctx, id, &mut mesh_work,
                            &mut mesh_index_budget, true)
                            .ok().flatten().map(|m| ShapeGeometry::MeshZone(std::rc::Rc::new(m)))
                            .unwrap_or(geom)
                    } else { geom };
                    zones.push(ModifierZone {
                        clearance_scale,
                        bounds,
                        geom,
                        cost_mult,
                        label,
                    });
                }
            } else {
                if solids.len() >= MAX_OBSTACLES_IN_QUERY { return None; }
                if mesh {
                    pending_meshes.push((solids.len(), id));
                }
                solids.push(SolidObstacle {
                    clearance_scale,
                    bounds,
                    geom,
                    cost_mult,
                    label,
                    is_truss: cls == "TrussPart",
                });
            }
        }
        // Reserve every obstacle before expanding any mesh. A dense mesh
        // must not prevent a later wall or floor from entering the grid.
        // Descending slots allow removing an empty mesh without changing
        // the indices of any pending reservations.
        'expand: for (slot, id) in pending_meshes.into_iter().rev() {
            let Ok(Some(mesh)) = super::geometry::FixedGeometry::navigation_mesh(ctx, id, &mut mesh_work,
                &mut mesh_index_budget, false)
                else { continue };
            let mesh = std::rc::Rc::new(mesh);
            let expanded_bounds = expanded_bounds.with_clearance(params.radius, solids[slot].clearance_scale);
            let base = solids.len();
            let mut first = mesh.closed_shell().then(|| SolidObstacle {
                clearance_scale: solids[slot].clearance_scale,
                bounds: solids[slot].bounds, geom: ShapeGeometry::Interior(mesh.clone()),
                cost_mult: 1., label: String::new(), is_truss: false,
            });
            for (index, (low, high, triangle)) in mesh.navigation_pieces().enumerate() {
                let bounds = Bounds { low, high };
                if !bounds.overlaps(&expanded_bounds) { continue; }
                if first.is_some() && solids.len() >= MAX_OBSTACLES_IN_QUERY {
                    // Keep the reserved box instead of a partial surface.
                    solids.truncate(base);
                    continue 'expand;
                }
                let geom = match triangle {
                    Some(pts) => ShapeGeometry::triangle(pts,mesh.closed_shell().then(|| mesh.clone())),
                    None => ShapeGeometry::Hull { mesh: mesh.clone(), index, floors: Default::default() },
                };
                let piece = SolidObstacle {
                    clearance_scale: solids[slot].clearance_scale,
                    bounds, geom, cost_mult: solids[slot].cost_mult,
                    label: solids[slot].label.clone(), is_truss: false,
                };
                if first.is_none() { first = Some(piece); } else { solids.push(piece); }
            }
            if let Some(piece) = first {
                solids[slot] = piece;
            } else {
                solids.swap_remove(slot);
            }
        }
        drop(rows);

        let origin_x = expanded_bounds.low[0];
        let origin_z = expanded_bounds.low[2];
        let nx = (((expanded_bounds.high[0] - origin_x) / BUCKET_SIZE).ceil() as usize).clamp(1, 256);
        let nz = (((expanded_bounds.high[2] - origin_z) / BUCKET_SIZE).ceil() as usize).clamp(1, 256);
        let mut solid_buckets = vec![Vec::new(); nx * nz];
        let mut reduced_clearance = Vec::new();
        let mut zone_buckets = vec![Vec::new(); nx * nz];

        let pad = params.radius + if params.can_climb { 0.75 } else { 0.5 };
        for (idx, obs) in solids.iter().enumerate() {
            let pad = pad.max(params.radius * f64::from(obs.clearance_scale));
            let Ok(idx16) = u16::try_from(idx) else { break };
            let bx0 = (((obs.bounds.low[0] - pad - origin_x) / BUCKET_SIZE).floor().max(0.0) as usize)
                .min(nx - 1);
            let bx1 = (((obs.bounds.high[0] + pad - origin_x) / BUCKET_SIZE).floor().max(0.0) as usize)
                .min(nx - 1);
            let bz0 = (((obs.bounds.low[2] - pad - origin_z) / BUCKET_SIZE).floor().max(0.0) as usize)
                .min(nz - 1);
            let bz1 = (((obs.bounds.high[2] + pad - origin_z) / BUCKET_SIZE).floor().max(0.0) as usize)
                .min(nz - 1);
            if obs.clearance_scale < 1. && reduced_clearance.is_empty() {
                reduced_clearance.resize(nx * nz, 1_f32);
            }
            for bx in bx0..=bx1 {
                for bz in bz0..=bz1 {
                    let index = bx * nz + bz;
                    solid_buckets[index].push(idx16);
                    if obs.clearance_scale < 1. {
                        reduced_clearance[index] = reduced_clearance[index].min(obs.clearance_scale);
                    }
                }
            }
        }
        for (idx, zone) in zones.iter().enumerate() {
            let pad = pad.max(params.radius * f64::from(zone.clearance_scale));
            let Ok(idx16) = u16::try_from(idx) else { break };
            let bx0 = (((zone.bounds.low[0] - pad - origin_x) / BUCKET_SIZE).floor().max(0.0) as usize)
                .min(nx - 1);
            let bx1 = (((zone.bounds.high[0] + pad - origin_x) / BUCKET_SIZE).floor().max(0.0) as usize)
                .min(nx - 1);
            let bz0 = (((zone.bounds.low[2] - pad - origin_z) / BUCKET_SIZE).floor().max(0.0) as usize)
                .min(nz - 1);
            let bz1 = (((zone.bounds.high[2] + pad - origin_z) / BUCKET_SIZE).floor().max(0.0) as usize)
                .min(nz - 1);
            // Forbidden zones probe at half the solid radius. Store an
            // equivalent scale for the shared stride calculation. Finite
            // costs do not obstruct flight and need no additional probes.
            let narrow = zone.cost_mult.is_infinite() && zone.clearance_scale < 1.;
            let scale = (zone.clearance_scale * 0.5)
                .max(((MIN_ZONE_RADIUS + 0.02) / params.radius) as f32);
            if narrow && reduced_clearance.is_empty() {
                reduced_clearance.resize(nx * nz, 1_f32);
            }
            for bx in bx0..=bx1 {
                for bz in bz0..=bz1 {
                    let index = bx * nz + bz;
                    zone_buckets[index].push(idx16);
                    if narrow {
                        reduced_clearance[index] = reduced_clearance[index].min(scale);
                    }
                }
            }
        }

        let mut nav = Self {
            forbidden_floors: solids.iter().any(|s| s.cost_mult.is_infinite()),
            priced_floors: solids.iter().any(|s| s.cost_mult.is_finite() && s.cost_mult != 1.),
            discounted_floors: solids.iter().any(|s| s.cost_mult < 1.),
            priced_zones: zones.iter().any(|z| z.cost_mult.is_finite() && z.cost_mult != 1.),
            links: Vec::new(),
            solids,
            zones,
            bucket_origin: [origin_x, origin_z],
            bucket_dims: [nx, nz],
            solid_buckets,
            reduced_clearance,
            zone_buckets,
        };
        nav.links = links::project(
            &nav, ctx, &world, &workspace_id, &mut ws_memo, link_ids, params, query_bounds, route,
        );
        Some(nav)
    }

    fn collect_terrain(
        ctx: &WorldRef,
        id: &str,
        params: &AgentParameters,
        expanded_bounds: &Bounds,
        solids: &mut Vec<SolidObstacle>,
    ) -> Option<()> {
        let world = ctx.borrow();
        let Ok(data) = super::geometry::terrain_geometry(&world, id)
        else {
            return Some(());
        };
        match data.get("kind").and_then(Json::as_str) {
            Some("voxel_grid") => {
                let read_v3 = |key: &str| -> Option<[f64; 3]> {
                    let a = data.get(key)?.as_array()?;
                    if a.len() != 3 {
                        return None;
                    }
                    Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?])
                };
                let Some(origin) = read_v3("origin") else {
                    return Some(());
                };
                let Some(cell_size) = read_v3("cell_size") else {
                    return Some(());
                };
                if cell_size.iter().any(|&c| !c.is_finite() || c <= 0.0) {
                    return Some(());
                }
                let Some(dims) = data.get("dimensions").and_then(Json::as_array) else {
                    return Some(());
                };
                if dims.len() != 3 {
                    return Some(());
                }
                let (Some(sx), Some(sy), Some(sz)) = (
                    dims[0].as_u64(),
                    dims[1].as_u64(),
                    dims[2].as_u64(),
                ) else {
                    return Some(());
                };
                let (sx, sy, sz) = (sx as usize, sy as usize, sz as usize);
                let Some(total) = sx.checked_mul(sy).and_then(|n| n.checked_mul(sz)) else {
                    return Some(());
                };
                if total == 0 || total > 1_000_000 {
                    return Some(());
                }
                let Some(occ) = data
                    .get("occupancy")
                    .and_then(Json::as_array)
                    .filter(|a| a.len() == total)
                else {
                    return Some(());
                };
                let materials = data.get("materials").and_then(Json::as_array);
                let slots = super::geometry::terrain_materials::QuerySlots::read(&world, id);
                let cost = |value: &Json| {
                    let code = value["$enum"]["value"].as_i64().or_else(|| value.as_i64());
                    let name = code.and_then(|n| material_names().get(&slots.snapshot_code(n)))
                        .map(String::as_str).or_else(|| value["$enum"]["name"].as_str());
                    if name == Some("Air") { return None; }
                    Some(params.surface_cost("", name))
                };
                let common_cost = cost(&data["material"]);

                // Restrict index ranges to expanded_bounds so large voxel grids stay O(local).
                let ix0 = (((expanded_bounds.low[0] - origin[0]) / cell_size[0]).floor().max(0.0)
                    as usize)
                    .min(sx);
                let ix1 = (((expanded_bounds.high[0] - origin[0]) / cell_size[0]).ceil().max(0.0)
                    as usize)
                    .min(sx);
                let iy0 = (((expanded_bounds.low[1] - origin[1]) / cell_size[1]).floor().max(0.0)
                    as usize)
                    .min(sy);
                let iy1 = (((expanded_bounds.high[1] - origin[1]) / cell_size[1]).ceil().max(0.0)
                    as usize)
                    .min(sy);
                let iz0 = (((expanded_bounds.low[2] - origin[2]) / cell_size[2]).floor().max(0.0)
                    as usize)
                    .min(sz);
                let iz1 = (((expanded_bounds.high[2] - origin[2]) / cell_size[2]).ceil().max(0.0)
                    as usize)
                    .min(sz);

                terrain::collect_grid(
                    [ix0..ix1, iy0..iy1, iz0..iz1], origin, cell_size,
                    |ix, iy, iz| {
                        let flat = (ix * sy + iy) * sz + iz;
                        if occ[flat].as_bool() != Some(true) { return None; }
                        let Some(value) = materials.and_then(|m| m.get(flat)) else {
                            return common_cost;
                        };
                        cost(value)
                    },
                    solids,
                )?;
            }
            Some("triangle_mesh") => {
                // Water remains navigable subject to the agent's material cost.
                if super::geometry::skip_terrain_mesh(&data, false) { return Some(()); }
                let mat_name = super::geometry::terrain_mesh_material(&world, id, &data)
                    .ok().and_then(|code| material_names().get(&code).map(String::as_str))
                    .or_else(|| data["material"]["$enum"]["name"].as_str());
                if mat_name == Some("Air") { return Some(()); }
                let Some(verts_json) = data
                    .get("vertices")
                    .and_then(Json::as_array)
                    .filter(|v| !v.is_empty() && v.len() <= 65_536)
                else {
                    return Some(());
                };
                let Some(faces_json) = data
                    .get("indices")
                    .or_else(|| data.get("triangles"))
                    .or_else(|| data.get("faces"))
                    .and_then(Json::as_array)
                else {
                    return Some(());
                };
                if faces_json.len() > MAX_TERRAIN_TRIANGLES { return None; }
                let Ok(verts) = super::geometry::mesh_world_points(
                    ctx, id, verts_json, data["local_scaled"] == true,
                ) else { return Some(()); };
                let cost_mult = params.surface_cost("", mat_name);
                for face in faces_json {
                    let Some(f) = face.as_array().filter(|f| f.len() == 3) else {
                        continue;
                    };
                    let (Some(i0), Some(i1), Some(i2)) =
                        (f[0].as_u64(), f[1].as_u64(), f[2].as_u64())
                    else {
                        continue;
                    };
                    let (i0, i1, i2) = (i0 as usize, i1 as usize, i2 as usize);
                    if i0 >= verts.len() || i1 >= verts.len() || i2 >= verts.len() {
                        continue;
                    }
                    let pts = [verts[i0], verts[i1], verts[i2]];
                    let mut low = pts[0];
                    let mut high = pts[0];
                    for p in &pts[1..] {
                        for k in 0..3 {
                            low[k] = low[k].min(p[k]);
                            high[k] = high[k].max(p[k]);
                        }
                    }
                    low[1] -= 0.15;
                    let bounds = Bounds { low, high };
                    if bounds.overlaps(expanded_bounds) {
                        if solids.len() >= MAX_OBSTACLES_IN_QUERY { return None; }
                        solids.push(SolidObstacle {
                            clearance_scale: 1.,
                            bounds,
                            geom: ShapeGeometry::triangle(pts,None),
                            cost_mult,
                            label: String::new(),
                            is_truss: false,
                        });
                    }
                }
            }
            _ => {}
        }
        Some(())
    }

    fn bucket_index(&self, x: f64, z: f64) -> Option<usize> {
        let fx = (x - self.bucket_origin[0]) / BUCKET_SIZE;
        let fz = (z - self.bucket_origin[1]) / BUCKET_SIZE;
        if fx < 0.0 || fz < 0.0 {
            return None;
        }
        let bx = fx as usize;
        let bz = fz as usize;
        if bx >= self.bucket_dims[0] || bz >= self.bucket_dims[1] {
            return None;
        }
        Some(bx * self.bucket_dims[1] + bz)
    }

    /// Check whether an agent can stand at `(x, floor_y, z)`, returning `(cost_mult, label)`.
    fn evaluate_standing(
        &self,
        x: f64,
        floor_y: f64,
        z: f64,
        params: &AgentParameters,
    ) -> Option<(f64, String)> {
        #[cfg(test)]
        FLOOR_CHECKS.with(|count| count.set(count.get()+1));
        self.evaluate_standing_with(x, floor_y, z, params, true)
    }

    /// `evaluate_standing`, optionally without the checks that keep the
    /// agent's radius clear of walls and overhangs (`radius_clear` false):
    /// then only the floor under the center and the center's own column
    /// count.
    fn evaluate_standing_with(
        &self, x: f64, floor_y: f64, z: f64, params: &AgentParameters, radius_clear: bool,
    ) -> Option<(f64, String)> {
        self.standing_cost(x, floor_y, z, params, radius_clear)
            .filter(|(cost, _)| cost.is_finite())
    }

    // Keep inaccessible surfaces distinct from empty space. Endpoint
    // selection needs the actual supporting storey before applying costs.
    fn standing_cost(
        &self,
        x: f64,
        floor_y: f64,
        z: f64,
        params: &AgentParameters,
        radius_clear: bool,
    ) -> Option<(f64, String)> {
        let (mut cost_mult, floor_obs_idx, bidx) =
            self.support_price(x, floor_y, z, params, radius_clear)?;
        let mut label = self.solids[floor_obs_idx].label.clone();
        for &zone_idx in &self.zone_buckets[bidx] {
            let zone = &self.zones[zone_idx as usize];
            if !zone.covers([x,floor_y,z], params) { continue; }
            if zone.cost_mult.is_infinite() {
                return Some((f64::INFINITY, label));
            }
            cost_mult *= zone.cost_mult;
            if !zone.label.is_empty() {
                label.clone_from(&zone.label);
            }
        }
        Some((cost_mult, label))
    }

    fn support_price(&self, x: f64, floor_y: f64, z: f64, params: &AgentParameters,
        radius_clear: bool) -> Option<(f64, usize, usize)> {
        let Some(bidx) = self.bucket_index(x, z) else {
            return None;
        };
        let step_band = params.step_band();
        let head_y = floor_y + params.height;

        // 1. Check solid clearance above floor_y.
        let mut best_floor_cost = None::<(f64, usize)>;
        for &obs_idx in &self.solid_buckets[bidx] {
            let obs = &self.solids[obs_idx as usize];
            // Check if this obstacle supports `(x, floor_y, z)` right under the center.
            if x >= obs.bounds.low[0] - 1e-4
                && x <= obs.bounds.high[0] + 1e-4
                && z >= obs.bounds.low[2] - 1e-4
                && z <= obs.bounds.high[2] + 1e-4
            {
                if let ShapeGeometry::Interior(mesh) = &obs.geom {
                    if mesh.interior([x, floor_y+0.08, z]) { return None; }
                    continue;
                }
                let column = if params.min_surface_up > 0. {
                    obs.geom.column::<true>(x, z)
                } else {
                    obs.geom.column::<false>(x, z)
                };
                if let Some((y_bot, y_top, up)) = column {
                    // Reject if center `(x, z)` is embedded inside this solid above `floor_y + 0.08`.
                    if y_top > floor_y + 0.08 && y_bot < head_y - 0.02 {
                        return None;
                    }
                    if (y_top - floor_y).abs() <= 0.12 && up + 1e-7 >= params.min_surface_up {
                        if best_floor_cost
                            .as_ref()
                            .is_none_or(|(c, _)| obs.cost_mult > *c)
                        {
                            best_floor_cost = Some((obs.cost_mult, obs_idx as usize));
                        }
                    }
                }
            }

            // Full AgentRadius check above the step band for walls and ceilings.
            if !radius_clear {
                continue;
            }
            let upper_lo = floor_y + step_band + 0.02;
            let radius = (params.radius * f64::from(obs.clearance_scale) - 0.02).max(0.);
            if upper_lo < head_y
                && obs.bounds.high[1] >= upper_lo
                && obs.bounds.low[1] <= head_y
                && obs
                    .geom
                    .intersects_cylinder(x, z, radius, upper_lo, head_y - 0.02)
            {
                return None;
            }

            // Floating overhang check: any obstacle not resting near/below `floor_y` blocks low body too.
            if obs.bounds.low[1] > floor_y + 0.25
                && obs.bounds.low[1] <= upper_lo
                && obs.geom.intersects_cylinder(
                    x,
                    z,
                    radius,
                    floor_y + 0.08,
                    head_y - 0.02,
                )
                && !obs.geom.shell_top()
            {
                return None;
            }
        }

        best_floor_cost.map(|(price, index)| (price, index, bidx))
    }

    /// Check pure airborne clearance across the full cylinder.
    fn cylinder_air_clear(
        &self,
        x: f64,
        z: f64,
        radius: f64,
        y_lo: f64,
        y_hi: f64,
    ) -> bool {
        self.cylinder_clear(x, z, radius, y_lo, y_hi, y_lo)
    }

    // Step faces can enter the leg band, but an excluded navigation
    // volume blocks the whole agent, including its feet.
    fn cylinder_clear(
        &self, x: f64, z: f64, radius: f64, y_lo: f64, y_hi: f64, zone_lo: f64,
    ) -> bool {
        let Some(bidx) = self.bucket_index(x, z) else {
            return false;
        };
        for &obs_idx in &self.solid_buckets[bidx] {
            let obs = &self.solids[obs_idx as usize];
            if obs.bounds.high[1] < y_lo || obs.bounds.low[1] > y_hi {
                continue;
            }
            let clearance = (radius * f64::from(obs.clearance_scale) - 0.02).max(0.05);
            if obs.geom.intersects_cylinder(x, z, clearance, y_lo, y_hi) {
                return false;
            }
        }
        for &zone_idx in &self.zone_buckets[bidx] {
            let zone = &self.zones[zone_idx as usize];
            if !zone.cost_mult.is_infinite()
                || zone.bounds.high[1] < zone_lo
                || zone.bounds.low[1] > y_hi
            {
                continue;
            }
            if zone.geom.intersects_cylinder(x, z, zone_radius(radius, zone.clearance_scale), zone_lo, y_hi) {
                return false;
            }
        }
        true
    }

    // A costly surface can fit entirely between two floor samples.
    // Buckets are padded by at least half a stud, so the midpoint bucket
    // covers each complete subsegment (at most one stud long).
    fn floor_crossings(&self, from: [f64;3], to: [f64;3], samples: usize,
        relevant: impl Fn(f64) -> bool, mut visit: impl FnMut(f64, f64, f64) -> bool) -> bool {
        let delta = [0,1,2].map(|i| (to[i]-from[i]) / samples as f64);
        for i in 0..samples {
            let mid = [0,1,2].map(|k| from[k] + (i as f64 + 0.5)*delta[k]);
            let Some(bucket) = self.bucket_index(mid[0],mid[2]) else { continue };
            for &idx in &self.solid_buckets[bucket] {
                let obs = &self.solids[idx as usize];
                if !relevant(obs.cost_mult) { continue; }
                if matches!(obs.geom, ShapeGeometry::Curved { .. }) {
                    let t = |v| (i as f64 + 0.5 + v) / samples as f64;
                    if obs.geom.curved_crossings(mid, delta, 0.12, 0., |a,b| visit(obs.cost_mult,t(a),t(b))) {
                        return true;
                    }
                    continue;
                }
                if matches!(obs.geom, ShapeGeometry::Polyhedron { .. }) {
                    let t = |v| (i as f64 + 0.5 + v) / samples as f64;
                    if obs.geom.poly_crossings(mid, delta, 0.12, 0., |a,b| visit(obs.cost_mult,t(a),t(b))) {
                        return true;
                    }
                    continue;
                }
                let mut crosses = |geom: &ShapeGeometry| {
                    let (mut lo,mut hi) = (-0.5_f64,0.5_f64);
                    // Clip the parameter interval against a + b*t >= 0.
                    let mut clip = |a:f64,b:f64| {
                        if b > 0. { lo = lo.max(-a/b); }
                        else if b < 0. { hi = hi.min(-a/b); }
                        else if a < 0. { return false; }
                        lo <= hi
                    };
                    let (height, slope) = match geom {
                        ShapeGeometry::AxisAlignedYBox {center,rot_xz:r,half} => {
                            let axis = |x:f64,z:f64,h:f64| (
                                x*(mid[0]-center[0])+z*(mid[2]-center[2]), x*delta[0]+z*delta[2],h);
                            if ![axis(r[0],r[2],half[0]),axis(r[1],r[3],half[2])].into_iter()
                                .all(|(a,b,h)| clip(h+a,b) && clip(h-a,-b)) { return false; }
                            (center[1]+half[1],0.)
                        }
                        ShapeGeometry::Triangle { pts, .. } => {
                            let Some(face) = triangle_walk(pts,mid,delta,0.,&mut clip) else { return false };
                            face
                        }
                        _ => return false,
                    };
                    let gap = mid[1]-height;
                    let rate = delta[1]-slope;
                    if clip(0.12+gap,rate) && clip(0.12-gap,-rate) {
                        let t = |v| (i as f64 + 0.5 + v) / samples as f64;
                        if visit(obs.cost_mult, t(lo), t(hi)) { return true; }
                    }
                    false
                };
                if let ShapeGeometry::Hull { mesh, index, floors } = &obs.geom {
                    if (0..3).any(|k| {
                        let reach = delta[k].abs()*0.5 + if k == 1 { 0.12 } else { 0. };
                        mid[k]+reach < obs.bounds.low[k] || mid[k]-reach > obs.bounds.high[k]
                    }) { continue; }
                    let faces = floors.get_or_init(|| mesh.navigation_hull_faces(*index));
                    if faces.iter().any(|&pts| crosses(&ShapeGeometry::triangle(pts,None))) {
                        return true;
                    }
                } else if crosses(&obs.geom) {
                    return true;
                }
            }
        }
        false
    }

    fn crosses_forbidden_floor(&self, from: [f64;3], to: [f64;3], samples: usize) -> bool {
        self.forbidden_floors && self.floor_crossings(from, to, samples,
            f64::is_infinite, |_, _, _| true)
    }

    // Zone prices multiply rather than replace the floor price. Sample at
    // the minimum zone footprint so a narrow strip between grid columns
    // contributes to the edge even if neither node lies inside it.
    fn zone_price(&self, point: [f64;3], params: &AgentParameters) -> f64 {
        let [x,_,z] = point;
        let Some(bucket) = self.bucket_index(x,z) else { return 1. };
        let mut price = 1.;
        for &index in &self.zone_buckets[bucket] {
            let zone = &self.zones[index as usize];
            if zone.cost_mult != 1. && zone.cost_mult.is_finite() && zone.covers(point, params) {
                price *= zone.cost_mult;
            }
        }
        price
    }

    fn zone_samples<'a>(&'a self, from: [f64;3], to: [f64;3], params: &'a AgentParameters)
        -> impl ExactSizeIterator<Item=f64> + 'a {
        let n = ((to[0]-from[0]).hypot(to[2]-from[2])/MIN_ZONE_RADIUS).ceil().max(1.) as usize;
        (0..n).map(move |i| {
            let t = (i as f64+0.5)/n as f64;
            self.zone_price([0,1,2].map(|k| from[k]+t*(to[k]-from[k])), params)
        })
    }

    fn edge_price(&self, from: [f64;3], to: [f64;3], destination: f32, params: &AgentParameters) -> f32 {
        if !self.priced_zones { return self.walk_cost(from, to, destination); }
        // Standing cost already includes the destination zone.
        let endpoint = self.zone_price(to, params);
        // Stacked discounts may underflow. Never feed 0/0 into the search heap.
        let base = if endpoint > 0. && destination > 0. {
            f64::from(destination) / endpoint
        } else {
            self.support_price(to[0], to[1], to[2], params, false)
                .map_or(1., |(price,_,_)| price)
        };
        let samples = self.zone_samples(from, to, params);
        let count = samples.len() as f64;
        if !self.priced_floors {
            return (base * samples.sum::<f64>() / count) as f32;
        }

        let mut total = 0.;
        Self::zone_runs(from, to, samples, |a,b,price,fraction| {
            total += fraction * price * f64::from(self.walk_cost(a, b, base as f32));
            false
        });
        total as f32
    }

    // Both search and smoothing must compare the combined price over
    // the same stretch of floor. Stop early on a rejected shortcut.
    fn zone_runs(from: [f64;3], to: [f64;3], mut samples: impl ExactSizeIterator<Item=f64>,
        mut visit: impl FnMut([f64;3], [f64;3], f64, f64) -> bool) -> bool {
        let count = samples.len() as f64;
        let mut price = samples.next().unwrap_or(1.);
        let mut start = 0.;
        let mut point = from;
        for (i, next) in samples.enumerate() {
            if next == price { continue; }
            let end = (i + 1) as f64 / count;
            let boundary = [0,1,2].map(|k| from[k] + end * (to[k]-from[k]));
            if visit(point, boundary, price, end-start) { return true; }
            start = end;
            point = boundary;
            price = next;
        }
        visit(point, to, price, 1.-start)
    }

    fn walk_cost(&self, from: [f64;3], to: [f64;3], destination: f32) -> f32 {
        let base = f64::from(destination);
        let n = (to[0]-from[0]).hypot(to[2]-from[2]).ceil().max(1.) as usize;
        // Integrate the most expensive overlapping surface, not the sum of
        // coincident floors. Keep the usual single crossing allocation-free.
        let mut first: Option<(f64,f64,f64)> = None;
        let mut events = Vec::new();
        // The endpoint rate is only a fallback for uncovered spans (e.g.
        // a stair riser). Include cheaper surfaces even when the endpoint
        // sits exactly on a more expensive neighbour. Neutral floors only
        // matter if they replace a different rate or overlap a discount.
        let include_neutral = self.discounted_floors || base != 1.;
        self.floor_crossings(from, to, n, |c| c.is_finite() && (include_neutral || c != 1.), |cost, a, b| {
            if b > a {
                if let Some((_, _, end)) = first.as_mut().filter(|entry| entry.0 == cost && entry.2 == a) {
                    *end = b;
                } else if first.is_none() {
                    first = Some((cost, a, b));
                } else {
                    events.push((a, cost, true));
                    events.push((b, cost, false));
                }
            }
            false
        });
        let Some((cost, a, b)) = first else { return destination };
        if events.is_empty() { return (base*(1.-(b-a)) + cost*(b-a)) as f32; }
        events.extend([(a, cost, true), (b, cost, false)]);
        events.sort_unstable_by(|a,b| a.0.total_cmp(&b.0));
        let mut active = std::collections::BTreeMap::<u64, usize>::new();
        let mut result = 0.;
        let mut last = 0.;
        for (t, cost, enter) in events {
            let rate = active.last_key_value().map_or(base, |(&bits, _)| f64::from_bits(bits));
            result += (t-last) * rate;
            last = t;
            let key = cost.to_bits();
            if enter {
                *active.entry(key).or_default() += 1;
            } else if let Some(count) = active.get_mut(&key) {
                *count -= 1;
                if *count == 0 { active.remove(&key); }
            }
        }
        (result + (1.-last)*base) as f32
    }

    // Match the controller's forward ladder probe. Only count rungs on
    // the approach side, never unrelated surfaces behind the agent.
    fn rung_ladder_reaches(&self, from: [f64;3], to: [f64;3], radius: f64) -> bool {
        use crate::humanoid_motion::{LADDER_MAX_GAP, LADDER_MIN_GAP};
        let Some(bucket) = self.bucket_index(from[0],from[2]) else { return false };
        let dx = to[0]-from[0];
        let dz = to[2]-from[2];
        let length = dx.hypot(dz);
        if length < 1e-6 { return false; }
        let mut spans = Vec::new();
        for &id in &self.solid_buckets[bucket] {
            let obs = &self.solids[id as usize];
            let lo = obs.bounds.low[1];
            let hi = obs.bounds.high[1];
            if obs.is_truss || hi <= from[1]+0.08 || lo >= to[1] {
                continue;
            }
            let ShapeGeometry::AxisAlignedYBox {center, rot_xz:r, half} = &obs.geom else { continue };
            let x = from[0]-center[0];
            let z = from[2]-center[2];
            let mut near = 0.0_f64;
            let mut far = radius+0.75;
            for (a,b,h) in [(r[0],r[2],half[0]),(r[1],r[3],half[2])] {
                let origin = a*x+b*z;
                let dir = (a*dx+b*dz)/length;
                if dir.abs() < 1e-9 {
                    if origin.abs() > h { far = -1.; break; }
                } else {
                    let t0 = (-h-origin)/dir;
                    let t1 = (h-origin)/dir;
                    near = near.max(t0.min(t1));
                    far = far.min(t0.max(t1));
                }
            }
            if near <= far {
                if !obs.cost_mult.is_finite() { return false; }
                // A continuous backing surface fills the gaps in the
                // controller's ray profile; it isn't a ladder.
                if hi-lo > STEP_CLIMB { return false; }
                spans.push((lo,hi));
            }
        }
        spans.sort_unstable_by(|a,b| a.0.total_cmp(&b.0));
        let mut reach = from[1];
        let mut seen_gap = false;
        for (lo,hi) in spans {
            let gap = lo-reach;
            if gap > LADDER_MAX_GAP + 1e-9 { break; }
            if reach > from[1] && gap > LADDER_MIN_GAP { seen_gap = true; }
            reach = reach.max(hi);
            if seen_gap && reach >= to[1]-1.5 { return true; }
        }
        false
    }

    fn truss_reaches(&self, x: f64, z: f64, radius: f64, bottom: f64, top: f64) -> bool {
        let Some(bidx) = self.bucket_index(x, z) else { return false };
        let mut spans = Vec::new();
        for &obs_idx in &self.solid_buckets[bidx] {
            let obs = &self.solids[obs_idx as usize];
            let lo = obs.bounds.low[1];
            let hi = obs.bounds.high[1];
            if !obs.is_truss || !obs.cost_mult.is_finite() || hi < bottom || lo > top {
                continue;
            }
            // A tilted truss may pass near the agent only at one end.
            // Clip its vertical extent to the portion within reach.
            let near = |a,b| obs.geom.intersects_cylinder(x,z,radius+0.75,a,b);
            if !near(lo,hi) { continue; }
            let (lo,hi) = if matches!(obs.geom, ShapeGeometry::AxisAlignedYBox { .. }) {
                (lo,hi)
            } else {
                let edge = |lower| {
                    let (mut a,mut b) = (lo,hi);
                    for _ in 0..24 {
                        let m = (a+b)*0.5;
                        let move_left = if lower { near(lo,m) } else { !near(m,hi) };
                        if move_left { b=m; } else { a=m; }
                    }
                    if lower { b } else { a }
                };
                (edge(true),edge(false))
            };
            if lo <= bottom+2. && hi >= top-1.5 { return true; }
            spans.push((lo,hi));
        }
        // Sort only segmented climbs. Mount and dismount tolerances must
        // not be reused at each joint to bridge missing ladder sections.
        spans.sort_unstable_by(|a,b| a.0.total_cmp(&b.0));
        let mut reach = bottom + 2.;
        for (lo,hi) in spans {
            if lo > reach + 0.05 { break; }
            reach = reach.max(hi);
            if hi >= top-1.5 { return true; }
        }
        false
    }

    /// Gather distinct walkable floors, sorted ascending by Y.
    fn layers_at(&self, x: f64, z: f64, params: &AgentParameters) -> ColumnLayers {
        self.layers_between(x, z, params, f64::NEG_INFINITY, f64::INFINITY)
    }

    fn layers_between(&self, x: f64, z: f64, params: &AgentParameters,
        low: f64, high: f64) -> ColumnLayers {
        let mut out = ColumnLayers::default();
        self.visit_floor_tops::<true>(x, z, low, high, |y| {
            if let Some((cost, label)) = self.evaluate_standing(x, y, z, params) {
                out.push(FloorLayer { y: y as f32, cost: cost as f32, label });
            }
        });
        out
    }

    // Grid layers merge before filtering at f32 precision. Endpoint
    // probes use exact f64 limits and merge only inside the window.
    fn visit_floor_tops<const GRID: bool>(&self, x: f64, z: f64,
        low: f64, high: f64, mut visit: impl FnMut(f64)) {
        let Some(bidx) = self.bucket_index(x, z) else { return; };
        let height = |y: f64| if GRID { f64::from(y as f32) } else { y };
        let margin = if GRID { 0.4 } else { 0. };
        let mut candidate_ys = [0.0; 24];
        let mut cand_len = 0usize;
        let mut overflow = Vec::new();
        for &obs_idx in &self.solid_buckets[bidx] {
            let obs = &self.solids[obs_idx as usize];
            // Keep the next 0.4 studs above the band: a higher top
            // suppresses its lower neighbor even if it isn't selectable.
            // Round after subtracting the margin to match FloorLayer.
            if height(obs.bounds.high[1] + 1e-4) < low
                || height(obs.bounds.low[1] - margin - 1e-4) > high
                || x < obs.bounds.low[0] - 1e-4
                || x > obs.bounds.high[0] + 1e-4
                || z < obs.bounds.low[2] - 1e-4
                || z > obs.bounds.high[2] + 1e-4
            {
                continue;
            }
            if let Some((_, y_top)) = obs.geom.vertical_span_at(x, z) {
                if height(y_top) < low || height(y_top - margin) > high {
                    continue;
                }
                if cand_len < candidate_ys.len() {
                    candidate_ys[cand_len] = y_top;
                    cand_len += 1;
                } else {
                    if overflow.is_empty() {
                        #[cfg(test)]
                        FLOOR_SPILLS.with(|count| count.set(count.get()+1));
                        overflow.reserve(candidate_ys.len() * 2);
                        overflow.extend_from_slice(&candidate_ys);
                    }
                    overflow.push(y_top);
                }
            }
        }
        if cand_len == 0 {
            return;
        }
        let candidate_ys = if overflow.is_empty() {
            &mut candidate_ys[..cand_len]
        } else {
            overflow.as_mut_slice()
        };
        let cand_len = candidate_ys.len();
        #[cfg(test)]
        FLOOR_CANDIDATES.with(|count| count.set(count.get()+cand_len));
        candidate_ys.sort_unstable_by(|a, b| a.total_cmp(b));
        // Deduplicate close surfaces (preferring the highest surface within 0.4 studs).
        let mut i = 0;
        while i < cand_len {
            let mut y = candidate_ys[i];
            while i + 1 < cand_len && candidate_ys[i + 1] - y <= 0.4 {
                i += 1;
                y = candidate_ys[i];
            }
            if height(y) <= high { visit(y); }
            i += 1;
        }
    }

    fn visit_standing(
        &self, x: f64, z: f64, low: f64, high: f64, params: &AgentParameters,
        mut visit: impl FnMut(f64, f64, String),
    ) {
        self.visit_floor_tops::<false>(x, z, low, high, |y| {
            if let Some((cost, label)) = self.evaluate_standing(x, y, z, params) {
                visit(y, cost, label);
            }
        });
    }

    // Prefer the nearest floor below the marker, even if forbidden or
    // too close to a wall. Only check radius after choosing the storey.
    fn supporting_storey(
        &self, p: [f64; 3], below: f64, above: f64, params: &AgentParameters,
    ) -> Option<(f64, f64, String)> {
        let mut best = None;
        let rank = |y: f64| (y > p[1] + 0.08, (p[1] - y).abs());
        self.visit_floor_tops::<false>(p[0], p[2], p[1]-below, p[1]+above, |y| {
            if let Some((floor, _, _)) = &best {
                if rank(y) >= rank(*floor) { return; }
            }
            if let Some((cost, label)) = self.standing_cost(p[0], y, p[2], params, false) {
                best = Some((y, cost, label));
            }
        });
        best
    }

    /// Resolve a query endpoint (`start` or `finish`) onto the nearest walkable
    /// ground, the way Roblox's ComputeAsync does (each rule checked on a
    /// Roblox server, Dec 2026):
    /// - an endpoint never fails for being inside a part: one inside a box
    ///   snaps to the box's top, or to the floor beside the box when that is
    ///   nearer (a surface in the endpoint's own column counts as
    ///   `SNAP_VERTICAL_ALLOWANCE` studs nearer than it is);
    /// - one in the air snaps to the ground below it, one past a floor's
    ///   edge to the edge, within `SNAP_EXTENT` studs on each axis;
    /// - the chosen ground may be unreachable (the top of a tall box), and
    ///   the path is then NoPath;
    /// - one beside a wall, closer to it than the agent's radius, stays on
    ///   the floor under it at its own x and z (Roblox's first waypoint for
    ///   a start 0.25 to 4 studs from a wall, with the next storey's floor
    ///   13 studs up). The search leaves from the nearest spot on that
    ///   floor with the radius clear, returned with the endpoint's own spot
    ///   as the second value.
    fn snap_endpoint(
        &self,
        p: [f64; 3],
        params: &AgentParameters,
    ) -> Option<([f64; 3], f64, String, Option<[f64; 3]>)> {
        if self.solids.is_empty() { return None; }
        let (y_lo, y_hi) = (p[1] - SNAP_EXTENT, p[1] + SNAP_EXTENT);
        let mut best: Option<(f64, [f64; 3], f64, String)> = None;

        let column_floor = self.supporting_storey(
            p, SNAP_VERTICAL_ALLOWANCE, SNAP_VERTICAL_ALLOWANCE, params,
        );
        if let Some((floor, cost, label)) = column_floor {
            if !cost.is_finite() { return None; }
            if self.evaluate_standing(p[0], floor, p[2], params).is_some() {
                return Some(([p[0], floor, p[2]], cost, label, None));
            }
            if let Some((pos, cost, label)) = self.nearest_standing_on_floor(p, floor, params) {
                return Some((pos, cost, label, Some([p[0], floor, p[2]])));
            }
        }

        // No close, usable floor in this column. Compare distant surfaces
        // against nearby spots in the surrounding rings.
        self.visit_standing(p[0], p[2], y_lo, y_hi, params, |y, cost, label| {
            let score = ((p[1] - y).abs() - SNAP_VERTICAL_ALLOWANCE).max(0.0).powi(2);
            if best.as_ref().is_none_or(|b| score < b.0) {
                best = Some((score, [p[0], y, p[2]], cost, label));
            }
        });
        if best.as_ref().is_some_and(|b| b.0 == 0.0) {
            return best.map(|(_, pos, cost, label)| (pos, cost, label, None));
        }

        // Then square rings around it, finely near the endpoint and coarser
        // further out. Standing spots keep the agent's radius clear of walls,
        // so the distance to one is measured from the wall (less the radius),
        // the way Roblox snaps an endpoint inside a box onto the box's face.
        let radius = params.radius;
        let mut reached = 0.0;
        for (step, limit) in [(0.5, 12.0), (2.0, SNAP_EXTENT)] {
            let mut ring = (reached / step) as i32 + 1;
            loop {
                let r = ring as f64 * step;
                if r > limit + 1e-9 {
                    break;
                }
                let bound = (r - radius).max(0.0).powi(2);
                if best.as_ref().is_some_and(|b| bound >= b.0) {
                    return best.map(|(_, pos, cost, label)| (pos, cost, label, None));
                }
                for (i, j) in snap_ring(ring) {
                    let (x, z) = (p[0] + i as f64 * step, p[2] + j as f64 * step);
                    if self.bucket_index(x,z).is_none_or(|b| self.solid_buckets[b].is_empty()) {
                        continue;
                    }
                    let horizontal = ((x - p[0]).hypot(z - p[2]) - radius).max(0.).powi(2);
                    if best.as_ref().is_some_and(|b| horizontal >= b.0) { continue; }
                    self.visit_standing(x, z, y_lo, y_hi, params, |y, cost, label| {
                        let score = horizontal + (p[1] - y).powi(2);
                        if best.as_ref().is_none_or(|b| score < b.0) {
                            best = Some((score, [x, y, z], cost, label));
                        }
                    });
                }
                ring += 1;
            }
            reached = limit;
        }
        best.map(|(_, pos, cost, label)| (pos, cost, label, None))
    }

    /// The standing spot nearest `p` (horizontally) on the floor at `floor`
    /// (within 0.5 studs of it), searched in 0.5-stud square rings out to
    /// 12 studs.
    fn nearest_standing_on_floor(
        &self,
        p: [f64; 3],
        floor: f64,
        params: &AgentParameters,
    ) -> Option<([f64; 3], f64, String)> {
        const STEP: f64 = 0.5;
        let mut best: Option<(f64, [f64; 3], f64, String)> = None;
        for ring in 1..=24i32 {
            let r = ring as f64 * STEP;
            if best.as_ref().is_some_and(|b| r > b.0 + 1e-9) {
                break;
            }
            for (i, j) in snap_ring(ring) {
                let (x, z) = (p[0] + i as f64 * STEP, p[2] + j as f64 * STEP);
                let h = (x - p[0]).hypot(z - p[2]);
                if best.as_ref().is_some_and(|b| h >= b.0) { continue; }
                self.visit_standing(x, z, floor - 0.5, floor + 0.5, params, |y, cost, label| {
                    if best.as_ref().is_none_or(|b| h < b.0) {
                        best = Some((h, [x, y, z], cost, label));
                    }
                });
            }
        }
        best.map(|(_, pos, cost, label)| (pos, cost, label))
    }
}

#[derive(Clone, Default)]
struct FloorLayer {
    y: f32,
    cost: f32,
    label: String,
}

// Most columns are empty or contain one floor. Keep those inline, and
// share taller columns across A* cache lookups rather than cloning labels.
#[derive(Clone, Default)]
enum ColumnLayers {
    #[default]
    Empty,
    One(FloorLayer),
    Many(std::rc::Rc<Vec<FloorLayer>>),
}

impl ColumnLayers {
    fn push(&mut self, layer: FloorLayer) {
        match self {
            Self::Empty => *self = Self::One(layer),
            Self::One(first) => {
                *self = Self::Many(std::rc::Rc::new(vec![std::mem::take(first), layer]));
            }
            Self::Many(items) => std::rc::Rc::make_mut(items).push(layer),
        }
    }
}

impl std::ops::Deref for ColumnLayers {
    type Target = [FloorLayer];
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Empty => &[],
            Self::One(item) => std::slice::from_ref(item),
            Self::Many(items) => items.as_slice(),
        }
    }
}

// ---------------------------------------------------------------------------
// Bounded 3D Grid A* Search + Jump + Smoothing + Subdivision
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct NodeKey {
    gx: i16,
    gz: i16,
    layer: u16,
}

#[derive(Clone, Copy)]
struct HeapEntry {
    f_bits: u32,
    node_idx: u32,
}

impl PartialEq for HeapEntry {
    fn eq(&self, other: &Self) -> bool {
        self.f_bits == other.f_bits && self.node_idx == other.node_idx
    }
}
impl Eq for HeapEntry {}

impl PartialOrd for HeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for HeapEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        f32::from_bits(other.f_bits)
            .total_cmp(&f32::from_bits(self.f_bits))
            .then_with(|| other.node_idx.cmp(&self.node_idx))
    }
}

#[derive(Clone, Copy)]
struct SearchNode {
    key: NodeKey,
    parent: u32,
    g: f32,
    edge_action: u8, // action taken FROM parent TO this node
    closed: bool,
}

struct RawNode {
    pos: [f64; 3],
    action: i32, // action taken WHEN LEAVING this node (takeoff!)
    cost: f64,
    label: String,
}

// A fixed minimum stride can leave a gap wider than a small agent.
// Match the air-clearance probe's lower bound to cap work for tiny radii.
fn probe_stride(nav: &NavWorld, radius: f64, usual: f64, from: [f64;3], to: [f64;3]) -> f64 {
    let mut stride = usual.min((radius - 0.02).max(0.05));
    if nav.reduced_clearance.is_empty() || stride <= 0.05 {
        return stride;
    }
    // Each solid's bucket padding includes at least half a stud. A
    // midpoint per stud therefore covers obstacles along the whole edge.
    let dx = to[0] - from[0];
    let dz = to[2] - from[2];
    let count = dx.hypot(dz).ceil().max(1.) as usize;
    for i in 0..count {
        let t = (i as f64 + 0.5) / count as f64;
        if let Some(index) = nav.bucket_index(from[0] + t * dx, from[2] + t * dz) {
            let scale = f64::from(nav.reduced_clearance[index]);
            stride = stride.min((radius * scale - 0.02).max(0.05));
            if stride <= 0.05 { break; }
        }
    }
    stride
}

fn walk_samples(nav: &NavWorld, params: &AgentParameters, p1: [f64; 3], p2: [f64; 3]) -> usize {
    let dist_xz = (p2[0] - p1[0]).hypot(p2[2] - p1[2]);
    let step = probe_stride(nav, params.radius, (params.radius * 0.6).clamp(0.45, 1.0), p1, p2);
    ((dist_xz / step).ceil() as usize).max(2)
}

fn check_walk_step(
    nav: &NavWorld,
    params: &AgentParameters,
    p1: [f64; 3],
    p2: [f64; 3],
) -> bool {
    let dy = p2[1] - p1[1];
    let rise = STEP_CLIMB.max(params.max_step);
    if dy > rise + 1e-4 || dy < -MAX_SAFE_DROP {
        return false;
    }
    let samples = walk_samples(nav, params, p1, p2);
    let step_band = params.step_band();

    if dy >= -STEP_CLIMB - 1e-4 {
        if nav.spans_gap(p1,p2,samples,rise+0.35,params.min_surface_up) { return false; }
        if nav.hidden_step(p1,p2,samples,params) || nav.crosses_forbidden_floor(p1,p2,samples) { return false; }
        // Walk on flat ground, ramps, or steps within the configured rise.
        let mut support = p1[1];
        for i in 1..samples {
            let t = i as f64 / samples as f64;
            let (sx, sz) = if samples == 2 {
                ((p1[0] + p2[0]) * 0.5, (p1[2] + p2[2]) * 0.5)
            } else {
                (p1[0] + t * (p2[0] - p1[0]), p1[2] + t * (p2[2] - p1[2]))
            };
            let interp_y = p1[1] + t * dy;
            // Ensure upper body cylinder is clear all along the step (prevents thin-wall tunneling & corner clipping).
            if !nav.cylinder_clear(
                sx,
                sz,
                params.radius,
                interp_y.max(p1[1].min(p2[1])) + step_band + 0.02,
                interp_y.max(p1[1].max(p2[1])) + params.height - 0.02,
                interp_y - 0.05,
            ) {
                return false;
            }
            // Ensure continuous floor support beneath the step (no walking over open chasms!).
            let ceiling = support + rise + 0.35;
            let low = interp_y - (rise + 0.35);
            let high = ceiling.max(interp_y + (rise + 0.35));
            let layers = nav.layers_between(sx, sz, params, low, high);
            let supported = (0..layers.len()).any(|li| {
                let ly = layers[li].y as f64;
                (ly - interp_y).abs() <= rise + 0.35
            });
            if !supported {
                return false;
            }
            // The surface the feet are on here: the highest within a step of
            // the last one. Rising more than the configured step is a ledge
            // to jump onto, not a step.
            let here = layers.iter().rev().map(|l| f64::from(l.y))
                .find(|&y| y <= ceiling)
                .or_else(|| {
                    // A high layer can satisfy the interpolation check
                    // while a lower storey remains the actual support.
                    nav.layers_between(sx, sz, params, f64::NEG_INFINITY, ceiling)
                        .last().map(|l| f64::from(l.y))
                });
            if let Some(here) = here {
                if here - support > params.max_step {
                    return false;
                }
                support = here;
            }
        }
        p2[1] - support <= params.max_step
    } else {
        // Safe ledge drop-down (`-48 <= dy < -2.5`): translate horizontally at `p1.y` then drop at `p2`.
        for i in 1..=samples {
            let t = i as f64 / samples as f64;
            let sx = p1[0] + t * (p2[0] - p1[0]);
            let sz = p1[2] + t * (p2[2] - p1[2]);
            if !nav.cylinder_clear(
                sx,
                sz,
                params.radius,
                p1[1] + step_band + 0.02,
                p1[1] + params.height - 0.02,
                p1[1] - 0.05,
            ) {
                return false;
            }
        }
        nav.cylinder_clear(
            p2[0],
            p2[2],
            params.radius,
            p2[1] + step_band + 0.02,
            p1[1] + params.height - 0.02,
            p2[1] - 0.05,
        )
    }
}

fn check_jump_arc(
    nav: &NavWorld,
    params: &AgentParameters,
    p1: [f64; 3],
    p2: [f64; 3],
) -> bool {
    let dy = p2[1] - p1[1];
    if dy > MAX_JUMP_HEIGHT + 1e-3 || dy < -MAX_SAFE_DROP {
        return false;
    }
    let dist_xz = (p2[0] - p1[0]).hypot(p2[2] - p1[2]);
    let max_jump_dist = (9.0 + 2.0 * params.radius).min(14.0);
    if dist_xz < 1e-4 || dist_xz > max_jump_dist {
        return false;
    }

    let step_band = params.step_band();
    let max_foot_y = p1[1] + MAX_JUMP_HEIGHT;
    let min_foot_y = p1[1].max(p2[1]);
    if min_foot_y > max_foot_y + 1e-3 {
        return false;
    }

    // Try candidate clearance heights from lowest needed up to `p1[1] + MAX_JUMP_HEIGHT` (`7.2` studs).
    let step = probe_stride(nav, params.radius, (params.radius * 0.5).clamp(0.45, 0.9), p1, p2);
    let samples = ((dist_xz / step).ceil() as usize).max(3);
    for step_idx in 0..=6 {
        let y_clear = min_foot_y + (max_foot_y - min_foot_y) * (step_idx as f64 / 6.0);
        // Step faces may touch the legs, but neither endpoint may
        // enter an exclusion even when the flight clears it.
        if !nav.cylinder_clear(
            p1[0],
            p1[2],
            params.radius,
            p1[1] + step_band + 0.02,
            y_clear + params.height - 0.02,
            p1[1] - 0.05,
        ) {
            // Higher `y_clear` will only require MORE vertical headroom at takeoff, so stop early if ceiling hit!
            let hits_overhead = !nav.cylinder_air_clear(
                p1[0],
                p1[2],
                params.radius,
                y_clear + 0.1,
                y_clear + params.height - 0.02,
            );
            if hits_overhead {
                return false;
            }
            continue;
        }
        // 2. Descent at landing `(p2.x, p2.z)`.
        if !nav.cylinder_clear(
            p2[0],
            p2[2],
            params.radius,
            p2[1] + step_band + 0.02,
            y_clear + params.height - 0.02,
            p2[1] - 0.05,
        ) {
            continue;
        }
        // 3. Horizontal flight across `(p1.x, p1.z) -> (p2.x, p2.z)` at `y_clear`.
        let mut flight_ok = true;
        for i in 1..samples {
            let t = i as f64 / samples as f64;
            let sx = p1[0] + t * (p2[0] - p1[0]);
            let sz = p1[2] + t * (p2[2] - p1[2]);
            if !nav.cylinder_air_clear(
                sx,
                sz,
                params.radius,
                y_clear + 0.03,
                y_clear + params.height - 0.02,
            ) {
                flight_ok = false;
                break;
            }
        }
        if flight_ok {
            return true;
        }
    }
    false
}

fn check_climb_step(
    nav: &NavWorld,
    params: &AgentParameters,
    p1: [f64; 3],
    p2: [f64; 3],
) -> bool {
    let dy = p2[1] - p1[1];
    let dist_xz = (p2[0] - p1[0]).hypot(p2[2] - p1[2]);
    if dy <= STEP_CLIMB || dy > 36.0 || dist_xz > params.radius * 2.0 + 3.0 {
        return false;
    }
    if !nav.truss_reaches(p1[0], p1[2], params.radius, p1[1], p2[1])
        && !nav.rung_ladder_reaches(p1,p2,params.radius) { return false; }
    // Sweep up the approach column, then across the lip to the landing.
    let head = p2[1] + params.height - 0.02;
    if !nav.cylinder_clear(p1[0], p1[2], params.radius, p1[1]+0.08, head, p1[1]-0.05) {
        return false;
    }
    let stride = probe_stride(nav, params.radius, params.radius.clamp(0.25, 1.), p1, p2);
    let steps = (dist_xz / stride).ceil() as usize;
    // Include the dismount: a narrow exclusion can start past the last
    // interior sample, including on an otherwise clear platform.
    (1..=steps).all(|i| {
        let t = i as f64 / steps as f64;
        nav.cylinder_clear(p1[0]+(p2[0]-p1[0])*t, p1[2]+(p2[2]-p1[2])*t,
            params.radius, p2[1]+0.08, head, p2[1]-0.05)
    })
}

#[inline]
fn distance(a: [f64; 3], b: [f64; 3]) -> f32 {
    let dx = b[0] - a[0];
    let dy = (b[1] - a[1]) * 0.5;
    let dz = b[2] - a[2];
    (dx * dx + dy * dy + dz * dz).sqrt() as f32
}

#[derive(Clone, PartialEq)]
pub(crate) struct NavigationWaypoint {
    pub position: [f64; 3],
    pub action: &'static str,
    pub label: String,
}

#[test]
fn landing_cache_clips_nearby_raised_platforms() -> mlua::Result<()> {
    let (lua, ctx, _) = crate::rust_host::pathfinding_tests::setup();
    lua.load(r#"
        local p=Instance.new("Part",workspace)
        p.Anchored=true
        p.Size=Vector3.new(4,2,16)
        p.Position=Vector3.new(4,15,0)
    "#).exec()?;
    let mut monitor = NavigationMonitor::default();
    let params = AgentParameters::navigation_default();
    let points = [NavigationWaypoint { position: [0.;3], action: "Walk", label: String::new() }];
    assert!(!params.off_route(&ctx, &mut monitor, [0.,16.,0.], &points));
    assert!(monitor.in_clear_air([-3.,16.,0.]));
    assert!(!monitor.in_clear_air([4.,16.,0.]));
    assert!(params.off_route(&ctx, &mut monitor, [4.,16.,0.], &points));
    Ok(())
}

pub(super) struct CoverageCache {
    stamp: (u64, u64),
    configuration: Option<Rc<str>>,
    regions: Rc<Vec<GeneratorRegion>>,
}

#[derive(Debug, PartialEq)]
struct GeneratorRegion {
    center: [f64; 3],
    radius: f64,
}

impl GeneratorRegion {
    fn contains(&self, p: [f64; 3]) -> bool {
        (0..3).map(|i| (p[i] - self.center[i]).powi(2)).sum::<f64>() <= self.radius * self.radius
    }

    fn read(ctx: &WorldRef, generator: &str) -> Option<Self> {
        #[cfg(test)]
        GENERATOR_READS.with(|n| n.set(n.get() + 1));
        let radius = {
            let w = ctx.borrow();
            let workspace = w.services.get("Workspace")?;
            if !in_workspace_root(&w, generator, workspace, &mut HashMap::new()) { return None; }
            let prop = |key| read_prop_non_materializing(&w, generator, "NavigationGenerator", key);
            if !prop("Enabled")?.as_bool()? { return None; }
            prop("Radius")?.as_f64()?
        };
        if radius <= 0. { return None; }
        // Spherical coverage needs only the generator's world position.
        // Its parent still rotates the offset while the local rotation streams in.
        let center = super::movement::attachment_world_position(ctx, generator).ok()?;
        Some(Self { center, radius })
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static GENERATOR_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl AgentParameters {
    pub(super) fn cloned_for_tree(&self, ids: &HashMap<String, String>) -> Self {
        let mut result = self.clone();
        result.coverage = None;
        if let Some(mapped) = self.configuration.as_deref().and_then(|id| ids.get(id)) {
            result.configuration = Some(mapped.as_str().into());
        }
        result
    }

    pub(super) fn refresh_coverage(
        &mut self, ctx: &WorldRef, automatic: bool,
        generators: &std::collections::BTreeMap<String, BTreeSet<String>>,
        cache: &mut Option<CoverageCache>,
    ) -> bool {
        if automatic { return self.coverage.take().is_some(); }
        let stamp = {
            let w = ctx.borrow();
            (w.uid, w.nodes.epoch())
        };
        if let Some(hit) = cache.as_ref().filter(|hit|
            hit.stamp == stamp && hit.configuration == self.configuration
        ) {
            if self.coverage.as_ref().is_some_and(|old| Rc::ptr_eq(old, &hit.regions)) {
                return false;
            }
            let changed = self.coverage.as_ref() != Some(&hit.regions);
            self.coverage = Some(hit.regions.clone());
            return changed;
        }
        let regions: Vec<_> = generators.iter().filter_map(|(id, configs)| {
            if !configs.contains(self.configuration.as_deref()?) { return None; }
            GeneratorRegion::read(ctx, id)
        }).collect();
        let changed = self.coverage.as_deref() != Some(&regions);
        if changed { self.coverage = Some(Rc::new(regions)); }
        *cache = Some(CoverageCache {
            stamp, configuration: self.configuration.clone(),
            regions: self.coverage.as_ref().unwrap().clone(),
        });
        changed
    }

    pub(super) fn covered(&self, point: [f64; 3]) -> bool {
        self.coverage.as_ref().is_none_or(|regions| regions.iter().any(|r| r.contains(point)))
    }

    // Each sphere cuts a single interval from the segment. Merge those
    // intervals so even a gap shorter than a pathfinding cell is respected.
    fn covered_edge(&self, a: [f64; 3], b: [f64; 3]) -> bool {
        let Some(regions) = &self.coverage else { return true };
        if regions.iter().any(|r| r.contains(a) && r.contains(b)) { return true; }
        if regions.len() < 2 { return false; }
        let d = [0,1,2].map(|i| b[i] - a[i]);
        let length_sq = d.iter().map(|x| x*x).sum::<f64>();
        if length_sq == 0. { return false; }
        let mut spans = Vec::new();
        for r in regions.iter() {
            let v = [0,1,2].map(|i| r.center[i] - a[i]);
            let t = (0..3).map(|i| v[i]*d[i]).sum::<f64>() / length_sq;
            let dist_sq = (0..3).map(|i| (v[i]-t*d[i]).powi(2)).sum::<f64>();
            let chord = r.radius*r.radius - dist_sq;
            if chord < 0. { continue; }
            let half = (chord / length_sq).sqrt();
            spans.push((t-half, t+half));
        }
        spans.sort_unstable_by(|a,b| a.0.total_cmp(&b.0));
        let mut end = 0_f64;
        for (lo, hi) in spans {
            if lo > end + 1e-10 { break; }
            end = end.max(hi);
            if end >= 1. - 1e-10 { return true; }
        }
        false
    }

    pub(super) fn refresh_configuration(&mut self, ctx: &WorldRef) -> mlua::Result<bool> {
        let Some(id) = self.configuration.as_deref() else { return Ok(false) };
        let w = ctx.borrow();
        let class = "NavigationMeshConfiguration";
        if w.nodes.live_class_name(id) != Some(class) {
            return Err(err("NavigationMeshConfiguration is no longer available"));
        }
        let number = |key: &str, limit: f64, zero: bool| {
            read_prop_non_materializing(&w, id, class, key)
                .and_then(|v| v.as_f64())
                .filter(|&v| (v > 0. || (zero && v == 0.)) && v <= limit)
                .ok_or_else(|| err(format!("Invalid NavigationMeshConfiguration.{key}")))
        };
        let dimensions = (number("AgentRadius", 128., false)?, number("AgentHeight", 256., false)?,
            number("AgentMaxStepHeight", 256., true)?);
        let angle = number("AgentMaxSlopeAngle", 90., true)?;
        let min_up = if angle == 90. { 0. } else { angle.to_radians().cos() };
        let raw = read_prop_non_materializing(&w, id, class, "SupportedMaterials");
        let source = raw.as_ref().and_then(Json::as_str).unwrap_or("").trim();
        let materials_changed = self.materials.as_ref().map_or("", |f| f.source.as_str()) != source;
        if materials_changed {
            self.materials = if source.is_empty() {
                None
            } else {
                if source.len() > 4096 {
                    return Err(err("NavigationMeshConfiguration.SupportedMaterials is too long"));
                }
                let mut names = BTreeSet::new();
                for item in source.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    let key = item.strip_prefix("Enum.Material.").unwrap_or(item);
                    let name = material_names().values().find(|name| name.as_str() == key)
                        .ok_or_else(|| err("Invalid NavigationMeshConfiguration.SupportedMaterials"))?;
                    names.insert(name.as_str());
                }
                Some(Rc::new(MaterialFilter { source: source.to_owned(), names }))
            };
        }
        let changed = materials_changed || dimensions != (self.radius, self.height, self.max_step)
            || self.min_surface_up != min_up;
        self.min_surface_up = min_up;
        (self.radius, self.height, self.max_step) = dimensions;
        Ok(changed)
    }
}

pub(crate) fn navigation_parameters(ctx: &WorldRef, options: Option<Value>) -> mlua::Result<AgentParameters> {
    let config = match &options {
        Some(Value::Table(t)) => t.get::<Value>("NavigationMeshConfiguration")?,
        _ => Value::Nil,
    };
    let mut params = parse_agent_parameters(options)?;
    if !config.is_nil() {
        let id = world::instance_id_in(&config, ctx)
            .ok_or_else(|| err("Expected a NavigationMeshConfiguration"))?;
        params.configuration = Some(id.into());
        params.refresh_configuration(ctx)?;
    }
    params.navigation_links = true;
    Ok(params)
}

pub(crate) fn parse_navigation_costs(costs_table: &Table) -> mlua::Result<HashMap<String, f64>> {
    let mut costs = HashMap::new();
    for pair in costs_table.pairs::<Value, Value>() {
        let (k, v) = pair?;
        if costs.len() >= MAX_COST_ENTRIES {
            return Err(err("Costs table exceeds maximum entry limit"));
        }
        let Value::String(key_str) = k else {
            return Err(err("Costs keys must be strings"));
        };
        let key_text = key_str
            .to_str()
            .map_err(|_| err("Costs keys must be valid UTF-8"))?
            .to_owned();
        if key_text.is_empty() || key_text.len() > MAX_LABEL_BYTES {
            return Err(err("Costs key length must be 1..=128 bytes"));
        }
        let cost = match v {
            Value::Number(n) if !n.is_nan() && n > 0.0 => n,
            Value::Integer(n) if n > 0 => n as f64,
            _ => return Err(err("Costs values must be positive numbers or math.huge")),
        };
        costs.insert(key_text, cost);
    }
    costs.shrink_to_fit();
    Ok(costs)
}

pub(crate) fn navigation_costs(params: &mut AgentParameters, costs: HashMap<String, f64>) -> bool {
    if params.costs == costs {
        return false;
    }
    params.costs = costs;
    true
}

pub(crate) fn navigation_allowed(params: &mut AgentParameters, allowed: Option<BTreeSet<String>>) -> bool {
    let jump = allowed.as_ref().is_none_or(|set| set.contains("Jump"));
    let climb = allowed.as_ref().is_none_or(|set| set.contains("Climb"));
    if params.navigation_links && params.can_jump == jump && params.can_climb == climb
        && params.traversal_types.as_deref() == allowed.as_ref() {
        return false;
    }
    params.navigation_links = true;
    params.can_jump = jump;
    params.can_climb = climb;
    params.traversal_types = allowed.map(Rc::new);
    true
}

pub(crate) fn navigation_compute(
    ctx: &WorldRef,
    params: &AgentParameters,
    start: [f64; 3],
    finish: [f64; 3],
) -> (String, Vec<NavigationWaypoint>) {
    if !params.covered(start) || !params.covered(finish) {
        return ("NoPath".into(), Vec::new());
    }
    let (status, waypoints) = run_compute(ctx, params, start, finish, MAX_SEARCH_DISTANCE, true);
    let waypoints = waypoints
        .into_iter()
        .map(|waypoint| NavigationWaypoint {
            position: waypoint.position,
            action: match waypoint.action {
                ACTION_JUMP => "Jump",
                ACTION_CUSTOM => "Custom",
                _ => "Walk",
            },
            label: String::from_utf8_lossy(&waypoint.label).into_owned(),
        })
        .collect();
    (status.as_str().into(), waypoints)
}

pub(crate) fn navigation_project(
    ctx: &WorldRef,
    params: &AgentParameters,
    position: [f64; 3],
) -> Option<[f64; 3]> {
    if !params.covered(position) { return None; }
    let bounds = Bounds {
        low: [position[0] - 64.0, position[1] - 64.0, position[2] - 64.0],
        high: [position[0] + 64.0, position[1] + 64.0, position[2] + 64.0],
    };
    let nav = NavWorld::build_for(ctx, params, bounds, Some(&[]))?;
    let (ground, ..) = nav.snap_endpoint(position, params)?;
    params.covered_edge(position, ground).then_some(ground)
}

fn search_bounds(start: [f64; 3], finish: [f64; 3]) -> Bounds {
    let dist_xz = (finish[0] - start[0]).hypot(finish[2] - start[2]);
    let margin = (dist_xz * 0.6 + 32.0).clamp(32.0, 256.0);
    Bounds {
        low: [
            start[0].min(finish[0]) - margin,
            start[1].min(finish[1]) - MAX_SAFE_DROP - 16.,
            start[2].min(finish[2]) - margin,
        ],
        high: [
            start[0].max(finish[0]) + margin,
            start[1].max(finish[1]) + MAX_JUMP_HEIGHT + 32.,
            start[2].max(finish[2]) + margin,
        ],
    }
}

fn run_compute(
    ctx: &WorldRef,
    params: &AgentParameters,
    start: [f64; 3],
    finish: [f64; 3],
    max_distance: f64,
    smooth: bool,
) -> (PathStatusKind, Vec<ComputedWaypoint>) {
    let total_dist = ((finish[0] - start[0]).powi(2)
        + (finish[1] - start[1]).powi(2)
        + (finish[2] - start[2]).powi(2))
    .sqrt();
    if total_dist > max_distance {
        return (PathStatusKind::ClosestOutOfRange, Vec::new());
    }

    let query_bounds = search_bounds(start, finish);

    // The area searched covers walkable ground up to SNAP_EXTENT above and
    // below either endpoint; sideways, it first covers the usual margin, and
    // only when an endpoint finds no ground there is it widened to
    // SNAP_EXTENT around both (a wider area holds more parts).
    let mut nav_bounds = query_bounds;
    nav_bounds.low[1] = nav_bounds.low[1].min(start[1].min(finish[1]) - SNAP_EXTENT);
    nav_bounds.high[1] = nav_bounds.high[1].max(start[1].max(finish[1]) + SNAP_EXTENT);
    let Some(mut nav) = NavWorld::build(ctx, params, nav_bounds) else {
        return (PathStatusKind::NoPath, Vec::new());
    };
    let mut snapped = (nav.snap_endpoint(start, params), nav.snap_endpoint(finish, params));
    if snapped.0.is_none() || snapped.1.is_none() {
        nav_bounds = query_bounds.with_snap_margin(params, start, finish);
        let Some(wider) = NavWorld::build(ctx, params, nav_bounds) else {
            return (PathStatusKind::NoPath, Vec::new());
        };
        nav = wider;
        snapped = (nav.snap_endpoint(start, params), nav.snap_endpoint(finish, params));
    }
    let (
        Some((start_snapped, start_cost, start_label, start_column)),
        Some((finish_snapped, finish_cost, finish_label, finish_column)),
    ) = snapped
    else {
        return (PathStatusKind::NoPath, Vec::new());
    };
    if !params.covered_edge(start, start_snapped) || !params.covered_edge(finish, finish_snapped) {
        return (PathStatusKind::NoPath, Vec::new());
    }
    // The search may also step around ground an endpoint snapped to.
    let mut query_bounds = query_bounds;
    for p in [start_snapped, finish_snapped] {
        for axis in [0, 2] {
            query_bounds.low[axis] = query_bounds.low[axis].min(p[axis] - 8.0);
            query_bounds.high[axis] = query_bounds.high[axis].max(p[axis] + 8.0);
        }
    }

    // Fast trivial / direct check when start and finish practically coincide.
    if (finish_snapped[0] - start_snapped[0]).hypot(finish_snapped[2] - start_snapped[2]) < 0.05
        && (finish_snapped[1] - start_snapped[1]).abs() < 0.2
        && params.covered_edge(start_snapped, finish_snapped)
    {
        return (
            PathStatusKind::Success,
            vec![ComputedWaypoint {
                position: finish_snapped,
                action: ACTION_WALK,
                label: finish_label.into_bytes(),
            }],
        );
    }

    // Keep ties and any potentially cheaper chain of links on A*.
    if smooth && start_column.is_none() && finish_column.is_none()
        && start_snapped[1] == finish_snapped[1]
        && start_cost == finish_cost && start_label == finish_label
        && (nav.links.is_empty() || {
            let dx = finish_snapped[0] - start_snapped[0];
            let dz = finish_snapped[2] - start_snapped[2];
            let length = dx.hypot(dz);
            let direction = [dx / length, dz / length];
            nav.links.iter().all(|link| link.costs_more_than_progress(direction, start_cost))
        })
        && params.covered_edge(start_snapped, finish_snapped)
        && nav.flat_walk(start_snapped, finish_snapped, start_cost, &start_label, params)
    {
        let direct = [
            RawNode { pos: start_snapped, action: ACTION_WALK, cost: start_cost, label: start_label },
            RawNode { pos: finish_snapped, action: ACTION_WALK, cost: finish_cost, label: finish_label },
        ];
        return (PathStatusKind::Success, subdivide_waypoints(&direct, params.waypoint_spacing));
    }

    let cell = params.radius.min(2.0).clamp(1.0, 4.0);
    let origin_x = start_snapped[0];
    let origin_z = start_snapped[2];
    let world_of = |gx: i16, gz: i16| -> (f64, f64) {
        (origin_x + gx as f64 * cell, origin_z + gz as f64 * cell)
    };

    let mut column_cache: HashMap<(i16, i16), ColumnLayers> = HashMap::with_capacity(1024);
    let get_layers =
        |gx: i16, gz: i16, cache: &mut HashMap<(i16, i16), ColumnLayers>| -> ColumnLayers {
            if let Some(existing) = cache.get(&(gx, gz)) {
                return existing.clone();
            }
            let (wx, wz) = world_of(gx, gz);
            let mut cols = nav.layers_at(wx, wz, params);
            // Guarantee exact start cell `(0, 0)` includes `start_snapped`.
            if gx == 0
                && gz == 0
                && !(0..cols.len())
                    .any(|i| (cols[i].y as f64 - start_snapped[1]).abs() <= 0.4)
            {
                cols.push(FloorLayer {
                    y: start_snapped[1] as f32,
                    cost: start_cost as f32,
                    label: start_label.clone(),
                });
            }
            cache.insert((gx, gz), cols.clone());
            cols
        };

    let start_cols = get_layers(0, 0, &mut column_cache);
    let Some(start_layer) = (0..start_cols.len())
        .min_by(|&a, &b| {
            (start_cols[a].y as f64 - start_snapped[1])
                .abs()
                .total_cmp(&(start_cols[b].y as f64 - start_snapped[1]).abs())
        })
        .filter(|&li| (start_cols[li].y as f64 - start_snapped[1]).abs() <= 1.0)
    else {
        return (PathStatusKind::NoPath, Vec::new());
    };

    let goal_gx_f = ((finish_snapped[0] - origin_x) / cell).round();
    let goal_gz_f = ((finish_snapped[2] - origin_z) / cell).round();
    if goal_gx_f.abs() > 2048.0 || goal_gz_f.abs() > 2048.0 {
        return (PathStatusKind::ClosestOutOfRange, Vec::new());
    }
    let goal_gx = goal_gx_f as i16;
    let goal_gz = goal_gz_f as i16;

    // Collect valid goal grid candidates around `finish_snapped` that can walk cleanly to `finish_snapped`.
    let mut goal_keys: HashSet<NodeKey> = HashSet::new();
    for dgx in [0i16, -1, 1] {
        for dgz in [0i16, -1, 1] {
            let cgx = goal_gx.saturating_add(dgx);
            let cgz = goal_gz.saturating_add(dgz);
            let cols = get_layers(cgx, cgz, &mut column_cache);
            let (wx, wz) = world_of(cgx, cgz);
            for li in 0..cols.len() {
                let wy = cols[li].y as f64;
                if !params.covered_edge([wx, wy, wz], finish_snapped) { continue; }
                let dist = (wx - finish_snapped[0]).hypot(wz - finish_snapped[2]);
                if dist <= 0.05 && (wy - finish_snapped[1]).abs() <= 0.5 {
                    goal_keys.insert(NodeKey {
                        gx: cgx,
                        gz: cgz,
                        layer: li as u16,
                    });
                } else if dist <= cell * 1.6 && check_walk_step(&nav, params, [wx, wy, wz], finish_snapped) {
                    goal_keys.insert(NodeKey {
                        gx: cgx,
                        gz: cgz,
                        layer: li as u16,
                    });
                }
            }
            if !goal_keys.is_empty() && dgx == 0 && dgz == 0 {
                break;
            }
        }
        if !goal_keys.is_empty() && dgx == 0 {
            break;
        }
    }
    // If `finish_snapped` sits on a tiny platform where no grid lattice center landed, synthesize goal at `(goal_gx, goal_gz)`.
    let exact_goal_override = goal_keys.is_empty();
    let synthetic_goal_key = NodeKey {
        gx: goal_gx,
        gz: goal_gz,
        layer: GOAL_LAYER,
    };
    let links = links::Graph::build(&nav, params, start_snapped, cell, query_bounds, |gx, gz| {
        get_layers(gx, gz, &mut column_cache)
    });
    if exact_goal_override || !nav.links.is_empty() {
        goal_keys.insert(synthetic_goal_key);
    }

    let heuristic = links::Estimate::new(&nav, finish_snapped, params.radius);

    let start_key = NodeKey {
        gx: 0,
        gz: 0,
        layer: start_layer as u16,
    };
    let mut nodes: Vec<SearchNode> = Vec::with_capacity(512);
    let mut index_by_key: HashMap<NodeKey, u32> = HashMap::with_capacity(512);
    let mut open: BinaryHeap<HeapEntry> = BinaryHeap::with_capacity(256);

    nodes.push(SearchNode {
        key: start_key,
        parent: u32::MAX,
        g: 0.0,
        edge_action: ACTION_WALK as u8,
        closed: false,
    });
    index_by_key.insert(start_key, 0);
    open.push(HeapEntry {
        f_bits: heuristic.at(start_snapped).to_bits(),
        node_idx: 0,
    });

    let max_jump_cells = if params.can_jump {
        let max_jump_dist = (9.0 + 2.0 * params.radius).min(14.0);
        ((max_jump_dist / cell).floor() as i16).clamp(1, 12)
    } else {
        0
    };
    let max_drop_cells = (((params.radius + cell + 1.5) / cell).ceil() as i16).clamp(2, 6);
    let max_climb_cells = if params.can_climb {
        ((params.radius * 2. + 3.) / cell).floor() as i16
    } else { 0 };
    let max_reach_cells = max_jump_cells.max(max_drop_cells).max(max_climb_cells);

    let mut expanded = 0usize;
    let mut reached_idx: Option<u32> = None;

    const DIRS: [(i16, i16); 8] = [
        (1, 0),
        (-1, 0),
        (0, 1),
        (0, -1),
        (1, 1),
        (1, -1),
        (-1, 1),
        (-1, -1),
    ];

    while let Some(top) = open.pop() {
        let cur_idx = top.node_idx as usize;
        if nodes[cur_idx].closed {
            continue;
        }
        nodes[cur_idx].closed = true;
        let cur_key = nodes[cur_idx].key;
        if goal_keys.contains(&cur_key) {
            reached_idx = Some(top.node_idx);
            break;
        }
        expanded += 1;
        #[cfg(test)]
        ROUTE_EXPANSIONS.with(|n| n.set(n.get()+1));
        if expanded >= MAX_EXPANDED_NODES {
            break;
        }

        let stop = links::stop(&nav.links, cur_key);
        let p1 = if let Some((stop, _)) = stop {
            stop.pos
        } else {
            let (x, z) = world_of(cur_key.gx, cur_key.gz);
            let cols = get_layers(cur_key.gx, cur_key.gz, &mut column_cache);
            [x, cols[cur_key.layer as usize].y as f64, z]
        };
        let [x1, y1, z1] = p1;
        let cur_g = nodes[cur_idx].g;

        let try_push_neighbor = |nkey: NodeKey,
                                     p2: [f64; 3],
                                     dest_cost: f32,
                                     action: u8,
                                     extra_penalty: f32,
                                     nodes: &mut Vec<SearchNode>,
                                     index_by_key: &mut HashMap<NodeKey, u32>,
                                     open: &mut BinaryHeap<HeapEntry>| {
            if !params.covered_edge(p1, p2) { return; }
            let step_dist = distance(p1, p2);
            let dest_cost = if (nav.priced_floors || nav.priced_zones) && action == ACTION_WALK as u8
                && p1[1] - p2[1] <= STEP_CLIMB {
                nav.edge_price(p1, p2, dest_cost, params)
            } else { dest_cost };
            let tentative_g = cur_g + step_dist * dest_cost + extra_penalty;
            if let Some(&existing_idx) = index_by_key.get(&nkey) {
                let existing = &mut nodes[existing_idx as usize];
                if !existing.closed && tentative_g + 1e-4 < existing.g {
                    existing.g = tentative_g;
                    existing.parent = top.node_idx;
                    existing.edge_action = action;
                    let f = tentative_g + heuristic.at(p2);
                    open.push(HeapEntry {
                        f_bits: f.to_bits(),
                        node_idx: existing_idx,
                    });
                }
            } else if nodes.len() < MAX_EXPANDED_NODES * 2 {
                let new_idx = nodes.len() as u32;
                nodes.push(SearchNode {
                    key: nkey,
                    parent: top.node_idx,
                    g: tentative_g,
                    edge_action: action,
                    closed: false,
                });
                index_by_key.insert(nkey, new_idx);
                let f = tentative_g + heuristic.at(p2);
                open.push(HeapEntry {
                    f_bits: f.to_bits(),
                    node_idx: new_idx,
                });
            }
        };

        // Check direct reachability to synthetic exact goal when nearby.
        if exact_goal_override || stop.is_some() {
            let goal_dist = (finish_snapped[0] - x1).hypot(finish_snapped[2] - z1);
            if goal_dist <= cell * 2.2 && check_walk_step(&nav, params, p1, finish_snapped) {
                try_push_neighbor(
                    synthetic_goal_key,
                    finish_snapped,
                    finish_cost as f32,
                    ACTION_WALK as u8,
                    0.0,
                    &mut nodes,
                    &mut index_by_key,
                    &mut open,
                );
            } else if params.can_jump
                && goal_dist <= (9.0 + 2.0 * params.radius).min(14.0)
                && check_jump_arc(&nav, params, p1, finish_snapped)
            {
                try_push_neighbor(
                    synthetic_goal_key,
                    finish_snapped,
                    finish_cost as f32,
                    ACTION_JUMP as u8,
                    3.5,
                    &mut nodes,
                    &mut index_by_key,
                    &mut open,
                );
            }
        }

        for edge in links.from(cur_key) {
            try_push_neighbor(
                edge.to,
                edge.position,
                edge.cost,
                edge.action as u8,
                0.0,
                &mut nodes,
                &mut index_by_key,
                &mut open,
            );
        }
        if stop.is_some() {
            continue;
        }

        // 1. 8-connected walk / step / drop / 1-cell jump / climb transitions.
        for &(dgx, dgz) in &DIRS {
            let ngx = cur_key.gx.saturating_add(dgx);
            let ngz = cur_key.gz.saturating_add(dgz);
            let (nx, nz) = world_of(ngx, ngz);
            if nx < query_bounds.low[0]
                || nx > query_bounds.high[0]
                || nz < query_bounds.low[2]
                || nz > query_bounds.high[2]
            {
                continue;
            }
            let ncols = get_layers(ngx, ngz, &mut column_cache);
            let mut walked_any_layer = false;
            for nli in 0..ncols.len() {
                let ny = ncols[nli].y as f64;
                let ncost = ncols[nli].cost;
                let p2 = [nx, ny, nz];
                let nkey = NodeKey {
                    gx: ngx,
                    gz: ngz,
                    layer: nli as u16,
                };
                if check_walk_step(&nav, params, p1, p2) {
                    walked_any_layer = true;
                    try_push_neighbor(
                        nkey,
                        p2,
                        ncost,
                        ACTION_WALK as u8,
                        0.0,
                        &mut nodes,
                        &mut index_by_key,
                        &mut open,
                    );
                } else if params.can_climb && check_climb_step(&nav, params, p1, p2) {
                    try_push_neighbor(
                        nkey,
                        p2,
                        ncost,
                        TRUSS as u8,
                        1.0,
                        &mut nodes,
                        &mut index_by_key,
                        &mut open,
                    );
                } else if params.can_jump && check_jump_arc(&nav, params, p1, p2) {
                    try_push_neighbor(
                        nkey,
                        p2,
                        ncost,
                        ACTION_JUMP as u8,
                        3.5,
                        &mut nodes,
                        &mut index_by_key,
                        &mut open,
                    );
                }
            }

            // 2. Multi-cell ledge drops & jump arcs when immediate 1-cell walk is blocked by cliff/wall/gap.
            if !walked_any_layer && max_reach_cells >= 2 {
                for mult in 2..=max_reach_cells {
                    let jgx = cur_key.gx.saturating_add(dgx.saturating_mul(mult));
                    let jgz = cur_key.gz.saturating_add(dgz.saturating_mul(mult));
                    let (jx, jz) = world_of(jgx, jgz);
                    if jx < query_bounds.low[0]
                        || jx > query_bounds.high[0]
                        || jz < query_bounds.low[2]
                        || jz > query_bounds.high[2]
                    {
                        break;
                    }
                    let jcols = get_layers(jgx, jgz, &mut column_cache);
                    let mut landed_ground = false;
                    for jli in 0..jcols.len() {
                        let jy = jcols[jli].y as f64;
                        let p2 = [jx, jy, jz];
                        let nkey = NodeKey {
                            gx: jgx,
                            gz: jgz,
                            layer: jli as u16,
                        };
                        if mult <= max_drop_cells
                            && jy < y1 - STEP_CLIMB
                            && check_walk_step(&nav, params, p1, p2)
                        {
                            try_push_neighbor(
                                nkey,
                                p2,
                                jcols[jli].cost,
                                ACTION_WALK as u8,
                                0.0,
                                &mut nodes,
                                &mut index_by_key,
                                &mut open,
                            );
                            landed_ground = true;
                        } else if mult <= max_climb_cells && jy > y1 + STEP_CLIMB
                            && check_climb_step(&nav, params, p1, p2)
                        {
                            // The top rung can be separated from the deck.
                            // Sweep the dismount as part of the climb rather
                            // than requiring a walk across unsupported air.
                            try_push_neighbor(
                                nkey, p2, jcols[jli].cost, TRUSS as u8, 1.0,
                                &mut nodes, &mut index_by_key, &mut open,
                            );
                        } else if params.can_jump
                            && mult <= max_jump_cells
                            && check_jump_arc(&nav, params, p1, p2)
                        {
                            try_push_neighbor(
                                nkey,
                                p2,
                                jcols[jli].cost,
                                ACTION_JUMP as u8,
                                3.5,
                                &mut nodes,
                                &mut index_by_key,
                                &mut open,
                            );
                            if jy <= y1 + 0.5 {
                                landed_ground = true;
                            }
                        }
                    }
                    // Once we clear the obstacle/cliff and land at or below takeoff level, further cells are redundant.
                    if landed_ground {
                        break;
                    }
                }
            }
        }
    }

    let Some(goal_idx) = reached_idx else {
        return (PathStatusKind::NoPath, Vec::new());
    };

    // Reconstruct path from `goal_idx` back to `0`.
    let mut chain_indices = Vec::new();
    let mut cursor = goal_idx;
    while cursor != u32::MAX {
        chain_indices.push(cursor as usize);
        cursor = nodes[cursor as usize].parent;
    }
    chain_indices.reverse();

    let mut raw: Vec<RawNode> = Vec::with_capacity(chain_indices.len() + 1);
    for (idx_in_chain, &node_idx) in chain_indices.iter().enumerate() {
        let sn = nodes[node_idx];
        let outgoing_action = chain_indices
            .get(idx_in_chain + 1)
            .map_or(ACTION_WALK, |&i| nodes[i].edge_action as i32);
        let (pos, cost, mut label) = if idx_in_chain == 0 {
            (start_snapped, start_cost, start_label.clone())
        } else if sn.key == synthetic_goal_key {
            (finish_snapped, finish_cost, finish_label.clone())
        } else if let Some((stop, link_label)) = links::stop(&nav.links, sn.key) {
            let label = if outgoing_action == ACTION_CUSTOM {
                link_label.to_owned()
            } else {
                stop.label.clone()
            };
            (stop.pos, stop.cost, label)
        } else {
            let (wx, wz) = world_of(sn.key.gx, sn.key.gz);
            let cols = get_layers(sn.key.gx, sn.key.gz, &mut column_cache);
            let layer = &cols[sn.key.layer as usize];
            ([wx, layer.y as f64, wz], layer.cost as f64, layer.label.clone())
        };
        if outgoing_action == ACTION_JUMP {
            label = "Jump".into();
        } else if outgoing_action == TRUSS {
            label = "Climb".into();
        }
        // A grid point and a stop (or two transfers) can coincide. Keep the
        // outgoing action and label, never emit a zero-length approach step.
        if !nav.links.is_empty() && raw.last().is_some_and(|prev| {
            prev.action == ACTION_WALK && links::coincident(prev.pos, pos)
        }) {
            raw.pop();
        }
        raw.push(RawNode {
            pos,
            action: outgoing_action,
            cost,
            label,
        });
    }

    // Append exact `finish_snapped` if the final grid cell wasn't already at `finish_snapped`.
    if let Some(last) = raw.last() {
        if (last.pos[0] - finish_snapped[0]).hypot(last.pos[2] - finish_snapped[2]) > 0.02
            || (last.pos[1] - finish_snapped[1]).abs() > 0.05
        {
            raw.push(RawNode {
                pos: finish_snapped,
                action: ACTION_WALK,
                cost: finish_cost,
                label: finish_label,
            });
        }
    }

    // An endpoint against a wall keeps its own spot on its floor as the
    // first (or last) waypoint, as on Roblox; the search used the nearest
    // spot with the agent's radius clear.
    if let Some(column) = start_column {
        raw.insert(0, RawNode { pos: column, action: LEAVE_COLUMN, cost: start_cost, label: start_label.clone() });
    }
    if let Some(column) = finish_column {
        if let Some(last) = raw.last_mut() {
            last.action = ENTER_COLUMN;
            let endpoint = RawNode { pos: column, action: ACTION_WALK, cost: last.cost, label: last.label.clone() };
            raw.push(endpoint);
        }
    }
    for i in 1..raw.len() {
        if raw[i - 1].action == ACTION_WALK && raw[i - 1].pos[1] - raw[i].pos[1] > STEP_CLIMB {
            raw[i - 1].action = DROP;
        }
    }

    // Line-of-sight smoothing on same-elevation walk runs.
    let smoothed = if smooth && raw.len() > 2 {
        smooth_walk_runs(&nav, params, &raw)
    } else {
        raw
    };

    // Never announce success with a truncated crossing or a missing goal.
    if smoothed.len() > MAX_WAYPOINTS || (params.coverage.is_some()
        && smoothed.windows(2).any(|pair| !params.covered_edge(pair[0].pos, pair[1].pos))) {
        return (PathStatusKind::NoPath, Vec::new());
    }
    // Subdivide segments according to `WaypointSpacing`.
    let waypoints = subdivide_waypoints(&smoothed, params.waypoint_spacing);
    (PathStatusKind::Success, waypoints)
}

fn walk_los_clear(
    nav: &NavWorld,
    params: &AgentParameters,
    p1: [f64; 3],
    p2: [f64; 3],
    max_allowed_cost: f64,
    expected_label: &str,
) -> bool {
    if !params.covered_edge(p1, p2) { return false; }
    let dist = (p2[0] - p1[0]).hypot(p2[2] - p1[2]);
    if dist <= 1e-5 {
        return true;
    }
    let step = probe_stride(nav, params.radius, (params.radius * 0.45).clamp(0.4, 0.9), p1, p2);
    let n = ((dist / step).ceil() as usize).max(2);
    if nav.spans_gap(p1,p2,n,0.25,params.min_surface_up) || nav.crosses_forbidden_floor(p1,p2,n) { return false; }
    if nav.hidden_step(p1,p2,n,params) { return false; }
    let costly = |a,b,price:f64,fraction:f64| {
        let samples = (fraction * n as f64).ceil().max(1.) as usize;
        nav.floor_crossings(a, b, samples,
            |c| c * price > max_allowed_cost + 1e-4, |_, lo, hi| hi > lo)
    };
    if nav.priced_zones {
        let samples = nav.zone_samples(p1,p2,params);
        if nav.priced_floors {
            if NavWorld::zone_runs(p1,p2,samples,costly) { return false; }
        } else if samples.into_iter().any(|price| price > max_allowed_cost + 1e-4) {
            return false;
        }
    } else if nav.priced_floors && costly(p1,p2,1.,1.) {
        return false;
    }
    for i in 1..n {
        let t = i as f64 / n as f64;
        let sx = p1[0] + t * (p2[0] - p1[0]);
        let sy = p1[1] + t * (p2[1] - p1[1]);
        let sz = p1[2] + t * (p2[2] - p1[2]);
        let layers = nav.layers_between(sx, sz, params, sy - 0.25, sy + 0.25);
        let matching = (0..layers.len()).find(|&li| {
            let l = &layers[li];
            (l.y as f64 - sy).abs() <= 0.25
                && (l.cost as f64) <= max_allowed_cost + 1e-4
                && l.label == expected_label
        });
        if matching.is_none() {
            return false;
        }
    }
    true
}

fn smooth_walk_runs(
    nav: &NavWorld,
    params: &AgentParameters,
    raw: &[RawNode],
) -> Vec<RawNode> {
    let mut out: Vec<RawNode> = Vec::with_capacity(raw.len());
    let mut i = 0usize;
    while i < raw.len() {
        if raw[i].action != ACTION_WALK || i + 1 >= raw.len() {
            out.push(RawNode {
                pos: raw[i].pos,
                action: raw[i].action,
                cost: raw[i].cost,
                label: raw[i].label.clone(),
            });
            i += 1;
            continue;
        }
        // A custom takeoff's label describes the crossing, not the floor
        // leading up to it. End a walk there, never smooth across it.
        let base_y = raw[i].pos[1];
        let base_label = &raw[i].label;
        // Preserve both sides of a price transition. A single expensive
        // endpoint must not authorize a shortcut over an entire costly
        // surface, or erase the benefit of a discounted lane.
        let base_cost = raw[i].cost;
        let mut run_end = i;
        while run_end + 1 < raw.len()
            && raw[run_end].action == ACTION_WALK
            && (raw[run_end + 1].pos[1] - base_y).abs() <= 0.2
            && raw[run_end + 1].cost as f32 == base_cost as f32
            && (&raw[run_end + 1].label == base_label
                || matches!(raw[run_end + 1].action, ACTION_CUSTOM | ACTION_JUMP | TRUSS))
        {
            run_end += 1;
            if raw[run_end].action != ACTION_WALK {
                break;
            }
        }

        if run_end <= i + 1 {
            out.push(RawNode {
                pos: raw[i].pos,
                action: raw[i].action,
                cost: raw[i].cost,
                label: raw[i].label.clone(),
            });
            i += 1;
            continue;
        }

        let mut anchor = i;
        while anchor < run_end {
            out.push(RawNode {
                pos: raw[anchor].pos,
                action: ACTION_WALK,
                cost: raw[anchor].cost,
                label: raw[anchor].label.clone(),
            });
            let mut chosen = anchor + 1;
            for candidate in ((anchor + 2)..=run_end).rev() {
                if walk_los_clear(
                    nav,
                    params,
                    raw[anchor].pos,
                    raw[candidate].pos,
                    base_cost,
                    base_label,
                ) {
                    chosen = candidate;
                    break;
                }
            }
            anchor = chosen;
        }
        i = run_end;
    }
    out
}

fn subdivide_waypoints(nodes: &[RawNode], spacing: f64) -> Vec<ComputedWaypoint> {
    if nodes.is_empty() {
        return Vec::new();
    }
    if !spacing.is_finite() || nodes.len() == 1 {
        return nodes
            .iter()
            .take(MAX_WAYPOINTS)
            .map(|n| ComputedWaypoint {
                position: n.pos,
                action: n.action,
                label: n.label.as_bytes().to_vec(),
            })
            .collect();
    }

    let total_len: f64 = nodes
        .windows(2)
        .filter(|w| w[0].action == ACTION_WALK)
        .map(|w| {
            ((w[1].pos[0] - w[0].pos[0]).powi(2)
                + (w[1].pos[1] - w[0].pos[1]).powi(2)
                + (w[1].pos[2] - w[0].pos[2]).powi(2))
            .sqrt()
        })
        .sum();
    let budget = MAX_WAYPOINTS.saturating_sub(nodes.len() + 2).max(1);
    let eff_spacing = spacing.max(total_len / budget as f64);

    let mut out = Vec::new();
    for i in 0..nodes.len() {
        if out.len() >= MAX_WAYPOINTS {
            break;
        }
        out.push(ComputedWaypoint {
            position: nodes[i].pos,
            action: nodes[i].action,
            label: nodes[i].label.as_bytes().to_vec(),
        });
        if i + 1 >= nodes.len() || nodes[i].action != ACTION_WALK {
            continue;
        }
        let a = nodes[i].pos;
        let b = nodes[i + 1].pos;
        let seg_len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2) + (b[2] - a[2]).powi(2)).sqrt();
        if seg_len <= eff_spacing + 1e-4 {
            continue;
        }
        let mut d = eff_spacing;
        let reserved = nodes.len() - i - 1;
        while d < seg_len - 1e-4 && out.len() + reserved < MAX_WAYPOINTS {
            let t = d / seg_len;
            out.push(ComputedWaypoint {
                position: [
                    a[0] + t * (b[0] - a[0]),
                    a[1] + t * (b[1] - a[1]),
                    a[2] + t * (b[2] - a[2]),
                ],
                action: ACTION_WALK,
                label: nodes[i].label.as_bytes().to_vec(),
            });
            d += eff_spacing;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Luau Method & Property Bindings
// ---------------------------------------------------------------------------

fn parse_positive_max_distance(value: Option<Value>) -> mlua::Result<f64> {
    match value {
        None | Some(Value::Nil) => Ok(MAX_SEARCH_DISTANCE),
        Some(Value::Number(n)) if !n.is_nan() && n > 0.0 => Ok(n.min(MAX_SEARCH_DISTANCE)),
        Some(Value::Integer(n)) if n > 0 => Ok((n as f64).min(MAX_SEARCH_DISTANCE)),
        _ => Err(err("maxDistance must be a positive number")),
    }
}

fn service_create_path(
    lua: &Lua,
    ctx: &WorldRef,
    _id: &str,
    mut args: MultiValue,
) -> mlua::Result<MultiValue> {
    let params = parse_agent_parameters(args.pop_front())?;
    let (_, inst) = create_path_instance(lua, ctx, params)?;
    Ok(MultiValue::from_vec(vec![inst]))
}

fn service_find_path_common(
    lua: &Lua,
    ctx: &WorldRef,
    mut args: MultiValue,
    with_max_distance: bool,
    smooth: bool,
) -> mlua::Result<MultiValue> {
    let start = read_vec3(&args.pop_front().unwrap_or(Value::Nil), "start")?;
    let finish = read_vec3(&args.pop_front().unwrap_or(Value::Nil), "finish")?;
    let max_distance = if with_max_distance {
        parse_positive_max_distance(args.pop_front())?
    } else {
        MAX_SEARCH_DISTANCE
    };
    let mut params = AgentParameters::default();
    if !smooth {
        params.waypoint_spacing = f64::INFINITY;
    }
    let (path_id, inst) = create_path_instance(lua, ctx, params)?;
    compute_route(lua, ctx, &path_id, start, finish, max_distance, smooth)?;
    Ok(MultiValue::from_vec(vec![inst]))
}

fn service_find_path_async(
    lua: &Lua,
    ctx: &WorldRef,
    _id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    service_find_path_common(lua, ctx, args, false, true)
}

fn service_compute_raw_path_async(
    lua: &Lua,
    ctx: &WorldRef,
    _id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    service_find_path_common(lua, ctx, args, true, false)
}

fn service_compute_smooth_path_async(
    lua: &Lua,
    ctx: &WorldRef,
    _id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    service_find_path_common(lua, ctx, args, true, true)
}

fn path_compute_async(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    mut args: MultiValue,
) -> mlua::Result<MultiValue> {
    let start = read_vec3(&args.pop_front().unwrap_or(Value::Nil), "start")?;
    let finish = read_vec3(&args.pop_front().unwrap_or(Value::Nil), "finish")?;
    compute_route(lua,ctx,id,start,finish,MAX_SEARCH_DISTANCE,true)?;
    Ok(MultiValue::new())
}

fn path_get_waypoints(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    _args: MultiValue,
) -> mlua::Result<MultiValue> {
    path_points(lua, ctx, id, false)
}

fn path_get_point_coordinates(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    _args: MultiValue,
) -> mlua::Result<MultiValue> {
    path_points(lua, ctx, id, true)
}

fn path_points(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    positions_only: bool,
) -> mlua::Result<MultiValue> {
    let reg = registry(lua)?;
    let wkey = world_key(ctx);
    let state = reg.borrow();
    let Some(record) = state.paths.get(&(wkey, id.to_owned())) else {
        return Err(err("Path state is unavailable"));
    };
    if record.status != PathStatusKind::Success {
        let empty = lua.create_table()?;
        return Ok(MultiValue::from_vec(vec![Value::Table(empty)]));
    }
    let out = lua.create_table_with_capacity(record.waypoints.len(), 0)?;
    for (idx, wp) in record.waypoints.iter().enumerate() {
        let position = Vector::new(
            wp.position[0] as f32,
            wp.position[1] as f32,
            wp.position[2] as f32,
        );
        if positions_only {
            out.raw_set(idx + 1, position)?;
        } else {
            let ud = lua.create_userdata(PathWaypoint {
                position,
                action: match wp.action {
                    TRUSS | DROP | LEAVE_COLUMN | ENTER_COLUMN => ACTION_WALK,
                    action => action,
                },
                label: wp.label.clone(),
            })?;
            out.raw_set(idx + 1, ud)?;
        }
    }
    Ok(MultiValue::from_vec(vec![Value::Table(out)]))
}

fn path_check_occlusion_async(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    mut args: MultiValue,
) -> mlua::Result<MultiValue> {
    let start_index = match args.pop_front() {
        None | Some(Value::Nil) => 1usize,
        Some(Value::Integer(n)) if n >= 1 => n as usize,
        Some(Value::Number(n)) if n.is_finite() && n >= 1.0 && n.fract() == 0.0 => n as usize,
        Some(Value::Number(n)) if n.is_finite() && n >= 1.0 => n.floor() as usize,
        _ => return Err(err("startIndex must be a number >= 1")),
    };

    let result = monitor::check(lua, ctx, &(world_key(ctx), id.to_owned()), start_index)?;
    Ok(MultiValue::from_vec(vec![Value::Integer(result)]))
}

fn occlusion_bounds(params: &AgentParameters, slice: &[ComputedWaypoint]) -> Bounds {
    let mut low = slice[0].position;
    let mut high = slice[0].position;
    for wp in &slice[1..] {
        for k in 0..3 {
            low[k] = low[k].min(wp.position[k]);
            high[k] = high[k].max(wp.position[k]);
        }
    }
    Bounds {
        low: [
            low[0] - params.radius - 4.0,
            low[1] - MAX_SAFE_DROP - 4.0,
            low[2] - params.radius - 4.0,
        ],
        high: [
            high[0] + params.radius + 4.0,
            high[1] + MAX_JUMP_HEIGHT + params.height + 4.0,
            high[2] + params.radius + 4.0,
        ],
    }
}

fn blocked_indices(
    ctx: &WorldRef,
    params: &AgentParameters,
    waypoints: &[ComputedWaypoint],
    start_index: usize,
    check_incoming: bool,
) -> Option<(Vec<monitor::Block>, Option<usize>)> {
    let begin = start_index - usize::from(check_incoming);
    let bounds = occlusion_bounds(params, &waypoints[(begin - 1)..]);
    let Some(nav) = NavWorld::build_for(ctx, params, bounds, Some(&waypoints[begin-1..])) else {
        return None;
    };

    let mut currently_blocked = Vec::new();
    let mut first = None;
    for i in begin..=waypoints.len() {
        let cur = &waypoints[i - 1];
        let tight_endpoint = cur.action == LEAVE_COLUMN
            || (i > 1 && waypoints[i - 2].action == ENTER_COLUMN);
        if nav
            .evaluate_standing_with(
                cur.position[0], cur.position[1], cur.position[2], params, !tight_endpoint,
            )
            .is_none()
        {
            if i >= start_index {
                first.get_or_insert(i);
                monitor::Block::record(&mut currently_blocked, i);
            }
            continue;
        }
        if i < waypoints.len() {
            let next = &waypoints[i];
            let segment_ok = match cur.action {
                ACTION_CUSTOM => nav.links.iter().any(|link| link.still_connects(cur, next)),
                ACTION_JUMP => check_jump_arc(&nav, params, cur.position, next.position),
                TRUSS => check_climb_step(&nav, params, cur.position, next.position),
                LEAVE_COLUMN | ENTER_COLUMN => {
                    // A snapped endpoint has center clearance but may be
                    // closer than AgentRadius to a wall. Test the center's
                    // walk to the first full-clearance point, not the hull.
                    let mut narrow = params.clone();
                    narrow.radius = 0.05;
                    check_walk_step(&nav, &narrow, cur.position, next.position)
                }
                _ => check_walk_step(&nav, params, cur.position, next.position),
            };
            if !segment_ok {
                if i >= start_index { first.get_or_insert(i + 1); }
                monitor::Block::record(&mut currently_blocked, i + 1);
            }
        }
    }

    Some((currently_blocked, first))
}

fn path_status_getter(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    _key: &str,
) -> mlua::Result<Option<Value>> {
    if !world::is_a(ctx, id, "Path") {
        return Ok(None);
    }
    let status = registry(lua)?
        .borrow()
        .paths
        .get(&(world_key(ctx), id.to_owned()))
        .map(|r| r.status)
        .unwrap_or(PathStatusKind::NoPath);
    Ok(Some(Value::UserData(enums::enum_item(
        lua,
        "PathStatus",
        status.as_str(),
    )?)))
}

fn path_signal_getter(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
) -> mlua::Result<Option<Value>> {
    if !world::is_a(ctx, id, "Path") {
        return Ok(None);
    }
    registry(lua)?.borrow_mut().monitor.requested = true;
    signals::signal(lua, ctx, id, key).map(Some)
}

fn navigation_project_method(
    lua: &Lua,
    ctx: &WorldRef,
    _: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let position = read_vec3(args.front().unwrap_or(&Value::Nil), "position")?;
    let params = super::client_0751::navigation_query_parameters(lua, ctx, args.get(1))?;
    let Some(position) = navigation_project(ctx, &params, position) else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };
    Ok(MultiValue::from_vec(vec![super::values::from_json(
        lua,
        &json!({"$vector3":position}),
    )?]))
}

fn navigation_find_path_method(
    lua: &Lua,
    ctx: &WorldRef,
    _: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let start = read_vec3(args.front().unwrap_or(&Value::Nil), "start")?;
    let finish = read_vec3(args.get(1).unwrap_or(&Value::Nil), "destination")?;
    let params = super::client_0751::navigation_query_parameters(lua, ctx, args.get(2))?;
    let (status, computed) = navigation_compute(ctx, &params, start, finish);
    let waypoints = lua.create_table_with_capacity(computed.len(), 0)?;
    for (index, waypoint) in computed.into_iter().enumerate() {
        let row = lua.create_table()?;
        row.set("position", super::values::from_json(lua, &json!({"$vector3":waypoint.position}))?)?;
        row.set("action", Value::UserData(enums::enum_item(lua, "PathWaypointAction", waypoint.action)?))?;
        row.set("label", waypoint.label)?;
        waypoints.set(index + 1, row)?;
    }
    let result = lua.create_table()?;
    result.set("status", Value::UserData(enums::enum_item(lua, "PathStatus", &status)?))?;
    result.set("waypoints", waypoints)?;
    Ok(MultiValue::from_vec(vec![Value::Table(result)]))
}

pub fn install(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    let _ = registry(lua)?;

    for (name, method) in [
        ("CreatePath", service_create_path as world::Method),
        ("FindPathAsync", service_find_path_async),
        ("ComputeRawPathAsync", service_compute_raw_path_async),
        ("ComputeSmoothPathAsync", service_compute_smooth_path_async),
    ] {
        world::register_method(ctx, "PathfindingService", name, method);
    }

    world::register_method(ctx, "NavigationService", "FindPathAsync", navigation_find_path_method);
    world::register_method(ctx, "NavigationService", "ProjectToNavMesh", navigation_project_method);
    world::register_method(ctx, "NavigationService", "SnapToNavMesh", navigation_project_method);

    for (name, method) in [
        ("ComputeAsync", path_compute_async as world::Method),
        ("GetWaypoints", path_get_waypoints),
        ("GetPointCoordinates", path_get_point_coordinates),
        ("CheckOcclusionAsync", path_check_occlusion_async),
    ] {
        world::register_method(ctx, "Path", name, method);
    }

    world::register_keyed_getter(ctx, "Status", path_status_getter);
    world::register_keyed_setter(ctx, "Status", |_, ctx, id, _, _| {
        if world::is_a(ctx, id, "Path") {
            return Err(err("Status is read-only"));
        }
        Ok(false)
    });

    for sig in ["Blocked", "Unblocked"] {
        world::register_keyed_getter(ctx, sig, path_signal_getter);
        world::register_keyed_setter(ctx, sig, |_, ctx, id, key, _| {
            if world::is_a(ctx, id, "Path") {
                return Err(err(format!("{key} is read-only")));
            }
            Ok(false)
        });
    }

    Ok(())
}
