//! BuoyancySensor samples its parent on demand, including anchored parts.
//! No per-frame scan of sensors or subscriptions to every moving part.
use super::*;

const OUTPUTS: [&str; 2] = ["TouchingSurface", "FullySubmerged"];

pub(super) fn install(ctx: &world::WorldRef) {
    for key in OUTPUTS {
        world::register_class_keyed_getter(ctx, "BuoyancySensor", key, get);
        world::register_keyed_setter(ctx, key, set);
    }
    world::register_method(ctx, "BuoyancySensor", "Sense", sense);
}

#[cfg(test)]
thread_local! {
    pub(super) static PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static POOL_SAMPLES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn probe(ctx: &world::WorldRef, id: &str) -> Option<[bool; 2]> {
    #[cfg(test)]
    PROBES.with(|n| n.set(n.get()+1));
    let w = ctx.borrow();
    let part = w.nodes.live_parent_str(id)?;
    if !world::is_a(ctx, &part, "BasePart") || w.nodes.class_name(&part) == Some("Terrain") {
        return None;
    }
    let mut cur = part.clone();
    for _ in 0..=w.nodes.len() {
        let (class, true, parent) = w.nodes.ancestry_header(&cur)? else {
            return None;
        };
        if matches!(class, "Workspace" | "WorldModel") {
            let mut out = [false; 2];
            let mut ids = w.nodes.live_class_ids("Terrain");
            ids.retain(|tid| w.nodes.live_parent_str(tid).as_deref() == Some(cur.as_ref()));
            if ids.is_empty() { return Some(out); }
            let (pos, rot) = read_part_frame(ctx, &part)?;
            let half = scale3(read_part_size(ctx, &part)?, 0.5);
            let shape = geometry::simulation_shape(&w, &part);
            for tid in &ids {
                #[cfg(test)]
                POOL_SAMPLES.with(|n| n.set(n.get() + 1));
                let wet = physics_water::immersion(ctx, tid, &part, shape, pos, &rot, half, true);
                out[0] |= wet.touches;
                out[1] |= wet.submerged;
                if out == [true, true] { return Some(out); }
            }
            if ids.len()>1 && out[0] && !out[1] {
                // Even a pool that doesn't touch the part may supply overhead water.
                ids.sort_unstable();
                let pools=ids.iter().filter_map(|tid|w.nodes.shared_id(tid)).collect::<Vec<_>>();
                out[1]=geometry::terrain_voxels::water::combined_sample(ctx,&pools,Some(&part),
                    shape,pos,&rot,half,None,true).is_some_and(|wet|wet.submerged);
            }
            return Some(out);
        }
        cur = parent?;
    }
    None
}

fn update(lua: &Lua, ctx: &world::WorldRef, id: &str) -> mlua::Result<[bool; 2]> {
    // Reads and explicit Sense calls share one sample. Terrain edits,
    // reparenting and mode changes all invalidate the world stamp.
    if let Some(outputs) = SensorHistory::<[bool; 2]>::get(lua, ctx, id) {
        return Ok(outputs);
    }
    if read_enum_val(ctx, id, "UpdateType") == Some(1) {
        return Ok(OUTPUTS.map(|key| read_bool(ctx, id, key).unwrap_or(false)));
    }
    let outputs = probe(ctx, id).unwrap_or_default();
    let changed = std::array::from_fn::<_, 2, _>(|i| {
        read_bool(ctx, id, OUTPUTS[i]).unwrap_or(false) != outputs[i]
    });
    // Publish both before invoking listeners: a read inside a callback
    // must observe one consistent sample and not re-signal the same edge.
    for (i, key) in OUTPUTS.iter().enumerate() {
        if changed[i] {
            world::set_engine_property(ctx, id, key, json!(outputs[i]), None)?;
        }
    }
    // Never hold a borrow across a signal or mark a listener's mutation
    // as observed. A subsequent read must see the latest world.
    SensorHistory::record(lua, ctx, id, outputs);
    for (i, key) in OUTPUTS.iter().enumerate() {
        if changed[i] && ctx.borrow().nodes.is_live(id) {
            world::emit_property_changed_direct(lua, ctx, id, key)?;
        }
    }
    if changed.contains(&true) && ctx.borrow().nodes.is_live(id) {
        signals::fire(lua, ctx, id, "OnSensorOutputChanged", MultiValue::new())?;
    }
    Ok(outputs)
}

fn get(lua: &Lua, ctx: &world::WorldRef, id: &str, key: &str) -> mlua::Result<Option<Value>> {
    let i = usize::from(key == OUTPUTS[1]);
    Ok(Some(Value::Boolean(update(lua, ctx, id)?[i])))
}

fn set(lua: &Lua, ctx: &world::WorldRef, id: &str, key: &str, value: Value) -> mlua::Result<bool> {
    if !world::is_a(ctx, id, "BuoyancySensor") {
        return Ok(false);
    }
    let Value::Boolean(value) = value else {
        return Err(err("BuoyancySensor output expects a boolean"));
    };
    let old = read_bool(ctx, id, key).unwrap_or(false);
    world::set_property(lua, ctx, id, key, json!(value))?;
    if old != value && ctx.borrow().nodes.is_live(id) {
        signals::fire(lua, ctx, id, "OnSensorOutputChanged", MultiValue::new())?;
    }
    Ok(true)
}

fn sense(lua: &Lua, ctx: &world::WorldRef, id: &str, _: MultiValue) -> mlua::Result<MultiValue> {
    update(lua, ctx, id)?;
    Ok(MultiValue::new())
}

#[test]
fn one_complete_pool_finishes_the_probe_but_dry_reads_check_all() {
    let pools = (0..12).map(|i| json!({
        "id":format!("lake{i}"),"class_name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[-8,8,-8],
            "cell_size":[16,24,16],"dimensions":[1,1,1],"occupancy":[true],"materials":[2048]}}
    })).collect();
    let (lua, _ctx, _sched) = tests::setup_world(pools);
    POOL_SAMPLES.with(|n| n.set(0));
    lua.load(r#"
        p = Instance.new("Part", workspace)
        p.Anchored = true
        p.Position = Vector3.new(0, 20, 0)
        s = Instance.new("BuoyancySensor", p)
        assert(s.FullySubmerged and s.TouchingSurface)
    "#).exec().unwrap();
    assert_eq!(POOL_SAMPLES.with(|n| n.replace(0)), 1);
    lua.load(r#"
        p.Position = Vector3.new(0, 60, 0)
        assert(not s.TouchingSurface and not s.FullySubmerged)
    "#).exec().unwrap();
    assert_eq!(POOL_SAMPLES.with(|n| n.get()), 12);
}

#[test]
fn repeated_sense_reuses_reads_until_terrain_or_mode_changes() {
    let (lua, _, _) = tests::setup_world(Vec::new());
    lua.load(r#"
        local p = Instance.new("Part", workspace)
        p.Anchored = true
        p.Position = Vector3.new(2,22,2)
        s = Instance.new("BuoyancySensor", p)
        assert(not s.FullySubmerged)
    "#).exec().unwrap();
    PROBES.with(|n| n.set(0));
    lua.load(r#"
        for i=1,32 do s:Sense() end
        assert(not s.TouchingSurface)
    "#).exec().unwrap();
    assert_eq!(PROBES.with(|n| n.get()), 0);
    lua.load(r#"
        workspace.Terrain:FillBlock(CFrame.new(2,22,2), Vector3.one*12, Enum.Material.Water)
        s:Sense()
        assert(s.TouchingSurface and s.FullySubmerged)
        s.UpdateType = Enum.SensorUpdateType.Manual
        workspace.Terrain:Clear()
        s:Sense()
        assert(s.FullySubmerged)
        s.UpdateType = Enum.SensorUpdateType.OnRead
        s:Sense()
        assert(not s.TouchingSurface and not s.FullySubmerged)
    "#).exec().unwrap();
    assert_eq!(PROBES.with(|n| n.get()), 2);
}
