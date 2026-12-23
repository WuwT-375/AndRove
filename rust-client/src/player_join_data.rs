//! Only public Player:GetJoinData fields. Never project the allocation
//! document, raw join data, internal context or teleport payload.
use serde_json::{Map, Value};
use std::borrow::Cow;

fn object(v: &Value) -> Option<Cow<'_, Value>> {
    match v {
        Value::Object(_) => Some(Cow::Borrowed(v)),
        Value::String(s) if s.len() <= 65536 => {
            let decoded: Value = serde_json::from_str(s).ok()?;
            decoded.is_object().then_some(Cow::Owned(decoded))
        }
        _ => None,
    }
}

fn id(v: &Value) -> bool {
    v.as_u64()
        .is_some_and(|n| (1..=9_007_199_254_740_991).contains(&n))
}

fn field<'a>(row: &'a Value, name: &str, alias: &str) -> &'a Value {
    row.get(name).unwrap_or(&row[alias])
}

pub(crate) fn project(user: u64, data: &Value, context: &Value) -> Option<Value> {
    let mut out = Map::new();
    let decoded = object(data);
    let row = decoded.as_deref().unwrap_or(&Value::Null);
    if ["UserId", "userId"]
        .iter()
        .any(|k| row.get(*k).is_some_and(|v| v.as_u64() != Some(user)))
    {
        return None;
    }
    for (name, alias) in [
        ("SourcePlaceId", "sourcePlaceId"),
        ("SourceGameId", "sourceGameId"),
        ("ReferredByPlayerId", "referredByPlayerId"),
    ] {
        let value = field(row, name, alias);
        if id(value) {
            out.insert(name.into(), value.clone());
        }
    }
    let launch = field(row, "LaunchData", "launchData");
    if launch.as_str().is_some_and(|s| s.len() <= 65536) {
        out.insert("LaunchData".into(), launch.clone());
    }
    let members = field(row, "Members", "members");
    if members
        .as_array()
        .is_some_and(|ids| ids.len() <= 1024 && ids.iter().all(id))
    {
        out.insert("Members".into(), members.clone());
    }
    if let Some(ctx) =
        object(context).or_else(|| object(field(row, "GameJoinContext", "gameJoinContext")))
    {
        let mut public = Map::new();
        for (name, alias) in [
            ("JoinSource", "joinSource"),
            ("ItemType", "itemType"),
            ("AssetType", "assetType"),
        ] {
            let v = field(&ctx, name, alias);
            if v.as_str().is_some_and(|s| s.len() <= 128) || v.as_i64().is_some() {
                public.insert(name.into(), v.clone());
            }
        }
        for (name, alias) in [("AssetId", "assetId"), ("OutfitId", "outfitId")] {
            if let Some(s) = field(&ctx, name, alias).as_str().filter(|s| s.len() <= 256) {
                public.insert(name.into(), Value::String(s.to_owned()));
            }
        }
        if public.contains_key("JoinSource") {
            out.insert("GameJoinContext".into(), Value::Object(public));
        }
    }
    (!out.is_empty()).then_some(Value::Object(out))
}
