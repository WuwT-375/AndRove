//! Streaming spectral pitch shift. Translate each local peak and its
//! neighboring bins together to preserve the phase of each partial.
use super::*;
use std::f64::consts::TAU;

pub(super) fn setter(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
    value: Value,
) -> mlua::Result<bool> {
    if ctx.borrow().nodes.class_name(id) != Some("AudioPitchShifter") {
        return Ok(false);
    }
    world::set_property(
        lua,
        ctx,
        id,
        key,
        json!(number_value(&value)?.clamp(0.5, 2.)),
    )?;
    Ok(true)
}

#[derive(Default)]
pub(super) struct Shifter {
    // Interleaved input/output rings, analysis and synthesis spectra,
    // then previous input phase and accumulated phase correction.
    data: Vec<(f64, f64)>,
    head: usize,
    primed: bool,
}

impl Shifter {
    pub(super) fn storage_bytes(&self) -> usize {
        std::mem::size_of::<Self>() + self.data.capacity() * 16
    }

    pub(super) fn apply(&mut self, n: usize, pitch: f64, samples: &mut [f64]) -> mlua::Result<()> {
        if self.data.len() != 4 * n {
            audio_samples::resize_spectrum(&mut self.data, 4 * n)?;
            self.head = 0;
            self.primed = false;
        }
        let hop = n / 4;
        let (ring, rest) = self.data.split_at_mut(n);
        let (spectrum, rest) = rest.split_at_mut(n);
        let (output, phases) = rest.split_at_mut(n);
        let mask = n - 1;
        let reversed = |i: usize| i.reverse_bits() >> (usize::BITS - n.trailing_zeros());
        let unit = TAU / n as f64;
        for sample in samples {
            let delayed = ring[self.head].1;
            ring[self.head] = (*sample, 0.);
            *sample = delayed;
            self.head = (self.head + 1) & mask;
            if self.head % hop != 0 {
                continue;
            }
            for i in 0..n {
                let window = 0.5 - 0.5 * (unit * i as f64).cos();
                spectrum[reversed(i)] = (ring[(self.head + i) & mask].0 * window, 0.);
            }
            analysis::transform(spectrum, false);
            output.fill((0., 0.));
            let power = |k: usize| spectrum[k].0.powi(2) + spectrum[k].1.powi(2);
            let mut start = 0;
            let mut peak = 0;
            for next in 1..=n / 2 + 1 {
                let last = next > n / 2;
                if !last
                    && (power(next) < 1e-18
                        || power(next) <= power(next - 1)
                        || (next < n / 2 && power(next) < power(next + 1)))
                {
                    continue;
                }
                let end = if last {
                    n / 2 + 1
                } else {
                    (peak + next + 1) / 2
                };
                let (x, y) = spectrum[peak];
                let phase = y.atan2(x);
                let expected = unit * peak as f64 * hop as f64;
                let error = phase - phases[peak].0 - expected;
                let delta = if self.primed {
                    expected + error - TAU * (error / TAU).round()
                } else {
                    expected
                };
                let shift = (pitch - 1.) * delta;
                let bins = (shift / (unit * hop as f64)).round() as isize;
                let rotation = (phases[peak].1 + shift) % TAU;
                let (s, c) = rotation.sin_cos();
                for k in start..end {
                    let (re, im) = spectrum[k];
                    phases[k] = (im.atan2(re), rotation);
                    let dst = k as isize + bins;
                    if dst < 0 || dst > n as isize / 2 {
                        continue;
                    }
                    let dst = dst as usize;
                    let (r, j) = (re * c - im * s, im * c + re * s);
                    let bin = &mut output[reversed(dst)];
                    bin.0 += r;
                    if dst != 0 && dst != n / 2 {
                        bin.1 += j;
                        let mirror = &mut output[reversed(n - dst)];
                        mirror.0 += r;
                        mirror.1 -= j;
                    }
                }
                start = end;
                peak = next;
            }
            self.primed = true;
            analysis::transform(output, true);
            // Four overlapping squared Hann windows sum to 3/2.
            for i in 0..n {
                let window = 0.5 - 0.5 * (unit * i as f64).cos();
                ring[(self.head + i) & mask].1 += output[i].0 * window / (1.5 * n as f64);
            }
        }
        Ok(())
    }
}

impl Drop for Shifter {
    fn drop(&mut self) {
        audio_samples::release_spectrum(self.data.capacity());
    }
}
