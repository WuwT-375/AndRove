//! Only observed properties retain state; rigs without listeners keep no cache.
use super::*;
use crate::rust_host::signals;
type Key = (usize, String, String);
struct Watch {
    world: Weak<RefCell<world::World>>,
    epoch: u64,
    last: Option<Observed>,
}
#[derive(Default)]
struct Watches {
    entries: HashMap<Key, Watch>,
    refreshing: bool,
}
#[derive(Clone, Default)]
struct Registry(Rc<RefCell<Watches>>);
const MAX_WATCHES: usize = 4096;

// Store the components a listener can actually read. Changing the wire
// representation or sub-f32 rounding alone is not a property change.
#[derive(PartialEq)]
enum Observed {
    Vector([f32; 3]),
    Frame([f32; 3], [f32; 9]),
    Partial(Box<Json>),
}

fn observe(ctx: &WorldRef, id: &str, key: &str) -> Option<Observed> {
    let raw = value(ctx, id, key).ok()?;
    if raw.get("$vector3").is_some() {
        if let Ok(v) = vector_json(&raw) {
            return Some(Observed::Vector(v.map(|x| x as f32)));
        }
    } else if let Ok(cf) = crate::rust_host::movement::cframe_from_json(&raw) {
        return Some(Observed::Frame(cf.position.map(|x| x as f32), cf.rotation.map(|x| x as f32)));
    }
    Some(Observed::Partial(Box::new(raw)))
}

fn registry(lua: &Lua) -> Registry {
    if let Some(registry) = lua.app_data_ref::<Registry>() {
        return registry.clone();
    }
    let registry = Registry::default();
    lua.set_app_data(registry.clone());
    registry
}
fn interested(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<bool> {
    Ok(signals::has_listeners(lua, ctx, id, "Changed")?
        || signals::has_listeners(lua, ctx, id, &format!("property:{key}"))?)
}
pub(crate) fn watch_signal(lua: &Lua, ctx: &WorldRef, id: &str, signal: &str) -> mlua::Result<()> {
    if !attachment(ctx, id) && !generator(ctx, id) {
        return Ok(());
    }
    let keys = if signal == "Changed" && generator(ctx, id) {
        GENERATOR_FRAMES.to_vec()
    } else if signal == "Changed" {
        let mut keys = LOCAL.into_iter().chain(WORLD).collect::<Vec<_>>();
        if world::is_a(ctx, id, "Bone") {
            keys.extend(TRANSFORMED);
            keys.push("Transform");
        }
        keys
    } else if let Some(key) = signal
        .strip_prefix("property:")
        .filter(|key| transform_property(ctx, id, key))
    {
        vec![key]
    } else {
        return Ok(());
    };
    refresh(lua)?;
    let registry = registry(lua);
    let namespace = Rc::as_ptr(ctx) as usize;
    let additions = keys
        .iter()
        .filter(|key| {
            !registry
                .0
                .borrow()
                .entries
                .contains_key(&(namespace, id.into(), (**key).into()))
        })
        .count();
    if registry.0.borrow().entries.len() + additions > MAX_WATCHES {
        return Err(err("attachment observed-property limit exceeded"));
    }
    for key in keys {
        let token = (namespace, id.into(), key.into());
        if !registry.0.borrow().entries.contains_key(&token) || !interested(lua, ctx, id, key)? {
            let last = observe(ctx, id, key);
            registry.0.borrow_mut().entries.insert(
                token,
                Watch {
                    world: Rc::downgrade(ctx),
                    epoch: ctx.borrow().nodes.epoch(),
                    last,
                },
            );
        }
    }
    Ok(())
}
pub(crate) fn refresh(lua: &Lua) -> mlua::Result<()> {
    let Some(registry) = lua.app_data_ref::<Registry>().map(|r| r.clone()) else {
        return Ok(());
    };
    let entries = {
        let mut state = registry.0.borrow_mut();
        if state.refreshing || state.entries.is_empty() {
            return Ok(());
        }
        state.refreshing = true;
        state
            .entries
            .iter()
            .map(|(key, w)| (key.clone(), w.world.clone(), w.epoch))
            .collect::<Vec<_>>()
    };
    let result = (|| {
        let mut changes = Vec::new();
        for (key, weak, previous_epoch) in entries {
            let Some(ctx) = weak.upgrade() else {
                registry.0.borrow_mut().entries.remove(&key);
                continue;
            };
            if !ctx.borrow().nodes.is_live(&key.1)
                || !interested(lua, &ctx, &key.1, &key.2)?
            {
                registry.0.borrow_mut().entries.remove(&key);
                continue;
            }
            // Connections can change without a world write, so prune them
            // above even if we can skip the entire parent-frame walk.
            let epoch = ctx.borrow().nodes.epoch();
            if previous_epoch == epoch {
                continue;
            }
            let next = observe(&ctx, &key.1, &key.2);
            let changed = {
                let mut state = registry.0.borrow_mut();
                let watch = state.entries.get_mut(&key).unwrap();
                watch.epoch = epoch;
                if watch.last != next {
                    watch.last = next;
                    true
                } else {
                    false
                }
            };
            if changed {
                changes.push((ctx, key.1, key.2));
            }
        }
        // Baselines for every observer are updated before any waiter is queued.
        for (ctx, id, key) in changes {
            signals::fire(
                lua,
                &ctx,
                &id,
                "Changed",
                MultiValue::from_vec(vec![Value::String(lua.create_string(&key)?)]),
            )?;
            signals::fire(
                lua,
                &ctx,
                &id,
                &format!("property:{key}"),
                MultiValue::new(),
            )?;
        }
        Ok(())
    })();
    registry.0.borrow_mut().refreshing = false;
    result
}
