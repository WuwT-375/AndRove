//! Build the character-local, rooted tree described by matching RigAttachments.
//! Newly attached limbs are posed in one batch, before observers see new joints.
use super::{
    cframe_from_json_lenient, compose, encode_frame, err, inverse, part_fields,
    read_cframe_or_identity, world, CFrameValue, Json, Lua, MultiValue, WorldRef,
};
use mlua::Result;
use serde_json::{json, Map};
use std::collections::{HashMap, VecDeque};
#[path = "humanoid_rig_scale.rs"]
mod scale;
#[path = "humanoid_accessories.rs"]
mod accessories;
pub(super) use accessories::attach_accessory;

fn enum_code(ctx: &WorldRef, id: &str, name: &str) -> Option<i64> {
    let raw = world::get_property(ctx, id, name).ok()?;
    raw.as_i64()
        .or_else(|| raw.get("$enum")?.get("value")?.as_i64())
}

fn child(ctx: &WorldRef, id: &str, name: &str) -> Option<String> {
    ctx.borrow().first_child_named(id, name)
}

struct Socket {
    name: String,
    id: String,
    frame: CFrameValue,
    // A nested socket moves with its top-level attachment during scaling.
    mount: Option<String>,
}
struct Part {
    id: String,
    name: String,
    sockets: Vec<Socket>,
}

fn collect(ctx: &WorldRef, model: &str, swap: Option<&Swap>, animated: bool) -> Result<Vec<Part>> {
    let w = ctx.borrow();
    // Match the joint solver: an AnimationConstraint uses the live bone
    // frame, whereas a Motor6D stores the unanimated bind frame in C0/C1.
    let local_frame = |id: &str| -> Result<CFrameValue> {
        let frame = cframe_from_json_lenient(&world::get_property(ctx, id, "CFrame")?)?;
        if animated && w.nodes.class_name(id) == Some("Bone") {
            Ok(compose(&frame, &read_cframe_or_identity(ctx, id, "Transform")))
        } else {
            Ok(frame)
        }
    };
    let mut parts = Vec::new();
    let mut count = 0usize;
    let mut ids = accessories::body_nodes(&w, model);
    if let Some(s) = swap {
        // Plan against the prospective tree before changing either parent.
        let mut skip = world::world_descendants(&w, &s.old)
            .into_iter()
            .collect::<std::collections::HashSet<_>>();
        let nested = accessories::body_nodes(&w, &s.new);
        skip.insert(s.new.clone());
        skip.extend(nested.iter().cloned());
        ids.retain(|id| !skip.contains(id));
        let old = ids
            .iter_mut()
            .find(|id| **id == s.old)
            .ok_or_else(|| err("missing character part"))?;
        *old = s.new.clone();
        ids.extend(nested);
    }
    for id in ids {
        if !w
            .nodes
            .class_name(&id)
            .is_some_and(|c| world::class_is_a_pub(c, "BasePart"))
        {
            continue;
        }
        if parts.len() >= 4096 {
            return Err(err("character exceeds 4096 parts"));
        }
        let mut sockets = Vec::new();
        let mut direct = HashMap::new();
        let mut branches = Vec::new();
        for att in w.live_children(&id) {
            let Some(class) = w.nodes.class_name(&att) else {
                continue;
            };
            if !world::class_is_a_pub(class, "Attachment") {
                continue;
            }
            if w.live_children(&att).iter().any(|id|
                matches!(w.nodes.class_name(id), Some("Attachment" | "Bone")))
            {
                branches.push(att.clone());
            }
            let Some(name) = w.nodes.header_name(&att) else {
                continue;
            };
            if !name.ends_with("RigAttachment") || direct.contains_key(name.as_ref()) {
                continue;
            }
            let frame = local_frame(&att)?;
            direct.insert(name.to_string(), sockets.len());
            sockets.push(Socket {
                name: name.into_owned(),
                id: att,
                frame,
                mount: None,
            });
        }
        // Either end of a link can sit beneath bones or other attachments.
        // Use its transform relative to the part, not just the last local offset.
        for mount in branches {
            let mut nested = vec![(mount.clone(), None::<CFrameValue>)];
            while let Some((node, offset)) = nested.pop() {
                count += 1;
                if count > 65_536 {
                    return Err(err("character exceeds rig attachment limit"));
                }
                let local = local_frame(&node)?;
                let frame = offset
                    .as_ref()
                    .map_or_else(|| local.clone(), |p| compose(p, &local));
                if offset.is_some() {
                    if let Some(name) = w
                        .nodes
                        .header_name(&node)
                        .filter(|n| n.ends_with("RigAttachment"))
                    {
                        let socket = Socket {
                            name: name.to_string(),
                            id: node.clone(),
                            frame: frame.clone(),
                            mount: Some(mount.clone()),
                        };
                        if let Some(&i) = direct.get(name.as_ref()) {
                            sockets[i] = socket;
                        } else {
                            direct.insert(name.into_owned(), sockets.len());
                            sockets.push(socket);
                        }
                    }
                }
                for att in w.live_children(&node) {
                    if w.nodes
                        .class_name(&att)
                        .is_some_and(|c| world::class_is_a_pub(c, "Attachment"))
                    {
                        nested.push((att, Some(frame.clone())));
                    }
                }
            }
        }
        count += sockets.len();
        if count > 65_536 {
            return Err(err("character exceeds rig attachment limit"));
        }
        let name = w.nodes.header_name(&id).unwrap_or_default().into_owned();
        parts.push(Part { id, name, sockets });
    }
    Ok(parts)
}

fn paint(ctx: &WorldRef, model: &str, parts: &[Part], swap: Option<&Swap>) -> Vec<(String, Json)> {
    let w = ctx.borrow();
    let Some(colors) = w
        .live_children(model)
        .into_iter()
        .find(|id| w.nodes.class_name(id) == Some("BodyColors"))
    else {
        return vec![];
    };
    parts
        .iter()
        .filter_map(|p| {
            if w.nodes.live_parent(&p.id).as_deref() != Some(model)
                && !swap.is_some_and(|s| s.new == p.id)
            {
                return None;
            }
            let property = match p.name.as_str() {
                "Head" => "HeadColor3",
                "UpperTorso" | "LowerTorso" | "Torso" => "TorsoColor3",
                "Left Arm" | "LeftUpperArm" | "LeftLowerArm" | "LeftHand" => "LeftArmColor3",
                "Right Arm" | "RightUpperArm" | "RightLowerArm" | "RightHand" => "RightArmColor3",
                "Left Leg" | "LeftUpperLeg" | "LeftLowerLeg" | "LeftFoot" => "LeftLegColor3",
                "Right Leg" | "RightUpperLeg" | "RightLowerLeg" | "RightFoot" => "RightLegColor3",
                _ => return None,
            };
            Some((
                p.id.clone(),
                world::get_property(ctx, &colors, property).ok()?,
            ))
        })
        .collect()
}

struct Link {
    parent: usize,
    output: usize,
    child: usize,
    input: usize,
}

fn tree(ctx: &WorldRef, parts: &[Part], root: usize) -> Vec<Link> {
    // Index incoming sockets once. Each candidate is consumed at most once,
    // including when a malformed model repeats a socket on many different parts.
    let mut inputs = HashMap::<&str, VecDeque<(usize, usize)>>::new();
    for (i, part) in parts.iter().enumerate() {
        for (j, socket) in part.sockets.iter().enumerate() {
            // Collection already resolved duplicate names on this part.
            // Nested sockets carry a part-relative frame just like direct ones.
            inputs.entry(&socket.name).or_default().push_back((i, j));
        }
    }
    let mut visited = vec![false; parts.len()];
    visited[root] = true;
    let mut stack = vec![(root, 0usize)];
    let mut links = Vec::new();
    while let Some((parent, output)) = stack.pop() {
        let Some(a) = parts[parent].sockets.get(output) else {
            continue;
        };
        stack.push((parent, output + 1));
        let Some(name) = a.name.strip_suffix("RigAttachment") else {
            continue;
        };
        if name.is_empty() || child(ctx, &parts[parent].id, name).is_some() {
            continue;
        }
        let Some(choices) = inputs.get_mut(a.name.as_str()) else {
            continue;
        };
        while let Some((target, input)) = choices.pop_front() {
            if visited[target] {
                continue;
            }
            visited[target] = true;
            links.push(Link {
                parent,
                output,
                child: target,
                input,
            });
            stack.push((target, 0));
            break;
        }
    }
    links
}

const GENERATED_JOINT: &str = "__RigBuilderJoint";

struct Joint {
    replaced: Option<String>,
    name: String,
    parent: String,
    class: &'static str,
    fields: Map<String, Json>,
}
fn put(lua: &Lua, ctx: &WorldRef, id: &str, key: &str, value: Json) -> Result<()> {
    if world::get_property(ctx, id, key).ok().as_ref() != Some(&value) {
        world::set_property(lua, ctx, id, key, value)?;
    }
    Ok(())
}
fn named_child_of_class(ctx: &WorldRef, parent: &str, name: &str, class: &str) -> Option<String> {
    let w = ctx.borrow();
    let matches = |id: &String| {
        w.nodes.is_live(id)
            && w.nodes.name_matches(id, name)
            && w.nodes
                .class_name(id)
                .is_some_and(|c| world::class_is_a_pub(c, class))
    };
    let first = w.first_child_named(parent, name)?;
    if matches(&first) {
        return Some(first);
    }
    w.live_children(parent).into_iter().find(matches)
}
impl Joint {
    fn publish(self, lua: &Lua, ctx: &WorldRef) -> Result<()> {
        if let Some(old) = named_child_of_class(ctx, &self.parent, &self.name, self.class) {
            for (key, value) in self.fields {
                if key != "IsKinematic" {
                    put(lua, ctx, &old, &key, value)?;
                }
            }
        } else {
            let mut fields = self.fields;
            if matches!(self.class, "AnimationConstraint" | "Motor6D") {
                fields.insert(GENERATED_JOINT.into(), Json::Bool(true));
            }
            world::create_initialized_instance(
                lua,
                ctx,
                self.class,
                Some(&self.parent),
                Some((&self.name, fields)),
                None,
            )?;
        }
        if let Some(id) = self.replaced {
            world::destroy_instance(lua, ctx, &id)?;
        }
        Ok(())
    }
}

struct Swap {
    old: String,
    new: String,
    primary: bool,
}

pub(super) fn replace(
    lua: &Lua,
    ctx: &WorldRef,
    humanoid: &str,
    args: MultiValue,
) -> Result<MultiValue> {
    let slot = crate::rust_host::enums::cast_enum_arg(lua, "BodyPartR15", args.front(), 1)?;
    let arg = args
        .get(1)
        .filter(|v| world::instance_belongs_to(v, ctx))
        .ok_or_else(|| err("ReplaceBodyPartR15 expects a BasePart"))?;
    let new = world::instance_id(arg)
        .filter(|id| world::is_a(ctx, id, "BasePart"))
        .ok_or_else(|| err("ReplaceBodyPartR15 expects a BasePart"))?;
    let answer = |ok| Ok(MultiValue::from_vec(vec![mlua::Value::Boolean(ok)]));
    let Some(&name) = world::R15_PARTS.get(slot as usize) else {
        return answer(false);
    };
    let Some(model) = ctx
        .borrow()
        .nodes
        .live_parent(humanoid)
        .filter(|p| world::is_a(ctx, p, "Model"))
    else {
        return answer(false);
    };
    if enum_code(ctx, humanoid, "RigType") != Some(1)
        || !ctx.borrow().nodes.is_live(&new)
        || !ctx.borrow().nodes.name_matches(&new, name)
        || ctx.borrow().nodes.parent_locked(&new)
        || world::is_inside(ctx, &model, &new)
    {
        return answer(false);
    }
    let Some(old) = named_child_of_class(ctx, &model, name, "BasePart") else {
        return answer(false);
    };
    if old == new {
        return answer(true);
    }
    if ctx.borrow().nodes.parent_locked(&old)
        || world::is_inside(ctx, &new, &old)
        || world::is_inside(ctx, &old, &new)
    {
        return answer(false);
    }
    let primary = world::get_property(ctx, &model, "PrimaryPart")
        .ok()
        .and_then(|v| world::ref_id(&v))
        .as_ref()
        == Some(&old);
    let swap = Swap { old, new, primary };
    crate::rust_host::humanoid_health::rebuilding(lua, humanoid, || {
        crate::rust_host::geometry::SplitMotion::during_rig_edit(lua, ctx, humanoid, || {
            rebuild(lua, ctx, humanoid, &model, Some(&swap), None, false)
        })
    })?;
    answer(true)
}

pub(super) fn build(
    lua: &Lua,
    ctx: &WorldRef,
    humanoid: &str,
    _: MultiValue,
) -> Result<MultiValue> {
    let model = ctx
        .borrow()
        .nodes
        .live_parent(humanoid)
        .filter(|p| world::is_a(ctx, p, "Model"))
        .ok_or_else(|| err("Humanoid has no character model"))?;
    crate::rust_host::humanoid_health::rebuilding(lua, humanoid, || {
        crate::rust_host::geometry::SplitMotion::during_rig_edit(lua, ctx, humanoid, || {
            rebuild(lua, ctx, humanoid, &model, None, None, false)
        })
    })?;
    Ok(MultiValue::new())
}

pub(in crate::rust_host) fn rebuild_appearance(
    lua: &Lua,
    ctx: &WorldRef,
    humanoid: &str,
    poses: mlua::Table,
) -> Result<()> {
    let model = ctx.borrow().nodes.live_parent(humanoid)
        .ok_or_else(|| err("Humanoid has no character model"))?;
    let mut offsets = HashMap::new();
    for pair in poses.pairs::<mlua::Value, mlua::Table>() {
        let (part, row) = pair?;
        let id = world::instance_id_in(&part, ctx).ok_or_else(|| err("invalid replacement"))?;
        offsets.insert(id, (row.raw_get::<String>(1)?, super::cframe_arg(&row.raw_get(2)?)?));
    }
    rebuild(lua, ctx, humanoid, &model, None, Some(&offsets), false)
}

pub(in crate::rust_host) fn scale_changed(
    lua: &Lua, ctx: &WorldRef, id: &str, key: &str,
) -> Result<()> {
    let h = if key == "Value" {
        let w = ctx.borrow();
        let Some(name) = w.nodes.header_name(id) else { return Ok(()) };
        if !matches!(name.as_ref(), "BodyWidthScale" | "BodyHeightScale" | "BodyDepthScale"
            | "HeadScale" | "BodyTypeScale" | "BodyProportionScale") {
            return Ok(());
        }
        let Some(parent) = w.nodes.live_parent(id) else { return Ok(()) };
        if w.nodes.class_name(&parent) != Some("Humanoid")
            || w.first_child_named(&parent, &name).as_deref() != Some(id) {
            return Ok(());
        }
        parent
    } else {
        id.to_owned()
    };
    use crate::rust_host::{geometry::SplitMotion, humanoid_health};
    // Applying a description sets several scales before its own single build.
    if humanoid_health::is_rebuilding(lua, &h)
        || enum_code(ctx, &h, "RigType") != Some(1)
        || world::get_property(ctx, &h, "AutomaticScalingEnabled").ok() == Some(Json::Bool(false))
    {
        return Ok(());
    }
    let Some(model) = ctx.borrow().nodes.live_parent(&h) else { return Ok(()) };
    let Some(root) = world::get_property(ctx, &h, "RootPart").ok().and_then(|v| world::ref_id(&v))
        else { return Ok(()) };
    // Wait for a built rig and a complete set of usable scale values.
    if child(ctx, &root, "OriginalSize").is_none() || !scale::ready(ctx, &h) {
        return Ok(());
    }
    humanoid_health::rebuilding(lua, &h, || {
        SplitMotion::during_rig_edit(lua, ctx, &h, || {
            rebuild(lua, ctx, &h, &model, None, None, true)
        })
    })
}

fn rebuild(
    lua: &Lua,
    ctx: &WorldRef,
    humanoid: &str,
    model: &str,
    swap: Option<&Swap>,
    offsets: Option<&HashMap<String, (String, CFrameValue)>>,
    scale_only: bool,
) -> Result<()> {
    let root = world::ref_id(&world::get_property(ctx, humanoid, "RootPart")?)
        .or_else(|| swap.map(|s| s.old.clone()))
        .ok_or_else(|| err("Humanoid has no HumanoidRootPart"))?;
    let root = swap
        .filter(|s| s.old == root)
        .map_or(root.as_str(), |s| s.new.as_str());
    let r15 = enum_code(ctx, humanoid, "RigType") == Some(1);
    let upgraded = r15 && {
        // A received StarterPlayer can precede GetService or replace a local stub.
        let w = ctx.borrow();
        let received = world::replicated_service_id(&w, "StarterPlayer");
        received.as_deref()
            .or_else(|| w.services.get("StarterPlayer").map(String::as_str))
            .filter(|id| w.nodes.is_live(id))
            .and_then(|id| enum_code(ctx, id, "AvatarJointUpgrade")) != Some(1)
    };
    let mut parts = collect(ctx, model, swap, upgraded)?;
    let root = parts
        .iter()
        .position(|p| p.id == root)
        .ok_or_else(|| err("Humanoid root is outside its character"))?;
    let mut links = tree(ctx, &parts, root);
    if scale_only {
        let mut connected = vec![false; parts.len()];
        connected[root] = true;
        let class = if upgraded { "AnimationConstraint" } else { "Motor6D" };
        links.retain(|link| {
            let from = &parts[link.parent];
            let to = &parts[link.child];
            let name = from.sockets[link.output].name.strip_suffix("RigAttachment").unwrap();
            let active = connected[link.parent] && named_child_of_class(ctx, &to.id, name, class)
                .and_then(|id| crate::rust_host::joint_graph::pending_endpoints(&ctx.borrow(), &id, "", &Json::Null))
                .is_some_and(|[p,c]| p == from.id && c == to.id);
            connected[link.child] = active;
            active
        });
    }
    let colors = if scale_only { Vec::new() } else { paint(ctx, model, &parts, swap) };
    let mut targets = vec![None; parts.len()];
    targets[root] = Some(read_cframe_or_identity(ctx, &parts[root].id, "CFrame"));
    let mut joints = Vec::with_capacity(links.len());
    let mut writes = Vec::with_capacity(links.len());
    let detached = swap
        .and_then(|s| parts.iter().position(|p| p.id == s.new))
        .filter(|i| *i != root && !links.iter().any(|l| l.child == *i));
    if let Some(s) = swap.filter(|s| parts[root].id == s.new || detached.is_some()) {
        let pose = read_cframe_or_identity(ctx, &s.old, "CFrame");
        writes.push(world::PoseWrite {
            id: s.new.clone(),
            fields: part_fields(&pose)
                .into_iter()
                .map(|(k, v)| (k.into(), v))
                .collect(),
        });
        targets[detached.unwrap_or(root)] = Some(pose);
    }
    let scale = if r15 {
        let members = std::iter::once(root)
            .chain(links.iter().map(|l| l.child))
            .chain(detached);
        scale::Plan::prepare(ctx, humanoid, &mut parts, members, &mut writes)?
    } else {
        scale::Plan::default()
    };
    for link in links {
        let from = &parts[link.parent];
        let to = &parts[link.child];
        let a = &from.sockets[link.output];
        let b = &to.sockets[link.input];
        let name = a.name.strip_suffix("RigAttachment").unwrap();
        let class = if upgraded {
            "AnimationConstraint"
        } else {
            "Motor6D"
        };
        let old = named_child_of_class(ctx, &to.id, name, class);
        let parent_swap = swap.filter(|s| from.id == s.new);
        let child_swap = swap.filter(|s| to.id == s.new);
        let connects = |joint: &str, parent: &str, child: &str| {
            crate::rust_host::joint_graph::pending_endpoints(&ctx.borrow(), joint, "", &Json::Null)
                .is_some_and(|[p, c]| p == parent && c == child)
        };
        // A rollout change can switch the joint class on a later rebuild.
        // Leave authored joints and repurposed endpoints alone.
        let other = if upgraded { "Motor6D" } else { "AnimationConstraint" };
        let replaced = (!scale_only).then(|| named_child_of_class(ctx, &to.id, name, other)).flatten().filter(|id| {
            if ctx.borrow().nodes.server_owned(id) != Some(false)
                || world::stored_property(ctx, id, GENERATED_JOINT) != Some(Json::Bool(true))
            {
                return false;
            }
            let points_to = |key, target: &str| {
                world::get_property(ctx, id, key).ok().and_then(|v| world::ref_id(&v))
                    .as_deref() == Some(target)
            };
            if let Some(s) = parent_swap {
                if connects(id, &s.old, &to.id) {
                    return true;
                }
            }
            if upgraded {
                points_to("Part0", &from.id) && points_to("Part1", &to.id)
            } else {
                points_to("Attachment0", &a.id) && points_to("Attachment1", &b.id)
            }
        });
        let mut pose = compose(targets[link.parent].as_ref().unwrap(), &a.frame);
        // A fresh replacement has no joint of its own. Preserve the animation
        // offset, but use the new part's sockets for the bind pose.
        let source = child_swap.and_then(|s| {
            [class, other].into_iter().find_map(|kind| {
                named_child_of_class(ctx, &s.old, name, kind)
                    .filter(|id| connects(id, &from.id, &s.old))
            })
        });
        let transform = old.as_ref().or(replaced.as_ref()).or(source.as_ref())
            .map(|j| read_cframe_or_identity(ctx, j, "Transform"))
            .or_else(|| offsets?.get(&to.id)
                .filter(|(joint, _)| joint == name)
                .map(|(_, frame)| frame.clone()));
        if let Some(transform) = &transform {
            pose = compose(&pose, transform);
        }
        let target = compose(&pose, &inverse(&b.frame)).to_f32();
        if !target
            .position
            .iter()
            .chain(target.rotation.iter())
            .all(|n| n.is_finite())
        {
            return Err(err("non-finite rig pose"));
        }
        if target != read_cframe_or_identity(ctx, &to.id, "CFrame") {
            writes.push(world::PoseWrite {
                id: to.id.clone(),
                fields: part_fields(&target)
                    .into_iter()
                    .map(|(k, v)| (k.to_owned(), v))
                    .collect(),
            });
        }
        targets[link.child] = Some(target);
        if scale_only && upgraded {
            continue; // AnimationConstraint already follows its live sockets.
        }
        let mut fields = if upgraded {
            Map::from_iter([
                ("IsKinematic".into(), Json::Bool(true)),
                ("Attachment0".into(), json!({"$ref":a.id})),
                ("Attachment1".into(), json!({"$ref":b.id})),
            ])
        } else {
            Map::from_iter([
                ("Part0".into(), json!({"$ref":from.id})),
                ("Part1".into(), json!({"$ref":to.id})),
                ("C0".into(), encode_frame(&a.frame)),
                ("C1".into(), encode_frame(&b.frame)),
            ])
        };
        if old.is_none() {
            if let Some(transform) = transform {
                fields.insert("Transform".into(), encode_frame(&transform));
            }
        }
        joints.push(Joint {
            replaced,
            name: name.into(),
            parent: to.id.clone(),
            class,
            fields,
        });
    }
    let changes = world::apply_pose_batch(ctx, writes, false)?;
    let leg_delta = scale.leg_delta;
    scale.publish(lua, ctx)?;
    if scale_only && leg_delta != 0.0 {
        if let Some(height) = world::get_property(ctx, humanoid, "HipHeight")?.as_f64() {
            put(lua, ctx, humanoid, "HipHeight", json!(height + leg_delta))?;
        }
    }
    if let Some(s) = swap {
        world::set_property(lua, ctx, &s.new, "Parent", json!({"$ref":model}))?;
        if s.primary {
            put(lua, ctx, model, "PrimaryPart", json!({"$ref":s.new}))?;
        }
        world::set_property(lua, ctx, &s.old, "Parent", Json::Null)?;
    }
    for (id, color) in colors {
        put(lua, ctx, &id, "Color", color)?;
    }
    for joint in joints {
        joint.publish(lua, ctx)?;
    }
    accessories::reconnect(lua, ctx, model, &parts)?;
    world::pose_events(lua, ctx, changes)?;
    Ok(())
}
