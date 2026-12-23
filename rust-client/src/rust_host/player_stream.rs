//! A scheduled LocalPlayer request, never a change of ReplicationFocus.
use super::{local_player_id, world, WorldRef};
use crate::rust_host::{client_data, enums};
use crate::stream_prefetch::Prefetch;
use mlua::{Lua, Value};
use serde_json::Value as Json;
use std::{rc::Rc, sync::Arc, time::Instant};

macro_rules! workspace_settings {
    ($(($key:literal, $kind:literal)),* $(,)?) => {
        pub(in crate::rust_host) const SETTINGS: &[(&str, &str, &str)] = &[
            $(($key, $kind, concat!("property:", $key))),*
        ];
    };
}

workspace_settings! {
    ("AuthorityMode", "AuthorityMode"),
    ("NextGenerationPhysicsSolver", "RolloutState"),
    ("PredictiveStreamingMode", "PredictiveStreamingMode"),
    ("StreamOutBehavior", "StreamOutBehavior"),
    ("StreamingEnabled", "bool"),
    ("StreamingAdaptiveRadius", "bool"),
    ("StreamingMinRadius", "int"),
    ("StreamingTargetRadius", "int"),
    ("StreamingIntegrityMode", "StreamingIntegrityMode"),
    ("ClientAnimatorThrottling", "ClientAnimatorThrottlingMode"),
    ("Retargeting", "AnimatorRetargetingMode"),
    ("LuauTypeCheckMode", "LuauTypeCheckMode"),
    ("ReplicationFrequency", "ReplicationMode"),
    ("ReplicationThroughput", "ReplicationMode"),
    ("InsertPoint", "Vector3"),
}

pub(super) fn install_settings(ctx: &WorldRef) {
    for &(key, _, _) in SETTINGS {
        world::register_class_keyed_getter(ctx, "Workspace", key, setting);
    }
    world::register_class_keyed_getter(ctx, "Player", "FrustumStreaming", setting);
}

fn streaming_settings(lua: &Lua, ctx: &WorldRef) -> (Option<bool>, f64) {
    let ws = ctx.borrow().services.get("Workspace").cloned();
    let property = |key: &str| {
        let id = ws.as_deref()?;
        world::stored_property(ctx, id, key)
            .or_else(|| client_data::keyed_record(lua, ctx, "workspaceSettings", key))
    };
    // A missing flag is not proof that streaming is disabled: the
    // receive owner may already have observed stream regions.
    let enabled = property("StreamingEnabled").and_then(|v| v.as_bool());
    let range = property("StreamingMinRadius")
        .and_then(|v| radius(&v).map(|n| n as f64))
        .unwrap_or(64.)
        .clamp(1., 512.);
    (enabled, range)
}

pub(in crate::rust_host) fn refresh_requests(lua: &Lua, ctx: &WorldRef) {
    let Some(queue) = lua.app_data_ref::<Arc<Prefetch>>().map(|q| q.clone()) else { return };
    if queue.active() {
        let (enabled, range) = streaming_settings(lua, ctx);
        queue.refresh_settings(enabled, range);
    }
}

pub(in crate::rust_host) fn received_settings(
    lua: &Lua, ctx: &WorldRef, delta: &Json, actions: &[Json],
    starting_sequence: u64, previous_player: Option<&str>,
) {
    let Some(queue) = lua.app_data_ref::<Arc<Prefetch>>().map(|q| q.clone()) else { return };
    if !queue.active() { return; }
    let w = ctx.borrow();
    if super::live_local_player(&w) != previous_player {
        // Requests are scoped to the player that started the yielding call.
        queue.cancel_all();
        return;
    }
    let workspace = w.services.get("Workspace").map(String::as_str);
    let affected = delta.get("services").and_then(|s| s.get("Workspace")).is_some()
        || delta.get("client_api").is_some()
        || actions.iter().any(|action| {
            if action["sequence"].as_u64().unwrap_or(0) <= starting_sequence { return false; }
            let id = action["id"].as_str().or_else(|| action["node"]["id"].as_str());
            if id.is_none() || id != workspace { return false; }
            action["kind"] != "set" || ["StreamingEnabled", "StreamingMinRadius"].iter().any(|key| {
                action["property"].as_str() == Some(*key) || action["fields"].get(*key).is_some()
            })
        });
    drop(w);
    if affected {
        let (enabled, range) = streaming_settings(lua, ctx);
        queue.refresh_settings(enabled, range);
    }
}

fn setting(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<Option<Value>> {
    // Let ordinary property decoding handle any received or locally written value.
    if world::stored_property(ctx, id, key).is_some() {
        return Ok(None);
    }
    let (kind, raw) = if key == "FrustumStreaming" {
        let uid = super::player_user_id(ctx, id);
        if uid <= 0 {
            return Ok(None);
        }
        (
            "FrustumStreamingMode",
            client_data::keyed_record(lua, ctx, "frustumStreaming", &uid.to_string()),
        )
    } else {
        let Some(&(_, kind, _)) = SETTINGS.iter().find(|(name, _, _)| *name == key) else {
            return Ok(None);
        };
        (
            kind,
            client_data::keyed_record(lua, ctx, "workspaceSettings", key),
        )
    };
    let Some(raw) = raw else { return Ok(None) };
    Ok(match kind {
        "bool" => raw.as_bool().map(Value::Boolean),
        "int" => radius(&raw).map(Value::Integer),
        "Vector3" => raw.get("$vector3").unwrap_or(&raw).as_array().filter(|a| a.len() == 3).and_then(|a| {
            let number = |i: usize| a[i].as_f64().map(|n| n as f32).filter(|n| n.is_finite());
            Some(Value::Vector(mlua::Vector::new(
                number(0)?,
                number(1)?,
                number(2)?,
            )))
        }),
        name => match client_data::enum_code(name, &raw) {
            Some(code) => enums::enum_item_by_value(lua, name, code)?.map(Value::UserData),
            None => None,
        },
    })
}

pub(in crate::rust_host) fn observed_setting(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> Option<Json> {
    use crate::rust_host::{compat_members, values};
    // A stored value masks host updates, even when its topic is removed.
    if world::stored_property(ctx, id, key).is_some() {
        return None;
    }
    let value = match setting(lua, ctx, id, key).ok()? {
        Some(value) => value,
        None => {
            let class = if key == "FrustumStreaming" { "Player" } else { "Workspace" };
            values::from_json(lua, &compat_members::client_default(class, key)?).ok()?
        }
    };
    values::to_json(lua, &value).ok()
}

fn radius(value: &Json) -> Option<i64> {
    let n = value.as_f64()?;
    (n >= 0. && n <= i32::MAX as f64 && n.fract() == 0.).then_some(n as i64)
}

pub(super) fn getter(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<Value>> {
    if !world::is_a(ctx, id, "Player") {
        return Ok(None);
    }
    const KEY: &str = "Rove.Player.RequestStreamAroundAsync";
    if let Some(f) = lua.named_registry_value::<Option<mlua::Function>>(KEY)? {
        return Ok(Some(Value::Function(f)));
    }
    let weak = Rc::downgrade(ctx);
    let start = lua.create_function(
        move |lua, (receiver, position, timeout, yieldable): (Value, Value, Value, bool)| {
            let ctx = weak
                .upgrade()
                .ok_or_else(|| mlua::Error::runtime("world was released"))?;
            let local = local_player_id(&ctx);
            if local.is_none() || local != world::instance_id_in(&receiver, &ctx) {
                return Err(mlua::Error::runtime(
                    "RequestStreamAroundAsync requires the local Player",
                ));
            }
            let Value::Vector(v) = position else {
                return Err(mlua::Error::runtime("position must be a Vector3"));
            };
            let pos = [v.x(), v.y(), v.z()];
            if pos.iter().any(|n| !n.is_finite()) {
                return Err(mlua::Error::runtime("position must be finite"));
            }
            let timeout = match timeout {
                Value::Nil => 0.,
                Value::Integer(v) => v as f64,
                Value::Number(v) => v,
                _ => return Err(mlua::Error::runtime("timeOut must be a number")),
            };
            if !timeout.is_finite() || timeout < 0. {
                return Err(mlua::Error::runtime(
                    "timeOut must be finite and nonnegative",
                ));
            }
            let Some(queue) = lua.app_data_ref::<Arc<Prefetch>>().map(|q| q.clone()) else {
                return Ok(None);
            };
            let (enabled, radius) = streaming_settings(lua, &ctx);
            if enabled == Some(false) {
                return Ok(None);
            }
            if !yieldable {
                return Err(mlua::Error::runtime(
                    "RequestStreamAroundAsync requires a yieldable thread",
                ));
            }
            let Some(ticket) =
                queue.request(pos, radius, timeout, enabled == Some(true), Instant::now())
            else {
                return Ok(None);
            };
            lua.create_function(move |_, ()| Ok(ticket.done(Instant::now())))
                .map(Some)
        },
    )?;
    let factory: mlua::Function = lua
        .load(
            r#"
        return function(start)
            local canYield, wait = coroutine.isyieldable, task and task.wait
            return function(self, position, timeout)
                local done = start(self, position, timeout, wait ~= nil and canYield())
                while done and not done() do wait(0.05) end
            end
        end
    "#,
        ).set_name("=[C]")
        .eval()?;
    let f = factory.call::<mlua::Function>(start)?;
    lua.set_named_registry_value(KEY, &f)?;
    Ok(Some(Value::Function(f)))
}
