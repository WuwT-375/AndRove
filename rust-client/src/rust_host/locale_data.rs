//! Locale selection and session-local dictionary lookups for service translators.
use super::*;
use crate::rust_host::client_data;

fn cloud<T>(lua: &Lua, ctx: &WorldRef, visit: impl FnOnce(&[Json]) -> Option<T>) -> Option<T> {
    let game = crate::rust_host::scoped_user::experience(ctx);
    if game <= 0 {
        return None;
    }
    let key = game.to_string();
    let w = ctx.borrow();
    let provided;
    let value = if let Some(v) = w.snapshot["client_api"]["localizationEntries"].get(&key) {
        v
    } else {
        drop(w);
        provided = client_data::lookup(lua, "localizationEntries", Some(&key), None)?;
        &provided
    };
    let rows = value.as_array()?;
    if rows.len() > 65536 {
        return None;
    }
    visit(rows)
}

/// Resolve at lookup time: an existing translator follows reparenting.
/// Only localization tables in the ancestry participate, never siblings.
pub(super) fn ancestors(ctx: &WorldRef, root: String) -> Vec<String> {
    let w = ctx.borrow();
    let mut tables = Vec::new();
    let mut next = Some(root);
    while let Some(id) = next {
        if !w.nodes.is_live(&id) {
            break;
        }
        next = w.nodes.parent(&id).flatten();
        if w.nodes.class_name(&id) == Some("LocalizationTable") {
            tables.push(id);
        }
    }
    tables
}

pub(super) fn ordered(ctx: &WorldRef, service: &str, mut object: Option<String>) -> Vec<String> {
    let mut tables = Vec::new();
    let parent = |id: &str| ctx.borrow().nodes.parent(id).flatten();
    let table = |id: &str| {
        let w = ctx.borrow();
        w.nodes.is_live(id) && w.nodes.class_name(id) == Some("LocalizationTable")
    };
    while let Some(id) = object {
        if world::is_a(ctx, &id, "GuiBase2d") {
            let root = world::stored_property(ctx, &id, "RootLocalizationTable")
                .and_then(|v| world::ref_id(&v))
                .filter(|t| table(t));
            if let Some(root) = root {
                tables = ancestors(ctx, root);
                break;
            }
        }
        object = parent(&id);
    }
    // Iterative postorder: child translations shadow their parents.
    let mut stack = vec![(service.to_owned(), false)];
    while let Some((id, visited)) = stack.pop() {
        if visited {
            tables.push(id);
            continue;
        }
        if id != service {
            stack.push((id.clone(), true));
        }
        stack.extend(
            world::children(ctx, &id)
                .into_iter()
                .rev()
                .filter(|id| table(id))
                .map(|id| (id, false)),
        );
    }
    tables
}

pub(super) fn entries(
    lua: &Lua,
    ctx: &WorldRef,
    service: &str,
    arg: Option<&Value>,
) -> mlua::Result<Value> {
    let object = match arg {
        None | Some(Value::Nil) => None,
        Some(v) => Some(
            world::instance_id_in(v, ctx)
                .ok_or_else(|| mlua::Error::runtime("Unable to cast value to Object"))?,
        ),
    };
    let mut groups: Vec<_> = ordered(ctx, service, object)
        .iter()
        .map(|t| Json::Array(localization_entries(ctx, t)))
        .collect();
    if let Some(rows) = cloud(lua, ctx, |rows| {
        localization_contents::normalize(rows.iter().cloned()).ok()
    }) {
        groups.push(Json::Array(rows));
    }
    values::from_json(lua, &Json::Array(groups))
}

/// Core dictionaries are explicitly supplied by the host. A game table
/// with the same name or parent must not become a core dictionary.
pub(super) fn corescript_tables(lua: &Lua, ctx: &WorldRef) -> mlua::Result<Value> {
    let result = lua.create_table()?;
    let Some(Json::Array(ids)) =
        client_data::keyed_record(lua, ctx, "clientSettings", "CorescriptLocalizations")
    else {
        return Ok(Value::Table(result));
    };
    if ids.len() > 4096 {
        return Ok(Value::Table(result));
    }
    let mut seen = std::collections::HashSet::new();
    for id in ids.iter().filter_map(Json::as_str) {
        if ctx.borrow().nodes.class_name(id) == Some("LocalizationTable")
            && ctx.borrow().nodes.is_live(id)
            && seen.insert(id)
        {
            result.raw_set(seen.len(), world::instance(lua, ctx, id)?)?;
        }
    }
    Ok(Value::Table(result))
}

fn tag(value: Json) -> Option<String> {
    let s = value.as_str()?;
    if !(2..=63).contains(&s.len())
        || !s.split('-').all(|part| {
            !part.is_empty() && part.len() <= 8 && part.bytes().all(|b| b.is_ascii_alphanumeric())
        })
    {
        return None;
    }
    Some(s.to_ascii_lowercase())
}

fn setting(lua: &Lua, ctx: &WorldRef, key: &str) -> Option<String> {
    client_data::keyed_record(lua, ctx, "clientSettings", key).and_then(tag)
}

pub(super) fn player_locale(lua: &Lua, ctx: &WorldRef, player: Option<&str>) -> String {
    if let Some(id) = player {
        if let Some(locale) = world::stored_property(ctx, id, "LocaleId").and_then(tag) {
            return locale;
        }
        let uid = player_user_id(ctx, id);
        if uid > 0 {
            if let Some(locale) =
                client_data::keyed_record(lua, ctx, "playerLocales", &uid.to_string()).and_then(tag)
            {
                return locale;
            }
        }
        if local_player_id(ctx).as_deref() != Some(id) {
            return "en-us".into();
        }
    }
    let service = ctx
        .borrow()
        .nodes
        .first_live_id_of_class("LocalizationService");
    service
        .and_then(|id| world::stored_property(ctx, &id, "RobloxLocaleId"))
        .and_then(tag)
        .or_else(|| setting(lua, ctx, "RobloxLocaleId"))
        .unwrap_or_else(|| "en-us".into())
}

pub(in crate::rust_host) fn host_locale(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
) -> Option<String> {
    if world::stored_property(ctx, id, key).is_some() {
        None
    } else if key == "LocaleId" {
        Some(player_locale(lua, ctx, Some(id)))
    } else {
        Some(setting(lua, ctx, key).unwrap_or_else(|| "en-us".into()))
    }
}

pub(in crate::rust_host) fn locale_property(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    key: &str,
) -> mlua::Result<Option<Value>> {
    host_locale(lua, ctx, id, key)
        .map(|s| lua.create_string(s).map(Value::String))
        .transpose()
}

// Compare complete object names from the leaf toward the root. Keep
// inherited subtree entries as a fallback ahead of the default entry.
pub(super) fn context_rank(context: &str, path: Option<&str>) -> Option<(u8, usize)> {
    if context.is_empty() {
        return Some((0, 0));
    }
    let path = path?;
    if path == context {
        return Some((3, 0));
    }
    let matches = path
        .rsplit('.')
        .zip(context.rsplit('.'))
        .take_while(|(a, b)| a == b && !a.is_empty())
        .count();
    if matches > 0 {
        return Some((2, matches));
    }
    path.strip_prefix(context)
        .filter(|tail| tail.starts_with('.'))
        .map(|_| (1, context.len()))
}

pub(super) fn translation(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    locale: &str,
    kind: &str,
    text: &str,
    path: Option<&str>,
) -> Option<String> {
    if world::stored_property(ctx, id, "__LocalizationTable").is_some() || text.len() > 65536 {
        return None;
    }
    let key = format!("{kind}:{text}");
    let locale = tag(json!(locale))?;
    // For a single lookup, borrow the snapshot and normalize just the
    // selected record, not every language of every string in the game.
    if let Some(result) = cloud(lua, ctx, |rows| {
        let field = if kind == "key" { "Key" } else { "Source" };
        let selected = rows
            .iter()
            .rev()
            .filter(|row| {
                row.get(kind)
                    .or_else(|| row.get(field))
                    .and_then(Json::as_str)
                    == Some(text)
            })
            .filter_map(|row| {
                let context = row
                    .get("context")
                    .or_else(|| row.get("Context"))
                    .and_then(Json::as_str)
                    .unwrap_or_default();
                let rank = if kind == "key" {
                    (0, 0)
                } else {
                    context_rank(context, path)?
                };
                Some((rank, row))
            })
            .max_by_key(|(rank, _)| *rank)?
            .1;
        let row = localization_contents::normalize(std::iter::once(selected.clone()))
            .ok()?
            .pop()?;
        row["Values"][&locale]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| row["Source"].as_str().filter(|s| !s.is_empty()))
            .map(str::to_owned)
    }) {
        return Some(result);
    }
    let w = ctx.borrow();
    let host;
    let value = if let Some(rows) = w.snapshot["client_api"].get("translations") {
        rows.get(&locale)?.get(&key)?
    } else {
        drop(w);
        host = client_data::lookup(lua, "translations", Some(&locale), Some(&key))?;
        &host
    };
    let result = match value {
        Json::String(s) => s.as_str(),
        Json::Object(rows) => {
            rows.iter()
                .filter_map(|(context, v)| {
                    Some((
                        context_rank(context, path)?,
                        v.as_str().filter(|s| !s.is_empty())?,
                    ))
                })
                .max_by_key(|(rank, _)| *rank)?
                .1
        }
        _ => return None,
    };
    (!result.is_empty()).then(|| result.to_owned())
}
