//! Bundle detail and catalog page views over the same host records.
use super::*;
use mlua::Table;

fn field<'a>(row: &'a Json, key: &str, alias: &str) -> &'a Json {
    row.get(key).unwrap_or(&row[alias])
}

fn number(v: &Json) -> Option<i64> {
    v.as_i64()
        .filter(|n| (1..=9_007_199_254_740_991).contains(n))
}

fn record_id(row: &Json, kind: &str) -> Option<i64> {
    number(row).or_else(|| product_info::catalog_id(row, kind)
        .filter(|n| (1..=9_007_199_254_740_991).contains(n)))
}

fn type_name<'a>(kind: &str, v: &'a Json) -> Option<&'a str> {
    v.as_str()
        .or_else(|| enums::catalog_name(kind, v.as_i64()?))
}

fn record(lua: &Lua, ctx: &WorldRef, key: &str, id: i64) -> Option<Json> {
    if has_topic(ctx, key) {
        return session(ctx, key, id);
    }
    let kind = if key == "items" { "Asset" } else { "Bundle" };
    client_data::lookup(lua, key, Some(&id.to_string()), None)
        .or_else(|| product_detail(lua, ctx, kind, id))
}

fn member(lua: &Lua, ctx: Option<&WorldRef>, source: &Json) -> Result<Table> {
    let kind = field(source, "Type", "type")
        .as_str()
        .or_else(|| field(source, "ItemType", "itemType").as_str())
        .unwrap_or("Asset");
    let id = record_id(source, kind).ok_or_else(|| err("Invalid bundle member"))?;
    if kind == "Asset" && !product_info::catalog_fields_match(source, kind, id) {
        return Err(err("Invalid bundle member"));
    }
    let name = product_info::product_name(source);
    let asset_type = |row| product_info::page_field(row, "AssetType", "assetType")
        .or_else(|| product_info::page_field(row, "AssetTypeId", "assetTypeId"));
    let inline_type = asset_type(source);
    let shapes = product_info::page_field(source, "SupportsHeadShapes", "supportsHeadShapes");
    let needs_detail = name.is_none() || inline_type.is_none()
        || (shapes.is_none() && inline_type.and_then(|v| type_name("AssetType", v)) == Some("DynamicHead"));
    let detail = if kind == "Asset" && needs_detail {
        ctx.and_then(|ctx| record(lua, ctx, "items", id))
            .filter(|row| product_info::matches_catalog_item(row, "Asset", id))
    } else {
        None
    };
    let out = lua.create_table()?;
    out.raw_set("Id", id)?;
    out.raw_set("Type", kind)?;
    out.raw_set("Name", name.or_else(|| detail.as_ref().and_then(product_info::product_name))
        .and_then(Json::as_str))?;
    if kind == "Asset" {
        let ty = inline_type.or_else(|| detail.as_ref().and_then(asset_type))
            .and_then(|v| type_name("AssetType", v));
        out.raw_set("AssetType", ty)?;
        if ty == Some("DynamicHead") {
            let flag = shapes.or_else(|| detail.as_ref().and_then(|row|
                product_info::page_field(row, "SupportsHeadShapes", "supportsHeadShapes")));
            out.raw_set("SupportsHeadShapes", flag.and_then(Json::as_bool))?;
        }
    }
    Ok(out)
}

pub(super) fn view(
    lua: &Lua,
    ctx: Option<&WorldRef>,
    row: &Json,
    id: i64,
    summary: bool,
) -> Result<Table> {
    if !(1..=9_007_199_254_740_991).contains(&id)
        || !product_info::matches_catalog_item(row, "Bundle", id)
    {
        return Err(err("Unexpected bundle record"));
    }
    let out = lua.create_table()?;
    out.raw_set("Id", id)?;
    out.raw_set("Name", product_info::product_name(row).and_then(Json::as_str))?;
    out.raw_set(
        "Description",
        field(row, "Description", "description").as_str(),
    )?;
    out.raw_set(
        "BundleType",
        type_name("BundleType", field(row, "BundleType", "bundleType"))
            .or_else(|| type_name("BundleType", field(row, "BundleTypeId", "bundleTypeId"))),
    )?;
    let items = field(row, "Items", "items");
    let items = if items.is_null() {
        field(row, "BundledItems", "bundledItems")
    } else {
        items
    };
    if !items.is_null() {
        let members = items
            .as_array()
            .filter(|rows| rows.len() <= 10000)
            .ok_or_else(|| err("Invalid bundle contents"))?;
        let list = lua.create_table_with_capacity(members.len(), 0)?;
        for item in members {
            list.raw_push(member(lua, ctx, item)?)?;
        }
        out.raw_set(if summary { "BundledItems" } else { "Items" }, list)?;
    }
    if summary {
        out.raw_set("ItemType", "Bundle")?;
        for (key, alias) in [
            ("CreatorName", "creatorName"),
            ("CreatorTargetId", "creatorTargetId"),
            ("CreatorType", "creatorType"),
            ("CreatorHasVerifiedBadge", "creatorHasVerifiedBadge"),
            ("ProductId", "productId"),
            ("Price", "price"),
            ("PriceStatus", "priceStatus"),
            ("CollectibleItemId", "collectibleItemId"),
            ("IsRecolorable", "isRecolorable"),
        ] {
            let value = product_info::catalog_field(row, key, alias);
            if value.is_string() || value.is_number() || value.is_boolean() {
                out.raw_set(key, lua.to_value(value)?)?;
            }
        }
    }
    Ok(out)
}

pub(super) fn page(lua: &Lua, ctx: &WorldRef, input: &Json, asset: i64) -> Result<Table> {
    let out = lua.create_table()?;
    let mut seen = std::collections::HashSet::new();
    visit_scoped_catalog(lua, ctx, input, "bundlesByAssetPages", Some(&asset.to_string()), |rows| {
        for row in rows {
            let Some(id) = record_id(row, "Bundle") else { continue };
            if seen.contains(&id) {
                continue;
            }
            let detail;
            let reference = product_info::page_field(row, "BundleId", "bundleId").is_some()
                && row.as_object().is_some_and(|m| m.keys().all(|k|
                matches!(k.as_str(), "BundleId" | "bundleId" | "Id" | "id")))
                && product_info::matches_catalog_item(row, "Bundle", id);
            let row = if row.is_number() || reference {
                detail = record(lua, ctx, "bundles", id);
                let Some(v) = detail.as_ref().filter(|v| !v.is_null()) else { continue };
                v
            } else {
                row
            };
            out.raw_push(view(lua, Some(ctx), row, id, true)?)?;
            seen.insert(id);
        }
        Ok(true)
    })?;
    Ok(out)
}
