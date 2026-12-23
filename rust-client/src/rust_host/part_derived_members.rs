//! BasePart members a real client derives from the part itself rather than
//! receiving: ExtentsCFrame/ExtentsSize, SpecificGravity, a TrussPart's
//! ResizeableFaces, the deprecated formFactor spelling, a received mesh's
//! CollisionFidelity and a wrap's world-space origins. Each read looks at the
//! one instance (and, for wraps, its parent): no world scans.
use super::super::{cframe, values, world::{self, WorldRef}};
use super::part_mass_properties;
use mlua::{Lua, ObjectLike as _, Value};
use serde_json::json;

fn member(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<Value> {
    match world::instance(lua, ctx, id)? {
        Value::UserData(ud) => ud.get(key),
        _ => Err(mlua::Error::RuntimeError(format!("{key} is unavailable"))),
    }
}

/// Roblox (read on a real 0.751 client, 23 Dec 2026): a part's ExtentsCFrame is
/// its CFrame and its ExtentsSize its Size, for blocks, wedges, trusses, seats,
/// spawns, MeshParts and unions alike, wherever the part is (ReplicatedStorage
/// parts included). Terrain keeps its fixed origin box (2044 x 252 x 2044).
fn extents(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<Option<Value>> {
    if ctx.borrow().nodes.class_name(id) == Some("Terrain") {
        return Ok(None);
    }
    let source = if key == "ExtentsCFrame" { "CFrame" } else { "Size" };
    Ok(Some(member(lua, ctx, id, source)?))
}

/// SpecificGravity is the density of the part's current physical properties:
/// its material's (CorrodedMetal 7.85) or its CustomPhysicalProperties' (0.1,
/// 0.35), read on a real 0.751 client, 23 Dec 2026.
fn specific_gravity(_: &Lua, ctx: &WorldRef, id: &str, _: &str) -> mlua::Result<Option<Value>> {
    let observation = part_mass_properties::Observation::capture(ctx, id)?;
    Ok(Some(Value::Number(observation.physical()?[0] as f32 as f64)))
}

/// A TrussPart only stretches along its long axis: a 2 x 10.1 x 2 truss reads
/// Faces Top, Bottom on a real 0.751 client (23 Dec 2026), while a fresh 2 x 2 x 2
/// one reads every face.
pub(super) fn truss_faces(size: [f64; 3]) -> i64 {
    const AXIS_FACES: [i64; 3] = [1 | 8, 2 | 16, 4 | 32];
    let faces = (0..3).filter(|&axis| size[axis] > 2.).map(|axis| AXIS_FACES[axis]).fold(0, |a, b| a | b);
    if faces == 0 { 63 } else { faces }
}

fn resizeable_faces(lua: &Lua, ctx: &WorldRef, id: &str, _: &str) -> mlua::Result<Option<Value>> {
    if ctx.borrow().nodes.class_name(id) != Some("TrussPart") {
        return Ok(None);
    }
    let Ok(size) = part_mass_properties::size(ctx, id) else { return Ok(None) };
    Ok(Some(values::from_json(lua, &json!({"$faces": truss_faces(size)}))?))
}

/// The deprecated lower-case formFactor is the same member as FormFactor (a
/// received Plate SpawnLocation and a Custom WedgePart read it on a real 0.751
/// client, 23 Dec 2026).
fn form_factor(lua: &Lua, ctx: &WorldRef, id: &str, _: &str) -> mlua::Result<Option<Value>> {
    Ok(Some(member(lua, ctx, id, "FormFactor")?))
}

/// TriangleMeshPart.CollisionFidelity is NotReplicated (API dump): the server
/// never sends it, and a replicated MeshPart or union reads Default on a real
/// 0.751 client (23 Dec 2026). A script write, a script-made part (Box, like
/// Instance.new) and a part whose physics data is the box marker keep the
/// ordinary read.
fn collision_fidelity(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<Option<Value>> {
    if ctx.borrow().nodes.server_owned(id) != Some(true) || world::stored_property(ctx, id, key).is_some() {
        return Ok(None);
    }
    let block = world::get_property(ctx, id, "PhysicalConfigData").ok().is_some_and(|v| {
        v.as_str() == Some("CSGPHS\0\0\0\0BLOCK")
            || v["$bytes_hex"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("43534750485300000000424c4f434b"))
    });
    if block {
        return Ok(None);
    }
    Ok(Some(values::from_json(lua, &json!({"$enum":{"type":"CollisionFidelity","name":"Default","value":0}}))?))
}

/// BaseWrap.CageOriginWorld is the parent part's CFrame times CageOrigin;
/// ImportOriginWorld is CageOriginWorld times ImportOrigin, and
/// WrapLayer.ReferenceOriginWorld the part's CFrame times ReferenceOrigin.
/// Read on a real 0.751 client, 23 Dec 2026: a Brookhaven shoe's
/// HandleWrapLayer (CageOrigin y 3.16, ImportOrigin y 0.2415, ReferenceOrigin
/// y 3.177 on a Handle at y 68.68) reads CageOriginWorld y 71.84,
/// ImportOriginWorld y 72.08 and ReferenceOriginWorld y 71.85; a Pizza Place
/// HeadWrapTarget's ImportOriginWorld is its CageOriginWorld (y 5.184) plus
/// ImportOrigin (y -2.546), not the head's y plus ImportOrigin.
fn wrap_origin_world(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<Option<Value>> {
    let Some(parent) = ctx.borrow().nodes.live_parent_str(id).map(|p| p.into_owned()) else { return Ok(None) };
    if !world::is_a(ctx, &parent, "BasePart") {
        return Ok(None);
    }
    let chain: &[&str] = match key {
        "CageOriginWorld" => &["CageOrigin"],
        "ImportOriginWorld" => &["CageOrigin", "ImportOrigin"],
        _ => &["ReferenceOrigin"],
    };
    let Value::UserData(frame) = member(lua, ctx, &parent, "CFrame")? else {
        return Ok(None);
    };
    let mut world_frame = cframe::userdata_value(&frame)?;
    for origin_key in chain {
        let Value::UserData(origin) = member(lua, ctx, id, origin_key)? else {
            return Ok(None);
        };
        world_frame = cframe::compose_roblox(&world_frame, &cframe::userdata_value(&origin)?);
    }
    Ok(Some(Value::UserData(cframe::new_userdata(lua, world_frame.to_f32())?)))
}

pub(super) fn install(ctx: &WorldRef) {
    world::register_class_keyed_getter(ctx, "BasePart", "ExtentsCFrame", extents);
    world::register_class_keyed_getter(ctx, "BasePart", "ExtentsSize", extents);
    world::register_class_keyed_getter(ctx, "BasePart", "SpecificGravity", specific_gravity);
    world::register_class_keyed_getter(ctx, "TrussPart", "ResizeableFaces", resizeable_faces);
    world::register_class_keyed_getter(ctx, "FormFactorPart", "formFactor", form_factor);
    world::register_class_keyed_getter(ctx, "TriangleMeshPart", "CollisionFidelity", collision_fidelity);
    world::register_class_keyed_getter(ctx, "BaseWrap", "CageOriginWorld", wrap_origin_world);
    world::register_class_keyed_getter(ctx, "BaseWrap", "ImportOriginWorld", wrap_origin_world);
    world::register_class_keyed_getter(ctx, "WrapLayer", "ReferenceOriginWorld", wrap_origin_world);
}
