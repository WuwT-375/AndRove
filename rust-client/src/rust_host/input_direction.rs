//! Re-evaluate all alternatives on both primary and modifier transitions.
use super::*;

fn stick(ctx: &WorldRef, b: &str, mut v: [f64; 2]) -> [f64; 2] {
    let range = world::stored_property(ctx, b, "Deadzone");
    let bound = |i: usize| range.as_ref()?.get("$number_range")?.get(i)?.as_f64();
    let lo = bound(0).unwrap_or(0.1).clamp(0., 1.);
    let hi = bound(1).unwrap_or(1.).clamp(lo, 1.);
    let n = v[0].hypot(v[1]);
    if n <= lo || !n.is_finite() {
        return [0.; 2];
    }
    let curve = world::stored_property(ctx, b, "ResponseCurve")
        .and_then(|n| n.as_f64())
        .unwrap_or(1.);
    let magnitude = if n >= hi {
        1.
    } else {
        ((n - lo) / (hi - lo)).powf(curve)
    };
    for x in &mut v {
        *x *= magnitude / n;
    }
    v
}

// Keep hysteresis per binding: a second binding holding the same action
// must not lower the threshold for a trigger that has never crossed it.
fn trigger(ctx: &WorldRef, b: &str, pressure: f64) -> bool {
    let latched = ctx.borrow().pressed_triggers.contains(b);
    let (field, default) = if latched {
        ("ReleasedThreshold", 0.2)
    } else {
        ("PressedThreshold", 0.5)
    };
    let limit = world::stored_property(ctx, b, field)
        .and_then(|v| v.as_f64())
        .unwrap_or(default);
    let pressed = pressure > 0.
        && if latched {
            pressure >= limit
        } else {
            pressure > limit
        };
    if pressed != latched {
        if pressed {
            ctx.borrow_mut().pressed_triggers.insert(b.into());
        } else {
            ctx.borrow_mut().pressed_triggers.remove(b);
        }
    }
    pressed
}

pub(crate) fn dispatch(
    ctx: &WorldRef,
    changed: &str,
    repeat: bool,
    contact: &dyn Fn(&str) -> Option<(f64, u64)>,
    analog: &dyn Fn(&str) -> [f64; 2],
) -> Vec<(String, Json)> {
    let mut consumed = std::collections::HashMap::new();
    let mut fired = Vec::new();
    for Route {
        id,
        priority,
        sink,
        active,
    } in routes(ctx)
    {
        if !active {
            continue;
        }
        // Mask held keys too, so an unrelated axis cannot reintroduce
        // a direction already consumed by a higher-priority context.
        let blocked = |k: &str| consumed.get(k).is_some_and(|p| *p > priority);
        let mut claims = Vec::new();
        let Ok(kind @ 0..=3) = action_type(ctx, &id) else {
            continue;
        };
        let mut relevant = false;
        let mut best = [0.; 3];
        let mut strength = 0.;
        for b in bindings(ctx, &id) {
            if action_type(ctx, &b).ok() != Some(0) {
                continue;
            }
            let mut modified = false;
            let mut active = true;
            let mut latest_modifier = 0;
            for field in ["PrimaryModifier", "SecondaryModifier"] {
                if let Some(k) = key(ctx, &b, field).filter(|k| *k != "None") {
                    modified |= changed == k;
                    if let Some((pressure, order)) = contact(k).filter(|_| !blocked(k)) {
                        active &= pressure > 0.;
                        latest_modifier = latest_modifier.max(order);
                    } else {
                        active = false;
                    }
                }
            }
            let pressure = |k: &str| {
                contact(k)
                    .filter(|(_, order)| !blocked(k) && *order > latest_modifier)
                    .map_or(0., |(p, _)| p)
            };
            let mut v = [0.; 3];
            let mut composite = false;
            let mut bound = false;
            if let Some(k) = key(ctx, &b, "KeyCode").filter(|k| *k != "None") {
                match (kind, k) {
                    (2, "Thumbstick1" | "Thumbstick2") => {
                        let [x, y] = if blocked(k) {
                            [0.; 2]
                        } else {
                            stick(ctx, &b, analog(k))
                        };
                        v = [x, y, 0.];
                        bound = true;
                    }
                    (0 | 1, _)
                        if !matches!(
                            k,
                            "PitchRate"
                                | "YawRate"
                                | "RollRate"
                                | "PitchTilt"
                                | "RollTilt"
                                | "MouseWheel"
                                | "TouchPinch"
                        ) =>
                    {
                        let p = if active { pressure(k) } else { 0. };
                        v[0] = if kind == 0 && matches!(k, "ButtonL2" | "ButtonR2") {
                            if trigger(ctx, &b, p) {
                                1.
                            } else {
                                0.
                            }
                        } else {
                            p
                        };
                        bound = true;
                    }
                    _ => {}
                }
                if sink && active && bound {
                    claims.push(k);
                }
                relevant |= bound && changed == k && !blocked(k);
            }
            if kind > 0 {
                for (field, axis, sign) in [
                    ("Up", if kind == 1 { 0 } else { 1 }, 1.),
                    ("Down", if kind == 1 { 0 } else { 1 }, -1.),
                    ("Left", 0, -1.),
                    ("Right", 0, 1.),
                    ("Forward", 2, -1.),
                    ("Backward", 2, 1.),
                ]
                .into_iter()
                .take(2 * kind as usize)
                {
                    let Some(k) = key(ctx, &b, field).filter(|k| *k != "None") else {
                        continue;
                    };
                    composite = true;
                    if sink && active {
                        claims.push(k);
                    }
                    relevant |= changed == k && !blocked(k);
                    v[axis] += sign * pressure(k);
                }
            }
            relevant |= modified && (bound || composite);
            if !active || v == [0.; 3] {
                continue;
            }
            let scale = world::stored_property(ctx, &b, "Scale")
                .and_then(|n| n.as_f64())
                .unwrap_or(1.);
            match kind {
                1 => v[0] *= scale,
                2 => {
                    let Some([x, y]) = scaled(ctx, &b, [v[0], v[1]], scale, composite) else {
                        continue;
                    };
                    v = [x, y, 0.];
                }
                3 => {
                    let Some(x) = scaled(ctx, &b, v, scale, composite) else {
                        continue;
                    };
                    v = x;
                }
                _ => {}
            }
            let n = v.iter().map(|x| x * x).sum::<f64>();
            if n > strength && n.is_finite() {
                best = v;
                strength = n;
            }
        }
        for k in claims {
            consumed.entry(k).or_insert(priority);
        }
        if !relevant {
            continue;
        }
        let next = match kind {
            0 => json!(strength > 0.),
            1 => json!(best[0]),
            2 => json!({"$vector2":&best[..2]}),
            _ => json!({"$vector3":best}),
        };
        if !repeat && read_state(ctx, &id).ok().as_ref() == Some(&next) {
            continue;
        }
        if let Ok(value) = write_state(ctx, &id, kind, next) {
            fired.push((id, value));
        }
    }
    fired
}
