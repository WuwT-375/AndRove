//! Snapshot authored channels into the same timeline used by curve assets.
use super::*;

#[derive(Serialize)]
struct PreviewNode {
    parent: Option<usize>,
    class: String,
    name: String,
    properties: serde_json::Map<String, Json>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attributes: Option<Box<serde_json::Map<String, Json>>>,
    keys: Option<Arc<Data>>,
}

#[derive(Serialize)]
pub(in crate::rust_host) struct CurvePreview {
    nodes: Vec<PreviewNode>,
    #[serde(skip)]
    joints: Vec<Joint>,
    #[serde(skip)]
    numbers: Vec<Arc<Data>>,
    #[serde(skip)]
    pub(in crate::rust_host) bytes: usize,
}

impl CurvePreview {
    pub(in crate::rust_host) fn imported(
        clip: &Json,
        joint_paths: impl Iterator<Item = Vec<String>>,
        number_paths: impl Iterator<Item = Vec<String>>,
    ) -> Option<Self> {
        use std::collections::BTreeMap;
        let rows = clip.get(animation_codec::CURVE_TREE)?.as_array()?;
        let mut nodes = vec![PreviewNode {
            parent: None,
            class: "CurveAnimation".into(),
            name: clip["name"].as_str()?.to_owned(),
            attributes: None,
            properties: serde_json::Map::from_iter([
                ("Loop".into(), clip["looped"].clone()),
                (
                    "Priority".into(),
                    json!({"$enum":{"type":"AnimationPriority","value":clip["priority"].as_i64().unwrap_or(2)}}),
                ),
            ]),
            keys: None,
        }];
        let mut bytes = 256 + nodes[0].name.len();
        let mut joints = BTreeMap::<Vec<String>, Joint>::new();
        let mut numbers = BTreeMap::new();
        // Keep auxiliary curves editable, but only bind axes below the
        // corresponding named joint container, exactly as the codec does.
        let mut axes_for = vec![None];
        for row in rows {
            let parent = usize::try_from(row[0].as_u64()?).ok()?;
            let owner = nodes.get(parent)?;
            let class = row[1].as_str()?;
            let name = row[2].as_str()?;
            if name.len() > 256 {
                return None;
            }
            let mut properties = serde_json::Map::new();
            let mut keys = None;
            let mut axis_kind = None;
            match class {
                "Folder" => {}
                "ValueCurve" => {
                    let data = if row[3].is_null() {
                        Data::Variant(Vec::new())
                    } else {
                        variant::decode_binary(&values::decode_hex(row[3].as_str()?, MAX_BYTES).ok()?)?
                    };
                    bytes += data.bytes();
                    keys = Some(Arc::new(data));
                }
                "MarkerCurve" => {
                    let data = if row[3].is_null() {
                        Data::Marker(Vec::new())
                    } else {
                        marker_data(&values::decode_hex(row[3].as_str()?, MAX_MARKER_BYTES).ok()?)?
                    };
                    bytes += data.bytes();
                    keys = Some(Arc::new(data));
                }
                "Vector3Curve" | "EulerRotationCurve" | "FloatCurve" | "RotationCurve" => {
                    let mut path = Vec::new();
                    let mut cursor = Some(parent);
                    while let Some(i) = cursor {
                        let node = &nodes[i];
                        if node.class == "Folder" {
                            path.push(node.name.clone());
                        }
                        if path.len() > 64 {
                            return None;
                        }
                        cursor = node.parent;
                    }
                    path.reverse();
                    let facial_folder = owner.class == "Folder" && owner.name == "FaceControls"
                        && owner.parent.and_then(|i| nodes.get(i))
                            .is_some_and(|p| p.class == "Folder" && p.name == "Head");
                    if class == "RotationCurve" {
                        let data = Arc::new(if row[3].is_null() {
                            Data::Rotation(Vec::new())
                        } else {
                            rotation_data(&values::decode_hex(row[3].as_str()?, MAX_ROTATION_BYTES).ok()?)?
                        });
                        bytes += data.bytes();
                        keys = Some(data.clone());
                        if owner.class == "Folder" && !facial_folder && name == "Rotation" && data.len().ok()? > 0 {
                            joints.entry(path).or_default().rotation = Some(data);
                        }
                    } else if class == "FloatCurve" {
                        let data = Arc::new(if row[3].is_null() {
                            Data::Float(Vec::new())
                        } else {
                            float_data(
                                &values::decode_hex(row[3].as_str()?, 16 + MAX_KEYS * 18).ok()?,
                            )?
                        });
                        bytes += data.bytes();
                        keys = Some(data.clone());
                        if facial_folder && !row[3].is_null()
                        {
                            path.push(name.into());
                            numbers.insert(path, data);
                        } else if let (Some(rotation), Some(axis)) = (
                            axes_for[parent],
                            ["X", "Y", "Z"].iter().position(|&a| a == name),
                        ) {
                            let joint = joints.get_mut(&path)?;
                            let axes = if rotation {
                                &mut joint.angles
                            } else {
                                &mut joint.position
                            };
                            axes[axis].get_or_insert(data);
                        }
                    } else {
                        let rotation = class == "EulerRotationCurve";
                        let order = row[3].as_u64().unwrap_or(0);
                        if rotation {
                            if order > 5 {
                                return None;
                            }
                            properties.insert(
                                "RotationOrder".into(),
                                json!({"$enum":{"type":"RotationOrder","value":order}}),
                            );
                        }
                        if owner.class == "Folder"
                            && !facial_folder
                            && name == if rotation { "Rotation" } else { "Position" }
                        {
                            let joint = joints.entry(path).or_default();
                            axis_kind = Some(rotation);
                            // The last matching container replaces all axes.
                            if rotation {
                                joint.order = order as usize;
                                joint.angles = Default::default();
                            } else {
                                joint.position = Default::default();
                            }
                        }
                    }
                }
                _ => return None,
            }
            bytes += 256 + class.len() + name.len();
            if bytes > MAX_BYTES {
                return None;
            }
            axes_for.push(axis_kind);
            nodes.push(PreviewNode {
                parent: Some(parent),
                class: class.into(),
                name: name.into(),
                properties,
                attributes: None,
                keys,
            });
        }
        if !joints.keys().cloned().eq(joint_paths) || !numbers.keys().cloned().eq(number_paths) {
            return None;
        }
        bytes += joints.len() * std::mem::size_of::<Joint>()
            + numbers.len() * std::mem::size_of::<Arc<Data>>();
        Some(Self {
            nodes,
            bytes,
            joints: joints.into_values().collect(),
            numbers: numbers.into_values().collect(),
        })
    }

    fn capture(ctx: &WorldRef, root: &str) -> mlua::Result<Self> {
        let mut nodes = Vec::new();
        let mut pending = vec![(root.to_owned(), None)];
        let mut bytes = 0;
        while let Some((id, parent)) = pending.pop() {
            let kind = class(ctx, &id)?;
            if parent.is_some()
                && !stores_keys(&kind)
                && !matches!(
                    kind.as_str(),
                    "Folder" | "Vector3Curve" | "EulerRotationCurve"
                )
            {
                continue;
            }
            let (name, attributes) = {
                let w = ctx.borrow();
                let node = w.nodes.get(&id).ok_or_else(|| err("missing curve node"))?;
                let attrs =
                    (!node.attributes.is_empty()).then(|| Box::new(node.attributes.to_map()));
                (node.name.clone(), attrs)
            };
            if let Some(attrs) = &attributes {
                let size =
                    crate::json_bounds::serialized_len(attrs).map_err(mlua::Error::external)?;
                if size > 64 * 1024 {
                    return Err(err("curve attributes exceed node limit"));
                }
                bytes += size + attrs.len() * std::mem::size_of::<(String, Json)>();
            }
            let mut properties = serde_json::Map::new();
            let fields: &[&str] = match kind.as_str() {
                "CurveAnimation" => &["Priority", "Loop"],
                "EulerRotationCurve" => &["RotationOrder"],
                _ => &[],
            };
            for &key in fields {
                properties.insert(key.into(), world::get_property(ctx, &id, key)?);
            }
            let keys = if stores_keys(&kind) {
                let keys = data(ctx, &id)?;
                keys.len()?;
                bytes += keys.bytes();
                Some(keys)
            } else {
                None
            };
            bytes += name.len() + kind.len() + 256;
            if bytes > MAX_BYTES || nodes.len() >= 65536 || name.len() > 1024 {
                return Err(err("curve preview exceeds storage limit"));
            }
            let index = nodes.len();
            nodes.push(PreviewNode {
                parent,
                class: kind,
                name,
                properties,
                attributes,
                keys,
            });
            pending.extend(
                world::children(ctx, &id)
                    .into_iter()
                    .rev()
                    .map(|id| (id, Some(index))),
            );
        }
        Ok(Self {
            nodes,
            bytes,
            joints: vec![],
            numbers: vec![],
        })
    }

    pub(in crate::rust_host) fn joint(&self, index: usize, time: f64) -> mlua::Result<CFrameValue> {
        self.joints[index].sample(time)
    }

    pub(in crate::rust_host) fn number(&self, index: usize, time: f64) -> f64 {
        let Data::Float(keys) = self.numbers[index].as_ref() else {
            unreachable!()
        };
        sample_float(keys, time).unwrap_or_default()
    }

    pub(in crate::rust_host) fn advance(
        &self,
        lua: &Lua,
        ctx: &WorldRef,
        ids: &mut Vec<String>,
    ) -> mlua::Result<bool> {
        let node = &self.nodes[ids.len()];
        let parent = node.parent.map(|i| ids[i].as_str());
        if parent.is_some_and(|id| !ctx.borrow().nodes.is_live(id)) {
            return Err(err("curve preview was destroyed during loading"));
        }
        let value = world::create_initialized_instance(
            lua,
            ctx,
            &node.class,
            parent,
            Some((&node.name, node.properties.clone())),
            node.attributes.as_deref(),
        )?;
        let id = world::instance_id(&value).ok_or_else(|| err("invalid curve preview node"))?;
        ids.push(id.clone());
        if let Some(keys) = &node.keys {
            let actor = world::uses_actor_namespace(ctx);
            let mut w = ctx.borrow_mut();
            w.curve_state.put(
                &id,
                Entry {
                    data: keys.clone(),
                    received_revision: None,
                },
            )?;
            if actor {
                let state = w.curve_state.record(&id);
                let row = w
                    .effects
                    .get_mut("mutations")
                    .and_then(Json::as_array_mut)
                    .and_then(|rows| rows.iter_mut().rev().find(|r| r["node"]["id"] == id))
                    .ok_or_else(|| err("missing curve preview creation"))?;
                if crate::json_bounds::encoded_len(&state) + crate::json_bounds::encoded_len(row)
                    > 70 * 1024
                {
                    return Err(err("curve exceeds actor preview limit"));
                }
                row["node"]["curve_state"] = state;
            }
        }
        Ok(ids.len() == self.nodes.len())
    }
}

#[derive(Default)]
struct Joint {
    position: [Option<Arc<Data>>; 3],
    angles: [Option<Arc<Data>>; 3],
    order: usize,
    rotation: Option<Arc<Data>>,
}

fn values(axes: &[Option<Arc<Data>>; 3], t: f64) -> [f64; 3] {
    std::array::from_fn(|i| match axes[i].as_deref() {
        Some(Data::Float(keys)) => sample_float(keys, t).unwrap_or_default(),
        _ => 0.,
    })
}

fn scalar_changes(a: &FloatCurveKey, b: &FloatCurveKey) -> bool {
    animation_codec::scalar_moves(a.value,b.value,a.interpolation==2,
        a.right.unwrap_or(0.),b.left.unwrap_or(0.))
}

impl Joint {
    fn motion(&self, time: f64) -> animation_codec::PoseMotion {
        let mut motion = animation_codec::PoseMotion::default();
        for axis in self.position.iter().chain(self.angles.iter().filter(|_| self.rotation.is_none())).flatten() {
            if let Data::Float(keys) = axis.as_ref() {
                motion.include(keys,time,|k| k.time,|k| k.interpolation==0,scalar_changes);
            }
        }
        if let Some(Data::Rotation(keys)) = self.rotation.as_deref() {
            motion.include(keys,time,|k| k.time,|k| k.interpolation==0,|a,b| a.rotation!=b.rotation);
        }
        motion
    }
    fn sample(&self, time: f64) -> mlua::Result<CFrameValue> {
        let position = values(&self.position, time);
        let rotation = if let Some(Data::Rotation(keys)) = self.rotation.as_deref() {
            sample_rotation(keys, time)?
        } else {
            let [x, y, z] = values(&self.angles, time);
            cframe::ordered_euler(x, y, z, self.order)?.rotation
        };
        Ok(CFrameValue::new(position, rotation))
    }
}

pub(in crate::rust_host) fn animation_frames(
    ctx: &WorldRef,
    id: &str,
    rigs: usize,
) -> mlua::Result<(Vec<Json>, CurvePreview)> {
    let mut pending = vec![(id.to_owned(), Vec::<String>::new())];
    let mut joints = Vec::new();
    let mut numbers = Vec::new();
    let mut markers = Vec::new();
    let mut times = Vec::new();
    let mut key_count = 0;
    let mut spans = Vec::new();
    let mut jumps = Vec::new();
    let mut nodes = 0;
    let mut read = |key: &str| -> mlua::Result<Arc<Data>> {
        let data = data(ctx, key)?;
        let len = data.len()?;
        key_count += len;
        if key_count > 65536 {
            return Err(err("curve animation key limit exceeded"));
        }
        match data.as_ref() {
            Data::Float(keys) => animation_codec::motion_runs(&mut spans, keys, |k| k.time, |a,b| {
                if a.interpolation == 0 && scalar_changes(a,b) { jumps.push(b.time); }
                a.interpolation != 0 && scalar_changes(a,b)
            }),
            Data::Rotation(keys) => animation_codec::motion_runs(&mut spans, keys,
                |k| k.time, |a,b| {
                    if a.interpolation == 0 && a.rotation != b.rotation { jumps.push(b.time); }
                    a.interpolation != 0 && a.rotation != b.rotation
                }),
            _ => {}
        }
        for i in 0..len {
            let t = data.time(i);
            if !t.is_finite() || t > 86400. {
                return Err(err("invalid curve animation time"));
            }
            if t >= 0. {
                times.push(t);
            }
        }
        Ok(data)
    };
    while let Some((folder, path)) = pending.pop() {
        let mut joint = Joint::default();
        let mut active = false;
        for child in world::children(ctx, &folder) {
            nodes += 1;
            if nodes > 65536 || path.len() > 64 {
                return Err(err("curve animation hierarchy limit exceeded"));
            }
            let name = ctx
                .borrow()
                .nodes
                .get(&child)
                .ok_or_else(|| err("missing curve"))?
                .name
                .clone();
            if name.len() > 256 {
                return Err(err("curve name too long"));
            }
            match class(ctx, &child)?.as_str() {
                "Folder" => {
                    let mut next = path.clone();
                    next.push(name);
                    pending.push((child, next));
                }
                "FloatCurve" if path.ends_with(&["Head".into(), "FaceControls".into()]) => {
                    let data = read(&child)?;
                    if data.len()? > 0 {
                        let mut channel = path.clone();
                        channel.push(name);
                        numbers.push((channel, data));
                    }
                }
                "RotationCurve" if name == "Rotation" && !path.is_empty() => {
                    let data = read(&child)?;
                    if data.len()? > 0 {
                        joint.rotation = Some(data);
                        active = true;
                    }
                }
                kind if !path.is_empty()
                    && matches!(
                        (kind, name.as_str()),
                        ("Vector3Curve", "Position") | ("EulerRotationCurve", "Rotation")
                    ) =>
                {
                    let axes = if kind == "Vector3Curve" {
                        &mut joint.position
                    } else {
                        let order = world::get_property(ctx, &child, "RotationOrder")?;
                        joint.order = order["$enum"]["value"]
                            .as_u64()
                            .filter(|n| *n < 6)
                            .ok_or_else(|| err("invalid rotation order"))?
                            as usize;
                        &mut joint.angles
                    };
                    for (i, axis) in ["X", "Y", "Z"].iter().enumerate() {
                        if let Some(key) = axis_child(ctx, &child, axis) {
                            let data = read(&key)?;
                            active |= data.len()? > 0;
                            axes[i] = Some(data);
                        }
                    }
                }
                _ => {}
            }
        }
        if active {
            joints.push((path, joint));
        }
    }
    // Auxiliary curves contribute duration but never become motion channels.
    // Inspect the captured tree so its editable copy and timeline agree.
    let mut preview = CurvePreview::capture(ctx, id)?;
    let mut duration: Option<f64> = None;
    // Capture is in authored depth-first order, unlike the joint work stack.
    // Match imported clips: only descend through folders for marker events.
    let mut event_parents = Vec::with_capacity(preview.nodes.len());
    let mut marker_count = 0;
    for node in &preview.nodes {
        let in_tree = node.parent.is_none_or(|p| event_parents[p]);
        event_parents.push(node.parent.is_none() || (in_tree && node.class == "Folder"));
        let Some(keys) = &node.keys else { continue };
        if let Data::Marker(events) = keys.as_ref() {
            if in_tree {
                marker_count += events.len();
                key_count += events.len();
                if key_count > 65536 {
                    return Err(err("curve animation key limit exceeded"));
                }
                if marker_count > 20_000 {
                    return Err(err("curve animation exceeds preview limits"));
                }
                for event in events.iter().filter(|e| e.time >= 0.) {
                    markers.push((event.time, json!({"name":node.name,"value":event.value})));
                }
            }
        }
        if let Some(last) = keys.len()?.checked_sub(1) {
            let end = keys.time(last);
            if !end.is_finite() || end > 86400. { return Err(err("invalid curve animation time")); }
            duration = Some(duration.unwrap_or(0.).max(end));
        }
    }
    let Some(duration) = duration else {
        return Err(err("empty curve animation"));
    };
    let budget = animation_codec::preview_budget(
        joints.iter().map(|j| j.0.as_slice()),
        numbers.iter().map(|n| n.0.as_slice()),
        markers.len() + rigs,
    ).map_err(|_| err("curve animation exceeds preview limits"))?;
    let motion_end = times.iter().copied().fold(0., f64::max);
    let required = markers.iter().map(|m| m.0).chain([duration]).collect();
    let times = animation_codec::curve_preview_times(times, motion_end, budget, required, spans, jumps,
        |at| joints.iter().any(|(_,j)| j.motion(at).mixed_jump()))
        .map_err(|_| err("curve animation exceeds preview limits"))?;
    markers.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut markers = markers.into_iter().peekable();
    let mut frames = Vec::with_capacity(times.len());
    let mut remaining = 32 * 1024 * 1024usize;
    for time in times {
        let mut poses = Vec::with_capacity(joints.len());
        for (path, joint) in &joints {
            let pose = joint.sample(time)?;
            let mut row=json!({"path":path,"position":pose.position,"rotation":pose.rotation});
            if joint.motion(time).constant() { row["easing_style"]=json!(1); }
            poses.push(row);
        }
        let mut faces = Vec::with_capacity(numbers.len());
        for (path, data) in &numbers {
            if let Data::Float(keys) = data.as_ref() {
                let mut motion = animation_codec::PoseMotion::default();
                motion.include(keys,time,|k| k.time,|k| k.interpolation==0,scalar_changes);
                let mut row=json!({"path":path,"value":sample_float(keys,time)});
                if motion.constant() { row["easing_style"]=json!(1); }
                faces.push(row);
            }
        }
        let mut events = Vec::new();
        while markers.peek().is_some_and(|m| m.0 == time) {
            events.push(markers.next().unwrap().1);
        }
        let frame = json!({"time":time,"name":"Keyframe","poses":poses,
            "number_poses":faces,"markers":events});
        remaining = remaining
            .checked_sub(crate::json_bounds::encoded_len(&frame))
            .ok_or_else(|| err("curve animation exceeds preview size limit"))?;
        frames.push(frame);
    }
    // Match the compiled channel order, including last-key-wins for
    // duplicate paths. Keep shared authored keys outside cold storage.
    preview.joints = joints
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>()
        .into_values()
        .collect();
    preview.numbers = numbers
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>()
        .into_values()
        .collect();
    preview.bytes += preview.joints.len() * std::mem::size_of::<Joint>()
        + preview.numbers.len() * std::mem::size_of::<Arc<Data>>();
    Ok((frames, preview))
}
