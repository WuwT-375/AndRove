//! Local 3D DragDetector capture. Hit-test once on press and keep that
//! detector until release, even if the cursor leaves the picked part.
use super::*;
use crate::rust_host::{camera, cframe, geometry, signals, values};

const STYLE: &str = "\0drag-style";
const POLICY: &str = "\0drag-policy";
const CONSTRAINT: &str = "\0drag-constraint";

#[derive(Clone)]
pub(super) struct Active {
    last: Instant,
    id: String,
    target: String,
    player: String,
    touch: Option<String>,
    start: mlua::Table,
    last_ray: Value,
    last_view: Value,
    switch: bool,
}

fn driver(lua: &Lua) -> mlua::Result<mlua::Table> {
    const KEY: &str = "Rove.Input.DragDetector";
    if let Some(lib) = lua.named_registry_value::<Option<mlua::Table>>(KEY)? {
        return Ok(lib);
    }
    let lib = lua
        .load(include_str!("drag_detector.luau"))
        .set_name("DragDetector")
        .eval::<mlua::Table>()?;
    lua.set_named_registry_value(KEY, &lib)?;
    Ok(lib)
}
fn first(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<Option<Function>> {
    Ok(signals::engine_callbacks(lua, ctx, id, key)?
        .into_iter()
        .next()
        .map(|v| v.0))
}
fn add(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let priority = match args.front() {
        Some(Value::Integer(v)) => i32::try_from(*v).ok(),
        Some(Value::Number(v))
            if v.is_finite() && *v >= i32::MIN as f64 && *v <= i32::MAX as f64 =>
        {
            Some(*v as i32)
        }
        _ => None,
    }
    .ok_or_else(|| mlua::Error::runtime("AddConstraintFunction expects an integer priority"))?;
    let Some(Value::Function(f)) = args.get(1) else {
        return Err(mlua::Error::runtime(
            "AddConstraintFunction expects a function",
        ));
    };
    let value =
        signals::engine_callback(lua, ctx, id, CONSTRAINT, Some(f.clone()), Some(priority))?;
    Ok(MultiValue::from_vec(vec![value]))
}
fn restart(lua: &Lua, ctx: &WorldRef, id: &str, _: MultiValue) -> mlua::Result<MultiValue> {
    let s = state(lua)?;
    let active = s
        .borrow()
        .drag
        .as_deref()
        .filter(|active| active.id == id)
        .cloned();
    if let Some(active) = active {
        if !enabled(ctx, id)
            || ctx.borrow().nodes.live_parent(id).as_deref() != Some(active.target.as_str())
        {
            finish(lua, ctx)?;
            return Ok(MultiValue::new());
        }
        let next = driver(lua)?
            .get::<Function>("restart")?
            .call::<mlua::Table>((
                active.start,
                active.last_ray,
                active.last_view,
                active.switch,
            ))?;
        if let Some(a) = s.borrow_mut().drag.as_mut().filter(|a| a.id == id) {
            a.start = next;
        }
    }
    Ok(MultiValue::new())
}
pub(super) fn install(ctx: &WorldRef) {
    world::register_method(ctx, "DragDetector", "RestartDrag", restart);
    world::register_method(ctx, "DragDetector", "AddConstraintFunction", add);
    for (name, slot) in [
        ("SetPermissionPolicyFunction", POLICY),
        ("SetDragStyleFunction", STYLE),
    ] {
        world::register_method_closure(ctx, "DragDetector", name, move |lua, ctx, id, args| {
            let f = match args.front() {
                Some(Value::Function(f)) => Some(f.clone()),
                Some(Value::Nil) => None,
                _ => {
                    return Err(mlua::Error::runtime(format!(
                        "{name} expects a function or nil"
                    )))
                }
            };
            signals::engine_callback(lua, ctx, id, slot, f, None)?;
            Ok(MultiValue::new())
        });
    }
}

fn flag(ctx: &WorldRef, id: &str, key: &str, default: bool) -> bool {
    world::get_property(ctx, id, key)
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(default)
}
fn enabled(ctx: &WorldRef, id: &str) -> bool {
    ctx.borrow().nodes.is_live(id)
        && flag(ctx, id, "RunLocally", false)
        && flag(ctx, id, "Enabled", true)
}
fn reach(ctx: &WorldRef, character: &str, hit: [f64; 3]) -> Option<f64> {
    let root = ctx
        .borrow()
        .first_child_named(character, "HumanoidRootPart")
        .or_else(|| world::ref_id(&world::get_property(ctx, character, "PrimaryPart").ok()?))?;
    let p = world::get_property(ctx, &root, "Position").ok()?;
    let xyz = &p["$vector3"];
    Some(
        (hit[0] - xyz[0].as_f64()?)
            .hypot(hit[1] - xyz[1].as_f64()?)
            .hypot(hit[2] - xyz[2].as_f64()?),
    )
}

fn detector(ctx: &WorldRef, part: &str, distance: f64) -> Option<(String, String)> {
    let mut id = part.to_owned();
    for _ in 0..128 {
        if world::is_a(ctx, &id, "Workspace") {
            break;
        }
        if world::is_a(ctx, &id, "Model") || id == part {
            for dd in world::children(ctx, &id) {
                if ctx.borrow().nodes.live_class_name(&dd) != Some("DragDetector")
                    || !enabled(ctx, &dd)
                {
                    continue;
                }
                let max = world::get_property(ctx, &dd, "MaxActivationDistance")
                    .ok()
                    .and_then(|v| v.as_f64())
                    .unwrap_or(32.);
                if distance <= max {
                    return Some((dd, id));
                }
            }
        }
        id = ctx.borrow().nodes.parent(&id).flatten()?;
    }
    None
}
fn mode_switch(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<bool> {
    let value = world::get_property(ctx, id, "KeyboardModeSwitchKeyCode")?;
    let name = value["$enum"]["name"].as_str().unwrap_or("LeftControl");
    Ok(state(lua)?
        .borrow()
        .contacts
        .values()
        .any(|c| c.input_type == "Keyboard" && c.key == name))
}

fn finish(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    let active = state(lua)?.borrow_mut().drag.take();
    if let Some(a) = active.filter(|a| ctx.borrow().nodes.is_live(&a.id)) {
        signals::fire(
            lua,
            ctx,
            &a.id,
            "DragEnd",
            MultiValue::from_vec(vec![world::instance(lua, ctx, &a.player)?]),
        )?;
    }
    Ok(())
}

pub(super) fn hold(lua: &Lua, ctx: &WorldRef, now: Instant) -> mlua::Result<()> {
    let s = state(lua)?;
    let (active, dt) = {
        let mut state = s.borrow_mut();
        let Some(a) = state.drag.as_mut() else {
            return Ok(());
        };
        let dt = now
            .saturating_duration_since(a.last)
            .as_secs_f64()
            .min(1. / 20.);
        a.last = now;
        (a.clone(), dt)
    };
    if !enabled(ctx, &active.id)
        || ctx.borrow().nodes.parent(&active.id).flatten().as_deref() != Some(&active.target)
    {
        return finish(lua, ctx);
    }
    driver(lua)?
        .get::<Function>("hold")?
        .call::<()>((active.start, dt))
}

pub(super) fn dispatch(
    lua: &Lua,
    ctx: &WorldRef,
    kind: &str,
    phase: &str,
    input: &str,
    event: &Json,
) -> mlua::Result<()> {
    let s = state(lua)?;
    let press = matches!(kind, "Touch" | "MouseButton1") && phase == "Begin";
    let touch = (kind == "Touch").then_some(input);
    if press {
        if event["processed"] == true
            || s.borrow().drag.is_some()
            || ctx.borrow().nodes.static_class_count(&["DragDetector"]) == 0
        {
            return Ok(());
        }
    } else {
        if s.borrow().drag.is_none() {
            return Ok(());
        }
        if kind == "Focus" {
            return if phase == "Begin" {
                Ok(())
            } else {
                finish(lua, ctx)
            };
        }
        if s.borrow()
            .drag
            .as_ref()
            .is_some_and(|d| d.touch.as_deref() != touch)
        {
            return Ok(());
        }
        if matches!(phase, "End" | "Cancel") && kind != "MouseMovement" {
            return finish(lua, ctx);
        }
        if phase != "Change" {
            return Ok(());
        }
    }
    let Some(camera) = camera::current_camera(ctx) else {
        return finish(lua, ctx);
    };
    let fallback = s.borrow().mouse;
    let cursor = event
        .get("mouse_location")
        .or_else(|| event.get("position"));
    let xy = [0, 1].map(|k| {
        cursor
            .and_then(|v| v[k].as_f64())
            .unwrap_or(fallback[k] as f64)
    });
    let (origin, dir) = camera::screen_ray(lua, ctx, &camera, xy, false)?;
    let ray = values::from_json(lua, &json!({"$ray":[origin,dir]}))?;
    let view = Value::UserData(cframe::new_userdata(
        lua,
        camera::frame(lua, ctx, &camera)?.to_f32(),
    )?);

    if press {
        let Some(ws) = ctx.borrow().services.get("Workspace").cloned() else {
            return Ok(());
        };
        let Some(player) = ctx.borrow().snapshot["local_player"]
            .as_str()
            .map(str::to_owned)
        else {
            return Ok(());
        };
        let character = world::get_property(ctx, &player, "Character")
            .ok()
            .and_then(|v| world::ref_id(&v));
        let Some(pick) = geometry::pick_ray(
            ctx,
            &ws,
            origin,
            dir,
            MOUSE_RAY_LENGTH,
            character.as_slice(),
        )?
        else {
            return Ok(());
        };
        let point = std::array::from_fn(|k| origin[k] + dir[k] * pick.distance);
        let distance = character
            .as_deref()
            .and_then(|c| reach(ctx, c, point))
            .unwrap_or(pick.distance);
        let Some((id, target)) = detector(ctx, &pick.id, distance) else {
            return Ok(());
        };
        let user = world::instance(lua, ctx, &player)?;
        let part = world::instance(lua, ctx, &pick.id)?;
        let policy = world::get_property(ctx, &id, "PermissionPolicy")?;
        match policy["$enum"]["value"].as_i64() {
            Some(1) => (),
            Some(2) => {
                let Some(check) = first(lua, ctx, &id, POLICY)? else {
                    return Ok(());
                };
                if !matches!(
                    check.call::<Value>((user.clone(), part.clone()))?,
                    Value::Boolean(true)
                ) || !enabled(ctx, &id)
                {
                    return Ok(());
                }
            }
            _ => return Ok(()),
        }
        let switch = mode_switch(lua, ctx, &id)?;
        let hit = values::from_json(lua, &mouse_look_frame(point, dir))?;
        let start = driver(lua)?
            .get::<Function>("start")?
            .call::<mlua::Table>((
                world::instance(lua, ctx, &id)?,
                ray.clone(),
                view.clone(),
                hit.clone(),
                switch,
            ))?;
        s.borrow_mut().drag = Some(Box::new(Active {
            last: Instant::now(),
            id: id.clone(),
            touch: touch.map(str::to_owned),
            target,
            player,
            start,
            last_ray: ray.clone(),
            last_view: view.clone(),
            switch,
        }));
        return signals::fire(
            lua,
            ctx,
            &id,
            "DragStart",
            MultiValue::from_vec(vec![
                user,
                ray,
                view,
                hit,
                part,
                Value::Nil,
                Value::Boolean(switch),
            ]),
        );
    }
    let Some(a) = s.borrow().drag.as_deref().cloned() else {
        return Ok(());
    };
    let valid = || {
        enabled(ctx, &a.id)
            && ctx.borrow().nodes.parent(&a.id).flatten().as_deref() == Some(&a.target)
    };
    if !valid() {
        return finish(lua, ctx);
    }
    let switch = mode_switch(lua, ctx, &a.id)?;
    if let Some(d) = s.borrow_mut().drag.as_mut() {
        d.switch = switch;
        d.last_ray = ray.clone();
        d.last_view = view.clone();
    }
    let driver = driver(lua)?;
    signals::fire(
        lua,
        ctx,
        &a.id,
        "DragContinue",
        MultiValue::from_vec(vec![
            world::instance(lua, ctx, &a.player)?,
            ray.clone(),
            view.clone(),
            Value::Nil,
            Value::Boolean(switch),
        ]),
    )?;
    let mut frame = driver.get::<Function>("propose")?.call::<Value>((
        a.start.clone(),
        ray,
        view,
        switch,
        first(lua, ctx, &a.id, STYLE)?,
    ))?;
    if frame.is_nil() {
        return Ok(());
    }
    for (function, gate) in signals::engine_callbacks(lua, ctx, &a.id, CONSTRAINT)? {
        if gate.get() {
            frame = function.call::<Value>(frame)?;
            if !matches!(&frame,Value::UserData(ud) if ud.is::<cframe::CFrameUd>()) {
                return Err(mlua::Error::runtime("drag constraint must return a CFrame"));
            }
        }
    }
    if valid() && s.borrow().drag.as_ref().is_some_and(|d| d.id == a.id) {
        driver
            .get::<Function>("apply")?
            .call::<()>((a.start, frame))?;
    }
    Ok(())
}
