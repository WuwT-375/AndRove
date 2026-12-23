//! Resolve instance dependencies without creating tracks or starting playback.
use super::content_status::{self as status, Status};
use super::*;
use crate::rust_host::{editable, engine_methods};

enum Source {
    Animation,
    Player,
    AnimatedImage(bool),
    Sound(String),
    Audio(String),
    Image,
    Video,
    Document,
    Mesh,
    Unknown,
}

#[derive(Default)]
struct Batch {
    rows: Vec<(String, Source)>,
    index: HashMap<String, usize>,
    visited: HashSet<String>,
}

impl Batch {
    fn add(&mut self, uri: String, source: Source) -> mlua::Result<()> {
        if uri.is_empty() {
            return Ok(());
        }
        if let Some(&index) = self.index.get(&uri) {
            if matches!(self.rows[index].1, Source::Unknown) {
                self.rows[index].1 = source;
            }
        } else {
            if uri.len() > 512 || self.rows.len() >= 4096 {
                return Err(err("content request exceeds preload limits"));
            }
            self.index.insert(uri.clone(), self.rows.len());
            self.rows.push((uri, source));
        }
        Ok(())
    }

    fn include_graph_inputs(&mut self, lua: &Lua) -> mlua::Result<()> {
        let Some(store) = lua.app_data_ref::<Store>() else { return Ok(()) };
        if store.local_graphs.is_empty() { return Ok(()); }
        // Registered graphs are already resident, but their source clips
        // need not be. Follow the same connected inputs as playback. The
        // batch URI index bounds traversal and deduplicates shared windows.
        let mut cursor = 0;
        while cursor < self.rows.len() {
            let (uri, kind) = &self.rows[cursor];
            cursor += 1;
            if !matches!(kind, Source::Animation | Source::Unknown) { continue; }
            let Some(graph) = store.local_graphs.get(uri) else { continue };
            let Some(source) = graph.source() else { continue };
            self.add(source.id, Source::Animation)?;
            if let Some(blend) = source.blend {
                for (_, id, _) in blend.stops.into_iter().skip(1) {
                    self.add(id, Source::Animation)?;
                }
            }
        }
        Ok(())
    }

    fn node(&mut self, ctx: &WorldRef, id: &str) -> mlua::Result<()> {
        use crate::rust_host::reflection;
        let w = ctx.borrow();
        let Some(class) = w.nodes.class_name(id) else {
            return Ok(());
        };
        if class == "AudioPlayer" {
            return self.add(modern_audio::reference(ctx, id), Source::Audio(id.into()));
        }
        for &name in reflection::preload_fields(class) {
            let Ok(value) = world::get_property_from_world(&w, id, name) else {
                continue;
            };
            let Json::String(uri) = reflection::as_address(value) else {
                continue;
            };
            if uri.is_empty() {
                continue;
            }
            let source = match name {
                "AnimationContent" if class == "AnimationPlayer" => Source::Player,
                "AnimationContent" | "AnimationId" => Source::Animation,
                "SoundId" => Source::Sound(id.to_owned()),
                "MeshId"
                | "MeshContent"
                | "ReferenceMeshId"
                | "CageMeshId"
                | "ReferenceCageMeshContent" => Source::Mesh,
                "Video" | "VideoContent" => Source::Video,
                "TextContent" => Source::Document,
                _ => Source::Image,
            };
            self.add(uri, source)?;
        }
        Ok(())
    }

    fn include_frame_images(&mut self, lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
        for index in 0..self.rows.len() {
            let (uri, source) = &mut self.rows[index];
            if !matches!(source, Source::Player | Source::Unknown) { continue; }
            match engine_methods::animated_image_clips(lua, ctx, uri) {
                Ok(Some(image)) => {
                    *source = Source::AnimatedImage(true);
                    let frames = image.raw_get::<mlua::Table>("images")?;
                    for pair in frames.pairs::<String, String>() {
                        self.add(pair?.1, Source::Image)?;
                    }
                }
                Ok(None) => {
                    if matches!(source, Source::Player) { *source = Source::Animation; }
                }
                Err(mlua::Error::RuntimeError(_)) => *source = Source::AnimatedImage(false),
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn collect(&mut self, ctx: &WorldRef, item: Value) -> mlua::Result<()> {
        if let Value::String(uri) = item {
            return self.add(uri.to_str()?.to_owned(), Source::Unknown);
        }
        let root = world::instance_id_in(&item, ctx)
            .ok_or_else(|| err("expected an Instance or content ID"))?;
        if !self.visited.insert(root.clone()) {
            return Ok(());
        }
        self.node(ctx, &root)?;
        let children =
            world::world_descendants_except(&ctx.borrow(), &root, |id| self.visited.contains(id));
        for id in children {
            if self.visited.insert(id.clone()) {
                self.node(ctx, &id)?;
            }
        }
        Ok(())
    }
}

/// Start loading `uri`. True when nothing local can tell and Roblox's asset
/// delivery should be asked (an image or mesh a real client downloads).
fn start(lua: &Lua, ctx: &WorldRef, uri: &str, source: Source) -> mlua::Result<bool> {
    if matches!(
        status::get(lua, ctx, uri),
        Status::Loading | Status::Success
    ) {
        return Ok(false);
    }
    if lua.app_data_ref::<Store>().is_some_and(|store| store.delivery_checks.contains_key(uri)) {
        return Ok(false);
    }
    let deliverable = matches!(source, Source::Image | Source::Mesh | Source::Unknown);
    use world::world_snapshot_meta::AssetKind;
    let kind = match source {
        Source::Image => AssetKind::Image,
        Source::AnimatedImage(_) => AssetKind::AnimatedImage,
        Source::Document => AssetKind::Document,
        Source::Video => AssetKind::Video,
        Source::Mesh => AssetKind::Mesh,
        Source::Unknown => AssetKind::Any,
        _ => AssetKind::Independent,
    };
    let revision = status::fetch_revision(lua, ctx, kind, uri);
    let ok = match source {
        Source::AnimatedImage(valid) => valid,
        Source::Animation | Source::Player => {
            if request_animation(&mut ensure_store(lua), ctx, uri) {
                status::publish(lua, ctx, uri, Status::Loading)?;
                return Ok(false);
            }
            false
        }
        Source::Sound(id) => sound_state(lua, ctx, &id)
            .and_then(|i| sound_load(lua, ctx, &id, i))
            .unwrap_or(false),
        Source::Audio(id) => {
            let _ = modern_audio::ensure(lua, ctx, &id, true, false);
            false
        }
        Source::Mesh => engine_methods::mesh_content(lua, ctx, lua.create_string(uri)?).is_ok(),
        Source::Image => editable::preload_image(lua, ctx, uri),
        Source::Video => engine_methods::video_available(lua, ctx, uri).unwrap_or(false),
        Source::Document => crate::rust_host::client_data::document_available(lua, ctx, uri),
        Source::Unknown => {
            editable::preload_image(lua, ctx, uri)
                || engine_methods::mesh_content(lua, ctx, lua.create_string(uri)?).is_ok()
                || engine_methods::video_available(lua, ctx, uri).unwrap_or(false)
                || crate::rust_host::client_data::document_available(lua, ctx, uri)
        }
    };
    if matches!(
        status::get(lua, ctx, uri),
        Status::Loading | Status::Success | Status::TimedOut
    ) {
        return Ok(false);
    }
    if !ok && deliverable && !uri.starts_with("rbxasset://workspace/")
        && lua.app_data_ref::<std::sync::Arc<dyn crate::animation_assets::AnimationBackend>>()
            .is_some_and(|backend| backend.checks_delivery())
    {
        return Ok(true);
    }
    let result = if ok { Status::Success } else { Status::Failure };
    let mut store = ensure_store(lua);
    let Store { preloaded, preload_order, .. } = &mut *store;
    cache_result(preloaded, preload_order, uri, status::Cached {
        status: result, kind, revision, sound_decode_failed: false,
    });
    drop(store);
    status::publish(lua, ctx, uri, result)?;
    Ok(false)
}

/// Ask Roblox's asset delivery about `uris` on a worker (one batch request
/// per 100, the real client's endpoint); each reads as Loading until then.
fn check_delivery(lua: &Lua, ctx: &WorldRef, uris: Vec<String>) -> mlua::Result<()> {
    let Some(backend) = lua
        .app_data_ref::<std::sync::Arc<dyn crate::animation_assets::AnimationBackend>>()
        .map(|b| b.clone())
    else {
        return Ok(());
    };
    let slots: Vec<std::sync::Arc<std::sync::OnceLock<bool>>> = {
        let mut store = ensure_store(lua);
        if store.delivery_checks.len() + uris.len() > 16_384 {
            store.delivery_checks.retain(|_, slot| slot.get().is_none());
        }
        uris.iter()
            .map(|uri| {
                let slot = std::sync::Arc::new(std::sync::OnceLock::new());
                store.delivery_checks.insert(uri.as_str().into(), slot.clone());
                slot
            })
            .collect()
    };
    for uri in &uris {
        status::publish(lua, ctx, uri, Status::Loading)?;
    }
    std::thread::Builder::new()
        .name("rove-preload-check".into())
        .spawn(move || {
            let answers = backend.deliverable(&uris);
            for (slot, answer) in slots.iter().zip(answers) {
                let _ = slot.set(answer.unwrap_or(false));
            }
        })
        .map_err(|_| err("could not start a content request"))?;
    Ok(())
}

pub(super) fn cache_result(preloaded: &mut HashMap<Rc<str>, status::Cached>,
    order: &mut std::collections::VecDeque<Rc<str>>, uri: &str, cached: status::Cached) {
    if let Some(current) = preloaded.get_mut(uri) {
        *current = cached;
    } else {
        if preloaded.len() >= 4096 {
            let oldest = order.pop_front().unwrap();
            preloaded.remove(&oldest);
        }
        let key: Rc<str> = uri.into();
        order.push_back(key.clone());
        preloaded.insert(key, cached);
    }
}

pub(crate) fn getter(lua: &Lua, ctx: &WorldRef, _: &str, key: &str) -> mlua::Result<Option<Value>> {
    let slot = "Rove.ContentPreload";
    let module = if let Some(t) = lua.named_registry_value::<Option<mlua::Table>>(slot)? {
        t
    } else {
        let weak = Rc::downgrade(ctx);
        // Animation results are append-only for this VM. Each waiting batch
        // keeps its own cursor, so a shared completion wakes every consumer.
        let revision = lua.create_function(|lua, ()| {
            Ok(lua.app_data_ref::<Store>().map_or(0, |store| {
                store.animation_clips.len() + store.animation_errors.len() + store.local_graphs.len()
            }))
        })?;
        let begin = lua.create_function(move |lua, items: mlua::Table| {
            let ctx = weak.upgrade().ok_or_else(|| err("world released"))?;
            let mut batch = Batch::default();
            for item in items.sequence_values::<Value>() {
                batch.collect(&ctx, item?)?;
            }
            batch.include_frame_images(lua, &ctx)?;
            batch.include_graph_inputs(lua)?;
            let list = lua.create_table_with_capacity(batch.rows.len(), 0)?;
            // A later item or reentrant callback can evict an earlier result.
            // Keep terminal statuses with this batch until its first pass.
            let completed = lua.create_table()?;
            let mut only_animations = true;
            let mut ask: Vec<String> = Vec::new();
            for (i, (uri, source)) in batch.rows.into_iter().enumerate() {
                if start(lua, &ctx, &uri, source)? {
                    // Asked of asset delivery below: Loading until it answers.
                    ask.push(uri.clone());
                    only_animations = false;
                    list.raw_set(i + 1, uri)?;
                    continue;
                }
                let result = status::get(lua, &ctx, &uri);
                if result != Status::Loading {
                    completed.raw_set(i + 1, result.value(lua)?)?;
                } else {
                    // Sound instances can be destroyed or rebound mid-decode;
                    // keep polling batches that depend on those transitions.
                    only_animations &= lua.app_data_ref::<Store>()
                        .is_some_and(|s| s.animation_requested.contains(&uri));
                }
                list.raw_set(i + 1, uri)?;
            }
            if !ask.is_empty() {
                check_delivery(lua, &ctx, ask)?;
            }
            Ok((list, completed, only_animations))
        })?;
        let t = lua.load(r#"
            local begin, revision = ...
            return {
                Preload = function(_, item) begin({item}) end,
                PreloadAsync = function(self, items, callback)
                    if callback ~= nil and type(callback) ~= "function" then error("expected callback function",2) end
                    local pending, completed, onlyAnimations = begin(items)
                    local deadline = os.clock() + 60
                    local states = Enum.AssetFetchStatus
                    while #pending > 0 do
                        -- Snapshot before callbacks, which can yield or reenter.
                        local cursor = onlyAnimations and revision()
                        local kept = 0
                        for i=1,#pending do
                            local uri = pending[i]
                            local status = (completed and completed[i]) or self:GetAssetFetchStatus(uri)
                            if status == states.Loading and os.clock() < deadline then
                                kept += 1
                                pending[kept] = uri
                            else
                                if status == states.Loading then status = states.TimedOut end
                                if status == states.None then status = states.Failure end
                                if callback then
                                    local ok, reason = pcall(callback,uri,status)
                                    if not ok and warn then warn(reason) end
                                end
                            end
                        end
                        completed = nil
                        for i=#pending,kept+1,-1 do pending[i]=nil end
                        if kept > 0 then
                            repeat task.wait()
                            until not onlyAnimations or revision() ~= cursor or os.clock() >= deadline
                        end
                    end
                end
            }
        "#).set_name(slot).call::<mlua::Table>((begin, revision))?;
        lua.set_named_registry_value(slot, t.clone())?;
        t
    };
    engine_methods::yielding(lua, ctx, "ContentProvider", key, module)
}
