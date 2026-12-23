//! One-shot local Explosion effects and received Hit notifications.
use super::*;
use crate::rust_host::{joint_graph, signals};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
struct Fired {
    uid: u64,
    epoch: u64,
    pending: HashSet<String>,
    ready: Vec<(String, Vec<(String, f64)>)>,
    spent: HashSet<String>,
    ages: HashMap<String, f64>,
}

fn take(lua: &Lua, uid: u64) -> Fired {
    lua.remove_app_data::<Fired>()
        .filter(|s| s.uid == uid)
        .unwrap_or_else(|| Fired {
            uid,
            ..Default::default()
        })
}

// Only committed, post-load creates are eligible. A streamed snapshot
// or a repeated delta must not fire historical hits on the client.
pub(in crate::rust_host) fn received(lua: &Lua, ctx: &WorldRef, id: &str) {
    let w = ctx.borrow();
    if w.nodes.live_class_name(id) != Some("Explosion") || world::uses_actor_namespace(ctx) {
        return;
    }
    let mut state = take(lua, w.uid);
    if state.spent.contains(id) {
        lua.set_app_data(state);
        return;
    }
    state.pending.insert(id.to_owned());
    state.epoch = 0;
    lua.set_app_data(state);
}

pub(in crate::rust_host) fn step(lua: &Lua, ctx: &WorldRef, dt: f64) -> mlua::Result<()> {
    if ctx.borrow().nodes.static_class_count(&["Explosion"]) == 0 {
        lua.remove_app_data::<Fired>();
        return Ok(());
    }
    if world::uses_actor_namespace(ctx) {
        return Ok(());
    }
    if let Some(state) = lua.app_data_ref::<Fired>() {
        let w = ctx.borrow();
        if state.uid == w.uid
            && state.ages.is_empty()
            && state.ready.is_empty()
            && state.epoch == w.nodes.header_epoch()
        {
            return Ok(());
        }
    }
    let mut state = take(lua, ctx.borrow().uid);
    let mut start = Vec::new();
    // ChildAdded and DescendantAdded callbacks from a receipt run in the
    // scheduler after physics. Give them a turn to connect Hit listeners.
    let ready = std::mem::take(&mut state.ready);
    let mut expire = Vec::new();
    {
        let w = ctx.borrow();
        state.ages.retain(|id, age| {
            if !w.nodes.is_live(id) {
                return false;
            }
            *age += dt;
            if *age >= 3. {
                expire.push(id.clone());
                false
            } else {
                true
            }
        });
        // Only structural changes can introduce an effect into the data model.
        let epoch = w.nodes.header_epoch();
        if state.epoch != epoch {
            state.epoch = epoch;
            state
                .spent
                .retain(|id| w.nodes.live_class_name(id) == Some("Explosion"));
            state
                .pending
                .retain(|id| w.nodes.live_class_name(id) == Some("Explosion"));
            let (live, _) = w
                .nodes
                .live_class_subset(&["Explosion"], usize::MAX, |_| false);
            for id in live {
                if state.spent.contains(id) || !world::in_data_model(&w, id) {
                    continue;
                }
                let local = w.nodes.server_owned(id) == Some(false);
                if local {
                    state.ages.insert(id.to_owned(), 0.);
                    start.push((id.to_owned(), true));
                } else {
                    if !state.pending.remove(id) {
                        continue;
                    }
                    start.push((id.to_owned(), false));
                }
                state.spent.insert(id.to_owned());
            }
        }
    }
    // Snapshot received hits before callbacks can move either endpoint.
    // Only notification is deferred; never replay server impulses or craters.
    for (id, local) in &start {
        if *local { continue; }
        if let Some(root) =
            joint_graph::world_root(ctx, id).filter(|r| world::is_a(ctx, r, "Workspace"))
        {
            let mut hits = Vec::new();
            detonate(lua, ctx, id, &root, Some(&mut hits))?;
            if !hits.is_empty() { state.ready.push((id.clone(), hits)); }
        }
    }
    lua.set_app_data(state);
    for (id, hits) in ready {
        if ctx.borrow().nodes.live_class_name(&id) == Some("Explosion")
            && signals::has_receivers(lua, ctx, &id, "Hit")?
        {
            notify(lua, ctx, &id, hits)?;
        }
    }
    for (id, local) in start {
        if !local || ctx.borrow().nodes.live_class_name(&id) != Some("Explosion") {
            continue;
        }
        if let Some(root) =
            joint_graph::world_root(ctx, &id).filter(|r| world::is_a(ctx, r, "Workspace"))
        {
            detonate(lua, ctx, &id, &root, None)?;
        }
    }
    for id in expire {
        if ctx.borrow().nodes.is_live(&id) {
            world::set_property(lua, ctx, &id, "Parent", Json::Null)?;
        }
    }
    Ok(())
}

fn break_links(lua: &Lua, ctx: &WorldRef, parts: &HashSet<&str>) -> mlua::Result<()> {
    if parts.is_empty() {
        return Ok(());
    }
    let remove = {
        let w = ctx.borrow();
        let shields: HashSet<_> = w
            .nodes
            .class_ids("ForceField")
            .iter()
            .filter_map(|id| w.nodes.live_parent(id))
            .collect();
        let protected = |part: &str| {
            if shields.is_empty() {
                return false;
            }
            let mut current = Some(part.to_owned());
            while let Some(node) = current {
                if w.nodes.class_name(&node) == Some("Workspace") {
                    break;
                }
                if shields.contains(&node)
                    && (node == part
                        || world::class_is_a_pub(w.nodes.class_name(&node).unwrap_or(""), "Model"))
                {
                    return true;
                }
                current = w.nodes.live_parent(&node);
            }
            false
        };
        let mut remove = Vec::new();
        for jid in w
            .nodes
            .matching_class_ids(joint_graph::breakable_joint_class)
        {
            if !w.nodes.is_live(jid) || w.nodes.live_parent(jid).is_none() {
                continue;
            }
            let endpoint = |k| {
                joint_graph::property_in_world(&w, jid, k)
                    .ok()?
                    .get("$ref")?
                    .as_str()
                    .map(str::to_owned)
            };
            let (Some(a), Some(b)) = (endpoint("Part0"), endpoint("Part1")) else {
                continue;
            };
            if (parts.contains(a.as_str()) || parts.contains(b.as_str()))
                && !(protected(&a) && protected(&b))
            {
                remove.push(jid.to_owned());
            }
        }
        remove
    };
    for joint in remove {
        if ctx.borrow().nodes.is_live(&joint) {
            world::destroy_instance(lua, ctx, &joint)?;
        }
    }
    Ok(())
}

fn detonate(
    lua: &Lua, ctx: &WorldRef, id: &str, root: &str,
    mut received_hits: Option<&mut Vec<(String, f64)>>,
) -> mlua::Result<()> {
    let prop = |k| world::get_property(ctx, id, k).ok();
    let number = |k, d| {
        prop(k)
            .and_then(|v| v.as_f64())
            .filter(|n| n.is_finite())
            .unwrap_or(d)
    };
    let Some(center) =
        prop("Position").and_then(|p| part_velocity::motion_vector(&p, "Position").ok())
    else {
        return Ok(());
    };
    let radius = number("BlastRadius", 4.).clamp(0., 100.);
    // Received effects already have authoritative motion, joint and terrain
    // updates. Only notify listeners, never apply those changes twice.
    let pressure = if received_hits.is_none() {
        number("BlastPressure", 500000.).max(0.)
    } else {
        0.
    };
    let cut = radius * number("DestroyJointRadiusPercent", 1.).clamp(0., 1.);
    let report = received_hits.is_some() || signals::has_receivers(lua, ctx, id, "Hit")?;
    if radius == 0. || (!report && pressure == 0.) {
        return Ok(());
    }
    let hits = {
        let w = ctx.borrow();
        let bounds = WorldAabb {
            low: sub3(center, [radius; 3]),
            high: add3(center, [radius; 3]),
        };
        RayCache::refresh(&w);
        let windowed = RayCache::select_window(&w, bounds, false);
        let cache = w.ray_cache.borrow();
        let mut hits = Vec::new();
        for row in cache.blast_candidates(windowed, bounds) {
            let part = row.id.as_ref();
            if w.nodes.class_name(part) == Some("Terrain")
                || joint_graph::world_root(ctx, part).as_deref() != Some(root)
            {
                continue;
            }
            let Ok(nearest) = nearest_part_point(ctx, part, center) else {
                continue;
            };
            let distance = length3(sub3(nearest, center));
            if distance > radius {
                continue;
            }
            if let Some(out) = &mut received_hits {
                out.push((part.to_owned(), distance));
                continue;
            }
            // Hit notifications need only the surface distance. Only local
            // impulses use the part center.
            let position = if pressure > 0. {
                let Ok(frame) = world::get_property(ctx, part, "CFrame").and_then(|cf| read_frame(&cf))
                else { continue };
                frame.position
            } else {
                center
            };
            hits.push((part.to_owned(), distance, position));
        }
        hits
    };
    if pressure > 0. {
        let craters = prop("ExplosionType")
            .and_then(|v| v["$enum"]["value"].as_i64().or_else(|| v.as_i64()))
            != Some(0);
        if craters {
            let terrain = ctx.borrow().nodes.class_ids("Terrain");
            for t in terrain {
                if joint_graph::world_root(ctx, &t).as_deref() == Some(root) {
                    terrain_voxels::crater(ctx, &t, center, radius)?;
                }
            }
        }
        if cut > 0. {
            let affected = hits
                .iter()
                .filter(|(_, d, _)| *d <= cut)
                .map(|(p, _, _)| p.as_str())
                .collect();
            break_links(lua, ctx, &affected)?;
        }
        for (part, _, position) in &hits {
            let delta = sub3(*position, center);
            let len = length3(delta);
            if len <= 1e-8 || !ctx.borrow().nodes.is_live(part) {
                continue;
            }
            // Local impulse model: one reference tick of uniform pressure.
            let impulse = scale3(delta, pressure / (60. * len));
            let _ = part_velocity::impulse_at(lua, ctx, part, impulse, *position);
        }
    }
    if report {
        notify(lua, ctx, id, hits.into_iter().map(|(part, distance, _)| (part, distance)))?;
    }
    Ok(())
}

fn notify(
    lua: &Lua, ctx: &WorldRef, id: &str, hits: impl IntoIterator<Item = (String, f64)>,
) -> mlua::Result<()> {
    for (part, distance) in hits {
        if !ctx.borrow().nodes.is_live(id) {
            break;
        }
        if ctx.borrow().nodes.is_live(&part) {
            signals::fire(
                lua, ctx, id, "Hit",
                MultiValue::from_vec(vec![world::instance(lua, ctx, &part)?, Value::Number(distance)]),
            )?;
        }
    }
    Ok(())
}
