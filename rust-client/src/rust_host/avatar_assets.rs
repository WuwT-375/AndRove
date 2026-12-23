//! Decode only the visual, attachment and clothing data an avatar needs.
//! Never instantiate arbitrary descendants from a catalog item.
use super::{values, Lua, Value};
use crate::animation_assets::AnimationBackend;
use rbx_dom_weak::{types::Variant, WeakDom};
use serde_json::{json, Value as Json};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

fn uri(v: &Variant) -> Option<&str> {
    let s = match v {
        Variant::Content(v) => v.as_uri()?,
        Variant::ContentId(v) => v.as_str(),
        Variant::String(v) => v.as_str(),
        _ => return None,
    };
    if s.len() > 512 || s.is_empty() {
        return None;
    }
    if let Ok(r) = crate::animation_assets::Reference::parse(s) {
        match r {
            crate::animation_assets::Reference::Roblox(_)
            | crate::animation_assets::Reference::Local(_) => return Some(s),
        }
    }
    None
}
fn node(
    dom: &WeakDom,
    inst: &rbx_dom_weak::Instance,
    depth: usize,
) -> Result<Option<Json>, &'static str> {
    if depth > 12 || inst.name.len() > 256 {
        return Err("avatar data exceeds limits");
    }
    let class = inst.class.as_str();
    if !matches!(
        class,
        "Model"
            | "Folder"
            | "Accessory"
            | "Hat"
            | "Part"
            | "MeshPart"
            | "Attachment"
            | "SpecialMesh"
            | "Decal"
            | "CharacterMesh"
            | "Shirt"
            | "Pants"
            | "ShirtGraphic"
            | "SurfaceAppearance"
            | "WrapLayer"
            | "WrapTarget"
            | "StringValue"
            | "Vector3Value"
    ) {
        return Ok(None);
    }
    let mut properties = serde_json::Map::new();
    for (name, value) in &inst.properties {
        // Newer reflection databases migrate legacy ContentId slots to
        // Content on import. The local instance setter accepts their URI aliases.
        let key = match name.as_str() {
            "ShirtTemplateContent" => "ShirtTemplate",
            "PantsTemplateContent" => "PantsTemplate",
            "GraphicContent" => "Graphic",
            "TextureContent" if class == "MeshPart" => "TextureID",
            "TextureContent" if class == "SpecialMesh" => "TextureId",
            "TextureContent" | "ColorMapContent" if class == "Decal" => "Texture",
            "MeshContent" => "MeshId",
            other => other,
        };
        let field = match (class, key, value) {
            ("Attachment", "CFrame", Variant::CFrame(cf)) => {
                let p = cf.position;
                let r = cf.orientation;
                json!({"$cframe":{"position":[p.x,p.y,p.z],"rotation":[r.x.x,r.x.y,r.x.z,r.y.x,r.y.y,r.y.z,r.z.x,r.z.y,r.z.z]}})
            }
            ("Part" | "MeshPart", "size" | "Size", Variant::Vector3(v))
                if v.x > 0. && v.y > 0. && v.z > 0. && v.x.max(v.y).max(v.z) <= 512. =>
            {
                properties.insert("Size".into(), json!({"$vector3":[v.x,v.y,v.z]}));
                continue;
            }
            ("SpecialMesh", "Offset" | "Scale" | "VertexColor", Variant::Vector3(v))
            | ("Vector3Value", "Value", Variant::Vector3(v)) => json!({"$vector3":[v.x,v.y,v.z]}),
            ("StringValue", "Value", Variant::String(s)) if s.len() <= 128 => json!(s),
            ("MeshPart" | "Part", "Transparency", Variant::Float32(f)) => json!(f.clamp(0., 1.)),
            ("MeshPart" | "Part", "Color" | "Color3uint8", Variant::Color3uint8(c)) => {
                properties.insert(
                    "Color".into(),
                    json!({"$color3":[c.r as f64/255.,c.g as f64/255.,c.b as f64/255.]}),
                );
                continue;
            }
            ("MeshPart" | "Part", "Color", Variant::Color3(c)) => json!({"$color3":[c.r,c.g,c.b]}),
            ("SpecialMesh", "MeshType", Variant::Enum(e)) => {
                json!({"$enum":{"type":"MeshType","value":e.to_u32()}})
            }
            ("CharacterMesh", "BodyPart", Variant::Enum(e)) => {
                json!({"$enum":{"type":"BodyPart","value":e.to_u32()}})
            }
            (
                "CharacterMesh",
                "MeshId" | "BaseTextureId" | "OverlayTextureId",
                Variant::Int64(n),
            ) => json!(n),
            (
                _,
                "Texture" | "TextureId" | "TextureID" | "MeshId" | "ShirtTemplate"
                | "PantsTemplate" | "Graphic" | "ColorMap" | "NormalMap" | "RoughnessMap"
                | "MetalnessMap" | "CageMeshId" | "ReferenceMeshId",
                v,
            ) => {
                let Some(url) = uri(v) else { continue };
                json!(url)
            }
            _ => continue,
        };
        properties.insert(key.into(), field);
    }
    let mut children = Vec::new();
    for child in inst.children() {
        if let Some(decoded) = node(
            dom,
            dom.get_by_ref(*child).ok_or("invalid avatar child")?,
            depth + 1,
        )? {
            children.push(decoded)
        }
    }
    Ok(Some(
        json!({"class":class,"name":inst.name,"properties":properties,"children":children}),
    ))
}

fn decode(bytes: &[u8]) -> Result<Json, &'static str> {
    if !bytes.starts_with(b"<roblox") || bytes.len() > 4 * 1024 * 1024 {
        return Err("expected a Roblox avatar asset");
    }
    let dom = if bytes.starts_with(b"<roblox!") {
        rbx_binary::from_reader(bytes).map_err(|_| "invalid binary avatar asset")?
    } else {
        rbx_xml::from_reader(
            bytes,
            rbx_xml::DecodeOptions::new()
                .property_behavior(rbx_xml::DecodePropertyBehavior::ReadUnknown),
        )
        .map_err(|_| "invalid XML avatar asset")?
    };
    if dom.descendants().take(514).count() > 513 {
        return Err("avatar asset too complex");
    }
    let mut out = Vec::new();
    for child in dom.root().children() {
        if let Some(item) = node(
            &dom,
            dom.get_by_ref(*child).ok_or("invalid avatar root")?,
            0,
        )? {
            out.push(item);
        }
    }
    if out.is_empty() {
        return Err("no supported visual content in avatar asset");
    }
    Ok(Json::Array(out))
}

// Only fetch when an appearance actually requests catalog items. A cancelled
// thread drops the receiver, so its remaining items will not be requested.
pub(super) fn load(lua: &Lua, ids: mlua::Table) -> mlua::Result<Option<mlua::Function>> {
    if ids.raw_len() == 0 {
        return Ok(None);
    }
    if ids.raw_len() > 64 {
        return Err(mlua::Error::runtime("too many avatar assets"));
    }
    let mut batch = Vec::new();
    for id in ids.sequence_values::<u64>() {
        let id = id?;
        if id == 0 || id > 9_007_199_254_740_991 {
            return Err(mlua::Error::runtime("invalid avatar asset id"));
        }
        if !batch.contains(&id) {
            batch.push(id);
        }
    }
    let Some(backend) = lua
        .app_data_ref::<Arc<dyn AnimationBackend>>()
        .map(|a| a.clone())
    else {
        return Err(mlua::Error::runtime("avatar asset service unavailable"));
    };
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    struct Permit;
    impl Drop for Permit {
        fn drop(&mut self) {
            ACTIVE.fetch_sub(1, Ordering::AcqRel);
        }
    }
    if ACTIVE
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < 4).then_some(n + 1)
        })
        .is_err()
    {
        return Err(mlua::Error::runtime("avatar loader is busy"));
    }
    let permit = Permit;
    let deadline = Instant::now() + Duration::from_secs(60);
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("rove-appearance".into())
        .spawn(move || {
            let _permit = permit;
            let mut remaining = 16 * 1024 * 1024usize;
            for id in batch {
                if Instant::now() > deadline {
                    break;
                }
                let result = backend
                    .content_bytes(&format!("rbxassetid://{id}"))
                    .map_err(|_| "avatar asset unavailable")
                    .and_then(|bytes| {
                        remaining = remaining
                            .checked_sub(bytes.len())
                            .ok_or("avatar assets too large")?;
                        decode(&bytes)
                    });
                let failed = result.is_err();
                if tx.send((id, result)).is_err() || failed {
                    return;
                }
            }
        })
        .map_err(mlua::Error::external)?;
    lua.create_function(move |lua, ()| {
        if Instant::now() > deadline {
            return Err(mlua::Error::runtime("avatar asset timeout"));
        }
        match rx.try_recv() {
            Ok((id, Ok(result))) => Ok((Some(id), values::from_json(lua, &result)?)),
            Ok((id, Err(e))) => Err(mlua::Error::runtime(format!("{e} ({id})"))),
            Err(mpsc::TryRecvError::Empty) => Ok((None, Value::Nil)),
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(mlua::Error::runtime("avatar loader stopped"))
            }
        }
    })
    .map(Some)
}
