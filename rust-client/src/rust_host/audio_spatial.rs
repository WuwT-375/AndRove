//! Spatial queries for the audio API. Volumes are gains, not power.
//! These queries need no sound samples or audio device.
use super::{curve_points, Curve};
use crate::rust_host::{
    cframe::{self, CFrameValue},
    movement,
    world::{self, WorldRef},
};
use mlua::{Lua, MultiValue, Result, Value};
use serde_json::Value as Json;

fn group(ctx: &WorldRef, id: &str) -> Json {
    world::stored_property(ctx, id, "AudioInteractionGroup")
        .unwrap_or_else(|| Json::String(String::new()))
}

fn interacting(lua: &Lua, ctx: &WorldRef, id: &str, class: &str) -> Result<MultiValue> {
    let out = lua.create_table()?;
    if ctx.borrow().nodes.is_live(id) {
        let group_name = group(ctx, id);
        let ids = ctx.borrow().nodes.class_ids(class);
        for other in ids {
            if ctx.borrow().nodes.is_live(&other) && group(ctx, &other) == group_name {
                out.raw_push(world::instance(lua, ctx, &other)?)?;
            }
        }
    }
    Ok(MultiValue::from_vec(vec![Value::Table(out)]))
}

fn enum_value(ctx: &WorldRef, id: &str, key: &str) -> i64 {
    let Some(item) = world::stored_property(ctx, id, key) else {
        return 0;
    };
    item["$enum"]["value"]
        .as_i64()
        .or_else(|| item.as_i64())
        .unwrap_or(0)
}

fn pose(ctx: &WorldRef, id: &str) -> Option<CFrameValue> {
    movement::animated_spatial_frame(ctx, &position_target(ctx, id)?)
}

pub(in crate::rust_host) fn position_target(ctx: &WorldRef, id: &str) -> Option<String> {
    if !ctx.borrow().nodes.is_live(id) {
        return None;
    }
    let target = if enum_value(ctx, id, "PositionType") == 1 {
        world::ref_id(&world::stored_property(ctx, id, "PositionInstance")?)?
    } else {
        ctx.borrow().nodes.parent(id).flatten()?
    };
    Some(target)
}

// Extend both ends at constant gain. The serialized keys are sorted.
fn sample(points: &[(f32, f32)], x: f64) -> Option<f64> {
    let (first, _) = points.first()?;
    if x <= f64::from(*first) {
        return Some(f64::from(points[0].1));
    }
    let i = points.partition_point(|(k, _)| f64::from(*k) < x);
    let &(a, lo) = points.get(i.checked_sub(1)?)?;
    let Some(&(b, hi)) = points.get(i) else {
        return Some(f64::from(lo));
    };
    let f = (x - f64::from(a)) / (f64::from(b) - f64::from(a));
    Some(f64::from(lo) + (f64::from(hi) - f64::from(lo)) * f)
}

fn emitter_gain(ctx: &WorldRef, id: &str, distance: f64) -> f64 {
    let mode = enum_value(ctx, id, "DistanceAttenuationMode");
    let (min, max) = if mode == 0 {
        if let Some(value) = sample(&curve_points(ctx, id, Curve::Distance), distance) {
            return value;
        }
        // Roblox's empty custom curve has fixed bounds. Its gain is 4/d,
        // not (4/d)^2: the square applies to intensity, not amplitude.
        (4., 10000.)
    } else {
        let bounds =
            world::stored_property(ctx, id, "DistanceAttenuationBounds").unwrap_or(Json::Null);
        let range = &bounds["$number_range"];
        (
            range[0].as_f64().unwrap_or(4.).max(0.),
            range[1].as_f64().unwrap_or(10000.).max(0.),
        )
    };
    if distance >= max {
        return 0.;
    }
    if distance <= min {
        return 1.;
    }
    let inverse = min / distance;
    let linear = (max - distance) / (max - min);
    match mode {
        1 => inverse.min(linear * linear),
        2 => linear,
        3 => linear * linear,
        _ => inverse,
    }
}

struct AudioPoint {
    position: [f64; 3],
    look: Option<[f64; 3]>,
}

fn audio_point(ctx: &WorldRef, id: &str) -> Option<AudioPoint> {
    let target = position_target(ctx, id)?;
    if let Some(frame) = movement::animated_spatial_frame(ctx, &target) {
        return Some(AudioPoint {
            position: frame.position,
            look: Some(std::array::from_fn(|i| -frame.rotation[3*i+2])),
        });
    }
    Some(AudioPoint { position: movement::animated_point(ctx, &target)?, look: None })
}

fn angle_gain(
    ctx: &WorldRef,
    id: &str,
    origin: &AudioPoint,
    other: &AudioPoint,
    distance: f64,
) -> f64 {
    let points = curve_points(ctx, id, Curve::Angle);
    if points.is_empty() {
        return 1.;
    }
    let angle = if distance > 0. {
        let Some(look) = origin.look else { return 0. };
        let dot: f64 = (0..3)
            .map(|i| look[i] * (other.position[i] - origin.position[i]))
            .sum();
        (dot / distance).clamp(-1., 1.).acos().to_degrees()
    } else {
        0.
    };
    sample(&points, angle).unwrap_or(1.)
}

pub(in crate::rust_host) fn same_group(ctx: &WorldRef, emitter: &str, listener: &str) -> bool {
    group(ctx, emitter) == group(ctx, listener)
}

pub(in crate::rust_host) fn gain(ctx: &WorldRef, emitter: &str, listener: &str) -> f64 {
    if !same_group(ctx, emitter, listener) {
        return 0.;
    }
    let (Some(from), Some(to)) = (audio_point(ctx, emitter), audio_point(ctx, listener)) else {
        return 0.;
    };
    let d = (0..3)
        .map(|i| (to.position[i] - from.position[i]).powi(2))
        .sum::<f64>()
        .sqrt();
    if !d.is_finite() {
        return 0.;
    }
    let gain = emitter_gain(ctx, emitter, d)
        * sample(&curve_points(ctx, listener, Curve::Distance), d).unwrap_or(1.)
        * angle_gain(ctx, emitter, &from, &to, d)
        * angle_gain(ctx, listener, &to, &from, d);
    if gain.is_finite() {
        gain.clamp(0., 1.)
    } else {
        0.
    }
}

// Legacy SoundService has one listener setting, independent of AudioListener.
// Capture values, not Lua handles: a world can also be read from an actor VM.
enum Listener {
    Camera,
    Frame(CFrameValue),
    Part(i32, String),
}

fn install_listener(ctx: &WorldRef) {
    use crate::rust_host::{cframe, enums};
    use std::{cell::RefCell, rc::Rc};
    let state = Rc::new(RefCell::new(Listener::Camera));
    let read = state.clone();
    world::register_method_closure(ctx, "SoundService", "GetListener", move |lua, ctx, _, _| {
        let (kind, value) = match &*read.borrow() {
            Listener::Camera => (0, Value::Nil),
            Listener::Frame(frame) => (
                1,
                Value::UserData(cframe::new_userdata(lua, frame.clone())?),
            ),
            Listener::Part(kind, id) => (*kind, world::instance(lua, ctx, id)?),
        };
        let mode = enums::enum_item_by_value(lua, "ListenerType", kind)?
            .ok_or_else(|| mlua::Error::RuntimeError("Unknown listener type".into()))?;
        Ok(MultiValue::from_vec(vec![Value::UserData(mode), value]))
    });
    world::register_method_closure(
        ctx,
        "SoundService",
        "SetListener",
        move |lua, ctx, _, args| {
            let kind = enums::cast_enum_arg(lua, "ListenerType", args.front(), 1)?;
            let value = args.get(1).unwrap_or(&Value::Nil);
            let next = match (kind, value) {
                (0, _) => Listener::Camera,
                (1, Value::UserData(data)) if cframe::is_cframe(data) => {
                    Listener::Frame(cframe::userdata_value(data)?)
                }
                (1, _) => {
                    return Err(mlua::Error::RuntimeError(
                        "SetListener expects a CFrame".into(),
                    ))
                }
                (2 | 3, _) => {
                    let id = world::instance_id(value)
                        .filter(|id| {
                            world::instance_belongs_to(value, ctx)
                                && world::is_a(ctx, id, "BasePart")
                        })
                        .ok_or_else(|| {
                            mlua::Error::RuntimeError("SetListener expects a BasePart".into())
                        })?;
                    Listener::Part(kind, id)
                }
                _ => return Err(mlua::Error::RuntimeError("Unknown listener type".into())),
            };
            *state.borrow_mut() = next;
            Ok(MultiValue::new())
        },
    );
}

pub(super) fn install(ctx: &WorldRef) {
    install_listener(ctx);
    for (class, opposite, method) in [
        ("AudioEmitter", "AudioListener", "GetInteractingListeners"),
        ("AudioListener", "AudioEmitter", "GetInteractingEmitters"),
    ] {
        world::register_method(ctx, class, "GetWorldCFrame", |lua, ctx, id, _| {
            let value = match pose(ctx, id) {
                Some(frame) => Value::UserData(cframe::new_userdata(lua, frame)?),
                None => Value::Nil,
            };
            Ok(MultiValue::from_vec(vec![value]))
        });
        world::register_method_closure(ctx, class, method, move |lua, ctx, id, _| {
            interacting(lua, ctx, id, opposite)
        });
        world::register_method_closure(ctx, class, "GetAudibilityFor", move |_, ctx, id, args| {
            let other = args
                .front()
                .filter(|v| world::instance_belongs_to(v, ctx))
                .and_then(world::instance_id)
                .filter(|other| world::is_a(ctx, other, opposite))
                .ok_or_else(|| {
                    mlua::Error::RuntimeError(format!("GetAudibilityFor expects an {opposite}"))
                })?;
            let value = if class == "AudioEmitter" {
                gain(ctx, id, &other)
            } else {
                gain(ctx, &other, id)
            };
            Ok(MultiValue::from_vec(vec![Value::Number(
                value as f32 as f64,
            )]))
        });
    }
}
