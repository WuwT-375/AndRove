//! Sample one active target after root and Actor edits have committed.
use super::*;
use std::cell::RefCell;

#[derive(PartialEq)]
enum Sample {
    Received,
    Override {
        pose: Option<([f64; 3], [f64; 9])>,
        workspace: Option<String>,
        revision: u64,
    },
}

#[derive(Clone, Copy)]
enum Binding {
    Waiting([f64; 3]),
    Unsent([f64; 3]),
    Done,
}

struct Watch {
    humanoid: String,
    part: String,
    sequence: u64,
    received: bool,
    origin_only: bool,
    binding: Cell<Binding>,
    last: RefCell<Sample>,
}
#[derive(Default)]
struct State(RefCell<Option<Rc<Watch>>>);
pub(super) fn install(lua: &Lua) { lua.set_app_data(State::default()); }

pub(super) fn accepted(lua: &Lua, ctx: &WorldRef, intent: &Json, sequence: u64) {
    if world::uses_actor_namespace(ctx) { return; }
    let Some(player) = ctx.borrow().snapshot["local_player"].as_str().map(str::to_owned) else { return; };
    let Some(character) = property(ctx, &player, "Character").ok()
        .and_then(|v| v["$ref"].as_str().map(str::to_owned)) else { return; };
    let Some(id) = intent["instance_id"].as_str() else { return; };
    if id != player && (ctx.borrow().nodes.parent(id).flatten().as_deref() != Some(&character)
        || !world::is_a(ctx, id, "Humanoid")) { return; }
    let state = lua.app_data_ref::<State>().unwrap();
    match intent["kind"].as_str() {
        Some("MoveTo") => {
            *state.0.borrow_mut() = intent["part_id"].as_str().map(|part| Rc::new(Watch {
                humanoid: id.into(), part: part.into(), sequence,
                origin_only: intent["pending_rotation"] != true && intent["vector"].as_array()
                    .is_some_and(|v| v.len() == 3 && v.iter().all(|x| x.as_f64() == Some(0.))),
                binding: Cell::new(if intent["pending_rotation"] == true {
                    serde_json::from_value(intent["vector"].clone())
                        .map(Binding::Waiting).unwrap_or(Binding::Done)
                } else { Binding::Done }),
                received: ctx.borrow().nodes.get(part).is_some_and(|node| node.server_owned),
                last: RefCell::new(Sample::Received),
            }));
        }
        Some("Move" | "CancelMoveTo") => { state.0.borrow_mut().take(); }
        _ => {}
    }
}

fn workspace(ctx: &WorldRef, id: &str) -> Option<String> {
    let root = crate::rust_host::joint_graph::world_root(ctx, id)?;
    (ctx.borrow().nodes.class_name(&root) == Some("Workspace")).then_some(root)
}

pub(crate) fn flush(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    let Some(state) = lua.app_data_ref::<State>() else { return Ok(()); };
    let Some(watch) = state.0.borrow().clone() else { return Ok(()); };
    drop(state);
    let player = ctx.borrow().snapshot["local_player"].as_str().map(str::to_owned);
    let character = player.as_deref().and_then(|p| property(ctx,p,"Character").ok())
        .and_then(|v| v["$ref"].as_str().map(str::to_owned));
    let finished = property(ctx, &watch.humanoid, "__HumanoidMoveToFeedback").ok()
        .and_then(|v| v.as_u64()).is_some_and(|s| s >= watch.sequence);
    if finished || character.is_none() || !ctx.borrow().nodes.is_live(&watch.humanoid)
        || ctx.borrow().nodes.parent(&watch.humanoid).flatten() != character {
        lua.app_data_ref::<State>().unwrap().0.borrow_mut().take();
        return Ok(());
    }
    // A pose can be coalesced, but the first valid rotation cannot.
    let full = remaining_intents(lua, ctx) == 0;
    let waiting = matches!(watch.binding.get(), Binding::Waiting(_));
    if full && !waiting { return Ok(()); }
    let expected = workspace(ctx, character.as_deref().unwrap());
    let actual = workspace(ctx, &watch.part);
    let live = ctx.borrow().nodes.is_live(&watch.part);
    let available = live && actual.is_some() && actual == expected;
    // Keep the VM's resolved split pose until a full frame catches up.
    // Prediction can also read newer components between these samples.
    let use_received = available && watch.received
        && world::raw_property_origin(ctx, &watch.part, "CFrame").ok().as_deref() != Some("local")
        && crate::rust_host::geometry::pose_components(&ctx.borrow(), &watch.part, true) == (false, false)
        && (world::get_property(ctx, &watch.part, "CFrame").is_ok()
            || world::get_property(ctx, &watch.part, "Position").is_err());
    // Bind the offset and report the override from the same validated pose.
    let frame = if available && (!use_received || waiting) {
        sample_walk_pose(ctx, &watch.part, watch.origin_only)
            .filter(|(p,_)| p.iter().all(|x| x.is_finite() && x.abs()<1e9))
            .and_then(|(p,r)| Some((p,r?)))
    } else { None };
    if let (Binding::Waiting(delta), Some((_, rotation))) = (watch.binding.get(), frame) {
        let offset = crate::movement_math::part_offset(&rotation, delta);
        world::set_engine_property(ctx, &watch.humanoid, "WalkToPoint", json!({"$vector3":offset}), None)?;
        watch.binding.set(Binding::Unsent(offset));
    }
    if full { return Ok(()); }
    let saved = if use_received {
        Sample::Received
    } else {
        let revision = ["CFrame","ReplicationPV","Position","Orientation","Rotation"].iter()
            .filter_map(|key| world::get_property_revision(ctx,&watch.part,key)).max().unwrap_or(0);
        Sample::Override { pose: frame, workspace: expected, revision }
    };
    if saved == *watch.last.borrow() && !matches!(watch.binding.get(), Binding::Unsent(_)) {
        return Ok(());
    }
    let mut sample = match &saved {
        Sample::Received => json!({"use_received":true}),
        Sample::Override { pose, workspace, revision } => {
            let frame = pose.map(|(p,r)| encode_frame(&CFrameValue::new(p,r)));
            json!({"use_received":false,"cframe":frame,"received":watch.received,
                "workspace_id":workspace,"pose_revision":revision})
        }
    };
    sample["kind"] = json!("MoveToTarget");
    sample["instance_id"] = json!(watch.humanoid);
    sample["part_id"] = json!(watch.part);
    sample["request_sequence"] = json!(watch.sequence);
    sample["received_sequence"] = json!(ctx.borrow().sequence);
    if let Binding::Unsent(offset) = watch.binding.get() {
        sample["bound_offset"] = json!(offset);
    }
    queue_intent(lua, ctx, sample)?;
    if matches!(watch.binding.get(), Binding::Unsent(_)) {
        watch.binding.set(Binding::Done);
    }
    *watch.last.borrow_mut() = saved;
    Ok(())
}
