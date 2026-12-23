//! Property transitions only run for styled values. No per-frame mutation
//! of the underlying Instance, and no traversal from the simulation clock.
use super::{
    error, property_name, resolve_token, world, HashMap, Json, Lua, MultiValue, Value, WorldRef,
};
use crate::rust_host::{playback, values};
use mlua::Result;

type Rules = HashMap<String, Json>;
#[derive(Clone, Default)]
pub(super) struct Store(Option<Box<HashMap<String, Rules>>>);

impl Store {
    pub(super) fn empty(&self) -> bool {
        self.0.is_none()
    }
    fn for_rule(&self, id: &str) -> Option<&Rules> {
        self.0.as_ref()?.get(id)
    }
    pub(super) fn contains(&self, id: &str) -> bool {
        self.for_rule(id).is_some()
    }
    pub(super) fn remove(&mut self, id: &str) {
        if let Some(m) = self.0.as_mut() {
            m.remove(id);
            if m.is_empty() {
                self.0 = None;
            }
        }
    }
    pub(super) fn copy(&mut self, src: &str, dst: &str) {
        if let Some(m) = self.0.as_mut() {
            if let Some(rules) = m.get(src).cloned() {
                m.insert(dst.into(), rules);
            }
        }
    }
    pub(super) fn merge(
        &self,
        w: &world::World,
        rule: &str,
        tokens: &[String],
        dest: &mut Timings,
    ) {
        let Some(entries) = self.for_rule(rule) else {
            return;
        };
        for (name, spec) in entries {
            let timing = if spec.is_string() {
                resolve_token(w, tokens, spec)
                    .as_ref()
                    .and_then(Timing::read)
            } else {
                Timing::read(spec)
            };
            if let Some(t) = timing {
                let key = if name == "Transparency" {
                    "BackgroundTransparency"
                } else {
                    name
                };
                dest.get_or_insert_with(Default::default)
                    .insert(key.into(), t);
            }
        }
    }
}

fn encode(lua: &Lua, v: &Value) -> Result<Json> {
    if let Value::String(s) = v {
        return Ok(Json::String(s.to_string_lossy()));
    }
    if let Value::UserData(data) = v {
        if data.is::<playback::TweenInfo>() || data.is::<crate::rust_host::sequences::TweenInfo>() {
            return values::to_json(lua, v);
        }
    }
    Err(error(
        "Expected TweenInfo, token or nil for style transition",
    ))
}
fn edit(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
    default: bool,
) -> Result<MultiValue> {
    let name = if default {
        "*".to_owned()
    } else {
        property_name(lua, args.front())?
    };
    let param = args
        .get(if default { 0 } else { 1 })
        .ok_or_else(|| error("Missing transition parameters"))?;
    let encoded = if param.is_nil() {
        None
    } else {
        Some(encode(lua, param)?)
    };
    let mut w = ctx.borrow_mut();
    let store = &mut w.styling.transitions;
    if let Some(value) = encoded {
        store
            .0
            .get_or_insert_with(Default::default)
            .entry(id.into())
            .or_default()
            .insert(name, value);
    } else if let Some(rules) = store.0.as_mut().and_then(|m| m.get_mut(id)) {
        rules.remove(&name);
        if rules.is_empty() {
            store.remove(id)
        }
    }
    w.styling.touch();
    Ok(MultiValue::new())
}
fn set_all(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let Some(Value::Table(table)) = args.front() else {
        return Err(error("Expected property transitions table"));
    };
    let mut rules = Rules::new();
    for pair in table.clone().pairs::<Value, Value>() {
        let (key, value) = pair?;
        let name = property_name(lua, Some(&key))?;
        rules.insert(name, encode(lua, &value)?);
    }
    let mut w = ctx.borrow_mut();
    if rules.is_empty() {
        w.styling.transitions.remove(id)
    } else {
        w.styling
            .transitions
            .0
            .get_or_insert_with(Default::default)
            .insert(id.into(), rules);
    }
    w.styling.touch();
    Ok(MultiValue::new())
}

pub(super) fn install(ctx: &WorldRef) {
    const RULE: &str = "StyleRule";
    world::register_method(ctx, RULE, "SetPropertyTransitions", set_all);
    world::register_method(ctx, RULE, "SetDefaultPropertyTransition", |l, c, i, a| {
        edit(l, c, i, a, true)
    });
    world::register_method(ctx, RULE, "SetPropertyTransition", |l, c, i, a| {
        edit(l, c, i, a, false)
    });
    world::register_method(
        ctx,
        RULE,
        "GetDefaultPropertyTransition",
        |lua, ctx, id, _| {
            let w = ctx.borrow();
            let spec = w.styling.transitions.for_rule(id).and_then(|x| x.get("*"));
            let v = match spec {
                Some(x) => values::from_json(lua, x)?,
                None => Value::Nil,
            };
            Ok(MultiValue::from_vec(vec![v]))
        },
    );
    world::register_method(ctx, RULE, "GetPropertyTransitions", |lua, ctx, id, _| {
        let out = lua.create_table()?;
        if let Some(entries) = ctx.borrow().styling.transitions.for_rule(id) {
            for (key, spec) in entries {
                out.raw_set(key.as_str(), values::from_json(lua, spec)?)?;
            }
        }
        Ok(MultiValue::from_vec(vec![Value::Table(out)]))
    });
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Timing {
    time: f64,
    delay: f64,
    style: i32,
    direction: i32,
}
impl Timing {
    fn read(value: &Json) -> Option<Self> {
        let seq = value.get("$tween_info")?.as_array()?;
        let sec = |i: usize| seq.get(i)?.as_f64().map(|n| n.clamp(0., 1e9));
        Some(Self {
            time: sec(0)?,
            delay: sec(5)?,
            style: seq.get(1)?.as_f64()? as i32,
            direction: seq.get(2)?.as_f64()? as i32,
        })
    }
}
// Stored only for values currently between two style states. A changed
// target starts from the visible point, not the old destination.
#[derive(Clone)]
struct Flight {
    from: Json,
    start: f64,
    timing: Timing,
}

pub(super) type Timings = Option<Box<HashMap<String, Timing>>>;
const MAX_FLIGHTS: usize = 1024;

impl Flight {
    fn expires(&self) -> f64 {
        self.start + self.timing.delay + self.timing.time
    }
    fn sample(&self, now: f64, goal: &Json) -> Option<Json> {
        if now >= self.expires() {
            return None;
        }
        let progress = now - self.start - self.timing.delay;
        if progress <= 0.0 {
            return Some(self.from.clone());
        }
        let t = playback::ease(
            self.timing.style,
            self.timing.direction,
            (progress / self.timing.time).clamp(0., 1.),
        );
        playback::sample_value(&self.from, goal, t).ok()
    }
}

#[derive(Default, Clone)]
struct Active {
    ids: HashMap<String, HashMap<String, Flight>>,
    count: usize,
    end: f64,
}
#[derive(Default, Clone)]
pub(super) struct Running(Option<Box<Active>>);
impl Running {
    pub(super) fn sample(&self, id: &str, key: &str, goal: &Json, now: f64) -> Option<Json> {
        self.0.as_ref()?.ids.get(id)?.get(key)?.sample(now, goal)
    }
    pub(super) fn expire(&mut self, now: f64) {
        if self.0.as_ref().is_some_and(|a| now >= a.end) {
            self.0 = None;
        }
    }
    // A refresh can happen for reasons unrelated to this property. Keep
    // its start time fixed unless the destination actually changes.
    pub(super) fn update(
        &mut self,
        old: &mut super::Applied,
        id: &str,
        targets: &HashMap<String, Json>,
        rules: &Timings,
        now: f64,
    ) {
        let Some(timings) = rules else { return };
        let Some(prev) = old.values.get(id) else {
            return;
        };
        let mut pending = old.running.0.as_mut().and_then(|a| a.ids.remove(id));
        for (key, goal) in targets {
            if self.0.as_ref().is_some_and(|a| a.count >= MAX_FLIGHTS) {
                break;
            }
            let Some(&timing) = timings.get(key).or_else(|| timings.get("*")) else {
                continue;
            };
            if timing.time == 0. && timing.delay == 0. {
                continue;
            }
            let Some(before) = prev.get(key) else {
                continue;
            };
            let previous = pending
                .as_mut()
                .and_then(|x| x.remove(key))
                .filter(|f| f.expires() > now);
            let flight = if before == goal {
                let Some(active) = previous else { continue };
                active
            } else {
                if !playback::compatible(before, goal) {
                    continue;
                }
                let from = previous
                    .and_then(|v| v.sample(now, before))
                    .unwrap_or_else(|| before.clone());
                if &from == goal {
                    continue;
                }
                Flight {
                    from,
                    start: now,
                    timing,
                }
            };
            let active = self.0.get_or_insert_with(Default::default);
            active.count += 1;
            active.end = active.end.max(flight.expires());
            active
                .ids
                .entry(id.into())
                .or_default()
                .insert(key.into(), flight);
        }
    }
}
