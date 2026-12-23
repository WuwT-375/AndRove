//! One delay line per active echo, chorus or flanger bus. Charge floating-point samples
//! against the same byte budget as recorded and decoded PCM.
use super::*;

#[derive(Clone, PartialEq)]
pub(super) struct Modulation {
    chorus: bool,
    max_delay: f64,
    rate: f64,
    mix: f64,
}

pub(super) fn set_modulation(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
    value: Value,
) -> mlua::Result<bool> {
    let min = match ctx.borrow().nodes.class_name(id) {
        Some("AudioFlanger") if key == "Depth" => 0.01,
        Some("AudioFlanger" | "AudioChorus") => 0.,
        _ => return Ok(false),
    };
    let max = if key == "Rate" { 20. } else { 1. };
    world::set_property(
        lua,
        ctx,
        id,
        key,
        json!(number_value(&value)?.clamp(min, max)),
    )?;
    Ok(true)
}

impl Modulation {
    pub(super) fn read(ctx: &WorldRef, id: &str, chorus: bool) -> Option<Self> {
        let depth = num(ctx, id, "Depth", 0.45).clamp(if chorus { 0. } else { 0.01 }, 1.);
        let mix = num(ctx, id, "Mix", 0.85).clamp(0., 1.);
        if depth == 0. || mix == 0. {
            return None;
        }
        Some(Self {
            chorus,
            max_delay: depth * RATE * if chorus { 0.1 } else { 0.01 },
            rate: num(ctx, id, "Rate", 5.).clamp(0., 20.),
            mix,
        })
    }

    pub(super) fn warmup(&self) -> usize {
        self.max_delay.ceil() as usize
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Echo {
    delay: f64,
    ramp: usize,
    feedback: f64,
    dry: f64,
    wet: f64,
}

fn bounds(key: &str) -> (f64, f64) {
    match key {
        "DelayTime" => (0.001, 5.),
        "RampTime" => (0., 60000.),
        "Feedback" => (0., 1.),
        _ => (-80., 10.),
    }
}

pub(super) fn setter(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
    value: Value,
) -> mlua::Result<bool> {
    if ctx.borrow().nodes.class_name(id) != Some("AudioEcho") {
        return Ok(false);
    }
    let (min, max) = bounds(key);
    world::set_property(
        lua,
        ctx,
        id,
        key,
        json!(number_value(&value)?.clamp(min, max)),
    )?;
    Ok(true)
}

impl Echo {
    pub(super) fn read(ctx: &WorldRef, id: &str) -> Self {
        let read = |key, default| {
            let (min, max) = bounds(key);
            num(ctx, id, key, default).clamp(min, max)
        };
        Self {
            delay: read("DelayTime", 1.) * RATE,
            ramp: (read("RampTime", 0.) * RATE).round() as usize,
            feedback: read("Feedback", 0.5),
            dry: 10f64.powf(read("DryLevel", 0.) / 20.),
            wet: 10f64.powf(read("WetLevel", 0.) / 20.),
        }
    }
    pub(super) fn warmup(&self) -> usize {
        self.delay.ceil() as usize
    }
}

#[derive(Default)]
pub(super) struct Delay {
    ring: Vec<f32>,
    head: usize,
    delay: f64,
    target: f64,
    remaining: usize,
    step: f64,
}

impl Delay {
    pub(super) fn storage_bytes(&self) -> usize {
        std::mem::size_of::<Self>() + self.ring.capacity() * 4
    }

    fn reserve(&mut self, needed: usize) -> mlua::Result<()> {
        if needed > self.ring.len() {
            audio_samples::grow_delay(&mut self.ring, needed)?;
            // Oldest to newest, with silence before the retained history.
            self.ring.rotate_left(self.head);
            self.head = self.ring.len();
            self.ring.resize(needed, 0.);
        }
        Ok(())
    }

    fn tap(&self, delay: f64, input: f64) -> f64 {
        let n = self.ring.len();
        let frames = delay as usize;
        let at = self.head + n - frames;
        let at = if at >= n { at - n } else { at };
        let prev = if at == 0 { n - 1 } else { at - 1 };
        let a = if frames == 0 {
            input
        } else {
            self.ring[at] as f64
        };
        a + (self.ring[prev] as f64 - a) * (delay - frames as f64)
    }

    fn push(&mut self, sample: f64) {
        self.ring[self.head] = sample as f32;
        self.head += 1;
        if self.head == self.ring.len() {
            self.head = 0;
        }
    }

    pub(super) fn modulate(
        &mut self,
        settings: &Modulation,
        first: f64,
        samples: &mut [f64],
    ) -> mlua::Result<()> {
        self.reserve(settings.warmup() + 1)?;
        // Rotate one oscillator per sample. Three phase offsets share the
        // same source ring and need no additional trigonometric calls.
        let step = std::f64::consts::TAU * settings.rate / RATE;
        let (ds, dc) = step.sin_cos();
        let (mut s, mut c) = (step * first).sin_cos();
        for x in samples {
            let tap =
                |phase: f64| self.tap((0.5 + 0.5 * phase).clamp(0., 1.) * settings.max_delay, *x);
            let wet = if settings.chorus {
                let offset = 0.8660254037844386 * c;
                (tap(s) + tap(-0.5 * s + offset) + tap(-0.5 * s - offset)) / 3.
            } else {
                tap(s)
            };
            self.push(*x);
            *x += settings.mix * (wet - *x);
            (s, c) = (s * dc + c * ds, c * dc - s * ds);
        }
        Ok(())
    }

    pub(super) fn apply(&mut self, echo: &Echo, samples: &mut [f64]) -> mlua::Result<()> {
        if self.target != echo.delay {
            self.reserve(echo.warmup() + 1)?;
            self.remaining = if self.target == 0. { 0 } else { echo.ramp };
            self.target = echo.delay;
            if self.remaining == 0 {
                self.delay = self.target;
            } else {
                self.step = (self.target - self.delay) / self.remaining as f64;
            }
        }
        for x in samples {
            if self.remaining > 0 {
                self.remaining -= 1;
                self.delay += self.step;
                if self.remaining == 0 {
                    self.delay = self.target;
                }
            }
            let repeat = self.tap(self.delay, *x);
            self.push(*x + echo.feedback * repeat);
            *x = echo.dry * *x + echo.wet * repeat;
        }
        Ok(())
    }
}

impl Drop for Delay {
    fn drop(&mut self) {
        audio_samples::release_delay(self.ring.capacity());
    }
}

#[test]
fn modulation_is_independent_of_block_size() {
    for chorus in [false, true] {
        let settings = Modulation {
            chorus,
            max_delay: if chorus { 4800. } else { 480. },
            rate: 7.3,
            mix: 0.8,
        };
        let input: Vec<_> = (0..12000).map(|i| (i as f64 * 0.17).sin()).collect();
        let mut whole = input.clone();
        Delay::default()
            .modulate(&settings, 0., &mut whole)
            .unwrap();
        let mut split = input.clone();
        let mut line = Delay::default();
        for (i, block) in split.chunks_mut(317).enumerate() {
            line.modulate(&settings, (i * 317) as f64, block).unwrap();
        }
        assert!(whole.iter().zip(split).all(|(a, b)| (a - b).abs() < 1e-8));
        assert!(whole.iter().zip(input).any(|(a, b)| (a - b).abs() > 0.5));
        assert_eq!(line.ring.len(), settings.warmup() + 1);
    }
}

#[test]
fn delay_ramp_preserves_old_samples_and_interpolates() {
    let mut line = Delay::default();
    let mut settings = Echo {
        delay: 48.,
        ramp: 96,
        dry: 0.,
        wet: 1.,
        feedback: 0.,
    };
    let mut input: Vec<_> = (0..100).map(f64::from).collect();
    line.apply(&settings, &mut input).unwrap();
    assert_eq!(input[99], 51.);
    settings.delay = 96.;
    let mut next: Vec<_> = (100..300).map(f64::from).collect();
    line.apply(&settings, &mut next).unwrap();
    assert_eq!(next[0], 51.5);
    assert_eq!(next[95], 99.);
    assert_eq!(next[199], 203.);
}
