use super::*;
use crate::rust_host::temporal::RandomValue;
use std::cell::Cell;

// Looping clips wrap negative phase around zero. Once clips instead
// traverse a bounded interval and can start at either endpoint.
fn distance_to_boundary(phase: f64, rate: f64, duration: f64, once: bool) -> f64 {
    if once {
        if rate < 0. { phase } else { duration - phase }
    } else if phase * rate.signum() < 0. {
        phase.abs()
    } else {
        duration - phase.abs()
    }
}

#[derive(Clone, Copy, Default)]
struct State {
    current: Option<usize>,
    previous: Option<usize>,
    current_reversed: bool,
    previous_reversed: bool,
    age: f64,
    before: f64,
    started: bool,
    waiting_for_rate: bool,
    cycles: u32,
    boundary: bool,
    defer_overlap: bool,
    fade: Option<(f64, bool)>,
}

struct Gate {
    rank: usize,
    trigger: bool,
    release: bool,
    mode: String,
    trigger_wire: Option<expression::Formula>,
    release_wire: Option<expression::Formula>,
}

struct Wait {
    weight: f64,
    rank: usize,
    trigger: bool,
    before: bool,
    value: bool,
    wire: Option<expression::Formula>,
}

struct Sequence {
    random: Option<Box<RandomSequence>>,
    waits: Vec<Wait>,
    order: Vec<usize>,
    loops: u32,
}

struct RandomSequence {
    initial: RandomValue,
    rng: Cell<RandomValue>,
    count: u32,
}

impl Sequence {
    fn pick(&self, params: Option<&mlua::Table>) -> Option<usize> {
        let random = self.random.as_ref()?;
        // Weighted reservoir sampling in authored pin order. Evaluate
        // each expression once per draw, never once per rendered frame.
        let mut rng = random.rng.get();
        let mut selected = None;
        let mut scale = 0_f64;
        let mut total = 0.;
        for &i in &self.order {
            let input = &self.waits[i];
            let weight = input
                .wire
                .as_ref()
                .and_then(|f| f.evaluate(params))
                .unwrap_or(input.weight);
            if weight <= 0. || !weight.is_finite() {
                continue;
            }
            if weight > scale {
                total *= scale / weight;
                scale = weight;
            }
            let w = weight / scale;
            total += w;
            if selected.is_none() || rng.fraction() * total < w {
                selected = Some(i);
            }
        }
        random.rng.set(rng);
        selected
    }
}

pub(super) struct Selector {
    sequence: Option<Sequence>,
    gates: Option<Vec<Gate>>,
    names: HashMap<String, usize>,
    transitions: Vec<(f64, bool)>,
    origins: Vec<Cell<f64>>,
    default: String,
    duration: f64,
    cubic: bool,
    state: Cell<State>,
}

impl Selector {
    pub fn new(node: &GraphNode, priority: bool, sequence: bool) -> Self {
        Self {
            sequence: sequence.then(|| Sequence {
                random: None,
                waits: Vec::new(),
                order: Vec::new(),
                loops: node
                    .attributes
                    .get("LoopCount")
                    .and_then(Json::as_f64)
                    .unwrap_or(0.) as u32,
            }),
            gates: priority.then(Vec::new),
            names: HashMap::new(),
            transitions: Vec::new(),
            origins: Vec::new(),
            default: node
                .attributes
                .get("Selection")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_owned(),
            duration: node
                .attributes
                .get("DefaultTransitionDuration")
                .and_then(Json::as_f64)
                .unwrap_or(0.15)
                .max(0.),
            cubic: shot::choice(node, "DefaultTransitionCurve", "PoseEasingStyle").as_deref()
                == Some("CubicV2"),
            state: Cell::default(),
        }
    }
    pub fn randomize(&mut self, node: &GraphNode) -> Option<()> {
        let seed = node
            .attributes
            .get("Seed")
            .map_or(Some(-1.), Json::as_f64)?;
        let initial = RandomValue::from_seed(seed).ok()?;
        let count = node
            .attributes
            .get("PlayCount")
            .map_or(Some(0.), Json::as_f64)? as u32;
        self.sequence.as_mut()?.random = Some(Box::new(RandomSequence {
            initial,
            rng: Cell::new(initial),
            count,
        }));
        Some(())
    }
    pub fn add(&mut self, link: &PoseLink) -> Option<u16> {
        let i = self.transitions.len();
        if self.names.insert(link.name.clone(), i).is_some() {
            return None;
        }
        let duration = link
            .attributes
            .get("TransitionOverrideDuration")
            .and_then(Json::as_f64)
            .unwrap_or(self.duration)
            .max(0.);
        let cubic = link
            .attributes
            .get("TransitionOverrideCurve")
            .map_or(self.cubic, |v| {
                v.as_str() == Some("CubicV2")
                    || v.as_i64() == Some(5)
                    || v["$enum"]["value"].as_i64() == Some(5)
            });
        self.transitions.push((duration, cubic));
        self.origins.push(Cell::new(0.));
        i.try_into().ok()
    }
    pub fn condition<'a>(
        &mut self,
        graph: &LocalGraph,
        node: &GraphNode,
        link: &PoseLink,
        wires: impl Iterator<Item = &'a PoseLink>,
    ) -> Option<()> {
        if let Some(seq) = &mut self.sequence {
            let option = |key: &str, default: &str, name: &str| {
                link.attributes
                    .get(key)
                    .or_else(|| node.attributes.get(default))
                    .is_some_and(|v| {
                        v.as_str() == Some(name)
                            || v.as_i64() == Some(1)
                            || v["$enum"]["value"].as_i64() == Some(1)
                    })
            };
            let mut wait = Wait {
                weight: link
                    .attributes
                    .get("Weight")
                    .and_then(Json::as_f64)
                    .unwrap_or(1.),
                rank: node.pins.as_ref()?.iter().position(|k| k == &link.name)?,
                trigger: seq.random.is_none()
                    && option("TransitionOverrideWaitFor", "DefaultWaitFor", "Trigger"),
                before: option(
                    "TransitionOverrideWhen",
                    "DefaultTransitionWhen",
                    "BeforeFinished",
                ),
                value: link
                    .attributes
                    .get("WaitForTrigger")
                    .and_then(Json::as_bool)
                    .unwrap_or(false),
                wire: None,
            };
            for wire in wires {
                let key = if seq.random.is_some() {
                    "Weight"
                } else {
                    "WaitForTrigger"
                };
                if wire.name != key || wait.wire.is_some() {
                    return None;
                }
                wait.wire = Some(graph.formula(wire)?);
            }
            let at = seq
                .order
                .partition_point(|&i| seq.waits[i].rank < wait.rank);
            seq.order.insert(at, seq.waits.len());
            seq.waits.push(wait);
            return Some(());
        }
        let flag = |key: &str| {
            link.attributes
                .get(key)
                .and_then(Json::as_bool)
                .unwrap_or(false)
        };
        let mode = link
            .attributes
            .get("TransitionOverrideInterruptible")
            .or_else(|| node.attributes.get("DefaultInterruptible"));
        let mode = match mode {
            Some(v) => v.as_str().or_else(|| {
                enums::catalog_name(
                    "AnimationNodeInterruptible",
                    v.as_i64().or_else(|| v["$enum"]["value"].as_i64())?,
                )
            })?,
            None => "Always",
        };
        let mut gate = Gate {
            rank: node.pins.as_ref()?.iter().position(|k| k == &link.name)?,
            trigger: flag("Trigger"),
            release: flag("InterruptibleTrigger"),
            mode: mode.to_owned(),
            trigger_wire: None,
            release_wire: None,
        };
        for wire in wires {
            match wire.name.as_str() {
                "Trigger" if gate.trigger_wire.is_none() => {
                    gate.trigger_wire = Some(graph.formula(wire)?)
                }
                "InterruptibleTrigger" if gate.release_wire.is_none() => {
                    gate.release_wire = Some(graph.formula(wire)?)
                }
                _ => return None,
            }
        }
        self.gates.as_mut()?.push(gate);
        Some(())
    }

    pub fn reset(&self) {
        if let Some(r) = self.sequence.as_ref().and_then(|s| s.random.as_ref()) {
            r.rng.set(r.initial);
        }
        self.state.set(State::default());
    }
    pub fn origin(&self, i: u16) -> f64 {
        self.origins[i as usize].get()
    }
    pub fn reverse_start(&self, i: usize) -> bool {
        let s = self.state.get();
        (s.current == Some(i) && s.current_reversed)
            || (s.previous == Some(i) && s.previous_reversed)
    }
    pub fn timed(&self) -> bool {
        self.sequence.is_some() || self.gates.is_some()
    }

    // Probe a boundary without committing a transition or consuming a
    // random pick. A sibling may need a shorter segment than this node.
    pub fn preview(
        &self,
        g: &GraphSource,
        b: &Blend,
        params: Option<&mlua::Table>,
        start: f64,
        delta: f64,
        clips: &HashMap<String, Rc<animation_clip::Clip>>,
    ) -> f64 {
        let old = self.state.get();
        let rng = self
            .sequence
            .as_ref()
            .and_then(|s| s.random.as_ref())
            .map(|r| (&r.rng, r.rng.get()));
        let mut origin = None;
        let part = self.advance(g, b, params, start, delta, clips, &mut origin);
        if let Some((i, at)) = origin {
            self.origins[i].set(at);
        }
        if let Some((rng, value)) = rng {
            rng.set(value);
        }
        self.state.set(old);
        part
    }

    pub fn handing_off(&self, input: usize) -> bool {
        let s = self.state.get();
        s.boundary && s.current == Some(input)
    }

    pub fn step(
        &self,
        g: &GraphSource,
        b: &Blend,
        params: Option<&mlua::Table>,
        start: f64,
        delta: f64,
        clips: &HashMap<String, Rc<animation_clip::Clip>>,
    ) -> f64 {
        self.advance(g, b, params, start, delta, clips, &mut None)
    }
    fn advance(
        &self,
        g: &GraphSource,
        b: &Blend,
        params: Option<&mlua::Table>,
        start: f64,
        delta: f64,
        clips: &HashMap<String, Rc<animation_clip::Clip>>,
        origin: &mut Option<(usize, f64)>,
    ) -> f64 {
        let mut s = self.state.get();
        let mut consumed = delta;
        // Clocks store derivatives against signed graph time. Predict the
        // endpoint in the travel direction, then return signed graph seconds.
        let direction = delta.signum();
        let mut restart = false;
        let next = if let Some(seq) = &self.sequence {
            let mut i = match s.current {
                Some(i) => i,
                None if seq.random.is_some() => match seq.pick(params) {
                    Some(i) => i,
                    None => return delta,
                },
                None => seq.order[0],
            };
            let mut at = seq.order.iter().position(|j| *j == i).unwrap();
            let can_leave = |at: usize, cycles: u32| {
                if let Some(r) = &seq.random {
                    r.count == 0 || cycles.saturating_add(1) < r.count
                } else {
                    at + 1 < seq.order.len()
                        || seq.loops == 0
                        || cycles.saturating_add(1) < seq.loops
                }
            };
            let wait = &seq.waits[i];
            let triggered = wait.trigger
                && wait
                    .wire
                    .as_ref()
                    .and_then(|f| f.boolean(params))
                    .unwrap_or(wait.value);
            if s.current.is_some() && can_leave(at, s.cycles) && (s.boundary || triggered) {
                let outgoing = i;
                if seq.random.is_some() {
                    let Some(choice) = seq.pick(params) else {
                        self.state.set(State::default());
                        return delta;
                    };
                    i = choice;
                    s.cycles = s.cycles.saturating_add(1);
                } else {
                    at += 1;
                    if at == seq.order.len() {
                        at = 0;
                        s.cycles = s.cycles.saturating_add(1);
                    }
                    i = seq.order[at];
                }
                restart = true;
                s.fade = Some(
                    self.transitions[if wait.before && !wait.trigger {
                        outgoing
                    } else {
                        i
                    }],
                );
            }
            s.boundary = false;
            let wait = &seq.waits[i];
            if !wait.trigger && can_leave(at, s.cycles) {
                let (_, id, w) = &b.stops[i];
                let (rate, bias) = g.clock(*w);
                if let Some(full) = clips.get(id).and_then(|c| c["length"].as_f64()) {
                    let duration = w.duration(full);
                    if rate != 0. && duration > 0. {
                        let overlap = if wait.before {
                            self.transitions[i].0.min(duration / rate.abs())
                        } else {
                            0.
                        };
                        let remaining = if restart || s.current.is_none() || s.waiting_for_rate {
                            duration
                        } else {
                            let phase = start * rate + bias - self.origins[i].get();
                            distance_to_boundary(phase, direction * rate, duration, w.once())
                        } / rate.abs();
                        // A second immediate handoff would discard the first
                        // blend and could cycle forever. Keep this decision for
                        // the entire input, not just its first simulation step.
                        if restart {
                            s.defer_overlap &= overlap >= remaining;
                        }
                        let left = if s.defer_overlap { remaining } else { remaining - overlap };
                        if left <= delta.abs() {
                            s.boundary = true;
                            s.defer_overlap = left <= 0.;
                            consumed = left.max(0.).copysign(delta);
                        }
                    }
                }
            }
            Some(i)
        } else if let Some(gates) = &self.gates {
            let finished = s.boundary;
            s.boundary = false;
            let mut selected = None;
            let mut best = usize::MAX;
            for (i, gate) in gates.iter().enumerate() {
                if gate.rank < best
                    && gate
                        .trigger_wire
                        .as_ref()
                        .and_then(|f| f.boolean(params))
                        .unwrap_or(gate.trigger)
                {
                    selected = Some(i);
                    best = gate.rank;
                    if best == 0 {
                        break;
                    }
                }
            }
            if let Some(i) = s.current.filter(|&i| best < gates[i].rank) {
                let gate = &gates[i];
                let allowed = match gate.mode.as_str() {
                    "Trigger" => gate
                        .release_wire
                        .as_ref()
                        .and_then(|f| f.boolean(params))
                        .unwrap_or(gate.release),
                    "Finished" if finished => true,
                    "Finished" => {
                        let (_, id, w) = &b.stops[i];
                        let (rate, bias) = g.clock(*w);
                        let phase = start * rate + bias - self.origins[i].get();
                        clips
                            .get(id)
                            .and_then(|c| c["length"].as_f64())
                            .is_some_and(|full| {
                                let left = if s.waiting_for_rate {
                                    w.duration(full)
                                } else {
                                    distance_to_boundary(phase, direction * rate, w.duration(full), w.once())
                                };
                                if left <= 0. {
                                    return true;
                                }
                                if rate != 0. && delta != 0. {
                                    let until = left / rate.abs();
                                    if until > 0. && until <= delta.abs() {
                                        consumed = until.copysign(delta);
                                        s.boundary = true;
                                    }
                                }
                                false
                            })
                    }
                    _ => true,
                };
                if !allowed {
                    selected = Some(i);
                }
            }
            selected
        } else {
            match &b.driver {
                Some(f) => f.text_index(params, &self.names),
                None => self.names.get(&self.default).copied(),
            }
        };
        let changed = restart || next != s.current;
        if changed {
            s.previous = s.current;
            s.previous_reversed = s.current_reversed;
            if s.previous == next {
                s.previous = None;
            }
            s.current = next;
            s.age = 0.;
        }
        // A paused selection can begin its crossfade before its clip has a
        // direction. Anchor the first moving segment without resetting age.
        s.started = false;
        if changed || s.waiting_for_rate {
            s.waiting_for_rate = false;
            if let Some(i) = next {
                let (_, id, w) = &b.stops[i];
                let (rate, bias) = g.clock(*w);
                s.waiting_for_rate = rate == 0.;
                s.started = !s.waiting_for_rate;
                let backwards = s.started && delta.is_sign_negative() != rate.is_sign_negative();
                s.current_reversed = backwards;
                let initial = if w.once() && backwards {
                    clips.get(id).and_then(|c| c["length"].as_f64())
                        .map_or(0., |full| w.duration(full))
                } else { 0. };
                *origin = Some((i, self.origins[i].replace(start * rate + bias - initial)));
            }
        }
        s.before = s.age;
        s.age += consumed.abs();
        if let Some(i) = s.current {
            if s.before >= s.fade.unwrap_or(self.transitions[i]).0 {
                s.previous = None;
            }
        } else {
            s.previous = None;
        }
        self.state.set(s);
        consumed
    }
    pub fn weight(&self, at: f64) -> f64 {
        let s = self.state.get();
        let Some(i) = s.current else { return 0. };
        let (duration, cubic) = s.fade.unwrap_or(self.transitions[i]);
        if s.previous.is_none() || duration == 0. {
            return 1.;
        }
        let t = (at / duration).clamp(0., 1.);
        if cubic {
            t * t * (3. - 2. * t)
        } else {
            t
        }
    }
    pub fn audible(&self, index: usize, at: f64) -> bool {
        let s = self.state.get();
        let x = self.weight(s.before + at);
        if index == 0 {
            x > 0.
        } else {
            x < 1. && s.previous.is_some()
        }
    }
    pub fn started(&self) -> bool {
        self.state.get().started
    }
    pub fn event(&self, input: usize, at: f64) -> Option<(bool, bool)> {
        let s = self.state.get();
        if s.current == Some(input) {
            Some((s.started, self.audible(0, at)))
        } else if s.previous == Some(input) {
            Some((false, self.audible(1, at)))
        } else {
            None
        }
    }
    pub fn pending(&self) -> bool {
        self.state.get().boundary
    }
    pub fn samples<'a>(&self, b: &'a Blend) -> [(&'a str, f64, ClipWindow); 3] {
        let mut out = [("", 0., ClipWindow::default()); 3];
        let s = self.state.get();
        let x = self.weight(s.age);
        for (k, index) in [s.current, s.previous].into_iter().enumerate() {
            if let Some(i) = index {
                let (_, id, w) = &b.stops[i];
                out[k] = (id, if k == 0 { x } else { 1. - x }, *w);
            }
        }
        out
    }
}
