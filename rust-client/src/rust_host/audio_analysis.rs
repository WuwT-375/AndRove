//! Pull analysis only when queried; never run an FFT for volume reads.
use super::*;
use std::cell::OnceCell;

/// One hot pull window plus bounded active effects histories. Expose
/// independent Lua arrays so edits by one caller cannot affect the next.
pub(super) struct Window {
    id: String,
    epoch: u64,
    signal: Vec<f64>,
    levels: OnceCell<(f64, f64)>,
    bins: OnceCell<Vec<f64>>,
}

impl Window {
    pub(super) fn storage_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.id.capacity()
            + (self.signal.capacity() + self.bins.get().map_or(0, Vec::capacity))
                * std::mem::size_of::<f64>()
    }
}

type Pin = &'static str;
fn channel_count(ctx: &WorldRef, id: &str, pin: Pin) -> Option<usize> {
    let layout = world::get_property(ctx, id, "Layout")
        .ok()
        .and_then(|v| v["$enum"]["value"].as_i64())
        .unwrap_or(1);
    let active = match pin {
        "Left" | "Right" => layout >= 1,
        "Center" => layout == 0 || layout >= 3,
        "BackLeft" | "BackRight" => layout >= 2,
        "Sub" => layout >= 4,
        "SurroundLeft" | "SurroundRight" => layout >= 5,
        "TopLeft" | "TopRight" | "TopBackLeft" | "TopBackRight" => layout == 6,
        _ => false,
    };
    active
        .then(|| [1, 2, 4, 5, 6, 8, 12].get(layout as usize).copied())
        .flatten()
}
pub(super) enum Route {
    Begin,
    Source(String, f64, Vec<filter::Stage>, Option<Pin>),
    End(String, f64, Vec<filter::Stage>, bool),
}
impl Route {
    fn history_id(&self) -> Option<&str> {
        match self {
            Self::Begin => None,
            Self::Source(_, _, stages, _) if stages.is_empty() => None,
            Self::Source(id, ..) | Self::End(id, ..) => Some(id),
        }
    }

    pub(super) fn stages(&self) -> &[filter::Stage] {
        match self {
            Self::Begin => &[],
            Self::Source(_, _, stages, _) | Self::End(_, _, stages, _) => stages,
        }
    }
}
pub(super) fn upstream(lua: &Lua, ctx: &WorldRef, analyzer: &str) -> Option<Vec<Route>> {
    let links = audio_wiring::audio_inputs(lua, ctx);
    enum Visit {
        Linear,
        Listen,
        LeaveListener,
        Open,
        Detect,
        Close(bool),
    }
    use Visit::*;
    let mut sources = 0;
    let mut depth = 0;
    let mut stack = vec![(analyzer, 1., Vec::new(), Linear, None)];
    let mut work = 0;
    let mut inputs = Vec::new();
    let emitters = OnceCell::new();
    let mut active_listeners = HashSet::new();
    while let Some((target, gain, filters, bus, requested)) = stack.pop() {
        if matches!(bus, Listen) {
            active_listeners.insert(target);
            stack.push((target, 1., Vec::new(), LeaveListener, None));
            let wired = emitters.get_or_init(|| {
                links.targets()
                    .filter(|id| world::is_a(ctx, id, "AudioEmitter"))
                    .collect::<Vec<_>>()
            });
            for &emitter in wired {
                work += 1 + filters.len();
                if work > 4096 {
                    return None;
                }
                let scale = crate::rust_host::audio_attenuation::spatial_gain(ctx, emitter, target);
                if scale > 0. {
                    stack.push((emitter, gain * scale, filters.clone(), Linear, None));
                }
            }
            continue;
        }
        if matches!(bus, LeaveListener) {
            active_listeners.remove(target);
            continue;
        }
        let (gain, filters) = if matches!(bus, Open) {
            depth += 1;
            if depth > 32 {
                return None;
            }
            inputs.push(Route::Begin);
            let sidechain = links.inputs(target).any(|(_,pin,_)| pin == "Sidechain");
            stack.push((target, gain, filters, Close(sidechain), requested));
            if sidechain {
                // LIFO: finish the main mix, then build an isolated detector
                // bus just above it. Only the main mix reaches the parent.
                stack.push((target, 1., Vec::new(), Detect, None));
            }
            (1., Vec::new())
        } else if let Close(sidechain) = bus {
            depth -= 1;
            inputs.push(Route::End(target.to_owned(), gain, filters, sidechain));
            continue;
        } else {
            (gain, filters)
        };
        let detect = matches!(bus, Detect);
        if detect {
            inputs.push(Route::Begin);
        }
        for (src, input, output) in links.inputs(target) {
            if (input == "Sidechain") != detect { continue; }
            work += 1 + filters.len();
            if work > 4096 {
                return None;
            }
            let mut channel = requested;
            let mut gain = gain;
            if input != "Input" && input != "Sidechain" {
                let Some(width) = channel_count(ctx, target, input) else {
                    continue;
                };
                if requested.is_some_and(|pin| pin != input) {
                    continue;
                }
                if requested.is_none() {
                    // The final mono sink averages channels, including silent ones.
                    gain /= width as f64;
                }
                // A secondary mixer input consumes its entire mono feed.
                channel = None;
            }
            if output != "Output" {
                if channel_count(ctx, src, output).is_none() {
                    continue;
                }
                channel = Some(output);
            }
            match ctx.borrow().nodes.live_class_name(src) {
                Some("AudioDeviceInput") => return None,
                Some("AudioListener") => {
                    // Wires are acyclic, but an emitter may be fed by the very
                    // listener picking it up. Ignore only that feedback path.
                    if active_listeners.contains(src) {
                        continue;
                    }
                    // Defer expansion until this branch is popped: sibling
                    // wires from the same listener are independent mixes.
                    stack.push((src, gain, filters.clone(), Listen, None));
                }
                Some(PLAYER | "AudioTextToSpeech" | wind::CLASS | streams::WRITER) => {
                    sources += 1;
                    if sources > 128 {
                        return None;
                    }
                    inputs.push(Route::Source(
                        src.to_owned(),
                        gain,
                        filters.clone(),
                        channel,
                    ))
                }
                Some(class @ ("AudioLimiter" | "AudioGate" | "AudioCompressor")) => {
                    let mut chain = filters.clone();
                    // Keep the bus boundary on bypass. Otherwise toggling a
                    // downstream limiter reindexes and resets upstream gates.
                    if !flag(ctx, src, "Bypass", false) {
                        chain.push(filter::Stage::dynamics(ctx, src, class));
                    }
                    stack.push((src, gain, chain, Open, channel));
                }
                Some(class @ ("AudioChorus" | "AudioFlanger")) => {
                    let mut chain = filters.clone();
                    if !flag(ctx, src, "Bypass", false) {
                        chain.extend(
                            echo::Modulation::read(ctx, src, class == "AudioChorus")
                                .map(filter::Stage::Modulation),
                        );
                    }
                    stack.push((src, gain, chain, Open, channel));
                }
                Some("AudioPitchShifter") => {
                    let mut chain = filters.clone();
                    let pitch = num(ctx, src, "Pitch", 1.25).clamp(0.5, 2.);
                    if pitch != 1. && !flag(ctx, src, "Bypass", false) {
                        let size = match world::get_property(ctx, src, "WindowSize")
                            .ok()
                            .and_then(|v| v["$enum"]["value"].as_i64())
                        {
                            Some(0) => 512,
                            Some(2) => 2048,
                            _ => 1024,
                        };
                        chain.push(filter::Stage::Pitch(size, pitch));
                    }
                    stack.push((src, gain, chain, Open, channel));
                }
                Some("AudioReverb") => {
                    let mut chain = filters.clone();
                    if !flag(ctx, src, "Bypass", false) {
                        chain.push(filter::Stage::Reverb(Rc::new(reverb::Settings::read(
                            ctx, src,
                        ))));
                    }
                    stack.push((src, gain, chain, Open, channel));
                }
                Some("AudioEcho") => {
                    let mut chain = filters.clone();
                    if !flag(ctx, src, "Bypass", false) {
                        chain.push(filter::Stage::Echo(echo::Echo::read(ctx, src)));
                    }
                    stack.push((src, gain, chain, Open, channel));
                }
                Some("AudioDistortion") => {
                    let level = num(ctx, src, "Level", 0.5).clamp(0., 1.);
                    let mut chain = filters.clone();
                    if level > 0. && !flag(ctx, src, "Bypass", false) {
                        chain.push(filter::Stage::Distortion(level));
                    }
                    stack.push((src, gain, chain, Open, channel));
                }
                Some("AudioFilter") => {
                    let mut chain = filters.clone();
                    chain.extend(filter::Filter::read(ctx, src).map(filter::Stage::Section));
                    stack.push((src, gain, chain, Linear, channel));
                }
                Some("AudioTremolo") => {
                    let mut chain = filters.clone();
                    chain.extend(filter::Tremolo::read(ctx, src));
                    stack.push((src, gain, chain, Linear, channel));
                }
                Some("AudioEqualizer") => {
                    let mut chain = filters.clone();
                    let scale = filter::Filter::equalizer(ctx, src, &mut chain);
                    stack.push((src, (gain * scale).min(1024.), chain, Linear, channel));
                }
                Some("AudioFader") => {
                    let scale = if flag(ctx, src, "Bypass", false) {
                        1.
                    } else {
                        num(ctx, src, "Volume", 1.).clamp(0., 10.)
                    };
                    stack.push((
                        src,
                        (gain * scale).min(1024.),
                        filters.clone(),
                        Linear,
                        channel,
                    ));
                }
                _ => stack.push((src, gain, filters.clone(), Linear, channel)),
            }
        }
    }
    Some(inputs)
}
/// Keep one reusable buffer per nested nonlinear bus, not per wire.
#[derive(Default)]
pub(super) struct Renderer {
    buses: Vec<Vec<f64>>,
    scratch: Vec<f64>,
}
impl Renderer {
    // An emitter going silent changes the number of upstream routes. Move
    // existing delay lines with their effects, not with their old indices.
    // Repeated pulls of the same node retain independent histories in order.
    pub(super) fn align_histories(routes: &[Route], histories: &mut Vec<filter::History>) {
        if histories.is_empty() || histories.iter().zip(routes).all(|(h, route)| {
            h.source() == route.history_id().unwrap_or_default()
        }) {
            return;
        }
        let mut old = HashMap::<String, Vec<filter::History>>::new();
        for history in histories.drain(..).rev() {
            if !history.source().is_empty() {
                old.entry(history.source().to_owned()).or_default().push(history);
            }
        }
        for (i, route) in routes.iter().enumerate() {
            if let Some(history) = route.history_id().and_then(|id| old.get_mut(id)).and_then(Vec::pop) {
                histories.resize_with(i, Default::default);
                histories.push(history);
            }
        }
    }

    pub(super) fn mix(
        &mut self,
        routes: &[Route],
        histories: &mut Vec<filter::History>,
        first: f64,
        out: &mut [f64],
        mut source: impl FnMut(usize, &str, f64, Option<Pin>, &mut [f64]) -> mlua::Result<()>,
    ) -> mlua::Result<()> {
        let mut depth = 0;
        for (i, route) in routes.iter().enumerate() {
            match route {
                Route::Begin => {
                    if depth == self.buses.len() {
                        self.buses.push(Vec::new());
                    }
                    self.buses[depth].clear();
                    self.buses[depth].resize(out.len(), 0.);
                    depth += 1;
                }
                Route::End(id, gain, filters, sidechain) => {
                    depth -= if *sidechain { 2 } else { 1 };
                    let (parents, child) = self.buses.split_at_mut(depth);
                    let dest = parents.last_mut().map(Vec::as_mut_slice).unwrap_or(out);
                    histories.resize_with(histories.len().max(i + 1), Default::default);
                    let (main, rest) = child.split_first_mut().unwrap();
                    let detector = sidechain.then(|| rest[0].as_slice());
                    histories[i].apply(id, filters, first, main, detector)?;
                    for (y, x) in dest.iter_mut().zip(main.iter()) {
                        *y += gain * x;
                    }
                }
                Route::Source(id, gain, filters, pin) => {
                    let dest = self.buses[..depth]
                        .last_mut()
                        .map(Vec::as_mut_slice)
                        .unwrap_or(out);
                    if filters.is_empty() {
                        source(i, id, *gain, *pin, dest)?;
                        if let Some(history) = histories.get_mut(i) {
                            *history = Default::default();
                        }
                    } else {
                        self.scratch.clear();
                        self.scratch.resize(dest.len(), 0.);
                        source(i, id, *gain, *pin, &mut self.scratch)?;
                        histories.resize_with(histories.len().max(i + 1), Default::default);
                        histories[i].apply(id, filters, first, &mut self.scratch, None)?;
                        for (y, x) in dest.iter_mut().zip(&self.scratch) {
                            *y += x;
                        }
                    }
                }
            }
        }
        histories.truncate(routes.len());
        Ok(())
    }
}

// Keep independent active meters, bounded by both count and delay storage.
// Preserve one oversized graph as before, without retaining others with it.
const MAX_METERS: usize = 16;
const HISTORY_BUDGET: usize = 2 * 1024 * 1024;
pub(super) struct Cursor {
    end: f64,
    reusable: bool,
    window: Rc<Window>,
    histories: Vec<filter::History>,
}
impl Cursor {
    pub(super) fn invalidate(&mut self) { self.reusable = false; }
    pub(super) fn id(&self) -> &str { &self.window.id }
    pub(super) fn fresh(&self, now: f64) -> bool {
        (now * RATE).round() - self.end <= RATE * 0.1
    }

    pub(super) fn storage_bytes(&self, current: Option<&Rc<Window>>) -> usize {
        let shared = current.is_some_and(|w| Rc::ptr_eq(w, &self.window));
        self.histories.capacity() * std::mem::size_of::<filter::History>()
            + self
                .histories
                .iter()
                .map(filter::History::storage_bytes)
                .sum::<usize>()
            + if shared {
                0
            } else {
                self.window.storage_bytes()
            }
    }
}

fn mix(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    complete: &mut bool,
    save: &mut Option<Vec<filter::History>>,
) -> mlua::Result<Vec<f64>> {
    let Some(inputs) = upstream(lua, ctx, id) else {
        return Ok(vec![]);
    };
    if inputs.is_empty() {
        return Ok(vec![]);
    }
    let n = match world::get_property(ctx, id, "WindowSize")
        .ok()
        .and_then(|v| v["$enum"]["value"].as_i64())
    {
        Some(0) => 512,
        Some(2) => 2048,
        _ => 1024,
    };
    let warmup = if inputs.iter().any(|r| {
        r.stages().iter().any(|s| {
            matches!(
                s,
                filter::Stage::Section(_)
                    | filter::Stage::Compressor { .. }
                    | filter::Stage::Limiter { .. }
                    | filter::Stage::Gate { .. }
            )
        })
    }) {
        2048
    } else {
        0
    };
    // Bound both scratch space and work for a cold pull of a long echo.
    let echo_frames = inputs
        .iter()
        .flat_map(Route::stages)
        .filter_map(|s| match s {
            filter::Stage::Echo(settings) => Some(settings.warmup()),
            filter::Stage::Reverb(settings) => Some(settings.warmup()),
            filter::Stage::Pitch(size, _) => Some(size * 2),
            filter::Stage::Modulation(settings) => Some(settings.warmup()),
            _ => None,
        })
        .sum::<usize>();
    let budget = 524288 / inputs.len();
    let warmup = warmup + echo_frames.min(budget);
    let dynamic = echo_frames > 0
        || inputs.iter().any(|r| {
            r.stages().iter().any(|s| {
                matches!(
                    s,
                    filter::Stage::Limiter { .. }
                        | filter::Stage::Gate { .. }
                        | filter::Stage::Compressor { .. }
                )
            })
        });
    let end = (ensure_store(lua).clock * RATE).round();
    let previous = if dynamic {
        ensure_store(lua)
            .mixer
            .as_mut()
            .and_then(|m| {
                let index = m.dynamics.iter().position(|c| c.id() == id)?;
                Some(m.dynamics.remove(index))
            })
            .filter(|c| {
                c.window.id == id
                    && c.window.signal.len() == n
                    && end > c.end
                    && end - c.end <= RATE * 0.1
            })
    } else {
        None
    };
    let len = previous
        .as_ref()
        .map_or(n + warmup, |c| (end - c.end) as usize);
    let mut out = vec![0.; len];
    let first = end - len as f64;
    let mut histories = Vec::new();
    let mut prior = None;
    if let Some(c) = previous {
        histories = c.histories;
        Renderer::align_histories(&inputs, &mut histories);
        prior = Some(c.window);
    }
    Renderer::default().mix(
        &inputs,
        &mut histories,
        first,
        &mut out,
        |_, src, gain, pin, dest| {
            if ctx.borrow().nodes.live_class_name(src) == Some(streams::WRITER) {
                streams::mix(lua, src, gain, pin, -(len as isize), dest);
            } else if ctx.borrow().nodes.live_class_name(src) == Some(wind::CLASS) {
                if let Some(w) = wind::Source::read(lua, ctx, src, gain) {
                    w.mix(dest, first as i64);
                }
            } else if ctx.borrow().nodes.live_class_name(src) == Some("AudioTextToSpeech") {
                if let Some(s) = speech::Source::get(lua, ctx, src, gain) {
                    s.mix(dest, -(len as isize));
                }
            } else {
                ensure(lua, ctx, src, false, false)?;
                let mut store = ensure_store(lua);
                let now = store.clock;
                let m = store.mixer.as_mut().unwrap();
                let p = &m.players[src];
                if (!p.playing && p.timeline.is_none()) || p.speed <= 0. || gain * p.volume <= 0. {
                    return Ok(());
                }
                let Some(a) = m.assets.get_mut(&p.uri) else {
                    return Ok(());
                };
                a.demand = true;
                a.last_read = now;
                a.poll(lua, &p.uri, now);
                let Some(pcm) = &a.samples else {
                    *complete = false;
                    return Ok(());
                };
                let ([start, stop], [lo, hi]) = p.bounds(a.duration);
                let channel = pcm.channel(pin);
                if let Some(history) = &p.timeline {
                    let index = |time: f64| ((time * RATE).round() - first).clamp(0., len as f64) as usize;
                    let playing = p.playing.then_some(Span {
                        start: history.since,
                        end: now,
                        position: history.position,
                    });
                    for span in history.spans.iter().chain(playing.iter()) {
                        let left = index(span.start);
                        let right = index(span.end);
                        let boundary = if span.position >= hi { stop } else { hi };
                        for (i, sample) in dest[left..right].iter_mut().enumerate() {
                            let elapsed = (first + (left+i) as f64 - (span.start * RATE).round()) / RATE;
                            let mut at = span.position + elapsed * p.speed;
                            if p.looping && at >= boundary && hi > lo {
                                at = lo + (at - boundary).rem_euclid(hi - lo);
                            }
                            if at >= start && at < stop {
                                *sample += pcm.channel_at(at, channel) * gain * p.volume;
                            }
                        }
                    }
                    return Ok(());
                }
                let skip = ((p.audible_since * RATE).round() - first).clamp(0., len as f64) as usize;
                for (i, sample) in dest.iter_mut().enumerate().skip(skip) {
                    let mut at = p.position - ((len - i) as f64 / RATE) * p.speed;
                    if p.looping && p.loops > 0 && at < lo {
                        at = lo + (at - lo).rem_euclid(hi - lo);
                    }
                    if at >= start {
                        *sample += pcm.channel_at(at, channel) * gain * p.volume;
                    }
                }
            }

            Ok(())
        },
    )?;
    if dynamic {
        *save = Some(histories);
    }
    if len < n {
        let mut joined = Vec::with_capacity(n);
        joined.extend_from_slice(&prior.unwrap().signal[len..]);
        joined.extend_from_slice(&out);
        return Ok(joined);
    }
    if len > 2 * n {
        return Ok(out[len - n..].to_vec());
    }
    out.drain(..len - n);
    Ok(out)
}

fn window(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Rc<Window>> {
    let epoch = ctx.borrow().nodes.epoch();
    if let Some(hit) = lua
        .app_data_ref::<Store>()
        .and_then(|s| {
            let m = s.mixer.as_ref()?;
            if let Some(w) = m.window.as_ref().filter(|w| w.id == id && w.epoch == epoch) {
                return Some(w.clone());
            }
            let end = (s.clock * RATE).round();
            m.dynamics.iter().find(|c| {
                c.reusable && c.end == end && c.window.epoch == epoch && c.id() == id
            }).map(|c| c.window.clone())
        })
    {
        return Ok(hit);
    }
    let mut complete = true;
    let mut save = None;
    let signal = mix(lua, ctx, id, &mut complete, &mut save)?;
    let result = Rc::new(Window {
        id: id.to_owned(),
        epoch,
        signal,
        levels: OnceCell::new(),
        bins: OnceCell::new(),
    });
    if complete && !result.signal.is_empty() {
        let mut store = ensure_store(lua);
        let end = (store.clock * RATE).round();
        // Synthesizers and speech can feed effects without any AudioPlayer.
        if save.is_some() && store.mixer.is_none() {
            store.mixer = Some(Default::default());
        }
        if let Some(m) = store.mixer.as_mut() {
            if let Some(histories) = save {
                let next = Cursor { end, reusable: true, histories, window: result.clone() };
                if !m.dynamics.is_empty() {
                    let mut bytes = next.storage_bytes(None);
                    let keep = m.dynamics.iter().rev().take(MAX_METERS - 1).take_while(|c| {
                        bytes += c.storage_bytes(None);
                        bytes <= HISTORY_BUDGET
                    }).count();
                    m.dynamics.drain(..m.dynamics.len() - keep);
                }
                m.dynamics.push(next);
            } else {
                m.dynamics.retain(|c| c.id() != id);
            }
            m.window = Some(result.clone());
        }
    }
    Ok(result)
}

/// Radix-2 FFT with a periodic Hann window, normalized to the RMS of a
/// centered sine. Return the positive half of the real signal spectrum.
fn fft(input: &[f64]) -> Vec<f64> {
    let n = input.len();
    if n == 0 {
        return vec![];
    }
    debug_assert!(n.is_power_of_two());
    let phase = std::f64::consts::TAU / n as f64;
    let mut v = vec![(0., 0.); n];
    for (i, &x) in input.iter().enumerate() {
        let j = i.reverse_bits() >> (usize::BITS - n.trailing_zeros());
        v[j].0 = x * 0.5 * (1. - (i as f64 * phase).cos());
    }
    transform(&mut v, false);
    v[..n / 2]
        .iter()
        .enumerate()
        .map(|(k, (x, y))| {
            x.hypot(*y) * 2. / n as f64 * if k == 0 { 1. } else { std::f64::consts::SQRT_2 }
        })
        .collect()
}

/// Unscaled complex FFT. Input must already be in bit-reversed order.
pub(super) fn transform(v: &mut [(f64, f64)], inverse: bool) {
    let n = v.len();
    let direction = if inverse { 1. } else { -1. };
    let mut len = 2;
    while len <= n {
        let (s, c) = (direction * std::f64::consts::TAU / len as f64).sin_cos();
        for chunk in v.chunks_exact_mut(len) {
            let (left, right) = chunk.split_at_mut(len / 2);
            let (mut r, mut i) = (1., 0.);
            for (a, b) in left.iter_mut().zip(right.iter_mut()) {
                let (x, y) = (r * b.0 - i * b.1, r * b.1 + i * b.0);
                *b = (a.0 - x, a.1 - y);
                *a = (a.0 + x, a.1 + y);
                (r, i) = (r * c - i * s, r * s + i * c);
            }
        }
        len *= 2;
    }
}
pub(super) fn spectrum(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    _: MultiValue,
) -> mlua::Result<MultiValue> {
    if !flag(ctx, id, "SpectrumEnabled", true) {
        return one(Value::Table(lua.create_table()?));
    }
    let data = window(lua, ctx, id)?;
    let bins = data.bins.get_or_init(|| fft(&data.signal));
    one(Value::Table(
        lua.create_sequence_from(bins.iter().copied())?,
    ))
}
pub(super) fn level(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<Option<Value>> {
    let data = window(lua, ctx, id)?;
    let &(peak, rms) = data.levels.get_or_init(|| {
        let (peak, sum) = data
            .signal
            .iter()
            .fold((0_f64, 0_f64), |(p, s), &x| (p.max(x.abs()), s + x * x));
        (peak, (sum / data.signal.len().max(1) as f64).sqrt())
    });
    let volume = if key == "PeakLevel" { peak } else { rms };
    Ok(Some(Value::Number(volume)))
}
