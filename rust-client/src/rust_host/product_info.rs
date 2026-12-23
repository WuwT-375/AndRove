//! Read-only marketplace metadata. A product ID is not necessarily the
//! target asset ID. Never derive purchase rights from display records.
use super::*;
use crate::rust_host::{client_data, scoped_user};
use mlua::Table;

fn invalid() -> mlua::Error {
    mlua::Error::runtime("Product information unavailable")
}

pub(in crate::rust_host) fn start(
    lua: &Lua, ctx: &WorldRef, method: &str, args: MultiValue,
) -> mlua::Result<crate::rust_host::web_lookup::Start> {
    use crate::rust_host::web_lookup::{Request, Start};
    use crate::rust_host::enums;
    if !(1..=2).contains(&args.len()) {
        return Err(mlua::Error::runtime(format!("{method} expects (assetId, infoType?)")));
    }
    let id = nonnegative_i64_arg(args.front(), method, "assetId")?;
    if !(1..=9_007_199_254_740_991).contains(&id) {
        return Err(invalid());
    }
    let kind = match args.get(1) {
        None | Some(Value::Nil) => "Asset",
        Some(Value::UserData(ud)) if enums::enum_item_matches(ud, "InfoType")? =>
            enums::catalog_name("InfoType", enums::enum_item_value(ud)?.into()).ok_or_else(invalid)?,
        _ => return Err(mlua::Error::runtime(format!("{method} infoType must be an Enum.InfoType item"))),
    };
    Start::session_first(
        lua, ctx,
        move |lua, ctx| Ok(lookup(lua, ctx, kind, id)?
            .map(|info| MultiValue::from_vec(vec![Value::Table(info)]))),
        move || Ok(Request::Get(match kind {
            "Asset" => format!("https://economy.roblox.com/v2/assets/{id}/details"),
            "Bundle" => format!("https://catalog.roblox.com/v1/bundles/{id}/details"),
            "GamePass" => format!("https://apis.roblox.com/game-passes/v1/game-passes/{id}/product-info"),
            "Product" => format!("https://apis.roblox.com/developer-products/v1/developer-products/{id}/details"),
            _ => return Err(invalid()),
        })),
        std::rc::Rc::new(move |lua, row| {
            let identifier = |key, alias| field(row, key, alias).as_i64()
                .filter(|n| (1..=9_007_199_254_740_991).contains(n));
            let info = match kind {
                "Bundle" => catalog_info(lua, row, kind, id)?,
                "Asset" if identifier("AssetId", "assetId") == Some(id)
                    && catalog_fields_match(row, kind, id) => public_info(lua, row, kind, id)?,
                // A pass's ProductId is a separate identifier, not the pass ID.
                "GamePass" if identifier("TargetId", "targetId")
                    .or_else(|| identifier("GamePassId", "gamePassId")) == Some(id)
                    && identifier("ProductId", "productId").is_some() => public_info(lua, row, kind, id)?,
                // 0.751 (sub_1001CC644) returns the details record as is: a
                // product of another universe (Adopt Me prices items from its
                // staging universe's products) is still answered.
                "Product" if identifier("ProductId", "productId") == Some(id) => {
                    public_info(lua, row, kind, id)?
                }
                _ => return Err(invalid()),
            };
            Ok(MultiValue::from_vec(vec![Value::Table(info)]))
        }),
    )
}

fn positive(row: &Json, field: &str) -> Option<i64> {
    row[field]
        .as_i64()
        .filter(|n| (1..=9_007_199_254_740_991).contains(n))
}

pub(in crate::rust_host) fn validate_target(row: &Json, kind: &str, id: i64) -> mlua::Result<&'static str> {
    let (target, alias) = match kind {
        "Asset" => ("AssetId", "assetId"),
        "Product" => ("ProductId", "productId"),
        "GamePass" => ("GamePassId", "gamePassId"),
        "Bundle" => ("BundleId", "bundleId"),
        "Subscription" => ("SubscriptionId", "subscriptionId"),
        _ => return Err(invalid()),
    };
    // A developer product's TargetId is Roblox's internal developer-product id
    // (1648407160 has TargetId 31354432), not the ProductId a script asks for.
    let checked: &[&str] = if kind == "Product" {
        &[target, alias]
    } else {
        &[target, alias, "TargetId", "targetId"]
    };
    if id <= 0
        || id > 9_007_199_254_740_991
        || page_field(row, "InfoType", "infoType").is_some_and(|v| v != kind)
        || checked.iter().any(|&field| {
            // TargetId 0 means none (a place's own details), not another id.
            let unset = matches!(field, "TargetId" | "targetId") && row[field].as_i64() == Some(0);
            !unset && row.get(field).is_some_and(|_| positive(row, field) != Some(id))
        })
    {
        return Err(invalid());
    }
    Ok(target)
}

// A present null or conflicting spelling suppresses fallback for this field.
pub(in crate::rust_host) fn page_field<'a>(row: &'a Json, key: &str, alias: &str) -> Option<&'a Json> {
    match (row.get(key), row.get(alias)) {
        (Some(a), Some(b)) if a != b => Some(&Json::Null),
        (a, b) => a.or(b),
    }
}

pub(in crate::rust_host) fn field<'a>(row: &'a Json, key: &str, alias: &str) -> &'a Json {
    page_field(row, key, alias).unwrap_or(&Json::Null)
}

// Absence permits fallback to another source. An explicit null or
// conflicting alias is present and must not reveal an older name.
pub(in crate::rust_host) fn product_name(row: &Json) -> Option<&Json> {
    page_field(row, "Name", "name")
        .or_else(|| page_field(row, "DisplayName", "displayName"))
}

fn public_info(lua: &Lua, row: &Json, kind: &str, id: i64) -> mlua::Result<Table> {
    let target = validate_target(row, kind, id)?;
    let out = lua.create_table()?;
    out.raw_set("Name", product_name(row).and_then(Json::as_str).ok_or_else(invalid)?)?;
    out.raw_set(target, id)?;
    let reported_target = (kind == "Product")
        .then(|| positive(row, "TargetId").or_else(|| positive(row, "targetId")))
        .flatten();
    out.raw_set("TargetId", reported_target.unwrap_or(id))?;
    if let Some(description) = page_field(row, "Description", "description").and_then(Json::as_str) {
        out.raw_set("Description", description)?;
    }
    for (key, alias) in [
        ("ProductType", "productType"),
        ("Created", "created"),
        ("Updated", "updated"),
        ("CollectibleItemId", "collectibleItemId"),
        ("CollectibleProductId", "collectibleProductId"),
        ("SaleLocationType", "saleLocationType"),
        ("PriceStatus", "priceStatus"),
    ] {
        if let Some(value) = field(row, key, alias).as_str() {
            out.raw_set(key, value)?;
        }
    }
    for (key, alias) in [
        ("AssetId", "assetId"),
        ("ProductId", "productId"),
        ("DeveloperProductId", "developerProductId"),
        ("AssetTypeId", "assetTypeId"),
        ("IconImageAssetId", "iconImageAssetId"),
        ("PriceInRobux", "priceInRobux"),
        ("PriceInTickets", "priceInTickets"),
        ("Sales", "sales"),
        ("Remaining", "remaining"),
        ("MinimumMembershipLevel", "minimumMembershipLevel"),
        ("ContentRatingTypeId", "contentRatingTypeId"),
        ("UserBasePriceInRobux", "userBasePriceInRobux"),
        ("PriceDiscountPercentage", "priceDiscountPercentage"),
        ("UniverseId", "universeId"),
    ] {
        let field = page_field(row, key, alias);
        if let Some(value) = field.and_then(Json::as_i64)
            .filter(|v| (0..=9_007_199_254_740_991).contains(v))
        {
            out.raw_set(key, value)?;
        }
    }
    for (key, alias) in [
        ("IsForSale", "isForSale"),
        ("IsPublicDomain", "isPublicDomain"),
        ("IsLimited", "isLimited"),
        ("IsLimitedUnique", "isLimitedUnique"),
        ("IsNew", "isNew"),
        ("IsContentDeleted", "isContentDeleted"),
        ("IsRegionalPricingEnabled", "isRegionalPricingEnabled"),
        ("CanBeSoldInThisGame", "canBeSoldInThisGame"),
    ] {
        if let Some(value) = field(row, key, alias).as_bool() {
            out.raw_set(key, value)?;
        }
    }
    if let Some(creator) = page_field(row, "Creator", "creator").filter(|v| v.is_object()) {
        let author = lua.create_table()?;
        for (key, alias) in [("Id", "id"), ("CreatorTargetId", "creatorTargetId")] {
            if let Some(value) = field(creator, key, alias).as_i64()
                .filter(|n| (1..=9_007_199_254_740_991).contains(n))
            {
                author.raw_set(key, value)?;
            }
        }
        author.raw_set("Name", field(creator, "Name", "name").as_str())?;
        author.raw_set("CreatorType", field(creator, "CreatorType", "creatorType").as_str())?;
        author.raw_set("HasVerifiedBadge", field(creator, "HasVerifiedBadge", "hasVerifiedBadge").as_bool())?;
        out.raw_set("Creator", author)?;
    }
    Ok(out)
}

// Only the typed metadata source. Page hydration must not recurse into
// the developerProducts list or trigger a web lookup.
pub(in crate::rust_host) fn metadata<T>(
    lua: &Lua,
    ctx: &WorldRef,
    kind: &str,
    id: i64,
    read: impl FnOnce(&Json) -> T,
) -> Option<T> {
    let key = id.to_string();
    if let Some(data) = ctx.borrow().snapshot["client_api"].get("productInfo") {
        return Some(read(&data[kind][&key]));
    }
    client_data::lookup(lua, "productInfo", Some(kind), Some(&key))
        .as_ref()
        .map(read)
}

// Only fill an absent pair. Mixing an issued group ID with a product's
// user type (or vice versa) would identify an unrelated owner.
pub(in crate::rust_host) fn place_creator(
    lua: &Lua, ctx: &WorldRef, game: &str,
) -> Option<(i64, &'static str)> {
    if world::stored_property(ctx, game, "CreatorId").is_some()
        || world::stored_property(ctx, game, "CreatorType").is_some()
        || world::get_property(ctx, game, "CreatorId").ok()?.as_i64()? != 0
    {
        return None;
    }
    let place = world::get_property(ctx, game, "PlaceId").ok()?.as_i64()?;
    if place <= 0 { return None; }
    let universe = scoped_user::experience(ctx);
    metadata(lua, ctx, "Asset", place, |row| {
        if field(row, "AssetTypeId", "assetTypeId") != 9 || !valid_experience_row(row, "Asset", place, universe) {
            return None;
        }
        let creator = field(row, "Creator", "creator");
        let kind = match field(creator, "CreatorType", "creatorType").as_str()? {
            "Group" => "Group",
            "User" => "User",
            _ => return None,
        };
        let id = field(creator, "CreatorTargetId", "creatorTargetId").as_i64()
            .filter(|n| (1..=9_007_199_254_740_991).contains(n))?;
        Some((id, kind))
    })?
}

pub(super) fn creator_property(
    lua: &Lua, ctx: &WorldRef, game: &str, key: &str,
) -> mlua::Result<Option<Value>> {
    let Some((id, kind)) = place_creator(lua, ctx, game) else { return Ok(None) };
    Ok(Some(if key == "CreatorId" {
        Value::Number(id as f64)
    } else {
        Value::UserData(crate::rust_host::enums::enum_item(lua, "CreatorType", kind)?)
    }))
}

pub(in crate::rust_host) fn catalog_id(row: &Json, kind: &str) -> Option<i64> {
    page_field(row, "Id", "id").or_else(|| match kind {
        "Asset" => page_field(row, "AssetId", "assetId"),
        "Bundle" => page_field(row, "BundleId", "bundleId"),
        _ => None,
    })?.as_i64()
}

pub(in crate::rust_host) fn matches_catalog_item(row: &Json, kind: &str, id: i64) -> bool {
    catalog_id(row, kind) == Some(id)
        && catalog_fields_match(row, kind, id)
}

// Inline list entries may carry only an AssetId or a nested Item.
pub(in crate::rust_host) fn catalog_fields_match(row: &Json, kind: &str, id: i64) -> bool {
    let (target, alias) = if kind == "Asset" {
        if page_field(row, "BundleId", "bundleId").is_some() { return false; }
        ("AssetId", "assetId")
    } else {
        if page_field(row, "AssetId", "assetId").is_some() { return false; }
        ("BundleId", "bundleId")
    };
    let item_type = if kind == "Asset" { 1 } else { 2 };
    // A place's details carry TargetId 0 (no product behind it).
    let unset_target = |key: &str| key.eq_ignore_ascii_case("targetid") && row.get(key).and_then(Json::as_i64) == Some(0);
    ["Id", "id", "TargetId", "targetId", target, alias]
        .iter()
        .all(|key| unset_target(key) || row.get(*key).is_none_or(|v| v.as_i64() == Some(id)))
        && ["ItemType", "itemType"].iter().all(|key| {
            row.get(*key).is_none_or(|v| v == kind || v.as_i64() == Some(item_type))
        })
        && ["InfoType", "infoType"]
            .iter()
            .all(|key| row.get(*key).is_none_or(|v| v == kind))
}

// Shared projection for marketplace, bundle summaries and recommendations.
// Keep explicit nulls distinct from absent keys until all aliases are resolved.
pub(in crate::rust_host) fn catalog_field<'a>(row: &'a Json, key: &str, alias: &str) -> &'a Json {
    catalog_value(row, key, alias).unwrap_or(&Json::Null)
}

pub(in crate::rust_host) fn catalog_value<'a>(row: &'a Json, key: &str, alias: &str) -> Option<&'a Json> {
    if let Some(value) = page_field(row, key, alias) {
        return Some(value);
    }
    let nested = |key, alias| page_field(row, key, alias).map(|v| {
        if v.is_object() { v } else { &Json::Null }
    });
    let product = || nested("Product", "product");
    let creator = || nested("Creator", "creator");
    let child = |parent: &'a Json, key, alias| {
        if parent.is_null() { Some(&Json::Null) } else { page_field(parent, key, alias) }
    };
    match key {
        "Price" => page_field(row, "PriceInRobux", "priceInRobux")
            .or_else(|| child(product()?, "PriceInRobux", "priceInRobux")),
        "ProductId" => {
            let p = product()?;
            child(p, key, alias).or_else(|| child(p, "Id", "id"))
        }
        "CreatorTargetId" => page_field(row, "CreatorId", "creatorId").or_else(|| {
            let c = creator()?;
            child(c, key, alias).or_else(|| child(c, "CreatorId", "creatorId"))
                .or_else(|| child(c, "Id", "id"))
        }),
        "CreatorType" => {
            let c = creator()?;
            child(c, key, alias).or_else(|| child(c, "Type", "type"))
        }
        "CreatorName" => child(creator()?, "Name", "name"),
        "CreatorHasVerifiedBadge" => child(creator()?, "HasVerifiedBadge", "hasVerifiedBadge"),
        "PriceStatus" => child(product()?, "NoPriceText", "noPriceText"),
        "CollectibleItemId" => child(nested("CollectibleItemDetail", "collectibleItemDetail")?, key, alias),
        "IsForSale" | "OffSaleDeadline" | "PremiumPrice" => child(product()?, key, alias),
        _ => None,
    }
}

// Project catalog detail rows into the existing public product schema.
// Do not forward host dictionaries, ownership flags, or bundled contents.
fn catalog_info(lua: &Lua, row: &Json, kind: &str, id: i64) -> mlua::Result<Table> {
    if !matches_catalog_item(row, kind, id) {
        return Err(invalid());
    }
    let product = field(row, "Product", "product");
    let mut info = serde_json::json!({});
    let name = product_name(row).and_then(Json::as_str).ok_or_else(invalid)?;
    info["Name"] = name.into();
    for (key, alias) in [
        ("Description", "description"),
        ("PriceStatus", "priceStatus"),
        ("IsForSale", "isForSale"),
        ("IsLimited", "isLimited"),
        ("IsLimitedUnique", "isLimitedUnique"),
        ("IsPublicDomain", "isPublicDomain"),
        ("Sales", "sales"),
        ("Remaining", "remaining"),
        ("IconImageAssetId", "iconImageAssetId"),
        ("Created", "created"),
        ("Updated", "updated"),
        ("CollectibleItemId", "collectibleItemId"),
        ("CollectibleProductId", "collectibleProductId"),
    ] {
        let value = catalog_field(row, key, alias);
        if value.is_string() || value.is_boolean() || value.is_number() {
            info[key] = value.clone();
        }
    }
    if kind == "Asset" {
        let ty = page_field(row, "AssetTypeId", "assetTypeId")
            .unwrap_or_else(|| field(row, "AssetType", "assetType"));
        if let Some(code) = ty.as_i64().or_else(|| {
            let name = ty.as_str()?;
            crate::rust_host::enums::catalog_iter("AssetType")?
                .find(|(s, _)| *s == name)
                .map(|(_, v)| i64::from(v))
        }) {
            info["AssetTypeId"] = code.into();
        }
    }
    // Only absent fields may fall back to a nested product or creator.
    let price = page_field(row, "PriceInRobux", "priceInRobux")
        .or_else(|| page_field(row, "Price", "price"))
        .or_else(|| page_field(product, "PriceInRobux", "priceInRobux"));
    let product_id = catalog_field(row, "ProductId", "productId");
    for (key, value) in [("PriceInRobux", price), ("ProductId", Some(product_id))] {
        if let Some(n) = value.and_then(Json::as_i64) {
            info[key] = n.into();
        }
    }
    for (key, flat, alias) in [
        ("CreatorTargetId", "CreatorTargetId", "creatorTargetId"),
        ("CreatorType", "CreatorType", "creatorType"),
        ("Name", "CreatorName", "creatorName"),
        ("HasVerifiedBadge", "CreatorHasVerifiedBadge", "creatorHasVerifiedBadge"),
    ] {
        let v = catalog_field(row, flat, alias);
        if v.is_string() || v.is_boolean() || v.is_number() {
            info["Creator"][key] = v.clone();
        }
    }
    public_info(lua, &info, kind, id)
}

pub(super) fn matches_universe(row: &Json, game: i64) -> bool {
    ["UniverseId", "universeId"].iter().all(|key| {
        row.get(*key).is_none_or(|v| v.as_i64() == Some(game))
    })
}

pub(super) fn valid_experience_row(row: &Json, kind: &str, id: i64, game: i64) -> bool {
    validate_target(row, kind, id).is_ok()
        && matches_universe(row, game)
        && (kind != "Asset" || (
            ["PlaceId", "placeId"].iter()
                .all(|key| row.get(*key).is_none_or(|v| v.as_i64() == Some(id)))
            && ["AssetTypeId", "assetTypeId"].iter()
                .all(|key| row.get(*key).is_none_or(|v| v.as_i64() == Some(9)))
        ))
}

pub(super) fn lookup(
    lua: &Lua,
    ctx: &WorldRef,
    kind: &str,
    id: i64,
) -> mlua::Result<Option<Table>> {
    if let Some(result) = metadata(lua, ctx, kind, id, |row| public_info(lua, row, kind, id)) {
        return result.map(Some);
    }
    if matches!(kind, "Asset" | "Bundle") {
        let topic = if kind == "Asset" { "items" } else { "bundles" };
        let key = id.to_string();
        if let Some(data) = ctx.borrow().snapshot["client_api"].get(topic) {
            return catalog_info(lua, &data[&key], kind, id).map(Some);
        }
        if let Some(row) = client_data::lookup(lua, topic, Some(&key), None) {
            return catalog_info(lua, &row, kind, id).map(Some);
        }
    }
    // A place is an asset, but the experience list is not an inventory
    // of all assets. Only a matching PlaceId can answer this lookup.
    if kind == "Asset" && id > 0 {
        let game = scoped_user::experience(ctx);
        let mut found = None;
        let mut matched = false;
        client_data::visit_list(lua, ctx, game, "gamePlaces", |row| {
            if row["PlaceId"].as_i64() != Some(id) && row["placeId"].as_i64() != Some(id)
                && row.as_i64() != Some(id)
            {
                return Ok(true);
            }
            matched = true;
            if !valid_experience_row(row, kind, id, game)
                || !product_name(row).and_then(Json::as_str).is_some_and(|s| !s.is_empty())
            {
                return Ok(true);
            }
            let info = public_info(lua, row, kind, id)?;
            info.raw_set("AssetTypeId", 9)?;
            info.raw_set("UniverseId", game)?;
            found = Some(info);
            Ok(false)
        })?;
        if matched {
            return found.ok_or_else(invalid).map(Some);
        }
    }
    if kind == "Product" {
        let game = scoped_user::experience(ctx);
        let mut found = None;
        if client_data::visit_list(lua, ctx, game, "developerProducts", |row| {
            if page_field(row, "ProductId", "productId").and_then(Json::as_i64) == Some(id)
                && valid_experience_row(row, kind, id, game)
                && product_name(row).and_then(Json::as_str).is_some_and(|s| !s.is_empty())
            {
                found = Some(public_info(lua, row, kind, id)?);
            }
            Ok(found.is_none())
        })? {
            return found.ok_or_else(invalid).map(Some);
        }
    }
    Ok(None)
}
