//! Legacy Humanoid status APIs. The Status model and its BoolValue children
//! are the state, including when supplied in a snapshot or edited by a script.
use super::{
    create_initialized_instance, create_internal_node, destroy_instance, instance_id,
    register_method, register_method_closure, WorldRef,
};
use crate::rust_host::{enums, signals};
use mlua::{Lua, MultiValue, Result, Value};

fn status_model(ctx: &WorldRef, humanoid: &str) -> Option<String> {
    let w = ctx.borrow();
    w.live_children(humanoid)
        .into_iter()
        .find(|id| w.nodes.class_name(id) == Some("Status"))
}

fn list(lua: &Lua, ctx: &WorldRef, humanoid: &str, _: MultiValue) -> Result<MultiValue> {
    let result = lua.create_table()?;
    if let Some(model) = status_model(ctx, humanoid) {
        let w = ctx.borrow();
        for id in w.live_children(&model) {
            if w.nodes.class_name(&id) == Some("BoolValue") {
                if let Some(n) = w.nodes.peek(&id) {
                    result.raw_push(n.name.as_str())?;
                }
            }
        }
    }
    Ok(MultiValue::from_vec(vec![Value::Table(result)]))
}

#[derive(Clone, Copy)]
enum Action {
    Add,
    Has,
    Remove,
}

fn status(
    lua: &Lua,
    ctx: &WorldRef,
    humanoid: &str,
    args: MultiValue,
    action: Action,
    custom: bool,
) -> Result<MultiValue> {
    let (name, payload) = if custom {
        let Some(Value::String(text)) = args.front() else {
            return Err(mlua::Error::RuntimeError(
                "Custom status expects a string".into(),
            ));
        };
        let name = text.to_str()?.to_string();
        if name.len() > 1024 {
            return Err(mlua::Error::RuntimeError(
                "Custom status name is too long".into(),
            ));
        }
        (name, Value::String(text.clone()))
    } else {
        let value = match args.front() {
            None | Some(Value::Nil) => 0, // Enum.Status.Poison
            other => enums::cast_enum_arg(lua, "Status", other, 1)?,
        };
        let item = enums::enum_item_by_value(lua, "Status", value)?
            .ok_or_else(|| mlua::Error::RuntimeError("Unknown status".into()))?;
        (enums::enum_item_name(&item)?, Value::UserData(item))
    };
    let model = status_model(ctx, humanoid);
    let child = model.as_ref().and_then(|root| {
        let w = ctx.borrow();
        w.live_children(root).into_iter().find(|id| {
            w.nodes.class_name(id) == Some("BoolValue") && w.nodes.name_matches(id, &name)
        })
    });
    let answer = |yes| Ok(MultiValue::from_vec(vec![Value::Boolean(yes)]));
    let event = match (action, child) {
        (Action::Has, child) => return answer(child.is_some()),
        (Action::Add, Some(_)) | (Action::Remove, None) => return answer(false),
        (Action::Add, None) => {
            let root = match model {
                Some(id) => id,
                None => {
                    let model = create_internal_node(
                        lua,
                        ctx,
                        "Status",
                        Some(humanoid),
                        Default::default(),
                    )?;
                    instance_id(&model)
                        .ok_or_else(|| mlua::Error::RuntimeError("Status unavailable".into()))?
                }
            };
            create_initialized_instance(
                lua,
                ctx,
                "BoolValue",
                Some(&root),
                Some((&name, Default::default())),
                None,
            )?;
            if custom {
                "CustomStatusAdded"
            } else {
                "StatusAdded"
            }
        }
        (Action::Remove, Some(id)) => {
            destroy_instance(lua, ctx, &id)?;
            if custom {
                "CustomStatusRemoved"
            } else {
                "StatusRemoved"
            }
        }
    };
    if signals::has_receivers(lua, ctx, humanoid, event)? {
        signals::fire(
            lua,
            ctx,
            humanoid,
            event,
            MultiValue::from_vec(vec![payload]),
        )?;
    }
    answer(true)
}

pub(super) fn install(ctx: &WorldRef) {
    register_method(ctx, "Humanoid", "GetStatuses", list);
    for (key, action, custom) in [
        ("AddStatus", Action::Add, false),
        ("HasStatus", Action::Has, false),
        ("RemoveStatus", Action::Remove, false),
        ("AddCustomStatus", Action::Add, true),
        ("HasCustomStatus", Action::Has, true),
        ("RemoveCustomStatus", Action::Remove, true),
    ] {
        register_method_closure(ctx, "Humanoid", key, move |lua, ctx, id, args| {
            status(lua, ctx, id, args, action, custom)
        });
    }
}
