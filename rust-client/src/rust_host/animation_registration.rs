//! Local preview IDs snapshot a sequence; they never upload or fetch an asset.
use super::*;
use sha2::{Digest, Sha256};

fn name(ctx: &WorldRef, id: &str) -> mlua::Result<String> {
    ctx.borrow()
        .nodes
        .get(id)
        .filter(|n| !n.destroyed)
        .map(|n| n.name.clone())
        .ok_or_else(|| err("animation instance is destroyed"))
}
fn enum_number(ctx: &WorldRef, id: &str, key: &str, default: i64) -> mlua::Result<Json> {
    match world::get_property(ctx, id, key) {
        Ok(v) => v
            .get("$enum").and_then(|v| v.get("value"))
            .and_then(Json::as_i64)
            .map(|n| json!(n))
            .ok_or_else(|| err(format!("{key} must be an EnumItem"))),
        Err(error) => {
            if ctx.borrow().nodes.get(id).is_some_and(|n| !n.server_owned) {
                Ok(json!(default))
            } else {
                Err(error)
            }
        }
    }
}
fn rig_snapshot(ctx: &WorldRef, key: &str) -> mlua::Result<Json> {
    let mut fields = serde_json::Map::new();
    for field in animation_codec::RIG_FIELDS {
        if let Ok(value) = world::get_property(ctx, key, field) {
            if value.is_null() {
                continue;
            }
            let hex = if let Some(hex) = value.get("$bytes_hex").and_then(Json::as_str) {
                hex.to_owned()
            } else if let Some(text) = value.as_str() {
                text.bytes().map(|b| format!("{b:02x}")).collect::<String>()
            } else {
                return Err(err("animation rig field must contain bytes"));
            };
            fields.insert(field.into(), json!({"bytes_hex":hex}));
        }
    }
    Ok(json!({"name":name(ctx,key)?,"fields":fields,"interpreted":false}))
}

fn sequence(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Json> {
    #[derive(Clone, Copy, PartialEq)]
    enum Branch { Joints, Face, Preview }
    let mut remaining = 8 * 1024 * 1024usize;
    let mut save = |node: &str, target: &mut Json, key: &dyn Fn() -> String| -> mlua::Result<()> {
        let w = ctx.borrow();
        let attrs = &w.nodes.get(node).ok_or_else(|| err("missing animation node"))?.attributes;
        if attrs.is_empty() { return Ok(()); }
        let values = Json::Object(attrs.to_map());
        let bytes = crate::json_bounds::encoded_len(&values);
        if bytes > 60 * 1024 { return Err(err("animation attributes exceed node limit")); }
        let key = key();
        remaining = remaining.checked_sub(bytes + key.len())
            .ok_or_else(|| err("animation attribute budget exceeded"))?;
        target["preview_attributes"][key] = values;
        Ok(())
    };
    // Use the shared child index so unrelated projected instances stay lazy.
    let mut frames = Vec::new();
    let mut rigs = Vec::new();
    let mut count = 1;
    for key in &world::children(ctx, id) {
        if world::is_a(ctx, key, "AnimationRigData") {
            let mut rig = rig_snapshot(ctx,key)?;
            save(key, &mut rig, &|| "rig".into())?;
            if let Some(rows) = crate::rust_host::engine_methods::snapshot_rig(lua, key)? {
                count += rows.as_array().map_or(0, Vec::len);
                if count > 65_536 { return Err(err("local animation preview size limit exceeded")); }
                rig["authored_joints"] = rows;
            }
            rigs.push(rig);
            count += 1;
            continue;
        }
        if !world::is_a(ctx, key, "Keyframe") {
            // Roblox plays only the Keyframes; other children are ignored.
            continue;
        }
        count += 1;
        let time = world::get_property(ctx, key, "Time")?
            .as_f64()
            .filter(|n| n.is_finite() && (0. ..=86400.).contains(n))
            .ok_or_else(|| err("invalid Keyframe.Time"))?;
        let mut poses = Vec::new();
        let mut numbers = Vec::new();
        let mut markers = Vec::new();
        // A depth-first stream of ASCII kind/depth pairs preserves the exact
        // parent and sibling order even when several paths are identical.
        let mut layout = String::new();
        let mut metadata = json!({});
        save(key, &mut metadata, &|| "frame".into())?;
        let mut pending = world::children(ctx, key)
            .into_iter()
            .rev()
            .map(|id| (id, Vec::<String>::new(), Branch::Joints))
            .collect::<Vec<_>>();
        while let Some((node, mut path, branch)) = pending.pop() {
            count += 1;
            if count > 65_536 || path.len() >= 64 {
                return Err(err("local animation preview size limit exceeded"));
            }
            if !world::is_a(ctx, &node, "PoseBase")
                && !world::is_a(ctx, &node, "Folder")
                && !(path.is_empty() && world::is_a(ctx, &node, "KeyframeMarker"))
            {
                continue;
            }
            let node_name = name(ctx, &node)?;
            if world::is_a(ctx, &node, "KeyframeMarker") && path.is_empty() {
                layout.push_str("M!");
                save(&node, &mut metadata, &|| format!("marker:{}", markers.len()))?;
                markers.push(
                    json!({"name":node_name,"value":world::get_property(ctx,&node,"Value")?}),
                );
                continue;
            }
            path.push(node_name.clone());
            let depth = (b' ' + path.len() as u8) as char;
            // Match the asset decoder's class hierarchy, not just the names.
            // A preview child of a scalar cannot become a live joint again.
            let mut children = Branch::Preview;
            if world::is_a(ctx, &node, "Pose") && branch == Branch::Joints {
                children = Branch::Joints;
                layout.push('P');
                layout.push(depth);
                save(&node, &mut metadata, &|| format!("pose:{}", poses.len()))?;
                let frame = world::get_property(ctx, &node, "CFrame")?;
                let mut sample = json!({"path":path,"position":frame.get("$cframe").and_then(|v| v.get("position")),"rotation":frame.get("$cframe").and_then(|v| v.get("rotation"))});
                // Constructor defaults use integers; rebuilt poses use floats.
                // Serialize both the same way for stable registration IDs.
                for field in ["position","rotation"] {
                    if let Some(values) = sample[field].as_array_mut() {
                        for value in values {
                            if let Some(n) = value.as_f64() { *value = json!(n); }
                        }
                    }
                }
                for (property, field, default) in [
                    ("Weight", "weight", json!(1.)),
                    ("MaskWeight", "mask_weight", json!(0.)),
                    ("EasingStyle", "easing_style", json!(0)),
                    ("EasingDirection", "easing_direction", json!(0)),
                ] {
                    let value = if property.starts_with("Easing") {
                        enum_number(ctx, &node, property, 0)?
                    } else {
                        world::get_property(ctx, &node, property)?
                    };
                    if value.as_f64() != default.as_f64() {
                        sample[field] = value;
                    }
                }
                poses.push(sample);
            } else if world::is_a(ctx, &node, "Pose") {
                let row = layout.len()/2;
                save(&node, &mut metadata, &|| format!("preview_pose:{row}"))?;
                let mut props = json!({});
                for key in ["CFrame", "Weight", "MaskWeight", "EasingStyle", "EasingDirection"] {
                    props[key] = world::get_property(ctx, &node, key)?;
                }
                metadata["preview_joints"][row.to_string()] = json!({"name":node_name,"props":props});
                layout.push('J');
                layout.push(depth);
            } else if world::is_a(ctx, &node, "NumberPose") {
                let mut sample = json!({"value":world::get_property(ctx,&node,"Value")?.as_f64().ok_or_else(||err("invalid number pose value"))?,
                    "weight":world::get_property(ctx,&node,"Weight")?.as_f64().ok_or_else(||err("invalid number pose weight"))?,
                    "easing_style":enum_number(ctx,&node,"EasingStyle",0)?,"easing_direction":enum_number(ctx,&node,"EasingDirection",0)?});
                if branch == Branch::Face {
                    save(&node, &mut metadata, &|| format!("number:{}", numbers.len()))?;
                    sample["path"] = json!(path);
                    numbers.push(sample);
                    layout.push('N');
                } else {
                    // Editable numeric nodes are not necessarily facial channels.
                    // Their parent is already encoded by the depth-first layout.
                    let row = layout.len()/2;
                    save(&node, &mut metadata, &|| format!("scalar:{row}"))?;
                    sample["name"] = json!(node_name);
                    metadata["preview_numbers"][row.to_string()] = sample;
                    layout.push('S');
                }
                layout.push(depth);
            } else if world::is_a(ctx, &node, "Folder")
                && branch == Branch::Joints
                && node_name == "FaceControls"
                && path.len() >= 2
                && path[path.len() - 2] == "Head"
            {
                children = Branch::Face;
                save(&node, &mut metadata, &|| format!("folder:{}", layout.len()/2))?;
                layout.push('F');
                layout.push(depth);
            } else
            {
                // Not a pose (an editor's leftover value object): Roblox ignores it
                // and everything under it.
                continue;
            }
            pending.extend(
                world::children(ctx, &node)
                    .into_iter()
                    .rev()
                    .map(|id| (id, path.clone(), children)),
            );
            if pending.len() + count > 65_536 {
                return Err(err("local animation preview size limit exceeded"));
            }
        }
        let mut frame = json!({"time":time,"name":name(ctx,key)?,"poses":poses,"number_poses":numbers,"markers":markers});
        if layout.len() != poses.len() * 2 {
            frame["preview_layout"] = Json::String(layout);
        }
        frame.as_object_mut().unwrap().append(metadata.as_object_mut().unwrap());
        frames.push(frame);
    }
    frames.sort_by(|a, b| {
        a["time"]
            .as_f64()
            .unwrap()
            .total_cmp(&b["time"].as_f64().unwrap())
    });
    if count > 65_536 {
        return Err(err("local animation preview size limit exceeded"));
    }
    let mut result =
        json!({"version":1,"kind":"KeyframeSequence","name":name(ctx,id)?,
        "authored_hip_height":world::get_property(ctx,id,"AuthoredHipHeight").unwrap_or(json!(1.35)),
        "length":frames.last().map(|f|f["time"].clone()).unwrap_or(json!(0.)),
        "looped":world::get_property(ctx,id,"Loop")?,"priority":enum_number(ctx,id,"Priority",1000)?,"keyframes":frames,"rig_data":rigs});
    save(id, &mut result, &|| "root".into())?;
    Ok(result)
}

// Snapshot authored definitions independently of timeline evaluation.
fn register_graph(lua: &Lua, ctx: &WorldRef, id: &str, active: bool) -> mlua::Result<MultiValue> {
    use mlua::ObjectLike as _;
    let mut nodes = Vec::new();
    let mut remaining = 64 * 1024usize;
    let children = world::children(ctx, id);
    let mut indices = HashMap::new();
    let mut outputs = Vec::new();
    let mut output_offsets = Vec::new();
    let mut wires = Vec::new();
    for (parent, child) in children.iter().enumerate() {
        // Keep the original child slot for reconstruction, but a skeleton
        // cannot be the source or destination of a pose wire.
        if world::is_a(ctx, child, "AnimationRigData") {
            if !world::children(ctx,child).is_empty() {
                return Err(err("unsupported animation rig child"));
            }
            continue;
        }
        indices.insert(child.clone(),parent);
        let first_wire = wires.len();
        for input in world::children(ctx, child) {
            if world::is_a(ctx, &input, "AnimationValueOutputDefinition") {
                if !world::is_a(ctx, child, "AnimationValueNodeDefinition") || !world::children(ctx,&input).is_empty() {
                    return Err(err("invalid animation value output"));
                }
                let attributes = ctx.borrow().nodes.get(&input).filter(|n| n.attributes_known)
                    .ok_or_else(|| err("animation output attributes unavailable"))?.attributes.to_map();
                let output = animation_parameters::ValueOutput { parent, name: name(ctx,&input)?, attributes };
                remaining = remaining.checked_sub(serde_json::to_vec(&output).map_err(mlua::Error::external)?.len())
                    .ok_or_else(|| err("animation graph exceeds local preview limits"))?;
                indices.insert(input, children.len()+outputs.len());
                if wires.len() > first_wire || !output_offsets.is_empty() {
                    output_offsets.resize(outputs.len(),0);
                    output_offsets.push(wires.len());
                }
                outputs.push(output);
            } else {
                wires.push((parent,input));
            }
        }
    }
    // Input properties can have their own value wires. Append them after
    // the pose links so the snapshot's target indices are in creation order.
    let parent_count = children.len()+outputs.len();
    let mut nested = Vec::new();
    for (i,(_,input)) in wires.iter().enumerate() {
        for child in world::children(ctx,input) {
            nested.push((parent_count+i,child));
        }
    }
    wires.extend(nested);
    let mut links = Vec::new();
    for (target, input) in wires {
            if !world::is_a(ctx, &input, "ObjectValue") ||
                (target >= parent_count && !world::children(ctx, &input).is_empty()) {
                return Err(err("unsupported animation graph connection"));
            }
            let value = world::get_property(ctx, &input, "Value")?;
            let wire_name = name(ctx, &input)?;
            let mut attributes = ctx.borrow().nodes.get(&input).filter(|n| n.attributes_known)
                .ok_or_else(|| err("animation link attributes are unavailable"))?.attributes.to_map();
            let source = if value.is_null() { None } else {
                let key = value.as_str().or_else(|| value.get("$ref")?.as_str())
                    .ok_or_else(|| err("invalid pose connection"))?;
                if target < children.len() && wire_name == "Mask" && world::is_a(ctx,&children[target],"AnimationNodeDefinition")
                    && world::get_property(ctx,&children[target],"NodeType")?["$enum"]["value"].as_i64()
                        .and_then(|v| crate::rust_host::enums::catalog_name("AnimationNodeType",v)) == Some("MaskNode") {
                    // Shared masks are data, not graph edges. Capture numeric
                    // weights only, within the normal serialized graph budget.
                    attributes = ctx.borrow().nodes.get(key)
                        .filter(|n| !n.destroyed && n.attributes_known)
                        .ok_or_else(|| err("animation mask attributes unavailable"))?
                        .attributes.to_map();
                    attributes.retain(|_,v| v.is_number());
                    None
                } else {
                    Some(*indices.get(key).ok_or_else(|| err("pose connection outside graph"))?)
                }
            };
            if target >= parent_count && !source.is_some_and(|i| i>=children.len()) {
                return Err(err("animation input property requires a value output"));
            }
            let link = animation_parameters::PoseLink { target, source, name: wire_name, attributes };
            remaining = remaining.checked_sub(serde_json::to_vec(&link).map_err(mlua::Error::external)?.len())
                .ok_or_else(|| err("animation graph exceeds local preview limits"))?;
            links.push(link);
    }
    for child in children {
        let mut rig = None;
        let pins = if world::is_a(ctx, &child, "AnimationNodeDefinition") {
            let Value::UserData(node) = world::instance(lua, ctx, &child)? else {
                return Err(err("invalid animation graph node"));
            };
            Some(node.call_method::<Vec<String>>("GetOrderedInputPinNames", ())?)
        } else if world::is_a(ctx, &child, "AnimationValueNodeDefinition") {
            None
        } else if world::is_a(ctx, &child, "AnimationRigData") {
            let mut data = rig_snapshot(ctx,&child)?;
            animation_tree::rig_properties(&data)?;
            if let Some(rows) = crate::rust_host::engine_methods::snapshot_rig(lua,&child)? {
                crate::rust_host::engine_methods::validate_rig(&rows)?;
                data["authored_joints"] = rows;
            }
            rig = Some(Box::new(data));
            None
        } else {
            return Err(err("unsupported animation graph child"));
        };
        let attributes = ctx.borrow().nodes.get(&child).filter(|n| n.attributes_known)
            .ok_or_else(|| err("animation node attributes are unavailable"))?.attributes.to_map();
        let node = animation_parameters::GraphNode {
            name: name(ctx, &child)?,
            properties: if rig.is_some() { serde_json::Map::new() } else { serde_json::Map::from_iter([
                ("NodeId".into(), world::get_property(ctx, &child, "NodeId")?),
                ("NodeType".into(), world::get_property(ctx, &child, "NodeType")?),
            ]) },
            rig,
            attributes,
            pins,
        };
        remaining = remaining.checked_sub(serde_json::to_vec(&node).map_err(mlua::Error::external)?.len())
            .ok_or_else(|| err("animation graph exceeds local preview limits"))?;
        nodes.push(node);
    }
    let defaults = {
        let world = ctx.borrow();
        let graph = world.nodes.get(id).filter(|n| !n.destroyed && n.attributes_known)
            .ok_or_else(|| err("Animation graph attributes are unavailable"))?;
        graph.attributes.to_map()
    };
    let graph = animation_parameters::LocalGraph {
        name: name(ctx, id)?,
        properties: serde_json::Map::from_iter([
            ("Loop".into(), world::get_property(ctx, id, "Loop")?),
            ("Priority".into(), world::get_property(ctx, id, "Priority")?),
        ]),
        defaults,
        nodes,
        outputs,
        output_offsets,
        links,
    };
    let bytes = serde_json::to_vec(&graph).map_err(mlua::Error::external)?;
    if graph.name.len() > 1024 || bytes.len() > 64 * 1024 {
        return Err(err("animation graph exceeds local preview limits"));
    }
    let reference = format!(
        "{}://rove-graph-{:x}",
        if active { "active" } else { "hash" },
        Sha256::digest(&bytes)
    );
    let mut store = ensure_store(lua);
    let inserted = !store.local_graphs.contains_key(&reference);
    if inserted {
        if (!store.knows_animation(&reference) && store.animation_count() >= MAX_ANIMATION_REFERENCES)
            || bytes.len() > ANIMATION_CLIP_BUDGET.saturating_sub(store.animation_clip_bytes)
        {
            return Err(err("animation graph cache limit exceeded"));
        }
        store.animation_requested.remove(&reference);
        store.animation_errors.remove(&reference);
        store.animation_clip_bytes += bytes.len();
        store.local_graphs.insert(reference.clone(), Rc::new(graph));
    }
    drop(store);
    if inserted {
        content_status::publish(lua, ctx, &reference, content_status::Status::Success)?;
    }
    Ok(MultiValue::from_vec(vec![Value::String(lua.create_string(reference)?)]))
}

fn register(lua: &Lua, ctx: &WorldRef, provider: &str, args: MultiValue, active: bool) -> mlua::Result<MultiValue> {
    let arg = args
        .front()
        .ok_or_else(|| err("animation registration expects a KeyframeSequence"))?;
    if world::is_a(ctx, provider, "AnimationClipProvider") && world::instance_belongs_to(arg, ctx) {
        if let Some(id) = world::instance_id(arg).filter(|id| world::is_a(ctx,id,"AnimationGraphDefinition")) {
            return register_graph(lua, ctx, &id, active);
        }
    }
    let allow_curves = world::is_a(ctx, provider, "AnimationClipProvider");
    let id = world::instance_id(arg)
        .filter(|id| {
            world::instance_belongs_to(arg, ctx) && (world::is_a(ctx, id, "KeyframeSequence")
                || (allow_curves && world::is_a(ctx, id, "CurveAnimation")))
        })
        .ok_or_else(|| err("invalid animation for this provider or world"))?;
    let mut clip = sequence(lua, ctx, &id)?;
    let preview = if world::is_a(ctx, &id, "CurveAnimation") {
        let rigs = clip["rig_data"].as_array().map_or(0, Vec::len);
        let (frames, preview) = crate::rust_host::curves::animation_frames(ctx, &id, rigs)?;
        clip["length"] = frames.last().map(|frame| frame["time"].clone()).unwrap_or(json!(0.));
        clip["keyframes"] = Json::Array(frames);
        Some(Rc::new(preview))
    } else { None };
    let mut digest = Sha256::new();
    serde_json::to_writer(&mut digest, &clip).map_err(mlua::Error::external)?;
    if let Some(tree) = &preview {
        serde_json::to_writer(&mut digest, tree).map_err(mlua::Error::external)?;
    }
    let reference = format!(
        "{}://rove-{:x}",
        if active { "active" } else { "hash" },
        digest.finalize()
    );
    let (inserted, previous_error) = {
        let mut store = ensure_store(lua);
        if store.animation_clips.contains_key(&reference) {
            return Ok(MultiValue::from_vec(vec![Value::String(
                lua.create_string(&reference)?,
            )]));
        }
        if !store.knows_animation(&reference) && store.animation_count() >= MAX_ANIMATION_REFERENCES {
            return Err(err("animation asset request limit exceeded"));
        }
        if let Some(tree) = preview {
            if tree.bytes > ANIMATION_CLIP_BUDGET.saturating_sub(store.animation_clip_bytes) {
                return Err(err("curve preview cache limit exceeded"));
            }
            store.animation_clip_bytes += tree.bytes;
            store.local_curves.insert(reference.clone(),tree);
        }
        (store.animation_requested.insert(reference.clone()), store.animation_errors.remove(&reference))
    };
    if let Err(error) =
        complete_animation_entries(lua, &[json!({"reference":reference,"clip":clip})], false, true)
    {
        let mut store = ensure_store(lua);
        // A failed validation must not cancel another fetch. A signal error
        // after commit, on the other hand, must not undo a valid clip.
        if !store.animation_clips.contains_key(&reference) {
            if let Some(tree) = store.local_curves.remove(&reference) {
                store.animation_clip_bytes -= tree.bytes;
            }
            if inserted {
                store.animation_requested.remove(&reference);
            }
            if let Some(reason) = previous_error {
                store.animation_errors.insert(reference, reason);
            }
        }
        return Err(error);
    }
    Ok(MultiValue::from_vec(vec![Value::String(
        lua.create_string(&reference)?,
    )]))
}
fn register_active(
    lua: &Lua,
    ctx: &WorldRef,
    provider: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    register(lua, ctx, provider, args, true)
}
fn register_hash(lua: &Lua, ctx: &WorldRef, provider: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    register(lua, ctx, provider, args, false)
}

fn enum_kind(ctx: &WorldRef, id: &str, key: &str) -> Option<(&'static str, i64)> {
    match key {
        "Priority" if world::is_a(ctx, id, "AnimationClip") => Some(("AnimationPriority", 1000)),
        "EasingStyle" if world::is_a(ctx, id, "PoseBase") => Some(("PoseEasingStyle", 0)),
        "EasingDirection" if world::is_a(ctx, id, "PoseBase") => Some(("PoseEasingDirection", 0)),
        _ => None,
    }
}
fn get_enum(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<Option<Value>> {
    let Some((kind, default)) = enum_kind(ctx, id, key) else {
        return Ok(None);
    };
    if world::get_property(ctx, id, key).is_ok() {
        return Ok(None);
    }
    if ctx.borrow().nodes.get(id).is_some_and(|n| n.server_owned) {
        return Ok(None);
    }
    Ok(Some(values::from_json(
        lua,
        &json!({"$enum":{"type":kind,"value":default}}),
    )?))
}
fn set_enum(lua: &Lua, ctx: &WorldRef, id: &str, key: &str, input: Value) -> mlua::Result<bool> {
    let Some((kind, _)) = enum_kind(ctx, id, key) else {
        return Ok(false);
    };
    let Value::UserData(value) = &input else {
        return Err(err(format!("{key} expects Enum.{kind}")));
    };
    if !super::super::enums::enum_item_matches(value, kind)? {
        return Err(err(format!("{key} expects Enum.{kind}")));
    }
    world::set_property(lua, ctx, id, key, values::to_json(lua, &input)?)?;
    Ok(true)
}
fn get_style(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<Value>> {
    get_enum(lua, ctx, id, "EasingStyle")
}
fn get_direction(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<Value>> {
    get_enum(lua, ctx, id, "EasingDirection")
}
fn get_priority(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<Value>> {
    get_enum(lua, ctx, id, "Priority")
}
fn add_child(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    reparent(lua, ctx, id, args, true)
}
fn remove_child(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    reparent(lua, ctx, id, args, false)
}
fn reparent(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
    add: bool,
) -> mlua::Result<MultiValue> {
    let value = args
        .front()
        .ok_or_else(|| err("animation child method expects an Instance"))?;
    let child = world::instance_id(value)
        .filter(|_| world::instance_belongs_to(value, ctx))
        .ok_or_else(|| err("animation child must be an Instance in this world"))?;
    if !ctx.borrow().nodes.get(&child).is_some_and(|n| !n.destroyed) {
        return Err(err("animation child was destroyed"));
    }
    world::set_property(
        lua,
        ctx,
        &child,
        "Parent",
        if add { json!({"$ref":id}) } else { Json::Null },
    )?;
    Ok(MultiValue::new())
}
fn list(lua: &Lua, ctx: &WorldRef, id: &str, class: &str) -> mlua::Result<MultiValue> {
    let result = lua.create_table()?;
    for child in world::children(ctx, id)
        .into_iter()
        .filter(|id| world::is_a(ctx, id, class))
    {
        result.raw_push(world::instance(lua, ctx, &child)?)?;
    }
    Ok(MultiValue::from_vec(vec![Value::Table(result)]))
}
fn keyframes(lua: &Lua, ctx: &WorldRef, id: &str, _: MultiValue) -> mlua::Result<MultiValue> {
    list(lua, ctx, id, "Keyframe")
}
fn poses(lua: &Lua, ctx: &WorldRef, id: &str, _: MultiValue) -> mlua::Result<MultiValue> {
    list(lua, ctx, id, "Pose")
}
fn markers(lua: &Lua, ctx: &WorldRef, id: &str, _: MultiValue) -> mlua::Result<MultiValue> {
    list(lua, ctx, id, "KeyframeMarker")
}
fn length(_: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<Value>> {
    if !world::is_a(ctx, id, "KeyframeSequence") {
        return Ok(None);
    }
    let mut length = 0.0_f64;
    for key in world::children(ctx, id)
        .into_iter()
        .filter(|id| world::is_a(ctx, id, "Keyframe"))
    {
        if let Ok(time) = world::get_property(ctx, &key, "Time") {
            if let Some(time) = time.as_f64() {
                length = length.max(time);
            }
        }
    }
    Ok(Some(Value::Number(length)))
}
pub(super) fn install(ctx: &WorldRef) {
    world::register_method(
        ctx,
        "AnimationClipProvider",
        "RegisterAnimationClip",
        register_hash,
    );
    for (class, add, remove, get, getter) in [
        (
            "KeyframeSequence",
            "AddKeyframe",
            "RemoveKeyframe",
            "GetKeyframes",
            keyframes as world::Method,
        ),
        ("Keyframe", "AddPose", "RemovePose", "GetPoses", poses),
        (
            "Keyframe",
            "AddMarker",
            "RemoveMarker",
            "GetMarkers",
            markers,
        ),
        ("Pose", "AddSubPose", "RemoveSubPose", "GetSubPoses", poses),
    ] {
        world::register_method(ctx, class, add, add_child);
        world::register_method(ctx, class, remove, remove_child);
        world::register_method(ctx, class, get, getter);
    }
    world::register_getter(ctx, "Length", length);

    world::register_method(
        ctx,
        "AnimationClipProvider",
        "RegisterActiveAnimationClip",
        register_active,
    );
    world::register_method(
        ctx,
        "KeyframeSequenceProvider",
        "RegisterActiveKeyframeSequence",
        register_active,
    );
    world::register_method(
        ctx,
        "KeyframeSequenceProvider",
        "RegisterKeyframeSequence",
        register_hash,
    );
    for (key, getter) in [
        ("EasingStyle", get_style as world::Getter),
        ("EasingDirection", get_direction),
        ("Priority", get_priority),
    ] {
        world::register_getter(ctx, key, getter);
        world::register_keyed_setter(ctx, key, set_enum);
    }
}
