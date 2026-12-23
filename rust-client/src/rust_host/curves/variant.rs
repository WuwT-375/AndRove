//! ValueCurve keys are editable Luau values. Their immutable payloads can be
//! shared by snapshots and by different VMs without a Lua registry reference.
use super::super::{playback, source_helpers};
use super::*;
use mlua::{AnyUserData, Result, UserData, UserDataFields};

const TAG: &str = "$value_curve_key";
const MAX_VALUE_BYTES: usize = 192 * 1024;

#[derive(Clone, Debug, PartialEq)]
struct Payload {
    wire: Json,
    name: &'static str,
    bytes: usize,
    continuous: bool,
}

impl Payload {
    fn capture(lua: &Lua, value: &Value) -> Result<Arc<Self>> {
        if matches!(
            value,
            Value::Table(_) | Value::Buffer(_) | Value::Function(_) | Value::Thread(_)
        ) {
            return Err(err("unsupported ValueCurve value"));
        }
        let wire = playback::full_cframe(values::to_json(lua, value)?);
        Self::from_wire(wire).map(Arc::new)
    }
    fn from_wire(wire: Json) -> Result<Self> {
        let (name, continuous) = match &wire {
            Json::Null => ("nil", false),
            Json::String(_) => ("string", false),
            Json::Bool(_) => ("boolean", false),
            Json::Number(_) => ("number", true),
            Json::Object(map) if map.len() == 1 => {
                let (tag, body) = map.iter().next().unwrap();
                match tag.as_str() {
                    "$vector2" => ("Vector2", true),
                    "$vector3" => ("Vector3", true),
                    "$vector2int16" => ("Vector2int16", true),
                    "$vector3int16" => ("Vector3int16", true),
                    "$udim" => ("UDim", true),
                    "$udim2" => ("UDim2", true),
                    "$number_range" => ("NumberRange", true),
                    "$rect" => ("Rect", true),
                    "$color3" => ("Color3", true),
                    "$cframe" => ("CFrame", true),
                    "$enum" if body["type"].is_string() && body["value"].is_i64() => {
                        ("EnumItem", false)
                    }
                    "$brickcolor" if body.is_u64() => ("BrickColor", false),
                    "$bytes_hex"
                        if body.as_str().is_some_and(|s| {
                            s.len() % 2 == 0 && s.bytes().all(|b| b.is_ascii_hexdigit())
                        }) =>
                    {
                        ("string", false)
                    }
                    "$number_sequence" | "$color_sequence" => {
                        let color = tag == "$color_sequence";
                        check_sequence(body, color)?;
                        (
                            if color {
                                "ColorSequence"
                            } else {
                                "NumberSequence"
                            },
                            false,
                        )
                    }
                    _ => return Err(err("unsupported ValueCurve value")),
                }
            }
            _ => return Err(err("unsupported ValueCurve value")),
        };
        if continuous && !playback::compatible(&wire, &wire) {
            return Err(err("invalid ValueCurve payload"));
        }
        let bytes = memory_cost(&wire)?;
        if bytes > MAX_VALUE_BYTES {
            return Err(err("ValueCurve key value exceeds storage limit"));
        }
        Ok(Self {
            wire,
            name,
            bytes,
            continuous,
        })
    }

    fn same_type(&self, other: &Self) -> bool {
        self.name == other.name
            && (self.name != "EnumItem"
                || self.wire["$enum"]["type"] == other.wire["$enum"]["type"])
    }
}

fn check_sequence(body: &Json, color: bool) -> Result<()> {
    let invalid = || err("invalid sequence in ValueCurve");
    let points = body
        .as_array()
        .filter(|p| (2..=1024).contains(&p.len()))
        .ok_or_else(invalid)?;
    let mut last = 0.;
    for (i, point) in points.iter().enumerate() {
        let tag = if color {
            "$color_keypoint"
        } else {
            "$number_keypoint"
        };
        let coords = point[tag]
            .as_array()
            .filter(|a| a.len() == if color { 2 } else { 3 })
            .ok_or_else(invalid)?;
        let time = coords[0].as_f64().ok_or_else(invalid)?;
        if time < last || time > 1. || (i == 0 && time != 0.) {
            return Err(invalid());
        }
        if color {
            if !coords[1]["$color3"].is_array() || !playback::compatible(&coords[1], &coords[1]) {
                return Err(invalid());
            }
        } else if !coords[1].is_number() || !coords[2].as_f64().is_some_and(|n| n >= 0.) {
            return Err(invalid());
        }
        last = time;
    }
    if last != 1. {
        return Err(invalid());
    }
    Ok(())
}

fn memory_cost(value: &Json) -> Result<usize> {
    // Limit nested values even when reading a record that did not originate
    // in this VM. Account for allocations, not just serialized text.
    fn measure(v: &Json, depth: usize) -> Result<usize> {
        if depth > 7 {
            return Err(err("invalid nested ValueCurve payload"));
        }
        Ok(std::mem::size_of::<Json>()
            + match v {
                Json::String(s) => s.len(),
                Json::Array(items) => items.iter().try_fold(0, |n, item| {
                    Ok::<_, mlua::Error>(n + measure(item, depth + 1)?)
                })?,
                Json::Object(items) => items.iter().try_fold(0, |n, (k, item)| {
                    Ok::<_, mlua::Error>(n + 64 + k.len() + measure(item, depth + 1)?)
                })?,
                _ => 0,
            })
    }
    measure(value, 0)
}

fn serialize_value<S: serde::Serializer>(
    value: &Payload,
    s: S,
) -> std::result::Result<S::Ok, S::Error> {
    value.wire.serialize(s)
}
fn deserialize_value<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Arc<Payload>, D::Error> {
    Payload::from_wire(Json::deserialize(d)?)
        .map(Arc::new)
        .map_err(serde::de::Error::custom)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Key {
    // Registration needs the original tick; script lookups use float precision.
    pub(super) time: f64,
    #[serde(
        serialize_with = "serialize_value",
        deserialize_with = "deserialize_value"
    )]
    value: Arc<Payload>,
    interpolation: i32,
    left: Option<f64>,
    right: Option<f64>,
}

fn mode(item: &AnyUserData) -> Result<i32> {
    if enums::enum_item_matches(item, "KeyInterpolationMode")? {
        let n = enums::enum_item_value(item)?;
        if (0..=2).contains(&n) {
            return Ok(n);
        }
    }
    Err(err("Enum.KeyInterpolationMode expected"))
}

impl Key {
    pub(super) fn new(lua: &Lua, args: &MultiValue) -> Result<Self> {
        if !(2..=3).contains(&args.len()) {
            return Err(err(
                "ValueCurveKey expects time, value and optional interpolation mode",
            ));
        }
        let interpolation = match args.get(2) {
            None | Some(Value::Nil) => 0,
            Some(Value::UserData(item)) => mode(item)?,
            _ => return Err(err("Enum.KeyInterpolationMode expected")),
        };
        Ok(Self {
            time: number(args.front())? as f32 as f64,
            value: Payload::capture(lua, &args[1])?,
            interpolation,
            left: None,
            right: None,
        })
    }
    pub(super) fn from_lua(value: &Value) -> Result<Self> {
        let Value::UserData(item) = value else {
            return Err(err("ValueCurveKey expected"));
        };
        let key = item
            .borrow::<Self>()
            .map_err(|_| err("ValueCurveKey expected"))?;
        Ok(key.clone())
    }
    pub(super) fn bytes(&self) -> usize {
        std::mem::size_of::<Self>() + self.value.bytes + 64
    }
    pub(super) fn matches(&self, b: &Self) -> bool {
        self.value.same_type(&b.value)
    }
    fn check(&self) -> Result<()> {
        valid_key(self.time, self.interpolation, self.left, self.right)
    }
}
impl UserData for Key {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_meta_field("__type", "ValueCurveKey");
        f.add_field_method_get("Time", |_, k| Ok(k.time as f32));
        f.add_field_method_set("Time", |_, k, t: f64| {
            let time = finite(t)? as f32;
            if time != k.time as f32 { k.time = time as f64; }
            Ok(())
        });
        f.add_field_method_get("Value", |lua, k| values::from_json(lua, &k.value.wire));
        f.add_field_method_set("Value", |lua, k, v: Value| {
            k.value = Payload::capture(lua, &v)?;
            Ok(())
        });
        f.add_field_method_get("Interpolation", |lua, k| {
            enums::enum_item(
                lua,
                "KeyInterpolationMode",
                ["Constant", "Linear", "Cubic"][k.interpolation as usize],
            )
        });
        f.add_field_method_set("Interpolation", |_, k, item: AnyUserData| {
            k.interpolation = mode(&item)?;
            if k.interpolation != 2 {
                k.right = None;
            }
            Ok(())
        });
        f.add_field_method_get("LeftTangent", |_, k| Ok(k.left));
        f.add_field_method_set("LeftTangent", |_, k, n: f64| {
            k.left = Some(finite(n)?);
            Ok(())
        });
        f.add_field_method_get("RightTangent", |_, k| Ok(k.right));
        f.add_field_method_set("RightTangent", |_, k, n: f64| {
            if k.interpolation != 2 {
                return Err(err("RightTangent requires Cubic interpolation"));
            }
            k.right = Some(finite(n)?);
            Ok(())
        });
    }
}

fn decode(lua: &Lua, raw: &Json) -> Result<Value> {
    let key: Key = serde_json::from_value(raw[TAG].clone()).map_err(mlua::Error::external)?;
    key.check()?;
    values::from_json(lua, &key.value.wire)?;
    Ok(Value::UserData(lua.create_userdata(key)?))
}
fn encode(u: &AnyUserData) -> Result<Option<Json>> {
    let Ok(k) = u.borrow::<Key>() else {
        return Ok(None);
    };
    Ok(Some(json!({(TAG):&*k})))
}

/// Version 2 stores length-prefixed typed values before a separate v1 time array.
pub(super) fn decode_binary(bytes: &[u8]) -> Option<Data> {
    use rove_client_core::{replication::decode_received_attribute, wire::Reader};
    let mut input = Reader::new(bytes);
    if input.u32().ok()? != 2 { return None; }
    let count = input.u32().ok()? as usize;
    if count > MAX_KEYS || input.remaining() < 8 + count * 19 { return None; }
    let mut records = Reader::new(input.take(input.remaining() - 8 - count * 4).ok()?);
    if input.u32().ok()? != 1 || input.u32().ok()? as usize != count { return None; }
    let mut keys = Vec::with_capacity(count);
    let mut remaining = MAX_BYTES - 128;
    for _ in 0..count {
        let interpolation = i32::from(records.u8().ok()?);
        let flags = records.u8().ok()?;
        let len = records.u32().ok()? as usize;
        if flags > 3 || len > MAX_VALUE_BYTES { return None; }
        let raw = records.take(len).ok()?;
        // Reject containers before expanding them into a JSON tree.
        if !matches!(*raw.first()?, 1..=6 | 9 | 10 | 14..=21 | 23 | 25 | 27 | 28) {
            return None;
        }
        let wire = decode_received_attribute(raw).ok()?;
        let left = finite(records.f32().ok()? as f64).ok()?;
        let right = finite(records.f32().ok()? as f64).ok()?;
        let key = Key {
            time: input.i32().ok()? as f64 / 2400.,
            value: Arc::new(Payload::from_wire(wire).ok()?),
            interpolation,
            left: (flags & 1 != 0).then_some(left),
            right: (flags & 2 != 0).then_some(right),
        };
        remaining = remaining.checked_sub(key.bytes())?;
        keys.push(key);
    }
    if records.remaining() != 0 { return None; }
    let data = Data::Variant(keys);
    data.validate("ValueCurve", false).ok()?;
    Some(data)
}

pub(super) fn validate(keys: &[Key]) -> Result<()> {
    for key in keys {
        key.check()?;
        if !key.matches(&keys[0]) {
            return Err(err("ValueCurve key types must match"));
        }
    }
    Ok(())
}

pub(super) fn value_type(keys: &[Key]) -> &'static str {
    keys.first().map_or("nil", |k| k.value.name)
}
fn type_get(lua: &Lua, ctx: &WorldRef, id: &str) -> Result<Option<Value>> {
    if class(ctx, id)? != "ValueCurve" {
        return Ok(None);
    }
    let data = data(ctx, id)?;
    let Data::Variant(keys) = data.as_ref() else {
        return Err(err("curve key data is unavailable in this snapshot"));
    };
    Ok(Some(Value::String(lua.create_string(value_type(keys))?)))
}
fn type_set(_: &Lua, ctx: &WorldRef, id: &str, _: Value) -> Result<bool> {
    if class(ctx, id)? == "ValueCurve" {
        return Err(err("ValueCurve.ValueType is read-only"));
    }
    Ok(false)
}

pub(super) fn mismatch(lua: &Lua, ctx: &WorldRef) -> Result<()> {
    source_helpers::engine_warning(
        lua,
        ctx,
        "ValueCurve: all keys must have the same value type",
    )
}

// A script time denotes the last key visible at that float, as in sampling.
// A copied key can also carry a finer source tick; never round that away.
pub(super) fn resolve_time(keys: &[Key], time: f64) -> f64 {
    let visible = time as f32;
    if time != visible as f64 { return time; }
    let end = keys.partition_point(|k| (k.time as f32) <= visible);
    keys[..end].last().filter(|k| k.time as f32 == visible).map_or(time, |k| k.time)
}

pub(super) fn sample(lua: &Lua, keys: &[Key], time: f64) -> Result<Value> {
    let time = time as f32 as f64;
    let end = keys.partition_point(|k| (k.time as f32 as f64) <= time);
    let Some(a) = keys.get(end.saturating_sub(1)) else {
        return Ok(Value::Nil);
    };
    let Some(b) = keys
        .get(end)
        .filter(|_| end > 0 && time > a.time as f32 as f64 && a.value.continuous && a.interpolation != 0)
    else {
        return values::from_json(lua, &a.value.wire);
    };
    let dt = b.time - a.time;
    let t = (time - a.time) / dt;
    let (x, y) = (&a.value.wire, &b.value.wire);
    let cubic = |x, y| hermite(x, y, a.right.unwrap_or(0.), b.left.unwrap_or(0.), dt, t);
    if let (Some(x), Some(y)) = (x.as_f64(), y.as_f64()) {
        return Ok(Value::Number(if a.interpolation == 2 {
            cubic(x, y)
        } else {
            x * (1. - t) + y * t
        }));
    }
    let alpha = if a.interpolation == 2 {
        cubic(0., 1.)
    } else {
        t
    };
    values::from_json(lua, &playback::tween_value(lua, x, y, alpha)?)
}

fn insert_value(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let current = data(ctx, id)?;
    let key = Key::new(lua, &args)?;
    insert_key(lua, ctx, id, &current, key)
}

pub(super) fn insert_key(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    current: &Data,
    mut key: Key,
) -> Result<MultiValue> {
    let Data::Variant(keys) = current else {
        return Err(err("ValueCurve key data unavailable"));
    };
    if keys.first().is_some_and(|previous| !key.matches(previous)) {
        mismatch(lua, ctx)?;
        return insertion_result(lua, false, -1);
    }
    key.time = resolve_time(keys, key.time);
    let (next, added, index) = insert_sorted(keys, key, |k| k.time, Data::Variant)?;
    commit(lua, ctx, id, next)?;
    insertion_result(lua, added, index as i64 + 1)
}

pub(super) fn install(lua: &Lua, ctx: &WorldRef) -> Result<()> {
    let t = lua.create_table_with_capacity(0, 1)?;
    t.raw_set(
        "new",
        lua.create_function(|lua, args: MultiValue| lua.create_userdata(Key::new(lua, &args)?))?,
    )?;
    t.set_readonly(true);
    lua.globals().set("ValueCurveKey", t)?;
    values::register_codec(
        lua,
        values::Codec {
            key: TAG,
            type_name: "ValueCurveKey",
            encode,
            decode,
        },
    )?;
    world::register_getter(ctx, "ValueType", type_get);
    world::register_setter(ctx, "ValueType", type_set);
    world::register_method(ctx, "ValueCurve", "InsertKeyValue", insert_value);
    Ok(())
}
