//! Editable curves are compact local data; sampling never rebuilds a JSON tree.
use super::{
    cframe::{self, CFrameValue},
    enums,
    sequences::{FloatCurveKey, RotationCurveKey},
    values,
    world::{self, WorldRef},
};
use mlua::{Lua, MultiValue, Value};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as Json};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Arc};

#[path = "curves_tests.rs"]
#[cfg(test)]
mod tests;

mod composite;
mod variant;

const MAX_KEYS: usize = 16_384;
const MAX_BYTES: usize = 8 * 1024 * 1024;
const JOURNAL_BYTES: usize = 1024 * 1024;
fn err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(message.into())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct RotationKey {
    time: f64,
    rotation: [f64; 9],
    interpolation: i32,
    left: Option<f64>,
    right: Option<f64>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Marker {
    // Keep decoded 2400 Hz ticks aligned with motion keys internally.
    // Luau still reads and replaces markers at float precision.
    time: f64,
    value: Box<str>,
}

fn validate_marker(value: &str) -> mlua::Result<()> {
    if value.chars().take(65).count() > 64 || value.chars().any(char::is_control) {
        return Err(err("marker must contain at most 64 printable characters"));
    }
    Ok(())
}

fn stores_keys(class: &str) -> bool {
    matches!(
        class,
        "FloatCurve" | "RotationCurve" | "MarkerCurve" | "ValueCurve"
    )
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "keys")]
enum Data {
    Unknown,
    Float(Vec<FloatCurveKey>),
    Rotation(Vec<RotationKey>),
    Marker(Vec<Marker>),
    Variant(Vec<variant::Key>),
}
impl Data {
    fn len(&self) -> mlua::Result<usize> {
        match self {
            Self::Float(keys) => Ok(keys.len()),
            Self::Rotation(keys) => Ok(keys.len()),
            Self::Marker(keys) => Ok(keys.len()),
            Self::Variant(keys) => Ok(keys.len()),
            Self::Unknown => Err(err("curve key data is unavailable in this snapshot")),
        }
    }
    fn time(&self, index: usize) -> f64 {
        match self {
            Self::Float(keys) => keys[index].time,
            Self::Rotation(keys) => keys[index].time,
            Self::Marker(keys) => keys[index].time,
            Self::Variant(keys) => keys[index].time,
            Self::Unknown => unreachable!(),
        }
    }
    fn bytes(&self) -> usize {
        (match self {
            Self::Float(keys) => keys.len() * std::mem::size_of::<FloatCurveKey>(),
            Self::Variant(keys) => keys.iter().map(variant::Key::bytes).sum(),
            Self::Rotation(keys) => keys.len() * std::mem::size_of::<RotationKey>(),
            Self::Marker(keys) => {
                keys.len() * std::mem::size_of::<Marker>()
                    + keys.iter().map(|key| key.value.len()).sum::<usize>()
            }
            Self::Unknown => 0,
        }) + 128
    }
    fn validate(&self, class: &str, unknown: bool) -> mlua::Result<()> {
        if unknown && matches!(self, Self::Unknown) {
            return Ok(());
        }
        let len = self.len()?;
        if len > MAX_KEYS {
            return Err(err("curve key limit exceeded"));
        }
        match self {
            Self::Float(keys) if class == "FloatCurve" => {
                for key in keys {
                    valid_key(key.time, key.interpolation, key.left, key.right)?;
                    finite(key.value)?;
                }
            }
            Self::Rotation(keys) if class == "RotationCurve" => {
                for key in keys {
                    valid_key(key.time, key.interpolation, key.left, key.right)?;
                    valid_rotation(key.rotation)?;
                }
            }
            Self::Variant(keys) if class == "ValueCurve" => variant::validate(keys)?,
            Self::Marker(keys) if class == "MarkerCurve" => {
                for key in keys {
                    finite(key.time)?;
                    validate_marker(&key.value)?;
                }
            }
            _ => return Err(err("curve data does not match the instance class")),
        };
        if (1..len).any(|i| self.time(i - 1) >= self.time(i)) {
            return Err(err("curve keys must have increasing times"));
        }
        Ok(())
    }
    fn key(&self, lua: &Lua, index: usize) -> mlua::Result<Value> {
        Ok(Value::UserData(match self {
            Self::Marker(keys) => {
                let key = &keys[index];
                let row = lua.create_table_with_capacity(0, 2)?;
                row.raw_set("Time", key.time as f32)?;
                row.raw_set("Value", key.value.as_ref())?;
                return Ok(Value::Table(row));
            }
            Self::Float(keys) => lua.create_userdata(keys[index].clone())?,
            Self::Variant(keys) => lua.create_userdata(keys[index].clone())?,
            Self::Rotation(keys) => {
                let key = &keys[index];
                lua.create_userdata(RotationCurveKey {
                    time: key.time,
                    frame: CFrameValue::new([0.; 3], key.rotation),
                    interpolation: key.interpolation,
                    left: key.left,
                    right: key.right,
                })?
            }
            Self::Unknown => return Err(err("curve key data is unavailable in this snapshot")),
        }))
    }
}
#[derive(Clone)]
struct Entry {
    data: Arc<Data>,
    received_revision: Option<u64>,
}
#[derive(Clone, Default)]
pub(crate) struct CurveState {
    entries: Arc<HashMap<String, Entry>>,
    bytes: usize,
}
impl CurveState {
    pub(crate) fn sync_from_root(&mut self, root: &Self, namespace: &str) {
        if Arc::ptr_eq(&self.entries, &root.entries) {
            return;
        }
        let mut merged = root.clone();
        for (id, entry) in self.entries.iter() {
            if id
                .strip_prefix(namespace)
                .is_some_and(|tail| tail.starts_with(':'))
                && !root.entries.contains_key(id)
            {
                merged.bytes += id.len() + entry.data.bytes();
                Arc::make_mut(&mut merged.entries).insert(id.clone(), entry.clone());
            }
        }
        *self = merged;
    }
    pub(crate) fn contains(&self, id: &str) -> bool {
        self.entries.contains_key(id)
    }

    pub(crate) fn remove_destroyed(&mut self, ids: &std::collections::HashSet<String>) {
        if self.entries.is_empty() || ids.is_empty() { return; }
        if ids.len() * 2 >= self.entries.len() && Arc::strong_count(&self.entries) > 1 {
            // Don't detach a worker's shared map for unrelated removals,
            // or copy the removed keys just to discard them immediately.
            if !self.entries.keys().any(|id| ids.contains(id)) { return; }
            let mut kept = HashMap::new();
            let mut bytes = 0;
            for (id, entry) in self.entries.iter() {
                if !ids.contains(id) {
                    bytes += id.len() + entry.data.bytes();
                    kept.insert(id.clone(), entry.clone());
                }
            }
            self.entries = Arc::new(kept);
            self.bytes = bytes;
            return;
        }
        for id in ids {
            self.remove(id);
            if self.entries.is_empty() { break; }
        }
        let Some(map) = Arc::get_mut(&mut self.entries) else { return };
        if map.is_empty() || (map.capacity() >= 32 && map.len() * 4 < map.capacity()) {
            map.shrink_to(map.len() * 2);
        }
    }

    pub(crate) fn remove(&mut self, id: &str) {
        if let Some(entry) = self.entries.get(id) {
            self.bytes -= id.len() + entry.data.bytes();
            Arc::make_mut(&mut self.entries).remove(id);
        }
    }
    fn put(&mut self, id: &str, entry: Entry) -> mlua::Result<()> {
        let old = self
            .entries
            .get(id)
            .map_or(0, |e| id.len() + e.data.bytes());
        let bytes = self.bytes - old + id.len() + entry.data.bytes();
        if bytes > MAX_BYTES {
            return Err(err("curve storage limit exceeded"));
        }
        let entries = Arc::make_mut(&mut self.entries);
        if let Some(slot) = entries.get_mut(id) {
            *slot = entry;
        } else {
            entries.insert(id.into(), entry);
        }
        self.bytes = bytes;
        Ok(())
    }
    pub(crate) fn record(&self, id: &str) -> Json {
        self.entries.get(id).map_or(Json::Null, |e| {
            serde_json::to_value(e.data.as_ref()).expect("validated curve state")
        })
    }
}
fn class(ctx: &WorldRef, id: &str) -> mlua::Result<String> {
    // Header reads only: Clone asks this of every node it copies, and a full
    // read would expand each untouched received template.
    let world = ctx.borrow();
    world
        .nodes
        .class_name(id)
        .filter(|_| world.nodes.is_live(id))
        .map(str::to_owned)
        .ok_or_else(|| err("curve instance is unavailable or destroyed"))
}
const MAX_MARKER_BYTES: usize = 16 + MAX_KEYS * (64 * 4 + 1 + 4);

fn marker_data(bytes: &[u8]) -> Option<Data> {
    let keys = animation_codec::decode_marker_keys(bytes)?;
    let result = Data::Marker(keys.into_iter().map(|(time, value)| Marker {
        time, value: value.into(),
    }).collect());
    result.validate("MarkerCurve", false).ok()?;
    Some(result)
}

const MAX_ROTATION_BYTES: usize = 16 + MAX_KEYS * 29;

fn rotation_data(bytes: &[u8]) -> Option<Data> {
    let keys = animation_codec::decode_rotation_keys(bytes)?;
    let mut result = Vec::with_capacity(keys.len());
    for k in keys {
        let left = k.mode == 2 || result.last().is_some_and(|p: &RotationKey| p.interpolation == 2);
        result.push(RotationKey {
            time: k.time,
            rotation: cframe::quat_matrix(k.quaternion),
            interpolation: k.mode.into(),
            left: left.then_some(k.left),
            right: (k.mode == 2).then_some(k.right),
        });
    }
    let data = Data::Rotation(result);
    data.validate("RotationCurve", false).ok()?;
    Some(data)
}

fn received_keys(ctx: &WorldRef, id: &str, class: &str) -> Option<Data> {
    let raw = world::get_property(ctx, id, "ValuesAndTimes").ok()?;
    if class == "ValueCurve" {
        return variant::decode_binary(&values::decode_hex(raw.get("$bytes_hex")?.as_str()?, MAX_BYTES).ok()?);
    }
    if class == "RotationCurve" {
        return rotation_data(&values::decode_hex(raw.get("$bytes_hex")?.as_str()?, MAX_ROTATION_BYTES).ok()?);
    }
    if class == "MarkerCurve" {
        return marker_data(&values::decode_hex(raw.get("$bytes_hex")?.as_str()?, MAX_MARKER_BYTES).ok()?);
    }
    let bytes = values::decode_hex(raw.get("$bytes_hex")?.as_str()?, 16 + MAX_KEYS * 18).ok()?;
    float_data(&bytes)
}

fn float_data(bytes: &[u8]) -> Option<Data> {
    let keys = animation_codec::decode_float_keys(bytes)?;
    let mut result = Vec::with_capacity(keys.len());
    for k in keys {
        let left = k.tangent_flags & 1 != 0
            || result.last().is_some_and(|prev: &FloatCurveKey| prev.interpolation == 2)
            || k.mode == 2;
        result.push(FloatCurveKey {
            time: k.time, value: k.value, interpolation: i32::from(k.mode),
            left: left.then_some(k.left), right: (k.mode == 2).then_some(k.right),
        });
    }
    let result = Data::Float(result);
    result.validate("FloatCurve", false).ok()?;
    Some(result)
}

fn data(ctx: &WorldRef, id: &str) -> mlua::Result<Arc<Data>> {
    let class = class(ctx, id)?;
    if !stores_keys(&class) {
        return Err(err(
            "FloatCurve, RotationCurve, ValueCurve or MarkerCurve expected",
        ));
    }
    let revision = world::get_property_revision(ctx, id, "ValuesAndTimes");
    let w = ctx.borrow();
    if let Some(entry) = w
        .curve_state
        .entries
        .get(id)
        .filter(|e| e.received_revision == revision)
    {
        return Ok(entry.data.clone());
    }
    let received = w.nodes.get(id).unwrap().server_owned;
    drop(w);
    if received {
        if let Some(keys) = received_keys(ctx, id, &class) {
            let data = Arc::new(keys);
            // A read is not a local edit: cache only against this revision,
            // without journaling or displacing edits when the cache is full.
            if let Ok(mut w) = ctx.try_borrow_mut() {
                let _ = w.curve_state.put(id, Entry { data: data.clone(), received_revision: revision });
            }
            return Ok(data);
        }
    }
    Ok(Arc::new(if received {
        Data::Unknown
    } else if class == "FloatCurve" {
        Data::Float(vec![])
    } else if class == "MarkerCurve" {
        Data::Marker(vec![])
    } else if class == "ValueCurve" {
        Data::Variant(vec![])
    } else {
        Data::Rotation(vec![])
    }))
}
fn finite(n: f64) -> mlua::Result<f64> {
    if n.is_finite() && n.abs() <= f32::MAX as f64 {
        Ok(n)
    } else {
        Err(err("curve numbers must be finite and fit a float"))
    }
}
fn number(value: Option<&Value>) -> mlua::Result<f64> {
    match value {
        Some(Value::Number(n)) => finite(*n),
        Some(Value::Integer(n)) => finite(*n as f64),
        _ => Err(err("curve method expects a number")),
    }
}
fn integer(value: Option<&Value>, minimum: usize) -> mlua::Result<usize> {
    let n = number(value)?;
    if n.fract() != 0. || n < minimum as f64 || n > i32::MAX as f64 {
        return Err(err("curve index/count is out of range"));
    }
    Ok(n as usize)
}
fn valid_key(time: f64, mode: i32, left: Option<f64>, right: Option<f64>) -> mlua::Result<()> {
    finite(time)?;
    for n in left.into_iter().chain(right) {
        finite(n)?;
    }
    if !(0..=2).contains(&mode) || (mode != 2 && right.is_some()) {
        return Err(err("invalid curve interpolation or tangent"));
    }
    Ok(())
}
fn valid_rotation(r: [f64; 9]) -> mlua::Result<()> {
    for v in r {
        finite(v)?;
    }
    for i in 0..3 {
        for j in 0..3 {
            let dot = (0..3).map(|k| r[k * 3 + i] * r[k * 3 + j]).sum::<f64>();
            if (dot - if i == j { 1. } else { 0. }).abs() > 2e-4 {
                return Err(err("curve rotation must be orthonormal"));
            }
        }
    }
    if r[0] * (r[4] * r[8] - r[5] * r[7]) - r[1] * (r[3] * r[8] - r[5] * r[6])
        + r[2] * (r[3] * r[7] - r[4] * r[6])
        < 0.
    {
        return Err(err("curve rotation must be right handed"));
    }
    Ok(())
}
fn digest(ctx: &WorldRef, id: &str, data: &Data) -> mlua::Result<String> {
    let mut hash = Sha256::new();
    hash.update(serde_json::to_vec(data).map_err(mlua::Error::external)?);
    hash.update(
        serde_json::to_vec(&world::get_property_revision(ctx, id, "ValuesAndTimes"))
            .map_err(mlua::Error::external)?,
    );
    Ok(format!("{:x}", hash.finalize()))
}
fn commit(lua: &Lua, ctx: &WorldRef, id: &str, next: Data) -> mlua::Result<()> {
    let old = data(ctx, id)?;
    next.validate(&class(ctx, id)?, false)?;
    if *old == next {
        return Ok(());
    }
    let old_len = old.len().ok();
    let new_len = next.len()?;
    // Root -> peers shares the immutable curve state; the journal is only
    // needed for ordered notifications. Actor -> root replays each edit and
    // must still carry the command and its conflict fingerprint.
    let mut row = json!({"kind":"curve_keys","id":id,"old_length":old_len,"length":new_len});
    let type_changed = match (&*old, &next) {
        (Data::Variant(a), Data::Variant(b)) => variant::value_type(a) != variant::value_type(b),
        (Data::Unknown, Data::Variant(_)) => true,
        _ => false,
    };
    if type_changed {
        row["type_changed"] = json!(true);
    }
    if world::uses_actor_namespace(ctx) {
        row["before"] = Json::String(digest(ctx, id, &old)?);
        row["data"] = serde_json::to_value(&next).map_err(mlua::Error::external)?;
    }
    let revision = world::get_property_revision(ctx, id, "ValuesAndTimes");
    // The byte budget includes previous pose values, not just their slots.
    world::expand_frame_poses(ctx);
    {
        let w = ctx.borrow();
        let rows = match w.effects.get("mutations") {
            None => &[][..],
            Some(Json::Array(rows)) => rows.as_slice(),
            _ => return Err(err("invalid curve mutation journal")),
        };
        if rows.len() >= 4096 {
            return Err(err("curve mutation journal row limit exceeded"));
        }
        if !crate::json_bounds::appended_within(rows, std::slice::from_ref(&row), JOURNAL_BYTES) {
            return Err(err("curve mutation journal byte limit exceeded"));
        }
    }
    world::commit_curve_state(ctx, id, |state| {
        state.put(
            id,
            Entry {
                data: Arc::new(next),
                received_revision: revision,
            },
        )
    })?;
    world::emit(ctx, "mutations", row);
    events(lua, ctx, id, old_len, Some(new_len), type_changed)
}
fn events(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    old: Option<usize>,
    new: Option<usize>,
    type_changed: bool,
) -> mlua::Result<()> {
    world::emit_property_changed(lua, ctx, id, "ValuesAndTimes")?;
    if type_changed {
        world::emit_property_changed(lua, ctx, id, "ValueType")?;
    }
    if old != new {
        world::emit_property_changed(lua, ctx, id, "Length")?;
    }
    Ok(())
}
pub(crate) fn replay(
    lua: &Lua,
    root: &WorldRef,
    actor: &WorldRef,
    row: &Json,
) -> mlua::Result<bool> {
    let id = row["id"]
        .as_str()
        .ok_or_else(|| err("curve command needs an ID"))?;
    let expected = row["before"]
        .as_str()
        .ok_or_else(|| err("curve command needs a state fingerprint"))?;
    let next: Data = serde_json::from_value(row["data"].clone()).map_err(mlua::Error::external)?;
    let root_data = data(root, id);
    if class(root, id).ok() != class(actor, id).ok()
        || root_data
            .as_ref()
            .ok()
            .is_none_or(|d| digest(root, id, d).ok().as_deref() != Some(expected))
    {
        actor.borrow_mut().curve_state.remove(id);
        return Ok(false);
    }
    commit(lua, root, id, next)?;
    Ok(true)
}
pub(crate) fn replay_events(lua: &Lua, ctx: &WorldRef, row: &Json) -> mlua::Result<()> {
    if let Some(id) = row["id"].as_str() {
        events(
            lua,
            ctx,
            id,
            row["old_length"].as_u64().map(|n| n as usize),
            row["length"].as_u64().map(|n| n as usize),
            row["type_changed"] == true,
        )?;
    }
    Ok(())
}
pub(crate) fn clone_state(
    ctx: &WorldRef,
    ids: &HashMap<String, String>,
) -> mlua::Result<CurveState> {
    let mut state = ctx.borrow().curve_state.clone();
    for (source, target) in ids {
        // A destroyed instance clones too (Roblox, checked); only live
        // curves carry key data to copy.
        let curve = {
            let world = ctx.borrow();
            world.nodes.is_live(source) && world.nodes.class_name(source).is_some_and(stores_keys)
        };
        if curve {
            state.put(
                target,
                Entry {
                    data: data(ctx, source)?,
                    received_revision: None,
                },
            )?;
        }
    }
    Ok(state)
}

pub(crate) fn cleanup_received(ctx: &WorldRef) {
    let stale = {
        let world = ctx.borrow();
        world
            .curve_state
            .entries
            .iter()
            .filter(|(id, entry)| {
                !world.nodes.get(*id).is_some_and(|node| !node.destroyed)
                    || entry.received_revision
                        != world::get_property_revision(ctx, id, "ValuesAndTimes")
            })
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>()
    };
    for id in stale {
        ctx.borrow_mut().curve_state.remove(&id);
    }
}
pub(crate) fn import_state(ctx: &WorldRef, id: &str, record: &Json) -> mlua::Result<CurveState> {
    let mut state = ctx.borrow().curve_state.clone();
    if let Some(raw) = record.get("curve_state").filter(|v| !v.is_null()) {
        let data: Data = serde_json::from_value(raw.clone()).map_err(mlua::Error::external)?;
        let class = record["class_name"].as_str().unwrap_or("");
        if !stores_keys(class) {
            return Err(err("cloned curve data requires a curve instance"));
        }
        data.validate(class, true)?;
        state.put(
            id,
            Entry {
                data: Arc::new(data),
                received_revision: None,
            },
        )?;
    }
    Ok(state)
}
fn one(v: Value) -> MultiValue {
    MultiValue::from_vec(vec![v])
}
fn args_count(args: &MultiValue, n: usize) -> mlua::Result<()> {
    if args.len() != n {
        Err(err(format!("curve method expects {n} arguments")))
    } else {
        Ok(())
    }
}
fn length(_: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<Value>> {
    let kind = class(ctx, id)?;
    if kind == "CurveAnimation" {
        let mut duration = 0_f64;
        for child in world::descendants(ctx, id) {
            if !ctx.borrow().nodes.class_name(&child).is_some_and(stores_keys) { continue; }
            let keys = data(ctx, &child)?;
            let Ok(count) = keys.len() else { return Ok(None) };
            if count > 0 { duration = duration.max(keys.time(count - 1)); }
        }
        return Ok(Some(Value::Number(duration)));
    }
    if !stores_keys(&kind) {
        return Ok(None);
    }
    Ok(Some(Value::Integer(data(ctx, id)?.len()? as i64)))
}
fn set_length(_: &Lua, ctx: &WorldRef, id: &str, _: Value) -> mlua::Result<bool> {
    let kind = class(ctx, id)?;
    if kind == "CurveAnimation" || stores_keys(&kind) {
        return Err(err("curve Length is read-only"));
    }
    Ok(false)
}
fn get_keys(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    args_count(&args, 0)?;
    let data = data(ctx, id)?;
    let table = lua.create_table_with_capacity(data.len()?, 0)?;
    for i in 0..data.len()? {
        table.raw_set(i + 1, data.key(lua, i)?)?;
    }
    Ok(one(Value::Table(table)))
}
fn key_at(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    args_count(&args, 1)?;
    let data = data(ctx, id)?;
    let index = integer(args.front(), 1)?;
    if index > data.len()? {
        return Err(err("curve key index is out of range"));
    }
    Ok(one(data.key(lua, index - 1)?))
}
fn indices(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    args_count(&args, 1)?;
    let time = number(args.front())?;
    let d = data(ctx, id)?;
    let n = d.len()?;
    let time = if let Data::Variant(keys) = &*d {
        variant::resolve_time(keys, time as f32 as f64)
    } else {
        time
    };
    let end = partition(&d, n, time, false);
    let start = partition(&d, n, time, true);
    Ok(one(Value::Table(lua.create_sequence_from([
        end.max(1).min(n),
        (start + 1).min(n),
    ])?)))
}
fn partition(d: &Data, n: usize, time: f64, strict: bool) -> usize {
    let mut lo = 0;
    let mut hi = n;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let key_time = d.time(mid);
        if key_time < time || (!strict && key_time == time) {
            lo = mid + 1
        } else {
            hi = mid
        }
    }
    lo
}
fn float_key(v: &Value) -> mlua::Result<FloatCurveKey> {
    let Value::UserData(u) = v else {
        return Err(err("FloatCurveKey expected"));
    };
    let key = u.borrow::<FloatCurveKey>()?.clone();
    valid_key(key.time, key.interpolation, key.left, key.right)?;
    finite(key.value)?;
    Ok(key)
}
fn rotation_key(v: &Value) -> mlua::Result<RotationKey> {
    let Value::UserData(u) = v else {
        return Err(err("RotationCurveKey expected"));
    };
    let key = u.borrow::<RotationCurveKey>()?;
    if !key.frame.rotation_known {
        return Err(err("curve rotation is unavailable"));
    }
    valid_key(key.time, key.interpolation, key.left, key.right)?;
    valid_rotation(key.frame.rotation)?;
    Ok(RotationKey {
        time: key.time,
        rotation: key.frame.rotation,
        interpolation: key.interpolation,
        left: key.left,
        right: key.right,
    })
}
fn insert(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let current = data(ctx, id)?;
    args_count(
        &args,
        if matches!(*current, Data::Marker(_)) {
            2
        } else {
            1
        },
    )?;
    if matches!(*current, Data::Variant(_)) {
        return variant::insert_key(lua, ctx, id, &current, variant::Key::from_lua(&args[0])?);
    }
    let (next, added, index) = match current.as_ref() {
        Data::Variant(_) => unreachable!(),
        Data::Marker(keys) => {
            let time = number(args.front())? as f32;
            let Value::String(value) = &args[1] else {
                return Err(err("marker must be a string"));
            };
            let value = value.to_str()?;
            validate_marker(&value)?;
            let at = keys.partition_point(|k| (k.time as f32) < time);
            let existing = keys.get(at).filter(|k| k.time as f32 == time);
            let marker = Marker {
                time: existing.map_or(time as f64, |k| k.time),
                value: value.as_ref().into(),
            };
            insert_sorted(keys, marker, |k| k.time, Data::Marker)?
        }
        Data::Float(keys) => {
            let key = float_key(&args[0])?;
            insert_sorted(keys, key, |k| k.time, Data::Float)?
        }
        Data::Rotation(keys) => {
            let key = rotation_key(&args[0])?;
            insert_sorted(keys, key, |k| k.time, Data::Rotation)?
        }
        Data::Unknown => return Err(err("curve key data is unavailable in this snapshot")),
    };
    commit(lua, ctx, id, next)?;
    insertion_result(lua, added, index as i64 + 1)
}
fn insertion_result(lua: &Lua, added: bool, index: i64) -> mlua::Result<MultiValue> {
    let result = lua.create_table_with_capacity(2, 0)?;
    result.raw_set(1, added)?;
    result.raw_set(2, index)?;
    Ok(one(Value::Table(result)))
}
// Committed keys are immutable and may be shared by clones and actors.
// Copy only the retained spans, with no spare capacity for future edits.
fn edited<T: Clone>(keys: &[T], start: usize, end: usize, key: Option<T>) -> Vec<T> {
    let mut out = Vec::with_capacity(keys.len() - (end - start) + usize::from(key.is_some()));
    out.extend_from_slice(&keys[..start]);
    if let Some(key) = key { out.push(key); }
    out.extend_from_slice(&keys[end..]);
    out
}
fn insert_sorted<T: Clone>(
    keys: &[T],
    key: T,
    time: impl Fn(&T) -> f64,
    wrap: impl FnOnce(Vec<T>) -> Data,
) -> mlua::Result<(Data, bool, usize)> {
    let at = keys.partition_point(|k| time(k) < time(&key));
    let added = keys.get(at).is_none_or(|k| time(k) != time(&key));
    if added && keys.len() >= MAX_KEYS {
        return Err(err("curve key limit exceeded"));
    }
    Ok((wrap(edited(keys, at, at + usize::from(!added), Some(key))), added, at))
}
fn set_keys(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    args_count(&args, 1)?;
    let Value::Table(table) = &args[0] else {
        return Err(err("curve keys must be a dense array"));
    };
    let len = table.raw_len();
    if len > MAX_KEYS {
        return Err(err("curve key limit exceeded"));
    }
    let mut count = 0;
    for pair in table.clone().pairs::<Value, Value>() {
        let (key, _) = pair?;
        let key = integer(Some(&key), 1)?;
        if key > len {
            return Err(err("curve keys must be a dense array"));
        }
        count += 1;
        if count > MAX_KEYS {
            return Err(err("curve key limit exceeded"));
        }
    }
    if count != len {
        return Err(err("curve keys must be a dense array"));
    }
    let next = match class(ctx, id)?.as_str() {
        "ValueCurve" => {
            let original = data(ctx, id)?;
            let mut keys: Vec<variant::Key> = Vec::with_capacity(len);
            let mut bytes = 0;
            for i in 1..=len {
                let key = variant::Key::from_lua(&table.raw_get::<Value>(i)?)?;
                let existing = match original.as_ref() {
                    Data::Variant(old) => old.first(),
                    _ => None,
                };
                if existing
                    .or_else(|| keys.first())
                    .is_some_and(|first| !first.matches(&key))
                {
                    variant::mismatch(lua, ctx)?;
                    return Ok(one(Value::Integer(0)));
                }
                bytes += key.bytes();
                if bytes > MAX_BYTES {
                    return Err(err("curve storage limit exceeded"));
                }
                keys.push(key);
            }
            if let Data::Variant(old) = original.as_ref() {
                for key in &mut keys {
                    key.time = variant::resolve_time(old, key.time);
                }
            }
            keys.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap());
            keys.dedup_by(|a, b| a.time == b.time);
            if keys.len() < len { keys.shrink_to_fit(); }
            Data::Variant(keys)
        }
        "FloatCurve" => {
            let mut keys = (1..=len)
                .map(|i| float_key(&table.raw_get::<Value>(i)?))
                .collect::<mlua::Result<Vec<_>>>()?;
            keys.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap());
            keys.dedup_by(|a, b| a.time == b.time);
            if keys.len() < len { keys.shrink_to_fit(); }
            Data::Float(keys)
        }
        "RotationCurve" => {
            let mut keys = (1..=len)
                .map(|i| rotation_key(&table.raw_get::<Value>(i)?))
                .collect::<mlua::Result<Vec<_>>>()?;
            keys.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap());
            keys.dedup_by(|a, b| a.time == b.time);
            if keys.len() < len { keys.shrink_to_fit(); }
            Data::Rotation(keys)
        }
        _ => return Err(err("FloatCurve, RotationCurve or ValueCurve expected")),
    };
    let len = next.len()?;
    commit(lua, ctx, id, next)?;
    Ok(one(Value::Integer(len as i64)))
}
fn remove(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    if !(1..=2).contains(&args.len()) {
        return Err(err("curve removal expects index and optional count"));
    }
    let index = integer(args.front(), 1)?;
    let count = if args.len() == 2 {
        integer(args.get(1), 0)?
    } else {
        1
    };
    let current = data(ctx, id)?;
    let len = current.len()?;
    if index > len + 1 {
        return Err(err("curve key index is out of range"));
    }
    let start = (index - 1).min(len);
    let end = start.saturating_add(count).min(len);
    if start == end {
        return Ok(one(Value::Integer(0)));
    }
    let next = match current.as_ref() {
        Data::Variant(k) => Data::Variant(edited(k, start, end, None)),
        Data::Marker(k) => Data::Marker(edited(k, start, end, None)),
        Data::Float(k) => Data::Float(edited(k, start, end, None)),
        Data::Rotation(k) => Data::Rotation(edited(k, start, end, None)),
        Data::Unknown => unreachable!(),
    };
    commit(lua, ctx, id, next)?;
    Ok(one(Value::Integer((end - start) as i64)))
}
fn hermite(a: f64, b: f64, left: f64, right: f64, dt: f64, t: f64) -> f64 {
    let t2 = t * t;
    let t3 = t2 * t;
    (2. * t3 - 3. * t2 + 1.) * a
        + (t3 - 2. * t2 + t) * dt * left
        + (-2. * t3 + 3. * t2) * b
        + (t3 - t2) * dt * right
}
fn sample_float(keys: &[FloatCurveKey], time: f64) -> Option<f64> {
    let end = keys.partition_point(|k| k.time <= time);
    let a = keys.get(end.saturating_sub(1))?;
    let Some(b) = keys.get(end).filter(|_| end > 0) else {
        return Some(a.value);
    };
    let dt = b.time - a.time;
    let t = (time - a.time) / dt;
    Some(match a.interpolation {
        0 => a.value,
        1 => a.value + (b.value - a.value) * t,
        _ => hermite(
            a.value,
            b.value,
            a.right.unwrap_or(0.),
            b.left.unwrap_or(0.),
            dt,
            t,
        ),
    })
}
fn sample(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    args_count(&args, 1)?;
    let time = number(args.front())?;
    let data = data(ctx, id)?;
    Ok(one(match data.as_ref() {
        Data::Variant(keys) => variant::sample(lua, keys, time)?,
        Data::Marker(_) => return Err(err("markers cannot be sampled")),
        Data::Float(keys) => sample_float(keys, time)
            .map(Value::Number)
            .unwrap_or(Value::Nil),
        Data::Rotation(keys) => {
            Value::UserData(super::cframe::new_userdata(
                lua,
                CFrameValue::new([0.; 3], sample_rotation(keys, time)?).to_f32(),
            )?)
        }
        Data::Unknown => return Err(err("curve key data is unavailable in this snapshot")),
    }))
}

fn sample_rotation(keys: &[RotationKey], time: f64) -> mlua::Result<[f64; 9]> {
    let end = keys.partition_point(|k| k.time <= time);
    let rotation = if let Some(a) = keys.get(end.saturating_sub(1)) {
        if let Some(b) = keys.get(end).filter(|_| end > 0) {
            let dt = b.time - a.time;
            let t = (time - a.time) / dt;
            let alpha = match a.interpolation {
                0 => 0.,
                1 => t,
                _ => hermite(0., 1., a.right.unwrap_or(0.), b.left.unwrap_or(0.), dt, t),
            };
            cframe::slerp(a.rotation, b.rotation, alpha)?
        } else {
            a.rotation
        }
    } else {
        [1., 0., 0., 0., 1., 0., 0., 0., 1.]
    };
    Ok(rotation)
}

mod animation;
pub(super) use animation::{animation_frames, CurvePreview};
fn axis_child(ctx: &WorldRef, id: &str, axis: &str) -> Option<String> {
    world::children(ctx, id).into_iter().find(|child| {
        ctx.borrow()
            .nodes
            .get(child)
            .is_some_and(|n| n.class_name == "FloatCurve" && n.name == axis && !n.destroyed)
    })
}
fn axes_class(ctx: &WorldRef, id: &str) -> mlua::Result<String> {
    let class = class(ctx, id)?;
    if !matches!(class.as_str(), "Vector3Curve" | "EulerRotationCurve") {
        return Err(err("Vector3Curve or EulerRotationCurve expected"));
    }
    Ok(class)
}
fn axis(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
    axis: &str,
) -> mlua::Result<MultiValue> {
    args_count(&args, 0)?;
    axes_class(ctx, id)?;
    Ok(one(component(lua, ctx, id, axis)?))
}
fn component(lua: &Lua, ctx: &WorldRef, id: &str, axis: &str) -> mlua::Result<Value> {
    if let Some(child) = axis_child(ctx, id, axis) {
        return world::instance(lua, ctx, &child);
    }
    world::create_animation_node(
        lua,
        ctx,
        "FloatCurve",
        axis,
        Some(id),
        serde_json::Map::new(),
        None,
    )
}
fn component_value(ctx: &WorldRef, id: &str, axis: &str, time: f64) -> mlua::Result<Option<f64>> {
    let Some(child) = axis_child(ctx, id, axis) else {
        return Ok(None);
    };
    let data = data(ctx, &child)?;
    let Data::Float(keys) = data.as_ref() else {
        return Err(err("curve key data is unavailable in this snapshot"));
    };
    Ok(sample_float(keys, time))
}
fn axis_values(ctx: &WorldRef, id: &str, time: f64) -> mlua::Result<[Option<f64>; 3]> {
    axes_class(ctx, id)?;
    let mut values = [None; 3];
    for (index, axis) in ["X", "Y", "Z"].into_iter().enumerate() {
        values[index] = component_value(ctx, id, axis, time)?;
    }
    Ok(values)
}
fn angles(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    args_count(&args, 1)?;
    let time = number(args.front())?;
    let values = axis_values(ctx, id, time)?;
    let table = lua.create_table_with_capacity(3, 0)?;
    for (i, value) in values.into_iter().enumerate() {
        table.raw_set(i + 1, value)?;
    }
    Ok(one(Value::Table(table)))
}
fn rotation(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    args_count(&args, 1)?;
    let time = number(args.front())?;
    let values = axis_values(ctx, id, time)?.map(|v| v.unwrap_or(0.));
    let order = world::get_property(ctx, id, "RotationOrder")?;
    let index = order
        .get("$enum")
        .and_then(|v| v.get("value"))
        .and_then(Json::as_u64)
        .filter(|n| *n < 6)
        .ok_or_else(|| err("EulerRotationCurve.RotationOrder is unavailable"))?
        as usize;
    Ok(one(Value::UserData(cframe::new_userdata(
        lua,
        cframe::ordered_euler(values[0], values[1], values[2], index)?,
    )?)))
}
fn set_order(lua: &Lua, ctx: &WorldRef, id: &str, value: Value) -> mlua::Result<bool> {
    if class(ctx, id)? != "EulerRotationCurve" {
        return Ok(false);
    }
    let Value::UserData(u) = &value else {
        return Err(err("Enum.RotationOrder expected"));
    };
    if !enums::enum_item_matches(u, "RotationOrder")?
        || !(0..6).contains(&enums::enum_item_value(u)?)
    {
        return Err(err("Enum.RotationOrder expected"));
    }
    world::set_property(lua, ctx, id, "RotationOrder", values::to_json(lua, &value)?)?;
    Ok(true)
}
pub(crate) fn install(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    variant::install(lua, ctx)?;
    composite::install(ctx);
    world::register_getter(ctx, "Length", length);
    world::register_setter(ctx, "Length", set_length);
    world::register_setter(ctx, "RotationOrder", set_order);
    for (name, method) in [
        ("GetMarkers", get_keys as world::Method),
        ("GetMarkerAtIndex", key_at),
        ("InsertMarkerAtTime", insert),
        ("RemoveMarkerAtIndex", remove),
    ] {
        world::register_method(ctx, "MarkerCurve", name, method);
    }
    for class in ["FloatCurve", "RotationCurve", "ValueCurve"] {
        for (name, method) in [
            ("GetKeys", get_keys as world::Method),
            ("GetKeyAtIndex", key_at),
            ("GetKeyIndicesAtTime", indices),
            ("InsertKey", insert),
            ("SetKeys", set_keys),
            ("RemoveKeyAtIndex", remove),
            ("GetValueAtTime", sample),
        ] {
            world::register_method(ctx, class, name, method);
        }
    }
    for class in ["Vector3Curve", "EulerRotationCurve"] {
        for name in ["X", "Y", "Z"] {
            world::register_method_closure(ctx, class, name, move |lua, ctx, id, args| {
                axis(lua, ctx, id, args, name)
            });
        }
    }
    world::register_method(ctx, "Vector3Curve", "GetValueAtTime", angles);
    world::register_method(ctx, "EulerRotationCurve", "GetAnglesAtTime", angles);
    world::register_method(ctx, "EulerRotationCurve", "GetRotationAtTime", rotation);
    Ok(())
}
