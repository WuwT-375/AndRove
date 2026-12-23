//! Named handle sockets and legacy hat attachment points share the same weld path.
use super::*;

pub(super) fn body_nodes(w: &world::World, model: &str) -> Vec<String> {
    world::world_descendants_except(w, model, |id| {
        matches!(
            w.nodes.class_name(id),
            Some("Accessory" | "Hat" | "Accoutrement" | "Tool")
        )
    })
}

#[derive(Default)]
struct Body {
    head: Option<String>,
    sockets: HashMap<String, (String, String, bool)>,
}

// Traverse attachment chains only, never a child part or a nested accessory.
// Keep direct sockets first and resolve transforms only for the matched pair.
fn sockets(w: &world::World, part: &str) -> (Vec<String>, usize) {
    // The indexed breadth-first walk guards against cycles and keeps
    // direct sockets ahead of nested ones regardless of chain length.
    let ids = world::world_descendants_except(w, part, |id|
        !matches!(w.nodes.class_name(id), Some("Attachment" | "Bone")));
    let direct = ids.iter().take_while(|id|
        w.nodes.live_parent_str(id).as_deref() == Some(part)).count();
    (ids, direct)
}

fn socket_offset(ctx: &WorldRef, part: &str, socket: &str) -> Option<CFrameValue> {
    let w = ctx.borrow();
    let mut id = std::borrow::Cow::Borrowed(socket);
    let mut frame = read_cframe_or_identity(ctx, socket, "CFrame");
    // Match the attachment world-frame limit, including the socket.
    for _ in 1..w.nodes.len().min(100_000) {
        id = w.nodes.live_parent_str(&id)?;
        if id == part {
            return Some(frame);
        }
        frame = compose(&read_cframe_or_identity(ctx, &id, "CFrame"), &frame);
    }
    None
}

impl Body {
    fn index<'a>(ctx: &WorldRef, model: &str, parts: impl Iterator<Item = &'a str>) -> Self {
        let mut body = Self::default();
        let w = ctx.borrow();
        for part in parts {
            if body.head.is_none()
                && w.nodes.name_matches(part, "Head")
                && w.nodes.live_parent_str(part).as_deref() == Some(model)
            {
                body.head = Some(part.to_owned());
            }
            let (ids, direct) = sockets(&w, part);
            for (index, child) in ids.into_iter().enumerate() {
                if let Some(name) = w.nodes.header_name(&child) {
                    let nested = index >= direct;
                    if body.sockets.get(name.as_ref()).is_none_or(|entry| entry.2 && !nested) {
                        body.sockets.insert(name.into_owned(), (part.to_owned(), child, nested));
                    }
                }
            }
        }
        body
    }

    fn connection(
        &self,
        ctx: &WorldRef,
        item: &str,
        handle: &str,
    ) -> Option<(String, CFrameValue, CFrameValue)> {
        let w = ctx.borrow();
        let mut named = false;
        for pin in sockets(&w, handle).0 {
            named = true;
            let Some(name) = w.nodes.header_name(&pin) else {
                continue;
            };
            if let Some((part, socket, _)) = self.sockets.get(name.as_ref()) {
                return Some((
                    part.clone(),
                    socket_offset(ctx, handle, &pin)?,
                    socket_offset(ctx, part, socket)?,
                ));
            }
        }
        // A named attachment without a counterpart stays unattached. Only
        // old handles without any attachment use the hat attachment point.
        if named {
            return None;
        }
        Some((
            self.head.clone()?,
            read_cframe_or_identity(ctx, item, "AttachmentPoint"),
            CFrameValue::new([0., 0.5, 0.], [1., 0., 0., 0., 1., 0., 0., 0., 1.]),
        ))
    }

    fn connect(&self, lua: &Lua, ctx: &WorldRef, item: &str) -> Result<()> {
        let Some(handle) = named_child_of_class(ctx, item, "Handle", "BasePart") else {
            return Ok(());
        };
        let Some((part, c0, c1)) = self.connection(ctx, item, &handle) else {
            // A standard weld can still point to a limb removed by a swap.
            if let Some(weld) = named_child_of_class(ctx, &handle, "AccessoryWeld", "Weld") {
                if world::ref_id(&world::get_property(ctx, &weld, "Part0")?).as_ref()
                    == Some(&handle)
                {
                    put(lua, ctx, &weld, "Part1", Json::Null)?;
                }
            }
            return Ok(());
        };
        if let Ok(raw) = world::get_property(ctx, &part, "CFrame") {
            if let Ok(target) = cframe_from_json_lenient(&raw) {
                let pose = compose(&compose(&target, &c1), &inverse(&c0)).to_f32();
                if pose != read_cframe_or_identity(ctx, &handle, "CFrame") {
                    super::super::store_frame(lua, ctx, &handle, pose)?;
                }
            }
        }
        Joint {
            replaced: None,
            name: "AccessoryWeld".into(),
            parent: handle.clone(),
            class: "Weld",
            fields: Map::from_iter([
                ("C0".into(), encode_frame(&c0)),
                ("C1".into(), encode_frame(&c1)),
                ("Part0".into(), json!({"$ref":handle})),
                ("Part1".into(), json!({"$ref":part})),
            ]),
        }
        .publish(lua, ctx)
    }
}

pub(in crate::rust_host::movement) fn attach_accessory(
    lua: &Lua,
    ctx: &WorldRef,
    model: &str,
    item: &str,
) -> Result<()> {
    let body = {
        let w = ctx.borrow();
        let ids = body_nodes(&w, model);
        Body::index(
            ctx,
            model,
            ids.iter().map(String::as_str).filter(|id| {
                w.nodes
                    .class_name(id)
                    .is_some_and(|c| world::class_is_a_pub(c, "BasePart"))
            }),
        )
    };
    body.connect(lua, ctx, item)
}

pub(super) fn reconnect(lua: &Lua, ctx: &WorldRef, model: &str, parts: &[Part]) -> Result<()> {
    let mut body = None;
    for item in world::children(ctx, model) {
        if world::is_a(ctx, &item, "Accoutrement") {
            // Build one name index for the whole outfit, only if there is one.
            body.get_or_insert_with(|| {
                Body::index(ctx, model, parts.iter().map(|p| p.id.as_str()))
            })
            .connect(lua, ctx, &item)?;
        }
    }
    Ok(())
}
