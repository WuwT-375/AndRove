//! Host-supplied display data and local headless prompt dismissal.
//! No checkout, external navigation or entitlement changes.
use super::*;
use crate::rust_host::{client_data, scoped_user, services};
use serde_json::Value as Json;

fn unavailable() -> mlua::Error {
    mlua::Error::runtime("Commerce product information unavailable")
}

fn product_id(text: &str) -> Option<&str> {
    let id = text.strip_prefix("COM-").unwrap_or(text);
    (!id.is_empty()
        && id.len() <= 20
        && id.bytes().all(|v| v.is_ascii_digit())
        && id.parse::<u64>().ok()? > 0)
        .then_some(id)
}

fn field<'a>(row: &'a Json, key: &str, wire: &str) -> Result<Option<&'a Json>> {
    match (row.get(key), row.get(wire)) {
        (Some(a), Some(b)) if a != b => Err(unavailable()),
        (a, b) => Ok(a.or(b)),
    }
}

fn display(lua: &Lua, row: &Json, benefit: bool) -> Result<Table> {
    if !row.is_object() {
        return Err(unavailable());
    }
    let out = lua.create_table()?;
    for (key, wire) in [("Name", "name"), ("Description", "description"), ("DisplayPrice", "displayPrice")] {
        if let Some(value) = field(row, key, wire)? {
            let text = value
                .as_str()
                .filter(|s| s.len() <= 16384)
                .ok_or_else(unavailable)?;
            out.raw_set(key, text)?;
        }
    }
    if let Some(value) = field(row, "IsPurchasable", "isPurchasable")? {
        out.raw_set("IsPurchasable", value.as_bool().ok_or_else(unavailable)?)?;
    }
    for (key, wire) in [
        ("IconImageAssetId", "iconImageAssetId"),
        ("AssetId", "assetId"),
        ("DeveloperProductId", "developerProductId"),
        ("ProductId", "productId"),
        ("BundleId", "bundleId"),
    ] {
        if !benefit && key != "IconImageAssetId" {
            continue;
        }
        if let Some(value) = field(row, key, wire)? {
            out.raw_set(
                key,
                value
                    .as_i64()
                    .filter(|v| (0..=9_007_199_254_740_991).contains(v))
                    .ok_or_else(unavailable)?,
            )?;
        }
    }
    Ok(out)
}

fn product(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<MultiValue> {
    let text = lua
        .coerce_string(args.front().cloned().unwrap_or(Value::Nil))?
        .ok_or_else(unavailable)?;
    let text = text.to_str()?;
    let id = product_id(&text).ok_or_else(unavailable)?;
    Ok(MultiValue::from_vec(vec![Value::Table(product_info(lua, ctx, id)?)]))
}

fn product_info(lua: &Lua, ctx: &WorldRef, id: &str) -> Result<Table> {
    let game = scoped_user::experience(ctx);
    if game <= 0 {
        return Err(unavailable());
    }
    let key = game.to_string();
    let snapshot = ctx.borrow();
    // Snapshots may contain only some experiences or products. Explicit
    // nulls are tombstones and must not resurrect older provider records.
    let supplied = match snapshot.snapshot["client_api"].get("commerceProducts") {
        Some(catalog) => match catalog.as_object().ok_or_else(unavailable)?.get(&key) {
            Some(products) => products.as_object().ok_or_else(unavailable)?.get(id),
            None => None,
        },
        None => None,
    };
    let provided;
    let row = if let Some(data) = supplied {
        data
    } else {
        drop(snapshot);
        provided = client_data::lookup(lua, "commerceProducts", Some(&key), Some(id))
            .ok_or_else(unavailable)?;
        &provided
    };
    if ["UniverseId", "universeId"]
        .iter()
        .any(|k| row.get(*k).is_some_and(|v| v.as_i64() != Some(game)))
        || ["CommerceProductId", "commerceProductId"].iter().any(|k| {
            row.get(*k).is_some_and(|v| {
                v.as_str().and_then(product_id) != Some(id)
                    && v.as_u64().is_none_or(|n| n.to_string() != id)
            })
        })
    {
        return Err(unavailable());
    }
    let result = lua.create_table()?;
    result.raw_set(
        "IsForSale",
        field(row, "IsForSale", "isForSale")?.and_then(Json::as_bool).ok_or_else(unavailable)?,
    )?;
    let item = field(row, "Item", "item")?.ok_or_else(unavailable)?;
    result.raw_set("Item", display(lua, item, false)?)?;
    let benefits = lua.create_table()?;
    if let Some(data) = field(row, "Benefits", "benefits")? {
        for (index, value) in data
            .as_array()
            .filter(|v| v.len() <= 128)
            .ok_or_else(unavailable)?
            .iter()
            .enumerate()
        {
            benefits.raw_set(index + 1, display(lua, value, true)?)?;
        }
    }
    result.raw_set("Benefits", benefits)?;
    Ok(result)
}

fn eligible(lua: &Lua, ctx: &WorldRef, player: &str) -> bool {
    let id = services::player_user_id(ctx, player);
    id > 0 && client_data::keyed_record(lua, ctx, "commerceEligibility", &id.to_string())
        == Some(Json::Bool(true))
}

fn prompt_player(ctx: &WorldRef, args: &MultiValue) -> Result<String> {
    args.front().and_then(|v| world::instance_id_in(v, ctx))
        .filter(|id| services::live_local_player(&ctx.borrow()) == Some(id.as_str()))
        .ok_or_else(|| mlua::Error::runtime("Expected local player"))
}

fn prompt_product(lua: &Lua, ctx: &WorldRef, service: &str, args: MultiValue) -> Result<MultiValue> {
    let player = prompt_player(ctx, &args)?;
    let raw = lua.coerce_string(args.get(1).cloned().unwrap_or(Value::Nil))?
        .ok_or_else(unavailable)?;
    let text = raw.to_str()?;
    let id = product_id(&text).ok_or_else(unavailable)?;
    if !eligible(lua, ctx, &player) { return Ok(MultiValue::new()); }
    let info = product_info(lua, ctx, id)?;
    if !info.raw_get::<bool>("IsForSale")?
        || info.raw_get::<Table>("Item")?.raw_get::<Option<bool>>("IsPurchasable")? == Some(false)
    {
        return Ok(MultiValue::new());
    }
    // Closing the local UI is not a receipt. Never call the marketplace
    // transaction handler or send the finished event over replication.
    facts::dismiss(ctx, "commerceProduct", Some(&text));
    services::fire_service_signal(lua, ctx, service, "PromptCommerceProductPurchaseFinished",
        MultiValue::from_vec(vec![world::instance(lua, ctx, &player)?, Value::String(raw.clone())]))?;
    Ok(MultiValue::new())
}

fn prompt_browser(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<MultiValue> {
    let player = prompt_player(ctx, &args)?;
    let Some(Value::String(raw)) = args.get(1) else {
        return Err(mlua::Error::runtime("Expected commerce URL"));
    };
    let text = raw.to_str()?;
    let game = scoped_user::experience(ctx);
    if game > 0 && text.len() <= 2048 && text.starts_with("https://")
        && !text.contains(['@', '#', '\\']) && !text.chars().any(|c| c.is_control() || c.is_whitespace())
        && url::Url::parse(&text).is_ok_and(|url| url.domain().is_some() && url.port().is_none())
        && eligible(lua, ctx, &player)
    {
        // The URL never becomes a provider key, log entry or navigation request.
        let urls = client_data::keyed_record(lua, ctx, "commerceBrowserUrls", &game.to_string());
        if urls.as_ref().and_then(Json::as_array).is_some_and(|list|
            list.len() <= 128 && list.iter().any(|url| url.as_str() == Some(&text)))
        {
            facts::dismiss(ctx, "commerceBrowser", None);
        }
    }
    Ok(MultiValue::new())
}

pub(super) fn install(ctx: &WorldRef) {
    world::register_method(ctx, "CommerceService", "PromptCommerceProductPurchase", prompt_product);
    world::register_method(ctx, "CommerceService", "PromptRealWorldCommerceBrowser", prompt_browser);
    world::register_method(
        ctx,
        "CommerceService",
        "GetCommerceProductInfoAsync",
        product,
    );
    world::register_method(
        ctx,
        "CommerceService",
        "UserEligibleForRealWorldCommerceAsync",
        |lua, ctx, _, _| {
            let player = services::live_local_player(&ctx.borrow()).map(str::to_owned);
            let eligible = player.is_some_and(|p| eligible(lua, ctx, &p));
            Ok(MultiValue::from_vec(vec![Value::Boolean(eligible)]))
        },
    );
}
