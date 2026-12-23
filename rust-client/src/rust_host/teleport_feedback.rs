//! Teleport feedback. Keep only local retry metadata, never server access codes.
use super::*;
use crate::{
    live_runtime::TeleportPayload,
    runtime_owner::Runtime,
    rust_host::{enums, signals},
};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(1);

// A burst of teleports shares both the map and unchanged values. Editing
// one setting must not duplicate all of the other payloads.
pub(super) type Settings = Rc<HashMap<String, Rc<Json>>>;

struct Pending {
    id: u64,
    player: String,
    user: i64,
    experience: i64,
    settings: Settings,
    // Retain compact bytes instead of up to 64 trees of JSON maps.
    screen: Option<Box<[u8]>>,
    place: i64,
    spawn: String,
    data: Option<Json>,
    instance: Option<String>,
}

#[derive(Default)]
pub(super) struct Feedback(VecDeque<Pending>);
struct Failure {
    player: String,
    user: i64,
    place: i64,
    spawn: String,
    instance: Option<String>,
    data: Option<Json>,
    result: String,
    message: String,
}
#[derive(Default)]
struct Reports(VecDeque<Failure>);

pub(super) fn track(
    lua: &Lua,
    ctx: &WorldRef,
    request: &mut Json,
    player: &str,
    place: i64,
    spawn: Option<&str>,
) {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    request["request_id"] = json!(id);
    let user = player_user_id(ctx, player);
    let experience = crate::rust_host::scoped_user::experience(ctx);
    let gui = request["custom_loading_screen"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| with_teleport_service_state(lua, ctx, |state| state.teleport_gui.clone()));
    let screen = gui
        .as_deref()
        .and_then(|id| teleport_screen::capture(ctx, id));
    if screen.is_some() {
        request["custom_loading_screen"] = json!(gui);
    }
    with_teleport_service_state(lua, ctx, |state| {
        let item = Pending {
            id,
            player: player.into(),
            user,
            experience,
            settings: state.settings.clone(),
            screen,
            place,
            spawn: spawn.unwrap_or_default().into(),
            data: request
                .get("teleport_data")
                .filter(|v| !v.is_null())
                .cloned(),
            instance: request["job_id"]
                .as_str()
                .filter(|s| s.len() <= MAX_TELEPORT_STRING_BYTES)
                .map(str::to_owned),
        };
        let queue = &mut state.feedback.0;
        if queue.len() == MAX_TELEPORT_REQUESTS {
            queue.pop_front();
        }
        queue.push_back(item);
    });
}

impl TeleportServiceState {
    pub(super) fn merge_handoff(&mut self, payload: TeleportPayload) {
        self.arrival_data.get_or_insert(Json::Null);
        if self.arriving_gui.is_none() && self.arriving_screen.is_none() {
            if let Some(bytes) = payload.screen {
                self.arriving_screen = serde_json::from_slice(&bytes).ok();
            }
        }
        let target = Rc::make_mut(&mut self.settings);
        for (key, value) in payload.settings {
            if target.len() >= MAX_TELEPORT_SETTINGS { break; }
            target.entry(key).or_insert_with(|| Rc::new(value));
        }
    }
}

impl Runtime {
    pub(crate) fn export_teleport_settings(&mut self) -> Result<Option<TeleportPayload>, String> {
        self.with_host_world(|lua, ctx| {
            let (settings, gui) = with_teleport_service_state(lua, ctx, |state| {
                (state.settings.clone(), state.teleport_gui.clone())
            });
            let screen = gui.as_deref().and_then(|id| teleport_screen::capture(ctx, id));
            // An empty handoff still represents an arrival, unlike a fresh join.
            Ok(TeleportPayload {
                screen,
                settings: settings.iter()
                    .map(|(key, value)| (key.clone(), value.as_ref().clone())).collect(),
            })
        })
    }

    pub(crate) fn import_teleport_settings(&mut self, payload: TeleportPayload) -> Result<(), String> {
        self.with_host_world(|lua, ctx| {
            // The owner installs the destination provider after VM creation.
            // Don't consume its one-shot arrival lookup during handoff.
            with_teleport_slot(lua, ctx, |slot| slot.pending = Some(payload));
            Ok(())
        })?.ok_or_else(|| "Client closed".to_owned())
    }

    /// Consume an accepted local request. Pass the returned record to the
    /// destination's client_api.teleportArrival before initializing its VM.
    /// The owner supplies the destination's actual GameId and local UserId.
    /// GUI node IDs are world-local and are never copied between worlds.
    pub fn take_teleport_arrival(
        &mut self,
        id: u64,
        game_id: i64,
        user_id: i64,
    ) -> Result<Option<Json>, String> {
        self.with_host_world(|lua, ctx| {
            let Some(player) = resolve_teleport_local_player_id(ctx) else {
                return Ok(None);
            };
            if user_id <= 0 || player_user_id(ctx, &player) != user_id {
                return Ok(None);
            }
            Ok(with_teleport_service_state(lua, ctx, |state| {
                let queue = &mut state.feedback.0;
                let index = queue
                    .iter()
                    .position(|p| p.id == id && p.user == user_id && p.player == player)?;
                let item = queue.remove(index)?;
                let mut arrival = json!({});
                arrival["data"] = item.data.unwrap_or(Json::Null);
                if let Some(screen) = item.screen {
                    if let Ok(tree) = serde_json::from_slice::<Json>(&screen) {
                        arrival["screen"] = tree;
                    }
                }
                if game_id > 0 && game_id == item.experience {
                    arrival["settings"] = Json::Object(
                        item.settings
                            .iter()
                            .map(|(k, v)| (k.clone(), v.as_ref().clone()))
                            .collect(),
                    );
                }
                Some(arrival)
            }))
        })?
        .ok_or_else(|| "Client closed".into())
    }

    /// Report a client-visible failure for a local teleport_requests effect.
    /// False means the request is unknown, expired or already consumed.
    /// Delivery is deferred to the next world tick, outside the host callback.
    pub fn report_teleport_failure(
        &mut self,
        id: u64,
        result: &str,
        message: &str,
    ) -> Result<bool, String> {
        if !matches!(
            result,
            "Failure"
                | "GameNotFound"
                | "GameEnded"
                | "GameFull"
                | "Unauthorized"
                | "Flooded"
                | "IsTeleporting"
        ) || message.len() > MAX_TELEPORT_STRING_BYTES
            || message.contains('\0')
        {
            return Err("Invalid teleport failure".into());
        }
        self.with_host_world(|lua, ctx| {
            if lua
                .app_data_ref::<Reports>()
                .is_some_and(|r| r.0.len() >= MAX_TELEPORT_REQUESTS)
            {
                return Err("Teleport feedback queue full".into());
            }
            let pending = with_teleport_service_state(lua, ctx, |state| {
                let queue = &mut state.feedback.0;
                let index = queue.iter().position(|p| p.id == id)?;
                queue.remove(index)
            });
            let Some(item) = pending else {
                return Ok(false);
            };
            let mut reports = lua.remove_app_data::<Reports>().unwrap_or_default();
            reports
                .0
                .push_back(Failure {
                    player: item.player, user: item.user, place: item.place,
                    spawn: item.spawn, instance: item.instance, data: item.data,
                    result: result.into(), message: message.into(),
                });
            lua.set_app_data(reports);
            Ok(true)
        })?
        .ok_or_else(|| "Client closed".into())
    }
}

impl Runtime {
    pub(crate) fn drain_server_teleport_failures(
        &mut self, rx: &mut tokio::sync::mpsc::Receiver<crate::session_control::TeleportFailure>,
    ) -> Result<bool, String> {
        self.with_host_world(|lua, ctx| {
            let Some(player) = resolve_teleport_local_player_id(ctx) else { return Ok(false) };
            let user = player_user_id(ctx, &player);
            let mut reports = lua.remove_app_data::<Reports>().unwrap_or_default();
            // Leave excess events in the bounded channel until the next world tick.
            let before = reports.0.len();
            while reports.0.len() < MAX_TELEPORT_REQUESTS {
                let Ok(failure) = rx.try_recv() else { break };
                let Ok(place) = i64::try_from(failure.place) else { continue };
                reports.0.push_back(Failure {
                    user, player: player.clone(), place,
                    spawn: String::new(), instance: None, data: None,
                    result: failure.result.into(), message: failure.message,
                });
            }
            let added = reports.0.len() > before;
            lua.set_app_data(reports);
            Ok(added)
        }).map(|added| added.unwrap_or(false))
    }
}

pub(super) fn deliver(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    let Some(reports) = lua.remove_app_data::<Reports>() else {
        return Ok(());
    };
    let Some(player) = resolve_teleport_local_player_id(ctx) else {
        return Ok(());
    };
    let service = ctx.borrow().services.get("TeleportService").cloned();
    for item in reports.0 {
        if item.player != player || player_user_id(ctx, &player) != item.user {
            continue;
        }
        if signals::has_receivers(lua, ctx, &player, "OnTeleport")? {
            let state = enums::enum_item(lua, "TeleportState", "Failed")?;
            signals::fire(
                lua,
                ctx,
                &player,
                "OnTeleport",
                MultiValue::from_vec(vec![
                    Value::UserData(state),
                    Value::Integer(item.place),
                    Value::String(lua.create_string(item.spawn)?),
                ]),
            )?;
        }
        const EVENT: &str = "TeleportInitFailed";
        let Some(service) = service.as_deref() else { continue };
        if !signals::has_receivers(lua, ctx, service, EVENT)? {
            continue;
        }
        let options = world::create_instance(lua, ctx, "TeleportOptions", None)?;
        if let Value::UserData(o) = &options {
            if let Some(instance) = item.instance {
                o.set("ServerInstanceId", instance)?;
            }
        }
        if let Some(data) = item.data {
            let id = world::instance_id(&options)
                .ok_or_else(|| mlua::Error::runtime("Missing retry options"))?;
            with_teleport_service_state(lua, ctx, |state| {
                let world = ctx.borrow();
                state.options_data.retain(|key, _| world.nodes.is_live(key));
                if state.options_data.len() < MAX_TELEPORT_OPTIONS_DATA {
                    state.options_data.insert(id, data);
                }
            });
        }
        let result = enums::enum_item(lua, "TeleportResult", &item.result)?;
        signals::fire(
            lua,
            ctx,
            service,
            EVENT,
            MultiValue::from_vec(vec![
                world::instance(lua, ctx, &player)?,
                Value::UserData(result),
                Value::String(lua.create_string(item.message)?),
                Value::Integer(item.place),
                options,
            ]),
        )?;
    }
    Ok(())
}
