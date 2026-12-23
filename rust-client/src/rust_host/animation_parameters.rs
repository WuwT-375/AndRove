//! AnimationTrack parameter state. Keep it separate from Instance attributes
//! and from the keyframe player: parameters don't turn a sequence into a graph.
use super::*;
use crate::rust_host::enums;

#[derive(serde::Serialize)]
pub(super) struct LocalGraph {
    pub name: String,
    pub properties: serde_json::Map<String, Json>,
    pub defaults: serde_json::Map<String, Json>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<GraphNode>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<ValueOutput>,
    // Number of wires preceding each output; omitted for output-first graphs.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub output_offsets: Vec<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<PoseLink>,
}

#[derive(serde::Serialize)]
pub(super) struct PoseLink {
    pub target: usize,
    pub source: Option<usize>,
    pub name: String,
    pub attributes: serde_json::Map<String, Json>,
}

#[derive(serde::Serialize)]
pub(super) struct ValueOutput {
    pub parent: usize,
    pub name: String,
    pub attributes: serde_json::Map<String, Json>,
}

#[path = "animation_expression.rs"]
mod expression;

pub(super) struct GraphSource {
    masks: Vec<Mask>,
    root_mask: Option<u16>,
    // Public clocks wrap, but one-shot inputs must see elapsed time.
    pub offset: std::cell::Cell<f64>,
    pub window: ClipWindow,
    pub id: String,
    rate: f64,
    factors: Vec<expression::Formula>,
    pub blend: Option<Box<Blend>>,
}

// A node owns its view of an asset. Two inputs can use different intervals
// of the same cached clip without duplicating its keyframes.
#[derive(Clone, Copy)]
pub(super) struct ClipWindow {
    start: f64,
    end: f64,
    pub reverse: bool,
    mode: PlayMode,
    // Only child paths use this multiplier. Root speed is applied by rate().
    pub speed: f64,
    driver: Option<u16>,
    mask: Option<u16>,
    pub shot: Option<u16>,
    selection: Option<u16>,
}

#[derive(Clone, Copy, PartialEq)]
enum PlayMode { Loop, PingPong, Hold, Reset }

impl Default for ClipWindow {
    fn default() -> Self {
        Self { start: 0., end: f64::INFINITY, reverse: false, mode: PlayMode::Loop, speed: 1., driver: None, mask: None, shot: None, selection:None }
    }
}

impl ClipWindow {
    fn parse(node: &GraphNode) -> Option<Self> {
        let a = &node.attributes;
        let mut w = Self::default();
        w.reverse = a.get("Reverse").map_or(Some(false), Json::as_bool)?;
        if let Some(mode) = a.get("PlayMode") {
            let name = mode.as_str().or_else(|| {
                let n = mode.as_i64().or_else(|| mode["$enum"]["value"].as_i64())?;
                enums::catalog_name("AnimationNodePlayMode", n)
            })?;
            w.mode = match name {
                "Loop" => PlayMode::Loop,
                "PingPong" => PlayMode::PingPong,
                "OnceAndHold" => PlayMode::Hold,
                "OnceAndReset" => PlayMode::Reset,
                _ => return None,
            };
        }
        if a.get("Trim").map_or(Some(false), Json::as_bool)? {
            w.start = a.get("TrimStart").map_or(Some(0.), Json::as_f64)?.max(0.);
            w.end = a.get("TrimEnd").map_or(Some(f64::INFINITY), Json::as_f64)?;
            if w.end <= w.start { return None; }
        }
        Some(w)
    }

    pub fn ping_pong(self) -> bool { self.mode == PlayMode::PingPong }
    pub fn once(self) -> bool { matches!(self.mode, PlayMode::Hold | PlayMode::Reset) }

    pub fn duration(self, full: f64) -> f64 {
        let span = (full.min(self.end) - self.start).max(0.);
        let cycle = if self.ping_pong() { 2. * span } else { span };
        if self.speed == 0. { return 0.; }
        let scaled = cycle / self.speed;
        if scaled.is_finite() { scaled } else { 0. }
    }

    pub fn time(self, position: f64, full: f64) -> f64 {
        let lo = self.start.min(full);
        let hi = self.end.min(full);
        let position = position * self.speed;
        let position = if self.ping_pong() && position > hi - lo {
            2. * (hi - lo) - position
        } else { position };
        let t = if self.reverse { hi - position } else { lo + position };
        t.clamp(lo, hi)
    }

    pub fn position(self, time: f64, full: f64) -> Option<f64> {
        let end = full.min(self.end);
        if time < self.start || time > end { return None; }
        Some(if self.reverse { end - time } else { time - self.start })
    }
}

struct ChildSpeed {
    parent: Option<u16>,
    // Shared clocks can drive windows of different lengths. Record the
    // initial direction here, but apply the offset per once-only window.
    reverse_start: std::cell::Cell<Option<bool>>,
    resumed_start: std::cell::Cell<bool>,
    factors: Vec<expression::Formula>,
    // Anchor each rate change to the current unwrapped parent time.
    clock: std::cell::Cell<(f64, f64)>,
}

impl ChildSpeed {
    fn new(parent: Option<u16>, factors: Vec<expression::Formula>) -> Self {
        Self {
            parent, factors,
            resumed_start: Default::default(),
            reverse_start: Default::default(),
            clock: std::cell::Cell::new((1., 0.)),
        }
    }

    fn begin_segment(&self, starting: bool, delta: f64) {
        let waiting = self.reverse_start.get().is_none();
        let rate = self.clock.get().0;
        self.resumed_start.set(!starting && waiting && rate != 0.);
        if starting || waiting {
            self.reverse_start.set((rate != 0.).then_some(
                delta.is_sign_negative() != rate.is_sign_negative()
            ));
        }
    }

    fn evaluate(&self, params: Option<&mlua::Table>) -> f64 {
        let rate = self.factors.iter().fold(1., |v, f| v * f.evaluate(params).unwrap_or(0.));
        if rate.is_finite() { rate } else { 0. }
    }
}

#[path = "animation_plane.rs"]
mod plane;

struct SecondAxis {
    plane: Option<plane::Plane>,
    position: f64,
    driver: Option<expression::Formula>,
}

struct PinDriver {
    pin: usize,
    axis: usize,
    fallback: f64,
    formula: expression::Formula,
}

struct MovingPins {
    drivers: Vec<PinDriver>,
    points: Vec<[f64; 2]>,
    order: Vec<usize>,
    polar: Option<bool>,
    plane: Option<plane::Plane>,
}

impl MovingPins {
    fn refresh(&mut self, params: Option<&mlua::Table>, mut changed: bool) {
        for d in &self.drivers {
            let value = d.formula.evaluate(params).filter(|v| v.is_finite()).unwrap_or(d.fallback);
            let at = &mut self.points[d.pin][d.axis];
            changed |= *at != value;
            *at = value;
        }
        if !changed { return; }
        if let Some(polar) = self.polar {
            self.plane = plane::Plane::moving(&self.points, polar, &mut self.order);
        } else {
            // Reorder indices, never clips: their clocks and marker IDs must
            // survive two pins crossing. Resolve ties in original pin order.
            self.order.clear();
            self.order.extend(0..self.points.len());
            let x = |i:usize| self.points[i][0];
            self.order.sort_unstable_by(|&a,&b| x(a).total_cmp(&x(b)).then(a.cmp(&b)));
            self.order.dedup_by(|a,b| x(*a)==x(*b));
        }
    }
}

#[path = "animation_shot.rs"]
mod shot;
#[path = "animation_select.rs"]
mod select;

pub(super) struct Layer {
    gesture: Option<Box<shot::Shot>>,
    nested: Option<Box<NestedBlend>>,
    sample: Option<std::cell::Cell<(f64,bool)>>,
    pub rest_base: bool,
    pub mask: Option<u16>,
    pub group: Option<Box<(usize,Layer)>>,
    pub pass_events: bool,
    rank: usize,
    pub sign: i8,
    weight: f64,
    extend: bool,
    driver: Option<expression::Formula>,
    extrapolate: Option<expression::Formula>,
}

impl Layer {
    pub fn blend_size(&self) -> Option<usize> {
        self.nested.as_ref().map(|n| n.source.blend.as_ref().unwrap().stops.len())
    }
    fn base() -> Self {
        Self { gesture: None, nested: None, sample: None, rest_base: false, group: None, mask: None, rank: 0, pass_events: true, sign: 0, weight: 1.,
            extend: true, driver: None, extrapolate: None }
    }

    pub fn audible(&self, params: Option<&mlua::Table>) -> bool {
        if let Some(shot) = &self.gesture { return shot.events().0; }
        if let Some(sample) = &self.sample { return sample.get().1; }
        self.pass_events || self.weight(params) != 0.
    }
    pub fn weight(&self, params: Option<&mlua::Table>) -> f64 {
        if let Some(shot) = &self.gesture { return shot.weight(); }
        if let Some(sample) = &self.sample { return sample.get().0; }
        let w = self.driver.as_ref().and_then(|f| f.evaluate(params))
            .filter(|v| v.is_finite()).unwrap_or(self.weight);
        if self.extrapolate.as_ref().and_then(|f| f.boolean(params)).unwrap_or(self.extend) {
            w
        } else { w.clamp(0.,1.) }
    }
}

struct NestedBlend {
    time: std::cell::Cell<f64>,
    rate: std::cell::Cell<f64>,
    source: GraphSource,
    parent: Option<u16>,
    scale: f64,
}

pub(super) struct Blend {
    pub layers: Option<Box<[Layer]>>,
    moving: Option<Box<std::cell::RefCell<MovingPins>>>,
    selector: Option<Box<select::Selector>>,
    shot: Option<Box<shot::Shot>>,
    pub overlay: bool,
    pub arithmetic: bool,
    subtract: bool,
    second: Option<Box<SecondAxis>>,
    speeds: Vec<ChildSpeed>,
    reverse_start: std::cell::Cell<Option<bool>>,
    advanced: std::cell::Cell<bool>,
    pub independent: bool,
    pub stops: Vec<(f64, String, ClipWindow)>,
    position: f64,
    driver: Option<expression::Formula>,
}

impl Blend {
    fn starts_reversed(&self, w: ClipWindow) -> bool {
        let child = w.driver.and_then(|i| self.speeds[i as usize].reverse_start.get());
        if let Some(i) = w.selection {
            // Nested selectors already recorded the combined direction.
            return self.selector.as_ref().map_or(child == Some(true), |s| s.reverse_start(i as usize));
        }
        child.unwrap_or(w.driver.is_none() && self.reverse_start.get() == Some(true))
    }

    // For a layered selector the window stores the first layer index;
    // its clock driver identifies the individual input within that group.
    pub fn nested_event(&self,w:ClipWindow,at:f64) -> Option<(bool,bool,bool)> {
        let start = w.selection? as usize;
        let nested = self.layers.as_ref()?.get(start)?.nested.as_ref()?;
        let selector = nested.source.blend.as_ref()?.selector.as_ref()?;
        let input = w.driver?.checked_sub(self.stops[start].2.driver?)?;
        let (started,audible) = selector.event(input as usize,at*nested.rate.get().abs())?;
        Some((started,audible,selector.handing_off(input as usize)))
    }
    pub fn selects(&self) -> bool { self.selector.is_some() }
    pub fn selection_started(&self) -> bool { self.selector.as_ref().is_some_and(|s| s.started()) }
    pub fn pending_selection(&self) -> bool { self.selector.as_ref().is_some_and(|s| s.pending()) }
    pub fn selection_audible(&self,index:usize,at:f64) -> bool {
        self.selector.as_ref().is_none_or(|s| s.audible(index,at))
    }
    fn gesture(&self, index:u16) -> Option<&shot::Shot> {
        self.shot.as_deref().or_else(|| self.layers.as_ref()?.get(index as usize)?.gesture.as_deref())
    }

    pub fn shot_events(&self,index:u16) -> (bool,bool) {
        self.gesture(index).map_or((false,false),|s| s.events())
    }

    pub fn shot_audible_at(&self,index:u16,age:f64) -> bool {
        self.gesture(index).is_some_and(|s| s.audible_at(age))
    }

    pub fn composite_inputs(&self) -> impl Iterator<Item=(&str,f64,ClipWindow)> {
        self.layers.iter().flat_map(|_| self.stops.iter().map(|(_,id,w)| (id.as_str(),1.,*w)))
    }

    pub fn samples(&self, params: Option<&mlua::Table>) -> [(&str, f64, ClipWindow); 3] {
        if self.layers.is_some() { return [("",0.,ClipWindow::default());3]; }
        if let Some(s)=&self.selector { return s.samples(self); }
        let x = self.driver.as_ref().and_then(|f| f.evaluate(params)).unwrap_or(self.position);
        if self.overlay {
            let x = self.shot.as_ref().map_or(x,|s| s.weight());
            let [(_, base, a), (_, top, b)] = self.stops.as_slice() else { unreachable!() };
            return [(base,1.,*a),(top,if self.subtract { -x } else { x },*b),("",0.,*b)];
        }
        let mut moving = self.moving.as_ref().map(|pins| pins.borrow_mut());
        if let Some(pins) = moving.as_mut() { pins.refresh(params, false); }
        if let Some(axis) = &self.second {
            let y = axis.driver.as_ref().and_then(|f| f.evaluate(params)).unwrap_or(axis.position);
            let plane = axis.plane.as_ref().or_else(|| moving.as_ref()?.plane.as_ref());
            let mut weights = plane.map_or([(0,1.),(0,0.),(0,0.)], |p| p.weights([x,y]));
            // Periodic copies in polar mode can reference the same input.
            for i in 1..3 {
                for j in 0..i {
                    if weights[i].0 == weights[j].0 {
                        weights[j].1 += weights[i].1;
                        weights[i].1 = 0.;
                        break;
                    }
                }
            }
            return weights.map(|(i,w)| {
                let index = moving.as_ref().map_or(i, |pins| pins.order[i]);
                (self.stops[index].1.as_str(),w,self.stops[index].2)
            });
        }
        let len = moving.as_ref().map_or(self.stops.len(), |p| p.order.len());
        if len == 1 {
            let (_,id,w) = &self.stops[0];
            return [(id, 1., *w), (id, 0., *w), (id,0.,*w)];
        }
        // Outside the axis retain both nearest stops. Signed weights
        // extrapolate the pose and still sum to a full track contribution.
        let (lo,hi,a,b) = if let Some(p) = &moving {
            let pos = |i:usize| p.points[i][0];
            let i = p.order.partition_point(|&j| pos(j)<=x).clamp(1,len-1);
            let (l,r) = (p.order[i-1],p.order[i]);
            (l,r,pos(l),pos(r))
        } else {
            let i = self.stops.partition_point(|(p,..)| *p <= x).clamp(1,len-1);
            (i-1,i,self.stops[i-1].0,self.stops[i].0)
        };
        let (_,left,l) = &self.stops[lo];
        let (_,right,r) = &self.stops[hi];
        let mix = (x-a)/(b-a);
        // At extreme ratios there is no representable complementary weight.
        // Avoid losing the entire track to infinity or cancellation.
        let mix = if !mix.is_finite() || (1.-mix)+mix <= 0. {
            if x >= b { 1. } else { 0. }
        } else { mix };
        [(left, 1.-mix, *l), (right, mix, *r), ("",0.,*r)]
    }
}

struct Mask {
    parent: Option<u16>,
    weights: HashMap<String,f64>,
    invert: bool,
    gain: f64,
    invert_driver: Option<expression::Formula>,
    gain_driver: Option<expression::Formula>,
    current: std::cell::Cell<(bool,f64)>,
}

impl GraphSource {
    pub fn prepare_masks(&self, params: Option<&mlua::Table>) {
        for mask in &self.masks {
            let invert = mask.invert_driver.as_ref().and_then(|f| f.boolean(params)).unwrap_or(mask.invert);
            let gain = mask.gain_driver.as_ref().and_then(|f| f.evaluate(params)).unwrap_or(mask.gain);
            mask.current.set((invert, gain.clamp(0.,1.)));
        }
    }

    pub fn mask_weight(&self, window: ClipWindow, name: &str) -> f64 {
        self.mask_chain(window.mask.or(self.root_mask), None, name)
    }

    pub fn output_mask(&self, name: &str) -> f64 {
        self.mask_chain(self.root_mask, None, name)
    }

    pub fn branch_mask(&self, mask: Option<u16>, name: &str) -> f64 {
        self.mask_chain(mask, self.root_mask, name)
    }

    pub fn overlay_mask(&self, window: ClipWindow, name: &str) -> f64 {
        // A mask above Over scales the final pose, not the opacity of Over.
        self.mask_chain(window.mask, self.root_mask, name)
    }

    fn mask_chain(&self, mut next: Option<u16>, stop: Option<u16>, name: &str) -> f64 {
        let mut result = 1.;
        while let Some(i) = next {
            if Some(i) == stop { break; }
            let mask = &self.masks[i as usize];
            let (invert,gain) = mask.current.get();
            let value = mask.weights.get(name).copied().unwrap_or(0.);
            result *= gain * if invert { 1.-value } else { value };
            if result == 0. { break; }
            next = mask.parent;
        }
        result
    }

    pub fn reset_clock(&self) {
        self.offset.set(0.);
        if let Some(b) = &self.blend {
            b.reverse_start.set(None);
            b.advanced.set(false);
            if let Some(s) = &b.shot { s.reset(); }
            for layer in b.layers.iter().flatten() {
                if let Some(s) = &layer.gesture { s.reset(); }
                if let Some(n) = &layer.nested {
                    n.time.set(0.);
                    n.source.reset_clock();
                }
            }
            if let Some(s) = &b.selector { s.reset(); }
            for speed in &b.speeds {
                speed.clock.set((1., 0.));
                speed.reverse_start.set(None);
                speed.resumed_start.set(false);
            }
        }
    }

    pub fn pending_selection(&self) -> bool {
        self.blend.as_ref().is_some_and(|b| b.pending_selection() ||
            b.layers.iter().flatten().any(|l| l.nested.as_ref().is_some_and(|n|
                n.source.blend.as_ref().is_some_and(|child| child.pending_selection()))))
    }

    // Keep in sync with step_nodes: selectors, shots and nested layers
    // need intermediate transitions even when no events are observed.
    pub fn can_skip_cycles(&self) -> bool {
        self.blend.as_ref().is_none_or(|b| {
            b.selector.is_none() && b.shot.is_none() && b.layers.is_none()
        })
    }

    pub fn step_nodes(&self, position:f64, delta:f64, params:Option<&mlua::Table>,
        clips:&HashMap<String,Rc<animation_clip::Clip>>) -> f64 {
        let Some(b)=&self.blend else { return delta };
        // A reverse track at zero emits its initial marker on a -0.0
        // segment before wrapping. Honor that sign even before it moves.
        let starting = !b.advanced.get();
        if b.independent && starting {
            b.reverse_start.set(Some(delta.is_sign_negative()));
        }
        let mut delta = delta;
        if let Some(layers) = &b.layers {
            let t = self.offset.get()+position;
            for layer in layers.iter() {
                let Some(n) = &layer.nested else { continue };
                let child = n.source.blend.as_ref().unwrap();
                let Some(selector) = child.selector.as_ref().filter(|s| s.timed()) else { continue };
                let parent = n.parent.map_or(1.,|i| b.speeds[i as usize].clock.get().0);
                let rate = n.scale * parent * n.source.rate(params,clips);
                let span = delta*rate;
                let local = n.time.get();
                if span == 0. || !(local+span).is_finite() { continue; }
                n.source.prepare_clock(local,params);
                let part = selector.preview(&n.source,child,params,local,span,clips);
                if part.abs() < span.abs() { delta = part/rate; }
            }
            for (start,layer) in layers.iter().enumerate() {
                if let Some(s) = &layer.gesture {
                    let (_,id,w) = &b.stops[start];
                    if let Some(full) = clips.get(id).and_then(|c| c["length"].as_f64()) {
                        let (rate,bias) = self.clock(*w);
                        let node_rate = s.scale * s.parent.map_or(1., |i| b.speeds[i as usize].clock.get().0);
                        let node_rate = if node_rate.is_finite() { node_rate } else { 0. };
                        s.step(params,t*rate+bias,delta,rate,w.duration(full),node_rate);
                    }
                }
                let Some(nested) = &layer.nested else { continue };
                let source = &nested.source;
                let child = source.blend.as_ref().unwrap();
                let parent = nested.parent.map_or(1.,|i| b.speeds[i as usize].clock.get().0);
                let rate = nested.scale * parent * source.rate(params,clips);
                let rate = if rate.is_finite() { rate } else { 0. };
                if let Some(selector) = &child.selector {
                    let local = nested.time.get();
                    let span = delta * rate;
                    if !(local + span).is_finite() { continue; }
                    source.prepare_clock(local,params);
                    selector.step(source,child,params,local,span,clips);
                    nested.time.set(local+span);
                    nested.rate.set(rate);
                }
                let base = clips.get(&source.id).and_then(|c| c["length"].as_f64())
                    .map(|full| source.window.duration(full)).unwrap_or_default();
                let samples = child.samples(params);
                let dominant = samples.iter().reduce(|a,b| if b.1 > a.1 {b} else {a}).unwrap().2.selection;
                for (i,(_,id,w)) in child.stops.iter().enumerate() {
                    let weight = samples.iter().filter(|s| s.2.selection==Some(i as u16))
                        .map(|s| s.1).sum::<f64>();
                    let audible = child.selector.as_ref().map_or(dominant==Some(i as u16),
                        |s| s.event(i,0.).is_some());
                    layers[start+i].sample.as_ref().unwrap().set((weight,audible));
                    if let Some(selector) = &child.selector {
                        let (factor,bias) = source.clock(*w);
                        let next = rate*factor;
                        let end = nested.time.get()*factor+bias-selector.origin(i as u16);
                        let shift = end-(t+delta)*next;
                        if shift.is_finite() {
                            let speed = &b.speeds[b.stops[start+i].2.driver.unwrap() as usize];
                            speed.reverse_start.set(Some(selector.reverse_start(i)));
                            speed.clock.set((next,shift));
                        }
                        continue;
                    }
                    let factor = if child.independent {
                        w.driver.map_or(1.,|j| child.speeds[j as usize].evaluate(params))
                    } else if base > 0. {
                        clips.get(id).and_then(|c| c["length"].as_f64())
                            .map_or(1.,|full| w.duration(full)/base)
                    } else { 1. };
                    let speed = &b.speeds[b.stops[start+i].2.driver.unwrap() as usize];
                    let clock = &speed.clock;
                    let (old,bias) = clock.get();
                    let next = rate*factor;
                    let shift = bias+t*(old-next);
                    if shift.is_finite() && next != old { clock.set((next,shift)); }
                    speed.begin_segment(starting, delta);
                }
            }
        }
        if b.independent && b.selector.is_none() {
            // The parent may already have changed direction while a child
            // was paused. Use the sign of its first moving segment.
            for speed in &b.speeds {
                // Empty factors belong to nested layers, handled above.
                if !speed.factors.is_empty() { speed.begin_segment(starting, delta); }
            }
        }
        if starting && delta != 0. { b.advanced.set(true); }
        if let Some(s)=&b.selector {
            return s.step(self,b,params,self.offset.get()+position,delta,clips);
        }
        let Some(s)=&b.shot else { return delta };
        let (_,id,w)=&b.stops[1];
        let Some(full)=clips.get(id).and_then(|c| c["length"].as_f64()) else { return delta };
        let (rate,bias)=self.clock(*w);
        s.step(params,(self.offset.get()+position)*rate+bias,delta,rate,w.duration(full),1.);
        delta
    }

    pub fn prepare_clock(&self, position: f64, params: Option<&mlua::Table>) {
        let Some(b) = self.blend.as_ref().filter(|b| b.independent) else { return };
        let t = self.offset.get() + position;
        for speed in &b.speeds {
            // Parent clocks are compiled before their children. Evaluate a
            // shared expression once even if it drives many descendant clips.
            let parent = speed.parent.map_or(1., |i| b.speeds[i as usize].clock.get().0);
            let rate = parent * speed.evaluate(params);
            let rate = if rate.is_finite() { rate } else { 0. };
            if speed.factors.is_empty() { continue; }
            let (old, bias) = speed.clock.get();
            if rate != old {
                let shift = bias + t * (old - rate);
                if shift.is_finite() { speed.clock.set((rate, shift)); }
            }
        }
    }

    fn clock(&self, w: ClipWindow) -> (f64, f64) {
        match (w.driver, &self.blend) {
            (Some(i), Some(b)) if b.independent => b.speeds[i as usize].clock.get(),
            _ => (1., 0.),
        }
    }

    pub fn child_rate(&self, w: ClipWindow) -> f64 { self.clock(w).0 }

    pub fn include_input_start(&self, w: ClipWindow, include: bool) -> bool {
        if w.shot.is_some() || w.selection.is_some() { return include; }
        let Some(b) = self.blend.as_ref().filter(|b| b.independent) else { return include };
        let Some(i) = w.driver else { return include };
        let speed = &b.speeds[i as usize];
        speed.resumed_start.get() || (include && speed.reverse_start.get().is_some())
    }

    pub fn single_once(&self) -> bool {
        self.blend.is_none() && self.window.once()
    }

    pub fn independent(&self) -> bool {
        self.blend.as_ref().is_some_and(|b| b.independent)
    }

    pub fn elapsed(&self, w: ClipWindow, position: f64, length: f64, duration: f64) -> f64 {
        let t = self.offset.get() + position;
        if self.independent() {
            let (rate, bias) = self.clock(w);
            let start = if let Some(i)=w.selection {
                self.blend.as_ref().and_then(|b| b.selector.as_ref()).map_or(0.,|s| s.origin(i))
            } else if let Some(index) = w.shot {
                self.blend.as_ref().and_then(|b| b.gesture(index)).map_or(0.,|s| s.origin())
            } else if w.once() && self.blend.as_ref().unwrap().starts_reversed(w) {
                -duration
            } else { 0. };
            t * rate + bias - start
        } else if length == duration || length <= 0. { t }
        else { t / length * duration }
    }

    // Reset returns to the endpoint where this input started, even after
    // a pause or a rate change. Authored reversal is applied by ClipWindow::time.
    fn once_pose(&self, w: ClipWindow, at: f64, duration: f64) -> f64 {
        if w.mode == PlayMode::Reset && (at <= 0. || at >= duration) {
            let reversed = self.blend.as_ref().is_some_and(|b| b.independent && b.starts_reversed(w));
            return if reversed { duration } else { 0. };
        }
        at.clamp(0., duration)
    }

    // Independent inputs wrap at different times. Shift both samples into
    // the current cycle so a loop reset never becomes a velocity impulse.
    pub fn child_velocity_times(
        &self, w: ClipWindow, position: f64, length: f64, duration: f64, span: f64,
    ) -> [f64; 2] {
        let delta = if !self.independent() && length > 0. {
            span * (duration / length)
        } else { span * self.child_rate(w) };
        let mut time = if w.once() {
            // Outside the moving interval, hold the actual displayed pose.
            // At an endpoint moving inward, use the authored endpoint, not
            // the reset pose. Shift the full sample interval inside below.
            let at = self.elapsed(w, position, length, duration);
            if at < 0. || (at == 0. && delta <= 0.)
                || at > duration || (at == duration && delta >= 0.) {
                return [self.once_pose(w, at, duration); 2];
            }
            at
        } else { self.sample_time(w, position, length, duration) };
        // Straddling a reversal averages opposite velocities. At the turn
        // itself use the outgoing leg, including a backward wrap at zero.
        let (low, high) = if w.ping_pong() {
            if time == 0. && delta < 0. { time = duration; }
            else if time == duration && delta > 0. { time = 0.; }
            let turn = duration * 0.5;
            if time < turn || (time == turn && delta < 0.) {
                (0., turn)
            } else { (turn, duration) }
        } else { (0., duration) };
        let a = (time + delta.min(0.)).clamp(low, (high - delta.abs()).max(low));
        let z = (a + delta.abs()).min(high);
        if delta < 0. { [z, a] } else { [a, z] }
    }

    pub fn sample_time(&self, w: ClipWindow, position: f64, length: f64, duration: f64) -> f64 {
        if w.once() {
            let t = self.elapsed(w, position, length, duration);
            self.once_pose(w, t, duration)
        } else if self.independent() && duration > 0. {
            self.elapsed(w, position, length, duration).rem_euclid(duration)
        } else if length > 0. && duration != length {
            position / length * duration
        } else { position }
    }

    pub fn rate(&self, params: Option<&mlua::Table>, clips: &HashMap<String,Rc<animation_clip::Clip>>) -> f64 {
        let mut speed = self.rate;
        for factor in &self.factors {
            speed *= factor.evaluate(params).unwrap_or(0.);
        }
        // The stored clock is in the first clip's seconds. Advance it by
        // the same fraction of a cycle as the current virtual blend clock.
        // Changing weights therefore changes cadence without seeking.
        if let Some(blend) = self.blend.as_ref().filter(|b| !b.independent) {
            let duration = |id: &str| clips.get(id)?.get("length")?.as_f64();
            if let Some(base) = duration(&self.id).map(|d| self.window.duration(d)) {
                let mut cycle = 0.;
                let mut dominant = 0.;
                let mut nearest_cycle = base;
                let mut direction = 1.;
                for (id, weight, window) in blend.samples(params) {
                    if weight != 0. {
                        if window.speed == 0. { return 0.; }
                        let factor = window.driver.map_or(1., |i| blend.speeds[i as usize].evaluate(params));
                        if factor == 0. { return 0.; }
                        let period = duration(id).map(|d| window.duration(d)).unwrap_or(base) / factor.abs();
                        if weight > dominant {
                            dominant = weight;
                            direction = factor.signum();
                            nearest_cycle = period;
                        }
                        cycle += period * weight;
                    }
                }
                // Unequal periods can extrapolate past zero. Never invert
                // direction or divide by zero just because the axis overshot.
                if cycle <= 0. || !cycle.is_finite() { cycle = nearest_cycle; }
                if cycle > 0. { speed *= direction * base / cycle; }
            }
        }
        if speed.is_finite() { speed } else { 0. }
    }
}

impl LocalGraph {
    // Removing a pose pin leaves its ObjectValue in the authored graph.
    // Keep value outputs and metadata links, which have no pose pin.
    fn removed_pose(&self, node: &GraphNode, link: &PoseLink) -> bool {
        link.source.is_some_and(|i| i < self.nodes.len())
            && node.pins.as_ref().is_some_and(|pins| !pins.contains(&link.name))
    }

    fn add_mask(&self, index: usize, masks: &mut Vec<Mask>, parent: Option<u16>) -> Option<u16> {
        if masks.len() >= 256 { return None; }
        let node = &self.nodes[index];
        let first = self.links.partition_point(|l| l.target < index);
        let mut weights = None;
        let mut invert_driver = None;
        let mut gain_driver = None;
        for link in self.links[first..].iter().take_while(|l| l.target == index) {
            if self.removed_pose(node,link) { continue; }
            match link.name.as_str() {
                // The enclosing clock traversal validates and consumes Speed.
                "Pose" | "Speed" => (),
                "Mask" if weights.is_none() => {
                    weights = Some(link.attributes.iter().filter_map(|(name,v)|
                        Some((name.clone(), v.as_f64()?.clamp(0.,1.)))).collect());
                }
                "Weight" if gain_driver.is_none() => gain_driver = Some(self.formula(link)?),
                "Invert" if invert_driver.is_none() => invert_driver = Some(self.formula(link)?),
                _ => return None,
            }
        }
        let gain = node.attributes.get("Weight").map_or(Some(1.),Json::as_f64)?;
        let invert = node.attributes.get("Invert").map_or(Some(false),Json::as_bool)?;
        let id = masks.len() as u16;
        masks.push(Mask { parent, weights: weights?, gain, invert, gain_driver, invert_driver,
            current: std::cell::Cell::new((invert,gain.clamp(0.,1.))) });
        Some(id)
    }

    fn formula(&self, wire: &PoseLink) -> Option<expression::Formula> {
        expression::Formula::connected(self, wire)
    }

    // Compile leaves in playback order. A nested upper input starts a
    // separate group, applied to the parent only after its own fold.
    fn layer_chain(&self, root: usize, speeds: &mut Vec<ChildSpeed>, masks: &mut Vec<Mask>) -> Option<Vec<(&PoseLink,Layer,f64,Option<u16>)>> {
        enum Task<'a> {
            Visit(usize,Option<&'a PoseLink>,Layer,usize,f64,Option<u16>),
            Finish(usize,Layer),
        }
        let mut result: Vec<(&PoseLink,Layer,f64,Option<u16>)> = Vec::new();
        let mut tasks = vec![Task::Visit(root,None,Layer::base(),0,1.,None)];
        let mut composite = false;
        let mut formula_budget = 256usize;
        let mut visits = 0usize;
        while let Some(task) = tasks.pop() {
            let (current,link,mut operation,depth,mut scale,mut parent) = match task {
                Task::Finish(start,mut op) => {
                    let size = result.len()-start;
                    // Several nested bases can begin at the same leaf.
                    op.group = result[start].1.group.take();
                    result[start].1.group = Some(Box::new((size,op)));
                    continue;
                }
                Task::Visit(i,l,op,d,s,p) => (i,l,op,d,s,p),
            };
            // Bound both cycles and shared subgraphs with exponential expansion.
            visits += 1;
            if depth > 64 || result.len() >= 256 || visits > 2048 { return None; }
            let node = self.nodes.get(current)?;
            let ty = enums::catalog_name("AnimationNodeType",node.properties.get("NodeType")?["$enum"]["value"].as_i64()?)?;
            let start = self.links.partition_point(|l| l.target < current);
            let inputs = self.links[start..].iter().take_while(|l| l.target == current);
            // Gesture timing needs a single clip duration, possibly wrapped
            // by masks or speed controls. Never discard a composite's trigger.
            if operation.gesture.is_some() && !matches!(ty,"SpeedNode"|"MaskNode"|"ClipNode") {
                return None;
            }
            if current != root && matches!(ty,"SpeedNode"|"MaskNode"|"AddNode"|"SubtractNode"|"OverNode"|"CompositeNode"|"OneShotNode") {
                let mut rates = inputs.clone().filter(|l| l.name == "Speed" && !self.removed_pose(node,l));
                if let Some(wire) = rates.next() {
                    if rates.next().is_some() || speeds.len() >= 256 { return None; }
                    let index = speeds.len() as u16;
                    speeds.push(ChildSpeed::new(parent, vec![self.formula(wire)?]));
                    parent = Some(index);
                } else {
                    scale *= node.attributes.get("Speed").map_or(Some(1.),Json::as_f64)?;
                    if !scale.is_finite() { return None; }
                }
            }
            if ty == "CompositeNode" {
                composite = true;
                let pins = node.pins.as_ref()?;
                let mut children = Vec::new();
                for (ordinal,link) in inputs.enumerate() {
                    if link.name == "Speed" && link.source.is_some_and(|i| i >= self.nodes.len()) { continue; }
                    if !pins.contains(&link.name) { continue; }
                    if children.len() + tasks.len() >= 512 { return None; }
                    let base = link.name == "Base";
                    let rank = if base { 0 } else {
                        1 + node.pins.as_ref()?.iter().position(|p| *p == link.name)?
                    };
                    let mode = link.attributes.get("BlendMode");
                    let sign = if base { 0 } else {
                        match mode.and_then(|v| v.as_str().or_else(|| enums::catalog_name(
                            "AnimationNodeBlendMode",v.as_i64().or_else(|| v["$enum"]["value"].as_i64())?))) {
                            Some("Add") => 1,
                            Some("Subtract") => -1,
                            _ => 0,
                        }
                    };
                    let mut layer = Layer {
                        gesture: None, nested: None, sample: None, rest_base: false, group: None, mask: None, rank, sign, pass_events: false, driver: None, extrapolate: None,
                        weight: if base { 1. } else { link.attributes.get("Weight").map_or(Some(1.),Json::as_f64)? },
                        extend: link.attributes.get("Extrapolate").and_then(Json::as_bool).unwrap_or(false),
                    };
                    let target = self.nodes.len()+self.outputs.len()+start+ordinal;
                    let first = self.links.partition_point(|l| l.target < target);
                    for wire in self.links[first..].iter().take_while(|l| l.target == target) {
                        formula_budget = formula_budget.checked_sub(1)?;
                        let slot = match wire.name.as_str() {
                            "Weight" if !base => &mut layer.driver,
                            "Extrapolate" if !base => &mut layer.extrapolate,
                            _ => return None,
                        };
                        if slot.is_some() { return None; }
                        *slot = Some(self.formula(wire)?);
                    }
                    children.push((link,layer));
                }
                if children.is_empty() { return None; }
                children.sort_unstable_by_key(|(_,layer)| layer.rank);
                let rest = children[0].1.rank != 0;
                for (_,layer) in &mut children { layer.rest_base = rest; }
                if children.windows(2).any(|w| w[0].1.rank == w[1].1.rank) { return None; }
                if operation.rank != 0 || operation.mask.is_some() {
                    tasks.push(Task::Finish(result.len(),operation));
                }
                for (link,layer) in children.into_iter().rev() {
                    tasks.push(Task::Visit(link.source?,Some(link),layer,depth+1,scale,parent));
                }
                continue;
            }
            let mut gesture = None;
            let (base,top,sign) = match ty {
                "OneShotNode" => {
                    let mut shot = Box::new(shot::Shot::new(node));
                    shot.scale = scale;
                    shot.parent = parent;
                    gesture = Some(shot);
                    let sign = match shot::choice(node,"BlendMode","AnimationNodeBlendMode").as_deref() {
                        Some("Add") => 1,
                        Some("Subtract") => -1,
                        _ => 0,
                    };
                    ("Base","OneShot",sign)
                }
                "Blend1DNode" | "Blend2DNode" | "SelectNode" | "PrioritySelectNode" |
                "SequenceNode" | "RandomSequenceNode" => {
                    composite = true;
                    let mut source = self.compile_source(current,true)?;
                    let blend = source.blend.as_mut()?;
                    let size = blend.stops.len();
                    if result.len()+size > 256 || masks.len()+source.masks.len()>256 { return None; }
                    let offset = masks.len() as u16;
                    for mut m in source.masks.drain(..) {
                        m.parent = m.parent.map(|v| v+offset);
                        masks.push(m);
                    }
                    for (i,(_,_,w)) in blend.stops.iter_mut().enumerate() {
                        w.mask = w.mask.map(|v| v+offset);
                        w.selection = Some(i as u16);
                        let mut leaf = Layer::base();
                        leaf.sample = Some(Default::default());
                        result.push((link?,leaf,1.,None));
                    }
                    let start = result.len()-size;
                    let first = &mut result[start].1;
                    first.nested = Some(Box::new(NestedBlend {source,parent,scale,time:Default::default(),rate:Default::default()}));
                    first.group = Some(Box::new((size,operation)));
                    continue;
                }
                "MaskNode" => {
                    let mut poses = inputs.filter(|l| l.name == "Pose");
                    let pose = poses.next()?;
                    if poses.next().is_some() || !node.pins.as_ref()?.contains(&pose.name) { return None; }
                    operation.mask = Some(self.add_mask(current,masks,operation.mask)?);
                    tasks.push(Task::Visit(pose.source?,Some(pose),operation,depth+1,scale,parent));
                    continue;
                }
                "SpeedNode" => {
                    let mut poses = inputs.filter(|l| l.name != "Speed" && !self.removed_pose(node,l));
                    let pose = poses.next()?;
                    if poses.next().is_some() || pose.name != "Pose"
                        || !node.pins.as_ref()?.contains(&pose.name) { return None; }
                    tasks.push(Task::Visit(pose.source?,Some(pose),operation,depth+1,scale,parent));
                    continue;
                }
                "AddNode" => ("Base","Additive",1),
                "OverNode" => ("Base","Over",0),
                "SubtractNode" => ("A","B",-1),
                _ => {
                    result.push((link?,operation,scale,parent));
                    continue;
                }
            };
            let pins = node.pins.as_ref()?;
            if ![base,top].iter().all(|key| pins.iter().any(|p| p == key)) { return None; }
            let mut lower = None;
            let mut upper = None;
            let mut driver = None;
            for link in inputs {
                if self.removed_pose(node,link) { continue; }
                match link.name.as_str() {
                    key if key == base && lower.is_none() => lower = Some(link),
                    key if key == top && upper.is_none() => upper = Some(link),
                    "Weight" if gesture.is_none() && driver.is_none() => driver = Some(self.formula(link)?),
                    "Speed" => (),
                    key if gesture.is_some() => gesture.as_mut()?.wire(key,self.formula(link)?)?,
                    _ => return None,
                }
            }
            if operation.rank != 0 || operation.mask.is_some() {
                tasks.push(Task::Finish(result.len(),operation));
            }
            tasks.push(Task::Visit(upper?.source?,upper,Layer {
                gesture, nested: None, sample: None, rest_base: false, group: None, mask: None, rank: 1, pass_events: sign != 0, sign, driver, extend: true, extrapolate: None,
                weight: node.attributes.get("Weight").map_or(Some(1.),Json::as_f64)?,
            },depth+1,scale,parent));
            tasks.push(Task::Visit(lower?.source?,lower,Layer::base(),depth+1,scale,parent));
        }
        (composite || result.len() > 2).then_some(result)
    }

    pub fn source(&self) -> Option<GraphSource> {
        let kind = |node: &GraphNode| {
            node.pins.as_ref()?;
            enums::catalog_name("AnimationNodeType", node.properties.get("NodeType")?["$enum"]["value"].as_i64()?)
        };
        let mut outputs = self.nodes.iter().enumerate().filter(|(_, n)| kind(n) == Some("GraphOutput"));
        let (current, _) = outputs.next()?;
        if outputs.next().is_some() { return None; }
        self.compile_source(current,false)
    }

    fn compile_source(&self, mut current:usize, direct:bool) -> Option<GraphSource> {
        let kind = |node: &GraphNode| {
            node.pins.as_ref()?;
            enums::catalog_name("AnimationNodeType", node.properties.get("NodeType")?["$enum"]["value"].as_i64()?)
        };
        // Registration stores links in target order. Bound the traversal
        // by node count so cycles cannot hang or recurse during loading.
        let mut rate = 1.;
        let mut factors = Vec::new();
        let mut masks = Vec::new();
        let mut root_mask = None;
        for pass in 0..self.nodes.len() {
            let source = if direct && pass == 0 {
                current
            } else {
                if !self.nodes[current].pins.as_ref()?.iter().any(|name| name == "Pose") {
                    return None;
                }
                let first = self.links.partition_point(|l| l.target < current);
                let mut inputs = self.links[first..].iter().take_while(|l| l.target == current)
                    .filter(|l| l.name == "Pose");
                let source = inputs.next()?.source?;
                if inputs.next().is_some() { return None; }
                source
            };
            let node = self.nodes.get(source)?;
            let first = self.links.partition_point(|l| l.target < source);
            let mut speeds = self.links[first..].iter().take_while(|l| l.target == source)
                .filter(|l| l.name == "Speed" && !self.removed_pose(node,l));
            if let Some(wire) = speeds.next() {
                if speeds.next().is_some() || factors.len() >= 32 { return None; }
                factors.push(self.formula(wire)?);
            } else if let Some(speed) = node.attributes.get("Speed") {
                rate *= speed.as_f64()?;
                if !rate.is_finite() { return None; }
            }
            match kind(node)? {
                "MaskNode" => {
                    root_mask = Some(self.add_mask(source,&mut masks,root_mask)?);
                    current = source;
                }
                "SpeedNode" => current = source,
                "ClipNode" => {
                    let id = node.attributes.get("AnimationId")?.as_str().filter(|s| !s.is_empty())?;
                    return Some(GraphSource { id: id.to_owned(), rate, factors, masks, root_mask, blend: None, window: ClipWindow::parse(node)?, offset: Default::default() });
                }
                ty @ ("Blend1DNode" | "Blend2DNode" | "OverNode" | "AddNode" | "SubtractNode" | "OneShotNode" | "SelectNode" | "PrioritySelectNode" | "SequenceNode" | "RandomSequenceNode" | "CompositeNode") => {
                    let priority=ty=="PrioritySelectNode";
                    let random=ty=="RandomSequenceNode";
                    let sequence=ty=="SequenceNode" || random;
                    let mut selector=(ty=="SelectNode" || priority || sequence).then(||Box::new(select::Selector::new(node,priority,sequence)));
                    if random { selector.as_mut()?.randomize(node)?; }
                    let planar = ty == "Blend2DNode";
                    let mut shot = (ty=="OneShotNode").then(||Box::new(shot::Shot::new(node)));
                    let mode = shot.as_ref().and_then(|_| shot::choice(node,"BlendMode","AnimationNodeBlendMode"));
                    let subtract = ty == "SubtractNode" || mode.as_deref()==Some("Subtract");
                    let arithmetic = subtract || ty == "AddNode" || mode.as_deref()==Some("Add");
                    let mut speeds = Vec::new();
                    let root_masks = masks.len();
                    let chain = if ty == "CompositeNode" {
                        Some(self.layer_chain(source,&mut speeds,&mut masks)?)
                    } else if matches!(ty,"AddNode"|"SubtractNode"|"OverNode"|"OneShotNode") {
                        self.layer_chain(source,&mut speeds,&mut masks)
                    } else { None };
                    if chain.is_none() { speeds.clear(); masks.truncate(root_masks); }
                    else { shot = None; }
                    let overlay = chain.is_none() && (arithmetic || ty == "OverNode" || shot.is_some());
                    let axis = if selector.is_some() { "Selection" } else if planar { "X" } else if overlay { "Weight" } else { "Position" };
                    let mut points = Vec::new();
                    let mut pin_drivers = Vec::new();
                    let mut y_driver = None;
                    let mut stops = Vec::new();
                    let mut formula_budget = 256usize.checked_sub(speeds.len())?;
                    let mut driver = None;
                    let ordinary = self.links[first..].iter().take_while(|l| chain.is_none() && l.target == source);
                    let nested = chain.iter().flatten().map(|(link,..)| *link);
                    for (ordinal,link) in ordinary.chain(nested).enumerate() {
                        if let Some(group) = chain.as_ref().and_then(|c| c[ordinal].1.nested.as_ref()) {
                            for (_,id,w) in &group.source.blend.as_ref()?.stops {
                                let mut window = *w;
                                window.selection = group.source.blend.as_ref()?.selects().then_some(ordinal as u16);
                                window.driver = Some(speeds.len().try_into().ok()?);
                                speeds.push(ChildSpeed::new(None, vec![]));
                                stops.push((stops.len() as f64,id.clone(),window));
                            }
                            continue;
                        }
                        if chain.as_ref().is_some_and(|c| c[ordinal].1.sample.is_some()) { continue; }
                        // A removed pose pin can leave its ObjectValue behind.
                        // Expression outputs are value wires, not pose pins.
                        if chain.is_none() && !link.source.is_some_and(|i| i >= self.nodes.len())
                            && !node.pins.as_ref()?.contains(&link.name) {
                            continue;
                        }
                        let index = link.source?;
                        if index >= self.nodes.len() {
                            if chain.is_some() { return None; }
                            // Speed was already compiled into the graph rate above.
                            if link.name == "Speed" { continue; }
                            if let Some(s)=&mut shot {
                                s.wire(&link.name,self.formula(link)?)?;
                                continue;
                            }
                            if planar && link.name == "Y" && y_driver.is_none() {
                                y_driver = Some(self.formula(link)?);
                                continue;
                            }
                            if link.name != axis || driver.is_some() { return None; }
                            driver = Some(self.formula(link)?);
                            continue;
                        }
                        // Fold constant SpeedNode paths once at registration.
                        // Bound the walk even when a graph contains cycles.
                        let mut child = index;
                        let mut mask = chain.as_ref().and_then(|c| c[ordinal].1.mask).or(root_mask);
                        let mut drivers = Vec::new();
                        let (mut speed,parent) = chain.as_ref()
                            .map_or((1.,None),|c| (c[ordinal].2,c[ordinal].3));
                        let mut depth = 0;
                        let (id, mut window) = loop {
                            depth += 1;
                            if depth > self.nodes.len() { return None; }
                            let input = self.nodes.get(child)?;
                            let start = self.links.partition_point(|l| l.target < child);
                            let links = self.links[start..].iter().take_while(move |l| l.target == child)
                                .filter(|l| !self.removed_pose(input,l));
                            let mut values = links.clone().filter(|l| l.name == "Speed");
                            if let Some(wire) = values.next() {
                                if values.next().is_some() || drivers.len() >= 32 { return None; }
                                formula_budget = formula_budget.checked_sub(1)?;
                                drivers.push(self.formula(wire)?);
                            } else {
                                speed *= input.attributes.get("Speed").map_or(Some(1.),Json::as_f64)?;
                                if !speed.is_finite() { return None; }
                            }
                            let mut links = links.filter(|l| l.name != "Speed");
                            match kind(input)? {
                                "MaskNode" => {
                                    if !input.pins.as_ref()?.iter().any(|p| p == "Pose") { return None; }
                                    mask = Some(self.add_mask(child,&mut masks,mask)?);
                                    let mut poses = links.filter(|l| l.name == "Pose");
                                    child = poses.next()?.source?;
                                    if poses.next().is_some() { return None; }
                                }
                                "SpeedNode" => {
                                    let pose = links.next()?;
                                    if pose.name != "Pose" || links.next().is_some()
                                        || !input.pins.as_ref()?.iter().any(|p| p == "Pose") {
                                        return None;
                                    }
                                    child = pose.source?;
                                }
                                "ClipNode" if links.next().is_none() => {
                                    let id = input.attributes.get("AnimationId")?.as_str().filter(|s| !s.is_empty())?;
                                    let mut window = ClipWindow::parse(input)?;
                                    window.mask = mask;
                                    window.driver = parent;
                                    if !drivers.is_empty() {
                                        window.driver = Some(speeds.len().try_into().ok()?);
                                        speeds.push(ChildSpeed::new(parent, drivers));
                                    }
                                    window.speed = speed.abs();
                                    window.reverse ^= speed < 0.;
                                    break (id.to_owned(), window);
                                }
                                _ => return None,
                            }
                        };
                        if let Some(leaves) = &chain {
                            if leaves[ordinal].1.gesture.is_some() {
                                window.mode = PlayMode::Hold;
                                window.shot = Some(ordinal.try_into().ok()?);
                            }
                            stops.push((ordinal as f64,id,window));
                            continue;
                        }
                        let pin_wires = || {
                            let target = self.nodes.len()+self.outputs.len()+first+ordinal;
                            let start = self.links.partition_point(|l| l.target<target);
                            self.links[start..].iter().take_while(move |l| l.target==target)
                        };
                        let x = if let Some(s)=&mut selector {
                            let index=s.add(link)?;
                            if priority || sequence {
                                s.condition(self,node,link,pin_wires())?;
                            }
                            window.selection=Some(index);
                            f64::from(index)
                        } else if overlay {
                            match (ty,link.name.as_str()) {
                                ("OverNode" | "AddNode" | "OneShotNode","Base") | ("SubtractNode","A") => 0.,
                                ("OneShotNode","OneShot") => 1.,
                                ("OverNode","Over") | ("AddNode","Additive") | ("SubtractNode","B") => 1.,
                                _ => return None,
                            }
                        } else {
                            let mut point = [0.;2];
                            let mut wired = [false;2];
                            for wire in pin_wires() {
                                let dim = if wire.name == axis { 0 }
                                    else if planar && wire.name == "Y" { 1 }
                                    else { return None };
                                if wired[dim] { return None; }
                                wired[dim] = true;
                                formula_budget = formula_budget.checked_sub(1)?;
                                pin_drivers.push(PinDriver {
                                    pin: stops.len(), axis: dim,
                                    fallback: link.attributes.get(&wire.name).map_or(Some(0.),Json::as_f64)?,
                                    formula: self.formula(wire)?,
                                });
                            }
                            if !wired[0] { point[0] = link.attributes.get(axis)?.as_f64()?; }
                            if planar && !wired[1] { point[1] = link.attributes.get("Y")?.as_f64()?; }
                            points.push(point);
                            point[0]
                        };
                        stops.push((x, id, window));
                    }
                    let polar = planar && node.attributes.get("InputMode").is_some_and(|v|
                            v.as_str() == Some("Polar") || v.as_i64() == Some(1)
                            || v["$enum"]["value"].as_i64() == Some(1));
                    let moving = if pin_drivers.is_empty() { None } else {
                        if planar && points.len()>256 { return None; }
                        let mut pins = MovingPins {
                            drivers: pin_drivers, points: std::mem::take(&mut points),
                            order: Vec::new(), polar: planar.then_some(polar), plane: None,
                        };
                        pins.refresh(None,true);
                        Some(Box::new(std::cell::RefCell::new(pins)))
                    };
                    let second = if planar {
                        Some(Box::new(SecondAxis {
                            plane: if moving.is_some() { None } else { Some(plane::Plane::new(points, polar)?) },
                            position: node.attributes.get("Y").map_or(Some(0.),Json::as_f64)?,
                            driver: y_driver,
                        }))
                    } else {
                        if moving.is_none() {
                            stops.sort_by(|a,b| a.0.total_cmp(&b.0));
                            if stops.windows(2).any(|w| w[0].0 == w[1].0) { return None; }
                        }
                        None
                    };
                    let id = stops.first()?.1.clone();
                    if overlay && stops.len() != 2 { return None; }
                    if shot.is_some() {
                        stops[1].2.mode = PlayMode::Hold;
                        stops[1].2.shot = Some(1);
                    }
                    // Keep the public clock in unscaled first-clip seconds.
                    let window = ClipWindow { speed: 1., driver: None, ..stops[0].2 };
                    let position = if selector.is_some() { 0. } else {
                        node.attributes.get(axis).map_or(Some(if overlay { 1. } else { 0. }),Json::as_f64)?
                    };
                    let layers = chain.map(|leaves| leaves.into_iter()
                        .map(|(_,layer,..)| layer).collect::<Box<[_]>>());
                    let independent = layers.is_some() || selector.is_some() || overlay || node.attributes.get("PhaseSync").is_some_and(|v| {
                        v.as_str() == Some("Unsynced") || v.as_i64() == Some(1)
                            || v["$enum"]["value"].as_i64() == Some(1)
                    });
                    let blend = Some(Box::new(Blend { layers, moving, stops, position, driver, independent, speeds, reverse_start: Default::default(), advanced: Default::default(), second, overlay, arithmetic, subtract, shot, selector }));
                    return Some(GraphSource { id, rate, factors, masks, root_mask, blend, window, offset: Default::default() });
                }
                _ => return None,
            }
        }
        None
    }
}

#[derive(serde::Serialize)]
pub(super) struct GraphNode {
    pub name: String,
    pub properties: serde_json::Map<String, Json>,
    pub attributes: serde_json::Map<String, Json>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rig: Option<Box<Json>>,
    // Value nodes and skeletons have no ordered pose inputs.
    pub pins: Option<Vec<String>>,
}

fn checked_value(lua: &Lua, world: &WorldRef, key: &mlua::LuaString, mut value: Value) -> mlua::Result<Value> {
    if matches!(value, Value::Number(n) if !n.is_finite()) {
        super::super::source_helpers::engine_warning(
            lua,
            world,
            &format!(
                "Non-finite animation parameter '{}' was set to 0",
                key.to_string_lossy()
            ),
        )?;
        value = Value::Number(0.);
    }
    // Attribute-like values only. Never keep closures, threads or track
    // handles in a table owned by the playback store.
    match &value {
        Value::Nil
        | Value::Boolean(_)
        | Value::Number(_)
        | Value::Integer(_)
        | Value::String(_)
        | Value::Vector(_) => {}
        Value::UserData(_)
            if matches!(
                world::luau_typeof(lua, &value).as_str(),
                "Vector2" | "Color3" | "CFrame" | "EnumItem"
            ) => {}
        _ => return Err(err("Unsupported animation parameter type")),
    }
    Ok(value)
}

pub(super) fn install(ctx: &WorldRef) {
    use crate::rust_host::arg_cast::check_string;
    world::register_method(ctx, "AnimationPlayer", "GetParameter", |lua, ctx, id, args| {
        let name = check_string(lua, &args, 0, "GetParameter")?;
        if let Some(value) = animation_player::image_parameter(lua, ctx, id, &name, None)? {
            return Ok(MultiValue::from_vec(vec![value]));
        }
        let params = lua.app_data_ref::<Store>().and_then(|s| s.player_parameters.get(id).cloned());
        let value = match params {
            Some(table) => table.raw_get(name)?,
            None => Value::Nil,
        };
        Ok(MultiValue::from_vec(vec![value]))
    });
    world::register_method(ctx, "AnimationPlayer", "SetParameter", |lua, ctx, id, args| {
        let name = check_string(lua, &args, 0, "SetParameter")?;
        let value = checked_value(lua, ctx, &name, args.get(1).cloned().unwrap_or(Value::Nil))?;
        if !ctx.borrow().nodes.is_live(id) { return Ok(MultiValue::new()); }
        if animation_player::image_parameter(lua, ctx, id, &name, Some(&value))?.is_some() {
            return Ok(MultiValue::new());
        }
        let params = ensure_store(lua).player_parameters.get(id).cloned();
        match params {
            Some(table) => {
                let clear = value.is_nil();
                table.raw_set(name, value)?;
                if clear && table.is_empty() { ensure_store(lua).player_parameters.remove(id); }
            }
            None if !value.is_nil() => {
                let table = lua.create_table()?;
                table.raw_set(name, value)?;
                ensure_store(lua).player_parameters.insert(id.to_owned(), table);
            }
            None => {}
        }
        Ok(MultiValue::new())
    });
}

pub(super) fn add_methods<M: UserDataMethods<TrackHandle>>(m: &mut M) {
    m.add_method("GetParameter", |_, track, key: mlua::LuaString| {
        let parameters = track.state.borrow().parameters.clone();
        match parameters {
            Some(t) => t.raw_get::<Value>(key),
            None => Ok(Value::Nil),
        }
    });
    m.add_method(
        "SetParameter",
        |lua, track, (key, value): (mlua::LuaString, Value)| {
            let world = track.state.borrow().world.clone();
            let value = checked_value(lua, &world, &key, value)?;
            let existing = track.state.borrow().parameters.clone();
            let params = match existing {
                Some(t) => t,
                None if value.is_nil() => return Ok(()),
                None => {
                    let table = Rc::new(lua.create_table()?);
                    track.state.borrow_mut().parameters = Some(table.clone());
                    table
                }
            };
            params.raw_set(key, value)
        },
    );
    m.add_method("GetParameterDefaults", |lua, track, ()| {
        let track = track.state.borrow();
        let graph = lua
            .app_data_ref::<Store>()
            .and_then(|s| s.local_graphs.get(&track.reference).cloned());
        let Some(graph) = graph else {
            return lua.create_table();
        };
        let world = track.world.clone();
        drop(track);
        let out = lua.create_table_with_capacity(0, graph.defaults.len())?;
        for (name, value) in &graph.defaults {
            out.raw_set(name.as_str(), world::value_from_json(lua, &world, value)?)?;
        }
        Ok(out)
    });
}
