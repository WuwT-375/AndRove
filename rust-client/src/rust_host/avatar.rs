//! Local appearance authoring. Fetch and validate catalog data before
//! changing a rig. All Instance work stays on the owning VM thread.
use super::{
    enums, playback, signals, values,
    world::{self, WorldRef},
};
use mlua::{Function, Lua, MultiValue, Value};
use std::rc::Rc;

#[path = "avatar_assets.rs"]
mod assets;
#[cfg(test)]
#[path = "avatar_tests.rs"]
mod tests;

const OWNER: &str = "__AppearanceSource";
fn applied_accessory(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    _: MultiValue,
) -> mlua::Result<MultiValue> {
    let makeup = world::is_a(ctx, id, "MakeupDescription");
    let invalid = || mlua::Error::runtime("No matching item in an applied HumanoidDescription");
    let parent = |child: &str| ctx.borrow().nodes.live_parent(child);
    let description = parent(id)
        .filter(|d| world::is_a(ctx, d, "HumanoidDescription"))
        .ok_or_else(invalid)?;
    let humanoid = parent(&description)
        .filter(|h| world::is_a(ctx, h, "Humanoid"))
        .ok_or_else(invalid)?;
    let model = parent(&humanoid).ok_or_else(invalid)?;
    if makeup {
        let head = world::children(ctx, &model)
            .into_iter()
            .find(|child| {
                ctx.borrow()
                    .nodes
                    .get(child)
                    .is_some_and(|node| node.name == "Head")
            })
            .ok_or_else(invalid)?;
        for item in world::children(ctx, &head) {
            if world::is_a(ctx, &item, "Decal")
                && world::stored_property(ctx, &item, OWNER)
                    .and_then(|v| world::ref_id(&v))
                    .as_deref()
                    == Some(description.as_str())
            {
                return Ok(MultiValue::from_vec(vec![world::instance(
                    lua, ctx, &item,
                )?]));
            }
        }
        return Err(invalid());
    }
    for item in world::children(ctx, &model) {
        if world::is_a(ctx, &item, "Accessory")
            && world::stored_property(ctx, &item, OWNER)
                .and_then(|v| world::ref_id(&v))
                .as_deref()
                == Some(id)
        {
            return Ok(MultiValue::from_vec(vec![world::instance(
                lua, ctx, &item,
            )?]));
        }
    }
    Err(invalid())
}

fn load(lua: &Lua, ctx: &WorldRef) -> mlua::Result<mlua::Table> {
    let weak = Rc::downgrade(ctx);
    let current = move || {
        weak.upgrade()
            .ok_or_else(|| mlua::Error::runtime("world was released"))
    };
    let world = current.clone();
    let finished = lua.create_function(move |lua, (h, d): (Value, Value)| {
        let ctx = world()?;
        let id = world::instance_id_in(&h, &ctx)
            .ok_or_else(|| mlua::Error::runtime("invalid Humanoid"))?;
        signals::fire(
            lua,
            &ctx,
            &id,
            "ApplyDescriptionFinished",
            MultiValue::from_vec(vec![d]),
        )
    })?;
    let world = current.clone();
    let copy = lua.create_function(move |lua, d: Value| {
        let ctx = world()?;
        let id = world::instance_id_in(&d, &ctx)
            .filter(|id| world::is_a(&ctx, id, "HumanoidDescription"))
            .ok_or_else(|| mlua::Error::runtime("expected a HumanoidDescription"))?;
        world::clone_instance_tree(lua, &ctx, &id, false)
    })?;
    let world = current.clone();
    let readiness =
        lua.create_function(move |lua, uri: String| playback::emote_ready(lua, &world()?, &uri))?;
    let world = current.clone();
    let emote_track =
        lua.create_function(move |lua, (h, name, uri): (Value, String, String)| {
            let ctx = world()?;
            let id = world::instance_id_in(&h, &ctx)
                .ok_or_else(|| mlua::Error::runtime("invalid Humanoid"))?;
            playback::emote_track(lua, &ctx, &id, &name, &uri)
        })?;
    let world = current.clone();
    let mesh = lua.create_function(move |_, (obj, uri): (Value, String)| {
        let ctx = world()?;
        let id = world::instance_id_in(&obj, &ctx)
            .filter(|id| world::is_a(&ctx, id, "MeshPart"))
            .ok_or_else(|| mlua::Error::runtime("expected a MeshPart"))?;
        world::set_engine_property(&ctx, &id, "MeshId", serde_json::json!(uri), None)?;
        Ok(())
    })?;
    let init = lua
        .load(include_str!("avatar.luau"))
        .set_name("Avatar")
        .eval::<Function>()?;
    let world = current.clone();
    let accessory_owner =
        lua.create_function(move |_, (item, source, assign): (Value, Value, bool)| {
            let ctx = world()?;
            let id = world::instance_id_in(&item, &ctx)
                .ok_or_else(|| mlua::Error::runtime("invalid accessory"))?;
            let source = world::instance_id_in(&source, &ctx)
                .ok_or_else(|| mlua::Error::runtime("invalid description"))?;
            if assign {
                world::set_engine_property(
                    &ctx,
                    &id,
                    OWNER,
                    serde_json::json!({"$ref":source}),
                    None,
                )?;
                return Ok(true);
            }
            let Some(owner) =
                world::stored_property(&ctx, &id, OWNER).and_then(|v| world::ref_id(&v))
            else {
                return Ok(false);
            };
            Ok(owner == source
                || ctx.borrow().nodes.live_parent(&owner).as_deref() == Some(source.as_str()))
        })?;
    let world = current.clone();
    let rebuild_appearance = lua.create_function(move |lua, (h, poses): (Value, mlua::Table)| {
        let ctx = world()?;
        let id = world::instance_id_in(&h, &ctx)
            .ok_or_else(|| mlua::Error::runtime("invalid Humanoid"))?;
        super::movement::rebuild_appearance(lua, &ctx, &id, poses)
    })?;
    let replace_parts = lua.create_function(
        move |lua,
              (apply, h, plan, creating, reset): (
            Function,
            Value,
            Value,
            bool,
            bool,
        )| {
            let ctx = current()?;
            let id = world::instance_id_in(&h, &ctx)
                .ok_or_else(|| mlua::Error::runtime("invalid Humanoid"))?;
            super::humanoid_health::rebuilding(lua, &id, || {
                super::geometry::SplitMotion::during_rig_edit(lua, &ctx, &id, || {
                    apply.call::<()>((h, plan, creating, reset))
                })
            })
        },
    )?;
    init.call((
        lua.create_function(assets::load)?,
        finished,
        copy,
        readiness,
        mesh,
        accessory_owner,
        emote_track,
        replace_parts,
        rebuild_appearance,
    ))
}
fn library(lua: &Lua, ctx: &WorldRef) -> mlua::Result<mlua::Table> {
    const SLOT: &str = "Rove.Appearance";
    let library = match lua.named_registry_value::<Option<mlua::Table>>(SLOT)? {
        Some(v) => v,
        None => {
            let v = load(lua, ctx)?;
            lua.set_named_registry_value(SLOT, &v)?;
            v
        }
    };
    Ok(library)
}

fn getter(lua: &Lua, ctx: &WorldRef, _: &str, name: &str) -> mlua::Result<Option<Value>> {
    Ok(Some(Value::Function(library(lua, ctx)?.get(name)?)))
}

pub(super) fn chat_emote(lua: &Lua, ctx: &WorldRef, name: &str) -> mlua::Result<()> {
    let Some(player) = super::services::live_local_player(&ctx.borrow()).map(str::to_owned)
        else { return Ok(()) };
    let Some(character) = world::get_property(ctx, &player, "Character").ok()
        .and_then(|v| world::ref_id(&v)) else { return Ok(()) };
    let Some(humanoid) = ctx.borrow().first_child_of_class(&character, "Humanoid")
        else { return Ok(()) };
    library(lua, ctx)?.get::<Function>("chatEmote")?.call((
        world::instance(lua, ctx, &player)?, world::instance(lua, ctx, &humanoid)?, name,
    ))
}

const LAYERED_MODE: &str = "LoadCharacterLayeredClothing";

fn layered_mode(ctx: &WorldRef, id: &str) -> mlua::Result<i32> {
    let Some(raw) = world::stored_property(ctx, id, LAYERED_MODE) else { return Ok(0) };
    let item = &raw["$enum"];
    if item.get("type").is_some_and(|kind| kind != LAYERED_MODE) {
        return Err(mlua::Error::runtime("Expected LoadCharacterLayeredClothing"));
    }
    let value = item["value"].as_i64().or_else(|| raw.as_i64());
    let name = item["name"].as_str().or_else(|| raw.as_str());
    enums::catalog_iter(LAYERED_MODE)
        .and_then(|mut modes| modes.find(|&(key, n)| {
            value.map_or(name == Some(key), |v| v == i64::from(n))
        }))
        .map(|(_, n)| n)
        .ok_or_else(|| mlua::Error::runtime("Invalid layered clothing mode"))
}

pub(super) fn install(ctx: &WorldRef) {
    world::register_method(ctx, "StarterPlayer", "GetLoadCharacterLayeredClothing", |lua, ctx, id, _| {
        let mode = enums::enum_item_by_value(lua, LAYERED_MODE, layered_mode(ctx, id)?)?
            .ok_or_else(|| mlua::Error::runtime("Invalid layered clothing mode"))?;
        Ok(MultiValue::from_vec(vec![Value::UserData(mode)]))
    });
    world::register_method(ctx, "StarterPlayer", "SetLoadCharacterLayeredClothing", |lua, ctx, id, args| {
        let mode = enums::cast_enum_arg(lua, LAYERED_MODE, args.front(), 1)?;
        if layered_mode(ctx, id)? != mode {
            let name = enums::catalog_name(LAYERED_MODE, i64::from(mode))
                .ok_or_else(|| mlua::Error::runtime("Invalid layered clothing mode"))?;
            let encoded = serde_json::json!({"$enum":{"type":LAYERED_MODE,"name":name,"value":mode}});
            world::set_engine_property(ctx, id, LAYERED_MODE, encoded, None)?;
            world::emit_property_changed_direct(lua, ctx, id, LAYERED_MODE)?;
        }
        Ok(MultiValue::new())
    });
    world::register_method(
        ctx,
        "MakeupDescription",
        "GetAppliedInstance",
        applied_accessory,
    );
    world::register_method(
        ctx,
        "AccessoryDescription",
        "GetAppliedInstance",
        applied_accessory,
    );
    for name in [
        "ApplyDescription",
        "ApplyDescriptionAsync",
        "ApplyDescriptionReset",
        "ApplyDescriptionResetAsync",
        "PlayEmote",
        "PlayEmoteAsync",
    ] {
        world::register_class_keyed_getter(ctx, "Humanoid", name, getter);
    }
    for name in [
        "CreateHumanoidModelFromDescription",
        "CreateHumanoidModelFromDescriptionAsync",
    ] {
        world::register_class_keyed_getter(ctx, "Players", name, getter);
    }
}
