//! Per-VM, planar Float32 streams driven by the playback sample clock.
use super::*;
use std::collections::VecDeque;

pub(super) const WRITER: &str = "AudioStreamWriter";
const READER: &str = "AudioStreamReader";
const MAX_STREAMS: usize = 64;
const PINS: [&str; 12] = [
    "Left",
    "Right",
    "Center",
    "Sub",
    "BackLeft",
    "BackRight",
    "SurroundLeft",
    "SurroundRight",
    "TopLeft",
    "TopRight",
    "TopBackLeft",
    "TopBackRight",
];

#[derive(Default)]
struct Channel {
    queue: VecDeque<f32>,
    past: VecDeque<f32>,
    trailing_silence: usize,
    effects: Vec<filter::History>,
}

#[derive(Default)]
struct Stream {
    capacity: usize,
    channels: Vec<Channel>,
}

impl Stream {
    fn configure(&mut self, ctx: &WorldRef, id: &str) {
        let setting = |key: &str| {
            world::get_property(ctx, id, key)
                .ok()
                .and_then(|v| v["$enum"]["value"].as_u64())
        };
        let n = match setting("Layout") {
            Some(1) => 2,
            Some(2) => 4,
            Some(3) => 5,
            Some(4) => 6,
            Some(5) => 8,
            Some(6) => 12,
            _ => 1,
        };
        let capacity = match setting("WindowSize") {
            Some(0) => 512,
            Some(2) => 2048,
            _ => 1024,
        };
        if self.channels.len() != n || self.capacity != capacity {
            self.capacity = capacity;
            self.channels = (0..n).map(|_| Channel::default()).collect();
        }
    }
    fn pin(&self, i: usize) -> Option<&'static str> {
        match self.channels.len() {
            1 => None,
            4 if i >= 2 => Some(PINS[i + 2]),
            5 if i >= 3 => Some(PINS[i + 1]),
            _ => Some(PINS[i]),
        }
    }
}

#[derive(Default)]
struct Streams(RefCell<HashMap<String, Stream>>);

pub(super) fn storage_bytes(lua: &Lua) -> usize {
    let Some(state) = lua.app_data_ref::<Streams>() else {
        return 0;
    };
    let map = state.0.borrow();
    map.capacity() * std::mem::size_of::<(String, Stream)>()
        + map
            .iter()
            .map(|(id, s)| {
                id.capacity()
                    + s.channels.capacity() * std::mem::size_of::<Channel>()
                    + s.channels
                        .iter()
                        .map(|c| {
                            (c.queue.capacity() + c.past.capacity()) * 4
                                + c.effects
                                    .iter()
                                    .map(filter::History::storage_bytes)
                                    .sum::<usize>()
                        })
                        .sum::<usize>()
            })
            .sum::<usize>()
}

pub(super) fn install(ctx: &WorldRef) {
    for (class, method) in [
        (WRITER, "Space"),
        (WRITER, "Write"),
        (READER, "Read"),
        (READER, "Peek"),
    ] {
        world::register_method_closure(ctx, class, method, move |lua, ctx, id, args| {
            if ctx.borrow().nodes.live_class_name(id) != Some(class) {
                return Err(err("Expected a live audio stream"));
            }
            if lua.app_data_ref::<Streams>().is_none() {
                lua.set_app_data(Streams::default());
            }
            let state = lua.app_data_ref::<Streams>().unwrap();
            let mut map = state.0.borrow_mut();
            if map.len() >= MAX_STREAMS && !map.contains_key(id) {
                map.retain(|k, _| ctx.borrow().nodes.is_live(k));
                if map.len() >= MAX_STREAMS {
                    return Err(err("Audio stream limit exceeded"));
                }
            }
            let s = map.entry(id.to_owned()).or_default();
            s.configure(ctx, id);
            let queued = s.channels[0].queue.len();
            let space = s.capacity - queued;
            if method == "Space" {
                return one(Value::Integer(space as _));
            }
            let Some(Value::Table(t)) = args.front() else {
                return Err(err("Expected channel buffers"));
            };
            if t.raw_len() != s.channels.len() {
                return Err(err("Channel count does not match Layout"));
            }
            let mut buffers = Vec::with_capacity(s.channels.len());
            for i in 1..=s.channels.len() {
                let b: mlua::Buffer = t.raw_get(i)?;
                if b.len() % 4 != 0
                    || buffers
                        .first()
                        .is_some_and(|a: &mlua::Buffer| a.len() != b.len())
                {
                    return Err(err("Expected equal length Float32 buffers"));
                }
                buffers.push(b);
            }
            let n = (buffers[0].len() / 4).min(if method == "Write" { space } else { queued });
            for (c, b) in s.channels.iter_mut().zip(buffers) {
                if method == "Write" {
                    c.queue.extend((0..n).map(|i| {
                        let v = f32::from_le_bytes(b.read_bytes(4 * i));
                        if v.is_finite() {
                            v
                        } else {
                            0.
                        }
                    }));
                } else {
                    for (i, v) in c.queue.iter().take(n).enumerate() {
                        b.write_bytes(4 * i, &v.to_le_bytes());
                    }
                    if method == "Read" {
                        c.queue.drain(..n);
                    }
                }
            }
            one(Value::Integer(n as _))
        });
    }
}

// Negative offsets read already played samples for analyzer pull windows.
pub(super) fn mix(
    lua: &Lua,
    id: &str,
    gain: f64,
    pin: Option<&str>,
    offset: isize,
    dest: &mut [f64],
) {
    let Some(state) = lua.app_data_ref::<Streams>() else {
        return;
    };
    let map = state.0.borrow();
    let Some(s) = map.get(id) else { return };
    for (i, c) in s.channels.iter().enumerate() {
        if pin.is_some() && s.channels.len() > 1 && pin != s.pin(i) {
            continue;
        }
        let scale = if pin.is_none() {
            gain / s.channels.len() as f64
        } else {
            gain
        };
        for (j, y) in dest.iter_mut().enumerate() {
            let at = offset + j as isize;
            let sample = if at < 0 {
                c.past.get((c.past.len() as isize + at) as usize)
            } else {
                c.queue.get(at as usize)
            };
            if let Some(x) = sample {
                *y += scale * f64::from(*x);
            }
        }
    }
}

// All consumers must see the same layout before the first mixing pass.
pub(in crate::rust_host::playback) fn prepare(lua: &Lua, ctx: &WorldRef) {
    if let Some(state) = lua.app_data_ref::<Streams>() {
        let w = ctx.borrow();
        state.0.borrow_mut().retain(|id, s| {
            if !w.nodes.is_live(id) {
                return false;
            }
            if w.nodes.live_class_name(id) == Some(WRITER) {
                s.configure(ctx, id);
            }
            true
        });
    }
}

pub(in crate::rust_host::playback) fn step(
    lua: &Lua,
    ctx: &WorldRef,
    elapsed: f64,
) -> mlua::Result<()> {
    if elapsed == 0.
        || (lua.app_data_ref::<Streams>().is_none()
            && ctx.borrow().nodes.static_class_count(&[READER]) == 0)
    {
        return Ok(());
    }
    let time = ensure_store(lua).clock;
    let first = (time * RATE).round();
    let frames = (((time + elapsed) * RATE).round() - first) as usize;
    if frames == 0 {
        return Ok(());
    }
    let readers = {
        let w = ctx.borrow();
        if w.nodes.static_class_count(&[READER]) == 0 {
            Vec::new()
        } else {
            w.nodes
                .class_ids(READER)
                .into_iter()
                .take(MAX_STREAMS)
                .map(|s| s.to_string())
                .collect()
        }
    };
    let mut budget = 4_194_304usize;
    for id in readers {
        if !instantiated(ctx, &id) {
            continue;
        }
        let Some(routes) = analysis::upstream(lua, ctx, &id) else {
            continue;
        };
        if routes.is_empty() {
            continue;
        }
        if lua.app_data_ref::<Streams>().is_none() {
            lua.set_app_data(Streams::default());
        }
        let mut reader = {
            let state = lua.app_data_ref::<Streams>().unwrap();
            let mut map = state.0.borrow_mut();
            if map.len() >= MAX_STREAMS && !map.contains_key(&id) {
                continue;
            }
            map.remove(&id).unwrap_or_default()
        };
        reader.configure(ctx, &id);
        let n = frames.min(reader.capacity);
        let cost = n * reader.channels.len() * routes.len();
        if cost <= budget {
            budget -= cost;
            for route in &routes {
                if let analysis::Route::Source(src, _, _, _) = route {
                    if ctx.borrow().nodes.live_class_name(src) == Some(PLAYER) {
                        ensure(lua, ctx, src, true, true)?;
                    }
                }
            }
            let mut renderer = analysis::Renderer::default();
            let mut out = vec![0.; n];
            let offset = frames - n;
            for i in 0..reader.channels.len() {
                let channel = reader.pin(i);
                let c = &mut reader.channels[i];
                out.fill(0.);
                analysis::Renderer::align_histories(&routes, &mut c.effects);
                renderer.mix(
                    &routes,
                    &mut c.effects,
                    first + offset as f64,
                    &mut out,
                    |_, src, gain, pin, dest| {
                        let pin = pin.or(channel);
                        match ctx.borrow().nodes.live_class_name(src) {
                            Some(WRITER) => mix(lua, src, gain, pin, offset as isize, dest),
                            Some(PLAYER) => {
                                let store = ensure_store(lua);
                                if let Some(mut input) = store
                                    .mixer
                                    .as_ref()
                                    .and_then(|m| recording::Input::new(m, src, gain, pin))
                                {
                                    input.render(dest, clock(time), 0, offset);
                                }
                            }
                            Some(wind::CLASS) => {
                                if let Some(w) = wind::Source::read(lua, ctx, src, gain) {
                                    w.mix(dest, first as i64 + offset as i64);
                                }
                            }
                            _ => {
                                if let Some(s) = speech::Source::get(lua, ctx, src, gain) {
                                    s.mix(dest, offset as isize);
                                }
                            }
                        }
                        Ok(())
                    },
                )?;
                c.queue
                    .drain(..(c.queue.len() + n).saturating_sub(reader.capacity));
                c.queue.extend(out.iter().map(|x| *x as f32));
            }
        }
        lua.app_data_ref::<Streams>()
            .unwrap()
            .0
            .borrow_mut()
            .insert(id, reader);
    }
    if let Some(state) = lua.app_data_ref::<Streams>() {
        for (id, s) in state.0.borrow_mut().iter_mut() {
            if ctx.borrow().nodes.live_class_name(id) != Some(WRITER) {
                continue;
            }
            for c in &mut s.channels {
                if c.queue.is_empty() && c.past.is_empty() {
                    continue;
                }
                let used = frames.min(c.queue.len());
                let silence = (frames - used).min(2048);
                c.trailing_silence = if used > 0 {
                    silence
                } else {
                    c.trailing_silence + silence
                };
                if c.trailing_silence >= 2048 {
                    c.past.clear();
                    c.queue.clear();
                    continue;
                }
                c.past.extend(c.queue.drain(..used));
                c.past.extend(std::iter::repeat_n(0., silence));
                c.past.drain(..c.past.len().saturating_sub(2048));
            }
        }
    }
    Ok(())
}
