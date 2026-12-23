use super::*;
use std::collections::VecDeque;

pub(super) struct Ends {
    ids: [String; 2],
    a: Pose,
    b: Pose,
}
impl Ends {
    pub(super) fn read(p: &Props) -> Option<Self> {
        let ids = [p.reference("Attachment0")?, p.reference("Attachment1")?];
        if !ids
            .iter()
            .all(|id| world::is_a(p.ctx, id, "Attachment") && p.under_workspace(id))
        {
            return None;
        }
        Some(Self {
            a: Pose::world(p.ctx, &ids[0])?,
            b: Pose::world(p.ctx, &ids[1])?,
            ids,
        })
    }
}
fn ribbon(p: &Props, kind: &str, bytes: Vec<u8>, budget: &mut Budget) {
    let count = bytes.len() / RIBBON_STRIDE;
    if count < 2 {
        return;
    }
    if count > MAX_RIBBONS - budget.edges {
        budget.omitted += 1;
        return;
    }
    let mut item = common(p, kind, count, &bytes);
    item["faceCamera"] = json!(p.b("FaceCamera", false));
    budget.edges += count;
    budget.push(item);
}
fn edge(bytes: &mut Vec<u8>, center: V, half: V, u: f32, color: [u8; 4]) {
    if valid(center) && valid(half) && u.is_finite() {
        floats(bytes, center.into_iter().chain(half).chain([u]));
        bytes.extend(color);
    }
}
pub(super) struct Beam {
    phase: f64,
    last: f64,
}
impl Beam {
    pub(super) fn new(last: f64, phase: f64) -> Self {
        Self { phase, last }
    }
    pub(super) fn draw(&mut self, p: &Props, now: f64, ends: &Ends, budget: &mut Budget) {
        let (a, b) = (ends.a, ends.b);
        let p0 = a.origin;
        let p3 = b.origin;
        let p1 = add(p0, mul(a.axes[0], p.n("CurveSize0", 0.)));
        let p2 = sub(p3, mul(b.axes[0], p.n("CurveSize1", 0.)));
        if !valid(p1) || !valid(p2) {
            return;
        }
        let segments = p.n("Segments", 10.).clamp(1., 100.) as usize;
        if segments + 1 > MAX_RIBBONS - budget.edges {
            budget.omitted += 1;
            return;
        }
        let [w0, w1] = ["Width0", "Width1"].map(|key| p.n(key, 1.).clamp(0., 1e5));
        let mode = p.en("TextureMode", 0);
        let repeat = p.n("TextureLength", 1.).clamp(1e-5, 1e6);
        self.phase = if p.texture().1 {
            (self.phase - (now - self.last) * p.n("TextureSpeed", 1.) as f64).rem_euclid(1.)
        } else {
            0.
        };
        self.last = now;
        let palette = Palette::new(p);
        let mut bytes = Vec::with_capacity((segments + 1) * RIBBON_STRIDE);
        let mut prev = p0;
        let mut dist = 0.;
        for i in 0..=segments {
            let t = i as f32 / segments as f32;
            let q = mix(p1, p2, t);
            let center = mix(mix(mix(p0, p1, t), q, t), mix(q, mix(p2, p3, t), t), t);
            dist += len(sub(center, prev));
            prev = center;
            let width = w0 + (w1 - w0) * t;
            let axis = unit(mix(a.axes[1], b.axes[1], t), a.axes[1]);
            let u = self.phase as f32 + if mode == 0 { t * repeat } else { dist / repeat };
            edge(
                &mut bytes,
                center,
                mul(axis, width * 0.5),
                u,
                palette.rgba(t, 0),
            );
        }
        if dist > 1e-7 {
            ribbon(p, "beam", bytes, budget)
        }
    }
}

#[derive(Clone, Copy)]
struct Sample {
    a: V,
    b: V,
    born: f64,
    distance: f64,
}
impl Sample {
    fn center(&self) -> V {
        mix(self.a, self.b, 0.5)
    }
    fn travel(&self, other: &Self) -> f32 {
        len(sub(self.a, other.a)).max(len(sub(self.b, other.b)))
    }
}
#[derive(Default)]
pub(super) struct Trail {
    ends: Option<[String; 2]>,
    samples: VecDeque<Sample>,
    total: f64,
    enabled: bool,
}
impl Trail {
    pub(super) fn draw(&mut self, p: &Props, now: f64, ends: Ends, budget: &mut Budget) -> bool {
        let life = p.n("Lifetime", 2.).clamp(0., 60.) as f64;
        let enabled = p.b("Enabled", true);
        if life <= 0. {
            return false;
        }
        if self.ends.as_ref() != Some(&ends.ids) || enabled && !self.enabled {
            self.samples.clear();
            self.total = 0.;
            self.ends = Some(ends.ids);
        }
        self.enabled = enabled;
        while self.samples.front().is_some_and(|s| now - s.born >= life) {
            self.samples.pop_front();
        }
        if enabled {
            let mut point = Sample {
                a: ends.a.origin,
                b: ends.b.origin,
                born: now,
                distance: self.total,
            };
            if let Some(prev) = self.samples.back().copied() {
                let moved = prev.travel(&point);
                let threshold = p.n("MinLength", 0.1).max(1e-6);
                let n = self.samples.len();
                if moved < 1e-6 {
                    // Keep an anchor for a new stroke, but do not append
                    // duplicate points for repeated polls of a still trail.
                    self.samples.back_mut().unwrap().born = now;
                } else if n == 1 && moved < threshold {
                    self.samples.back_mut().unwrap().born = now;
                } else {
                    if n > 1 && self.samples[n - 2].travel(&prev) < threshold {
                        self.samples.pop_back();
                    }
                    let base = self.samples.back().unwrap();
                    self.total = base.distance + base.travel(&point) as f64;
                    point.distance = self.total;
                    if self.samples.len() >= 128 {
                        self.samples.pop_front();
                    }
                    self.samples.push_back(point);
                }
            } else {
                self.samples.push_back(point)
            }
        }
        let max = p.n("MaxLength", 0.) as f64;
        if max > 0. {
            let cutoff = self.total - max;
            while self.samples.get(1).is_some_and(|s| s.distance <= cutoff) {
                self.samples.pop_front();
            }
            if self.samples.len() > 1 && self.samples[0].distance < cutoff {
                let (a, b) = (self.samples[0], self.samples[1]);
                let t = (cutoff - a.distance) / (b.distance - a.distance);
                self.samples[0] = Sample {
                    a: mix(a.a, b.a, t as f32),
                    b: mix(a.b, b.b, t as f32),
                    born: a.born + (b.born - a.born) * t,
                    distance: cutoff,
                };
            }
        }
        if self.samples.len() < 2 {
            return enabled || !self.samples.is_empty();
        }
        let width = Curve::read(p, "WidthScale");
        let palette = Palette::new(p);
        let repeat = p.n("TextureLength", 1.).clamp(1e-5, 1e6) as f64;
        let mode = p.en("TextureMode", 0);
        let length = (self.total - self.samples[0].distance).max(1e-7);
        let mut bytes = Vec::with_capacity(self.samples.len() * RIBBON_STRIDE);
        for sample in &self.samples {
            let age = ((now - sample.born) / life).clamp(0., 1.) as f32;
            let u = match mode {
                1 => (self.total - sample.distance) / repeat,
                2 => sample.distance / repeat - (self.total / repeat).floor(),
                _ => repeat * (self.total - sample.distance) / length,
            };
            let half = mul(
                sub(sample.b, sample.a),
                width.at(age, 0, 1.).clamp(0., 1.) * 0.5,
            );
            edge(
                &mut bytes,
                sample.center(),
                half,
                u as f32,
                palette.rgba(age, 0),
            );
        }
        ribbon(p, "trail", bytes, budget);
        true
    }
}
