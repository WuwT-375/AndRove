//! Snapshot-backed pages. Only public scalar fields enter Luau.
use super::*;
use super::product_info::page_field;
const PAGE: usize = 50;
pub(super) struct LocalPages {
    class_name: &'static str,
    rows: Vec<Json>,
    start: usize,
}

impl LocalPages {
    pub(super) fn empty(class_name: &'static str) -> Self {
        Self {
            class_name,
            rows: Vec::new(),
            start: 0,
        }
    }
    fn finished(&self) -> bool {
        self.start + PAGE >= self.rows.len()
    }
}
impl UserData for LocalPages {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field("__type", "Instance");
        fields.add_field_method_get("IsFinished", |_, this| Ok(this.finished()));
        fields.add_field_method_get("ClassName", |lua, this| lua.create_string(this.class_name));
        fields.add_field_method_get("Name", |lua, this| lua.create_string(this.class_name));
        fields.add_field_method_get("Parent", |_, _| Ok(Value::Nil));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            Ok(this.class_name.to_owned())
        });
        methods.add_meta_method_mut(
            MetaMethod::NewIndex,
            |_, _, (key, _): (String, Value)| -> mlua::Result<()> {
                Err(mlua::Error::RuntimeError(format!(
                    "property '{key}' is read-only"
                )))
            },
        );
        methods.add_method("GetCurrentPage", |lua, this, args: MultiValue| {
            if !args.is_empty() {
                return Err(mlua::Error::RuntimeError(
                    "GetCurrentPage takes no arguments".into(),
                ));
            }
            let result = lua.create_table()?;
            for (index, row) in this.rows[this.start..].iter().take(PAGE).enumerate() {
                result.raw_set(index + 1, values::from_json(lua, row)?)?;
            }
            Ok(result)
        });
        methods.add_method_mut("AdvanceToNextPageAsync", |_, this, args: MultiValue| {
            if !args.is_empty() {
                return Err(mlua::Error::RuntimeError(
                    "AdvanceToNextPageAsync takes no arguments".into(),
                ));
            }
            if !this.finished() {
                this.start += PAGE;
            }
            Ok(())
        });
        methods.add_method("IsA", |_, this, class: String| {
            Ok(class == this.class_name
                || class == "Pages"
                || class == "Instance"
                || class == "Object")
        });
    }
}

use crate::rust_host::{client_data, scoped_user};

pub(super) use client_data::friend_id;

use crate::rust_host::web_lookup::{Request, Start};

pub(in crate::rust_host) fn friends(
    lua: &Lua,
    ctx: &WorldRef,
    players: &str,
    args: MultiValue,
) -> mlua::Result<Start> {
    let scoped = scoped_user::argument(ctx, args.front())?;
    let id = match scoped {
        Some(uid) => uid,
        None => nonnegative_i64_arg(args.front(), "GetFriendsAsync", "userId")?,
    };
    let list = friend_list(lua, ctx, players, id, None)?;
    if !list.known && scoped.is_none() && session_owner(lua, ctx, id) {
        let weak = Rc::downgrade(ctx);
        let players = players.to_owned();
        return Ok(Start::Fetch(Request::Friends(id), Rc::new(move |lua, reply| {
            let ctx = weak.upgrade().ok_or_else(|| mlua::Error::runtime("world released"))?;
            if !session_owner(lua, &ctx, id) {
                return Err(mlua::Error::runtime("Local player changed during friend lookup"));
            }
            let data = reply.as_ref().ok().copied();
            let list = friend_list(lua, &ctx, &players, id, data.and_then(|v| v["ids"].as_array()))?;
            if list.known { return list.pages(lua, &Json::Null); }
            let data = reply?;
            if !data["ids"].is_array() { return Err(mlua::Error::runtime("Friend list unavailable")); }
            list.pages(lua, &data["profiles"])
        })));
    }
    if scoped.is_some() || list.missing.is_empty() || ctx.borrow().snapshot["offline_sandbox"] == true {
        return list.pages(lua, &Json::Null).map(Start::Ready);
    }
    let mut ids: Vec<_> = list.missing.into_iter().collect();
    ids.sort_unstable();
    if ids.len() > 1000 {
        return Err(mlua::Error::runtime("Too many missing friend profiles"));
    }
    let weak = Rc::downgrade(ctx);
    let players = players.to_owned();
    Ok(Start::Fetch(Request::Users(ids), Rc::new(move |lua, reply| {
        // The list may have changed while the profile batch was in flight.
        let ctx = weak.upgrade().ok_or_else(|| mlua::Error::runtime("world released"))?;
        let current = friend_list(lua, &ctx, &players, id, None)?;
        let data = if current.missing.is_empty() { &Json::Null } else { reply? };
        current.pages(lua, data)
    })))
}

pub(super) fn session_owner(lua: &Lua, ctx: &WorldRef, id: i64) -> bool {
    id > 0 && ctx.borrow().snapshot["offline_sandbox"] != true
        && local_player_id(ctx).is_some_and(|p| player_user_id(ctx, &p) == id)
        && lua.app_data_ref::<crate::rust_host::web_lookup::SessionFriends>()
            .is_some_and(|s| s.user == id as u64)
}

struct FriendRow {
    id: i64,
    username: Option<Box<str>>,
    display: Option<Box<str>>,
}

struct FriendList {
    known: bool,
    rows: Vec<FriendRow>,
    profiles: HashMap<i64, client_data::UserInfo>,
    missing: HashSet<i64>,
}

fn friend_list(lua: &Lua, ctx: &WorldRef, players: &str, id: i64, fallback: Option<&Vec<Json>>) -> mlua::Result<FriendList> {
    // Project each chunk before releasing it. Do not retain private fields
    // or duplicate the entire host list while resolving missing profiles.
    let mut rows = Vec::new();
    let mut positions = HashMap::new();
    let mut collect = |row: &Json| {
        if let Some(uid) = friend_id(row).filter(|&uid| uid != id) {
            // A later page can supply a profile for an earlier ID-only row.
            let index = *positions.entry(uid).or_insert_with(|| {
                rows.push(FriendRow { id: uid, username: None, display: None });
                rows.len() - 1
            });
            let item = &mut rows[index];
            if let Some((name, display, _)) = client_data::partial_profile(row, uid) {
                if item.username.as_deref().zip(name).is_some_and(|(a,b)| a != b) {
                    return Ok(true);
                }
                if item.username.is_none() { item.username = name.map(Into::into); }
                if item.display.is_none() { item.display = display.map(Into::into); }
            }
        }
        Ok(true)
    };
    let mut known = client_data::visit_list(lua, ctx, id, "friendPages", &mut collect)?;
    if !known {
        let w = ctx.borrow();
        if id > 0 && w.snapshot["local_player"].as_str().is_some_and(|local| player_user_id(ctx, local) == id) {
            if let Some(list) = w.snapshot.get("friends").filter(|v| !v.is_null()) {
                known = true;
                for row in list.as_array().filter(|a| a.len() <= 10000)
                    .ok_or_else(|| mlua::Error::runtime("Invalid friends list"))? {
                    collect(row)?;
                }
            }
        }
    }
    if !known {
        for row in fallback.into_iter().flatten() { collect(row)?; }
    }
    drop(positions);
    let ids = rows.iter().filter(|r| r.username.is_none() || r.display.is_none()).map(|r| r.id);
    let (profiles, mut missing) = client_data::resolve_profiles(lua, ctx, ids, Some(players));
    // Only unresolved usernames need a public batch, never just a display name.
    for row in &rows {
        if row.username.is_some() { missing.remove(&row.id); }
    }
    Ok(FriendList { known, rows, profiles, missing })
}

impl FriendList {
    fn pages(self, lua: &Lua, data: &Json) -> mlua::Result<MultiValue> {
        let mut pages = LocalPages::empty("FriendPages");
        let public = data.as_array().map_or(&[][..], Vec::as_slice);
        for row in self.rows {
            let uid = row.id;
            let mut name = row.username.as_deref();
            let mut display = row.display.as_deref();
            if let Some(profile) = self.profiles.get(&uid) {
                name = name.or(Some(&profile.username));
                display = display.or(Some(&profile.display));
            } else if self.missing.contains(&uid) {
                let Ok(i) = public.binary_search_by_key(&uid, |r| r["id"].as_i64().unwrap_or(0)) else { continue };
                name = public[i]["name"].as_str();
                display = display.or_else(|| public[i]["displayName"].as_str());
            }
            let Some(name) = name else { continue };
            pages.rows.push(json!({"Id":uid,"Username":name,"DisplayName":display.unwrap_or(name)}));
        }
        Ok(MultiValue::from_vec(vec![Value::UserData(lua.create_userdata(pages)?)]))
    }
}

pub(super) fn experience(lua: &Lua, ctx: &WorldRef, topic: &str) -> mlua::Result<Value> {
    let game = scoped_user::experience(ctx);
    let mut pages = LocalPages::empty("StandardPages");
    let place = topic == "gamePlaces";
    let (field, alias, kind) = if place {
        ("PlaceId", "placeId", "Asset")
    } else {
        ("ProductId", "productId", "Product")
    };
    let mut seen = std::collections::HashSet::new();
    client_data::visit_list(lua, ctx, game, topic, |source| {
        let Some(id) = source.as_i64().or_else(|| page_field(source, field, alias)?.as_i64()) else {
            return Ok(true);
        };
        let valid = |row: &Json| product_info::valid_experience_row(row, kind, id, game);
        if seen.contains(&id) || !valid(source) {
            return Ok(true);
        }
        let numbers = [("PriceInRobux","priceInRobux"), ("IconImageAssetId","iconImageAssetId"),
            ("DeveloperProductId","developerProductId")];
        let inline_name = product_info::product_name(source);
        let project = |record: &Json| {
            let get = |key, alias| page_field(source, key, alias).or_else(|| page_field(record, key, alias));
            let name = inline_name.or_else(|| product_info::product_name(record))?
                .as_str().filter(|s| !s.is_empty())?;
            if place {
                return Some(json!({"PlaceId":id,"Name":name}));
            }
            let mut item = json!({"ProductId":id,"Name":name});
            for (key, alias) in numbers {
                if let Some(n) = get(key, alias).and_then(Json::as_u64).filter(|n| *n <= 9_007_199_254_740_991) {
                    item[key] = json!(n);
                }
            }
            if let Some(s) = get("Description", "description").and_then(Json::as_str) {
                item["Description"] = json!(s);
            }
            Some(item)
        };
        let complete = inline_name.is_some()
            && (place || (page_field(source, "Description", "description").is_some()
                && numbers.iter().all(|&(k,a)| page_field(source,k,a).is_some())));
        let entry = if complete {
            project(&Json::Null)
        } else {
            product_info::metadata(lua, ctx, kind, id, |record| {
                if !valid(record) || (place && page_field(record, "AssetTypeId", "assetTypeId").and_then(Json::as_i64) != Some(9)) {
                    return None;
                }
                project(record)
            })
            .flatten()
            .or_else(|| project(&Json::Null))
        };
        if let Some(item) = entry {
            seen.insert(id);
            pages.rows.push(item);
        }
        Ok(true)
    })?;
    Ok(Value::UserData(lua.create_userdata(pages)?))
}

pub(super) fn places(
    lua: &Lua,
    ctx: &WorldRef,
    _: &str,
    _: MultiValue,
) -> mlua::Result<MultiValue> {
    Ok(MultiValue::from_vec(vec![experience(
        lua,
        ctx,
        "gamePlaces",
    )?]))
}
