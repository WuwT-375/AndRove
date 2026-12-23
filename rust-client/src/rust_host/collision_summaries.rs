//! Per-frame contact patches from the solver, independent of CanTouch.
//! Nothing is retained on an idle frame or a world with no subscribers.
use super::*;
use mlua::Vector;
use std::collections::BTreeMap;

const SIGNAL: &str = "$CollisionSummaries";
const MAX_PATCHES: usize = 16_384;

#[cfg(test)]
#[test]
fn last_collision_patch_reaches_both_subscribers() {
    use crate::rust_host::scheduler;
    let (lua, ctx, sched) = super::tests::setup_world(Vec::new());
    lua.load(r#"
        a = Instance.new("Part",workspace)
        b = Instance.new("Part",workspace)
        c = Instance.new("Part",workspace)
        a:BindToCollisionSummaries(function(rows) left = rows end)
        b:BindToCollisionSummaries(function(rows) right = rows end)
    "#).exec().unwrap();
    let id = |key: &str| world::instance_id(&lua.globals().get::<Value>(key).unwrap()).unwrap();
    let (a,b,c) = (id("a"),id("b"),id("c"));
    let mut frame = Frame::new(&lua, &ctx, &id("workspace")).unwrap();
    let still = Motion { center: [0.;3], linear: [0.;3], angular: [0.;3] };
    let moving = Motion { linear: [1.,0.,0.], ..still };
    let face = Face { point: [0.;3], normal: [1.,0.,0.], area: 1., length: 0. };
    // Distinct hits use the entire budget, even at the same instant.
    for i in 1..MAX_PATCHES {
        frame.pair(&a, &c, still, still, Face { point: [i as f64,0.,0.], ..face });
    }
    frame.pair(&a, &b, still, moving, face);
    assert_eq!(frame.mark().0, MAX_PATCHES);
    frame.rollback((0,0));
    // A rejected sweep must not suppress the next hit. Reversed duplicate
    // support samples must not crowd a later impact out of the frame.
    let reverse = Face { normal: [-1., -0., 0.], ..face };
    for _ in 0..MAX_PATCHES {
        frame.pair(&a, &c, still, still, face);
        frame.pair(&c, &a, still, still, reverse);
    }
    assert_eq!(frame.mark().0, 1);
    frame.time = 0.01;
    frame.pair(&a, &c, still, still, face);
    frame.pair(&a, &b, still, moving, face);
    frame.flush(&lua).unwrap();
    let report = scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_millis(50));
    assert!(report.errors.is_empty());
    lua.load(r#"
        assert(#left == 3 and left[3].Part1 == b and left[1].Time < left[2].Time)
        assert(right and #right == 1 and right[1].Part1 == a, "lost reciprocal patch")
        assert(right[1].Normal == -left[3].Normal)
        assert(right[1].RelativeVelocity == -left[3].RelativeVelocity)
    "#).exec().unwrap();
}

pub(super) fn bind(
    lua: &Lua,
    ctx: &world::WorldRef,
    part: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let Some(Value::Function(callback)) = args.front() else {
        return Err(err("BindToCollisionSummaries expects a callback function"));
    };
    if !world::is_a(ctx, part, "BasePart") || !in_workspace(ctx, part) {
        return Err(err(
            "BindToCollisionSummaries requires a BasePart in Workspace",
        ));
    }
    let c = signals::connect_callback(lua, ctx, part, SIGNAL, callback.clone(), false)?;
    // Local parts at rest start out passive in a headless world. Wake just
    // this assembly once so gravity can produce its first contact. The
    // existing solver can still put it to sleep. Never adopt a remote body.
    if ctx.borrow().nodes.server_owned(part) == Some(false)
        && read_bool(ctx, part, "Anchored") == Some(false)
        && !world::is_a(ctx, part, "Terrain")
        && ctx.borrow().services.get("Workspace")
            .is_some_and(|ws| in_world_root(&ctx.borrow(), part, ws))
    {
        let state = ensure_state(lua);
        let mut state = state.borrow_mut();
        state.ensure_world(ctx);
        if !state.sleeping_part(part) {
            state.active_roots.insert(part.to_owned());
            state.paused_activity = false;
        }
    }
    Ok(MultiValue::from_vec(vec![c]))
}

fn in_workspace(ctx: &world::WorldRef, part: &str) -> bool {
    ctx.borrow().services.get("Workspace").is_some_and(|ws| world::is_inside(ctx, part, ws))
}

struct Patch {
    part: Arc<str>,
    other: Arc<str>,
    time: f64,
    point: [f64; 3],
    normal: [f64; 3],
    relative: [f64; 3],
    area: f64,
}

impl Patch {
    fn hash(&self, hashes: &foldhash::fast::RandomState) -> u64 {
        use std::hash::BuildHasher;
        // Equality treats both signs of zero alike, including flipped normals.
        let bits = |v: f64| if v == 0. { 0 } else { v.to_bits() };
        hashes.hash_one((&self.part, &self.other, bits(self.time), self.point.map(bits), self.normal.map(bits)))
    }
}

pub(super) struct Frame {
    track_impacts: bool,
    impacts: Vec<(PersistentPair,f64,bool)>,
    ctx: world::WorldRef,
    watched: HashSet<String>,
    patches: Vec<Patch>,
    index: hashbrown::HashTable<usize>,
    hashes: foldhash::fast::RandomState,
    pub(super) time: f64,
    pub(super) substep: f64,
}

#[derive(Clone, Copy)]
pub(super) struct Motion {
    center: [f64; 3],
    linear: [f64; 3],
    pub(super) angular: [f64; 3],
}
impl Motion {
    pub(super) fn controller(mut self, delta: [f64; 3], velocity: [f64; 3]) -> Self {
        self.linear = velocity;
        self.translated(delta)
    }
    pub(super) fn of(body: &SimulatedAssembly) -> Self {
        Self {
            center: body.center(),
            linear: body.lin_vel,
            angular: body.ang_vel,
        }
    }
    // Straight casts discover the contact before advancing the body. Evaluate
    // angular velocity about the center at contact, not the start of the cast.
    pub(super) fn translated(mut self, offset: [f64; 3]) -> Self {
        self.center = add3(self.center, offset);
        self
    }
    pub(super) fn fixed(ctx: &world::WorldRef, b: &StaticCollider) -> Self {
        let angular = read_vec3_prop(ctx, &b.id, "AssemblyAngularVelocity").unwrap_or_default();
        let center = if angular == [0.; 3] {
            [0.; 3]
        } else {
            geometry::assembly_center_for_motion(ctx, &b.id)
                .unwrap_or_else(|| scale3(add3(b.bounds.min, b.bounds.max), 0.5))
        };
        Self {
            center,
            angular,
            linear: read_vec3_prop(ctx, &b.id, "AssemblyLinearVelocity").unwrap_or_default(),
        }
    }
    pub(super) fn at(self, point: [f64; 3]) -> [f64; 3] {
        add3(self.linear, cross3(self.angular, sub3(point, self.center)))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Face {
    pub(super) point: [f64; 3],
    pub(super) normal: [f64; 3],
    pub(super) area: f64,
    // Keep the span of line contacts separate from reported surface area.
    pub(super) length: f64,
}
impl Face {
    pub(super) fn merge_support(&mut self, other: Self) -> bool {
        if dot3(self.normal, other.normal) <= 1. - 1e-8 {
            return false;
        }
        let (weight, added) = if self.area > 0. && other.area > 0. {
            (&mut self.area, other.area)
        } else if self.length > 0. && other.length > 0. {
            (&mut self.length, other.length)
        } else {
            return false;
        };
        *weight += added;
        self.point = add3(
            self.point,
            scale3(sub3(other.point, self.point), added / *weight),
        );
        true
    }
    pub(super) fn nearest(a: Aabb3, b: Aabb3) -> Self {
        let depth = |k: usize| a.max[k].min(b.max[k]) - a.min[k].max(b.min[k]);
        let axis = (0..3)
            .min_by(|&x, &y| depth(x).total_cmp(&depth(y)))
            .unwrap();
        let sign = if a.min[axis] + a.max[axis] >= b.min[axis] + b.max[axis] {
            1.
        } else {
            -1.
        };
        Self::between(a, b, axis, sign)
    }
    // Normal points away from B into A. The area comes from the two
    // tangential overlap intervals; a corner contact has zero area.
    pub(super) fn between(a: Aabb3, b: Aabb3, axis: usize, sign: f64) -> Self {
        let mut point = [0.; 3];
        let mut normal = [0.; 3];
        let mut area = 1.;
        normal[axis] = sign;
        for k in 0..3 {
            if k == axis {
                point[k] = if sign > 0. { b.max[k] } else { b.min[k] };
            } else {
                let lo = a.min[k].max(b.min[k]);
                let hi = a.max[k].min(b.max[k]);
                area *= (hi - lo).max(0.);
                point[k] = (lo + hi) * 0.5;
            }
        }
        Self {
            point,
            normal,
            area,
            length: 0.,
        }
    }
}

impl Frame {
    #[cfg(test)]
    pub(super) fn new(lua: &Lua, ctx: &world::WorldRef, root: &str) -> Option<Box<Self>> {
        Self::with_impacts(lua,ctx,root,false)
    }
    pub(super) fn with_impacts(lua:&Lua,ctx:&world::WorldRef,root:&str,track_impacts:bool)->Option<Box<Self>> {
        let mut watched = signals::observed_ids(lua, ctx, &[SIGNAL]).remove(SIGNAL).unwrap_or_default();
        if !world::is_a(ctx, root, "Workspace") && !in_workspace(ctx, root) {
            watched.clear();
        }
        // Subscriptions follow Workspace ancestry, but contact sets and
        // timestamps belong only to the nearest simulated WorldRoot.
        watched.retain(|id| in_world_root(&ctx.borrow(), id, root));
        if watched.is_empty() && !track_impacts {
            return None;
        }
        Some(Box::new(Self {
            track_impacts,
            impacts: Vec::new(),
            ctx: ctx.clone(),
            watched,
            patches: Vec::new(),
            index: hashbrown::HashTable::new(),
            hashes: Default::default(),
            time: 0.,
            substep: 0.,
        }))
    }
    pub(super) fn mark(&self) -> (usize,usize) {
        (self.patches.len(),self.impacts.len())
    }
    pub(super) fn rollback(&mut self, (mark,impacts): (usize,usize)) {
        self.impacts.truncate(impacts);
        if !self.index.is_empty() {
            for i in mark..self.patches.len() {
                let hash = self.patches[i].hash(&self.hashes);
                if let Ok(entry) = self.index.find_entry(hash, |&slot| slot == i) {
                    entry.remove();
                }
            }
        }
        self.patches.truncate(mark);
    }
    fn impact(&mut self,a:&str,b:&str) {
        if self.track_impacts && self.impacts.len()<MAX_PATCHES {
            if let Some(pair)=persistent_pair(&self.ctx.borrow(),a,b) {
                self.impacts.push((pair,self.time,false));
            }
        }
    }
    pub(super) fn finish_impacts(&mut self,visits:&mut SensorVisits,step:usize,end:f64,h:f64) {
        // Independent bodies can report contacts out of flight order.
        self.impacts.sort_unstable_by(|a,b|a.1.total_cmp(&b.1).then(b.2.cmp(&a.2)));
        for (pair,time,approached) in self.impacts.drain(..) {
            let t=step as f64+(1.+(time-end)/h).clamp(0.,1.);
            if let Some((start,stop,_))=visits.impacts.get_mut(&pair) {
                // Only a fresh approach through open space proves separation.
                // Duplicate faces and resting support samples stay one visit.
                if approached && t>*stop+1e-8 && visits.impact_gaps.len()<MAX_PATCHES {
                    visits.impact_gaps.push((pair,*stop,t));
                }
                *start=start.min(t);
                *stop=stop.max(t);
            } else if visits.impacts.len()<MAX_ACTIVE_TOUCHES {
                visits.impacts.insert(pair,(t,t,approached));
            }
        }
    }
    // Only the uninterrupted flight leading into this impact establishes
    // separation. A whole substep can include other changes of direction.
    pub(super) fn moving_sweep(&mut self,a:&str,b:&str,ma:Motion,mb:Motion,face:Face,flight:f64) {
        let before=self.impacts.len();
        self.pair(a,b,ma,mb,face);
        if let Some((_,_,approached))=self.impacts.get_mut(before) {
            let closing=dot3(sub3(mb.linear,ma.linear),face.normal);
            *approached=closing*flight>TOUCH_MARGIN;
        }
    }
    pub(super) fn pair(&mut self, a: &str, b: &str, ma: Motion, mb: Motion, face: Face) {
        self.impact(a,b);
        if self.patches.len() >= MAX_PATCHES || (!self.watched.contains(a) && !self.watched.contains(b)) {
            return;
        }
        // Reserve one slot per physical patch, independent of subscriber count.
        let w = self.ctx.borrow();
        let (Some(part), Some(other)) = (w.nodes.shared_id(a), w.nodes.shared_id(b)) else { return };
        let mut patch = Patch {
            part,
            other,
            time: self.time,
            point: face.point,
            normal: face.normal,
            relative: sub3(mb.at(face.point), ma.at(face.point)),
            area: face.area,
        };
        // Use a consistent orientation even if the support probe and the
        // sweep discover the same contact from opposite sides.
        if a > b {
            std::mem::swap(&mut patch.part, &mut patch.other);
            patch.normal = scale3(patch.normal, -1.);
            patch.relative = scale3(patch.relative, -1.);
        }
        let same = |p: &Patch| p.time == patch.time && p.point == patch.point
            && p.normal == patch.normal && p.part == patch.part && p.other == patch.other;
        // Small frames need no extra allocation. Larger ones index only
        // slots, never a second copy of the contact geometry.
        let patches = &self.patches;
        if patches.len() < 8 && self.index.is_empty() {
            if patches.iter().any(same) { return; }
        } else {
            let hash_at = |&i: &usize| patches[i].hash(&self.hashes);
            if self.index.is_empty() {
                for i in 0..patches.len() {
                    self.index.insert_unique(hash_at(&i), i, hash_at);
                }
            }
            let hash = patch.hash(&self.hashes);
            if self.index.find(hash, |&i| same(&patches[i])).is_some() { return; }
            self.index.insert_unique(hash, patches.len(), hash_at);
        }
        self.patches.push(patch);
    }
    // Controller sweeps discover the hit after integration. Move the patch
    // and both velocity origins back to the same instant before reporting.
    pub(super) fn swept_pair(
        &mut self, a: &SimulatedAssembly, b: &SimulatedAssembly, aid: &str, bid: &str,
        fraction: f64, mut face: Face, surface_velocity: Option<[f64; 3]>, shared_fall: bool,
    ) {
        if !self.watched.contains(aid) && !self.watched.contains(bid) {
            let end=self.time;
            self.time-=self.substep*(1.-fraction);
            self.impact(aid,bid);
            self.time=end;
            return;
        }
        let end = self.time;
        let remaining = 1. - fraction;
        let rewind = |body: &SimulatedAssembly| {
            let mut offset = scale3(sub3(body.step_start, body.pos), remaining);
            let mut motion = Motion::of(body);
            if let Some(walk) = body.walk.as_ref().filter(|w| w.arc_bend != 0. && self.substep > 0.) {
                offset[1] -= walk.arc_bend * fraction * remaining;
                motion.linear[1] -= 2. * walk.arc_bend * remaining / self.substep;
            }
            motion.translated(offset)
        };
        let mut ma = rewind(a);
        let mut mb = rewind(b);
        if shared_fall && self.substep > 0. {
            let (walker, other) = if a.walk.is_some() { (a, &mut mb) } else { (b, &mut ma) };
            let bend = walker.walk.as_ref().map_or(0., |walk| walk.arc_bend);
            face.point[1] -= bend * fraction * remaining;
            let rigid = if a.walk.is_some() { b } else { a };
            let travel = rigid.pos[1] - rigid.step_start[1];
            other.center[1] += ((rigid.lin_vel[1] * self.substep - bend) - travel) * fraction;
            other.center[1] -= bend * fraction * remaining;
            other.linear[1] -= 2. * bend * remaining / self.substep;
        }
        // Face points are expressed relative to A's straight sweep, even
        // when its actual center follows an arc.
        face.point = add3(face.point, scale3(sub3(a.step_start, a.pos), remaining));
        self.time = end - self.substep * remaining;
        // A spinning weld's root traces an arc around the mass center.
        // Rewinding its endpoint translation cannot recover the velocity
        // at the struck member. Use the solver's sample when available.
        let other = match surface_velocity {
            Some(linear) => Motion { center: face.point, linear, angular: [0.; 3] },
            None => mb,
        };
        self.pair(aid, bid, ma, other, face);
        self.time = end;
    }
    pub(super) fn fixed_sweep(&mut self,a:&str,ma:Motion,b:&StaticCollider,face:Face,travel:f64) {
        let before=self.impacts.len();
        self.fixed(a,ma,b,face);
        if let Some((_,_,approached))=self.impacts.get_mut(before) {
            *approached=travel>TOUCH_MARGIN;
        }
    }
    pub(super) fn fixed(&mut self, a: &str, ma: Motion, b: &StaticCollider, face: Face) {
        if !self.watched.contains(a) && !self.watched.contains(b.id.as_ref()) {
            self.impact(a,&b.id);
            return;
        }
        let mb = Motion::fixed(&self.ctx, b);
        self.pair(a, &b.id, ma, mb, face);
    }
    pub(super) fn flush(mut self, lua: &Lua) -> mlua::Result<()> {
        // Independent flights may visit the same support in body order.
        // Keep simultaneous rows stable. No more rollbacks after this point.
        drop(self.index);
        self.patches.sort_by(|a, b| a.time.total_cmp(&b.time));
        let mut by_part = BTreeMap::<&str, Vec<(&Patch, &str, f64)>>::new();
        for p in &self.patches {
            for (part, other, sign) in [
                (p.part.as_ref(), p.other.as_ref(), 1.),
                (p.other.as_ref(), p.part.as_ref(), -1.),
            ] {
                if !self.watched.contains(part) { continue; }
                by_part.entry(part).or_default().push((p, other, sign));
            }
        }
        let vec = |v: [f64; 3]| Vector::new(v[0] as f32, v[1] as f32, v[2] as f32);
        for (id, items) in by_part {
            if !in_workspace(&self.ctx, &id)
                || !signals::has_receivers(lua, &self.ctx, &id, SIGNAL)?
            {
                continue;
            }
            let part = world::instance(lua, &self.ctx, &id)?;
            let batch = lua.create_table_with_capacity(items.len(), 0)?;
            let mut i = 0;
            for (p, other, sign) in items {
                if !self.ctx.borrow().nodes.is_live(other) {
                    continue;
                }
                let row = lua.create_table_with_capacity(0, 7)?;
                row.raw_set("Time", p.time)?;
                row.raw_set("Part0", part.clone())?;
                row.raw_set("Part1", world::instance(lua, &self.ctx, other)?)?;
                row.raw_set("Point", vec(p.point))?;
                row.raw_set("Normal", vec(scale3(p.normal, sign)))?;
                row.raw_set("RelativeVelocity", vec(scale3(p.relative, sign)))?;
                row.raw_set("Area", p.area)?;
                i += 1;
                batch.raw_set(i, row)?;
            }
            if i > 0 {
                signals::fire(
                    lua,
                    &self.ctx,
                    &id,
                    SIGNAL,
                    MultiValue::from_vec(vec![Value::Table(batch)]),
                )?;
            }
        }
        Ok(())
    }
}
