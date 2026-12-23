//! The deprecated JSON API and the modern entry API share one table.
use super::{world, Json, WorldRef};
use mlua::{Error, Result};
use serde_json::Map;
use std::collections::HashSet;

const FIELDS: &[(&str, &str)] = &[
    ("key", "Key"),
    ("source", "Source"),
    ("context", "Context"),
    ("examples", "Example"),
];

fn invalid() -> Error {
    Error::RuntimeError("Invalid LocalizationTable contents".into())
}

pub(super) fn decode(text: &[u8]) -> Result<Vec<Json>> {
    let entries: Vec<Map<String, Json>> = serde_json::from_slice(text).map_err(|_| invalid())?;
    normalize(entries.into_iter().map(Json::Object))
}

pub(super) fn normalize(entries: impl Iterator<Item = Json>) -> Result<Vec<Json>> {
    entries
        .map(|entry| {
            let Json::Object(mut raw) = entry else {
                return Err(invalid());
            };
            let mut row = Map::new();
            for &(legacy, field) in FIELDS {
                let value = raw
                    .remove(legacy)
                    .or_else(|| raw.remove(field))
                    .unwrap_or_default();
                let value = match value {
                    Json::String(value) => value,
                    Json::Null => String::new(),
                    _ => return Err(invalid()),
                };
                row.insert(field.to_owned(), Json::String(value));
            }
            let mut translations = Map::new();
            if let Some(values) = raw.remove("values").or_else(|| raw.remove("Values")) {
                let Json::Object(values) = values else {
                    return Err(invalid());
                };
                for (mut locale, value) in values {
                    if !value.is_string() {
                        return Err(invalid());
                    }
                    locale.make_ascii_lowercase();
                    translations.insert(locale, value);
                }
            }
            row.insert("Values".to_owned(), Json::Object(translations));
            Ok(Json::Object(row))
        })
        .collect()
}

pub(super) fn encode(mut entries: Vec<Json>) -> Result<Vec<u8>> {
    for entry in &mut entries {
        let row = entry.as_object_mut().ok_or_else(invalid)?;
        for &(legacy, field) in FIELDS {
            if let Some(Json::String(value)) = row.remove(field) {
                if !value.is_empty() {
                    row.insert(legacy.to_owned(), Json::String(value));
                }
            }
        }
        let translations = row
            .remove("Values")
            .unwrap_or_else(|| Json::Object(Map::new()));
        row.insert("values".to_owned(), translations);
    }
    serde_json::to_vec(&entries).map_err(Error::external)
}

pub(super) fn store(ctx: &WorldRef, id: &str, entries: Vec<Json>) -> Result<()> {
    // Validate the entire replacement before committing it. A key is
    // sufficient by itself; keyless entries use the (source, context) pair.
    let mut keyed = HashSet::new();
    let mut unkeyed = HashSet::new();
    for row in &entries {
        let key = row["Key"].as_str().unwrap_or_default();
        let source = row["Source"].as_str().unwrap_or_default();
        let context = row["Context"].as_str().unwrap_or_default();
        if key.is_empty() && source.is_empty() {
            return Err(Error::RuntimeError(
                "Localization entry needs a key or source".into(),
            ));
        }
        let unique = if key.is_empty() {
            unkeyed.insert((source, context))
        } else {
            keyed.insert(key)
        };
        if !unique {
            return Err(Error::RuntimeError(
                "Duplicate LocalizationTable entry".into(),
            ));
        }
    }
    world::set_engine_property(ctx, id, "__LocalizationEntries", Json::Array(entries), None)?;
    Ok(())
}
