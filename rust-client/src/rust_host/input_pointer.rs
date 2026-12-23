//! Viewport positions persist; movement and wheel impulses last one frame.
use super::*;

fn publish(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    kind: i64,
    next: Json,
    impulse: bool,
) -> mlua::Result<()> {
    if read_state(ctx, id)? == next {
        if impulse && next != empty_state(kind) {
            ctx.borrow_mut()
                .pointer_impulses
                .insert(id.to_owned(), (kind, true));
        }
        return Ok(());
    }
    let encoded = crate::rust_host::values::from_json(lua, &next)?;
    write_state(ctx, id, kind, next)?;
    if impulse {
        ctx.borrow_mut()
            .pointer_impulses
            .insert(id.to_owned(), (kind, true));
    }
    signals::fire(
        lua,
        ctx,
        id,
        "StateChanged",
        MultiValue::from_vec(vec![encoded]),
    )
}

pub(crate) fn reset(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    if ctx.borrow().pointer_impulses.is_empty() {
        return Ok(());
    }
    // Input arrives before the frame pump. Keep fresh values visible to
    // callbacks during that pump, but don't add them to the next sample.
    let mut pending = Vec::new();
    ctx.borrow_mut()
        .pointer_impulses
        .retain(|id, (kind, fresh)| {
            if std::mem::take(fresh) {
                true
            } else {
                pending.push((id.clone(), *kind));
                false
            }
        });
    for (id, kind) in pending {
        if !ctx.borrow().nodes.is_live(&id) {
            continue;
        }
        if action_type(ctx, &id)? == kind {
            publish(lua, ctx, &id, kind, empty_state(kind), false)?;
        } else {
            write_state(ctx, &id, kind, empty_state(kind))?;
        }
    }
    Ok(())
}

pub(crate) fn dispatch(
    lua: &Lua,
    ctx: &WorldRef,
    event: &Json,
    slot: Option<usize>,
    dt: f64,
    pinch: Option<f64>,
    held: impl Fn(&str) -> bool,
) -> mlua::Result<()> {
    let touch = slot.is_some();
    let wheel = event["input_type"] == "MouseWheel";
    let ended = matches!(event["phase"].as_str(), Some("end" | "cancel"));
    let mut consumed = std::collections::HashMap::new();
    for Route {
        id,
        priority,
        active,
        sink,
    } in routes(ctx)
    {
        if !active {
            continue;
        }
        let kind = action_type(ctx, &id)?;
        let code = match (kind, touch, wheel) {
            (1, false, true) => "MouseWheel",
            (1, true, _) if pinch.is_some() => "TouchPinch",
            (2, true, _) => "TouchDelta",
            (2, false, false) => "MouseDelta",
            (4, true, _) => "TouchPosition",
            (4, false, false) => "MousePosition",
            _ => continue,
        };
        if consumed.get(code).is_some_and(|p| *p > priority) {
            continue;
        }
        for b in bindings(ctx, &id) {
            if action_type(ctx, &b)? != 0 || key(ctx, &b, "KeyCode") != Some(code) {
                continue;
            }
            if let Some(index) = slot.filter(|_| kind != 1) {
                let expected = world::stored_property(ctx, &b, "PointerIndex")
                    .and_then(|n| n.as_f64())
                    .unwrap_or(0.);
                if expected != index as f64 {
                    continue;
                }
            }
            if !ended
                && ["PrimaryModifier", "SecondaryModifier"]
                    .iter()
                    .filter_map(|f| key(ctx, &b, f))
                    .any(|k| k != "None" && !held(k))
            {
                continue;
            }
            let scale = world::stored_property(ctx, &b, "Scale")
                .and_then(|x| x.as_f64())
                .unwrap_or(1.);
            let pending = ctx.borrow().pointer_impulses.get(&id) == Some(&(kind, true));
            let previous = if pending {
                read_state(ctx, &id)?
            } else {
                Json::Null
            };
            let next = if ended {
                empty_state(kind)
            } else if code == "TouchPinch" {
                json!(pinch.unwrap_or_default() * scale + previous.as_f64().unwrap_or(0.))
            } else if wheel {
                let Some(z) = event["position"][2].as_f64() else {
                    continue;
                };
                json!(z * scale + previous.as_f64().unwrap_or(0.))
            } else {
                let field = if kind == 2 {
                    "delta"
                } else if !touch && event["mouse_location"].is_array() {
                    "mouse_location"
                } else {
                    "position"
                };
                let Some(x) = event[field][0].as_f64() else {
                    continue;
                };
                let Some(y) = event[field][1].as_f64() else {
                    continue;
                };
                let mut v = [x, y];
                if kind == 2 {
                    let Some(delta) = scaled(ctx, &b, v, scale, false) else {
                        continue;
                    };
                    v = [0, 1]
                        .map(|i| delta[i] / dt + previous["$vector2"][i].as_f64().unwrap_or(0.));
                }
                json!({"$vector2":v})
            };
            publish(lua, ctx, &id, kind, next, !ended && kind != 4)?;
            if sink {
                consumed.entry(code).or_insert(priority);
            }
            break;
        }
    }
    Ok(())
}
