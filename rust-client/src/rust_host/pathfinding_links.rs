//! A link contributes two off-grid stops and one or two directed Custom edges.
//! Only the crossing bypasses walking physics. Both stops must have a local
//! floor, and the agent still has to walk onto and off of them.
use super::super::movement;
use super::*;

// Each crossing requires two stop nodes. Do not reserve their storage
// up front: the graph grows only with the distinct crossings in range.
const MAX_LINKS: usize = MAX_EXPANDED_NODES / 2;
const MAX_EXACT_RIDES: usize = 1024;
const _: () = assert!(MAX_LINKS <= i16::MAX as usize);
const STOP_LAYER: u16 = u16::MAX;

#[derive(Clone)]
pub(super) struct Stop {
    pub pos: [f64; 3],
    pub cost: f64,
    pub label: String,
}

pub(super) struct Link {
    stops: [Stop; 2],
    pub label: String,
    cost: f32,
    both: bool,
}

pub(super) fn project<'w>(
    nav: &NavWorld,
    ctx: &WorldRef,
    world: &'w World,
    workspace: &str,
    membership: &mut HashMap<&'w str, bool>,
    mut ids: Vec<&str>,
    params: &AgentParameters,
    bounds: Bounds,
    route: Option<&[ComputedWaypoint]>,
) -> Vec<Link> {
    if ids.is_empty() {
        return Vec::new();
    }
    // The backing node table has no stable iteration order. Break ties
    // between equivalent links consistently across runs.
    if route.is_none() { ids.sort_unstable(); }
    // Store references, not waypoint copies. A matching link can satisfy
    // repeated trips and a two-way link can satisfy both directions.
    let mut pending: Vec<_> = route.unwrap_or_default().windows(2)
        .filter(|pair| pair[0].action == ACTION_CUSTOM).collect();
    let mut result: Vec<Link> = Vec::new();
    // Index the retained links instead of copying positions and labels.
    // Keep the first slot for each crossing and break equal fares by ID.
    let mut by_crossing = Vec::<u16>::new();
    // Shared endpoints have the same pose, support and clearance throughout
    // this build. Bound scratch space even if every link names a new stop.
    let cache_stops = ids.len() >= 8;
    let mut stops = HashMap::<String, Option<Stop>>::new();
    for id in ids {
        let prop = |key| world::get_property_from_world(world, id, key).ok();
        let label = route.map(|_| bounded_label(prop("Label")));
        if label.as_ref().is_some_and(|name|
            !pending.iter().any(|p| p[0].label == name.as_bytes())
        ) { continue; }
        let mut anchor = |key| {
            let att = world::ref_id(&prop(key)?)?;
            if cache_stops {
                if let Some(hit) = stops.get(&att) { return hit.clone(); }
            }
            let stop = (|| {
                if !in_workspace_root(world, &att, workspace, membership)
                    || !world::is_a(ctx, &att, "Attachment")
                {
                    return None;
                }
                let p = movement::attachment_world_position(ctx, &att).ok()?;
                if !(0..3).all(|i| p[i] >= bounds.low[i] && p[i] <= bounds.high[i]) {
                    return None;
                }
                project_stop(nav, params, p)
            })();
            if cache_stops && stops.len() < 256 { stops.insert(att, stop.clone()); }
            stop
        };
        let modern = world.nodes.class_name(id) == Some("NavigationLink");
        if modern {
            let kind = prop("TraversalType");
            let kind = kind.as_ref().and_then(Json::as_str).unwrap_or("Jump");
            if params.traversal_types.as_ref().is_some_and(|set| !set.contains(kind))
                || (kind == "Jump" && !params.can_jump) || (kind == "Climb" && !params.can_climb)
            { continue; }
        }
        let label = label.unwrap_or_else(|| bounded_label(prop("Label")));
        let cost = resolve_cost(&params.costs, &label, None) as f32;
        if !cost.is_finite() {
            continue;
        }
        // Only usable crossings consume graph slots. Project one pair at
        // a time so rejected markers never accumulate in a staging list.
        let Some(first) = anchor(if modern { "StartAttachment" } else { "Attachment0" }) else { continue };
        let Some(last) = anchor(if modern { "EndAttachment" } else { "Attachment1" }) else { continue };
        if coincident(first.pos, last.pos) { continue; }
        let both = prop(if modern { "Bidirectional" } else { "IsBidirectional" })
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let crossing = Link {
            stops: [first, last],
            label,
            cost,
            both,
        };
        if route.is_some() {
            let before = pending.len();
            pending.retain(|pair| !crossing.still_connects(&pair[0], &pair[1]));
            if pending.len() < before { result.push(crossing); }
            if pending.is_empty() { break; }
            continue;
        }
        match by_crossing.binary_search_by(|&index|
            result[index as usize].compare_crossing(&crossing)
        ) {
            Ok(slot) => {
                // Identical stops and directions have identical approaches
                // and transfers. Only the agent-specific fare can improve
                // a search. Keep checking fares even when the graph is full.
                let chosen = &mut result[by_crossing[slot] as usize];
                if crossing.cost < chosen.cost {
                    chosen.cost = crossing.cost;
                    chosen.label = crossing.label;
                }
            }
            Err(slot) if result.len() < MAX_LINKS => {
                by_crossing.insert(slot, result.len() as u16);
                result.push(crossing);
            }
            Err(_) => {}
        }
    }
    result
}

fn project_stop(nav: &NavWorld, params: &AgentParameters, [x,y,z]: [f64;3]) -> Option<Stop> {
    // Markers may sit above or inside a deck, but must not snap sideways across water.
    let (floor, _, _) = nav.supporting_storey(
        [x, y, z], params.height.clamp(4.0, 12.0), STEP_CLIMB, params,
    )?;
    let (cost, label) = nav.evaluate_standing(x, floor, z, params)?;
    Some(Stop { pos: [x, floor, z], cost, label })
}

pub(super) fn coincident(a: [f64; 3], b: [f64; 3]) -> bool {
    (0..3).all(|i| (a[i] - b[i]).abs() < 1e-4)
}

impl Link {
    fn compare_crossing(&self, other: &Self) -> std::cmp::Ordering {
        // Projection provides finite coordinates. Only a two-way ride
        // can reverse its stops without changing which trips are allowed.
        // Existing paths check their original label separately in still_connects.
        let key = |link: &Self| {
            let [a, b] = link.stops.each_ref().map(|stop| stop.pos);
            if link.both && a > b { [b, a] } else { [a, b] }
        };
        self.both.cmp(&other.both)
            .then_with(|| key(self).partial_cmp(&key(other)).expect("finite link stops"))
    }

    // Project each ride onto the straight walk. If every ride costs
    // strictly more than its forward progress, transfers cannot help:
    // projected progress sums to the start-to-goal distance.
    pub(super) fn costs_more_than_progress(&self, direction: [f64; 2], walk_rate: f64) -> bool {
        let [a, b] = self.stops.each_ref().map(|stop| stop.pos);
        let along = (b[0]-a[0])*direction[0] + (b[2]-a[2])*direction[1];
        let progress = if self.both { along.abs() } else { along };
        let fare = f64::from(distance(a,b) * self.cost);
        let walking = progress * walk_rate;
        fare > walking + 1e-6 * fare.max(walking.abs()).max(1.)
    }

    pub fn still_connects(&self, src: &ComputedWaypoint, dst: &ComputedWaypoint) -> bool {
        let connects = |i: usize| {
            coincident(src.position, self.stops[i].pos)
                && coincident(dst.position, self.stops[1 - i].pos)
        };
        self.label.as_bytes() == src.label && (connects(0) || self.both && connects(1))
    }
}

/// Grid-independent keys reserve one layer outside the normal floor layers
/// and the synthetic goal. Each end knows its link, even when different links
/// occupy the exact same position or have different costs.
fn key(idx: usize, end: usize) -> NodeKey {
    NodeKey {
        gx: idx as i16,
        gz: end as i16,
        layer: STOP_LAYER,
    }
}

pub(super) fn stop(links: &[Link], key: NodeKey) -> Option<(&Stop, &str)> {
    if key.layer != STOP_LAYER {
        return None;
    }
    let link = &links[key.gx as usize];
    Some((&link.stops[key.gz as usize], &link.label))
}

/// A straight-line estimate for A* that still allows cheap rides and transfers.
/// Multiplying the whole map by the cheapest fare would turn a long walk
/// into a blind flood even when the only shuttle goes away from the goal.
pub(super) struct Estimate {
    finish: [f64; 3],
    walk: f32,
    full_price_tail: f32,
    discount_entries: Option<Bounds>,
    gaps: [PaidAxis; 2],
    rides: Vec<Ride>,
}

// Collapse each discounted interval to zero length. The remaining X/Z
// distance cannot exceed the full-price travel: discounted edges move
// nowhere in this coordinate system, and other edges only get shorter.
#[derive(Default)]
struct PaidAxis {
    spans: Vec<(f64, f64)>,
    goal: f64,
}

impl PaidAxis {
    fn prepare(&mut self, goal: f64) {
        self.spans.sort_unstable_by(|a,b| a.0.total_cmp(&b.0));
        self.spans.dedup_by(|next, prior| {
            if next.0 > prior.1 { return false; }
            prior.1 = prior.1.max(next.1);
            true
        });
        // Store each interval's collapsed position and original end.
        let mut removed = 0.;
        for (low, high) in &mut self.spans {
            *low -= removed;
            removed = *high - *low;
        }
        self.goal = self.project(goal);
    }

    fn project(&self, p: f64) -> f64 {
        let index = self.spans.partition_point(|&(_, end)| end < p);
        let mapped = if index == 0 { p } else {
            let (flat, end) = self.spans[index - 1];
            flat + (p - end)
        };
        self.spans.get(index).map_or(mapped, |&(flat, _)| mapped.min(flat))
    }
}

struct Ride {
    from: [f64; 3],
    to: [f64; 3],
    fare: f32,
    remaining: f32,
    settled: bool,
}

impl Estimate {
    pub fn new(nav: &NavWorld, finish: [f64; 3], radius: f64) -> Self {
        let mut result = Self {
            finish,
            walk: 1.,
            full_price_tail: 0.,
            discount_entries: None,
            gaps: Default::default(),
            rides: Vec::new(),
        };
        // Discounted walking can beat a direct route even without links.
        // A unit estimate would let A* close the goal before finding it.
        // Use costs of actual surfaces, not the names of unused cost entries.
        // Overlapping modifier zones can multiply the cost of a floor.
        // After the final discounted landing every edge costs at least its
        // length. Bound that tail by the closest possible landing to the
        // goal. Ignore height so surfaces on other storeys remain eligible.
        let mut tail = f64::INFINITY;
        let mut entries = Bounds { low: [f64::INFINITY; 3], high: [f64::NEG_INFINITY; 3] };
        // The destination sets an edge's rate. Allow entry from one full
        // jump (14 studs) or diagonal drop (6 cells of at most 2 studs).
        let reach = 14_f64.max(6. * radius.clamp(1., 2.) * std::f64::consts::SQRT_2);
        let mut extend = |bounds: Bounds, pad: f64| {
            for i in [0, 2] {
                entries.low[i] = entries.low[i].min(bounds.low[i] - pad);
                entries.high[i] = entries.high[i].max(bounds.high[i] + pad);
            }
        };
        let mut include = |bounds: Bounds, pad: f64| {
            extend(bounds, pad + reach);
            for (axis, i) in result.gaps.iter_mut().zip([0, 2]) {
                axis.spans.push((bounds.low[i] - pad - reach, bounds.high[i] + pad + reach));
            }
            let gap = |i: usize| (bounds.low[i] - finish[i])
                .max(finish[i] - bounds.high[i]).max(0.);
            tail = tail.min((gap(0).hypot(gap(2)) - pad).max(0.));
        };
        let mut walk = 1_f64;
        for solid in &nav.solids {
            if solid.cost_mult < 1. {
                walk = walk.min(solid.cost_mult);
                include(solid.bounds, 0.01);
            }
        }
        for zone in &nav.zones {
            if zone.cost_mult < 1. {
                walk *= zone.cost_mult;
                include(zone.bounds, zone_radius(radius, zone.clearance_scale));
            }
        }
        let walk = walk as f32;
        result.walk = walk;
        if walk < 1. {
            // Even a fare above the cheapest floor can shorten this tail.
            for link in nav.links.iter().filter(|l| l.cost < 1.) {
                let pickup = link.stops[0].pos;
                let arrival = link.stops[1].pos;
                for (axis, i) in result.gaps.iter_mut().zip([0, 2]) {
                    axis.spans.push((pickup[i].min(arrival[i]), pickup[i].max(arrival[i])));
                }
                extend(Bounds { low: pickup, high: pickup }, 0.);
                tail = tail.min(f64::from(distance(link.stops[1].pos, finish)));
                if link.both {
                    let pickup = link.stops[1].pos;
                    extend(Bounds { low: pickup, high: pickup }, 0.);
                    tail = tail.min(f64::from(distance(link.stops[0].pos, finish)));
                }
            }
            result.full_price_tail = tail as f32;
            result.discount_entries = Some(entries);
            for (axis, i) in result.gaps.iter_mut().zip([0, 2]) {
                axis.prepare(finish[i]);
            }
        }
        // Reverse Dijkstra below compares every pair of discounted rides.
        // On large networks use the cheapest possible distance rate as a
        // lower bound instead. The graph still charges each actual fare.
        if nav.links.len() > MAX_EXACT_RIDES / 2 {
            let mut count = 0;
            let mut cheapest = walk;
            for link in nav.links.iter().filter(|l| l.cost < walk) {
                count += 1 + usize::from(link.both);
                cheapest = cheapest.min(link.cost);
            }
            if count > MAX_EXACT_RIDES {
                result.walk = cheapest;
                return result;
            }
        }
        let rides = &mut result.rides;
        for link in &nav.links {
            if link.cost >= walk {
                continue;
            }
            let a = link.stops[0].pos;
            let b = link.stops[1].pos;
            let fare = distance(a, b) * link.cost;
            let mut add = |from, to| {
                rides.push(Ride {
                    from,
                    to,
                    fare,
                    remaining: fare + walk * distance(to, finish),
                    settled: false,
                })
            };
            add(a, b);
            if link.both {
                add(b, a);
            }
        }
        // Reverse Dijkstra on just the discounted rides. Between two rides
        // assume unobstructed walking, so estimates never price in a detour.
        while let Some(i) = (0..rides.len())
            .filter(|&i| !rides[i].settled)
            .min_by(|&a, &b| rides[a].remaining.total_cmp(&rides[b].remaining))
        {
            rides[i].settled = true;
            let pickup = rides[i].from;
            let remaining = rides[i].remaining;
            for ride in rides.iter_mut().filter(|r| !r.settled) {
                ride.remaining = ride
                    .remaining
                    .min(ride.fare + walk * distance(ride.to, pickup) + remaining);
            }
        }
        rides.retain(|r| r.remaining < walk * distance(r.from, finish));
        result
    }

    #[inline]
    pub fn at(&self, p: [f64; 3]) -> f32 {
        let direct = distance(p, self.finish);
        let mut best = self.walk * direct;
        for ride in &self.rides {
            if ride.remaining < best {
                best = best.min(self.walk * distance(p, ride.from) + ride.remaining);
            }
        }
        // The full-price prefix and suffix are disjoint even when the
        // route uses only one discount. A route with none costs at least
        // the direct distance.
        if let Some(entries) = self.discount_entries {
            let gap = |i: usize| (entries.low[i] - p[i]).max(p[i] - entries.high[i]).max(0.);
            let prefix = gap(0).hypot(gap(2)) as f32;
            best = best.max(direct.min(prefix + self.full_price_tail));
            if best < direct && self.gaps.iter().any(|axis| axis.spans.len() > 1) {
                let [x, z] = &self.gaps;
                let paid = (x.project(p[0]) - x.goal).hypot(z.project(p[2]) - z.goal);
                best = best.max(direct.min(paid as f32));
            }
        }
        best
    }
}

pub(super) struct Edge {
    pub to: NodeKey,
    pub position: [f64; 3],
    pub cost: f32,
    pub action: i32,
}

#[derive(Default)]
pub(super) struct Graph {
    edges: HashMap<NodeKey, Vec<Edge>>,
}

#[test]
fn crowded_transfer_keeps_nearby_stop_across_bin_boundary() {
    let (lua,ctx,_) = crate::rust_host::pathfinding_tests::setup();
    lua.load(r#"
        for _,x in {-1.25,0.75} do
            local p=Instance.new("Part",workspace)
            p.Anchored,p.Size,p.Position=true,Vector3.new(1,2,1),Vector3.new(x,-1,1)
        end
    "#).exec().unwrap();
    let params = AgentParameters::default();
    let bounds = Bounds { low: [-16.;3], high: [16.;3] };
    let mut nav = NavWorld::build(&ctx,&params,bounds).unwrap();
    let stop = |x,z| Stop { pos:[x,0.,z], cost:1., label:String::new() };
    // Sixteen older stops on a separate island are within the distance
    // limit but unreachable on foot. The last two share a narrow deck.
    for x in (0..16).map(|i| -1.25+i as f64*0.02).chain([0.5,0.7]) {
        nav.links.push(Link { stops:[stop(x,1.),stop(-1.,1.4)], cost:1.,
            label:String::new(), both:false });
    }
    let graph = Graph::build(&nav,&params,[0.;3],2.,bounds,|_,_| ColumnLayers::default());
    for (a,b) in [(16,17),(17,16)] {
        assert!(graph.from(key(a,0)).iter().any(|edge| edge.to == key(b,0)));
        assert!(!graph.from(key(a,0)).iter().any(|edge| edge.action==ACTION_WALK && edge.to.gx<16));
    }
}

#[test]
fn crowded_transfer_skips_nearer_unreachable_island() {
    let (lua, ctx, _) = crate::rust_host::pathfinding_tests::setup();
    lua.load(r#"
        for _,spec in {{-0.75,0.5},{1.25,2}} do
            local p=Instance.new("Part",workspace)
            p.Anchored,p.Size,p.Position=true,Vector3.new(spec[2],2,1),Vector3.new(spec[1],-1,1)
        end
    "#).exec().unwrap();
    let params = AgentParameters::default();
    let bounds = Bounds { low: [-16.; 3], high: [16.; 3] };
    let mut nav = NavWorld::build(&ctx, &params, bounds).unwrap();
    let stop = |x| Stop { pos: [x, 0., 1.], cost: 1., label: String::new() };
    for x in (0..16).map(|i| -0.75 + i as f64 * 0.01).chain([1.9, 0.3]) {
        nav.links.push(Link {
            stops: [stop(x), stop(-0.9)],
            cost: 1.,
            label: String::new(),
            both: false,
        });
    }
    let graph = Graph::build(&nav, &params, [0.; 3], 2., bounds, |_, _| ColumnLayers::default());
    for (a, b) in [(16, 17), (17, 16)] {
        let edges = graph.from(key(a, 0));
        assert!(edges.iter().any(|edge| edge.to == key(b, 0)));
        assert!(!edges.iter().any(|edge| edge.action == ACTION_WALK && edge.to.gx < 16));
    }
}

#[test]
fn shared_stops_project_once_per_build_and_refresh_after_edits() {
    let (lua, ctx, _sched) = crate::rust_host::pathfinding_tests::setup();
    lua.load(r#"
        local floor = Instance.new("Part",workspace)
        floor.Anchored, floor.Size, floor.Position = true, Vector3.new(80,2,80), Vector3.new(0,-1,0)
        stations = {}
        for i=1,16 do
            local a = Instance.new("Attachment",floor)
            a.Position = Vector3.new(i*2,1,0)
            stations[i] = a
            for j=1,i-1 do
                local link = Instance.new("PathfindingLink",workspace)
                link.Attachment0, link.Attachment1 = a, stations[j]
            end
        end
    "#).exec().unwrap();
    let build = || {
        FLOOR_CHECKS.with(|c| c.set(0));
        let nav = NavWorld::build(&ctx, &AgentParameters::default(),
            Bounds { low: [-64.;3], high: [64.;3] }).unwrap();
        (nav.links.len(), FLOOR_CHECKS.with(|c| c.get()))
    };
    assert_eq!(build(), (120,16));
    lua.load("stations[1].Position = Vector3.new(50,1,0)").exec().unwrap();
    assert_eq!(build(), (105,15));
    lua.load("stations[1].Position = Vector3.new(2,1,0)").exec().unwrap();
    assert_eq!(build(), (120,16));
}

#[test]
fn crowded_transfer_dense_decks() {
    let (lua, ctx, _) = crate::rust_host::pathfinding_tests::setup();
    lua.load(r#"
        for _,x in {-0.75,0.75} do
            local p=Instance.new("Part",workspace)
            p.Anchored,p.Size,p.Position=true,Vector3.new(1,2,1),Vector3.new(x,-1,1)
        end
    "#).exec().unwrap();
    let params = AgentParameters::default();
    let bounds = Bounds { low: [-16.; 3], high: [16.; 3] };
    let mut nav = NavWorld::build(&ctx, &params, bounds).unwrap();
    let stop = |x| Stop { pos: [x, 0., 1.], cost: 1., label: String::new() };
    const COUNT: usize = 1025;
    for i in 0..COUNT {
        let x = if i < COUNT - 1 { -0.75 + i as f64 * 0.0001 } else { 0.75 };
        nav.links.push(Link {
            stops: [stop(x), stop(-0.85)],
            cost: 1.,
            label: String::new(),
            both: false,
        });
    }
    let graph = Graph::build(&nav, &params, [0.; 3], 2., bounds, |_, _| ColumnLayers::default());
    assert_eq!(graph.from(key(COUNT - 2, 0)).len(), 17);
    assert_eq!(graph.from(key(COUNT - 1, 0)).len(), 1);
    for link in &mut nav.links { link.cost = 0.5; }
    nav.links.last_mut().unwrap().cost = 0.125;
    let goal = [-0.85, 0., 1.];
    let estimate = Estimate::new(&nav, goal, params.radius);
    assert!(estimate.rides.is_empty());
    assert_eq!(estimate.at(goal), 0.);
    assert_eq!(estimate.at([0.75, 0., 1.]), distance([0.75, 0., 1.], goal) * 0.125);
}

// A level walk with just one interior sample tests the same midpoint
// and the same step up/down in either direction. Longer walks track
// support in traversal order; drops and floor exclusions are directional.
fn transfer_walks(nav: &NavWorld, params: &AgentParameters, a: [f64; 3], b: [f64; 3]) -> (bool, bool) {
    let forward = check_walk_step(nav, params, a, b);
    if a[1] == b[1] && !nav.forbidden_floors && nav.reduced_clearance.is_empty()
        && walk_samples(nav, params, a, b) == 2
    {
        return (forward, forward);
    }
    (forward, check_walk_step(nav, params, b, a))
}

impl Graph {
    fn connect(&mut self, from: NodeKey, to: NodeKey, position: [f64; 3], cost: f32, action: i32) {
        self.edges.entry(from).or_default().push(Edge {
            to,
            position,
            cost,
            action,
        });
    }
    pub fn from(&self, key: NodeKey) -> &[Edge] {
        if self.edges.is_empty() {
            return &[];
        }
        self.edges.get(&key).map_or(&[], Vec::as_slice)
    }

    pub fn build(
        nav: &NavWorld,
        params: &AgentParameters,
        origin: [f64; 3],
        cell: f64,
        bounds: Bounds,
        mut layers: impl FnMut(i16, i16) -> ColumnLayers,
    ) -> Self {
        let mut graph = Self::default();
        // Let off-grid transfers and grid approaches use the same step
        // clearance as ordinary walks. Check each direction separately
        // below, since a permitted descent need not be climbable.
        let step_reach = STEP_CLIMB.max(params.step_band());
        let mut shared = HashMap::new();
        let mut stops: HashMap<(i16, i16), Vec<(NodeKey, &Stop)>> = HashMap::new();
        let mut candidates = Vec::new();
        for (idx, link) in nav.links.iter().enumerate() {
            for (side, stop) in link.stops.iter().enumerate() {
                let here = key(idx, side);
                let other = &link.stops[1 - side];
                if side == 0 || link.both {
                    graph.connect(
                        here,
                        key(idx, 1 - side),
                        other.pos,
                        link.cost,
                        ACTION_CUSTOM,
                    );
                }
                // A transfer can be smaller than a grid cell. Use the first
                // stop at this location as a hub, not all pairwise edges.
                let location = stop.pos.map(|n| if n == 0.0 { 0 } else { n.to_bits() });
                if let Some(&hub) = shared.get(&location) {
                    graph.connect(here, hub, stop.pos, 1.0, ACTION_WALK);
                    graph.connect(hub, here, stop.pos, 1.0, ACTION_WALK);
                    continue;
                }
                shared.insert(location, here);
                let x_cell = (stop.pos[0] - origin[0]) / cell;
                let z_cell = (stop.pos[2] - origin[2]) / cell;
                // Use half-open bins for peers. Rounding +/-0.5 away
                // from zero separates stops one cell apart by two bins.
                let bin = (x_cell.floor() as i16, z_cell.floor() as i16);
                // Two distinct stops can share a narrow platform without
                // any intervening grid node. Check only local stops, and
                // cap the extra work when a creator stacks hundreds of links.
                candidates.clear();
                for dx in -1..=1 {
                    for dz in -1..=1 {
                        let Some(group) = stops.get(&(bin.0 + dx, bin.1 + dz)) else {
                            continue;
                        };
                        for &(prior, peer) in group {
                            // A link restricts its custom action, not an ordinary
                            // walk between its endpoints. Either stop may also
                            // be the shared hub for an unrelated connecting ride.
                            if (peer.pos[1] - stop.pos[1]).abs() > step_reach
                                || (peer.pos[0] - stop.pos[0]).hypot(peer.pos[2] - stop.pos[2])
                                    > cell
                            {
                                continue;
                            }
                            candidates.push((prior, peer, distance(peer.pos, stop.pos)));
                        }
                    }
                }
                // Only reachable peers spend the edge budget. Partition in
                // batches so a dense, open deck needs no full sort.
                let mut remaining = 16;
                let mut pending = candidates.as_mut_slice();
                let mut first_batch = true;
                while remaining > 0 && !pending.is_empty() {
                    let count = if first_batch { remaining.min(pending.len()) } else { pending.len() };
                    let by_distance = |(ka, _, da): &(NodeKey, &Stop, f32), (kb, _, db): &(NodeKey, &Stop, f32)| {
                        da.total_cmp(db).then_with(|| (ka.gx, ka.gz).cmp(&(kb.gx, kb.gz)))
                    };
                    if first_batch && count < pending.len() {
                        pending.select_nth_unstable_by(count, by_distance);
                    } else if !first_batch {
                        // Sort the fallback once, not a fresh partition for
                        // every miss when only one more edge is needed.
                        pending.sort_unstable_by(by_distance);
                    }
                    first_batch = false;
                    let (batch, rest) = pending.split_at_mut(count);
                    pending = rest;
                    for &(prior, peer, _) in batch.iter() {
                        let (inbound, outbound) = transfer_walks(nav, params, peer.pos, stop.pos);
                        if inbound {
                            graph.connect(prior, here, stop.pos, stop.cost as f32, ACTION_WALK);
                        }
                        if outbound {
                            graph.connect(here, prior, peer.pos, peer.cost as f32, ACTION_WALK);
                        }
                        if inbound || outbound {
                            remaining -= 1;
                            if remaining == 0 { break; }
                        }
                    }
                }
                stops.entry(bin).or_default().push((here, stop));
                // Include both boundary points when the stop is exactly
                // halfway between grid lines. The radial test trims corners.
                let grid_range = |v: f64| (v - 1.5).ceil() as i16..=(v + 1.5).floor() as i16;
                for gx in grid_range(x_cell) {
                    let x = origin[0] + gx as f64 * cell;
                    if x < bounds.low[0] || x > bounds.high[0] {
                        continue;
                    }
                    for gz in grid_range(z_cell) {
                        let z = origin[2] + gz as f64 * cell;
                        if z < bounds.low[2]
                            || z > bounds.high[2]
                            || (x - stop.pos[0]).hypot(z - stop.pos[2]) > 1.5 * cell
                        {
                            continue;
                        }
                        let cols = layers(gx, gz);
                        for (layer, floor) in cols.iter().enumerate() {
                            let p = [x, floor.y as f64, z];
                            if (p[1] - stop.pos[1]).abs() > step_reach {
                                continue;
                            }
                            let grid = NodeKey { gx, gz, layer: layer as u16 };
                            let (inbound, outbound) = transfer_walks(nav, params, p, stop.pos);
                            if inbound {
                                graph.connect(grid, here, stop.pos, stop.cost as f32, ACTION_WALK);
                            }
                            if outbound {
                                graph.connect(here, grid, p, floor.cost, ACTION_WALK);
                            }
                        }
                    }
                }
            }
        }
        graph
    }
}
