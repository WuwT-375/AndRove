use super::*;
use std::cell::Cell;

#[derive(Default, Clone, Copy)]
struct State {
    high: bool,
    active: bool,
    age: f64,
    segment_start: f64,
    segment_rate: f64,
    times: [f64; 2],
    origin: f64,
    fade: Option<(f64, f64)>,
    weight: f64,
    started: bool,
    waiting_for_rate: bool,
    emit: bool,
}

pub(super) struct Shot {
    // Snapshot the node's own clock path, excluding any additional speed
    // controls between its OneShot pin and the gesture clip.
    pub(super) scale: f64,
    pub(super) parent: Option<u16>,
    trigger: bool,
    cancel: bool,
    interrupt: bool,
    before: bool,
    durations: [f64; 2],
    cubic: [bool; 2],
    wires: [Option<expression::Formula>; 5],
    state: Cell<State>,
}

pub(super) fn choice(node: &GraphNode, key: &str, kind: &str) -> Option<String> {
    let v = node.attributes.get(key)?;
    if let Some(name) = v.as_str() {
        return Some(name.to_owned());
    }
    enums::catalog_name(kind, v.as_i64().or_else(|| v["$enum"]["value"].as_i64())?)
        .map(str::to_owned)
}

impl Shot {
    pub fn new(node: &GraphNode) -> Self {
        let flag = |k: &str, d| node.attributes.get(k).and_then(Json::as_bool).unwrap_or(d);
        Self {
            scale: 1.,
            parent: None,
            trigger: flag("Trigger", false),
            cancel: flag("Cancel", false),
            interrupt: flag("Interruptible", true),
            before: choice(node, "TransitionOutWhen", "AnimationNodeTransitionWhen").as_deref()
                == Some("BeforeFinished"),
            durations: ["TransitionInDuration", "TransitionOutDuration"].map(|k| {
                node.attributes
                    .get(k)
                    .and_then(Json::as_f64)
                    .unwrap_or(0.15)
                    .max(0.)
            }),
            cubic: ["TransitionInCurve", "TransitionOutCurve"]
                .map(|k| choice(node, k, "PoseEasingStyle").as_deref() == Some("CubicV2")),
            wires: Default::default(),
            state: Cell::default(),
        }
    }
    pub fn wire(&mut self, key: &str, f: expression::Formula) -> Option<()> {
        let i = [
            "Trigger",
            "Cancel",
            "Interruptible",
            "TransitionInDuration",
            "TransitionOutDuration",
        ]
        .iter()
        .position(|k| *k == key)?;
        if self.wires[i].is_some() {
            return None;
        }
        self.wires[i] = Some(f);
        Some(())
    }
    pub fn reset(&self) {
        self.state.set(State::default());
    }
    pub fn weight(&self) -> f64 {
        self.state.get().weight
    }
    pub fn origin(&self) -> f64 {
        self.state.get().origin
    }
    pub fn events(&self) -> (bool, bool) {
        let s = self.state.get();
        (s.emit, s.started)
    }
    pub fn audible_at(&self, offset: f64) -> bool {
        let s = self.state.get();
        let age = s.segment_start + offset * s.segment_rate;
        match s.fade {
            Some((at, gain)) if age >= at => gain > 0. && age < at + s.times[1],
            _ => self.curve(0, age, s.times[0]) > 0.,
        }
    }
    fn curve(&self, i: usize, t: f64, duration: f64) -> f64 {
        let x = if duration == 0. {
            1.
        } else {
            (t / duration).clamp(0., 1.)
        };
        if self.cubic[i] {
            x * x * (3. - 2. * x)
        } else {
            x
        }
    }
    pub fn step(
        &self,
        params: Option<&mlua::Table>,
        start: f64,
        delta: f64,
        rate: f64,
        duration: f64,
        node_rate: f64,
    ) {
        let time = |i: usize| {
            self.wires[i + 3]
                .as_ref()
                .and_then(|f| f.evaluate(params))
                .filter(|v| v.is_finite())
                .unwrap_or(self.durations[i])
                .max(0.)
        };
        let flag = |i: usize, d| {
            self.wires[i]
                .as_ref()
                .and_then(|f| f.boolean(params))
                .unwrap_or(d)
        };
        let high = flag(0, self.trigger);
        let mut s = self.state.get();
        // The parent timeline and the child speed can each reverse playback.
        // A zero-time trigger still carries the parent's sign in its delta.
        let backward = delta.is_sign_negative() != rate.is_sign_negative();
        s.started = high && !s.high && (!s.active || flag(2, self.interrupt));
        if s.started {
            s = State {
                active: true,
                started: rate != 0.,
                waiting_for_rate: rate == 0.,
                origin: if backward && rate != 0. { start - duration } else { start },
                times: [time(0), 0.],
                ..State::default()
            };
        }
        s.high = high;
        s.emit = false;
        if s.active {
            if s.fade.is_none() {
                s.times[1] = time(1);
            }
            if flag(1, self.cancel) && s.fade.is_none() {
                s.fade = Some((s.age, s.weight));
            }
            // A zero-rate trigger starts the node fade, not the clip clock.
            // Choose the clip endpoint once the direction is known. Do not
            // restart the fade or re-arm a gesture cancelled while paused.
            if s.waiting_for_rate && rate != 0. {
                if s.fade.is_some() {
                    // Keep the paused pose fixed while cancellation fades out.
                    s.origin = start + delta * rate;
                } else {
                    s.origin = if backward { start - duration } else { start };
                    s.waiting_for_rate = false;
                    s.started = true;
                }
            }
            let old = s.age;
            s.segment_start = old;
            s.segment_rate = node_rate.abs();
            s.age += delta.abs() * s.segment_rate;
            // Fade durations use the node clock. Only the distance to the
            // clip end depends on the child clock and its current speed.
            let phase = start - s.origin;
            let distance = if backward { phase } else { duration - phase };
            let remaining = if s.waiting_for_rate {
                f64::INFINITY
            } else if distance <= 0. {
                0.
            } else if rate == 0. || s.segment_rate == 0. {
                f64::INFINITY
            } else {
                distance * s.segment_rate / rate.abs()
            };
            let lead = if self.before { s.times[1] } else { 0. };
            let out = old + (remaining - lead).max(0.);
            if s.fade.is_none() && s.age >= out {
                s.fade = Some((out, self.curve(0, out, s.times[0])));
            }
            s.weight = match s.fade {
                Some((at, gain)) => gain * (1. - self.curve(1, s.age - at, s.times[1])),
                None => self.curve(0, s.age, s.times[0]),
            };
            s.emit = !s.waiting_for_rate && distance > 0.
                && (s.weight > 0.
                    || s.fade
                        .is_some_and(|(at, gain)| gain > 0. && (at > old || s.times[1] > 0.)));
            if s.fade.is_some() && s.weight <= 0. {
                s.active = false;
            }
        }
        self.state.set(s);
    }
}
