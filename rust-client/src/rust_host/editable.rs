//! Session-local dynamic assets. These are Objects, not nodes in the Instance tree.
//! A Content value or a property holding it owns the asset; the lookup index
//! and the per-VM wrapper table are weak. A clone shares storage, a separate
//! CreateEditable*Async copy owns independent storage.
use super::{
    enums, misc_values,
    numeric::{Color3, Vector2},
    signals,
    world::{self, World, WorldRef},
};
use mlua::{
    AnyUserData, Lua, MetaMethod, MultiValue, Result, Table, UserData, UserDataFields,
    UserDataMethods, Value,
};
use serde_json::{json, Value as Json};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};
// Register each binding with a non-capturing getter so the async wrapper is
// built only if a script actually reads that member.
macro_rules! async_asset {
    ($ctx:expr, $class:literal, $name:literal, $method:expr $(,)?) => {
        world::register_class_keyed_getter($ctx, $class, $name, |lua, ctx, _, _| {
            async_asset_method(lua, ctx, $class, $name, $method)
        })
    };
}
mod image;
pub(super) use image::preload_image;
pub(super) use mesh::wrap::forget_projection;
mod preview;
use image::Image;
pub(super) use image::{copy_frame, retain_frame, snapshot};
pub(super) use image::wireframe::forget as forget_wireframe;
pub(super) use preview::project;
mod mesh;
pub(in crate::rust_host) use mesh::{replay_substitution, water_faces};
pub(in crate::rust_host) use mesh::MAX_TRIANGLES as MAX_AIR_TRIANGLES;
use mesh::Mesh;

pub(super) fn is_editable(value: &AnyUserData) -> bool {
    value.is::<Image>() || value.is::<Mesh>()
}

// Device budget for local assets. A pixel allocation is charged before it
// happens; meshes charge for their live elements as they grow.
const LIMIT: usize = 32 * 1024 * 1024;
const MAX_OBJECTS: usize = 4096;
const CACHE: &str = "Rove.Editable.Objects";

fn err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(message.into())
}

#[derive(Default)]
struct Registry {
    by_id: RefCell<HashMap<String, Weak<Core>>>,
    used: Cell<usize>,
    pixels: Cell<usize>,
    csg: Cell<usize>,
    next: Cell<u64>,
    preview_bytes: Cell<usize>,
}

#[derive(Default, Clone)]
pub(super) struct Assets {
    registry: Rc<Registry>,
    video_preview: RefCell<Option<Box<preview::VideoCache>>>,
    // Actor forks normally see the same bindings as their root. Share the
    // map until either VM changes a Content property.
    bindings: Rc<HashMap<String, super::small_map::SmallMap<Object>>>,
    compositions: Rc<HashMap<String, Rc<image::Composition>>>,
}
impl Assets {
    #[cfg(test)]
    pub(super) fn video_preview_is_empty(&self) -> bool {
        self.video_preview.borrow().is_none()
    }

    pub(super) fn texture_bytes(&self) -> usize {
        self.registry.pixels.get()
    }

    pub(super) fn csg_bytes(&self) -> usize {
        self.registry.csg.get()
    }

    // The registry has one weak entry per asset, independent of the number
    // of Content references, property bindings and Actor wrappers.
    pub(super) fn mesh_bytes(&self) -> usize {
        let mut shared = std::collections::HashSet::new();
        let mut bytes = 0;
        for core in self.registry.by_id.borrow().values().filter_map(Weak::upgrade) {
            if let Ok(payload) = core.payload.try_borrow() {
                if let Some(Payload::Mesh(g)) = payload.as_ref() {
                    bytes += g.storage_bytes(&mut shared);
                }
            }
        }
        bytes
    }

    pub(super) fn find(&self, id: &str) -> Option<Object> {
        self.registry.by_id.borrow().get(id)?.upgrade().map(Object)
    }
    pub(super) fn bind(&mut self, id: &str, key: &str, value: &Json) {
        if !key.ends_with("Content") {
            return;
        }
        if let Some(asset) = object_id(value).and_then(|k| self.find(k)) {
            if self.bindings.get(id).and_then(|b| b.get(key)) == Some(&asset) {
                return;
            }
            Rc::make_mut(&mut self.bindings)
                .entry(id.into())
                .or_default()
                .insert(key.into(), asset);
        } else {
            self.unbind(id, key);
        }
    }
    pub(super) fn unbind(&mut self, id: &str, key: &str) {
        if self.bindings.get(id).is_some_and(|b| b.contains_key(key)) {
            let bindings = Rc::make_mut(&mut self.bindings).get_mut(id).unwrap();
            bindings.remove(key);
            if bindings.is_empty() {
                self.remove(id)
            }
        }
    }
    pub(super) fn remove(&mut self, id: &str) {
        self.clear_composition(id);
        if self.bindings.contains_key(id) {
            Rc::make_mut(&mut self.bindings).remove(id);
        }
    }
    pub(super) fn copy_bindings(&mut self, src: &str, dst: &str) {
        if let Some(stack) = self.compositions.get(src).cloned() {
            Rc::make_mut(&mut self.compositions).insert(dst.into(), stack);
        }
        if let Some(bindings) = self.bindings.get(src).cloned() {
            Rc::make_mut(&mut self.bindings).insert(dst.into(), bindings);
        }
    }
    pub(super) fn active(&self) -> bool {
        !self.bindings.is_empty() || !self.compositions.is_empty()
    }
    pub(super) fn reconcile(world: &mut World, id: &str) {
        if !world.nodes.is_live(id) {
            world.assets.remove(id);
            return;
        }
        if !world.assets.bindings.contains_key(id) {
            return;
        }
        let matches = |key: &String, asset: &Object| {
            world
                .nodes
                .with_node(id, |n| world::node_property(n, key))
                .flatten()
                .as_ref()
                .and_then(object_id)
                == Some(asset.id())
        };
        // A position or parent update does not detach the Actor's shared
        // binding map. Copy it only if there is actually a stale reference.
        if Rc::strong_count(&world.assets.bindings) > 1
            && world.assets.bindings[id].iter().all(|(k, v)| matches(k, v))
        {
            return;
        }
        let bindings = Rc::make_mut(&mut world.assets.bindings)
            .get_mut(id)
            .unwrap();
        bindings.retain(|key, asset| matches(key, asset));
        if bindings.is_empty() {
            world.assets.remove(id);
        }
    }
    pub(super) fn sync(&mut self, root: &Self, namespace: &str) {
        Self::sync_map(&mut self.compositions, &root.compositions, namespace);
        Self::sync_map(&mut self.bindings, &root.bindings, namespace);
    }
    fn sync_map<T: Clone>(local: &mut Rc<HashMap<String,T>>, root: &Rc<HashMap<String,T>>, namespace: &str) {
        if Rc::ptr_eq(local, root) {
            return;
        }
        let mut merged = root.clone();
        for (id, bindings) in local.iter() {
            if id
                .strip_prefix(namespace)
                .is_some_and(|suffix| suffix.starts_with(':'))
                && !root.contains_key(id)
            {
                Rc::make_mut(&mut merged).insert(id.clone(), bindings.clone());
            }
        }
        *local = merged;
    }
    #[cfg(test)]
    pub(super) fn usage(&self) -> (usize, usize, usize) {
        (
            self.registry.used.get(),
            self.registry.by_id.borrow().len(),
            self.bindings.len(),
        )
    }
}
fn object_id(value: &Json) -> Option<&str> {
    let content = value.get("$content")?;
    matches!(content.get("source_type")?.as_i64(), Some(2 | 3))
        .then(|| content.get("object_id")?.as_str())?
}
struct Core {
    revision: Cell<u32>,
    watched: Cell<bool>,
    preview: RefCell<preview::Cache>,
    id: String,
    registry: Weak<Registry>,
    bytes: Cell<usize>,
    payload: RefCell<Option<Payload>>,
    class: &'static str,
}
enum Payload {
    Image(image::Pixels),
    Mesh(Box<mesh::Geometry>),
}
impl Core {
    fn invalidate(&self) {
        self.revision.set(self.revision.get().wrapping_add(1));
        if let preview::Cache::Ready(cache) = self.preview.take() {
            if let Some(r) = self.registry.upgrade() {
                r.preview_bytes.set(r.preview_bytes.get() - cache.len());
            }
        }
    }
    fn reserve(&self, size: usize) -> bool {
        let Some(r) = self.registry.upgrade() else {
            return false;
        };
        let used = r.used.get() - self.bytes.get();
        if size > LIMIT - used {
            return false;
        }
        // Image reservations are exactly the RGBA8 buffer length. Mesh
        // reservations include growth headroom and are not a byte reading.
        if self.class == "EditableImage" {
            r.pixels.set(r.pixels.get() - self.bytes.get() + size);
        }
        self.bytes.set(size);
        r.used.set(used + size);
        true
    }
}
impl Drop for Core {
    fn drop(&mut self) {
        self.invalidate();
        if let Some(r) = self.registry.upgrade() {
            r.used.set(r.used.get() - self.bytes.get());
            if self.class == "EditableImage" {
                r.pixels.set(r.pixels.get() - self.bytes.get());
            }
            r.by_id.borrow_mut().remove(&self.id);
        }
    }
}
#[derive(Clone)]
pub(super) struct Object(Rc<Core>);
impl std::fmt::Debug for Object {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(self.id())
    }
}
impl PartialEq for Object {
    fn eq(&self, b: &Self) -> bool {
        Rc::ptr_eq(&self.0, &b.0)
    }
}
impl Object {
    fn core(&self) -> &Core {
        &self.0
    }
    pub(super) fn id(&self) -> &str {
        &self.0.id
    }
    pub(super) fn class(&self) -> &'static str {
        self.0.class
    }
    fn new(
        ctx: &WorldRef,
        class: &'static str,
        size: usize,
        make: impl FnOnce() -> Payload,
    ) -> Option<Self> {
        Self::try_new(ctx, class, size, || Some(make()))
    }
    fn try_new(
        ctx: &WorldRef,
        class: &'static str,
        size: usize,
        make: impl FnOnce() -> Option<Payload>,
    ) -> Option<Self> {
        let reg = ctx.borrow().assets.registry.clone();
        if reg.by_id.borrow().len() >= MAX_OBJECTS || size > LIMIT - reg.used.get() {
            return None;
        }
        let serial = reg.next.get().checked_add(1)?;
        reg.next.set(serial);
        let id = format!("local:editable:{serial}");
        let core = Rc::new(Core {
            revision: Cell::new(0),
            watched: Cell::new(false),
            preview: RefCell::default(),
            id: id.clone(),
            registry: Rc::downgrade(&reg),
            bytes: Cell::new(0),
            payload: RefCell::new(Some(make()?)),
            class,
        });
        if !core.reserve(size) {
            return None;
        }
        reg.by_id.borrow_mut().insert(id, Rc::downgrade(&core));
        Some(Self(core))
    }
    fn destroy(&self, lua: &Lua) -> Result<()> {
        let released = self
            .0
            .payload
            .try_borrow_mut()
            .map_err(|_| err("Asset in use"))?
            .take();
        if released.is_none() {
            return Ok(());
        }
        drop(released);
        self.0.reserve(0);
        self.0.invalidate();
        let Some(ctx) = lua.app_data_ref::<WorldRef>().map(|world| world.clone()) else {
            return Ok(());
        };
        // Only create a closed-signal record for an object whose script
        // actually requested a signal. Most dynamic images have none.
        if self.core().watched.get() {
            signals::cleanup_instance(lua, &ctx, self.id())?;
        }
        if self.class() == "EditableImage" {
            let labels = {
                let world = ctx.borrow();
                world
                    .assets
                    .bindings
                    .iter()
                    .filter_map(|(id, entries)| {
                        (entries.get("ImageContent") == Some(self)
                            && matches!(
                                world.nodes.class_name(id),
                                Some("ImageLabel" | "ImageButton")
                            ))
                        .then(|| id.clone())
                    })
                    .collect::<Vec<_>>()
            };
            for id in labels {
                world::emit_property_changed_direct(lua, &ctx, &id, "IsLoaded")?;
            }
        }
        Ok(())
    }
    pub(super) fn content(&self) -> Json {
        json!({"$content":{"source_type":2,"object_id":self.id()}})
    }
    pub(super) fn from_value(v: &Value, ctx: &WorldRef) -> Result<Option<Self>> {
        let Value::UserData(u) = v else {
            return Ok(None);
        };
        let asset = if let Ok(im) = u.borrow::<Image>() {
            im.0.clone()
        } else if let Ok(mesh) = u.borrow::<Mesh>() {
            mesh.0.clone()
        } else {
            return Ok(None);
        };
        if !asset
            .0
            .registry
            .ptr_eq(&Rc::downgrade(&ctx.borrow().assets.registry))
        {
            return Err(err("Object belongs to another world"));
        }
        Ok(Some(asset))
    }
    pub(super) fn value(&self, lua: &Lua) -> Result<Value> {
        let cache = match lua.named_registry_value::<Option<Table>>(CACHE)? {
            Some(t) => t,
            None => {
                let t = lua.create_table()?;
                let mt = lua.create_table()?;
                mt.raw_set("__mode", "v")?;
                t.set_metatable(Some(mt))?;
                lua.set_named_registry_value(CACHE, t.clone())?;
                t
            }
        };
        if let Some(v) = cache.raw_get::<Option<AnyUserData>>(self.id())? {
            return Ok(Value::UserData(v));
        }
        let v = match self.class() {
            "EditableImage" => lua.create_userdata(Image(self.clone()))?,
            "EditableMesh" => lua.create_userdata(Mesh(self.clone()))?,
            _ => return Err(err("Unknown editable object")),
        };
        cache.raw_set(self.id(), v.clone())?;
        Ok(Value::UserData(v))
    }
}
trait Handle: UserData + 'static {
    fn asset(&self) -> &Object;
    fn fields<F: UserDataFields<Self>>(fields: &mut F)
    where
        Self: Sized,
    {
        fields.add_meta_field("__type", "Object");
        for name in ["ClassName", "className"] {
            fields.add_field_method_get(name, |_, v| Ok(v.asset().class()));
        }
    }
    fn methods<M: UserDataMethods<Self>>(m: &mut M)
    where
        Self: Sized,
    {
        m.add_meta_method(MetaMethod::ToString, |_, v, ()| Ok(v.asset().class()));
        for name in ["IsA", "isA"] {
            m.add_method(name, |_, v, name: String| {
                Ok(name == "Object" || name == v.asset().class())
            });
        }
        m.add_method("GetPropertyChangedSignal", |lua, v, prop: String| {
            let asset = v.asset();
            if !matches!(prop.as_str(), "ClassName" | "className")
                && !matches!(
                    (asset.class(), prop.as_str()),
                    ("EditableImage", "Size") | ("EditableMesh", "FixedSize")
                )
            {
                return Err(err(format!(
                    "{prop} is not a valid member of {}",
                    asset.class()
                )));
            }
            let w = lua
                .app_data_ref::<WorldRef>()
                .ok_or_else(|| err("World released"))?
                .clone();
            asset.core().watched.set(true);
            signals::signal(lua, &w, asset.id(), &format!("property:{prop}"))
        });
        m.add_method("Destroy", |lua, v, ()| v.asset().destroy(lua));
    }
}
fn options(v: Option<&Value>) -> Result<Option<&Table>> {
    match v {
        Some(Value::Table(t)) => Ok(Some(t)),
        None | Some(Value::Nil) => Ok(None),
        _ => Err(err("Dictionary expected")),
    }
}
fn option(t: Option<&Table>, k: &str) -> Result<Value> {
    match t {
        Some(t) => t.raw_get(k),
        None => Ok(Value::Nil),
    }
}
fn vec2(v: Option<&Value>) -> Result<[f64; 2]> {
    if let Some(Value::UserData(u)) = v {
        if let Ok(p) = u.borrow::<Vector2>() {
            if p.x.is_finite() && p.y.is_finite() {
                return Ok([p.x, p.y]);
            }
        }
    }
    Err(err("Finite Vector2 expected"))
}
fn color(v: Option<&Value>) -> Result<[f32; 3]> {
    if let Some(Value::UserData(u)) = v {
        if let Ok(c) = u.borrow::<Color3>() {
            if c.r.is_finite() && c.g.is_finite() && c.b.is_finite() {
                return Ok([c.r as f32, c.g as f32, c.b as f32]);
            }
        }
    }
    Err(err("Finite Color3 expected"))
}
fn number(v: Option<&Value>) -> Result<f64> {
    match v {
        Some(Value::Number(n)) if n.is_finite() => Ok(*n),
        Some(Value::Integer(n)) => Ok(*n as f64),
        _ => Err(err("Finite number expected")),
    }
}
fn optional_enum(lua: &Lua, name: &str, v: Option<&Value>, def: i32) -> Result<i32> {
    match v {
        None | Some(Value::Nil) => Ok(def),
        _ => enums::cast_enum_arg(lua, name, v, 1),
    }
}
fn result(lua: &Lua, o: Option<Object>) -> Result<MultiValue> {
    Ok(MultiValue::from_vec(vec![match o {
        Some(o) => o.value(lua)?,
        None => Value::Nil,
    }]))
}
/// SurfaceAppearance content maps are set only at construction. URI maps
/// remain addresses; image maps retain their original, editable pixel store.
fn make_surface(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<MultiValue> {
    let maps = options(args.front())?.ok_or_else(|| err("Content dictionary expected"))?;
    let mut fields = serde_json::Map::new();
    for key in [
        "ColorMap",
        "MetalnessMap",
        "NormalMap",
        "RoughnessMap",
        "EmissiveMask",
    ] {
        let value: Value = maps.raw_get(key)?;
        if value == Value::Nil {
            continue;
        }
        let bad = || err(format!("{key} must be image Content"));
        let Value::UserData(u) = &value else {
            return Err(bad());
        };
        let content = misc_values::enc_content(u)?.ok_or_else(bad)?;
        if object_id(&content).is_some() {
            let asset = misc_values::local_asset(Some(&value), ctx)?;
            if asset.class() != "EditableImage"
                || asset
                    .core()
                    .payload
                    .try_borrow()
                    .map_or(true, |p| p.is_none())
            {
                return Err(bad());
            }
        }
        fields.insert(format!("{key}Content"), content);
    }
    let object = world::create_initialized_instance(
        lua,
        ctx,
        "SurfaceAppearance",
        None,
        Some(("SurfaceAppearance", fields)),
        None,
    )?;
    Ok(MultiValue::from_vec(vec![object]))
}

// Decode into the final opaque asset, with the same dimensions and device
// limits as a script-created image. No intermediate Lua pixel buffer.
pub(super) fn video_frame(lua: &Lua, ctx: &WorldRef, clip: &Json, hex: &str) -> Result<Value> {
    let dim = |field: &str| clip[field].as_f64()
        .filter(|v| v.fract() == 0. && (1.0..=1024.).contains(v)).map(|v| v as usize);
    let (Some(w), Some(h)) = (dim("Width"), dim("Height")) else { return Ok(Value::Nil) };
    let Some(asset) = Object::try_new(ctx, "EditableImage", w * h * 4, || {
        image::Pixels::from_video(w, h, hex).map(Payload::Image)
    }) else { return Ok(Value::Nil) };
    super::values::from_json(lua, &json!({"$content":{"source_type":3,"object_id":asset.id()}}))
}

fn data_model_content(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let src = misc_values::local_asset(args.front(), ctx)?;
    let mut copy = match src.class() {
        "EditableImage" => image::copy(lua, ctx, id, args)?,
        "EditableMesh" => mesh::copy(lua, ctx, id, args)?,
        _ => return Err(err("Expected an EditableMesh or EditableImage")),
    };
    let (code, content) = match Object::from_value(&copy.pop_front().unwrap_or(Value::Nil), ctx)? {
        None => (
            "StorageLimitExceeded",
            json!({"$content":{"source_type":0}}),
        ),
        Some(asset) => {
            let value = super::values::from_json(
                lua,
                &json!({"$content":{"source_type":3,"object_id":asset.id()}}),
            )?;
            return Ok(MultiValue::from_vec(vec![
                Value::UserData(enums::enum_item(lua, "CreateContentResult", "Success")?),
                value,
            ]));
        }
    };
    Ok(MultiValue::from_vec(vec![
        Value::UserData(enums::enum_item(lua, "CreateContentResult", code)?),
        super::values::from_json(lua, &content)?,
    ]))
}
fn async_asset_method(
    lua: &Lua,
    ctx: &WorldRef,
    class: &'static str,
    name: &'static str,
    method: world::Method,
) -> Result<Option<Value>> {
    // AssetService and WrapDeformer both expose CreateEditableMeshAsync.
    let key = format!("Rove.Editable.{class}");
    let module = match lua.named_registry_value::<Option<Table>>(&key)? {
        Some(t) => t,
        None => {
            let t = lua.create_table()?;
            lua.set_named_registry_value(&key, &t)?;
            t
        }
    };
    if !module.raw_get::<Value>(name)?.is_function() {
        let weak = Rc::downgrade(ctx);
        let run = lua.create_function(move |lua, mut args: MultiValue| {
            let ctx = weak.upgrade().ok_or_else(|| err("World released"))?;
            let id = args.pop_front()
                .and_then(|v| world::instance_id_in(&v, &ctx))
                .filter(|id| ctx.borrow().nodes.is_live(id) && world::is_a(&ctx, id, class))
                .ok_or_else(|| err(format!("Expected live {class}")))?;
            method(lua, &ctx, &id, args)
        })?;
        let body = lua.load(include_str!("editable/async.luau"))
            .set_name(name)
            .call::<mlua::Function>((name, run))?;
        module.raw_set(name, body)?;
    }
    super::engine_methods::yielding(lua, ctx, class, name, module)
}

pub(super) fn install(ctx: &WorldRef) {
    image::wireframe::install(ctx);
    mesh::wrap::install(ctx);
    async_asset!(ctx, "AssetService", "CreateDataModelContentAsync", data_model_content);
    async_asset!(ctx, "AssetService", "ComposeDecalAsync", image::compose);
    world::register_method(ctx, "AssetService", "GetComposedDecalLayers", image::get_layers);
    mesh::solids::install(ctx);
    async_asset!(ctx, "AssetService", "CreateSurfaceAppearanceAsync", make_surface);
    async_asset!(ctx, "AssetService", "CreateMeshPartAsync", mesh::make_part);
    world::register_method(ctx, "AssetService", "CreateEditableMesh", mesh::create);
    async_asset!(ctx, "AssetService", "CreateEditableMeshAsync", mesh::copy);
    world::register_method(ctx, "AssetService", "CreateEditableImage", image::create);
    async_asset!(ctx, "AssetService", "CreateEditableImageAsync", image::copy);
}
