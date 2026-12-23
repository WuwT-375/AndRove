//! Revalidate subscribed paths after simulation without retaining the world,
//! polling every NPC or cloning a route per frame.
use super::*;

const INTERVAL: f64 = 0.1;
const CHECKS_PER_FRAME: usize = 2;
// Receiver lookups are much cheaper than rebuilding navigation geometry.
// Still cap them separately when a whole crowd disconnects at once.
const CANDIDATES_PER_FRAME: usize = 64;
const MAX_SHARED_SCANS: usize = 8;
type PathKey = (usize, String);

/// Consecutive blocked samples. A wide wall is one blockage; a later
/// obstruction beyond a clear stretch must still produce its own event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Block {
    first: usize,
    last: usize,
}

impl Block {
    pub fn record(list: &mut Vec<Self>, index: usize) {
        if let Some(prev) = list.last_mut().filter(|b| index <= b.last + 1) {
            prev.last = index;
        } else {
            list.push(Self {
                first: index,
                last: index,
            });
        }
    }

    // Only the suffix starting at 'start' was checked. Retain the rest
    // verbatim, including the original index of a partially checked wall.
    fn update(old: &mut Vec<Self>, start: usize, now: Vec<Self>) -> (Vec<usize>, Vec<usize>) {
        let cut = old.partition_point(|r| r.first < start);
        // A blocked first sample continues the prefix even if the old
        // wall ended exactly one waypoint before the scan boundary.
        let joins_prefix = cut > 0 && old[cut - 1].last >= start - 1
            && now.first().is_some_and(|r| r.first == start);
        let suffix = &now[usize::from(joins_prefix)..];
        let mut cleared = Vec::new();
        let mut blocked = Vec::new();
        let mut index = cut;
        for current in suffix {
            while index < old.len() && old[index].first < current.first {
                cleared.push(old[index].first);
                index += 1;
            }
            if index < old.len() && old[index].first == current.first {
                index += 1;
            } else {
                blocked.push(current.first);
            }
        }
        cleared.extend(old[index..].iter().map(|r| r.first));
        if cut == 0 {
            *old = now;
        } else {
            old.truncate(cut);
            let prior = &mut old[cut - 1];
            prior.last = if joins_prefix { now[0].last } else { prior.last.min(start - 1) };
            old.extend_from_slice(suffix);
        }
        (blocked, cleared)
    }
}

#[test]
fn dropped_routes_do_not_delay_live_npcs_or_pin_the_queue() -> mlua::Result<()> {
    use crate::rust_host::scheduler;
    use std::time::{Duration,Instant};
    for destroy in [true,false] {
        let (lua, ctx, sched) = crate::rust_host::pathfinding_tests::setup();
        let tick = || -> mlua::Result<()> {
            refresh(&lua,&ctx,0.12)?;
            let report = scheduler::step(&lua,&sched,Instant::now(),Duration::from_millis(50));
            assert!(report.errors.is_empty(),"{:?}",report.errors);
            Ok(())
        };
        lua.load(r#"
            local t=workspace.Terrain
            t:FillBlock(CFrame.new(0,-2,0),Vector3.new(64,4,16),Enum.Material.Grass)
            paths,listeners,hits={},{},{}
            for i=1,40 do
                local p=game:GetService("PathfindingService"):CreatePath({AgentCanJump=false})
                p:ComputeAsync(Vector3.new(-24,1,0),Vector3.new(24,1,0))
                assert(p.Status==Enum.PathStatus.Success)
                listeners[i]=p.Blocked:Connect(function(k) hits[i]=k end)
                paths[i]=p
            end
            t:FillBlock(CFrame.new(0,-2,0),Vector3.new(16,4,16),Enum.Material.Air)
        "#).exec()?;
        tick()?;
        let reg=registry(&lua)?;
        let survivors=lua.create_table()?;
        for (_,id) in reg.borrow().monitor.pending.iter().rev().take(2) {
            survivors.set(id.trim_start_matches("__path_").parse::<usize>().unwrap(),true)?;
        }
        lua.globals().set("survivors",survivors)?;
        lua.globals().set("destroy",destroy)?;
        lua.load(r#"
            for i,p in paths do
                if survivors[i] then assert(not hits[i])
                elseif destroy then p:Destroy()
                else listeners[i]:Disconnect() end
            end
        "#).exec()?;
        tick()?;
        lua.load("for i in survivors do assert(hits[i], 'delayed NPC '..i) end").exec()?;
        let state=reg.borrow();
        assert!(state.monitor.pending.is_empty());
        assert!(state.monitor.scans.is_empty());
        assert!(state.monitor.pending.capacity()<=16);
        if destroy { assert!(state.paths.capacity()<=16); }
        drop(state);
        lua.load("for i in survivors do listeners[i]:Disconnect() end").exec()?;
        tick()?;
        assert_eq!(reg.borrow().monitor.storage_bytes(world_key(&ctx)),0);
    }
    Ok(())
}

#[test]
fn interleaved_routes_share_scans_without_mixing_material_costs() -> mlua::Result<()> {
    use crate::rust_host::scheduler;
    use std::time::{Duration,Instant};
    let (lua, ctx, sched) = crate::rust_host::pathfinding_tests::setup();
    let batch = || -> mlua::Result<usize> {
        for _ in 0..4 {
            refresh(&lua,&ctx,0.12)?;
            let report = scheduler::step(&lua,&sched,Instant::now(),Duration::from_millis(50));
            assert!(report.errors.is_empty(),"{:?}",report.errors);
        }
        let scans = registry(&lua)?.borrow().monitor.route_scans;
        Ok(scans)
    };
    lua.load(r#"
        local v=Vector3.new
        floor=Instance.new("Part",workspace)
        floor.Anchored=true
        floor.Size=v(80,1,24)
        floor.Position=v(0,-.5,0)
        strip=Instance.new("Part",workspace)
        strip.Anchored=true
        strip.Size=v(.06,1,40)
        strip.Position=v(.37,-.5,0)
        paths,events={},{}
        for i=1,8 do
            local p=game:GetService("PathfindingService"):CreatePath({
                AgentCanJump=false, WaypointSpacing=math.huge,
                Costs={Ice=i%2==0 and math.huge or 1}
            })
            p:ComputeAsync(v(-20,2,0),v(20,2,0))
            assert(#p:GetWaypoints()==2)
            p.Blocked:Connect(function(k) events[i]=k end)
            p.Unblocked:Connect(function(k) events[i]=-k end)
            paths[i]=p
        end
    "#).exec()?;
    assert_eq!(batch()?,2);
    lua.load("strip.Material=Enum.Material.Ice").exec()?;
    assert_eq!(batch()?,4);
    lua.load(r#"
        for i=1,8 do assert(events[i]==(i%2==0 and 2 or nil)) end
        strip.Material=Enum.Material.Plastic
    "#).exec()?;
    assert_eq!(batch()?,6);
    lua.load(r#"
        for i=1,8 do assert(events[i]==(i%2==0 and -2 or nil)) end
        events={}
        for i,p in ipairs(paths) do
            local z=i%4<2 and -6 or 6
            p:ComputeAsync(Vector3.new(-20,2,z),Vector3.new(20,2,z))
            assert(#p:GetWaypoints()==2)
        end
        local wall=Instance.new("Part",workspace)
        wall.Anchored=true
        wall.Size=Vector3.new(1,10,4)
        wall.Position=Vector3.new(0,5,6)
    "#).exec()?;
    assert_eq!(batch()?,10);
    lua.load("for i=1,8 do assert(events[i]==(i%4>=2 and 2 or nil),tostring(i)) end").exec()
}

#[test]
fn remote_terrain_edits_do_not_queue_unaffected_routes() -> mlua::Result<()> {
    use crate::rust_host::scheduler;
    use std::time::{Duration,Instant};
    let (lua, ctx, sched) = crate::rust_host::pathfinding_tests::setup();
    let tick = || -> mlua::Result<usize> {
        refresh(&lua,&ctx,0.12)?;
        let report = scheduler::step(&lua,&sched,Instant::now(),Duration::from_millis(50));
        assert!(report.errors.is_empty(),"{:?}",report.errors);
        let pending = registry(&lua)?.borrow().monitor.pending.len();
        Ok(pending)
    };
    lua.load(r#"
        t=workspace.Terrain
        t:FillBlock(CFrame.new(0,-2,0),Vector3.new(64,4,16),Enum.Material.Grass)
        routes={}
        hits,clears=0,0
        for i=1,6 do
            local p=game:GetService("PathfindingService"):CreatePath({AgentCanJump=false})
            p:ComputeAsync(Vector3.new(-24,1,0),Vector3.new(24,1,0))
            assert(p.Status==Enum.PathStatus.Success)
            p.Blocked:Connect(function() hits+=1 end)
            p.Unblocked:Connect(function() clears+=1 end)
            routes[i]=p
        end
    "#).exec()?;
    assert_eq!(tick()?,4);
    assert_eq!(tick()?,2);
    assert_eq!(tick()?,0);
    assert_eq!(registry(&lua)?.borrow().monitor.route_scans,1);
    lua.load("t:FillBlock(CFrame.new(512,2,0),Vector3.one*8,Enum.Material.Rock)").exec()?;
    assert_eq!(tick()?,0,"distant terrain queued NPCs");
    lua.load(r#"
        t:FillBlock(CFrame.new(-768,2,0),Vector3.one*8,Enum.Material.Rock)
        t:FillBlock(CFrame.new(768,2,0),Vector3.one*8,Enum.Material.Rock)
    "#).exec()?;
    assert_eq!(tick()?,0,"separate distant edits queued routes in the gap");
    assert_eq!(registry(&lua)?.borrow().monitor.route_scans,1);
    lua.load("t:FillBlock(CFrame.new(0,-2,0),Vector3.new(16,4,16),Enum.Material.Air)").exec()?;
    assert_eq!(tick()?,4);
    tick()?;
    tick()?;
    lua.load(r#"
        assert(hits==6,tostring(hits))
        t:FillBlock(CFrame.new(0,-2,0),Vector3.new(16,4,16),Enum.Material.Grass)
        t:FillBlock(CFrame.new(-512,2,0),Vector3.one*8,Enum.Material.Rock)
    "#).exec()?;
    assert_eq!(tick()?,4);
    tick()?;
    tick()?;
    assert_eq!(registry(&lua)?.borrow().monitor.route_scans,3);
    lua.load(r#"
        assert(clears==6 and hits==6)
        t:FillBlock(CFrame.new(0,-2,0),Vector3.new(16,4,16),Enum.Material.Air)
    "#).exec()?;
    assert_eq!(tick()?,4);
    lua.load(r#"
        assert(hits==8)
        t:FillBlock(CFrame.new(0,-2,0),Vector3.new(16,4,16),Enum.Material.Grass)
    "#).exec()?;
    assert_eq!(tick()?,2);
    assert_eq!(tick()?,0);
    assert_eq!(registry(&lua)?.borrow().monitor.route_scans,5);
    assert!(registry(&lua)?.borrow().monitor.scans.is_empty());
    for _ in 0..3 { tick()?; }
    lua.load("assert(clears==8 and hits==8)").exec()
}

#[test]
fn landing_cache_checks_the_support_band_below_the_feet() -> mlua::Result<()> {
    let (lua, ctx, _) = crate::rust_host::pathfinding_tests::setup();
    lua.load("t=workspace.Terrain").exec()?;
    let mut monitor = Monitor::default();
    monitor.sample(&ctx.borrow());
    monitor.remember_air(Bounds { low: [-1., 12.5, -1.], high: [1., 20., 1.] });
    monitor.remember_air(Bounds { low: [49., 12.5, -1.], high: [51., 20., 1.] });
    lua.load("t:FillBlock(CFrame.new(2,6,2),Vector3.one*4,Enum.Material.Rock)").exec()?;
    monitor.sample(&ctx.borrow());
    assert!(monitor.in_clear_air([0.,13.,0.]), "distant floor reset landing cache");
    lua.load(r#"
        t:FillBlock(CFrame.new(202,10,2),Vector3.one*4,Enum.Material.Rock)
        t:FillBlock(CFrame.new(2,10,2),Vector3.one*4,Enum.Material.Rock)
    "#).exec()?;
    monitor.sample(&ctx.borrow());
    assert!(!monitor.in_clear_air([0.,13.,0.]), "missed floor half a stud below feet");
    assert!(monitor.in_clear_air([50.,13.,0.]), "unrelated landing area lost");
    lua.load("Instance.new('Part',workspace).Anchored=true").exec()?;
    monitor.sample(&ctx.borrow());
    assert!(monitor.clear_air.is_empty());
    Ok(())
}

#[test]
fn path_monitor_ignores_rig_motion_but_tracks_links_and_reparenting() -> mlua::Result<()> {
    let (lua, ctx, _) = crate::rust_host::pathfinding_tests::setup();
    lua.load(r#"
        rig=Instance.new("Model",workspace)
        humanoid=Instance.new("Humanoid",rig)
        limb=Instance.new("Part",Instance.new("Folder",rig))
        socket=Instance.new("Attachment",limb)
        stop=Instance.new("Part",workspace)
        other=Instance.new("Attachment",stop)
    "#).exec()?;
    let mut monitor = Monitor::default();
    monitor.sample(&ctx.borrow());
    let initial = monitor.revision;
    lua.load("limb.Position=Vector3.xAxis*20; socket.Position=Vector3.yAxis").exec()?;
    monitor.sample(&ctx.borrow());
    assert_eq!(monitor.revision, initial);
    for i in 1..=12 {
        lua.load(format!("limb.Position=Vector3.xAxis*{i}")).exec()?;
        monitor.sample(&ctx.borrow());
    }
    assert_eq!(monitor.revision, initial);
    assert_eq!(monitor.rig_builds, 1);
    lua.load(r#"
        link=Instance.new("PathfindingLink",workspace)
        link.Attachment0=socket
        link.Attachment1=other
    "#).exec()?;
    monitor.sample(&ctx.borrow());
    let linked = monitor.revision;
    lua.load("limb.Position=Vector3.xAxis*30").exec()?;
    monitor.sample(&ctx.borrow());
    assert_eq!(monitor.revision, linked+1);
    lua.load("socket.Position=Vector3.yAxis*2").exec()?;
    monitor.sample(&ctx.borrow());
    assert_eq!(monitor.revision, linked+2);
    lua.load("stop.Position=Vector3.zAxis*10; link.Attachment0=other").exec()?;
    monitor.sample(&ctx.borrow());
    let detached = monitor.revision;
    assert!(detached > linked+2);
    lua.load("limb.Position=Vector3.xAxis*35").exec()?;
    monitor.sample(&ctx.borrow());
    assert_eq!(monitor.revision, detached);
    assert!(monitor.storage_bytes(monitor.world)>0);
    monitor.cursor = None;
    monitor.sample(&ctx.borrow());
    assert_eq!(monitor.storage_bytes(monitor.world),0);
    lua.load("link:Destroy(); limb.Parent=workspace").exec()?;
    monitor.sample(&ctx.borrow());
    let moved = monitor.revision;
    assert!(moved > detached);
    lua.load("limb.Position=Vector3.xAxis*40").exec()?;
    monitor.sample(&ctx.borrow());
    assert_eq!(monitor.revision, moved+1);
    Ok(())
}

#[test]
fn path_monitor_skips_ui_churn_but_not_obstacle_subtrees() -> mlua::Result<()> {
    let (lua, ctx, _) = crate::rust_host::pathfinding_tests::setup();
    let mut monitor = Monitor::default();
    monitor.sample(&ctx.borrow());
    let initial = monitor.revision;
    lua.load(r#"
        hud=Instance.new("ScreenGui",workspace)
        label=Instance.new("TextLabel",hud)
        label.Text="score"
    "#).exec()?;
    monitor.sample(&ctx.borrow());
    assert_eq!(monitor.revision,initial,"HUD creation");
    lua.load("label:Destroy(); hud.Parent=nil").exec()?;
    monitor.sample(&ctx.borrow());
    assert_eq!(monitor.revision,initial,"HUD removal");
    lua.load(r#"
        group=Instance.new("Folder",hud)
        wall=Instance.new("Part",group)
        wall.Anchored=true
    "#).exec()?;
    monitor.sample(&ctx.borrow());
    let detached = monitor.revision;
    lua.load("hud.Parent=workspace").exec()?;
    monitor.sample(&ctx.borrow());
    assert_eq!(monitor.revision,detached+1,"nested wall added");
    lua.load("hud.Parent=nil").exec()?;
    monitor.sample(&ctx.borrow());
    assert_eq!(monitor.revision,detached+2,"nested wall removed");
    lua.load("hud.Parent=workspace").exec()?;
    monitor.sample(&ctx.borrow());
    let active = monitor.revision;
    lua.load("Instance.new('TextLabel',hud); wall.Position=Vector3.xAxis*12").exec()?;
    monitor.sample(&ctx.borrow());
    assert_eq!(monitor.revision,active+1,"UI insertion masked a wall move");
    lua.load("group.Parent=nil").exec()?;
    monitor.sample(&ctx.borrow());
    let empty = monitor.revision;
    lua.load("hud.Parent=nil").exec()?;
    monitor.sample(&ctx.borrow());
    assert_eq!(monitor.revision,empty,"former obstacle container still marked dirty");
    Ok(())
}

#[test]
fn path_monitor_skips_recoloring_but_not_motion_or_collision_changes() {
    let (lua, ctx, _sched) = crate::rust_host::pathfinding_tests::setup();
    lua.load("wall=Instance.new('Part',workspace); wall.Anchored=true").exec().unwrap();
    let mut monitor = Monitor::default();
    monitor.sample(&ctx.borrow());
    let initial = monitor.revision;
    lua.load("wall.Color=Color3.new(1,0,0); wall.Transparency=0.5").exec().unwrap();
    monitor.sample(&ctx.borrow());
    assert_eq!(monitor.revision, initial);
    lua.load("wall.Position=Vector3.new(12,0,0); wall.Transparency=0").exec().unwrap();
    monitor.sample(&ctx.borrow());
    assert_eq!(monitor.revision, initial + 1);
    lua.load("wall.CanCollide=false").exec().unwrap();
    monitor.sample(&ctx.borrow());
    assert_eq!(monitor.revision, initial + 2);
}

#[test]
fn partial_scans_match_whole_route_changes_across_splits_and_merges() {
    // Exhaust all six-waypoint routes and scan boundaries. The prefix
    // stays unchanged, so a full rescan must give the same event indices.
    let runs = |mask: u32| {
        let mut blocks = Vec::new();
        for i in 0..6 {
            if mask & (1 << i) != 0 { Block::record(&mut blocks, i + 1); }
        }
        blocks
    };
    let starts = |mask: u32| mask & !(mask << 1);
    let indices = |mask: u32| (1..=6).filter(|i| mask & (1 << (i - 1)) != 0).collect::<Vec<usize>>();
    for start in 1..=6 {
        let prefix = (1 << (start - 1)) - 1;
        for before in 0..64 {
            for suffix in (0..64).step_by(1 << (start - 1)) {
                let after = (before & prefix) | suffix;
                let mut actual = runs(before);
                let (hits, clears) = Block::update(&mut actual, start, runs(suffix));
                assert_eq!(actual, runs(after));
                assert_eq!(hits, indices(starts(after) & !starts(before)));
                assert_eq!(clears, indices(starts(before) & !starts(after)));
            }
        }
    }
}

#[derive(Default)]
pub(in crate::rust_host) struct Monitor {
    pub requested: bool,
    elapsed: f64,
    world: usize,
    cursor: Option<world::SyncCursor>,
    header: Option<world::HeaderMark>,
    revision: u64,
    last_terrain_edit: Option<Bounds>,
    // Only allocate for multiple regions. The physics journal bounds
    // the number of regional entries retained in one sample.
    other_terrain_edits: Vec<Bounds>,
    clear_air: std::collections::VecDeque<Bounds>,
    rigs: Option<Box<RigFilter>>,
    #[cfg(test)]
    rig_builds: usize,
    #[cfg(test)]
    route_scans: usize,
    pending: std::collections::VecDeque<PathKey>,
    batch_checks: usize,
    scan_epoch: u64,
    scans: std::collections::VecDeque<PathKey>,
}

// Character geometry is absent from NavWorld, but a link may still
// reference a socket on a limb. Track the whole endpoint ancestry so
// movement of an intermediate attachment also invalidates the route.
#[derive(Default)]
pub(super) struct RigFilter {
    roots: HashSet<String>,
    ancestry: HashMap<String,bool>,
    endpoints: HashSet<String>,
}

impl RigFilter {
    fn trim(cache: &mut Option<Box<Self>>, prior_entries: Option<usize>) {
        if cache.as_ref().is_some_and(|rigs| prior_entries != Some(rigs.ancestry.len())
            && rigs.storage_bytes() > 64 * 1024)
        {
            *cache = None;
        }
    }

    pub(super) fn storage_bytes(&self) -> usize {
        use std::mem::size_of;
        size_of::<Self>()
            + (self.roots.capacity()+self.endpoints.capacity()) * size_of::<String>()
            + self.ancestry.capacity() * size_of::<(String,bool)>()
            + self.roots.iter().chain(&self.endpoints).chain(self.ancestry.keys())
                .map(String::capacity).sum::<usize>()
    }

    fn new(world: &World) -> Self {
        if world.nodes.class_count(&["Humanoid"]) == 0 { return Self::default(); }
        let Some(workspace) = world.services.get("Workspace")
            .filter(|id| world.nodes.is_live(id)).cloned()
            .or_else(|| world.nodes.first_live_id_of_class("Workspace"))
        else { return Self::default() };
        let mut filter = Self { roots: character_roots(world,&workspace), ..Self::default() };
        if filter.roots.is_empty() { return filter; }
        for link in world.nodes.class_ids_unordered(&["PathfindingLink", "NavigationLink"]) {
            if !world.nodes.is_live(&link) { continue; }
            let Some(class) = world.nodes.class_name(&link) else { continue };
            let keys = if class == "NavigationLink" { ["StartAttachment","EndAttachment"] }
                else { ["Attachment0","Attachment1"] };
            for key in keys {
                let Some(mut id) = read_prop_non_materializing(world,&link,class,key)
                    .and_then(|v| world::ref_id(&v)) else { continue };
                // Already tracked ancestors terminate both shared paths and cycles.
                while id != workspace && !filter.endpoints.contains(&id) {
                    let parent = world.nodes.live_parent(&id);
                    filter.endpoints.insert(id);
                    let Some(next) = parent else { break };
                    id = next;
                }
            }
        }
        filter
    }

    fn ignores(&mut self, world: &World, id: &str) -> bool {
        !self.roots.is_empty() && !self.endpoints.contains(id)
            && under_any(world,id,&self.roots,&mut self.ancestry)
    }
}

// Searches have a separate checkpoint: checking a query must not consume
// changes that still need to fire Blocked on already computed paths.
pub(super) fn only_character_changes(
    world: &World, cursor: world::SyncCursor, header: world::HeaderMark,
    state: &mut PathRegistryState,
) -> bool {
    let nodes = &world.nodes;
    if header != nodes.header_mark() && Monitor::hierarchy_changed(world, header) {
        return false;
    }
    let prior_entries = state.query_rigs.as_ref().map(|rigs| rigs.ancestry.len());
    let mut safe = true;
    let known = nodes.physics_changes_since(cursor, |id, region| {
        if !safe { return; }
        safe = region.is_none() && match nodes.class_name(id) {
            Some("Path") => true,
            None | Some("Terrain") => false,
            Some(class) => (world::class_is_a_pub(class, "BasePart")
                || world::class_is_a_pub(class, "Attachment"))
                && {
                    #[cfg(test)]
                    if state.query_rigs.is_none() { state.query_rig_builds += 1; }
                    state.query_rigs.get_or_insert_with(|| Box::new(RigFilter::new(world)))
                        .ignores(world, id)
                },
        };
    });
    RigFilter::trim(&mut state.query_rigs, prior_entries);
    known && safe
}

impl Monitor {
    pub(super) fn in_clear_air(&self, position: [f64; 3]) -> bool {
        self.clear_air.iter().rev().any(|area| {
            (0..3).all(|i| position[i] >= area.low[i] && position[i] <= area.high[i])
        })
    }

    pub(super) fn remember_air(&mut self, area: Bounds) {
        // Shared across followers, independent of the crowd size.
        if self.clear_air.len() == 8 { self.clear_air.pop_front(); }
        self.clear_air.push_back(area);
    }

    fn terrain_misses(&self, region: Bounds) -> bool {
        self.last_terrain_edit.is_some_and(|first| !region.overlaps(&first))
            && !self.other_terrain_edits.iter().any(|edit| region.overlaps(edit))
    }

    pub(crate) fn unaffected(&self, checked: u64, params: &AgentParameters,
        start: [f64; 3], finish: [f64; 3]) -> bool {
        // All followers share the sample, including later callers for whom
        // sample() has no new edits. Missing a revision requires a recheck.
        if checked.checked_add(1) != Some(self.revision) { return false; }
        if self.last_terrain_edit.is_none() { return false; }
        let bounds = search_bounds(start, finish);
        self.terrain_misses(bounds.with_snap_margin(params, start, finish).navigation_region(params))
    }

    pub(crate) fn navigation_revision(&mut self, ctx: &WorldRef) -> u64 {
        let owner = world_key(ctx);
        if self.world != owner {
            self.world = owner;
            self.header = None;
            self.rigs = None;
        }
        self.sample(&ctx.borrow());
        self.revision
    }

    // A container move only journals the container. Inspect its descendants
    // before dismissing a cosmetic edit. Fall back to rechecking routes on
    // large changes, missing records, or an expired header journal.
    fn hierarchy_changed(world: &World, mark: world::HeaderMark) -> bool {
        let nodes = &world.nodes;
        let relevant = |id: &str| nodes.class_name(id).is_none_or(|class| {
            matches!(class, "Workspace" | "WorldModel" | "Terrain" | "Humanoid"
                | "PathfindingLink" | "NavigationLink" | "PathfindingModifier" | "NavigationModifier")
                || world::class_is_a_pub(class,"BasePart")
                || world::class_is_a_pub(class,"Attachment")
        });
        let mut remaining = 256;
        nodes.header_changes_since(mark, |id| {
            if remaining == 0 || relevant(id) { return true; }
            remaining -= 1;
            let Some(children) = world::indexed_subtree(world,id,remaining) else { return true };
            if children.len() > remaining { return true; }
            remaining -= children.len();
            children.iter().any(|child| relevant(child))
        }) != Some(false)
    }

    pub(super) fn storage_bytes(&self, owner: usize) -> usize {
        if self.world != owner { return 0; }
        self.rigs.as_ref().map_or(0, |rigs| rigs.storage_bytes())
            + self.other_terrain_edits.capacity() * std::mem::size_of::<Bounds>()
            + self.clear_air.capacity() * std::mem::size_of::<Bounds>()
            + self.pending.capacity() * std::mem::size_of::<PathKey>()
            + self.pending.iter().map(|(_,id)| id.capacity()).sum::<usize>()
            + self.scans.capacity() * std::mem::size_of::<PathKey>()
            + self.scans.iter().map(|(_,id)| id.capacity()).sum::<usize>()
    }

    // Consult the shared, non-consuming world change log. A hierarchy edit
    // can move a whole model; a dropped history must also force a new scan.
    fn sample(&mut self, world: &World) {
        // A no-op sample must preserve the last revision for followers
        // sharing this monitor. Reset the extra regions on the first edit.
        let mut edits: Option<Bounds> = None;
        let nodes = &world.nodes;
        let header = nodes.header_mark();
        let mut dirty = self.header.is_none_or(|mark| mark != header && Self::hierarchy_changed(world,mark));
        let mut reset_rigs = dirty;
        let prior_entries = self.rigs.as_ref().map(|rigs| rigs.ancestry.len());
        if !dirty {
            let known = self.cursor.is_some_and(|cursor| {
                nodes.physics_changes_since(cursor, |id, region| {
                    // A link retarget can follow an unrelated obstacle edit
                    // in the same batch. Never retain stale endpoint ancestry.
                    if dirty && (reset_rigs || self.rigs.is_none()) { return; }
                    let class = nodes.class_name(id);
                    if matches!(class, Some("PathfindingLink" | "NavigationLink")) {
                        reset_rigs = true;
                    }
                    if dirty {
                        return;
                    }
                    if let Some([lo,hi]) = region {
                        let scale = super::super::geometry::terrain_voxels::CELL_SIZE;
                        let bounds = Bounds {
                            low: lo.map(|v| f64::from(v)*scale),
                            high: hi.map(|v| (f64::from(v)+1.)*scale),
                        };
                        if edits.is_none() {
                            self.other_terrain_edits.clear();
                            edits = Some(bounds);
                        } else {
                            self.other_terrain_edits.push(bounds);
                        }
                        return;
                    }
                    dirty = match class {
                        None
                        | Some("Terrain" | "PathfindingLink" | "NavigationLink" | "PathfindingModifier" | "NavigationModifier" | "Model") => {
                            true
                        }
                        Some(class) => {
                            (world::class_is_a_pub(class, "BasePart")
                                || world::class_is_a_pub(class, "Attachment"))
                                && !self.rigs.get_or_insert_with(|| {
                                    #[cfg(test)]
                                    { self.rig_builds += 1; }
                                    Box::new(RigFilter::new(world))
                                }).ignores(world,id)
                        }
                    };
                })
            });
            dirty |= !known;
            reset_rigs |= !known;
        }
        // Retain only small filters. Count strings only when the cache grew.
        if reset_rigs {
            self.rigs = None;
        } else {
            RigFilter::trim(&mut self.rigs, prior_entries);
        }
        if dirty || edits.is_some() {
            if dirty || self.other_terrain_edits.is_empty() {
                self.other_terrain_edits = Vec::new();
            }
            self.last_terrain_edit = if dirty { None } else { edits };
            // The cache describes foot positions. A new floor just below
            // those positions can support the agent without entering it.
            let mut air = std::mem::take(&mut self.clear_air);
            air.retain(|area| {
                let mut probe = *area;
                for axis in [0, 2] {
                    probe.low[axis] -= 1e-4;
                    probe.high[axis] += 1e-4;
                }
                probe.low[1] -= MAX_STEP_UP + 1e-4;
                probe.high[1] += 0.08 + 1e-4;
                self.terrain_misses(probe)
            });
            self.clear_air = air;
            self.revision = self.revision.wrapping_add(1).max(1);
        }
        self.header = Some(header);
        self.cursor = Some(nodes.sync_cursor());
    }
}

pub(in crate::rust_host) fn refresh(lua: &Lua, ctx: &WorldRef, elapsed: f64) -> mlua::Result<()> {
    let Some(reg) = lua.app_data_ref::<PathRegistry>().map(|r| r.clone()) else {
        return Ok(());
    };
    let owner = world_key(ctx);
    {
        let mut state = reg.borrow_mut();
        let PathRegistryState { paths, monitor, .. } = &mut *state;
        if !monitor.requested || paths.is_empty() {
            return Ok(());
        }
        if monitor.world != owner {
            *monitor = Monitor {
                requested: true,
                world: owner,
                ..Monitor::default()
            };
        }
        monitor.elapsed += elapsed;
        if monitor.pending.is_empty() {
            if monitor.elapsed + 1e-8 < INTERVAL {
                return Ok(());
            }
            monitor.elapsed = 0.;
            let ids = signals::observed_ids(lua, ctx, &["Blocked", "Unblocked"]);
            if ids.is_empty() {
                monitor.cursor = None;
                monitor.other_terrain_edits = Vec::new();
                monitor.last_terrain_edit = None;
                monitor.rigs = None;
                monitor.pending = Default::default();
                monitor.scans = Default::default();
                return Ok(());
            }
            let world = ctx.borrow();
            let previous = monitor.revision;
            monitor.sample(&world);
            for (key, record) in paths.iter_mut() {
                if key.0 == owner
                    && record.status == PathStatusKind::Success
                    && record.checked != monitor.revision
                    && world.nodes.is_live(&key.1)
                    && ids.values().any(|set| set.contains(&key.1))
                {
                    // Only a fully checked route can inherit the previous
                    // revision. New and resubscribed routes may have missed
                    // older changes outside the current edit region.
                    if monitor.last_terrain_edit.is_some() && previous != 0
                        && record.checked == previous && !record.waypoints.is_empty()
                    {
                        let bounds = occlusion_bounds(&record.params, &record.waypoints);
                        if monitor.terrain_misses(bounds.navigation_region(&record.params)) {
                            record.checked = monitor.revision;
                            continue;
                        }
                    }
                    monitor.pending.push_back(key.clone());
                }
            }
            monitor.pending.make_contiguous().sort_unstable();
            monitor.batch_checks = 0;
        }
    }
    // Finish each batch before starting another. Busy scenes cannot starve
    // paths at the tail of the queue, nor trigger unbounded work in one frame.
    let mut checked = 0;
    for _ in 0..CANDIDATES_PER_FRAME {
        let Some(key) = reg.borrow_mut().monitor.pending.pop_front() else {
            break;
        };
        if !ctx.borrow().nodes.is_live(&key.1)
            || !reg.borrow().paths.get(&key).is_some_and(|p| p.status == PathStatusKind::Success)
            || !(signals::has_receivers(lua, ctx, &key.1, "Blocked")?
                || signals::has_receivers(lua, ctx, &key.1, "Unblocked")?)
        {
            continue;
        }
        check_route(lua, ctx, &key, 1, true)?;
        checked += 1;
        if checked == CHECKS_PER_FRAME { break; }
    }
    let mut state = reg.borrow_mut();
    let monitor = &mut state.monitor;
    monitor.batch_checks += checked;
    if monitor.pending.is_empty() {
        monitor.scans.clear();
        // Keep capacity for a busy crowd, release it after mass departures.
        if monitor.pending.capacity() > (monitor.batch_checks * 4).max(16) {
            monitor.pending.shrink_to(monitor.batch_checks.max(16));
        }
    }
    Ok(())
}

pub(super) fn check(lua: &Lua, ctx: &WorldRef, key: &PathKey, start: usize) -> mlua::Result<i64> {
    check_route(lua, ctx, key, start, false)
}

fn check_route(lua: &Lua, ctx: &WorldRef, key: &PathKey, start: usize, batch: bool) -> mlua::Result<i64> {
    let reg = registry(lua)?;
    let (first, blocked, cleared) = {
        let mut state = reg.borrow_mut();
        let PathRegistryState { paths, monitor, .. } = &mut *state;
        let revision = monitor.revision;
        // Explicit scans can update only a suffix of the source route.
        // Never reuse their result as a full batch observation.
        if !batch { monitor.scans.retain(|previous| previous != key); }
        let Some(record) = paths.get(key) else {
            return Err(err("Path state is unavailable"));
        };
        if record.status != PathStatusKind::Success {
            return Ok(-1);
        }
        if start > record.waypoints.len() {
            return Err(err("startIndex exceeds the number of waypoints"));
        }
        // Keep only IDs, not second copies of potentially long routes.
        // World writes between frames (including signal callbacks) invalidate
        // reuse even before the next scheduled monitor sample.
        let epoch = ctx.borrow().nodes.nonvisual_epoch();
        if monitor.scan_epoch != epoch {
            monitor.scans.clear();
            monitor.scan_epoch = epoch;
        }
        let shared = if batch {
            monitor.scans.iter().rev().find_map(|previous| {
                let prior = paths.get(previous)?;
                (prior.checked == revision && prior.status == PathStatusKind::Success
                    && (Rc::ptr_eq(&prior.params,&record.params) || prior.params == record.params)
                    && (Rc::ptr_eq(&prior.waypoints,&record.waypoints) || prior.waypoints == record.waypoints))
                    .then(|| prior.occluded.clone())
            })
        } else { None };
        let shared_result = shared.is_some();
        // A segment and its destination share an event index. Before
        // clearing a previously blocked boundary, verify the incoming
        // segment too, but don't report it as part of the suffix query.
        let check_incoming = start > 1 && record.occluded.iter()
            .any(|block| block.first <= start && start <= block.last);
        let Some((now, first)) = shared.map(|blocks| {
            let first = blocks.first().map(|block| block.first);
            (blocks, first)
        }).or_else(|| {
            #[cfg(test)]
            { monitor.route_scans += 1; }
            blocked_indices(ctx, &record.params, &record.waypoints, start, check_incoming)
        }) else {
            return Ok(-1);
        };
        let record = paths.get_mut(key).unwrap();
        if batch && !monitor.pending.is_empty() && !shared_result {
            if monitor.scans.len() == MAX_SHARED_SCANS { monitor.scans.pop_front(); }
            monitor.scans.push_back(key.clone());
        }
        if start == 1 {
            record.checked = revision;
        }
        let (blocked, cleared) = Block::update(&mut record.occluded, start, now);
        (first, blocked, cleared)
    };
    for (name, i) in cleared
        .into_iter()
        .map(|i| ("Unblocked", i))
        .chain(blocked.into_iter().map(|i| ("Blocked", i)))
    {
        signals::fire(
            lua,
            ctx,
            &key.1,
            name,
            MultiValue::from_vec(vec![Value::Integer(i as i64)]),
        )?;
    }
    Ok(first.map_or(-1, |i| i as i64))
}
