//! Headless sample-clock transport shared by AudioPlayer and AudioAnalyzer.
//! No output device, mixer thread or decoder is opened in idle worlds.
use super::*;
use crate::rust_host::{audio_wiring, reflection, signals};
use mlua::Function;
use std::time::{Duration, Instant};
#[path = "audio_analysis.rs"]
mod analysis;
#[path = "audio_wind.rs"]
mod wind;
#[path = "audio_pitch.rs"]
mod pitch;
#[path = "audio_reverb.rs"]
mod reverb;
#[path = "audio_filter.rs"]
mod filter;
#[path = "audio_echo.rs"]
mod echo;
#[path = "audio_samples.rs"]
mod audio_samples;
#[path = "speech_samples.rs"]
mod speech;
pub(in crate::rust_host) use speech::speech_clip;
#[path = "audio_recording.rs"]
mod recording;
#[path = "audio_streams.rs"]
pub(super) mod streams;
pub(in crate::rust_host) use recording::forget;
pub(super) use recording::record;
#[cfg(test)]
#[path = "modern_audio_tests.rs"]
mod tests;
const RATE: f64 = 48000.;
// Legacy Sound only needs source levels when a script reads its meter.
// Keep decoding off the VM thread and share the AudioPlayer memory budget.
#[derive(Default)]
pub(super) struct SoundMeter {
    source: std::rc::Weak<audio_samples::Pcm>,
    last: Option<([usize; 5], f64)>,
}

impl SoundMeter {
    pub(super) fn read(&mut self, lua: &Lua, mixer: &mut Mixer, now: f64, uri: &str, time: f64,
        play: [f64; 2], repeat: [f64; 2], loops: u64) -> f64 {
        let asset = match mixer.assets.get_mut(uri) {
            Some(a) => a,
            None => mixer.assets.entry(uri.to_owned()).or_default(),
        };
        asset.refresh_workspace(lua, uri);
        asset.demand = true;
        asset.last_read = now;
        if asset.samples.is_none() {
            asset.request(lua, uri);
            return 0.;
        }
        let pcm = asset.samples.as_ref().unwrap();
        if self.source.as_ptr() != Rc::as_ptr(pcm) {
            self.source = Rc::downgrade(pcm);
            self.last = None;
        }
        let frame = |t: f64| (t * pcm.rate as f64) as usize;
        let end = frame(time);
        if time < play[0] || time > play[1] || end > pcm.frames() { return 0.; }
        let [lo, hi] = repeat.map(|t| frame(t).min(pcm.frames()));
        let wraps = if end >= lo && hi > lo { loops.min(1024) as usize } else { 0 };
        let key = [end, frame(play[0]), lo, hi, wraps];
        if let Some((previous, level)) = self.last {
            if previous == key { return level; }
        }
        let level = pcm.loudness(end, frame(play[0]), lo, hi, wraps);
        self.last = Some((key, level));
        level
    }
}
const PLAYER: &str = "AudioPlayer";
const ANALYZER: &str = "AudioAnalyzer";

fn clock(sec: f64) -> f64 {
    (sec * RATE).round() / RATE
}
fn num(ctx: &WorldRef, id: &str, key: &str, fallback: f64) -> f64 {
    world::get_property(ctx, id, key)
        .ok()
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite())
        .unwrap_or(fallback)
}
fn flag(ctx: &WorldRef, id: &str, key: &str, fallback: bool) -> bool {
    world::get_property(ctx, id, key)
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(fallback)
}
pub(super) fn region(ctx: &WorldRef, id: &str, key: &str) -> [f64; 2] {
    world::get_property(ctx, id, key)
        .ok()
        .and_then(|v| parse_number_range_payload(&v["$number_range"]))
        .unwrap_or([0., 60000.])
}
pub(super) fn reference(ctx: &WorldRef, id: &str) -> String {
    for key in ["Asset", "AssetId", "AudioContent"] {
        if let Ok(raw) = world::get_property(ctx, id, key) {
            if let Json::String(uri) = reflection::as_address(raw) {
                if !uri.is_empty() {
                    return uri;
                }
            }
        }
    }
    String::new()
}
#[derive(Default)]
struct Asset {
    revision: Option<u64>,
    replaced: bool,
    duration: f64,
    pending: Option<Receiver<Option<audio_samples::Loaded>>>,
    demand: bool,
    failed: bool,
    analysis_failed: bool,
    loading_samples: bool,
    samples: Option<Rc<audio_samples::Pcm>>,
    last_read: f64,
    waiting: bool,
}
impl Asset {
    fn refresh_workspace(&mut self, lua: &Lua, uri: &str) {
        if !uri.starts_with("rbxasset://workspace/") { return; }
        let revision = crate::rust_host::source_helpers::workspace_revision(lua, uri);
        if self.revision.is_some_and(|old| old != revision) {
            *self = Self {
                demand: self.demand,
                last_read: self.last_read,
                replaced: true,
                ..Default::default()
            };
        }
        self.revision = Some(revision);
    }

    fn status(&self) -> content_status::Status {
        if self.duration > 0. {
            content_status::Status::Success
        } else if self.failed {
            content_status::Status::Failure
        } else {
            content_status::Status::Loading
        }
    }
    fn request(&mut self, lua: &Lua, uri: &str) {
        self.refresh_workspace(lua, uri);
        if uri.starts_with(recording::PREFIX) {
            if self.samples.is_none() {
                self.samples=recording::resolve(lua,uri);
                self.failed=self.samples.is_none();
                self.duration=self.samples.as_ref().map_or(0.,|pcm|pcm.frames() as f64/pcm.rate as f64);
            }
            return;
        }
        if self.waiting
            || self.pending.is_some()
            || self.failed
            || self.samples.is_some()
            || self.duration > 0. && (!self.demand || self.analysis_failed)
        {
            return;
        }
        self.loading_samples = self.demand;
        match audio_samples::load(lua, uri, self.demand) {
            Ok(rx) => self.pending = Some(rx),
            Err(audio_samples::LoadError::Busy) => self.waiting = true,
            Err(audio_samples::LoadError::Unavailable) => {
                self.failed = self.duration == 0.;
                self.analysis_failed = true;
            }
        }
    }
    fn poll(&mut self, lua: &Lua, uri: &str, now: f64) {
        self.refresh_workspace(lua, uri);
        if let Some(pending) = &self.pending {
            match pending.try_recv() {
                Ok(Some(result)) => {
                    self.duration = result.duration;
                    self.samples = result.pcm.map(Rc::new);
                    self.analysis_failed = self.loading_samples && self.samples.is_none();
                    self.last_read = now;
                    self.pending = None;
                }
                Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {
                    self.failed = self.duration == 0.;
                    self.analysis_failed = self.loading_samples;
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Empty) => return,
            }
        }
        if self.samples.is_some() && now - self.last_read > 5. && !uri.starts_with(recording::PREFIX) {
            self.samples = None;
            self.demand = false;
        }
        self.request(lua, uri);
    }
}

struct Action {
    at: f64,
    id: u64,
    play: bool,
}
// Only scheduled transitions and natural ends need a timeline. Keep transport coordinates,
// not PCM, for the analyzer's 100 ms incremental replay horizon.
struct Span {
    start: f64,
    end: f64,
    position: f64,
}
#[derive(Default)]
struct Timeline {
    since: f64,
    position: f64,
    spans: std::collections::VecDeque<Span>,
}
impl Timeline {
    fn close(&mut self, end: f64) {
        if end <= self.since {
            return;
        }
        if self.spans.len() == 512 {
            self.spans.pop_front();
        }
        self.spans.push_back(Span {
            start: self.since,
            end,
            position: self.position,
        });
    }
}
#[derive(Default)]
struct Player {
    // Mixer time of the first sample following a seek or scheduled start.
    audible_since: f64,
    timeline: Option<Box<Timeline>>,
    uri: String,
    position: f64,
    playing: bool,
    ready: bool,
    speed: f64,
    volume: f64,
    looping: bool,
    play_range: [f64; 2],
    loop_range: [f64; 2],
    actions: Vec<Action>,
    loops: u64,
    requested: bool,
    entered: bool,
}
impl Player {
    fn active(&self) -> bool {
        self.playing || self.actions.iter().any(|a| a.play)
    }
    fn settings(&mut self, ctx: &WorldRef, id: &str) {
        self.speed = num(ctx, id, "PlaybackSpeed", 1.).clamp(0., 20.);
        self.volume = num(ctx, id, "Volume", 1.).clamp(0., 10.);
        self.looping = flag(ctx, id, "Looping", false);
        self.play_range = region(ctx, id, "PlaybackRegion");
        self.loop_range = region(ctx, id, "LoopRegion");
    }
    fn bounds(&self, len: f64) -> ([f64; 2], [f64; 2]) {
        playback_bounds(self.play_range, self.loop_range, len)
    }
    fn command(&mut self, play: bool, len: f64) {
        self.playing = play;
        if play && len > 0. {
            let ([a, b], _) = self.bounds(len);
            if self.position < a || self.position >= b {
                self.position = a
            }
        }
    }
    fn advance(&mut self, span: f64, len: f64, events: &mut Vec<&'static str>) {
        if !self.playing || len <= 0. || span <= 0. {
            return;
        }
        let ([a, b], [lo, hi]) = self.bounds(len);
        let start = self.position.max(a);
        let pos = start + span * self.speed;
        let boundary = if start >= hi { b } else { hi };
        if self.looping && pos >= boundary {
            let loops = (((pos - boundary) / (hi - lo)).floor() as u64).saturating_add(1);
            self.position = lo + (pos - boundary).rem_euclid(hi - lo);
            self.loops = self.loops.saturating_add(loops);
            events.extend(std::iter::repeat_n("Looped", loops.min(64) as usize));
        } else if pos >= b {
            self.position = b;
            self.playing = false;
            events.push("Ended");
        } else {
            self.position = pos;
        }
    }
    fn tick(&mut self, start: f64, end: f64, len: f64, events: &mut Vec<&'static str>) {
        let mut at = start;
        while self.actions.last().is_some_and(|a| a.at <= end) {
            let action = self.actions.pop().unwrap();
            let instant = action.at.max(at);
            let history = self.timeline.get_or_insert_with(|| Box::new(Timeline {
                since: at,
                position: self.position,
                ..Default::default()
            }));
            if self.playing && len > 0. && self.speed > 0. {
                history.close(instant);
            }
            history.since = instant;
            self.advance(instant - at, len, events);
            self.command(action.play, len);
            self.audible_since = instant;
            self.timeline.as_mut().unwrap().position = self.position;
            at = instant;
        }
        let was_playing = self.playing;
        let before = self.position;
        self.advance(end - at, len, events);
        if was_playing && !self.playing && self.speed > 0. {
            // An Ended event may land between samples. Include the final
            // playable sample and keep silence after it, even on a long tick.
            let begin = self.bounds(len).0[0];
            let finish = at + (self.position - before.max(begin)).max(0.) / self.speed;
            if finish > end - 0.1 {
                let history = self.timeline.get_or_insert_with(|| {
                    // Backfill earlier ticks for a continuously playing sound.
                    // The playback-region check discards samples before begin.
                    let since = (end - 0.1).max(self.audible_since);
                    Box::new(Timeline {
                        since,
                        position: before.max(begin) + (since - at) * self.speed,
                        ..Default::default()
                    })
                });
                history.close((finish * RATE).ceil() / RATE);
                history.since = finish;
            }
        }
        if let Some(history) = &mut self.timeline {
            while history.spans.front().is_some_and(|span| span.end <= end - 0.1) {
                history.spans.pop_front();
            }
            if history.since <= end - 0.1 && history.spans.is_empty() && self.actions.is_empty() {
                self.timeline = None;
            }
        }
    }
}
#[derive(Default)]
pub(super) struct Mixer {
    window: Option<Rc<analysis::Window>>,
    dynamics: Vec<analysis::Cursor>,
    next_id: u64,
    last_header: u64,
    pub(super) prune: bool,
    assets: HashMap<String, Asset>,
    players: HashMap<String, Player>,
}
// A recording, its temporary URI and a player can all hold the same PCM.
// The decoder budget is process-wide and cannot be charged to this VM.
pub(super) fn storage_bytes(lua: &Lua, mixer: Option<&Mixer>) -> usize {
    use std::mem::size_of;
    let mut seen = HashSet::new();
    let mut pcm_bytes = recording::history_bytes(lua) + streams::storage_bytes(lua);
    let mut count = |pcm: &Rc<audio_samples::Pcm>| {
        if seen.insert(Rc::as_ptr(pcm)) {
            pcm_bytes += size_of::<audio_samples::Pcm>() + pcm.samples.capacity() * size_of::<i16>();
        }
    };
    recording::visit_samples(lua, &mut count);
    speech::visit_samples(lua, &mut count);
    let Some(m) = mixer else { return pcm_bytes };
    let mut bytes = size_of::<Mixer>()
        + m.assets.capacity() * size_of::<(String, Asset)>()
        + m.players.capacity() * size_of::<(String, Player)>();
    for (id, asset) in &m.assets {
        bytes += id.capacity();
        if let Some(pcm) = &asset.samples { count(pcm); }
    }
    for (id, player) in &m.players {
        bytes += id.capacity() + player.uri.capacity() + player.actions.capacity() * size_of::<Action>();
        if let Some(history) = &player.timeline {
            bytes += size_of::<Timeline>() + history.spans.capacity() * size_of::<Span>();
        }
    }
    bytes + pcm_bytes + m.window.as_ref().map_or(0, |w| w.storage_bytes())
        + m.dynamics.capacity() * size_of::<analysis::Cursor>()
        + m.dynamics.iter().map(|c| c.storage_bytes(m.window.as_ref())).sum::<usize>()
}

impl Mixer {
    pub(super) fn request_sound(&mut self, lua: &Lua, uri: &str) {
        let asset = self.assets.entry(uri.to_owned()).or_default();
        self.prune = true;
        asset.request(lua, uri);
    }

    pub(super) fn sound_duration(&self, uri: &str) -> Result<Option<f64>, mpsc::TryRecvError> {
        match self.assets.get(uri) {
            Some(a) if a.duration > 0. => Ok(Some(a.duration)),
            Some(a) if !a.failed => Err(mpsc::TryRecvError::Empty),
            _ => Ok(None),
        }
    }

    fn transport(&self, id: &str) -> (bool, f64, f64) {
        let Some(player) = self.players.get(id) else { return Default::default() };
        let length = self.assets.get(&player.uri).map_or(0., |a| a.duration);
        (player.active(), player.position, length)
    }

    fn invalidate_windows(&mut self) {
        self.window = None;
        for cursor in &mut self.dynamics {
            cursor.invalidate();
        }
    }

    pub(super) fn pending_uris(&self) -> impl Iterator<Item = &str> {
        self.assets.iter().filter_map(|(uri, asset)| {
            (asset.pending.is_some() || asset.waiting).then_some(uri.as_str())
        })
    }

    pub(super) fn status(&self, lua: &Lua, uri: &str) -> Option<content_status::Status> {
        let asset = self.assets.get(uri)?;
        if asset.revision.is_some_and(|r| r != crate::rust_host::source_helpers::workspace_revision(lua, uri)) {
            return None;
        }
        Some(asset.status())
    }
}

fn one(v: Value) -> mlua::Result<MultiValue> {
    Ok(MultiValue::from_vec(vec![v]))
}
fn instantiated(ctx: &WorldRef, id: &str) -> bool {
    let w = ctx.borrow();
    let mut next = w.nodes.parent(id).flatten();
    for _ in 0..256 {
        let Some(node) = next else { return false };
        if w.nodes.live_class_name(&node) == Some("DataModel") {
            return true;
        }
        next = w.nodes.parent(&node).flatten();
    }
    false
}
pub(super) fn ensure(lua: &Lua, ctx: &WorldRef, id: &str, force: bool, analysis: bool) -> mlua::Result<()> {
    let mut store = ensure_store(lua);
    let now = store.clock;
    let m = store.mixer.get_or_insert_with(Default::default);
    let old = m.players.get(id);
    if old.is_none() && m.players.len() >= 4096 {
        return Err(err("too many audio players"));
    }
    let uri = reference(ctx, id);
    let mut entering = false;
    if old.is_none_or(|p| p.uri != uri) {
        let mut p = Player {
            uri: uri.clone(),
            playing: old.is_none() && flag(ctx, id, "IsPlaying", false),
            position: if old.is_none() {
                num(ctx, id, "TimePosition", 0.).max(0.)
            } else {
                0.
            },
            entered: old.is_some_and(|p| p.entered),
            ..Default::default()
        };
        p.settings(ctx, id);
        m.invalidate_windows();
        m.prune = true;
        m.players.insert(id.to_owned(), p);
    }
    let p = m.players.get_mut(id).unwrap();
    if !p.entered && instantiated(ctx, id) {
        p.entered = true;
        entering = flag(ctx, id, "AutoPlay", false)
            && ctx.borrow().nodes.get(id).is_some_and(|n| !n.server_owned);
    }
    if entering && !p.playing {
        p.audible_since = now;
        p.playing = true;
    }
    p.requested |= force || p.playing || flag(ctx, id, "AutoLoad", true);
    if !uri.is_empty() && p.requested {
        let asset = m.assets.entry(uri.clone()).or_default();
        asset.demand |= analysis;
        if analysis {
            asset.last_read = now;
        }
        asset.request(lua, &uri);
    }
    Ok(())
}
fn command(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
    play: bool,
) -> mlua::Result<MultiValue> {
    let at = args
        .front()
        .filter(|v| !v.is_nil())
        .map(number_value)
        .transpose()?
        .map(clock);
    ensure(lua, ctx, id, play, false)?;
    let mut store = ensure_store(lua);
    let now = clock(store.clock);
    let m = store.mixer.as_deref_mut().unwrap();
    m.invalidate_windows();
    let p = m.players.get_mut(id).unwrap();
    let was = p.active();
    let mut ret = Value::Nil;
    let len = m.assets.get(&p.uri).map_or(0., |a| a.duration);
    if let Some(at) = at {
        if p.actions.len() >= 512 {
            return Err(err("too many scheduled audio actions"));
        }
        m.next_id = m.next_id.wrapping_add(1).max(1);
        let aid = m.next_id;
        ret = Value::Number(aid as f64);
        if at > now {
            if p.playing && p.timeline.is_none() {
                p.timeline = Some(Box::new(Timeline {
                    since: now,
                    position: p.position,
                    ..Default::default()
                }));
            }
            let index = p.actions.partition_point(|a| a.at > at);
            p.actions.insert(index, Action { at, id: aid, play });
        } else {
            p.timeline = None;
            p.command(play, len);
        }
    } else {
        p.timeline = None;
        p.command(play, len);
    }
    let changed = was != p.active();
    drop(store);
    if changed {
        world::emit_property_changed(lua, ctx, id, "IsPlaying")?;
    }
    one(ret)
}
fn cancel(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let Some(value) = args.front().filter(|v| !v.is_nil()) else {
        return one(Value::Boolean(false));
    };
    let aid = number_value(value)? as u64;
    let mut store = ensure_store(lua);
    let Some(p) = store.mixer.as_mut().and_then(|m| m.players.get_mut(id)) else {
        return one(Value::Boolean(false));
    };
    let was = p.active();
    let before = p.actions.len();
    p.actions.retain(|a| a.id != aid);
    let found = p.actions.len() != before;
    let changed = was != p.active();
    drop(store);
    if changed {
        world::emit_property_changed(lua, ctx, id, "IsPlaying")?;
    }
    one(Value::Boolean(found))
}

fn getter(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<Option<Value>> {
    ensure(lua, ctx, id, false, false)?;
    let store = ensure_store(lua);
    let m = store.mixer.as_ref().unwrap();
    let p = &m.players[id];
    let len = m.assets.get(&p.uri).map_or(0., |a| a.duration);
    Ok(Some(match key {
        "TimeLength" => Value::Number(len),
        "TimePosition" => Value::Number(p.position),
        "IsReady" => Value::Boolean(len > 0.),
        "IsPlaying" => Value::Boolean(p.active()),
        "Asset" | "AssetId" => Value::String(lua.create_string(&p.uri)?),
        _ => return Ok(None),
    }))
}
fn setter(lua: &Lua, ctx: &WorldRef, id: &str, key: &str, value: Value) -> mlua::Result<bool> {
    if ctx.borrow().nodes.class_name(id) != Some(PLAYER) {
        return Ok(false);
    }
    let raw = match key {
        "Asset" | "AssetId" => {
            let Value::String(s) = value else {
                return Err(err("AudioPlayer asset must be a string"));
            };
            json!(s.to_str()?.as_ref())
        }
        "AudioContent" => {
            let raw = values::to_json(lua, &value)?;
            if raw.get("$content").is_none() {
                return Err(err("Expected Content"));
            }
            raw
        }
        "PlaybackSpeed" => json!(number_value(&value)?.clamp(0., 20.)),
        "Volume" => json!(number_value(&value)?.clamp(0., 10.)),
        "TimePosition" => json!(number_value(&value)?.max(0.)),
        "Looping" | "AutoLoad" | "AutoPlay" => {
            let Value::Boolean(v) = value else {
                return Err(err("expected boolean"));
            };
            json!(v)
        }
        "PlaybackRegion" | "LoopRegion" => {
            let raw = values::to_json(lua, &value)?;
            if parse_number_range_payload(&raw["$number_range"]).is_none() {
                return Err(err("expected NumberRange"));
            }
            raw
        }
        _ => return Err(err(format!("AudioPlayer.{key} is read-only"))),
    };
    let asset = matches!(key, "Asset" | "AssetId" | "AudioContent");
    // Asset listeners may read the player and refresh its mixer entry
    // during the write. Capture transport before any callbacks can run.
    let previous = asset.then(|| {
        ensure_store(lua).mixer.as_ref().map(|m| m.transport(id)).unwrap_or_default()
    });
    if asset {
        let address = reflection::as_address(raw.clone());
        let old_address = reference(ctx, id);
        let old_content = world::get_property(ctx, id, "AudioContent")
            .map(reflection::as_content)
            .unwrap_or_else(|_| reflection::as_content(json!(old_address)));
        let content = if key == "AudioContent" {
            raw.clone()
        } else {
            reflection::as_content(address.clone())
        };
        // Write only one side of the reflected pair. Writing both clears
        // the first override and loses the previous value for comparison.
        if key == "AudioContent" {
            world::set_property(lua, ctx, id, key, content.clone())?;
        } else {
            world::set_property(lua, ctx, id, "Asset", address.clone())?;
        }
        world::set_engine_property(ctx, id, "AssetId", address.clone(), None)?;
        if address.as_str() != Some(old_address.as_str()) {
            if key == "AudioContent" {
                world::emit_property_changed_direct(lua, ctx, id, "Asset")?;
            }
            world::emit_property_changed_direct(lua, ctx, id, "AssetId")?;
        }
        if key != "AudioContent" && old_content != content {
            world::emit_property_changed_direct(lua, ctx, id, "AudioContent")?;
        }
    } else {
        world::set_property(lua, ctx, id, key, raw.clone())?;
    }
    ensure(lua, ctx, id, false, false)?;
    let mut store = ensure_store(lua);
    let now = clock(store.clock);
    let mixer = store.mixer.as_mut().unwrap();
    mixer.invalidate_windows();
    let p = mixer.players.get_mut(id).unwrap();
    if matches!(key, "TimePosition" | "PlaybackSpeed" | "Looping" | "PlaybackRegion" | "LoopRegion") {
        p.timeline = None;
    }
    if key == "TimePosition" {
        p.audible_since = now;
        p.position = raw.as_f64().unwrap();
    }
    p.settings(ctx, id);
    if let Some((playing, position, length)) = previous {
        let (active, _, duration) = mixer.transport(id);
        if duration > 0. && !mixer.players[id].ready {
            // A cached asset is ready synchronously. Consume that transition
            // here so the next mixer update cannot announce it a second time.
            let player = mixer.players.get_mut(id).unwrap();
            player.ready = true;
            if player.playing {
                player.audible_since = now;
                player.command(true, duration);
            }
        }
        let at = mixer.players[id].position;
        drop(store);
        for (name, changed) in [
            ("IsPlaying", playing != active),
            ("TimePosition", position != at),
            ("TimeLength", length != duration),
            ("IsReady", (length > 0.) != (duration > 0.)),
        ] {
            if changed && ctx.borrow().nodes.is_live(id) {
                world::emit_property_changed_direct(lua, ctx, id, name)?;
            }
        }
    }
    Ok(true)
}

fn waveform(lua: &Lua, ctx: &WorldRef, _: &str) -> mlua::Result<Option<Value>> {
    const KEY: &str = "Rove.AudioWaveform";
    if let Some(f) = lua.named_registry_value::<Option<Function>>(KEY)? {
        return Ok(Some(Value::Function(f)));
    }
    let weak = Rc::downgrade(ctx);
    let begin = lua.create_function(move |lua, (player, range, n): (Value, Value, Value)| {
        let ctx = weak.upgrade().ok_or_else(|| err("world was released"))?;
        let id = world::instance_id_in(&player, &ctx)
            .filter(|id| world::is_a(&ctx, id, PLAYER))
            .ok_or_else(|| err("expected AudioPlayer"))?;
        let raw = values::to_json(lua, &range)?;
        let [a, b] = parse_number_range_payload(&raw["$number_range"])
            .ok_or_else(|| err("expected NumberRange"))?;
        let count = number_value(&n)?;
        if count < 1. || count > 262144. || count.fract() != 0. {
            return Err(err("sample count must be an integer in 1..262144"));
        }
        ensure(lua, &ctx, &id, true, true)?;
        let uri = reference(&ctx, &id);
        let end = Instant::now() + Duration::from_secs(35);
        lua.create_function(move |lua, ()| {
            let mut store = ensure_store(lua);
            let now = store.clock;
            let Some(m) = store.mixer.as_mut() else {
                return Ok(Some(lua.create_table()?));
            };
            if Instant::now() > end || m.players.get(&id).is_none_or(|p| p.uri != uri) {
                return Ok(Some(lua.create_table()?));
            }
            let Some(asset) = m.assets.get_mut(&uri) else {
                return Ok(Some(lua.create_table()?));
            };
            asset.poll(lua, &uri, now);
            if let Some(pcm) = &asset.samples {
                asset.last_read = now;
                let values = pcm.waveform(a, b, count as usize);
                drop(store);
                return lua.create_sequence_from(values).map(Some);
            }
            if asset.failed || asset.analysis_failed {
                return Ok(Some(lua.create_table()?));
            }
            Ok(None)
        })
    })?;
    let factory = lua
        .load(
            r#"return function(begin)
        local canYield, wait = coroutine.isyieldable, task and task.wait
        return function(self, timeRange, count)
            local poll=begin(self,timeRange,count)
            while true do
                local samples=poll()
                if samples then return samples end
                if not wait or not canYield() then return {} end
                wait()
            end
        end
    end"#,
        ).set_name("=[C]")
        .eval::<Function>()?;
    let f = factory.call::<Function>(begin)?;
    lua.set_named_registry_value(KEY, &f)?;
    Ok(Some(Value::Function(f)))
}

pub(super) fn install(ctx: &WorldRef) {
    recording::install(ctx);
    streams::install(ctx);
    reverb::install(ctx);
    world::register_keyed_setter(ctx, "Pitch", pitch::setter);
    for key in ["Rate", "Mix", "Depth"] {
        world::register_keyed_setter(ctx, key, echo::set_modulation);
    }
    for key in ["DelayTime", "RampTime", "Feedback", "DryLevel", "WetLevel"] {
        world::register_keyed_setter(ctx, key, echo::setter);
    }
    for key in ["Attack", "Release", "MaxLevel", "Threshold", "Ratio", "MakeupGain"] {
        world::register_keyed_setter(ctx, key, filter::set_dynamics);
    }
    world::register_keyed_setter(ctx, "Level", filter::set_distortion);
    for key in ["Depth", "Duty", "Frequency", "Shape", "Skew", "Square"] {
        world::register_keyed_setter(ctx, key, filter::set_tremolo);
    }
    for key in ["LowGain", "MidGain", "HighGain", "MidRange"] {
        world::register_keyed_setter(ctx, key, filter::set_equalizer);
    }
    world::register_method(ctx, "SoundService", "GetMixerTime", |lua, _, _, _| {
        one(Value::Number(clock(ensure_store(lua).clock)))
    });
    world::register_method(ctx, PLAYER, "Play", |lua, ctx, id, args| {
        command(lua, ctx, id, args, true)
    });
    world::register_method(ctx, PLAYER, "Stop", |lua, ctx, id, args| {
        command(lua, ctx, id, args, false)
    });
    world::register_method(ctx, PLAYER, "Cancel", cancel);
    world::register_class_keyed_getter(ctx, PLAYER, "GetWaveformAsync", |lua, ctx, id, _| {
        waveform(lua, ctx, id)
    });
    for key in [
        "IsReady",
        "IsPlaying",
        "TimeLength",
        "TimePosition",
        "Asset",
        "AssetId",
    ] {
        world::register_class_keyed_getter(ctx, PLAYER, key, getter);
    }
    for key in [
        "Asset",
        "AssetId",
        "AudioContent",
        "IsReady",
        "IsPlaying",
        "TimeLength",
        "TimePosition",
        "Volume",
        "PlaybackSpeed",
        "Looping",
        "AutoLoad",
        "AutoPlay",
        "PlaybackRegion",
        "LoopRegion",
    ] {
        world::register_keyed_setter(ctx, key, setter);
    }
    world::register_method(ctx, ANALYZER, "GetSpectrum", analysis::spectrum);
    for key in ["PeakLevel", "RmsLevel"] {
        world::register_class_keyed_getter(ctx, ANALYZER, key, analysis::level);
    }
}

// Freeze decoder results before recording the upcoming interval. Transport
// and the recorder must see the same samples, even on the first ready tick.
pub(super) fn prepare(lua: &Lua, elapsed: f64) -> Vec<(String, content_status::Status)> {
    let mut status = Vec::new();
    let mut store = ensure_store(lua);
    let end = clock(store.clock + elapsed);
    let Some(m) = store.mixer.as_mut() else { return status };
    let mut invalidated = false;
    for (uri, a) in &mut m.assets {
        if a.revision.is_some() {
            a.refresh_workspace(lua, uri);
            if std::mem::take(&mut a.replaced) {
                invalidated = true;
                a.request(lua, uri);
                status.push((uri.clone(), a.status()));
                // Let listeners see the invalidation before polling the new decoder.
                continue;
            }
        }
        if a.pending.is_none()
            && a.samples.is_none()
            && (a.failed || a.duration > 0. && (!a.demand || a.analysis_failed))
        {
            continue;
        }
        // Retry a full decoder pool only once per mixer tick.
        a.waiting = false;
        let before = a.status();
        a.poll(lua, uri, end);
        if a.status() != before {
            status.push((uri.clone(), a.status()));
        }
    }
    if invalidated { m.invalidate_windows(); }
    status
}

pub(super) fn step(lua: &Lua, ctx: &WorldRef, elapsed: f64, status: Vec<(String, content_status::Status)>) -> mlua::Result<()> {
    let mut store = ensure_store(lua);
    let start = clock(store.clock);
    let end = clock(store.clock + elapsed);
    let Store { mixer, sounds, .. } = &mut *store;
    let Some(m) = mixer.as_mut() else {
        return Ok(());
    };
    m.window = None;
    let mut notices = Vec::new();
    let w = ctx.borrow();
    let header = w.nodes.header_epoch();
    let edited = header != m.last_header;
    m.dynamics.retain(|c| c.fresh(end) && (!edited || w.nodes.is_live(c.id())));
    m.last_header = header;
    if edited {
        let previous = m.players.len();
        m.players.retain(|id, _| w.nodes.is_live(id));
        m.prune |= previous != m.players.len();
    }
    drop(w);
    if m.players.is_empty() && !sounds.iter().any(|s| s.mixer_pending || s.meter.is_some()) {
        // A downstream effect can still have delayed samples even after
        // its last input disappears. Only keep the live analyzer histories.
        if m.dynamics.is_empty() {
            store.mixer = None;
        } else if m.prune {
            m.assets = HashMap::new();
            m.players = HashMap::new();
            m.prune = false;
        }
        return Ok(());
    }
    if m.prune {
        let used: HashSet<_> = m.players.values().map(|p| p.uri.as_str())
            .chain(sounds.iter().filter(|s| s.mixer_pending || s.meter.is_some()).map(|s| s.asset.as_str())).collect();
        m.assets.retain(|uri, _| used.contains(uri.as_str()));
        m.prune = false;
    }
    let mut events = Vec::new();
    for (id, p) in &mut m.players {
        let was = p.active();
        if edited && !p.entered && instantiated(ctx, id) {
            p.entered = true;
            if flag(ctx, id, "AutoPlay", false)
                && ctx.borrow().nodes.get(id).is_some_and(|n| !n.server_owned)
            {
                p.playing = true;
                if !p.uri.is_empty() {
                    m.assets
                        .entry(p.uri.clone())
                        .or_default()
                        .request(lua, &p.uri);
                }
            }
        }
        if p.ready && m.assets.get(&p.uri).is_some_and(|a| a.duration == 0.) {
            p.ready = false;
            p.timeline = None;
            notices.push((id.clone(), "TimeLength", true));
            notices.push((id.clone(), "IsReady", true));
        }
        if p.ready && !p.playing && p.actions.is_empty() && p.timeline.is_none() {
            continue;
        }
        let asset = m.assets.get(&p.uri);
        if asset.is_some_and(|a| a.failed) {
            // Failure is terminal for this asset, unlike a busy decoder or
            // missing analysis samples. Do not let a queued Play revive it.
            p.playing = false;
            p.actions = Vec::new();
            p.timeline = None;
            if was {
                notices.push((id.clone(), "IsPlaying", true));
            }
            continue;
        }
        let len = asset.map_or(0., |a| a.duration);
        if !p.ready && len > 0. {
            p.ready = true;
            notices.push((id.clone(), "TimeLength", true));
            notices.push((id.clone(), "IsReady", true));
            if p.playing {
                p.audible_since = start;
                p.command(true, len);
                if let Some(history) = &mut p.timeline {
                    history.since = start;
                    history.position = p.position;
                }
            }
        }
        if !p.playing && p.actions.is_empty() && p.timeline.is_none() {
            continue;
        }
        p.tick(start, end, len, &mut events);
        if p.active() != was {
            notices.push((id.clone(), "IsPlaying", true));
        }
        for event in events.drain(..) {
            notices.push((id.clone(), event, false));
        }
    }
    drop(store);
    for (uri, state) in status {
        content_status::publish(lua, ctx, &uri, state)?;
    }
    for (id, key, prop) in notices {
        if prop {
            world::emit_property_changed_direct(lua, ctx, &id, key)?;
        } else {
            signals::fire(lua, ctx, &id, key, MultiValue::new())?;
        }
    }
    Ok(())
}
