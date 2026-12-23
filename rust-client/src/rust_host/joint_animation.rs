//! One Animator evaluation commits all Motor6D, Bone and AnimationConstraint
//! targets together.
use super::*;

enum Applied {
    Original(Json),
    Numeric([f64; 3], [f64; 9]),
}

pub(crate) fn apply(
    lua: &Lua,
    ctx: &WorldRef,
    targets: &[(String, CFrameValue)],
    guards: &[String],
) -> mlua::Result<()> {
    if targets.is_empty() {
        return Ok(());
    }
    if targets.len() > LIMIT || guards.len() > LIMIT * 2 {
        return Err(err("animation rig target limit exceeded"));
    }
    let state = state(lua, ctx)?;
    let w = ctx.borrow();
    let numeric = w.numeric_poses();
    let mut frames = Vec::new();
    let mut writes = Vec::new();
    let mut motors = Vec::new();
    // A normal playback plan has already sorted the blends. Strictly
    // increasing IDs prove uniqueness without building a second index.
    // Releases or finger controls can be unsorted; check those in order
    // to keep validation errors and the order of changes identical.
    let ordered = targets.windows(2).all(|pair| pair[0].0 < pair[1].0);
    let mut seen = HashSet::<&str, foldhash::fast::RandomState>::default();
    if !ordered {
        seen.reserve(targets.len());
    }
    for (id, cf) in targets {
        if !ordered && !seen.insert(id) {
            return Err(err("duplicate animation target"));
        }
        let (class, data) = world::live_class_and_data(&w, id)
            .ok_or_else(|| err("pivot receiver is unavailable or destroyed"))?;
        let motor = matches!(class, "Motor6D" | "AnimationConstraint");
        if !motor && !world::class_is_a_pub(class, "Bone") {
            return Err(err("animation target must be Motor6D, Bone or AnimationConstraint"));
        }
        let target = Frame::from_cf(cf)?;
        // Keep unmodified animation targets numerical. A changed motor
        // still remembers its exact old value until the simulation flush.
        let packed = data.and_then(|d| d.local_overrides.packed_matrix("Transform"));
        let previous_applied = || data?.properties.get(MOTOR)?.get("applied").cloned();
        if let Some((p, r)) = packed {
            let old = CFrameValue::new(p, r);
            if Frame::from_cf(&old).is_ok_and(|v| v == target) {
                continue;
            }
            if motor {
                let applied = match previous_applied() {
                    Some(value) => Applied::Original(value),
                    None => Applied::Numeric(p, r),
                };
                motors.push((id.clone(), applied));
            }
        } else {
            let old = world::get_property_from_world(&w, id, "Transform").unwrap_or(Json::Null);
            if Frame::decode(&old).is_ok_and(|v| v == target) {
                continue;
            }
            if motor {
                motors.push((id.clone(), Applied::Original(previous_applied().unwrap_or(old))));
            }
        }
        if numeric {
            frames.push(world::FramePose {
                id: id.clone(), position: target.p, rotation: target.r,
            });
            continue;
        }
        let mut fields = serde_json::Map::with_capacity(1);
        fields.insert("Transform".into(), target.json());
        writes.push(world::PoseWrite {
            id: id.clone(),
            fields,
        });
    }
    drop(w);
    if writes.is_empty() && frames.is_empty() {
        return Ok(());
    }
    {
        let state = state.borrow();
        if state.pending.len() + motors.len() > LIMIT
            && state.pending.len() + motors.iter().filter(|(id, _)| !state.pending.contains(id)).count() > LIMIT
        {
            return Err(err("animation motor batch exceeds 4096 joints"));
        }
    }
    let command = if world::uses_actor_namespace(ctx) {
        let graph = Graph::build(ctx, Scope::Rigid)?;
        let ids = writes.iter().map(|w| w.id.clone()).collect::<Vec<_>>();
        Some(
            json!({"kind":"joint_animation","joints":ids,"guards":guards,"affected":ids,
            "targets":writes.iter().map(|w|json!({"id":w.id,"frame":w.fields["Transform"]})).collect::<Vec<_>>(),
            "fingerprint":solver::fingerprint(ctx,&graph,&ids,guards,false)?}),
        )
    } else {
        None
    };
    let all_motors = frames.len() == motors.len();
    let mut motors = motors.into_iter().peekable();
    let changes = if numeric {
        // Frames and motors are in target order, with Bones omitted from
        // motors. Commit the marker while the detached data is in hand.
        world::apply_animated_transforms(lua, ctx, frames, all_motors, |id, data| {
            if all_motors || motors.peek().is_some_and(|(motor, _)| motor == id) {
                let (motor, applied) = motors.next().unwrap();
                debug_assert_eq!(motor, id);
                mark(data, applied);
                state.borrow_mut().pending.insert(motor);
            }
        })?
    } else {
        world::apply_pose_command(ctx, writes, false, command)?
    };
    // General transactions (including numeric fallback) call no marker
    // hook. Only after successful validation do their motors become pending.
    for (id, applied) in motors {
        mark(ctx.borrow_mut().nodes.animation_data_mut(&id).unwrap(), applied);
        state.borrow_mut().pending.insert(id);
    }
    world::pose_events(lua, ctx, changes)
}

fn mark(data: &mut world::NodeData, applied: Applied) {
    match applied {
        Applied::Numeric(p, r) => data.properties.insert_pending_motor(MOTOR, p, r),
        Applied::Original(value) => {
            let mut marker = serde_json::Map::with_capacity(3);
            marker.insert("applied".into(), value);
            marker.insert("pending".into(), Json::Bool(true));
            marker.insert("source".into(), Json::from(0));
            data.properties.insert(MOTOR.into(), Json::Object(marker));
        }
    }
}
