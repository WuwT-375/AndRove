use super::*;

fn kind(lua: &Lua, category: &str, name: &str) -> mlua::Result<Table> {
    let out = lua.create_table()?;
    let name = if name.is_empty() || name == "null" {
        "void"
    } else {
        name
    };
    out.set(
        "Category",
        if category.is_empty() {
            "Primitive"
        } else {
            category
        },
    )?;
    match category {
        "Enum" => {
            out.set("EngineType", "Enum")?;
            out.set("EnumType", name)?;
        }
        "Class" => {
            out.set("EngineType", "RefType")?;
            out.set("InstanceType", name)?;
        }
        _ => out.set("EngineType", engine_type(name))?,
    }
    Ok(out)
}
fn default(lua: &Lua, cat: &str, ty: &str, s: &str) -> mlua::Result<Value> {
    Ok(match (cat, ty) {
        ("Enum", _) => enums::enum_item(lua, ty, s)
            .map(Value::UserData)
            .unwrap_or_default(),
        (_, "string" | "ContentId") => Value::String(lua.create_string(s)?),
        (_, "bool") => Value::Boolean(s.eq_ignore_ascii_case("true")),
        (_, "double" | "int64" | "float" | "int") => {
            s.parse().map(Value::Number).unwrap_or_default()
        }
        (_, "Vector3" | "Vector2" | "CFrame" | "CoordinateFrame") => {
            let coords = s
                .split(',')
                .map(|v| v.trim().parse::<f64>())
                .collect::<Result<Vec<_>, _>>();
            let Ok(coords) = coords else {
                return Ok(Value::Nil);
            };
            let key = match ty {
                "Vector2" => "$vector2",
                "Vector3" => "$vector3",
                _ => "$cframe",
            };
            crate::rust_host::values::from_json(lua, &json!({(key):coords})).unwrap_or_default()
        }
        _ => Value::Nil,
    })
}
pub(super) fn list(
    lua: &Lua,
    args: MultiValue,
    method: &str,
    events: bool,
) -> mlua::Result<MultiValue> {
    let name = class_name_argument(args.front(), method)?;
    let filter = filter(args.get(1), method)?;
    if class(&name).is_none() {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    }
    let skip = match args.get(1) {
        Some(Value::Table(t)) => t.get::<Option<bool>>("ExcludeEphemeral")?.unwrap_or(false),
        _ => false,
    };
    let list = lua.create_table()?;
    let mut seen = std::collections::HashSet::new();
    for owner in lineage(&name) {
        for s in enums::signatures(owner.name, events) {
            let ephemeral = s.flags & 32 != 0;
            if (skip && ephemeral) || !seen.insert(s.name) {
                continue;
            }
            let item = lua.create_table()?;
            item.set("Name", s.name)?;
            item.set("Owner", owner.name)?;
            let inputs = lua.create_table()?;
            for (name, cat, ty, value) in s.parameters() {
                let p = lua.create_table()?;
                p.set("Name", name)?;
                p.set("Type", kind(lua, cat, ty)?)?;
                if let Some(v) = value {
                    p.set("DefaultValue", default(lua, cat, ty, v)?)?;
                }
                inputs.push(p)?;
            }
            item.set("Parameters", inputs)?;
            if !events {
                item.set("ReturnType", kind(lua, s.result.0, s.result.1)?)?;
                item.set("CanYield", s.flags & 8 != 0)?;
                item.set(
                    "ReleaseState",
                    if ephemeral { "Ephemeral" } else { "Stable" },
                )?;
            }
            if s.flags & 16 != 0 {
                let display = lua.create_table()?;
                display.set("DeprecationMessage", "Deprecated")?;
                item.set("Display", display)?;
            }
            let access = lua.create_table()?;
            let permission = if !events
                && method_capability(owner.name, s.name).is_some_and(|c| c.0 == "InternalTest")
            {
                7
            } else {
                (s.flags & 7) as u8
            };
            if let Some(cap) = permit(lua, permission)? {
                access.set(if events { "Listen" } else { "Call" }, cap.clone())?;
                if !events && s.parallel {
                    access.set("CallParallel", cap)?;
                }
            }
            item.set("Permits", access)?;
            list.push(item)?;
        }
        if filter.exclude_inherited {
            break;
        }
    }
    Ok(MultiValue::from_vec(vec![Value::Table(list)]))
}
