//! Legacy numeric event wiring. Read the receiver's Source directly so
//! cloning and snapshot references do not require a parallel connection map.
use super::{
    signals,
    world::{self, WorldRef},
};
use mlua::{Lua, MultiValue, Result, Value};
use serde_json::{json, Value as Json};
use std::collections::{BTreeSet, HashMap};

const EVENT: &str = "CustomEvent";
const RECEIVER: &str = "CustomEventReceiver";
const CURRENT: &str = "PersistedCurrentValue";

struct Watched;

pub(super) fn watch(lua: &Lua, key: &str) {
    if matches!(
        key,
        "ReceiverConnected"
            | "ReceiverDisconnected"
            | "EventConnected"
            | "EventDisconnected"
            | "SourceValueChanged"
    ) {
        lua.set_app_data(Watched);
    }
}

// Preserve unresolved references as well as live edges. The committed world
// alone cannot tell whether a source existed at a particular receipt row.
// Replay after a successful commit rather than queuing callbacks during
// validation or copying every receiver for every value change.
#[derive(Default)]
pub(super) struct Replay {
    sources: HashMap<String, String>,
    attached: HashMap<String, BTreeSet<String>>,
    values: HashMap<String, f64>,
    first: u64,
}

impl Replay {
    pub(super) fn prepare(lua: &Lua, ctx: &WorldRef, rows: &[Json], first: u64) -> Option<Self> {
        if lua.app_data_ref::<Watched>().is_none() {
            return None;
        }
        let mut replay = Self {
            first,
            ..Self::default()
        };
        let mut relevant = false;
        for row in rows {
            if !replay.accept(row) {
                continue;
            }
            if matches!(row["kind"].as_str(), Some("create" | "remove" | "destroy")) {
                relevant = true;
                break;
            }
            let Some(id) = row["id"].as_str() else {
                continue;
            };
            let key = match ctx.borrow().nodes.class_name(id) {
                Some(EVENT) => CURRENT,
                Some(RECEIVER) => "Source",
                _ => continue,
            };
            if super::property_events::fields(row).contains_key(key) {
                relevant = true;
                break;
            }
        }
        if !relevant {
            return None;
        }
        for id in ctx.borrow().nodes.class_ids(EVENT) {
            let value = current(ctx, &id);
            replay.values.insert(id, value);
        }
        for id in ctx.borrow().nodes.class_ids(RECEIVER) {
            if let Some(src) = world::stored_property(ctx, &id, "Source")
                .as_ref()
                .and_then(world::ref_id)
            {
                replay.sources.insert(id.clone(), src.clone());
                replay.attached.entry(src).or_default().insert(id);
            }
        }
        Some(replay)
    }

    fn accept(&self, row: &Json) -> bool {
        (super::property_events::relevant(row)
            || match row["kind"].as_str() {
                Some("create") => {
                    matches!(row["node"]["class_name"].as_str(), Some(EVENT | RECEIVER))
                }
                Some("destroy" | "remove") => true,
                _ => false,
            })
            && row["sequence"].as_u64().is_none_or(|n| n > self.first)
    }

    fn link(&mut self, lua: &Lua, ctx: &WorldRef, id: &str, new: &Json) -> Result<()> {
        let old = self.sources.remove(id);
        let next = world::ref_id(new);
        if let Some(src) = old.as_ref() {
            if let Some(set) = self.attached.get_mut(src) {
                set.remove(id);
            }
            if old != next && self.values.contains_key(src) {
                fire(lua, ctx, src, "ReceiverDisconnected", id)?;
                fire(lua, ctx, id, "EventDisconnected", src)?;
            }
        }
        if let Some(src) = next {
            self.sources.insert(id.into(), src.clone());
            self.attached
                .entry(src.clone())
                .or_default()
                .insert(id.into());
            if old.as_ref() != Some(&src) && self.values.contains_key(&src) {
                fire(lua, ctx, &src, "ReceiverConnected", id)?;
                fire(lua, ctx, id, "EventConnected", &src)?;
            }
        }
        Ok(())
    }

    pub(super) fn publish(
        &mut self,
        lua: &Lua,
        ctx: &WorldRef,
        row: &Json,
        destroyed: &[String],
    ) -> Result<()> {
        if !self.accept(row) {
            return Ok(());
        }
        for id in destroyed {
            if self.values.remove(id).is_some() {
                for receiver in self.attached.get(id).into_iter().flatten() {
                    if ctx.borrow().nodes.is_live(receiver) {
                        fire(lua, ctx, receiver, "EventDisconnected", id)?;
                    }
                }
            } else if let Some(src) = self.sources.remove(id) {
                if let Some(set) = self.attached.get_mut(&src) {
                    set.remove(id);
                }
                if self.values.contains_key(&src) && ctx.borrow().nodes.is_live(&src) {
                    fire(lua, ctx, &src, "ReceiverDisconnected", id)?;
                }
            }
        }
        if row["kind"] == "create" {
            let node = &row["node"];
            let Some(id) = node["id"].as_str() else {
                return Ok(());
            };
            let props = &node["properties"];
            if node["class_name"] == RECEIVER {
                self.link(lua, ctx, id, &props["Source"])?;
            } else if self
                .values
                .insert(id.into(), props[CURRENT].as_f64().unwrap_or_default())
                .is_none()
            {
                for r in self.attached.get(id).into_iter().flatten() {
                    fire(lua, ctx, id, "ReceiverConnected", r)?;
                    fire(lua, ctx, r, "EventConnected", id)?;
                }
            }
            return Ok(());
        }
        let Some(id) = row["id"].as_str() else {
            return Ok(());
        };
        if let Some(old) = self.values.get_mut(id) {
            if let Some(n) = super::property_events::fields(row)
                .get(CURRENT)
                .and_then(|v| v.as_f64())
            {
                if *old != n {
                    *old = n;
                    for receiver in self.attached.get(id).into_iter().flatten() {
                        signals::fire(
                            lua,
                            ctx,
                            receiver,
                            "SourceValueChanged",
                            MultiValue::from_vec(vec![Value::Number(n)]),
                        )?;
                    }
                }
            }
        } else if ctx.borrow().nodes.live_class_name(id) == Some(RECEIVER) {
            if let Some(new) = super::property_events::fields(row).get("Source") {
                self.link(lua, ctx, id, new)?;
            }
        }
        Ok(())
    }
}

fn event(ctx: &WorldRef, v: &Json) -> Option<String> {
    world::ref_id(v).filter(|id| ctx.borrow().nodes.live_class_name(id) == Some(EVENT))
}

fn source(ctx: &WorldRef, id: &str) -> Option<String> {
    event(ctx, &world::get_property(ctx, id, "Source").ok()?)
}

fn receivers(ctx: &WorldRef, id: &str) -> Vec<String> {
    let mut ids = ctx.borrow().nodes.class_ids(RECEIVER);
    ids.retain(|r| ctx.borrow().nodes.is_live(r) && source(ctx, r).as_deref() == Some(id));
    ids
}

fn current(ctx: &WorldRef, id: &str) -> f64 {
    world::stored_property(ctx, id, CURRENT)
        .and_then(|v| v.as_f64())
        .unwrap_or_default()
}

fn fire(lua: &Lua, ctx: &WorldRef, id: &str, key: &str, other: &str) -> Result<()> {
    signals::fire(
        lua,
        ctx,
        id,
        key,
        MultiValue::from_vec(vec![world::instance(lua, ctx, other)?]),
    )
}

pub(super) fn changed(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    old: Option<&Json>,
    new: &Json,
) -> Result<()> {
    let before = old.and_then(|v| event(ctx, v));
    let after = event(ctx, new);
    if before == after {
        return Ok(());
    }
    if let Some(src) = before {
        fire(lua, ctx, &src, "ReceiverDisconnected", id)?;
        fire(lua, ctx, id, "EventDisconnected", &src)?;
    }
    if let Some(src) = after {
        fire(lua, ctx, &src, "ReceiverConnected", id)?;
        fire(lua, ctx, id, "EventConnected", &src)?;
    }
    Ok(())
}

pub(super) fn destroying(
    lua: &Lua,
    ctx: &WorldRef,
    removed: &std::collections::HashSet<String>,
) -> Result<()> {
    let ids = {
        let w = ctx.borrow();
        // Only removing a source needs a reverse lookup. Removing individual
        // receivers must not rescan all the other receivers in the world.
        if removed
            .iter()
            .any(|id| w.nodes.class_name(id) == Some(EVENT))
        {
            w.nodes.class_ids(RECEIVER)
        } else {
            removed
                .iter()
                .filter(|id| w.nodes.class_name(id) == Some(RECEIVER))
                .cloned()
                .collect()
        }
    };
    for id in ids {
        let Some(src) = source(ctx, &id) else {
            continue;
        };
        if removed.contains(&id) {
            if !removed.contains(&src) {
                fire(lua, ctx, &src, "ReceiverDisconnected", &id)?;
            }
        } else if removed.contains(&src) {
            world::set_engine_property(ctx, &id, "Source", Json::Null, None)?;
            fire(lua, ctx, &id, "EventDisconnected", &src)?;
            world::emit_property_changed_direct(lua, ctx, &id, "Source")?;
        }
    }
    Ok(())
}

pub(super) fn install(ctx: &WorldRef) {
    world::register_method(ctx, RECEIVER, "GetCurrentValue", |_, ctx, id, _| {
        let value = source(ctx, id).map_or(0., |src| current(ctx, &src));
        Ok(MultiValue::from_vec(vec![Value::Number(value)]))
    });
    world::register_method(ctx, EVENT, "GetAttachedReceivers", |lua, ctx, id, _| {
        let ids = receivers(ctx, id);
        let list = lua.create_table_with_capacity(ids.len(), 0)?;
        for r in ids {
            list.raw_push(world::instance(lua, ctx, &r)?)?;
        }
        Ok(MultiValue::from_vec(vec![Value::Table(list)]))
    });
    world::register_method(ctx, EVENT, "SetValue", |lua, ctx, id, args| {
        let value = lua
            .coerce_number(args.front().cloned().unwrap_or_default())?
            .map(|n| n as f32)
            .filter(|n| n.is_finite())
            .ok_or_else(|| mlua::Error::RuntimeError("SetValue expects a finite number".into()))?
            as f64;
        if current(ctx, id) != value {
            world::set_engine_property(ctx, id, CURRENT, json!(value), None)?;
            for r in receivers(ctx, id) {
                signals::fire(
                    lua,
                    ctx,
                    &r,
                    "SourceValueChanged",
                    MultiValue::from_vec(vec![Value::Number(value)]),
                )?;
            }
        }
        Ok(MultiValue::new())
    });
}
