//! Sparse Mass observers for local edits; receipt notifications are planned in order.
use super::*;
use crate::rust_host::signals;
use std::collections::HashMap;
type Key = (usize, Rc<str>);
struct Watch {
    world: Weak<RefCell<world::World>>,
    last: Option<f64>,
}
#[derive(Default)]
struct Watches {
    entries: HashMap<Key, Watch>,
    refreshing: bool,
    inputs: Option<Inputs>,
}

// A single VM normally observes one world. The cursor covers part edits;
// header and catalog changes can also change inherited material density.
struct Inputs {
    uid: u64,
    headers: world::HeaderMark,
    cursor: world::SyncCursor,
    materials: crate::rust_host::material_history::MaterialHistory,
}
impl Inputs {
    fn capture(w: &world::World) -> Self {
        Self {
            uid: w.uid,
            headers: w.nodes.header_mark(),
            cursor: w.nodes.sync_cursor(),
            materials: w.material_history.clone(),
        }
    }
    fn dirty(&self, w: &world::World, watched: usize) -> Option<std::collections::HashSet<String>> {
        if self.uid != w.uid || self.headers != w.nodes.header_mark()
            || !self.materials.shared_with(&w.material_history)
        {
            return None;
        }
        let mut ids = std::collections::HashSet::new();
        let mut all = false;
        let known = w.nodes.general_changes_since(self.cursor, |id| {
            if all || ids.contains(id) { return; }
            if matches!(w.nodes.class_name(id), Some("MaterialService" | "MaterialVariant") | None)
                || ids.len() >= watched.min(256)
            {
                all = true;
            } else {
                ids.insert(id.to_owned());
            }
        });
        (known && !all).then_some(ids)
    }
}
#[derive(Clone, Default)]
struct Registry(Rc<RefCell<Watches>>);
const LIMIT: usize = 4096;
#[cfg(test)]
thread_local! {
    static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
fn registry(lua: &Lua) -> Registry {
    if let Some(r) = lua.app_data_ref::<Registry>() {
        return r.clone();
    }
    let r = Registry::default();
    lua.set_app_data(r.clone());
    r
}
fn interested(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<bool> {
    Ok(signals::has_receivers(lua, ctx, id, "Changed")?
        || signals::has_receivers(lua, ctx, id, "property:Mass")?)
}
pub(crate) fn watch_signal(lua: &Lua, ctx: &WorldRef, id: &str, signal: &str) -> mlua::Result<()> {
    if !matches!(signal, "Changed" | "property:Mass") || !world::is_a(ctx, id, "BasePart") {
        return Ok(());
    }
    refresh(lua)?;
    let r = registry(lua);
    let token: Key = (Rc::as_ptr(ctx) as usize, Rc::from(id));
    if !r.0.borrow().entries.contains_key(&token) || !interested(lua, ctx, id)? {
        if r.0.borrow().entries.len() >= LIMIT && !r.0.borrow().entries.contains_key(&token) {
            return Err(err("observed Mass limit exceeded"));
        }
        let mut state = r.0.borrow_mut();
        if state.entries.is_empty() {
            state.inputs = Some(Inputs::capture(&ctx.borrow()));
        } else if state.inputs.as_ref().is_some_and(|i| i.uid != ctx.borrow().uid) {
            state.inputs = None;
        }
        state.entries.insert(
            token,
            Watch {
                world: Rc::downgrade(ctx),
                last: part_mass_properties::read(ctx, id).ok(),
            },
        );
    }
    Ok(())
}
fn sweep(
    lua: &Lua,
    only: Option<usize>,
    ids: Option<&std::collections::HashSet<&str>>,
    notify: bool,
) -> mlua::Result<()> {
    let Some(r) = lua.app_data_ref::<Registry>().map(|r| r.clone()) else {
        return Ok(());
    };
    let (entries, dirty, next_inputs) = {
        let mut state = r.0.borrow_mut();
        if state.refreshing || state.entries.is_empty() {
            return Ok(());
        }
        state.refreshing = true;
        // Only a complete sweep may advance the cursor. A receipt can
        // synchronize some watches before the rest have been notified.
        let next = if notify {
            state.entries.values().next().and_then(|watch| watch.world.upgrade())
                .filter(|ctx| state.entries.keys().all(|key| key.0 == Rc::as_ptr(ctx) as usize))
        } else {
            None
        };
        let dirty = next.as_ref().and_then(|ctx| state.inputs.as_ref()
            .and_then(|last| last.dirty(&ctx.borrow(), state.entries.len())));
        let entries = state
            .entries
            .iter()
            .filter(|(k, _)| {
                only.is_none_or(|id| k.0 == id) && ids.is_none_or(|ids| ids.contains(k.1.as_ref()))
            })
            .map(|(k, w)| (k.clone(), w.world.clone()))
            .collect::<Vec<_>>();
        (entries, dirty, next.map(|ctx| Inputs::capture(&ctx.borrow())))
    };
    let result = (|| {
        let mut changed = Vec::new();
        for (key, weak) in entries {
            let Some(ctx) = weak.upgrade() else {
                r.0.borrow_mut().entries.remove(&key);
                continue;
            };
            if !ctx.borrow().nodes.is_live(&key.1) || !interested(lua, &ctx, &key.1)? {
                r.0.borrow_mut().entries.remove(&key);
                continue;
            }
            if dirty.as_ref().is_some_and(|ids| !ids.contains(key.1.as_ref())) { continue; }
            #[cfg(test)]
            READS.with(|n| n.set(n.get() + 1));
            let next = part_mass_properties::read(&ctx, &key.1).ok();
            if let Some(watch) = r.0.borrow_mut().entries.get_mut(&key) {
                if notify && next.is_some() && next != watch.last {
                    changed.push((ctx.clone(), key.1.clone()));
                }
                watch.last = next;
            }
        }
        for (ctx, id) in changed {
            world::emit_property_changed_direct(lua, &ctx, &id, "Mass")?;
        }
        Ok(())
    })();
    let mut state = r.0.borrow_mut();
    state.refreshing = false;
    if notify {
        state.inputs = if result.is_ok() && !state.entries.is_empty() { next_inputs } else { None };
    }
    result
}
pub(crate) fn refresh(lua: &Lua) -> mlua::Result<()> {
    sweep(lua, None, None, true)
}
/// Ordered Mass notifications already cover these parts. An equal direct input
/// must not hide an external material change in the same committed batch.
pub(in crate::rust_host) fn synchronize(
    lua: &Lua,
    ctx: &WorldRef,
    planned: &crate::rust_host::property_events::Receipt<'_>,
) -> mlua::Result<()> {
    if lua.app_data_ref::<Registry>().is_none() {
        return Ok(());
    }
    let ids = planned.mass_ids();
    sweep(lua, Some(Rc::as_ptr(ctx) as usize), Some(&ids), false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn observers_release_disconnected_and_dropped_worlds() {
        let lua = Lua::new();
        let ctx = Rc::new(RefCell::new(
            world::World::from_snapshot(
                &json!({
                    "version":1,"sequence":0,"nodes":[{"id":"p","class_name":"Part","properties":{
                        "Size":{"$vector3":[2,2,2]},"Shape":{"$enum":{"type":"PartType","value":1}},
                        "CustomPhysicalProperties":{"$physical_properties":[1,0.3,0.5,1,1]}
                    }},{"id":"q","class_name":"Part","properties":{"Mass":8}}]
                }),
                None,
            )
            .unwrap(),
        ));
        use crate::rust_host::scheduler;
        let queue = Rc::new(RefCell::new(scheduler::Scheduler::new()));
        scheduler::install(&lua, &queue).unwrap();
        signals::install(&lua, &ctx).unwrap();
        let connect = || {
            signals::connect_owned(
                &lua,
                &ctx,
                "p",
                "property:Mass",
                lua.create_function(|_, (): ()| Ok(())).unwrap(),
                "watch",
                false,
            )
            .unwrap()
        };
        connect();
        refresh(&lua).unwrap();
        assert_eq!(registry(&lua).0.borrow().entries.len(), 1);
        signals::connect_owned(&lua, &ctx, "q", "property:Mass",
            lua.create_function(|_, (): ()| Ok(())).unwrap(), "watch", false).unwrap();
        READS.with(|n| n.set(0));
        refresh(&lua).unwrap();
        ctx.borrow_mut().nodes.pose_data_mut("p").unwrap().local_overrides
            .insert("AssemblyLinearVelocity".into(), json!({"$vector3":[1,0,0]}));
        refresh(&lua).unwrap();
        world::set_engine_property(&ctx, "p", "Transparency", json!(0.5), None).unwrap();
        refresh(&lua).unwrap();
        assert_eq!(READS.with(|n| n.get()), 0);
        world::set_engine_property(&ctx, "p", "Size", json!({"$vector3":[3,2,2]}), None).unwrap();
        refresh(&lua).unwrap();
        assert_eq!(READS.with(|n| n.get()), 1);
        let token: Key = (Rc::as_ptr(&ctx) as usize, Rc::from("p"));
        assert_eq!(registry(&lua).0.borrow().entries[&token].last, Some(12.));
        signals::disconnect_owned(&lua, &ctx, "q", "property:Mass", "watch").unwrap();
        signals::disconnect_owned(&lua, &ctx, "p", "property:Mass", "watch").unwrap();
        refresh(&lua).unwrap();
        assert!(registry(&lua).0.borrow().entries.is_empty());
        connect();
        drop(ctx);
        refresh(&lua).unwrap();
        assert!(registry(&lua).0.borrow().entries.is_empty());
    }
}
