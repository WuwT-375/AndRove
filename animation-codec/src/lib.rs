//! Data-only conversion of bounded RBXM KeyframeSequence assets. No scripts run.
use rbx_dom_weak::types::CFrame;
use serde_json::{json, Value};
use std::io::Read;

mod lean;
pub mod packed;
use lean::{Dom, Node, PropRef};
use packed::Packer;

pub const MAX_INPUT: usize = 4 * 1024 * 1024;
const MAX_NODES: usize = 65_536;

fn word(data: &[u8], at: usize) -> Result<usize, &'static str> {
    let bytes = data.get(at..at + 4).ok_or("truncated_header")?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()) as usize)
}

fn validate_container(data: &[u8]) -> Result<(), &'static str> {
    if data.len() > MAX_INPUT
        || data.len() < 32
        || &data[..14] != b"<roblox!\x89\xff\r\n\x1a\n"
        || data[14..16] != [0, 0]
    {
        return Err("unsupported_container");
    }
    if word(data, 16)? > 128 || word(data, 20)? > MAX_NODES {
        return Err("instance_limit");
    }
    let mut cursor = 32;
    let mut expanded = 0usize;
    while cursor < data.len() {
        let compressed = word(data, cursor + 4)?;
        let plain = word(data, cursor + 8)?;
        expanded = expanded.checked_add(plain).ok_or("expansion_limit")?;
        if plain > 8 * 1024 * 1024 || expanded > 32 * 1024 * 1024 {
            return Err("expansion_limit");
        }
        let size = if compressed == 0 { plain } else { compressed };
        let end = cursor.checked_add(16 + size).ok_or("truncated_chunk")?;
        if end > data.len() {
            return Err("truncated_chunk");
        }
        if data[cursor..cursor + 4] == *b"END\0" {
            return if end == data.len() {
                Ok(())
            } else {
                Err("trailing_data")
            };
        }
        cursor = end;
    }
    Err("missing_end_chunk")
}

fn number<Id>(node: &Node<Id>, key: &str, default: f64) -> Result<f64, &'static str> {
    let value = match node.props.get(key) {
        PropRef::F32(v) => v as f64,
        PropRef::F64(v) => v,
        PropRef::Missing => default,
        _ => return Err("invalid_numeric_property"),
    };
    if value.is_finite() {
        Ok(value)
    } else {
        Err("nonfinite_property")
    }
}

fn enumeration<Id>(node: &Node<Id>, key: &str) -> Result<Value, &'static str> {
    match node.props.get(key) {
        PropRef::Enum(v) => Ok(json!(v)),
        PropRef::Missing => Ok(Value::Null),
        _ => Err("invalid_enum_property"),
    }
}

/// Opaque binary fields shared by the asset decoder and editable previews.
pub const RIG_FIELDS: [&str; 7] = [
    "Generic", "label", "name", "parent", "preTransform", "postTransform", "transform",
];

fn rig_data<Id>(node: &Node<Id>) -> Result<Value, &'static str> {
    if !node.children.is_empty() {
        return Err("unsupported_rig_data_children");
    }
    let mut fields = serde_json::Map::new();
    for key in RIG_FIELDS {
        let value = node.props.get(key);
        if !matches!(value, PropRef::Missing) {
            let bytes: &[u8] = match value {
                PropRef::Bin(v) => v,
                PropRef::Str(v) => v.as_bytes(),
                _ => return Err("unsupported_rig_data_field"),
            };
            if bytes.len() > MAX_INPUT {
                return Err("rig_data_size_limit");
            }
            const HEX: &[u8] = b"0123456789abcdef";
            let mut encoded = String::with_capacity(bytes.len() * 2);
            for byte in bytes {
                encoded.push(HEX[(byte >> 4) as usize] as char);
                encoded.push(HEX[(byte & 15) as usize] as char);
            }
            fields.insert(key.to_owned(), json!({"bytes_hex":encoded}));
        }
    }
    // Retargeting must consume these fields before claiming rig-data support.
    // Preserve exact bytes rather than silently dropping the auxiliary record.
    Ok(json!({"name":node.name,"fields":fields,"interpreted":false}))
}

fn pose<D: Dom>(
    dom: &D,
    reference: D::Id,
    parent: &[String],
    depth: usize,
    output: &mut Vec<Value>,
    numbers: &mut Vec<Value>,
) -> Result<(), &'static str> {
    if depth > 64 || output.len() + numbers.len() >= MAX_NODES {
        return Err("pose_limit");
    }
    let node = dom.get(reference).ok_or("missing_instance")?;
    if node.class != "Pose" {
        return Err("unsupported_pose_child");
    }
    if node.name.len() > 256 {
        return Err("pose_name_limit");
    }
    let frame = match node.props.get("CFrame") {
        PropRef::CFrame(v) => *v,
        PropRef::Missing => CFrame::identity(),
        _ => return Err("invalid_pose_frame"),
    };
    let p = frame.position;
    let m = frame.orientation;
    let position = [p.x, p.y, p.z];
    let rotation = [
        m.x.x, m.x.y, m.x.z, m.y.x, m.y.y, m.y.z, m.z.x, m.z.y, m.z.z,
    ];
    if !position
        .iter()
        .chain(rotation.iter())
        .all(|v| v.is_finite())
    {
        return Err("nonfinite_pose_frame");
    }
    let mut path = parent.to_vec();
    path.push(node.name.to_owned());
    let mut sample = json!({"path":path,"position":position,"rotation":rotation});
    // Version-1 consumers default to weight 1 and Linear/In. Omitting those
    // values avoids repeating them tens of thousands of times in real clips.
    let weight = number(&node, "Weight", 1.0)?;
    if weight != 1.0 {
        sample["weight"] = json!(weight);
    }
    // Pose.MaskWeight is PropertySerialization::DoesNotSerialize, so decoded
    // files omit it; packed.rs and animation_clip.rs keep sparse runtime
    // mask_weight support for RegisterAnimationClip.
    for key in ["EasingStyle", "EasingDirection"] {
        let value = enumeration(&node, key)?;
        if !value.is_null() && value != 0 {
            sample[if key == "EasingStyle" {
                "easing_style"
            } else {
                "easing_direction"
            }] = value;
        }
    }
    output.push(sample);
    for reference in node.children {
        let child = dom.get(*reference).ok_or("missing_pose_child")?;
        if child.class == "Pose" {
            pose(dom, *reference, &path, depth + 1, output, numbers)?;
        } else if child.class == "Folder"
            && child.name == "FaceControls"
            && node.name == "Head"
        {
            // NumberPose is the documented facial channel hierarchy beneath a
            // Head Pose. Preserve scalar samples separately from joint CFrames.
            // Clamping belongs to evaluation; decoding retains the stored value.
            for reference in child.children {
                if output.len() + numbers.len() >= MAX_NODES {
                    return Err("pose_limit");
                }
                let scalar = dom.get(*reference).ok_or("missing_number_pose")?;
                // Only direct NumberPose children contribute samples. Never
                // promote a nested editor node to a second facial channel.
                if editor_annotation(scalar.class) {
                    continue;
                }
                if scalar.class != "NumberPose" {
                    return Err("unsupported_face_controls_child");
                }
                if scalar.name.len() > 256 {
                    return Err("pose_name_limit");
                }
                let mut channel = path.clone();
                channel.push("FaceControls".to_owned());
                channel.push(scalar.name.to_owned());
                numbers.push(json!({"path":channel,"value":number(&scalar,"Value",0.0)?,
                    "weight":number(&scalar,"Weight",1.0)?,
                    "easing_style":enumeration(&scalar,"EasingStyle")?,
                    "easing_direction":enumeration(&scalar,"EasingDirection")?}));
            }
        }
        // Roblox reads only Pose children (and a Head's FaceControls); anything
        // else an editor left behind (Moon Animator's "Null" IntValue) is
        // ignored. Checked on a Roblox server with rbxassetid://122257458498464.
    }
    Ok(())
}

fn editor_annotation(class: &str) -> bool {
    matches!(class, "IntValue" | "NumberValue" | "StringValue" | "BoolValue" | "ObjectValue")
}

pub fn decode(data: &[u8]) -> Result<Value, &'static str> {
    decode_with(data, &mut None)
}

/// `decode`, with each keyframe's rows packed as they are decoded (see
/// `packed`), and the encoded length of the clip `decode` would return.
pub fn decode_packed(data: &[u8]) -> Result<(Value, usize), &'static str> {
    let mut packer = Some(Packer::new());
    let mut clip = decode_with(data, &mut packer)?;
    let len = packer.take().unwrap().finish(&mut clip);
    Ok((clip, len))
}

fn decode_with(data: &[u8], packer: &mut Option<Packer>) -> Result<Value, &'static str> {
    if data.is_empty() || data.len() > MAX_INPUT {
        return Err("input_size_limit");
    }
    if data.starts_with(&[0x1f, 0x8b]) {
        let mut plain = Vec::new();
        flate2::read::GzDecoder::new(data)
            .take((MAX_INPUT + 1) as u64)
            .read_to_end(&mut plain)
            .map_err(|_| "invalid_compression")?;
        if plain.len() > MAX_INPUT {
            return Err("expansion_limit");
        }
        return decode_plain(&plain, packer);
    }
    decode_plain(data, packer)
}

fn decode_plain(data: &[u8], packer: &mut Option<Packer>) -> Result<Value, &'static str> {
    let dom = if data.starts_with(b"<roblox!") {
        validate_container(data)?;
        // Most assets: read without building a WeakDom (see `lean`). The tree
        // is freed before the clip JSON is handed on.
        if let Some(tree) = lean::read(data) {
            return decode_dom(&tree, packer);
        }
        rbx_binary::from_reader(data).map_err(|_| "model_decode_failed")?
    } else {
        validate_xml(data)?;
        if let Some(tree) = lean::read_xml(data) {
            return decode_dom(&tree, packer);
        }
        rbx_xml::from_reader_default(data).map_err(|_| "model_decode_failed")?
    };
    decode_dom(&dom, packer)
}

fn validate_xml(data: &[u8]) -> Result<(), &'static str> {
    let text = std::str::from_utf8(data).map_err(|_| "unsupported_container")?;
    if !text
        .trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with('<')
        || text.contains("<!DOCTYPE")
        || text.contains("<!ENTITY")
    {
        return Err("unsupported_container");
    }
    let mut depth = 0usize;
    let mut nodes = 0usize;
    let mut events = 0usize;
    for event in xml::reader::EventReader::new(data) {
        events += 1;
        if events > 400_000 {
            return Err("xml_event_limit");
        }
        match event.map_err(|_| "model_decode_failed")? {
            xml::reader::XmlEvent::StartElement { name, .. } => {
                depth += 1;
                if depth > 128 {
                    return Err("pose_limit");
                }
                if name.local_name == "Item" {
                    nodes += 1;
                    if nodes > MAX_NODES {
                        return Err("instance_limit");
                    }
                }
            }
            xml::reader::XmlEvent::EndElement { .. } => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Ok(())
}

fn decode_dom<D: Dom>(dom: &D, packer: &mut Option<Packer>) -> Result<Value, &'static str> {
    if dom.roots().len() != 1 {
        return Err("expected_one_animation_clip");
    }
    let clip = dom.get(dom.roots()[0]).ok_or("missing_clip")?;
    if clip.class == "CurveAnimation" {
        return curves::decode(dom, &clip, packer);
    }
    keyframes(dom, &clip, packer)
}

/// A keyframe's rows: packed when decoding for the client.
fn rows(packer: &mut Option<Packer>, rows: Vec<Value>, numbers: bool) -> Value {
    match packer {
        Some(packer) => packer.pack(rows, numbers),
        None => Value::Array(rows),
    }
}

fn keyframes<D: Dom>(
    dom: &D,
    clip: &Node<D::Id>,
    packer: &mut Option<Packer>,
) -> Result<Value, &'static str> {
    if clip.class != "KeyframeSequence" {
        return Err("unsupported_animation_clip");
    }
    let looped = match clip.props.get("Loop") {
        PropRef::Bool(v) => v,
        PropRef::Missing => true, // Measured KeyframeSequence constructor default.
        _ => return Err("invalid_loop_property"),
    };
    let mut frames = Vec::new();
    let mut rigs = Vec::new();
    for reference in clip.children {
        let node = dom.get(*reference).ok_or("missing_keyframe")?;
        if node.class == "AnimationRigData" {
            rigs.push(rig_data(&node)?);
            continue;
        }
        if node.class != "Keyframe" {
            // Not part of the animation; Roblox's GetKeyframes skips it too.
            continue;
        }
        let time = number(&node, "Time", 0.0)?;
        if !(0.0..=86400.0).contains(&time) {
            return Err("keyframe_time_limit");
        }
        let mut poses = Vec::new();
        let mut numbers = Vec::new();
        let mut markers = Vec::new();
        for child_ref in node.children {
            let child = dom.get(*child_ref).ok_or("missing_keyframe_child")?;
            if child.class == "Pose" {
                pose(dom, *child_ref, &[], 0, &mut poses, &mut numbers)?;
            } else if child.class == "KeyframeMarker" {
                let value = match child.props.get("Value") {
                    PropRef::Str(v) => v,
                    PropRef::Missing => "",
                    _ => return Err("invalid_marker_value"),
                };
                if child.name.len() > 256 || value.len() > 4096 {
                    return Err("marker_size_limit");
                }
                markers.push(json!({"name":child.name,"value":value}));
            }
            // Other children are not poses; Roblox ignores them.
        }
        frames.push(object([
            ("time", json!(time)),
            ("name", json!(node.name)),
            ("poses", rows(packer, poses, false)),
            ("number_poses", rows(packer, numbers, true)),
            ("markers", Value::Array(markers)),
        ]));
    }
    // A sequence without keyframes loads on Roblox as a zero-length track
    // (rbxassetid://14618196485: Length 0, plays without error).
    frames.sort_by(|a, b| {
        a["time"]
            .as_f64()
            .unwrap()
            .total_cmp(&b["time"].as_f64().unwrap())
    });
    let length = frames.last().map_or(json!(0.0), |frame| frame["time"].clone());
    Ok(object([
        ("version", json!(1)),
        ("kind", json!("KeyframeSequence")),
        ("name", json!(clip.name)),
        ("looped", json!(looped)),
        ("authored_hip_height", json!(number(clip, "AuthoredHipHeight", 1.35)?)),
        ("priority", json!(enumeration(clip, "Priority")?)),
        ("length", length),
        ("keyframes", Value::Array(frames)),
        ("rig_data", Value::Array(rigs)),
    ]))
}

/// A JSON object that takes its values by move. `json!` serializes each
/// interpolated value into a fresh copy, which for a clip's keyframes held two
/// full copies of a large animation in memory at once.
fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Object(fields.into_iter().map(|(key, value)| (key.to_owned(), value)).collect())
}

pub use curves::{decode_float_keys, decode_marker_keys, preview_budget, curve_preview_times, Key as FloatKey};
pub const CURVE_TREE: &str = "curve_tree";
/// Collect contiguous moving runs without allocating a span per key.
/// All authored times are retained separately, including the ends of holds.
pub fn motion_runs<T>(
    spans: &mut Vec<(f64, f64)>, keys: &[T],
    time: impl Fn(&T) -> f64, mut moving: impl FnMut(&T, &T) -> bool,
) {
    let mut start = None;
    for pair in keys.windows(2) {
        let (a,b) = (&pair[0], &pair[1]);
        if time(b) > 0. && moving(a,b) {
            start.get_or_insert_with(|| time(a).max(0.));
        } else if let Some(first) = start.take() {
            spans.push((first,time(a)));
        }
    }
    if let (Some(first),Some(last)) = (start,keys.last()) {
        spans.push((first,time(last)));
    }
}

pub fn scalar_moves(a: f64, b: f64, cubic: bool, outgoing: f64, incoming: f64) -> bool {
    a != b || (cubic && (outgoing != 0. || incoming != 0.))
}

// A pose shares one easing style across all axes. For mixed motion, hold
// only the final float timestamp before a jump, leaving other axes free.
fn before_jump(t: f64) -> f64 {
    (t as f32).next_down() as f64
}

fn guard_jumps(times: &mut Vec<f64>, mut jumps: Vec<f64>, budget: usize,
    mixed: impl Fn(f64) -> bool) {
    if jumps.is_empty() || times.len() >= budget { return; }
    jumps.sort_unstable_by(f64::total_cmp);
    jumps.dedup();
    let mut guards = Vec::new();
    for jump in jumps {
        let at = before_jump(jump);
        let Ok(i) = times.binary_search_by(|t| t.total_cmp(&jump)) else { continue };
        if i > 0 && at > times[i-1] && mixed(at) {
            guards.push(at);
            if times.len() + guards.len() >= budget { break; }
        }
    }
    if !guards.is_empty() {
        times.extend(guards);
        times.sort_unstable_by(f64::total_cmp);
    }
}

#[derive(Default)]
pub struct PoseMotion {
    step: bool,
    jumping: bool,
    smooth: bool,
}
impl PoseMotion {
    pub fn include<T>(&mut self, keys: &[T], at: f64, time: impl Fn(&T)->f64,
        step: impl Fn(&T)->bool, changes: impl Fn(&T,&T)->bool) {
        if (self.smooth && self.jumping) || keys.len() < 2 { return; }
        let end = keys.partition_point(|k| time(k) <= at);
        if end == 0 || end == keys.len() { return; }
        let a = &keys[end-1];
        if changes(a,&keys[end]) {
            if step(a) {
                self.step = true;
                self.jumping |= at >= before_jump(time(&keys[end]));
            } else { self.smooth = true; }
        }
    }

    pub fn mixed_jump(&self) -> bool { self.smooth && self.jumping }
    pub fn constant(&self) -> bool { self.jumping || (self.step && !self.smooth) }
}
pub use curves::{decode_rotation_keys, RotationKey};

mod curves {
    //! CurveAnimation: per-joint Folder hierarchy with Vector3Curve
    //! "Position" and EulerRotationCurve "Rotation" (FloatCurve X/Y/Z), plus
    //! FaceControls FloatCurves. Curves are sampled into the same keyframe
    //! clip a KeyframeSequence produces.
    use super::*;

    /// FloatCurve key: interpolation (0 Constant, 1 Linear, 2 Cubic), value,
    /// left/right tangent (value per second), time in seconds.
    #[derive(Clone, Copy)]
    pub struct Key {
        pub mode: u8,
        pub tangent_flags: u8,
        pub value: f64,
        pub left: f64,
        pub right: f64,
        pub time: f64,
    }

    const TICKS_PER_SECOND: f64 = 2400.0;
    const SAMPLE_RATE: f64 = 30.0;

    // Keep original binary keys alongside the compatibility timeline. Skip
    // unsupported trees as a unit rather than exposing a partial editable clip.
    // All supported curve formats end with a v1 array of signed ticks.
    // Check the variable-length ValueCurve records before using their times.
    fn curve_end(class: &str, bytes: &[u8]) -> Option<f64> {
        let n = u32_at(bytes, 4)?;
        if n == 0 || n > 100_000 || bytes.len() < 16 + 4*n { return None; }
        let at = bytes.len() - 8 - 4*n;
        if u32_at(bytes, at)? != 1 || u32_at(bytes, at+4)? != n { return None; }
        match class {
            "ValueCurve" => {
                if n > 16_384 || u32_at(bytes, 0)? != 2 { return None; }
                let mut pos = 8;
                for _ in 0..n {
                    let len = u32_at(bytes, pos+2)?;
                    if len == 0 || len > at.saturating_sub(pos+14) { return None; }
                    pos += 14 + len;
                }
                if pos != at { return None; }
            }
            "FloatCurve" if at == 8 + 14*n && u32_at(bytes, 0)? == 2 => {}
            "RotationCurve" if at == 8 + 25*n && u32_at(bytes, 0)? == 1 => {}
            _ => return None,
        }
        let ticks = bytes[at+8..].chunks_exact(4)
            .map(|v| i32::from_le_bytes(v.try_into().unwrap())).max()?;
        Some(ticks.max(0) as f64 / TICKS_PER_SECOND)
    }

    fn source<D: Dom>(dom: &D, clip: &Node<D::Id>) -> Option<(Value, Option<f64>)> {
        use std::fmt::Write;
        let mut duration: Option<f64> = None;
        let mut rows = Vec::new();
        let mut pending: Vec<_> = clip.children.iter().rev().map(|id| (*id, 0usize)).collect();
        let mut remaining = 4 * 1024 * 1024usize;
        while let Some((id, parent)) = pending.pop() {
            let node = dom.get(id)?;
            // Root rig records travel separately in rig_data, shared by
            // editable curve previews and the sampled keyframe view.
            if parent == 0 && node.class == "AnimationRigData" { continue; }
            // These editor annotations are not animation channels. As in
            // walk(), ignore the whole subtree, including any nested curves.
            if editor_annotation(node.class) {
                continue;
            }
            remaining = remaining.checked_sub(256 + node.name.len())?;
            let payload = match node.class {
                "Folder" | "Vector3Curve" => Value::Null,
                "EulerRotationCurve" => enumeration(&node,"RotationOrder").ok()?,
                "FloatCurve" | "MarkerCurve" | "RotationCurve" | "ValueCurve" => match node.props.get("ValuesAndTimes") {
                    PropRef::Bin(bytes) => {
                        remaining = remaining.checked_sub(bytes.len()*2)?;
                        if let Some(end) = curve_end(node.class, bytes) {
                            duration = Some(duration.unwrap_or(0.).max(end));
                        }
                        let mut hex = String::with_capacity(bytes.len()*2);
                        for b in bytes { write!(hex, "{b:02x}").ok()?; }
                        Value::String(hex)
                    }
                    PropRef::Missing => Value::Null,
                    _ => return None,
                },
                _ => return None,
            };
            rows.push(json!([parent,node.class,node.name,payload]));
            pending.extend(node.children.iter().rev().map(|id| (*id, rows.len())));
        }
        Some((Value::Array(rows), duration))
    }

    fn f32_at(b: &[u8], at: usize) -> Option<f64> {
        Some(f32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as f64)
    }
    fn u32_at(b: &[u8], at: usize) -> Option<usize> {
        Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
    }

    /// FloatCurve.ValuesAndTimes: u32 version (2), u32 n, n keys of 14 bytes
    /// (u8 mode, u8 tangent flags, f32 value, f32 left, f32 right), then u32
    /// version (1), u32 n, n signed i32 times in 1/2400 s ticks.
    fn float_keys<Id>(node: &Node<Id>) -> Result<Option<Vec<Key>>, &'static str> {
        match node.props.get("ValuesAndTimes") {
            PropRef::Missing => Ok(None),
            PropRef::Bin(bytes) => decode_float_keys(bytes).map(Some).ok_or("invalid_float_curve"),
            _ => Err("invalid_float_curve"),
        }
    }

    /// Version 2 marker strings are NUL-terminated and followed by a
    /// version 1 array of signed 2400 Hz timestamps. Borrow text until use.
    pub fn decode_marker_keys(bytes: &[u8]) -> Option<Vec<(f64, &str)>> {
        let count = u32_at(bytes, 4)?;
        if count > 16_384 || u32_at(bytes, 0)? != 2 || bytes.len() < 16 + count * 5 {
            return None;
        }
        let at = bytes.len() - 8 - count * 4;
        if u32_at(bytes, at)? != 1 || u32_at(bytes, at + 4)? != count {
            return None;
        }
        let mut text = &bytes[8..at];
        let mut keys = Vec::with_capacity(count);
        for i in 0..count {
            let end = text.iter().position(|&b| b == 0)?;
            let value = std::str::from_utf8(&text[..end]).ok()?;
            if value.chars().take(65).count() > 64 || value.chars().any(char::is_control) {
                return None;
            }
            text = &text[end+1..];
            let ticks = u32_at(bytes, at + 8 + i*4)? as i32;
            let time = ticks as f64 / TICKS_PER_SECOND;
            if keys.last().is_some_and(|&(prev, _)| prev >= time) {
                return None;
            }
            keys.push((time, value));
        }
        text.is_empty().then_some(keys)
    }

    fn collect_markers<D: Dom>(dom: &D, clip: &Node<D::Id>) -> Result<Vec<(f64, Value)>, &'static str> {
        let mut markers = Vec::new();
        let mut pending: Vec<_> = clip.children.iter().rev().copied().collect();
        while let Some(id) = pending.pop() {
            let node = dom.get(id).ok_or("missing_curve_node")?;
            if node.class == "Folder" {
                pending.extend(node.children.iter().rev().copied());
            } else if node.class == "MarkerCurve" {
                let keys = match node.props.get("ValuesAndTimes") {
                    PropRef::Missing => continue,
                    PropRef::Bin(bytes) => decode_marker_keys(bytes).ok_or("invalid_marker_curve")?,
                    _ => return Err("invalid_marker_curve"),
                };
                if node.name.len() > 256 || markers.len() + keys.len() > 20_000 {
                    return Err("marker_limit");
                }
                for (time, value) in keys {
                    if time > 86400.0 { return Err("keyframe_time_limit"); }
                    markers.push((time, json!({"name":node.name,"value":value})));
                }
            }
        }
        markers.sort_by(|a,b| a.0.total_cmp(&b.0));
        Ok(markers)
    }

    pub fn decode_float_keys(bytes: &[u8]) -> Option<Vec<Key>> {
        if u32_at(bytes, 0)? != 2 {
            return None;
        }
        let n = u32_at(bytes, 4)?;
        if n > 100_000 || bytes.len() != 16 + n * 18 {
            return None;
        }
        let times_at = 8 + n * 14;
        if u32_at(bytes, times_at)? != 1 || u32_at(bytes, times_at + 4)? != n {
            return None;
        }
        let mut keys = Vec::with_capacity(n);
        for i in 0..n {
            let at = 8 + i * 14;
            let key = Key {
                mode: *bytes.get(at)?,
                tangent_flags: bytes[at + 1],
                value: f32_at(bytes, at + 2)?,
                left: f32_at(bytes, at + 6)?,
                right: f32_at(bytes, at + 10)?,
                time: u32_at(bytes, times_at + 8 + i * 4)? as i32 as f64 / TICKS_PER_SECOND,
            };
            if key.mode > 2 || key.tangent_flags > 3
                || !(key.value.is_finite() && key.left.is_finite() && key.right.is_finite()) {
                return None;
            }
            keys.push(key);
        }
        keys.sort_by(|a, b| a.time.total_cmp(&b.time));
        Some(keys)
    }

    fn sample(keys: &[Key], t: f64) -> f64 {
        let Some(first) = keys.first() else { return 0.0 };
        if t <= first.time {
            return first.value;
        }
        let last = keys[keys.len() - 1];
        if t >= last.time {
            return last.value;
        }
        let i = keys.partition_point(|k| k.time <= t) - 1;
        let (a, b) = (keys[i], keys[i + 1]);
        let dt = b.time - a.time;
        if dt <= 0.0 {
            return b.value;
        }
        let u = (t - a.time) / dt;
        match a.mode {
            0 => a.value,
            1 => a.value + (b.value - a.value) * u,
            _ => {
                let (u2, u3) = (u * u, u * u * u);
                (2.0 * u3 - 3.0 * u2 + 1.0) * a.value
                    + (u3 - 2.0 * u2 + u) * dt * a.right
                    + (-2.0 * u3 + 3.0 * u2) * b.value
                    + (u3 - u2) * dt * b.left
            }
        }
    }

    #[derive(Clone, Copy)]
    pub struct RotationKey {
        pub time: f64,
        pub mode: u8,
        pub quaternion: [f64; 4],
        pub left: f64,
        pub right: f64,
    }

    /// Version 1: interpolation tag, XYZW quaternion and two scalar tangents
    /// per key, followed by signed 2400 Hz ticks.
    pub fn decode_rotation_keys(bytes: &[u8]) -> Option<Vec<RotationKey>> {
        let n = u32_at(bytes, 4)?;
        if u32_at(bytes, 0)? != 1 || n > 16_384 || bytes.len() != 16 + 29*n {
            return None;
        }
        let times = 8 + 25*n;
        if u32_at(bytes, times)? != 1 || u32_at(bytes, times+4)? != n {
            return None;
        }
        let mut keys = Vec::with_capacity(n);
        for i in 0..n {
            let at = 8 + 25*i;
            let mode = bytes[at].checked_sub(12)?;
            let q = [f32_at(bytes, at+1)?, f32_at(bytes, at+5)?,
                     f32_at(bytes, at+9)?, f32_at(bytes, at+13)?];
            let norm = q.iter().map(|v| v*v).sum::<f64>().sqrt();
            let left = f32_at(bytes, at+17)?;
            let right = f32_at(bytes, at+21)?;
            let time = u32_at(bytes, times+8+4*i)? as i32 as f64 / TICKS_PER_SECOND;
            if mode > 2 || !norm.is_finite() || norm == 0. || !left.is_finite()
                || !right.is_finite() || keys.last().is_some_and(|k: &RotationKey| k.time >= time)
            {
                return None;
            }
            // Match CFrame's matrix-to-quaternion sign convention. At a
            // half turn the dot product is zero, so shortest-arc selection
            // alone cannot resolve opposite encodings of the same key.
            let mut quaternion = q.map(|v| v/norm);
            let [x,y,z,w] = quaternion.map(f64::abs);
            let pivot = if w > 0.5 { 3 } else if x >= y && x >= z { 0 }
                else if y >= z { 1 } else { 2 };
            if quaternion[pivot] < 0. {
                quaternion = quaternion.map(|v| -v);
            }
            keys.push(RotationKey { time, mode, quaternion, left, right });
        }
        Some(keys)
    }

    #[test]
    fn rotation_preview_is_sign_independent_at_half_turns_and_keeps_tiny_turns() {
        let midpoint = |y: f32, w: f32| {
            let mut bytes = vec![1,0,0,0,2,0,0,0];
            for (axis,scalar) in [(0f32,1f32),(y,w)] {
                bytes.push(13);
                for v in [0.,axis,0.,scalar,0.,0.] { bytes.extend(v.to_le_bytes()); }
            }
            for word in [1u32,2,0,2400] { bytes.extend(word.to_le_bytes()); }
            sample_rotation(&decode_rotation_keys(&bytes).unwrap(), 0.5)[2]
        };
        assert!((midpoint(-1.,0.) - midpoint(1.,0.)).abs() < 1e-12);
        assert!((midpoint(1e-10,1.) - 1e-10).abs() < 1e-16);
    }

    fn sample_rotation(keys: &[RotationKey], time: f64) -> [f64; 9] {
        let end = keys.partition_point(|k| k.time <= time);
        let a = keys[end.saturating_sub(1)];
        let mut q = a.quaternion;
        if let Some(b) = keys.get(end).filter(|_| end > 0 && a.mode != 0) {
            let dt = b.time - a.time;
            let t = (time - a.time) / dt;
            let alpha = if a.mode == 1 { t } else {
                t*t*(3.-2.*t) + dt*t*(1.-t)*((1.-t)*a.right - t*b.left)
            };
            let dot = (0..4).map(|i| q[i]*b.quaternion[i]).sum::<f64>();
            let d = dot.abs().min(1.);
            let sine = (1. - d*d).sqrt();
            let (u,v) = if sine > 1e-8 {
                let angle = sine.atan2(d);
                (((1.-alpha)*angle).sin()/sine, (alpha*angle).sin()/sine)
            } else {
                (1.-alpha, alpha)
            };
            let v = if dot < 0. { -v } else { v };
            let blended: [f64;4] = std::array::from_fn(|i| u*q[i] + v*b.quaternion[i]);
            let norm = blended.iter().map(|v| v*v).sum::<f64>().sqrt();
            if norm > 0. { q = blended.map(|v| v/norm); }
        }
        let [x,y,z,w] = q;
        [1.-2.*(y*y+z*z), 2.*(x*y-z*w), 2.*(x*z+y*w),
         2.*(x*y+z*w), 1.-2.*(x*x+z*z), 2.*(y*z-x*w),
         2.*(x*z-y*w), 2.*(y*z+x*w), 1.-2.*(x*x+y*y)]
    }

    fn scalar_changes(a: &Key, b: &Key) -> bool {
        scalar_moves(a.value, b.value, a.mode == 2, a.right, b.left)
    }
    fn rotation_changes(a: &RotationKey, b: &RotationKey) -> bool {
        a.quaternion != b.quaternion && a.quaternion != b.quaternion.map(|v| -v)
    }
    struct Channel {
        quaternion: Vec<RotationKey>,
        path: Vec<String>,
        position: [Vec<Key>; 3],
        rotation: [Vec<Key>; 3],
        order: u32,
    }
    impl Channel {
        fn motion(&self, t: f64) -> PoseMotion {
            let mut motion = PoseMotion::default();
            for axis in self.position.iter().chain(self.rotation.iter().filter(|_| self.quaternion.is_empty())) {
                motion.include(axis,t,|k| k.time,|k| k.mode==0,scalar_changes);
            }
            motion.include(&self.quaternion,t,|k| k.time,|k| k.mode==0,rotation_changes);
            motion
        }
    }
    struct NumberChannel {
        path: Vec<String>,
        keys: Vec<Key>,
    }

    fn components<D: Dom>(dom: &D, curve: &Node<D::Id>) -> Result<[Vec<Key>; 3], &'static str> {
        let mut axes = [None, None, None];
        for child in curve.children.iter().filter_map(|r| dom.get(*r)) {
            if child.class != "FloatCurve" { continue; }
            let index = match child.name { "X" => 0, "Y" => 1, "Z" => 2, _ => continue };
            if axes[index].is_none() {
                axes[index] = Some(float_keys(&child)?.unwrap_or_default());
            }
        }
        Ok(axes.map(Option::unwrap_or_default))
    }

    fn walk<D: Dom>(
        dom: &D,
        folder: &Node<D::Id>,
        path: &mut Vec<String>,
        depth: usize,
        channels: &mut Vec<Channel>,
        numbers: &mut Vec<NumberChannel>,
    ) -> Result<(), &'static str> {
        if depth > 64 || channels.len() + numbers.len() > 4096 {
            return Err("pose_limit");
        }
        let mut channel = Channel {
            quaternion: Vec::new(),
            path: path.clone(),
            position: Default::default(),
            rotation: Default::default(),
            order: 0,
        };
        let mut has = false;
        for r in folder.children {
            let Some(child) = dom.get(*r) else { continue };
            match (child.class, child.name) {
                ("Vector3Curve", "Position") => {
                    channel.position = components(dom, &child)?;
                    has = true;
                }
                ("RotationCurve", "Rotation") => {
                    let keys = match child.props.get("ValuesAndTimes") {
                        PropRef::Missing => continue,
                        PropRef::Bin(bytes) => decode_rotation_keys(bytes).ok_or("invalid_rotation_curve")?,
                        _ => return Err("invalid_rotation_curve"),
                    };
                    if !keys.is_empty() {
                        channel.quaternion = keys;
                        has = true;
                    }
                }
                ("EulerRotationCurve", "Rotation") => {
                    channel.rotation = components(dom, &child)?;
                    channel.order = match child.props.get("RotationOrder") {
                        PropRef::Enum(v) => v,
                        _ => 0,
                    };
                    has = true;
                }
                ("Folder", "FaceControls") if folder.name == "Head" => {
                    for r in child.children {
                        let Some(curve) = dom.get(*r) else { continue };
                        if curve.class == "FloatCurve" {
                            if let Some(keys) = float_keys(&curve)? {
                                let mut p = path.clone();
                                p.push("FaceControls".into());
                                p.push(curve.name.to_owned());
                                numbers.push(NumberChannel { path: p, keys });
                            }
                        }
                    }
                }
                ("Folder", name) => {
                    path.push(name.to_owned());
                    walk(dom, &child, path, depth + 1, channels, numbers)?;
                    path.pop();
                }
                _ => {} // Markers are collected separately, including at the root.
            }
        }
        if has && !channel.path.is_empty() {
            channels.push(channel);
        }
        Ok(())
    }

    fn axis(which: u8, a: f64) -> [[f64; 3]; 3] {
        let (s, c) = a.sin_cos();
        match which {
            b'X' => [[1., 0., 0.], [0., c, -s], [0., s, c]],
            b'Y' => [[c, 0., s], [0., 1., 0.], [-s, 0., c]],
            _ => [[c, -s, 0.], [s, c, 0.], [0., 0., 1.]],
        }
    }
    fn mul(a: [[f64; 3]; 3], b: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
        let mut out = [[0.; 3]; 3];
        for i in 0..3 {
            for j in 0..3 {
                out[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
            }
        }
        out
    }
    /// Euler angles in Enum.RotationOrder (XYZ, XZY, YZX, YXZ, ZXY, ZYX):
    /// CFrame.fromEulerAngles composes them left to right, so XYZ is
    /// CFrame.Angles(x, y, z).
    fn euler(order: u32, x: f64, y: f64, z: f64) -> [f64; 9] {
        let names: &[u8; 3] = match order {
            1 => b"XZY",
            2 => b"YZX",
            3 => b"YXZ",
            4 => b"ZXY",
            5 => b"ZYX",
            _ => b"XYZ",
        };
        let angle = |c: u8| match c {
            b'X' => x,
            b'Y' => y,
            _ => z,
        };
        let m = mul(mul(axis(names[0], angle(names[0])), axis(names[1], angle(names[1]))), axis(names[2], angle(names[2])));
        [m[0][0], m[0][1], m[0][2], m[1][0], m[1][1], m[1][2], m[2][0], m[2][1], m[2][2]]
    }

    // The compatibility timeline must fit both playback and reconstruction
    // as a KeyframeSequence. Body poses can be shared ancestors, but a facial
    // folder and a body pose with the same path are separate instances.
    pub fn preview_budget<'a>(
        joints: impl Iterator<Item = &'a [String]> + Clone,
        numbers: impl Iterator<Item = &'a [String]> + Clone,
        extra_nodes: usize,
    ) -> Result<usize, &'static str> {
        use std::collections::HashSet;
        let channels = joints.clone().count() + numbers.clone().count();
        if channels > 4096 {
            return Err("pose_limit");
        }
        let mut bodies = HashSet::new();
        let mut folders = HashSet::new();
        let mut nodes = 1 + channels; // Keyframe and explicit samples
        for joint in joints.clone() {
            if joint.is_empty() || joint.len() > 64 { return Err("pose_limit"); }
            bodies.insert(joint);
        }
        for number in numbers.clone() {
            if !(3..=64).contains(&number.len()) { return Err("pose_limit"); }
            if folders.insert(&number[..number.len() - 1]) {
                nodes += 1;
            }
        }
        for path in joints.map(|j| &j[..j.len()-1])
            .chain(numbers.map(|n| &n[..n.len()-2]))
        {
            for depth in 1..=path.len() {
                if bodies.insert(&path[..depth]) {
                    nodes += 1;
                }
            }
        }
        Ok((60_000 / channels.max(1)).min(20_000).min((MAX_NODES - 1).saturating_sub(extra_nodes) / nodes))
    }

    #[cfg(test)]
    fn preview_times(times: Vec<f64>, length: f64, budget: usize) -> Result<Vec<f64>, &'static str> {
        curve_preview_times(times, length, budget, Vec::new(), vec![(0.,length)], Vec::new(), |_| false)
    }

    /// Length here is the end of motion, not the clip. Required times may
    /// extend beyond it; keep those events without sampling the held pose.
    pub fn curve_preview_times(mut times: Vec<f64>, length: f64, budget: usize, mut required: Vec<f64>,
        mut spans: Vec<(f64,f64)>, jumps: Vec<f64>, mixed: impl Fn(f64) -> bool,
    ) -> Result<Vec<f64>, &'static str> {
        times.push(0.);
        times.push(length);
        times.extend_from_slice(&required);
        times.sort_unstable_by(f64::total_cmp);
        times.dedup();
        if budget == 0 || (budget == 1 && length > 0.) {
            return Err("pose_limit");
        }
        if times.len() > budget {
            // Only thin authored times when they alone exceed the budget.
            // Include both endpoints; the original curve keys stay in CURVE_TREE.
            required.extend([0., length]);
            required.sort_unstable_by(f64::total_cmp);
            required.dedup();
            let slots = budget.checked_sub(required.len()).ok_or("pose_limit")?;
            times.retain(|t| required.binary_search_by(|v| v.total_cmp(t)).is_err());
            for i in 1..=slots {
                let source = i as u64 * (times.len() as u64 + 1) / (slots as u64 + 1);
                times[i - 1] = times[source as usize - 1];
            }
            times.truncate(slots);
            times.extend(required);
            times.sort_unstable_by(f64::total_cmp);
        } else {
            // Preserve discontinuities before spending spare frames on the
            // smooth grid. Never displace an authored key or a marker for one.
            guard_jumps(&mut times, jumps, budget, mixed);
            if times.len() == budget { return Ok(times); }
            // Curves hold their endpoint values outside the authored range.
            // Merge overlapping channels so a dense rig gets just one grid.
            spans.sort_unstable_by(|a,b| a.0.total_cmp(&b.0));
            let mut used = 0;
            for i in 0..spans.len() {
                let (start,end) = spans[i];
                let start = start.max(0.);
                if end <= start { continue; }
                if used > 0 && start <= spans[used-1].1 {
                    spans[used-1].1 = spans[used-1].1.max(end);
                } else {
                    spans[used] = (start,end);
                    used += 1;
                }
            }
            spans.truncate(used);
            let mut active: f64 = spans.iter().map(|(a,b)| b-a).sum();
            for (start,end) in spans {
                let duration = end-start;
                let free = budget - times.len();
                if free == 0 { break; }
                let share = (free as f64 * duration / active).round() as usize;
                let steps = ((duration * SAMPLE_RATE).ceil() as usize).min(share.min(free)+1);
                times.extend((1..steps).map(|i| start + duration * i as f64 / steps as f64));
                active -= duration;
            }
            times.sort_unstable_by(f64::total_cmp);
            times.dedup();
        }
        Ok(times)
    }

    #[test]
    fn mixed_jumps_take_priority_over_grid_but_not_authored_times() {
        let sample = |budget| curve_preview_times(
            vec![0., 0.25, 1.], 1., budget, vec![0.75, 2.],
            vec![(0., 1.)], vec![1., 1.], |_| true,
        ).unwrap();
        assert_eq!(sample(5), [0., 0.25, 0.75, 1., 2.]);
        assert_eq!(sample(6), [0., 0.25, 0.75, before_jump(1.), 1., 2.]);
        assert_eq!(sample(7), [0., 0.25, 0.5, 0.75, before_jump(1.), 1., 2.]);
    }

    #[test]
    fn dense_preview_respects_exact_capacity_and_endpoints() {
        let keys = vec![9., 2., 1., 2., 5., 6., 8.];
        assert_eq!(preview_times(keys.clone(), 9., 4).unwrap(), [0., 2., 6., 9.]);
        assert_eq!(preview_times(keys.clone(), 9., 2).unwrap(), [0., 9.]);
        assert_eq!(preview_times(keys, 9., 1), Err("pose_limit"));
        assert_eq!(preview_times(vec![0.], 0., 1).unwrap(), [0.]);
        assert_eq!(preview_times(vec![], 0., 0), Err("pose_limit"));
    }

    pub(super) fn decode<D: Dom>(
        dom: &D,
        clip: &Node<D::Id>,
        packer: &mut Option<Packer>,
    ) -> Result<Value, &'static str> {
        let looped = match clip.props.get("Loop") {
            PropRef::Bool(v) => v,
            _ => true,
        };
        let mut channels = Vec::new();
        let mut numbers = Vec::new();
        let mut rigs = Vec::new();
        for r in clip.children {
            let Some(root) = dom.get(*r) else { continue };
            if root.class == "AnimationRigData" {
                rigs.push(rig_data(&root)?);
            } else if root.class == "Folder" {
                let mut path = vec![root.name.to_owned()];
                walk(dom, &root, &mut path, 0, &mut channels, &mut numbers)?;
            }
        }
        let mut markers = collect_markers(dom, clip)?;
        let (tree, duration) = source(dom,clip).unwrap_or((Value::Null,None));
        let no_motion = channels.is_empty() && numbers.is_empty();
        if no_motion && markers.is_empty() && duration.is_none() {
            return Err("empty_curve_animation");
        }
        // Keep negative markers in the editable source only. A marker-only
        // clip with all events before zero still has a valid empty first frame.
        markers.retain(|m| m.0 >= 0.);
        let budget = preview_budget(channels.iter().map(|c| c.path.as_slice()),
            numbers.iter().map(|n| n.path.as_slice()), rigs.len() + markers.len())?;
        let floats = channels
            .iter()
            .flat_map(|c| c.position.iter().chain(c.rotation.iter()))
            .chain(numbers.iter().map(|n| &n.keys));
        let mut spans = Vec::new();
        let mut jumps = Vec::new();
        for keys in floats.clone() {
            motion_runs(&mut spans, keys, |k| k.time, |a,b| {
                if a.mode == 0 && scalar_changes(a,b) { jumps.push(b.time); }
                a.mode != 0 && scalar_changes(a,b)
            });
        }
        for channel in &channels {
            motion_runs(&mut spans, &channel.quaternion, |k| k.time, |a,b| {
                if a.mode == 0 && rotation_changes(a,b) { jumps.push(b.time); }
                a.mode != 0 && rotation_changes(a,b)
            });
        }
        let times: Vec<f64> = floats
            .flat_map(|keys| keys.iter().map(|k| k.time))
            .chain(channels.iter().flat_map(|c| c.quaternion.iter().map(|k| k.time)))
            // Pre-roll keys affect the sample at zero, not the clip duration.
            .filter(|&time| time >= 0.)
            .collect();
        let sampled_end = times.iter().copied().fold(0., f64::max);
        let length = sampled_end.max(duration.unwrap_or(0.)).max(markers.last().map_or(0., |m| m.0));
        if !(0.0..=86400.0).contains(&length) {
            return Err("keyframe_time_limit");
        }
        let mut required: Vec<_> = markers.iter().map(|m| m.0).collect();
        required.push(length);
        let times = curve_preview_times(times, sampled_end, budget, required, spans, jumps,
            |at| channels.iter().any(|c| c.motion(at).mixed_jump()))?;
        let mut markers = markers.into_iter().peekable();
        let frames: Vec<Value> = times
            .iter()
            .map(|&t| {
                let poses: Vec<Value> = channels
                    .iter()
                    .map(|c| {
                        let position = [0, 1, 2].map(|i| sample(&c.position[i], t));
                        let rotation = if c.quaternion.is_empty() {
                            let r = [0, 1, 2].map(|i| sample(&c.rotation[i], t));
                            euler(c.order, r[0], r[1], r[2])
                        } else { sample_rotation(&c.quaternion, t) };
                        let mut row = json!({"path":c.path,"position":position,"rotation":rotation});
                        if c.motion(t).constant() { row["easing_style"] = json!(1); }
                        row
                    })
                    .collect();
                let number_poses: Vec<Value> = numbers
                    .iter()
                    .map(|n| {
                        let mut motion = PoseMotion::default();
                        motion.include(&n.keys,t,|k| k.time,|k| k.mode==0,scalar_changes);
                        json!({"path":n.path,"value":sample(&n.keys, t),"weight":1.0,
                            "easing_style":motion.constant().then_some(1),"easing_direction":Value::Null})
                    })
                    .collect();
                let mut events = Vec::new();
                while markers.peek().is_some_and(|m| m.0 == t) {
                    events.push(markers.next().unwrap().1);
                }
                object([
                    ("time", json!(t)),
                    ("name", json!("Keyframe")),
                    ("poses", rows(packer, poses, false)),
                    ("number_poses", rows(packer, number_poses, true)),
                    ("markers", Value::Array(events)),
                ])
            })
            .collect();
        Ok(object([
            ("version", json!(1)),
            ("kind", json!("KeyframeSequence")),
            ("name", json!(clip.name)),
            ("looped", json!(looped)),
            ("authored_hip_height", json!(1.35)),
            (CURVE_TREE, tree),
            ("priority", json!(enumeration(clip, "Priority")?)),
            ("length", json!(length)),
            ("keyframes", Value::Array(frames)),
            ("rig_data", Value::Array(rigs)),
        ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::{
        types::{BinaryString, Enum, Matrix3, Vector3},
        InstanceBuilder, WeakDom,
    };

    #[test]
    fn xml_and_gzip_decode_the_same_pose_channels() {
        use std::io::Write;
        let xml = include_bytes!("../../tests/fixtures/animations/two-keyframes.rbxmx");
        let plain = decode(xml).unwrap();
        assert_eq!(plain["length"], 2.0);
        assert_eq!(
            plain["keyframes"][1]["poses"][1]["position"],
            json!([4.0, 0.0, 0.0])
        );
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(xml).unwrap();
        assert_eq!(decode(&encoder.finish().unwrap()).unwrap(), plain);
        // Read by the lean XML reader, with what rbx_xml's tree gives.
        let tree = lean::read_xml(xml).unwrap();
        let reference = decode_dom(&rbx_xml::from_reader_default(&xml[..]).unwrap(), &mut None);
        assert_eq!(decode_dom(&tree, &mut None), reference);
        assert_eq!(Ok(plain.clone()), reference);
        let (clip, len) = decode_packed(xml).unwrap();
        assert!(clip["keyframes"][1]["poses"].is_string());
        assert_eq!(packed::expand(&clip).unwrap(), plain);
        assert_eq!(len, packed::encoded_len(&plain));
    }

    #[test]
    fn xml_preflight_and_gzip_expansion_are_bounded() {
        use std::io::Write;
        assert_eq!(
            decode(b"<!DOCTYPE roblox [<!ENTITY x 'boom'>]><roblox/>"),
            Err("unsupported_container")
        );
        let deep = format!("{}{}", "<x>".repeat(129), "</x>".repeat(129));
        assert_eq!(validate_xml(deep.as_bytes()), Err("pose_limit"));
        let nodes = format!("<roblox>{}</roblox>", "<Item/>".repeat(MAX_NODES + 1));
        assert_eq!(validate_xml(nodes.as_bytes()), Err("instance_limit"));
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(&vec![b'x'; MAX_INPUT + 1]).unwrap();
        assert_eq!(decode(&encoder.finish().unwrap()), Err("expansion_limit"));
        assert_eq!(decode(&[0x1f, 0x8b, 0]), Err("invalid_compression"));
    }

    fn decode_authored(builder: InstanceBuilder) -> Result<Value, &'static str> {
        let dom = WeakDom::new(InstanceBuilder::new("DataModel").with_child(builder));
        let mut bytes = Vec::new();
        rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
        let plain = decode(&bytes);
        // Read by the lean reader, with what rbx_binary's tree gives.
        assert!(lean::read(&bytes).is_some());
        let reference = rbx_binary::from_reader(&bytes[..])
            .map_err(|_| "model_decode_failed")
            .and_then(|dom| decode_dom(&dom, &mut None));
        assert_eq!(plain, reference);
        // Packed rows expand to the same clip; the plain length is exact.
        match (&plain, decode_packed(&bytes)) {
            (Ok(plain), Ok((clip, len))) => {
                assert_eq!(packed::expand(&clip).as_ref(), Some(plain));
                assert_eq!(len, packed::encoded_len(plain));
                assert_eq!(packed::pack(plain), Some((clip, len)));
            }
            (Err(a), Err(b)) => assert_eq!(a, &b),
            (a, b) => panic!("{a:?} {b:?}"),
        }
        plain
    }

    #[test]
    fn editor_leftovers_and_empty_sequences_load_like_roblox() {
        // rbxassetid://122257458498464 (MM2 "Groovy idle"): an IntValue "Null" under the
        // HumanoidRootPart Pose. Roblox loads it (Length 3), ignoring the IntValue.
        let frame = |time: f32| {
            InstanceBuilder::new("Keyframe")
                .with_property("Time", time)
                .with_child(
                    InstanceBuilder::new("Pose")
                        .with_name("HumanoidRootPart")
                        .with_child(InstanceBuilder::new("IntValue").with_name("Null"))
                        .with_child(
                            InstanceBuilder::new("Pose")
                                .with_name("Torso")
                                .with_child(InstanceBuilder::new("Folder").with_name("Extra")),
                        ),
                )
                .with_child(InstanceBuilder::new("StringValue"))
        };
        let clip = decode_authored(
            InstanceBuilder::new("KeyframeSequence")
                .with_child(frame(0.0))
                .with_child(frame(3.0))
                .with_child(InstanceBuilder::new("Configuration")),
        )
        .unwrap();
        assert_eq!(clip["length"], 3.0);
        assert_eq!(clip["keyframes"].as_array().unwrap().len(), 2);
        let paths: Vec<_> = clip["keyframes"][0]["poses"]
            .as_array()
            .unwrap()
            .iter()
            .map(|pose| pose["path"].clone())
            .collect();
        assert_eq!(paths, [json!(["HumanoidRootPart"]), json!(["HumanoidRootPart", "Torso"])]);
        // rbxassetid://14618196485: only AnimationRigData, no Keyframe. Roblox loads a
        // zero-length, non-looping track that plays without error.
        let empty = decode_authored(
            InstanceBuilder::new("KeyframeSequence")
                .with_property("Loop", false)
                .with_child(InstanceBuilder::new("AnimationRigData")),
        )
        .unwrap();
        assert_eq!(empty["length"], 0.0);
        assert_eq!(empty["looped"], false);
        assert!(empty["keyframes"].as_array().unwrap().is_empty());
    }

    #[test]
    fn authored_body_clip_can_exceed_twenty_thousand_pose_samples() {
        let mut sequence = InstanceBuilder::new("KeyframeSequence");
        for time in 0..210 {
            let mut frame =
                InstanceBuilder::new("Keyframe").with_property("Time", time as f32 / 30.0);
            for channel in 0..100 {
                frame = frame
                    .with_child(InstanceBuilder::new("Pose").with_name(format!("Joint{channel}")));
            }
            sequence = sequence.with_child(frame);
        }
        let clip = decode_authored(sequence).unwrap();
        assert_eq!(
            clip["keyframes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| f["poses"].as_array().unwrap().len())
                .sum::<usize>(),
            21_000
        );
        let pose = &clip["keyframes"][0]["poses"][0];
        assert!(pose.get("weight").is_none());
        assert!(pose.get("easing_style").is_none());
        assert!(pose.get("easing_direction").is_none());
    }

    #[test]
    fn facial_channels_preserve_values_paths_weights_and_easing() {
        let channels = InstanceBuilder::new("Folder")
            .with_name("FaceControls")
            .with_child(
                InstanceBuilder::new("NumberPose")
                    .with_name("JawDrop")
                    .with_property("Value", 1.25f64)
                    .with_property("Weight", 0.5f32)
                    .with_property("EasingStyle", Enum::from_u32(1))
                    .with_property("EasingDirection", Enum::from_u32(2)),
            )
            .with_child(InstanceBuilder::new("NumberPose").with_name("LeftEyeClosed"));
        let head = InstanceBuilder::new("Pose")
            .with_name("Head")
            .with_child(channels);
        let root = InstanceBuilder::new("Pose")
            .with_name("HumanoidRootPart")
            .with_child(head);
        let frame = InstanceBuilder::new("Keyframe")
            .with_property("Time", 0.25f32)
            .with_child(root);
        let clip = InstanceBuilder::new("KeyframeSequence").with_child(frame);
        let out = decode_authored(clip).unwrap();
        let frame = &out["keyframes"][0];
        assert_eq!(frame["poses"].as_array().unwrap().len(), 2);
        let samples = frame["number_poses"].as_array().unwrap();
        assert_eq!(samples.len(), 2);
        assert_eq!(
            samples[0]["path"],
            json!(["HumanoidRootPart", "Head", "FaceControls", "JawDrop"])
        );
        assert_eq!(samples[0]["value"], 1.25);
        assert_eq!(samples[0]["weight"], 0.5);
        assert_eq!(samples[0]["easing_style"], 1);
        assert_eq!(samples[0]["easing_direction"], 2);
        assert_eq!(samples[1]["value"], 0.0);
    }

    #[test]
    fn facial_channels_ignore_annotations_and_do_not_promote_nested_numbers() {
        let jaw = InstanceBuilder::new("NumberPose").with_name("JawDrop")
            .with_property("Value", 0.25f64)
            .with_child(InstanceBuilder::new("StringValue"))
            .with_child(InstanceBuilder::new("NumberPose").with_name("JawLeft"));
        let note = InstanceBuilder::new("IntValue")
            .with_child(InstanceBuilder::new("NumberPose").with_name("JawRight"));
        let face = InstanceBuilder::new("Folder").with_name("FaceControls")
            .with_child(note).with_child(jaw);
        let head = InstanceBuilder::new("Pose").with_name("Head").with_child(face);
        let frame = InstanceBuilder::new("Keyframe").with_child(head);
        let out = decode_authored(InstanceBuilder::new("KeyframeSequence").with_child(frame)).unwrap();
        let numbers = out["keyframes"][0]["number_poses"].as_array().unwrap();
        assert_eq!(numbers.len(), 1);
        assert_eq!(numbers[0]["path"], json!(["Head", "FaceControls", "JawDrop"]));
        assert_eq!(numbers[0]["value"], 0.25);
    }

    #[test]
    fn auxiliary_curve_duration_survives_binary_import_without_motion() {
        let mut bytes = vec![2u8,0,0,0,1,0,0,0,0,0,2,0,0,0,3,1];
        bytes.extend([0;8]);
        for word in [1u32,1,7200] { bytes.extend(word.to_le_bytes()); }
        let gain = InstanceBuilder::new("ValueCurve").with_name("Gain")
            .with_property("ValuesAndTimes", BinaryString::from(bytes));
        let out = decode_authored(InstanceBuilder::new("CurveAnimation").with_child(gain)).unwrap();
        assert_eq!(out["length"],3.);
        let frames = out["keyframes"].as_array().unwrap();
        assert_eq!(frames.len(),2);
        assert_eq!(frames[1]["time"],3.);
        assert_eq!(frames[1]["poses"],json!([]));
    }

    #[test]
    fn mixed_step_and_smooth_axes_do_not_freeze_the_pose() {
        let axis = |name: &str, mode| {
            let mut bytes=vec![2,0,0,0,2,0,0,0];
            for value in [0f32,2.] {
                bytes.extend([mode,0]);
                for n in [value,0.,0.] { bytes.extend(n.to_le_bytes()); }
            }
            for word in [1i32,2,0,2400] { bytes.extend(word.to_le_bytes()); }
            InstanceBuilder::new("FloatCurve").with_name(name)
                .with_property("ValuesAndTimes",BinaryString::from(bytes))
        };
        let pos=InstanceBuilder::new("Vector3Curve").with_name("Position")
            .with_child(axis("X",0)).with_child(axis("Y",1));
        let root=InstanceBuilder::new("Folder").with_name("Root").with_child(pos);
        let out=decode_authored(InstanceBuilder::new("CurveAnimation").with_child(root)).unwrap();
        let middle=&out["keyframes"][15]["poses"][0];
        assert_eq!(middle["position"],json!([0.,1.,0.]));
        assert_ne!(middle["easing_style"],1);
        let frames=out["keyframes"].as_array().unwrap();
        let guard=&frames[frames.len()-2];
        assert!(guard["time"].as_f64().unwrap()>0.99999);
        assert_eq!(guard["poses"][0]["position"][0],0.);
        assert_eq!(guard["poses"][0]["easing_style"],1);
    }

    #[test]
    fn flat_middle_segment_skips_grid_but_equal_value_cubic_still_moves() {
        let mut bytes=vec![2,0,0,0,4,0,0,0];
        for (mode,value,right) in [(1,0f32,0f32),(1,1.,0.),(2,1.,4.),(1,1.,0.)] {
            bytes.extend([mode,0]);
            for n in [value,0.,right] { bytes.extend(n.to_le_bytes()); }
        }
        for word in [1i32,4,0,2400,144000,146400] { bytes.extend(word.to_le_bytes()); }
        let axis=InstanceBuilder::new("FloatCurve").with_name("X")
            .with_property("ValuesAndTimes",BinaryString::from(bytes));
        let pos=InstanceBuilder::new("Vector3Curve").with_name("Position").with_child(axis);
        let root=InstanceBuilder::new("Folder").with_name("Root").with_child(pos);
        let out=decode_authored(InstanceBuilder::new("CurveAnimation").with_child(root)).unwrap();
        let frames=out["keyframes"].as_array().unwrap();
        assert_eq!(frames.len(),62);
        assert_eq!(frames[30]["time"],1.);
        assert_eq!(frames[31]["time"],60.);
        assert_eq!(frames[46]["time"],60.5);
        assert_eq!(frames[46]["poses"][0]["position"][0],1.5);
    }

    #[test]
    fn delayed_float_motion_uses_preview_budget_for_the_active_second() {
        let mut bytes=vec![2,0,0,0,2,0,0,0];
        for value in [0f32,2.] {
            bytes.extend([1,0]);
            for n in [value,0.,0.] { bytes.extend(n.to_le_bytes()); }
        }
        for word in [1i32,2,144000,146400] { bytes.extend(word.to_le_bytes()); }
        let axis=InstanceBuilder::new("FloatCurve").with_name("X")
            .with_property("ValuesAndTimes",BinaryString::from(bytes));
        let pos=InstanceBuilder::new("Vector3Curve").with_name("Position").with_child(axis);
        let root=InstanceBuilder::new("Folder").with_name("Root").with_child(pos);
        let out=decode_authored(InstanceBuilder::new("CurveAnimation").with_child(root)).unwrap();
        let frames=out["keyframes"].as_array().unwrap();
        assert_eq!(frames.len(),32);
        assert_eq!(frames[0]["time"],0.);
        assert_eq!(frames[1]["time"],60.);
        assert_eq!(frames[16]["time"],60.5);
        assert_eq!(frames[16]["poses"][0]["position"][0],1.);
        assert_eq!(frames[31]["time"],61.);
    }

    #[test]
    fn late_markers_do_not_resample_stationary_motion() {
        let mut bytes=vec![2,0,0,0,2,0,0,0];
        for value in [0f32,2.] {
            bytes.extend([1,0]);
            for n in [value,0.,0.] { bytes.extend(n.to_le_bytes()); }
        }
        for word in [1i32,2,0,2400] { bytes.extend(word.to_le_bytes()); }
        let axis=InstanceBuilder::new("FloatCurve").with_name("X")
            .with_property("ValuesAndTimes",BinaryString::from(bytes));
        let pos=InstanceBuilder::new("Vector3Curve").with_name("Position").with_child(axis);
        let root=InstanceBuilder::new("Folder").with_name("Root").with_child(pos);
        let mut events=vec![2,0,0,0,2,0,0,0];
        events.extend(b"hold\0end\0");
        for word in [1i32,2,7201,144000] { events.extend(word.to_le_bytes()); }
        let marker=InstanceBuilder::new("MarkerCurve").with_name("Cue")
            .with_property("ValuesAndTimes",BinaryString::from(events));
        let out=decode_authored(InstanceBuilder::new("CurveAnimation")
            .with_child(root).with_child(marker)).unwrap();
        let frames=out["keyframes"].as_array().unwrap();
        assert_eq!(frames.len(),33);
        assert_eq!(frames[30]["time"],1.);
        assert_eq!(frames[31]["time"],7201./2400.);
        assert_eq!(frames[31]["markers"][0]["value"],"hold");
        assert_eq!(frames[32]["time"],60.);
        assert_eq!(frames[32]["markers"][0]["value"],"end");
        assert_eq!(frames[32]["poses"][0]["position"][0],2.);
    }

    #[test]
    fn signed_float_ticks_keep_preroll_out_of_preview_times() {
        let mut bytes=vec![2,0,0,0,2,0,0,0];
        for value in [0f32,2.] {
            bytes.extend([1,1]);
            for n in [value,1.,1.] { bytes.extend(n.to_le_bytes()); }
        }
        for word in [1i32,2,-2400,2400] { bytes.extend(word.to_le_bytes()); }
        let keys=decode_float_keys(&bytes).unwrap();
        assert_eq!(keys[0].time,-1.);
        assert_eq!(keys[0].tangent_flags,1);
        let axis=InstanceBuilder::new("FloatCurve").with_name("X")
            .with_property("ValuesAndTimes",BinaryString::from(bytes));
        let pos=InstanceBuilder::new("Vector3Curve").with_name("Position").with_child(axis);
        let root=InstanceBuilder::new("Folder").with_name("Root").with_child(pos);
        let out=decode_authored(InstanceBuilder::new("CurveAnimation").with_child(root)).unwrap();
        assert_eq!(out["length"],1.);
        assert_eq!(out["keyframes"][0]["time"],0.);
        assert_eq!(out["keyframes"][0]["poses"][0]["position"][0],1.);
    }

    #[test]
    fn imported_preroll_rotates_initial_pose_without_early_marker_events() {
        let mut turn = vec![1,0,0,0,2,0,0,0];
        for y in [0f32,1.] {
            turn.push(13);
            for v in [0.,y,0.,1.,0.,0.] { turn.extend(v.to_le_bytes()); }
        }
        let mut steps = vec![2,0,0,0,2,0,0,0];
        steps.extend(b"before\0end\0");
        for word in [1i32,2,-2400,2400] {
            turn.extend(word.to_le_bytes());
            steps.extend(word.to_le_bytes());
        }
        let rot = InstanceBuilder::new("RotationCurve").with_name("Rotation")
            .with_property("ValuesAndTimes",BinaryString::from(turn));
        let marker = InstanceBuilder::new("MarkerCurve").with_name("Step")
            .with_property("ValuesAndTimes",BinaryString::from(steps));
        let root = InstanceBuilder::new("Folder").with_name("Root").with_child(rot);
        let out = decode_authored(InstanceBuilder::new("CurveAnimation")
            .with_child(root).with_child(marker)).unwrap();
        let frames = out["keyframes"].as_array().unwrap();
        assert_eq!(frames[0]["time"],0.);
        let x = frames[0]["poses"][0]["rotation"][2].as_f64().unwrap();
        assert!((x - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-6);
        assert_eq!(frames.iter().map(|f|f["markers"].as_array().unwrap().len()).sum::<usize>(),1);
        assert_eq!(frames.last().unwrap()["markers"][0]["value"],"end");
    }

    #[test]
    fn binary_rotation_validates_records_and_samples_cubic_keys() {
        let mut bytes = vec![1,0,0,0,2,0,0,0];
        for (y,w) in [(0f32,1f32),(1.,1.)] {
            bytes.push(14);
            for value in [0.,y,0.,w,0.,0.] { bytes.extend(value.to_le_bytes()); }
        }
        for word in [1u32,2,0,2400] { bytes.extend(word.to_le_bytes()); }
        for end in 0..bytes.len() { assert!(decode_rotation_keys(&bytes[..end]).is_none()); }
        for (offset,value) in [(8,15),(21,0),(58,2),(62,1)] {
            let mut invalid = bytes.clone();
            invalid[offset] = value;
            if offset == 21 { invalid[21..25].fill(0); }
            assert!(decode_rotation_keys(&invalid).is_none());
        }
        let curve = InstanceBuilder::new("RotationCurve").with_name("Rotation")
            .with_property("ValuesAndTimes", BinaryString::from(bytes));
        let out = decode_authored(InstanceBuilder::new("CurveAnimation")
            .with_child(InstanceBuilder::new("Folder").with_name("Root").with_child(curve))).unwrap();
        let rotation = &out["keyframes"][10]["poses"][0]["rotation"];
        let angle = std::f64::consts::FRAC_PI_2 * 7. / 27.;
        assert!((rotation[2].as_f64().unwrap()-angle.sin()).abs()<1e-6);
    }

    #[test]
    fn malformed_axes_and_facial_channels_are_not_silent_defaults() {
        let clip = |class: &str, name: &str, axis: InstanceBuilder| {
            decode_authored(InstanceBuilder::new("CurveAnimation").with_child(
                InstanceBuilder::new("Folder").with_name("Head")
                    .with_child(InstanceBuilder::new(class).with_name(name).with_child(axis))))
        };
        let axis = || InstanceBuilder::new("FloatCurve").with_name("X");
        let broken = || axis().with_property("ValuesAndTimes", BinaryString::from(vec![2u8,0,0]));
        for (class, name) in [("Vector3Curve","Position"), ("EulerRotationCurve","Rotation"),
                              ("Folder","FaceControls")] {
            assert_eq!(clip(class, name, broken()).unwrap_err(), "invalid_float_curve");
        }
        let empty = clip("Vector3Curve", "Position", axis()).unwrap();
        assert_eq!(empty["keyframes"][0]["poses"][0]["position"], json!([0.,0.,0.]));
        // Binary models serialize properties column-wise. Check the writer's
        // default for an absent axis alongside an explicit empty key list.
        let bytes = vec![2u8,0,0,0,0,0,0,0,1,0,0,0,0,0,0,0];
        let position = InstanceBuilder::new("Vector3Curve").with_name("Position")
            .with_child(axis()).with_child(InstanceBuilder::new("FloatCurve").with_name("Y")
                .with_property("ValuesAndTimes", BinaryString::from(bytes)));
        decode_authored(InstanceBuilder::new("CurveAnimation").with_child(
            InstanceBuilder::new("Folder").with_name("Head").with_child(position))).unwrap();
    }

    #[test]
    fn binary_markers_keep_shared_times_and_validate_sections() {
        let mut bytes = vec![2,0,0,0, 2,0,0,0];
        bytes.extend(b"step\0\0");
        for word in [1u32,2,601,2400] { bytes.extend(word.to_le_bytes()); }
        for end in 0..bytes.len() {
            assert!(decode_marker_keys(&bytes[..end]).is_none());
        }
        let marker = |name: &str| InstanceBuilder::new("MarkerCurve").with_name(name)
            .with_property("ValuesAndTimes", BinaryString::from(bytes.clone()));
        let empty = vec![2u8,0,0,0,0,0,0,0,1,0,0,0,0,0,0,0];
        let clip = InstanceBuilder::new("CurveAnimation").with_child(marker("Left"))
            .with_child(InstanceBuilder::new("ValueCurve").with_name("Gain")
                .with_property("ValuesAndTimes", BinaryString::from(empty)))
            .with_child(InstanceBuilder::new("Folder").with_child(marker("Right")));
        let out = decode_authored(clip).unwrap();
        assert_eq!(out[CURVE_TREE][1][3], "02000000000000000100000000000000");
        let frames = out["keyframes"].as_array().unwrap();
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[1]["time"], 601./2400.);
        assert_eq!(frames[1]["markers"], json!([
            {"name":"Left","value":"step"},{"name":"Right","value":"step"}
        ]));
        assert_eq!(frames[2]["markers"][0]["value"], "");
        assert_eq!(out["length"], 1.);
        bytes[8] = 255;
        assert!(decode_marker_keys(&bytes).is_none());
    }

    #[test]
    fn long_curve_preview_fits_runtime_and_keeps_off_grid_steps() {
        let mut bytes = vec![2,0,0,0, 3,0,0,0];
        for v in [0.0f32, 0.75, 1.0] {
            bytes.extend([0,0]);
            bytes.extend(v.to_le_bytes());
            bytes.extend([0;8]);
        }
        for word in [1u32, 3, 0, 2401, 2_400_000] {
            bytes.extend(word.to_le_bytes());
        }
        let curve = InstanceBuilder::new("FloatCurve").with_name("JawDrop")
            .with_property("ValuesAndTimes", BinaryString::from(bytes));
        let mut branch = curve;
        for name in ["FaceControls", "Head", "Neck", "Root"] {
            branch = InstanceBuilder::new("Folder").with_name(name).with_child(branch);
        }
        let clip = InstanceBuilder::new("CurveAnimation").with_child(branch);
        let dom = WeakDom::new(InstanceBuilder::new("DataModel").with_child(clip));
        let mut data = Vec::new();
        rbx_binary::to_writer(&mut data, &dom, dom.root().children()).unwrap();
        let out = decode(&data).unwrap();
        let frames = out["keyframes"].as_array().unwrap();
        assert!(frames.len() <= 20_000, "{} frames", frames.len());
        assert!(1 + frames.len() * 6 <= MAX_NODES);
        assert_eq!(frames.len(),3);
        assert_eq!(frames[0]["number_poses"][0]["easing_style"],1);
        assert_eq!(frames[0]["time"], 0.);
        let step = frames.iter().find(|f| f["time"] == 2401. / 2400.).unwrap();
        assert_eq!(step["number_poses"][0]["value"], 0.75);
        assert_eq!(step["number_poses"][0]["easing_style"],1);
        let last = frames.last().unwrap();
        assert_eq!(last["time"], 1000.);
        assert_eq!(last["number_poses"][0]["value"], 1.);
    }

    #[test]
    fn curve_facial_channels_require_a_head_parent() {
        let branch = |name: &str| {
            let mut bytes = vec![2,0,0,0, 1,0,0,0, 1,0];
            bytes.extend(0.5f32.to_le_bytes());
            bytes.extend([0; 8]);
            bytes.extend([1,0,0,0, 1,0,0,0, 0,0,0,0]);
            let curve = InstanceBuilder::new("FloatCurve").with_name("JawDrop")
                .with_property("ValuesAndTimes", BinaryString::from(bytes));
            InstanceBuilder::new("Folder").with_name(name)
                .with_child(InstanceBuilder::new("Folder").with_name("FaceControls").with_child(curve))
        };
        let out = decode_authored(InstanceBuilder::new("CurveAnimation")
            .with_child(branch("Torso")).with_child(branch("Head"))).unwrap();
        let numbers = out["keyframes"][0]["number_poses"].as_array().unwrap();
        assert_eq!(numbers.len(), 1);
        assert_eq!(numbers[0]["path"], json!(["Head", "FaceControls", "JawDrop"]));
    }

    #[test]
    fn facial_channels_reject_unknown_and_nonfinite_data() {
        for child in [InstanceBuilder::new("Pose"), InstanceBuilder::new("Folder")] {
            let clip = InstanceBuilder::new("KeyframeSequence").with_child(
                InstanceBuilder::new("Keyframe").with_child(
                    InstanceBuilder::new("Pose").with_name("Head").with_child(
                        InstanceBuilder::new("Folder")
                            .with_name("FaceControls")
                            .with_child(child),
                    ),
                ),
            );
            assert_eq!(
                decode_authored(clip),
                Err("unsupported_face_controls_child")
            );
        }
        let clip = InstanceBuilder::new("KeyframeSequence").with_child(
            InstanceBuilder::new("Keyframe").with_child(
                InstanceBuilder::new("Pose").with_name("Head").with_child(
                    InstanceBuilder::new("Folder")
                        .with_name("FaceControls")
                        .with_child(
                            InstanceBuilder::new("NumberPose")
                                .with_property("Value", f64::INFINITY),
                        ),
                ),
            ),
        );
        assert_eq!(decode_authored(clip), Err("nonfinite_property"));
    }

    #[test]
    fn authored_clip_preserves_pose_timing_marker_and_priority() {
        let clip = InstanceBuilder::new("KeyframeSequence")
            .with_property("Loop", false)
            .with_property("Priority", Enum::from_u32(2))
            .with_child(
                InstanceBuilder::new("Keyframe")
                    .with_property("Time", 0.75f32)
                    .with_child(
                        InstanceBuilder::new("Pose")
                            .with_name("Root")
                            .with_property(
                                "CFrame",
                                CFrame::new(
                                    Vector3::new(1.0, 2.0, 3.0),
                                    Matrix3::new(
                                        Vector3::new(0.0, -1.0, 0.0),
                                        Vector3::new(1.0, 0.0, 0.0),
                                        Vector3::new(0.0, 0.0, 1.0),
                                    ),
                                ),
                            ),
                    )
                    .with_child(
                        InstanceBuilder::new("KeyframeMarker")
                            .with_name("Step")
                            .with_property("Value", "left"),
                    ),
            )
            .with_child(InstanceBuilder::new("Keyframe").with_property("Time", 0.0f32))
            .with_child(
                InstanceBuilder::new("AnimationRigData")
                    .with_property("Generic", BinaryString::from(vec![128, 0, 253]))
                    .with_property("label", BinaryString::from(vec![0, 255, 1])),
            );
        let dom = WeakDom::new(InstanceBuilder::new("DataModel").with_child(clip));
        let mut bytes = Vec::new();
        rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
        let out = decode(&bytes).unwrap();
        assert_eq!(out["length"], 0.75);
        assert_eq!(out["looped"], false);
        assert_eq!(out["priority"], 2);
        assert_eq!(out["keyframes"][0]["time"], 0.0);
        assert_eq!(
            out["keyframes"][1]["poses"][0]["position"],
            json!([1.0, 2.0, 3.0])
        );
        assert_eq!(
            out["keyframes"][1]["poses"][0]["rotation"],
            json!([0.0, -1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0])
        );
        assert_eq!(out["keyframes"][1]["markers"][0]["value"], "left");
        assert_eq!(out["rig_data"][0]["fields"]["label"]["bytes_hex"], "00ff01");
        assert_eq!(out["rig_data"][0]["fields"]["Generic"]["bytes_hex"], "8000fd");
        assert_eq!(out["rig_data"][0]["interpreted"], false);
    }

    #[test]
    fn rejects_truncated_or_excessive_chunk_before_dom_decode() {
        assert!(decode(b"not a model").is_err());
        let mut bytes = b"<roblox!\x89\xff\r\n\x1a\n\0\0".to_vec();
        bytes.resize(48, 0);
        bytes[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(validate_container(&bytes), Err("expansion_limit"));
        bytes[40..44].copy_from_slice(&40u32.to_le_bytes());
        assert_eq!(validate_container(&bytes), Err("truncated_chunk"));
    }

    #[test]
    fn lean_readers_omit_nonserialized_pose_mask_weight_in_binary_and_xml() {
        let clip = InstanceBuilder::new("KeyframeSequence").with_child(
            InstanceBuilder::new("Keyframe")
                .with_property("Time", 0.5f32)
                .with_child(
                    InstanceBuilder::new("Pose")
                        .with_name("Root")
                        .with_property("Weight", 0.5f32)
                        .with_property("MaskWeight", 0.25f32),
                ),
        );
        let binary_out = decode_authored(clip).unwrap();
        let binary_pose = &binary_out["keyframes"][0]["poses"][0];
        assert_eq!(binary_pose["weight"], 0.5);
        assert!(binary_pose.get("mask_weight").is_none());

        let xml = br#"<roblox version="4">
<Item class="KeyframeSequence" referent="seq">
<Properties><string name="Name">MaskWeightXml</string></Properties>
<Item class="Keyframe" referent="kf">
<Properties><float name="Time">0.5</float></Properties>
<Item class="Pose" referent="pose">
<Properties><string name="Name">Root</string><float name="Weight">0.5</float><float name="MaskWeight">0.25</float></Properties>
</Item></Item></Item></roblox>"#;
        let tree = lean::read_xml(xml).unwrap();
        let reference = decode_dom(&rbx_xml::from_reader_default(&xml[..]).unwrap(), &mut None).unwrap();
        let xml_out = decode(xml).unwrap();
        assert_eq!(decode_dom(&tree, &mut None).unwrap(), reference);
        assert_eq!(xml_out, reference);
        let xml_pose = &xml_out["keyframes"][0]["poses"][0];
        assert_eq!(xml_pose["weight"], 0.5);
        assert!(xml_pose.get("mask_weight").is_none());

        let (packed_clip, len) = decode_packed(xml).unwrap();
        assert_eq!(packed::expand(&packed_clip).unwrap(), xml_out);
        assert_eq!(len, packed::encoded_len(&xml_out));
    }
}
