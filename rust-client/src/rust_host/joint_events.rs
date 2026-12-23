//! Sparse observers; each refresh builds at most one graph per observed world.
use super::*;
use crate::rust_host::signals;
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};
// Each refresh snapshots the watches before dispatch. Share instance IDs
// and use static derived names so that snapshotting doesn't copy strings.
type Key = (usize, Rc<str>, &'static str);
struct Watch {
    world: Weak<RefCell<world::World>>,
    last: Option<Observation>,
}
#[derive(Clone, PartialEq)]
enum Observation {
    Root(Option<Rc<str>>),
    Active(bool),
    Hinges(usize),
}

fn observe(
    ctx: &WorldRef,
    graph: &Graph,
    key: &Key,
    roots: &mut HashMap<&str, Option<Observation>>,
) -> mlua::Result<Observation> {
    let id = key.1.as_ref();
    match key.2 {
        "Active" => return graph.active_in(&ctx.borrow(), id).map(Observation::Active),
        "AreHingesDetected" => return graph.vehicle_hinges(id, &mut 0).map(Observation::Hinges),
        _ => {}
    }
    if let Some(Some(value)) = roots.get(id) {
        return Ok(value.clone());
    }
    #[cfg(test)]
    ROOT_READS.with(|n| n.set(n.get() + 1));
    if roots.len() < 2 {
        return Ok(Observation::Root(graph.root(ctx, id)?.map(Rc::from)));
    }
    if container(ctx, id, false)?.is_none() {
        return Ok(Observation::Root(None));
    }
    let members = graph.connected(id, true)?;
    let root = geometry::mass_assembly_root(ctx, &members, id)?;
    let value = Observation::Root(Some(Rc::from(root)));
    for member in members {
        if let Some(slot) = roots.get_mut(member.as_str()) {
            *slot = Some(value.clone());
        }
    }
    Ok(value)
}
#[derive(Default)]
struct Watches {
    entries: HashMap<Key, Watch>,
    refreshing: bool,
    last: Option<Inputs>,
}

// Most VMs watch a single world. Avoid copying the observer list and
// walking all listeners on every pose tick. Unknown history must rescan.
struct Inputs {
    world: Weak<RefCell<world::World>>,
    topology: (u64, usize),
    headers: world::HeaderMark,
    cursor: world::SyncCursor,
}
impl Inputs {
    fn capture(ctx: &WorldRef) -> Self {
        let w = ctx.borrow();
        Self {
            world: Rc::downgrade(ctx),
            topology: Graph::topology_mark(ctx),
            headers: w.nodes.header_mark(),
            cursor: w.nodes.sync_cursor(),
        }
    }

    fn unchanged(&mut self) -> bool {
        let Some(ctx) = self.world.upgrade() else { return false };
        let w = ctx.borrow();
        if self.topology != Graph::topology_mark(&ctx) || self.headers != w.nodes.header_mark() {
            return false;
        }
        let mut changed = false;
        if !w.nodes.general_changes_since(self.cursor, |_| changed = true) || changed {
            return false;
        }
        self.cursor = w.nodes.sync_cursor();
        true
    }
}
#[derive(Clone, Default)]
struct Registry(Rc<RefCell<Watches>>);
const LIMIT: usize = 4096;
#[cfg(test)]
thread_local! {
    static ROOT_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
fn registry(lua: &Lua) -> Registry {
    if let Some(r) = lua.app_data_ref::<Registry>() {
        return r.clone();
    }
    let r = Registry::default();
    lua.set_app_data(r.clone());
    r
}
fn interested(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<bool> {
    Ok(signals::has_listeners(lua, ctx, id, "Changed")?
        || signals::has_listeners(lua, ctx, id, &format!("property:{key}"))?)
}
pub(crate) fn watch_signal(lua: &Lua, ctx: &WorldRef, id: &str, signal: &str) -> mlua::Result<()> {
    let key = if signal == "Changed" {
        if is_joint(ctx, id) {
            "Active"
        } else if world::is_a(ctx, id, "BasePart") {
            "AssemblyRootPart"
        } else {
            return Ok(());
        }
    } else if let Some(key) = signal
        .strip_prefix("property:")
        .filter(|key| derived_property(ctx, id, key))
    {
        key
    } else {
        return Ok(());
    };
    let r = registry(lua);
    // Near capacity always prune disconnected listeners, allowing room
    // for both VehicleSeat properties even on an otherwise idle world.
    if r.0.borrow().entries.len() >= LIMIT - 1 {
        r.0.borrow_mut().last = None;
    }
    refresh(lua)?;
    // Register both before the listener is attached. A second refresh
    // here would prune the first watch as not yet having any listeners.
    if signal == "Changed" && ctx.borrow().nodes.class_name(id) == Some("VehicleSeat") {
        watch_property(lua, ctx, id, "AreHingesDetected", &r)?;
    }
    watch_property(lua, ctx, id, key, &r)
}
fn watch_property(lua: &Lua, ctx: &WorldRef, id: &str, key: &str, r: &Registry) -> mlua::Result<()> {
    let key = match key {
        "Active" => "Active",
        "AssemblyRootPart" => "AssemblyRootPart",
        "AreHingesDetected" => "AreHingesDetected",
        _ => return Ok(()),
    };
    let token: Key = (Rc::as_ptr(ctx) as usize, Rc::from(id), key);
    if !r.0.borrow().entries.contains_key(&token) || !interested(lua, ctx, id, key)? {
        if r.0.borrow().entries.len() >= LIMIT && !r.0.borrow().entries.contains_key(&token) {
            return Err(err("joint observed-property limit exceeded"));
        }
        let last = Graph::build(
            ctx,
            if key != "AssemblyRootPart" {
                Scope::All
            } else {
                Scope::Rigid
            },
        )
        .and_then(|g| observe(ctx, &g, &token, &mut HashMap::new()))
        .ok();
        let mut state = r.0.borrow_mut();
        if state.entries.is_empty() {
            state.last = Some(Inputs::capture(ctx));
        } else if state.last.as_ref().is_some_and(|inputs| inputs.world.as_ptr() != Rc::as_ptr(ctx)) {
            state.last = None;
        }
        state.entries.insert(
            token,
            Watch {
                world: Rc::downgrade(ctx),
                last,
            },
        );
    }
    Ok(())
}
pub(crate) fn refresh(lua: &Lua) -> mlua::Result<()> {
    let Some(r) = lua.app_data_ref::<Registry>().map(|r| r.clone()) else {
        return Ok(());
    };
    let entries = {
        let mut state = r.0.borrow_mut();
        if state.refreshing || state.entries.is_empty() {
            return Ok(());
        }
        if state.last.as_mut().is_some_and(Inputs::unchanged) {
            return Ok(());
        }
        state.last = None;
        state.refreshing = true;
        state
            .entries
            .iter()
            .map(|(k, w)| (k.clone(), w.world.clone()))
            .collect::<Vec<_>>()
    };
    let result = (|| {
        let mut worlds: HashMap<usize, (WorldRef, Vec<Key>)> = HashMap::new();
        for (key, weak) in entries {
            let Some(ctx) = weak.upgrade() else {
                r.0.borrow_mut().entries.remove(&key);
                continue;
            };
            if !ctx.borrow().nodes.is_live(&key.1)
                || !interested(lua, &ctx, &key.1, key.2)?
            {
                r.0.borrow_mut().entries.remove(&key);
                continue;
            }
            worlds
                .entry(key.0)
                .or_insert_with(|| (ctx, Vec::new()))
                .1
                .push(key);
        }
        if worlds.len() == 1 {
            let (ctx, _) = worlds.values().next().unwrap();
            r.0.borrow_mut().last = Some(Inputs::capture(ctx));
        }
        let mut changes = Vec::new();
        for (_, (ctx, keys)) in worlds {
            let scope = if keys.iter().any(|k| k.2 != "AssemblyRootPart") {
                Scope::All
            } else {
                Scope::Rigid
            };
            let graph = Graph::build(&ctx, scope);
            // Membership and ranking are stable until callbacks run. Cache
            // only watched members, never a copy of the entire scene.
            let mut roots = HashMap::<&str, Option<Observation>>::new();
            if keys.len() > 1 {
                roots.extend(keys.iter().filter(|k| k.2 == "AssemblyRootPart")
                    .map(|k| (k.1.as_ref(), None)));
            }
            for key in &keys {
                let next = graph.as_ref().ok().and_then(|g| observe(&ctx, g, key, &mut roots).ok());
                let mut state = r.0.borrow_mut();
                let watch = state.entries.get_mut(key).unwrap();
                if watch.last != next {
                    changes.push((ctx.clone(), key.1.clone(), key.2));
                }
                watch.last = next;
            }
        }
        for (ctx, id, key) in changes {
            signals::fire(
                lua,
                &ctx,
                &id,
                "Changed",
                MultiValue::from_vec(vec![Value::String(lua.create_string(key)?)]),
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
    let mut state = r.0.borrow_mut();
    state.refreshing = false;
    if result.is_err() { state.last = None; }
    result
}

#[test]
fn observer_refresh_resolves_each_rigid_group_once() {
    let lua = Lua::new();
    let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&json!({
        "version":1,"sequence":0,"services":{"Workspace":"ws"},
        "nodes":[{"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"}]
    }), None).unwrap()));
    let queue = Rc::new(RefCell::new(crate::rust_host::scheduler::Scheduler::new()));
    crate::rust_host::scheduler::install(&lua, &queue).unwrap();
    crate::rust_host::install_bindings(&lua, &ctx).unwrap();
    lua.load(r#"
        parts={}; links={}; seen={}
        for i=1,12 do
            local p=Instance.new("Part",workspace)
            parts[i]=p
            if i>1 then
                local w=Instance.new("WeldConstraint",workspace)
                w.Part0=parts[i-1]; w.Part1=p
                links[i]=w
            end
        end
    "#).exec().unwrap();
    ROOT_READS.with(|n| n.set(0));
    lua.load(r#"
        for i,p in parts do
            p:GetPropertyChangedSignal("AssemblyRootPart"):Connect(function()
                seen[i]=p.AssemblyRootPart
            end)
        end
    "#).exec().unwrap();
    assert_eq!(ROOT_READS.with(|n| n.get()), 12, "registration must not rescan earlier listeners");
    let check = |edit: &str, expected| {
        ROOT_READS.with(|n| n.set(0));
        lua.load(edit).exec().unwrap();
        refresh(&lua).unwrap();
        assert_eq!(ROOT_READS.with(|n| n.get()), expected);
    };
    refresh(&lua).unwrap();
    check("", 0);
    check("parts[2].Color=Color3.new(1,0,0)", 0);
    let part = lua.load("return parts[3]").eval::<Value>().unwrap();
    ctx.borrow_mut().nodes.pose_data_mut(&world::instance_id(&part).unwrap()).unwrap()
        .local_overrides.insert("AssemblyLinearVelocity".into(), json!({"$vector3":[1,0,0]}));
    check("", 0);
    check("links[7].Enabled=false", 2);
    check("parts[12].RootPriority=100", 2);
    crate::rust_host::scheduler::step(&lua, &queue, std::time::Instant::now(), std::time::Duration::from_secs(1));
    lua.load("for i=7,12 do assert(seen[i]==parts[12]) end; assert(seen[1]==nil)").exec().unwrap();
    check("links[7].Enabled=true", 1);
    check("parts[12].RootPriority=0", 1);
    check("parts[4].Name='HumanoidRootPart'", 1);
    lua.load("assert(parts[1].AssemblyRootPart==parts[4])").exec().unwrap();
}
