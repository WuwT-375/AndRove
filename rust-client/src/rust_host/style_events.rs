//! Capture only style declarations on instances with connected listeners.
//! A change to one rule may affect several watched properties. Diff their
//! resolved targets after the entire edit, and dispatch without holding
//! any borrow. Animation samples are not new declarations.
use super::{error, world, HashMap, HashSet, Json, Lua, MultiValue, WorldRef};
use crate::rust_host::signals;
use mlua::Result;
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

const ALL: &str = "StyledPropertiesChanged";
type Key = (usize, String);

#[derive(Default)]
struct Listeners(Rc<RefCell<HashMap<Key, Watch>>>);
struct Watch {
    world: Weak<RefCell<world::World>>,
    signals: HashSet<String>,
    last: HashMap<String, Json>,
    stamp: (u64, u64, u64, u64, usize),
}
fn values(ctx: &WorldRef, w: &world::World, id: &str) -> HashMap<String, Json> {
    let Some(class) = w.nodes.class_name(id) else {
        return HashMap::new();
    };
    let mut result = super::styled_props(ctx, w, id);
    result.retain(|name, _| super::at_default(w, id, class, name));
    result
}

pub(in crate::rust_host) fn watch(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> Result<()> {
    if key != ALL && !key.starts_with("styled:") {
        return Ok(());
    }
    refresh(lua)?;
    if lua.app_data_ref::<Listeners>().is_none() {
        lua.set_app_data(Listeners::default());
    }
    let state = lua.app_data_ref::<Listeners>().unwrap().0.clone();
    let mut listeners = state.borrow_mut();
    let index = (Rc::as_ptr(ctx) as usize, id.into());
    if listeners.len() >= 4096 && !listeners.contains_key(&index) {
        return Err(error("observed style property limit exceeded"));
    }
    let entry = listeners.entry(index).or_insert_with(|| {
        let w = ctx.borrow();
        Watch {
            world: Rc::downgrade(ctx),
            signals: HashSet::new(),
            last: values(ctx, &w, id),
            stamp: super::stamp(&w),
        }
    });
    entry.signals.insert(key.to_owned());
    Ok(())
}

pub(in crate::rust_host) fn refresh(lua: &Lua) -> Result<()> {
    let Some(state) = lua.app_data_ref::<Listeners>().map(|l| l.0.clone()) else {
        return Ok(());
    };
    let Ok(mut listeners) = state.try_borrow_mut() else {
        return Ok(());
    };
    let mut notifications = Vec::new();
    let mut result = Ok(());
    listeners.retain(|(_, id), watch| {
        let Some(ctx) = watch.world.upgrade() else {
            return false;
        };
        let w = ctx.borrow();
        if !w.nodes.is_live(id) {
            return false;
        }
        watch
            .signals
            .retain(|key| match signals::has_receivers(lua, &ctx, id, key) {
                Ok(active) => active,
                Err(e) => {
                    result = Err(e);
                    true
                }
            });
        if watch.signals.is_empty() {
            return false;
        }
        let stamp = super::stamp(&w);
        if stamp == watch.stamp {
            return true;
        }
        watch.stamp = stamp;
        let next = values(&ctx, &w, id);
        if watch.last != next {
            for key in &watch.signals {
                if let Some(property) = key.strip_prefix("styled:") {
                    let property = if property == "Transparency"
                        && w.nodes
                            .class_name(id)
                            .is_some_and(|c| world::class_is_a_pub(c, "GuiObject"))
                    {
                        "BackgroundTransparency"
                    } else {
                        property
                    };
                    if watch.last.get(property) == next.get(property) {
                        continue;
                    }
                }
                notifications.push((ctx.clone(), id.clone(), key.clone()));
            }
            watch.last = next;
        }
        true
    });
    drop(listeners);
    result?;
    for (ctx, id, key) in notifications {
        signals::fire(lua, &ctx, &id, &key, MultiValue::new())?;
    }
    Ok(())
}
