//! Live CollectionService queries. Only created collections own a cursor;
//! an idle game has no collection scans or RunService connections.
use super::{world_queries::Selector, HeaderMark, SyncCursor, World, WorldRef};
use crate::rust_host::{enums, scheduler, signals};
use mlua::{
    AnyUserData, Function, Lua, MetaMethod, MultiValue, Result, Thread, UserData, UserDataFields,
    UserDataMethods, Value,
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashSet},
    rc::{Rc, Weak},
};

const STEPS: &[&str] = &[
    "Heartbeat",
    "PreRender",
    "PreAnimation",
    "PreSimulation",
    "PostSimulation",
];
fn err(why: &str) -> mlua::Error {
    mlua::Error::RuntimeError(why.into())
}

#[derive(Clone)]
struct Callback {
    function: Function,
    creator: Thread,
}

struct State {
    world: Weak<RefCell<World>>,
    root: String,
    text: String,
    selector: Selector,
    inputs: super::world_queries::Inputs,
    independent: bool,
    enabled: Cell<bool>,
    // Defer re-enabling until the previous generation is fully disconnected.
    disabling: Cell<Option<bool>>,
    destroyed: Cell<bool>,
    syncing: Cell<bool>,
    // An OnAdded callback can call GetCount, ForEach or GetCollections.
    // Keep the binding internally for teardown, but do not expose it yet.
    initializing: RefCell<Option<String>>,
    epoch: Cell<Option<(u64, SyncCursor, HeaderMark)>>,
    // Keep a generation gate per member. Leaving and rejoining must not
    // deliver an event queued for the previous membership.
    members: RefCell<BTreeMap<String, Option<Rc<Cell<bool>>>>>,
    callbacks: RefCell<BTreeMap<String, Callback>>,
    run_service: RefCell<Option<(String, Rc<Cell<bool>>)>>,
    #[cfg(test)]
    scans: Cell<usize>,
}

#[derive(Clone)]
struct Collection(Rc<State>);
struct FieldGroup(Collection, &'static str);
#[derive(Default)]
struct Active(Vec<(AnyUserData, Collection)>);

fn active(lua: &Lua, ctx: &WorldRef) -> Vec<Collection> {
    let Some(list) = lua.app_data_ref::<Active>() else {
        return Vec::new();
    };
    let owner = Rc::downgrade(ctx);
    list.0
        .iter()
        .filter(|(_, c)| c.0.world.ptr_eq(&owner))
        .map(|(_, c)| c.clone())
        .collect()
}

pub(in crate::rust_host) fn has_active(lua: &Lua, ctx: &WorldRef) -> bool {
    lua.app_data_ref::<Active>().is_some_and(|list| {
        let owner = Rc::downgrade(ctx);
        list.0.iter().any(|(_, c)| c.0.world.ptr_eq(&owner))
    })
}

pub(crate) fn refresh(lua: &Lua, ctx: &WorldRef) -> Result<()> {
    for c in active(lua, ctx) {
        if let Err(error) = c.sync(lua, ctx) {
            // A callback loop or selector that exceeds the work budget must
            // not fail an already committed world edit or starve other queries.
            let _ = c.destroy(lua, ctx);
            crate::rust_host::source_helpers::engine_warning(
                lua,
                ctx,
                &format!("Stopped Collection after refresh error: {error}"),
            )?;
        }
    }
    Ok(())
}

fn is_signal(key: &str) -> bool {
    !matches!(key, "OnAdded" | "OnRemoved") && !STEPS.contains(&key)
}

#[cfg(test)]
pub(super) fn scan_counts(lua: &Lua, ctx: &WorldRef) -> Vec<usize> {
    active(lua, ctx).iter().map(|c| c.0.scans.get()).collect()
}

impl Collection {
    fn ctx(&self) -> Result<WorldRef> {
        self.0
            .world
            .upgrade()
            .ok_or_else(|| err("Collection world is gone"))
    }
    fn owner(&self) -> String {
        format!("collection:{:p}", Rc::as_ptr(&self.0))
    }
    fn keys(&self) -> Vec<String> {
        self.0
            .callbacks
            .borrow()
            .keys()
            .filter(|k| is_signal(k))
            .cloned()
            .collect()
    }
    fn ids(&self) -> Vec<String> {
        self.0.members.borrow().keys().cloned().collect()
    }
    fn visible(&self, id: &str) -> bool {
        self.0.initializing.borrow().as_deref() != Some(id)
            && self.0.members.borrow().contains_key(id)
    }
    fn added(&self, lua: &Lua, ctx: &WorldRef, id: &str) -> Result<()> {
        if !self.0.callbacks.borrow().contains_key("OnAdded") {
            return Ok(());
        }
        let previous = self.0.initializing.replace(Some(id.to_owned()));
        let result = self.lifecycle(lua, ctx, "OnAdded", id);
        self.0.initializing.replace(previous);
        result
    }

    fn bind(&self, lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> Result<()> {
        let applicable = {
            let w = ctx.borrow();
            let Some(class) = w.nodes.class_name(id) else {
                return Ok(());
            };
            if let Some(prop) = key.strip_prefix("property:") {
                crate::rust_host::reflection::property(class, prop).is_some()
            } else {
                key.starts_with("attribute:") || super::api_event(class, key)
            }
        };
        if !applicable {
            return Ok(());
        }
        // GetCount/ForEach and frame-only users do not need one heap
        // allocation per member. Issue a delivery gate on first binding.
        let gate = {
            let mut members = self.0.members.borrow_mut();
            let Some(slot) = members.get_mut(id) else {
                return Ok(());
            };
            slot.get_or_insert_with(|| Rc::new(Cell::new(true))).clone()
        };
        let cb = self.0.callbacks.borrow()[key].clone();
        let f = cb.function.bind(super::instance(lua, ctx, id)?)?;
        signals::connect_managed(
            lua,
            ctx,
            id,
            key,
            f,
            self.owner(),
            false,
            Some((cb.creator, gate)),
        )?;
        Ok(())
    }
    fn lifecycle(&self, lua: &Lua, ctx: &WorldRef, key: &str, id: &str) -> Result<()> {
        let cb = self.0.callbacks.borrow().get(key).cloned();
        if let Some(cb) = cb {
            let args = MultiValue::from_vec(vec![super::instance(lua, ctx, id)?]);
            if lua.app_data_ref::<scheduler::SchedulerRef>().is_some() {
                scheduler::callback_now_from(lua, cb.function, args, Some(&cb.creator))?;
            } else {
                cb.function.call::<()>(args)?;
            }
        }
        Ok(())
    }

    fn join(&self, lua: &Lua, ctx: &WorldRef, id: &str) -> Result<()> {
        if !self.0.enabled.get()
            || self.0.destroyed.get()
            || !ctx.borrow().nodes.is_live(id)
            || self.0.members.borrow().contains_key(id)
        {
            return Ok(());
        }
        self.0.members.borrow_mut().insert(id.to_owned(), None);
        for key in self.keys() {
            if let Err(e) = self.bind(lua, ctx, id, &key) {
                self.unbind(lua, ctx, id)?;
                return Err(e);
            }
        }
        self.added(lua, ctx, id)
    }
    fn unbind(&self, lua: &Lua, ctx: &WorldRef, id: &str) -> Result<bool> {
        let Some(gate) = self.0.members.borrow_mut().remove(id) else {
            return Ok(false);
        };
        if let Some(gate) = gate {
            gate.set(false);
            let owner = self.owner();
            for key in self.keys() {
                signals::disconnect_owned(lua, ctx, id, &key, &owner)?;
            }
        }
        Ok(true)
    }
    fn leave(&self, lua: &Lua, ctx: &WorldRef, id: &str) -> Result<()> {
        if self.unbind(lua, ctx, id)? {
            self.lifecycle(lua, ctx, "OnRemoved", id)?;
        }
        Ok(())
    }

    fn sync(&self, lua: &Lua, ctx: &WorldRef) -> Result<()> {
        let s = &self.0;
        if s.destroyed.get() || s.syncing.get() {
            return Ok(());
        }
        let w = ctx.borrow();
        if !w.nodes.is_live(&s.root) {
            drop(w);
            return self.destroy(lua, ctx);
        }
        if !s.enabled.get()
            || s.epoch
                .get()
                .is_some_and(|(epoch, _, _)| epoch == w.nodes.epoch())
        {
            return Ok(());
        }
        drop(w);
        s.syncing.set(true);
        let result = self.reconcile(lua, ctx);
        s.syncing.set(false);
        if result.is_err() {
            s.epoch.set(None);
        }
        result
    }
    fn reconcile(&self, lua: &Lua, ctx: &WorldRef) -> Result<()> {
        let s = &self.0;
        // Recheck mutations made by OnAdded/OnRemoved before returning.
        for _ in 0..scheduler::MAX_REENTRY_DEPTH {
            if s.destroyed.get() || !s.enabled.get() {
                return Ok(());
            }
            let w = ctx.borrow();
            if !w.nodes.is_live(&s.root) {
                drop(w);
                return self.destroy(lua, ctx);
            }
            let epoch = w.nodes.epoch();
            if s.epoch.get().is_some_and(|(old, _, _)| old == epoch) {
                return Ok(());
            }
            // Relational queries require a full scan only when an input
            // changed. Advance the cursor even when skipping a batch.
            if !s.independent && s.inputs != super::world_queries::Inputs::Properties {
                if let Some((_, cursor, header)) = s.epoch.get() {
                    let mut changed = false;
                    if w.nodes.header_mark() == header
                        && s.inputs.visit(&w, cursor, |_| changed = true)
                        && !changed
                    {
                        s.epoch.set(Some((epoch, w.nodes.sync_cursor(), header)));
                        return Ok(());
                    }
                }
            }
            let mut dirty = HashSet::new();
            let incremental = s.independent
                && s.epoch.get().is_some_and(|(_, cursor, header)| {
                    let mut changed = Vec::new();
                    let known = w
                        .nodes
                        .header_changes_since(header, |id| {
                            changed.push(id.to_owned());
                            false
                        })
                        .is_some();
                    if !known
                        || !s.inputs.visit(&w, cursor, |id| {
                            if !dirty.contains(id) {
                                dirty.insert(id.to_owned());
                            }
                        })
                    {
                        return false;
                    }
                    // A moved ancestor changes the scope of every descendant.
                    // Revisit just that branch. Do not walk the whole workspace
                    // for every new part, name assignment or leaf reparent.
                    for id in changed {
                        if !w.nodes.is_live(&id) {
                            // A destroy detaches every child, all logged above.
                            dirty.insert(id);
                            continue;
                        }
                        let Some(branch) = super::indexed_subtree(&w, &id, 4096) else {
                            return false;
                        };
                        if branch.len() > 4096 {
                            return false;
                        }
                        dirty.extend(branch);
                        dirty.insert(id);
                        if dirty.len() > 8192 {
                            return false;
                        }
                    }
                    true
                });
            let next = (epoch, w.nodes.sync_cursor(), w.nodes.header_mark());
            drop(w);
            // A callback may disable and re-enable this collection. Do not
            // overwrite the resulting invalidation after delivering events.
            s.epoch.set(Some(next));
            if incremental {
                for id in dirty {
                    if s.selector.matches_one(ctx, &s.root, &id)? {
                        self.join(lua, ctx, &id)?;
                    } else {
                        self.leave(lua, ctx, &id)?;
                    }
                }
            } else {
                #[cfg(test)]
                s.scans.set(s.scans.get() + 1);
                let matching = s.selector.select(ctx, &s.root, true)?;
                let set: HashSet<&str> = matching.iter().map(String::as_str).collect();
                let removed = s
                    .members
                    .borrow()
                    .keys()
                    .filter(|id| !set.contains(id.as_str()))
                    .cloned()
                    .collect::<Vec<_>>();
                for id in removed {
                    if ctx.borrow().nodes.epoch() == epoch
                        || !s.selector.matches_one(ctx, &s.root, &id)?
                    {
                        self.leave(lua, ctx, &id)?;
                    }
                }
                for id in matching {
                    if !s.members.borrow().contains_key(&id)
                        && (ctx.borrow().nodes.epoch() == epoch
                            || s.selector.matches_one(ctx, &s.root, &id)?)
                    {
                        self.join(lua, ctx, &id)?;
                    }
                }
            }
        }
        Err(err("Collection callback re-entry limit exceeded"))
    }

    fn bind_step(&self, lua: &Lua, ctx: &WorldRef, key: &str) -> Result<()> {
        // Use the exact service the frame pump and existing Lua waiters use.
        // Asking for a new client-local service can displace a supplied one.
        let id = ctx
            .borrow()
            .services
            .get("RunService")
            .cloned()
            .ok_or_else(|| err("RunService unavailable"))?;
        let weak = Rc::downgrade(&self.0);
        let step = key.to_owned();
        let cb = self.0.callbacks.borrow()[key].clone();
        let callback = lua.create_function(move |lua, dt: f64| {
            let Some(state) = weak.upgrade() else {
                return Ok(());
            };
            let c = Collection(state);
            if !c.0.enabled.get() || c.0.destroyed.get() {
                return Ok(());
            }
            let ctx = c.ctx()?;
            c.sync(lua, &ctx)?;
            let Some(cb) = c.0.callbacks.borrow().get(&step).cloned() else {
                return Ok(());
            };
            for member in c.ids() {
                if c.visible(&member) {
                    cb.function
                        .call::<()>((super::instance(lua, &ctx, &member)?, dt))?;
                }
            }
            Ok(())
        })?;
        let gate = self
            .0
            .run_service
            .borrow()
            .as_ref()
            .map(|(_, gate)| gate.clone())
            .unwrap_or_else(|| Rc::new(Cell::new(true)));
        signals::connect_managed(
            lua,
            ctx,
            &id,
            key,
            callback,
            self.owner(),
            false,
            Some((cb.creator, gate.clone())),
        )?;
        *self.0.run_service.borrow_mut() = Some((id, gate));
        Ok(())
    }
    fn enable(&self, lua: &Lua, ctx: &WorldRef, flag: bool) -> Result<()> {
        let s = &self.0;
        if s.disabling.get().is_some() {
            s.disabling.set(Some(flag));
            return Ok(());
        }
        if s.enabled.replace(flag) == flag {
            return Ok(());
        }
        s.epoch.set(None);
        if flag {
            self.sync(lua, ctx)?;
            if !s.enabled.get() || s.destroyed.get() || s.run_service.borrow().is_some() {
                return Ok(());
            }
            for step in STEPS {
                if s.callbacks.borrow().contains_key(*step) {
                    self.bind_step(lua, ctx, step)?;
                }
            }
        } else {
            if let Some((service, gate)) = s.run_service.borrow_mut().take() {
                gate.set(false);
                for key in STEPS {
                    signals::disconnect_owned(lua, ctx, &service, key, &self.owner())?;
                }
            }
            s.disabling.set(Some(false));
            let removed = self
                .ids()
                .into_iter()
                .try_for_each(|id| self.leave(lua, ctx, &id));
            let restart = s.disabling.take() == Some(true);
            removed?;
            if restart && !s.destroyed.get() {
                self.enable(lua, ctx, true)?;
            }
        }
        Ok(())
    }
    fn destroy(&self, lua: &Lua, ctx: &WorldRef) -> Result<()> {
        if self.0.destroyed.replace(true) {
            return Ok(());
        }
        if let Some(mut list) = lua.app_data_mut::<Active>() {
            list.0.retain(|(_, c)| !Rc::ptr_eq(&c.0, &self.0));
        }
        self.enable(lua, ctx, false)?;
        self.0.callbacks.borrow_mut().clear();
        Ok(())
    }

    fn assign(&self, lua: &Lua, key: String, value: Value) -> Result<()> {
        let ctx = self.ctx()?;
        if self.0.destroyed.get() {
            return Err(err("Collection is destroyed"));
        }
        let Value::Function(f) = value else {
            return Err(err("Collection callback must be a function"));
        };
        if self.0.callbacks.borrow().contains_key(&key) {
            return Err(err("Collection callback already assigned"));
        }
        self.sync(lua, &ctx)?;
        self.0.callbacks.borrow_mut().insert(
            key.clone(),
            Callback {
                function: f,
                creator: lua.current_thread(),
            },
        );
        if !self.0.enabled.get() {
            return Ok(());
        }
        if key == "OnAdded" {
            for id in self.ids() {
                if self.0.members.borrow().contains_key(&id) {
                    self.added(lua, &ctx, &id)?;
                }
            }
        } else if STEPS.contains(&key.as_str()) {
            self.bind_step(lua, &ctx, &key)?;
        } else if is_signal(&key) {
            for id in self.ids() {
                self.bind(lua, &ctx, &id, &key)?;
            }
        }
        Ok(())
    }
}

impl UserData for FieldGroup {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_method(
            MetaMethod::NewIndex,
            |lua, this, (name, value): (String, Value)| {
                if name.is_empty() || (this.1 == "property" && !enums::api_property_known(&name)) {
                    return Err(err("Unknown Collection property"));
                }
                this.0.assign(lua, format!("{}:{name}", this.1), value)
            },
        );
    }
}

impl UserData for Collection {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_meta_field("__type", "Collection");
        f.add_field_method_get("Query", |_, c| Ok(c.0.text.clone()));
        f.add_field_method_get("Root", |lua, c| super::instance(lua, &c.ctx()?, &c.0.root));
        f.add_field_method_get("Enabled", |_, c| Ok(c.0.enabled.get()));
        f.add_field_method_get("OnPropertyChanged", |lua, c| {
            lua.create_userdata(FieldGroup(c.clone(), "property"))
        });
        f.add_field_method_get("OnAttributeChanged", |lua, c| {
            lua.create_userdata(FieldGroup(c.clone(), "attribute"))
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_method(
            MetaMethod::NewIndex,
            |lua, c, (name, value): (String, Value)| {
                if c.0.destroyed.get() {
                    return Err(err("Collection is destroyed"));
                }
                if name == "Enabled" {
                    let Value::Boolean(flag) = value else {
                        return Err(err("Collection.Enabled must be a boolean"));
                    };
                    return c.enable(lua, &c.ctx()?, flag);
                }
                if matches!(name.as_str(), "OnAdded" | "OnRemoved") {
                    return c.assign(lua, name, value);
                }
                let event = name
                    .strip_prefix("On")
                    .ok_or_else(|| err("Unknown or read-only Collection member"))?;
                if !STEPS.contains(&event)
                    && super::API_EVENTS
                        .binary_search_by_key(&event, |row| row.0)
                        .is_err()
                {
                    return Err(err("Unknown Collection event"));
                }
                c.assign(lua, event.to_owned(), value)
            },
        );
        m.add_method("GetCount", |lua, c, ()| {
            c.sync(lua, &c.ctx()?)?;
            let members = c.0.members.borrow();
            let hidden =
                c.0.initializing
                    .borrow()
                    .as_ref()
                    .is_some_and(|id| members.contains_key(id));
            Ok(members.len() - usize::from(hidden))
        });
        m.add_method("ForEach", |lua, c, f: Function| {
            let ctx = c.ctx()?;
            c.sync(lua, &ctx)?;
            if c.0.destroyed.get() {
                return Err(err("Collection is destroyed"));
            }
            let mut snapshot = c.ids();
            if let Some(hidden) = c.0.initializing.borrow().as_ref() {
                snapshot.retain(|id| id != hidden);
            }
            for id in snapshot {
                f.call::<()>(super::instance(lua, &ctx, &id)?)?;
            }
            Ok(())
        });
        m.add_method("Destroy", |lua, c, ()| c.destroy(lua, &c.ctx()?));
    }
}

fn argument(ctx: &WorldRef, value: Option<&Value>) -> Result<String> {
    value
        .filter(|v| super::instance_belongs_to(v, ctx))
        .and_then(super::instance_id)
        .ok_or_else(|| err("Expected an Instance"))
}

fn create(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<MultiValue> {
    let Some(Value::String(raw)) = args.front() else {
        return Err(err("Expected a collection query"));
    };
    let text = raw.to_str()?.to_string();
    let selector = Selector::parse(&text)?;
    let root = match args.get(1) {
        None | Some(Value::Nil) => ctx
            .borrow()
            .services
            .get("Workspace")
            .cloned()
            .ok_or_else(|| err("Workspace unavailable"))?,
        other => argument(ctx, other)?,
    };
    if !ctx.borrow().nodes.is_live(&root) {
        return Err(err("Collection root is destroyed"));
    }
    let c = Collection(Rc::new(State {
        world: Rc::downgrade(ctx),
        root,
        text,
        independent: selector.independent(),
        inputs: selector.inputs(),
        selector,
        enabled: Cell::new(true),
        disabling: Cell::new(None),
        destroyed: Cell::new(false),
        syncing: Cell::new(false),
        initializing: RefCell::new(None),
        epoch: Cell::new(None),
        members: Default::default(),
        callbacks: Default::default(),
        run_service: Default::default(),
        #[cfg(test)]
        scans: Cell::new(0),
    }));
    c.sync(lua, ctx)?;
    let ud = lua.create_userdata(c.clone())?;
    if lua.app_data_ref::<Active>().is_none() {
        lua.set_app_data(Active::default());
    }
    lua.app_data_mut::<Active>()
        .unwrap()
        .0
        .push((ud.clone(), c));
    Ok(MultiValue::from_vec(vec![Value::UserData(ud)]))
}

pub(super) fn install(ctx: &WorldRef) {
    super::register_method(ctx, "CollectionService", "CreateCollection", create);
    super::register_method(
        ctx,
        "CollectionService",
        "GetCollections",
        |lua, ctx, _, args| {
            let id = argument(ctx, args.front())?;
            refresh(lua, ctx)?;
            let out = lua.create_table()?;
            if let Some(list) = lua.app_data_ref::<Active>() {
                let owner = Rc::downgrade(ctx);
                for (ud, c) in &list.0 {
                    if c.0.world.ptr_eq(&owner) && c.visible(&id) {
                        out.raw_push(ud.clone())?;
                    }
                }
            }
            Ok(MultiValue::from_vec(vec![Value::Table(out)]))
        },
    );
    super::register_method(
        ctx,
        "CollectionService",
        "GetCollection",
        |lua, ctx, _, args| {
            let Some(Value::String(name)) = args.front() else {
                return Err(err("Expected class name"));
            };
            let name = name.to_str()?;
            let out = lua.create_table()?;
            if matches!(
                name.as_ref(),
                "Configuration" | "CustomEvent" | "CustomEventReceiver" | "Dialog" | "VehicleSeat"
            ) {
                let ids = ctx.borrow().nodes.class_ids(&name);
                for id in ids {
                    if super::in_data_model(&ctx.borrow(), &id) {
                        out.raw_push(super::instance(lua, ctx, &id)?)?;
                    }
                }
            }
            Ok(MultiValue::from_vec(vec![Value::Table(out)]))
        },
    );
}
