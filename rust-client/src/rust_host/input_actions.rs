//! New-style `InputAction`/`InputContext` bindings. State is local to this
//! runtime: bindings declare the keys, `Fire` and the input bridge drive
//! state, and `GetState` returns the typed value for the action's `Type`.
use super::{
    enums, signals,
    world::{self, WorldRef},
};
use mlua::{Lua, MultiValue, Value};
use serde_json::{json, Value as Json};

const MAX_STATE_PUSHES: usize = 64;

fn error(message: &str) -> mlua::Error {
    mlua::Error::RuntimeError(message.into())
}

/// Actions store state directly in their typed property so normal property
/// reads and the API agree.
fn state_key(kind: i64) -> &'static str {
    match kind {
        1 => "Direction1DState",
        2 => "Direction2DState",
        3 => "Direction3DState",
        4 => "ViewportPositionState",
        5 => "CFrameState",
        _ => "BoolState",
    }
}

fn action_type(ctx: &WorldRef, id: &str) -> mlua::Result<i64> {
    Ok(world::get_property(ctx, id, "Type")
        .ok()
        .and_then(|v| {
            v.get("$enum").and_then(|v| v.get("value"))
                .and_then(Json::as_i64)
                .or_else(|| v.as_i64())
        })
        .unwrap_or(0))
}

/// Zero value for the action's declared type.
fn empty_state(kind: i64) -> Json {
    match kind {
        1 => json!(0.),
        2 => json!({"$vector2":[0.,0.]}),
        3 => json!({"$vector3":[0.,0.,0.]}),
        4 => json!({"$vector2":[0.,0.]}),
        5 => json!({"$cframe":{"position":[0.,0.,0.],"rotation":super::cframe::IDENTITY_ROT}}),
        _ => json!(false),
    }
}

fn read_state(ctx: &WorldRef, id: &str) -> mlua::Result<Json> {
    let kind = action_type(ctx, id)?;
    let stored = ctx
        .borrow()
        .nodes
        .get(id)
        .and_then(|n| n.local_overrides.get(state_key(kind)).cloned());
    Ok(stored.unwrap_or_else(|| empty_state(kind)))
}

/// Validate a state value against the action type and store it.
fn write_state(ctx: &WorldRef, id: &str, kind: i64, value: Json) -> mlua::Result<Json> {
    let valid = match (kind, &value) {
        (0, Json::Bool(_)) => true,
        (5, v) => v.get("$cframe").is_some() && super::movement::cframe_from_json_lenient(v).is_ok(),
        (1, v) => v.as_f64().is_some_and(f64::is_finite),
        (2 | 4, v) => v
            .get("$vector2")
            .and_then(Json::as_array)
            .is_some_and(|a| a.len() == 2),
        (3, v) => v
            .get("$vector3")
            .and_then(Json::as_array)
            .is_some_and(|a| a.len() == 3),
        _ => false,
    };
    if !valid {
        return Err(error("action state does not match the action Type"));
    }
    let mut world = ctx.borrow_mut();
    let node = world.nodes.get_mut(id).ok_or_else(|| error("action unavailable"))?;
    node.local_overrides.insert(state_key(kind).into(), value.clone());
    world.motion_actions.remove(id);
    world.pointer_impulses.remove(id);
    Ok(value)
}

fn get_state(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    if !args.is_empty() {
        return Err(error("GetState takes no arguments"));
    }
    if !world::is_a(ctx, id, "InputAction") {
        return Err(error("InputAction receiver required"));
    }
    let value = read_state(ctx, id)?;
    Ok(MultiValue::from_vec(vec![super::values::from_json(lua, &value)?]))
}

fn fire(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    if !world::is_a(ctx, id, "InputAction") {
        return Err(error("InputAction receiver required"));
    }
    let kind = action_type(ctx, id)?;
    let requested = match args.into_iter().next() {
        Some(Value::Nil) | None => empty_state(kind),
        Some(value) => super::values::to_json(lua, &value)?,
    };
    let value = write_state(ctx, id, kind, requested)?;
    let encoded = super::values::from_json(lua, &value)?;
    if kind == 0 {
        let pressed = value.as_bool().unwrap_or(false);
        signals::fire(
            lua,
            ctx,
            id,
            if pressed { "Pressed" } else { "Released" },
            MultiValue::new(),
        )?;
    }
    signals::fire(
        lua,
        ctx,
        id,
        "StateChanged",
        MultiValue::from_vec(vec![encoded]),
    )?;
    Ok(MultiValue::new())
}

fn bindings(ctx: &WorldRef, id: &str) -> Vec<String> {
    world::children(ctx, id)
        .into_iter()
        .filter(|child| world::is_a(ctx, child, "InputBinding"))
        .collect()
}

fn get_bindings(lua: &Lua, ctx: &WorldRef, id: &str, _args: MultiValue) -> mlua::Result<MultiValue> {
    if !world::is_a(ctx, id, "InputAction") {
        return Err(error("InputAction receiver required"));
    }
    let mut out = MultiValue::new();
    for child in bindings(ctx, id) {
        out.push_back(world::instance(lua, ctx, &child)?);
    }
    Ok(out)
}

fn preferred_bindings(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let mut out = MultiValue::new();
    let count = args
        .into_iter()
        .next()
        .and_then(|v| match v {
            Value::Integer(n) => Some(n),
            _ => None,
        })
        .unwrap_or(i32::MAX as i64)
        .clamp(0, 1024) as usize;
    if !world::is_a(ctx, id, "InputAction") {
        return Ok(out);
    }
    for child in bindings(ctx, id).into_iter().take(count) {
        out.push_back(world::instance(lua, ctx, &child)?);
    }
    Ok(out)
}

fn context_actions(lua: &Lua, ctx: &WorldRef, id: &str, _args: MultiValue) -> mlua::Result<MultiValue> {
    if !world::is_a(ctx, id, "InputContext") {
        return Err(error("InputContext receiver required"));
    }
    let mut out = MultiValue::new();
    for child in world::descendants(ctx, id) {
        if world::is_a(ctx, &child, "InputAction") && world::input_context(ctx,&child).as_deref()==Some(id) {
            out.push_back(world::instance(lua, ctx, &child)?);
        }
    }
    Ok(out)
}

pub(super) fn reset_disabled(lua:&Lua,ctx:&WorldRef,id:&str)->mlua::Result<()> {
    if enabled(ctx,id) {return Ok(());}
    let actions=if world::is_a(ctx,id,"InputContext") {
        world::descendants(ctx,id).into_iter().filter(|a| world::is_a(ctx,a,"InputAction")
            && world::input_context(ctx,a).as_deref()==Some(id)).collect()
    } else {vec![id.to_owned()]};
    for action in actions {
        for binding in bindings(ctx,&action) {
            ctx.borrow_mut().pressed_triggers.remove(&binding);
        }
        let kind=action_type(ctx,&action)?;
        if read_state(ctx,&action)? != empty_state(kind) {
            fire(lua,ctx,&action,MultiValue::new())?;
        }
    }
    Ok(())
}

struct Route {
    id:String,
    priority:i64,
    sink:bool,
    active:bool,
}

fn routes(ctx:&WorldRef)->Vec<Route>{
    let ids=ctx.borrow().nodes.class_ids("InputAction");
    let mut routes=Vec::with_capacity(ids.len());
    for id in ids {
        if !ctx.borrow().nodes.is_live(&id){continue;}
        let context=world::input_context(ctx,&id);
        let property=|field|context.as_ref().and_then(|c|world::stored_property(ctx,c,field));
        let active=ctx.borrow().nodes.live_parent(&id).is_some()
            && world::stored_property(ctx,&id,"Enabled")!=Some(json!(false))
            && property("Enabled")!=Some(json!(false));
        // Luau number writes may store integral priorities as JSON floats.
        let priority=property("Priority").and_then(|v|v.as_f64()).unwrap_or(1000.) as i64;
        let sink=property("Sink")==Some(json!(true));
        routes.push(Route{id,priority,sink,active});
    }
    routes.sort_by_key(|r|std::cmp::Reverse(r.priority));
    routes
}

fn key(ctx: &WorldRef, id: &str, field: &str) -> Option<&'static str> {
    let v = world::stored_property(ctx, id, field)?;
    let item = &v["$enum"];
    if let Some(n) = item["value"].as_i64().or_else(|| v.as_i64()) {
        return enums::catalog_name("KeyCode", n);
    }
    let name = item["name"].as_str().or_else(|| v.as_str())?;
    enums::catalog_iter("KeyCode")?
        .find(|(k, _)| *k == name)
        .map(|(k, _)| k)
}

fn scaled<const N: usize>(
    ctx: &WorldRef,
    id: &str,
    mut v: [f64; N],
    scale: f64,
    composite: bool,
) -> Option<[f64; N]> {
    if composite && world::stored_property(ctx, id, "ClampMagnitudeToOne") != Some(json!(false)) {
        let norm = v.iter().fold(0_f64, |a, b| a.hypot(*b)).max(1.);
        for n in &mut v {
            *n /= norm;
        }
    }
    let (field, tag) = if N == 2 {
        ("Vector2Scale", "$vector2")
    } else {
        ("Vector3Scale", "$vector3")
    };
    let factors = world::stored_property(ctx, id, field);
    for (i, n) in v.iter_mut().enumerate() {
        *n *= scale
            * factors
                .as_ref()
                .and_then(|f| f[tag][i].as_f64())
                .unwrap_or(1.);
        if !(*n as f32).is_finite() {
            return None;
        }
    }
    Some(v)
}

#[path = "input_direction.rs"]
mod direction;
pub(super) use direction::dispatch;


fn action_name(name: &str) -> &str {
    name
}

/// Composite directional bindings (Up/Down/Left/Right) of a Direction2D action.
const DIRECTIONS: [(&str, [f64; 2]); 4] = [
    ("Up", [0., 1.]),
    ("Down", [0., -1.]),
    ("Left", [-1., 0.]),
    ("Right", [1., 0.]),
];

#[cfg(test)]
/// Drive every enabled InputAction whose bindings cover `key` in `ctx`. Called
/// from the input bridge for real and synthetic key events, after the key's
/// own contact was recorded, so `held` reports every key currently down.
/// Returns each changed action with its new state.
pub fn dispatch_key(
    ctx: &WorldRef,
    key: &str,
    _down: bool,
    repeat: bool,
    held: &dyn Fn(&str) -> bool,
) -> Vec<(String, Json)> {
    dispatch(ctx,key,repeat,&|k|held(k).then_some((1.,1)),&|_| [0.;2])
}

#[path = "input_motion.rs"]
pub(super) mod motion;
#[path = "input_pointer.rs"]
pub(super) mod pointer;

/// `InputBinding:Fire(state)` forwards the value to the parent InputAction.
fn binding_fire(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    if !world::is_a(ctx, id, "InputBinding") {
        return Err(error("InputBinding receiver required"));
    }
    let action = ctx
        .borrow()
        .nodes
        .get(id)
        .and_then(|n| n.parent.clone())
        .filter(|parent| world::is_a(ctx, parent, "InputAction"))
        .ok_or_else(|| error("InputBinding has no parent InputAction"))?;
    fire(lua, ctx, &action, args)
}

pub fn install(_lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    let _ = MAX_STATE_PUSHES;
    for (name, func) in [
        ("GetState", get_state as world::Method),
        ("Fire", fire),
        ("GetInputBindings", get_bindings),
        ("GetPreferredBindingList", preferred_bindings),
    ] {
        world::register_method(ctx, "InputAction", name, func);
    }
    world::register_method(ctx, "InputContext", "GetInputActions", context_actions);
    world::register_method(ctx, "InputBinding", "Fire", binding_fire);
    world::register_method(ctx, "InputBinding", "Recalibrate", motion::recalibrate);
    fn action_event(
        lua: &Lua,
        ctx: &WorldRef,
        id: &str,
        key: &str,
    ) -> mlua::Result<Option<Value>> {
        if !world::is_a(ctx, id, "InputAction") {
            return Ok(None);
        }
        signals::signal(lua, ctx, id, key).map(Some)
    }
    for name in [
        "Pressed",
        "Released",
        "StateChanged",
        "InputBindingsChanged",
    ] {
        world::register_keyed_getter(ctx, name, action_event);
    }
    world::register_keyed_getter(ctx, "InputActionsChanged", |lua, ctx, id, _key| {
        if !world::is_a(ctx, id, "InputContext") {
            return Ok(None);
        }
        signals::signal(lua, ctx, id, "InputActionsChanged").map(Some)
    });
    // Typed state properties mirror the last Fire/GetState value.
    for key in [
        "BoolState",
        "Direction1DState",
        "Direction2DState",
        "Direction3DState",
        "ViewportPositionState",
    ] {
        world::register_keyed_getter(ctx, key, |lua, ctx, id, key| {
            if !world::is_a(ctx, id, "InputAction") {
                return Ok(None);
            }
            let _kind = match key {
                "BoolState" => 0,
                "Direction1DState" => 1,
                "Direction2DState" => 2,
                "Direction3DState" => 3,
                _ => 4,
            };
            super::values::from_json(lua, &read_state(ctx, id)?).map(Some)
        });
    }
    let _ = action_name;
    let _ = enums::install;
    Ok(())
}

/// Workspace.AuthorityMode is Server (enum value 0).
fn server_authority(ctx: &WorldRef) -> bool {
    let Some(workspace) = ctx.borrow().services.get("Workspace").cloned() else {
        return false;
    };
    let Some(mode) = world::stored_property(ctx, &workspace, "AuthorityMode") else {
        return false;
    };
    let mode = mode
        .as_i64()
        .or_else(|| mode.get("$enum").and_then(|e| e.get("value")).and_then(Json::as_i64));
    mode == Some(0)
}

fn local_player(ctx: &WorldRef) -> Option<String> {
    let world = ctx.borrow();
    let id = world.snapshot.get("local_player").and_then(Json::as_str)?;
    world.nodes.is_live(id).then(|| id.to_owned())
}

/// The input a server-authority client replicates each simulation step.
///
/// In `Workspace.AuthorityMode = Server` places the server simulates the
/// character from the client's InputAction states (Roblox's
/// `InputReplicator::sendInputs`, packet 166): every enabled InputAction of an
/// enabled InputContext under the local Player whose state differs from its
/// type's default (`InputReplicatorOmitDefaultActions`; the server resets
/// actions missing from a frame). Actions are named by the index of their
/// server Guid, so only server-created actions qualify. Also reports the
/// CurrentCamera CFrame. Returns `None` outside server-authority places.
pub fn replicated_state(ctx: &WorldRef) -> Option<Json> {
    if !server_authority(ctx) {
        return None;
    }
    let player = local_player(ctx)?;
    let mut rows = Vec::new();
    for child in world::children(ctx, &player) {
        let skip = matches!(
            ctx.borrow().nodes.class_name(&child),
            Some("PlayerGui" | "PlayerScripts" | "Backpack" | "StarterGear")
        );
        if skip {
            continue;
        }
        let mut ids = vec![child.clone()];
        ids.extend(world::descendants(ctx, &child));
        for id in ids {
            if rows.len() >= 64 {
                break;
            }
            if !world::is_a(ctx, &id, "InputAction") || !enabled(ctx, &id) {
                continue;
            }
            let Some(context) = ctx.borrow().nodes.live_parent(&id) else {
                continue;
            };
            if !world::is_a(ctx, &context, "InputContext") || !enabled(ctx, &context) {
                continue;
            }
            if ctx.borrow().nodes.server_owned(&id) != Some(true) {
                continue;
            }
            let Some(index) = id.split_once(':').and_then(|(_, i)| i.parse::<u32>().ok()) else {
                continue;
            };
            let kind = action_type(ctx, &id).unwrap_or(0);
            let Ok(state) = read_state(ctx, &id) else { continue };
            let value = match kind {
                0 => match state.as_bool() {
                    Some(true) => json!(true),
                    _ => continue,
                },
                1 => match state.as_f64() {
                    Some(v) if v != 0.0 => json!(v),
                    _ => continue,
                },
                2 | 4 => {
                    let Some(v) = state.get("$vector2").and_then(Json::as_array) else { continue };
                    let x = v.first().and_then(Json::as_f64).unwrap_or(0.0);
                    let y = v.get(1).and_then(Json::as_f64).unwrap_or(0.0);
                    // The server's default ViewportPosition is (-1, -1); an
                    // action this runtime never drove still reads (0, 0).
                    let unset = (x == 0.0 && y == 0.0) || (kind == 4 && x == -1.0 && y == -1.0);
                    if unset {
                        continue;
                    }
                    json!([x, y])
                }
                3 => {
                    let Some(v) = state.get("$vector3").and_then(Json::as_array) else { continue };
                    let c: Vec<f64> = (0..3).map(|i| v.get(i).and_then(Json::as_f64).unwrap_or(0.0)).collect();
                    if c.iter().all(|n| *n == 0.0) {
                        continue;
                    }
                    json!(c)
                }
                _ => continue,
            };
            rows.push(json!({"index": index, "type": kind, "value": value}));
        }
    }
    // The camera the input is relative to (Player:GetCameraState on the
    // server reads what the input frames carry).
    let camera = super::camera::current_camera(ctx)
        .and_then(|camera| world::get_property(ctx, &camera, "CFrame").ok())
        .filter(|cframe| cframe.get("$cframe").is_some())
        .unwrap_or(Json::Null);
    Some(json!({"actions": rows, "camera": camera}))
}

fn enabled(ctx: &WorldRef, id: &str) -> bool {
    world::get_property(ctx, id, "Enabled")
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}
