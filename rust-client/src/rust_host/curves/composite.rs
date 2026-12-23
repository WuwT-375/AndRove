//! Child component order is part of the CompositeValueCurve API.
use super::*;

const COMPONENTS: [&[&str]; 8] = [
    &["R", "G", "B"],
    &["H", "S", "V"],
    &["Min", "Max"],
    &["MinX", "MaxX", "MinY", "MaxY"],
    &["Scale", "Offset"],
    &["ScaleX", "OffsetX", "ScaleY", "OffsetY"],
    &["X", "Y"],
    &["X", "Y", "Z"],
];

fn kind(ctx: &WorldRef, id: &str) -> mlua::Result<usize> {
    if class(ctx, id)? != "CompositeValueCurve" {
        return Err(err("CompositeValueCurve expected"));
    }
    let raw = world::get_property(ctx, id, "CurveType")?;
    raw["$enum"]["value"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n < COMPONENTS.len())
        .ok_or_else(|| err("CompositeValueCurve.CurveType is unavailable"))
}

fn set_type(lua: &Lua, ctx: &WorldRef, id: &str, value: Value) -> mlua::Result<bool> {
    if class(ctx, id)? != "CompositeValueCurve" {
        return Ok(false);
    }
    let Value::UserData(item) = &value else {
        return Err(err("Enum.CompositeValueCurveType expected"));
    };
    if !enums::enum_item_matches(item, "CompositeValueCurveType")?
        || enums::enum_item_value(item)? as usize >= COMPONENTS.len()
    {
        return Err(err("Enum.CompositeValueCurveType expected"));
    }
    world::set_property(lua, ctx, id, "CurveType", values::to_json(lua, &value)?)?;
    Ok(true)
}

fn children(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    args_count(&args, 0)?;
    let names = COMPONENTS[kind(ctx, id)?];
    let result = lua.create_table_with_capacity(names.len(), 0)?;
    for (i, name) in names.iter().enumerate() {
        result.raw_set(i + 1, component(lua, ctx, id, name)?)?;
    }
    Ok(one(Value::Table(result)))
}

fn sample(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    args_count(&args, 1)?;
    let time = number(args.front())?;
    let kind = kind(ctx, id)?;
    let mut parts = [0.; 4];
    for (slot, name) in parts.iter_mut().zip(COMPONENTS[kind]) {
        *slot = finite(component_value(ctx, id, name, time)?.unwrap_or(0.))?;
    }
    let [a, b, c, d] = parts;
    let value = match kind {
        0 => json!({"$color3":[a,b,c]}),
        1 => {
            let color = crate::engine_color3::from_hsv(a, b, c)
                .ok_or_else(|| err("invalid HSV components"))?;
            json!({"$color3":[color.r,color.g,color.b]})
        }
        2 => json!({"$number_range":[a.min(b),a.max(b)]}),
        3 => json!({"$rect":[{"$vector2":[a,c]},{"$vector2":[b,d]}]}),
        4 => json!({"$udim":[a,b]}),
        5 => json!({"$udim2":[{"$udim":[a,b]},{"$udim":[c,d]}]}),
        6 => json!({"$vector2":[a,b]}),
        7 => {
            return Ok(one(Value::Vector(mlua::Vector::new(
                a as f32, b as f32, c as f32,
            ))))
        }
        _ => unreachable!(),
    };
    Ok(one(values::from_json(lua, &value)?))
}

pub(super) fn install(ctx: &WorldRef) {
    world::register_setter(ctx, "CurveType", set_type);
    world::register_method(ctx, "CompositeValueCurve", "GetComponentCurves", children);
    world::register_method(ctx, "CompositeValueCurve", "GetValueAtTime", sample);
}
