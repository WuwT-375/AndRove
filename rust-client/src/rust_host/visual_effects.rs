//! Display-only state for effects. Simulation is sampled by render(), never
//! by a world scan on Heartbeat. Bursts retain their launch settings, not
//! Luau objects. Actor VMs use the same clock and command store as the root.
use super::{
    movement, reflection,
    world::{self, WorldRef},
};
use mlua::{Lua, MultiValue, Result, Value};
use serde_json::{json, Value as Json};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};
mod lights;
mod particles;
mod ribbons;

const MAX_SOURCES: usize = 96;
const MAX_HISTORY: usize = 192;
const MAX_PACKET: usize = 124 * 1024;
const MAX_CANDIDATES: usize = 1024;
type V = [f32; 3];

#[derive(Clone, Default)]
pub(super) struct Preview(Rc<RefCell<Display>>);

#[derive(Default)]
struct Display {
    now: f64,
    streams: HashMap<String, Stream>,
    next_prune: f64,
}

struct Stream {
    seen: f64,
    visible: bool,
    source: Source,
}
impl Display {
    // Avoid allocating a new key for every existing source every frame.
    // Evict only under pressure, after validating the incoming source.
    fn stream(&mut self, id: &str, make: impl FnOnce() -> Source) -> Option<&mut Stream> {
        if !self.streams.contains_key(id) {
            if self.streams.len() >= MAX_HISTORY {
                // Never replace a source we just drew. At a tie give a new
                // manual burst priority over a dormant texture phase.
                let drop_id = self
                    .streams
                    .iter()
                    .filter(|(_, s)| !s.visible)
                    .min_by(|(id, a), (other, b)| {
                        a.seen
                            .total_cmp(&b.seen)
                            .then_with(|| {
                                (!matches!(a.source, Source::Beam(_)))
                                    .cmp(&(!matches!(b.source, Source::Beam(_))))
                            })
                            .then_with(|| id.cmp(other))
                    })
                    .map(|(key, _)| key.clone())?;
                self.streams.remove(&drop_id);
            }
            self.streams.insert(
                id.into(),
                Stream {
                    seen: self.now,
                    visible: false,
                    source: make(),
                },
            );
        }
        self.streams.get_mut(id)
    }
}
enum Source {
    Particles(particles::Emitter),
    Trail(ribbons::Trail),
    Beam(ribbons::Beam),
}
impl Preview {
    pub(super) fn remove(&self, id: &str) {
        self.0.borrow_mut().streams.remove(id);
    }
}
pub(super) fn tick(ctx: &WorldRef, dt: f64) {
    if !(dt.is_finite() && dt > 0.) || world::uses_actor_namespace(ctx) {
        return;
    }
    let world = ctx.borrow();
    let mut state = world.visuals.0.borrow_mut();
    state.now += dt;
    let now = state.now;
    if now >= state.next_prune {
        state.next_prune = now + 5.;
        // Paused bursts are retained while the source lives; drop invisible
        // histories after the longest supported lifetime.
        state.streams.retain(|id, s| {
            world.nodes.is_live(id)
                && (now - s.seen <= 30.
                    || matches!(s.source, Source::Beam(_))
                    || matches!(&s.source,Source::Particles(p) if p.frozen))
        });
        if state.streams.is_empty() {
            state.streams = HashMap::new();
        }
    }
}
pub(super) fn number(args: &MultiValue, name: &str, default: f64) -> Result<f64> {
    let n = match args.front() {
        None | Some(Value::Nil) => default,
        Some(Value::Integer(n)) => *n as f64,
        Some(Value::Number(n)) => *n,
        Some(v) => {
            return Err(mlua::Error::RuntimeError(format!(
                "invalid argument #1 to '{name}' (number expected, got {})",
                v.type_name()
            )))
        }
    };
    if n.is_finite() {
        Ok(n)
    } else {
        Err(mlua::Error::RuntimeError(format!(
            "{name} requires a finite number"
        )))
    }
}
struct Props<'a> {
    ctx: &'a WorldRef,
    id: &'a str,
}
impl Props<'_> {
    fn get(&self, key: &str) -> Json {
        world::get_property(self.ctx, self.id, key).unwrap_or(Json::Null)
    }
    fn n(&self, key: &str, def: f32) -> f32 {
        num(&self.get(key)).unwrap_or(def)
    }
    fn b(&self, key: &str, def: bool) -> bool {
        self.get(key).as_bool().unwrap_or(def)
    }
    fn en(&self, key: &str, def: u8) -> u8 {
        let value = self.get(key);
        value["$enum"]["value"]
            .as_u64()
            .or_else(|| value.as_u64())
            .and_then(|x| u8::try_from(x).ok())
            .unwrap_or(def)
    }
    fn v(&self, key: &str, dim: usize) -> V {
        vector(&self.get(key), dim)
    }
    fn parent(&self) -> Option<String> {
        self.ctx.borrow().nodes.live_parent(self.id)
    }
    fn reference(&self, key: &str) -> Option<String> {
        world::ref_id(&self.get(key))
    }
    fn texture(&self) -> (String, bool) {
        let c = self.get("TextureContent");
        if c["$content"]["source_type"] == 2 {
            return (String::new(), true);
        }
        let address = reflection::as_address(c);
        let value = if address.as_str().is_some_and(|s| !s.is_empty()) {
            address
        } else {
            self.get("Texture")
        };
        let name = value.as_str().filter(|s| s.len() <= 1024).unwrap_or("");
        (name.into(), !name.is_empty())
    }
    fn under_workspace(&self, id: &str) -> bool {
        let w = self.ctx.borrow();
        let Some(ws) = w.services.get("Workspace") else {
            return false;
        };
        let mut cursor = std::borrow::Cow::Borrowed(id);
        for _ in 0..256 {
            if cursor.as_ref() == ws {
                return true;
            }
            let Some((class, true, Some(parent))) = w.nodes.ancestry_header(&cursor) else {
                break;
            };
            if class == "WorldModel" {
                break;
            }
            cursor = parent;
        }
        false
    }
}
fn num(j: &Json) -> Option<f32> {
    j.as_f64().map(|n| n as f32).filter(|n| n.is_finite())
}
fn vector(value: &Json, dim: usize) -> V {
    let v = if dim == 2 {
        &value["$vector2"]
    } else {
        &value["$vector3"]
    };
    std::array::from_fn(|i| num(&v[i]).unwrap_or(0.))
}
fn add(a: V, b: V) -> V {
    std::array::from_fn(|i| a[i] + b[i])
}
fn sub(a: V, b: V) -> V {
    std::array::from_fn(|i| a[i] - b[i])
}
fn mul(a: V, f: f32) -> V {
    a.map(|x| x * f)
}
fn mix(a: V, b: V, t: f32) -> V {
    add(a, mul(sub(b, a), t))
}
fn len(v: V) -> f32 {
    v[0].hypot(v[1]).hypot(v[2])
}
fn valid(v: V) -> bool {
    v.iter().all(|x| x.abs() <= 1e8)
}
fn unit(v: V, fallback: V) -> V {
    let d = len(v);
    if d > 1e-7 {
        mul(v, 1. / d)
    } else {
        fallback
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Pose {
    origin: V,
    axes: [V; 3],
}
impl Pose {
    fn world(ctx: &WorldRef, id: &str) -> Option<Self> {
        let cf = movement::animated_spatial_frame(ctx, id)?;
        let origin = cf.position.map(|x| x as f32);
        let axes = std::array::from_fn(|i| std::array::from_fn(|j| cf.rotation[j * 3 + i] as f32));
        (valid(origin) && axes.iter().copied().all(valid)).then_some(Self { origin, axes })
    }
    fn rotate(&self, p: V) -> V {
        add(
            add(mul(self.axes[0], p[0]), mul(self.axes[1], p[1])),
            mul(self.axes[2], p[2]),
        )
    }
    fn local(&self, p: V) -> V {
        self.axes.map(|a| a[0] * p[0] + a[1] * p[1] + a[2] * p[2])
    }
    fn point(&self, p: V) -> V {
        add(self.origin, self.rotate(p))
    }
}
#[derive(Default)]
struct Curve(Vec<(f32, f32, f32)>);
impl Curve {
    fn read(p: &Props, key: &str) -> Self {
        let raw = p.get(key);
        let mut curve = Self::default();
        if let Some(rows) = raw["$number_sequence"].as_array() {
            for row in rows.iter().take(32) {
                let k = &row["$number_keypoint"];
                if let (Some(t), Some(value)) = (num(&k[0]), num(&k[1])) {
                    curve.0.push((t, value, num(&k[2]).unwrap_or(0.)));
                }
            }
        }
        curve
    }
    fn at(&self, t: f32, seed: u32, default: f32) -> f32 {
        let Some(&(mut at, mut x, spread)) = self.0.first() else {
            return default;
        };
        // One reproducible draw per key, not one common offset for the
        // entire curve. Zero denotes deterministic ribbon sequences.
        let mut state = seed;
        let mut offset = |width: f32| {
            if width == 0. || seed == 0 {
                return 0.;
            }
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            width * (state as f32 * (2. / u32::MAX as f32) - 1.)
        };
        x += offset(spread);
        for &(end, value, var) in self.0.iter().skip(1) {
            let y = value + offset(var);
            if t <= end {
                return x + (y - x) * ((t - at) / (end - at).max(1e-7)).clamp(0., 1.);
            }
            x = y;
            at = end;
        }
        x
    }
}
struct Palette {
    stops: Vec<(f32, V)>,
    alpha: Curve,
    visibility: f32,
}
impl Palette {
    fn new(p: &Props) -> Self {
        let mut stops = Vec::new();
        if let Some(keys) = p.get("Color")["$color_sequence"].as_array() {
            for row in keys.iter().take(32) {
                let k = &row["$color_keypoint"];
                let c = &k[1]["$color3"];
                if let Some(t) = num(&k[0]) {
                    stops.push((t, std::array::from_fn(|i| num(&c[i]).unwrap_or(1.))))
                }
            }
        }
        Self {
            stops,
            alpha: Curve::read(p, "Transparency"),
            visibility: 1. - p.n("LocalTransparencyModifier", 0.).clamp(0., 1.),
        }
    }
    fn color(&self, t: f32) -> V {
        let Some(&(mut start, mut a)) = self.stops.first() else {
            return [1.; 3];
        };
        for &(end, b) in self.stops.iter().skip(1) {
            if t <= end {
                return mix(a, b, ((t - start) / (end - start).max(1e-7)).clamp(0., 1.));
            }
            a = b;
            start = end;
        }
        a
    }
    fn rgba(&self, t: f32, envelope: u32) -> [u8; 4] {
        let [r, g, b] = self.color(t);
        let a = self.visibility * (1. - self.alpha.at(t, envelope, 0.)).clamp(0., 1.);
        [r, g, b, a].map(|n| (n.clamp(0., 1.) * 255.).round() as u8)
    }
}

use base64::{engine::general_purpose::STANDARD, Engine as _};
const MAX_PARTICLES: usize = 1536;
const MAX_RIBBONS: usize = 1024;
const PARTICLE_STRIDE: usize = 44;
const RIBBON_STRIDE: usize = 32;

fn floats(buf: &mut Vec<u8>, values: impl IntoIterator<Item = f32>) {
    for n in values {
        buf.extend(n.to_le_bytes())
    }
}
fn common(p: &Props, kind: &str, count: usize, bytes: &[u8]) -> Json {
    let mut item = json!({
        "id":p.id,"kind":kind,"count":count,"data":STANDARD.encode(bytes),
        "brightness":p.n("Brightness",1.).clamp(0.,100.),
        "blend":p.n(if kind=="gui"{"Blend"}else{"LightEmission"},0.).clamp(0.,1.),
        "influence":p.n("LightInfluence",0.).clamp(0.,1.)
    });
    let (address, _) = p.texture();
    if !address.is_empty() {
        item["texture"] = json!(address)
    }
    if kind != "gui" {
        item["zOffset"] = json!(p.n("ZOffset", 0.).clamp(-1e4, 1e4));
    }
    item
}
pub(super) fn emit(_: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let count = number(&args, "Emit", 16.)?
        .trunc()
        .clamp(0., particles::PER_EMITTER as f64) as usize;
    if count > 0 {
        let p = Props { ctx, id };
        let gui = ctx.borrow().nodes.class_name(id) == Some("ParticleEmitter2D");
        let world = ctx.borrow();
        let mut state = world.visuals.0.borrow_mut();
        if world.nodes.is_live(id) {
            let now = state.now;
            if let Some(space) = particles::Space::read(&p, gui, None) {
                let Some(s) =
                    state.stream(id, || Source::Particles(particles::Emitter::new(id, now)))
                else {
                    return Ok(MultiValue::new());
                };
                s.seen = now;
                if let Source::Particles(e) = &mut s.source {
                    e.update(&p, now, &space, count);
                }
            }
        }
    }
    Ok(MultiValue::new())
}
pub(super) fn clear(_: &Lua, ctx: &WorldRef, id: &str, _: MultiValue) -> Result<MultiValue> {
    ctx.borrow().visuals.remove(id);
    Ok(MultiValue::new())
}
pub(super) fn offset(_: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let phase = number(&args, "SetTextureOffset", 0.)?.rem_euclid(1.);
    let p = Props { ctx, id };
    if p.texture().1 && ctx.borrow().nodes.is_live(id) {
        let world = ctx.borrow();
        let mut state = world.visuals.0.borrow_mut();
        let now = state.now;
        if let Some(stream) = state.streams.get_mut(id) {
            stream.source = Source::Beam(ribbons::Beam::new(now, phase));
            stream.seen = now;
        } else if state.streams.len() < MAX_HISTORY
            || (p.b("Enabled", true) && p.under_workspace(id))
        {
            state.stream(id, || Source::Beam(ribbons::Beam::new(now, phase)));
        }
    }
    Ok(MultiValue::new())
}

#[derive(Default)]
struct Budget {
    used: usize,
    particles: usize,
    edges: usize,
    omitted: usize,
    items: Vec<Json>,
}
impl Budget {
    fn push(&mut self, item: Json) {
        let Ok(size) = crate::render_projection::bounded_json_byte_len(
            &item,
            MAX_PACKET.saturating_sub(self.used + 1),
        ) else {
            self.omitted += 1;
            return;
        };
        self.used += size + 1;
        self.items.push(item);
    }
}

pub(super) fn project(ctx: &WorldRef, frame: &mut Json, parts: bool) {
    if parts {
        lights::project(ctx, frame);
    }
    let classes: &[&str] = if parts {
        &["Beam", "Trail", "ParticleEmitter", "ParticleEmitter2D"]
    } else {
        &["ParticleEmitter2D"]
    };
    let w = ctx.borrow();
    if w.nodes.class_count(classes) == 0 {
        return;
    }
    let mut state = w.visuals.0.borrow_mut();
    let now = state.now;
    let mut budget = Budget::default();
    // Consider active bursts first. Stable order also makes identical
    // frames byte-identical regardless of the hash-table allocation order.
    let (ids, omitted) = w
        .nodes
        .live_class_subset(classes, MAX_CANDIDATES, |id| state.streams.contains_key(id));
    let mut active = HashSet::new();
    for id in ids {
        let p = Props { ctx, id };
        let Some(class) = w.nodes.class_name(id) else {
            continue;
        };
        let gui = class == "ParticleEmitter2D";
        let running = state.streams.contains_key(id);
        if !running
            && (!p.b("Enabled", true) || class.starts_with("Particle") && p.n("Rate", 20.) <= 0.)
        {
            continue;
        }
        if active.len() >= MAX_SOURCES {
            budget.omitted += 1;
            continue;
        }
        // Particle spaces already validate their parent, including ancestry.
        if matches!(class, "Beam" | "Trail") && !p.under_workspace(id) {
            continue;
        }
        match class {
            "Beam" => {
                if !p.b("Enabled", true) {
                    continue;
                }
                let Some(ends) = ribbons::Ends::read(&p) else {
                    continue;
                };
                let Some(stream) = state.stream(id, || Source::Beam(ribbons::Beam::new(now, 0.)))
                else {
                    budget.omitted += 1;
                    continue;
                };
                if let Source::Beam(beam) = &mut stream.source {
                    beam.draw(&p, now, &ends, &mut budget);
                }
            }
            "Trail" => {
                let Some(ends) = ribbons::Ends::read(&p) else {
                    state.streams.remove(id);
                    continue;
                };
                let Some(stream) = state.stream(id, || Source::Trail(Default::default())) else {
                    budget.omitted += 1;
                    continue;
                };
                if let Source::Trail(trail) = &mut stream.source {
                    if !trail.draw(&p, now, ends, &mut budget) {
                        state.streams.remove(id);
                        continue;
                    }
                }
            }
            _ => {
                let node = if gui {
                    let Some(parent) = p.parent() else { continue };
                    let Some(node) = frame["gui"]
                        .as_array()
                        .and_then(|rows| rows.iter().find(|item| item["id"] == parent))
                    else {
                        continue;
                    };
                    Some(node)
                } else {
                    None
                };
                let Some(space) = particles::Space::read(&p, gui, node) else {
                    continue;
                };
                let Some(stream) =
                    state.stream(id, || Source::Particles(particles::Emitter::new(id, now)))
                else {
                    budget.omitted += 1;
                    continue;
                };
                if let Source::Particles(e) = &mut stream.source {
                    e.update(&p, now, &space, 0);
                    e.draw(&p, &space, &mut budget);
                    if e.empty() && (!p.b("Enabled", true) || p.n("Rate", 20.) <= 0.) {
                        state.streams.remove(id);
                        continue;
                    }
                }
            }
        }
        if let Some(s) = state.streams.get_mut(id) {
            s.seen = now;
            s.visible = true;
        }
        active.insert(id);
    }
    budget.omitted += omitted;
    state.streams.retain(|id, stream| {
        if !w.nodes.is_live(id) {
            return false;
        }
        if !parts && w.nodes.class_name(id) != Some("ParticleEmitter2D") {
            return true;
        }
        stream.visible = active.contains(id.as_str());
        stream.visible
            || match &stream.source {
                Source::Trail(_) => false,
                Source::Beam(_) => true,
                Source::Particles(e) => !e.empty() && (now - stream.seen < 30. || e.frozen),
            }
    });
    if !budget.items.is_empty() {
        // Priority affects admission only. Otherwise a newly activated
        // emitter could change the paint order on the second identical poll.
        budget
            .items
            .sort_unstable_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        frame["effects"] = Json::Array(budget.items);
    }
    if budget.omitted != 0 {
        frame["omittedEffects"] = json!(budget.omitted);
    }
}
