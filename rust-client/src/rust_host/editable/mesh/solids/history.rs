use super::*;

struct Source {
    class: String,
    name: String,
    pose: CFrameValue,
    size: V,
    properties: serde_json::Map<String, Json>,
    attributes: serde_json::Map<String, Json>,
    tags: Vec<String>,
    // Serialized Content stores weak registry IDs, not ownership. Hold
    // the underlying assets until restored instances acquire bindings.
    _asset: Option<Object>,
    _texture: Option<Object>,
}

pub(in crate::rust_host::editable::mesh) struct History {
    sources: Vec<Source>,
    depth: usize,
    registry: Weak<Registry>,
    bytes: usize,
    retained: usize,
}

impl Drop for History {
    fn drop(&mut self) {
        if let Some(registry) = self.registry.upgrade() {
            registry.used.set(registry.used.get() - self.bytes);
            registry.csg.set(registry.csg.get() - self.retained);
        }
    }
}

fn asset(ctx: &WorldRef, id: &str) -> Option<Object> {
    let content = world::stored_property(ctx, id, "MeshContent")?;
    ctx.borrow().assets.find(object_id(&content)?)
}

fn read(object: &Object) -> Option<Rc<History>> {
    Mesh(object.clone())
        .read(|g| Ok(g.history.clone()))
        .ok()
        .flatten()
}

impl History {
    pub(super) fn capture(ctx: &WorldRef, inputs: &[Input]) -> Result<Rc<Self>> {
        let mut sources = Vec::with_capacity(inputs.len());
        let mut bytes = 0;
        let mut depth = 1;
        for input in inputs {
            let id = &input.id;
            let missing = || err("Solid history source unavailable");
            let class = ctx.borrow().nodes.class_name(id).ok_or_else(missing)?.to_owned();
            let name = ctx.borrow().nodes.header_name(id).ok_or_else(missing)?.into_owned();
            let tags = crate::rust_host::services::read_tags(ctx, id)?;
            let attributes: serde_json::Map<String, Json> = ctx
                .borrow()
                .nodes
                .get(id).ok_or_else(missing)?
                .attributes
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let mut properties = fields(ctx, id);
            if let Some(shape) = authored_shape(ctx, id) {
                properties.insert("Shape".into(), shape);
            }
            // Save authored settings, not transient state (occupants, live
            // control inputs or assembly velocities). Constructor defaults
            // are supplied by create_with_tags when the part is restored.
            let extra: &[&str] = match class.as_str() {
                "MeshPart" => &[
                    "MeshId", "TextureID", "TextureContent", "DoubleSided",
                    "HasJointOffset", "JointOffset", "HasSkinnedMesh",
                ],
                "Seat" => &["Disabled"],
                "VehicleSeat" => &["Disabled", "HeadsUpDisplay", "MaxSpeed", "Torque", "TurnSpeed"],
                "SpawnLocation" => &["AllowTeamChangeOnTouch", "Duration", "Enabled", "Neutral", "TeamColor"],
                "FlagStand" => &["TeamColor"],
                "SkateboardPlatform" => &["StickyWheels"],
                "TrussPart" => &["Style"],
                _ => &[],
            };
            for &key in extra {
                if let Some(value) = world::stored_property(ctx, id, key) {
                    properties.insert(key.into(), value);
                }
            }
            for key in [
                "RootPriority",
                "EnableFluidForces",
                "AudioCanCollide",
                "Locked",
                "RightSurface", "RightSurfaceInput", "RightParamA", "RightParamB",
                "LeftSurface", "LeftSurfaceInput", "LeftParamA", "LeftParamB",
                "TopSurface", "TopSurfaceInput", "TopParamA", "TopParamB",
                "BottomSurface", "BottomSurfaceInput", "BottomParamA", "BottomParamB",
                "FrontSurface", "FrontSurfaceInput", "FrontParamA", "FrontParamB",
                "BackSurface", "BackSurfaceInput", "BackParamA", "BackParamB",
                "PivotOffset",
                "CollisionFidelity",
                "RenderFidelity",
                "FluidFidelity",
                "MeshContent",
                "MeshSize",
                "InitialSize",
                "VertexCount",
                "TriangleCount",
                "CollisionGeometry",
                "__MeshCovariance",
                "__AeroGeometry",
                "__AeroHull",
                "__EditableMeshCenter",
                "__SolidOrigin",
                "UnscaledVolume",
                "UnscaledCofm",
                "UnscaledVolInertiaDiags",
                "UnscaledVolInertiaOffDiags",
                "InertiaMigrated",
                "PhysicalConfigData",
                "PhysicsData",
                "AeroMeshData",
                "FluidFidelityInternal",
                "UsePartColor",
            ] {
                if let Some(mut value) = world::stored_property(ctx, id, key) {
                    if key == "CollisionGeometry" {
                        geometry::preserve_clone_mesh(ctx, id, &mut value);
                    }
                    properties.insert(key.into(), value);
                }
            }
            let object = asset(ctx, id);
            let texture = properties.get("TextureContent").and_then(object_id)
                .and_then(|key| ctx.borrow().assets.find(key));
            if let Some(parent) = object.as_ref().and_then(read) {
                depth = depth.max(parent.depth + 1);
            }
            bytes += 512
                + name.len()
                + 4 * crate::json_bounds::serialized_len(&(&properties, &attributes, &tags))
                    .map_err(mlua::Error::external)?;
            if bytes > 4 * 1024 * 1024 || depth > 32 {
                return Err(err("Solid operation history exceeds size or nesting limit"));
            }
            sources.push(Source {
                class,
                name,
                properties,
                attributes,
                tags,
                pose: input.cf.clone(),
                size: input.size,
                _asset: object,
                _texture: texture,
            });
        }
        // Reserve once per group before publishing any of its pieces.
        let registry = &ctx.borrow().assets.registry;
        let used = registry.used.get();
        if bytes > LIMIT - used {
            return Err(err("Solid history memory budget exceeded"));
        }
        // The reservation is a conservative limit, not a measurement.
        // Count each immutable source group once, even across clones and
        // nested operations. Referenced assets retain their own tags.
        use std::mem::size_of;
        let retained = size_of::<Self>() + sources.capacity() * size_of::<Source>()
            + sources.iter().map(|s| {
                s.class.capacity() + s.name.capacity()
                    + s.tags.capacity() * size_of::<String>()
                    + s.tags.iter().map(String::capacity).sum::<usize>()
                    + crate::json_bounds::field_storage(&s.properties)
                    + crate::json_bounds::field_storage(&s.attributes)
            }).sum::<usize>();
        registry.csg.set(registry.csg.get() + retained);
        registry.used.set(used + bytes);
        Ok(Rc::new(Self {
            retained,
            sources,
            depth,
            registry: Rc::downgrade(registry),
            bytes,
        }))
    }
}

#[cfg(test)]
#[test]
fn separation_restores_mesh_textures_after_source_collection() -> Result<()> {
    let (lua, ctx) = crate::rust_host::editable_tests::setup()?;
    lua.load(r#"
        gs = game:GetService("GeometryService")
        local part = Instance.new("Part")
        local mesh = gs:BakeToMeshAsync(part)
        local image = assets:CreateEditableImage({Size=v(8,4)})
        mesh.TextureContent = Content.fromObject(image)
        local uri = mesh:Clone()
        uri.TextureID = "rbxassetid://123"
        pieces = gs:NegateAsync({mesh,uri})
        mesh:Destroy()
        uri:Destroy()
        part:Destroy()
    "#).exec()?;
    lua.gc_collect()?;
    lua.gc_collect()?;
    lua.load(r#"
        restored = gs:SeparateAsync(pieces)
        for _,piece in pieces do piece:Destroy() end
        pieces = nil
    "#).exec()?;
    lua.gc_collect()?;
    lua.gc_collect()?;
    lua.load(r#"
        local mesh, uri = restored[1], restored[2]
        assert(mesh.TextureContent.Object.Size == v(8,4))
        assert(mesh.TextureID == "" and #mesh.MeshContent.Object:GetFaces() > 0)
        assert(uri.TextureID == "rbxassetid://123" and uri.TextureContent.Uri == uri.TextureID)
        assert(uri.TextureContent.Object == nil)
        mesh:Destroy()
        uri:Destroy()
        restored = nil
    "#).exec()?;
    lua.gc_collect()?;
    lua.gc_collect()?;
    assert_eq!(ctx.borrow().assets.texture_bytes(), 0);
    Ok(())
}

#[cfg(test)]
#[test]
fn insufficient_history_budget_rolls_back_the_entire_batch() -> Result<()> {
    let (lua, ctx) = crate::rust_host::editable_tests::setup()?;
    let registry = ctx.borrow().assets.registry.clone();
    lua.load(r#"
        local g=game:GetService("GeometryService")
        local a=Instance.new("Part")
        local b=a:Clone()
        b:SetAttribute("Data",string.rep("x",8192))
        function negatePair() return g:NegateAsync({a,b}) end
        first=g:NegateAsync({a})[1]
    "#).exec()?;
    let first_cost = registry.used.get();
    lua.load("first:Destroy()").exec()?;
    let held = LIMIT - 2 * first_cost;
    let reservation = Object::new(&ctx, "EditableMesh", held, || Payload::Mesh(Box::default())).unwrap();
    lua.load(r#"
        local ok,msg=pcall(negatePair)
        assert(not ok,"returned a part without its separation history")
        assert(string.find(tostring(msg),"memory budget"),tostring(msg))
    "#).exec()?;
    assert_eq!(registry.used.get(), held);
    assert_eq!(registry.csg.get(), 0);
    assert!(ctx.borrow().nodes.live_class_ids("NegateOperation").is_empty());
    drop(reservation);
    lua.load(r#"
        local pieces=negatePair()
        local restored=game:GetService("GeometryService"):SeparateAsync(pieces)
        assert(#restored==2 and #restored[2]:GetAttribute("Data")==8192)
        for _,piece in pieces do piece:Destroy() end
    "#).exec()?;
    assert_eq!(registry.used.get(), 0);
    Ok(())
}

#[cfg(test)]
#[test]
fn failed_split_releases_partial_results_and_history_before_retry() -> Result<()> {
    let (lua, ctx) = crate::rust_host::editable_tests::setup()?;
    let registry = ctx.borrow().assets.registry.clone();
    lua.load(r#"
        local a=Instance.new("Part")
        a.Size=p(2,2,2)
        local b=a:Clone()
        b.Position=p(8,0,0)
        local service=game:GetService("GeometryService")
        function splitPair() return service:UnionAsync(a,{b}) end
        local pieces=splitPair()
        pieces[2]:Destroy()
        first=pieces[1]
    "#).exec()?;
    let one_piece = registry.used.get();
    lua.load("first:Destroy()").exec()?;
    assert_eq!(registry.used.get(), 0);
    // Leave room for one complete result and only the next mesh header.
    let held = LIMIT - one_piece - HEADROOM;
    let reservation = Object::new(&ctx, "EditableMesh", held, || Payload::Mesh(Box::default())).unwrap();
    for _ in 0..3 {
        let serial = registry.next.get();
        lua.load(r#"
            local ok,msg=pcall(splitPair)
            assert(not ok and string.find(tostring(msg),"memory budget"),tostring(msg))
        "#).exec()?;
        assert_eq!(registry.next.get(), serial + 2);
        assert_eq!(registry.used.get(), held);
        assert_eq!(registry.by_id.borrow().len(), 1);
        assert!(ctx.borrow().nodes.live_class_ids("UnionOperation").is_empty());
    }
    drop(reservation);
    lua.load("local pieces=splitPair(); assert(#pieces==2); for _,p in pieces do p:Destroy() end").exec()?;
    assert_eq!(registry.used.get(), 0);
    Ok(())
}

#[cfg(test)]
#[test]
fn split_history_is_charged_once_and_released_with_last_piece() -> Result<()> {
    let (lua, ctx) = crate::rust_host::editable_tests::setup()?;
    let registry = ctx.borrow().assets.registry.clone();
    let baseline = registry.used.get();
    lua.load(r#"
        local a=Instance.new("Part")
        a.Size=p(2,2,2)
        a:SetAttribute("Label",string.rep("x",2048))
        local b=a:Clone()
        b.Position=p(8,0,0)
        pieces=game:GetService("GeometryService"):UnionAsync(a,{b})
        assert(#pieces==2)
        function csg() return stats():GetMemoryUsageMbForTag(Enum.DeveloperMemoryTag.GeometryCSG)*1048576 end
        charged=csg()
        assert(charged>=4096)
        local copy=pieces[1]:Clone()
        assert(csg()==charged)
        copy:Destroy()
    "#).exec()?;
    let total = registry.used.get() - baseline;
    let pieces = lua.globals().get::<Table>("pieces")?;
    let history_bytes = {
        let get = |i| {
            let part = pieces.raw_get::<Value>(i).unwrap();
            let id = world::instance_id(&part).unwrap();
            read(&asset(&ctx, &id).unwrap()).unwrap()
        };
        let history = get(1);
        assert!(Rc::ptr_eq(&history, &get(2)));
        history.bytes
    };
    lua.load("pieces[1]:Destroy(); assert(csg()==charged)").exec()?;
    let remaining = registry.used.get() - baseline;
    assert_eq!(total - remaining, remaining - history_bytes);
    lua.load(r#"
        local original=game:GetService("GeometryService"):SeparateAsync({pieces[2]})
        assert(#original==2 and #original[1]:GetAttribute("Label")==2048)
        pieces[2]:Destroy()
        assert(csg()==0)
    "#).exec()?;
    assert_eq!(registry.used.get(), baseline);
    Ok(())
}

pub(super) fn separate(lua: &Lua, ctx: &WorldRef, args: MultiValue) -> Result<Table> {
    let parts = table(args.front())?;
    if !(1..=128).contains(&parts.raw_len()) {
        return Err(err("Expected 1..128 parts"));
    }
    let mut pending = Vec::new();
    let mut count = 0;
    let mut bytes = 0;
    for i in 1..=parts.raw_len() {
        let id = world::instance_id_in(&parts.raw_get::<Value>(i)?, ctx)
            .filter(|id| world::is_a(ctx, id, "PartOperation"))
            .ok_or_else(|| err("PartOperation expected"))?;
        let input = Input::new(ctx, &id)?;
        let history = asset(ctx, &id)
            .as_ref()
            .and_then(read)
            .ok_or_else(|| err("Solid operation history is unavailable"))?;
        count += history.sources.len();
        // Repeated references share history, but each restored instance
        // receives its own property map, including any collision triangles.
        bytes += history.bytes;
        if count > 256 || bytes > 16 * 1024 * 1024 {
            return Err(err("Too many separated parts"));
        }
        let size = prop(ctx, &id, "MeshSize")?;
        let mut center = vec3(&world::get_property(ctx, &id, "__EditableMeshCenter")?)?;
        if let Some(offset) = world::stored_property(ctx, &id, "__SolidOrigin").filter(|v| !v.is_null()) {
            center = add(center, vec3(&offset)?);
        }
        let scale: V = std::array::from_fn(|i| input.size[i] / size[i].max(0.001));
        let inverse = movement::inverse(&history.sources[0].pose);
        pending.push((input, history, center, scale, inverse));
    }
    let list = lua.create_table_with_capacity(count, 0)?;
    for (input, history, center, scale, inverse) in pending {
        for source in &history.sources {
            let mut local = movement::compose(&inverse, &source.pose);
            local.position = std::array::from_fn(|i| (local.position[i] - center[i]) * scale[i]);
            let pose = movement::compose(&input.cf, &local);
            let mut props = source.properties.clone();
            if scale != [1.; 3] {
                if let Some(raw) = props.get_mut("PivotOffset") {
                    if let Ok(mut pivot) = movement::cframe_from_json_lenient(raw) {
                        // The scale axes belong to the solid, not the source.
                        // Rotate only the displacement into that frame and back;
                        // the authored pivot orientation stays local to the part.
                        if scale[0] == scale[1] && scale[1] == scale[2] {
                            pivot.position = mul(pivot.position, scale[0]);
                        } else {
                            let axes = CFrameValue::new([0.; 3], local.rotation);
                            let offset = transform(&axes, pivot.position);
                            let scaled = std::array::from_fn(|i| offset[i] * scale[i]);
                            pivot.position = transform(&movement::inverse(&axes), scaled);
                        }
                        *raw = movement::encode_frame(&pivot);
                    }
                }
            }
            let size: V = std::array::from_fn(|i| {
                let axis: V = std::array::from_fn(|j| local.rotation[3 * j + i] * scale[j]);
                source.size[i] * length(axis)
            });
            props.insert("Size".into(), json!({"$vector3":size}));
            for (key, value) in movement::part_fields(&pose) {
                props.insert(key.into(), value);
            }
            match world::create_with_tags(
                lua,
                ctx,
                &source.class,
                None,
                Some((&source.name, props)),
                Some(&source.attributes),
                &source.tags,
            ) {
                Ok(part) => list.raw_push(part)?,
                Err(e) => {
                    for item in list.sequence_values::<Value>().flatten() {
                        if let Some(id) = world::instance_id(&item) {
                            let _ = world::destroy_instance(lua, ctx, &id);
                        }
                    }
                    return Err(e);
                }
            }
        }
    }
    Ok(list)
}
