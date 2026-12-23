//! Public Creator Store metadata. No asset delivery or account access. Search
//! text stays local unless a host explicitly enables public catalog search.
use super::*;
use crate::rust_host::{client_data, values as codec};
use mlua::{Result, Table};
const ROOT: &str = "https://apis.roblox.com/toolbox-service/v2";
const PAGE: usize = 50;

fn configured(ctx: &WorldRef, topic: &str) -> bool {
    let w = ctx.borrow();
    let api = &w.snapshot["client_api"];
    w.snapshot["offline_sandbox"] == true
        || api.get(topic).is_some()
        || api["publicStoreSearch"] != true
}

struct FreeEntry<'a> {
    id: Option<i64>,
    name: &'a str,
    creator: Option<&'a str>,
    version: Option<i64>,
    asset_name: Option<&'a str>,
    include_id: bool,
}

impl<'a> FreeEntry<'a> {
    fn store(item: &'a Json, expected: i64) -> Option<Self> {
        let asset = &item["asset"];
        if !available_free(asset) || asset["assetTypeId"].as_i64() != Some(expected)
            || item
                .pointer("/creatorStoreProduct/purchasePrice/quantity/significand")?
                .as_i64()
                != Some(0)
        {
            return None;
        }
        Some(Self {
            id: Some(
                asset["id"]
                    .as_i64()
                    .filter(|id| (1..=9_007_199_254_740_991).contains(id))?,
            ),
            name: asset["name"].as_str()?,
            creator: item["creator"]["name"].as_str(),
            version: asset["assetVersionId"].as_i64(),
            asset_name: None,
            include_id: false,
        })
    }

    fn table(self, lua: &Lua) -> Result<Table> {
        let t = lua.create_table()?;
        t.raw_set("Name", self.name)?;
        t.raw_set("AssetId", self.id)?;
        if self.include_id {
            t.raw_set("Id", self.id)?;
        }
        t.raw_set("AssetName", self.asset_name)?;
        t.raw_set("CreatorName", self.creator)?;
        t.raw_set("AssetVersionId", self.version)?;
        Ok(t)
    }
}

fn translate(lua: &Lua, item: &Json, expected: i64) -> Result<Option<Table>> {
    if expected != 3 {
        return FreeEntry::store(item, expected)
            .map(|entry| entry.table(lua))
            .transpose();
    }
    let asset = &item["asset"];
    let Some(id) = asset["id"]
        .as_i64()
        .filter(|id| (1..=9_007_199_254_740_991).contains(id))
    else {
        return Ok(None);
    };
    if asset["assetTypeId"].as_i64() != Some(expected) {
        return Ok(None);
    }
    let t = lua.create_table()?;
    let creator = &item["creator"];
    t.raw_set("Id", id)?;
    for (src, key) in [
        ("title", "Title"),
        ("artist", "Artist"),
        ("audioType", "AudioType"),
        ("album", "Album"),
        ("description", "Description"),
        ("createTime", "CreateTime"),
        ("updateTime", "UpdateTime"),
    ] {
        if let Some(s) = asset[src].as_str().filter(|s| !s.is_empty()) {
            t.raw_set(key, s)?
        }
    }
    if !t.contains_key("Title")? {
        t.raw_set("Title", asset["name"].as_str().filter(|s| !s.is_empty()))?;
    }
    t.raw_set(
        "Duration",
        asset["durationSeconds"].as_f64().filter(|d| *d >= 0.),
    )?;
    let tags = lua.create_table()?;
    for s in asset["tags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
        .take(64)
    {
        if !s.is_empty() {
            tags.raw_push(s)?;
        }
    }
    if tags.raw_len() == 0 {
        if let Some(s) = asset["genre"].as_str().filter(|s| !s.is_empty()) {
            tags.raw_push(s)?;
        }
    }
    if tags.raw_len() > 0 {
        t.raw_set("Tags", tags)?;
    }
    if let Some((id, kind)) = creator["groupId"]
        .as_i64()
        .map(|n| (n, 2))
        .or_else(|| creator["userId"].as_i64().map(|n| (n, 1)))
    {
        let author = lua.create_table()?;
        author.raw_set("Id", id)?;
        author.raw_set("Type", kind)?;
        author.raw_set("Name", creator["name"].as_str())?;
        author.raw_set("IsVerifiedCreator", creator["verified"].as_bool())?;
        t.raw_set("Creator", author)?;
    }
    Ok(Some(t))
}

fn store_id(v: &Json) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|id| (1..=9_007_199_254_740_991).contains(id))
}
fn asset_reference(row: &Json) -> Option<i64> {
    store_id(row).or_else(|| {
        let fields = row.as_object()?;
        if fields.len() != 1 {
            return None;
        }
        store_id(
            fields
                .get("Id")
                .or_else(|| fields.get("AssetId"))
                .or_else(|| fields.get("id"))
                .or_else(|| fields.get("assetId"))?,
        )
    })
}

// An unnamed legacy asset can lack an ID. Any supplied IDs must agree.
struct AssetIdentity(Option<i64>);

fn asset_identity(row: &Json, kind: i64, mut id: Option<i64>) -> Option<AssetIdentity> {
    if !row.is_object() || row.get("BundleId").is_some() || row.get("bundleId").is_some() {
        return None;
    }
    for field in ["Id", "id", "AssetId", "assetId", "TargetId", "targetId"]
        .into_iter()
        .filter_map(|k| row.get(k))
        .chain(row["asset"].get("id"))
    {
        let Some(n) = store_id(field) else {
            return None;
        };
        if id.is_some_and(|v| v != n) {
            return None;
        }
        id = Some(n);
    }
    if ["AssetTypeId", "assetTypeId"]
        .iter()
        .any(|k| row.get(*k).is_some_and(|v| v.as_i64() != Some(kind)))
        || ["InfoType", "infoType", "ItemType", "itemType"]
            .iter()
            .any(|k| row.get(*k).is_some_and(|v| v != "Asset"))
    {
        return None;
    }
    Some(AssetIdentity(id))
}

fn local_audio(lua: &Lua, row: &Json, expected: Option<i64>) -> Result<Option<Table>> {
    let Some(AssetIdentity(id)) = asset_identity(row, 3, expected) else {
        return Ok(None);
    };
    if row.get("asset").is_some() {
        return translate(lua, row, 3);
    }
    let result = lua.create_table()?;
    result.raw_set("Id", id)?;
    let field = |key: &str, alias: &str| row.get(key).unwrap_or(&row[alias]);
    for (k, alias) in [
        ("Title", "title"),
        ("Name", "name"),
        ("Artist", "artist"),
        ("Album", "album"),
        ("Description", "description"),
        ("CreateTime", "createTime"),
        ("UpdateTime", "updateTime"),
        ("Created", "created"),
    ] {
        if let Some(s) = field(k, alias).as_str() {
            result.raw_set(k, s)?;
        }
    }
    if !result.contains_key("Title")? {
        result.raw_set("Title", field("Name", "name").as_str().filter(|s| !s.is_empty()))?;
    }
    for (k, alias) in [
        ("Duration", "duration"),
        ("DurationInSeconds", "durationInSeconds"),
        ("TrendScore", "trendScore"),
        ("Uses", "uses"),
    ] {
        if let Some(n) = field(k, alias).as_f64().filter(|n| *n >= 0.) {
            result.raw_set(k, n)?;
        }
    }
    if !result.contains_key("Duration")? && !result.contains_key("DurationInSeconds")? {
        result.raw_set(
            "Duration",
            row["durationSeconds"].as_f64().filter(|n| *n >= 0.),
        )?;
    }
    for (k, alias) in [("AudioType", "audioType"), ("AudioSubType", "audioSubType")] {
        let value = field(k, alias);
        if value.is_string() || value.is_i64() {
            result.raw_set(k, codec::from_json(lua, value)?)?;
        }
    }
    let tags = field("Tags", "tags");
    if let Some(s) = tags.as_str() {
        result.raw_set("Tags", s)?;
    } else if let Some(tags) = tags.as_array() {
        let list = lua.create_table()?;
        for s in tags.iter().filter_map(Json::as_str).take(64) {
            list.raw_push(s)?;
        }
        result.raw_set("Tags", list)?;
    }
    if let Some(creator) = field("Creator", "creator").as_object() {
        let author = lua.create_table()?;
        for (k, alias) in [
            ("Id", "id"),
            ("Type", "type"),
            ("Name", "name"),
            ("IsVerifiedCreator", "verified"),
        ] {
            if let Some(v) = creator
                .get(k)
                .or_else(|| creator.get(alias))
                .filter(|v| v.is_string() || v.is_boolean() || v.is_i64())
            {
                author.raw_set(k, codec::from_json(lua, v)?)?;
            }
        }
        if !author.contains_key("Id")? {
            if let Some((id, kind)) = creator
                .get("groupId")
                .and_then(store_id)
                .map(|n| (n, 2))
                .or_else(|| creator.get("userId").and_then(store_id).map(|n| (n, 1)))
            {
                author.raw_set("Id", id)?;
                author.raw_set("Type", kind)?;
            }
        }
        result.raw_set("Creator", author)?;
    }
    Ok(Some(result))
}

// Borrow snapshot rows and only resolve the requested ID. A typed snapshot
// takes precedence even if its Asset map doesn't include this key.
fn asset_record<T>(
    lua: &Lua, ctx: &WorldRef, id: i64, mut read: impl FnMut(&Json) -> T,
) -> Option<T> {
    if let Some(value) = crate::rust_host::services::product_info::metadata(
        lua, ctx, "Asset", id, &mut read,
    ) {
        return Some(value);
    }
    let key = id.to_string();
    if let Some(items) = ctx.borrow().snapshot["client_api"].get("items") {
        return items.get(&key).map(read);
    }
    client_data::lookup(lua, "items", Some(&key), None).as_ref().map(read)
}

// None means no local source. A missing or invalid row in a supplied
// snapshot stays nil and cannot fall through to a provider or web request.
fn audio_record(lua: &Lua, ctx: &WorldRef, id: i64) -> Result<Option<Value>> {
    let key = id.to_string();
    let world = ctx.borrow();
    let provider;
    let row = if let Some(rows) = world.snapshot["client_api"].get("audioMetadata") {
        &rows[&key]
    } else {
        let Some(record) = client_data::lookup(lua, "audioMetadata", Some(&key), None) else {
            return asset_record(lua, ctx, id, |row| {
                // Unlike audioMetadata, general asset maps contain other types.
                if row.get("asset").is_none()
                    && row.get("AssetTypeId").unwrap_or(&row["assetTypeId"]).as_i64() != Some(3)
                {
                    return Ok(Value::Nil);
                }
                Ok(local_audio(lua, row, Some(id))?.map_or(Value::Nil, Value::Table))
            }).transpose();
        };
        provider = record;
        &provider
    };
    Ok(Some(
        local_audio(lua, row, Some(id))?.map_or(Value::Nil, Value::Table),
    ))
}

// Both tables have already passed the audio identity and public field checks.
// A supplied alias (even null) owns the whole field group for this search.
fn fill_audio_details(row: &Json, item: &Table, details: Table) -> Result<()> {
    let supplied = |keys: &[&str]| keys.iter().any(|key| row.get(*key).is_some());
    for pair in details.pairs::<String, Value>() {
        let (key, value) = pair?;
        let present = match key.as_str() {
            "Id" => true,
            "Title" | "Name" => supplied(&["Title", "title", "Name", "name"]),
            "Duration" | "DurationInSeconds" => supplied(&[
                "Duration", "duration", "DurationInSeconds", "durationInSeconds", "durationSeconds",
            ]),
            "AudioType" | "AudioSubType" => supplied(&["AudioType", "audioType", "AudioSubType", "audioSubType"]),
            "Created" | "CreateTime" => supplied(&["Created", "created", "CreateTime", "createTime"]),
            _ => {
                let mut alias = key.clone();
                alias[..1].make_ascii_lowercase();
                supplied(&[&key, &alias])
            }
        };
        if !present {
            item.raw_set(key, value)?;
        }
    }
    Ok(())
}

fn audio_list(lua: &Lua, ctx: &WorldRef, rows: &Json) -> Result<Option<MultiValue>> {
    let mut seen = std::collections::HashSet::new();
    let out = lua.create_table()?;
    catalog_queries::visit_catalog(lua, ctx, rows, "audioCatalogPages", |rows| {
        for row in rows {
            let reference = asset_reference(row);
            let item = if let Some(id) = reference {
                if seen.contains(&id) {
                    continue;
                }
                let Some(Value::Table(item)) = audio_record(lua, ctx, id)? else {
                    continue;
                };
                item
            } else {
                let Some(item) = local_audio(lua, row, None)? else {
                    continue;
                };
                if let Some(id) = item.raw_get::<Option<i64>>("Id")? {
                    if seen.contains(&id) {
                        continue;
                    }
                    if row.get("asset").is_none() {
                        if let Some(Value::Table(details)) = audio_record(lua, ctx, id)? {
                            fill_audio_details(row, &item, details)?;
                        }
                    }
                }
                item
            };
            if let Some(id) = item.raw_get::<Option<i64>>("Id")? {
                if !seen.insert(id) {
                    continue;
                }
            }
            out.raw_push(item)?;
        }
        Ok(true)
    })?;
    Ok(Some(values(vec![
        Value::Table(out),
        Value::Nil,
        Value::Boolean(true),
    ])))
}

pub(super) fn metadata(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<Start> {
    let id = integer(&args, 0, "GetAudioMetadataAsync", "id")?;
    if !(1..=9_007_199_254_740_991).contains(&id) {
        return Err(err("Invalid audio id"));
    }
    Start::session_first(
        lua, ctx, move |lua, ctx| {
            if let Some(row) = audio_record(lua, ctx, id)? {
                return Ok(Some(values(vec![row])));
            }
            Ok((ctx.borrow().snapshot["offline_sandbox"] == true)
                .then(|| values(vec![Value::Nil])))
        },
        || Ok(Request::Get(format!("{ROOT}/assets/{id}"))),
        Rc::new(move |lua, row| {
            if row["asset"]["id"].as_i64() != Some(id) {
                return Ok(values(vec![Value::Nil]));
            }
            Ok(values(vec![
                translate(lua, row, 3)?.map_or(Value::Nil, Value::Table)
            ]))
        }),
    )
}

// An explicit negative flag or nonzero price wins over any other alias.
fn available_free(row: &Json) -> bool {
    ["IsForSale", "isForSale", "IsFree", "isFree"]
        .iter()
        .all(|k| row[*k] != false)
        && [
            "IsOffSale",
            "isOffSale",
            "IsContentDeleted",
            "isContentDeleted",
        ]
        .iter()
        .all(|k| row[*k] != true)
        && ["PriceStatus", "priceStatus"]
            .iter()
            .all(|k| row[*k] != "Off Sale")
        && [
            "PriceInRobux",
            "priceInRobux",
            "Price",
            "price",
            "PriceInTickets",
            "priceInTickets",
        ]
        .iter()
        .filter_map(|k| row.get(*k))
        .all(|v| v.as_f64() == Some(0.))
}

fn free_row<'a>(
    row: &'a Json,
    expected: i64,
    reference: Option<i64>,
    legacy: bool,
    details: Option<&'a Json>,
) -> Option<FreeEntry<'a>> {
    let AssetIdentity(id) = asset_identity(row, expected, reference)?;
    if !available_free(row) {
        return None;
    }
    if row.get("asset").is_some() {
        return FreeEntry::store(row, expected);
    }
    let mut base = &Json::Null;
    let mut store = None;
    if let Some(record) = details {
        asset_identity(record, expected, id)?;
        if !available_free(record) {
            return None;
        }
        if record.get("asset").is_some() {
            store = Some(FreeEntry::store(record, expected)?);
        } else {
            base = record;
        }
    }
    let priced = ["PriceInRobux", "priceInRobux", "Price", "price"]
        .iter()
        .any(|k| row.get(*k).is_some() || base.get(*k).is_some());
    // Named snapshot entries predate typed store metadata and are already
    // curated. For all other sources require explicit type and zero price.
    let field = |name: &str, alias: &str| {
        row.get(name).or_else(|| row.get(alias))
            .or_else(|| base.get(name)).unwrap_or(&base[alias])
    };
    if !legacy && store.is_none()
        && (!priced
            || id.is_none()
            || field("AssetTypeId", "assetTypeId").as_i64() != Some(expected))
    {
        return None;
    }
    let supplied = |keys: &[&str]| keys.iter().any(|key| row.get(*key).is_some());
    let source = if supplied(&["Name", "name", "AssetName", "assetName"]) { row } else { base };
    let asset_name = source.get("AssetName").unwrap_or(&source["assetName"]).as_str();
    let name = source.get("Name").unwrap_or(&source["name"]).as_str()
        .or(asset_name)
        .or_else(|| if source.is_null() { store.as_ref().map(|s| s.name) } else { None })
        .filter(|s| !s.is_empty())?;
    let inline_creator = supplied(&["CreatorName", "creatorName", "Creator", "creator"]);
    let author = if inline_creator { row } else { base };
    let creator = author.get("Creator").unwrap_or(&author["creator"]);
    Some(FreeEntry {
        id,
        name,
        include_id: field("Id", "id").is_number() || field("Id", "id").is_string(),
        asset_name,
        creator: author.get("CreatorName").unwrap_or(&author["creatorName"])
            .as_str()
            .or_else(|| creator["Name"].as_str())
            .or_else(|| creator["name"].as_str())
            .or_else(|| store.as_ref().filter(|_| !inline_creator)?.creator),
        version: store_id(field("AssetVersionId", "assetVersionId")).or_else(|| {
            store.as_ref().filter(|_| !supplied(&["AssetVersionId", "assetVersionId"]))?.version
        }),
    })
}

fn free_list(
    lua: &Lua,
    ctx: &WorldRef,
    data: &Json,
    expected: i64,
    legacy: bool,
    term: &[u8],
    mut skip: usize,
) -> Result<Option<MultiValue>> {
    let out = lua.create_table()?;
    let mut seen = std::collections::HashSet::new();
    let topic = if expected == 10 {
        "freeModelsPages"
    } else {
        "freeDecalsPages"
    };
    catalog_queries::visit_catalog(lua, ctx, data, topic, |rows| {
        for (index, row) in rows.iter().enumerate() {
            if out.raw_len() == 21 || (data.is_array() && skip >= rows.len() - index) {
                break;
            }
            let reference = asset_reference(row);
            if reference.is_some_and(|id| seen.contains(&id)) {
                continue;
            }
            let mut append = |item: FreeEntry<'_>| -> Result<()> {
                // First valid record wins even if a duplicate has a different name.
                if item.id.is_some_and(|id| !seen.insert(id)) {
                    return Ok(());
                }
                if !term.is_empty()
                    && !item
                        .name
                        .as_bytes()
                        .windows(term.len())
                        .any(|w| w.eq_ignore_ascii_case(term))
                {
                    return Ok(());
                }
                if skip > 0 {
                    skip -= 1;
                } else {
                    out.raw_push(item.table(lua)?)?;
                }
                Ok(())
            };
            if let Some(id) = reference {
                asset_record(lua, ctx, id, |record| {
                    free_row(record, expected, reference, false, None).map(&mut append).transpose()
                }).transpose()?;
            } else if let Some(item) = free_row(row, expected, None, legacy, None) {
                append(item)?;
            } else if row.get("asset").is_none() && available_free(row) {
                if let Some(AssetIdentity(Some(id))) = asset_identity(row, expected, None) {
                    asset_record(lua, ctx, id, |record| {
                        free_row(row, expected, Some(id), false, Some(record)).map(&mut append).transpose()
                    }).transpose()?;
                }
            }
        }
        Ok(out.raw_len() < 21)
    })?;
    Ok(Some(values(vec![
        Value::Table(out),
        Value::Nil,
        Value::Boolean(true),
    ])))
}

fn search(
    lua: &Lua,
    ctx: &WorldRef,
    args: MultiValue,
    topic: &'static str,
    kind: &str,
    expected: i64,
) -> Result<Start> {
    let Some(Value::String(query)) = args.front() else {
        return Err(err("Search text required"));
    };
    if query.as_bytes().len() > 256 {
        return Err(err("Search text too long"));
    }
    let skip = match args.get(2) {
        Some(Value::Integer(n)) => *n as usize,
        Some(Value::Number(n)) => *n as usize,
        _ => 0,
    };
    let term = query.as_bytes().to_vec();
    let first = !matches!(args.get(1), Some(Value::String(_)));
    Start::session_first(
        lua, ctx, move |lua, ctx| {
            // Never append a fresh local list to an existing public page,
            // or continue a public search after the host disables it.
            if !first {
                return if configured(ctx, topic) {
                    Err(err("Public search continuation unavailable"))
                } else {
                    Ok(None)
                };
            }
            let world = ctx.borrow();
            let snapshot = world.snapshot["client_api"].get(topic);
            let provider;
            let data = match snapshot {
                Some(data) => Some(data),
                None => {
                    provider = client_data::lookup(lua, topic, None, None);
                    provider.as_ref()
                }
            };
            if let Some(rows) = data.filter(|r| r.is_array() || r.is_object()) {
                if expected == 3 {
                    return audio_list(lua, ctx, rows);
                }
                return free_list(lua, ctx, rows, expected, snapshot.is_some() && rows.is_array(), &term, skip);
            }
            if data.is_some() || configured(ctx, topic) {
                return Ok(Some(values(vec![
                    Value::Table(lua.create_table()?), Value::Nil, Value::Boolean(true),
                ])));
            }
            Ok(None)
        },
        || {
            let mut url =
                url::Url::parse(&format!("{ROOT}/assets:search")).map_err(mlua::Error::external)?;
            {
                let mut fields = url.query_pairs_mut();
                fields
                    .append_pair("searchCategoryType", kind)
                    .append_pair("query", &query.to_str()?)
                    .append_pair("maxPageSize", &PAGE.to_string());
                if let Some(Value::String(token)) = args.get(1) {
                    if token.as_bytes().len() > 2048 {
                        return Err(err("Search cursor too long"));
                    }
                    fields.append_pair("pageToken", &token.to_str()?);
                }
            }
            Ok(Request::Get(url.into()))
        },
        Rc::new(move |lua, v| {
            let rows = v["creatorStoreAssets"]
                .as_array()
                .filter(|rows| rows.len() <= PAGE)
                .ok_or_else(|| err("Invalid Creator Store results"))?;
            let list = lua.create_table()?;
            for item in rows {
                if let Some(row) = translate(lua, item, expected)? {
                    list.raw_push(row)?;
                }
            }
            let next = match &v["nextPageToken"] {
                Json::Null => Value::Nil,
                Json::String(s) if s.is_empty() => Value::Nil,
                Json::String(s) if s.len() <= 2048 => Value::String(lua.create_string(s)?),
                _ => return Err(err("Invalid Creator Store cursor")),
            };
            Ok(values(vec![
                Value::Table(list),
                next,
                Value::Boolean(false),
            ]))
        }),
    )
}
pub(super) fn audio(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<Start> {
    search(lua, ctx, args, "audioCatalog", "Audio", 3)
}
pub(super) fn models(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<Start> {
    search(lua, ctx, args, "freeModels", "Model", 10)
}
pub(super) fn decals(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<Start> {
    search(lua, ctx, args, "freeDecals", "Decal", 13)
}
