//! Report observed loader state. A lookup must never enqueue a download.
use super::*;
use crate::rust_host::{enums, signals};
use world::world_snapshot_meta::AssetKind;

pub(super) struct Cached {
    pub(super) status: Status,
    // A failed generic preload does not mean the audio decoder rejected this URI.
    pub(super) sound_decode_failed: bool,
    pub(super) kind: AssetKind,
    pub(super) revision: u64,
}

#[derive(Copy, Clone, PartialEq, Eq)]
pub(super) enum Status {
    None,
    Loading,
    Success,
    Failure,
    TimedOut,
}

impl Status {
    pub(super) fn value(self, lua: &Lua) -> mlua::Result<Value> {
        let name = match self {
            Self::None => "None",
            Self::Loading => "Loading",
            Self::Success => "Success",
            Self::Failure => "Failure",
            Self::TimedOut => "TimedOut",
        };
        Ok(Value::UserData(enums::enum_item(
            lua,
            "AssetFetchStatus",
            name,
        )?))
    }
}

pub(super) fn revision(ctx: &WorldRef, kind: AssetKind, uri: &str) -> u64 {
    let w = ctx.borrow();
    if matches!(kind, AssetKind::Video) {
        return w.snapshot.video_revision(uri);
    }
    if matches!(kind, AssetKind::AnimatedImage) {
        if let Some(id) = crate::rust_host::engine_methods::asset_uri_id(uri) {
            return w.snapshot.animated_image_revision(&id.to_string());
        }
    }
    w.snapshot.asset_revision(kind)
}

pub(super) fn fetch_revision(lua: &Lua, ctx: &WorldRef, kind: AssetKind, uri: &str) -> u64 {
    if uri.starts_with("rbxasset://workspace/") {
        crate::rust_host::source_helpers::workspace_revision(lua, uri)
    } else {
        revision(ctx, kind, uri)
    }
}

fn state(lua: &Lua, store: &Store, ctx: &WorldRef, reference: &str) -> Status {
    if reference.is_empty() {
        return Status::None;
    }
    if store.animation_clips.contains_key(reference) || store.local_graphs.contains_key(reference) {
        return Status::Success;
    }
    if let Some(error) = store.animation_errors.get(reference) {
        return match error.as_str() {
            "timeout" | "timed_out" | "animation_timeout" => Status::TimedOut,
            _ => Status::Failure,
        };
    }
    if store.animation_requested.contains(reference) {
        return Status::Loading;
    }
    if let Some(status) = store.mixer.as_ref().and_then(|m|m.status(lua, reference)) {
        return status;
    }
    if reference.starts_with("rbxasset://workspace/") {
        let rev = crate::rust_host::source_helpers::workspace_revision(lua, reference);
        let cached = store.preloaded.get(reference).filter(|e| e.revision == rev)
            .map_or(Status::None, |e| e.status);
        if cached == Status::Success { return cached; }
        let key = world_key(ctx);
        if store.sounds.iter().any(|s| s.world_key == key && s.asset == reference
            && s.pending.as_ref().is_some_and(|job| job.borrow().revision == rev))
        { return Status::Loading; }
        return cached;
    }
    if let Some(check) = store.delivery_checks.get(reference) {
        return match check.get() {
            None => Status::Loading,
            Some(true) => Status::Success,
            Some(false) => Status::Failure,
        };
    }
    store.preloaded.get(reference)
        .filter(|entry| revision(ctx, entry.kind, reference) == entry.revision)
        .map_or(Status::None, |entry| entry.status)
}

pub(super) fn get(lua: &Lua, ctx: &WorldRef, reference: &str) -> Status {
    lua.app_data_ref::<Store>()
        .map_or(Status::None, |store| state(lua, &store, ctx, reference))
}

fn key(reference: &str) -> String {
    format!("asset_status:{reference}")
}

fn reference(args: &MultiValue) -> mlua::Result<mlua::BorrowedStr> {
    let Some(Value::String(id)) = args.front() else {
        return Err(err("contentId must be a string"));
    };
    id.to_str()
}

// Count unique outstanding references, not every consumer or cached result.
pub(crate) fn queue_size(
    lua: &Lua,
    ctx: &WorldRef,
    _: &str,
    _: &str,
) -> mlua::Result<Option<Value>> {
    let Some(store) = lua.app_data_ref::<Store>() else {
        return Ok(Some(Value::Integer(0)));
    };
    let mut pending = HashSet::new();
    if let Some(mixer) = &store.mixer {
        pending.extend(mixer.pending_uris());
    }
    let key = world_key(ctx);
    for sound in &store.sounds {
        if sound.world_key == key && sound.pending.is_some() && !sound.asset.is_empty() {
            pending.insert(sound.asset.as_str());
        }
    }
    let audio_only = pending.iter().filter(|uri| !store.animation_requested.contains(**uri)).count();
    Ok(Some(Value::Integer((store.animation_requested.len() + audio_only) as _)))
}

pub(crate) fn query(
    lua: &Lua,
    ctx: &WorldRef,
    _: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    #[cfg(test)]
    if let Some(store) = lua.app_data_ref::<Store>() {
        store.status_queries.set(store.status_queries.get() + 1);
    }
    let status = get(lua, ctx, &reference(&args)?);
    Ok(MultiValue::from_vec(vec![status.value(lua)?]))
}

pub(crate) fn changed(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let signal = signals::signal(lua, ctx, id, &key(&reference(&args)?))?;
    Ok(MultiValue::from_vec(vec![signal]))
}

// Multiple Sound instances can share an asset. A failure is terminal only
// after the last pending decode; success is published on the first decode.
pub(super) fn cache_decoded(
    lua: &Lua, store: &mut Store, ctx: &WorldRef, assets: Vec<(String, bool)>,
) -> Vec<(String, Status)> {
    if assets.is_empty() { return Vec::new(); }
    let wk = world_key(ctx);
    let pending: HashSet<_> = store.sounds.iter()
        .filter(|s| s.world_key == wk && s.pending.as_ref().is_some_and(|job|
            job.borrow().revision == crate::rust_host::source_helpers::workspace_revision(lua, &s.asset)))
        .map(|s| s.asset.as_str()).collect();
    let mut results = HashMap::new();
    let mut order = Vec::new();
    for (uri, ok) in assets {
        if let Some(success) = results.get_mut(&uri) {
            *success |= ok;
        } else {
            order.push(uri.clone());
            results.insert(uri, ok);
        }
    }
    let kind = AssetKind::Independent;
    let mut notices = Vec::new();
    for uri in order {
        let success = results[&uri];
        if !success && pending.contains(uri.as_str()) { continue; }
        let revision = fetch_revision(lua, ctx, kind, &uri);
        if store.preloaded.get(uri.as_str()).is_some_and(|entry| {
            entry.status == Status::Success && entry.revision == revision
        }) {
            continue;
        }
        let status = if success { Status::Success } else { Status::Failure };
        content_preload::cache_result(&mut store.preloaded, &mut store.preload_order, &uri, Cached {
            status, kind, revision, sound_decode_failed: !success,
        });
        notices.push((uri, status));
    }
    notices
}

// Call after dropping Store borrows: a listener may query the status again.
pub(super) fn publish(
    lua: &Lua,
    ctx: &WorldRef,
    reference: &str,
    status: Status,
) -> mlua::Result<()> {
    let Some(service) = ctx.borrow().services.get("ContentProvider").cloned() else {
        return Ok(());
    };
    if lua.app_data_ref::<signals::SignalHubRef>().is_none() {
        return Ok(());
    }
    let signal = key(reference);
    if signals::has_receivers(lua, ctx, &service, &signal)? {
        playback_event(lua, ctx, &service, &signal, vec![status.value(lua)?])?;
    }
    if matches!(status, Status::Failure | Status::TimedOut)
        && signals::has_receivers(lua, ctx, &service, "AssetFetchFailed")?
    {
        playback_event(
            lua,
            ctx,
            &service,
            "AssetFetchFailed",
            vec![Value::String(lua.create_string(reference)?)],
        )?;
    }
    Ok(())
}
