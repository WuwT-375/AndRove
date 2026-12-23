use super::*;
use std::f32::consts::{LN_2, TAU};
pub(super) const PER_EMITTER: usize = 256;
const MAX_AGE: f32 = 30.;
pub(super) struct Space {
    parent: String,
    pose: Pose,
    size: V,
    gui: bool,
    point: bool,
    angle: f32,
    scale: f32,
}
impl Space {
    pub(super) fn read(p: &Props, gui: bool, node: Option<&Json>) -> Option<Self> {
        let parent = p.parent()?;
        if gui {
            let ([x, y, w, h, deg], scale) = if let Some(node) = node {
                let b = node["box"].as_array()?;
                if b.len() != 5 {
                    return None;
                }
                (
                    std::array::from_fn(|i| num(&b[i]).unwrap_or(0.)),
                    num(&node["uiScale"]).unwrap_or(1.),
                )
            } else {
                let (bounds, scale) =
                    crate::rust_host::gui::layout_bounds_scaled(p.ctx, &parent).ok()?;
                (bounds.map(|n| n as f32), scale as f32)
            };
            let angle = deg.to_radians();
            let (s, c) = angle.sin_cos();
            let pose = Pose {
                origin: [x + w / 2., y + h / 2., 0.],
                axes: [[c, s, 0.], [-s, c, 0.], [0., 0., 1.]],
            };
            let scale = scale.clamp(0., 1024.);
            return Some(Self {
                parent,
                pose,
                size: [w, h, 0.],
                gui: true,
                point: p.en("EmissionMode", 1) == 0,
                angle,
                scale,
            });
        }
        if !p.under_workspace(&parent) {
            return None;
        }
        let point = world::is_a(p.ctx, &parent, "Attachment");
        if !point && !world::is_a(p.ctx, &parent, "BasePart") {
            return None;
        }
        let pose = Pose::world(p.ctx, &parent)?;
        let size = if point {
            [0.; 3]
        } else {
            Props {
                ctx: p.ctx,
                id: &parent,
            }
            .v("Size", 3)
        };
        Some(Self {
            parent,
            pose,
            size,
            gui: false,
            point,
            angle: 0.,
            scale: 1.,
        })
    }
}
struct Rng(u32);
impl Rng {
    fn next(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        (x >> 8) as f32 / 16777216.
    }
    fn signed(&mut self) -> f32 {
        self.next() * 2. - 1.
    }
    fn range(&mut self, [min, max]: [f32; 2]) -> f32 {
        min + (max - min) * self.next()
    }
}
fn range(p: &Props, key: &str, default: [f32; 2]) -> [f32; 2] {
    let v = p.get(key);
    let v = &v["$number_range"];
    [
        num(&v[0]).unwrap_or(default[0]),
        num(&v[1]).unwrap_or(default[1]),
    ]
}
struct Particle {
    pos: V,
    velocity: V,
    elapsed: f32,
    life: f32,
    angle: f32,
    spin: f32,
    flip: f32,
    seed: u32,
}
pub(super) struct Emitter {
    points: Vec<Particle>,
    last: f64,
    carry: f64,
    rng: Rng,
    pose: Option<Pose>,
    angle: f32,
    pub(super) frozen: bool,
}
struct Motion {
    accel: V,
    drag: f32,
    wind: V,
}
impl Motion {
    fn read(p: &Props, space: &Space) -> Self {
        let accel = if space.gui {
            mul(p.v("Acceleration", 2), space.scale)
        } else {
            p.v("Acceleration", 3)
        };
        let wind = if !space.gui && p.b("WindAffectsDrag", false) {
            let w = p.ctx.borrow();
            w.services
                .get("Workspace")
                .map(|id| Props { ctx: p.ctx, id }.v("GlobalWind", 3))
                .unwrap_or_default()
        } else {
            [0.; 3]
        };
        Self {
            accel,
            drag: p.n("Drag", 0.).clamp(-100., 100.) * LN_2,
            wind,
        }
    }
}

impl Particle {
    fn advance(&mut self, m: &Motion, dt: f32) -> bool {
        self.elapsed += dt;
        if self.elapsed >= self.life {
            return false;
        }
        if dt > 0. {
            self.angle = (self.angle + self.spin * dt) % TAU;
            // Analytic drag + acceleration: low draw cadence and jitter
            // must not change the trajectory of a burst.
            let (factor, distance, accel) = if (m.drag * dt).abs() < 0.0001 {
                (
                    1. - m.drag * dt,
                    dt * (1. - 0.5 * m.drag * dt),
                    0.5 * dt * dt,
                )
            } else {
                let exponent = (-m.drag * dt).min(32.);
                let distance = -exponent.exp_m1() / m.drag;
                (1. - m.drag * distance, distance, (dt - distance) / m.drag)
            };
            let relative = sub(self.velocity, m.wind);
            let change = add(
                add(mul(relative, distance), mul(m.wind, dt)),
                mul(m.accel, accel),
            );
            self.pos = add(self.pos, change);
            self.velocity = add(add(mul(relative, factor), m.wind), mul(m.accel, distance));
        }
        valid(self.pos) && valid(self.velocity) && self.angle.is_finite()
    }
}

struct Launch {
    life: [f32; 2],
    speed: [f32; 2],
    spin: [f32; 2],
    rotation: [f32; 2],
    flip: [f32; 2],
    spread: [f32; 2],
    offset: V,
    area: V,
    inherit: V,
    angle: f32,
    normal: u8,
    shape: u8,
    surface: bool,
    direction: u8,
    partial: f32,
}
impl Launch {
    fn read(p: &Props, space: &Space) -> Self {
        let gui = space.gui;
        let spread = if gui {
            [p.n("SpreadAngle", 0.), 0.]
        } else {
            let v = p.v("SpreadAngle", 2);
            [v[0], v[1]]
        };
        let mut inherit = [0.; 3];
        if !gui {
            let factor = p.n("VelocityInheritance", 0.);
            if factor != 0. {
                let mut id = Some(space.parent.clone());
                for _ in 0..64 {
                    let Some(s) = id.take() else { break };
                    let props = Props { ctx: p.ctx, id: &s };
                    if world::is_a(p.ctx, &s, "BasePart") {
                        let v = props.v("AssemblyLinearVelocity", 3);
                        let v = if v == [0.; 3] {
                            props.v("Velocity", 3)
                        } else {
                            v
                        };
                        inherit = mul(v, factor);
                        break;
                    }
                    id = props.parent();
                }
            }
        }

        Self {
            life: range(p, "Lifetime", [5., 10.]),
            speed: range(p, "Speed", [if gui { 64. } else { 5. }; 2]),
            spin: range(p, "RotSpeed", [0.; 2]),
            rotation: range(p, "Rotation", [0.; 2]),
            flip: range(p, "FlipbookFramerate", [1.; 2]),
            spread: spread.map(|n| n.clamp(0., 360.).to_radians() * 0.5),
            angle: if gui {
                p.n("EmissionAngle", 0.).to_radians()
            } else {
                0.
            },
            offset: if gui {
                p.v("EmissionOffset", 2)
            } else {
                [0.; 3]
            },
            area: if gui {
                p.v("EmissionSpread", 2)
            } else {
                [0.; 3]
            },
            inherit,
            normal: if gui {
                1
            } else {
                p.en("EmissionDirection", 1).min(5)
            },
            shape: if gui { 0 } else { p.en("Shape", 0) },
            surface: !gui && p.en("ShapeStyle", 0) == 1,
            direction: if gui { 0 } else { p.en("ShapeInOut", 0) },
            partial: if gui {
                1.
            } else {
                p.n("ShapePartial", 1.).clamp(0., 1.)
            },
        }
    }
    fn origin_dir(&self, rng: &mut Rng, s: &Space) -> (V, V) {
        if s.gui {
            let (x, y) = if s.point {
                let (a, b) = (rng.next() * TAU).sin_cos();
                let r = rng.next().sqrt();
                (a * r, b * r)
            } else {
                (rng.signed(), rng.signed())
            };
            let base = if s.point { 0. } else { 1. };
            let at = |i: usize, x: f32| {
                s.size[i] * (self.offset[i] + 0.5 * x * (base + self.area[i]).max(0.))
            };
            let (sn, cs) = (self.angle + rng.signed() * self.spread[0]).sin_cos();
            return ([at(0, x), at(1, y), 0.], [sn, -cs, 0.]);
        }
        let normal = self.normal as usize;
        let axis = normal % 3;
        let sign = if normal < 3 { 1. } else { -1. };
        let (i, j) = ((axis + 1) % 3, (axis + 2) % 3);
        let mut origin = [0.; 3];
        let mut dir = [0.; 3];
        dir[axis] = sign;
        if !s.point {
            if self.shape == 0 {
                origin = std::array::from_fn(|_| rng.signed());
                if self.surface {
                    let face = (rng.next() * 6.) as usize;
                    origin[face % 3] = if face < 3 { 1. } else { -1. };
                }
            } else {
                let (sn, cs) = (TAU * rng.next() * self.partial).sin_cos();
                let altitude = if self.shape == 1 { rng.signed() } else { 0. };
                let width = (1. - altitude * altitude).sqrt();
                dir[axis] = altitude;
                dir[i] = width * cs;
                dir[j] = width * sn;
                let radius = if self.surface {
                    1.
                } else if self.shape == 1 {
                    rng.next().cbrt()
                } else {
                    rng.next().sqrt()
                };
                origin = mul(dir, radius);
                if self.shape == 2 {
                    origin[axis] = rng.signed();
                }
                if self.direction == 1 || self.direction == 2 && rng.next() < 0.5 {
                    dir = mul(dir, -1.);
                }
            }
            origin = std::array::from_fn(|i| origin[i] * s.size[i] * 0.5);
        }
        for (k, angle) in [(j, self.spread[0]), (i, self.spread[1])] {
            if angle == 0. {
                continue;
            }
            let (sn, cs) = (angle * rng.signed()).sin_cos();
            (dir[k], dir[axis]) = (dir[k] * cs + dir[axis] * sn, dir[axis] * cs - dir[k] * sn);
        }
        (origin, dir)
    }
    fn make(&self, rng: &mut Rng, s: &Space) -> Particle {
        let (at, dir) = self.origin_dir(rng, s);
        let life = rng.range(self.life).clamp(0., MAX_AGE);
        let velocity = add(
            mul(s.pose.rotate(dir), rng.range(self.speed) * s.scale),
            self.inherit,
        );
        Particle {
            pos: s.pose.point(at),
            velocity,
            elapsed: 0.,
            life,
            angle: rng.range(self.rotation).to_radians() + s.angle,
            spin: rng.range(self.spin).to_radians(),
            flip: rng.range(self.flip).clamp(0., 30.),
            seed: rng.0,
        }
    }
}

impl Emitter {
    pub(super) fn new(id: &str, last: f64) -> Self {
        let seed = id.bytes().fold(2166136261u32, |a, b| {
            (a ^ u32::from(b)).wrapping_mul(16777619)
        });
        Self {
            points: Vec::new(),
            last,
            carry: 0.,
            rng: Rng(seed.max(1)),
            pose: None,
            angle: 0.,
            frozen: false,
        }
    }
    pub(super) fn empty(&self) -> bool {
        self.points.is_empty()
    }
    pub(super) fn update(&mut self, p: &Props, now: f64, s: &Space, burst: usize) {
        let scale = p.n("TimeScale", 1.).clamp(0., 1.) as f64;
        self.frozen = scale == 0.;
        let dt = ((now - self.last).max(0.) * scale).min(MAX_AGE as f64 + 1.);
        self.last = now;
        let locked = p.b(
            if s.gui {
                "LockedToParent"
            } else {
                "LockedToPart"
            },
            false,
        );
        let motion = Motion::read(p, s);
        let previous = self.pose.replace(s.pose);
        let old_angle = std::mem::replace(&mut self.angle, s.angle);
        let moved = previous.filter(|old| locked && *old != s.pose);
        if dt > 0. || moved.is_some() {
            self.points.retain_mut(|x| {
                if let Some(old) = moved {
                    x.pos = s.pose.point(old.local(sub(x.pos, old.origin)));
                    x.velocity = s.pose.rotate(old.local(x.velocity));
                    x.angle += s.angle - old_angle;
                }
                x.advance(&motion, dt as f32)
            });
        }
        let rate = if p.b("Enabled", true) {
            p.n("Rate", 20.).clamp(0., 4096.) as f64
        } else {
            0.
        };
        let total = self.carry + dt * rate;
        let auto = (total + 1e-8).floor() as usize;
        self.carry = (total - auto as f64).max(0.);
        let remaining = PER_EMITTER.saturating_sub(self.points.len());
        let manual = burst.min(remaining);
        let automatic = auto.min(remaining - manual);
        if manual + automatic > 0 {
            let launch = Launch::read(p, s);
            for k in (0..automatic).rev() {
                let age = (self.carry + k as f64) / rate;
                let mut particle = launch.make(&mut self.rng, s);
                if let Some(old) = previous.filter(|_| !locked && dt > 0.) {
                    particle.pos = add(
                        particle.pos,
                        mul(sub(old.origin, s.pose.origin), (age / dt) as f32),
                    );
                }
                if particle.advance(&motion, age as f32) {
                    self.points.push(particle)
                }
            }
            for _ in 0..manual {
                let mut particle = launch.make(&mut self.rng, s);
                if particle.advance(&motion, 0.) {
                    self.points.push(particle)
                }
            }
        }
        if self.points.is_empty() && self.points.capacity() > 32 {
            self.points = Vec::new();
        }
    }

    pub(super) fn draw(&self, p: &Props, s: &Space, budget: &mut Budget) {
        if self.points.is_empty() {
            return;
        }
        let n = self
            .points
            .len()
            .min(MAX_PARTICLES.saturating_sub(budget.particles));
        if n < self.points.len() {
            budget.omitted += 1
        }
        if n == 0 {
            return;
        }
        let palette = Palette::new(p);
        let size = Curve::read(p, "Size");
        let squash = Curve::read(p, "Squash");
        let mut bytes = Vec::with_capacity(n * PARTICLE_STRIDE);
        let flip = Flipbook::read(p);
        for x in self.points.iter().rev().take(n).rev() {
            let t = x.elapsed / x.life;
            // 2D Size is center-to-edge in offsets; 3D Size spans the square in studs.
            let diameter = (s.scale
                * if s.gui { 2. } else { 1. }
                * size.at(t, x.seed, if s.gui { 32. } else { 1. }))
            .clamp(0., 16384.);
            let ratio = squash
                .at(t, x.seed.rotate_left(11), 0.)
                .clamp(-8., 8.)
                .exp2();
            let rgba = palette.rgba(t, x.seed.rotate_left(23));
            if diameter <= 0. || rgba[3] == 0 {
                continue;
            }
            floats(
                &mut bytes,
                x.pos.into_iter().chain(x.velocity).chain([
                    diameter / ratio,
                    diameter * ratio,
                    x.angle,
                ]),
            );
            bytes.extend(rgba);
            bytes.extend(flip.frames(x, t));
        }
        let count = bytes.len() / PARTICLE_STRIDE;
        if count == 0 {
            return;
        }
        let mut item = common(p, if s.gui { "gui" } else { "particles" }, count, &bytes);
        if flip.total > 1 {
            item["grid"] = json!([flip.cols, flip.rows]);
        }
        if s.gui {
            item["parent"] = json!(s.parent);
            item["z"] = json!(p.n("ZIndex", 1.) as i32);
        } else {
            item["orientation"] = json!(p.en("Orientation", 0));
        }
        budget.particles += count;
        budget.push(item);
    }
}
struct Flipbook {
    cols: usize,
    rows: usize,
    total: usize,
    mode: u8,
    random: bool,
    blend: bool,
}
impl Flipbook {
    fn read(p: &Props) -> Self {
        let (cols, rows) = match p.en("FlipbookLayout", 0) {
            mode @ 1..=3 => (1 << mode, 1 << mode),
            4 => (
                p.n("FlipbookSizeX", 1.).clamp(1., 16.) as usize,
                p.n("FlipbookSizeY", 1.).clamp(1., 16.) as usize,
            ),
            _ => (1, 1),
        };
        Self {
            cols,
            rows,
            total: cols * rows,
            mode: p.en("FlipbookMode", 0),
            random: p.b("FlipbookStartRandom", false),
            blend: p.b("FlipbookBlendFrames", true),
        }
    }
    fn frames(&self, x: &Particle, t: f32) -> [u8; 4] {
        if self.total <= 1 {
            return [0; 4];
        }
        let start = if self.random {
            x.seed as usize % self.total
        } else {
            0
        };
        let step = if self.mode == 1 {
            t * self.total as f32
        } else {
            x.elapsed * x.flip
        };
        let at = |i: usize| match self.mode {
            1 => i.min(self.total - 1),
            2 => {
                let cycle = 2 * (self.total - 1);
                let index = (i + start) % cycle;
                index.min(cycle - index)
            }
            3 => {
                let mut r = Rng((x.seed ^ (i as u32).wrapping_mul(2654435761)).max(1));
                (r.next() * self.total as f32) as usize
            }
            _ => (i + start) % self.total,
        } as u8;
        let i = step.floor() as usize;
        [
            at(i),
            at(i + 1),
            if self.blend {
                (step.fract() * 255.).round() as u8
            } else {
                0
            },
            0,
        ]
    }
}
