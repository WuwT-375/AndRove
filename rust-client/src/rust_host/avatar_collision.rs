//! Single-collider masks follow parts across local and received hierarchy changes.
use super::world::{self, WorldRef};
use mlua::{Function, Lua, Result, Value};
use serde_json::Value as Json;
use std::collections::{HashMap, HashSet};

const KEYS: [&str; 3] = ["CanCollide", "CanTouch", "CanQuery"];
struct Rig {
    humanoid: String,
    collider: String,
    detect: bool,
    original: HashMap<String, [bool; 3]>,
}
#[derive(Default)]
struct Rigs(HashMap<String, Rig>);

fn flags(ctx: &WorldRef, id: &str) -> [bool; 3] {
    KEYS.map(|key| {
        world::get_property(ctx, id, key)
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
    })
}

#[derive(Default)]
pub(super) struct Receipt {
    hierarchy: HashSet<String>,
    owners: HashSet<String>,
    changed: HashMap<String, ([bool; 3], [bool; 3])>,
    created: HashSet<String>,
}

impl Rigs {
    fn owner<'a, 'b>(
        &'a self,
        w: &'b world::World,
        mut cursor: Option<&'b str>,
    ) -> Option<&'a str> {
        for _ in 0..256 {
            let key = cursor?;
            if let Some((model, _)) = self.0.get_key_value(key) {
                return Some(model);
            }
            cursor = w.nodes.ancestry_ref(key)?.2;
        }
        None
    }
}

// Snapshot only the keys a received write will replace. No rig state is
// mutated until the world's delta transaction has successfully committed.
pub(super) fn prepare(
    lua: &Lua,
    ctx: &WorldRef,
    actions: &[Json],
    sequence: u64,
) -> Option<Receipt> {
    let rigs = lua.app_data_ref::<Rigs>()?;
    if rigs.0.is_empty() {
        return None;
    }
    let mut update = Receipt::default();
    for action in actions {
        if action["sequence"].as_u64().unwrap_or(0) <= sequence {
            continue;
        }
        match action["kind"].as_str() {
            Some("create") => {
                if let Some(id) = action["node"]["id"].as_str() {
                    update.hierarchy.insert(id.to_owned());
                    update.created.insert(id.to_owned());
                }
            }
            Some("destroy" | "remove") => {
                if let Some(id) = action["id"].as_str() {
                    update.hierarchy.insert(id.to_owned());
                }
                for id in action["ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Json::as_str)
                {
                    update.hierarchy.insert(id.to_owned());
                }
            }
            Some("set" | "set_property") => {
                let Some(id) = action["id"].as_str() else {
                    continue;
                };
                let key = action
                    .get("property")
                    .or_else(|| action.get("key"))
                    .and_then(Json::as_str);
                let has = |name: &str| key == Some(name) || action["fields"].get(name).is_some();
                if has("Parent") {
                    update.hierarchy.insert(id.to_owned());
                }
                let mask = KEYS.map(has);
                if mask.contains(&true) {
                    let row = update
                        .changed
                        .entry(id.to_owned())
                        .or_insert_with(|| (flags(ctx, id), [false; 3]));
                    for (dst, src) in row.1.iter_mut().zip(mask) {
                        *dst |= src;
                    }
                }
            }
            _ => {}
        }
    }
    let w = ctx.borrow();
    for id in &update.hierarchy {
        if let Some(owner) = rigs.owner(&w, Some(id)) {
            update.owners.insert(owner.to_owned());
        }
    }
    (!update.hierarchy.is_empty() || !update.changed.is_empty()).then_some(update)
}

impl Receipt {
    pub(super) fn commit(
        mut self,
        lua: &Lua,
        ctx: &WorldRef,
        events: &mut super::property_events::Receipt<'_>,
    ) -> Result<()> {
        let mut affected = HashSet::new();
        let mut pending = Vec::new();
        let mut notifications = Vec::new();
        let mut rigs = lua.app_data_mut::<Rigs>().unwrap();
        let mut targets = HashMap::new();
        let mut saved = HashMap::new();
        let mut released = Vec::new();
        {
            let w = ctx.borrow();
            for id in &self.hierarchy {
                if let Some(owner) = rigs.owner(&w, Some(id)) {
                    self.owners.insert(owner.to_owned());
                }
            }
            for model in &self.owners {
                let Some(rig) = rigs.0.get_mut(model) else {
                    continue;
                };
                if w.nodes.live_parent_str(&rig.collider).as_deref() != Some(model.as_str())
                    || w.nodes.live_parent_str(&rig.humanoid).as_deref() != Some(model.as_str())
                {
                    saved.extend(std::mem::take(&mut rig.original));
                    released.push((model.clone(), rig.humanoid.clone()));
                    continue;
                }
                rig.original.retain(|id, old| {
                    if !w.nodes.is_live(id) {
                        return false;
                    }
                    if self.created.contains(id) {
                        return false;
                    }
                    if !world::is_inside(ctx, id, model) {
                        saved.insert(id.clone(), *old);
                        return false;
                    }
                    true
                });
                for id in world::world_descendants(&w, model) {
                    if id != rig.collider
                        && !rig.original.contains_key(&id)
                        && w.nodes
                            .live_class_name(&id)
                            .is_some_and(|c| world::class_is_a_pub(c, "BasePart"))
                    {
                        targets.insert(id, model.clone());
                    }
                }
            }
            for (model, _) in &released {
                rigs.0.remove(model);
            }
            // Parts staying on the same rig may have independent engine
            // overrides (notably death collisions). Only mask written keys.
            for (id, (previous, mask)) in &self.changed {
                if targets.contains_key(id) || saved.contains_key(id) {
                    continue;
                }
                let Some(model) = rigs.owner(&w, Some(id)).map(str::to_owned) else {
                    continue;
                };
                let rig = rigs.0.get_mut(&model).unwrap();
                if let Some(original) = rig.original.get_mut(id) {
                    let current = flags(ctx, id);
                    let mut visible = current;
                    for (i, value) in [false, !rig.detect, !rig.detect].into_iter().enumerate() {
                        if mask[i] {
                            original[i] = current[i];
                            visible[i] = value;
                        }
                    }
                    affected.insert(id.clone());
                    pending.push((id, current, visible, *previous));
                }
            }
        }
        affected.extend(targets.keys().cloned());
        affected.extend(saved.keys().cloned());
        for id in targets
            .keys()
            .chain(saved.keys().filter(|id| !targets.contains_key(*id)))
        {
            if !ctx.borrow().nodes.is_live(id) || !world::is_a(ctx, id, "BasePart") {
                continue;
            }
            let current = flags(ctx, id);
            let mut original = if self.created.contains(id) {
                current
            } else {
                saved.get(id).copied().unwrap_or(current)
            };
            let mut previous = current;
            if let Some((old, mask)) = self.changed.get(id) {
                previous = *old;
                for i in 0..3 {
                    if mask[i] {
                        original[i] = current[i];
                    }
                }
            }
            let visible = if let Some(rig) = targets.get(id).and_then(|model| rigs.0.get_mut(model))
            {
                rig.original.insert(id.clone(), original);
                [false, !rig.detect, !rig.detect]
            } else {
                original
            };
            pending.push((id, current, visible, previous));
        }
        drop(rigs);
        for (id, current, visible, previous) in pending {
            for (i, key) in KEYS.iter().enumerate() {
                if visible[i] != current[i] {
                    world::set_engine_property(ctx, id, key, Json::Bool(visible[i]), None)?;
                }
                if visible[i] != previous[i] && !self.created.contains(id) {
                    notifications.push((id, *key));
                }
            }
        }
        for (_, h) in released {
            if ctx.borrow().nodes.is_live(&h) {
                world::set_engine_property(ctx, &h, "UsesAvatarCollider", Json::Bool(false), None)?;
                world::emit_property_changed_direct(lua, ctx, &h, "UsesAvatarCollider")?;
            }
        }
        events.suppress_collision_flags(&affected);
        notifications.sort_unstable();
        for (id, key) in notifications {
            world::emit_property_changed_direct(lua, ctx, id, key)?;
        }
        Ok(())
    }
}

fn write(lua: &Lua, ctx: &WorldRef, id: &str, flags: [bool; 3]) -> Result<()> {
    for (key, value) in KEYS.into_iter().zip(flags) {
        if world::get_property(ctx, id, key).ok() != Some(Json::Bool(value)) {
            world::set_property(lua, ctx, id, key, Json::Bool(value))?;
        }
    }
    Ok(())
}

fn enter(lua: &Lua, ctx: &WorldRef, model: &str, id: &str, saved: Option<[bool; 3]>) -> Result<()> {
    let detect = {
        let mut rigs = lua.app_data_mut::<Rigs>().unwrap();
        let Some(rig) = rigs.0.get_mut(model) else {
            return Ok(());
        };
        if rig.collider == id || rig.original.contains_key(id) {
            return Ok(());
        }
        let flags = saved.unwrap_or_else(|| flags(ctx, id));
        rig.original.insert(id.to_owned(), flags);
        rig.detect
    };
    write(lua, ctx, id, [false, !detect, !detect])
}

fn release(lua: &Lua, ctx: &WorldRef, model: &str) -> Result<()> {
    let Some(rig) = lua
        .app_data_mut::<Rigs>()
        .and_then(|mut r| r.0.remove(model))
    else {
        return Ok(());
    };
    for (part, flags) in rig.original {
        if ctx.borrow().nodes.is_live(&part) {
            write(lua, ctx, &part, flags)?;
        }
    }
    Ok(())
}

pub(super) fn binding(lua: &Lua, ctx: &WorldRef) -> Result<Function> {
    let weak = std::rc::Rc::downgrade(ctx);
    lua.create_function(
        move |lua, (model, h, collider, detect): (Value, Value, Value, Option<bool>)| {
            let ctx = weak
                .upgrade()
                .ok_or_else(|| mlua::Error::runtime("world released"))?;
            let id = |v: &Value| {
                world::instance_id_in(v, &ctx)
                    .ok_or_else(|| mlua::Error::runtime("Expected instance"))
            };
            let model = id(&model)?;
            let humanoid = id(&h)?;
            if collider.is_nil() {
                if lua
                    .app_data_ref::<Rigs>()
                    .is_some_and(|r| r.0.get(&model).is_some_and(|rig| rig.humanoid == humanoid))
                {
                    release(lua, &ctx, &model)?;
                }
                return Ok(());
            }
            let collider = id(&collider)?;
            if lua.app_data_ref::<Rigs>().is_none() {
                lua.set_app_data(Rigs::default());
            }
            release(lua, &ctx, &model)?;
            lua.app_data_mut::<Rigs>().unwrap().0.insert(
                model.clone(),
                Rig {
                    humanoid,
                    collider,
                    detect: detect.unwrap_or(false),
                    original: HashMap::new(),
                },
            );
            for part in world::descendants(&ctx, &model) {
                if world::is_a(&ctx, &part, "BasePart") {
                    enter(lua, &ctx, &model, &part, None)?;
                }
            }
            Ok(())
        },
    )
}

pub(super) fn moved(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    old: Option<&str>,
    new: Option<&str>,
) -> Result<()> {
    let (from, to) = {
        let Some(rigs) = lua.app_data_ref::<Rigs>() else {
            return Ok(());
        };
        if rigs.0.is_empty() {
            return Ok(());
        }
        let w = ctx.borrow();
        (
            rigs.owner(&w, old).map(str::to_owned),
            rigs.owner(&w, new).map(str::to_owned),
        )
    };
    if let Some(model) = &from {
        let detached = lua.app_data_ref::<Rigs>().and_then(|r| {
            let rig = r.0.get(model)?;
            ((rig.collider == id || rig.humanoid == id) && new != Some(model.as_str()))
                .then(|| rig.humanoid.clone())
        });
        if let Some(humanoid) = detached {
            release(lua, ctx, model)?;
            world::set_engine_property(
                ctx,
                &humanoid,
                "UsesAvatarCollider",
                Json::Bool(false),
                None,
            )?;
            world::emit_property_changed_direct(lua, ctx, &humanoid, "UsesAvatarCollider")?;
        }
    }
    if from == to {
        return Ok(());
    }
    let children = world::descendants(ctx, id);
    for part in std::iter::once(id).chain(children.iter().map(String::as_str)) {
        if !world::is_a(ctx, part, "BasePart") {
            continue;
        }
        // Transfer the initial flags without a transient restore between rigs.
        let flags = from.as_ref().and_then(|model| {
            lua.app_data_mut::<Rigs>()
                .and_then(|mut r| r.0.get_mut(model)?.original.remove(part))
        });
        if let Some(model) = &to {
            enter(lua, ctx, model, part, flags)?;
        } else if let Some(flags) = flags {
            write(lua, ctx, part, flags)?;
        }
    }
    Ok(())
}

pub(super) fn destroying(lua: &Lua, ctx: &WorldRef, ids: &[String]) -> Result<()> {
    let release_ids = {
        let Some(mut rigs) = lua.app_data_mut::<Rigs>() else {
            return Ok(());
        };
        if rigs.0.is_empty() {
            return Ok(());
        }
        let mut release_ids = Vec::new();
        for (model, rig) in &mut rigs.0 {
            if ids.contains(model) || ids.contains(&rig.humanoid) || ids.contains(&rig.collider) {
                release_ids.push((model.clone(), rig.humanoid.clone()));
            }
            for id in ids {
                rig.original.remove(id);
            }
        }
        release_ids
    };
    for (model, humanoid) in release_ids {
        release(lua, ctx, &model)?;
        if !ids.contains(&humanoid) && ctx.borrow().nodes.is_live(&humanoid) {
            world::set_engine_property(
                ctx,
                &humanoid,
                "UsesAvatarCollider",
                Json::Bool(false),
                None,
            )?;
            world::emit_property_changed_direct(lua, ctx, &humanoid, "UsesAvatarCollider")?;
        }
    }
    Ok(())
}
