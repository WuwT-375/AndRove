//! ApplyMesh snapshots visible mesh properties and the geometry used by
//! raycasts, overlap tests, mass and inertia. No asset request is made.
use super::*;
use crate::rust_host::reflection;

const VISIBLE: &[&str] = &[
    "MeshContent",
    "MeshId",
    "TextureContent",
    "TextureID",
    "RenderFidelity",
    "CollisionFidelity",
    "FluidFidelity",
    "MeshSize",
];
const GEOMETRY: &[&str] = &[
    "PhysicsData",
    "PhysicalConfigData",
    "AeroMeshData",
    "UnscaledVolume",
    "UnscaledCofm",
    "UnscaledVolInertiaDiags",
    "UnscaledVolInertiaOffDiags",
    "InertiaMigrated",
    "CollisionGeometry",
    "__EditableMeshCenter",
    "__MeshCovariance",
    "__AeroGeometry",
    "__AeroHull",
];

fn read(ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<Json> {
    let value = match key {
        "MeshSize" => world::stored_property(ctx, id, "MeshSize")
            .or_else(|| world::stored_property(ctx, id, "InitialSize")),
        "FluidFidelity" => world::stored_property(ctx, id, "FluidFidelity")
            .or_else(|| world::stored_property(ctx, id, "FluidFidelityInternal")),
        "RenderFidelity" => world::stored_property(ctx, id, "RenderFidelity")
            .or_else(|| world::stored_property(ctx, id, "RenderFidelityReplicate")),
        _ => world::get_property(ctx, id, key).ok(),
    };
    let value = value
        .or_else(|| world::instance_new_default("MeshPart", key))
        .ok_or_else(|| err("MeshPart property is unavailable"))?;
    Ok(reflection::declared(
        &ctx.borrow(),
        id,
        "MeshPart",
        key,
        value,
    ))
}

// Received triangle vertices are in the source's original world space.
// Store a dimensionless local copy so edits to either part, and clones
// of the target, never require looking up the source again.
pub(in crate::rust_host) fn local_geometry(
    ctx: &WorldRef, source: &str, target: &str, data: &mut Json,
) -> mlua::Result<()> {
    if data.is_null() {
        return Ok(());
    }
    if data["kind"] != "triangle_mesh" {
        return Err(err("ApplyMesh requires decoded triangle geometry"));
    }
    let points = data["vertices"]
        .as_array()
        .filter(|points| !points.is_empty() && points.len() <= 65_536)
        .ok_or_else(|| err("ApplyMesh has invalid vertex data"))?;
    let faces = data["triangles"]
        .as_array()
        .filter(|faces| !faces.is_empty() && faces.len() <= 131_072)
        .ok_or_else(|| err("ApplyMesh has invalid triangles"))?;
    let normalized = data["local_scaled"] == true;
    let vertices = if normalized {
        decode_mesh_points(points)?
    } else {
        let cf = read_frame(&world::get_property(ctx, source, "CFrame")?)?;
        let size = point(&world::get_property(ctx, source, "Size")?)?;
        let mut local = mesh_local_points(ctx, source, points, false, &cf, size)?;
        for p in &mut local {
            for i in 0..3 {
                p[i] /= size[i];
                if !p[i].is_finite() || p[i].abs() > f32::MAX as f64 {
                    return Err(err("ApplyMesh normalized vertex exceeds finite Vector3 range"));
                }
            }
        }
        local
    };
    // Validate at the receiving size before publishing any mesh properties.
    let size = point(&world::get_property(ctx, target, "Size")?)?;
    for p in &vertices {
        for i in 0..3 {
            if (p[i] * size[i]).abs() > f32::MAX as f64 {
                return Err(err("ApplyMesh target vertex exceeds finite Vector3 range"));
            }
        }
    }
    for face in faces {
        part_queries::checked_triangle(&vertices, face, size)?;
    }
    if normalized {
        return Ok(());
    }
    for (point, local) in data["vertices"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .zip(vertices)
    {
        *point = json!(local);
    }
    data["local_scaled"] = json!(true);
    Ok(())
}

pub(super) fn apply(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let source = args
        .front()
        .filter(|value| world::instance_belongs_to(value, ctx))
        .and_then(world::instance_id)
        .filter(|node| ctx.borrow().nodes.is_live(node) && world::is_a(ctx, node, "MeshPart"))
        .ok_or_else(|| err("ApplyMesh expects a live MeshPart"))?;
    if !ctx.borrow().nodes.is_live(id) {
        return Err(err("ApplyMesh target is destroyed"));
    }
    if source == id {
        return Ok(MultiValue::new());
    }
    let (fields, changes) = plan(ctx, id, &source)?;
    if !fields.is_empty() {
        world::commit_mesh_from(ctx, id, fields, Some(world::MeshSource::Mesh(&source)))?;
        notify(lua, ctx, id, changes)?;
    }
    Ok(MultiValue::new())
}

fn plan(
    ctx: &WorldRef, id: &str, source: &str,
) -> mlua::Result<(serde_json::Map<String, Json>, Vec<&'static str>)> {
    let mut changes = Vec::new();
    let mut fields = serde_json::Map::new();
    for &key in VISIBLE {
        let value = read(ctx, source, key)?;
        let before = read(ctx, id, key)?;
        let changed = !world::attribute_value_eq(&before, &value);
        if changed {
            changes.push(key);
            fields.insert(key.to_owned(), value.clone());
        }
        let alias = match key {
            "FluidFidelity" => "FluidFidelityInternal",
            "RenderFidelity" => "RenderFidelityReplicate",
            "MeshSize" => "InitialSize",
            _ => continue,
        };
        // Don't turn a texture-only edit into a physics change by writing
        // absent wire aliases for unchanged constructor defaults.
        let stored = world::stored_property(ctx, id, alias);
        if (changed || stored.is_some() || world::stored_property(ctx, source, alias).is_some())
            && stored.as_ref() != Some(&value)
        {
            fields.insert(alias.to_owned(), value);
        }
    }
    for &key in GEOMETRY {
        let mut value = world::stored_property(ctx, source, key).unwrap_or_default();
        if key == "CollisionGeometry" {
            local_geometry(ctx, source, id, &mut value)?;
            // Applying geometry never copies the source part's material.
            if let Some(data) = value.as_object_mut() {
                data.remove("material");
            }
        }
        if world::stored_property(ctx, id, key).unwrap_or_default() != value {
            fields.insert(key.to_owned(), value);
        }
    }
    Ok((fields, changes))
}

// Recompute rather than trusting internal field names or geometry from
// the fork. Replication can change inputs without a local revision bump.
pub(in crate::rust_host) fn replay(
    ctx: &WorldRef, id: &str, source: &str, expected: &Json,
) -> mlua::Result<Option<Vec<&'static str>>> {
    if id == source || !world::is_a(ctx, id, "MeshPart") || !world::is_a(ctx, source, "MeshPart") {
        return Ok(None);
    }
    let Ok((fields, changes)) = plan(ctx, id, source) else { return Ok(None) };
    if fields.is_empty() || Some(&fields) != expected.as_object() {
        return Ok(None);
    }
    world::commit_mesh(ctx, id, fields)?;
    Ok(Some(changes))
}

pub(in crate::rust_host) fn notify(
    lua: &Lua, ctx: &WorldRef, id: &str, changes: Vec<&str>,
) -> mlua::Result<()> {
    world::live_collections::refresh(lua, ctx)?;
    for key in changes {
        world::emit_property_changed_direct(lua, ctx, id, key)?;
    }
    world::refresh_derived_properties(lua)?;
    Ok(())
}
