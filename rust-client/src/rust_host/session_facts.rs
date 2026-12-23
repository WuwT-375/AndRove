//! Read-only, optional public gameplay data supplied by the host.
//! This namespace contains public client results, not internal session
//! state. Queries never read arbitrary snapshot keys or contact a server.
use super::*;
use crate::rust_host::{compat_members, services, web_lookup};
use serde_json::{json, Value as Json};

struct AdReward(i64);
impl mlua::UserData for AdReward {
    fn add_fields<F: mlua::UserDataFields<Self>>(f: &mut F) {
        f.add_meta_field("__type", "AdReward");
        f.add_field_method_get("DeveloperProductId", |_, v| Ok(v.0));
    }
}

// Bounded local effects for headless clients. This is not a transaction
// queue. No prompt here can spend money or change an account.
pub(super) fn output(lua: &Lua, ctx: &WorldRef) -> Result<Function> {
    let weak = std::rc::Rc::downgrade(ctx);
    lua.create_function(move |lua, (kind, data): (String, Table)| {
        let ctx = weak
            .upgrade()
            .ok_or_else(|| mlua::Error::runtime("world released"))?;
        let key = match kind.as_str() {
            "analytics" => "client_analytics",
            "ui" => "client_ui",
            _ => return Err(mlua::Error::runtime("Unknown effect")),
        };
        let row = values::to_json(lua, &Value::Table(data))?;
        if serde_json::to_vec(&row)
            .map_err(mlua::Error::external)?
            .len()
            > 8192
        {
            return Err(mlua::Error::runtime("Client event too large"));
        }
        Ok(emit_bounded(&ctx, key, row))
    })
}

fn emit_bounded(ctx: &WorldRef, key: &str, row: Json) -> bool {
    if ctx.borrow().effects.get(key).and_then(Json::as_array).is_some_and(|items| items.len() >= 64) {
        return false;
    }
    world::emit(ctx, key, row);
    true
}

pub(super) fn dismiss(ctx: &WorldRef, action: &str, id: Option<&str>) {
    let mut row = json!({"action":action,"status":"dismissed"});
    if let Some(id) = id { row["id"] = json!(id); }
    emit_bounded(ctx, "client_ui", row);
}

fn field<'a>(row: &'a Json, names: &[&str]) -> Option<&'a Json> {
    let mut fields = names.iter().filter_map(|name| row.get(*name));
    let first = fields.next()?;
    fields.all(|value| value == first).then_some(first)
}

fn friend_id(row: &Json, owner: i64) -> Option<i64> {
    let id = row.as_i64().or_else(|| {
        field(row, &["VisitorId", "Id", "UserId", "userId", "user_id"])?.as_i64()
    })?;
    ((1..=9_007_199_254_740_991).contains(&id) && id != owner).then_some(id)
}

const UNIVERSE: &[&str] = &["UniverseId", "universeId", "universe_id"];
const PRESENCE: &[&str] = &["PresenceType", "userPresenceType", "kind"];

fn presence_names(row: &Json) -> (Option<&str>, Option<&str>) {
    let user = field(row, &["UserName", "Username", "username", "name"])
        .and_then(Json::as_str).filter(|s| !s.is_empty() && s.len() <= 64);
    let display = field(row, &["DisplayName", "displayName", "display_name"])
        .and_then(Json::as_str).filter(|s| !s.is_empty() && s.len() <= 256);
    (user, display)
}

fn friend_history(lua: &Lua, ctx: &WorldRef, owner: &str) -> Result<Value> {
    let Some(data) =
        crate::rust_host::client_data::keyed_record(lua, ctx, "friendsWhoPlayed", owner)
    else {
        // Only an absent result allows the session's current friends fallback.
        return Ok(Value::Nil);
    };
    let out = lua.create_table()?;
    let owner = owner.parse().unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    if let Some(rows) = data.as_array() {
        for id in rows.iter().filter_map(|row| friend_id(row, owner)) {
            if seen.insert(id) {
                out.raw_push(id)?;
            }
        }
    }
    Ok(Value::Table(out))
}

// Filter presence before resolving profiles: a short page should neither
// query profiles for later rows nor materialize the full list in Luau.
fn presence(lua: &Lua, ctx: &WorldRef, owner: &str, limit: usize, here: bool) -> Result<Value> {
    use crate::rust_host::client_data;
    let out = lua.create_table()?;
    let topic = if here {
        "friendsInUniverse"
    } else {
        "friendsOnline"
    };
    let mut source = client_data::keyed_record(lua, ctx, topic, owner);
    let derived = here && source.is_none();
    if derived {
        source = client_data::keyed_record(lua, ctx, "friendsOnline", owner);
    }
    let Some(rows) = source.as_ref().and_then(|v| v.as_array().or_else(|| v["userPresences"].as_array())) else {
        return Ok(Value::Table(out));
    };
    let game_id = if here {
        crate::rust_host::scoped_user::experience(ctx)
    } else {
        0
    };
    let mut selected = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let owner = owner.parse::<i64>().unwrap_or_default();
    for row in rows {
        if selected.len() >= limit {
            break;
        }
        let Some(id) = friend_id(row, owner) else {
            continue;
        };
        if ["IsOnline", "isOnline"].iter().any(|k| row.get(*k).is_some_and(|v| v != true)) {
            continue;
        }
        // Desktop Presence and the wire format also include offline and
        // invisible users. Never project either into a public online list.
        let kind = field(row, PRESENCE).and_then(Json::as_i64);
        if PRESENCE.iter().any(|k| row.get(*k).is_some()) && !matches!(kind, Some(1..=3)) {
            continue;
        }
        let universe = field(row, UNIVERSE);
        if universe.is_none() && UNIVERSE.iter().any(|k| row.get(*k).is_some()) {
            continue;
        }
        if here {
            if kind.is_some_and(|k| k != 2) || (derived && (game_id <= 0 || universe.is_none())) {
                continue;
            }
            if universe
                .is_some_and(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()) != Some(game_id))
            {
                continue;
            }
        }
        if seen.insert(id) {
            let (user, display) = presence_names(row);
            selected.push((id, row, user, display));
        }
    }
    let roster = {
        let w = ctx.borrow();
        (w.snapshot["offline_sandbox"] == true)
            .then(|| w.services.get("Players").cloned())
            .flatten()
    };
    let profiles = client_data::profiles(
        lua,
        ctx,
        selected
            .iter()
            .filter(|(_, _, user, display)| user.is_none() || display.is_none())
            .map(|(id, ..)| *id),
        roster.as_deref(),
    );
    for (id, row, user, display) in selected {
        let item = lua.create_table()?;
        item.raw_set("VisitorId", id)?;
        item.raw_set("IsOnline", true)?;
        let profile = profiles.get(&id);
        let username = user.or_else(|| profile.map(|p| p.username.as_str()));
        item.raw_set("UserName", username)?;
        item.raw_set(
            "DisplayName",
            display.or_else(|| profile.map(|p| p.display.as_str())).or(username),
        )?;
        for names in [
            UNIVERSE,
            &["GameId", "gameId", "job_id"],
            &["PlaceId", "placeId", "place_id"],
            &["LocationType", "locationType"],
            &["LastLocation", "lastLocation", "location"],
            &["LastOnline", "lastOnline"],
            PRESENCE,
        ] {
            if let Some(v) = field(row, names).filter(|v| v.is_number() || v.is_string()) {
                item.raw_set(names[0], values::from_json(lua, v)?)?;
            }
        }
        out.raw_push(item)?;
    }
    Ok(Value::Table(out))
}

fn party_roster(lua: &Lua, ctx: &WorldRef, party: &str) -> Result<Value> {
    let Some(data) = crate::rust_host::client_data::keyed_record(lua, ctx, "party", party) else {
        return Ok(Value::Nil);
    };
    let out = lua.create_table()?;
    let mut seen = std::collections::HashSet::new();
    for row in data.as_array().into_iter().flatten() {
        let Some(user) = row.as_i64().or_else(|| row["UserId"].as_i64()) else {
            continue;
        };
        if !(1..=9_007_199_254_740_991).contains(&user)
            || row
                .get("PartyId")
                .is_some_and(|id| id.as_str() != Some(party))
            || !seen.insert(user)
        {
            continue;
        }
        let item = lua.create_table()?;
        item.raw_set("UserId", user)?;
        if let Some(place) = row["PlaceId"]
            .as_i64()
            .filter(|id| (0..=9_007_199_254_740_991).contains(id))
        {
            item.raw_set("PlaceId", place)?;
        }
        for field in ["JobId", "PrivateServerId", "ReservedServerAccessCode"] {
            if let Some(value) = row[field].as_str() {
                item.raw_set(field, value)?;
            }
        }
        out.raw_push(item)?;
    }
    Ok(Value::Table(out))
}

// Only an actual received value or a join field for this account is
// evidence. The Player class default and script overrides are not.
fn local_subscription(ctx: &WorldRef, key: &str) -> Option<Json> {
    let user = key.parse::<u64>().ok().filter(|u| (1..=9_007_199_254_740_991).contains(u))?;
    let world = ctx.borrow();
    let id = services::live_local_player(&world)?;
    if world::get_property_from_world(&world, id, "UserId").ok()?.as_f64()? != user as f64 {
        return None;
    }
    let received = world::stored_parts(&world, id, "HasRobloxSubscription").1;
    let subscribed = match received {
        Some(value) => value.as_bool()?,
        None => {
            let session = world.snapshot.get("session_player")?;
            if session["user"].as_u64()? != user { return None; }
            session["properties"]["HasRobloxSubscription"].as_bool()?
        }
    };
    Some(json!({"IsSubscribed":subscribed}))
}

// Check identity while JSON null is still distinguishable from an absent
// field. Only pass display fields to the Luau enum and DateTime adapters.
fn subscription_details(lua: &Lua, ctx: &WorldRef, topic: &str, key: &str) -> Result<Value> {
    let product = topic == "subscriptionProduct";
    let source = if product { topic } else { "robloxSubscription" };
    let invalid = || mlua::Error::runtime("Subscription record unavailable");
    if key.is_empty() || key.len() > 512 { return Err(invalid()); }
    let row = crate::rust_host::client_data::keyed_record(lua, ctx, source, key)
        .or_else(|| (topic == "localRobloxSubscription").then(|| local_subscription(ctx, key)).flatten());
    // No record is nil: the Luau method may still ask Roblox, and reports
    // "Subscription record unavailable" itself when nothing answers.
    let Some(row) = row else { return Ok(Value::Nil) };
    if !row.is_object() || ["UserId", "userId"].iter().any(|k| {
        row.get(*k).is_some_and(|v| product || v.as_u64().is_none_or(|id| id.to_string() != key))
    }) || ["SubscriptionId", "subscriptionId"].iter().any(|k| {
        row.get(*k).is_some_and(|v| !product || v.as_str() != Some(key))
    }) {
        return Err(invalid());
    }
    let fields: &[(&str, &str)] = if product {
        &[("Name","name"), ("Description","description"), ("DisplayPrice","displayPrice"),
          ("DisplaySubscriptionPeriod","displaySubscriptionPeriod"),
          ("SubscriptionProviderName","subscriptionProviderName"), ("IconImageAssetId","iconImageAssetId"),
          ("PriceTier","priceTier"), ("PriceInRobux","priceInRobux"), ("IsForSale","isForSale"),
          ("SubscriptionPeriod","subscriptionPeriod")]
    } else {
        &[("IsSubscribed","isSubscribed"), ("IsOriginExperience","isOriginExperience"), ("StartTime","startTime")]
    };
    let out = lua.create_table_with_capacity(0, fields.len())?;
    let origin = row.get("IsOriginExperience").or_else(|| row.get("isOriginExperience"));
    if !product && origin.is_some_and(|v| !v.is_boolean()) { return Err(invalid()); }
    for &(field, alias) in fields {
        if field == "StartTime" && origin.and_then(Json::as_bool) != Some(true) {
            continue;
        }
        let Some(v) = row.get(field).or_else(|| row.get(alias)) else { continue };
        if row.get(alias).is_some_and(|other| other != v) || v.is_array() || v.is_object() {
            return Err(invalid());
        }
        out.raw_set(field, values::from_json(lua, v)?)?;
    }
    Ok(Value::Table(out))
}

fn player_join_data(lua: &Lua, ctx: &WorldRef, key: &str, local: bool) -> Result<Value> {
    use crate::rust_host::enums;
    let Ok(user) = key.parse::<u64>() else { return Ok(Value::Nil) };
    let supplied = crate::rust_host::client_data::keyed_record(lua, ctx, "joinData", key);
    let world = ctx.borrow();
    let source = supplied.as_ref().or_else(|| {
        if !local { return None; }
        let session = world.snapshot.get("session_player")?;
        let player = services::live_local_player(&world)?;
        if session["user"].as_u64()? != user ||
            world::get_property_from_world(&world, player, "UserId").ok()?.as_f64()? != user as f64 {
            return None;
        }
        session.get("joinData")
    });
    let Some(mut row) = source.and_then(|v| crate::player_join_data::project(user,v,&Json::Null))
        else { return Ok(Value::Nil) };
    drop(world);
    let context = row.as_object_mut().and_then(|r| r.remove("GameJoinContext"));
    let Value::Table(out) = values::from_json(lua, &row)? else { return Ok(Value::Nil) };
    if let Some(c) = context {
        let data = lua.create_table()?;
        for (field, kind) in [("JoinSource","JoinSource"),("AssetType","AssetType"),("ItemType","AvatarItemType")] {
            let item = if let Some(name) = c[field].as_str() {
                enums::enum_item(lua, kind, name).ok()
            } else if let Some(n) = c[field].as_i64().and_then(|v| i32::try_from(v).ok()) {
                enums::enum_item_by_value(lua, kind, n)?
            } else { None };
            if let Some(item) = item { data.raw_set(field,item)?; }
            else if field=="JoinSource" { return Ok(Value::Table(out)); }
        }
        for field in ["AssetId","OutfitId"] {
            if let Some(id) = c[field].as_str() { data.raw_set(field,id)?; }
        }
        out.raw_set("GameJoinContext",data)?;
    }
    Ok(Value::Table(out))
}

pub(super) fn reader(lua: &Lua, ctx: &WorldRef) -> Result<Function> {
    let weak = std::rc::Rc::downgrade(ctx);
    lua.create_function(
        move |lua, (topic, a, b): (String, Option<String>, Option<String>)| {
            let ctx = weak
                .upgrade()
                .ok_or_else(|| mlua::Error::runtime("world released"))?;
            if topic == "runtime.memory" {
                let heap = lua.used_memory() as f64 / 1048576.;
                let rss = compat_members::resident_mb();
                return values::from_json(lua, &json!([heap, (rss - heap).max(0.)]));
            }
            if matches!(topic.as_str(), "joinData" | "localJoinData") {
                return player_join_data(lua, &ctx, a.as_deref().unwrap_or_default(), topic=="localJoinData");
            }
            if topic == "speech" {
                return super::super::playback::speech_clip(lua, &ctx, a, b);
            }
            if topic == "friendsWhoPlayed" {
                return friend_history(lua, &ctx, a.as_deref().unwrap_or_default());
            }
            if topic == "party" {
                let id = a.as_deref().unwrap_or_default();
                if id.is_empty() || id.len() > 512 {
                    return Err(mlua::Error::runtime("Invalid party ID"));
                }
                return party_roster(lua, &ctx, id);
            }
            if matches!(topic.as_str(), "friendsOnline" | "friendsInUniverse") {
                let limit = b
                    .as_deref()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(200usize)
                    .min(200);
                return presence(
                    lua,
                    &ctx,
                    a.as_deref().unwrap_or_default(),
                    limit,
                    topic == "friendsInUniverse",
                );
            }
            if topic == "animatedImages.revision" {
                if let Some(id) = a.as_deref() {
                    return Ok(Value::Integer(ctx.borrow().snapshot.animated_image_revision(id) as i64));
                }
                let kind = crate::rust_host::world::world_snapshot_meta::AssetKind::AnimatedImage;
                return Ok(Value::Integer(ctx.borrow().snapshot.asset_revision(kind) as i64));
            }
            if topic == "video.revision" || topic == "speech.revision" {
                let w = ctx.borrow();
                let key = a.as_deref().unwrap_or_default();
                let revision = if topic == "video.revision" {
                    w.snapshot.video_revision(key)
                } else {
                    w.snapshot.voice_revision(key)
                };
                return Ok(Value::Integer(revision as i64));
            }
            if topic == "video.sampler" {
                let Some(uri) = a.filter(|s| !s.is_empty() && s.len() <= 512) else {
                    return Ok(Value::Nil);
                };
                let w = ctx.borrow();
                let Some(clip) = w.snapshot["client_api"]["video"].get(&uri) else {
                    return Ok(Value::Nil);
                };
                let Some(frames) = clip["Frames"].as_array() else { return Ok(Value::Nil) };
                let revision = w.snapshot.video_revision(&uri);
                let weak = std::rc::Rc::downgrade(&ctx);
                let metadata = lua.create_table()?;
                for field in ["Width", "Height", "TimeLength"] {
                    metadata.raw_set(field, clip[field].as_f64())?;
                }
                // Store only the time index in Lua. No world or frame data
                // is retained by the sampler's deferred frame reader.
                let times = lua.create_table_with_capacity(frames.len(), 0)?;
                let mut last = 0.;
                for (i, frame) in frames.iter().enumerate() {
                    let time = frame["Time"].as_f64().filter(|t| *t >= last)
                        .ok_or_else(|| mlua::Error::runtime("Invalid video frame time"))?;
                    times.raw_set(i + 1, time)?;
                    last = time;
                }
                metadata.raw_set("Times", times)?;
                metadata.raw_set("FrameAt", lua.create_function(move |lua, index: usize| {
                    let ctx = weak.upgrade().ok_or_else(|| mlua::Error::runtime("world released"))?;
                    let w = ctx.borrow();
                    if w.snapshot.video_revision(&uri) != revision {
                        return Err(mlua::Error::runtime("Video changed; create a new sampler"));
                    }
                    let clip = &w.snapshot["client_api"]["video"][&uri];
                    let frame = clip["Frames"]
                        .get(index.wrapping_sub(1)).ok_or_else(|| mlua::Error::runtime("Invalid frame"))?;
                    if let Some(image) = frame.get("Image").filter(|v| !v.is_null()) {
                        return values::from_json(lua, image);
                    }
                    let Some(hex) = frame["Pixels"]["$buffer_hex"].as_str() else { return Ok(Value::Nil) };
                    crate::rust_host::editable::video_frame(lua, &ctx, clip, hex)
                })?)?;
                return Ok(Value::Table(metadata));
            }
            if topic == "video.info" {
                // Timeline reads must not clone and decode the entire frame array.
                let Some(uri) = a.as_deref().filter(|s| s.len() <= 512) else {
                    return Ok(Value::Nil);
                };
                let metadata = |clip: &serde_json::Value| json!({
                    "Width":clip["Width"], "Height":clip["Height"], "TimeLength":clip["TimeLength"]
                });
                let supplied = ctx.borrow().snapshot["client_api"]["video"].get(uri).map(metadata);
                let info = supplied.or_else(|| {
                    super::super::client_data::lookup(lua, "video", Some(uri), None).as_ref().map(metadata)
                });
                return match info {
                    Some(row) => values::from_json(lua, &row),
                    None => Ok(Value::Nil),
                };
            }
            if topic == "subscription" {
                let (Some(user), Some(plan)) = (a.as_deref(), b.as_deref()) else { return Ok(Value::Nil) };
                let Some((active, renewing)) = super::super::client_data::read_subscription(lua, &ctx, user, plan)
                    else { return Ok(Value::Nil) };
                let row = lua.create_table_with_capacity(0, 2)?;
                row.raw_set("IsSubscribed", active)?;
                row.raw_set("IsRenewing", renewing)?;
                return Ok(Value::Table(row));
            }
            if matches!(topic.as_str(), "localRobloxSubscription" | "robloxSubscription" | "subscriptionProduct") {
                return subscription_details(lua, &ctx, &topic, a.as_deref().unwrap_or_default());
            }
            let value = {
                let w = ctx.borrow();
                // A UI testing root alone must not opt a connected game
                // into virtual input. Require the offline host as well.
                if topic == "virtualInputRoot" && w.snapshot["offline_sandbox"] != true {
                    return Ok(Value::Nil);
                }
                let mut slot = w.snapshot.get("client_api").and_then(|t| t.get(&topic));
                for k in [a.as_ref(), b.as_ref()].into_iter().flatten() {
                    if k.len() > 512 {
                        return Err(mlua::Error::runtime("Invalid query key"));
                    }
                    slot = slot.and_then(|s| s.get(k));
                }
                slot.cloned()
            };
            let Some(value) = value.or_else(|| {
                super::super::client_data::lookup(lua, &topic, a.as_deref(), b.as_deref())
            }) else {
                return Ok(Value::Nil);
            };
            values::from_json(lua, &value)
        },
    )
}

fn player_data(lua: &Lua, ctx: &WorldRef, id: &str, _: MultiValue) -> Result<MultiValue> {
    // A PlayerData object is a handle to a player, not the player's records.
    // Access to persistent records is not a client operation.
    let cached =
        world::stored_property(ctx, id, "__LocalPlayerData").and_then(|v| world::ref_id(&v));
    if let Some(data) = cached.filter(|d| ctx.borrow().nodes.is_live(d)) {
        return Ok(MultiValue::from_vec(vec![world::instance(
            lua, ctx, &data,
        )?]));
    }
    let data = world::create_internal_node(
        lua,
        ctx,
        "PlayerData",
        None,
        serde_json::Map::from_iter([("__Player".to_owned(), json!({"$ref":id}))]),
    )?;
    let did =
        world::instance_id(&data).ok_or_else(|| mlua::Error::runtime("Invalid player data"))?;
    world::set_engine_property(ctx, id, "__LocalPlayerData", json!({"$ref":did}), None)?;
    Ok(MultiValue::from_vec(vec![data]))
}

pub(super) fn install(ctx: &WorldRef) {
    world::register_class_keyed_getter(ctx, "Player", "PartyId", |lua, ctx, id, _| {
        let value = crate::rust_host::client_data::party_id(lua, ctx, id);
        Ok(Some(Value::String(lua.create_string(value)?)))
    });
    world::register_method(
        ctx,
        "AdService",
        "CreateAdRewardFromDevProductId",
        |lua, _, _, args| {
            let id = match args.front() {
                Some(Value::Integer(i)) => *i,
                Some(Value::Number(x)) => *x as i64,
                _ => 0,
            };
            if id <= 0 {
                return Err(mlua::Error::runtime("Expected a positive product id"));
            }
            Ok(MultiValue::from_vec(vec![Value::UserData(
                lua.create_userdata(AdReward(id))?,
            )]))
        },
    );
    world::register_method(ctx, "Player", "GetData", player_data);
    world::register_method(ctx, "PlayerData", "GetPlayer", |lua, ctx, id, _| {
        let owner = world::stored_property(ctx, id, "__Player").and_then(|v| world::ref_id(&v));
        let value = match owner.filter(|p| ctx.borrow().nodes.is_live(p)) {
            Some(p) => world::instance(lua, ctx, &p)?,
            None => Value::Nil,
        };
        Ok(MultiValue::from_vec(vec![value]))
    });
    world::register_method(
        ctx,
        "Player",
        "ClearCachedAvatarAppearance",
        |lua, ctx, id, _| {
            web_lookup::clear_appearance(lua, services::player_user_id(ctx, id));
            Ok(MultiValue::new())
        },
    );
}
