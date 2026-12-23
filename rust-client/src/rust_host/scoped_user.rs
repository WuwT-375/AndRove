//! Local experience-scoped User values. They carry no credentials and never
//! authorize a request. Do not convert one to a public, global lookup key.
use super::{
    enums, services,
    world::{self, WorldRef},
};
use mlua::{
    AnyUserData, Error, Lua, MetaMethod, Result, UserData, UserDataFields, UserDataMethods, Value,
};

const MAX_SAFE: i64 = (1_i64 << 53) - 1;

#[derive(Clone, Copy, Eq, PartialEq)]
struct User {
    experience: i64,
    id: i64,
}

pub(super) fn experience(ctx: &WorldRef) -> i64 {
    let game = world::preferred_game(&ctx.borrow());
    game.and_then(|id| world::get_property(ctx, &id, "GameId").ok())
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|n| n as i64)))
        .unwrap_or_default()
}

impl User {
    // The platform's opaque encoding isn't part of the public spec. Version
    // the local representation so it cannot be confused with a Roblox ID.
    fn encode(&self) -> String {
        format!("rv1_1_{}_{}", self.experience, self.id)
    }
    fn decode(text: &str) -> Result<Self> {
        let invalid = || Error::runtime("Invalid serialized User");
        let (domain, id) = text
            .strip_prefix("rv1_1_")
            .and_then(|v| v.split_once('_'))
            .ok_or_else(invalid)?;
        let value = Self {
            experience: domain.parse().map_err(|_| invalid())?,
            id: id.parse().map_err(|_| invalid())?,
        };
        if !(0..=MAX_SAFE).contains(&value.experience)
            || !(-MAX_SAFE..=MAX_SAFE).contains(&value.id)
            || value.encode() != text
        {
            return Err(invalid());
        }
        Ok(value)
    }
}

impl UserData for User {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field("__type", "User");
        fields.add_field_method_get("Id", |_, u| Ok(u.id));
        fields.add_field_method_get("DomainId", |_, u| Ok(u.experience));
        fields.add_field_method_get("DomainType", |lua, _| {
            enums::enum_item(lua, "DomainType", "Experience")
        });
    }
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("ToString", |_, u, ()| Ok(u.encode()));
        methods.add_meta_method(MetaMethod::ToString, |_, u, ()| Ok(u.encode()));
        methods.add_meta_method(MetaMethod::Eq, |_, a, b: AnyUserData| {
            Ok(b.borrow::<User>().is_ok_and(|b| a == &*b))
        });
    }
}

pub(super) fn argument(ctx: &WorldRef, value: Option<&Value>) -> Result<Option<i64>> {
    let Some(Value::UserData(ud)) = value else {
        return Ok(None);
    };
    let Ok(user) = ud.borrow::<User>() else {
        return Ok(None);
    };
    if user.experience != experience(ctx) {
        return Err(Error::runtime("User belongs to another experience"));
    }
    Ok(Some(user.id))
}

pub(super) fn install(lua: &Lua, ctx: &WorldRef) -> Result<()> {
    let constructors = lua.create_table()?;
    let weak = std::rc::Rc::downgrade(ctx);
    constructors.raw_set(
        "fromId",
        lua.create_function(move |lua, id: Value| {
            let id = match id {
                Value::Integer(n) => n,
                Value::Number(n) if n.is_finite() && n.fract() == 0. => n as i64,
                _ => return Err(Error::runtime("Expected a numeric domain user id")),
            };
            if !(1..=MAX_SAFE).contains(&id) {
                return Err(Error::runtime("Invalid domain user id"));
            }
            let ctx = weak
                .upgrade()
                .ok_or_else(|| Error::runtime("World released"))?;
            lua.create_userdata(User {
                experience: experience(&ctx),
                id,
            })
        })?,
    )?;
    constructors.raw_set(
        "fromString",
        lua.create_function(|lua, v: mlua::LuaString| {
            if v.as_bytes().len() > 64 {
                return Err(Error::runtime("Invalid serialized User"));
            }
            lua.create_userdata(User::decode(&v.to_str()?)?)
        })?,
    )?;
    constructors.set_readonly(true);
    lua.globals().raw_set("User", constructors)?;
    world::register_class_keyed_getter(ctx, "Player", "User", |lua, ctx, id, _| {
        let u = User {
            experience: experience(ctx),
            id: services::player_user_id(ctx, id),
        };
        Ok(Some(Value::UserData(lua.create_userdata(u)?)))
    });
    Ok(())
}
