//! Share a single small inline preview between all visible users of an
//! editable object. The normal asset URLs and download list do not change.
use super::*;
use std::collections::HashSet;
const CACHE_LIMIT: usize = 2 * 1024 * 1024;
const FRAME_LIMIT: usize = 448 * 1024;
const IMAGE_LIMIT: usize = 320 * 1024;

// Keep at most one compressed sample across renders. Actor forks share
// the packet until either timeline moves, without retaining decoded pixels.
#[derive(Clone)]
pub(super) struct VideoCache {
    revision: u64,
    uri: String,
    index: usize,
    packet: Rc<str>,
}

#[derive(Default)]
pub(super) enum Cache {
    #[default]
    Pending,
    // No packet can represent this version, even with a fresh frame budget.
    // A later geometry/pixel edit transitions it back to Pending.
    Unavailable,
    Ready(String),
}

impl Assets {
    pub(in crate::rust_host) fn clear_video_preview(&self) {
        self.video_preview.borrow_mut().take();
    }

    fn bound(&self, id: &str, key: &str) -> Option<&Object> {
        self.compositions.get(id).and_then(|stack| stack.output(key))
            .or_else(|| self.bindings.get(id)?.get(key))
    }
    pub(in crate::rust_host) fn has_image(&self, id: &str) -> bool {
        self.active()
            && ["ImageContent", "PressedImageContent", "HoverImageContent"]
                .into_iter()
                .any(|k| {
                    self.bound(id, k)
                        .is_some_and(|o| o.class() == "EditableImage")
                })
    }
    pub(in crate::rust_host) fn image_loaded(&self, id: &str) -> bool {
        self.active()
            && self.bound(id, "ImageContent").is_some_and(|o| {
                o.class() == "EditableImage"
                    && o.core().payload.try_borrow().is_ok_and(|p| p.is_some())
            })
    }
}
#[derive(Default)]
struct Pack {
    videos: HashMap<(String, usize), String>,
    remaining: usize,
    seen: HashSet<String>,
    images: serde_json::Map<String, Json>,
    meshes: serde_json::Map<String, Json>,
    omitted: usize,
    work: usize,
}
impl Pack {
    fn video(&mut self, world: &World, id: &str) -> Option<Json> {
        let uri = world::get_property_from_world(world, id, "Video").ok()?;
        let uri = uri.as_str().filter(|s| !s.is_empty() && s.len() <= 512)?;
        let time = world::get_property_from_world(world, id, "TimePosition")
            .ok().and_then(|t| t.as_f64()).unwrap_or(0.).max(0.);
        if let Some(samples) = world.recorded_frames.get(uri) {
            let index = samples.partition_point(|(t, _)| *t <= time).saturating_sub(1);
            let image = world.assets.find(&samples.get(index)?.1)?;
            return self.add(&image, true);
        }
        let clip = world.snapshot["client_api"]["video"].get(uri)?;
        let length = clip["TimeLength"].as_f64().filter(|n| *n > 0.)?;
        let time = time.min(length);
        let frames = clip["Frames"].as_array()?;
        let index = frames.partition_point(|f| f["Time"].as_f64().is_some_and(|t| t <= time))
            .saturating_sub(1);
        let frame = frames.get(index)?;
        let hex = frame["Pixels"]["$buffer_hex"].as_str()?;
        let dimension = |key: &str| {
            clip[key].as_f64().filter(|v| v.fract() == 0. && (1.0..=65535.).contains(v))
                .map(|v| v as usize)
        };
        let (w, h) = (dimension("Width")?, dimension("Height")?);
        let sample = (uri.to_owned(), index);
        if self.remaining < 128 { return None; }
        if let Some(key) = self.videos.get(&sample) {
            self.remaining -= 80;
            return Some(json!(key));
        }
        let revision = world.snapshot.video_revision(uri);
        let mut cached = world.assets.video_preview.borrow_mut();
        if !cached.as_ref().is_some_and(|c| c.revision == revision && c.uri == uri && c.index == index) {
            let bytes = hex.len() / 2;
            if self.work.saturating_add(bytes) > 16 * 1024 * 1024 { return None; }
            self.work += bytes;
            let packet = image::Pixels::from_video(w, h, hex)?.preview(IMAGE_LIMIT)?;
            *cached = Some(Box::new(VideoCache { revision, uri: uri.into(), index, packet: packet.into() }));
        }
        let packet = &cached.as_ref()?.packet;
        self.remaining = self.remaining.checked_sub(packet.len() + 128)?;
        // Leading zero reserves a namespace outside the registry's positive
        // decimal IDs. Keep keys stable across frames for the UI decoder.
        let key = format!("local:editable:0{}", self.videos.len());
        self.images.insert(key.clone(), Json::String(packet.to_string()));
        self.videos.insert(sample, key.clone());
        Some(json!(key))
    }

    fn add(&mut self, object: &Object, is_image: bool) -> Option<Json> {
        if (object.class() == "EditableImage") != is_image {
            return None;
        }
        let id = object.id();
        // Each reference has its own JSON cost, even if its payload was
        // already added for a different part, channel or GUI element.
        let reference = id.len() + if is_image { 48 } else { 144 };
        if self.remaining < reference {
            self.omitted += 1;
            return None;
        }
        let map = if is_image {
            &mut self.images
        } else {
            &mut self.meshes
        };
        if map.contains_key(id) {
            self.remaining -= reference;
            return Some(json!(id));
        }
        if !self.seen.insert(id.into()) {
            return None;
        }
        let core = object.core();
        let payload = core.payload.try_borrow().ok()?;
        let body = payload.as_ref()?;
        if matches!(body, Payload::Image(_)) != is_image {
            return None;
        }
        let mut cache = core.preview.borrow_mut();
        let mut uncached = None;
        if matches!(*cache, Cache::Pending) {
            let weight = core.bytes.get();
            if self.work.saturating_add(weight) > 16 * 1024 * 1024 || self.remaining < 128 {
                self.omitted += 1;
                return None;
            }
            self.work += weight;
            let encoded = match body {
                Payload::Image(im) => im.preview(IMAGE_LIMIT),
                Payload::Mesh(g) => g.preview(FRAME_LIMIT - 128),
            };
            let Some(encoded) = encoded else {
                *cache = Cache::Unavailable;
                self.omitted += 1;
                return None;
            };
            let registry = core.registry.upgrade()?;
            let used = registry.preview_bytes.get() + encoded.len();
            if used <= CACHE_LIMIT {
                *cache = Cache::Ready(encoded);
                registry.preview_bytes.set(used);
            } else {
                uncached = Some(encoded)
            }
        }
        let packet = match &*cache {
            Cache::Unavailable => {
                self.omitted += 1;
                return None;
            }
            Cache::Ready(packet) => packet,
            Cache::Pending => uncached.as_ref()?,
        };
        let cost = packet.len() + id.len() + 24 + reference;
        if cost > self.remaining {
            self.omitted += 1;
            return None;
        }
        self.remaining -= cost;
        let value = if let Cache::Ready(packet) = &*cache {
            packet.clone()
        } else {
            uncached?
        };
        map.insert(id.into(), Json::String(value));
        Some(json!(id))
    }
}

pub(in crate::rust_host) fn project(ctx: &WorldRef, frame: &mut Json) {
    let world = ctx.borrow();
    let mut pack = Pack {
        remaining: FRAME_LIMIT,
        ..Default::default()
    };
    if let Some(items) = frame["gui"].as_array_mut() {
        for item in items.iter_mut().rev() {
            if item["class"] == "VideoFrame" {
                if let Some(key) = item["id"].as_str().and_then(|id| pack.video(&world, id)) {
                    item["localImage"] = key;
                }
                continue;
            }
            if !matches!(item["class"].as_str(), Some("ImageLabel" | "ImageButton")) {
                continue;
            }
            let Some(id) = item["id"].as_str() else {
                continue;
            };
            let Some(bindings) = world.assets.bindings.get(id) else {
                continue;
            };
            for (key, field) in [
                ("ImageContent", "localImage"),
                ("HoverImageContent", "localHover"),
                ("PressedImageContent", "localPressed"),
            ] {
                if let Some(o) = bindings.get(key) {
                    if let Some(reference) = pack.add(o, true) {
                        item[field] = reference;
                        if field != "localImage" {
                            item["interactive"] = json!(true);
                        }
                    }
                }
            }
        }
    }
    if let Some(parts) = frame["parts"].as_array_mut() {
        for item in parts {
            if let Some(decals) = item.get_mut("decals").and_then(Json::as_array_mut) {
                for decal in decals {
                    let Some(id) = decal["id"].as_str() else {
                        continue;
                    };
                    if let Some(asset) = world
                        .assets
                        .bound(id, "ColorMapContent")
                        .or_else(|| world.assets.bound(id, "TextureContent"))
                    {
                        decal["texture"] = json!("");
                        if let Some(reference) = pack.add(asset, true) {
                            decal["localTexture"] = reference;
                        }
                    }
                }
            }
            if item["class"] != "MeshPart" {
                continue;
            }
            if let Some(appearance) = item.get_mut("appearance").and_then(Json::as_object_mut) {
                if let Some(Json::String(id)) = appearance.remove("sourceId") {
                    let mut maps = serde_json::Map::new();
                    for (property, channel) in [
                        ("ColorMapContent", "color"),
                        ("MetalnessMapContent", "metalness"),
                        ("NormalMapContent", "normal"),
                        ("RoughnessMapContent", "roughness"),
                        ("EmissiveMaskContent", "emissive"),
                    ] {
                        if let Some(asset) = world.assets.bound(&id, property) {
                            if let Some(reference) = pack.add(asset, true) {
                                maps.insert(channel.into(), reference);
                            }
                        }
                    }
                    if !maps.is_empty() {
                        appearance.insert("localMaps".into(), Json::Object(maps));
                    }
                }
            }
            let Some(id) = item["id"].as_str() else {
                continue;
            };
            let Some(bindings) = world.assets.bindings.get(id) else {
                continue;
            };
            if let Some(asset) = bindings.get("MeshContent") {
                if let Some(reference) = pack.add(asset, false) {
                    if let Some(center) = world::stored_property(ctx, id, "__EditableMeshCenter") {
                        item["mesh"]["localCenter"] = center;
                    }
                    item["mesh"]["localMesh"] = reference;
                    item["mesh"]["id"] = json!("");
                }
            }
            if let Some(asset) = bindings.get("TextureContent") {
                if let Some(reference) = pack.add(asset, true) {
                    item["mesh"]["localTexture"] = reference;
                    item["mesh"]["texture"] = json!("");
                }
            }
        }
    }
    // Effect maps have lower priority than GUI controls and solid surfaces.
    // Reusing an image across these channels costs only a reference.
    if let Some(items) = frame.get_mut("effects").and_then(Json::as_array_mut) {
        for item in items {
            let Some(id) = item["id"].as_str() else {continue};
            if let Some(asset) = world.assets.bound(id,"TextureContent") {
                if let Some(image) = pack.add(asset,true) {
                    item["localTexture"] = image;
                }
            }
        }
    }
    if pack.videos.is_empty() {
        world.assets.clear_video_preview();
    }
    if !pack.images.is_empty() {
        frame["localImages"] = Json::Object(pack.images)
    }
    if !pack.meshes.is_empty() {
        frame["localMeshes"] = Json::Object(pack.meshes)
    }
    if pack.omitted > 0 {
        frame["omittedEditableAssets"] = json!(pack.omitted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rust_host::editable_tests::setup;

    fn fresh() -> Pack {
        Pack {
            remaining: FRAME_LIMIT,
            ..Pack::default()
        }
    }

    #[test]
    fn unavailable_packets_are_not_reencoded_until_the_object_changes() -> Result<()> {
        let (lua, world) = setup()?;
        lua.load(
            r#"
            m = assets:CreateEditableMesh()
            local k=Enum.MeshAttribute
            local pos,faces={},{}
            for i=1,6300 do
                local n=#pos
                pos[n+1],pos[n+2],pos[n+3]=p(i,0,0),p(i,1,0),p(i+1,1,0)
            end
            local ids=m:BatchAdd(k.Vertex,pos)
            for i=1,#ids,3 do
                table.insert(faces,{ids[i],ids[i+1],ids[i+2]})
            end
            all=m:BatchAdd(k.Face,faces)
        "#,
        )
        .exec()?;
        let asset = Object::from_value(&lua.globals().get("m")?, &world)?.unwrap();
        let mut first = fresh();
        assert!(first.add(&asset, false).is_none());
        assert!(first.work > 0);
        assert_eq!(first.omitted, 1);
        assert!(matches!(*asset.core().preview.borrow(), Cache::Unavailable));
        let mut retry = fresh();
        assert!(retry.add(&asset, false).is_none());
        assert_eq!(retry.work, 0);
        assert_eq!(retry.omitted, 1);
        lua.load("table.remove(all); for i = 1,1000 do all[#all]=nil end; m:BatchRemove(all)")
            .exec()?;
        assert!(matches!(*asset.core().preview.borrow(), Cache::Pending));
        let mut resized = fresh();
        let id = resized.add(&asset, false).unwrap();
        assert!(resized.work > 0);
        assert_eq!(resized.omitted, 0);
        let mut cached = fresh();
        assert_eq!(cached.add(&asset, false), Some(id));
        assert_eq!(cached.work, 0);
        assert_eq!(resized.meshes, cached.meshes);
        Ok(())
    }

    #[test]
    fn full_frames_wrong_channels_and_binding_rechecks_do_not_poison_the_cache() -> Result<()> {
        let (lua, world) = setup()?;
        lua.load(
            r#"
            im=assets:CreateEditableImage({Size=v(16,16)})
            b=Instance.new("ImageButton")
            b.ImageContent=Content.fromObject(im)
        "#,
        )
        .exec()?;
        let obj = Object::from_value(&lua.globals().get("im")?, &world)?.unwrap();
        let id = world::instance_id(&lua.globals().get("b")?).unwrap();
        let before = world.borrow().assets.bindings.clone();
        world
            .borrow_mut()
            .assets
            .bind(&id, "ImageContent", &obj.content());
        Assets::reconcile(&mut world.borrow_mut(), &id);
        assert!(Rc::ptr_eq(&before, &world.borrow().assets.bindings));
        let mut short = fresh();
        short.remaining = 120;
        assert_eq!(short.add(&obj, true), None);
        assert_eq!(short.work, 0);
        assert!(matches!(*obj.core().preview.borrow(), Cache::Pending));
        let mut frame = fresh();
        assert_eq!(frame.add(&obj, false), None);
        assert_eq!(frame.add(&obj, true), Some(json!(obj.id())));
        let available = frame.remaining;
        assert_eq!(frame.add(&obj, true), Some(json!(obj.id())));
        assert!(frame.remaining < available && frame.images.len() == 1);
        frame.remaining = 1;
        assert!(frame.add(&obj, true).is_none());
        lua.load("b.ImageContent=Content.none").exec()?;
        assert!(!world.borrow().assets.active());
        assert!(before.contains_key(&id));
        Ok(())
    }
}
