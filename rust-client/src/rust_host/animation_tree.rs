//! Build an editable sequence one node at a time, sharing the compact clip.
use super::*;

pub(super) struct Builder {
    clip: Rc<animation_clip::Clip>,
    editable_curves: bool,
    pub created: Vec<String>,
    pub root: Option<String>,
    rig: usize,
    frame_index: usize,
    frame: Option<String>,
    channel: usize,
    frame_start: usize,
    layout_row: usize,
    ancestors: Vec<usize>,
    sparse: Option<Vec<(u16,u16)>>,
    number: usize,
    marker: usize,
    paths: HashMap<Vec<String>, String>,
    face_folders: HashMap<Vec<String>, String>,
}

fn object(value: Json) -> serde_json::Map<String, Json> {
    value.as_object().unwrap().clone()
}
fn enum_value(kind: &str, value: i64) -> Json {
    json!({"$enum":{"type":kind,"value":value}})
}
fn finite(value: &Json, default: f64) -> mlua::Result<f64> {
    if value.is_null() {
        return Ok(default);
    }
    value
        .as_f64()
        .filter(|v| v.is_finite())
        .ok_or_else(|| err("invalid animation number"))
}
fn easing(value: &Json, max: i64) -> mlua::Result<i64> {
    if value.is_null() {
        return Ok(0);
    }
    value
        .as_i64()
        .filter(|v| (0..=max).contains(v))
        .ok_or_else(|| err("invalid pose easing"))
}
fn number_properties(number: &Json) -> mlua::Result<Json> {
    Ok(json!({"Value":finite(&number["value"],0.)?,"Weight":finite(&number["weight"],1.)?,
        "EasingStyle":enum_value("PoseEasingStyle",easing(&number["easing_style"],5)?),
        "EasingDirection":enum_value("PoseEasingDirection",easing(&number["easing_direction"],2)?)}))
}
fn path(value: &Json) -> mlua::Result<Vec<String>> {
    value
        .as_array()
        .filter(|p| !p.is_empty() && p.len() <= 64)
        .ok_or_else(|| err("invalid number pose path"))?
        .iter()
        .map(|part| {
            part.as_str()
                .filter(|s| s.len() <= 256)
                .map(str::to_owned)
                .ok_or_else(|| err("invalid number pose name"))
        })
        .collect()
}

impl Builder {
    pub fn for_provider(clip: Rc<animation_clip::Clip>, sequence_only: bool) -> mlua::Result<Self> {
        let editable_curves = !sequence_only && clip.curves.is_some();
        if !clip
            .get("name")
            .is_none_or(|v| v.as_str().is_some_and(|s| s.len() <= 1024))
        {
            return Err(err("invalid animation name"));
        }
        finite(&clip["authored_hip_height"], 1.35)?;
        // Validate auxiliary data before creating anything. Body poses were
        // validated while compiling the shared clip for playback.
        let mut count = 0;
        for rig in clip.rig_data()? {
            rig_properties(rig)?;
            if let Some(rows) = rig.get("authored_joints") {
                count += crate::rust_host::engine_methods::validate_rig(rows)?;
                if count > 65_536 { return Err(err("animation rig joint limit exceeded")); }
            }
        }
        if !editable_curves {
            for frame in clip.keyframes() {
                count += frame.preview_number_count(clip.local_attributes && frame.field("preview_layout").is_some())?;
                if count > 65_536 {
                    return Err(err("animation number pose limit exceeded"));
                }
            }
        }
        Ok(Self {
            editable_curves,
            sparse: if editable_curves || !clip.authored_rows.is_empty() { None } else { clip.sparse_preview() },
            clip,
            created: Vec::new(),
            root: None,
            rig: 0,
            frame_index: 0,
            frame: None,
            channel: 0,
            frame_start: 0,
            layout_row: 0,
            ancestors: Vec::new(),
            number: 0,
            marker: 0,
            paths: HashMap::new(),
            face_folders: HashMap::new(),
        })
    }

    fn create(
        &mut self,
        lua: &Lua,
        ctx: &WorldRef,
        class: &str,
        name: &str,
        parent: Option<&str>,
        properties: Json,
        attributes: Option<&Json>,
    ) -> mlua::Result<String> {
        if self.created.len() >= 65_536 {
            return Err(err("animation result node limit exceeded"));
        }
        let value =
            world::create_animation_node(lua, ctx, class, name, parent, object(properties),
                attributes.filter(|_| self.clip.local_attributes).and_then(Json::as_object))?;
        let id = world::instance_id(&value).ok_or_else(|| err("animation node creation failed"))?;
        self.created.push(id.clone());
        Ok(id)
    }

    // Body and facial channels may both omit structural poses. Reuse
    // authored ancestors and add at most one inert pose per builder tick.
    fn pose_parent(&mut self, lua: &Lua, ctx: &WorldRef, frame: &str, path: &[String])
        -> mlua::Result<Option<String>>
    {
        let mut parent = frame;
        for depth in 1..=path.len() {
            if let Some(id) = self.paths.get(&path[..depth]) {
                parent = id;
            } else {
                let parent = parent.to_owned();
                let id = self.create(lua, ctx, "Pose", &path[depth - 1], Some(&parent),
                    json!({"Weight":0.}), None)?;
                self.paths.insert(path[..depth].to_vec(), id);
                return Ok(None);
            }
        }
        Ok(Some(parent.to_owned()))
    }

    /// Returns true when complete; otherwise creates at most one node.
    pub fn advance(&mut self, lua: &Lua, ctx: &WorldRef) -> mlua::Result<bool> {
        let clip = self.clip.clone();
        if self.editable_curves && self.root.is_none() {
            if clip.curves.as_ref().unwrap().advance(lua, ctx, &mut self.created)? {
                self.root = Some(self.created[0].clone());
            }
            return Ok(false);
        }
        let Some(root) = self.root.clone() else {
            self.root = Some(self.create(lua, ctx, "KeyframeSequence",
                clip["name"].as_str().unwrap_or("KeyframeSequence"), None,
                json!({"Loop":clip["looped"],"Priority":enum_value("AnimationPriority",clip["priority"].as_i64().unwrap_or(1000)),
                "AuthoredHipHeight":finite(&clip["authored_hip_height"],1.35)?}),
                clip.get("preview_attributes").and_then(|a|a.get("root")))?);
            return Ok(false);
        };
        if !ctx.borrow().nodes.get(&root).is_some_and(|n| !n.destroyed) {
            return Err(err("animation result was destroyed during loading"));
        }
        let rigs = clip.rig_data()?;
        if let Some(rig) = rigs.get(self.rig) {
            let id = self.create(
                lua,
                ctx,
                "AnimationRigData",
                rig["name"].as_str().unwrap_or("AnimationRigData"),
                Some(&root),
                Json::Object(rig_properties(rig)?),
                rig.get("preview_attributes").and_then(|a|a.get("rig")),
            )?;
            if let Some(rows) = rig.get("authored_joints") {
                crate::rust_host::engine_methods::restore_rig(lua, &id, rows)?;
            }
            self.rig += 1;
            return Ok(false);
        }
        if self.editable_curves { return Ok(true); }
        loop {
            let Some(frame) = clip.keyframes().get(self.frame_index) else {
                return Ok(true);
            };
            let attrs = frame.field("preview_attributes");
            let Some(frame_id) = self.frame.clone() else {
                self.frame = Some(self.create(
                    lua,
                    ctx,
                    "Keyframe",
                    frame.name.as_deref().ok_or_else(|| err("invalid keyframe name"))?,
                    Some(&root),
                    json!({"Time":frame.time}),
                    attrs.and_then(|a|a.get("frame")),
                )?);
                return Ok(false);
            };
            let poses = clip.poses();
            let layout = frame.field("preview_layout").filter(|_| clip.local_attributes)
                .and_then(Json::as_str).map(str::as_bytes);
            let next = layout.and_then(|bytes| bytes.get(self.layout_row*2..self.layout_row*2+2));
            let kind = next.map(|row| row[0]);
            let parent = if let Some(row) = next {
                let depth = row[1].checked_sub(b'!').ok_or_else(|| err("invalid preview depth"))? as usize;
                self.ancestors.truncate(depth);
                if self.ancestors.len() != depth { return Err(err("missing preview parent")); }
                let parent = self.ancestors.last().map(|&i| &self.created[i]).unwrap_or(&frame_id).clone();
                self.ancestors.push(self.created.len());
                self.layout_row += 1;
                Some(parent)
            } else { None };
            if kind == Some(b'J') {
                let row = self.layout_row - 1;
                let joint = frame.field("preview_joints").and_then(|rows| rows.get(row.to_string()))
                    .ok_or_else(|| err("missing preview joint"))?;
                let name = joint["name"].as_str().ok_or_else(|| err("missing preview joint name"))?;
                self.create(lua, ctx, "Pose", name, parent.as_deref(), joint["props"].clone(),
                    attrs.and_then(|a| a.get(format!("preview_pose:{row}"))))?;
                return Ok(false);
            }
            if kind == Some(b'S') {
                let row = self.layout_row - 1;
                let number = frame.field("preview_numbers").and_then(|rows| rows.get(row.to_string()))
                    .ok_or_else(|| err("missing numeric preview pose"))?;
                let name = number["name"].as_str().ok_or_else(|| err("missing numeric pose name"))?;
                self.create(lua, ctx, "NumberPose", name, parent.as_deref(), number_properties(number)?,
                    attrs.and_then(|a| a.get(format!("scalar:{row}"))))?;
                return Ok(false);
            }
            if kind == Some(b'F') {
                self.create(lua,ctx,"Folder","FaceControls",parent.as_deref(),json!({}),
                    attrs.and_then(|a|a.get(format!("folder:{}",self.layout_row-1))))?;
                return Ok(false);
            }
            while layout.is_none() || kind == Some(b'P') {
                let rows = if clip.authored_rows.is_empty() {
                    self.sparse.as_deref()
                } else {
                    Some(clip.authored_rows.as_ref())
                };
                let index = if let Some(rows) = rows {
                    let Some(&(frame, id)) = rows.get(self.channel) else { break };
                    if usize::from(frame) != self.frame_index { break; }
                    usize::from(id)
                } else {
                    self.channel
                };
                let Some(channel) = poses.channels.get(index) else { break };
                let Some(mut key) = clip.repeated_key(self.channel)
                    .or_else(|| channel.key_at_frame(self.frame_index))
                    .or_else(|| clip.displaced_key(index, self.frame_index)) else {
                    self.channel += 1;
                    continue;
                };
                let parent = match &parent {
                    Some(id) => id.clone(),
                    None => {
                        let Some(id) = self.pose_parent(lua, ctx, &frame_id, &channel.path[..channel.path.len() - 1])?
                            else { return Ok(false) };
                        id
                    }
                };
                clip.restore_authored_values(self.channel, &mut key);
                let id = self.create(lua, ctx, "Pose", channel.path.last().unwrap(), Some(&parent),
                    json!({"CFrame":{"$cframe":{"position":key.frame.position,"rotation":key.frame.rotation}},
                    "Weight":key.weight,"MaskWeight":key.mask_weight,"EasingStyle":enum_value("PoseEasingStyle", key.style as i64),
                    "EasingDirection":enum_value("PoseEasingDirection", key.direction as i64)}),
                    attrs.and_then(|a|a.get(format!("pose:{}", self.channel - self.frame_start))))?;
                if layout.is_none() { self.paths.insert(channel.path.clone(), id); }
                self.channel += 1;
                return Ok(false);
            }
            if let Some(number) = (layout.is_none() || kind == Some(b'N'))
                .then(|| frame.number_row(&poses.numbers, self.number)).flatten() {
                let path = path(&number["path"])?;
                let folder_path = &path[..path.len() - 1];
                // A body joint may also be named FaceControls. It cannot
                // substitute for the sibling folder holding facial values.
                let Some(folder) = parent.or_else(||self.face_folders.get(folder_path).cloned()) else {
                    let Some(parent) = self.pose_parent(lua, ctx, &frame_id, &path[..path.len() - 2])? else {
                        return Ok(false);
                    };
                    let id =
                        self.create(lua, ctx, "Folder", "FaceControls", Some(&parent), json!({}), None)?;
                    self.face_folders.insert(folder_path.to_vec(), id);
                    return Ok(false);
                };
                self.create(lua, ctx, "NumberPose", path.last().unwrap(), Some(&folder),
                    number_properties(&number)?,
                    attrs.and_then(|a|a.get(format!("number:{}",self.number))))?;
                self.number += 1;
                return Ok(false);
            }
            if let Some(marker) = frame.markers().get(self.marker).filter(|_| layout.is_none() || kind == Some(b'M')) {
                self.create(
                    lua,
                    ctx,
                    "KeyframeMarker",
                    marker["name"].as_str().unwrap(),
                    Some(&frame_id),
                    json!({"Value":marker["value"]}),
                    attrs.and_then(|a|a.get(format!("marker:{}", self.marker))),
                )?;
                self.marker += 1;
                return Ok(false);
            }
            if kind.is_some() { return Err(err("incomplete animation preview layout")); }
            self.layout_row = 0;
            self.ancestors.clear();
            self.frame_index += 1;
            self.frame = None;
            if self.sparse.is_none() && clip.authored_rows.is_empty() { self.channel = 0; }
            self.frame_start = self.channel;
            self.number = 0;
            self.marker = 0;
            self.paths.clear();
            self.face_folders.clear();
        }
    }

    pub fn cleanup_one(&mut self, lua: &Lua, ctx: &WorldRef) -> mlua::Result<bool> {
        // Children were created after their parents, so reverse order avoids
        // a giant recursive Destroy response when a long request is cancelled.
        if let Some(id) = self.created.pop() {
            world::destroy_instance(lua, ctx, &id)?;
        }
        Ok(self.created.is_empty())
    }
}

pub(super) fn rig_properties(rig: &Json) -> mlua::Result<serde_json::Map<String, Json>> {
    if !rig
        .get("name")
        .is_none_or(|v| v.as_str().is_some_and(|s| s.len() <= 1024))
    {
        return Err(err("invalid animation rig name"));
    }
    let fields = rig["fields"]
        .as_object()
        .ok_or_else(|| err("invalid animation rig data"))?;
    let mut result = serde_json::Map::new();
    for (key, value) in fields {
        if !animation_codec::RIG_FIELDS.contains(&key.as_str()) {
            return Err(err("unsupported animation rig field"));
        }
        let hex = value["bytes_hex"]
            .as_str()
            .filter(|s| {
                s.len() <= 64 * 1024 && s.len() % 2 == 0 && s.bytes().all(|b| b.is_ascii_hexdigit())
            })
            .ok_or_else(|| err("invalid animation rig bytes"))?;
        result.insert(key.clone(), json!({"$bytes_hex":hex}));
    }
    if serde_json::to_vec(&result)
        .map_err(mlua::Error::external)?
        .len()
        > 64 * 1024
    {
        return Err(err("animation rig data exceeds the node limit"));
    }
    Ok(result)
}
