//! Optional coverage for tests on locally authored modules. The host must
//! enable plugin testing at VM creation. Coverage never recompiles a script
//! that is already running or inspects an imported script or binary chunk.
use super::{world, Json, Lifecycle, Rc, RefCell, WorldRef};
use crate::rust_host::scheduler;
use mlua::{Error, Function, Lua, MultiValue, Result, Table, Value};
use std::collections::BTreeSet;

#[derive(Default)]
struct Roots(BTreeSet<String>);

fn require_plugin(lua: &Lua, ctx: &WorldRef) -> Result<()> {
    if ctx
        .borrow()
        .snapshot
        .get("client_api")
        .and_then(|x| x.get("pluginTest"))
        .and_then(Json::as_bool)
        != Some(true)
        || !scheduler::has_capability(lua, "Plugin")
    {
        return Err(Error::runtime("Script coverage requires PluginOrOpenCloud"));
    }
    Ok(())
}

pub(super) fn eligible<'a>(lua: &Lua, ctx: &WorldRef, id: &str, item: &'a Json) -> Option<&'a str> {
    let roots = lua.app_data_ref::<Roots>()?;
    if item.get("authored_override").and_then(Json::as_bool) != Some(true)
        || item.get("bytecode_provenance").is_some()
        || ctx.borrow().nodes.get(id)?.server_owned
        || !(roots.0.contains(id) || roots.0.iter().any(|r| world::is_inside(ctx, id, r)))
    {
        return None;
    }
    let source = item.get("source")?.as_str()?;
    // Upper bound the size of the VM's per-function line arrays.
    (source.len() <= 65536 && !super::looks_like_bytecode(source.as_bytes())).then_some(source)
}

pub(crate) fn forget(lua: &Lua, id: &str) {
    if let Some(mut roots) = lua.app_data_mut::<Roots>() {
        roots.0.remove(id);
    }
}

fn enable(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<MultiValue> {
    require_plugin(lua, ctx)?;
    let root = args
        .front()
        .and_then(|v| world::instance_id_in(v, ctx))
        .filter(|id| ctx.borrow().nodes.is_live(id))
        .ok_or_else(|| Error::runtime("EnableCoverage requires a live instance"))?;
    if lua.app_data_ref::<Roots>().is_none() {
        lua.set_app_data(Roots::default());
    }
    let mut roots = lua.app_data_mut::<Roots>().unwrap();
    if roots.0.len() >= 128 && !roots.0.contains(&root) {
        return Err(Error::runtime("Too many coverage roots"));
    }
    roots.0.insert(root);
    Ok(MultiValue::new())
}

fn hits(lua: &Lua, f: Function) -> Result<(Table, Table)> {
    let mut counts: Vec<i32> = Vec::new();
    let mut functions = Vec::new();
    f.coverage(|info| {
        // Luau reports one array per prototype, indexed by source line. Index
        // zero isn't a source line. Shared lines use the VM's maximum rule.
        counts.resize(counts.len().max(info.hits.len()), -1);
        for (line, &n) in counts.iter_mut().zip(info.hits.iter()) {
            *line = (*line).max(n);
        }
        if info.depth > 0 {
            let called = info.hits.iter().find(|&&n| n >= 0).copied().unwrap_or(0);
            functions.push((info.function.unwrap_or_default(), info.line_defined, called));
        }
    });
    let lines = lua.create_sequence_from(counts.into_iter().skip(1))?;
    let names = lua.create_table_with_capacity(functions.len(), 0)?;
    for (i, (name, line, n)) in functions.into_iter().enumerate() {
        let t = lua.create_table_with_capacity(0, 3)?;
        t.raw_set("Name", name)?;
        t.raw_set("Line", line)?;
        t.raw_set("Hits", n)?;
        names.raw_set(i + 1, t)?;
    }
    Ok((lines, names))
}

fn instrumented(lua: &Lua, id: &str) -> Result<Function> {
    let state = lua
        .app_data_ref::<Rc<RefCell<Lifecycle>>>()
        .ok_or_else(|| Error::runtime("No script lifecycle"))?;
    let state = state.borrow();
    let chunk = state
        .compiled_script_closures
        .get(id)
        .filter(|c| c.instrumented)
        .ok_or_else(|| Error::runtime("Coverage no longer available"))?;
    lua.registry_value(&chunk.function)
}
fn stats(lua: &Lua, ctx: &WorldRef, _: &str, _: MultiValue) -> Result<MultiValue> {
    require_plugin(lua, ctx)?;
    let mut ids = lua
        .app_data_ref::<Rc<RefCell<Lifecycle>>>()
        .map(|state| {
            state
                .borrow()
                .compiled_script_closures
                .iter()
                .filter(|(_, c)| c.instrumented)
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    ids.sort_unstable();
    let out = lua.create_table_with_capacity(ids.len(), 0)?;
    for id in ids {
        if !ctx.borrow().nodes.is_live(&id) {
            continue;
        }
        let entry = lua.create_table_with_capacity(0, 2)?;
        entry.raw_set("Script", world::instance(lua, ctx, &id)?)?;
        let weak = Rc::downgrade(ctx);
        entry.raw_set(
            "GetHits",
            lua.create_function(move |lua, ()| {
                let w = weak
                    .upgrade()
                    .ok_or_else(|| Error::runtime("World released"))?;
                require_plugin(lua, &w)?;
                if !w.borrow().nodes.is_live(&id) {
                    return Err(Error::runtime("Script destroyed"));
                }
                hits(lua, instrumented(lua, &id)?)
            })?,
        )?;
        out.raw_push(entry)?;
    }
    Ok(MultiValue::from_vec(vec![Value::Table(out)]))
}

pub(crate) fn install(ctx: &WorldRef) {
    world::register_method(ctx, "ScriptContext", "EnableCoverage", enable);
    world::register_method(ctx, "ScriptContext", "GetCoverageStats", stats);
}
