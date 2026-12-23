//! Sample the same compact clip channels as live playback without creating a
//! KeyframeSequence tree. Manual steps share playback's fade and marker path.
use super::*;
use crate::rust_host::{cframe, signals};

struct Evaluator(Rc<animation_clip::Clip>);
impl UserData for Evaluator {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_meta_field("__type", "ClipEvaluator");
        f.add_field_method_get("Length", |_, this| {
            Ok(this.0.get("length").and_then(Json::as_f64).unwrap_or(0.))
        });
    }
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        for name in ["Sample", "Evaluate", "SamplePose"] {
            m.add_method(name, |lua, this, t: f64| {
                if !t.is_finite() {
                    return Err(err("Expected a finite clip time"));
                }
                let channels = this.0.poses();
                let out = lua.create_table()?;
                let weights = lua.create_table()?;
                for (channel_index,channel) in channels.channels.iter().enumerate() {
                    let Some(key) = channel.path.last() else {
                        continue;
                    };
                    let (pose, w) = this.0.sample_joint(channel_index,channel,t)?;
                    let value = cframe::new_userdata(lua, pose.to_f32())?;
                    if channel.path.len() > 1 {
                        out.raw_set(channel.path.join("/"), value.clone())?;
                    }
                    out.raw_set(key.as_str(), value)?;
                    weights.raw_set(key.as_str(), w)?;
                }
                for (channel_index,channel) in channels.numbers.iter().enumerate() {
                    let Some(key) = channel.path.last() else {
                        continue;
                    };
                    let (v, w) = this.0.sample_number(channel_index,channel,t)?;
                    out.raw_set(key.as_ref(), v)?;
                    weights.raw_set(key.as_ref(), w)?;
                }
                out.raw_set("Weights", weights)?;
                Ok(out)
            });
        }
    }
}
pub(super) fn evaluator(lua: &Lua, clip: Rc<animation_clip::Clip>) -> mlua::Result<Value> {
    Ok(Value::UserData(lua.create_userdata(Evaluator(clip))?))
}

const KEY: &str = "__AnimationEvaluation";
pub(super) fn callbacks(
    lua: &Lua,
    ctx: &WorldRef,
    only: Option<&str>,
    dt: f64,
) -> mlua::Result<()> {
    let mut store = ensure_store(lua);
    if store.evaluation_callbacks.is_empty() {
        return Ok(());
    }
    store
        .evaluation_callbacks
        .retain(|id| ctx.borrow().nodes.is_live(id));
    let ids = store.evaluation_callbacks.clone();
    drop(store);
    for id in ids {
        if only.is_none_or(|v| v == id) {
            playback_event(lua, ctx, &id, KEY, vec![Value::Number(dt)])?;
        }
    }
    Ok(())
}
fn register(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let Some(Value::Function(f)) = args.front() else {
        return Err(err("Expected an animation evaluation function"));
    };
    let mut store = ensure_store(lua);
    if !store.evaluation_callbacks.iter().any(|k| k == id) {
        if store.evaluation_callbacks.len() >= 1024 {
            return Err(err("Too many animation callbacks"));
        }
        store.evaluation_callbacks.push(id.into());
    }
    drop(store);
    signals::engine_callback(lua, ctx, id, KEY, None, None)?;
    signals::connect_callback(lua, ctx, id, KEY, f.clone(), true)?;
    Ok(MultiValue::new())
}
fn advance(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let elapsed = match args.front() {
        Some(Value::Number(n)) => *n,
        Some(Value::Integer(n)) => *n as f64,
        _ => return Err(err("Expected animation step")),
    };
    if !(0.0..=86400.0).contains(&elapsed) {
        return Err(err("Invalid animation step"));
    }
    let ended = advance_tracks(lua, ctx, &ensure_store(lua), elapsed, Some(id))?;
    for track in ended {
        release_replicated_animation(lua, &track)?;
    }
    animation_poses::step(lua, ctx)?;
    callbacks(lua, ctx, Some(id), elapsed)?;
    Ok(MultiValue::new())
}
pub(super) fn install(ctx: &WorldRef) {
    world::register_method(
        ctx,
        "Animator",
        "RegisterEvaluationParallelCallback",
        register,
    );
    world::register_method(ctx, "Animator", "StepAnimations", advance);
}
