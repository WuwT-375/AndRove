//! Per-query search state. Stored collections contain only copied tables
//! and scalar values, never caller objects, metatables or callbacks.
use super::*;
use crate::rust_host::enums;
use mlua::{Error, UserData, UserDataFields, UserDataMethods};

// The bundled method security dump predates the 746 search API.
fn require_test(lua: &Lua, action: &str, name: &str) -> Result<()> {
    if !crate::rust_host::scheduler::has_capability(lua, "InternalTest") {
        return Err(Error::runtime(format!(
            "The current thread cannot {action} '{name}' (lacking capability InternalTest)"
        )));
    }
    Ok(())
}

pub(super) fn check_session(lua: &Lua, name: String) -> Result<()> {
    if matches!(name.as_str(), "Search" | "SearchBatch") {
        require_test(lua, "call", &name)
    } else {
        crate::rust_host::reflection::check_method_capability(lua, "FeatureMatchingSession", &name)
    }
}

#[derive(Default)]
struct Params {
    floats: [f32; 3],
    flags: [bool; 2],
    integers: [i64; 4],
    mode: i32,
    collections: [Option<Table>; 4],
}

fn number(v: &Value) -> Result<f64> {
    match v {
        Value::Integer(n) => Ok(*n as f64),
        Value::Number(n) if n.is_finite() => Ok(*n),
        _ => Err(Error::runtime("Expected a finite number")),
    }
}

fn snapshot(lua: &Lua, src: &Table, kind: usize, depth: usize, left: &mut usize) -> Result<Table> {
    if depth > 16 {
        return Err(Error::runtime("Cyclic or deeply nested feature parameters"));
    }
    let out = lua.create_table()?;
    let mut count = 0;
    let mut highest = 0;
    for entry in src.clone().pairs::<Value, Value>() {
        let (key, value) = entry?;
        if *left == 0 {
            return Err(Error::runtime("Too many feature parameters"));
        }
        *left -= 1;
        count += 1;
        match &key {
            Value::String(_) if depth > 0 || kind < 2 => {}
            Value::Integer(i) if *i > 0 && (depth > 0 || kind >= 2) => highest = highest.max(*i),
            _ => return Err(Error::runtime("Invalid feature parameter key")),
        }
        if depth == 0 && kind == 0 {
            number(&value)?;
        }
        if depth == 0 && kind == 3 && !matches!(value, Value::String(_)) {
            return Err(Error::runtime("Expected a field name"));
        }
        let value = match value {
            Value::Table(t) => Value::Table(snapshot(lua, &t, kind, depth + 1, left)?),
            Value::Boolean(_) | Value::String(_) | Value::Integer(_) => value,
            Value::Number(n) if n.is_finite() => value,
            Value::UserData(ref u) if enums::enum_item_type_name(u).is_some() => value,
            _ => return Err(Error::runtime("Invalid feature parameter value")),
        };
        out.raw_set(key, value)?;
    }
    if depth == 0 && kind >= 2 && highest != count {
        return Err(Error::runtime("Expected a dense array"));
    }
    Ok(out)
}

impl UserData for Params {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_meta_field("__type", "Object");
        f.add_field_method_get("ClassName", |_, _| Ok("FeatureSearchParams"));
        for (i, name) in ["AnchorCostScale", "MaxDistance", "SelectionTemperature"]
            .into_iter()
            .enumerate()
        {
            f.add_field_method_get(name, move |lua, p| {
                require_test(lua, "read", name)?;
                Ok(p.floats[i])
            });
            f.add_field_method_set(name, move |lua, p, v: Value| {
                require_test(lua, "write", name)?;
                if name == "MaxDistance" && matches!(v, Value::Number(n) if n == f64::INFINITY) {
                    p.floats[i] = f32::INFINITY;
                    return Ok(());
                }
                let n = number(&v)? as f32;
                if !n.is_finite() {
                    return Err(Error::runtime("Value exceeds float range"));
                }
                p.floats[i] = n;
                Ok(())
            });
        }
        for (i, name) in ["AnchorIgnoresTagFilters", "ReturnChannelCosts"]
            .into_iter()
            .enumerate()
        {
            f.add_field_method_get(name, move |lua, p| {
                require_test(lua, "read", name)?;
                Ok(p.flags[i])
            });
            f.add_field_method_set(name, move |lua, p, v: Value| {
                require_test(lua, "write", name)?;
                let Value::Boolean(flag) = v else {
                    return Err(Error::runtime("Expected boolean"));
                };
                p.flags[i] = flag;
                Ok(())
            });
        }
        for (i, name) in [
            "AnchorRow",
            "MaxResults",
            "NormalizationKey",
            "SelectionSeed",
        ]
        .into_iter()
        .enumerate()
        {
            f.add_field_method_get(name, move |lua, p| {
                require_test(lua, "read", name)?;
                Ok(p.integers[i])
            });
            f.add_field_method_set(name, move |lua, p, v: Value| {
                require_test(lua, "write", name)?;
                let n = number(&v)?;
                if n.fract() != 0.
                    || n.abs() >= 2_f64.powi(53)
                    || (i < 2 && i32::try_from(n as i64).is_err())
                {
                    return Err(Error::runtime("Invalid integer feature parameter"));
                }
                p.integers[i] = n as i64;
                Ok(())
            });
        }
        f.add_field_method_get("SelectionMode", |lua, p| {
            require_test(lua, "read", "SelectionMode")?;
            enums::enum_item_by_value(lua, "FeatureSelectionMode", p.mode)
        });
        f.add_field_method_set("SelectionMode", |lua, p, v: Value| {
            require_test(lua, "write", "SelectionMode")?;
            p.mode = enums::cast_enum_arg(lua, "FeatureSelectionMode", Some(&v), 1)?;
            Ok(())
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("IsA", |_, _, name: String| {
            Ok(matches!(name.as_str(), "FeatureSearchParams" | "Object"))
        });
        m.add_meta_method(mlua::MetaMethod::ToString, |_, _, ()| {
            Ok("FeatureSearchParams")
        });
        for (i, key) in ["ChannelWeights", "Filters", "CostBiases", "ReturnedFields"]
            .into_iter()
            .enumerate()
        {
            m.add_method(format!("Get{key}"), move |lua, p, ()| {
                require_test(lua, "call", &format!("Get{key}"))?;
                match &p.collections[i] {
                    Some(src) => snapshot(lua, src, i, 0, &mut 16384),
                    None => lua.create_table(),
                }
            });
            m.add_method_mut(format!("Set{key}"), move |lua, p, src: Table| {
                require_test(lua, "call", &format!("Set{key}"))?;
                let copy = snapshot(lua, &src, i, 0, &mut 16384)?;
                p.collections[i] = Some(copy);
                Ok(())
            });
        }
    }
}

pub(super) fn install(ctx: &WorldRef) {
    world::register_method(
        ctx,
        "FeatureMatchingService",
        "CreateSearchParams",
        |lua, _, _, _| {
            require_test(lua, "call", "CreateSearchParams")?;
            let params = Params {
                floats: [1., f32::INFINITY, 1.],
                integers: [-1, 1, 0, 0],
                ..Params::default()
            };
            Ok(MultiValue::from_vec(vec![Value::UserData(
                lua.create_userdata(params)?,
            )]))
        },
    );
}
