use super::*;

// Normalize only outfit schema keys. Arbitrary dictionary keys (e.g. names)
// must not be lowercased, and an explicit snapshot wins over a provider.
pub(super) fn record(lua: &Lua, ctx: &WorldRef, id: i64) -> Result<Option<Json>> {
    let key = id.to_string();
    let snapshot = ["outfitDetails", "outfitAvatar"]
        .iter()
        .any(|t| ctx.borrow().snapshot["client_api"].get(*t).is_some());
    let read = |topic| {
        if snapshot {
            session(ctx, topic, id)
        } else {
            crate::rust_host::client_data::lookup(lua, topic, Some(&key), None)
        }
    };
    let details = read("outfitDetails");
    let summary = details.is_some();
    let Some(mut row) = details.or_else(|| read("outfitAvatar")) else {
        return if snapshot {
            Err(err("Outfit not available in this session"))
        } else {
            Ok(None)
        };
    };
    normalize_record(&mut row, id, false)?;
    if summary && row.get("assets").is_none() {
        if let Some(mut full) = read("outfitAvatar") {
            normalize_record(&mut full, id, false)?;
            for (k, v) in full.as_object_mut().unwrap().iter_mut() {
                if row.get(k).is_none() {
                    row[k] = v.take();
                }
            }
        }
    }
    check_scales(&row)?;
    crate::rust_host::emotes::normalize_avatar(&mut row).map_err(err)?;
    Ok(Some(row))
}

fn check_scales(row: &Json) -> Result<()> {
    if let (Some(a), Some(b)) = (row.get("scale"), row.get("scales")) {
        if a != b { return Err(err("Conflicting outfit scales")); }
    }
    Ok(())
}

pub(super) fn normalize_record(row: &mut Json, id: i64, public: bool) -> Result<()> {
    let mut identified = false;
    for source in std::iter::once(&*row).chain(row.get("outfitModel")) {
        for key in ["id","Id","outfitId","OutfitId","outfit_id"] {
            if let Some(value) = source.get(key) {
                if value.as_i64() != Some(id) { return Err(err("Unexpected outfit id")); }
                identified = true;
            }
        }
    }
    if public && !identified { return Err(err("Missing outfit id")); }
    if let Some(inner) = row.get_mut("outfitModel") {
        *row = inner.take();
    }
    fn normalize(row: &mut Json, keys: &[&str]) -> Result<()> {
        let fields = row
            .as_object_mut()
            .ok_or_else(|| err("Invalid outfit record"))?;
        for &key in keys {
            let mut alias = key.to_owned();
            alias[..1].make_ascii_uppercase();
            if let Some(value) = fields.remove(&alias) {
                if fields.get(key).is_some_and(|v| v != &value) {
                    return Err(err("Conflicting outfit fields"));
                }
                fields.insert(key.to_owned(), value);
            }
        }
        Ok(())
    }
    normalize(
        row,
        &[
            "id",
            "name",
            "assets",
            "scale",
            "scales",
            "bodyColors",
            "bodyColor3s",
            "emotes",
            "equippedEmotes",
        ],
    )?;
    row["id"] = id.into();
    for key in ["scale", "scales"] {
        if let Some(scale) = row.get_mut(key) {
            normalize(
                scale,
                &["width", "height", "head", "depth", "proportion", "bodyType"],
            )?;
        }
    }
    check_scales(row)?;
    for key in ["bodyColors", "bodyColor3s"] {
        if let Some(colors) = row.get_mut(key) {
            normalize(
                colors,
                &[
                    "headColor",
                    "torsoColor",
                    "leftArmColor",
                    "rightArmColor",
                    "leftLegColor",
                    "rightLegColor",
                    "headColor3",
                    "torsoColor3",
                    "leftArmColor3",
                    "rightArmColor3",
                    "leftLegColor3",
                    "rightLegColor3",
                ],
            )?;
        }
    }
    if let Some(assets) = row.get_mut("assets") {
        for item in assets
            .as_array_mut()
            .filter(|a| a.len() <= 10000)
            .ok_or_else(|| err("Invalid outfit assets"))?
        {
            normalize(item, &["id", "name", "assetType", "meta"])?;
            if let Some(meta) = item.get_mut("meta").filter(|v| v.is_object()) {
                normalize(
                    meta,
                    &["order", "puffiness", "position", "rotation", "scale"],
                )?;
            }
            if let Some(ty) = item.get_mut("assetType") {
                if ty.is_object() {
                    normalize(ty, &["id", "name"])?;
                }
                let code = ty.as_i64().or_else(|| ty["id"].as_i64()).or_else(|| {
                    let name = ty.as_str().or_else(|| ty["name"].as_str())?;
                    crate::rust_host::enums::catalog_iter("AssetType")?
                        .find(|(n, _)| *n == name)
                        .map(|(_, v)| i64::from(v))
                });
                if let Some(code) = code {
                    let name = crate::rust_host::enums::catalog_name("AssetType", code)
                        .or_else(|| ty["name"].as_str());
                    *ty = serde_json::json!({"id":code,"name":name});
                }
            }
        }
    }
    normalize_assets(row).map_err(err)?;
    if public {
        crate::rust_host::emotes::normalize_avatar(row).map_err(err)?;
    }
    Ok(())
}
