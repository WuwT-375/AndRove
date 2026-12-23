use super::*;
const STYLE: &str = "__DragStyle";
const CONSTRAINT: &str = "__DragConstraint";
const INPUT: &str = "Rove.InterfaceInput";
const SOURCE: &str = include_str!("interface_input.luau");

// Only track objects created by this adapter. Device sensors and real input
// events use separate lifetimes, even when they have no Lua handle.
pub(super) fn touch_factory(lua: &Lua, ctx: &WorldRef) -> Result<Function> {
    let weak = std::rc::Rc::downgrade(ctx);
    let ids = std::cell::RefCell::new(Vec::<String>::new());
    let marker = lua.create_table()?;
    let meta = lua.create_table()?;
    meta.set("__mode", "v")?;
    marker.set_metatable(Some(meta))?;
    lua.create_function(move |lua, ()| {
        let ctx = weak.upgrade().ok_or_else(|| mlua::Error::runtime("world released"))?;
        if ctx.borrow().snapshot["offline_sandbox"] != true {
            return Err(mlua::Error::runtime("Virtual input unavailable"));
        }
        // Skip scans between collections. Active gestures and queued
        // callbacks keep a strong handle until delivery completes.
        if !ids.borrow().is_empty() && marker.raw_get::<Value>(1)?.is_nil() {
            super::super::input::prune_inputs(lua, &ctx, &mut ids.borrow_mut())?;
        }
        if marker.raw_get::<Value>(1)?.is_nil() {
            marker.raw_set(1, lua.create_table()?)?;
        }
        let input = world::create_internal_instance(lua, &ctx, "InputObject", None)?;
        if let Some(id) = world::instance_id(&input) {
            ids.borrow_mut().push(id);
        }
        Ok(input)
    })
}

pub(super) fn install(ctx: &WorldRef) {
    world::register_method(
        ctx,
        "UIDragDetector",
        "SetDragStyleFunction",
        |lua, ctx, id, values| {
            let f = match values.front() {
                Some(Value::Function(f)) => Some(f.clone()),
                Some(Value::Nil) => None,
                _ => return Err(mlua::Error::runtime("Expected a drag style callback")),
            };
            signals::engine_callback(lua, ctx, id, STYLE, f, None)?;
            Ok(MultiValue::new())
        },
    );
    world::register_method(
        ctx,
        "UIDragDetector",
        "AddConstraintFunction",
        |lua, ctx, id, values| {
            let Some(Value::Function(f)) = values.get(1) else {
                return Err(mlua::Error::runtime("Expected a constraint function"));
            };
            let n = match values.front() {
                Some(Value::Integer(i)) => *i as i32,
                Some(Value::Number(i)) if i.is_finite() => *i as i32,
                _ => return Err(mlua::Error::runtime("Invalid constraint priority")),
            };
            let result =
                signals::engine_callback(lua, ctx, id, CONSTRAINT, Some(f.clone()), Some(n))?;
            Ok(MultiValue::from_vec(vec![result]))
        },
    );
}

pub(super) fn constrain(lua: &Lua, ctx: &WorldRef) -> Result<Function> {
    let weak = std::rc::Rc::downgrade(ctx);
    lua.create_function(
        move |lua, (obj, style, mut args): (Value, bool, MultiValue)| {
            let ctx = weak
                .upgrade()
                .ok_or_else(|| mlua::Error::runtime("World released"))?;
            let id = world::instance_id_in(&obj, &ctx)
                .filter(|k| world::is_a(&ctx, k, "UIDragDetector"))
                .ok_or_else(|| mlua::Error::runtime("Expected a UIDragDetector"))?;
            let mut called = false;
            for (callback, enabled) in
                signals::engine_callbacks(lua, &ctx, &id, if style { STYLE } else { CONSTRAINT })?
            {
                if enabled.get() {
                    args = callback.call::<MultiValue>(args)?;
                    called = true;
                }
            }
            if !called && style {
                args.clear();
            }
            Ok(args)
        },
    )
}

pub(in crate::rust_host) fn ui_pointer(
    lua: &Lua,
    ctx: &WorldRef,
    kind: &str,
    phase: &str,
    id: &str,
    event: &serde_json::Value,
) -> Result<()> {
    let input = match lua.named_registry_value::<Option<Table>>(INPUT)? {
        Some(t) => t,
        None if phase != "Begin"
            || ctx
                .borrow()
                .nodes
                .first_live_id_of_class("UIDragDetector")
                .is_none() =>
        {
            return Ok(())
        }
        None => library(lua, ctx, INPUT, SOURCE)?,
    };
    let pos = &event["position"];
    input
        .raw_get::<Function>("pointer")?
        .call((kind, phase, id, pos[0].as_f64(), pos[1].as_f64()))
}

pub(in crate::rust_host) fn activate(
    lua: &Lua,
    _ctx: &WorldRef,
    kind: &str,
    key: &str,
    phase: &str,
    ready: bool,
) -> Result<()> {
    if let Some(t) = lua.named_registry_value::<Option<Table>>(INPUT)? {
        t.raw_get::<Function>("activate")?
            .call::<()>((kind, key, phase, ready))?;
    }
    Ok(())
}
