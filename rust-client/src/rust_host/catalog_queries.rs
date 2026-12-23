//! Fixed, read-only public catalog routes. Local snapshots override web
//! requests, including a deliberately empty catalog. Public responses cannot
//! prove a player's ownership, spending eligibility, or editing permissions.
use super::{appearance_queries::session, *};
use crate::rust_host::{client_data, enums, values as codec};
use crate::rust_host::services::product_info;
use mlua::{LuaSerdeExt, Result};
use serde_json::json;

fn id(args: &MultiValue, at: usize) -> Result<i64> {
    let n = integer(args, at, "catalog", "id")?;
    if !(1..=9_007_199_254_740_991).contains(&n) {
        return Err(err("Invalid catalog id"));
    }
    Ok(n)
}
fn item_type(lua: &Lua, args: &MultiValue) -> Result<(&'static str, &'static str)> {
    match enums::cast_enum_arg(lua, "AvatarItemType", args.get(1), 2)? {
        1 => Ok(("Asset", "items")),
        2 => Ok(("Bundle", "bundles")),
        _ => Err(err("Invalid item type")),
    }
}
fn has_topic(ctx: &WorldRef, key: &str) -> bool {
    ctx.borrow()
        .snapshot
        .get("client_api")
        .and_then(|v| v.get(key))
        .is_some()
}

fn field_name(key: &str) -> String {
    let mut s = key.to_string();
    if let Some(first) = s.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    s
}

// Translate the catalog's lowerCamelCase dictionaries. Do not interpret
// arbitrary response fields as engine values or object references.
fn item_view(lua: &Lua, row: &Json, kind: &str, id: i64) -> Result<Value> {
    let value = convert(lua, row, 0)?;
    if let Value::Table(item) = &value {
        item.raw_set("Id", id)?;
        item.raw_set("Name", product_info::product_name(row).and_then(Json::as_str))?;
        let (ty, lower, key, alias) = if kind == "Asset" {
            ("AssetType", "assetType", "AssetTypeId", "assetTypeId")
        } else {
            ("BundleType", "bundleType", "BundleTypeId", "bundleTypeId")
        };
        if product_info::page_field(row, ty, lower).is_none() {
            if let Some(n) = product_info::page_field(row, key, alias).and_then(Json::as_i64) {
                item.raw_set(ty, enums::catalog_name(ty, n))?;
            }
        }
    }
    Ok(value)
}

fn convert(lua: &Lua, v: &Json, depth: u8) -> Result<Value> {
    convert_into(lua, v, depth, None)
}

// Apply inline search fields to a freshly converted detail table. Explicit
// null clears a detail value, including across different key spellings.
fn convert_into(lua: &Lua, v: &Json, depth: u8, base: Option<mlua::Table>) -> Result<Value> {
    if depth > 16 {
        return Err(err("Catalog response too deeply nested"));
    }
    match v {
        Json::Array(a) => {
            let t = lua.create_table_with_capacity(a.len(), 0)?;
            for (i, row) in a.iter().enumerate() {
                t.raw_set(i + 1, convert(lua, row, depth + 1)?)?;
            }
            Ok(Value::Table(t))
        }
        Json::Object(map) => {
            let overlay = base.is_some();
            let t = match base {
                Some(table) => table,
                None => lua.create_table_with_capacity(0, map.len())?,
            };
            for (key, value) in map {
                let field = field_name(key);
                if overlay && value.is_null() {
                    t.raw_set(field, Value::Nil)?;
                    continue;
                }
                if value.is_null()
                    || matches!(
                        field.as_str(),
                        "Owned" | "IsPurchasable" | "IsEditable" | "TimedOptions"
                    )
                {
                    continue;
                }
                let enum_name = match field.as_str() {
                    "AssetType" => Some("AssetType"),
                    "BundleType" => Some("BundleType"),
                    _ => None,
                };
                if let Some(name) =
                    enum_name.and_then(|ty| enums::catalog_name(ty, value.as_i64()?))
                {
                    t.raw_set(field, name)?;
                } else if field == "BodyColors" && value.is_object() {
                    let colors = lua.create_table()?;
                    for (k, hex) in value.as_object().unwrap() {
                        if let Some(c) = avatar_color(hex) {
                            colors.raw_set(field_name(k), codec::from_json(lua, &c)?)?;
                        }
                    }
                    t.raw_set(field, colors)?;
                } else {
                    t.raw_set(field, convert(lua, value, depth + 1)?)?;
                }
            }
            Ok(Value::Table(t))
        }
        _ => lua.to_value(v),
    }
}

// Read only the typed record, never the marketplace fallback (which can
// itself consult the catalog). A supplied but unusable record is a miss,
// not permission to retry against the web.
fn product_detail(lua: &Lua, ctx: &WorldRef, kind: &str, id: i64) -> Option<Json> {
    use product_info::{field, page_field};
    product_info::metadata(lua, ctx, kind, id, |row| {
        let Some(name) = product_info::product_name(row).and_then(Json::as_str) else { return Json::Null };
        if product_info::validate_target(row, kind, id).is_err() {
            return Json::Null;
        }
        let mut out = json!({"Id":id,"ItemType":kind,"Name":name});
        let creator = field(row, "Creator", "creator");
        for (key, v) in [
            ("Description", field(row, "Description", "description")),
            ("PriceStatus", field(row, "PriceStatus", "priceStatus")),
            ("Created", field(row, "Created", "created")),
            ("CreatorName", field(creator, "Name", "name")),
            ("CreatorType", field(creator, "CreatorType", "creatorType")),
            ("CollectibleItemId", field(row, "CollectibleItemId", "collectibleItemId")),
        ] {
            if v.is_string() { out[key] = v.clone(); }
        }
        for (key, v) in [
            ("Price", field(row, "PriceInRobux", "priceInRobux")),
            ("Sales", field(row, "Sales", "sales")),
            ("ProductId", field(row, "ProductId", "productId")),
            ("CreatorTargetId", page_field(creator, "CreatorTargetId", "creatorTargetId")
                .unwrap_or_else(|| field(creator, "Id", "id"))),
        ] {
            if v.as_i64().is_some_and(|n| (0..=9_007_199_254_740_991).contains(&n)) {
                out[key] = v.clone();
            }
        }
        if let Some(flag) = field(row, "IsForSale", "isForSale").as_bool() {
            out["IsForSale"] = flag.into();
        }
        if let Some(flag) = field(creator, "HasVerifiedBadge", "hasVerifiedBadge").as_bool() {
            out["CreatorHasVerifiedBadge"] = flag.into();
        }
        if kind == "Asset" {
            if let Some(ty) = field(row, "AssetTypeId", "assetTypeId").as_i64()
                .and_then(|v| enums::catalog_name("AssetType", v))
            {
                out["AssetType"] = ty.into();
            }
        }
        out
    })
}

// Resolve only explicit list entries, never enumerate the detail topics or
// fall through to web requests. Asset and bundle numbers can overlap.
fn local_list(
    lua: &Lua,
    ctx: &WorldRef,
    rows: &Json,
    fixed: Option<&'static str>,
) -> Result<Value> {
    let rows = rows
        .as_array()
        .filter(|a| a.len() <= 10000)
        .ok_or_else(|| err("Invalid catalog list"))?;
    let out = lua.create_table_with_capacity(rows.len(), 0)?;
    let mut seen = std::collections::HashSet::new();
    append_rows(lua, ctx, rows, fixed, &out, &mut seen)?;
    Ok(Value::Table(out))
}

// Ranking fields use alternate names. An inline zero or null in either
// spelling takes precedence over all matching detail fields.
fn fill_ranking(item: &mlua::Table, source: &Json, detail: &Json) -> Result<()> {
    use product_info::page_field;
    for (key,alias,other,other_alias) in [
        ("FavoriteCount","favoriteCount","Favorites","favorites"),
        ("PurchaseCount","purchaseCount","Sales","sales"),
    ] {
        if page_field(source,key,alias).is_some() || page_field(source,other,other_alias).is_some() {
            continue;
        }
        if let Some(n) = page_field(detail,key,alias)
            .or_else(|| page_field(detail,other,other_alias))
            .and_then(Json::as_u64).filter(|n| *n < 1<<53) {
            item.raw_set(key,n)?;
        }
    }
    Ok(())
}

// Named search rows stand on their own. Supplement only public search
// fields, never copy an entire optional detail record into the result.
fn fill_search_fields(
    lua: &Lua, item: &mlua::Table, source: &Json, detail: &Json, kind: &str,
) -> Result<()> {
    use product_info::page_field;
    let present = |key, alias| page_field(source, key, alias).is_some();
    for (key,alias,other,other_alias) in [
        ("CategoryFilter","categoryFilter","Category","category"),
        ("SalesTypeFilter","salesTypeFilter","SalesType","salesType"),
    ] {
        if present(key,alias) || present(other,other_alias) { continue; }
        if let Some(v) = page_field(detail,key,alias).or_else(|| page_field(detail,other,other_alias))
            .filter(|v| v.is_string() || v.is_i64()) {
            item.raw_set(key,convert(lua,v,2)?)?;
        }
    }
    fill_ranking(item,source,detail)?;
    if !present("Created","created") && !present("CreateTime","createTime") {
        if let Some(time) = page_field(detail,"Created","created")
            .or_else(|| page_field(detail,"CreateTime","createTime"))
            .filter(|v| v.is_string() || v.is_number()) {
            item.raw_set("Created",convert(lua,time,2)?)?;
        }
    }
    if !present("Aggregates","aggregates") {
        if let Some(stats) = page_field(detail,"Aggregates","aggregates").filter(|v|v.is_object()) {
            let periods = lua.create_table()?;
            for (key,alias) in [
                ("Past12Hours","past12Hours"), ("PastDay","pastDay"),
                ("Past3Days","past3Days"), ("PastWeek","pastWeek"),
                ("PastMonth","pastMonth"), ("AllTime","allTime"),
            ] {
                if let Some(row) = page_field(stats,key,alias).filter(|v| v.is_object()) {
                    let counts = lua.create_table()?;
                    fill_ranking(&counts,&Json::Null,row)?;
                    periods.raw_set(key,counts)?;
                }
            }
            item.raw_set("Aggregates",periods)?;
        }
    }
    let (ty, alias, ty_id, id_alias) = if kind == "Bundle" {
        ("BundleType", "bundleType", "BundleTypeId", "bundleTypeId")
    } else {
        ("AssetType", "assetType", "AssetTypeId", "assetTypeId")
    };
    if !present(ty,alias) && !present(ty_id,id_alias) {
        if let Some(value) = page_field(detail,ty,alias).or_else(|| page_field(detail,ty_id,id_alias)) {
            if let Some(name) = value.as_str().or_else(|| enums::catalog_name(ty,value.as_i64()?)) {
                item.raw_set(ty,name)?;
            }
        }
    }
    for (key,alias) in [
        ("IsOffSale","isOffSale"), ("IsPremium","isPremium"),
        ("ItemRestrictions","itemRestrictions"), ("ItemStatus","itemStatus"),
        ("Categories","categories"),
    ] {
        if present(key,alias) { continue; }
        let Some(v) = page_field(detail,key,alias) else { continue };
        let valid = match key {
            "IsPremium" | "IsOffSale" => v.is_boolean(),
            "ItemRestrictions" | "ItemStatus" | "Categories" =>
                v.as_array().is_some_and(|a| a.iter().all(Json::is_string)),
            _ => false,
        };
        if valid { item.raw_set(key,convert(lua,v,2)?)?; }
    }
    Ok(())
}

// Resolve page fields before filters run. An explicit null masks an older
// detail value; a partial nested dictionary replaces only the keys it supplies.
fn search_metadata(lua: &Lua, item: &mlua::Table, source: &Json, detail: Option<&Json>) -> Result<()> {
    use product_info::{catalog_value, page_field};
    let price = catalog_value(source, "Price", "price");
    let lowest = page_field(source, "LowestPrice", "lowestPrice");
    if price.is_some() || lowest.is_some() || detail.is_some() {
        let fallback = detail.filter(|_| price.is_none() && lowest.is_none());
        for (key, value) in [
            ("Price", price.or_else(|| catalog_value(fallback?, "Price", "price"))),
            ("LowestPrice", lowest.or_else(|| page_field(fallback?, "LowestPrice", "lowestPrice"))),
        ] {
            item.raw_set(key, value.and_then(Json::as_u64).filter(|n| *n < 1<<53))?;
        }
    }
    let creator = catalog_value(source, "CreatorTargetId", "creatorTargetId");
    if creator.is_some() || detail.is_some() {
        let id = creator.or_else(|| catalog_value(detail?, "CreatorTargetId", "creatorTargetId"))
            .and_then(Json::as_i64).filter(|n| (1..1<<53).contains(n));
        item.raw_set("CreatorTargetId", id)?;
        if creator.is_some() && page_field(source, "CreatorId", "creatorId").is_none() {
            item.raw_set("CreatorId", Value::Nil)?;
        }
    }
    for (key, alias) in [
        ("CreatorName","creatorName"), ("CreatorType","creatorType"),
        ("PriceStatus","priceStatus"), ("IsForSale","isForSale"),
        ("CollectibleItemId","collectibleItemId"),
    ] {
        let Some(v) = catalog_value(source,key,alias).or_else(|| catalog_value(detail?,key,alias))
            else { continue };
        let valid = match key {
            "IsForSale" => v.is_boolean(),
            "CreatorType" => v.is_string() || v.is_i64(),
            _ => v.is_string(),
        };
        item.raw_set(key, if valid { convert(lua,v,2)? } else { Value::Nil })?;
    }
    Ok(())
}

fn append_rows(
    lua: &Lua,
    ctx: &WorldRef,
    rows: &[Json],
    fixed: Option<&'static str>,
    out: &mlua::Table,
    seen: &mut std::collections::HashSet<(&'static str, i64)>,
) -> Result<()> {
    let world = ctx.borrow();
    let api = &world.snapshot["client_api"];
    let has_fallback = fixed.is_none()
        && (api.get("productInfo").is_some() || client_data::installed(lua));
    let identity = |row: &Json| {
        row.get("Id")
            .or_else(|| row.get("id"))
            .and_then(Json::as_i64)
    };
    let kind_of = |row: &Json| match row.get("ItemType").or_else(|| row.get("itemType")) {
        Some(v) if v == "Bundle" || v == 2 => Some("Bundle"),
        Some(v) if v == "Asset" || v == 1 => Some("Asset"),
        Some(_) => Some("Invalid"),
        None if ["bundleType", "BundleType", "bundleTypeId", "BundleTypeId"]
            .iter()
            .any(|k| row.get(*k).is_some()) =>
        {
            Some("Bundle")
        }
        None => None,
    };
    for source in rows {
        let explicit = kind_of(source);
        let search = fixed.is_none();
        let asset_id = product_info::page_field(source, "AssetId", "assetId");
        let bundle_id = product_info::page_field(source, "BundleId", "bundleId");
        let kind = fixed.or(explicit).unwrap_or(if search && bundle_id.is_some() { "Bundle" } else { "Asset" });
        if search && ((kind == "Asset" && bundle_id.is_some()) || (kind == "Bundle" && asset_id.is_some())) {
            continue;
        }
        if kind == "Invalid" || explicit.is_some_and(|v| v != kind) {
            continue;
        }
        let nested = source.get("Item").or_else(|| source.get("item"));
        let nested_id = nested.and_then(|v| v.get("AssetId").or_else(|| v.get("assetId")));
        let asset_rec = fixed == Some("Asset");
        let id = source.as_i64().or_else(|| identity(source)).or_else(|| {
            asset_id.or(bundle_id)?.as_i64()
        });
        let id = if asset_rec {
            let asset = source.get("AssetId").or_else(|| source.get("assetId"));
            let id = id.or_else(|| asset.or(nested_id).and_then(Json::as_i64));
            if asset.is_some_and(|v| v.as_i64() != id)
                || (nested.is_some() && nested_id.and_then(Json::as_i64) != id)
                || id.is_none()
            {
                continue;
            }
            id
        } else {
            id
        };
        let Some(id) = id else {
            continue;
        };
        if !(1..=9_007_199_254_740_991).contains(&id)
            || seen.contains(&(kind, id))
            || !product_info::catalog_fields_match(source, kind, id)
            || (asset_rec && nested.is_some_and(|v| !product_info::catalog_fields_match(v, kind, id)))
        {
            continue;
        }
        let inline_name = product_info::product_name(source);
        let reference = source.is_number() || (search && inline_name.is_none())
            || (!search && source.as_object().is_some_and(|m| {
                m.keys()
                    .all(|k| matches!(k.as_str(), "id" | "Id" | "ItemType" | "itemType"
                        | "AssetId" | "assetId" | "BundleId" | "bundleId"))
            }));
        let host;
        let mut row = source;
        let mut supplement = None;
        let topic = if kind == "Bundle" { "bundles" } else { "items" };
        if reference || (search && inline_name.is_some_and(Json::is_string)
            && (has_fallback || api.get(topic).is_some()))
        {
            let key = id.to_string();
            let detail = if let Some(records) = api.get(topic) {
                records.get(&key)
            } else {
                host = client_data::lookup(lua, topic, Some(&key), None)
                    .or_else(|| product_detail(lua, ctx, kind, id));
                host.as_ref()
            };
            if let Some(detail) = detail {
                if product_info::matches_catalog_item(detail, kind, id)
                    && kind_of(detail).is_none_or(|v| v == kind) {
                    if reference { row = detail; } else { supplement = Some(detail); }
                } else if reference {
                    continue;
                }
            } else if reference && (source.is_number() || search || asset_id.is_some() || bundle_id.is_some()) {
                continue;
            }
        }
        let name = if search {
            let Some(name) = product_info::product_name(row).and_then(Json::as_str) else { continue };
            Some(name)
        } else { None };
        let Value::Table(item) = convert(lua, row, 1)? else {
            continue;
        };
        if let Some(name) = name {
            if let Some(detail) = supplement {
                fill_search_fields(lua, &item, source, detail, kind)?;
            }
            if reference && source.is_object() {
                // Clear alternate spellings before applying the page. Otherwise
                // Luau's preferred key can shadow a newer alias, even a null.
                for (a,lower_a,b,lower_b) in [
                    ("FavoriteCount","favoriteCount","Favorites","favorites"),
                    ("PurchaseCount","purchaseCount","Sales","sales"),
                    ("Created","created","CreateTime","createTime"),
                    ("AssetType","assetType","AssetTypeId","assetTypeId"),
                    ("BundleType","bundleType","BundleTypeId","bundleTypeId"),
                    ("CategoryFilter","categoryFilter","Category","category"),
                    ("SalesTypeFilter","salesTypeFilter","SalesType","salesType"),
                ] {
                    if product_info::page_field(source,a,lower_a).is_some()
                        || product_info::page_field(source,b,lower_b).is_some() {
                        item.raw_set(a,Value::Nil)?;
                        item.raw_set(b,Value::Nil)?;
                    }
                }
                convert_into(lua, source, 1, Some(item.clone()))?;
            }
            search_metadata(lua, &item, source, if reference { Some(row) } else { supplement })?;
            item.raw_set("Name", name)?;
        } else if let Some(name) = product_info::product_name(row) {
            item.raw_set("Name", name.as_str())?;
        }
        item.raw_set("Id", id)?;
        item.raw_set("ItemType", kind)?;
        if asset_rec && nested.is_none() {
            fill_recommendation(lua, &item, row, id)?;
        }
        seen.insert((kind, id));
        out.raw_push(item)?;
    }
    Ok(())
}

pub(in crate::rust_host) fn search_rows(lua: &Lua, ctx: &WorldRef) -> Result<Value> {
    let world = ctx.borrow();
    let snapshot = world.snapshot["client_api"].get("avatarCatalog");
    let host = if snapshot.is_none() {
        client_data::lookup(lua, "avatarCatalog", None, None)
    } else {
        None
    };
    match snapshot.or(host.as_ref()) {
        None | Some(Json::Null) => Ok(Value::Table(lua.create_table()?)),
        Some(rows @ Json::Array(_)) => local_list(lua, ctx, rows, None),
        Some(first @ Json::Object(_)) => {
            let mut seen = std::collections::HashSet::new();
            let out = lua.create_table()?;
            visit_catalog(lua, ctx, first, "avatarCatalogPages", |rows| {
                append_rows(lua, ctx, rows, None, &out, &mut seen)?;
                Ok(true)
            })?;
            Ok(Value::Table(out))
        }
        _ => Err(err("Invalid avatar catalog")),
    }
}

// Keep one host chunk at a time. False stops traversal before requesting
// another chunk, e.g. when a free model search has filled its result page.
pub(super) fn visit_catalog(
    lua: &Lua,
    ctx: &WorldRef,
    first: &Json,
    topic: &str,
    visit: impl FnMut(&[Json]) -> Result<bool>,
) -> Result<()> {
    visit_scoped_catalog(lua, ctx, first, topic, None, visit)
}

fn visit_scoped_catalog(
    lua: &Lua,
    ctx: &WorldRef,
    first: &Json,
    topic: &str,
    scope: Option<&str>,
    mut visit: impl FnMut(&[Json]) -> Result<bool>,
) -> Result<()> {
    let world = ctx.borrow();
    let pages = world.snapshot["client_api"].get(topic);
    let mut cursors = std::collections::HashSet::new();
    let mut remaining = 10_000;
    let mut page = first;
    let mut fetched;
    loop {
        let rows = if page.is_array() && cursors.is_empty() {
            page.as_array()
        } else {
            page.get("data").and_then(Json::as_array)
        }
        .filter(|rows| rows.len() <= remaining)
        .ok_or_else(|| err("Invalid catalog list"))?;
        remaining -= rows.len();
        if !visit(rows)? {
            break;
        }
        let cursor = match page.get("nextPageCursor") {
            None | Some(Json::Null) => break,
            Some(Json::String(key)) if key.is_empty() => break,
            Some(Json::String(key)) if key.len() <= 512 => key,
            _ => return Err(err("Invalid catalog cursor")),
        };
        if cursors.len() >= 1024 || !cursors.insert(cursor.clone()) {
            return Err(err("Invalid catalog continuation"));
        }
        page = if let Some(records) = pages {
            match scope {
                Some(key) => records.get(key).and_then(|pages| pages.get(cursor)),
                None => records.get(cursor),
            }
        } else {
            fetched = match scope {
                Some(key) => client_data::lookup(lua, topic, Some(key), Some(cursor)),
                None => client_data::lookup(lua, topic, Some(cursor), None),
            };
            fetched.as_ref()
        }
        .ok_or_else(|| err("Catalog continuation unavailable"))?;
    }
    Ok(())
}

fn recommendations_ready(
    lua: &Lua,
    ctx: &WorldRef,
    asset_type: Option<&str>,
    context: &str,
    rows: &Json,
) -> Result<Option<MultiValue>> {
    let kind = if asset_type.is_some() { "Asset" } else { "Bundle" };
    if rows.is_array() {
        return Ok(Some(values(vec![local_list(lua, ctx, rows, Some(kind))?])));
    }
    let key;
    let (topic, scope) = if let Some(name) = asset_type {
        key = format!("{name}:{context}");
        ("recommendedAssetPages", key.as_str())
    } else {
        ("recommendedBundlePages", context)
    };
    let mut seen = std::collections::HashSet::new();
    let out = lua.create_table()?;
    visit_scoped_catalog(lua, ctx, rows, topic, Some(scope), |chunk| {
        append_rows(lua, ctx, chunk, Some(kind), &out, &mut seen)?;
        Ok(true)
    })?;
    Ok(Some(values(vec![Value::Table(out)])))
}

fn check(v: &Json, n: i64) -> Result<()> {
    if v.get("id").and_then(Json::as_i64) != Some(n) {
        return Err(err("Catalog item unavailable"));
    }
    Ok(())
}

#[path = "catalog_bundles.rs"]
mod bundles;

pub(super) fn bundle(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<Start> {
    let n = id(&args, 0)?;
    Start::session_first(
        lua, ctx, move |lua, ctx| {
            let detail = if has_topic(ctx, "bundles") {
                Some(session(ctx, "bundles", n).ok_or_else(|| err("Item not available in this session"))?)
            } else {
                client_data::lookup(lua, "bundles", Some(&n.to_string()), None)
            };
            if let Some(row) = detail {
                let result = bundles::view(lua, Some(ctx), &row, n, false)?;
                return Ok(Some(values(vec![Value::Table(result)])));
            }
            Ok(None)
        },
        || Ok(Request::Get(format!("https://catalog.roblox.com/v1/bundles/{n}/details"))),
        Rc::new(move |lua, v| {
            check(v, n)?;
            let t = bundles::view(lua, None, v, n, false)?;
            Ok(values(vec![Value::Table(t)]))
        }),
    )
}

pub(super) fn recommendations(
    lua: &Lua,
    ctx: &WorldRef,
    _: &str,
    args: MultiValue,
) -> Result<Start> {
    let n = integer(&args, 0, "GetRecommendedBundlesAsync", "bundleId")?;
    if !(0..=9_007_199_254_740_991).contains(&n) {
        return Err(err("Invalid bundle id"));
    }
    Start::session_first(
        lua, ctx, move |lua, ctx| {
            let key = n.to_string();
            if let Some(data) = ctx.borrow().snapshot["client_api"].get("recommendedBundles") {
                return recommendations_ready(lua, ctx, None, &key, data.get(&key).unwrap_or(&json!([])));
            }
            if let Some(rows) = client_data::lookup(lua, "recommendedBundles", Some(&key), None) {
                return recommendations_ready(lua, ctx, None, &key, &rows);
            }
            Ok(None)
        },
        || Ok(Request::Get(format!("https://catalog.roblox.com/v1/bundles/{n}/recommendations?numItems=10"))),
        Rc::new(|lua, v| {
            let rows = v
                .get("data")
                .filter(|v| v.is_array())
                .ok_or_else(|| err("Bundle recommendations unavailable"))?;
            Ok(values(vec![convert(lua, rows, 0)?]))
        }),
    )
}

pub(super) fn item(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<Start> {
    read_item(lua, ctx, args, false)
}

fn read_item(lua: &Lua, ctx: &WorldRef, args: MultiValue, batch: bool) -> Result<Start> {
    let n = id(&args, 0)?;
    let (kind, key) = item_type(lua, &args)?;
    Start::session_first(
        lua, ctx, move |lua, ctx| {
            let world = ctx.borrow();
            let records = world.snapshot["client_api"].get(key);
            let provider;
            let row = if let Some(records) = records {
                records.get(n.to_string())
            } else {
                provider = client_data::lookup(lua, key, Some(&n.to_string()), None);
                provider.as_ref()
            };
            if records.is_some() || row.is_some() {
                let value = match row.filter(|v| product_info::matches_catalog_item(v, kind, n)) {
                    Some(v) => item_view(lua, v, kind, n)?,
                    None if batch => Value::Boolean(false),
                    None => return Err(err("Item not available in this session")),
                };
                return Ok(Some(values(vec![value])));
            }
            drop(world);
            let detail = product_detail(lua, ctx, kind, n);
            if let Some(row) = detail.as_ref().filter(|v| !v.is_null()) {
                return Ok(Some(values(vec![convert(lua, row, 0)?])));
            }
            if batch && (detail.is_some() ||
                (client_data::installed(lua) && ctx.borrow().snapshot["offline_sandbox"] == true)) {
                return Ok(Some(values(vec![Value::Boolean(false)])));
            }
            if detail.is_some() {
                return Err(err("Item not available in this session"));
            }
            Ok(None)
        },
        || Ok(Request::Get(format!("https://catalog.roblox.com/v1/catalog/items/{n}/details?itemType={kind}"))),
        Rc::new(move |lua, v| {
            check(v, n)?;
            if v["itemType"] != kind {
                return Err(err("Unexpected item type"));
            }
            Ok(values(vec![convert(lua, v, 0)?]))
        }),
    )
}

pub(super) fn batch(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<Start> {
    // Only the internal reader can issue step two. Use the same fixed
    // route, conversion, shared cache and in-flight slot as a single lookup.
    if matches!(args.get(2), Some(Value::Boolean(true))) {
        return read_item(lua, ctx, args, true);
    }
    let Some(Value::Table(ids)) = args.front() else {
        return Err(err("Expected item ids"));
    };
    let (kind, key) = item_type(lua, &args)?;
    if ids.raw_len() > 100 {
        return Err(err("Expected at most 100 ids"));
    }
    let mut selected = Vec::with_capacity(ids.raw_len());
    for i in 1..=ids.raw_len() {
        let n = ids.raw_get::<f64>(i)?;
        if !(1.0..=9_007_199_254_740_991.).contains(&n) || n.fract() != 0. {
            return Err(err("Invalid catalog id"));
        }
        selected.push(n as i64);
    }
    if let Some(records) = ctx.borrow().snapshot["client_api"].get(key) {
        let out = lua.create_table_with_capacity(selected.len(), 0)?;
        for n in selected {
            if let Some(row) = records.get(n.to_string())
                .filter(|v| product_info::matches_catalog_item(v, kind, n))
            {
                out.raw_push(item_view(lua, row, kind, n)?)?;
            }
        }
        return Ok(Start::Ready(values(vec![Value::Boolean(true), Value::Table(out)])));
    }
    let pending = lua.create_sequence_from(selected)?;
    Ok(Start::Ready(values(vec![
        Value::Boolean(false),
        Value::Table(pending),
    ])))
}

pub(super) fn outfit(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<Start> {
    let n = id(&args, 0)?;
    let finish: Finish = Rc::new(move |lua, v| {
        check(v, n)?;
        let t = convert(lua, v, 0)?;
        if let Value::Table(row) = &t {
            row.raw_set("IsEditable", false)?;
        }
        Ok(values(vec![t]))
    });
    appearance_queries::lookup(
        lua, ctx, move |lua, ctx| appearance_queries::outfit_record(lua, ctx, n),
        || appearance_queries::outfit_request(n),
        finish,
    )
}

pub(super) fn bundles_by_asset(
    lua: &Lua,
    ctx: &WorldRef,
    _: &str,
    args: MultiValue,
) -> Result<Start> {
    let n = id(&args, 0)?;
    let limit = integer(&args, 1, "GetBundlesByAssetIdAsync", "limit")?;
    if !matches!(limit, 10 | 25 | 50 | 100) {
        return Err(err("Expected a page size of 10, 25, 50 or 100"));
    }
    let cursor = match args.get(2) {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    };
    // Keep public continuations on the same source as their first page.
    let first = cursor.is_none();
    Start::session_first(
        lua, ctx, move |lua, ctx| {
            if !first { return Ok(None); }
            let snapshot = has_topic(ctx, "bundlesByAsset");
            let input = if snapshot {
                Some(session(ctx, "bundlesByAsset", n).unwrap_or_else(|| json!([])))
            } else {
                client_data::lookup(lua, "bundlesByAsset", Some(&n.to_string()), None)
            };
            if let Some(input) = input {
                let records = bundles::page(lua, ctx, &input, n)?;
                return Ok(Some(values(vec![Value::Table(records)])));
            }
            Ok(None)
        },
        || {
            let mut url =
                format!("https://catalog.roblox.com/v1/assets/{n}/bundles?limit={limit}&sortOrder=Asc");
            if let Some(s) = cursor {
                let bytes = s.as_bytes();
                if bytes.len() > 2048 {
                    return Err(err("Catalog cursor too long"));
                }
                url.push_str("&cursor=");
                url.extend(url::form_urlencoded::byte_serialize(&bytes));
            }
            Ok(Request::Get(url))
        },
        Rc::new(move |lua, v| {
            let list = v["data"]
                .as_array()
                .filter(|a| a.len() <= limit as usize)
                .ok_or_else(|| err("Invalid bundle page"))?;
            let rows = lua.create_table_with_capacity(list.len(), 0)?;
            for row in list {
                let id = row["id"].as_i64().ok_or_else(|| err("Invalid bundle"))?;
                rows.raw_push(bundles::view(lua, None, row, id, true)?)?
            }
            let cursor = match &v["nextPageCursor"] {
                Json::Null => Value::Nil,
                Json::String(s) if s.is_empty() => Value::Nil,
                Json::String(s) if s.len() <= 2048 => Value::String(lua.create_string(s)?),
                _ => return Err(err("Invalid bundle cursor")),
            };
            Ok(values(vec![Value::Table(rows), cursor]))
        }),
    )
}

pub(super) fn allies(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<Start> {
    relationships(lua, ctx, args, "allies")
}
pub(super) fn enemies(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<Start> {
    relationships(lua, ctx, args, "enemies")
}

fn relationships(lua: &Lua, ctx: &WorldRef, args: MultiValue, kind: &'static str) -> Result<Start> {
    let group = id(&args, 0)?;
    let start = integer(&args, 1, "group page", "start")?;
    if !(0..=i32::MAX as i64).contains(&start) {
        return Err(err("Invalid group page"));
    }
    let source = args.get(2).and_then(Value::as_string).map(|v| v.to_str()).transpose()?;
    let parse = move |lua: &Lua, v: &Json, source: &str, local: Option<&WorldRef>| -> Result<MultiValue> {
        let sparse = v.is_array() && source != "web" && start == 0;
        let rows = if sparse {
            v.as_array().unwrap()
        } else {
            if v["groupId"].as_i64() != Some(group)
                || !v["relationshipType"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(kind))
            {
                return Err(err("Unexpected group relationship"));
            }
            v["relatedGroups"].as_array().filter(|a| a.len() <= 50)
                .ok_or_else(|| err("Invalid groups"))?
        };
        let out = lua.create_table_with_capacity(rows.len(), 0)?;
        for row in rows {
            out.raw_push(crate::rust_host::services::social_records::related_group(
                lua, local, row, sparse,
            )?)?;
        }
        let next = match v.get("nextRowIndex") {
            None | Some(Json::Null) => Value::Nil,
            Some(n) => Value::Integer(n.as_i64()
                .filter(|&i| !rows.is_empty() && i > start && i <= i32::MAX as i64)
                .ok_or_else(|| err("Invalid group cursor"))?),
        };
        Ok(values(vec![Value::Table(out), next, Value::String(lua.create_string(source)?)]))
    };
    // Pin a cursor to its original source even if the client data changes.
    let source = source.map(|s| s.to_string());
    Start::session_first(
        lua, ctx, move |lua, ctx| {
            if source.as_deref() == Some("snapshot") || (source.is_none() && has_topic(ctx, kind)) {
                let key = group.to_string();
                let offset = start.to_string();
                let w = ctx.borrow();
                let entry = &w.snapshot["client_api"][kind][&key];
                let page = entry.get(&offset).unwrap_or(entry);
                if page.is_null() && start == 0 {
                    return Ok(Some(values(vec![Value::Table(lua.create_table()?)])));
                }
                return Ok(Some(parse(lua, page, "snapshot", Some(ctx))?));
            }
            if source.as_deref() != Some("web") {
                let key = group.to_string();
                let lookup = crate::rust_host::client_data::lookup;
                let page = lookup(lua, kind, Some(&key), Some(&start.to_string()))
                    .or_else(|| if start == 0 { lookup(lua, kind, Some(&key), None) } else { None });
                if let Some(v) = page {
                    return Ok(Some(parse(lua, &v, "host", Some(ctx))?));
                }
                if start != 0 {
                    return Err(err("Group relationship page unavailable"));
                }
            }
            Ok(None)
        },
        || Ok(Request::Get(format!(
            "https://groups.roblox.com/v1/groups/{group}/relationships/{kind}?StartRowIndex={start}&MaxRows=50"
        ))),
        Rc::new(move |lua, v| parse(lua, v, "web", None)),
    )
}

// Both flat host details and public rows expose the same nested result.
// Leave absent sale flags unset: missing pricing is not evidence of a free item.
fn fill_recommendation(lua: &Lua, result: &mlua::Table, row: &Json, id: i64) -> Result<()> {
    let field = |camel: &str, pascal: &str| product_info::catalog_field(row, pascal, camel);
    let item = lua.create_table_with_capacity(0, 4)?;
    item.raw_set("AssetId", id)?;
    item.raw_set("Name", product_info::product_name(row).and_then(Json::as_str))?;
    item.raw_set("Price", field("price", "Price").as_i64())?;
    item.raw_set("PremiumPrice", field("premiumPrice", "PremiumPrice").as_i64())?;
    let creator = lua.create_table_with_capacity(0, 3)?;
    creator.raw_set("CreatorId", field("creatorTargetId", "CreatorTargetId").as_i64())?;
    creator.raw_set("CreatorType", field("creatorType", "CreatorType").as_str())?;
    creator.raw_set("Name", field("creatorName", "CreatorName").as_str())?;
    let product = lua.create_table_with_capacity(0, 8)?;
    product.raw_set("Id", field("productId", "ProductId").as_i64())?;
    product.raw_set("PriceInRobux", field("price", "Price").as_i64())?;
    product.raw_set("OffsaleDeadline", field("offSaleDeadline", "OffSaleDeadline").as_str())?;
    if let Some(restrictions) = field("itemRestrictions", "ItemRestrictions").as_array() {
        product.raw_set("IsLimited", restrictions.iter().any(|s| s == "Limited"))?;
        product.raw_set(
            "IsLimitedUnique",
            restrictions.iter().any(|s| s == "LimitedUnique"),
        )?;
    }
    if let Some(price) = field("price", "Price").as_i64() {
        product.raw_set("IsFree", price == 0)?;
    }
    if let Some(sale) = field("isForSale", "IsForSale").as_bool() {
        product.raw_set("IsForSale", sale)?;
    }
    result.raw_set("Item", item)?;
    result.raw_set("Creator", creator)?;
    result.raw_set("Product", product)?;
    Ok(())
}

pub(super) fn asset_recommendations(
    lua: &Lua,
    ctx: &WorldRef,
    _: &str,
    args: MultiValue,
) -> Result<Start> {
    let ty = enums::cast_enum_arg(lua, "AvatarAssetType", args.front(), 1)?;
    let name = enums::catalog_name("AvatarAssetType", i64::from(ty))
        .ok_or_else(|| err("Expected an AvatarAssetType"))?;
    let n = match args.get(1) {
        None | Some(Value::Nil) => 0,
        _ => integer(&args, 1, "GetRecommendedAssetsAsync", "contextAssetId")?,
    };
    if !(0..=9_007_199_254_740_991).contains(&n) {
        return Err(err("Invalid context asset id"));
    }
    Start::session_first(
        lua, ctx, move |lua, ctx| {
            let key = n.to_string();
            // Continuations belong to the selected list, including a default
            // list selected when no exact context exists.
            if let Some(data) = ctx.borrow().snapshot["client_api"].get("recommendedAssets") {
                let items = &data[name];
                if let Some(rows) = items.get(&key) {
                    return recommendations_ready(lua, ctx, Some(name), &key, rows);
                }
                return recommendations_ready(lua, ctx, Some(name), "0", items.get("0").unwrap_or(&json!([])));
            }
            for context in [key.as_str(), "0"].into_iter().take(if n == 0 { 1 } else { 2 }) {
                if let Some(rows) = client_data::lookup(lua, "recommendedAssets", Some(name), Some(context)) {
                    return recommendations_ready(lua, ctx, Some(name), context, &rows);
                }
            }
            Ok(None)
        },
        || Ok(Request::Get(format!("https://catalog.roblox.com/v2/recommendations/assets?assetTypeId={ty}&assetId={n}&numItems=10&details=true"))),
        Rc::new(|lua, v| {
            let rows = v["data"]
                .as_array()
                .filter(|a| a.len() <= 10)
                .ok_or_else(|| err("Invalid recommended assets"))?;
            let out = lua.create_table_with_capacity(rows.len(), 0)?;
            for row in rows {
                let Some(id) = row["id"].as_i64().filter(|&v| v > 0 && row["itemType"] == "Asset") else {
                    return Err(err("Unexpected asset recommendation"));
                };
                let result = lua.create_table_with_capacity(0, 3)?;
                fill_recommendation(lua, &result, row, id)?;
                out.raw_push(result)?;
            }
            Ok(values(vec![Value::Table(out)]))
        }),
    )
}
