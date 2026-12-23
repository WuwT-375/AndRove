//! Pull-only relative wind synthesis. Random-access noise keeps recordings,
//! analysis windows and parallel wires aligned without storing generated PCM.
use super::*;
use crate::rust_host::{audio_attenuation, frame_phases::local_physics::OwnedAir, movement};

pub(super) const CLASS: &str = "AudioWindSynthesizer";

pub(super) struct Source {
    profile: i64,
    gain: f64,
    seed: u32,
    frequency: f64,
}

// A smooth random signal with a new control point every 2^shift samples.
fn noise(seed: u32, frame: u64, shift: u32) -> f64 {
    let random = |index: u32| {
        let mut x = index.wrapping_add(seed);
        x = (x ^ (x >> 16)).wrapping_mul(0x7feb352d);
        x = (x ^ (x >> 15)).wrapping_mul(0x846ca68b);
        (x ^ (x >> 16)) as i32 as f64 / 2147483648.
    };
    let index = (frame >> shift) as u32;
    let width = 1u64 << shift;
    let t = (frame & (width - 1)) as f64 / width as f64;
    let a = random(index);
    a + (random(index.wrapping_add(1)) - a) * t * t * (3. - 2. * t)
}

impl Source {
    pub(super) fn read(lua: &Lua, ctx: &WorldRef, id: &str, gain: f64) -> Option<Self> {
        if !flag(ctx, id, "Enabled", true) {
            return None;
        }
        let volume = gain * num(ctx, id, "Volume", 1.).clamp(0., 10.);
        if volume == 0. {
            return None;
        }
        let target = audio_attenuation::position_target(ctx, id)?;
        let pose = movement::animated_spatial_frame(ctx, &target)?;
        let speed = OwnedAir::relative_speed(lua, ctx, &target, pose.position)?;
        if !speed.is_finite() || speed <= 0. {
            return None;
        }
        let profile = world::get_property(ctx, id, "Profile")
            .ok()
            .and_then(|v| v["$enum"]["value"].as_i64().or_else(|| v.as_i64()))
            .unwrap_or(0);
        let seed = id
            .bytes()
            .fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
        Some(Self {
            profile,
            seed,
            gain: volume * 0.65 * speed / (speed + 45.),
            frequency: 240. + speed.min(400.) * 6.,
        })
    }

    pub(super) fn mix(&self, samples: &mut [f64], first: i64) {
        let step = self.frequency * std::f64::consts::TAU / RATE;
        let (mut s, mut c) = (step * first as f64).sin_cos();
        let (ds, dc) = step.sin_cos();
        for (i, sample) in samples.iter_mut().enumerate() {
            let frame = first + i as i64;
            if frame >= 0 {
                let frame = frame as u64;
                let gust = 0.75 + 0.25 * noise(self.seed, frame, 13);
                let fine = noise(self.seed ^ 0x53a1, frame, 3);
                let wind = match self.profile {
                    1 => 0.7 * s + 0.3 * fine,
                    2 => {
                        (0.5 + 0.5 * noise(self.seed ^ 0x2603, frame, 9))
                            * (0.6 * fine + 0.4 * noise(self.seed ^ 0x99de, frame, 1))
                    }
                    _ => 0.7 * noise(self.seed ^ 0x1271, frame, 7) + 0.3 * fine,
                };
                *sample += self.gain * gust * wind;
            }
            if self.profile == 1 {
                (s, c) = (s * dc + c * ds, c * dc - s * ds);
            }
        }
    }
}
