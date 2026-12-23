//! Attachment reference frames and Bone poses, computed from the current world.
use super::*;
use serde_json::Map;
use sha2::{Digest, Sha256};

const LOCAL: [&str; 6] = [
    "CFrame",
    "Position",
    "Rotation",
    "Orientation",
    "Axis",
    "SecondaryAxis",
];
const WORLD: [&str; 6] = [
    "WorldCFrame",
    "WorldPosition",
    "WorldRotation",
    "WorldOrientation",
    "WorldAxis",
    "WorldSecondaryAxis",
];
const TRANSFORMED: [&str; 2] = ["TransformedCFrame", "TransformedWorldCFrame"];
const RECEIVED_POSE: &str = "__RoveAttachmentReceivedPose";
#[path = "attachment_events.rs"]
mod events;
pub(crate) use events::{refresh, watch_signal};

const GENERATOR_FRAMES: [&str; 4] = ["CFrame", "Position", "WorldCFrame", "WorldPosition"];

fn generator(ctx: &WorldRef, id: &str) -> bool {
    ctx.borrow().nodes.class_name(id) == Some("NavigationGenerator")
}

pub(crate) fn transform_property(ctx: &WorldRef, id: &str, key: &str) -> bool {
    if generator(ctx, id) { return GENERATOR_FRAMES.contains(&key); }
    attachment(ctx, id)
        && (LOCAL.contains(&key)
            || WORLD.contains(&key)
            || world::is_a(ctx, id, "Bone") && (TRANSFORMED.contains(&key) || key == "Transform"))
}

fn attachment(ctx: &WorldRef, id: &str) -> bool {
    world::is_a(ctx, id, "Attachment")
}
fn require_attachment(ctx: &WorldRef, id: &str) -> mlua::Result<()> {
    live(ctx, id)?;
    if !attachment(ctx, id) {
        return Err(err("attachment operation requires an Attachment"));
    }
    Ok(())
}
/// Reads answer for an attachment a script still holds after the game destroyed it, with
/// its last values, as Roblox does; only writes and queries need a live one. A save script
/// reading attachments of a model the game removes mid-save otherwise fails.
fn readable_attachment(ctx: &WorldRef, id: &str) -> mlua::Result<()> {
    if generator(ctx, id) { return Ok(()); }
    if !ctx.borrow().nodes.contains_key(id) {
        return Err(err("attachment is unavailable"));
    }
    if !attachment(ctx, id) {
        return Err(err("attachment operation requires an Attachment"));
    }
    Ok(())
}
pub(in crate::rust_host::movement) fn vector_json(value: &Json) -> mlua::Result<[f64; 3]> {
    let data = value
        .get("$vector3")
        .and_then(Json::as_array)
        .filter(|a| a.len() == 3)
        .ok_or_else(|| err("attachment property expects a Vector3"))?;
    let mut result = [0.; 3];
    for (dst, value) in result.iter_mut().zip(data) {
        *dst = value
            .as_f64()
            .filter(|v| v.is_finite() && v.abs() <= f32::MAX as f64)
            .ok_or_else(|| err("attachment vector must be finite"))?;
    }
    Ok(result)
}
fn position(raw: &Json) -> mlua::Result<[f64; 3]> {
    vector_json(
        &json!({"$vector3":raw.get("$cframe").and_then(|v| v.get("position")).ok_or_else(||err("attachment position is unavailable"))?}),
    )
}
fn validate_frame(raw: &Json) -> mlua::Result<()> {
    position(raw)?;
    if raw.get("$cframe").and_then(|v| v.get("rotation")).is_some() {
        Frame::decode(raw)?;
    }
    Ok(())
}
fn unit(v: [f64; 3]) -> mlua::Result<[f64; 3]> {
    let length = v[0].hypot(v[1]).hypot(v[2]);
    if !length.is_finite() || length == 0. {
        return Err(err("attachment axis must be finite and nonzero"));
    }
    Ok(v.map(|v| v / length))
}
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| a[i] * b[i]).sum()
}
fn rotated(frame: Frame, v: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| (0..3).map(|j| frame.r[i * 3 + j] * v[j]).sum())
}
fn angles(values: [f64; 3], orientation: bool) -> mlua::Result<Frame> {
    let [x, y, z] = values.map(f64::to_radians);
    let (sx, cx) = x.sin_cos();
    let (sy, cy) = y.sin_cos();
    let (sz, cz) = z.sin_cos();
    let rx = Frame {
        p: [0.; 3],
        r: [1., 0., 0., 0., cx, -sx, 0., sx, cx],
    };
    let ry = Frame {
        p: [0.; 3],
        r: [cy, 0., sy, 0., 1., 0., -sy, 0., cy],
    };
    let rz = Frame {
        p: [0.; 3],
        r: [cz, -sz, 0., sz, cz, 0., 0., 0., 1.],
    };
    if orientation {
        ry.mul(rx)?.mul(rz)
    } else {
        rx.mul(ry)?.mul(rz)
    }
}
fn local_value(raw: &Json, key: &str) -> mlua::Result<Json> {
    if key == "CFrame" {
        validate_frame(raw)?;
        return Ok(raw.clone());
    }
    if key == "Position" {
        return Ok(json!({"$vector3":position(raw)?}));
    }
    let frame = Frame::decode(raw)?;
    let v = match key {
        "Axis" => [frame.r[0], frame.r[3], frame.r[6]],
        "SecondaryAxis" => [frame.r[1], frame.r[4], frame.r[7]],
        "Orientation" => euler_angles(frame.r, true),
        "Rotation" => euler_angles(frame.r, false),
        _ => return Err(err("unsupported attachment transform property")),
    };
    Ok(json!({"$vector3":v}))
}
pub(in crate::rust_host::movement) fn local_fields(raw: &Json) -> mlua::Result<Map<String, Json>> {
    validate_frame(raw)?;
    let mut fields = Map::new();
    for key in LOCAL {
        if let Ok(value) = local_value(raw, key) {
            fields.insert(key.into(), value);
        }
    }
    Ok(fields)
}
/// A member an AlignOrientation stores inside its goal CFrame: PrimaryAxis and
/// SecondaryAxis are its X and Y columns and LookAtPosition is its position
/// (read on a real 0.751 client, 23 Dec 2026: Brookhaven's ChinookRescue
/// AlignOrientation reads LookAtPosition equal to CFrame.Position; neither
/// member replicates, only CFrame does).
pub(crate) fn goal_axis(raw: &Json, key: &str) -> mlua::Result<Json> {
    match key {
        "LookAtPosition" => local_value(raw, "Position"),
        "PrimaryAxis" => local_value(raw, "Axis"),
        _ => local_value(raw, "SecondaryAxis"),
    }
}

// Preserve the requested direction, projecting the other axis onto its
// normal plane. The previous Z axis resolves parallel inputs deterministically.
pub(crate) fn with_goal_axis(raw: &Json, key: &str, value: &Json) -> mlua::Result<Json> {
    let mut frame = Frame::decode(raw)?;
    if key == "LookAtPosition" {
        frame.p = vector_json(value)?;
        return Ok(frame.json());
    }
    let axis = unit(vector_json(value)?)?;
    let primary = key == "PrimaryAxis";
    let keep = usize::from(primary);
    let other = [frame.r[keep], frame.r[keep + 3], frame.r[keep + 6]];
    let along = dot(axis, other);
    let mut projected = std::array::from_fn(|i| other[i] - along * axis[i]);
    if dot(projected, projected) < 1e-12 {
        let z = [frame.r[2], frame.r[5], frame.r[8]];
        projected = if primary { cross(z, axis) } else { cross(axis, z) };
    }
    let other = unit(projected)?;
    let (x, y) = if primary { (axis, other) } else { (other, axis) };
    let z = unit(cross(x, y))?;
    frame.r = [x[0], y[0], z[0], x[1], y[1], z[1], x[2], y[2], z[2]];
    Ok(frame.json())
}

fn prepare_local(raw: &Json, key: &str, value: &Json) -> mlua::Result<Json> {
    if key == "CFrame" {
        Frame::decode(value)?;
        return Ok(value.clone());
    }
    let v = vector_json(value)?;
    if key == "Position" {
        if !raw.get("$cframe").is_some_and(Json::is_object) {
            return Err(err("invalid attachment CFrame"));
        }
        let mut raw = raw.clone();
        raw["$cframe"]["position"] = json!(v);
        validate_frame(&raw)?;
        return Ok(raw);
    }
    if matches!(key, "Orientation" | "Rotation") {
        let mut frame = angles(v, key == "Orientation")?;
        frame.p = position(raw)?;
        return Ok(frame.json());
    }
    let frame = Frame::decode(raw)?;
    let mut x = [frame.r[0], frame.r[3], frame.r[6]];
    let mut y = [frame.r[1], frame.r[4], frame.r[7]];
    let z = [frame.r[2], frame.r[5], frame.r[8]];
    if key == "Axis" {
        x = unit(v)?;
    } else if key == "SecondaryAxis" {
        y = unit(v)?;
    } else {
        return Err(err("unsupported attachment local property"));
    }
    frame_from_axes(frame.p, x, y, (key == "Axis").then_some(z))
}

fn frame_from_axes(
    p: [f64; 3],
    x: [f64; 3],
    mut y: [f64; 3],
    fallback_z: Option<[f64; 3]>,
) -> mlua::Result<Json> {
    let along = dot(x, y);
    y = std::array::from_fn(|i| y[i] - along * x[i]);
    if dot(y, y) < 1e-20 {
        let z = fallback_z.ok_or_else(|| err("attachment axes must not be parallel"))?;
        y = cross(z, x);
    }
    y = unit(y)?;
    let z = unit(cross(x, y))?;
    let frame = Frame { p, r: [x[0], y[0], z[0], x[1], y[1], z[1], x[2], y[2], z[2]] };
    Frame::from_cf(&frame.value())?;
    Ok(frame.json())
}

// Two axes fully specify a basis. Applying them as
// individual edits would require an unrelated previous orientation.
fn received_axes(raw: &Json, axis: &Json, secondary: &Json) -> mlua::Result<Json> {
    frame_from_axes(position(raw)?, unit(vector_json(axis)?)?, unit(vector_json(secondary)?)?, None)
}
fn received_revision(node: &world::Node, key: &str) -> u64 {
    node.revisions
        .get(key)
        .copied()
        .or_else(|| {
            node.projected
                .as_ref()
                .and_then(|p| p.revision(key).ok().flatten())
                .and_then(|v| v.as_u64())
        })
        .unwrap_or(0)
}

fn received_property(node: &world::Node, key: &str) -> Option<Json> {
    if let Some(projected) = &node.projected {
        projected.property(key).ok().flatten()
    } else {
        node.properties.get(key).cloned()
    }
}

// Rotation math uses a complete frame, but its translation is irrelevant.
// Supply a temporary origin only during composition, never on a public read.
fn rotation_workspace(raw: &mut Json) -> mlua::Result<bool> {
    let fields = raw.get_mut("$cframe").and_then(Json::as_object_mut)
        .ok_or_else(|| err("invalid attachment CFrame"))?;
    if fields.contains_key("position") {
        return Ok(false);
    }
    fields.insert("position".into(), json!([0., 0., 0.]));
    Ok(true)
}

fn finish_components(mut raw: Json, missing_position: bool) -> mlua::Result<Json> {
    validate_frame(&raw)?;
    if missing_position {
        raw["$cframe"].as_object_mut().unwrap().remove("position");
    }
    Ok(raw)
}

// Only component receipts need a canonical pose. Axes are relative operations,
// so retaining just the latest value of each axis would lose earlier rotations.
fn received_frame(node: &world::Node) -> mlua::Result<Json> {
    if let Some(state) = node.properties.get(RECEIVED_POSE) {
        return Ok(state["frame"].clone());
    }
    compose_received(|key| received_property(node,key), |key| received_revision(node,key),
        node.received_creation_complete)
}

// Physics views use compact vectors and unwrapped frames. Normalize only
// split observations; keep ordinary full-frame reads on the direct path.
pub(crate) fn physics_attachment_frame(node: &rove_client_core::world::ReadOnlyNode,
    default_identity: bool) -> Option<crate::character_contacts::Frame> {
    use crate::character_contacts::parse_frame;
    let raw = node.property("CFrame");
    if !LOCAL[1..].iter().any(|key| node.has_property(key)) {
        return match raw {
            Some(value) => parse_frame(&value),
            None => default_identity.then_some(([0.;3],rove_client_core::physics::IDENTITY_ROTATION)),
        };
    }
    let original = match raw {
        Some(value) => {
            let cf = value.get("$cframe").unwrap_or(&value);
            let pos = cf.get("position")?;
            let pos = pos.get("$vector3").unwrap_or(pos);
            let mut frame = json!({"$cframe":{"position":pos}});
            if let Some(r) = crate::live_physics::parse_frame_rotation(cf) {
                frame["$cframe"]["rotation"] = json!(r);
            } else if ["rotation","rotation_id","packed_rotation"].iter().any(|k| cf.get(*k).is_some()) {
                return None;
            }
            Some(frame)
        }
        None if default_identity => Some(json!({"$cframe":{"position":[0,0,0],
            "rotation":rove_client_core::physics::IDENTITY_ROTATION}})),
        None => None,
    };
    let frame = compose_received(|key| {
        if key == "CFrame" { return original.clone(); }
        node.property(key).map(|v| if v.is_array() { json!({"$vector3":v}) } else { v })
    }, |key| {
        if key == "CFrame" && !node.has_property(key) { return 0; }
        node.metadata_u64("property_revisions",key).unwrap_or(0).saturating_add(1)
    }, default_identity).ok()?;
    parse_frame(&frame)
}

fn compose_received(property: impl Fn(&str) -> Option<Json>, revision: impl Fn(&str) -> u64,
    complete: bool) -> mlua::Result<Json> {
    let original = property("CFrame");
    let mut raw = original.clone().unwrap_or_else(|| json!({"$cframe":{}}));
    if raw.get("$cframe").and_then(|v| v.get("position")).is_none() {
        if let Some(v) = property("Position") {
            raw["$cframe"]["position"] = json!(vector_json(&v)?);
        } else if original.is_none() && complete {
            // A server leaves CFrame out when it is the default: at the parent's origin,
            // not rotated.
            raw = json!({"$cframe":{"position":[0.0,0.0,0.0],"rotation":[1.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,1.0]}});
        }
    }
    let missing_position = rotation_workspace(&mut raw)?;
    let base = revision("CFrame");
    let axis_revision = revision("Axis");
    let secondary_revision = revision("SecondaryAxis");
    let pair = if original.is_none() || axis_revision.min(secondary_revision) >= base
    {
        property("Axis").zip(property("SecondaryAxis"))
            .filter(|_| {
                (axis_revision == secondary_revision && (original.is_none() || axis_revision > base))
                    || Frame::decode(&raw).is_err()
            })
    } else {
        None
    };
    let mut components = LOCAL
        .iter()
        .enumerate()
        .skip(1)
        .filter_map(|(order, key)| {
            let sequence = if pair.is_some() && *key == "Axis" {
                axis_revision.max(secondary_revision)
            } else {
                revision(key)
            };
            (sequence > base || original.is_none() || (*key == "Axis" && pair.is_some()))
                .then_some((sequence, order, *key))
        })
        .collect::<Vec<_>>();
    components.sort_unstable();
    for (_, _, key) in components {
        if let (Some((x, y)), "Axis") = (&pair, key) {
            raw = received_axes(&raw, x, y)?;
        } else if key == "SecondaryAxis" && pair.is_some() {
            continue;
        } else if let Some(value) = property(key) {
            if matches!(key, "Axis" | "SecondaryAxis") && Frame::decode(&raw).is_err() {
                unit(vector_json(&value)?)?;
                continue;
            }
            raw = prepare_local(&raw, key, &value)?;
        }
    }
    finish_components(raw, missing_position)
}

fn attachment_components(node: &world::Node) -> mlua::Result<Json> {
    if let Some(raw) = node.local_overrides.get("CFrame") {
        validate_frame(raw)?;
        return Ok(raw.clone());
    }
    received_frame(node)
}

pub(crate) fn attachment_frame(node: &world::Node) -> mlua::Result<Json> {
    let raw = attachment_components(node)?;
    if raw["$cframe"].get("position").is_none() {
        return Err(err("attachment position is unavailable"));
    }
    Ok(raw)
}
pub(crate) fn clear_received_attachment_overrides(
    node: &mut world::Node,
    fields: &Map<String, Json>,
    sequence: u64,
) -> Result<(), String> {
    if !world::class_chain(&node.class_name)
        .iter()
        .any(|c| c == "Attachment")
    {
        return Ok(());
    }
    let touched = fields.keys().any(|key| LOCAL.contains(&key.as_str()));
    for (key, value) in fields {
        if key == "CFrame" {
            validate_frame(value).map_err(|e| e.to_string())?;
        } else if LOCAL.contains(&key.as_str()) {
            let v = vector_json(value).map_err(|e| e.to_string())?;
            if matches!(key.as_str(), "Axis" | "SecondaryAxis") {
                unit(v).map_err(|e| e.to_string())?;
            }
        } else if key == "Transform" && node.class_name == "Bone" {
            Frame::decode(value).map_err(|e| e.to_string())?;
        }
    }
    if touched {
        let pair = fields.get("Axis").zip(fields.get("SecondaryAxis"));
        if let Some(frame) = fields.get("CFrame") {
            // Validate a missing basis before committing this receipt. A
            // complete CFrame still takes precedence over same-revision aliases.
            if let Some((x, y)) = pair {
                if Frame::decode(frame).is_err() {
                    received_axes(frame, x, y).map_err(|e| e.to_string())?;
                }
            }
            node.properties.remove(RECEIVED_POSE);
        } else {
            let mut raw = received_frame(node).unwrap_or_else(|_| json!({"$cframe":{}}));
            let missing_position = !fields.contains_key("Position")
                && rotation_workspace(&mut raw).map_err(|e| e.to_string())?;
            for key in LOCAL.into_iter().skip(1) {
                if pair.is_some() && matches!(key, "Axis" | "SecondaryAxis") {
                    continue;
                }
                if let Some(value) = fields.get(key) {
                    if matches!(key, "Axis" | "SecondaryAxis") && Frame::decode(&raw).is_err() {
                        // Keep a lone axis in the ordinary received properties.
                        // Never combine it with an axis from an older CFrame.
                        let other = if key == "Axis" { "SecondaryAxis" } else { "Axis" };
                        if received_revision(node, other) >= received_revision(node, "CFrame") {
                            if let Some(previous) = received_property(node, other) {
                                let (x, y) = if key == "Axis" { (value, &previous) } else { (&previous, value) };
                                raw = received_axes(&raw, x, y).map_err(|e| e.to_string())?;
                            }
                        }
                        continue;
                    }
                    raw = prepare_local(&raw, key, value).map_err(|e| e.to_string())?;
                }
            }
            if let Some((x, y)) = pair {
                raw = received_axes(&raw, x, y).map_err(|e| e.to_string())?;
            }
            let raw = finish_components(raw, missing_position).map_err(|e| e.to_string())?;
            node.properties.insert(
                RECEIVED_POSE.into(),
                json!({"frame":raw,"revision":sequence}),
            );
        }
        for key in LOCAL {
            node.local_overrides.remove(key);
        }
    }
    Ok(())
}

/// Invalidate script aliases without rebuilding the received pose. Actor sync
/// adopts that pose from the already committed root world.
pub(crate) fn clear_received_attachment_alias(node: &mut world::Node, key: &str) {
    if LOCAL.contains(&key)
        && world::class_chain(&node.class_name).iter().any(|c| c == "Attachment")
    {
        for key in LOCAL {
            node.local_overrides.remove(key);
        }
    }
}

pub(crate) fn preserve_attachment_pose(node: &world::Node, properties: &mut Map<String, Json>) {
    if !world::class_chain(&node.class_name)
        .iter()
        .any(|c| c == "Attachment")
    {
        return;
    }
    let raw = attachment_components(node).unwrap_or_else(|_| json!({"$cframe":{}}));
    properties.remove(RECEIVED_POSE);
    for key in LOCAL {
        properties.remove(key);
    }
    properties.insert("CFrame".into(), raw.clone());
    if let Ok(fields) = local_fields(&raw) {
        properties.extend(fields);
    }
}

pub(crate) fn attachment_origin(ctx: &WorldRef, id: &str, key: &str) -> Option<String> {
    if !transform_property(ctx, id, key) {
        return None;
    }
    if value(ctx, id, key).is_err() {
        return Some("unavailable".into());
    }
    let mut tag = "class_default";
    let mut merge = |node_id: &str, property: &str| {
        let source = world::raw_property_origin(ctx, node_id, property).unwrap_or_default();
        if source == "local" {
            tag = "local";
        } else if tag != "local" && matches!(source.as_str(), "received" | "derived_received") {
            tag = "derived_received";
        }
    };
    if key == "Transform" {
        return world::raw_property_origin(ctx, id, key).ok();
    }
    for property in LOCAL {
        merge(id, property);
    }
    let animated = TRANSFORMED.contains(&key);
    if animated {
        merge(id, "Transform");
    }
    if WORLD.contains(&key) || key == "TransformedWorldCFrame" {
        let mut current = id.to_owned();
        let mut seen = HashSet::new();
        loop {
            if !seen.insert(current.clone()) {
                return Some("unavailable".into());
            }
            merge(&current, "Parent");
            let Some(parent) = ctx.borrow().nodes.parent(&current).flatten() else {
                break;
            };
            if world::is_a(ctx, &parent, "WorldRoot") {
                break;
            }
            if attachment(ctx, &parent) {
                for property in LOCAL {
                    merge(&parent, property);
                }
                if animated && world::is_a(ctx, &parent, "Bone") {
                    merge(&parent, "Transform");
                }
            } else if world::is_a(ctx, &parent, "PVInstance") || world::is_a(ctx, &parent, "Camera")
            {
                if model(ctx, &parent) {
                    merge(&parent, "WorldPivot");
                    for child in world::descendants(ctx, &parent) {
                        if world::is_a(ctx, &child, "BasePart") {
                            merge(&child, "CFrame");
                            merge(&child, "Size");
                            merge(&child, "PivotOffset");
                        }
                    }
                } else {
                    merge(&parent, "CFrame");
                }
                break;
            }
            current = parent;
        }
    }
    Some(tag.into())
}

fn parent_frame(ctx: &WorldRef, id: &str, animated: bool) -> mlua::Result<Frame> {
    ancestor_frame(ctx, id, animated, false, |node| frame(ctx, node, "Transform"))
}

fn rotation_property(key: &str) -> bool {
    matches!(key.strip_prefix("World").unwrap_or(key),
        "Axis" | "SecondaryAxis" | "Rotation" | "Orientation")
}

fn property_parent(ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<Frame> {
    ancestor_frame(ctx, id, false, rotation_property(key), |node| frame(ctx, node, "Transform"))
}

// IK runs before the animation batch is committed. Keep the same world
// boundaries and model pivots as TransformedWorldCFrame, substituting only
// this frame's bone transforms.
pub(crate) fn animated_frame(
    ctx: &WorldRef,
    id: &str,
    transform: impl Fn(&str) -> Option<CFrameValue>,
) -> Option<CFrameValue> {
    let mut local = frame(ctx, id, "CFrame").ok()?;
    if world::is_a(ctx, id, "Bone") {
        local = local.mul(Frame::from_cf(&transform(id)?).ok()?).ok()?;
    }
    let parent = ancestor_frame(ctx, id, true, false, |node| {
        Frame::from_cf(&transform(node).ok_or_else(|| err("missing bone transform"))?)
    }).ok()?;
    parent.mul(local).ok().map(Frame::value)
}

fn ancestor_frame(
    ctx: &WorldRef,
    id: &str,
    animated: bool,
    rotation_only: bool,
    transform: impl Fn(&str) -> mlua::Result<Frame>,
) -> mlua::Result<Frame> {
    let mut result = Frame::identity();
    let mut seen = HashSet::from([id.to_owned()]);
    let mut parent = ctx.borrow().nodes.parent(id).flatten();
    while let Some(id) = parent {
        if !seen.insert(id.clone()) || seen.len() > 100_000 {
            return Err(err(
                "attachment ancestry contains a cycle or exceeds its limit",
            ));
        }
        // An ancestor the game destroyed still holds its last frame.
        if !ctx.borrow().nodes.contains_key(&id) {
            return Err(err("attachment ancestor is unavailable"));
        }
        if world::is_a(ctx, &id, "WorldRoot") {
            return Ok(result);
        }
        if attachment(ctx, &id) {
            let mut local = if rotation_only {
                let mut raw = components(ctx, &id)?;
                rotation_workspace(&mut raw)?;
                Frame::decode(&raw)?
            } else {
                frame(ctx, &id, "CFrame")?
            };
            if animated && world::is_a(ctx, &id, "Bone") {
                local = local.mul(transform(&id)?)?;
            }
            result = local.mul(result)?;
        } else if world::is_a(ctx, &id, "PVInstance") || world::is_a(ctx, &id, "Camera") {
            let ancestor = if model(ctx, &id) {
                pivot(ctx, &id, None)?
            } else {
                frame(ctx, &id, "CFrame")?
            };
            return ancestor.mul(result);
        }
        parent = ctx.borrow().nodes.parent(&id).flatten();
    }
    Ok(result)
}
// Rotation reads and position edits can use a partial received pose. Keep
// the ordinary CFrame getter strict for callers that need the translation.
fn components(ctx: &WorldRef, id: &str) -> mlua::Result<Json> {
    world::get_property(ctx, id, "CFrame").or_else(|error| {
        if !attachment(ctx, id) {
            return Err(error);
        }
        ctx.borrow().nodes.with_node(id, attachment_components).ok_or(error)?
    })
}

pub(crate) fn animated_point(ctx: &WorldRef, id: &str) -> Option<[f64; 3]> {
    // A bone's own Transform can translate along its rotated axes. It
    // needs the full pose; only ordinary sockets can omit that rotation.
    if !ctx.borrow().nodes.is_live(id) || !attachment(ctx, id) || world::is_a(ctx, id, "Bone") {
        return None;
    }
    let raw = world::get_property(ctx, id, "CFrame").ok()?;
    transformed_position(parent_frame(ctx, id, true).ok()?, &raw).ok()
}

fn transformed_position(parent: Frame, raw: &Json) -> mlua::Result<[f64; 3]> {
    let p = rotated(parent, position(raw)?);
    Ok(std::array::from_fn(|i| parent.p[i] + p[i]))
}

// A point needs the parents' rotations but not the leaf's own rotation.
pub(crate) fn world_position(ctx: &WorldRef, id: &str) -> mlua::Result<[f64; 3]> {
    readable_attachment(ctx, id)?;
    let raw = world::get_property(ctx, id, "CFrame")?;
    transformed_position(parent_frame(ctx, id, false)?, &raw)
}

pub(super) fn value(ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<Json> {
    readable_attachment(ctx, id)?;
    if key == "Transform" && world::is_a(ctx, id, "Bone") {
        return world::get_property(ctx, id, key);
    }
    let raw = if rotation_property(key) {
        let mut raw = components(ctx, id)?;
        rotation_workspace(&mut raw)?;
        raw
    } else {
        world::get_property(ctx, id, "CFrame")?
    };
    if LOCAL.contains(&key) {
        return local_value(&raw, key);
    }
    if TRANSFORMED.contains(&key) {
        if !world::is_a(ctx, id, "Bone") {
            return Err(err("transformed pose requires a Bone"));
        }
        let mut pose = Frame::decode(&raw)?.mul(frame(ctx, id, "Transform")?)?;
        if key == "TransformedWorldCFrame" {
            pose = parent_frame(ctx, id, true)?.mul(pose)?;
        }
        return Ok(pose.json());
    }
    let parent = property_parent(ctx, id, key)?;
    if key == "WorldPosition" {
        return Ok(json!({"$vector3":transformed_position(parent, &raw)?}));
    }
    local_value(
        &parent.mul(Frame::decode(&raw)?)?.json(),
        key.strip_prefix("World")
            .ok_or_else(|| err("invalid attachment property"))?,
    )
}
fn fingerprint(ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<String> {
    readable_attachment(ctx, id)?;
    let parent = if WORLD.contains(&key) {
        Some(property_parent(ctx, id, key)?.json())
    } else {
        None
    };
    let (node_parent, node_class) = ctx
        .borrow()
        .nodes
        .with_node(id, |node| (node.parent.clone(), node.class_name.clone()))
        .ok_or_else(|| err("attachment unavailable"))?;
    let raw = components(ctx, id).ok();
    let input = json!({"frame":raw,"parent_frame":parent,"parent":node_parent,"class":node_class,
        "sequence":ctx.borrow().sequence,"transform":if node_class=="Bone"{world::get_property(ctx,id,"Transform").ok()}else{None}});
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&input).map_err(mlua::Error::external)?)
    ))
}
fn set_json(lua: &Lua, ctx: &WorldRef, id: &str, key: &str, input: &Json) -> mlua::Result<()> {
    let generator = generator(ctx, id);
    if generator && GENERATOR_FRAMES.contains(&key) {
        live(ctx, id)?;
    } else {
        require_attachment(ctx, id)?;
    }
    if key == "WorldRotation" || TRANSFORMED.contains(&key) {
        return Err(err("attachment property is read-only"));
    }
    let fields = if key == "Transform" && world::is_a(ctx, id, "Bone") {
        Frame::decode(input)?;
        Map::from_iter([("Transform".into(), input.clone())])
    } else {
        let raw = components(ctx, id).unwrap_or_else(|_| {
            ctx.borrow()
                .nodes
                .with_node(id, |n| world::node_property(n, "CFrame"))
                .flatten()
                .unwrap_or_else(|| json!({"$cframe":{}}))
        });
        let next = if let Some(key) = key.strip_prefix("World") {
            let parent = property_parent(ctx, id, key)?;
            let inv = parent.inv();
            match key {
                "CFrame" => inv.mul(Frame::decode(input)?)?.json(),
                "Position" => {
                    let p = vector_json(input)?;
                    let p = rotated(inv, std::array::from_fn(|i| p[i] - parent.p[i]));
                    prepare_local(&raw, "Position", &json!({"$vector3":p}))?
                }
                "Axis" | "SecondaryAxis" => prepare_local(
                    &raw,
                    key,
                    &json!({"$vector3":rotated(inv,vector_json(input)?)}),
                )?,
                "Orientation" => {
                    // Only change the basis. Round-tripping a small offset
                    // through world coordinates loses precision far from zero.
                    let basis = Frame { p: [0.; 3], ..inv };
                    let mut local = basis.mul(angles(vector_json(input)?, true)?)?;
                    local.p = position(&raw)?;
                    local.json()
                }
                _ => return Err(err("unsupported attachment world setter")),
            }
        } else {
            prepare_local(&raw, key, input)?
        };
        if generator {
            Map::from_iter([("CFrame".into(), next)])
        } else {
            // A translation can be authored even if the received compact
            // rotation is undecodable. Preserve that uncertainty as a
            // position-only frame, not an invalid selector or an identity.
            let next = if matches!(key, "Position" | "WorldPosition")
                && next["$cframe"].get("rotation_id").is_some()
                && Frame::decode(&next).is_err()
            {
                json!({"$cframe":{"position":position(&next)?}})
            } else {
                next
            };
            local_fields(&next)?
        }
    };
    let command = if world::uses_actor_namespace(ctx) {
        // Actor and root allocate revisions independently. Keep the fence
        // outside the pose fingerprint so earlier accepted edits can remap it.
        let w = ctx.borrow();
        let base = w.nodes.local_revision(id).ok_or_else(|| err("attachment unavailable"))?;
        let result = fields.keys().fold(w.local_revision_stamp(), |rev, _| rev.wrapping_add(1).max(1));
        Some(
            json!({"kind":"attachment_pose","id":id,"property":key,"value":input,
                "_base_local_revision":base,"_result_local_revision":result,
                "fingerprint":fingerprint(ctx,id,key)?}),
        )
    } else {
        None
    };
    let changes = world::apply_pose_command(
        ctx,
        [world::PoseWrite {
            id: id.into(),
            fields,
        }],
        false,
        command,
    )?;
    world::pose_events(lua, ctx, changes)
}
fn setter(lua: &Lua, ctx: &WorldRef, id: &str, key: &str, input: Value) -> mlua::Result<bool> {
    if !transform_property(ctx, id, key) {
        return Ok(false);
    }
    if matches!(key, "CFrame" | "WorldCFrame" | "Transform") {
        Frame::from_cf(&cframe_arg(&input)?)?;
    } else if !matches!(input, Value::Vector(_)) && !TRANSFORMED.contains(&key) {
        return Err(err("attachment property expects a Vector3"));
    }
    let input = values::to_json(lua, &input)?;
    set_json(lua, ctx, id, key, &input)?;
    Ok(true)
}
pub(crate) fn replay_attachment_pose(
    lua: &Lua,
    root: &WorldRef,
    actor: &WorldRef,
    row: &Json,
) -> mlua::Result<bool> {
    let id = row["id"]
        .as_str()
        .ok_or_else(|| err("attachment command needs an ID"))?;
    let key = row["property"]
        .as_str()
        .filter(|key| LOCAL.contains(key) || WORLD.contains(key) || *key == "Transform")
        .ok_or_else(|| err("invalid attachment command property"))?;
    let input = row
        .get("value")
        .ok_or_else(|| err("attachment command needs a value"))?;
    let base = row["_base_local_revision"].as_u64()
        .ok_or_else(|| err("attachment command needs a revision"))?;
    let matched = root.borrow().nodes.local_revision(id) == Some(base) && row["fingerprint"]
        .as_str()
        .is_some_and(|expected| fingerprint(root, id, key).is_ok_and(|actual| actual == expected));
    if !matched {
        if let Some(node) = root.borrow().nodes.get(id).cloned() {
            actor.borrow_mut().nodes.insert(id.into(), node);
        }
        return Ok(false);
    }
    set_json(lua, root, id, key, input)?;
    Ok(true)
}
// Built only for VMs that ask for GetConstraints. Keep shared IDs in
// receipt order, not Lua handles, so removed instances can be collected.
#[derive(Default)]
struct ConstraintIndex {
    cursor: Option<world::SyncCursor>,
    headers: Option<world::HeaderMark>,
    order_epoch: u64,
    scanned: usize,
    slots: std::collections::HashMap<SharedId, usize>,
    candidates: Vec<(SharedId, [Option<SharedId>; 2])>,
    by_socket: std::collections::HashMap<SharedId, Vec<usize>>,
    // Only the known partner of an unavailable endpoint can safely query it.
    partial: std::collections::HashMap<usize, Option<SharedId>>,
    #[cfg(test)]
    inspected: usize,
    #[cfg(test)]
    refreshed: usize,
}

type SharedId = std::sync::Arc<str>;

impl ConstraintIndex {
    fn append_candidates(&mut self, w: &world::World, start: usize) {
        for candidate in w.header_order_shared_from(start) {
            #[cfg(test)]
            { self.inspected += 1; }
            if w.nodes.class_name(candidate).is_some_and(|c| world::class_is_a_pub(c, "Constraint")) {
                self.slots.insert(candidate.clone(), self.candidates.len());
                self.candidates.push((candidate.clone(), [None, None]));
            }
        }
    }

    fn refresh(&mut self, w: &world::World, slot: usize) {
        #[cfg(test)]
        { self.refreshed += 1; }
        let (candidate, old) = &mut self.candidates[slot];
        let mut endpoints = [None, None];
        let mut missing = false;
        if w.nodes.is_live(candidate) {
            for (i, key) in ["Attachment0", "Attachment1"].into_iter().enumerate() {
                match world::get_property_from_world(w, candidate, key) {
                    Ok(v) => if let Some(target) = v.get("$ref").and_then(Json::as_str) {
                        endpoints[i] = Some(old[i].as_ref().filter(|s| s.as_ref() == target)
                            .cloned().unwrap_or_else(|| SharedId::from(target)));
                    },
                    Err(_) => missing = true,
                }
            }
        }
        if missing {
            self.partial.insert(slot, endpoints.iter().flatten().next().cloned());
        } else {
            self.partial.remove(&slot);
        }
        if endpoints[0] == endpoints[1] {
            endpoints[1] = None;
        }
        if *old == endpoints {
            return;
        }
        for target in old.iter().flatten() {
            if let Some(ids) = self.by_socket.get_mut(target) {
                if let Ok(i) = ids.binary_search(&slot) {
                    ids.remove(i);
                }
                if ids.is_empty() {
                    self.by_socket.remove(target);
                }
            }
        }
        for target in endpoints.iter().flatten() {
            let ids = self.by_socket.entry(target.clone()).or_default();
            if let Err(i) = ids.binary_search(&slot) {
                ids.insert(i, slot);
            }
        }
        *old = endpoints;
    }

    fn lookup(&mut self, w: &world::World, id: &str) -> mlua::Result<Vec<SharedId>> {
        let is_constraint = |node: &str| w.nodes.class_name(node)
            .is_some_and(|class| world::class_is_a_pub(class, "Constraint"));
        let mut changed = Vec::new();
        let valid = self.order_epoch == w.order_epoch && self.scanned <= w.order_len()
            && self.cursor.is_some_and(|cursor| w.nodes.general_changes_since(cursor, |node| {
                if let Some(&slot) = self.slots.get(node) {
                    changed.push(slot);
                }
            }));
        // Only an order change, a lost log or a change in class membership
        // invalidates existing slot numbers. Resolve newly appended IDs first.
        let start = self.candidates.len();
        if valid {
            self.append_candidates(w, self.scanned);
        }
        let rebuild = !valid || self.headers.and_then(|mark| {
            w.nodes.header_changes_since(mark, |node| is_constraint(node) != self.slots.contains_key(node))
        }) != Some(false);
        if rebuild {
            self.candidates = Vec::new();
            self.slots = Default::default();
            self.by_socket = Default::default();
            self.partial = Default::default();
            self.append_candidates(w, 0);
        } else {
            changed.sort_unstable();
            changed.dedup();
            for slot in changed {
                self.refresh(w, slot);
            }
        }
        for slot in (if rebuild { 0 } else { start })..self.candidates.len() {
            self.refresh(w, slot);
        }
        self.cursor = Some(w.nodes.sync_cursor());
        self.headers = Some(w.nodes.header_mark());
        self.order_epoch = w.order_epoch;
        self.scanned = w.order_len();
        if self.partial.values().any(|known| known.as_deref() != Some(id)) {
            return Err(err("constraint attachment references are unavailable in snapshot"));
        }
        Ok(self.by_socket.get(id).into_iter().flatten()
            .map(|&slot| self.candidates[slot].0.clone()).collect())
    }
}

fn constraints(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    require_attachment(ctx, id)?;
    if !args.is_empty() {
        return Err(err("GetConstraints expects no arguments"));
    }
    if lua.app_data_ref::<ConstraintIndex>().is_none() {
        lua.set_app_data(ConstraintIndex::default());
    }
    let ids = lua.app_data_mut::<ConstraintIndex>().unwrap().lookup(&ctx.borrow(), id)?;
    let result = lua.create_table_with_capacity(ids.len(), 0)?;
    for (index, candidate) in ids.iter().enumerate() {
        result.raw_set(index + 1, world::instance(lua, ctx, candidate)?)?;
    }
    Ok(MultiValue::from_vec(vec![Value::Table(result)]))
}

#[test]
fn constraint_index_reuses_order_and_preserves_partial_refs() {
    let mut nodes = vec![
        json!({"id":"a","name":"A","class_name":"Attachment","properties":{}}),
        json!({"id":"j","name":"J","class_name":"RopeConstraint","properties":{"Attachment0":{"$ref":"a"}}}),
        json!({"id":"f","name":"Force","class_name":"VectorForce","properties":{"Attachment0":{"$ref":"a"},"Attachment1":null}}),
    ];
    for i in 0..1000 {
        nodes.push(json!({"id":format!("f{i}"),"name":"F","class_name":"Folder","properties":{}}));
    }
    let snapshot = json!({"version":1,"sequence":1,"services":{},"nodes":nodes});
    let mut w = world::World::from_snapshot(&snapshot, None).unwrap();
    let mut index = ConstraintIndex::default();
    for i in 0..100 {
        let fields = &mut w.nodes.data_mut("f").unwrap().local_overrides;
        fields.insert("Force".into(), json!({"$vector3":[i,0,0]}));
        let target = if i % 10 < 5 { "a" } else { "other" };
        fields.insert("Attachment0".into(), json!({"$ref":target}));
        let ids = index.lookup(&w, "a").unwrap();
        assert_eq!(ids[0].as_ref(), "j");
        assert_eq!(ids.len(), if target == "a" { 2 } else { 1 });
        assert!(index.lookup(&w, "other").is_err());
    }
    assert_eq!(index.inspected, w.order_len());
    assert_eq!(index.refreshed, 101);
    w.nodes.data_mut("j").unwrap().local_overrides
        .insert("Attachment1".into(), json!({"$ref":"other"}));
    let ids = index.lookup(&w, "other").unwrap();
    assert_eq!(ids.iter().map(|id| id.as_ref()).collect::<Vec<_>>(), ["j", "f"]);
    assert_eq!(index.refreshed, 102);
    assert_eq!(index.inspected, w.order_len());
}
pub(super) fn install(ctx: &WorldRef) {
    for key in GENERATOR_FRAMES {
        world::register_class_keyed_getter(ctx, "NavigationGenerator", key, |lua, ctx, id, key| {
            Ok(Some(world::value_from_json(lua, ctx, &value(ctx, id, key)?)?))
        });
    }
    for key in LOCAL.into_iter().chain(WORLD).chain(TRANSFORMED) {
        world::register_class_keyed_getter(ctx, "Attachment", key, |lua, ctx, id, key| {
            if !attachment(ctx, id) || TRANSFORMED.contains(&key) && !world::is_a(ctx, id, "Bone") {
                return Ok(None);
            }
            Ok(Some(world::value_from_json(
                lua,
                ctx,
                &value(ctx, id, key)?,
            )?))
        });
        world::register_keyed_setter(ctx, key, setter);
    }
    world::register_keyed_setter(ctx, "Transform", setter);
    world::register_method(ctx, "Attachment", "GetConstraints", constraints);
    world::register_method(ctx, "Attachment", "GetAxis", |lua, ctx, id, args| {
        axis_method(lua, ctx, id, args, "Axis", false)
    });
    world::register_method(
        ctx,
        "Attachment",
        "GetSecondaryAxis",
        |lua, ctx, id, args| axis_method(lua, ctx, id, args, "SecondaryAxis", false),
    );
    world::register_method(ctx, "Attachment", "SetAxis", |lua, ctx, id, args| {
        axis_method(lua, ctx, id, args, "Axis", true)
    });
    world::register_method(
        ctx,
        "Attachment",
        "SetSecondaryAxis",
        |lua, ctx, id, args| axis_method(lua, ctx, id, args, "SecondaryAxis", true),
    );
}
fn axis_method(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
    key: &str,
    set: bool,
) -> mlua::Result<MultiValue> {
    require_attachment(ctx, id)?;
    if set {
        if args.len() != 1 {
            return Err(err("axis setter expects one Vector3"));
        }
        setter(lua, ctx, id, key, args.front().unwrap().clone())?;
        Ok(MultiValue::new())
    } else {
        if !args.is_empty() {
            return Err(err("axis getter expects no arguments"));
        }
        Ok(MultiValue::from_vec(vec![world::value_from_json(
            lua,
            ctx,
            &value(ctx, id, key)?,
        )?]))
    }
}
