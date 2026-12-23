//! Instance-based animation timelines use the same clip registry as AnimationTrack.
use super::*;

#[derive(Default)]
pub(super) struct Player {
    content: Json,
    pub(super) timeline: String,
    pub(super) graph: Option<animation_parameters::GraphSource>,
    pub(super) priority: Option<i32>,
    pub(super) posing: bool,
    pending: bool,
    playing: bool,
    ended: bool,
    published_position: f64,
    failed: bool,
    images: Option<mlua::Table>,
    image_revision: u64,
    image_record_revision: u64,
}

impl Player {
    fn image_clip(&self, params: Option<&mlua::Table>) -> mlua::Result<Option<mlua::Table>> {
        let Some(image) = &self.images else {
            return Ok(None);
        };
        let name = params
            .map(|p| p.raw_get::<Option<mlua::LuaString>>("Clip"))
            .transpose()?
            .flatten()
            .or(image.raw_get("first")?);
        let Some(name) = name else { return Ok(None) };
        image.raw_get::<mlua::Table>("clips")?.raw_get(name)
    }

    fn image_frames(&self, params: Option<&mlua::Table>) -> mlua::Result<Option<mlua::Table>> {
        self.image_clip(params)?
            .map(|clip| clip.raw_get("ends"))
            .transpose()
    }

    fn sources(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.timeline).chain(
            self.graph
                .as_ref()
                .and_then(|g| g.blend.as_ref())
                .into_iter()
                .flat_map(|b| b.stops.iter().skip(1).map(|(_, id, _)| id)),
        )
    }
}

// Run after the whole response batch has been committed, without holding
// a playback store borrow while publishing properties or firing signals.
pub(super) fn failed_inputs(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    let mut store = ensure_store(lua);
    let Store {
        players,
        animation_errors,
        ..
    } = &mut *store;
    let mut stopped = Vec::new();
    for (id, player) in players {
        if player.images.is_some()
            || player.failed
            || !player.sources().any(|s| animation_errors.contains_key(s))
        {
            continue;
        }
        player.failed = true;
        player.pending = false;
        if player.posing {
            player.posing = false;
            player.playing = false;
            if ctx.borrow().nodes.is_live(id)
                && world::stored_property(ctx, id, "AnimationContent").unwrap_or_default()
                    == player.content
            {
                stopped.push(id.clone());
            }
        }
    }
    drop(store);
    stopped.sort_unstable();
    for id in stopped {
        publish(lua, ctx, &id, false, 0.)?;
        playback_event(lua, ctx, &id, "Stopped", vec![])?;
    }
    Ok(())
}

fn flag(ctx: &WorldRef, id: &str, key: &str, default: bool) -> bool {
    world::stored_property(ctx, id, key)
        .and_then(|v| v.as_bool())
        .unwrap_or(default)
}

fn number(ctx: &WorldRef, id: &str, key: &str, default: f64) -> f64 {
    world::stored_property(ctx, id, key)
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

fn sync(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<()> {
    let content = world::stored_property(ctx, id, "AnimationContent").unwrap_or_default();
    let revision = ctx.borrow().snapshot.asset_revision(world::world_snapshot_meta::AssetKind::AnimatedImage);
    if ensure_store(lua)
        .players
        .get(id)
        .is_some_and(|p| p.content == content && p.image_revision == revision)
    {
        return Ok(());
    }
    let reference = if let Some(s) = content.as_str() {
        s.to_owned()
    } else if content["$content"]["source_type"] == 1 {
        let value = world::value_from_json(lua, ctx, &content)?;
        crate::rust_host::misc_values::content_uri(lua, Some(&value))?
            .map(|s| s.to_string_lossy())
            .unwrap_or_default()
    } else {
        String::new()
    };
    let record_revision = content_status::revision(
        ctx, world::world_snapshot_meta::AssetKind::AnimatedImage, &reference,
    );
    // Avoid cloning and converting all the frame data on unrelated patches.
    if let Some(p) = ensure_store(lua).players.get_mut(id).filter(|p| {
        p.content == content && p.images.is_some() && p.image_record_revision == record_revision
    }) {
        p.image_revision = revision;
        return Ok(());
    }
    // A bad host record must not abort the frame pump or turn an image
    // into a request to the skeletal clip loader.
    let (images, invalid_image) =
        match crate::rust_host::engine_methods::animated_image_clips(lua, ctx, &reference) {
            Ok(images) => (images, false),
            Err(mlua::Error::RuntimeError(message)) => {
                crate::rust_host::source_helpers::engine_warning(lua, ctx, &message)?;
                (None, true)
            }
            Err(error) => return Err(error),
        };
    let mut store = ensure_store(lua);
    if images.is_none() && !invalid_image {
        if let Some(p) = store.players.get_mut(id).filter(|p| p.content == content && p.images.is_none() && !p.failed) {
            p.image_revision = revision;
            return Ok(());
        }
    }
    let graph = store.local_graphs.get(&reference).and_then(|g| g.source());
    let resume_image = store.players.get(id)
        .filter(|old| old.content == content && old.images.is_some() && images.is_some())
        .map(|old| old.playing);
    if let (Some(image), Some(params)) = (&images, store.player_parameters.get(id)) {
        if let Some(selected) = params.raw_get::<Option<mlua::LuaString>>("Clip")? {
            if !image.raw_get::<mlua::Table>("clips")?.contains_key(selected)? {
                params.raw_set("Clip", Value::Nil)?;
            }
        }
    }
    let priority = store
        .local_graphs
        .get(&reference)
        .and_then(|g| g.properties.get("Priority")?["$enum"]["value"].as_i64())
        .and_then(|v| i32::try_from(v).ok());
    let timeline = graph.as_ref().map_or(reference, |g| g.id.clone());
    let mut player = Player {
        content,
        timeline,
        graph,
        priority,
        images,
        image_revision: revision,
        image_record_revision: record_revision,
        ..Player::default()
    };
    let failed = player.images.is_none()
        && player
            .sources()
            .any(|s| store.animation_errors.contains_key(s));
    player.failed = invalid_image || failed;
    player.pending = !player.failed && player.images.is_none();
    player.playing = !player.failed && !player.timeline.is_empty()
        && resume_image.unwrap_or_else(|| flag(ctx, id, "AutoPlay", true));
    player.posing = player.playing && player.images.is_none();
    let interrupted = invalid_image && store.players.get(id).is_some_and(|old| {
        old.content == player.content && old.images.is_some() && old.playing
    });
    let replaced = store.players.insert(id.to_owned(), player).is_some();
    drop(store);
    if replaced {
        ctx.borrow_mut().animated_frames.remove(id);
    }
    let reset_frame = replaced && number(ctx, id, "CurrentFrame", 0.) != 0.;
    if reset_frame {
        world::set_engine_property(ctx, id, "CurrentFrame", json!(0), None)?;
    }
    if interrupted {
        publish(lua, ctx, id, false, 0.)?;
    }
    if reset_frame {
        world::emit_property_changed(lua, ctx, id, "CurrentFrame")?;
    }
    if interrupted {
        playback_event(lua, ctx, id, "Stopped", vec![])?;
    } else if replaced && number(ctx, id, "TimePosition", 0.) != 0. {
        world::set_engine_property(ctx, id, "TimePosition", json!(0.), None)?;
        world::emit_property_changed(lua, ctx, id, "TimePosition")?;
    }
    Ok(())
}

fn publish(lua: &Lua, ctx: &WorldRef, id: &str, playing: bool, position: f64) -> mlua::Result<()> {
    let changed = flag(ctx, id, "IsPlaying", false) != playing;
    let moved = number(ctx, id, "TimePosition", 0.) != position;
    if moved {
        world::set_engine_property(ctx, id, "TimePosition", json!(position), None)?;
    }
    if changed {
        world::set_engine_property(ctx, id, "IsPlaying", json!(playing), None)?;
    }
    if changed {
        world::emit_property_changed(lua, ctx, id, "IsPlaying")?;
    }
    if moved {
        world::emit_property_changed(lua, ctx, id, "TimePosition")?;
    }
    Ok(())
}

pub(super) fn image_parameter(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    name: &mlua::LuaString,
    set: Option<&Value>,
) -> mlua::Result<Option<Value>> {
    let key = name.as_bytes();
    if !matches!(&*key, b"CurrentFrame" | b"Clip") || !ctx.borrow().nodes.is_live(id) {
        return Ok(None);
    }
    sync(lua, ctx, id)?;
    let store = ensure_store(lua);
    let player = &store.players[id];
    let Some(image) = &player.images else {
        return Ok(None);
    };
    let params = store.player_parameters.get(id);
    if &*key == b"Clip" {
        if let Some(value) = set {
            if !value.is_nil()
                && (!matches!(value, Value::String(_))
                    || !image
                        .raw_get::<mlua::Table>("clips")?
                        .contains_key(value.clone())?)
            {
                return Err(err("Unknown animated image clip"));
            }
            return Ok(None);
        }
        let selected = params
            .map(|p| p.raw_get::<Value>("Clip"))
            .transpose()?
            .unwrap_or(Value::Nil);
        return Ok(Some(if selected.is_nil() {
            image.raw_get("first")?
        } else {
            selected
        }));
    }
    let Some(ends) = player.image_frames(params)? else {
        return Ok(Some(Value::Nil));
    };
    if let Some(value) = set {
        let index = match value {
            Value::Nil => 1,
            Value::Integer(n) => *n as usize,
            Value::Number(n) if n.fract() == 0. => *n as usize,
            _ => return Err(err("Expected a frame index")),
        };
        if index == 0 || index > ends.raw_len() {
            return Err(err("Frame index out of bounds"));
        }
        let position = if index == 1 {
            0.
        } else {
            ends.raw_get::<f64>(index - 1)?
        };
        drop(store);
        publish(lua, ctx, id, flag(ctx, id, "IsPlaying", false), position)?;
        return Ok(Some(Value::Nil));
    }
    Ok(Some(Value::Integer(
        frame_at(&ends, number(ctx, id, "TimePosition", 0.))? as _,
    )))
}

fn frame_at(ends: &mlua::Table, position: f64) -> mlua::Result<usize> {
    let (mut lo, mut hi) = (1, ends.raw_len());
    while lo < hi {
        let mid = (lo + hi) / 2;
        if position < ends.raw_get::<f64>(mid)? {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    Ok(lo)
}

pub(super) fn install(ctx: &WorldRef) {
    for method in ["Play", "Pause", "Stop"] {
        world::register_method_closure(ctx, "AnimationPlayer", method, move |lua, ctx, id, _| {
            if !ctx.borrow().nodes.is_live(id) {
                return Ok(MultiValue::new());
            }
            sync(lua, ctx, id)?;
            let mut position = number(ctx, id, "TimePosition", 0.);
            let mut store = ensure_store(lua);
            let Some(p) = store.players.get(id) else {
                return Ok(MultiValue::new());
            };
            let stopped = method == "Stop" && !p.ended && (p.playing || position != 0.);
            if method == "Play" && p.ended {
                let frames = p.image_frames(store.player_parameters.get(id))?;
                let duration = frames
                    .as_ref()
                    .map(|t| t.raw_get::<f64>(t.raw_len()))
                    .transpose()?;
                if let Some(length) = duration.or_else(|| {
                    store
                        .animation_clips
                        .get(&p.timeline)
                        .and_then(|clip| timeline_length(clip, p.graph.as_ref()))
                }) {
                    let speed = number(ctx, id, "Speed", 1.);
                    if speed > 0. && position >= length {
                        position = 0.;
                    }
                    if speed < 0. && position <= 0. {
                        position = length;
                    }
                }
            }
            let p = store.players.get_mut(id).unwrap();
            if method == "Stop" || (method == "Play" && p.ended) {
                if let Some(g) = &p.graph {
                    g.reset_clock();
                }
            }
            if method != "Pause" {
                p.ended = false;
            }
            p.playing = method == "Play" && !p.failed;
            if method != "Pause" {
                p.posing = p.playing && p.images.is_none();
            }
            let active = p.playing && flag(ctx, id, "Enabled", true);
            drop(store);
            publish(
                lua,
                ctx,
                id,
                active,
                if method == "Stop" { 0. } else { position },
            )?;
            if stopped {
                playback_event(lua, ctx, id, "Stopped", vec![])?;
            }
            Ok(MultiValue::new())
        });
    }
}

pub(super) fn step(lua: &Lua, ctx: &WorldRef, elapsed: f64) -> mlua::Result<()> {
    if ctx.borrow().nodes.static_class_count(&["AnimationPlayer"]) == 0 {
        return Ok(());
    }
    let ids = ctx.borrow().nodes.class_ids("AnimationPlayer");
    for id in ids {
        if !ctx.borrow().nodes.is_live(&id) {
            continue;
        }
        sync(lua, ctx, &id)?;
        let mut store = ensure_store(lua);
        let Some(p) = store.players.get(&id) else {
            continue;
        };
        let active = p.playing && flag(ctx, &id, "Enabled", true);
        let mut requested = Vec::new();
        if active && p.pending {
            requested = p
                .sources()
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 512
                        && !store.knows_animation(s)
                })
                .cloned()
                .collect::<Vec<_>>();
            // Frame limits defer work, but the registry is session-long.
            // Don't partially enqueue a graph or retry it on every tick.
            if !store.can_queue(requested.iter().map(String::as_str)) {
                let player = store.players.get_mut(&id).unwrap();
                player.pending = false;
                player.failed = true;
                player.playing = false;
                player.posing = false;
                drop(store);
                publish(lua, ctx, &id, false, 0.)?;
                playback_event(lua, ctx, &id, "Stopped", vec![])?;
                continue;
            }
            requested.retain(|source| request_animation(&mut store, ctx, source));
            store.players.get_mut(&id).unwrap().pending = false;
        }
        let p = &store.players[&id];
        let mut position = number(ctx, &id, "TimePosition", 0.);
        let offset = p.graph.as_ref().map(|g| &g.offset);
        if position != p.published_position {
            if let Some(g) = &p.graph {
                g.reset_clock();
                g.prepare_clock(0., store.player_parameters.get(&id));
            }
        }
        let mut ended = false;
        let clip = p.image_clip(store.player_parameters.get(&id))?;
        let frames = clip.as_ref().map(|clip| clip.raw_get::<mlua::Table>("ends")).transpose()?;
        if active && !p.timeline.is_empty() {
            let length = if let Some(ends) = &frames {
                Some(ends.raw_get::<f64>(ends.raw_len())?)
            } else if p.images.is_some() {
                None
            } else {
                store.animation_clips.get(&p.timeline).and_then(|clip| {
                    clip.touch(store.clock);
                    timeline_length(clip, p.graph.as_ref())
                })
            };
            if let Some(length) = length.filter(|n| *n > 0.) {
                let rate = p
                    .graph
                    .as_ref()
                    .map_or(1., |g| {
                        g.prepare_clock(position, store.player_parameters.get(&id));
                        g.rate(store.player_parameters.get(&id), &store.animation_clips)
                    });
                let delta = elapsed * number(ctx, &id, "Speed", 1.) * rate;
                let next = position + delta;
                if next.is_finite() {
                    if let Some(g)=&p.graph {
                        let mut consumed=0.;
                        for _ in 0..1024 {
                            // Preserve direction on the zero-time segment that
                            // starts a new input at an exact reverse boundary.
                            let left=(delta-consumed).copysign(delta);
                            let part=g.step_nodes(position+consumed,left,store.player_parameters.get(&id),&store.animation_clips);
                            if part==left && !g.pending_selection() { break; }
                            consumed+=part;
                        }
                    }
                }
                if next.is_finite() && delta != 0. {
                    if p.graph.as_ref().is_some_and(|g| g.single_once()) {
                        position = next.clamp(0., length);
                    } else if flag(ctx, &id, "Loop", true) {
                        position = next.rem_euclid(length);
                        if let Some(offset) = offset {
                            offset.set(offset.get() + (next - position));
                        }
                    } else {
                        ended = if delta > 0. {
                            next >= length
                        } else {
                            next <= 0.
                        };
                        position = next.clamp(0., length);
                    }
                }
            }
        }
        let image = p.images.clone();
        store.players.get_mut(&id).unwrap().published_position = position;
        if ended {
            let p = store.players.get_mut(&id).unwrap();
            p.playing = false;
            p.ended = true;
            p.posing = false;
        }
        drop(store);
        if let Some(image) = image {
            let mut index = 0;
            if let Some(ends) = frames {
                index = frame_at(&ends, position)?;
            }
            let uri = if let Some(clip) = clip.filter(|_| flag(ctx, &id, "Enabled", true)) {
                let row = clip
                    .raw_get::<mlua::Table>("rows")?
                    .raw_get::<mlua::Table>(index)?;
                image
                    .raw_get::<mlua::Table>("images")?
                    .raw_get::<Option<mlua::LuaString>>(row.raw_get::<mlua::LuaString>("FrameName")?)?
            } else {
                None
            };
            if let Some(uri) = uri {
                let uri = uri.to_str()?;
                let mut w = ctx.borrow_mut();
                if w.animated_frames.get(&id).is_none_or(|old| old != uri.as_ref()) {
                    w.animated_frames.insert(id.clone(), uri.to_owned());
                }
            } else {
                ctx.borrow_mut().animated_frames.remove(&id);
            }
            if number(ctx, &id, "CurrentFrame", 0.) != index as f64 {
                world::set_engine_property(ctx, &id, "CurrentFrame", json!(index), None)?;
                world::emit_property_changed(lua, ctx, &id, "CurrentFrame")?;
            }
        }
        for source in requested {
            content_status::publish(lua, ctx, &source, content_status::Status::Loading)?;
        }
        publish(lua, ctx, &id, active && !ended, position)?;
        if ended {
            playback_event(lua, ctx, &id, "Ended", vec![])?;
        }
    }
    Ok(())
}
