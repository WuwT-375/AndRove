//! Linear effects run per upstream path; dynamics process a summed bus.
//! Coefficients are computed once per pull, never inside the sample loop.
use super::*;

#[derive(Clone, PartialEq)]
pub(super) enum Stage {
    Section(Filter),
    Tremolo(Tremolo),
    Distortion(f64),
    Echo(echo::Echo),
    Pitch(usize, f64),
    Reverb(Rc<reverb::Settings>),
    Modulation(echo::Modulation),
    Compressor {
        threshold: f64,
        exponent: f64,
        makeup: f64,
        attack: f64,
        release: f64,
    },
    Limiter {
        ceiling: f64,
        release: f64,
    },
    Gate {
        low: f64,
        high: f64,
        attack: f64,
        release: f64,
    },
}

pub(super) fn set_dynamics(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
    value: Value,
) -> mlua::Result<bool> {
    let raw = match (ctx.borrow().nodes.class_name(id), key) {
        (Some("AudioCompressor"), "Threshold") => json!(number_value(&value)?.clamp(-60., 0.)),
        (Some("AudioCompressor"), "Ratio") => json!(number_value(&value)?.clamp(1., 50.)),
        (Some("AudioCompressor"), "MakeupGain") => json!(number_value(&value)?.clamp(-30., 30.)),
        (Some("AudioCompressor"), "Attack") => json!(number_value(&value)?.clamp(0.0001, 0.5)),
        (Some("AudioCompressor"), "Release") => json!(number_value(&value)?.clamp(0.01, 5.)),
        (Some("AudioLimiter"), "MaxLevel") => json!(number_value(&value)?.clamp(-12., 0.)),
        (Some("AudioLimiter"), "Release") => json!(number_value(&value)?.clamp(0.001, 1.)),
        (Some("AudioGate"), "Release" | "Attack") => json!(number_value(&value)?.clamp(0.001, 5.)),
        (Some("AudioGate"), "Threshold") => {
            let range = values::to_json(lua, &value)?;
            let bounds = parse_number_range_payload(&range["$number_range"])
                .ok_or_else(|| err("AudioGate.Threshold requires a NumberRange"))?;
            json!({"$number_range": bounds.map(|db| db.clamp(-80., 30.))})
        }
        _ => return Ok(false),
    };
    world::set_property(lua, ctx, id, key, raw)?;
    Ok(true)
}

impl Stage {
    pub(super) fn dynamics(ctx: &WorldRef, id: &str, class: &str) -> Self {
        let amplitude = |db: f64| 10f64.powf(db / 20.);
        let rate = |key, default, max| 1. / (RATE * num(ctx, id, key, default).clamp(0.001, max));
        if class == "AudioCompressor" {
            let response = |seconds: f64| 1. - (-1. / (RATE * seconds)).exp();
            Self::Compressor {
                threshold: amplitude(num(ctx, id, "Threshold", -40.).clamp(-60., 0.)),
                exponent: 1. - 1. / num(ctx, id, "Ratio", 40.).clamp(1., 50.),
                makeup: amplitude(num(ctx, id, "MakeupGain", 0.).clamp(-30., 30.)),
                attack: response(num(ctx, id, "Attack", 0.1).clamp(0.0001, 0.5)),
                release: response(num(ctx, id, "Release", 0.1).clamp(0.01, 5.)),
            }
        } else if class == "AudioLimiter" {
            Self::Limiter {
                ceiling: amplitude(num(ctx, id, "MaxLevel", 0.).clamp(-12., 0.)),
                release: rate("Release", 0.01, 1.),
            }
        } else {
            let [low, high] = world::get_property(ctx, id, "Threshold")
                .ok()
                .and_then(|v| parse_number_range_payload(&v["$number_range"]))
                .unwrap_or([-36., -24.])
                .map(|db| amplitude(db.clamp(-80., 30.)));
            Self::Gate {
                low,
                high,
                attack: rate("Attack", 0.01, 5.),
                release: rate("Release", 0.1, 5.),
            }
        }
    }
}

pub(super) fn set_distortion(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
    value: Value,
) -> mlua::Result<bool> {
    if ctx.borrow().nodes.class_name(id) != Some("AudioDistortion") {
        return Ok(false);
    }
    world::set_property(
        lua,
        ctx,
        id,
        key,
        json!(number_value(&value)?.clamp(0., 1.)),
    )?;
    Ok(true)
}

fn bounds(key: &str) -> (f64, f64) {
    match key {
        "Frequency" => (0.1, 20.),
        "Skew" => (-1., 1.),
        _ => (0., 1.),
    }
}

pub(super) fn set_tremolo(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
    value: Value,
) -> mlua::Result<bool> {
    if ctx.borrow().nodes.class_name(id) != Some("AudioTremolo") {
        return Ok(false);
    }
    let (min, max) = bounds(key);
    let value = number_value(&value)?.clamp(min, max);
    world::set_property(lua, ctx, id, key, json!(value))?;
    Ok(true)
}

#[derive(Clone, PartialEq)]
pub(super) struct Tremolo {
    frequency: f64,
    depth: f64,
    duty: f64,
    pivot: f64,
    shape: f64,
    square: f64,
}

impl Tremolo {
    pub(super) fn read(ctx: &WorldRef, id: &str) -> Option<Stage> {
        let read = |key, default| {
            let (min, max) = bounds(key);
            num(ctx, id, key, default).clamp(min, max)
        };
        if flag(ctx, id, "Bypass", false) {
            return None;
        }
        let depth = read("Depth", 1.);
        let duty = read("Duty", 0.5);
        if depth == 0. || duty == 0. {
            return None;
        }
        Some(Stage::Tremolo(Self {
            depth,
            duty,
            frequency: read("Frequency", 5.),
            pivot: (1. + read("Skew", 0.)) * 0.5,
            shape: read("Shape", 0.),
            square: read("Square", 0.),
        }))
    }

    // Use absolute mixer frames so concurrent consumers agree on phase
    // without advancing an oscillator on idle ticks or repeated queries.
    fn apply(&self, first: f64, samples: &mut [f64]) {
        let step = self.frequency / RATE;
        for (i, sample) in samples.iter_mut().enumerate() {
            let phase = ((first + i as f64) * step).rem_euclid(1.);
            let ramp = if phase < self.pivot {
                phase / self.pivot
            } else {
                (1. - phase) / (1. - self.pivot)
            };
            // Warp the triangle so the fraction above half depth is Duty.
            let edge = 1. - self.duty;
            let mut wave = if edge == 0. {
                1.
            } else if ramp < edge {
                0.5 * ramp / edge
            } else {
                0.5 + 0.5 * (ramp - edge) / self.duty
            };
            if self.shape > 0. {
                let sinusoid = 0.5 - 0.5 * (std::f64::consts::PI * wave).cos();
                wave += self.shape * (sinusoid - wave);
            }
            if self.square > 0. {
                let flat = if ramp >= edge { 1. } else { 0. };
                wave += self.square * (flat - wave);
            }
            *sample *= 1. - self.depth * wave;
        }
    }
}

pub(super) fn set_equalizer(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
    value: Value,
) -> mlua::Result<bool> {
    if ctx.borrow().nodes.class_name(id) != Some("AudioEqualizer") {
        return Ok(false);
    }
    let raw = if key == "MidRange" {
        let range = values::to_json(lua, &value)?;
        let bounds = parse_number_range_payload(&range["$number_range"])
            .ok_or_else(|| err("AudioEqualizer.MidRange requires a NumberRange"))?;
        json!({"$number_range": bounds.map(|hz| hz.clamp(200., 20000.))})
    } else {
        json!(number_value(&value)?.clamp(-80., 10.))
    };
    world::set_property(lua, ctx, id, key, raw)?;
    Ok(true)
}

#[derive(Clone, PartialEq)]
pub(super) struct Filter {
    id: String,
    b: [f64; 3],
    a: [f64; 2],
    count: usize,
}

impl Filter {
    pub(super) fn read(ctx: &WorldRef, id: &str) -> Option<Self> {
        if flag(ctx, id, "Bypass", false) {
            return None;
        }
        let kind = world::get_property(ctx, id, "FilterType").ok()?["$enum"]["value"].as_i64()?;
        let center = num(ctx, id, "Frequency", 2000.).clamp(1., RATE / 2. - 1.);
        let q = num(ctx, id, "Q", 0.707).clamp(0.001, 100.);
        let gain = num(ctx, id, "Gain", 0.).clamp(-100., 100.);
        Self::section(id, kind, center, q, gain)
    }

    // A flat mid-band gain plus two relative shelves gives unity at
    // default settings and needs no filter state for uniform gain.
    pub(super) fn equalizer(ctx: &WorldRef, id: &str, chain: &mut Vec<Stage>) -> f64 {
        if flag(ctx, id, "Bypass", false) {
            return 1.;
        }
        let db = |key| num(ctx, id, key, 0.).clamp(-80., 10.);
        let (low, mid, high) = (db("LowGain"), db("MidGain"), db("HighGain"));
        if low != mid || high != mid {
            let [lo, hi] = world::get_property(ctx, id, "MidRange")
                .ok()
                .and_then(|v| parse_number_range_payload(&v["$number_range"]))
                .unwrap_or([400., 4000.]);
            let q = std::f64::consts::FRAC_1_SQRT_2;
            chain.extend(
                Self::section(id, 1, lo.clamp(200., 20000.), q, low - mid).map(Stage::Section),
            );
            chain.extend(
                Self::section(id, 2, hi.clamp(200., 20000.), q, high - mid).map(Stage::Section),
            );
        }
        10f64.powf(mid / 20.)
    }

    fn section(id: &str, kind: i64, center: f64, q: f64, gain: f64) -> Option<Self> {
        if kind <= 2 && gain == 0. {
            return None;
        }
        // Bilinear transform of the same sections used by GetGainAt,
        // prewarped so the cutoff stays at the requested frequency.
        let k = (std::f64::consts::PI * center / RATE).tan();
        let t = k * k;
        let r = k / q;
        let g = 10f64.powf(gain / 40.);
        let s = g.sqrt() * r;
        let base = [1., r, t];
        let (num, den, count) = match kind {
            0 => ([1., r * g, t], [1., r / g, t], 1),
            1 => ([g, g * s, g * g * t], [g, s, t], 1),
            2 => ([g * g, g * s, g * t], [1., s, g * t], 1),
            3..=5 => ([0., 0., t], base, 1 << (kind - 3)),
            6..=8 => ([1., 0., 0.], base, 1 << (kind - 6)),
            9 => ([0., r, 0.], base, 1),
            10 => ([1., 0., t], base, 1),
            11 => ([0., k, k], [1., 1. + k, k], 1),
            _ => return None,
        };
        let transform = |[x, y, z]: [f64; 3]| [x + y + z, 2. * (z - x), x - y + z];
        let [d, a1, a2] = transform(den);
        Some(Self {
            id: id.to_owned(),
            b: transform(num).map(|v| v / d),
            a: [a1 / d, a2 / d],
            count,
        })
    }
}

#[derive(Default)]
pub(super) struct History {
    room: Option<Box<reverb::Room>>,
    pitch: Option<Box<pitch::Shifter>>,
    delay: Option<Box<echo::Delay>>,
    source: String,
    filters: Vec<Stage>,
    state: Vec<[f64; 2]>,
}

impl History {
    pub(super) fn source(&self) -> &str {
        &self.source
    }

    pub(super) fn storage_bytes(&self) -> usize {
        self.source.capacity()
            + self.room.as_ref().map_or(0, |r| {
                r.storage_bytes() + std::mem::size_of::<reverb::Settings>()
            })
            + self.pitch.as_ref().map_or(0, |p| p.storage_bytes())
            + self.delay.as_ref().map_or(0, |d| d.storage_bytes())
            + self.state.capacity() * std::mem::size_of::<[f64; 2]>()
            + self.filters.capacity() * std::mem::size_of::<Stage>()
            + self
                .filters
                .iter()
                .map(|s| match s {
                    Stage::Section(section) => section.id.capacity(),
                    _ => 0,
                })
                .sum::<usize>()
    }

    pub(super) fn apply(
        &mut self,
        source: &str,
        filters: &[Stage],
        first: f64,
        samples: &mut [f64],
        detector: Option<&[f64]>,
    ) -> mlua::Result<()> {
        if self.source != source || self.filters != filters {
            if self.source != source || !matches!(filters.last(), Some(Stage::Reverb(_))) {
                self.room = None;
            }
            if self.source != source || !matches!(filters.last(), Some(Stage::Pitch(..))) {
                self.pitch = None;
            }
            if self.source != source
                || !matches!(filters.last(), Some(Stage::Echo(_) | Stage::Modulation(_)))
            {
                self.delay = None;
            }
            source.clone_into(&mut self.source);
            filters.clone_into(&mut self.filters);
            let count = filters
                .iter()
                .map(|f| match f {
                    Stage::Section(section) => section.count,
                    Stage::Compressor { .. } => 2,
                    Stage::Limiter { .. } | Stage::Gate { .. } => 1,
                    Stage::Tremolo(_)
                    | Stage::Pitch(..)
                    | Stage::Reverb(_)
                    | Stage::Distortion(_)
                    | Stage::Echo(_)
                    | Stage::Modulation(_) => 0,
                })
                .sum();
            self.state = vec![[0.; 2]; count];
        }
        let mut states = self.state.iter_mut();
        for stage in filters.iter().rev() {
            let filter = match stage {
                Stage::Section(filter) => filter,
                Stage::Reverb(settings) => {
                    self.room
                        .get_or_insert_with(Default::default)
                        .apply(settings, samples)?;
                    continue;
                }
                Stage::Pitch(size, ratio) => {
                    self.pitch
                        .get_or_insert_with(Default::default)
                        .apply(*size, *ratio, samples)?;
                    continue;
                }
                Stage::Modulation(settings) => {
                    self.delay
                        .get_or_insert_with(Default::default)
                        .modulate(settings, first, samples)?;
                    continue;
                }
                Stage::Echo(settings) => {
                    self.delay
                        .get_or_insert_with(Default::default)
                        .apply(settings, samples)?;
                    continue;
                }
                Stage::Compressor {
                    threshold,
                    exponent,
                    makeup,
                    attack,
                    release,
                } => {
                    let [reduction, target] = states.next().unwrap();
                    let [peak, hold] = states.next().unwrap();
                    for (i, x) in samples.iter_mut().enumerate() {
                        let level = detector.map_or(*x, |side| side[i]).abs();
                        // Hold peaks briefly across zero crossings. Recompute
                        // the dB ratio only when the detected peak changes.
                        if level >= *peak || *hold <= 0. {
                            if level != *peak {
                                *peak = level;
                                *target = if level > *threshold {
                                    1. - (threshold / level).powf(*exponent)
                                } else {
                                    0.
                                };
                            }
                            *hold = RATE * 0.005;
                        }
                        *hold -= 1.;
                        let k = if *target > *reduction {
                            attack
                        } else {
                            release
                        };
                        *reduction += (*target - *reduction) * k;
                        *x *= (1. - *reduction) * makeup;
                    }
                    continue;
                }
                Stage::Limiter { ceiling, release } => {
                    let [reduction, step] = states.next().unwrap();
                    for x in samples.iter_mut() {
                        *reduction = (*reduction - *step).max(0.);
                        if x.abs() * (1. - *reduction) > *ceiling {
                            *reduction = 1. - ceiling / x.abs();
                            *step = *reduction * release;
                        }
                        *x *= 1. - *reduction;
                    }
                    continue;
                }
                Stage::Gate {
                    low,
                    high,
                    attack,
                    release,
                } => {
                    let [gain, hold] = states.next().unwrap();
                    // Hold peaks for 5 ms so a zero crossing doesn't close
                    // the gate. Between thresholds, retain the prior decision.
                    for x in samples.iter_mut() {
                        if x.abs() > *high || (*hold > 0. && x.abs() >= *low) {
                            *hold = RATE * 0.005;
                        } else if *hold > 0. {
                            *hold -= 1.;
                        }
                        *gain = if *hold > 0. {
                            (*gain + attack).min(1.)
                        } else {
                            (*gain - release).max(0.)
                        };
                        *x *= *gain;
                    }
                    continue;
                }
                Stage::Distortion(level) => {
                    // Symmetric soft clipping. Unity slope at zero drive,
                    // increasingly square peaks as drive rises.
                    let drive = 100. * level * level;
                    for x in samples.iter_mut() {
                        *x = (1. + drive) * *x / (1. + drive * x.abs());
                    }
                    continue;
                }
                Stage::Tremolo(effect) => {
                    effect.apply(first, samples);
                    continue;
                }
            };
            let [b0, b1, b2] = filter.b;
            let [a1, a2] = filter.a;
            for [u, v] in states.by_ref().take(filter.count) {
                for x in samples.iter_mut() {
                    let y = b0 * *x + *u;
                    *u = b1 * *x - a1 * y + *v;
                    *v = b2 * *x - a2 * y;
                    *x = y;
                }
            }
        }
        Ok(())
    }
}
