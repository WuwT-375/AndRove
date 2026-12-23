//! Mono feedback delay network. The four paths use different delays and
//! orthogonal mixing so diffusion changes cannot cause runaway feedback.
use super::*;

const CONTROLS: &[(&str, f64, f64, f64)] = &[
    ("DecayRatio", 0.5, 0.1, 1.),
    ("DecayTime", 1.5, 0.1, 20.),
    ("Density", 1., 0.1, 1.),
    ("Diffusion", 1., 0.1, 1.),
    ("DryLevel", 0., -80., 20.),
    ("EarlyDelayTime", 0.02, 0., 0.3),
    ("HighCutFrequency", 20000., 20., 20000.),
    ("LateDelayTime", 0.04, 0., 0.1),
    ("LowShelfFrequency", 250., 20., 20000.),
    ("LowShelfGain", 0., -36., 12.),
    ("ReferenceFrequency", 5000., 20., 20000.),
    ("WetLevel", -6., -80., 20.),
];

pub(super) fn install(ctx: &WorldRef) {
    for &(key, ..) in CONTROLS {
        world::register_keyed_setter(ctx, key, setter);
    }
}

fn setter(lua: &Lua, ctx: &WorldRef, id: &str, key: &str, value: Value) -> mlua::Result<bool> {
    if ctx.borrow().nodes.class_name(id) != Some("AudioReverb") {
        return Ok(false);
    }
    let Some(&(_, _, min, max)) = CONTROLS.iter().find(|c| c.0 == key) else {
        return Ok(false);
    };
    world::set_property(
        lua,
        ctx,
        id,
        key,
        json!(number_value(&value)?.clamp(min, max)),
    )?;
    Ok(true)
}

#[derive(PartialEq)]
pub(super) struct Settings {
    early: usize,
    late: usize,
    dry: f64,
    wet: f64,
    cut: f64,
    shelf: f64,
    boost: f64,
    reference: f64,
    rotation: (f64, f64),
    lengths: [usize; 4],
    bass: [f64; 4],
    treble: [f64; 4],
}

impl Settings {
    pub(super) fn read(ctx: &WorldRef, id: &str) -> Self {
        let read = |name: &str| {
            let &(_, default, min, max) = CONTROLS.iter().find(|c| c.0 == name).unwrap();
            num(ctx, id, name, default).clamp(min, max)
        };
        let amp = |key| 10f64.powf(read(key) / 20.);
        let pole = |key| 1. - (-std::f64::consts::TAU * read(key) / RATE).exp();
        let early = (read("EarlyDelayTime") * RATE).round() as usize;
        let late = early + (read("LateDelayTime") * RATE).round() as usize;
        let density = read("Density");
        let lengths =
            [1499., 1789., 2081., 2399.].map(|n| (n * (1. - 0.55 * density)).round() as usize | 1);
        let decay = |seconds: f64| lengths.map(|n| 0.001_f64.powf(n as f64 / (seconds * RATE)));
        let time = read("DecayTime");
        Self {
            early,
            late,
            lengths,
            dry: amp("DryLevel"),
            wet: amp("WetLevel"),
            cut: pole("HighCutFrequency"),
            shelf: pole("LowShelfFrequency"),
            boost: amp("LowShelfGain") - 1.,
            reference: pole("ReferenceFrequency"),
            rotation: (read("Diffusion") * std::f64::consts::FRAC_PI_4).sin_cos(),
            bass: decay(time),
            treble: decay(time * read("DecayRatio")),
        }
    }

    pub(super) fn warmup(&self) -> usize {
        self.late + 4800
    }
}

#[derive(Default)]
struct Line {
    data: Vec<f32>,
    head: usize,
}

impl Line {
    fn reserve(&mut self, n: usize) -> mlua::Result<()> {
        if n > self.data.len() {
            audio_samples::grow_delay(&mut self.data, n)?;
            self.data.rotate_left(self.head);
            self.head = self.data.len();
            self.data.resize(n, 0.);
        }
        Ok(())
    }
    fn read(&self, n: usize) -> f64 {
        let index = if self.head >= n {
            self.head - n
        } else {
            self.head + self.data.len() - n
        };
        self.data[index] as f64
    }
    fn push(&mut self, v: f64) {
        self.data[self.head] = v as f32;
        self.head += 1;
        if self.head == self.data.len() {
            self.head = 0;
        }
    }
}
impl Drop for Line {
    fn drop(&mut self) {
        audio_samples::release_delay(self.data.capacity());
    }
}

#[derive(Default)]
pub(super) struct Room {
    input: Line,
    lines: [Line; 4],
    low: [f64; 4],
    cut: f64,
    shelf: f64,
}

impl Room {
    pub(super) fn storage_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + 4 * (self.input.data.capacity()
                + self.lines.iter().map(|l| l.data.capacity()).sum::<usize>())
    }

    pub(super) fn apply(&mut self, p: &Settings, samples: &mut [f64]) -> mlua::Result<()> {
        self.input.reserve(p.late + 1)?;
        for (line, n) in self.lines.iter_mut().zip(p.lengths) {
            line.reserve(n)?;
        }
        let (s, c) = p.rotation;
        let rotate = |a, b| (c * a + s * b, c * b - s * a);
        for x in samples {
            self.cut += p.cut * (*x - self.cut);
            self.shelf += p.shelf * (self.cut - self.shelf);
            self.input.push(self.cut + p.boost * self.shelf);
            let early = self.input.read(p.early + 1);
            let late = self.input.read(p.late + 1);
            let mut feedback = [0.; 4];
            let mut tail = 0.;
            for (i, f) in feedback.iter_mut().enumerate() {
                let tap = self.lines[i].read(p.lengths[i]);
                self.low[i] += p.reference * (tap - self.low[i]);
                *f = p.bass[i] * self.low[i] + p.treble[i] * (tap - self.low[i]);
                tail += *f;
            }
            let [a, b, d, e] = feedback;
            let (a, b) = rotate(a, b);
            let (d, e) = rotate(d, e);
            let (a, d) = rotate(a, d);
            let (b, e) = rotate(b, e);
            for (line, v) in self.lines.iter_mut().zip([a, b, d, e]) {
                line.push(v + 0.5 * late);
            }
            *x = p.dry * *x + p.wet * (0.5 * early + 0.25 * late + 0.25 * tail);
        }
        Ok(())
    }
}
