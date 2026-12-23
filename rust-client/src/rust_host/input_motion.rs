//! Binding-local neutral holds, sampled from the same host inputs as UserInputService.
use super::*;
use std::collections::HashMap;

#[derive(Clone, Copy, Default)]
struct Neutral {
    pitch: f64,
    roll: f64,
    yaw: f64,
}

#[derive(Default)]
struct Calibration(HashMap<String, Neutral>);

pub(crate) fn forget(lua: &Lua, id: &str) {
    if let Some(mut data) = lua.app_data_mut::<Calibration>() {
        data.0.remove(id);
    }
}

struct Sample {
    tilt: Option<[f64; 2]>,
    rotation: Option<[f64; 9]>,
    rate: Option<[f64; 3]>,
    gravity: Option<[f64; 3]>,
    linear: Option<[f64; 3]>,
}

fn vector(value: &Json) -> Option<[f64; 3]> {
    let [x, y, z] = value.as_array()?.as_slice() else {
        return None;
    };
    let v = [x.as_f64()?, y.as_f64()?, z.as_f64()?];
    v.iter().all(|n| (*n as f32).is_finite()).then_some(v)
}

fn sample(ctx: &WorldRef) -> Option<Sample> {
    let world = ctx.borrow();
    let sensors = world.snapshot.get("client_api")?.get("sensors")?;
    // Legacy UIS positions are not SI vectors; only their direction is
    // usable for tilt. Never treat an orientation or frame delta as a rate.
    let rate = vector(&sensors["RotationRate"]);
    let gravity = vector(&sensors["Gravity"]);
    let linear = vector(&sensors["LinearAcceleration"]);
    let tilt = gravity
        .or_else(|| vector(&sensors["GetDeviceGravity"]["position"]))
        .and_then(|[x, y, z]| {
            let horizontal = x.hypot(y);
            // When gravity is normal to the screen, roll is undefined. Avoid
            // interpreting atan2(-0, -0) as a half turn.
            let roll = if horizontal > 1e-8 {
                (-x).atan2(-y)
            } else {
                0.
            };
            (horizontal.hypot(z) > 1e-8).then(|| [z.atan2(horizontal), roll])
        });
    let rotation = sensors["GetDeviceRotation"]
        .get("rotation")
        .and_then(|v| crate::rust_host::movement::cframe_from_json_lenient(v).ok())
        .filter(|cf| cf.rotation_known && cf.rotation.iter().all(|n| n.is_finite()))
        .map(|cf| cf.rotation);
    if tilt.is_none()
        && rotation.is_none()
        && rate.is_none()
        && gravity.is_none()
        && linear.is_none()
    {
        return None;
    }
    Some(Sample {
        tilt,
        rotation,
        rate,
        gravity,
        linear,
    })
}

pub(super) fn recalibrate(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    _: MultiValue,
) -> mlua::Result<MultiValue> {
    if let Some(s) = sample(ctx).filter(|_| ctx.borrow().nodes.is_live(id)) {
        if lua.app_data_ref::<Calibration>().is_none() {
            lua.set_app_data(Calibration::default());
        }
        let mut data = lua.app_data_mut::<Calibration>().unwrap();
        let zero = data.0.entry(id.to_owned()).or_default();
        if let Some([p, r]) = s.tilt {
            zero.pitch = p;
            zero.roll = r;
        }
        if let Some(r) = s.rotation {
            if r[2].hypot(r[8]) > 1e-8 {
                zero.yaw = r[2].atan2(r[8]);
            }
        }
    }
    Ok(MultiValue::new())
}

fn value(
    ctx: &WorldRef,
    id: &str,
    kind: i64,
    s: &Sample,
    zero: Neutral,
    available: &impl Fn(&str) -> bool,
) -> Option<Json> {
    let source = |field: &str| key(ctx, id, field).filter(|k| available(k));
    let axis = |field: &str| {
        let angle = match source(field)? {
            "PitchRate" => return Some(s.rate?[0]),
            "RollRate" => return Some(s.rate?[2]),
            "YawRate" => {
                let [_, y, z] = s.rate?;
                // Project onto world up in the device's pitch plane.
                let pitch = s.tilt.map_or(0., |t| t[0]);
                return Some(y * pitch.cos() - z * pitch.sin());
            }
            "PitchTilt" => s.tilt?[0] - zero.pitch,
            "RollTilt" => s.tilt?[1] - zero.roll,
            _ => return None,
        };
        Some(angle.sin().atan2(angle.cos()))
    };
    let scale = world::stored_property(ctx, id, "Scale")
        .and_then(|v| v.as_f64())
        .unwrap_or(1.);
    match kind {
        1 => Some(json!(axis("KeyCode")? * scale)),
        2 => {
            let mut v = [0.; 2];
            let mut found = false;
            for (field, dir) in DIRECTIONS {
                if let Some(n) = axis(field) {
                    found = true;
                    for i in 0..2 {
                        v[i] += dir[i] * n;
                    }
                }
            }
            if !found {
                return None;
            }
            Some(json!({"$vector2":scaled(ctx,id,v,scale,true)?}))
        }
        3 => {
            let v = match source("KeyCode")? {
                "Gravity" => s.gravity?,
                "RotationRate" => s.rate?,
                "LinearAcceleration" => s.linear?,
                _ => return None,
            };
            Some(json!({"$vector3":scaled(ctx,id,v,scale,false)?}))
        }
        5 if source("KeyCode") == Some("SpatialOrientation") => {
            let mut r = s.rotation?;
            let (sin, cos) = zero.yaw.sin_cos();
            for i in 0..3 {
                let (x, z) = (r[i], r[6 + i]);
                r[i] = cos * x - sin * z;
                r[6 + i] = sin * x + cos * z;
            }
            Some(json!({"$cframe":{"position":[0.,0.,0.],"rotation":r}}))
        }
        _ => None,
    }
}

pub(crate) fn step(lua: &Lua, ctx: &WorldRef, held: impl Fn(&str) -> bool) -> mlua::Result<()> {
    let sample = sample(ctx);
    if sample.is_none() && ctx.borrow().motion_actions.is_empty() {
        return Ok(());
    }
    let mut consumed = HashMap::new();
    for route in routes(ctx) {
        let id = route.id.clone();
        let kind = action_type(ctx, &id)?;
        let owned = ctx.borrow().motion_actions.get(&id).copied();
        if let Some(old) = owned.filter(|old| *old != kind) {
            write_state(ctx, &id, old, empty_state(old))?;
        }
        let next = sample
            .as_ref()
            .and_then(|s| bound_value(lua, ctx, &route, kind, s, &held, &mut consumed));
        let active = next.is_some();
        if !active && owned != Some(kind) {
            continue;
        }
        let next = next.unwrap_or_else(|| empty_state(kind));
        if next != read_state(ctx, &id)? {
            let encoded = crate::rust_host::values::from_json(lua, &next)?;
            write_state(ctx, &id, kind, next)?;
            if active {
                ctx.borrow_mut().motion_actions.insert(id.clone(), kind);
            }
            signals::fire(
                lua,
                ctx,
                &id,
                "StateChanged",
                MultiValue::from_vec(vec![encoded]),
            )?;
        } else if !active {
            ctx.borrow_mut().motion_actions.remove(&id);
        }
    }
    Ok(())
}

fn bound_value(
    lua: &Lua,
    ctx: &WorldRef,
    route: &Route,
    kind: i64,
    s: &Sample,
    held: &impl Fn(&str) -> bool,
    consumed: &mut HashMap<&'static str, i64>,
) -> Option<Json> {
    if !matches!(kind, 1 | 2 | 3 | 5) || !route.active {
        return None;
    }
    for binding in bindings(ctx, &route.id) {
        if action_type(ctx, &binding).ok()? != 0 {
            continue;
        }
        let zero = lua
            .app_data_ref::<Calibration>()
            .and_then(|c| c.0.get(&binding).copied())
            .unwrap_or_default();
        let Some(next) = value(ctx, &binding, kind, s, zero, &|k| {
            consumed.get(k).is_none_or(|p| *p <= route.priority)
        }) else {
            continue;
        };
        if ["PrimaryModifier", "SecondaryModifier"]
            .iter()
            .filter_map(|field| key(ctx, &binding, field))
            .any(|k| k != "None" && !held(k))
        {
            continue;
        }
        if route.sink {
            let fields: &[&str] = if kind == 2 {
                &["Up", "Down", "Left", "Right"]
            } else {
                &["KeyCode"]
            };
            for k in fields.iter().filter_map(|f| key(ctx, &binding, f)) {
                consumed.entry(k).or_insert(route.priority);
            }
        }
        return Some(next);
    }
    None
}
