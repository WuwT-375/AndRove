//! Sweep about a translating assembly mass center. Time is measured in seconds.
use super::*;
use geometry::PosedPrimitive as Solid;
use physics_angular::{FreeSpin, SpinCursor};

#[derive(Clone, Copy)]
struct Flight {
    tumble: Option<FreeSpin>,
    offset: f64,
    part: Solid,
    center: [f64; 3],
    linear: [f64; 3],
    angular: [f64; 3],
}

pub(super) struct ArcStep {
    tumble: Option<Box<FreeSpin>>,
    start: f64,
    duration: f64,
    pos: [f64; 3],
    rot: [f64; 9],
    center: [f64; 3],
    linear: [f64; 3],
    angular: [f64; 3],
}

pub(super) fn record(b: &mut SimulatedAssembly, start: f64, duration: f64, fixed_axis: bool) {
    if (!b.can_touch && !b.walk_target)
        || b.humanoid_id.is_some()
        || (!b.walk_target && !b.compound() && b.shape == 0)
        || (dot3(b.ang_vel, b.ang_vel) <= 1e-16 && !traced(b))
    {
        return;
    }
    let step = ArcStep {
        tumble: if fixed_axis {
            None
        } else {
            FreeSpin::new(b, len3(b.ang_vel)).map(Box::new)
        },
        start,
        duration,
        pos: b.pos,
        rot: b.rot,
        center: b.center(),
        linear: b.lin_vel,
        angular: b.ang_vel,
    };
    b.arcs.get_or_insert_with(Default::default).push(step);
}

pub(super) fn traced(b: &SimulatedAssembly) -> bool {
    b.arcs.as_ref().is_some_and(|steps| !steps.is_empty())
}

// Store straight travel lazily: the first impact closes the path from
// step_start. Subsequent changes of direction close only the new segment.
pub(super) fn waypoint(b: &mut SimulatedAssembly, time: f64) {
    if (!b.can_touch && !b.walk_target) || b.humanoid_id.is_some() {
        return;
    }
    let (start, pos) = match b.arcs.as_ref().and_then(|path| path.last()) {
        Some(step) => {
            if step.angular != [0.; 3] {
                return;
            }
            (
                step.start + step.duration,
                add3(step.pos, scale3(step.linear, step.duration)),
            )
        }
        None => (0., b.step_start),
    };
    let duration = time - start;
    if duration <= 1e-12 {
        return;
    }
    let step = ArcStep {
        tumble: None,
        start,
        duration,
        pos,
        rot: b.rot,
        center: pos,
        linear: scale3(sub3(b.pos, pos), 1. / duration),
        angular: [0.; 3],
    };
    b.arcs
        .get_or_insert_with(|| Box::new(Vec::with_capacity(2)))
        .push(step);
}

// Intermediate solver endpoints split the physical flight. Samples used
// only to approximate a rotating offset do not count as impacts.
pub(super) fn split_flight(body: &SimulatedAssembly, h: f64) -> bool {
    body.arcs.as_ref().and_then(|path| path.first())
        .is_some_and(|step| step.start + step.duration < h * (1. - 1e-12))
}

// Replay the solver's individual flights. A contact can change both
// translation and spin, including on a sphere with no rotating geometry.
pub(super) fn goal_breakpoints(
    body: &SimulatedAssembly, offset: [f64; 3], from: [f64; 3], to: [f64; 3],
    h: f64, radius: f64, arc: &mut Vec<(f64, [f64; 3])>,
) {
    arc.clear();
    let Some(path) = body.arcs.as_ref() else { return };
    // Both endpoints can curve independently. Allow each a quarter of
    // the arrival radius, retaining the usual resolution for large goals.
    let tolerance = (radius * 0.25).clamp(1e-9, 0.005);
    let chord = sub3(to, from);
    for step in path.iter() {
        let position = add3(step.pos, mul_mat_vec(&step.rot, offset));
        let flight = Flight {
            part: Solid { position, rotation: step.rot, size: [0.; 3], shape: 0 },
            tumble: step.tumble.as_deref().copied(),
            offset: 0.,
            center: step.center,
            linear: step.linear,
            angular: step.angular,
        };
        let arm = sub3(position, step.center);
        // Bound curvature error, with a work cap for
        // extreme angular velocities and very distant offsets.
        let acceleration = flight.tumble.as_ref().map_or_else(
            || len3(step.angular) * len3(cross3(step.angular, arm)),
            |spin| {
                let (rate, change) = spin.angular_bounds();
                (rate * rate + change) * len3(arm)
            },
        );
        let count = ((step.duration * (acceleration / (8. * tolerance)).sqrt()).ceil() as usize).clamp(1, 512);
        let mut cursor = SpinCursor::default();
        for i in 1..=count {
            let elapsed = step.duration * i as f64 / count as f64;
            let t = (step.start + elapsed) / h;
            if t >= 1. - 1e-12 { break; }
            let point = flight.sample(elapsed, &mut cursor).0.position;
            arc.push((t, sub3(sub3(point, from), scale3(chord, t))));
        }
    }
}

// Axis sweeps run in solver order, not time order. Merge their breakpoints
// so a touch test sees all three coordinates at the same instant.
#[derive(Default)]
pub(super) struct AxisPath([Vec<(f64, f64)>; 3]);

impl AxisPath {
    pub(super) fn hit(&mut self, axis: usize, time: f64, position: f64) {
        self.0[axis].push((time, position));
    }

    pub(super) fn record(self, body: &mut SimulatedAssembly, origin: [f64; 3], end: f64, h: f64) {
        if self.0.iter().all(Vec::is_empty) {
            return;
        }
        let dest = body.pos;
        let mut paths = self.0.each_ref().map(|v| v.as_slice());
        let mut previous = origin.map(|x| (0., x));
        loop {
            let t = paths.iter().filter_map(|p| p.first().map(|s| s.0)).fold(h, f64::min);
            if t >= h { break; }
            for axis in 0..3 {
                let (a, from) = previous[axis];
                let (b, to) = paths[axis].first().copied().unwrap_or((h, dest[axis]));
                if t == b {
                    previous[axis] = (b, to);
                    paths[axis] = &paths[axis][1..];
                    body.pos[axis] = to;
                } else {
                    body.pos[axis] = from + (to - from) * ((t - a) / (b - a));
                }
            }
            waypoint(body, end - h + t);
        }
        body.pos = dest;
    }
}

impl ArcStep {
    fn flight(&self, m: MemberView<'_>) -> Flight {
        let (position, rotation) = compose_frame(self.pos, self.rot, *m.rel_pos, *m.rel_rot);
        Flight {
            tumble: self.tumble.as_deref().copied(),
            offset: 0.,
            part: Solid {
                position,
                rotation,
                size: scale3(m.half_size, 2.),
                shape: m.shape as i64,
            },
            center: self.center,
            linear: self.linear,
            angular: self.angular,
        }
    }
}

pub(super) fn walker_bounds(body: &SimulatedAssembly, bounds: Aabb3) -> Aabb3 {
    let mut area = bounds.swept(sub3(body.step_start, body.pos));
    if let Some(walk) = &body.walk {
        area.max[1] += crate::humanoid_motion::HEAD_ABOVE_ROOT - walk.arc_bend.min(0.) * 0.25;
    } else if traced(body) {
        for m in body.parts().filter(|m| m.can_collide) {
            if let Some(path) = sensor_bounds(body, m) { area.include(path); }
        }
    }
    area
}

/// Split the last recorded flight at a character impact. Leave the center
/// at its translated endpoint: the impulse correction adds the change in
/// linear travel separately. Never rewind through a later solved collision.
pub(super) fn split_walker_flight(body: &mut SimulatedAssembly, time: f64, duration: f64) -> bool {
    let Some(step) = body.arcs.as_ref().and_then(|path| path.last()) else { return false };
    if time < step.start || time >= duration || (step.start + step.duration - duration).abs() > 1e-8 {
        return false;
    }
    let flight = Flight {
        tumble: step.tumble.as_deref().copied(), offset: 0.,
        part: Solid { position: step.pos, rotation: step.rot, size: [0.; 3], shape: 1 },
        center: step.center, linear: step.linear, angular: step.angular,
    };
    let elapsed = time - step.start;
    let (pose, angular) = flight.sample(elapsed, &mut SpinCursor::default());
    let before = body.rot;
    body.rot = pose.rotation;
    body.ang_vel = angular;
    body.keep_center(before);
    if let Some(step) = body.arcs.as_mut().and_then(|path| path.last_mut()) {
        step.duration = elapsed;
    }
    true
}

pub(super) struct WalkerImpact {
    pub fraction: f64,
    pub normal: [f64; 3],
    pub height: f64,
    pub arm: [f64; 3],
    pub velocity: [f64; 3],
    pub depth: f64,
}

/// Advance by the gap divided by a bound on closing speed. Unlike a chord
/// cast this also finds a beam that swings through and exits in one step.
pub(super) fn walker_impact(body: &SimulatedAssembly, member: MemberView<'_>, rider: &SimulatedAssembly,
    mesh: Option<&geometry::FixedGeometry>,
    radius: f64, height: f64, since: f64) -> Option<WalkerImpact> {
    let path = body.arcs.as_ref()?;
    let last = path.last()?;
    let duration = last.start + last.duration;
    if duration <= 1e-12 { return None; }
    let velocity = scale3(sub3(rider.pos, rider.step_start), 1. / duration);
    let mut base = rider.step_start;
    base[1] += radius - rider.collision_half()[1];
    for step in path.iter() {
        let flight = step.flight(member);
        let speed = flight.speed_bound() + len3(sub3(velocity, flight.linear));
        if speed < 1e-9 { continue; }
        let mut cursor = SpinCursor::default();
        let mut t = (since * duration - step.start).max(0.);
        if t >= step.duration { continue; }
        for _ in 0..64 {
            let (pose, angular) = flight.sample(t, &mut cursor);
            let elapsed = step.start + t;
            let bottom = add3(base, scale3(velocity, elapsed));
            let reach = radius + speed * (step.duration - t) + 1e-6;
            let mut area = Aabb3::from_center_extents(bottom, [reach; 3]);
            area.max[1] += height;
            let mut closest = None;
            physics_walk::moving_shapes(pose, mesh, area, |shape| {
                if let Some(hit) = shape.axis_contact(bottom, height, reach) {
                    if closest.is_none_or(|(_, depth, _)| hit.1 > depth) {
                        closest = Some(hit);
                    }
                }
            });
            let Some((normal, depth, y)) = closest else { break };
            let gap = reach - depth - radius;
            if gap <= 1e-6 {
                let point = sub3([bottom[0], y, bottom[2]], scale3(normal, radius));
                let surface = flight.velocity(t, point, angular);
                let closing = dot3(sub3(surface, velocity), normal);
                // Upward normals belong to the landing solver. A downward
                // normal at the upper cap is a head strike, even when the
                // part has already cleared the head at the end of the arc.
                if normal[1] > 1e-6 || closing <= 1e-7 || gap < -1e-5 { break; }
                return Some(WalkerImpact {
                    fraction: elapsed / duration, normal, arm: sub3(point, flight.pivot(t)),
                    velocity: surface, height: y + velocity[1] * (duration - elapsed),
                    depth: closing * (duration - elapsed),
                });
            }
            t += gap / speed;
            if t > step.duration { break; }
        }
    }
    None
}

pub(super) fn sensor_bounds(b: &SimulatedAssembly, m: MemberView<'_>) -> Option<Aabb3> {
    let mut areas = b.arcs.as_ref()?.iter().map(|s| s.flight(m).sensor_area(s.duration,None));
    let mut area = areas.next()?;
    for next in areas {
        area.include(next);
    }
    Some(area)
}

pub(super) fn sensor_mesh(
    b: &SimulatedAssembly,
    member: MemberView<'_>,
    mesh: &geometry::FixedGeometry,
    fixed: Option<Solid>,
    source: Option<&geometry::FixedGeometry>,
) -> bool {
    let mut work = 0;
    let mut budget = 256;
    for step in b.arcs.iter().flat_map(|steps| steps.iter()) {
        let flight = step.flight(member);
        // With a fixed primitive the supplied mesh belongs to the moving
        // member. Otherwise it is the stationary world geometry.
        let speed = flight.sensor_speed_bound(if fixed.is_some() {Some(mesh)} else {source})
            + len3(flight.linear);
        if flight.angular == [0.; 3] {
            let delta = scale3(flight.linear, step.duration);
            let hit = match (fixed, source) {
                (None, Some(m)) => m
                    .at_pose(&flight.part)
                    .sweep_mesh(mesh, delta)
                    .is_ok_and(|v| v.is_some()),
                (Some(post), _) => {
                    precise::mesh_crossing(mesh, flight.part, post, scale3(delta, -1.))
                }
                (None, None) => mesh.cast(&flight.part, delta).is_ok_and(|v| v.is_some()),
            };
            if hit {
                return true;
            }
        } else if mesh_interval(
            mesh,
            source,
            step.duration,
            speed,
            &mut work,
            &mut budget,
            |time| {
                let part = flight.sample(time, &mut SpinCursor::default()).0;
                fixed.map_or(part, |post| precise::relative_to(&part, &post))
            },
        ) {
            return true;
        }
    }
    false
}

fn mesh_interval(
    mesh: &geometry::FixedGeometry,
    source: Option<&geometry::FixedGeometry>,
    duration: f64,
    speed: f64,
    work: &mut usize,
    budget: &mut usize,
    sample: impl Fn(f64) -> Solid,
) -> bool {
    // At the midpoint every point of the moving shape is within
    // speed * half_duration of its position anywhere in this interval.
    // Reject empty intervals against actual mesh pieces, not their box.
    let mut search = source.map(|m| mesh.sensor_search(m));
    let mut pending = [(0., 0.); 40];
    pending[0] = (0., duration);
    let mut count = 1;
    while count > 0 && *budget > 0 {
        *budget -= 1;
        count -= 1;
        let (start, end) = pending[count];
        let mid = (start + end) * 0.5;
        let part = sample(mid);
        let margin = speed * (end - start) * 0.5;
        let mut within = |d| match &mut search {
            Some(pair) => pair.within(&part, d, work),
            None => mesh.sensor_part_within(&part, d, work),
        };
        match within(margin) {
            None => return false,
            Some(false) => continue,
            Some(true) => {}
        }
        if margin <= 1e-7 || within(0.) == Some(true) {
            return true;
        }
        if count + 2 <= pending.len() {
            pending[count] = (mid, end);
            pending[count + 1] = (start, mid);
            count += 2;
        }
    }
    false
}

pub(super) fn sensor_fixed(
    ctx: &world::WorldRef,
    b: &SimulatedAssembly,
    m: MemberView<'_>,
    part: Solid,
) -> bool {
    if let Some((_, mesh)) = b.local_geometry(ctx, m.id) {
        return sensor_mesh(b, m, mesh, Some(part), None);
    }
    let fixed = Flight {
        tumble: None,
        offset: 0.,
        part,
        center: part.position,
        linear: [0.; 3],
        angular: [0.; 3],
    };
    b.arcs.as_ref().is_some_and(|steps| {
        steps
            .iter()
            .any(|s| sensor_crosses(s.flight(m), fixed, s.duration))
    })
}

// Keep the actual time offsets of both bodies. A pair of paths may
// cross in space without touching at the same instant.
#[derive(Default)]
pub(super) struct VisitTrace {
    first: Option<f64>,
    last: f64,
    gaps: Vec<(f64,f64)>,
    starts: Option<bool>,
    held: bool,
    work: usize,
    // Piece windows are merged across independent sampling grids.
    merging: bool,
}

impl VisitTrace {
    fn transition(&mut self, time:f64, hit:bool) {
        if hit == self.held { return; }
        if hit {
            if self.first.is_some() {
                self.gaps.push((self.last,time));
            } else {
                self.first=Some(time);
            }
        } else {
            self.last=time;
        }
        self.held=hit;
    }

    pub(super) fn record(self,ctx:&world::WorldRef,contacts:&mut super::SensorCrossings,
        a:&str,b:&str,h:f64) {
        let Some(first)=self.first else {return};
        let Some(pair)=super::sweep_pair(ctx,contacts,a,b) else {return};
        let fraction=|t:f64| (t/h).clamp(0.,1.);
        let window=(fraction(first),if self.held {1.} else {fraction(self.last)});
        let start=contacts.gaps.len();
        contacts.gaps.extend(self.gaps.into_iter().take(super::MAX_SWEEP_PAIRS-start)
            .map(|(exit,entry)|(fraction(exit),fraction(entry))));
        let gaps=start..contacts.gaps.len();
        let info=(1+gaps.len(),self.starts.unwrap_or(false),self.held);
        contacts.pairs.insert(pair,super::SweepWindow{info,window,gaps});
    }

    // Sampling the union can hide a gap when two different cells are
    // occupied at consecutive samples. Trace each cell on the same clock
    // and merge the time windows before changing the terrain touch state.
    fn rotating_cells<const CULL: bool>(&mut self, a:Flight, b:Flight, start:f64, dt:f64,
        left:Option<&geometry::FixedGeometry>, cells:&[Solid]) -> Option<()> {
        let mut windows = Vec::new();
        let area = CULL.then(|| a.sensor_area(dt,left));
        for &cell in cells {
            if let Some(bounds) = &area {
                let ext = world_extents(&cell.rotation,scale3(cell.size,0.5));
                if !bounds.overlaps(&Aabb3::from_center_extents(cell.position,ext),1e-6) { continue; }
            }
            let mut visit = VisitTrace { work:self.work, merging:true, ..Default::default() };
            visit.piece_segment(a,Flight {part:cell,center:cell.position,..b},0.,dt,left,None,
                std::slice::from_ref(&cell))?;
            self.work = visit.work;
            let Some(mut entry) = visit.first else { continue };
            for (exit,next) in visit.gaps {
                windows.push((entry,exit));
                entry = next;
            }
            windows.push((entry,if visit.held {dt} else {visit.last}));
        }
        self.merge_windows(start,dt,windows)
    }

    fn merge_windows(&mut self,start:f64,dt:f64,mut windows:Vec<(f64,f64)>) -> Option<()> {
        if windows.len()+self.gaps.len()>super::MAX_SWEEP_PAIRS { return None; }
        windows.sort_unstable_by(|a,b| a.0.total_cmp(&b.0));
        let starts = windows.first().is_some_and(|w|w.0==0.);
        self.starts.get_or_insert(starts);
        self.transition(start,starts);
        let mut end = 0_f64;
        for (lo,hi) in windows {
            if self.held && lo>end {
                self.transition(start+end,false);
            }
            self.transition(start+lo,true);
            end = end.max(hi);
        }
        if end<dt { self.transition(start+end,false); }
        Some(())
    }

    // Trace disconnected convex pieces independently. A rotating sweep can
    // leave one piece and enter another between two occupied samples.
    fn rotating_hulls(&mut self, a:Flight, b:Flight, start:f64, dt:f64,
        mesh:&geometry::FixedGeometry, right:Option<&geometry::FixedGeometry>) -> Option<()> {
        let area = b.sensor_area(dt,right);
        let mut windows = Vec::new();
        for (hull,lo,hi) in mesh.sensor_hulls(&mut self.work)? {
            // Center the bounds, but preserve the original rotation pivot
            // and time offset when computing the swept envelope.
            let center = scale3(add3(lo,hi),0.5);
            let offset = mul_mat_vec(&a.part.rotation,center);
            let bounds = Flight {part:Solid {position:add3(a.part.position,offset),
                size:sub3(hi,lo),..a.part},..a};
            if !area.overlaps(&bounds.sensor_area(dt,None),1e-6) { continue; }
            // Keep this frame for the next pruning pass too. Using the
            // original part size here would retain every other hull.
            let vertices = hull.iter().map(|&v| sub3(v,center)).collect();
            let piece = geometry::FixedGeometry::from_hulls(vec![vertices]);
            let mut visit = VisitTrace {work:self.work,merging:true,..Default::default()};
            visit.piece_segment(bounds,b,0.,dt,Some(&piece),right,&[])?;
            self.work = visit.work;
            let Some(mut entry) = visit.first else {continue};
            if windows.len()+visit.gaps.len()>=super::MAX_SWEEP_PAIRS {return None;}
            for (exit,next) in visit.gaps {
                windows.push((entry,exit));
                entry=next;
            }
            windows.push((entry,if visit.held {dt} else {visit.last}));
        }
        self.merge_windows(start,dt,windows)
    }

    fn segment(&mut self, a:Flight, b:Flight, start:f64, dt:f64, left:Option<&geometry::FixedGeometry>,
        right:Option<&geometry::FixedGeometry>, cells:&[Solid]) -> Option<()> {
        if a.angular != [0.;3] || b.angular != [0.;3] {
            let first = left.and_then(|m|m.sensor_islands(&mut self.work));
            let second = right.and_then(|m|m.sensor_islands(&mut self.work));
            if first.is_some() || second.is_some() {
                // Both sides can have disconnected surfaces. Trace their
                // pairwise intersections on one clock and union only once.
                let sources = first.as_deref().unwrap_or_default();
                let targets = second.as_deref().unwrap_or_default();
                let columns = targets.len().max(1);
                let pairs = sources.len().max(1).checked_mul(columns)?;
                if pairs > super::MAX_SWEEP_PAIRS { return None; }
                let areas = |flight:Flight, pieces:&[geometry::FixedGeometry], whole:Option<&geometry::FixedGeometry>| {
                    if pieces.is_empty() { return vec![flight.sensor_area(dt,whole)]; }
                    pieces.iter().map(|piece| {
                        let (lo,hi) = piece.translated_bounds([0.;3]);
                        let offset = mul_mat_vec(&flight.part.rotation,scale3(add3(lo,hi),0.5));
                        let part = Solid { position:add3(flight.part.position,offset),
                            size:sub3(hi,lo),..flight.part };
                        Flight {part,..flight}.sensor_area(dt,None)
                    }).collect()
                };
                // Terrain culls each cell separately; its first cell alone
                // cannot bound the other occupied cells.
                let bounds = cells.is_empty().then(|| (areas(a,sources,left),areas(b,targets,right)));
                let mut windows = Vec::new();
                for i in 0..pairs {
                    let (row,col) = (i/columns,i%columns);
                    if let Some((sa,sb)) = &bounds {
                        if !sa[row].overlaps(&sb[col],1e-6) { continue; }
                    }
                    let x = sources.get(row).or(left);
                    let y = targets.get(col).or(right);
                    let mut visit = VisitTrace {work:self.work,merging:true,..Default::default()};
                    visit.piece_segment(a,b,0.,dt,x,y,cells)?;
                    self.work = visit.work;
                    let Some(mut entry) = visit.first else {continue};
                    if windows.len()+visit.gaps.len()>=super::MAX_SWEEP_PAIRS {return None;}
                    for (exit,next) in visit.gaps {
                        windows.push((entry,exit));
                        entry=next;
                    }
                    windows.push((entry,if visit.held {dt} else {visit.last}));
                }
                return self.merge_windows(start,dt,windows);
            }
        }
        self.piece_segment(a,b,start,dt,left,right,cells)
    }

    // Triangle islands have already been identified for this arc. Do not
    // repartition the same mesh for each occupied terrain cell.
    fn piece_segment(&mut self, a:Flight, b:Flight, start:f64, dt:f64, left:Option<&geometry::FixedGeometry>,
        right:Option<&geometry::FixedGeometry>, cells:&[Solid]) -> Option<()> {
        if cells.len()>1 && a.angular!=[0.;3] {
            return self.rotating_cells::<true>(a,b,start,dt,left,cells);
        }
        // A straight sweep can cross several disconnected hulls inside
        // one sample interval. Work in the other body's translating frame,
        // including the offsets of partially overlapping substeps.
        if (!cells.is_empty() || left.is_some() || right.is_some())
            && a.angular == [0.;3] && b.angular == [0.;3] && a.linear != b.linear {
            let p = a.sample(0.,&mut SpinCursor::default()).0;
            let q = b.sample(0.,&mut SpinCursor::default()).0;
            let end = add3(p.position,scale3(sub3(a.linear,b.linear),dt));
            let mut intervals = Vec::new();
            // A rebound path can contain straight legs. Merge all terrain
            // cells on each leg before emitting transitions, including at
            // the turn. Discard partial results if any cast fails.
            let length = if cells.is_empty() {
                geometry::FixedGeometry::translation_intervals(&p,left,end,&q,right,&mut intervals)
            } else {
                cells.iter().try_fold(0.,|_,cell|
                    geometry::FixedGeometry::translation_intervals(&p,left,end,cell,None,&mut intervals))
            };
            if let Some(length) = length {
                let (runs,starts,ends) = geometry::FixedGeometry::merged_visits(&mut intervals,length);
                if self.gaps.len()+runs > super::MAX_SWEEP_PAIRS { return None; }
                self.starts.get_or_insert(starts);
                self.transition(start,starts);
                let time = |d:f64| start+dt*(d/length).clamp(0.,1.);
                for (i,&(lo,hi)) in intervals[..runs].iter().enumerate() {
                    self.transition(time(lo),true);
                    if i+1<runs || !ends { self.transition(time(hi),false); }
                }
                return Some(());
            }
            // Degenerate or over-budget casts retain the sampled fallback.
        }
        // rotating_cells has already split terrain into individual posts.
        // A single cell is still reachable by multiple disconnected feet;
        // resolve their windows before merging with neighboring cells.
        if a.angular != [0.;3] || b.angular != [0.;3] {
            if let Some(hulls) = left.filter(|m|m.compound_hulls()) {
                if let [cell] = cells {
                    let post = Flight {part:*cell,center:cell.position,..b};
                    return self.rotating_hulls(a,post,start,dt,hulls,None);
                }
                return self.rotating_hulls(a,b,start,dt,hulls,right);
            }
            if let Some(hulls) = right.filter(|m|m.compound_hulls()) {
                return self.rotating_hulls(b,a,start,dt,hulls,left);
            }
        }
        let rate = |f:Flight| f.tumble.as_ref().map_or_else(||len3(f.angular),|s|s.angular_bounds().0);
        let speed = sensor_closing_speed(a,left,b,right);
        let mut steps = ((rate(a)+rate(b))*dt/(std::f64::consts::PI/16.)).ceil();
        if left.is_some() || right.is_some() || !cells.is_empty() {
            let width=a.part.size.into_iter().chain(b.part.size).fold(f64::INFINITY,f64::min);
            steps=steps.max((speed*dt/width).ceil());
        }
        let count=steps.clamp(1.,128.) as usize;
        let h=dt/count as f64;
        let sample=|f:Flight,t|f.sample(t,&mut SpinCursor::default()).0;
        let mut pair = left.zip(right).map(|(x,y)| y.sensor_search(x));
        let mut within=|t,margin,work:&mut usize| {
            let (p,q)=(sample(a,t),sample(b,t));
            // Adjacent terrain cells describe a single sensor. Sample
            // their union at a common time, including on rebound arcs.
            if !cells.is_empty() {
                for cell in cells {
                    let hit = match left {
                        Some(mesh) => mesh.sensor_part_within(&precise::relative_to(&p,cell),margin,work)?,
                        None => geometry::FixedGeometry::primitives_within(&p,cell,margin)?,
                    };
                    if hit { return Some(true); }
                }
                return Some(false);
            }
            match (left,right) {
                (Some(_),Some(_))=>pair.as_mut()?.within(&precise::relative_to(&q,&p),margin,work),
                (Some(x),None)=>x.sensor_part_within(&precise::relative_to(&p,&q),margin,work),
                (None,Some(y))=>y.sensor_part_within(&precise::relative_to(&q,&p),margin,work),
                (None,None)=>geometry::FixedGeometry::primitives_within(&p,&q,margin),
            }
        };
        let mut hit=within(0.,0.,&mut self.work)?;
        self.starts.get_or_insert(hit);
        self.transition(start,hit);
        // Refine only intervals containing an edge. A time budget or mesh
        // work limit should not discard an already established crossing.
        let merging = self.merging;
        let boundary=|mut lo:f64,mut hi:f64,inside:bool,work:&mut usize,
                      within:&mut dyn FnMut(f64,f64,&mut usize)->Option<bool>| {
            // Two midpoint estimates can invent a gap at a flush handoff.
            // For a union, refine to spatial precision and use the outside
            // endpoints so overlapping uncertainty intervals stay connected.
            for _ in 0..if merging { 40 } else { 10 } {
                if merging && (hi-lo)*speed <= 1e-7 { break; }
                let mid=(lo+hi)*0.5;
                let Some(state)=within(mid,0.,work) else {break};
                if state==inside {lo=mid;} else {hi=mid;}
            }
            // Preserve the exact endpoint samples: a transition just inside
            // the segment must not turn into a held start or end.
            if merging && lo > 0. && hi < dt {
                if inside {hi} else {lo}
            } else { (lo+hi)*0.5 }
        };
        let mut budget=256;
        for i in 0..count {
            let t=h*i as f64;
            let next=within(t+h,0.,&mut self.work)?;
            if hit!=next {
                let edge=boundary(t,t+h,hit,&mut self.work,&mut within);
                self.transition(start+edge,next);
            } else if !hit {
                let mut witness=None;
                if left.is_none() && right.is_none() && cells.is_empty() {
                    let advance=|f:Flight| Flight {offset:f.offset+t,..f};
                    let (p,q)=(advance(a),advance(b));
                    if p.angular==[0.;3] && q.angular==[0.;3] {
                        if sensor_crosses(p,q,h) {
                            let mut intervals=Vec::new();
                            let part=sample(a,t);
                            let end=add3(part.position,scale3(sub3(a.linear,b.linear),h));
                            if let Some((length,(lo,hi)))=geometry::FixedGeometry::translation_intervals(
                                &part,None,end,&sample(b,t),None,&mut intervals)
                                .zip(intervals.first().copied()) {
                                self.transition(start+t+h*lo/length,true);
                                self.transition(start+t+h*hi/length,false);
                            } else {witness=Some(t+h*0.5);}
                        }
                    } else if let Ok(Some((time,_)))=cast(p,q,h,false) {
                        witness=Some(t+time);
                    }
                } else {
                    // The maximum distance either surface can close over
                    // half this interval bounds a missed short visit.
                    let mut pending=[(0.,0.);40];
                    pending[0]=(t,t+h);
                    let mut n=1;
                    while n>0 {
                        if budget==0 {return None;}
                        budget-=1;
                        n-=1;
                        let (lo,hi)=pending[n];
                        let mid=(lo+hi)*0.5;
                        let margin=speed*(hi-lo)*0.5;
                        if !within(mid,margin,&mut self.work)? {continue;}
                        if margin<=1e-7 || within(mid,0.,&mut self.work)? {
                            witness=Some(mid);
                            break;
                        }
                        if n+2>pending.len() {return None;}
                        pending[n]=(mid,hi);
                        pending[n+1]=(lo,mid);
                        n+=2;
                    }
                }
                if let Some(mid)=witness {
                    let lo=boundary(t,mid,false,&mut self.work,&mut within);
                    let hi=boundary(mid,t+h,true,&mut self.work,&mut within);
                    self.transition(start+lo,true);
                    self.transition(start+hi,false);
                }
            }
            hit=next;
        }
        self.held=hit;
        Some(())
    }
}

pub(super) fn sensor_visits(ctx:&world::WorldRef, body:&SimulatedAssembly, member:MemberView<'_>,
    fixed:Solid, target:Option<&geometry::FixedGeometry>)->Option<VisitTrace> {
    let mut trace=VisitTrace::default();
    let source=body.local_geometry(ctx,member.id).map(|(_,m)|m);
    let post=Flight {part:fixed,center:fixed.position,linear:[0.;3],angular:[0.;3],offset:0.,tumble:None};
    for step in body.arcs.as_ref()?.iter() {
        trace.segment(step.flight(member),post,step.start,step.duration,source,target,&[])?;
    }
    trace.starts.map(|_|trace)
}

pub(super) fn terrain_visits(ctx:&world::WorldRef, body:&SimulatedAssembly,
    member:MemberView<'_>, cells:&[Solid]) -> Option<VisitTrace> {
    let fixed = *cells.first()?;
    let mut trace = VisitTrace::default();
    let source = body.local_geometry(ctx,member.id).map(|(_,m)|m);
    let post = Flight {part:fixed,center:fixed.position,linear:[0.;3],angular:[0.;3],offset:0.,tumble:None};
    for step in body.arcs.as_ref()?.iter() {
        trace.segment(step.flight(member),post,step.start,step.duration,source,None,cells)?;
    }
    trace.starts.map(|_|trace)
}

pub(super) fn sensor_pair(
    ctx: &world::WorldRef,
    a: &SimulatedAssembly,
    m: MemberView<'_>,
    b: &SimulatedAssembly,
    n: MemberView<'_>,
    h: f64,
    mut visits: Option<&mut Option<VisitTrace>>,
) -> bool {
    let mut trace=VisitTrace::default();
    // Intersect time intervals, not just spatial paths.
    let straight = |body: &SimulatedAssembly, member: MemberView<'_>| {
        let part = precise::sensor(body, member);
        Flight {
            tumble: None,
            offset: 0.,
            part,
            center: part.position,
            linear: scale3(sub3(body.pos, body.step_start), 1. / h),
            angular: [0.; 3],
        }
    };
    let left = a.arcs.as_ref().map_or(&[][..], |v| v.as_slice());
    let right = b.arcs.as_ref().map_or(&[][..], |v| v.as_slice());
    let (mut i, mut j) = (0, 0);
    let first = a.local_geometry(ctx, m.id).map(|(_, mesh)| mesh);
    let second = b.local_geometry(ctx, n.id).map(|(_, mesh)| mesh);
    let mesh = first
        .map(|mesh| (mesh, false, second))
        .or_else(|| second.map(|mesh| (mesh, true, None)));
    let mut work = 0;
    let mut budget = 256;
    while i < left.len().max(1) && j < right.len().max(1) {
        let (x, y) = (left.get(i), right.get(j));
        let end_x = x.map_or(h, |s| s.start + s.duration);
        let end_y = y.map_or(h, |s| s.start + s.duration);
        let start = x.map_or(0., |s| s.start).max(y.map_or(0., |s| s.start));
        let dt = end_x.min(end_y) - start;
        if dt > 0. {
            let at = |s: Option<&ArcStep>, body: &SimulatedAssembly, member: MemberView<'_>| {
                let f = s.map_or_else(|| straight(body, member), |s| s.flight(member));
                let t = start - s.map_or(0., |s| s.start);
                Flight { offset: t, ..f }
            };
            let (p, q) = (at(x, a, m), at(y, b, n));
            if visits.is_some() {
                if trace.segment(p,q,start,dt,first,second,&[]).is_some() {
                    if end_x <= end_y {i+=1;}
                    if end_y <= end_x {j+=1;}
                    continue;
                }
                visits=None;
                if trace.first.is_some() {return true;}
            }
            let hit = if let Some((mesh, flip, source)) = mesh {
                let (moving, other) = if flip { (q, p) } else { (p, q) };
                let relative = sub3(other.linear, moving.linear);
                let sample = |f: Flight, t| f.sample(t, &mut SpinCursor::default()).0;
                if source.is_none() && moving.angular == [0.; 3] && other.angular == [0.; 3] {
                    precise::mesh_crossing(
                        mesh,
                        sample(moving, 0.),
                        sample(other, 0.),
                        scale3(relative, dt),
                    )
                } else {
                    let speed = sensor_closing_speed(moving,Some(mesh),other,source);
                    mesh_interval(mesh, source, dt, speed, &mut work, &mut budget, |t| {
                        precise::relative_to(&sample(moving, t), &sample(other, t))
                    })
                }
            } else {
                sensor_crosses(p, q, dt)
            };
            if hit {
                return true;
            }
        }
        if end_x <= end_y {
            i += 1;
        }
        if end_y <= end_x {
            j += 1;
        }
    }
    let hit=trace.first.is_some();
    if let Some(out)=visits { *out=Some(trace); }
    hit
}

type SpinGeometry<'a> = ([f64;3], Option<&'a [[f64;3];3]>);
fn owned_inertia(part:&Solid,(offset,mesh):SpinGeometry<'_>) -> ([f64;3],[[f64;3];3]) {
    if let Some(tensor) = mesh {
        return (add3(part.position,mul_mat_vec(&part.rotation,offset)),*tensor);
    }
    if matches!(part.shape,3|4) {
        if let Some((offset,tensor)) = unit_primitive(part.size,part.shape) {
            return (add3(part.position,mul_mat_vec(&part.rotation,offset)),tensor);
        }
    }
    let moments = crate::owned_part_scene::moments(part.size,part.shape);
    let center=add3(part.position,mul_mat_vec(&part.rotation,offset));
    (center,std::array::from_fn(|i| std::array::from_fn(|j| if i==j {moments[i]} else {0.})))
}

fn owned_flight(start: &crate::owned_part_poses::PartFrame, end: [f64;3], size: [f64;3], dt: f64, shape: i64,offset:SpinGeometry<'_>) -> Flight {
    let part = Solid { position: start.position, rotation: start.rotation, size, shape };
    let delta = sub3(end, start.position);
    if shape==0 {
        return Flight { part,center:start.position,angular:[0.;3],linear:scale3(delta,dt.recip()),offset:0.,tumble:None };
    }
    let (center,tensor) = owned_inertia(&part,offset);
    let tumble = if start.angular == [0.;3] {
        None
    } else {
        FreeSpin::from_tensor(start.rotation, start.angular, tensor, len3(start.angular))
    };
    let mut flight = Flight { part, center, angular: start.angular,
        linear: scale3(delta, dt.recip()), offset: 0., tumble };
    if center!=start.position && start.angular!=[0.;3] {
        let sampled = flight.sample(dt,&mut SpinCursor::default()).0;
        flight.linear = add3(flight.linear,scale3(sub3(end,sampled.position),dt.recip()));
    }
    // After impact a remaining segment may last only nanoseconds. Dividing
    // world-coordinate roundoff by dt invents a second closing velocity
    // even when the impulse has already balanced the contact.
    for i in 0..3 {
        let scale = start.position[i].abs()+end[i].abs()+center[i].abs();
        if (flight.linear[i]-start.linear[i]).abs()*dt <= 8.*f64::EPSILON*scale {
            flight.linear[i] = start.linear[i];
        }
    }
    flight
}

type PairSweep<'a> = (&'a [(crate::owned_part_poses::PartFrame,[f64;3],f64)],[f64;3],i64,SpinGeometry<'a>,Option<&'a geometry::FixedGeometry>);
pub(crate) fn owned_pair_hit(a: PairSweep<'_>, b: PairSweep<'_>)
    -> Option<(f64,[f64;3],Option<[f64;3]>,[f64;3])> {
    // Merge the two timelines. A wall bounce can reverse either trajectory
    // midway through a flight of the other body, including its free spin.
    let radius = (len3(a.1)+len3(b.1))*0.5+2.*(len3(a.3.0)+len3(b.3.0))+1e-5;
    let (mut ta,mut tb) = (0_f64,0_f64);
    let (mut left,mut right) = (a.0.iter(),b.0.iter());
    let (mut pa,mut pb) = (left.next()?,right.next()?);
    loop {
        let (ea,eb) = (ta+pa.2,tb+pb.2);
        let start = ta.max(tb);
        let dt = ea.min(eb)-start;
        if dt>1e-12 && !(0..3).any(|k|
            pa.0.position[k].min(pa.1[k]) > pb.0.position[k].max(pb.1[k])+radius ||
            pb.0.position[k].min(pb.1[k]) > pa.0.position[k].max(pa.1[k])+radius) {
            let mut p = owned_flight(&pa.0,pa.1,a.1,pa.2,a.2,a.3);
            let mut q = owned_flight(&pb.0,pb.1,b.1,pb.2,b.2,b.3);
            p.offset = start-ta;
            q.offset = start-tb;
            let hit=match (a.4,b.4) {
                (Some(mesh),source)=>cast_mesh(p,mesh,dt,Some(q),source),
                (None,Some(mesh))=>cast_mesh(q,mesh,dt,Some(p),None).map(|hit|
                    hit.map(|(t,mut face)|{face.normal=scale3(face.normal,-1.);(t,face)})),
                _=>cast_contact(p,q,dt,true,true),
            };
            if let Ok(Some((time,face))) = hit {
                // A tilted roller has different closing speeds at the two
                // ends. Sample the axle at impact, not at the start of the
                // frame: either body may already have bounced off a wall.
                if face.length > 1e-7 && a.4.is_none() && b.4.is_none() {
                    let (left,wa) = p.sample(time,&mut SpinCursor::default());
                    let (right,wb) = q.sample(time,&mut SpinCursor::default());
                    if let Some([first,last]) = round::barrel_ends(&left,&right,face) {
                        let tilt = cross3(sub3(wa,wb),sub3(last,first));
                        if dot3(tilt,face.normal).abs() > 1e-9 {
                            return Some((start+time,first,Some(last),face.normal));
                        }
                    }
                }
                return Some((start+time,face.point,None,face.normal));
            }
        }
        if ea<=eb { ta=ea; pa=left.next()?; }
        if eb<=ea { tb=eb; pb=right.next()?; }
    }
}

type PairBody<'a> = (&'a mut crate::owned_part_poses::PartFrame,f64,[f64;3]);
#[derive(Default)]
pub(crate) struct PairImpulse {
    wedges:[Option<Box<([f64;3],[[f64;3];3])>>;2],
    target:f64,
    normal:f64,
    tangent:[f64;3],
}

impl PairImpulse {
    pub(crate) fn new(a:&crate::owned_part_poses::PartFrame,b:&crate::owned_part_poses::PartFrame,
        point:[f64;3], n:[f64;3], elasticity:f64, parts:[Solid;2], offsets:[SpinGeometry<'_>;2]) -> Self {
        let wedges = std::array::from_fn(|i| (matches!(parts[i].shape,3|4) || offsets[i].0!=[0.;3] || offsets[i].1.is_some())
            .then(||Box::new(owned_inertia(&parts[i],offsets[i]))));
        let velocity = |p:&crate::owned_part_poses::PartFrame,i:usize| {
            let pivot = wedges[i].as_ref().map_or(p.position,|w|w.0);
            add3(p.linear,cross3(p.angular,sub3(point,pivot)))
        };
        let speed = dot3(sub3(velocity(b,1),velocity(a,0)),n).max(0.);
        Self { wedges,target:speed*super::contact_restitution(speed,elasticity), ..Default::default() }
    }
}

pub(crate) fn owned_pair_impulse(a:PairBody<'_>, b:PairBody<'_>, point:[f64;3], n:[f64;3],
    mu:f64, state:&mut PairImpulse) -> f64 {
    let [wa,wb] = &state.wedges;
    let ra = sub3(point,wa.as_ref().map_or(a.0.position,|w|w.0));
    let rb = sub3(point,wb.as_ref().map_or(b.0.position,|w|w.0));
    let spin = |body:&PairBody<'_>, arm, axis, i:usize| {
        let rot = &body.0.rotation;
        let local = mul_mat_vec(&transpose_mat(rot),cross3(arm,axis));
        if let Some(wedge) = &state.wedges[i] {
            if let Ok(dw) = geometry::assembly_inertia::solve(wedge.1,local) {
                return mul_mat_vec(rot,scale3(dw,body.1.recip()));
            }
        }
        mul_mat_vec(rot,std::array::from_fn(|i| local[i]*body.2[i]))
    };
    let inv = a.1.recip()+b.1.recip();
    let relative = |a:&PairBody<'_>,b:&PairBody<'_>| sub3(
        add3(a.0.linear,cross3(a.0.angular,ra)),add3(b.0.linear,cross3(b.0.angular,rb)));
    let compliance = |a:&PairBody<'_>,b:&PairBody<'_>,axis| {
        inv+dot3(cross3(ra,axis),spin(a,ra,axis,0))+dot3(cross3(rb,axis),spin(b,rb,axis,1))
    };
    let apply = |a:&mut PairBody<'_>,b:&mut PairBody<'_>,axis| {
        let (wa,wb) = (spin(a,ra,axis,0),spin(b,rb,axis,1));
        a.0.linear = add3(a.0.linear,scale3(axis,a.1.recip()));
        b.0.linear = sub3(b.0.linear,scale3(axis,b.1.recip()));
        a.0.angular = add3(a.0.angular,wa);
        b.0.angular = sub3(b.0.angular,wb);
    };
    let (mut a,mut b) = (a,b);
    let error = state.target-dot3(relative(&a,&b),n);
    let k = compliance(&a,&b,n);
    let delta = (error/k).max(-state.normal);
    state.normal += delta;
    apply(&mut a,&mut b,scale3(n,delta));
    let change = delta.abs()*k;
    if mu<=0. { return change; }
    let v = relative(&a,&b);
    let slip = sub3(v,scale3(n,dot3(v,n)));
    let s = len3(slip);
    let mut drag = state.tangent;
    if s>1e-10 {
        drag = sub3(drag,scale3(slip,compliance(&a,&b,scale3(slip,s.recip())).recip()));
    }
    let length = len3(drag);
    let limit = mu*state.normal;
    if length>limit { drag = scale3(drag,limit/length); }
    let correction = sub3(drag,state.tangent);
    state.tangent = drag;
    apply(&mut a,&mut b,correction);
    change.max(inv*len3(correction))
}

pub(crate) fn owned_sensor_overlap(part:&Solid,target:&crate::owned_part_scene::Item,
    source:Option<&geometry::FixedGeometry>)->bool {
    let Some(mesh)=source else {return target.overlaps(part)};
    mesh_sensor_overlap(part,target,mesh,0.)
}

pub(crate) fn mesh_sensor_overlap(part:&Solid,target:&crate::owned_part_scene::Item,
    mesh:&geometry::FixedGeometry,margin:f64)->bool {
    let (Some(bounds),Some(shape))=(target.bounds,target.shape) else {return false};
    let post=Solid{position:bounds.center,rotation:bounds.rotation,size:scale3(bounds.half_size,2.),shape};
    let other=precise::relative_to(part,&post);
    if let Some(hulls)=&target.hulls {
        let local=geometry::FixedGeometry::from_hulls(hulls.scaled_to(post.size));
        mesh.sensor_mesh_within(&local.at_pose(&other),margin,&mut 0)==Some(true)
    } else {
        mesh.sensor_part_within(&other,margin,&mut 0)==Some(true)
    }
}

// A rotating body can enter and leave several times, even when both
// endpoints have the same pose. Keep the original pivot and spin history
// for every sub-arc. Cast between samples so thin sensors aren't skipped.
fn arc_flips(flight:Flight, dt:f64, target:&crate::owned_part_scene::Item,
    source:Option<&geometry::FixedGeometry>, mut inside:bool, next:bool) -> usize {
    let (Some(bounds),Some(shape))=(target.bounds,target.shape) else {return usize::from(inside!=next)};
    let post=Solid {position:bounds.center,rotation:bounds.rotation,
        size:scale3(bounds.half_size,2.),shape};
    let speed=flight.sensor_speed_bound(source)+len3(flight.linear);
    let reach=len3(flight.sensor_half(source))+len3(post.size)*0.5+1e-6;
    if len3(sub3(flight.part.position,post.position)) > reach + speed*dt {
        return usize::from(inside!=next);
    }
    let rate=flight.tumble.as_ref().map_or_else(||len3(flight.angular),|s|s.angular_bounds().0);
    let mut steps=(rate*dt/(std::f64::consts::PI/16.)).ceil();
    if source.is_some() || target.hulls.is_some() {
        let width=flight.part.size.into_iter().chain(post.size).fold(f64::INFINITY,f64::min);
        steps=steps.max((speed*dt/width).ceil());
    }
    let count=steps.clamp(2.,128.) as usize;
    let h=dt/count as f64;
    let mut cursor=SpinCursor::default();
    let mut flips=0;
    for i in 1..=count {
        let pose=flight.sample(h*i as f64,&mut cursor).0;
        let distance=len3(sub3(pose.position,post.position));
        let hit=if i==count {next} else {
            distance<=reach && owned_sensor_overlap(&pose,target,source)
        };
        if hit!=inside {
            flips+=1;
        } else if !inside && distance<=reach+speed*h {
            let arc=Flight {offset:flight.offset+h*(i-1) as f64,..flight};
            if flight_crosses(arc,post,target,h,source) {flips+=2;}
        }
        inside=hit;
    }
    flips
}

pub(crate) fn owned_arc_flips(start:&crate::owned_part_poses::PartFrame,end:[f64;3],
    size:[f64;3],dt:f64,target:&crate::owned_part_scene::Item,shape:i64,offset:SpinGeometry<'_>,
    source:Option<&geometry::FixedGeometry>,inside:bool,next:bool)->usize {
    arc_flips(owned_flight(start,end,size,dt,shape,offset),dt,target,source,inside,next)
}

pub(crate) fn owned_sensor_separates(
    start: &crate::owned_part_poses::PartFrame, end: [f64;3], size: [f64;3], dt: f64,
    target: &crate::owned_part_scene::Item, shape: i64, offset:SpinGeometry<'_>, source:Option<&geometry::FixedGeometry>,
) -> bool {
    // The overlap interval for two translating convex shapes is convex.
    // Rotation and disconnected hulls can instead leave and re-enter.
    if start.angular == [0.;3] && target.hulls.is_none() && source.is_none() { return false; }
    let flight = owned_flight(start, end, size, dt, shape,offset);
    flight_separates(flight, target, dt,source)
}

fn flight_separates(flight: Flight, target: &crate::owned_part_scene::Item, dt: f64,source:Option<&geometry::FixedGeometry>) -> bool {
    let size = flight.part.size;
    let rate = flight.tumble.as_ref().map_or_else(|| len3(flight.angular), |s| s.angular_bounds().0);
    let mut count = (rate * dt / (std::f64::consts::PI / 16.)).ceil().clamp(2., 128.) as usize;
    if target.hulls.is_some() || source.is_some() {
        let width = size.into_iter().fold(f64::INFINITY, f64::min);
        count = count.max((len3(flight.linear)*dt*2./width).ceil().min(128.) as usize);
    }
    let mut cursor = SpinCursor::default();
    (1..count).any(|i| !owned_sensor_overlap(&flight.sample(dt*i as f64/count as f64, &mut cursor).0,target,source))
}

pub(crate) fn owned_sensor_crosses(
    start: &crate::owned_part_poses::PartFrame, end: [f64;3], size: [f64;3], dt: f64,
    target: &crate::owned_part_scene::Item, moving_shape: i64, offset:SpinGeometry<'_>,source:Option<&geometry::FixedGeometry>,
) -> bool {
    let (Some(bounds), Some(shape)) = (target.bounds, target.shape) else { return false };
    let reach = len3(size)*0.5 + 2.*len3(offset.0) + len3(bounds.half_size) + 1e-6;
    if (0..3).any(|i| bounds.center[i] < start.position[i].min(end[i]) - reach
        || bounds.center[i] > start.position[i].max(end[i]) + reach) { return false; }
    let post = Solid { position: bounds.center, rotation: bounds.rotation,
        size: scale3(bounds.half_size, 2.), shape };
    let moving = owned_flight(start, end, size, dt, moving_shape,offset);
    flight_crosses(moving,post,target,dt,source)
}

fn flight_crosses(moving: Flight, post: Solid, target: &crate::owned_part_scene::Item, dt:f64,
    source:Option<&geometry::FixedGeometry>) -> bool {
    if let Some(mesh)=source {
        let other=target.hulls.as_ref().map(|h|geometry::FixedGeometry::from_hulls(h.scaled_to(post.size)));
        return mesh_interval(mesh,other.as_ref(),dt,len3(moving.linear)+moving.sensor_speed_bound(source),
            &mut 0,&mut 256,|t|precise::relative_to(&moving.sample(t,&mut SpinCursor::default()).0,&post));
    }
    if let Some(hulls) = &target.hulls {
        let mesh = geometry::FixedGeometry::from_hulls(hulls.scaled_to(post.size));
        return mesh_interval(&mesh, None, dt, moving.sensor_speed_bound(None) + len3(moving.linear),
            &mut 0, &mut 256, |time| {
                precise::relative_to(&post, &moving.sample(time, &mut SpinCursor::default()).0)
            });
    }
    let fixed = Flight { part: post, center: post.position, angular: [0.;3],
        linear: [0.;3], offset: 0., tumble: None };
    sensor_crosses(moving, fixed, dt)
}

pub(crate) fn translation_flips(part: Solid, end:[f64;3], source:Option<&geometry::FixedGeometry>,
    target:&crate::owned_part_scene::Item, inside:bool, next:bool) -> Option<usize> {
    if source.is_none() && target.hulls.is_none() { return None; }
    let bounds = target.bounds?;
    let post = Solid { position:bounds.center, rotation:bounds.rotation,
        size:scale3(bounds.half_size,2.), shape:target.shape? };
    let reach = len3(part.size)*0.5 + len3(bounds.half_size) + 1e-6;
    if (0..3).any(|i| post.position[i] < part.position[i].min(end[i])-reach ||
        post.position[i] > part.position[i].max(end[i])+reach) { return Some(usize::from(inside!=next)); }
    let mesh = target.hulls.as_ref().map(|h|geometry::FixedGeometry::from_hulls(h.scaled_to(post.size)));
    let runs = geometry::FixedGeometry::translation_runs(&part,source,end,&post,mesh.as_ref())?;
    (2*runs).checked_sub(usize::from(inside)+usize::from(next))
}

// A limb follows the root's pivot, not the chord between its endpoints.
pub(crate) fn character_sensor_flips(
    part: Solid, path: &[crate::live_physics::ContactPoint], target: &crate::owned_part_scene::Item,
    active: bool, overlap: bool, source: Option<&geometry::FixedGeometry>,
) -> usize {
    let (Some(bounds),Some(shape)) = (target.bounds,target.shape) else { return usize::from(active != overlap) };
    let post = Solid { position:bounds.center, rotation:bounds.rotation,
        size:scale3(bounds.half_size,2.), shape };
    let end = path.last().unwrap().position;
    let reach = len3(part.size)*0.5 + len3(bounds.half_size) + 1e-6;
    let pose = |p:&crate::live_physics::ContactPoint| {
        let offset = sub3(part.position,end);
        if p.yaw == 0. {
            return Solid { position:add3(part.position,sub3(p.position,end)), ..part };
        }
        let turn = axis_angle_matrix([0.,1.,0.],p.yaw);
        Solid { position:add3(p.position,mul_mat_vec(&turn,offset)),
            rotation:mul_mat(&turn,&part.rotation), ..part }
    };
    let mut start = pose(&path[0]);
    let mut inside = owned_sensor_overlap(&start,target,source);
    let mut flips = usize::from(active != inside);
    for (i,w) in path.windows(2).enumerate() {
        let to = pose(&w[1]);
        let next = if i+2 == path.len() { overlap } else { owned_sensor_overlap(&to,target,source) };
        let straight = w[0].yaw == w[1].yaw;
        if !straight {
            let flight = Flight { part:start, center:w[0].position,
                linear:sub3(w[1].position,w[0].position), angular:[0.,w[1].yaw-w[0].yaw,0.],
                tumble:None, offset:0. };
            flips += arc_flips(flight,1.,target,source,inside,next);
        } else if let Some(count) = translation_flips(start,to.position,source,target,inside,next) {
            flips += count;
        } else if inside != next {
            flips += 1;
        } else if !inside && (0..3).any(|k|
            post.position[k] < start.position[k].min(to.position[k]) - reach ||
            post.position[k] > start.position[k].max(to.position[k]) + reach) {
            // Translation only: the endpoint envelope bounds the whole segment.
        } else {
            let flight = Flight { part:start, center:w[0].position,
                linear:sub3(w[1].position,w[0].position), angular:[0.,w[1].yaw-w[0].yaw,0.],
                tumble:None, offset:0. };
            let crossed = if inside {
                (target.hulls.is_some() || source.is_some()) && flight_separates(flight,target,1.,source)
            } else {
                flight_crosses(flight,post,target,1.,source)
            };
            if crossed { flips += 2; }
        }
        start = to;
        inside = next;
    }
    flips
}

fn sensor_crosses(a: Flight, b: Flight, dt: f64) -> bool {
    if a.angular == [0.; 3] && b.angular == [0.; 3] {
        return a
            .sample(0., &mut SpinCursor::default())
            .0
            .crosses(
                &b.sample(0., &mut SpinCursor::default()).0,
                scale3(sub3(a.linear, b.linear), dt),
            )
            .unwrap_or(false);
    }
    matches!(cast(a, b, dt, false), Ok(Some(_)))
}

// Separation is invariant under a common rigid transform. Bound its
// change in world space even when the overlap query runs in mesh space;
// an off-axis stationary target does not spin around the moving pivot.
fn sensor_closing_speed(a:Flight, left:Option<&geometry::FixedGeometry>,
    b:Flight, right:Option<&geometry::FixedGeometry>) -> f64 {
    a.sensor_speed_bound(left)+b.sensor_speed_bound(right)+len3(sub3(a.linear,b.linear))
}

impl Flight {
    fn sensor_half(&self, mesh:Option<&geometry::FixedGeometry>) -> [f64;3] {
        let mut half = scale3(self.part.size,0.5);
        if let Some(mesh) = mesh {
            let (lo,hi) = mesh.translated_bounds([0.;3]);
            for i in 0..3 { half[i] = half[i].max(lo[i].abs()).max(hi[i].abs()); }
        }
        half
    }

    fn orbit_radius(&self, half:[f64;3], axis:[f64;3]) -> f64 {
        let offset = sub3(self.part.position,self.center);
        let mut radius = len3(cross3(axis,offset));
        for j in 0..3 {
            let r = &self.part.rotation;
            radius += half[j]*len3(cross3(axis,[r[j],r[j+3],r[j+6]]));
        }
        radius.min(len3(offset)+len3(half))
    }

    fn sensor_speed_bound(&self, mesh:Option<&geometry::FixedGeometry>) -> f64 {
        let speed = len3(self.angular);
        if speed<1e-8 { return 0.; }
        let half = self.sensor_half(mesh);
        if let Some(spin) = &self.tumble {
            return spin.tip_bound(sub3(self.part.position,self.center),
                &self.part.rotation,scale3(half,2.));
        }
        speed*self.orbit_radius(half,scale3(self.angular,speed.recip()))
    }

    // Bound the arc by both the distance a tip can travel and its maximum
    // orbit. Fixed-axis rotation never enlarges the axial projection.
    fn sensor_area(&self, dt:f64, mesh:Option<&geometry::FixedGeometry>) -> Aabb3 {
        let half = self.sensor_half(mesh);
        let part = self.sample(0.,&mut SpinCursor::default()).0;
        let mut ext = world_extents(&part.rotation,half);
        let offset = sub3(part.position,self.pivot(0.));
        let speed = len3(self.angular);
        if let Some(spin) = &self.tumble {
            // FreeSpin's symmetry axes are in the original flight frame,
            // even when this interval starts partway through the flight.
            let travel = spin.tip_bound(sub3(self.part.position,self.center),
                &self.part.rotation,scale3(half,2.))*dt;
            let radius = len3(offset)+len3(half);
            for i in 0..3 { ext[i] = (ext[i]+travel).min(radius+offset[i].abs()); }
        } else if speed>=1e-8 {
            let axis = scale3(self.angular,speed.recip());
            let radius = self.orbit_radius(half,axis);
            let chord = radius*(speed*dt).min(2.);
            for i in 0..3 {
                ext[i] += chord*axis[(i+1)%3].hypot(axis[(i+2)%3]);
            }
        }
        Aabb3::from_center_extents(part.position,ext).swept(scale3(self.linear,dt))
    }

    fn body(b: &SimulatedAssembly, part: Solid) -> Self {
        Self {
            tumble: FreeSpin::new(b, len3(b.ang_vel)),
            offset: 0.,
            part,
            center: b.center(),
            linear: b.lin_vel,
            angular: b.ang_vel,
        }
    }
    fn speed_bound(&self) -> f64 {
        self.sensor_speed_bound(None)
    }
    // Along a fixed separating axis n, a point's rotational velocity
    // projects to (n x omega) dot r. Only use this tighter bound when
    // the angular axis stays fixed for the entire flight.
    fn projected_tip_bound(&self, axis: [f64;3], speed:f64) -> f64 {
        if self.tumble.is_some() || speed==0. { return speed; }
        speed*(len3(cross3(axis,self.angular))/len3(self.angular)).min(1.)
    }
    fn pivot(&self, time: f64) -> [f64; 3] {
        add3(self.center, scale3(self.linear, time + self.offset))
    }
    fn velocity(&self, time: f64, point: [f64; 3], angular: [f64; 3]) -> [f64; 3] {
        add3(self.linear, cross3(angular, sub3(point, self.pivot(time))))
    }
    fn sample(&self, time: f64, cursor: &mut SpinCursor) -> (Solid, [f64; 3]) {
        let speed = len3(self.angular);
        let elapsed = time + self.offset;
        if elapsed == 0. {
            return (self.part, self.angular);
        }
        if speed < 1e-8 {
            return (
                Solid {
                    position: add3(self.part.position, scale3(self.linear, elapsed)),
                    ..self.part
                },
                self.angular,
            );
        }
        let (step, angular) = self
            .tumble
            .as_ref()
            .and_then(|spin| {
                let (rotation, w) = spin.sample_from(elapsed, cursor)?;
                Some((mul_mat(&rotation, &transpose_mat(&spin.rotation)), w))
            })
            .unwrap_or_else(|| {
                (
                    axis_angle_matrix(scale3(self.angular, 1. / speed), speed * elapsed),
                    self.angular,
                )
            });
        (
            Solid {
                position: add3(
                    self.pivot(time),
                    mul_mat_vec(&step, sub3(self.part.position, self.center)),
                ),
                rotation: mul_mat(&step, &self.part.rotation),
                ..self.part
            },
            angular,
        )
    }
}

// Tangential impulse with a compensating normal component so friction
// cannot change the separating speed already chosen by restitution.
fn owned_drag(frame: &mut crate::owned_part_poses::PartFrame, response:impl Fn([f64;3])->[f64;3],
    arm: [f64;3], n: [f64;3], friction: f64, normal_impulse: f64, belt: [f64;3]) {
    if friction <= 0. { return; }
    let velocity = add3(sub3(frame.linear,belt),cross3(frame.angular,arm));
    let slide = sub3(velocity,scale3(n,dot3(velocity,n)));
    let speed = len3(slide);
    if speed <= 1e-10 { return; }
    let tangent = scale3(slide,-1./speed);
    let spin = |axis| {
        let local = mul_mat_vec(&transpose_mat(&frame.rotation),cross3(arm,axis));
        mul_mat_vec(&frame.rotation,response(local))
    };
    let normal_arm = cross3(arm,n);
    let normal_spin = spin(n);
    let compliance = 1.+dot3(normal_arm,normal_spin);
    let projected = |dir| {
        let turn = spin(dir);
        let coupling = dot3(normal_arm,turn)/compliance;
        (sub3(dir,scale3(n,coupling)),sub3(turn,scale3(normal_spin,coupling)),coupling)
    };
    let (mut axis,mut turn,mut coupling) = projected(tangent);
    let mut resistance = 1.+dot3(cross3(arm,tangent),turn);
    // An eccentric impact couples the two tangent directions. Eliminate
    // the perpendicular slip while preserving the normal rebound, then
    // bound the combined tangential impulse by the final normal load.
    let across = cross3(n,tangent);
    let cross = dot3(cross3(arm,across),turn);
    let mut length = 1.;
    if cross.abs()>1e-12 {
        let (side,twist,extra) = projected(across);
        let lateral = 1.+dot3(cross3(arm,across),twist);
        let sticking = -cross/lateral;
        let mut ratio = sticking;
        // Sliding friction must oppose the *remaining* slip. Simply
        // shortening the sticking impulse leaves a sideways component.
        // Parameterize the direction by ratio = sticking*t. Eliminating
        // impulse magnitude using the friction cone leaves one scalar
        // equation, bracketed by t=0 (free slip) and t=1 (sticking).
        let budget = friction*normal_impulse;
        let mut t = 1.;
        let mut low = 0.;
        let mut high = 1.;
        for _ in 0..32 {
            let norm = 1_f64.hypot(ratio);
            let cone = norm+friction*(coupling+ratio*extra);
            let along = resistance+ratio*cross;
            let error = speed*t*cone-budget*(lateral*(1.-t)+t*along);
            if (t == 1. && error <= 0.) || error.abs() <= 1e-12*speed { break; }
            if error > 0. { high = t; } else { low = t; }
            let slope = speed*(cone+ratio*(ratio/norm+friction*extra))
                -budget*(along-lateral+ratio*cross);
            let next = t-error/slope;
            t = if low < next && next < high { next } else { (low+high)*0.5 };
            ratio = sticking*t;
        }
        axis = add3(axis,scale3(side,ratio));
        turn = add3(turn,scale3(twist,ratio));
        coupling += ratio*extra;
        resistance += ratio*cross;
        length = 1_f64.hypot(ratio);
    }
    let limit = friction*normal_impulse/(length+friction*coupling).max(1e-10);
    let drag = (speed/resistance).min(limit);
    frame.linear = add3(frame.linear,scale3(axis,drag));
    frame.angular = add3(frame.angular,scale3(turn,drag));
}

/// For a translating box the entire contact patch closes at the same
/// speed. Choose the pressure point minimizing angular response: the
/// center projection if supported, otherwise the closest edge in the
/// inverse-inertia metric. This avoids artificial spin on partial floors.
pub(crate) fn owned_box_impact(
    frame: &mut crate::owned_part_poses::PartFrame,
    size: [f64; 3],
    fixed: rove_client_core::physics::OrientedBox,
    n: [f64; 3],
    bounce: f64,
    friction: f64,
    loads: &crate::owned_part_dynamics::Loads,
    index: usize,
) -> bool {
    let speed = -dot3(frame.linear, n);
    if speed <= 1e-9 { return false; }
    let part = Solid { position: frame.position, rotation: frame.rotation, size, shape: 1 };
    let obstacle = Solid { position: fixed.center, rotation: fixed.rotation,
        size: scale3(fixed.half_size, 2.), shape: 1 };
    let inverse = transpose_mat(&frame.rotation);
    let moments: [f64; 3] = std::array::from_fn(|i|
        (size[(i+1)%3].powi(2) + size[(i+2)%3].powi(2)) / 12.);
    let torque = |r| mul_mat_vec(&inverse, cross3(r, n));
    let response = |t: [f64;3]| std::array::from_fn(|i| t[i] / moments[i]);
    let mut first = None;
    let mut prev = [0.;3];
    let mut best = f64::INFINITY;
    let mut selected = [0.;3];
    let mut arm = [0.;3];
    let mut edge = |a, b| {
        let start = torque(a);
        let delta = torque(sub3(b, a));
        let slope = response(delta);
        let denom = dot3(delta, slope);
        let u = if denom > 0. { (-dot3(start, slope) / denom).clamp(0.,1.) } else { 0. };
        let t = add3(start, scale3(delta, u));
        let cost = dot3(t, response(t));
        if cost < best {
            best = cost;
            selected = t;
            arm = add3(a,scale3(sub3(b,a),u));
        }
    };
    poly::face_points(frame.position, n, &part, &obstacle, |p| {
        if first.is_some() { edge(prev, p); } else { first = Some(p); }
        prev = p;
    });
    if let Some(p) = first {
        let foot = add3(frame.position, scale3(n, dot3(p, n)));
        let local = mul_mat_vec(&transpose_mat(&fixed.rotation), sub3(foot, fixed.center));
        if (0..3).all(|i| local[i].abs() <= fixed.half_size[i] + 1e-7) { return false; }
        edge(prev, p);
    } else {
        let Some((face, _)) = round::member_contact(&part, &obstacle, frame.linear) else { return false };
        arm = sub3(face.point, frame.position);
        selected = torque(arm);
        best = dot3(selected, response(selected));
    }
    if best <= 1e-16 { return false; }
    let impulse = speed * (1. + bounce) / (1. + best);
    frame.linear = add3(frame.linear, scale3(n, impulse));
    frame.angular = scale3(mul_mat_vec(&frame.rotation, response(selected)), impulse);
    let belt = loads.belt(index,add3(frame.position,arm),n);
    owned_drag(frame,response,arm,n,friction,impulse,belt);
    true
}

#[test]
fn spherical_support_excludes_empty_bounds_corners() {
    let part = Solid {
        position: [10.,20.,30.], size: [4.,6.,8.], shape: 0,
        rotation: [0.,-1.,0.,1.,0.,0.,0.,0.,1.],
    };
    assert!(!supports_foot(&part,[11.5,21.5,30.],1e-6));
    assert!(supports_foot(&part,[11.2,21.6,30.],1e-6));
    assert!(supports_foot(&part,part.position,0.));
    assert!(!supports_foot(&part,[10.,20.,32.001],1e-6));
}

fn supports_foot(fixed: &Solid, foot: [f64;3], tolerance: f64) -> bool {
    let offset = sub3(foot,fixed.position);
    let half = scale3(fixed.size,0.5);
    if fixed.shape == 1 {
        let local = mul_mat_vec(&transpose_mat(&fixed.rotation),offset);
        return (0..3).all(|i| local[i].abs() <= half[i]+tolerance);
    }
    round::surface_distance(offset,&fixed.rotation,half,fixed.shape as u8).1 <= tolerance
}

// The center is outside the support hull iff all contact rays fit in
// an open half-plane. Keep the two extreme rays around a fixed anchor
// instead of storing and sorting every clipped triangle vertex.
#[derive(Default)]
pub(super) struct SupportSpan {
    anchor: Option<[f64;2]>,
    left: [f64;2],
    right: [f64;2],
    contains: bool,
    area: bool,
}

impl SupportSpan {
    fn add(&mut self, p: [f64;2]) {
        if self.balanced() { return; }
        if p == [0.;2] {
            self.contains = true;
            return;
        }
        let Some(a) = self.anchor else {
            self.anchor = Some(p);
            self.left = p;
            self.right = p;
            return;
        };
        let cross = |u:[f64;2], v:[f64;2]| u[0]*v[1]-u[1]*v[0];
        let side = cross(a,p);
        if side == 0. {
            if a[0]*p[0]+a[1]*p[1] < 0. { self.contains = true; }
            return;
        }
        self.area = true;
        if side > 0. && cross(self.left,p)>0. { self.left = p; }
        if side < 0. && cross(self.right,p)<0. { self.right = p; }
        if cross(self.right,self.left) <= 0. { self.contains = true; }
    }

    pub(super) fn balanced(&self) -> bool { self.contains && self.area }
}

#[test]
fn streaming_support_span_matches_polygon_for_permuted_contacts() {
    let mut seed = 23_u64;
    for count in 0..24 {
        for _ in 0..200 {
            let mut sample = || {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                ((seed >> 32) % 9) as f64 - 4.
            };
            let mut points: Vec<_> = (0..count).map(|_| [sample(),0.,sample()]).collect();
            let hull = round::convex_boundary(points.clone());
            let expected = hull.len() >= 4 && hull.windows(2).all(|p| cross3(p[0],p[1])[1] <= 1e-10);
            for _ in 0..2 {
                let mut span = SupportSpan::default();
                for &[x,_,z] in &points { span.add([x,z]); }
                assert_eq!(span.balanced(),expected,"{points:?}");
                points.reverse();
            }
        }
    }
}

// A gap below the center is stable if the clipped support polygon
// surrounds its projection. Work in the plane of the contact, not XZ.
pub(super) fn spans_center<'a>(part: &Solid, center:[f64;3], n: [f64;3],
    source: Option<&geometry::FixedGeometry>,
    tiles: impl Iterator<Item=(Solid,Option<&'a geometry::FixedGeometry>,[f64;3])>) -> bool {
    let mut span = SupportSpan::default();
    extend_span(&mut span, part, center, n, source, tiles);
    span.balanced()
}

pub(super) fn extend_span<'a>(span: &mut SupportSpan, part: &Solid, center:[f64;3], n: [f64;3],
    source: Option<&geometry::FixedGeometry>,
    tiles: impl Iterator<Item=(Solid,Option<&'a geometry::FixedGeometry>,[f64;3])>) {
    let seed = if n[0].abs()<0.8 { [1.,0.,0.] } else { [0.,0.,1.] };
    let z = normalize3(cross3(seed,n));
    let x = cross3(n,z);
    for (tile,target,point) in tiles {
        if span.balanced() { break; }
        support_points(part, center, n, source, &tile, target, point,
            |r| span.add([dot3(r,x),dot3(r,z)]));
    }
}

pub(super) fn support_points(part: &Solid, center: [f64;3], n: [f64;3],
    source: Option<&geometry::FixedGeometry>, tile: &Solid, target: Option<&geometry::FixedGeometry>,
    point: [f64;3], mut emit: impl FnMut([f64;3])) {
    match (source,target) {
        (None,None) if part.shape==2 || tile.shape==2 => {
            if let Some((face,_)) = round::member_contact(part,tile,[0.;3]) {
                drum::boundary(part,tile,face,[0.;3],|p| emit(sub3(p,center)));
            }
        }
        (None,None) => { poly::face_points(center,n,part,tile,emit); }
        (Some(mesh),None) => {
            let local = precise::relative_to(part,tile);
            let inv = transpose_mat(&part.rotation);
            let origin = mul_mat_vec(&inv,sub3(point,part.position));
            let axis = mul_mat_vec(&inv,scale3(n,-1.));
            let pivot = mul_mat_vec(&inv,sub3(center,part.position));
            box_contact::mesh_patch(&local,mesh,origin,axis,Some(pivot),|p| {
                emit(add3(sub3(part.position,center),mul_mat_vec(&part.rotation,p)));
            });
        }
        (None,Some(mesh)) => {
            box_contact::mesh_patch(part,mesh,point,n,Some(center),|p| emit(sub3(p,center)));
        }
        (Some(mesh),Some(fixed)) => {
            let offset = sub3(point,center);
            box_contact::oriented_mesh_patch(mesh,fixed,point,n,part.position,part.rotation,
                |p| emit(add3(offset,p)));
        }
    }
}

// A rigid surface split into tiles still has one friction footprint.
// Compare velocities at a common point (not each tile's center) and
// their in-plane rotation, which together determine the full slip field.
pub(crate) fn shared_footprint(loads:&crate::owned_part_dynamics::Loads, foot:[f64;3], n:[f64;3],
    mut tiles:impl Iterator<Item=usize>, impact:bool) -> bool {
    let Some(first) = tiles.next() else { return false };
    let material = |i| loads.contacts.get(i).copied().unwrap_or_default();
    let yaw = |i| loads.belts.iter().find(|b| b.index==i).map_or(0.,|b|dot3(b.angular,n));
    let (mu,e) = material(first);
    let speed = loads.belt(first,foot,n);
    let spin = yaw(first);
    tiles.all(|i| {
        let (other,bounce) = material(i);
        other==mu && (!impact || bounce==e) && (yaw(i)-spin).abs()<1e-9
            && len3(sub3(loads.belt(i,foot,n),speed))<1e-8
    })
}

#[derive(Default)]
struct OwnedTwist {
    cap: f64,
    weighted_speed: f64,
}

impl OwnedTwist {
    fn add(&mut self, loads: &crate::owned_part_dynamics::Loads, index: usize, n: [f64;3],
        area: f64, budget: f64, drag: f64, moment: f64) {
        if drag >= budget*(1.-1e-12) { return; }
        let cap = round::twist_limit(area,budget,drag)/moment;
        self.accumulate(loads,index,n,cap);
    }

    fn line(&mut self, loads:&crate::owned_part_dynamics::Loads, index:usize, n:[f64;3],
        length:f64, budget:f64, drag:f64, moment:f64) {
        if drag >= budget*(1.-1e-12) { return; }
        let cap = round::line_twist_limit(length,budget,drag)/moment;
        self.accumulate(loads,index,n,cap);
    }

    fn accumulate(&mut self, loads:&crate::owned_part_dynamics::Loads, index:usize, n:[f64;3], cap:f64) {
        let speed = loads.belts.iter().find(|b| b.index==index).map_or(0.,|b| dot3(b.angular,n));
        self.cap += cap;
        self.weighted_speed += cap*speed;
    }

    fn correction(&self, speed: f64, dt: f64) -> f64 {
        if self.cap <= 0. { return 0.; }
        ((self.weighted_speed/self.cap-speed)/dt).clamp(-self.cap,self.cap)
    }
}

pub(super) fn mesh_pair_contact(p:&Solid,source:&geometry::FixedGeometry,target:&geometry::FixedGeometry)
    ->Option<(summaries::Face,f64)> {
    if let Some(hit) = box_contact::mesh_boxes(p,source,target) {
        return Some(hit);
    }
    let axis=target.surface_from(p.position,&mut 0).map_or([0.,1.,0.],|v|v.0);
    for retreat in [1e-4,0.05] {
        let probe=Solid{position:add3(p.position,scale3(axis,retreat)),..*p};
        let posed = source.at_pose(&probe);
        let Some((travel,point,n))=posed
            .sweep_mesh(target,scale3(axis,-retreat-2e-6)).ok()? else { break };
        let cosine=dot3(axis,n);
        if cosine<=1e-7 {continue;}
        let depth=(retreat-travel)*cosine;
        let shift = sub3(scale3(n,depth),scale3(axis,retreat));
        return Some((box_contact::translated_mesh_pair_face(&posed,target,point,n,shift),depth));
    }
    // A short probe can start inside the other hull or miss an
    // off-center contact. Recover the actual separating face instead.
    let posed = source.at_pose(p);
    let (point,n,depth) = posed.hull_exit(target)?;
    Some((box_contact::translated_mesh_pair_face(&posed,target,point,n,scale3(n,depth)),depth))
}

pub(super) fn moving_mesh_contact(p:&Solid,mesh:&geometry::FixedGeometry,other:&Solid)
    ->Option<(summaries::Face,f64)> {
    let local=precise::relative_to(p,other);
    let (mut face,depth)=owned_mesh_contact(&local,mesh)?;
    face.point=add3(p.position,mul_mat_vec(&p.rotation,face.point));
    face.normal=scale3(mul_mat_vec(&p.rotation,face.normal),-1.);
    Some((face,depth))
}

pub(super) fn owned_mesh_contact(part:&Solid,mesh:&geometry::FixedGeometry)->Option<(summaries::Face,f64)> {
    owned_mesh_patch(part,mesh, |_| {})
}

fn owned_mesh_patch(part:&Solid,mesh:&geometry::FixedGeometry,mut emit:impl FnMut([f64;3]))
    ->Option<(summaries::Face,f64)> {
    if let Some(hit)=precise::overlap_patch(part,mesh,&mut emit) {return Some(hit);}
    // A flush face has no penetration normal. Probe back from outside
    // along the nearest separating direction without moving the body.
    let (axis,_)=mesh.surface_from(part.position,&mut 0)?;
    let mut probe=*part;
    probe.position=add3(part.position,scale3(axis,1e-4));
    let (travel,point,n)=mesh.cast(&probe,scale3(axis,-1.02e-4)).ok()??;
    let cosine=dot3(axis,n);
    if cosine<=1e-7 {return None;}
    Some((box_contact::mesh_patch(part,mesh,point,n,None,emit),(1e-4-travel)*cosine))
}

/// Advance an isolated box up to its first static contact. Unit mass is
/// sufficient: the inverse mass cancels from the normal impulse.
pub(crate) fn owned_box_flight(
    frame: &mut crate::owned_part_poses::PartFrame,
    size: [f64; 3],
    mut acceleration: [f64; 3],
    local_angular_accel: [f64; 3],
    moment_time: Option<f64>,
    dt: f64,
    surfaces: &[rove_client_core::physics::OrientedSurface],
    loads: &crate::owned_part_dynamics::Loads,
) -> Result<f64, &'static str> {
    let shape = match loads.primitive.unwrap_or(1) {
        5 if size[0]==size[1] && size[1]==size[2] => 0,
        shape => shape,
    };
    let part = Solid { position: frame.position, rotation: frame.rotation, size, shape };
    let (center,tensor) = owned_inertia(&part,(loads.center_offset(),loads.mesh_tensor.as_deref()));
    let moments:[f64;3] = std::array::from_fn(|i|tensor[i][i]);
    // Match the midpoint angular velocity used by the swept sensor path.
    let kick = mul_mat_vec(&frame.rotation, local_angular_accel);
    let mid = add3(frame.angular, scale3(kick, 0.5 * dt));
    let hull=|index:usize|loads.hulls.binary_search_by_key(&index,|p|p.0).ok().map(|k|loads.hulls[k].1.as_ref());
    let obstacle = |index: usize| {
        let b = surfaces[index].bounds;
        Solid { position: b.center, rotation: b.rotation, size: scale3(b.half_size, 2.),
            shape: loads.shapes.get(index).copied().unwrap_or(1) as i64 }
    };
    let supports=|i,foot,tolerance|match hull(i) {
        Some(mesh)=>mesh.supports_point(foot,tolerance),
        None=>supports_foot(&obstacle(i),foot,tolerance),
    };
    let source=loads.moving_mesh.as_deref();
    let axle_limits = |pose: &Solid, axle, index, face: summaries::Face| {
        let offset = dot3(sub3(face.point,pose.position),axle);
        let mut lo = offset-face.length*0.5;
        let mut hi = offset+face.length*0.5;
        if let Some(mesh) = hull(index).filter(|_| source.is_none() && face.length>0.) {
            box_contact::mesh_patch(pose,mesh,face.point,face.normal,None,|p| {
                let x = dot3(sub3(p,pose.position),axle);
                lo = lo.min(x);
                hi = hi.max(x);
            });
        }
        (lo,hi)
    };
    let member_with_hull=|i,p:&Solid,velocity,target|match (source,target) {
        (None,None)=>round::member_contact(p,&obstacle(i),velocity),
        (None,Some(mesh))=>owned_mesh_contact(p,mesh),
        (Some(mesh),None)=>moving_mesh_contact(p,mesh,&obstacle(i)),
        (Some(moving),Some(fixed))=>mesh_pair_contact(p,moving,fixed),
    };
    let member = |i,p:&Solid,velocity| member_with_hull(i,p,velocity,hull(i));
    // Capture the outer endpoints while clipping the roller line. In
    // particular, don't re-scan the original pose when an overlap was
    // measured on the penetration-corrected pose.
    let support_contact = |i,p:&Solid,velocity,axis| {
        let mut limits = (f64::INFINITY,f64::NEG_INFINITY);
        let target = hull(i);
        let (face,depth) = if let Some(mesh) = target.filter(|_| source.is_none() && matches!(shape, 2 | 5)) {
            owned_mesh_patch(p,mesh,|point| {
                let offset = dot3(sub3(point,p.position),axis);
                limits.0 = limits.0.min(offset);
                limits.1 = limits.1.max(offset);
            })?
        } else {
            member_with_hull(i,p,velocity,target)?
        };
        if face.length > 0. && limits.0 > limits.1 {
            let offset = dot3(sub3(face.point,p.position),axis);
            limits = (offset-face.length*0.5,offset+face.length*0.5);
        }
        Some((face,depth,limits))
    };
    // A flat patch supporting the center can balance a normal load without
    // torque. Yaw around that normal leaves the support height unchanged.
    // Recheck every substep so a departing body immediately loses support.
    let mut resting = Vec::new();
    let mut patches = Vec::new();
    let mut round_contacts = Vec::new();
    let mut traction = [0.;3];
    // Cylinder axles run along local X, circular capsule barrels along Y.
    // Only the straight section can sustain a line of pressure.
    let capsule = shape==5 && size[0]==size[2] && size[1]>size[0];
    let barrel = shape==2 || capsule;
    let axle_of = |p:&Solid| if capsule {col1(&p.rotation)} else {col0(&p.rotation)};
    let roller_moments = if capsule {[moments[1],moments[0],moments[2]]} else {moments};
    let radius = if shape==0 {size[0].min(size[1]).min(size[2])*0.5}
        else if capsule {size[0]*0.5} else {size[1].min(size[2])*0.5};
    let axle = axle_of(&part);
    for index in 0..surfaces.len() {
        let Some((face, depth, limits)) = support_contact(index,&part,frame.linear,axle) else { continue };
        let n = face.normal;
        let rolling = barrel && dot3(axle,n).abs()<1e-7 && face.length>1e-7
            && dot3(cross3(mid,axle),n).abs()<1e-8;
        if (shape==0 || rolling) && depth <= 0.05 && dot3(frame.linear,n).abs() <= 1e-8 {
            round_contacts.push((index,face,limits));
            continue;
        }
        if face.area <= 0. || depth > 0.05 || dot3(frame.linear, n).abs() > 1e-8
            || len3(cross3(mid, n)) > 1e-8 { continue; }
        let local = mul_mat_vec(&transpose_mat(&part.rotation), n);
        let (foot,inertia) = if source.is_some() || matches!(shape,3|4) || center!=part.position {
            let foot = sub3(center,scale3(n,dot3(sub3(center,face.point),n)));
            if !supports_foot(&part,foot,1e-6) { continue; }
            (foot,dot3(local,geometry::assembly_inertia::multiply(tensor,local)))
        } else {
            let Some(axis) = local.iter().position(|v| v.abs() >= 1. - 1e-10) else { continue };
            (sub3(part.position,scale3(n,size[axis]*0.5)),moments[axis])
        };
        let centered = supports(index,foot,1e-6) && source.is_none_or(|mesh|
            mesh.supports_point(mul_mat_vec(&transpose_mat(&part.rotation),sub3(foot,part.position)),1e-6));
        patches.push((index,face,foot,inertia,centered));
    }
    for &(index,face,_) in &round_contacts {
        if resting.contains(&index) { continue; }
        let n = face.normal;
        let rolling = barrel;
        let moments = roller_moments;
        let plane = || round_contacts.iter().filter(|(_,p,_)| dot3(n,p.normal)>1.-1e-8
            && dot3(n,sub3(p.point,face.point)).abs()<1e-6);
        let mut total = 0.;
        let (mut lo,mut hi) = (f64::INFINITY,f64::NEG_INFINITY);
        for &(_,p,(left,right)) in plane() {
            lo = lo.min(left);
            hi = hi.max(right);
            total += if rolling { p.length } else { 1. };
        }
        // A gap can support an axle, but a single overhanging end must tip.
        if rolling && (lo>1e-7 || hi< -1e-7) { continue; }
        let load = (-dot3(acceleration,n)).max(0.);
        acceleration = add3(acceleration,scale3(n,load));
        let free_spin = add3(frame.angular,scale3(add3(kick,traction),dt));
        let free = add3(frame.linear,scale3(acceleration,dt));
        let foot = sub3(part.position,scale3(n,radius));
        let shared = rolling && (total==face.length ||
            shared_footprint(loads,foot,n,plane().map(|p|p.0),false));
        let mut twist = OwnedTwist::default();
        for &(index,face,_) in plane() {
            resting.push(index);
            if load<=0. { continue; }
            let share = if rolling { face.length/total } else { 1./total };
            let offset = if rolling && !shared { dot3(sub3(face.point,part.position),axle) } else { 0. };
            let arm = add3(scale3(n,-radius),scale3(axle,offset));
            // Along the cylinder axle the pressure center can shift to
            // balance pitch. Only transverse slip drives axial rotation.
            let point = if shared {foot} else {face.point};
            let slip = sub3(add3(free,cross3(free_spin,arm)),loads.belt(index,point,n));
            let tangent = sub3(slip,scale3(n,dot3(slip,n)));
            let mu = loads.contacts.get(index).map_or(0.,|p| p.0);
            let limit = mu*load;
            if shared {
                if let Some((push,tilt)) = round::axle_tip(axle,n,scale3(tangent,1./dt),radius,moments[1],moments[0],lo,hi,load,mu) {
                    acceleration = add3(acceleration,scale3(push,share));
                    traction = add3(traction,scale3(tilt,share));
                    continue;
                }
            }
            let response = 1.+radius*radius/moments[0]+offset*offset/moments[1];
            let axial = if rolling { scale3(axle,dot3(tangent,axle)) } else { [0.;3] };
            let request = add3(axial,scale3(sub3(tangent,axial),1./response));
            let drag = scale3(request,-share*(limit/len3(request).max(1e-12)).min(1./dt));
            acceleration = add3(acceleration,drag);
            if shared { twist.line(loads,index,n,total,share*limit,len3(drag),moments[1]); }
            let torque = cross3(arm,drag);
            let turn = if rolling {
                add3(scale3(axle,dot3(torque,axle)/moments[0]),scale3(n,dot3(torque,n)/moments[1]))
            } else { scale3(torque,1./moments[0]) };
            traction = add3(traction,turn);
        }
        if shared { traction = add3(traction,scale3(n,twist.correction(dot3(free_spin,n),dt))); }
    }
    for &(index,face,foot,inertia,centered) in &patches {
        if resting.contains(&index) { continue; }
        let n = face.normal;
        let same_plane = || patches.iter().filter(|(_,f,_,_,_)|
            dot3(f.normal,n) > 1.-1e-8 && dot3(sub3(f.point,face.point),n).abs()<1e-6);
        if !centered {
            if same_plane().any(|p| p.4) { continue; }
            if source.is_none() && hull(index).is_none() && same_plane().count()<2 { continue; }
            if !spans_center(&part,center,n,source,same_plane().map(|p|
                (obstacle(p.0),hull(p.0),p.1.point))) { continue; }
        }
        let area: f64 = same_plane().map(|(_,f,_,_,_)| f.area).sum();
        let shared = area>face.area && shared_footprint(loads,foot,n,same_plane().map(|p|p.0),false);
        let load = dot3(acceleration, n);
        if load < 0. { acceleration = sub3(acceleration, scale3(n, load)); }
        let load = if n[1]>1.-1e-9 { load-loads.stack_pressure } else { load };
        let free = acceleration;
        let mut twist = OwnedTwist::default();
        for &(index,patch,_,_,_) in same_plane() {
            resting.push(index);
            let mu = loads.contacts.get(index).map_or(0., |pair| pair.0);
            if load >= 0. || mu <= 0. { continue; }
            // Sample all coplanar patches against the same free velocity.
            // Their weighted impulses add, but opposing belts produce a
            // couple about the support normal rather than lateral drift.
            let point = if shared || patch.area == area { foot } else { patch.point };
            let arm = sub3(point,foot);
            let relative = sub3(add3(frame.linear,cross3(mid,arm)),loads.belt(index,point,n));
            if shape==2 && (shared || patch.area==area) {
                let slip = add3(scale3(relative,1./dt),free);
                if let Some((push,turn)) = round::rim_tip(n,slip,size[0]*0.5,size[1].min(size[2])*0.5,
                    moments[1],area,-load,mu) {
                    acceleration = add3(acceleration,scale3(push,patch.area/area));
                    traction = add3(traction,scale3(turn,patch.area/area));
                    continue;
                }
            }
            let mut driven = free;
            crate::owned_part_dynamics::support_drag(&mut driven,relative,dt,n,-mu*load);
            let force = scale3(sub3(driven,free),patch.area/area);
            acceleration = add3(acceleration,force);
            traction = add3(traction,scale3(n,dot3(cross3(arm,force),n)/inertia));
            // A flat patch can transmit a couple even at zero center slip.
            // Charge translation first, then use the remaining friction
            // ellipse for twist, sharing one angular speed across tiles.
            let budget = -mu*load*patch.area/area;
            twist.add(loads,index,n,if shared {area} else {patch.area},budget,len3(force),inertia);
        }
        let free_spin = dot3(add3(frame.angular,scale3(add3(kick,traction),dt)),n);
        traction = add3(traction,scale3(n,twist.correction(free_spin,dt)));
    }
    let mid = add3(mid,scale3(traction,0.5*dt));
    let body = Flight {
        part,
        tumble: FreeSpin::from_tensor(frame.rotation, mid, tensor, len3(mid)),
        center, offset: 0.,
        linear: add3(frame.linear, scale3(acceleration, 0.5 * dt)),
        angular: mid,
    };
    let mut elapsed = dt;
    let mut contact = None;
    for (index, surface) in surfaces.iter().enumerate() {
        if resting.contains(&index) { continue; }
        let b = surface.bounds;
        let fixed = Flight {
            part: obstacle(index),
            center: b.center, offset: 0., tumble: None, linear: [0.;3], angular: [0.;3],
        };
        let mesh=hull(index);
        let hit = match (source,mesh) {
            (_,Some(mesh))=>cast_mesh(body,mesh,elapsed,None,source),
            (Some(moving),None)=>cast_mesh(body,moving,elapsed,Some(fixed),None),
            (None,None)=>cast(body,fixed,elapsed,true),
        }.and_then(|hit| {
            // The cast uses midpoint velocity. Gravity can make that
            // velocity close at t=0 even when the actual contact is
            // tangent and the rotating corner is about to lift away.
            // Resolve those contacts on the arc, not repeatedly at t=0.
            if let Some((time, face)) = hit {
                if time <= 1e-12 && dot3(acceleration, face.normal) < 0. {
                    let n = face.normal;
                    let closing = |r| dot3(add3(frame.linear, cross3(frame.angular, r)), n);
                    let mut speed = closing(sub3(face.point, center));
                    if mesh.is_none() && source.is_none() {
                        poly::face_points(center, n, &part, &fixed.part, |r| {
                            speed = speed.min(closing(r));
                        });
                    }
                    if speed >= -1e-9 { return Err(()); }
                }
            }
            Ok(hit)
        }).or_else(|_| {
            // After an inelastic impact normal speed is zero. Conservative
            // advancement can stall at that tangent. Check the remaining
            // arc in fractions of the narrower feature, including the end.
            let width = size.into_iter().chain(fixed.part.size).fold(f64::INFINITY, f64::min);
            let travel = (body.speed_bound() + len3(body.linear)) * elapsed;
            let count = (travel * 8. / width).ceil().max(1.) as usize;
            // Preserve the sampling density on fast, thin contacts. Advance
            // only the checked prefix; the bounded flight loop will cast
            // the remainder again. A later hit on a previous surface no
            // longer belongs to this shortened interval.
            let count = if count > 256 {
                let prefix = elapsed * (256. / count as f64);
                if prefix <= 1e-12 { return Err("rotation_cast_unresolved"); }
                elapsed = prefix;
                contact = None;
                256
            } else { count };
            let mut cursor = SpinCursor::default();
            for i in 1..=count {
                let time = elapsed * (i as f64 / count as f64);
                let (pose, angular) = body.sample(time, &mut cursor);
                let Some((face, _)) = member(index,&pose,[0.;3]) else { continue };
                let velocity = body.velocity(time, face.point, angular);
                if dot3(velocity, face.normal) < -1e-9 { return Ok(Some((time, face))); }
            }
            Ok(None)
        })?;
        if let Some((time, face)) = hit {
            elapsed = time;
            contact = Some((face, fixed.part, index));
        }
    }
    let (pose, spin) = body.sample(elapsed, &mut SpinCursor::default());
    frame.position = pose.position;
    frame.rotation = orthonormalize(pose.rotation);
    // Remove the unused portion of the midpoint kick on early impact.
    // A world torque does not turn with the body between the two
    // half-kicks. Reproject it using the final pose and lever arm.
    let final_accel = moment_time.map_or(local_angular_accel, |t|
        loads.moments_at(&frame.rotation,t,dt,&mut [0.;3]));
    let spin = add3(spin, scale3(add3(mul_mat_vec(&frame.rotation, final_accel),traction), elapsed - 0.5 * dt));
    frame.angular = spin;
    frame.linear = add3(frame.linear, scale3(acceleration, elapsed));
    if let Some((face, fixed, index)) = contact {
        let n = face.normal;
        // At a seam, solving one half of a flat impact first can tip the
        // other half into the floor, producing repeated zero-time casts.
        // Rebuild the entire footprint at the common time of impact.
        let speed = -dot3(frame.linear,n);
        if surfaces.len()>1 && speed>0. && (shape==0 || barrel) {
            let moments = roller_moments;
            let axle = axle_of(&pose);
            let cap = shape==2 && face.area>0. && len3(cross3(axle,n))<1e-8 && len3(cross3(spin,n))<1e-8;
            let side = barrel && face.length>1e-7 && dot3(axle,n).abs()<1e-8
                && dot3(cross3(spin,axle),n).abs()<1e-8;
            if shape==0 || cap || side {
                let height = if cap { size[0]*0.5 } else { radius };
                let foot = sub3(frame.position,scale3(n,height));
                let mut hits = Vec::new();
                let mut total = 0.;
                let (mut lo,mut hi) = (f64::INFINITY,f64::NEG_INFINITY);
                for i in 0..surfaces.len() {
                    let Some((p,depth,(left,right))) = support_contact(i,&pose,frame.linear,axle) else { continue };
                    if depth.abs()>2e-6 || dot3(n,p.normal)<1.-1e-8 { continue; }
                    let weight = if cap { p.area } else if side { p.length } else { 1. };
                    if weight<=1e-9 { continue; }
                    lo = lo.min(left);
                    hi = hi.max(right);
                    total += weight;
                    hits.push((i,p,weight));
                }
                if hits.len()>1 {
                    let mut dv = [0.;3];
                    let mut dw = [0.;3];
                    let mut twist = OwnedTwist::default();
                    let shared = (cap || side) && shared_footprint(loads,foot,n,hits.iter().map(|p|p.0),true);
                    for &(i,p,weight) in &hits {
                        let share = weight/total;
                        let (mu,e) = loads.contacts.get(i).copied().unwrap_or_default();
                        let normal = speed*(1.+super::contact_restitution(speed,e));
                        let point = if shared {foot} else {p.point};
                        let arm = sub3(point,frame.position);
                        let slip = sub3(add3(frame.linear,cross3(spin,arm)),loads.belt(i,point,n));
                        let tangent = sub3(slip,scale3(n,dot3(slip,n)));
                        if shared && cap {
                            if let Some((push,turn)) = round::rim_tip(n,tangent,height,radius,moments[1],total,normal,mu) {
                                frame.linear = add3(frame.linear,add3(scale3(n,normal),push));
                                frame.angular = add3(spin,turn);
                                return Ok(elapsed);
                            }
                        }
                        if shared && side {
                            if let Some((push,tilt)) = round::axle_tip(axle,n,tangent,radius,moments[1],moments[0],lo,hi,normal,mu) {
                                frame.linear = add3(frame.linear,add3(scale3(n,normal),push));
                                frame.angular = add3(spin,tilt);
                                return Ok(elapsed);
                            }
                        }
                        let axial = if side { scale3(axle,dot3(tangent,axle)) } else { [0.;3] };
                        let offset = dot3(arm,axle);
                        let response = if cap { 1. } else {
                            1.+radius*radius/moments[0]+if side { offset*offset/moments[1] } else { 0. }
                        };
                        let request = add3(axial,scale3(sub3(tangent,axial),1./response));
                        let drag = scale3(request,-share*(mu*normal/len3(request).max(1e-12)).min(1.));
                        dv = add3(dv,add3(scale3(n,normal*share),drag));
                        let torque = cross3(arm,drag);
                        if cap {
                            twist.add(loads,i,n,if shared {total} else {p.area},mu*normal*share,len3(drag),moments[0]);
                            dw = add3(dw,scale3(n,dot3(torque,n)/moments[0]));
                        } else if side {
                            if shared { twist.line(loads,i,n,total,mu*normal*share,len3(drag),moments[1]); }
                            dw = add3(dw,add3(scale3(axle,dot3(torque,axle)/moments[0]),
                                scale3(n,dot3(torque,n)/moments[1])));
                        } else { dw = add3(dw,scale3(torque,1./moments[0])); }
                    }
                    let normal = dot3(dv,n);
                    let shift = scale3(sub3(dv,scale3(n,normal)),-height/normal);
                    let supported = if cap {
                        let center = add3(foot,shift);
                        len3(shift)<=radius && (hits.iter().any(|p| supports(p.0,center,2e-6))
                            || spans_center(&pose,center,n,source,hits.iter().map(|p|
                                (obstacle(p.0),hull(p.0),p.1.point))))
                    } else if side {
                        (lo-1e-7..=hi+1e-7).contains(&dot3(shift,axle))
                    } else { true };
                    if supported {
                        frame.linear = add3(frame.linear,dv);
                        let next = add3(spin,dw);
                        frame.angular = add3(next,scale3(n,twist.correction(dot3(next,n),1.)));
                        return Ok(elapsed);
                    }
                }
            }
        }
        if barrel && speed>0. {
            let moments = roller_moments;
            let axle = axle_of(&pose);
            let cap = shape==2 && face.area>0. && len3(cross3(axle,n))<1e-8 && len3(cross3(spin,n))<1e-8;
            let side = face.length>1e-7 && dot3(axle,n).abs()<1e-8
                && dot3(cross3(spin,axle),n).abs()<1e-8;
            if cap || side {
                let height = if cap { size[0]*0.5 } else { radius };
                let foot = sub3(frame.position,scale3(n,height));
                let (mu,e) = loads.contacts.get(index).copied().unwrap_or_default();
                let normal = speed*(1.+super::contact_restitution(speed,e));
                let slip = sub3(add3(frame.linear,cross3(spin,scale3(n,-height))),loads.belt(index,foot,n));
                let tangent = sub3(slip,scale3(n,dot3(slip,n)));
                if cap {
                    if let Some((push,turn)) = round::rim_tip(n,tangent,height,radius,moments[1],face.area,normal,mu) {
                        frame.linear = add3(frame.linear,add3(scale3(n,normal),push));
                        frame.angular = add3(spin,turn);
                        return Ok(elapsed);
                    }
                }
                let (lo,hi) = axle_limits(&pose,axle,index,face);
                if side {
                    if let Some((push,tilt)) = round::axle_tip(axle,n,tangent,radius,moments[1],moments[0],
                        lo,hi,normal,mu) {
                        frame.linear = add3(frame.linear,add3(scale3(n,normal),push));
                        frame.angular = add3(spin,tilt);
                        return Ok(elapsed);
                    }
                }
                let axial = scale3(axle,dot3(tangent,axle));
                let request = if cap { tangent } else {
                    add3(axial,scale3(sub3(tangent,axial),1./(1.+radius*radius/moments[0])))
                };
                let drag = scale3(request,-(mu*normal/len3(request).max(1e-12)).min(1.));
                // Normal pressure may shift along the supported line or
                // across the cap to cancel pitch, but never beyond the rim.
                let balanced = if cap { drag } else { scale3(axle,dot3(drag,axle)) };
                let shift = scale3(balanced,-height/normal);
                let center = add3(foot,shift);
                let supported = if cap {
                    len3(shift)<=radius && (supports(index,center,2e-6)
                        || (hull(index).is_some() && spans_center(&pose,center,n,source,
                            std::iter::once((fixed,hull(index),face.point)))))
                } else {
                    (lo-1e-7..=hi+1e-7).contains(&dot3(shift,axle))
                };
                if supported {
                    frame.linear = add3(frame.linear,add3(scale3(n,normal),drag));
                    let mut twist = OwnedTwist::default();
                    if cap {
                        twist.add(loads,index,n,face.area,mu*normal,len3(drag),moments[0]);
                    } else {
                        twist.line(loads,index,n,face.length,mu*normal,len3(drag),moments[1]);
                        let torque = cross3(scale3(n,-radius),drag);
                        frame.angular = add3(spin,scale3(axle,dot3(torque,axle)/moments[0]));
                    }
                    frame.angular = add3(frame.angular,scale3(n,twist.correction(dot3(spin,n),1.)));
                    return Ok(elapsed);
                }
            }
        }
        let pivot = body.pivot(elapsed);
        if matches!(shape,1|3|4) && speed>0. && len3(cross3(spin,n))<1e-8 {
            let local = mul_mat_vec(&transpose_mat(&frame.rotation),n);
            let support = if shape==1 && source.is_none() && loads.center_offset()==[0.;3] {
                local.iter().position(|v| v.abs()>=1.-1e-10).map(|axis|
                    (sub3(frame.position,scale3(n,size[axis]*0.5)),moments[axis]))
            } else {
                // A wedge can land on a sloped face. Project its mass
                // center and measure inertia about that face's normal.
                let foot = sub3(pivot,scale3(n,dot3(sub3(pivot,face.point),n)));
                (face.area>0. && supports_foot(&pose,foot,2e-6)).then(||
                    (foot,dot3(local,geometry::assembly_inertia::multiply(tensor,local))))
            };
            if let Some((foot,inertia)) = support {
                let mut centered = false;
                let mut hits = Vec::new();
                let mut area = 0.;
                for i in 0..surfaces.len() {
                    let fixed = obstacle(i);
                    let patch = if hull(i).is_some() || source.is_some() {
                        if i==index {face} else {
                            let Some((patch,_))=member(i,&pose,frame.linear) else {continue};
                            patch
                        }
                    } else if matches!(fixed.shape,1|3|4) {
                        let Some((_,patch,_)) = poly::members(&pose,&fixed,scale3(n,-1.),2e-6) else { continue };
                        patch
                    } else if i==index {
                        face
                    } else if fixed.shape==2 {
                        let Some((patch,_)) = round::member_contact(&pose,&fixed,frame.linear) else { continue };
                        patch
                    } else { continue };
                    if dot3(patch.normal,n)<1.-1e-8 || patch.area<=0.
                        || dot3(sub3(patch.point,foot),n).abs()>2e-6 { continue; }
                    centered |= supports(i,foot,2e-6) && source.is_none_or(|mesh|
                        mesh.supports_point(mul_mat_vec(&transpose_mat(&pose.rotation),sub3(foot,pose.position)),2e-6));
                    area += patch.area;
                    hits.push((i,patch));
                }
                if !hits.is_empty() && (centered || ((source.is_some() || hull(index).is_some() || hits.len()>1)
                    && spans_center(&pose,pivot,n,source,hits.iter().map(|p|
                        (obstacle(p.0),hull(p.0),p.1.point))))) {
                    let mut dv = [0.;3];
                    let mut yaw = 0.;
                    let mut twist = OwnedTwist::default();
                    let shared = hits.len()>1 && shared_footprint(loads,foot,n,hits.iter().map(|p|p.0),true);
                    for (i,patch) in hits {
                        let point = if shared || patch.area == area { foot } else { patch.point };
                        let arm = sub3(point,foot);
                        let (mu,e) = loads.contacts.get(i).copied().unwrap_or_default();
                        let normal = speed*(1.+super::contact_restitution(speed,e));
                        let relative = sub3(add3(frame.linear,cross3(spin,arm)),loads.belt(i,point,n));
                        let slide = add3(relative,scale3(n,speed));
                        let drag = scale3(slide,-(normal*mu/len3(slide).max(1e-12)).min(1.));
                        let impulse = scale3(add3(scale3(n,normal),drag),patch.area/area);
                        let share = patch.area/area;
                        twist.add(loads,i,n,if shared {area} else {patch.area},normal*mu*share,len3(drag)*share,inertia);
                        dv = add3(dv,impulse);
                        yaw += dot3(cross3(arm,impulse),n)/inertia;
                    }
                    frame.linear = add3(frame.linear,dv);
                    yaw += twist.correction(dot3(spin,n)+yaw,1.);
                    frame.angular = add3(spin,scale3(n,yaw));
                    return Ok(elapsed);
                }
            }
        }
        let mut arm = sub3(face.point, pivot);
        let closing = |r| dot3(add3(frame.linear, cross3(spin, r)), n);
        // The center of a flat contact can be stationary while one edge
        // closes. Resolve that edge rather than discarding its torque.
        let mut check = |r| if closing(r) < closing(arm) - 1e-9 { arm = r; };
        if let Some(mesh) = hull(index).filter(|_| source.is_none() && (face.area>0. || face.length>0.)) {
            box_contact::mesh_patch(&pose,mesh,face.point,n,Some(pivot),|p| check(sub3(p,pivot)));
        } else if hull(index).is_none() && source.is_none() {
            if shape==2 || fixed.shape==2 {
                drum::boundary(&pose,&fixed,face,spin,|p| check(sub3(p,pivot)));
            } else {
                poly::face_points(pivot,n,&pose,&fixed,check);
            }
        }
        let approach = closing(arm);
        if approach < 0. {
            let torque = cross3(arm, n);
            let local = mul_mat_vec(&transpose_mat(&frame.rotation), torque);
            // Normal and tangential impulses must use the same inverse
            // inertia, including cross-axis terms for asymmetric solids.
            let inverse = if matches!(shape,3|4) || loads.mesh_tensor.is_some() {
                Some(inverse_wedge_tensor(tensor,1.)?)
            } else { None };
            let angular_response = |v:[f64;3]| match inverse {
                Some(matrix) => geometry::assembly_inertia::multiply(matrix,v),
                None => std::array::from_fn(|i|v[i]/moments[i]),
            };
            let response = mul_mat_vec(&frame.rotation,angular_response(local));
            let (friction, elasticity) = loads.contacts.get(index).copied().unwrap_or_default();
            let bounce = super::contact_restitution(-approach, elasticity);
            let impulse = -approach * (1. + bounce) / (1. + dot3(torque, response));
            frame.linear = add3(frame.linear, scale3(n, impulse));
            frame.angular = add3(frame.angular, scale3(response, impulse));
            let belt = loads.belt(index,add3(pivot,arm),n);
            owned_drag(frame,angular_response,arm,n,friction,impulse,belt);
        }
    }
    Ok(elapsed)
}

#[test]
fn spinning_glancing_pairs_keep_axial_roll_and_closing_corners_distinct() {
    let h = 1./240.;
    let flight = |position,size,linear,angular| Flight {
        part:Solid {position,size,shape:1,rotation:IDENTITY_ROT},
        center:position,linear,angular,offset:0.,tumble:None,
    };
    let platform = flight([0.;3],[20.,1.,8.],[-500.,2.,0.],[0.;3]);
    for (axis,vertical) in [([0.,150.,0.],-4.),([0.,150.,0.],4.),([0.,0.,10.],0.)] {
        let slider = flight([-2.,1.01,0.],[1.;3],[700.,2.+vertical,0.],axis);
        for (a,b,up) in [(slider,platform,1.),(platform,slider,-1.)] {
            let hit = cast_contact(a,b,h,true,true)
                .unwrap_or_else(|_| panic!("unresolved spin={axis:?} vertical={vertical} order={up}"));
            if vertical>0. { assert!(hit.is_none()); continue; }
            let (time,face) = hit.expect("expected contact");
            // The lowest corner drops by (sin(theta)+cos(theta)-1)/2.
            let expected = if vertical==0. {
                (std::f64::consts::FRAC_PI_4 - (1.02_f64/std::f64::consts::SQRT_2).acos())/10.
            } else { 0.0025 };
            assert!((time-expected).abs()<1e-7,"{axis:?}: {time} vs {expected}");
            assert!((face.normal[1]-up).abs()<1e-6);
        }
    }
}

#[test]
fn glancing_pair_cast_uses_closing_speed_in_both_orders() {
    // At 1200 studs/s of relative lateral motion, advancing by gap / total
    // speed cannot reach the top face within the iteration budget.
    let h = 1./240.;
    let flight = |position,size,linear| Flight {
        part:Solid {position,size,shape:1,rotation:IDENTITY_ROT},
        center:position,linear,angular:[0.;3],offset:0.,tumble:None,
    };
    let platform = flight([0.;3],[20.,1.,4.],[-500.,2.,0.]);
    for sign in [-1.,1.] {
        let slider = flight([-2.,1.01,0.],[1.;3],[700.,2.+sign*4.,0.]);
        for (a,b,up) in [(slider,platform,1.),(platform,slider,-1.)] {
            let hit = cast_contact(a,b,h,true,true).expect("resolved glancing approach");
            if sign>0. { assert!(hit.is_none()); continue; }
            let (time,face) = hit.expect("contact before the end of the step");
            assert!((time-0.0025).abs()<1e-7,"{time}");
            assert!((face.normal[1]-up).abs()<1e-7);
            assert!((face.point[1]-0.505).abs()<1e-6);
        }
    }
}

fn cast(a: Flight, b: Flight, limit: f64, check_edges: bool) -> Result<Option<(f64, summaries::Face)>, ()> {
    cast_contact(a,b,limit,check_edges,false)
}

#[test]
fn tipping_capsule_contacts_the_closing_end_of_the_clipped_barrel() {
    let cap = Flight {
        part: Solid {position:[0.,2.,0.],shape:5,size:[2.,8.,2.],
            rotation:[0.,1.,0.,-1.,0.,0.,0.,0.,1.]},
        center:[0.,2.,0.],angular:[0.,0.,1.],linear:[0.;3],offset:0.,tumble:None,
    };
    let floor = Flight {
        part: Solid {position:[0.;3],shape:1,size:[4.,2.,6.],rotation:IDENTITY_ROT},
        center:[0.;3],angular:[0.;3],linear:[0.;3],offset:0.,tumble:None,
    };
    for (a,b,sign) in [(cap,floor,1.),(floor,cap,-1.)] {
        let (time,face) = cast_contact(a,b,0.01,true,true).unwrap().unwrap();
        assert_eq!(time,0.);
        assert_eq!(face.normal,[0.,sign,0.]);
        assert_eq!(face.point,[-2.,1.,0.]);
    }
}

fn cast_contact(a: Flight, b: Flight, limit: f64, check_edges: bool, resolve_edge: bool)
    -> Result<Option<(f64, summaries::Face)>, ()> {
    let translation = sub3(a.linear, b.linear);
    let (tip_a,tip_b) = (a.speed_bound(),b.speed_bound());
    let angular = tip_a + tip_b;
    let bound = angular + len3(translation);
    if bound < 1e-10 {
        return Ok(None);
    }
    let mut time = 0.;
    let mut release = 1e-6 / bound;
    let mut ca = SpinCursor::default();
    let mut cb = SpinCursor::default();
    let mut started_clear = false;
    for _ in 0..96 {
        let (p, wa) = a.sample(time, &mut ca);
        let (q, wb) = b.sample(time, &mut cb);
        let (gap,axis) = p.separating_plane(&q).ok_or(())?;
        if time == 0. { started_clear = gap >= 1e-6; }
        if gap < 1e-6 {
            if let Some((face, _)) = round::member_contact(&p, &q, [0.; 3]) {
                let relative = sub3(
                    a.velocity(time, face.point, wa),
                    b.velocity(time, face.point, wb),
                );
                if dot3(relative, face.normal) >= -1e-9 {
                    // Either body can rotate into the other even as their
                    // centers retreat. Test only the clipped footprint.
                    if check_edges && (face.area > 0. || face.length > 1e-7)
                        && len3(cross3(sub3(wa, wb), face.normal)) > 1e-8
                    {
                        // A single-point pair impulse must act at the closing
                        // edge, not the separating centroid. Average tied
                        // vertices so a flat edge doesn't inject extra twist.
                        let mut best = 1e-8;
                        let mut sum = [0.;3];
                        let mut count = 0;
                        let mut check = |point| {
                            let slip = sub3(a.velocity(time, point, wa), b.velocity(time, point, wb));
                            let speed = -dot3(slip,face.normal);
                            if speed<=1e-8 { return; }
                            if speed>best+1e-10 {
                                sum = [0.;3];
                                count = 0;
                            }
                            if speed>=best-1e-10 {
                                best = speed.max(best);
                                sum = add3(sum,point);
                                count += 1;
                            }
                        };
                        if let Some(ends) = round::barrel_ends(&p, &q, face) {
                            for end in ends { check(end); }
                        } else if p.shape != 2 && q.shape != 2 {
                            poly::face_points(a.pivot(time), face.normal, &p, &q,
                                |arm| check(add3(a.pivot(time), arm)));
                        } else {
                            drum::boundary(&p, &q, face, sub3(wa, wb), check);
                        }
                        if count>0 {
                            let point = if resolve_edge { scale3(sum,1./count as f64) } else { face.point };
                            // A resolved tip is already the point of impact,
                            // not the midpoint of a segment.
                            let length = if resolve_edge { 0. } else { face.length };
                            return Ok(Some((time,summaries::Face { point,length,..face })));
                        }
                    }
                    // A rebounding tip can be moving away while the opposite
                    // tip swings into the same wall later in this interval.
                    // Step outside contact tolerance, then resume the cast.
                    if dot3(relative, face.normal) > 1e-7 {
                        if time >= limit {
                            return Ok(None);
                        }
                        time = (time + release).min(limit);
                        release *= 2.;
                        continue;
                    }
                    return Err(());
                }
                return Ok(Some((time, face)));
            }
        }
        // A glancing approach can exhaust the cast budget on lateral
        // travel alone. Keep the original release path for rotating
        // contacts that began inside tolerance after a rebound.
        let glancing = started_clear && angular > 0. && dot3(translation,axis).abs() < 0.5*bound;
        let (gap,axis) = if glancing { p.refine_box_gap(&q,(gap,axis)) } else { (gap,axis) };
        let closing = if gap > 1e-7 && angular == 0. {
            (-dot3(translation,axis)).max(0.)
        } else if gap > 1e-8 && glancing {
            // For head-on impacts keep the same approach on adjacent
            // faces so rounding at the step boundary cannot split a seam.
            (a.projected_tip_bound(axis,tip_a) + b.projected_tip_bound(axis,tip_b)
                - dot3(translation,axis)).max(0.)
        } else { bound };
        if time >= limit || gap > closing * (limit - time) + 1e-7 || closing == 0. {
            return Ok(None);
        }
        time = (time + gap.max(1e-8) / closing).min(limit);
    }
    Err(())
}

pub(super) fn pair(
    a: &SimulatedAssembly,
    b: &SimulatedAssembly,
    limit: f64,
    spin_a: bool,
    spin_b: bool,
) -> Option<f64> {
    members(a, 0, b, 0, limit, [spin_a, spin_b]).map(|(time, _)| time)
}

pub(super) fn members(
    a: &SimulatedAssembly,
    i: usize,
    b: &SimulatedAssembly,
    j: usize,
    limit: f64,
    [spin_a, spin_b]: [bool; 2],
) -> Option<(f64, summaries::Face)> {
    let mut left = Flight::body(a, precise::piece(a, i));
    let mut right = Flight::body(b, precise::piece(b, j));
    if !spin_a {
        left.angular = [0.; 3];
        left.tumble = None;
    }
    if !spin_b {
        right.angular = [0.; 3];
        right.tumble = None;
    }
    cast(left, right, limit, true).ok().flatten()
}

pub(super) struct Wall {
    pub(super) time: f64,
    collider: usize,
    member: usize,
    face: summaries::Face,
    tied: Vec<(usize, usize, summaries::Face)>,
}

impl Wall {
    pub(super) fn apply(
        self,
        ctx: &world::WorldRef,
        body: &mut SimulatedAssembly,
        colliders: Colliders<'_>,
        surfaces: &[SurfaceProps],
        contacts: &mut BTreeSet<(String, String)>,
        mut frame: Option<&mut summaries::Frame>,
    ) {
        // Report individual patches but distribute a coplanar rebound
        // around their combined centroid, independent of tile order.
        for &(member, index, face) in &self.tied {
            let col = colliders.get(index);
            let Some((id, touch, _, _)) = round::solids(body).nth(member) else {
                continue;
            };
            if touch && col.can_touch {
                insert_ordered_pair(contacts, id, &col.id);
            }
            if let Some(f) = frame.as_deref_mut() {
                f.fixed(id, summaries::Motion::of(body), col, face);
            }
        }
        let col = colliders.get(self.collider);
        {
            let Some((id, touch, _, _)) = round::solids(body).nth(self.member) else {
                return;
            };
            if touch && col.can_touch {
                insert_ordered_pair(contacts, id, &col.id);
            }
            if let Some(f) = frame {
                f.fixed(id, summaries::Motion::of(body), col, self.face);
            }
        }
        body.ensure_inertia(ctx);
        let first = (self.member, self.collider, self.face);
        let support = if self.face.normal[1] < 1. - 1e-12 {
            round::rotating_face_support(ctx, body, colliders, surfaces, first, &self.tied)
        } else {
            round::vertical_box_support(ctx, body, colliders, surfaces, first, &self.tied)
        };
        if support.is_none() {
            round::fixed_impulse(ctx, body, colliders, surfaces, first, &self.tied);
        } else if dot3(body.lin_vel, self.face.normal) <= 1e-8 {
            return;
        }
        if col.shape & precise::MESH != 0 {
            // A grazing rotation can immediately curve back into the same
            // triangle. Leave a small fraction of the touch tolerance so
            // the next cast has a resolvable normal and a finite flight.
            body.pos = add3(body.pos, scale3(self.face.normal, TOUCH_MARGIN * 0.05));
        }
    }
}

pub(super) fn mesh_pair(
    a: &SimulatedAssembly,
    moving: Solid,
    mesh: &geometry::FixedGeometry,
    b: &SimulatedAssembly,
    other: Solid,
    limit: f64,
    rotating: [bool; 2],
    source: Option<&geometry::FixedGeometry>,
) -> Option<(f64, summaries::Face)> {
    let mut left = Flight::body(a, moving);
    let mut right = Flight::body(b, other);
    for (f, spin) in [(&mut left, rotating[0]), (&mut right, rotating[1])] {
        if !spin {
            f.angular = [0.; 3];
            f.tumble = None;
        }
    }
    cast_mesh_contact(left, mesh, limit, Some(right), source, true)
        .ok()
        .flatten()
}

#[test]
fn solid_axial_roll_hits_at_corner_angle() {
    let part = Solid {position:[0.;3],rotation:IDENTITY_ROT,size:[80.,1.,1.],shape:1};
    let tile = Solid {position:[36.,2.68,0.],size:[4.;3],..part};
    let hull = |p:Solid| geometry::FixedGeometry::from_hulls(vec![
        (0..8).map(|i| std::array::from_fn(|k| p.size[k]*if i&(1<<k)==0 {-0.5} else {0.5})).collect()
    ]);
    let mesh = hull(tile);
    let beam = hull(part);
    let fixed = Flight {part:tile,center:tile.position,linear:[0.;3],angular:[0.;3],offset:0.,tumble:None};
    // Half-height of a rolling square is (sin(theta)+cos(theta))/2.
    let angle = std::f64::consts::FRAC_PI_4-(0.68*std::f64::consts::SQRT_2).acos();
    for rate in [-240_f64,240.] {
        let roll = Flight {part,center:part.position,angular:[rate,0.,0.],..fixed};
        let dt = 1./240.;
        for hit in [cast(roll,fixed,dt,true),cast(fixed,roll,dt,true),
            cast_mesh(roll,&mesh.at_pose(&tile),dt,None,None),
            cast_mesh(roll,&beam,dt,Some(fixed),None),
            cast_mesh(fixed,&mesh,dt,Some(roll),Some(&beam))] {
            let (time,face) = hit.expect("cast budget").expect("corner strike");
            assert!((time*rate.abs()-angle).abs()<1e-5,"{rate} {time} {angle}");
            assert!(face.normal[1].abs()>0.999);
        }
    }
}

#[test]
fn sensor_mesh_axial_roll_reaches_late_contacts_in_both_frames() {
    let hull = |half:[f64;3]| geometry::FixedGeometry::from_hulls(vec![
        (0..8).map(|i| std::array::from_fn(|k| if i&(1<<k)==0 {-half[k]} else {half[k]})).collect()
    ]);
    let beam_mesh = hull([40.,0.5,0.5]);
    let tile_mesh = hull([2.;3]);
    let beam = Flight { part:Solid {position:[0.;3],rotation:IDENTITY_ROT,size:[80.,1.,1.],shape:1},
        center:[0.;3],linear:[400.,0.,0.],angular:[240.,0.,0.],offset:0.,tumble:None };
    for (height,expected) in [(2.705,true),(2.72,false)] {
        let center=[36.,height,0.];
        let tile = Flight {part:Solid {position:center,size:[4.;3],rotation:IDENTITY_ROT,shape:1},
            center,angular:[0.;3],..beam};
        for (a,b,mesh,source) in [(beam,tile,&beam_mesh,None),(tile,beam,&tile_mesh,None),
            (beam,tile,&beam_mesh,Some(&tile_mesh)),(tile,beam,&tile_mesh,Some(&beam_mesh))] {
            let speed = sensor_closing_speed(a,Some(mesh),b,source);
            assert!((speed-240.).abs()<1e-8);
            let mut budget = 256;
            let hit = mesh_interval(mesh,source,1./240.,speed,&mut 0,&mut budget,|t| {
                precise::relative_to(&a.sample(t,&mut SpinCursor::default()).0,
                    &b.sample(t,&mut SpinCursor::default()).0)
            });
            assert_eq!(hit,expected,"height {height}, budget {budget}");
            assert!(budget>0);
        }
    }
}

#[test]
#[ignore = "manual timing comparison of identical terrain traces"]
fn rotating_terrain_benchmark() {
    use std::{hint::black_box,time::Instant};
    let part = Solid {position:[0.;3],rotation:IDENTITY_ROT,size:[80.,1.,1.],shape:1};
    let beam = Flight {part,center:[0.;3],linear:[0.;3],angular:[300.,0.,0.],
        offset:0.,tumble:None};
    let fixed = Flight {angular:[0.;3],..beam};
    let dt = 1./240.;
    for rows in [1,8] {
        let cells:Vec<_> = (0..rows).flat_map(|row| (0..16).map(move |col|
            Solid { position:[4.*col as f64-30.,2.6+4.*row as f64,0.],size:[4.;3],..part }
        )).collect();
        let run = |cull| {
            let mut trace = VisitTrace::default();
            let cells = black_box(cells.as_slice());
            if cull { trace.rotating_cells::<true>(beam,fixed,0.,dt,None,cells) }
            else { trace.rotating_cells::<false>(beam,fixed,0.,dt,None,cells) }.unwrap();
            (trace.first,trace.last,trace.gaps,trace.starts,trace.held)
        };
        let expected = run(false);
        assert!(expected.0.is_some());
        assert_eq!(run(true),expected);
        let mut times = [[0u128;7];2];
        for i in 0..7 {
            for j in [i%2,1-i%2] {
                let start = Instant::now();
                for _ in 0..3 { black_box(run(j==1)); }
                times[j][i] = start.elapsed().as_nanos()/3;
            }
        }
        for series in &mut times { series.sort_unstable(); }
        eprintln!("{} cells, median ns/trace: unfiltered={} filtered={}",cells.len(),times[0][3],times[1][3]);
    }
}

#[test]
fn rotating_sensor_bounds_limit_axial_roll_and_keep_offset_orbits() {
    let part = Solid { position:[0.;3],rotation:IDENTITY_ROT,size:[80.,1.,1.],shape:1 };
    let flight = Flight {part,center:[0.;3],linear:[1.,0.,0.],angular:[300.,0.,0.],
        offset:0.,tumble:None};
    let area = flight.sensor_area(1.,None);
    let cell = Solid {position:[0.,2.6,0.],size:[4.;3],..part};
    let mut trace = VisitTrace::default();
    trace.segment(flight,Flight {part:cell,center:cell.position,linear:[0.;3],angular:[0.;3],..flight},
        0.,1./240.,None,None,&[cell]).expect("axial roll must fit the sensor search budget");
    assert!(trace.first.is_some() && !trace.starts.unwrap());
    assert_eq!((area.min[0],area.max[0]),(-40.,41.));
    assert!(area.max[1]<3. && area.min[2]>-3.);
    for dt in [0.001,0.1,1.] {
        let moving = Flight {center:[3.,8.,-4.],angular:[3.,-6.,9.],offset:0.25,
            linear:[-5.,1.,4.],..flight};
        let bounds = moving.sensor_area(dt,None);
        for i in 0..=64 {
            let pose = moving.sample(dt*i as f64/64.,&mut SpinCursor::default()).0;
            let ext = world_extents(&pose.rotation,scale3(pose.size,0.5));
            for k in 0..3 {
                assert!(pose.position[k]-ext[k]>=bounds.min[k]-1e-8);
                assert!(pose.position[k]+ext[k]<=bounds.max[k]+1e-8);
            }
        }
    }
}

#[test]
fn terrain_visits_separate_rotating_mesh_feet_and_merge_neighboring_cells() {
    let foot = |x:f64| (0..8).map(|i| [
        x+if i&1==0 {-0.5} else {0.5}, if i&2==0 {-0.5} else {0.5},
        if i&4==0 {-0.5} else {0.5},
    ]).collect();
    let mesh = geometry::FixedGeometry::from_hulls(vec![foot(-2.55),foot(2.55)]);
    let cell = |x| Solid {position:[x,0.,0.],rotation:IDENTITY_ROT,size:[4.;3],shape:1};
    let probe = Flight {part:Solid {size:[6.1,1.,1.],..cell(-2.)},center:[-2.,0.,0.],
        linear:[5.,0.,0.],angular:[0.1,0.,0.],offset:0.,tumble:None};
    let post = Flight {part:cell(0.),center:[0.;3],linear:[0.;3],angular:[0.;3],offset:0.,tumble:None};
    // The leading foot exits at .39 and the trailing foot enters at .41.
    // A second occupied cell at x=4 bridges the gap, a distant one cannot.
    for (other,bridged) in [(None,false),(Some(12.),false),(Some(4.),true)] {
        let mut cells = vec![post.part];
        if let Some(x) = other { cells.push(cell(x)); }
        for _ in 0..2 {
            let mut trace = VisitTrace::default();
            trace.segment(probe,post,3.,1.,Some(&mesh),None,&cells).unwrap();
            assert_eq!(trace.starts,Some(true));
            assert!(trace.held);
            assert_eq!(trace.gaps.len(),usize::from(!bridged),"{other:?}");
            if !bridged {
                let (exit,entry) = trace.gaps[0];
                assert!((exit-3.39).abs()<1e-7 && (entry-3.41).abs()<1e-7);
            }
            cells.reverse();
        }
    }
}

#[test]
fn terrain_visits_find_a_gap_between_occupied_rotation_samples() {
    let cell = |x| Solid { position:[x,0.,0.],rotation:IDENTITY_ROT,size:[4.;3],shape:1 };
    let probe = Flight { part:Solid {size:[1.;3],..cell(-2.)},center:[-2.,0.,0.],
        linear:[5.,0.,0.],angular:[0.1,0.,0.],offset:0.,tumble:None };
    for separation in [4.,5.1] {
        let cells = [cell(separation/2.),cell(-separation/2.)];
        // The original six-interval union sampler sees continuous contact.
        let touches = |t| {
            let p = probe.sample(t,&mut SpinCursor::default()).0;
            cells.iter().any(|cell| geometry::FixedGeometry::primitives_within(&p,cell,0.).unwrap())
        };
        assert!((0..=6).all(|i|touches(i as f64/6.)));
        assert_eq!(touches(0.4),separation==4.);
        let post = Flight {part:cells[0],center:cells[0].position,linear:[0.;3],angular:[0.;3],offset:0.,tumble:None};
        let mut trace = VisitTrace::default();
        trace.segment(probe,post,3.,1.,None,None,&cells).unwrap();
        assert_eq!(trace.first,Some(3.));
        assert!(trace.held);
        if separation==4. { assert!(trace.gaps.is_empty()); }
        else {
            assert_eq!(trace.gaps.len(),1);
            let (exit,entry)=trace.gaps[0];
            assert!((exit-3.39).abs()<0.0002 && (entry-3.41).abs()<0.0002);
        }
    }
}

#[test]
fn terrain_visits_preserve_short_gaps_and_join_rebound_legs() {
    let cell = |x| Solid { position:[x,0.,0.],rotation:IDENTITY_ROT,size:[4.;3],shape:1 };
    // The two cells at -12 and -8 share a face. The last cell contains
    // the turnaround, so the return leg must not begin a fresh visit.
    let cells = [cell(0.),cell(-8.),cell(-12.),cell(-8.)];
    let flight = |part:Solid,speed| Flight {part,center:part.position,linear:[speed,0.,0.],
        angular:[0.;3],offset:0.,tumble:None};
    let post = flight(cells[0],0.);
    let mut trace = VisitTrace::default();
    for (t,x,v) in [(0.,-4096.,4096.),(1.,0.,-4096.)] {
        let probe = flight(Solid {size:[1.;3],..cell(x)},v);
        trace.segment(probe,post,t,1.,None,None,&cells).unwrap();
        assert_eq!(trace.held,t==0.);
    }
    assert_eq!(trace.starts,Some(false));
    assert_eq!(trace.gaps.len(),2,"{:?}",trace.gaps);
    let distances = [trace.first.unwrap(),trace.gaps[0].0,trace.gaps[0].1,
        trace.gaps[1].0,trace.gaps[1].1,trace.last];
    for (time,want) in distances.into_iter().zip([-14.5,-5.5,-2.5,2.5,5.5,14.5]) {
        assert!(((time-1.)*4096.-want).abs()<1e-5,"{time} {want}");
    }
}

#[test]
fn rotating_mesh_sensor_resolves_late_crossing_between_sparse_hulls() {
    let strip = |x:f64,z:f64| (0..8).map(|i| [
        x+if i&1==0 {-0.05} else {0.05}, if i&2==0 {-0.05} else {0.05},
        z+if i&4==0 {-0.05} else {0.05},
    ]).collect();
    let mesh = |side:f64| {
        let mut pieces: Vec<_> = (1..=400).map(|i| strip(0.,i as f64*3.+side)).collect();
        // Remote protrusions overlap in bounds throughout the sweep but
        // only the two central pieces can actually touch.
        pieces.push(strip(24.*side,-10.*side));
        pieces.push(strip(0.,0.));
        geometry::FixedGeometry::from_hulls(pieces)
    };
    let (left,right) = (mesh(1.),mesh(-1.));
    let flight = |x:f64,speed:f64,rate:f64| {
        let part = Solid {position:[x,0.,0.], rotation:IDENTITY_ROT,size:[48.,0.1,2404.],shape:1};
        Flight {part,center:part.position,linear:[speed,0.,0.],angular:[rate,0.,0.],offset:0.,tumble:None}
    };
    let probe = flight(-19.,20.,0.0001);
    let deck = flight(0.,0.,0.);
    for (a,b,l,r) in [(probe,deck,&left,&right),(deck,probe,&right,&left)] {
        let mut trace = VisitTrace::default();
        trace.segment(a,b,0.,1.,Some(l),Some(r),&[]).expect("mesh visit budget");
        assert_eq!(trace.starts,Some(false));
        assert!(!trace.held && trace.gaps.is_empty());
        assert!((trace.first.unwrap()-0.945).abs()<1e-5);
        assert!((trace.last-0.955).abs()<1e-5);
        let speed = sensor_closing_speed(a,Some(l),b,Some(r));
        let crosses = |offset:f64| mesh_interval(r,Some(l),1.,speed,&mut 0,&mut 256,|t| {
            let p = a.sample(t,&mut SpinCursor::default()).0;
            let q = b.sample(t,&mut SpinCursor::default()).0;
            let mut relative = precise::relative_to(&q,&p);
            relative.position[1] += offset;
            relative
        });
        assert!(crosses(0.));
        assert!(!crosses(2.));
    }
}

#[test]
fn rotating_hull_handoff_distinguishes_flush_contact_from_a_short_gap() {
    let block = |lo,hi| (0..8).map(|i| [
        if i&1==0 {lo} else {hi}, if i&2==0 {-1.} else {1.}, if i&4==0 {-1.} else {1.},
    ]).collect();
    let part = Solid {position:[0.;3],rotation:IDENTITY_ROT,size:[1.;3],shape:1};
    let probe = Flight {part,center:part.position,linear:[5.,0.,0.],
        angular:[0.1,0.,0.],offset:0.,tumble:None};
    let deck = Flight {part:Solid {size:[8.;3],..part},linear:[0.;3],angular:[0.;3],..probe};
    // Different strip widths give different sample grids. At t=.43 the
    // back edge leaves one strip as the front reaches the next.
    for gap in [0.,-0.0001,0.0001] {
        let mesh = geometry::FixedGeometry::from_hulls(vec![
            block(-1.,1.65),block(2.65+gap,3.35+gap),
        ]);
        for (a,b,l,r) in [(deck,probe,Some(&mesh),None),(probe,deck,None,Some(&mesh))] {
            let mut trace = VisitTrace::default();
            trace.segment(a,b,0.,1.,l,r,&[]).unwrap();
            assert_eq!(trace.starts,Some(true));
            assert!(!trace.held);
            assert_eq!(trace.gaps.len(),usize::from(gap>0.),"{gap}: {:?}",trace.gaps);
            if gap>0. {
                let (exit,entry)=trace.gaps[0];
                assert!((exit-0.43).abs()<1e-7 && (entry-0.43002).abs()<1e-7);
            }
        }
    }
    // Both endpoints are clear by more than the contact tolerance, but
    // closer than the spatial resolution of the boundary search.
    let mesh = geometry::FixedGeometry::from_hulls(vec![
        block(0.50000003,2.5),block(2.5,4.49999997),
    ]);
    let mut trace = VisitTrace::default();
    trace.segment(probe,deck,0.,1.,None,Some(&mesh),&[]).unwrap();
    assert_eq!(trace.starts,Some(false));
    assert!(!trace.held && trace.gaps.is_empty());
    assert!(trace.first.unwrap()>0. && trace.last<1.);
}

#[test]
fn rotating_hull_visits_keep_subsample_gaps_in_both_orders() {
    let strip = |x:f64| (0..8).map(|i| [
        x+if i&1==0 {-0.05} else {0.05}, if i&2==0 {-1.} else {1.},
        if i&4==0 {-1.} else {1.},
    ]).collect();
    let mesh = geometry::FixedGeometry::from_hulls(vec![strip(0.5),strip(0.),strip(0.)]);
    let flight = |x:f64,speed:f64,size,rate| {
        let part = Solid { position:[x,0.,0.],rotation:IDENTITY_ROT,size,shape:1 };
        Flight { part,center:part.position,linear:[speed,0.,0.],angular:[rate,0.,0.],offset:0.,tumble:None }
    };
    // Rotation about X preserves the crossing times but disables the linear sweep.
    let probe = Flight {offset:0.25,..flight(-650.,600.,[0.1;3],0.3)};
    let deck = flight(0.,-400.,[1.1,2.,2.],-0.4);
    let cube = geometry::FixedGeometry::from_hulls(vec![strip(0.)]);
    for other in [None,Some(&cube)] {
        for (a,b,l,r) in [(deck,probe,Some(&mesh),other),(probe,deck,other,Some(&mesh))] {
            let mut trace = VisitTrace::default();
            trace.segment(a,b,2.,1.,l,r,&[]).unwrap();
            assert_eq!(trace.starts,Some(false));
            assert!(!trace.held);
            assert_eq!(trace.gaps.len(),1,"{:?}",trace.gaps);
            for (time,expected) in [(trace.first.unwrap(),2.4999),(trace.gaps[0].0,2.5001),
                (trace.gaps[0].1,2.5004),(trace.last,2.5006)] {
                assert!((time-expected).abs()<1e-5,"{time} vs {expected}");
            }
        }
    }
}

#[test]
fn moving_mesh_visits_keep_subsample_gaps_in_both_orders() {
    let strip = |x:f64| (0..8).map(|i| [
        x+if i&1==0 {-0.05} else {0.05}, if i&2==0 {-1.} else {1.},
        if i&4==0 {-1.} else {1.},
    ]).collect();
    let mesh = geometry::FixedGeometry::from_hulls(vec![strip(0.5),strip(0.),strip(0.)]);
    let flight = |x:f64,speed:f64,size| {
        let part = Solid { position:[x,0.,0.],rotation:IDENTITY_ROT,size,shape:1 };
        Flight { part,center:part.position,linear:[speed,0.,0.],angular:[0.;3],offset:0.,tumble:None }
    };
    // Both strips are crossed within 1/128 of the step. The duplicate
    // hull must not produce a third visit. Relative start is -500.
    let probe = Flight { offset:0.25,..flight(-650.,600.,[0.1;3]) };
    let deck = flight(0.,-400.,[1.1,2.,2.]);
    for reverse in [false,true] {
        let mut trace = VisitTrace::default();
        let (a,b,l,r) = if reverse {(deck,probe,Some(&mesh),None)} else {(probe,deck,None,Some(&mesh))};
        trace.segment(a,b,2.,1.,l,r,&[]).unwrap();
        assert_eq!(trace.starts,Some(false));
        assert!(!trace.held);
        assert_eq!(trace.gaps.len(),1,"{:?}",trace.gaps);
        for (time,expected) in [(trace.first.unwrap(),2.4999),(trace.gaps[0].0,2.5001),
            (trace.gaps[0].1,2.5004),(trace.last,2.5006)] {
            assert!((time-expected).abs()<1e-7,"{reverse}: {time} vs {expected}");
        }
    }
}

#[test]
fn roller_spans_unequal_contact_strips_in_one_mesh() {
    use rove_client_core::physics::{OrientedBox,OrientedSurface};
    let deck = OrientedSurface { node_id:"deck".into(),
        bounds:OrientedBox::new([0.,-1.,0.],[6.,1.,4.],IDENTITY_ROT).unwrap() };
    for sign in [-1.,1.] {
        let strip = |a:f64,b:f64| (0..8).map(|i| [
            sign*if i&1==0 {a} else {b}, if i&2==0 {-2.} else {0.},
            if i&4==0 {-4.} else {4.},
        ]).collect();
        // Total length 3.5, centroid -2.68: replacing the two strips
        // with one segment around that centroid loses the right support.
        let mesh = geometry::FixedGeometry::from_hulls(vec![strip(-5.,-2.),strip(2.,2.5)]);
        let loads = crate::owned_part_dynamics::Loads {
            primitive:Some(2),hulls:vec![(0,mesh.into())],..Default::default()
        };
        for falling in [false,true] {
            let mut frame = crate::owned_part_poses::PartFrame {
                id:1,position:[0.,if falling {1.01} else {1.},0.],rotation:IDENTITY_ROT,
                linear:[0.,if falling {-5.} else {0.},0.],angular:[0.;3],
            };
            drum::SIDE_SCANS.with(|count| count.set(0));
            owned_box_flight(&mut frame,[12.,2.,2.],[0.,-120.,0.],[0.;3],None,
                1./240.,std::slice::from_ref(&deck),&loads).unwrap();
            if !falling { assert_eq!(drum::SIDE_SCANS.with(|count| count.get()),1); }
            assert!(len3(frame.angular)<1e-6 && len3(frame.linear)<1e-6 &&
                (frame.position[1]-1.).abs()<1e-6,"{sign} {falling} {frame:?}");
        }
    }
}

#[test]
fn moving_mesh_glancing_contacts_choose_the_first_closing_piece() {
    let h = 1./240.;
    let flight = |position,size,linear,angular| Flight {
        part:Solid {position,size,shape:1,rotation:IDENTITY_ROT},
        center:position,linear,angular,offset:0.,tumble:None,
    };
    let block = |center:[f64;3],size:[f64;3]| (0..8).map(|i| std::array::from_fn(|k|
        center[k]+if i & (1<<k)==0 { -size[k]*0.5 } else { size[k]*0.5 })).collect::<Vec<_>>();
    let platform = flight([0.;3],[20.,1.,8.],[-500.,2.,0.],[0.;3]);
    let body = geometry::FixedGeometry::from_hulls(vec![block([0.;3],[1.;3])]);
    let wide = geometry::FixedGeometry::from_hulls(vec![block([0.;3],[100.,1.,8.])]);
    // Two coincident sheets have no unique outward side. The incoming
    // direction must still be recovered by the reverse probe.
    let sheet = geometry::FixedGeometry::test_triangles(
        vec![[-1.,0.,-1.],[1.,0.,-1.],[0.,0.,1.]],vec![[0,1,2]]);
    for vy in [-10.,10.] {
        let falling = flight([0.;3],[2.,0.01,2.],[0.,vy,0.],[0.;3]);
        let (time,face) = cast_mesh(falling,&sheet,h,None,Some(&sheet))
            .unwrap().expect("incoming sheet");
        assert_eq!(time,0.);
        assert!(face.normal[1]*vy < -9.99);
    }
    // A rapid turn around the floor normal leaves the vertical extent
    // unchanged, even when the initial gap is very small.
    for vy in [0.,-0.4] {
        let slider = flight([-20.,1.001,0.],[1.;3],[12000.,vy,0.],[0.,600.,0.]);
        let hit = cast_mesh(slider,&wide,h,None,None)
            .unwrap_or_else(|_| panic!("unresolved close skim vy={vy}"));
        if vy == 0. {
            assert!(hit.is_none());
        } else {
            let (time,face) = hit.expect("close floor impact");
            assert!((time-0.0025).abs()<1e-6,"time={time}");
            assert!(face.normal[1]>0.999);
        }
    }
    for spin in [0.,30.] {
        for sign in [-1.,1.] {
            let slider = flight([-20.,1.08,0.],[1.;3],[12000.,sign*32.,0.],[0.,spin,0.]);
            let hit = cast_mesh(slider,&wide,h,None,None)
                .unwrap_or_else(|_| panic!("unresolved fixed mesh spin={spin} sign={sign}"));
            if sign > 0. {
                assert!(hit.is_none());
            } else {
                let (time,face) = hit.expect("fixed floor impact");
                assert!((time-0.0025).abs()<1e-7);
                assert!(face.normal[1]>0.999);
            }
        }
    }
    for side in [false,true] {
        let mut pieces = vec![block([0.;3],platform.part.size)];
        // The much farther vertical face is reached before the floor.
        if side { pieces.push(block([1.,1.,0.],[1.,1.,4.])); }
        let mesh = geometry::FixedGeometry::from_hulls(pieces);
        let expected = if side {2./1200.} else {0.0025};
        // Remaining exactly tangent to the floor must not mask the wall.
        for source in [None,Some(&body)] {
            let slider = flight([-2.,1.,0.],[1.;3],[1200.,0.,0.],[0.;3]);
            let hit = cast_mesh(slider,&mesh,h,None,source).expect("tangent floor");
            let tilt = axis_angle_matrix([0.,0.,1.],0.47);
            let mut ramp = platform.part;
            ramp.rotation = tilt;
            let uphill = Flight {
                part: Solid {rotation:tilt,position:mul_mat_vec(&tilt,slider.part.position),..slider.part},
                center:mul_mat_vec(&tilt,slider.center),
                linear:mul_mat_vec(&tilt,slider.linear),..slider
            };
            let inclined = cast_mesh(uphill,&mesh.at_pose(&ramp),h,None,source)
                .unwrap_or_else(|_| panic!("unresolved ramp mesh={}",source.is_some()));
            if side {
                let (t,face) = inclined.expect("wall on ramp");
                assert!((t-expected).abs()<1e-7);
                assert!(dot3(face.normal,mul_mat_vec(&tilt,[-1.,0.,0.]))>0.999);
            } else {
                assert!(inclined.is_none());
            }
            let moving = Flight {linear:add3(slider.linear,platform.linear),..slider};
            let relative = cast_mesh(platform,&mesh,h,Some(moving),source).expect("moving tangent floor");
            if side {
                let (t,face) = hit.expect("wall after floor");
                assert!((t-expected).abs()<1e-7 && face.normal[0]< -0.999);
                let (t,face) = relative.expect("moving wall after floor");
                assert!((t-expected).abs()<1e-7 && face.normal[0]>0.999);
                let touching = flight([0.,1.,0.],[1.;3],slider.linear,[0.;3]);
                let (t,face) = cast_mesh(touching,&mesh,h,None,source)
                    .expect("tangent floor at wall").expect("immediate wall impact");
                assert_eq!(t,0.);
                assert!(face.normal[0]< -0.999);
            } else {
                assert!(hit.is_none() && relative.is_none());
            }
        }
        for spin in [0.,30.] {
            if side && spin!=0. { continue; }
            let slider = flight([-2.,1.01,0.],[1.;3],[700.,-2.,0.],[0.,spin,0.]);
            for source in [None,Some(&body)] {
                let (time,face) = cast_mesh(platform,&mesh,h,Some(slider),source)
                    .unwrap_or_else(|_| panic!("unresolved side={side} spin={spin} mesh={}",source.is_some()))
                    .expect("expected a moving mesh impact");
                assert!((time-expected).abs()<1e-7,"side={side} spin={spin} time={time}");
                assert!(if side {face.normal[0]>0.999} else {face.normal[1]< -0.999});
                let turn = axis_angle_matrix([0.,0.,1.],std::f64::consts::FRAC_PI_2);
                let rotated = |mut f:Flight| {
                    f.part.rotation = turn;
                    f.part.position = mul_mat_vec(&turn,f.part.position);
                    f.center = f.part.position;
                    f.linear = mul_mat_vec(&turn,f.linear);
                    f.angular = mul_mat_vec(&turn,f.angular);
                    f
                };
                let (t,rot_face) = cast_mesh(rotated(platform),&mesh,h,Some(rotated(slider)),source)
                    .unwrap().expect("rotated impact");
                assert!((t-expected).abs()<1e-7);
                assert!(dot3(rot_face.normal,mul_mat_vec(&turn,face.normal))>0.999);
            }
            let relative = Flight {linear:sub3(slider.linear,platform.linear),..slider};
            for source in [None,Some(&body)] {
                let (time,face) = cast_mesh(relative,&mesh,h,None,source).unwrap().expect("fixed mesh impact");
                assert!((time-expected).abs()<1e-7);
                assert!(if side {face.normal[0]< -0.999} else {face.normal[1]>0.999});
            }
        }
        let away = flight([-2.,1.01,0.],[1.;3],[-1700.,6.,0.],[0.,30.,0.]);
        assert!(cast_mesh(platform,&mesh,h,Some(away),Some(&body)).unwrap().is_none());
    }
}

// For a straight sweep at unit speed the flight time is travel distance.
// Resolve tangent supports before retrying from behind the contact.
// An unresolved penetration still needs the caller's retreat probes.
pub(super) fn sliding_mesh(
    part: &Solid, mesh: &geometry::FixedGeometry, source: Option<&geometry::FixedGeometry>,
    dir: [f64;3], distance: f64,
) -> Result<Option<(f64,summaries::Face,f64)>,()> {
    let flight = Flight {
        part:*part, center:part.position, linear:dir, angular:[0.;3], offset:0., tumble:None,
    };
    Ok(cast_mesh(flight,mesh,distance,None,source)?.map(|(d,face)| (d,face,0.)))
}

fn cast_mesh(
    flight: Flight,
    mesh: &geometry::FixedGeometry,
    limit: f64,
    other: Option<Flight>,
    source: Option<&geometry::FixedGeometry>,
) -> Result<Option<(f64, summaries::Face)>, ()> {
    cast_mesh_contact(flight, mesh, limit, other, source, false)
}

fn cast_mesh_contact(
    flight: Flight,
    mesh: &geometry::FixedGeometry,
    limit: f64,
    other: Option<Flight>,
    source: Option<&geometry::FixedGeometry>,
    check_edges: bool,
) -> Result<Option<(f64, summaries::Face)>, ()> {
    // With two flights, mesh is local to the first and source belongs to
    // the second. With one, mesh is fixed and source moves with the flight.
    let tip_a = flight.sensor_speed_bound(if other.is_some() {Some(mesh)} else {source});
    let tip_b = other.map_or(0.,|b| b.sensor_speed_bound(source));
    let bound = tip_a + tip_b + len3(sub3(flight.linear,other.map_or([0.;3],|b| b.linear)));
    if bound < 1e-10 {
        return Ok(None);
    }
    let mut cursor = SpinCursor::default();
    let mut work = 0;
    let mut time = 0.;
    let mut release = 1e-6 / bound;
    let mut search = source.map(|m| mesh.mesh_gap_search(m, &mut work)).transpose().map_err(|_| ())?;
    let rates = flight
        .tumble
        .as_ref()
        .map_or((len3(flight.angular), 0.), FreeSpin::angular_bounds);
    // Keep the triangles in their own frame. When the mesh moves, the
    // primitive follows the inverse pose, not a constant reverse velocity.
    let mut second = SpinCursor::default();
    'advance: for _ in 0..128 {
        let (pose, angular) = flight.sample(time, &mut cursor);
        let target = other.map(|b| b.sample(time, &mut second));
        let part = target.map_or(pose, |(post, _)| precise::relative_to(&pose, &post));
        let velocity = |p| {
            let v = flight.velocity(time, p, angular);
            match (other, target) {
                (Some(b), Some((_, omega))) => sub3(v, b.velocity(time, p, omega)),
                _ => v,
            }
        };
        let contact = |point, normal| {
            // The face solver needs the full patch even when just one edge
            // closes. Test vertices in world space without moving the centroid.
            let world_point = |p| if other.is_some() {
                add3(pose.position, mul_mat_vec(&pose.rotation, p))
            } else { p };
            let axis = if other.is_some() {
                scale3(mul_mat_vec(&pose.rotation, normal), -1.)
            } else { normal };
            let mut incoming = false;
            let mut check = |p| {
                if check_edges && !incoming {
                    incoming = dot3(velocity(world_point(p)), axis) < -1e-9;
                }
            };
            let mut face = if let Some(source)=source {
                box_contact::oriented_mesh_patch(source,mesh,point,normal,part.position,part.rotation,
                    |offset| check(add3(point,offset)))
            } else {
                box_contact::mesh_patch(&part, mesh, point, normal, None, check)
            };
            face.point = world_point(face.point);
            if other.is_some() {
                face.normal = scale3(mul_mat_vec(&pose.rotation, face.normal), -1.);
            }
            let closing = (incoming && (face.area > 0. || face.length > 1e-7))
                || dot3(velocity(face.point), face.normal) < -1e-9;
            (face, closing)
        };
        let reach = bound * (limit - time) + 1e-7;
        let spin =
            other
                .is_none()
                .then_some((flight.pivot(time), flight.linear, angular, bound, rates));
        // Each piece has its own separating plane. Compare safe times
        // (expressed in units of bound * time) before picking a witness:
        // a farther piece can close much faster than the nearest one.
        let closing_speed = |normal:[f64;3]| {
            let (axis,linear,tip) = if let Some(b) = other {
                let axis = mul_mat_vec(&pose.rotation,normal);
                (axis,sub3(flight.linear,b.linear),b.projected_tip_bound(axis,tip_b))
            } else {
                (scale3(normal,-1.),flight.linear,0.)
            };
            dot3(linear,axis) + flight.projected_tip_bound(axis,tip_a) + tip
        };
        let travel = |gap:f64, normal:[f64;3]| {
            let closing = closing_speed(normal);
            if closing <= 0. || (gap == 0. && closing <= 1e-9) { return f64::INFINITY; }
            if gap <= 1e-7 || closing >= bound*0.5 { return gap; }
            // Stop just shy of contact to preserve the incoming normal.
            ((gap-5e-8)*bound/closing).max(gap)
        };
        let budget = Some(&travel as &dyn Fn(f64,[f64;3])->f64);
        let query = match search.as_mut() {
            Some(pair) => pair.probe(&part, reach, &mut work, budget),
            None => mesh.motion_gap(&part, reach, &mut work, spin, budget),
        };
        let Some((gap, distance, point, normal)) = query.map_err(|_| ())? else {
            return Ok(None);
        };
        if normal == [0.; 3] {
            // Rewinding a flat pivot drives the opposite edge into the
            // support. Recover the plane at the actual pose first.
            if check_edges && time == 0. {
                let patch = match source {
                    Some(m) => mesh_pair_contact(&part, m, mesh),
                    None => owned_mesh_contact(&part, mesh),
                };
                if let Some((face, depth)) = patch {
                    // A quarter turn stored as f32 can lower the outer
                    // tip by a few ulps even when the axle is level.
                    let flush_line = face.length > 1e-7 && depth.abs() <= 2e-7;
                    if flush_line || (depth.abs() <= 1e-7 && face.area > 0.) {
                        let (face, closing) = contact(face.point, face.normal);
                        if closing && (flush_line || dot3(velocity(face.point),face.normal) >= -1e-9) {
                            return Ok(Some((time, face)));
                        }
                    }
                }
            }
            // At exact contact the closest points coincide. Recover the
            // incoming normal from a tiny reverse step about the mass center.
            // Never commit the probe pose or rewind the tumble integrator.
            let rewind = |f: &Flight, p: Solid, omega, dt: f64| {
                let pivot = f.pivot(time);
                let speed = len3(omega);
                let turn = if speed > 1e-10 {
                    axis_angle_matrix(scale3(omega, 1. / speed), -dt * speed)
                } else {
                    IDENTITY_ROT
                };
                Solid {
                    position: add3(
                        sub3(pivot, scale3(f.linear, dt)),
                        mul_mat_vec(&turn, sub3(p.position, pivot)),
                    ),
                    rotation: mul_mat(&turn, &p.rotation),
                    ..p
                }
            };
            let mut probe = 1e-6 / bound;
            for _ in 0..4 {
                let before = rewind(&flight, pose, angular, probe);
                let before = match (other, target) {
                    (Some(b), Some((post, omega))) => {
                        precise::relative_to(&before, &rewind(&b, post, omega, probe))
                    }
                    _ => before,
                };
                // Recover the nearest incoming face in distance units. A
                // tangent support must not hide it during the reverse probe.
                let incoming = |gap:f64, normal:[f64;3]| {
                    if closing_speed(normal) <= 1e-9 { f64::INFINITY } else { gap }
                };
                let query = match search.as_mut() {
                    Some(pair) => pair.probe(&before, 2. * bound * probe, &mut work, Some(&incoming)),
                    None => mesh.motion_gap(&before, 2. * bound * probe, &mut work, None, Some(&incoming)),
                };
                if let Some((_, _, point, normal)) = query.map_err(|_| ())? {
                    if normal != [0.; 3] {
                        let (face, closing) = contact(point, normal);
                        if closing {
                            return Ok(Some((time, face)));
                        }
                    }
                }
                if time >= limit {
                    return Ok(None);
                }
                let next = (time + probe).min(limit);
                let after = flight.sample(next, &mut SpinCursor::default()).0;
                let after = other.map_or(after, |b| {
                    precise::relative_to(&after, &b.sample(next, &mut SpinCursor::default()).0)
                });
                let overlap = match source {
                    Some(m) => mesh.mesh_within(&m.at_pose(&after), 0., &mut work),
                    None => mesh.within_motion(&after, 0., &mut work),
                };
                if !overlap.ok_or(())? {
                    time = next;
                    continue 'advance;
                }
                probe *= 4.;
            }
            // Neither side separated: leave penetration to the overlap solver.
            return Err(());
        }
        if distance <= 1e-7 && gap <= 1e-7 {
            let (face, closing) = contact(point, normal);
            if closing {
                return Ok(Some((time, face)));
            }
            if time >= limit {
                return Ok(None);
            }
            time = (time + release).min(limit);
            release *= 2.;
        } else {
            if time >= limit {
                return Ok(None);
            }
            time = (time + (gap - 5e-8).max(1e-8) / bound).min(limit);
            release = 1e-6 / bound;
        }
    }
    Err(())
}

// Predict only. A different flight may shorten the interval before we commit
// the impulse, touch events or collision summaries.
pub(super) fn wall(
    ctx: &world::WorldRef,
    body: &SimulatedAssembly,
    colliders: Colliders<'_>,
    ignore: &CollisionFilter,
    mut limit: f64,
) -> Result<Option<Wall>, ()> {
    let mut hit: Option<Wall> = None;
    for (member, (id, _, moving, _)) in round::solids(body).enumerate() {
        let flight = Flight::body(body, moving);
        let speed = flight.speed_bound();
        let area = flight.sensor_area(limit,body.local_geometry(ctx,id).map(|(_,mesh)|mesh));
        let excluded = ignore.get(id);
        for (collider, col) in colliders.nearby(area) {
            if !round::eligible(body, col, area, excluded) {
                continue;
            }
            let supported = body.grounded && (body.floor_index == Some(collider)
                || body.other_supports.as_ref().is_some_and(|ids| ids.contains(&col.id)));
            let impact = if col.shape & precise::MESH != 0 {
                let mesh = colliders.scene.mesh(ctx, col).ok_or(())?;
                cast_mesh_contact(
                    flight,
                    &mesh,
                    limit,
                    None,
                    body.local_geometry(ctx, id).map(|(_, m)| m),
                    !supported,
                )?
            } else {
                let part = precise::posed(ctx, &col.id, col.shape, col.bounds).ok_or(())?;
                let fixed = Flight {
                    tumble: None,
                    offset: 0.,
                    part,
                    center: part.position,
                    linear: [0.; 3],
                    angular: [0.; 3],
                };
                if let Some((_, mesh)) = body.local_geometry(ctx, id) {
                    cast_mesh_contact(flight, mesh, limit, Some(fixed), None, !supported)?
                } else {
                    // A support impulse can itself start a pivot. Don't
                    // count that pivot as a second landing on the same tile.
                    cast(flight, fixed, limit, !supported)?
                }
            };
            if let Some((time, face)) = impact {
                if let Some(first) = hit.as_mut() {
                    let closing_bound = speed + len3(body.lin_vel);
                    if (first.time - time) * closing_bound <= 1e-7
                        && dot3(first.face.normal, face.normal) > 1. - 1e-8
                    {
                        first.time = first.time.min(time);
                        limit = first.time;
                        if first.tied.len() < MAX_ACTIVE_TOUCHES - 1 {
                            first.tied.push((member, collider, face));
                        }
                        continue;
                    }
                }
                limit = time;
                hit = Some(Wall {
                    time,
                    collider,
                    member,
                    face,
                    tied: Vec::new(),
                });
            }
        }
    }
    Ok(hit)
}

pub(super) fn bounds(body: &SimulatedAssembly, h: f64) -> Aabb3 {
    let mut areas = round::solids(body).map(|(_, _, part, _)| member_bounds(body, part, h));
    let mut bounds = areas.next().unwrap_or_else(|| body.contact_bounds());
    for area in areas {
        bounds.include(area);
    }
    bounds
}

pub(super) fn member_bounds(body: &SimulatedAssembly, part: Solid, h: f64) -> Aabb3 {
    let flight = Flight::body(body, part);
    flight.sensor_area(h,None)
}
