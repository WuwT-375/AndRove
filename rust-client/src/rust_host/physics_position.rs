//! Legacy position servo. Keep telemetry outside the replicated property map.
use super::*;

#[derive(Clone)]
pub(super) struct Servo {
    pub id: String,
    pub part: Arc<str>,
    pub goal: [f64; 3],
    pub offset: [f64; 3],
    pub limits: [f64; 3],
    pub p: f64,
    pub d: f64,
    pub force: Cell<[f64; 3]>,
    pub arrived: Cell<bool>,
    pub previous: Cell<[f64;3]>,
}

pub(super) struct Record {
    pub root: Arc<str>,
    pub part: Arc<str>,
    pub goal: Option<[f64; 3]>,
    pub force: [f64; 3],
}

impl Record {
    // A displaced servo has no last force. Only a completed goal carries
    // information across reattachment (suppressing duplicate ReachedTarget).
    pub(super) fn retain_displaced(&mut self) -> bool {
        self.force = [0.; 3];
        self.goal.is_some()
    }
}

impl Servo {
    pub(super) fn powered(&self) -> bool {
        (self.p > 0. || self.d > 0.) && self.limits.iter().any(|&v| v > 0.)
    }

    pub(super) fn needs_sample(&self, ctx: &world::WorldRef, record: Option<&Record>) -> bool {
        if self.powered() {
            return true;
        }
        let Some(r) = record.filter(|r| r.part == self.part && r.force == [0.; 3]) else {
            return true;
        };
        // A passive servo cannot move a resting assembly. Only sample a
        // newly reached goal; moving bodies are observed on every substep.
        r.goal != Some(self.goal)
            && read_part_frame(ctx, &self.part)
                .is_some_and(|(p, _)| len3(sub3(self.goal, p)) <= 0.1)
    }

    fn error(&self, body: &SimulatedAssembly) -> [f64; 3] {
        sub3(
            self.goal,
            add3(body.pos, mul_mat_vec(&body.rot, self.offset)),
        )
    }

    pub(super) fn solve(&self, body: &SimulatedAssembly, h: f64) -> [f64; 3] {
        let impulse = self.project(body, h, [0.; 3], 1.);
        self.force.set(scale3(impulse, 1. / h));
        add3(body.lin_vel, scale3(impulse, 1. / body.mass))
    }

    pub(super) fn request(&self, body: &SimulatedAssembly, velocity: [f64; 3], h: f64) -> [f64; 3] {
        let arm = sub3(
            mul_mat_vec(&body.rot, self.offset),
            sub3(body.center(), body.pos),
        );
        let speed = add3(velocity, cross3(body.ang_vel, arm));
        sub3(
            scale3(self.error(body), self.p),
            scale3(speed, self.d + self.p * h),
        )
    }

    pub(super) fn at_speed(
        &self,
        body: &SimulatedAssembly,
        velocity: [f64; 3],
        h: f64,
    ) -> [f64; 3] {
        let request = self.request(body, velocity, h);
        std::array::from_fn(|i| {
            let limit = self.limits[i].max(0.);
            request[i].clamp(-limit, limit) * h
        })
    }

    pub(super) fn project(
        &self,
        body: &SimulatedAssembly,
        h: f64,
        previous: [f64; 3],
        relaxation: f64,
    ) -> [f64; 3] {
        // Implicit spring/damper, including gravity and external impulses.
        // Measure the parent part's position even when it isn't the root.
        let damping = self.d + self.p * h;
        let request = self.request(body, body.lin_vel, h);
        let factor = body.mass / (body.mass + damping * h);
        // Speed already includes the previous impulse, so solve only for
        // the difference from the force requested at this speed.
        std::array::from_fn(|i| {
            let cap = self.limits[i].max(0.) * h;
            let delta = (request[i] * h - previous[i]) * factor;
            (previous[i] + relaxation * delta).clamp(-cap, cap)
        })
    }
}

pub(super) type Observers = Vec<(usize, Box<Servo>)>;

fn servos<'a>(
    bodies: &'a [SimulatedAssembly],
    passive: &'a Observers,
) -> impl Iterator<Item = (&'a SimulatedAssembly, &'a Servo)> {
    bodies
        .iter()
        .flat_map(|body| {
            body.movers.iter().filter_map(move |m| match m {
                MoverSpec::BodyPosition(s) => Some((body, s.as_ref())),
                _ => None,
            })
        })
        .chain(passive.iter().map(|(i, s)| (&bodies[*i], s.as_ref())))
}

pub(super) fn bind(bodies: &mut [SimulatedAssembly], passive: &Observers, state: &LocalPhysicsState) {
    let start = |body: &SimulatedAssembly, s: &Servo| {
        let done = state.positions.get(&s.id)
            .is_some_and(|r| r.part == s.part && r.goal == Some(s.goal));
        s.arrived.set(done);
        if !done {
            s.previous.set(add3(body.pos,mul_mat_vec(&body.rot,s.offset)));
        }
        !done
    };
    for body in &mut *bodies {
        for mover in &body.movers {
            if let MoverSpec::BodyPosition(s) = mover {
                body.walk_target |= start(body,s);
            }
        }
    }
    for (i,s) in passive {
        bodies[*i].walk_target |= start(&bodies[*i],s);
    }
}

pub(super) fn observe(bodies: &[SimulatedAssembly], passive: &Observers, h: f64, paths: &mut rocket::Paths) {
    for (body, s) in servos(bodies, passive) {
        if s.arrived.get() { continue; }
        let current = add3(body.pos,mul_mat_vec(&body.rot,s.offset));
        let previous = s.previous.replace(current);
        s.arrived.set(paths.reaches_fixed(body,s.offset,previous,current,s.goal,h,0.1));
    }
}

pub(super) fn publish(
    lua: &Lua,
    ctx: &world::WorldRef,
    state: &Rc<RefCell<LocalPhysicsState>>,
    bodies: &[SimulatedAssembly],
    passive: &Observers,
    root: &Arc<str>,
    fallen: &ActiveRoots,
) -> mlua::Result<()> {
    let mut events = Vec::new();
    {
        let mut st = state.borrow_mut();
        let w = ctx.borrow();
        for (_, s) in servos(bodies, passive) {
            if !w.nodes.is_live(&s.id) || (!fallen.is_empty()
                && (fallen.contains(s.part.as_ref()) || !in_world_root(&w, &s.id, root))) {
                continue;
            }
            let record = match st.positions.get_mut(&s.id) {
                Some(r) => r,
                None => st.positions.entry(s.id.clone()).or_insert_with(|| Record {
                    root: root.clone(),
                    part: s.part.clone(),
                    goal: None,
                    force: [0.; 3],
                }),
            };
            if record.root != *root {
                record.root = root.clone();
            }
            if record.part != s.part {
                record.part = s.part.clone();
                record.goal = None;
            }
            record.force = s.force.get();
            if record.goal != Some(s.goal) {
                record.goal = None;
                if s.arrived.get() {
                    record.goal = Some(s.goal);
                    events.push(&s.id);
                }
            }
        }
    }
    for id in events {
        signals::fire(lua, ctx, id, "ReachedTarget", MultiValue::new())?;
    }
    Ok(())
}

pub(super) fn install(ctx: &world::WorldRef) {
    for key in ["GetLastForce", "lastForce"] {
        world::register_method(ctx, "BodyPosition", key, |lua, ctx, id, _| {
            let state = ensure_state(lua);
            let st = state.borrow();
            let force = st
                .positions
                .get(id)
                .filter(|r| {
                    let w = ctx.borrow();
                    st.world_uid == w.uid
                        && w.nodes.live_parent_str(id).as_deref() == Some(r.part.as_ref())
                        && in_world_root(&w, id, &r.root)
                })
                .map_or([0.; 3], |r| r.force);
            let [x, y, z] = force.map(|v| v as f32);
            Ok(MultiValue::from_vec(vec![Value::Vector(
                mlua::Vector::new(x, y, z),
            )]))
        });
    }
}
