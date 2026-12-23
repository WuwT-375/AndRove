//! Optional local data provider for the owning client VM. It must be a fast
//! in-memory lookup: never block the simulation, log prompts, request a
//! permission, or send data to a remote service from this callback.
use super::{services, signals, world};
use crate::runtime_owner::Runtime;
use mlua::Lua;
use serde_json::Value;
use std::sync::Arc;

/// Optional, session-owned batch reader for the local player's badge awards.
/// Runs on a lookup worker, never on the simulation thread. Only return
/// awards visible to this session, as {"data":[{"badgeId":7,"awardedDate":...}]}.
/// Omit unowned badges. Return Err(()) if the source is unavailable.
pub trait BadgeAwardReader: Send + Sync + 'static {
    fn read(&self, local_user: i64, badge_ids: &[i64]) -> Result<Value, ()>;
    /// The local player's policy as Roblox gives it to the real client
    /// (player-policy-service/v1/player-policy-client), camelCase fields.
    fn player_policy(&self, _local_user: i64) -> Result<Value, ()> { Err(()) }
    /// An authenticated GET the real client makes for the local player
    /// (apis.roblox.com subscription reads). `path` is already validated.
    fn session_get(&self, _path: &str) -> Result<Value, ()> { Err(()) }
}

#[derive(Default)]
struct AwardSource {
    generation: u64,
    reader: Option<Arc<dyn BadgeAwardReader>>,
}

pub(super) fn award_reader(lua: &Lua) -> Option<(u64, Arc<dyn BadgeAwardReader>)> {
    let source = lua.app_data_ref::<AwardSource>()?;
    Some((source.generation, source.reader.clone()?))
}

pub(super) fn set_award_reader(lua: &Lua, reader: Option<Arc<dyn BadgeAwardReader>>) {
    let generation = lua.app_data_ref::<AwardSource>().map_or(1, |s| s.generation.wrapping_add(1));
    lua.set_app_data(AwardSource { generation, reader });
}

pub struct Query<'a> {
    pub topic: &'a str,
    pub key: Option<&'a str>,
    pub subkey: Option<&'a str>,
}

pub(super) fn party_id(lua: &Lua, ctx: &world::WorldRef, id: &str) -> String {
    let user = services::player_user_id(ctx, id);
    let value = (user > 0)
        .then(|| keyed_record(lua, ctx, "partyId", &user.to_string()))
        .flatten()
        .or_else(|| world::stored_property(ctx, id, "PartyId"))
        // A later explicit empty party must override the join-time ID.
        .or_else(|| {
            let w = ctx.borrow();
            let initial = w.snapshot["client_api"].get("initialPartyId")?;
            initial.get(user.to_string()).cloned()
        });
    match value {
        Some(Value::String(s)) if s.len() <= 512 => s,
        _ => String::new(),
    }
}

type ObservedProperty = (String, &'static str, Value);

fn host_value(lua: &Lua, ctx: &world::WorldRef, id: &str, key: &str) -> Option<Value> {
    match key {
        "PartyId" => Some(Value::String(party_id(lua, ctx, id))),
        "Version" | "BaseUrl" | "SelectionThickness" =>
            super::compat_members::observed_client_setting(lua, ctx, id, key),
        // Compare the same effective values as the solver, including
        // received properties and script overrides ahead of host defaults.
        "Gravity" | "AirDensity" | "AirTurbulenceIntensity" | "GlobalWind"
        | "FallHeightEnabled" | "FallenPartsDestroyHeight" | "TouchesUseCollisionGroups" => {
            world::get_property(ctx, id, key).ok()
        }
        _ if services::is_game_preference(key) =>
            services::game_preference(lua, ctx, id, key),
        "CreatorId" | "CreatorType" => {
            let (owner, kind) = services::product_info::place_creator(lua, ctx, id).unwrap_or((0, "User"));
            Some(if key == "CreatorId" { owner.into() } else { kind.into() })
        }
        "LocaleId" | "RobloxLocaleId" | "SystemLocaleId" =>
            services::host_locale(lua, ctx, id, key).map(Value::String),
        _ => services::player_stream::observed_setting(lua, ctx, id, key),
    }
}

fn observed_properties(
    lua: &Lua,
    ctx: &world::WorldRef,
    changed: impl Fn(&str) -> bool,
) -> Vec<ObservedProperty> {
    let settings = changed("clientSettings");
    let products = changed("productInfo");
    let workspace = changed("workspaceSettings");
    let fields = [
        ("Workspace", "Gravity", "property:Gravity", workspace),
        ("Workspace", "AirDensity", "property:AirDensity", workspace),
        ("Workspace", "AirTurbulenceIntensity", "property:AirTurbulenceIntensity", workspace),
        ("Workspace", "GlobalWind", "property:GlobalWind", workspace),
        ("Workspace", "FallHeightEnabled", "property:FallHeightEnabled", workspace),
        ("Workspace", "FallenPartsDestroyHeight", "property:FallenPartsDestroyHeight", workspace),
        ("Workspace", "TouchesUseCollisionGroups", "property:TouchesUseCollisionGroups", workspace),
        ("DataModel", "CreatorId", "property:CreatorId", products),
        ("Player", "FrustumStreaming", "property:FrustumStreaming", changed("frustumStreaming")),
        ("DataModel", "CreatorType", "property:CreatorType", products),
        ("Player", "PartyId", "property:PartyId", changed("partyId") || changed("initialPartyId")),
        ("Player", "LocaleId", "property:LocaleId", settings || changed("playerLocales")),
        ("LocalizationService", "RobloxLocaleId", "property:RobloxLocaleId", settings),
        ("LocalizationService", "SystemLocaleId", "property:SystemLocaleId", settings),
        ("CoreGui", "Version", "property:Version", settings),
        ("ContentProvider", "BaseUrl", "property:BaseUrl", settings),
        ("Selection", "SelectionThickness", "property:SelectionThickness", settings),
        ("UserGameSettings", "CameraYInverted", "property:CameraYInverted", settings),
        ("UserGameSettings", "MouseSensitivity", "property:MouseSensitivity", settings),
        ("UserGameSettings", "GamepadCameraSensitivity", "property:GamepadCameraSensitivity", settings),
        ("UserGameSettings", "SavedQualityLevel", "property:SavedQualityLevel", settings),
        ("UserGameSettings", "Fullscreen", "property:Fullscreen", settings),
        ("UserGameSettings", "MasterVolume", "property:MasterVolume", settings),
    ];
    let fields = fields.into_iter().chain(services::player_stream::SETTINGS.iter()
        .map(|&(key, _, signal)| ("Workspace", key, signal, workspace)));
    let mut names: Vec<_> = fields.clone().filter(|f| f.3).map(|f| f.2).collect();
    if names.is_empty() {
        return Vec::new();
    }
    names.push("Changed");
    if settings { names.push("FullscreenChanged"); }
    let mut watched = signals::observed_ids(lua, ctx, &names);
    let general = watched.remove("Changed").unwrap_or_default();
    let mut before = Vec::new();
    for (class, key, signal, relevant) in fields {
        if !relevant {
            continue;
        }
        let mut specific = watched.remove(signal).unwrap_or_default();
        if key == "Fullscreen" {
            if let Some(listeners) = watched.remove("FullscreenChanged") {
                specific.extend(listeners);
            }
        }
        for id in specific.union(&general) {
            if ctx.borrow().nodes.class_name(id) != Some(class) || !ctx.borrow().nodes.is_live(id) {
                continue;
            }
            if let Some(old) = host_value(lua, ctx, id, key) {
                before.push((id.clone(), key, old));
            }
        }
    }
    before.sort_unstable_by(|a,b| a.0.cmp(&b.0).then(a.1.cmp(b.1)));
    before
}

pub(super) fn refresh_video_frames(lua: &Lua, ctx: &world::WorldRef) -> Result<(), String> {
    let frames = ctx.borrow().nodes.class_ids("VideoFrame");
    for id in frames {
        if ctx.borrow().nodes.is_live(&id) {
            super::engine_methods::sync_video_frame(lua, ctx, &id).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn notify_properties(
    lua: &Lua,
    ctx: &world::WorldRef,
    before: Vec<ObservedProperty>,
) -> Result<(), String> {
    for (id, key, old) in before {
        if !ctx.borrow().nodes.is_live(&id) { continue; }
        let Some(new) = host_value(lua, ctx, &id, key) else { continue };
        if new == old { continue; }
        world::emit_property_changed_direct(lua, ctx, &id, key)
            .map_err(|e| e.to_string())?;
        if key == "Fullscreen" {
            services::fullscreen_changed(lua, ctx, &id, new == Value::Bool(true))
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

const SUBSCRIPTION_EVENT: &str = "UserSubscriptionStatusChanged";

#[cfg(test)]
#[test]
fn gamepad_snapshot_and_hotplug_updates_reconcile_only_changed_slots() {
    use serde_json::json;
    let mut vm = Runtime::new(json!({
        "version":1,"sequence":0,"offline_sandbox":true,"initial_replication_complete":true,
        "input_capabilities":{"GamepadEnabled":true},
        "client_api":{"connectedGamepads":["Gamepad3","Gamepad1"],
            "gamepadKeys":{"Gamepad3":["ButtonA"]},"haptics":{"Gamepad1":["Large"]}},
        "services":{"Workspace":"ws","UserInputService":"uis"},
        "nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"uis","class_name":"UserInputService","name":"UserInputService","parent":"game"}
        ]
    }),32).unwrap();
    let setup = vm.execute_control(r#"
        u=game:GetService("UserInputService")
        h=game:GetService("HapticService")
        p=Enum.UserInputType
        active=u:GetGamepadState(p.Gamepad3)[1]
        changes={}
        u.GamepadConnected:Connect(function(k) table.insert(changes,"+"..k.Name) end)
        u.GamepadDisconnected:Connect(function(k) table.insert(changes,"-"..k.Name) end)
        local slots=u:GetConnectedGamepads()
        return #slots,slots[1].Name,slots[2].Name,active.KeyCode.Name,h:IsVibrationSupported(p.Gamepad1)
    "#.into(),500).unwrap();
    assert_eq!(setup["values"],json!([2.,"Gamepad1","Gamepad3","ButtonA",true]));
    for invalid in [json!(["Gamepad1","Gamepad1"]),json!(["Gamepad9"]),json!("Gamepad2")] {
        assert!(vm.patch_client_data(json!({"connectedGamepads":invalid,"haptics":null})).is_err());
    }
    let check=vm.execute_control("return #changes,h:IsVibrationSupported(p.Gamepad1)".into(),500).unwrap();
    assert_eq!(check["values"],json!([0.,true]));
    for slots in [json!(["Gamepad3","Gamepad8"]),json!(["Gamepad8","Gamepad3"])] {
        vm.patch_client_data(json!({"connectedGamepads":slots})).unwrap();
        vm.step_frame().unwrap();
    }
    let check=vm.execute_control(r#"
        return table.concat(changes,","),active==u:GetGamepadState(p.Gamepad3)[1],
            u:GetGamepadConnected(p.Gamepad8),h:IsVibrationSupported(p.Gamepad1)
    "#.into(),500).unwrap();
    assert_eq!(check["values"],json!(["+Gamepad8,-Gamepad1",true,true,false]));
    vm.patch_client_data(json!({"connectedGamepads":null})).unwrap();
    vm.step_frame().unwrap();
    let check=vm.execute_control("return #changes,#u:GetConnectedGamepads()".into(),500).unwrap();
    assert_eq!(check["values"],json!([4.,0.]));
}

#[cfg(test)]
#[test]
fn client_metadata_signals_follow_effective_host_values() {
    use serde_json::json;
    let mut vm = Runtime::new(json!({
        "version":1,"sequence":0,"offline_sandbox":true,"initial_replication_complete":true,
        "services":{"Workspace":"ws"},
        "nodes":[{"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"}]
    }),32).unwrap();
    let setup = vm.execute_control(r#"
        counts = {0,0,0,0}
        for i,pair in {{"CoreGui","Version"},{"ContentProvider","BaseUrl"},{"Selection","SelectionThickness"}} do
            local obj = game:GetService(pair[1])
            obj:GetPropertyChangedSignal(pair[2]):Connect(function() counts[i] += 1 end)
            if i==1 then obj.Changed:Connect(function(k) if k=="Version" then counts[4]+=1 end end) end
        end
        return true
    "#.into(),500).unwrap();
    assert_eq!(setup["values"],json!([true]),"{setup}");
    let mut check = |settings, expected| {
        vm.patch_client_data(json!({"clientSettings":settings})).unwrap();
        vm.step_frame().unwrap();
        let reply = vm.execute_control("return table.concat(counts, ',')".into(),500).unwrap();
        assert_eq!(reply["values"],json!([expected]));
    };
    let settings = json!({"Version":42,"BaseUrl":"https://www.roblox.com/custom/","SelectionThickness":0.125});
    check(settings.clone(),"1,1,1,1");
    check(settings,"1,1,1,1");
    check(json!({"Version":43,"SelectionThickness":-1}),"2,2,2,2");
    check(json!({"Version":-1}),"3,2,2,3");
    check(json!(null),"3,2,2,3");
}

#[cfg(test)]
#[test]
fn streaming_patch_signals_compare_typed_values_and_defaults() {
    use serde_json::json;
    let mut vm = Runtime::new(json!({
        "version":1,"sequence":0,"offline_sandbox":true,"initial_replication_complete":true,
        "services":{"Workspace":"ws","Players":"players"},"local_player":"p",
        "nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game",
             "properties":{"StreamingTargetRadius":256}},
            {"id":"players","class_name":"Players","name":"Players","parent":"game"},
            {"id":"p","class_name":"Player","name":"Tester","parent":"players","properties":{"UserId":7}}
        ]
    }),32).unwrap();
    let setup = vm.execute_control(r#"
        counts = {0,0,0,0,0,0}
        for i,key in {"StreamingEnabled","StreamingMinRadius","StreamOutBehavior","InsertPoint","StreamingTargetRadius","FrustumStreaming"} do
            local object = if i == 6 then game.Players.LocalPlayer else workspace
            object:GetPropertyChangedSignal(key):Connect(function() counts[i] += 1 end)
        end
        return true
    "#.into(),500).unwrap();
    assert_eq!(setup["values"], json!([true]));
    let mut patch = json!({"workspaceSettings":{"StreamingEnabled":true,"StreamingMinRadius":128,
        "StreamOutBehavior":"LowMemory","InsertPoint":[1,2,3],"StreamingTargetRadius":512},
        "frustumStreaming":{"7":"Enabled"}});
    let mut check = |patch, expected| {
        vm.patch_client_data(patch).unwrap();
        vm.step_frame().unwrap();
        let reply = vm.execute_control("return table.concat(counts, ',')".into(),500).unwrap();
        assert_eq!(reply["values"],json!([expected]));
    };
    check(patch.clone(),"1,1,1,1,0,1");
    patch["workspaceSettings"]["StreamOutBehavior"] = json!(1);
    patch["workspaceSettings"]["InsertPoint"] = json!({"$vector3":[1,2,3]});
    patch["frustumStreaming"]["7"] = json!({"name":"Enabled","value":1});
    check(patch,"1,1,1,1,0,1");
    check(json!({"workspaceSettings":{"StreamingMinRadius":-1},"frustumStreaming":null}),"2,2,2,2,0,2");
    check(json!({"workspaceSettings":null}),"2,2,2,2,0,2");
}

#[cfg(test)]
#[test]
fn workspace_fixed_stepping_uses_four_gravity_steps_and_tracks_host_changes() {
    use serde_json::json;
    let mut vm = Runtime::new(json!({
        "version":1,"sequence":0,"offline_sandbox":true,"initial_replication_complete":true,
        "services":{"Workspace":"ws"},
        "client_api":{"workspaceSettings":{"Gravity":144,"PhysicsSteppingMethod":"Fixed"}},
        "nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"}
        ]
    }),32).unwrap();
    let setup = vm.execute_control(r#"
        function drop()
            local p = Instance.new("Part",workspace)
            p.Position = Vector3.new(0,50,0)
            workspace:StepPhysics(1/60)
            local distance = 50 - p.Position.Y
            p:Destroy()
            return math.round(distance*10000)
        end
        return drop(),pcall(function() return workspace.PhysicsSteppingMethod end) == false
    "#.into(),500).unwrap();
    assert_eq!(setup["values"],json!([250.,true]),"{setup}");
    for _ in 0..2 {
        vm.patch_client_data(json!({"workspaceSettings":{
            "Gravity":144,"PhysicsSteppingMethod":2
        }})).unwrap();
        vm.step_frame().unwrap();
    }
    let report = vm.execute_control(
        "return drop()".into(),500
    ).unwrap();
    assert_eq!(report["values"],json!([400.]),"{report}");
}

#[test]
fn workspace_physics_patches_notify_effective_values_once() {
    use serde_json::json;
    let mut vm = Runtime::new(json!({
        "version":1,"sequence":0,"offline_sandbox":true,"initial_replication_complete":true,
        "services":{"Workspace":"ws"},
        "client_api":{"workspaceSettings":{"Gravity":30,"GlobalWind":[0,0,0],"FallHeightEnabled":true}},
        "nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game",
             "properties":{"AirDensity":0.01}}
        ]
    }),32).unwrap();
    let setup = vm.execute_control(r#"
        workspace.FallenPartsDestroyHeight = -200
        changes, gravity = {}, {}
        workspace.Changed:Connect(function(key)
            if key == "Gravity" or key == "GlobalWind" or key == "FallHeightEnabled"
                or key == "AirDensity" or key == "FallenPartsDestroyHeight" then
                table.insert(changes,key)
            end
        end)
        workspace:GetPropertyChangedSignal("Gravity"):Connect(function()
            table.insert(gravity,workspace.Gravity + workspace.GlobalWind.X)
        end)
        return workspace.Gravity
    "#.into(),500).unwrap();
    assert_eq!(setup["values"], json!([30.]));
    let patch = json!({"workspaceSettings":{"Gravity":60,"GlobalWind":[5,0,0],
        "FallHeightEnabled":false,"AirDensity":0.1,"FallenPartsDestroyHeight":-100}});
    for _ in 0..2 {
        vm.patch_client_data(patch.clone()).unwrap();
        vm.step_frame().unwrap();
    }
    let read = "table.sort(changes); return table.concat(changes,','), #gravity, gravity[1]";
    let report = vm.execute_control(read.into(),500).unwrap();
    assert_eq!(report["values"],json!(["FallHeightEnabled,GlobalWind,Gravity",1.,65.]));
    vm.patch_client_data(json!({"workspaceSettings":null})).unwrap();
    vm.step_frame().unwrap();
    let report = vm.execute_control("return #gravity, gravity[2] == workspace.Gravity, #changes".into(),500).unwrap();
    assert_eq!(report["values"],json!([2.,true,6.]));
}

fn subscription_status(
    provider: Option<&dyn Provider>, data: Option<&Value>, user: i64, key: &str, plan: &str,
) -> Option<(bool, bool)> {
    let saved = match data {
        Some(topic) => match topic.as_object()?.get(key) {
            Some(owner) => owner.as_object()?.get(plan),
            None => None,
        },
        None => None,
    };
    let provided;
    let row = if let Some(row) = saved {
        row
    } else {
        provided = provider?.lookup(Query { topic: "subscription", key: Some(key), subkey: Some(plan) })?;
        &provided
    };
    if ["UserId","userId"].iter().any(|k| row.get(*k).is_some_and(|v| v.as_i64()!=Some(user)))
        || ["SubscriptionId","subscriptionId"].iter().any(|k| row.get(*k).is_some_and(|v| v!=plan))
    {
        return None;
    }
    let flag = |key: &str, alias: &str| {
        let value = row.get(key).or_else(|| row.get(alias))?.as_bool()?;
        row.get(alias).is_none_or(|v| v.as_bool() == Some(value)).then_some(value)
    };
    Some((flag("IsSubscribed","isSubscribed")?, flag("IsRenewing","isRenewing")?))
}

pub(super) fn read_subscription(
    lua: &Lua, ctx: &world::WorldRef, key: &str, plan: &str,
) -> Option<(bool, bool)> {
    let user = key.parse::<i64>().ok()?;
    if user <= 0 || plan.is_empty() || plan.len() > 512 { return None; }
    let result = {
        let world = ctx.borrow();
        let installed = lua.app_data_ref::<Installed>();
        subscription_status(installed.as_ref().map(|p| p.0.as_ref()),
            world.snapshot["client_api"].get("subscription"), user, key, plan)?
    };
    note_subscription(lua, ctx, user, plan);
    Some(result)
}

// Key-only providers cannot enumerate plans. Remember successful queries
// without retaining their contents or unbounded script-supplied strings.
#[derive(Default)]
struct ReadPlans {
    world: u64,
    plans: std::collections::BTreeSet<(i64, String)>,
}

fn note_subscription(lua: &Lua, ctx: &world::WorldRef, user: i64, plan: &str) {
    let world = ctx.borrow().uid;
    if lua.app_data_ref::<ReadPlans>().is_none_or(|s| s.world != world) {
        lua.set_app_data(ReadPlans { world, ..Default::default() });
    }
    if let Some(mut seen) = lua.app_data_mut::<ReadPlans>() {
        if seen.plans.len() < 1024 { seen.plans.insert((user, plan.to_owned())); }
    }
}

// Compare only roster members with listeners. A removed record can mean
// the host lost visibility, not that the subscription was cancelled.
fn subscription_changes(
    lua: &Lua, ctx: &world::WorldRef, patch: Option<&Value>, replacement: Option<&dyn Provider>,
) -> Vec<(String, String, String)> {
    let mut changes = Vec::new();
    let observed = signals::observed_ids(lua, ctx, &[SUBSCRIPTION_EVENT]);
    let Some(ids) = observed.get(SUBSCRIPTION_EVENT) else { return changes };
    let w = ctx.borrow();
    let old = w.snapshot["client_api"].get("subscription");
    let installed = lua.app_data_ref::<Installed>();
    let provider = installed.as_ref().map(|p| p.0.as_ref());
    // Installing the first provider or dropping the last one cannot
    // supply two confirmed statuses for an unmasked plan.
    if patch.is_none() && (provider.is_none() || replacement.is_none()) { return changes; }
    // A null patch removes the topic; a null snapshot or owner masks it.
    let next = match patch {
        Some(Value::Null) => None,
        Some(value) => Some(value),
        None => old,
    };
    let after_provider = if patch.is_some() { provider } else { replacement };
    let seen = lua.app_data_ref::<ReadPlans>().filter(|s| s.world == w.uid);
    for players in ids {
        if w.nodes.class_name(players) != Some("Players") || !w.nodes.is_live(players) { continue; }
        for player in world::children(ctx, players) {
            if w.nodes.class_name(&player) != Some("Player") { continue; }
            let user = services::player_user_id(ctx, &player);
            if user <= 0 { continue; }
            let key = user.to_string();
            let mut plans = std::collections::BTreeSet::new();
            if patch.is_some() {
                for data in [old, next].into_iter().flatten() {
                    if let Some(rows) = data[&key].as_object() {
                        plans.extend(rows.keys().filter(|id| !id.is_empty() && id.len() <= 512).cloned());
                    }
                }
            } else {
                let saved = old.and_then(|v| v.get(&key));
                if old.is_some_and(|v| !v.is_object()) || saved.is_some_and(|v| !v.is_object()) {
                    continue;
                }
                if let Some(seen) = &seen {
                    plans.extend(seen.plans.range((user, String::new())..)
                        .take_while(|(uid,_)| *uid == user).map(|(_,id)| id.clone()));
                }
                for source in [provider, after_provider].into_iter().flatten() {
                    if let Some(Value::Object(rows)) = source.lookup(Query {
                        topic: "subscription", key: Some(&key), subkey: None,
                    }) {
                        plans.extend(rows.into_iter().map(|(id,_)| id)
                            .filter(|id| !id.is_empty() && id.len() <= 512));
                    }
                }
                plans.retain(|plan| saved.is_none_or(|v| v.get(plan).is_none()));
            }
            for plan in plans {
                let Some(before) = subscription_status(provider, old, user, &key, &plan) else { continue };
                if subscription_status(after_provider, next, user, &key, &plan).is_some_and(|after| after != before) {
                    changes.push((players.clone(), player.clone(), plan));
                }
            }
        }
    }
    changes
}

fn notify_subscriptions(lua: &Lua, world: &world::WorldRef, changes: Vec<(String,String,String)>) -> Result<(),String> {
    for (players, player, plan) in changes {
        let arg = world::instance(lua, world, &player).map_err(|e| e.to_string())?;
        let id = lua.create_string(plan).map_err(|e| e.to_string())?;
        signals::fire(lua, world, &players, SUBSCRIPTION_EVENT,
            mlua::MultiValue::from_vec(vec![arg, mlua::Value::String(id)]))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub trait Provider: 'static {
    /// Optional account-scoped DynamicThumbstick tutorial preference.
    /// Use only local storage, and ignore users other than the host's owner.
    fn thumbstick_completed(&self, _user: i64) -> bool { false }
    fn set_thumbstick_completed(&self, _user: i64, _completed: bool) {}

    /// `subscription` maps decimal user ID and subscription ID to
    /// {IsSubscribed, IsRenewing} (also camelCase). Null owner or plan
    /// records mask provider data. Patches with two confirmed states
    /// notify Players.UserSubscriptionStatusChanged after the update.
    /// With no subkey, optionally return a map keyed by subscription ID
    /// to discover unqueried plans when replacing a provider.
    /// `subscriptionProduct` uses a plan ID; `robloxSubscription` uses a
    /// decimal user ID. Both support PascalCase or camelCase display fields.
    /// Only origin-experience platform records may supply a visible StartTime.
    /// `playerPolicy` takes the local user's decimal ID and returns the
    /// complete PolicyService boolean dictionary for this session. PascalCase
    /// and camelCase flags are accepted; duplicate decisions must agree. Do not
    /// synthesize a policy when a host decision is unavailable.
    /// Read-only commerce display data: `commerceProducts` uses decimal
    /// experience and product IDs as key/subkey. Display records accept
    /// PascalCase or camelCase. Explicit null catalogs, experience entries
    /// or products suppress fallback to older records. `commerceEligibility`
    /// takes the local user ID and returns a boolean, never purchase rights.
    /// `commerceBrowserUrls` takes the experience ID and returns at most
    /// 128 exact HTTPS URLs. Headless prompts only record local dismissal.
    /// Unkeyed `upcomingEvents` accepts full event records, string IDs or
    /// {Id} / {EventId} references. `experienceEvent` takes a string ID and
    /// returns a matching event record. `rsvp` takes the same event ID.
    ///
    /// Return only a record the active client may see. Keys are untrusted
    /// input, not requests to open a path, fetch a URL or identify an account.
    /// `recommendations` uses local user ID and ConfigName. For a creator
    /// or boost, use "ConfigName:TargetUserId:BoostCustomTag" with absent
    /// fields empty (plain ConfigName remains a validated fallback). The
    /// tag may contain colons. Continuation
    /// `recommendationPages` uses local user ID and opaque cursor. Supply
    /// {UserId, UniverseId, ConfigName, data, nextPageCursor?} in ranked
    /// order. Include TargetUserId for PlayerSpecific and BoostCustomTag
    /// for a boosted ranking. Never return another user's private items.
    /// Group and badge topics use decimal keys. `groupInfo` and `badgeInfo`
    /// take the object ID; `groupRoles` takes a user ID and returns the
    /// groups/roles response (`data` array). If nextPageCursor is set,
    /// supply `groupRolePages` keyed by user ID and cursor, with the same
    /// shape. Optional userId fields must match. Missing group names,
    /// emblem URLs and emblem IDs resolve from matching local `groupInfo`
    /// records. Only assigned role IDs may reference that group's role
    /// directory for missing names and ranks. Primary status is per user.
    /// Membership, group and role fields accept PascalCase or camelCase;
    /// duplicate aliases must agree.
    /// `badges` takes user ID and
    /// badge ID as key/subkey. Return a bool for ownership only, Unix
    /// seconds, an ISO date or a {badgeId, awardedDate} award record.
    /// Optional userId and badgeId fields must match both lookup keys.
    /// `allies` and `enemies` take the group ID and a decimal start index
    /// for a relatedGroups page, or just the group ID for a full array.
    /// Numeric IDs and ID-only entries resolve against local groupInfo;
    /// missing details preserve the listed ID without a network lookup.
    /// Unkeyed `avatarRules` supplies AvatarEditorService's public rules.
    /// Archived InsertService sets: unkeyed `baseSets`, `baseCategories`
    /// and user-ID keyed `userSets`, `userCategories` supply public set
    /// rows. Categories default to sets if absent. `assetCollections`
    /// takes a category ID and returns ordered asset rows or numeric IDs
    /// referencing productInfo.Asset. These lists grant no asset access.
    /// Lists may also use {data, nextPageCursor?}. Supply baseSetPages
    /// and baseCategoryPages by cursor; userSetPages, userCategoryPages
    /// and assetCollectionPages by original ID and cursor. Optional UserId
    /// or CategoryId must match the requested user or collection.
    /// `packages` takes a decimal package ID and returns an ordered array
    /// of asset IDs or asset rows, optionally under AssetIds, Items or data.
    /// For chunked lists supply nextPageCursor and key `packagePages` by
    /// package ID and cursor. Preserve asset order and duplicate references.
    /// `assetVersions` takes an asset ID and returns its latest version ID
    /// or {AssetId, AssetVersionId, VersionNumber}. Only VersionNumber can
    /// supply a version query when no explicit latestVersionUri is present.
    /// `latestVersionUri` takes a decimal asset ID and identifies the current
    /// direct template via rbxassetid://ID?version=N or the equivalent
    /// https://www.roblox.com/asset/?id=ID&version=N URI for that same ID.
    /// `assetVersionHistory` takes asset ID and version number as decimal
    /// key/subkey. Return a version ID or matching version record for a
    /// pinned asset. Supply its template in modelVersions or imageVersions.
    /// `featureTables` takes a decimal asset ID. Return only session-admitted
    /// {AssetId, Schema, RawFeatures, Offset, Scale, MetadataColumns?} records.
    /// Use $buffer_hex for packed little-endian rows in channel order.
    /// Channel.Encoding is "Float32" (default) or "Float16". Transforms,
    /// query and returned row buffers remain float32 per dimension.
    /// Schema has Name, Channels[{Name, Dimensions}], TagColumns?.
    /// Channel.Normalization may be "None", "StandardScore" (default), or
    /// "UnitL2" (normalize each row and query channel, leaving zero unchanged).
    /// Optional Normalizations maps canonical nonzero signed decimal keys
    /// (absolute value below 2^53) to {Offset, Scale} buffers of the same
    /// dimension. Key zero always uses the top-level transform.
    /// `animatedImages` maps decimal asset IDs to {Frames:[name,...],
    /// Clips:{name:[{FrameName,Duration},...]}, DefaultClip?:name,
    /// FrameImages?:{name:"rbxassetid://ID"}}. Durations are seconds.
    /// `textDocuments` takes a decimal asset ID and returns a UTF-8 string
    /// admitted for this session. No filesystem paths or external URLs.
    /// `imageAssets` and `imageVersions` take asset and asset version IDs
    /// respectively. Supply {Width, Height, RgbaBase64} with 1–1024 pixels
    /// per side and tightly packed row-major RGBA8 bytes (standard Base64).
    /// `modelAssets` and `modelVersions` map asset IDs and asset version
    /// IDs respectively to admitted template references. An absent asset
    /// can use its latest version template. Return false to deny fallback.
    /// `experienceAvatarRules` supplies the experience's AvatarRules categories.
    /// `dynamicHeads` maps decimal head and face asset IDs to {Id}.
    /// `appearance` takes a user ID and returns an avatar record;
    /// `outfitAvatar` takes an outfit ID and accepts a record or outfitModel wrapper.
    /// `outfitDetails` uses the same key and accepts PascalCase outfit records.
    /// Avatar and outfit emotes may be equipped {name,assetId,slot} rows
    /// or a name-to-IDs dictionary with separate equippedEmotes names or
    /// {Name,Slot} entries. Only equipped names appear in appearance info.
    /// `assetOwnership`, `bundleOwnership`, and `passOwnership` take decimal
    /// user and item IDs as key/subkey. Return a session-visible {IsOwned: bool}
    /// record. Explicit false or null prevents fallback. Public item metadata
    /// never supplies ownership.
    /// With inventory consent, unkeyed `inventory` and `outfits` accept
    /// arrays or {data: [...]} of rows or numeric IDs. Missing names and
    /// types may come from items/productInfo.Asset or outfitDetails/outfitAvatar.
    /// Optional UserId/userId fields on inventory, outfit and animation
    /// pages and rows must identify the requested owner. Bundle records,
    /// conflicting asset IDs and explicitly unowned items are not assets
    /// in the player's inventory. An entry Id may differ from AssetId.
    /// Only the supplied list determines membership and order. PascalCase
    /// and camelCase rows are accepted. Unresolved IDs remain visible
    /// without filters; a type filter requires a known matching type.
    /// To stream membership in chunks, include nextPageCursor in a data
    /// wrapper. Key inventoryPages or outfitPages by that opaque string
    /// (1–512 bytes). Omit the cursor on the final chunk. A single page
    /// read or favorite search can follow at most 1024 continuations.
    /// `animations` takes a decimal user ID and accepts visible animation
    /// rows or asset IDs, as an array or the same data wrapper. Supply
    /// `animationPages` by user ID and cursor (key and subkey). These
    /// lists are independent of the local player's inventory permission.
    /// `items` and `bundles` take decimal IDs. Their public catalog fields
    /// also supply marketplace details when productInfo is absent.
    /// Bundle Items or BundledItems accept public records or asset IDs.
    /// Missing asset names use items or typed productInfo.Asset metadata.
    /// `bundlesByAsset` returns bundle IDs or rows for an asset ID.
    /// For chunked lists use `bundlesByAssetPages` keyed by decimal
    /// asset ID and cursor. `recommendedBundles` takes a
    /// bundle ID; `recommendedAssets` takes a type name and context ID
    /// ("0" for defaults). Both accept arrays of public rows or numeric
    /// references into the matching detail topic, or the data wrapper
    /// below. For `recommendedAssetPages` use "Type:context" (e.g.
    /// "Hat:0") and cursor as key and subkey; `recommendedBundlePages`
    /// uses the decimal bundle ID and cursor. `avatarCatalog` accepts
    /// public rows, numeric asset IDs, or references by AssetId, BundleId
    /// or {Id, ItemType} into `items` or `bundles`. Named rows can fill
    /// absent search fields from matching details; inline values and nulls
    /// take precedence. It can also return {data, nextPageCursor}
    /// with `avatarCatalogPages` keyed by cursor. Global sorting and
    /// filtering cover up to 10,000 input rows and 1,024 continuations.
    /// `audioCatalog`, `freeModels`
    /// and `freeDecals` return Creator Store asset/creator records; these
    /// catalogs are unkeyed so searches stay local. For chunked lists
    /// use the same data wrapper and limits as avatarCatalog, with
    /// `audioCatalogPages`, `freeModelsPages`, or `freeDecalsPages`
    /// keyed by cursor. `audioMetadata` takes
    /// a decimal asset ID and returns a single Creator Store record or
    /// a flat audio row. Audio catalogs may also list IDs into audioMetadata.
    /// Free model and decal lists can reference productInfo.Asset IDs
    /// with an explicit zero price and matching AssetTypeId (10 or 13).
    /// `productInfo` uses the InfoType name and decimal target ID as key
    /// and subkey. Return a public MarketplaceService product dictionary.
    /// A matching place asset (type 9) can supply missing DataModel creator
    /// fields through Creator.CreatorTargetId and Creator.CreatorType.
    /// Asset and Bundle records can fill missing avatar catalog details;
    /// an explicit items or bundles snapshot still takes precedence.
    /// `gamePlaces` and `developerProducts` take a decimal universe ID.
    /// For {data, nextPageCursor} lists supply `gamePlacePages` or
    /// `developerProductPages` by universe ID and cursor. Optional
    /// UniverseId/universeId fields must match the active experience.
    /// Supply ordered rows or IDs; bare IDs use productInfo.Asset (place
    /// asset type 9 only) or productInfo.Product, respectively. Named
    /// rows can also supply public marketplace metadata for that ID
    /// when no typed product or catalog source is present.
    /// `playerLocales` maps decimal user IDs to locale tags. `translations`
    /// uses a lowercase locale and a "key:..." or "source:..." subkey.
    /// Return a string or a map keyed by instance path ("" for default).
    /// `localizationEntries` takes the decimal experience ID and returns
    /// a loaded cloud LocalizationTable as an array of GetEntries rows.
    /// `clientSettings.CorescriptLocalizations` lists world node IDs of
    /// public core LocalizationTables in lookup order (at most 4096).
    /// The same topic accepts Fullscreen and CameraYInverted (bool), MouseSensitivity
    /// and GamepadCameraSensitivity (numbers), MasterVolume (0–1), and SavedQualityLevel
    /// (SavedQualitySetting code, 0 for automatic). Local edits win.
    /// `friendsOnline` and `friendsInUniverse` take a decimal user ID and
    /// return ordered online friend IDs or presence records with VisitorId.
    /// Also accepts desktop Presence rows or a userPresences response scoped
    /// to this player's friends. Offline and invisible rows are excluded.
    /// Missing names use public userInfo. Only explicit UniverseId matches
    /// may be derived from the general online list; GameId identifies a session.
    /// `friendsWhoPlayed` takes a decimal user ID and returns ordered friend
    /// IDs or records with VisitorId, Id or UserId. Offline friends are valid.
    /// An empty array overrides the current-universe fallback.
    /// `partyId` maps decimal player IDs to a party ID ("" for no party).
    /// `party` maps a party ID to an ordered array of user IDs or public
    /// party member records. Supply only rosters visible to the client.
    /// `friendPages` takes a decimal user ID and returns an ordered array
    /// of public {Id, Username, DisplayName} records or friend IDs. For
    /// ID-only entries, supply public profiles through `userInfo`. Live
    /// numeric queries can resolve absent profiles via public user batches.
    /// Offline and scoped User queries stay local. Unresolved profiles are
    /// omitted from pages, not from membership checks.
    /// For {data, nextPageCursor} lists use `friendPageChunks` keyed
    /// by user ID and cursor. Lowercase id/name/displayName are accepted.
    /// Desktop FriendsPage uses {friends, offset, next, total} with
    /// user_id/name/display_name rows and decimal offset keys for chunks.
    /// `blockedUserIds`/`blockedUserPages` and `mutedUserIds`/`mutedUserPages` use the same paging format
    /// for the local user's blocked and muted IDs. `gameInvites` maps the local user
    /// ID to a general boolean or {userId,canInvite,recipients:{id:bool}}.
    /// Only explicit recipient entries answer targeted queries. These
    /// records never authorize sending an invitation.
    /// `userInfo` uses decimal user IDs; `userIds` uses lowercase usernames.
    /// Profile records accept Roblox, web and desktop field spellings.
    /// If multiple spellings are present their values must agree.
    /// Snapshot userInfo rows also allow reverse lookup when unambiguous.
    /// `userThumbnails` keys are userId/ThumbnailType/ThumbnailSize (or
    /// scoped/experienceId/ followed by that key). Supply {Content, IsReady},
    /// a thumbnail service row or {data:[...]} with one matching targetId.
    /// inputDevices maps a logical input name and GUID to a boolean.
    /// These records describe local selections only; they grant no audio access.
    /// Unkeyed teleportArrival is read once per world. Supply only client-
    /// visible data: {guiId: local ScreenGui node ID, data: teleport value,
    /// settings: map of values carried into this experience}.
    /// take_teleport_arrival can also supply a portable visual screen
    /// instead of a destination-local guiId.
    fn lookup(&self, query: Query<'_>) -> Option<Value>;
}
struct Installed(Box<dyn Provider>);

pub(super) fn thumbstick_preference(lua: &Lua, user: i64, update: Option<bool>) -> bool {
    if user <= 0 { return false; }
    let Some(host) = lua.app_data_ref::<Installed>() else { return false };
    if let Some(completed) = update {
        host.0.set_thumbstick_completed(user, completed);
        completed
    } else {
        host.0.thumbstick_completed(user)
    }
}

pub(super) fn installed(lua: &Lua) -> bool {
    lua.app_data_ref::<Installed>().is_some()
}

pub(super) fn lookup(
    lua: &Lua,
    topic: &str,
    key: Option<&str>,
    subkey: Option<&str>,
) -> Option<Value> {
    let host = lua.app_data_ref::<Installed>()?;
    // Only data topics. Consent, plugin access, virtual input, network
    // switches and capture permissions cannot come from a data lookup.
    match topic {
        "campaign"
        | "animations"
        | "animationPages"
        | "packages"
        | "packagePages"
        | "baseSets"
        | "baseCategories"
        | "userSets"
        | "userCategories"
        | "assetCollections"
        | "baseSetPages"
        | "baseCategoryPages"
        | "userSetPages"
        | "userCategoryPages"
        | "assetCollectionPages"
        | "assetVersions"
        | "assetVersionHistory"
        | "latestVersionUri"
        | "modelAssets"
        | "modelVersions"
        | "meshParts"
        | "featureTables"
        | "imageAssets"
        | "imageVersions"
        | "speech"
        | "video"
        | "favorites"
        | "inventory"
        | "inventoryPages"
        | "outfitPages"
        | "outfits"
        | "appearance"
        | "avatarRules"
        | "experienceAvatarRules"
        | "dynamicHeads"
        | "outfitAvatar"
        | "outfitDetails"
        | "items"
        | "avatarCatalog"
        | "avatarCatalogPages"
        | "audioCatalog"
        | "audioCatalogPages"
        | "freeModelsPages"
        | "freeDecalsPages"
        | "freeModels"
        | "freeDecals"
        | "audioMetadata"
        | "bundles"
        | "bundlesByAsset"
        | "bundlesByAssetPages"
        | "recommendedBundles"
        | "recommendedAssets"
        | "recommendations"
        | "recommendationPages"
        | "recommendedBundlePages"
        | "recommendedAssetPages"
        | "headShapes"
        | "badges"
        | "badgeInfo"
        | "groupInfo"
        | "groupRoles"
        | "groupRolePages"
        | "allies"
        | "enemies"
        | "playable"
        | "startPlaces"
        | "canPromptOptIn"
        | "region"
        | "playerPolicy"
        | "transferEligibility"
        | "passOwnership"
        | "assetOwnership"
        | "bundleOwnership"
        | "robloxSubscription"
        | "subscriptionProduct"
        | "subscription"
        | "productScore"
        | "topProducts"
        | "friendsInUniverse"
        | "friendsOnline"
        | "friendPages"
        | "friendPageChunks"
        | "blockedUserIds"
        | "blockedUserPages"
        | "mutedUserIds"
        | "mutedUserPages"
        | "gameInvites"
        | "gamePlaces"
        | "gamePlacePages"
        | "developerProducts"
        | "developerProductPages"
        | "productInfo"
        | "commerceProducts"
        | "commerceEligibility"
        | "commerceBrowserUrls"
        | "friendsWhoPlayed"
        | "partyId"
        | "party"
        | "joinData"
        | "teleportArrival"
        | "deviceCamera"
        | "profile"
        | "userInfo"
        | "userThumbnails"
        | "workspaceSettings"
        | "textDocuments"
        | "animatedImages"
        | "clientSettings"
        | "inputDevices"
        | "playerLocales"
        | "translations"
        | "localizationEntries"
        | "frustumStreaming"
        | "userIds"
        | "callInvites"
        | "rsvp"
        | "experienceEvent"
        | "upcomingEvents"
        | "canChat"
        | "chatPair"
        | "directChat"
        | "textGenerations" => {}
        _ => return None,
    }
    host.0.lookup(Query { topic, key, subkey })
}

/// Invalid actuator metadata must not power the joint or remove its passive stops.
pub(crate) fn actuator_mode(raw: &Value) -> i64 {
    i64::from(enum_code("ActuatorType", raw).unwrap_or(0))
}

/// Resolve host enum records without requiring a Lua state in the solver.
/// When both representations are supplied they must identify the same item.
pub(crate) fn enum_code(kind: &str, raw: &Value) -> Option<i32> {
    let item = raw.get("$enum").unwrap_or(raw);
    if item.get("type").is_some_and(|ty| ty != kind) {
        return None;
    }
    let label = item.get("name").unwrap_or(item).as_str();
    let number = item.get("value").unwrap_or(item).as_i64();
    if (item.get("name").is_some() && label.is_none())
        || (item.get("value").is_some() && number.is_none()) {
        return None;
    }
    if let Some(n) = number {
        let name = super::enums::catalog_name(kind, n)?;
        return label.is_none_or(|s| s == name).then_some(n as i32);
    }
    let label = label?;
    super::enums::catalog_iter(kind)?.find(|&(name, _)| name == label).map(|(_, n)| n)
}

// Missing topics and missing keys in partial maps allow provider fallback.
// A present non-map is a mask, not a missing key. A null patch removes the
// topic before reads reach this point, restoring fallback.
fn snapshot_entry<'a>(api: &'a Value, topic: &str, key: &str) -> Option<&'a Value> {
    match api.get(topic)? {
        Value::Object(rows) => rows.get(key),
        _ => Some(&Value::Null),
    }
}

pub(super) fn document_available(lua: &Lua, ctx: &super::world::WorldRef, uri: &str) -> bool {
    let Some(id) = super::engine_methods::asset_uri_id(uri) else { return false };
    let key = id.to_string();
    // Preloading only needs the type. Don't copy potentially large document bodies.
    if let Some(row) = snapshot_entry(&ctx.borrow().snapshot["client_api"], "textDocuments", &key) {
        return row.is_string();
    }
    lookup(lua, "textDocuments", Some(&key), None).is_some_and(|row| row.is_string())
}

// Public display records only. Host keys are decimal IDs and ASCII-lowercase
// usernames. Never deserialize an arbitrary host table into the script.
pub(super) fn keyed_record(
    lua: &Lua,
    ctx: &super::world::WorldRef,
    topic: &str,
    key: &str,
) -> Option<Value> {
    let supplied = snapshot_entry(&ctx.borrow().snapshot["client_api"], topic, key).cloned();
    supplied.or_else(|| lookup(lua, topic, Some(key), None))
}

pub(super) fn check_group_owner(record: &Value, user: i64) -> mlua::Result<()> {
    if ["UserId", "userId"].iter().any(|key|
        record.get(*key).is_some_and(|id| id.as_i64() != Some(user))
    ) {
        return Err(mlua::Error::runtime("Unexpected group membership owner"));
    }
    Ok(())
}

pub(super) fn check_membership(row: &Value, user: i64) -> mlua::Result<()> {
    check_group_owner(row, user)?;
    let group = &row["group"];
    let id = group["id"].as_i64();
    for alias in [group.get("Id"), row.get("groupId"), row.get("GroupId")].into_iter().flatten() {
        if id.is_none() || alias.as_i64() != id {
            return Err(mlua::Error::runtime("Conflicting membership group IDs"));
        }
    }
    Ok(())
}

// Normalize session data only. Keep the common wire-shaped row borrowed,
// and move aliased arrays rather than copying them again during renaming.
fn membership_fields(row: &Value) -> mlua::Result<std::borrow::Cow<'_, Value>> {
    const TOP: &[(&str, &str)] = &[
        ("Group", "group"), ("Roles", "roles"), ("Role", "role"),
        ("IsMember", "isMember"), ("IsPrimary", "isPrimary"), ("IsPrimaryGroup", "isPrimaryGroup"),
    ];
    const GROUP: &[(&str, &str)] = &[
        ("Id", "id"), ("Name", "name"), ("EmblemUrl", "emblemUrl"), ("EmblemId", "emblemId"),
    ];
    const ROLE: &[(&str, &str)] = &[("Id", "id"), ("Name", "name"), ("Rank", "rank")];
    fn has_alias(v: &Value, fields: &[(&str, &str)]) -> bool {
        fields.iter().any(|&(alias, _)| v.get(alias).is_some())
    }
    fn rename(v: &mut Value, fields: &[(&str, &str)]) -> mlua::Result<()> {
        let Some(map) = v.as_object_mut() else { return Ok(()) };
        for &(alias, key) in fields {
            let Some(value) = map.remove(alias) else { continue };
            if map.get(key).is_some_and(|old| *old != value) {
                return Err(mlua::Error::runtime(format!("Conflicting membership field {key}")));
            }
            map.insert(key.to_owned(), value);
        }
        Ok(())
    }
    if !has_alias(row, TOP) && !has_alias(&row["group"], GROUP)
        && !has_alias(&row["role"], ROLE)
        && !row["roles"].as_array().is_some_and(|roles| roles.iter().any(|r| has_alias(r, ROLE)))
    {
        return Ok(std::borrow::Cow::Borrowed(row));
    }
    let mut out = row.clone();
    rename(&mut out, TOP)?;
    if let Some(group) = out.get_mut("group") { rename(group, GROUP)?; }
    if let Some(role) = out.get_mut("role") { rename(role, ROLE)?; }
    if let Some(roles) = out.get_mut("roles").and_then(Value::as_array_mut) {
        for role in roles { rename(role, ROLE)?; }
    }
    Ok(std::borrow::Cow::Owned(out))
}

// Expand only sparse assignments. Never infer membership from a directory
// or replace an explicit value (including null) in a membership record.
fn resolve_role_refs<'a>(row: &Value, detail: impl FnOnce() -> Option<&'a Value>) -> Option<Value> {
    let sparse = |r: &Value| r["id"].as_i64().is_some_and(|n| (1..1 << 53).contains(&n))
        && (r.get("name").is_none() || r.get("rank").is_none());
    if row["isMember"] == false || !(sparse(&row["role"])
        || row["roles"].as_array().is_some_and(|rs| rs.iter().any(sparse))) {
        return None;
    }
    let group = detail()?;
    let roles = group.get("Roles").or_else(|| group.get("roles"))?.as_array()?;
    let mut directory = std::collections::HashMap::new();
    for role in roles {
        let Some(key) = role.get("Id").or_else(|| role.get("id")).and_then(Value::as_i64) else { continue };
        let valid = role.get("id").is_none_or(|v| v.as_i64() == Some(key))
            && ["isPublic","IsPublic"].iter().all(|k| role.get(*k).is_none_or(|v| v == true))
            && ["isBaseRole","IsBaseRole"].iter().all(|k| role.get(*k).is_none_or(|v| v == false));
        directory.entry(key).and_modify(|entry| *entry = None).or_insert(valid.then_some(role));
    }
    let enrich = |r: &mut Value| {
        if !sparse(r) { return; }
        let key = r["id"].as_i64().unwrap();
        let Some(Some(detail)) = directory.get(&key) else { return };
        for (field, alias) in [("name","Name"), ("rank","Rank")] {
            if r.get(field).is_none() {
                if let Some(value) = detail.get(alias).or_else(|| detail.get(field)) {
                    r[field] = value.clone();
                }
            }
        }
    };
    let mut result = row.clone();
    if let Some(list) = result.get_mut("roles").and_then(Value::as_array_mut) {
        list.iter_mut().for_each(enrich);
    }
    if let Some(role) = result.get_mut("role") { enrich(role); }
    Some(result)
}

// A membership row's display and role fields must see the same host reply.
pub(super) struct GroupDetail<'a> {
    load: &'a dyn Fn() -> Option<Value>,
    cache: std::cell::OnceCell<Option<Value>>,
}

impl GroupDetail<'_> {
    pub(super) fn get(&self) -> Option<&Value> {
        self.cache.get_or_init(self.load).as_ref()
    }
}

/// Return false only when no local source exists. An incomplete local
/// listing cannot establish non-membership or authorize a web fallback.
pub(super) fn visit_groups(
    lua: &Lua,
    ctx: &world::WorldRef,
    user: i64,
    target: Option<i64>,
    need_roles: bool,
    mut visit: impl FnMut(&Value, Option<&GroupDetail<'_>>) -> mlua::Result<bool>,
) -> mlua::Result<bool> {
    visit_list(lua, ctx, user, "groupRoles", |row| {
        let normalized = membership_fields(row)?;
        let row = normalized.as_ref();
        check_membership(row, user)?;
        if target.is_some_and(|id| row["group"]["id"].as_i64() != Some(id)) { return Ok(true); }
        let load = || {
            let id = row["group"]["id"].as_i64().filter(|id| (1..1 << 53).contains(id))?;
            let group = keyed_record(lua, ctx, "groupInfo", &id.to_string())?;
            (group.is_object() && ["Id", "id"].iter().all(|k|
                group.get(*k).is_none_or(|v| v.as_i64() == Some(id))
            )).then_some(group)
        };
        let detail = GroupDetail { load: &load, cache: Default::default() };
        if need_roles {
            if let Some(expanded) = resolve_role_refs(row, || detail.get()) { return visit(&expanded, Some(&detail)); }
        }
        visit(row, Some(&detail))
    })
}

pub(super) fn visit_list(
    lua: &Lua, ctx: &world::WorldRef, owner: i64, topic: &str,
    visit: impl FnMut(&Value) -> mlua::Result<bool>,
) -> mlua::Result<bool> {
    visit_list_inner(lua, ctx, owner, topic, false, visit)
}

pub(super) fn friend_id(row: &Value) -> Option<i64> {
    let keys = ["Id", "id", "UserId", "userId", "user_id"];
    let id = row.as_i64().or_else(|| keys.iter().find_map(|k| row[*k].as_i64()))?;
    ((1..=9_007_199_254_740_991).contains(&id)
        && keys.iter()
            .all(|key| row.get(*key).is_none_or(|v| v.as_i64() == Some(id))))
        .then_some(id)
}

pub(super) fn visit_social_list(
    lua: &Lua, ctx: &world::WorldRef, owner: i64, topic: &str,
    visit: impl FnMut(&Value) -> mlua::Result<bool>,
) -> mlua::Result<bool> {
    visit_list_inner(lua, ctx, owner, topic, true, visit)
}

fn visit_list_inner(
    lua: &Lua,
    ctx: &world::WorldRef,
    owner: i64,
    topic: &str,
    observing: bool,
    mut visit: impl FnMut(&Value) -> mlua::Result<bool>,
) -> mlua::Result<bool> {
    use mlua::Error;
    let (continuations, fields) = match topic {
        "groupRoles" => ("groupRolePages", ["UserId", "userId"]),
        "friendPages" => ("friendPageChunks", ["UserId", "userId"]),
        "blockedUserIds" => ("blockedUserPages", ["UserId", "userId"]),
        "mutedUserIds" => ("mutedUserPages", ["UserId", "userId"]),
        "gamePlaces" => ("gamePlacePages", ["UniverseId", "universeId"]),
        "developerProducts" => ("developerProductPages", ["UniverseId", "universeId"]),
        _ => return Err(Error::runtime("Unknown list topic")),
    };
    let key = owner.to_string();
    let world = ctx.borrow();
    let api = &world.snapshot["client_api"];
    let mut host;
    let mut page = if let Some(row) = snapshot_entry(api, topic, &key) {
        row
    } else {
        let Some(first) = lookup(lua, topic, Some(&key), None) else {
            return Ok(false);
        };
        host = first;
        &host
    };
    if topic != "groupRoles" && page.is_null() {
        // An explicit mask is not evidence of a social relationship change.
        return Ok(!observing);
    }
    let mut seen = std::collections::HashSet::new();
    let mut remaining = 10_000;
    let desktop = topic == "friendPages" && page.get("friends").is_some();
    let mut desktop_ids = std::collections::HashSet::new();
    let total = page["total"].as_u64();
    loop {
        if fields.iter().any(|k| page.get(*k).is_some_and(|v| v.as_i64() != Some(owner))) {
            return Err(Error::runtime("Unexpected list owner"));
        }
        let rows = if desktop {
            page["friends"].as_array()
        } else if topic != "groupRoles" && page.is_array() && seen.is_empty() {
            page.as_array()
        } else {
            page["data"].as_array()
        }.filter(|a| a.len() <= remaining)
            .ok_or_else(|| Error::runtime("Invalid list data"))?;
        // An offset page is not a complete list. Never interpret a missing
        // tail or a shifted page as a set of removed friendships.
        let offset = 10_000 - remaining;
        remaining -= rows.len();
        let next_offset = if desktop {
            let end = (offset + rows.len()) as u64;
            let invalid = || Error::runtime("Invalid desktop friends page");
            let count = total.filter(|n| (end..=10_000).contains(n)).ok_or_else(invalid)?;
            if page["total"].as_u64() != total || page["offset"].as_u64() != Some(offset as u64)
                || page.get("user_id").is_some_and(|v| v.as_i64() != Some(owner))
                || page.get("data").is_some() || !page["nextPageCursor"].is_null()
            {
                return Err(invalid());
            }
            match &page["next"] {
                Value::Null if end == count => None,
                n if end < count && !rows.is_empty() && n.as_u64() == Some(end) => Some(end.to_string()),
                _ => return Err(invalid()),
            }
        } else {
            None
        };
        for row in rows {
            if desktop {
                // A changing sort order can repeat a friend across offsets
                // while leaving total unchanged. That list is incomplete.
                friend_id(row)
                    .filter(|&id| id != owner && desktop_ids.insert(id))
                    .ok_or_else(|| Error::runtime("Invalid desktop friend identity"))?;
            }
            if !visit(row)? {
                return Ok(true);
            }
        }
        let cursor = match (next_offset.as_ref(), &page["nextPageCursor"]) {
            (Some(s), _) if seen.len() < 1024 && seen.insert(s.clone()) => s,
            (None, Value::Null) => break,
            (None, Value::String(s)) if s.is_empty() => break,
            (None, Value::String(s)) if s.len() <= 512 && seen.len() < 1024 && seen.insert(s.clone()) => s,
            _ => return Err(Error::runtime("Invalid list cursor")),
        };
        // A snapshot can supply pages for just one owner. Once that
        // owner's map is present, never mix its cursors with another
        // provider's version of the list, even for a missing page.
        let unavailable = || Error::runtime("List page unavailable");
        let saved = match api.get(continuations) {
            Some(Value::Object(owners)) => owners.get(&key),
            Some(_) => return Err(unavailable()),
            None => None,
        };
        page = match saved {
            Some(pages) => pages.get(cursor).ok_or_else(unavailable)?,
            None => {
                host = lookup(lua, continuations, Some(&key), Some(cursor))
                    .ok_or_else(unavailable)?;
                &host
            }
        };
    }
    Ok(true)
}

pub(super) struct UserInfo {
    pub username: String,
    pub display: String,
    pub verified: bool,
}

pub(super) fn user_info(lua: &Lua, ctx: &super::world::WorldRef, uid: i64) -> Option<UserInfo> {
    if uid <= 0 {
        return None;
    }
    let row = keyed_record(lua, ctx, "userInfo", &uid.to_string())?;
    parse_profile(&row, uid)
}

fn parse_profile(row: &Value, uid: i64) -> Option<UserInfo> {
    let (username, display, verified) = profile_fields(row, uid)?;
    Some(UserInfo {
        username: username.to_owned(),
        display: display.to_owned(),
        verified,
    })
}

// Resolve each requested ID once. Only absent records may use roster data;
// an explicit null or malformed host record is never a request for fallback.
pub(super) fn profiles(
    lua: &Lua,
    ctx: &super::world::WorldRef,
    ids: impl IntoIterator<Item = i64>,
    players: Option<&str>,
) -> std::collections::HashMap<i64, UserInfo> {
    resolve_profiles(lua, ctx, ids, players).0
}

pub(super) fn resolve_profiles(
    lua: &Lua,
    ctx: &super::world::WorldRef,
    ids: impl IntoIterator<Item = i64>,
    players: Option<&str>,
) -> (std::collections::HashMap<i64, UserInfo>, std::collections::HashSet<i64>) {
    use super::world;
    use std::collections::{HashMap, HashSet};
    let mut out = HashMap::new();
    let mut missing = HashSet::new();
    for uid in ids {
        if !(1..(1 << 53)).contains(&uid) {
            continue;
        }
        match keyed_record(lua, ctx, "userInfo", &uid.to_string()) {
            Some(row) => {
                if let Some(profile) = parse_profile(&row, uid) {
                    out.insert(uid, profile);
                }
            }
            None => {
                missing.insert(uid);
            }
        }
    }
    let Some(players) = players.filter(|_| !missing.is_empty()) else {
        return (out, missing);
    };
    let mut roster = HashMap::new();
    for child in world::children(ctx, players) {
        {
            let w = ctx.borrow();
            if !w.nodes.is_live(&child) || w.nodes.class_name(&child) != Some("Player") {
                continue;
            }
        }
        let uid = super::services::player_user_id(ctx, &child);
        if missing.contains(&uid) {
            roster
                .entry(uid)
                .and_modify(|v| *v = None)
                .or_insert(Some(child));
        }
    }
    for (uid, child) in roster {
        missing.remove(&uid);
        let Some(child) = child else { continue };
        let Some(username) = ctx
            .borrow()
            .nodes
            .header_name(&child)
            .filter(|n| !n.is_empty() && n.len() <= 64)
            .map(|n| n.into_owned())
        else {
            continue;
        };
        let display = world::get_property(ctx, &child, "DisplayName")
            .ok()
            .and_then(|v| {
                v.as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 256)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| username.clone());
        let verified = world::get_property(ctx, &child, "HasVerifiedBadge")
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        out.insert(
            uid,
            UserInfo {
                username,
                display,
                verified,
            },
        );
    }
    (out, missing)
}

pub(super) fn profile_id_matches(row: &Value, uid: i64) -> bool {
    ["Id", "id", "UserId", "userId", "user_id"].iter()
        .all(|key| row.get(*key).is_none_or(|v| v.as_i64() == Some(uid)))
}

pub(super) fn profile_fields(row: &Value, uid: i64) -> Option<(&str, &str, bool)> {
    let (username, display, verified) = partial_profile(row, uid)?;
    let username = username?;
    Some((username, display.unwrap_or(username), verified))
}

// Keep missing names distinct until all chunks of a friend list are merged.
pub(super) fn partial_profile(row: &Value, uid: i64) -> Option<(Option<&str>, Option<&str>, bool)> {
    let fields = row.as_object()?;
    if !profile_id_matches(row, uid) {
        return None;
    }
    let agreed = |keys: &[&str]| {
        let mut values = keys.iter().filter_map(|key| fields.get(*key));
        let first = values.next();
        values.all(|v| Some(v) == first).then_some(first)
    };
    let username = match agreed(&["Username", "username", "name"])? {
        Some(value) => Some(value.as_str().filter(|s| !s.is_empty() && s.len() <= 64)?),
        None => None,
    };
    let display = match agreed(&["DisplayName", "displayName", "display_name"])? {
        Some(value) => Some(value.as_str().filter(|s| s.len() <= 256)?).filter(|s| !s.is_empty()),
        None => None,
    };
    let verified = match agreed(&["HasVerifiedBadge", "hasVerifiedBadge", "has_verified_badge"])? {
        Some(value) => value.as_bool()?,
        None => false,
    };
    Some((username, display, verified))
}

#[derive(Default)]
pub(crate) struct ProfileIndex(std::cell::OnceCell<std::collections::HashMap<String, i64>>);

impl ProfileIndex {
    fn lookup(&self, rows: &Value, key: &str) -> Option<i64> {
        let rows = rows.as_object()?;
        let index = self.0.get_or_init(|| {
            let mut names = std::collections::HashMap::new();
            for (raw, row) in rows {
                let Ok(id) = raw.parse::<i64>() else { continue };
                if !(1..(1 << 53)).contains(&id) || id.to_string() != *raw {
                    continue;
                }
                let Some((username, _, _)) = profile_fields(row, id) else {
                    continue;
                };
                // Ambiguous names must not depend on snapshot ordering.
                names
                    .entry(username.to_ascii_lowercase())
                    .and_modify(|v| *v = 0)
                    .or_insert(id);
            }
            names
        });
        index.get(key).copied()
    }
}

// Offline worlds may have only replicated Player nodes. Never treat a
// script-editable roster as a substitute for a live account lookup.
fn roster_entry(
    ctx: &super::world::WorldRef,
    players: &str,
    id: Option<i64>,
    name: Option<&str>,
) -> Option<(i64, String)> {
    if ctx.borrow().snapshot["offline_sandbox"] != true {
        return None;
    }
    let children = super::world::children(ctx, players);
    let mut found = None;
    for child in &children {
        let matches = {
            let world = ctx.borrow();
            if !world.nodes.is_live(child) || world.nodes.class_name(child) != Some("Player") {
                continue;
            }
            name.is_none_or(|s| world.nodes.header_name(child).is_some_and(|n| n.eq_ignore_ascii_case(s)))
        };
        if !matches {
            continue;
        }
        let uid = super::services::player_user_id(ctx, child);
        if !(1..(1 << 53)).contains(&uid) || id.is_some_and(|wanted| uid != wanted) {
            continue;
        }
        if found.is_some() {
            return None;
        }
        found = Some((uid, child));
    }
    let (uid, child) = found?;
    // A unique name can still refer to an ambiguous UserId. Check only
    // successful name lookups, reusing the same roster without a second index.
    if name.is_some() && children.iter().any(|other| {
        let is_other_player = {
            let world = ctx.borrow();
            other != child && world.nodes.is_live(other)
                && world.nodes.class_name(other) == Some("Player")
        };
        is_other_player && super::services::player_user_id(ctx, other) == uid
    }) {
        return None;
    }
    let username = ctx.borrow().nodes.header_name(child)?.into_owned();
    (!username.is_empty() && username.len() <= 64).then_some((uid, username))
}

pub(super) fn username(
    lua: &Lua,
    ctx: &super::world::WorldRef,
    players: &str,
    uid: i64,
) -> mlua::Result<Option<String>> {
    if !(1..(1 << 53)).contains(&uid) {
        return Err(mlua::Error::runtime("user not found"));
    }
    if let Some(row) = keyed_record(lua, ctx, "userInfo", &uid.to_string()) {
        return profile_fields(&row, uid)
            .map(|(name, _, _)| Some(name.to_owned()))
            .ok_or_else(|| mlua::Error::runtime("user not found"));
    }
    Ok(roster_entry(ctx, players, Some(uid), None).map(|(_, name)| name))
}

// A name index or pending web result may predate a session profile
// replacement. An absent profile is fine; a mask or mismatch is not.
pub(super) fn checked_user_id(
    lua: &Lua, ctx: &super::world::WorldRef, name: &str, uid: i64,
) -> mlua::Result<i64> {
    if !(1..(1 << 53)).contains(&uid) || keyed_record(lua, ctx, "userInfo", &uid.to_string())
        .is_some_and(|row| !profile_fields(&row, uid).is_some_and(|(n, _, _)| n.eq_ignore_ascii_case(name)))
    {
        return Err(mlua::Error::runtime("user not found"));
    }
    Ok(uid)
}

pub(super) fn user_id(
    lua: &Lua,
    ctx: &super::world::WorldRef,
    players: &str,
    name: &str,
) -> mlua::Result<Option<i64>> {
    let missing = || mlua::Error::runtime("user not found");
    let key = name.to_ascii_lowercase();
    if let Some(record) = keyed_record(lua, ctx, "userIds", &key) {
        return checked_user_id(lua, ctx, name, record.as_i64().ok_or_else(missing)?).map(Some);
    }
    let world = ctx.borrow();
    let snapshot = &world.snapshot;
    if let Some(id) = snapshot
        .profile_index
        .lookup(&snapshot["client_api"]["userInfo"], &key)
    {
        return (1..(1 << 53)).contains(&id).then_some(Some(id)).ok_or_else(missing);
    }
    drop(world);
    let Some((uid, _)) = roster_entry(ctx, players, None, Some(name)) else {
        return Ok(None);
    };
    checked_user_id(lua, ctx, name, uid).map(Some)
}

impl Runtime {
    /// Replace or disconnect the session's badge reader. Outstanding
    /// responses from a previous reader are never reused by a new one.
    pub fn set_badge_award_reader(&mut self, reader: Option<Arc<dyn BadgeAwardReader>>) -> Result<(), String> {
        self.with_host_world(|lua, world| {
            set_award_reader(lua, reader);
            world.borrow_mut().note_snapshot_write();
            Ok(())
        })?.ok_or_else(|| "Client closed".to_owned())
    }

    /// Register a per-session provider, or disconnect it with None. Explicit
    /// snapshot values (including false and null) always take precedence.
    /// The provider is not shared with worker Actors. Use patch_client_data
    /// for data that must propagate to Actors on the next world sync.
    pub fn set_client_data_provider(
        &mut self,
        provider: Option<Box<dyn Provider>>,
    ) -> Result<(), String> {
        self.with_host_world(|lua, world| {
            let before = observed_properties(lua, world, |_| true);
            let social = services::watch_social(lua, world, |_| true);
            let subscriptions = subscription_changes(lua, world, None, provider.as_deref());
            match provider {
                Some(p) => {
                    lua.set_app_data(Installed(p));
                }
                None => {
                    lua.remove_app_data::<Installed>();
                }
            }
            let mut w = world.borrow_mut();
            w.note_snapshot_write();
            w.snapshot.invalidate_media();
            w.snapshot.profile_index = std::rc::Rc::default();
            drop(w);
            services::player_stream::refresh_requests(lua, world);
            refresh_video_frames(lua, world)?;
            notify_subscriptions(lua, world, subscriptions)?;
            services::notify_social(lua, world, social)?;
            notify_properties(lua, world, before)
        })?
        .ok_or_else(|| "Client closed".to_owned())
    }

    /// Owner-thread update without a replication delta. Replace whole topics
    /// including optional `serverTime` (estimated server Unix seconds at
    /// receipt). Supply it in the initial snapshot for an immediate anchor;
    /// later corrections are rate limited. Null cancels pending correction.
    /// Updates are atomic; null removes a topic and allows provider fallback again.
    /// The sensors topic accepts right-handed [x,y,z] samples: RotationRate
    /// (rad/s), Gravity and LinearAcceleration (m/s², gravity excluded from
    /// linear acceleration). Supply any legacy UIS records in the same patch.
    /// connectedGamepads lists present slots (e.g. ["Gamepad1","Gamepad3"])
    /// when GamepadEnabled is true. An empty array or null disconnects all.
    /// gamepadKeys maps connected slots to KeyCode names, for example
    /// {"Gamepad1":["ButtonA","Thumbstick1"]}. Input events add observed
    /// controls for the lifetime of the connection.
    /// haptics maps connected controller slots to supported VibrationMotor
    /// names, e.g. {"Gamepad1":["Large","Small"]}. Frame haptic_motors
    /// effects carry changed levels keyed by slot and then motor name.
    /// This is a trusted host operation, never a script command.
    pub fn patch_client_data(&mut self, patch: Value) -> Result<(), String> {
        let Value::Object(patch) = patch else {
            return Err("Expected client data object".into());
        };
        if patch.len() > 128
            || patch.keys().any(|k| {
                k.is_empty() || k.len() > 64 || !k.bytes().all(|c| c.is_ascii_alphanumeric())
            })
        {
            return Err("Invalid client data topic".into());
        }
        let slots = patch.get("connectedGamepads").map(crate::rust_host::input::gamepad_slots)
            .transpose().map_err(|e| e.to_string())?;
        self.with_host_world(|lua, world| {
            if patch.is_empty() {
                return Ok(());
            }
            if world
                .borrow()
                .snapshot
                .get("client_api")
                .is_some_and(|v| !v.is_object() && !v.is_null())
            {
                return Err("Invalid client data snapshot".into());
            }
            let before = observed_properties(lua, world, |topic| patch.contains_key(topic));
            let social = services::watch_social(lua, world, |topic| patch.contains_key(topic));
            let subscriptions = patch.get("subscription")
                .map(|next| subscription_changes(lua, world, Some(next), None)).unwrap_or_default();
            let mut w = world.borrow_mut();
            w.note_snapshot_write();
            let video_changed = patch.contains_key("video");
            let workspace_changed = patch.contains_key("workspaceSettings");
            let haptics_changed = patch.contains_key("haptics");
            w.snapshot.patch_client_data(patch);
            drop(w);
            if haptics_changed {
                crate::rust_host::input::refresh_haptics(lua,world);
            }
            if let Some(mask) = slots {
                crate::rust_host::input::refresh_gamepads(lua,world,mask).map_err(|e| e.to_string())?;
            }
            if workspace_changed {
                services::player_stream::refresh_requests(lua, world);
            }
            if video_changed {
                refresh_video_frames(lua, world)?;
            }
            notify_subscriptions(lua, world, subscriptions)?;
            services::notify_social(lua, world, social)?;
            notify_properties(lua, world, before)
        })?
        .ok_or_else(|| "Client closed".to_owned())
    }
}
