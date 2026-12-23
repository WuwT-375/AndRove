//! Metadata only for ordinary playback. Keep decoded channels interleaved
//! so splitters can select a channel before the final mono mix.
use crate::animation_assets::AnimationBackend;
use mlua::Lua;
use std::{
    io::{Cursor, ErrorKind},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver},
        Arc,
    },
};
use symphonia::core::{
    audio::SampleBuffer, codecs::DecoderOptions, errors::Error, formats::FormatOptions,
    io::MediaSourceStream, meta::MetadataOptions, probe::Hint,
};

pub(super) struct Pcm {
    pub rate: u32,
    layout: u32,
    pub samples: Vec<i16>,
}
impl Pcm {
    pub(super) fn silence(rate: u32) -> Self {
        Self {
            rate,
            layout: 1,
            samples: Vec::new(),
        }
    }
    pub(super) fn append(&mut self, data: &[i16]) -> bool {
        let Some(n) = self.samples.len().checked_add(data.len()) else {
            return false;
        };
        if self.reserve(n, None).is_none() {
            return false;
        }
        self.samples.extend_from_slice(data);
        true
    }
    /// Charge the allocation, including unused growth space. Reserve before
    /// allocating so concurrent decoders cannot all spend the same budget.
    pub(super) fn reserve(&mut self, needed: usize, frames: Option<u64>) -> Option<()> {
        if needed > MAX_SAMPLES {
            return None;
        }
        let old = self.samples.capacity();
        if old >= needed {
            return Some(());
        }
        let expected = frames.unwrap_or(MAX_SAMPLES as u64).min(MAX_SAMPLES as u64) as usize;
        let size = needed.max((old * 2).min(expected));
        let charge = size - old;
        RESIDENT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                n.checked_add(charge).filter(|v| *v <= MAX_RESIDENT)
            })
            .ok()?;
        if self
            .samples
            .try_reserve_exact(size - self.samples.len())
            .is_err()
        {
            RESIDENT.fetch_sub(charge, Ordering::Relaxed);
            return None;
        }
        Some(())
    }
    pub fn at(&self, time: f64) -> f64 {
        self.channel_at(time, None)
    }
    pub(super) fn frames(&self) -> usize {
        self.samples.len() / self.layout.count_ones() as usize
    }
    // Average channel energy, not amplitude: opposite-phase stereo isn't silent.
    pub(super) fn loudness(&self, end: usize, start: usize, lo: usize, hi: usize, wraps: usize) -> f64 {
        let width = self.layout.count_ones() as usize;
        let energy = |end: usize, n: usize| self.samples[(end-n)*width..end*width]
            .iter().map(|&x| i64::from(x).pow(2)).sum::<i64>();
        let first = if wraps == 0 { start } else { lo };
        let mut frames = (end - first).min(1024);
        let mut sum = energy(end, frames);
        if wraps > 0 && frames < 1024 {
            // Count complete repetitions once, even for a one-frame loop.
            // Before the first wrap the source also includes the intro.
            let span = hi - lo;
            let full = (wraps - 1).min((1024 - frames) / span);
            if full > 0 {
                sum += full as i64 * energy(hi, span);
                frames += full * span;
            }
            let tail = (1024 - frames).min(if full + 1 == wraps { hi - start } else { span });
            sum += energy(hi, tail);
            frames += tail;
        }
        if frames == 0 { return 0.; }
        (sum as f64 / (frames * width) as f64).sqrt() * (1000. / 32768.)
    }
    pub(super) fn channel(&self, pin: Option<&str>) -> Option<usize> {
        use symphonia::core::audio::Channels as C;
        if self.layout.count_ones() == 1 {
            return None;
        }
        let bit = match pin? {
            "Left" => C::FRONT_LEFT,
            "Right" => C::FRONT_RIGHT,
            "Center" => C::FRONT_CENTRE,
            "Sub" => C::LFE1,
            "BackLeft" => C::REAR_LEFT,
            "BackRight" => C::REAR_RIGHT,
            "SurroundLeft" => C::SIDE_LEFT,
            "SurroundRight" => C::SIDE_RIGHT,
            "TopLeft" => C::TOP_FRONT_LEFT,
            "TopRight" => C::TOP_FRONT_RIGHT,
            "TopBackLeft" => C::TOP_REAR_LEFT,
            "TopBackRight" => C::TOP_REAR_RIGHT,
            _ => return None,
        }
        .bits();
        if self.layout & bit == 0 {
            return Some(usize::MAX);
        }
        Some((self.layout & (bit - 1)).count_ones() as usize)
    }
    pub(super) fn channel_at(&self, time: f64, channel: Option<usize>) -> f64 {
        if !time.is_finite() || time < 0. {
            return 0.;
        }
        let at = time * self.rate as f64;
        let i = at as usize;
        let width = self.layout.count_ones() as usize;
        if i >= self.samples.len() / width {
            return 0.;
        }
        let sample = |frame: usize| {
            let start = frame * width;
            if width == 1 {
                return self.samples[start] as f64;
            }
            if let Some(c) = channel {
                return if c < width {
                    self.samples[start + c] as f64
                } else {
                    0.
                };
            }
            self.samples[start..start + width]
                .iter()
                .map(|x| *x as i32)
                .sum::<i32>() as f64
                / width as f64
        };
        let a = sample(i);
        let b = if (i + 1) * width < self.samples.len() {
            sample(i + 1)
        } else {
            a
        };
        (a + (b - a) * at.fract()) / 32768.
    }
    pub fn waveform(&self, start: f64, end: f64, n: usize) -> Vec<f64> {
        let mut values = Vec::with_capacity(n);
        let len = self.frames() as f64 / self.rate as f64;
        let a = start.clamp(0., len);
        let b = end.clamp(a, len);
        if a == b {
            return values;
        }
        for i in 0..n {
            values.push(self.at(a + (b - a) * i as f64 / n as f64))
        }
        values
    }
}
pub(super) struct Loaded {
    pub duration: f64,
    pub pcm: Option<Pcm>,
}
const MAX_SAMPLES: usize = 16 * 1024 * 1024;
const MAX_SOURCE: usize = 32 * 1024 * 1024;
const MAX_RESIDENT: usize = 48 * 1024 * 1024;
static RESIDENT: AtomicUsize = AtomicUsize::new(0);
pub(super) fn resize_spectrum(data: &mut Vec<(f64, f64)>, needed: usize) -> mlua::Result<()> {
    let charge = needed.saturating_sub(data.capacity()) * 8;
    let exhausted = || mlua::Error::RuntimeError("Pitch sample memory exhausted".into());
    RESIDENT
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            n.checked_add(charge).filter(|v| *v <= MAX_RESIDENT)
        })
        .map_err(|_| exhausted())?;
    if data
        .try_reserve_exact(needed.saturating_sub(data.len()))
        .is_err()
    {
        RESIDENT.fetch_sub(charge, Ordering::Relaxed);
        return Err(exhausted());
    }
    data.clear();
    data.resize(needed, (0., 0.));
    Ok(())
}
pub(super) fn release_spectrum(capacity: usize) {
    RESIDENT.fetch_sub(capacity * 8, Ordering::Relaxed);
}
pub(super) fn grow_delay(ring: &mut Vec<f32>, needed: usize) -> mlua::Result<()> {
    let charge = needed.saturating_sub(ring.capacity()) * 2;
    let exhausted = || mlua::Error::RuntimeError("Delay sample memory exhausted".into());
    RESIDENT
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            n.checked_add(charge).filter(|v| *v <= MAX_RESIDENT)
        })
        .map_err(|_| exhausted())?;
    if ring.try_reserve_exact(needed - ring.len()).is_err() {
        RESIDENT.fetch_sub(charge, Ordering::Relaxed);
        return Err(exhausted());
    }
    Ok(())
}
pub(super) fn release_delay(capacity: usize) {
    RESIDENT.fetch_sub(capacity * 2, Ordering::Relaxed);
}
impl Drop for Pcm {
    fn drop(&mut self) {
        RESIDENT.fetch_sub(self.samples.capacity(), Ordering::Relaxed);
    }
}
fn decode(bytes: Vec<u8>, demand: bool) -> Option<Loaded> {
    if bytes.len() > MAX_SOURCE || bytes.len() < 12 {
        return None;
    }
    let src = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut stream = symphonia::default::get_probe()
        .format(
            &Hint::new(),
            src,
            &FormatOptions {
                enable_gapless: true,
                ..Default::default()
            },
            &MetadataOptions::default(),
        )
        .ok()?
        .format;
    let track = stream.default_track()?;
    let id = track.id;
    let params = &track.codec_params;
    let mut decoder = symphonia::default::get_codecs()
        .make(params, &DecoderOptions::default())
        .ok()?;
    let mut rate = params.sample_rate.unwrap_or(0);
    let frames = params.n_frames;
    let mut data = Pcm::silence(rate);
    let mut buffer: Option<SampleBuffer<f32>> = None;
    let mut count = 0usize;
    for _ in 0..250_000 {
        let packet = match stream.next_packet() {
            Ok(packet) => packet,
            Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(_) => return None,
        };
        if packet.track_id() != id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(Error::DecodeError(_)) => continue,
            Err(_) => return None,
        };
        let size = decoded.frames();
        if size == 0 {
            continue;
        }
        let spec = *decoded.spec();
        if rate == 0 {
            rate = spec.rate;
            data.rate = rate;
        }
        if spec.rate != rate || !(1000..=384000).contains(&rate) {
            return None;
        }
        let channels = spec.channels.count();
        if channels == 0 || channels > 32 || decoded.capacity() > 1_048_576 / channels {
            return None;
        }
        count = count.checked_add(size)?;
        if !demand || frames.is_some_and(|n| n > (MAX_SAMPLES / channels) as u64) {
            if let Some(frames) = frames.filter(|n| *n > 0) {
                let duration = frames as f64 / rate as f64;
                return (duration <= 86400.).then_some(Loaded {
                    duration,
                    pcm: None,
                });
            }
            if count > MAX_SAMPLES {
                return None;
            }
            continue;
        }
        if data.samples.is_empty() {
            data.layout = spec.channels.bits();
        }
        if data.layout != spec.channels.bits() {
            return None;
        }
        data.reserve(
            count.checked_mul(channels)?,
            frames.and_then(|n| n.checked_mul(channels as u64)),
        )?;
        if buffer
            .as_ref()
            .is_none_or(|b| b.capacity() < decoded.capacity() * channels)
        {
            buffer = Some(SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
        }
        let scratch = buffer.as_mut()?;
        scratch.copy_interleaved_ref(decoded);
        debug_assert_eq!(scratch.samples().len(), size * channels);
        data.samples.extend(
            scratch
                .samples()
                .iter()
                .map(|&sample| (sample.clamp(-1., 1.) * 32768.).round() as i16),
        );
    }
    if count == 0 || rate == 0 {
        return None;
    }
    Some(Loaded {
        duration: count as f64 / rate as f64,
        pcm: demand.then_some(data),
    })
}

pub(super) enum LoadError {
    Busy,
    Unavailable,
}
pub(super) fn load(
    lua: &Lua,
    uri: &str,
    demand: bool,
) -> Result<Receiver<Option<Loaded>>, LoadError> {
    static WORKERS: AtomicUsize = AtomicUsize::new(0);
    struct Permit;
    impl Drop for Permit {
        fn drop(&mut self) {
            WORKERS.fetch_sub(1, Ordering::AcqRel);
        }
    }
    let backend = lua
        .app_data_ref::<Arc<dyn AnimationBackend>>()
        .map(|b| b.clone());
    let local = uri.starts_with("rbxasset://workspace/");
    if uri.is_empty() || uri.len() > 1024 || (!local && backend.is_none()) {
        return Err(LoadError::Unavailable);
    }
    WORKERS
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < 4).then_some(n + 1)
        })
        .map_err(|_| LoadError::Busy)?;
    let permit = Permit;
    let workspace = if local {
        Some(
            crate::rust_host::source_helpers::resolve_workspace_asset(lua, uri)
                .ok_or(LoadError::Unavailable)?,
        )
    } else {
        None
    };
    let uri = uri.to_string();
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("rove-audio".into())
        .spawn(move || {
            let _permit = permit;
            let result = workspace
                .or_else(|| backend?.content_bytes(&uri).ok())
                .and_then(|bytes| decode(bytes, demand));
            let _ = tx.send(result);
        })
        .map_err(|_| LoadError::Unavailable)?;
    Ok(rx)
}
