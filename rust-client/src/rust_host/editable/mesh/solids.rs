//! GeometryService: construct collision-backed meshes in local part space,
//! preserving world placement and the same resource budget as EditableMesh.
use super::*;
use crate::rust_host::{
    cframe::{CFrameValue, IDENTITY_ROT},
    geometry, movement,
};
use query::{add, cross, dot, mul, sub, unit};
mod fracture;
mod boolean;
pub(super) use boolean::air_hull;
pub(in crate::rust_host) use boolean::{replay_substitution, water_faces};
mod history;
pub(super) use history::History;
mod primitives;
#[cfg(test)]
mod tests;

type Polygon = Vec<V>;
type Surface = Vec<Polygon>;
const SERVICE: &str = "GeometryService";
const EPS: f64 = 1e-7;
type Key = [i64; 3];
fn key(p: V) -> Key {
    p.map(|x| (x / EPS).round() as i64)
}
fn length(v: V) -> f64 {
    dot(v, v).sqrt()
}
fn normal(vs: &[V]) -> V {
    let mut n = [0.; 3];
    for pair in vs[1..].windows(2) {
        n = add(n, cross(sub(pair[0], vs[0]), sub(pair[1], vs[0])));
    }
    unit(n)
}
fn transform(cf: &CFrameValue, v: V) -> V {
    std::array::from_fn(|i| {
        cf.position[i]
            + cf.rotation[i * 3] * v[0]
            + cf.rotation[i * 3 + 1] * v[1]
            + cf.rotation[i * 3 + 2] * v[2]
    })
}
fn vec3(raw: &Json) -> Result<V> {
    let Some([a, b, c]) = raw.as_array().map(Vec::as_slice) else {
        return Err(err("Invalid geometry vector"));
    };
    let val = |v: &Json| {
        v.as_f64()
            .filter(|n| n.is_finite() && n.abs() <= 1e9)
            .ok_or_else(|| err("Invalid geometry component"))
    };
    Ok([val(a)?, val(b)?, val(c)?])
}
fn prop(ctx: &WorldRef, id: &str, k: &str) -> Result<V> {
    vec3(&world::get_property(ctx, id, k)?["$vector3"])
}
struct Input {
    id: String,
    size: V,
    cf: CFrameValue,
}
impl Input {
    fn new(ctx: &WorldRef, id: &str) -> Result<Self> {
        if !world::is_a(ctx, id, "BasePart")
            || world::is_a(ctx, id, "Terrain")
            || !ctx.borrow().nodes.is_live(id)
        {
            return Err(err(
                "GeometryService requires a live BasePart other than Terrain",
            ));
        }
        let size = prop(ctx, id, "Size")?;
        if size.iter().any(|v| *v <= 0. || *v > 1e6) {
            return Err(err("Invalid part dimensions"));
        }
        let cf = movement::cframe_from_json_lenient(&world::get_property(ctx, id, "CFrame")?)?;
        Ok(Self {
            id: id.into(),
            size,
            cf,
        })
    }
    fn from_arg(ctx: &WorldRef, args: &MultiValue) -> Result<Self> {
        let id = args
            .front()
            .and_then(|v| world::instance_id_in(v, ctx))
            .ok_or_else(|| err("BasePart expected"))?;
        Self::new(ctx, &id)
    }
    fn surface(&self, ctx: &WorldRef) -> Result<Surface> {
        if world::is_a(ctx, &self.id, "MeshPart") || world::is_a(ctx, &self.id, "PartOperation") {
            if let Some(asset) = world::get_property(ctx, &self.id, "MeshContent")
                .ok()
                .and_then(|content| ctx.borrow().assets.find(object_id(&content)?))
            {
                let mesh = Mesh(asset);
                let mut result = Vec::new();
                let center = world::get_property(ctx, &self.id, "__EditableMeshCenter")
                    .ok()
                    .and_then(|v| vec3(&v).ok())
                    .unwrap_or(mesh.read(|g| Ok(g.aabb().0))?);
                let initial = prop(ctx, &self.id, "MeshSize")?;
                mesh.each_triangle(|vs, _| {
                    result.push(
                        vs.into_iter()
                            .map(|p| {
                                std::array::from_fn(|k| {
                                    (p[k] - center[k]) * self.size[k] / initial[k].max(0.001)
                                })
                            })
                            .collect(),
                    );
                    Ok(())
                })?;
                if !result.is_empty() {
                    return Ok(result);
                }
            }
            if let Ok(c) = world::get_property(ctx, &self.id, "CollisionGeometry") {
                if c["kind"] == "triangle_mesh" {
                    let vertices = c["vertices"]
                        .as_array()
                        .filter(|v| !v.is_empty() && v.len() <= MAX_VERTICES)
                        .ok_or_else(|| err("Invalid triangle data"))?;
                    let triangles = c["triangles"]
                        .as_array()
                        .filter(|v| !v.is_empty() && v.len() <= MAX_TRIANGLES)
                        .ok_or_else(|| err("Invalid triangle data"))?;
                    // Snapshot vertices are in the original world frame.
                    // Convert once per vertex, not once per triangle corner.
                    let points = geometry::mesh_local_points(
                        ctx, &self.id, vertices, c["local_scaled"] == true, &self.cf, self.size,
                    )?;
                    if points.iter().flatten().any(|v| v.abs() > 1e9) {
                        return Err(err("Invalid geometry component"));
                    }
                    let mut out = Vec::with_capacity(triangles.len());
                    for tri in triangles {
                        // The points already include the part scale. Reject a
                        // collapsed face before baking can silently omit it.
                        let ids = geometry::checked_triangle(&points, tri, [1.; 3])?;
                        out.push(ids.map(|i| points[i]).to_vec());
                    }
                    return Ok(out);
                }
            }
            return Err(err("Source mesh data is unavailable"));
        }
        let shape = geometry::simulation_shape(&ctx.borrow(), &self.id);
        primitives::make(shape, self.size, 0.)
    }
}

fn authored_shape(ctx: &WorldRef, id: &str) -> Option<Json> {
    if !world::is_a(ctx, id, "Part") {
        return None;
    }
    let shape = world::get_property(ctx, id, "Shape").ok()?;
    (shape.is_u64() || shape["$enum"]["type"] == "PartType").then_some(shape)
}

fn fields(ctx: &WorldRef, id: &str) -> serde_json::Map<String, Json> {
    let mut out = serde_json::Map::new();
    for k in [
        "Anchored",
        "CanCollide",
        "CanTouch",
        "CanQuery",
        "CastShadow",
        "Color",
        "Material",
        "MaterialVariant",
        "Transparency",
        "Reflectance",
        "CollisionGroup",
        "Massless",
        "CustomPhysicalProperties",
    ] {
        // Preserve an implicit surface across baking. Reading Material via
        // the public getter would turn an absent field into authored Plastic.
        if k == "Material" && ctx.borrow().nodes.get(id).is_some_and(|node| {
            !node.server_owned && !node.local_overrides.contains_key(k)
                && !node.properties.contains_key(k)
        }) {
            continue;
        }
        if let Ok(v) = world::get_property(ctx, id, k) {
            out.insert(k.into(), v);
        }
    }
    out
}

fn bake_surface(
    lua: &Lua,
    ctx: &WorldRef,
    source: Option<&Input>,
    surface: Surface,
    opts: Option<&Table>,
    hull: bool,
) -> Result<Value> {
    bake_as(lua,ctx,source,surface,opts,hull,"MeshPart",None)
}
fn bake_as(
    lua:&Lua,ctx:&WorldRef,source:Option<&Input>,surface:Surface,opts:Option<&Table>,
    hull:bool,class:&'static str,history:Option<Rc<History>>,
)->Result<Value>{
    let mesh = Mesh(
        Object::new(ctx, "EditableMesh", HEADROOM, || {
            Payload::Mesh(Box::default())
        })
        .ok_or_else(|| err("EditableMesh memory budget exceeded"))?,
    );
    // Rebase before the first f32 conversion. A distant island can be
    // narrower than one float step in the first operand's coordinate frame.
    let (lo, hi) = boolean::bounds(&surface);
    let origin = mul(add(lo, hi), 0.5);
    let center = mesh.write(|g, core| {
        g.history = history;
        let mut ids = HashMap::<Key, Id>::new();
        for poly in &surface {
            if poly.len() < 3 {
                continue;
            }
            let n = normal(poly);
            if length(n) < 0.5 {
                continue;
            }
            let mut vertices = Vec::with_capacity(poly.len());
            for &p in poly {
                let id = match ids.entry(key(p)) {
                    std::collections::hash_map::Entry::Occupied(row) => *row.get(),
                    std::collections::hash_map::Entry::Vacant(row) => {
                        *row.insert(g.add_element(core, VERT, Some(&vector64(sub(p, origin))), None)?)
                    }
                };
                vertices.push(id);
            }
            let norm = g.add_element(core, NORM, Some(&vector64(n)), None)?;
            for pair in vertices[1..].windows(2) {
                let tri = [vertices[0], pair[0], pair[1]];
                let [a, b, c] = tri.map(|v| g.vertex_pos(v));
                if length(cross(sub(b, a), sub(c, a))) <= EPS * EPS {
                    continue;
                }
                let face = g.put_face(core, None, &tri)?;
                g.set_face(core, face, NORM, &[norm; 3])?;
            }
        }
        if g.triangles == 0 {
            return Err(err("Cannot produce an empty or degenerate mesh"));
        }
        Ok(g.aabb().0)
    })?;
    let mut properties = source.map_or_else(serde_json::Map::new, |v| fields(ctx, &v.id));
    if class != "MeshPart" && origin != [0.; 3] {
        properties.insert("__SolidOrigin".into(), json!(origin));
    }
    let local = CFrameValue::new(add(origin, center), IDENTITY_ROT);
    let cf = match source {
        Some(input) => movement::compose(&input.cf, &local),
        None => local,
    };
    for (key, value) in movement::part_fields(&cf) {
        properties.insert(key.into(), value);
    }
    if hull {
        properties.insert(
            "CollisionFidelity".into(),
            json!({"$enum":{"type":"CollisionFidelity","value":1}}),
        );
    }
    let owned;
    let opts = if hull {
        owned = lua.create_table()?;
        for key in ["RenderFidelity", "FluidFidelity"] {
            owned.raw_set(key, option(opts, key)?)?;
        }
        Some(&owned)
    } else {
        opts
    };
    Ok(solid_from_geometry(lua, ctx, mesh, opts, properties, class)?
        .pop_front()
        .unwrap_or(Value::Nil))
}

fn bake(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<MultiValue> {
    let opts = options(args.get(1))?;
    let id = args
        .front()
        .and_then(|v| world::instance_id_in(v, ctx))
        .ok_or_else(|| err("Expected part or Model"))?;
    let mut ids = if world::is_a(ctx, &id, "Model") || world::is_a(ctx, &id, "Folder") {
        world::descendants(ctx, &id)
            .into_iter()
            .filter(|item| world::is_a(ctx, item, "BasePart"))
            .collect::<Vec<_>>()
    } else {
        vec![id]
    };
    if ids.is_empty() || ids.len() > 1024 {
        return Err(err("Expected 1..1024 parts to bake"));
    }
    let primary = Input::new(ctx, &ids.remove(0))?;
    let mut surface = primary.surface(ctx)?;
    let inverse = movement::inverse(&primary.cf);
    for id in ids {
        let next = Input::new(ctx, &id)?;
        let other = next.surface(ctx)?;
        if surface.len() + other.len() > MAX_TRIANGLES {
            return Err(err("Too many mesh faces"));
        }
        let relative = movement::compose(&inverse, &next.cf);
        surface.extend(
            other
                .into_iter()
                .map(|row| row.into_iter().map(|v| transform(&relative, v)).collect()),
        );
    }
    Ok(MultiValue::from_vec(vec![bake_surface(
        lua,
        ctx,
        Some(&primary),
        surface,
        opts,
        false,
    )?]))
}
fn basic(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<MultiValue> {
    let shape = enums::cast_enum_arg(lua, "BasicMeshPartShape", args.front(), 1)?;
    let opts = options(args.get(1))?;
    let size = match option(opts, "Size")? {
        Value::Nil => [1.; 3],
        v => point(Some(&v))?.map(f64::from),
    };
    if size.iter().any(|v| *v <= 0. || *v > 1e6) {
        return Err(err("Size must be positive"));
    }
    let radius = match option(opts, "Radius")? {
        Value::Nil => 0.125 * size.into_iter().fold(f64::INFINITY, f64::min),
        v => number(Some(&v))?,
    };
    let surface = primitives::make(shape as u8, size, radius)?;
    Ok(MultiValue::from_vec(vec![bake_surface(
        lua, ctx, None, surface, opts, false,
    )?]))
}
pub(in crate::rust_host::editable) fn install(ctx: &WorldRef) {
    boolean::install(ctx);
    world::register_method(ctx, SERVICE, "GenerateFragmentSites", fracture::sites);
    world::register_method(ctx, SERVICE, "CreateBasicMeshPart", basic);
}
