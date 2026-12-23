//! Mesh-local cage deformation and projection. Nearest-surface queries share
//! the editable mesh BVH; every corner keeps its own UV across seams.
use super::*;
use crate::rust_host::{
    cframe::{self, CFrameValue},
    movement, values,
};
use query::{add, dot, mul, sub};
type Uv = [f64; 2];
type Corners = [Uv; 3];

fn mesh(ctx: &WorldRef, id: &str, name: &str) -> Result<Mesh> {
    let raw = world::get_property(ctx, id, name)?;
    let object = object_id(&raw)
        .and_then(|k| ctx.borrow().assets.find(k))
        .ok_or_else(|| err(format!("{name} is unavailable")))?;
    let mesh = Mesh(object);
    mesh.read(|g| {
        if g.faces.is_empty() {
            Err(err("Cage or mesh has no faces"))
        } else {
            Ok(())
        }
    })?;
    Ok(mesh)
}
fn part(ctx: &WorldRef, id: &str) -> Result<String> {
    let parent = ctx
        .borrow()
        .nodes
        .live_parent(id)
        .ok_or_else(|| err("Missing MeshPart"))?;
    if !world::is_a(ctx, &parent, "MeshPart") {
        return Err(err("Expected a parent MeshPart"));
    }
    Ok(parent)
}
fn sibling(ctx: &WorldRef, id: &str) -> Result<String> {
    world::children(ctx, id)
        .into_iter()
        .find(|k| world::is_a(ctx, k, "WrapTarget"))
        .ok_or_else(|| err("Expected WrapTarget"))
}
fn origin(ctx: &WorldRef, id: &str) -> Result<CFrameValue> {
    movement::cframe_from_json_lenient(&world::get_property(ctx, id, "CageOrigin")?)
}
fn local(frame: &CFrameValue, p: V) -> V {
    let v = sub(p, frame.position);
    std::array::from_fn(|i| {
        dot(
            v,
            [
                frame.rotation[i],
                frame.rotation[i + 3],
                frame.rotation[i + 6],
            ],
        )
    })
}
fn global(frame: &CFrameValue, p: V) -> V {
    std::array::from_fn(|i| {
        frame.position[i]
            + dot(
                p,
                [
                    frame.rotation[3 * i],
                    frame.rotation[3 * i + 1],
                    frame.rotation[3 * i + 2],
                ],
            )
    })
}

struct Field {
    source: Mesh,
    target: Mesh,
    from: CFrameValue,
    to: CFrameValue,
}
impl Field {
    fn new(ctx: &WorldRef, id: &str) -> Result<Self> {
        let reference = sibling(ctx, &part(ctx, id)?)?;
        Ok(Self {
            source: mesh(ctx, &reference, "CageMeshContent")?,
            target: mesh(ctx, id, "CageMeshContent")?,
            from: origin(ctx, &reference)?,
            to: origin(ctx, id)?,
        })
    }
    fn evaluate<R>(&self, action: impl FnOnce(&dyn Fn(V) -> Result<V>) -> Result<R>) -> Result<R> {
        self.source.read(|src| {
            self.target.read(|dst| {
                if src.vertices.len() != dst.vertices.len() {
                    return Err(err("Mismatched cage vertex counts"));
                }
                let targets: HashMap<_, _> = src
                    .vertices
                    .keys()
                    .zip(dst.vertices.values())
                    .map(|(id, v)| (*id, global(&self.to, v.pos.map(f64::from))))
                    .collect();
                action(&|p| {
                    let (_, closest, bary, cs) = src
                        .surface_hit(local(&self.from, p), None)
                        .ok_or_else(|| err("No cage surface"))?;
                    let mut mapped = sub(p, global(&self.from, closest));
                    for i in 0..3 {
                        mapped = add(mapped, mul(targets[&cs[i].0[VERT]], bary[i]));
                    }
                    if mapped.iter().any(|n| !(*n as f32).is_finite()) {
                        return Err(err("Invalid cage deformation"));
                    }
                    Ok(mapped)
                })
            })
        })
    }
}
fn deform(lua: &Lua, ctx: &WorldRef, id: &str, _: MultiValue) -> Result<MultiValue> {
    let parent = part(ctx, id)?;
    let field = Field::new(ctx, id)?;
    let out = mesh(ctx, &parent, "MeshContent")?.read(|original| {
        let Some(out) = Object::new(ctx, "EditableMesh", original.cost(), || {
            Payload::Mesh(Box::new(original.clone()))
        }) else {
            return Ok(None);
        };
        field.evaluate(|map| {
            Mesh(out.clone()).write(|g, _| {
                for v in g.vertices.values_mut() {
                    v.pos = map(v.pos.map(f64::from))?.map(|n| n as f32);
                }
                g.changed();
                g.fixed = true;
                Ok(())
            })
        })?;
        Ok(Some(out))
    })?;
    result(lua, out)
}
fn deformed_pose(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let Some(Value::UserData(u)) = args.front() else {
        return Err(err("Expected a CFrame"));
    };
    let pose = cframe::userdata_value(u)?;
    let pos = Field::new(ctx, id)?.evaluate(|map| map(pose.position))?;
    let out = CFrameValue::new(pos, pose.rotation).to_f32();
    Ok(MultiValue::from_vec(vec![Value::UserData(
        cframe::new_userdata(lua, out)?,
    )]))
}
fn set_cage(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let Some(Value::UserData(u)) = args.front() else {
        return Err(err("Expected Content"));
    };
    let content = misc_values::enc_content(u)?.ok_or_else(|| err("Expected Content"))?;
    if object_id(&content).is_some() {
        Mesh(misc_values::local_asset(args.front(), ctx)?).read(|_| Ok(()))?;
    } else if content["$content"]["source_type"] != 1 {
        return Err(err("Invalid cage content"));
    }
    let frame = match args.get(1) {
        None | Some(Value::Nil) => None,
        Some(value @ Value::UserData(u)) if cframe::is_cframe(u) => {
            Some(values::to_json(lua, value)?)
        }
        _ => return Err(err("Expected cage origin CFrame")),
    };
    world::set_property(lua, ctx, id, "CageMeshContent", content)?;
    if let Some(cf) = frame {
        world::set_property(lua, ctx, id, "CageOrigin", cf)?;
    }
    Ok(MultiValue::new())
}

#[derive(Clone, PartialEq)]
struct Key {
    parent: String,
    target: String,
    sources: [(String, u32); 3],
    origin: CFrameValue,
    bounds: [Uv; 2],
}
struct Inputs {
    key: Key,
    geometry: Mesh,
    cage: Mesh,
    reference: Mesh,
}
pub(in crate::rust_host::editable) struct Triangle {
    pub points: [V; 3],
    pub cage: Corners,
    pub target: Corners,
}
type Plan = Rc<Vec<Triangle>>;
#[derive(Default)]
struct Projections(HashMap<String, (Key, Plan)>);
pub(in crate::rust_host) fn forget_projection(lua: &Lua, id: &str) {
    if let Some(mut all) = lua.app_data_mut::<Projections>() {
        all.0.remove(id);
    }
}
fn bound(lua: &Lua, ctx: &WorldRef, id: &str, key: &str, default: f64) -> Result<Uv> {
    let raw = world::get_property(ctx, id, key)?;
    let a = &raw["$vector2"];
    if a[0]["$number"] == if default == 0. { "inf" } else { "-inf" } && a[0] == a[1] {
        return Ok([default; 2]);
    }
    vec2(Some(&values::from_json(lua, &raw)?))
}
fn transfer_bounds(lua: &Lua, ctx: &WorldRef, id: &str) -> Result<[Uv; 2]> {
    Ok([
        bound(lua, ctx, id, "UVMinBound", 0.)?,
        bound(lua, ctx, id, "UVMaxBound", 1.)?,
    ])
}
impl Inputs {
    fn new(ctx: &WorldRef, target: &str, transfer: Option<&str>, bounds: [Uv; 2]) -> Result<Self> {
        if (0..2).any(|i| bounds[0][i] >= bounds[1][i]) {
            return Err(err("Invalid UV bounds"));
        }
        let parent = part(ctx, target)?;
        let geometry = mesh(ctx, &parent, "MeshContent")?;
        let cage = mesh(ctx, target, "CageMeshContent")?;
        let reference = if let Some(id) = transfer.filter(|id| {
            world::get_property(ctx, id, "ReferenceCageMeshContent")
                .is_ok_and(|v| v["$content"]["source_type"] != 0)
        }) {
            mesh(ctx, id, "ReferenceCageMeshContent")?
        } else {
            Mesh(cage.0.clone())
        };
        let sources = [&geometry, &cage, &reference]
            .map(|m| (m.0.id().to_owned(), m.0.core().revision.get()));
        let key = Key {
            parent,
            target: target.into(),
            sources,
            origin: origin(ctx, target)?,
            bounds,
        };
        Ok(Self {
            key,
            geometry,
            cage,
            reference,
        })
    }
    fn transfer(lua: &Lua, ctx: &WorldRef, id: &str) -> Result<Self> {
        let decal = ctx
            .borrow()
            .nodes
            .live_parent(id)
            .ok_or_else(|| err("Missing Decal"))?;
        let game = world::preferred_game(&ctx.borrow())
            .ok_or_else(|| err("Missing DataModel"))?;
        if !world::is_a(ctx, &decal, "Decal") || !world::is_inside(ctx, id, &game) {
            return Err(err("Expected Decal in DataModel"));
        }
        let target = sibling(ctx, &part(ctx, &decal)?)?;
        Self::new(ctx, &target, Some(id), transfer_bounds(lua, ctx, id)?)
    }
    fn build(&self) -> Result<Plan> {
        let [min, max] = self.key.bounds;
        self.cage.read(|cage| {
            self.reference.read(|reference| {
                if cage.faces.len() != reference.faces.len() {
                    return Err(err("Reference cage does not match target"));
                }
                let faces: HashMap<_, _> = cage
                    .faces
                    .keys()
                    .copied()
                    .zip(reference.faces.values())
                    .collect();
                let mut triangles = Vec::new();
                self.geometry.each_triangle(|points, target| {
                    let mut mapped = [[0.; 2]; 3];
                    for (i, p) in points.iter().enumerate() {
                        let (face, _, bary, cs) = cage
                            .surface_hit(local(&self.key.origin, *p), None)
                            .ok_or_else(|| err("No cage surface"))?;
                        let src = &cage.faces[&face];
                        let dst = faces[&face];
                        if src.len != dst.len {
                            return Err(err("Mismatched reference face"));
                        }
                        for (j, c) in cs.iter().enumerate() {
                            let k = src.corner(c.0[VERT]).ok_or_else(invalid)?;
                            let uv = reference.uvs[&dst.corners[k].0[UV]];
                            for axis in 0..2 {
                                mapped[i][axis] += bary[j] * (uv[axis] as f64 - min[axis])
                                    / (max[axis] - min[axis]);
                            }
                        }
                    }
                    triangles.push(Triangle {
                        points,
                        cage: mapped,
                        target,
                    });
                    Ok(())
                })?;
                Ok(Rc::new(triangles))
            })
        })
    }
}

fn prepare(lua: &Lua, ctx: &WorldRef, id: &str, _: MultiValue) -> Result<MultiValue> {
    let input = Inputs::transfer(lua, ctx, id)?;
    if lua
        .app_data_ref::<Projections>()
        .is_some_and(|c| c.0.get(id).is_some_and(|(key, _)| *key == input.key))
    {
        return Ok(MultiValue::new());
    }
    let plan = input.build()?;
    if lua.app_data_ref::<Projections>().is_none() {
        lua.set_app_data(Projections::default());
    }
    let mut cache = lua.app_data_mut::<Projections>().unwrap();
    let used: usize = cache
        .0
        .iter()
        .filter(|(k, _)| k.as_str() != id)
        .map(|(_, (_, p))| p.len())
        .sum();
    if used + plan.len() > 64_000 || (cache.0.len() >= 128 && !cache.0.contains_key(id)) {
        return Err(err("Projection cache limit exceeded"));
    }
    cache.0.insert(id.into(), (input.key, plan));
    Ok(MultiValue::new())
}
pub(in crate::rust_host::editable) fn prepared(lua: &Lua, source: &Value) -> Result<Plan> {
    let ctx = lua
        .app_data_ref::<WorldRef>()
        .map(|w| w.clone())
        .ok_or_else(|| err("World released"))?;
    let id = world::instance_id_in(source, &ctx)
        .filter(|id| world::is_a(&ctx, id, "WrapTextureTransfer"))
        .ok_or_else(|| err("Expected EditableMesh or WrapTextureTransfer"))?;
    let current = Inputs::transfer(lua, &ctx, &id)?;
    lua.app_data_ref::<Projections>()
        .and_then(|cache| {
            cache
                .0
                .get(&id)
                .filter(|(k, _)| k == &current.key)
                .map(|(_, v)| v.clone())
        })
        .ok_or_else(|| err("Call PrepareProjectionMeshDataAsync first"))
}

fn transfer(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
    reverse: bool,
) -> Result<MultiValue> {
    let Some(Value::UserData(u)) = args.front() else {
        return Err(err("Expected image"));
    };
    let src = u
        .borrow::<Image>()
        .map_err(|_| err("Expected EditableImage"))?;
    let input = if reverse {
        let key = args
            .get(1)
            .and_then(|v| world::instance_id_in(v, ctx))
            .filter(|k| world::is_a(ctx, k, "WrapTextureTransfer"))
            .ok_or_else(|| err("Expected WrapTextureTransfer"))?;
        Inputs::new(ctx, id, Some(&key), transfer_bounds(lua, ctx, &key)?)?
    } else {
        let mut bounds = [[0.; 2], [1.; 2]];
        if let Some(opts) = options(args.get(1))? {
            for row in opts.clone().pairs::<String, Value>() {
                let (k, v) = row?;
                let i = match k.as_str() {
                    "MinUVBounds" => 0,
                    "MaxUVBounds" => 1,
                    _ => return Err(err("Unknown texture transfer option")),
                };
                bounds[i] = vec2(Some(&v))?;
            }
        }
        Inputs::new(ctx, id, None, bounds)?
    };
    let plan = input.build()?;
    image::transfer(lua, ctx, &src, &plan, reverse)
}

fn slots(lua: &Lua, ctx: &WorldRef, id: &str, _: MultiValue) -> Result<MultiValue> {
    let mut slots = BTreeSet::new();
    for child in world::children(ctx, id) {
        if world::is_a(ctx, &child, "SurfaceAppearance") {
            if let Some(n) = world::get_property(ctx, &child, "SurfaceSlot")?
                .as_f64()
                .filter(|v| v.fract() == 0.)
                .map(|v| v as i64)
                .filter(|n| *n >= 0)
            {
                slots.insert(n);
            }
        }
    }
    if let Some(list) =
        world::stored_property(ctx, id, "__SurfaceSlots").and_then(|v| v.as_array().cloned())
    {
        slots.extend(list.iter().filter_map(Json::as_i64).filter(|n| *n >= 0));
    }
    Ok(MultiValue::from_vec(vec![Value::Table(
        lua.create_sequence_from(slots)?,
    )]))
}
pub(in crate::rust_host::editable) fn install(ctx: &WorldRef) {
    world::register_method(ctx, "WrapDeformer", "SetCageMeshContent", set_cage);
    async_asset!(ctx, "WrapDeformer", "CreateEditableMeshAsync", deform);
    async_asset!(ctx, "WrapDeformer", "GetDeformedCFrameAsync", deformed_pose);
    async_asset!(
        ctx,
        "WrapTarget",
        "CreateTextureInCageSpaceAsync",
        |l, c, i, a| transfer(l, c, i, a, false),
    );
    async_asset!(
        ctx,
        "WrapTarget",
        "CreateTextureInTargetSpaceAsync",
        |l, c, i, a| transfer(l, c, i, a, true),
    );
    async_asset!(
        ctx,
        "WrapTextureTransfer",
        "PrepareProjectionMeshDataAsync",
        prepare,
    );
    async_asset!(ctx, "MeshPart", "GetSurfaceSlotsAsync", slots);
}
