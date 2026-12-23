//! Reuse the ordinary, public lookup driver and its coalescing and deadlines.
//! Session fixtures take precedence so offline replay does not require HTTP.
use super::*;
use mlua::{LuaSerdeExt, Result};

pub(super) fn session(ctx: &WorldRef, topic: &str, id: i64) -> Option<Json> {
    ctx.borrow()
        .snapshot
        .get("client_api")?
        .get(topic)?
        .get(id.to_string())
        .cloned()
}

fn positive(args: &MultiValue, index: usize, name: &str) -> Result<i64> {
    let n = integer(args, index, "lookup", name)?;
    if n <= 0 || n > 9_007_199_254_740_991 {
        return Err(err(format!("invalid {name}")));
    }
    Ok(n)
}

// Keep the shared HTTP cache independent of session overrides. A record
// may arrive (or be masked) while a coroutine waits for the public reply.
pub(super) fn lookup(
    lua: &Lua, ctx: &WorldRef,
    local: impl Fn(&Lua, &WorldRef) -> Result<Option<Json>> + 'static,
    request: impl FnOnce() -> Request, finish: Finish,
) -> Result<Start> {
    if let Some(data) = local(lua, ctx)? {
        return Ok(Start::Ready(finish(lua, &data)?));
    }
    let weak = Rc::downgrade(ctx);
    Ok(Start::Fetch(request(), Rc::new(move |lua, public| {
        let ctx = weak.upgrade().ok_or_else(|| err("world was released"))?;
        let current = local(lua, &ctx)?;
        match current {
            Some(row) => finish(lua, &row),
            None => finish(lua, public?),
        }
    })))
}

pub(super) fn avatar_lookup(lua: &Lua, ctx: &WorldRef, id: i64, finish: Finish) -> Result<Start> {
    lookup(
        lua, ctx, move |lua, ctx| avatar_record(lua, ctx, "appearance", id),
        || avatar_request(id),
        finish,
    )
}

pub(super) fn avatar_record(lua: &Lua, ctx: &WorldRef, topic: &str, id: i64) -> Result<Option<Json>> {
    let Some(row) = crate::rust_host::client_data::keyed_record(lua, ctx, topic, &id.to_string()) else {
        return Ok(None);
    };
    normalize_avatar(row, id).map(Some).map_err(err)
}

// Normalize once, before a public reply is shared or any instances are created.
pub(super) fn normalize_avatar(mut row: Json, id: i64) -> std::result::Result<Json, &'static str> {
    let fields = row.as_object_mut().ok_or("Invalid avatar record")?;
    if ["userId", "UserId", "user_id"].iter().any(|k| fields.get(*k).is_some_and(|v| v.as_i64() != Some(id))) {
        return Err("Unexpected avatar owner");
    }
    if let Some(scale) = fields.remove("scale") {
        if fields.get("scales").is_some_and(|v| v != &scale) { return Err("Conflicting avatar scales"); }
        fields.insert("scales".into(), scale);
    }
    if fields.get("scales").is_some_and(|v| !v.is_object()) { return Err("Invalid avatar scales"); }
    normalize_assets(&mut row)?;
    crate::rust_host::emotes::normalize_avatar(&mut row)?;
    Ok(row)
}

fn normalize_assets(row: &mut Json) -> std::result::Result<(), &'static str> {
    if let Some(assets) = row.get_mut("assets") {
        for asset in assets.as_array_mut().filter(|a| a.len() <= 10000).ok_or("Invalid avatar assets")? {
            if !asset.is_object() { return Err("Invalid avatar asset"); }
            let mut asset_id = None;
            let mut kind = None;
            let read = |slot: &mut Option<i64>, value: &Json| {
                let n = value.as_i64().filter(|n| (1..(1 << 53)).contains(n)).ok_or("Invalid avatar identifier")?;
                if slot.replace(n).is_some_and(|old| old != n) { return Err("Conflicting avatar identifiers"); }
                Ok(())
            };
            for key in ["id","Id","assetId","AssetId","asset_id"] {
                if let Some(v) = asset.get(key) { read(&mut asset_id, v)?; }
            }
            for key in ["assetTypeId","AssetTypeId","asset_type_id"] {
                if let Some(v) = asset.get(key) { read(&mut kind, v)?; }
            }
            if let Some(t) = asset.get("assetType") {
                if t.is_number() { read(&mut kind, t)?; }
                for key in ["id","Id"] {
                    if let Some(v) = t.get(key) { read(&mut kind, v)?; }
                }
            }
            if asset.get("id").is_none() {
                asset["id"] = Json::from(asset_id.ok_or("Missing avatar asset id")?);
            }
            if let Some(kind) = kind {
                if !asset["assetType"].is_object() {
                    let name = asset["assetType"].as_str().map(str::to_owned);
                    asset["assetType"] = Json::Object(Default::default());
                    if let Some(name) = name { asset["assetType"]["name"] = Json::String(name); }
                }
                asset["assetType"]["id"] = Json::from(kind);
            }
        }
    }
    Ok(())
}

pub(super) fn appearance(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<Start> {
    let id = positive(&args, 0, "userId")?;
    avatar_lookup(
        lua, ctx, id,
        Rc::new(|lua, json| {
            let row = lua.create_table()?;
            for key in [
                "assets",
                "bodyColors",
                "bodyColor3s",
                "defaultPantsApplied",
                "defaultShirtApplied",
                "playerAvatarType",
                "scales",
            ] {
                if let Some(value) = json.get(key) {
                    row.raw_set(key, lua.to_value(value)?)?;
                }
            }
            if let Some(emotes) = json.get("emotes") {
                let equipped;
                let rows = if emotes.is_object() {
                    equipped = crate::rust_host::emotes::equipped_rows(json);
                    &equipped
                } else { emotes };
                row.raw_set("emotes", lua.to_value(rows)?)?;
            }
            if let Some(colors) = json.get("bodyColor3s").and_then(Json::as_object) {
                let palette = lua.create_table()?;
                for (k, v) in colors {
                    if let Some(c) = avatar_color(v) {
                        palette
                            .raw_set(k.as_str(), crate::rust_host::values::from_json(lua, &c)?)?;
                    }
                }
                row.raw_set("bodyColor3s", palette)?;
            }
            Ok(values(vec![Value::Table(row)]))
        }),
    )
}

#[path = "outfit_records.rs"]
mod outfit_records;
pub(super) fn outfit_request(id: i64) -> Request {
    Request::Outfit(id, format!("https://avatar.roblox.com/v4/outfits/{id}/details"))
}

pub(super) fn public_outfit(mut row: Json, id: i64) -> std::result::Result<Json, String> {
    outfit_records::normalize_record(&mut row, id, true).map_err(|e| e.to_string())?;
    if !row["assets"].is_array() { return Err("Missing outfit assets".into()); }
    Ok(row)
}

pub(super) fn outfit_record(lua: &Lua, ctx: &WorldRef, id: i64) -> Result<Option<Json>> {
    outfit_records::record(lua, ctx, id)
}

pub(super) fn outfit(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<Start> {
    let id = positive(&args, 0, "outfitId")?;
    let weak = Rc::downgrade(ctx);
    lookup(
        lua, ctx, move |lua, ctx| outfit_record(lua, ctx, id),
        || outfit_request(id),
        Rc::new(move |lua, json| {
            let ctx = weak.upgrade().ok_or_else(|| err("world released"))?;
            if !json.get("assets").is_some_and(Json::is_array) {
                return Err(err("Invalid outfit details"));
            }
            Ok(values(vec![humanoid_description(lua, &ctx, json)?]))
        }),
    )
}

struct RoleList {
    member: bool,
    seen: std::collections::HashSet<i64>,
    rows: mlua::Table,
}

impl RoleList {
    fn new(lua: &Lua) -> Result<Self> {
        Ok(Self { member: false, seen: Default::default(), rows: lua.create_table()? })
    }

    fn visit(&mut self, lua: &Lua, group: i64, item: &Json) -> Result<()> {
        if item["group"]["id"].as_i64() != Some(group) || item["isMember"] == false {
            return Ok(());
        }
        self.member = true;
        for role in public_roles(item) {
            let Some(id) = role["id"].as_i64().filter(|id| *id > 0) else { continue };
            if !self.seen.insert(id) { continue; }
            let row = lua.create_table_with_capacity(0, 3)?;
            row.raw_set("Id", id)?;
            row.raw_set("Name", role["name"].as_str())?;
            row.raw_set("Rank", role["rank"].as_i64())?;
            self.rows.raw_push(row)?;
        }
        Ok(())
    }

    fn finish(self, lua: &Lua) -> Result<MultiValue> {
        let result = lua.create_table_with_capacity(0, 2)?;
        result.raw_set("IsMember", self.member)?;
        result.raw_set("Roles", self.rows)?;
        Ok(values(vec![Value::Table(result)]))
    }
}

pub(super) fn roles(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<Start> {
    let user = positive(&args, 0, "userId")?;
    let group = positive(&args, 1, "groupId")?;
    Start::session_first(
        lua, ctx,
        move |lua, ctx| {
            let mut list = RoleList::new(lua)?;
            let supplied = crate::rust_host::client_data::visit_groups(lua, ctx, user, Some(group), true, |row, _| {
                list.visit(lua, group, row)?;
                Ok(true)
            })?;
            supplied.then(|| list.finish(lua)).transpose()
        },
        || Ok(group_roles_request(user)),
        Rc::new(move |lua, json| {
            let mut list = RoleList::new(lua)?;
            for row in json["data"].as_array().into_iter().flatten() {
                list.visit(lua, group, row)?;
            }
            list.finish(lua)
        }),
    )
}
