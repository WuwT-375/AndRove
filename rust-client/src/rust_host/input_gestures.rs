//! Local recognition thresholds, in viewport pixels and monotonic time.
use super::*;
use crate::rust_host::{enums, numeric, signals};
use std::time::Duration;

const SLOP: f64 = 10.;
const SWIPE: f64 = 36.;
const HOLD: Duration = Duration::from_millis(500);

struct Finger {
    start: [f64; 2],
    current: [f64; 2],
    active: bool,
}
impl Finger {
    fn direction(&self, min: f64) -> Option<&'static str> {
        let [x, y] = [0, 1].map(|i| self.current[i] - self.start[i]);
        if x.hypot(y) < min {
            None
        } else if x.abs() > y.abs() {
            Some(if x > 0. { "Right" } else { "Left" })
        } else {
            Some(if y > 0. { "Down" } else { "Up" })
        }
    }
}

pub(super) struct Gesture {
    start: Instant,
    fingers: BTreeMap<usize, Finger>,
    processed: bool,
    moved: bool,
    holding: bool,
    cancelled: bool,
}

enum Event {
    Positions(&'static str, Vec<[f64; 2]>, bool),
    Direction(&'static str, &'static str, usize, bool),
}

impl Gesture {
    fn positions(&self, phase: &'static str) -> Event {
        Event::Positions(
            phase,
            self.fingers.values().map(|f| f.current).collect(),
            self.processed,
        )
    }

    fn advance(&mut self, slot: usize, event: &Json) -> Option<Event> {
        let phase = event["phase"].as_str()?;
        self.processed |= event["processed"] == true;
        let pos = event["position"][0]
            .as_f64()
            .zip(event["position"][1].as_f64())
            .map(|(x, y)| [x, y]);
        if phase == "begin" {
            // A reused slot belongs to a different contact, not the original swipe.
            if self.fingers.contains_key(&slot) || pos.is_none() {
                self.cancelled = true;
            }
            let p = pos.unwrap_or_default();
            self.fingers.insert(
                slot,
                Finger {
                    start: p,
                    current: p,
                    active: true,
                },
            );
        }
        let finger = self.fingers.get_mut(&slot)?;
        if let Some(p) = pos {
            finger.current = p;
        }
        let direction = finger.direction(SLOP);
        let end = matches!(phase, "end" | "cancel");
        if end {
            finger.active = false;
        }
        self.cancelled |= phase == "cancel";
        let done = self.done();
        if self.holding {
            if self.cancelled || done {
                self.holding = false;
                return Some(self.positions(if self.cancelled { "Cancel" } else { "End" }));
            }
            return Some(self.positions("Change"));
        }
        if self.cancelled {
            return None;
        }
        if !self.moved && direction.is_some() {
            self.moved = true;
            if !end && self.fingers.len() == 1 {
                return Some(Event::Direction("TouchDrag", direction?, 1, self.processed));
            }
        }
        if !done {
            return None;
        }
        if !self.moved {
            return Some(self.positions("Tap"));
        }
        let dir = self.fingers.values().next()?.direction(SWIPE)?;
        self.fingers
            .values()
            .all(|f| f.direction(SWIPE) == Some(dir))
            .then_some(Event::Direction(
                "TouchSwipe",
                dir,
                self.fingers.len(),
                self.processed,
            ))
    }

    fn done(&self) -> bool {
        self.fingers.values().all(|f| !f.active)
    }
}

impl Event {
    fn emit(self, lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<()> {
        match self {
            Event::Direction(name, dir, count, processed) => {
                if !signals::has_listeners(lua, ctx, id, name)? {
                    return Ok(());
                }
                signals::fire(
                    lua,
                    ctx,
                    id,
                    name,
                    MultiValue::from_vec(vec![
                        Value::UserData(enums::enum_item(lua, "SwipeDirection", dir)?),
                        Value::Integer(count as _),
                        Value::Boolean(processed),
                    ]),
                )
            }
            Event::Positions(phase, points, processed) => {
                let tap = phase == "Tap";
                let name = if tap { "TouchTap" } else { "TouchLongPress" };
                if signals::has_listeners(lua, ctx, id, name)? {
                    let positions = lua.create_table_with_capacity(points.len(), 0)?;
                    for &[x, y] in &points {
                        positions.raw_push(numeric::push_vector2(lua, x, y)?)?;
                    }
                    let mut args = MultiValue::new();
                    args.push_back(Value::Table(positions));
                    if !tap {
                        args.push_back(Value::UserData(enums::enum_item(
                            lua,
                            "UserInputState",
                            phase,
                        )?));
                    }
                    args.push_back(Value::Boolean(processed));
                    signals::fire(lua, ctx, id, name, args)?;
                }
                if tap
                    && !processed
                    && points.len() == 1
                    && signals::has_listeners(lua, ctx, id, "TouchTapInWorld")?
                    && !gui::touch_hits_gui(ctx, points[0])
                {
                    let [x, y] = points[0];
                    signals::fire(
                        lua,
                        ctx,
                        id,
                        "TouchTapInWorld",
                        MultiValue::from_vec(vec![
                            Value::UserData(numeric::push_vector2(lua, x, y)?),
                            Value::Boolean(false),
                        ]),
                    )?;
                }
                Ok(())
            }
        }
    }
}

pub(super) fn update(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    state: &Rc<RefCell<InputState>>,
    slot: usize,
    event: &Json,
) -> mlua::Result<()> {
    let mut s = state.borrow_mut();
    if event["phase"] == "begin" && s.gesture.is_none() {
        s.gesture = Some(Box::new(Gesture {
            start: Instant::now(),
            fingers: BTreeMap::new(),
            processed: false,
            moved: false,
            holding: false,
            cancelled: false,
        }));
    }
    let Some(g) = s.gesture.as_mut() else {
        return Ok(());
    };
    let output = g.advance(slot, event);
    if g.done() {
        s.gesture = None;
    }
    drop(s);
    if let Some(event) = output {
        event.emit(lua, ctx, id)?;
    }
    Ok(())
}

pub(super) fn tick(lua: &Lua, ctx: &WorldRef, now: Instant) -> mlua::Result<()> {
    let data = state(lua)?;
    let mut s = data.borrow_mut();
    let Some(g) = s.gesture.as_mut() else {
        return Ok(());
    };
    if g.moved || g.holding || g.cancelled || now.saturating_duration_since(g.start) < HOLD
        || g.fingers.values().any(|f|!f.active) {
        return Ok(());
    }
    g.holding = true;
    let output = g.positions("Begin");
    drop(s);
    let id = ctx.borrow().services.get("UserInputService").cloned();
    if let Some(id) = id {
        output.emit(lua, ctx, &id)?;
    }
    Ok(())
}
