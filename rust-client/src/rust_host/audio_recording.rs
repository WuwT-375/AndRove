//! Session-only recording of game-generated audio. No microphone or host
//! device is opened. Recording buffers use the decoder's global PCM budget.
use super::*;
use audio_samples::Pcm;
use mlua::Result;
use std::collections::VecDeque;

pub(super) const PREFIX: &str = "rbxtemp://audio/";
const LIMIT: usize = 60 * 48000;
const CHUNK: usize = 2048;
#[derive(Default)]
struct Take {
    histories: Vec<filter::History>,
    samples: Option<Rc<Pcm>>,
    recording: bool,
    version: Option<u64>,
}
impl Take {
    fn len(&self) -> usize {
        self.samples.as_ref().map_or(0, |v| v.samples.len())
    }
}
#[derive(Default)]
struct State {
    takes: HashMap<String, Take>,
    playback: VecDeque<(u64, Rc<Pcm>)>,
    next: u64,
}
type Shared = Rc<RefCell<State>>;
pub(super) fn history_bytes(lua: &Lua) -> usize {
    let Some(shared) = lua.app_data_ref::<Shared>() else {
        return 0;
    };
    let Ok(state) = shared.try_borrow() else {
        return 0;
    };
    state
        .takes
        .values()
        .map(|take| {
            take.histories.capacity() * std::mem::size_of::<filter::History>()
                + take
                    .histories
                    .iter()
                    .map(filter::History::storage_bytes)
                    .sum::<usize>()
        })
        .sum()
}
pub(super) fn visit_samples(lua: &Lua, mut visit: impl FnMut(&Rc<Pcm>)) {
    let Some(shared) = lua.app_data_ref::<Shared>() else {
        return;
    };
    let Ok(state) = shared.try_borrow() else {
        return;
    };
    for pcm in state
        .takes
        .values()
        .filter_map(|take| take.samples.as_ref())
    {
        visit(pcm);
    }
    for (_, pcm) in &state.playback {
        visit(pcm);
    }
}
fn state(lua: &Lua) -> Shared {
    if let Some(saved) = lua.app_data_ref::<Shared>() {
        return saved.clone();
    }
    let new = Shared::default();
    lua.set_app_data(new.clone());
    new
}
pub(in crate::rust_host) fn forget(lua: &Lua, id: &str) {
    if let Some(all) = lua.app_data_ref::<Shared>() {
        all.borrow_mut().takes.remove(id);
    }
}
pub(super) fn resolve(lua: &Lua, uri: &str) -> Option<Rc<Pcm>> {
    let id = uri.strip_prefix(PREFIX)?.parse::<u64>().ok()?;
    let all = lua.app_data_ref::<Shared>()?;
    let data = all.borrow();
    data.playback
        .iter()
        .find(|(k, _)| *k == id)
        .map(|(_, a)| a.clone())
}
fn blocked(lua: &Lua, ctx: &WorldRef, id: &str) -> Vec<String> {
    let links = audio_wiring::audio_inputs(lua, ctx);
    let mut found = Vec::new();
    let mut emitters = None;
    let mut stack = vec![id];
    let mut visited = HashSet::new();
    while let Some(node) = stack.pop() {
        if !visited.insert(node) {
            continue;
        }
        if world::is_a(ctx, node, "AudioDeviceInput") {
            found.push(node.to_string());
            continue;
        }
        if world::is_a(ctx, node, "AudioListener") {
            // Include muted and distant physical sources as well: moving
            // the listener must not change the recording permission.
            let wired = emitters.get_or_insert_with(|| {
                links.targets()
                    .filter(|id| world::is_a(ctx, id, "AudioEmitter"))
                    .collect::<Vec<_>>()
            });
            stack.extend(
                wired
                    .iter()
                    .copied()
                    .filter(|id| crate::rust_host::audio_attenuation::same_group(ctx, id, node)),
            );
        }
        stack.extend(links.inputs(node).map(|(from,_,_)| from));
    }
    found
}
fn allowed(lua: &Lua, ctx: &WorldRef, id: &str) -> bool {
    if !blocked(lua, ctx, id).is_empty() {
        return false;
    }
    let data = state(lua);
    let borrow = data.borrow();
    borrow
        .takes
        .get(id)
        .map_or(borrow.takes.len() < 64, |take| {
            take.len() < LIMIT && !take.recording
        })
}
fn set(lua: &Lua, ctx: &WorldRef, id: &str, name: &str, v: Json) -> Result<()> {
    if world::get_property(ctx, id, name).ok().as_ref() != Some(&v) {
        world::set_engine_property(ctx, id, name, v, None)?;
        world::emit_property_changed_direct(lua, ctx, id, name)?;
    }
    Ok(())
}

fn start(lua: &Lua, ctx: &WorldRef, id: &str, _: MultiValue) -> Result<MultiValue> {
    if !allowed(lua, ctx, id) {
        return Err(err("Audio recording is unavailable"));
    }
    let inputs =
        analysis::upstream(lua, ctx, id).ok_or_else(|| err("Invalid audio input graph"))?;
    for route in inputs {
        let analysis::Route::Source(src, _, _, _) = route else {
            continue;
        };
        if ctx.borrow().nodes.live_class_name(&src) == Some(PLAYER) {
            ensure(lua, ctx, &src, true, true)?;
        }
    }
    let all = state(lua);
    let mut data = all.borrow_mut();
    let take = data.takes.entry(id.into()).or_default();
    let pcm = take
        .samples
        .get_or_insert_with(|| Rc::new(Pcm::silence(RATE as u32)));
    if Rc::get_mut(pcm).is_none() {
        let mut next = Pcm::silence(RATE as u32);
        if !next.append(&pcm.samples) {
            return Err(err("Audio sample memory exhausted"));
        }
        *pcm = Rc::new(next);
    }
    take.version = None;
    take.recording = true;
    drop(data);
    set(lua, ctx, id, "IsRecording", json!(true))?;
    Ok(MultiValue::new())
}
fn stop(lua: &Lua, ctx: &WorldRef, id: &str, _: MultiValue) -> Result<MultiValue> {
    if let Some(take) = state(lua).borrow_mut().takes.get_mut(id) {
        take.recording = false;
        take.histories = Vec::new();
    }
    set(lua, ctx, id, "IsRecording", json!(false))?;
    Ok(MultiValue::new())
}
fn content(lua: &Lua, _: &WorldRef, id: &str, _: MultiValue) -> Result<MultiValue> {
    let all = state(lua);
    let mut data = all.borrow_mut();
    let Some(take) = data.takes.get(id).filter(|t| t.len() > 0 && !t.recording) else {
        return one(values::from_json(
            lua,
            &json!({"$content":{"source_type":0}}),
        )?);
    };
    let key = if let Some(k) = take
        .version
        .filter(|k| data.playback.iter().any(|(n, _)| n == k))
    {
        k
    } else {
        let pcm = take.samples.as_ref().unwrap().clone();
        data.next += 1;
        let k = data.next;
        if data.playback.len() >= 16 {
            data.playback.pop_front();
        }
        data.playback.push_back((k, pcm));
        data.takes.get_mut(id).unwrap().version = Some(k);
        k
    };
    drop(data);
    let uri = format!("{PREFIX}{key}");
    one(values::from_json(lua, &reflection::as_content(json!(uri)))?)
}

// Sample the upcoming interval without advancing the live player. The mixer
// consumes the actions later, once, to drive its public events and clock.
pub(super) struct Input<'a> {
    channel: Option<usize>,
    player: &'a Player,
    samples: &'a Pcm,
    gain: f64,
    next: usize,
    playing: bool,
    position: f64,
    bounds: ([f64; 2], [f64; 2]),
}
impl<'a> Input<'a> {
    pub(super) fn new(m: &'a Mixer, id: &str, gain: f64, pin: Option<&str>) -> Option<Self> {
        let p = m.players.get(id)?;
        if !p.active() || p.speed <= 0. || p.volume * gain == 0. {
            return None;
        }
        let asset = m.assets.get(&p.uri)?;
        let bounds = p.bounds(asset.duration);
        if bounds.0[0] >= bounds.0[1] {
            return None;
        }
        Some(Self {
            player: p,
            samples: asset.samples.as_deref()?,
            channel: asset.samples.as_deref()?.channel(pin),
            gain: p.volume * gain,
            next: p.actions.len(),
            playing: p.playing,
            position: p.position.max(bounds.0[0]),
            bounds,
        })
    }

    pub(super) fn mix(&mut self, dest: &mut [f64], start: f64, offset: usize) {
        self.render(dest, start, offset, 0);
    }

    // Advance past frames discarded by a full reader without decoding them.
    pub(super) fn render(&mut self, dest: &mut [f64], start: f64, offset: usize, skip: usize) {
        let total = skip + dest.len();
        let ([begin, end], [lo, hi]) = self.bounds;
        let step = self.player.speed / RATE;
        let mut i = 0;
        while i < total {
            let mut until = total;
            if self.next > 0 {
                let action = &self.player.actions[self.next - 1];
                let at = ((action.at - start) * RATE).round() as usize;
                if at <= offset + i {
                    self.next -= 1;
                    self.playing = action.play;
                    if self.playing && (self.position < begin || self.position >= end) {
                        self.position = begin;
                    }
                    continue;
                }
                until = until.min(at - offset);
            }
            if self.playing {
                let boundary = if self.position >= hi { end } else { hi };
                let advance = |n: usize, pos: f64| {
                    let at = pos + step * n as f64;
                    if self.player.looping && at >= boundary {
                        lo + (at - boundary).rem_euclid(hi - lo)
                    } else {
                        at
                    }
                };
                let visible = i.saturating_sub(skip)..until.saturating_sub(skip);
                for (j, dst) in dest[visible].iter_mut().enumerate() {
                    let at = advance(skip.saturating_sub(i) + j, self.position);
                    if at >= end {
                        break;
                    }
                    *dst += self.samples.channel_at(at, self.channel) * self.gain;
                }
                self.position = advance(until - i, self.position).min(end);
                self.playing = self.position < end;
            }
            i = until;
        }
    }
}

pub(in crate::rust_host::playback) fn record(
    lua: &Lua,
    ctx: &WorldRef,
    elapsed: f64,
) -> Result<()> {
    let Some(all) = lua.app_data_ref::<Shared>().map(|r| r.clone()) else {
        return Ok(());
    };
    if elapsed == 0. {
        return Ok(());
    }
    let ids: Vec<_> = all
        .borrow()
        .takes
        .iter()
        .filter(|(_, t)| t.recording)
        .map(|(id, _)| id.clone())
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let time = ensure_store(lua).clock;
    let start = clock(time);
    let frames = ((clock(time + elapsed) - start) * RATE).round() as usize;
    let mut work = 0usize;
    for id in ids {
        if !ctx.borrow().nodes.is_live(&id) {
            forget(lua, &id);
            continue;
        }
        let Some(inputs) = analysis::upstream(lua, ctx, &id) else {
            stop(lua, ctx, &id, MultiValue::new())?;
            continue;
        };
        let mut speech_inputs = Vec::new();
        let mut wind_inputs = Vec::new();
        for (index, route) in inputs.iter().enumerate() {
            let analysis::Route::Source(src, gain, _, _) = route else {
                continue;
            };
            if ctx.borrow().nodes.live_class_name(src) == Some(PLAYER) {
                ensure(lua, ctx, src, true, true)?;
            } else if ctx.borrow().nodes.live_class_name(src) == Some(wind::CLASS) {
                if let Some(w) = wind::Source::read(lua, ctx, src, *gain) {
                    wind_inputs.push((index, w));
                }
            } else if let Some(source) = speech::Source::get(lua, ctx, src, *gain) {
                speech_inputs.push((index, source));
            }
        }
        let mut data = all.borrow_mut();
        let Some(take) = data.takes.get_mut(&id) else {
            continue;
        };
        let count = frames.min(LIMIT - take.len());
        let cost = inputs
            .iter()
            .map(|route| {
                1 + route
                    .stages()
                    .iter()
                    .map(|s| {
                        if matches!(s, filter::Stage::Pitch(..)) {
                            48
                        } else if matches!(s, filter::Stage::Reverb(_)) {
                            16
                        } else {
                            4
                        }
                    })
                    .sum::<usize>()
            })
            .sum::<usize>();
        work = work.saturating_add(count * (cost + 3 * wind_inputs.len()).max(1));
        if work > 16 * 1024 * 1024 {
            drop(data);
            stop(lua, ctx, &id, MultiValue::new())?;
            continue;
        }
        let histories = &mut take.histories;
        analysis::Renderer::align_histories(&inputs, histories);
        let mut renderer = analysis::Renderer::default();
        let pcm = Rc::get_mut(take.samples.as_mut().unwrap())
            .ok_or_else(|| err("Recording is already in use"))?;
        let store = ensure_store(lua);
        let mut sources: Vec<_> = store
            .mixer
            .iter()
            .flat_map(|m| {
                inputs.iter().enumerate().filter_map(move |(i, route)| {
                    let analysis::Route::Source(id, gain, _, pin) = route else {
                        return None;
                    };
                    Input::new(m, id, *gain, *pin).map(|src| (i, src))
                })
            })
            .collect();
        for offset in (0..count).step_by(CHUNK) {
            let n = (count - offset).min(CHUNK);
            let mut mix = [0.; CHUNK];
            let mut players = sources.iter_mut().peekable();
            let mut speech = speech_inputs.iter().peekable();
            let mut winds = wind_inputs.iter().peekable();
            let first = (start * RATE).round() + offset as f64;
            let rendered = renderer.mix(
                &inputs,
                histories,
                first,
                &mut mix[..n],
                |i, src, gain, pin, dest| {
                    if ctx.borrow().nodes.live_class_name(src) == Some(streams::WRITER) {
                        streams::mix(lua, src, gain, pin, offset as isize, dest);
                        return Ok(());
                    }
                    if let Some((_, src)) = players.next_if(|(index, _)| *index == i) {
                        src.mix(dest, start, offset);
                    } else if let Some((_, src)) = speech.next_if(|(index, _)| *index == i) {
                        src.mix(dest, offset as isize);
                    } else if let Some((_, src)) = winds.next_if(|(index, _)| *index == i) {
                        src.mix(dest, first as i64);
                    }
                    Ok(())
                },
            );
            if rendered.is_err() {
                take.recording = false;
                break;
            }
            let mut buf = [0i16; CHUNK];
            for i in 0..n {
                buf[i] = (mix[i] * 32768.).round() as i16;
            }
            if !pcm.append(&buf[..n]) {
                take.recording = false;
                break;
            }
        }
        drop(store);
        let length = take.len();
        take.recording &= length < LIMIT;
        let done = !take.recording;
        if done {
            take.histories = Vec::new();
        }
        drop(data);
        set(lua, ctx, &id, "TimeLength", json!(length as f64 / RATE))?;
        if done {
            set(lua, ctx, &id, "IsRecording", json!(false))?;
        }
    }
    Ok(())
}

// Magnitudes of the normalized second-order sections, in dB. Q controls
// resonance; the 24 and 48 dB filters cascade two or four sections.
fn gain(_: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let f = number_value(args.front().ok_or_else(|| err("Frequency required"))?)?;
    if !f.is_finite() || f < 0. {
        return Err(err("Invalid filter frequency"));
    }
    if flag(ctx, id, "Bypass", false) {
        return one(Value::Number(0.));
    }
    let center = num(ctx, id, "Frequency", 2000.).clamp(1., 24000.);
    let q = num(ctx, id, "Q", 0.707).clamp(0.001, 100.);
    let level = num(ctx, id, "Gain", 0.).clamp(-100., 100.);
    let a = 10f64.powf(level / 40.);
    let x = (f / center).clamp(0., 1e8);
    let d = (1. - x * x).powi(2);
    let y = (x / q).powi(2);
    let den = d + y;
    let kind = world::get_property(ctx, id, "FilterType")?["$enum"]["value"]
        .as_i64()
        .unwrap_or(0);
    let ratio = match kind {
        0 => (d + y * a * a) / (d + y / (a * a)),
        1 => a * a * ((a - x * x).powi(2) + a * y) / ((1. - a * x * x).powi(2) + a * y),
        2 => a * a * ((1. - a * x * x).powi(2) + a * y) / ((a - x * x).powi(2) + a * y),
        3..=5 => (1. / den).powi(1 << (kind - 3)),
        6..=8 => (x.powi(4) / den).powi(1 << (kind - 6)),
        9 => y / den,
        10 => d / den,
        11 => 1. / (1. + x * x),
        _ => 1.,
    };
    one(Value::Number(10. * ratio.max(1e-16).log10()))
}

pub(super) fn install(ctx: &WorldRef) {
    let c = "AudioRecorder";
    world::register_method(ctx, c, "RecordAsync", start);
    world::register_method(ctx, c, "Stop", stop);
    world::register_method(ctx, c, "Clear", |lua, ctx, id, _| {
        state(lua).borrow_mut().takes.remove(id);
        set(lua, ctx, id, "IsRecording", json!(false))?;
        set(lua, ctx, id, "TimeLength", json!(0.))?;
        Ok(MultiValue::new())
    });
    world::register_method(ctx, c, "CanRecordAsync", |lua, ctx, id, _| {
        one(Value::Boolean(allowed(lua, ctx, id)))
    });
    world::register_method(
        ctx,
        c,
        "GetUnrecordableInstancesAsync",
        |lua, ctx, id, _| {
            let out = lua.create_table()?;
            for node in blocked(lua, ctx, id) {
                out.raw_push(world::instance(lua, ctx, &node)?)?;
            }
            one(Value::Table(out))
        },
    );
    world::register_method(ctx, c, "GetTemporaryContent", content);
    world::register_method(ctx, "AudioFilter", "GetGainAt", gain);
}
