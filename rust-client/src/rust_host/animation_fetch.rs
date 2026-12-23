//! Yielding clip-provider requests reuse the asset loader and compact cache.
use super::*;
use crate::rust_host::scheduler;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const MAX_PENDING: usize = 32;
const NODES_PER_FRAME: usize = 128;
const BYTES_PER_FRAME: usize = 256 * 1024;

struct Pending {
    world: WorldRef,
    reference: String,
    thread: Option<mlua::Thread>,
    deadline: Instant,
    builder: Option<Builder>,
    evaluator: bool,
    sequence_only: bool,
}
enum Builder {
    Timeline(animation_tree::Builder),
    Graph(Rc<animation_parameters::LocalGraph>, Vec<String>, GraphProgress),
}

#[derive(Default)]
struct GraphProgress {
    outputs: usize,
    wires: usize,
    forward: Vec<usize>,
}

impl Builder {
    fn root(&self) -> &str {
        match self {
            Self::Timeline(tree) => tree.root.as_deref().unwrap(),
            Self::Graph(_, ids, _) => &ids[0],
        }
    }

    fn cleanup_one(&mut self, lua: &Lua, ctx: &WorldRef) -> mlua::Result<bool> {
        match self {
            Self::Timeline(tree) => tree.cleanup_one(lua, ctx),
            Self::Graph(_, ids, _) => {
                if let Some(id) = ids.pop() { world::destroy_instance(lua, ctx, &id)?; }
                Ok(ids.is_empty())
            }
        }
    }

    fn advance(&mut self, lua: &Lua, ctx: &WorldRef) -> mlua::Result<bool> {
        use mlua::ObjectLike as _;
        let (graph, ids, progress) = match self {
            Self::Timeline(tree) => return tree.advance(lua, ctx),
            Self::Graph(graph, ids, progress) => (graph, ids, progress),
        };
        let start = graph.nodes.len()+1;
        // Graph indices group outputs before wires. Instance IDs instead
        // follow authored sibling order, including interleaved outputs.
        let output_slot = |i:usize| start+i+graph.output_offsets.get(i).copied().unwrap_or(0);
        let wire_slot = |i:usize| start+i+if graph.output_offsets.is_empty() {
            graph.outputs.len()
        } else {
            graph.output_offsets.partition_point(|&offset| offset <= i)
        };
        let source_slot = |i:usize| if i < graph.nodes.len() { i+1 } else { output_slot(i-graph.nodes.len()) };
        if ids.is_empty() {
            let root = world::create_animation_graph(lua, ctx, &graph.name,
                graph.properties.clone(), &graph.defaults)?;
            ids.push(world::instance_id(&root).ok_or_else(|| err("invalid graph root"))?);
        } else if ids.len() <= graph.nodes.len() {
            let node = &graph.nodes[ids.len() - 1];
            let (class, props) = if let Some(rig) = &node.rig {
                ("AnimationRigData", animation_tree::rig_properties(rig)?)
            } else if node.pins.is_some() {
                ("AnimationNodeDefinition", node.properties.clone())
            } else {
                ("AnimationValueNodeDefinition", node.properties.clone())
            };
            let value = world::create_initialized_instance(lua, ctx, class, Some(&ids[0]),
                Some((&node.name, props)), Some(&node.attributes))?;
            ids.push(world::instance_id(&value).ok_or_else(|| err("invalid graph node"))?);
            if let Some(rows) = node.rig.as_ref().and_then(|rig| rig.get("authored_joints")) {
                crate::rust_host::engine_methods::restore_rig(lua, ids.last().unwrap(), rows)?;
            }
            if let (Some(pins), Value::UserData(ud)) = (&node.pins, value) {
                ud.call_method::<()>("SetOrderedInputPinNames", lua.create_sequence_from(pins.iter().cloned())?)?;
            }
        } else if progress.outputs < graph.outputs.len() && output_slot(progress.outputs)==ids.len() {
            let output = &graph.outputs[progress.outputs];
            let value = world::create_initialized_instance(lua, ctx, "AnimationValueOutputDefinition",
                Some(&ids[output.parent+1]),
                Some((&output.name, serde_json::Map::new())), Some(&output.attributes))?;
            ids.push(world::instance_id(&value).ok_or_else(|| err("invalid value output"))?);
            progress.outputs += 1;
        } else if let Some(link) = graph.links.get(progress.wires) {
            let source = match link.source.map(source_slot) {
                Some(i) if i < ids.len() => json!({"$ref":ids[i]}),
                Some(_) => {
                    progress.forward.push(progress.wires);
                    Json::Null
                }
                None => Json::Null,
            };
            let target = if link.target < graph.nodes.len() { link.target+1 }
                else { wire_slot(link.target-graph.nodes.len()-graph.outputs.len()) };
            let props = serde_json::Map::from_iter([("Value".into(), source)]);
            let value = world::create_initialized_instance(lua, ctx, "ObjectValue",
                Some(&ids[target]), Some((&link.name, props)), Some(&link.attributes))?;
            ids.push(world::instance_id(&value).ok_or_else(|| err("invalid pose connection"))?);
            progress.wires += 1;
        } else if let Some(i) = progress.forward.pop() {
            let source = source_slot(graph.links[i].source.unwrap());
            world::set_property(lua,ctx,&ids[wire_slot(i)],"Value",json!({"$ref":ids[source]}))?;
        }
        Ok(ids.len() == start + graph.outputs.len() + graph.links.len() && progress.forward.is_empty())
    }
}
#[derive(Default)]
struct State {
    pending: VecDeque<Pending>,
}
type StateRef = Rc<RefCell<State>>;

fn state(lua: &Lua) -> StateRef {
    if let Some(state) = lua.app_data_ref::<StateRef>() {
        return state.clone();
    }
    let state = Rc::new(RefCell::new(State::default()));
    lua.set_app_data(state.clone());
    state
}

fn getter(lua: &Lua, ctx: &WorldRef, id: &str, class: &str, evaluator: bool) -> mlua::Result<Option<Value>> {
    if !world::is_a(ctx, id, class) {
        return Ok(None);
    }
    let weak = Rc::downgrade(ctx);
    let iid = id.to_owned();
    let sequence_only = class == "KeyframeSequenceProvider";
    let begin = lua.create_function(move |lua, (receiver, reference): (Value, Value)| {
        let ctx = weak.upgrade().ok_or_else(|| err("world was released"))?;
        if !world::instance_belongs_to(&receiver, &ctx)
            || world::instance_id(&receiver).as_deref() != Some(&iid)
        {
            return Err(err(
                "animation provider method requires its original receiver",
            ));
        }
        if !ctx.borrow().nodes.get(&iid).is_some_and(|node| !node.destroyed) {
            return Err(err("animation provider was destroyed"));
        }
        if evaluator {
            crate::rust_host::reflection::check_method_capability(lua, "AnimationClipProvider", "GetClipEvaluatorAsync")?;
            world::require_serial(lua, &ctx, "GetClipEvaluatorAsync")?;
            #[cfg(test)]
            world::note_dispatch(&ctx, &iid, "GetClipEvaluatorAsync");
        }
        let Value::String(reference) = reference else {
            return Err(err("animation asset ID must be a string"));
        };
        let reference = reference.to_str()?.to_owned();
        if reference.is_empty() || reference.len() > 512 {
            return Err(err("invalid animation asset reference"));
        }
        let state = state(lua);
        if state.borrow().pending.len() >= MAX_PENDING {
            return Err(err("too many pending animation results"));
        }
        let requested = {
            let mut store = ensure_store(lua);
            if (sequence_only || evaluator) && store.local_graphs.contains_key(&reference) {
                return Err(err("Expected a keyframe sequence, got an animation graph"));
            }
            if let Some(failure) = store.animation_errors.get(&reference) {
                return Err(err(failure));
            }
            let requested = request_animation(&mut store, &ctx, &reference);
            // Existing requests and cached clips still work at capacity.
            // A rejected request has no producer to wake a parked coroutine.
            if !requested && !store.knows_animation(&reference) {
                return Err(err("animation asset request limit exceeded"));
            }
            requested
        };
        if requested {
            content_status::publish(lua, &ctx, &reference, content_status::Status::Loading)?;
        }
        let thread = lua.current_thread();
        scheduler::park(lua, &thread)?;
        state.borrow_mut().pending.push_back(Pending {
            world: ctx,
            reference,
            thread: Some(thread),
            deadline: Instant::now() + Duration::from_secs(60),
            builder: None,
            evaluator,
            sequence_only,
        });
        Ok(())
    })?;
    let factory: mlua::Function = lua.load(r#"
        return function(begin)
            return function(self, reference)
                if not coroutine.isyieldable() then error('animation loading requires a yieldable coroutine', 2) end
                begin(self, reference)
                local ok, result = coroutine.yield()
                if ok ~= true then error(tostring(result or 'animation loading failed'), 2) end
                return result
            end
        end
    "#).set_name("=[C]").eval()?;
    Ok(Some(Value::Function(
        factory.call::<mlua::Function>(begin)?,
    )))
}
fn get_clip(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<Value>> {
    getter(lua, ctx, id, "AnimationClipProvider", false)
}
fn get_evaluator(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<Value>> {
    getter(lua, ctx, id, "AnimationClipProvider", true)
}
fn get_sequence(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<Value>> {
    getter(lua, ctx, id, "KeyframeSequenceProvider", false)
}
pub(super) fn install(ctx: &WorldRef) {
    world::register_getter(ctx, "GetAnimationClipAsync", get_clip);
    world::register_getter(ctx, "GetClipEvaluatorAsync", get_evaluator);
    world::register_getter(ctx, "GetKeyframeSequenceAsync", get_sequence);
}

fn fail(lua: &Lua, pending: &mut Pending, reason: &str) -> mlua::Result<()> {
    if let Some(thread) = pending
        .thread
        .take()
        .filter(|t| scheduler::is_waiting(lua, t))
    {
        scheduler::resume(
            lua,
            thread,
            MultiValue::from_vec(vec![
                Value::Boolean(false),
                Value::String(lua.create_string(reason)?),
            ]),
        )?;
    }
    Ok(())
}

pub(super) fn step(lua: &Lua) -> mlua::Result<()> {
    let Some(state) = lua.app_data_ref::<StateRef>().map(|s| s.clone()) else {
        return Ok(());
    };
    let mut queue = std::mem::take(&mut state.borrow_mut().pending);
    let mut measured = None;
    let mut waiting = 0;
    let outcome = (|| {
        for _ in 0..NODES_PER_FRAME {
            let Some(mut pending) = queue.pop_front() else {
                break;
            };
            if pending
                .thread
                .as_ref()
                .is_some_and(|t| !scheduler::is_waiting(lua, t))
            {
                pending.thread = None;
            }
            if pending.thread.is_some() && Instant::now() >= pending.deadline {
                fail(lua, &mut pending, "animation result timed out")?;
            }
            if pending.thread.is_some() && pending.builder.is_none() {
                let (clip, failure, graph) = {
                    let store = ensure_store(lua);
                    (
                        store.animation_clips.get(&pending.reference).cloned(),
                        store.animation_errors.get(&pending.reference).cloned(),
                        store.local_graphs.get(&pending.reference).cloned(),
                    )
                };
                if let Some(graph) = graph {
                    pending.builder = Some(Builder::Graph(graph, Vec::new(), GraphProgress::default()));
                } else if let Some(failure) = failure {
                    fail(lua, &mut pending, &failure)?;
                } else if let Some(clip) = clip {
                    if pending.evaluator {
                        let evaluator = animation_evaluation::evaluator(lua, clip)?;
                        scheduler::resume(lua, pending.thread.take().unwrap(),
                            MultiValue::from_vec(vec![Value::Boolean(true), evaluator]))?;
                        waiting = 0;
                        continue;
                    }
                    match animation_tree::Builder::for_provider(clip, pending.sequence_only) {
                        Ok(builder) => pending.builder = Some(Builder::Timeline(builder)),
                        Err(error) => fail(lua, &mut pending, &error.to_string())?,
                    }
                } else {
                    queue.push_back(pending);
                    waiting += 1;
                    if waiting >= queue.len() {
                        break;
                    }
                    continue;
                }
            }
            let Some(builder) = &mut pending.builder else {
                waiting = 0;
                continue;
            };
            // Deadlines and cancellation above still run when unrelated effects
            // fill the frame. Only construction and cleanup consume this budget.
            // Keep idle frames compact. Only builders append mutations, so
            // measure the frame once, when the first builder becomes ready.
            if measured.is_none() {
                world::expand_frame_poses(&pending.world);
                measured = Some(crate::json_bounds::serialized_len(&pending.world.borrow().effects)
                    .map_err(mlua::Error::external)?);
            }
            let bytes = measured.as_mut().unwrap();
            if *bytes + 72 * 1024 > BYTES_PER_FRAME {
                queue.push_back(pending);
                waiting += 1;
                if waiting >= queue.len() {
                    break;
                }
                continue;
            }
            waiting = 0;
            let done = if pending.thread.is_none() {
                builder.cleanup_one(lua, &pending.world)?
            } else {
                match builder.advance(lua, &pending.world) {
                    Ok(true) => {
                        let result =
                            world::instance(lua, &pending.world, builder.root())?;
                        scheduler::resume(
                            lua,
                            pending.thread.take().unwrap(),
                            MultiValue::from_vec(vec![Value::Boolean(true), result]),
                        )?;
                        true
                    }
                    Ok(false) => false,
                    Err(error) => {
                        fail(lua, &mut pending, &error.to_string())?;
                        false
                    }
                }
            };
            if let Some(row) = pending
                .world
                .borrow()
                .effects
                .get("mutations")
                .and_then(Json::as_array)
                .and_then(|rows| rows.last())
            {
                *bytes += crate::json_bounds::encoded_len(row) + 1;
            }
            if !done {
                queue.push_back(pending);
            }
        }
        Ok(())
    })();
    state.borrow_mut().pending.append(&mut queue);
    outcome
}

#[cfg(test)]
#[path = "animation_fetch_tests.rs"]
mod tests;
