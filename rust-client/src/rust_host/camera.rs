//! Perspective camera geometry and host-owned viewport state.
use super::{
    cframe::CFrameValue,
    values,
    world::{self, WorldRef},
};
use crate::input_bridge::{InputBridge, OwnerAction};
use mlua::{Lua, MultiValue, Value, Vector};
use serde_json::{json, Map, Value as Json};
use std::collections::{HashMap, HashSet};

fn error(message: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(message.into())
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Surface {
    size: [f64; 2],
    device: [f64; 4],
    core: [f64; 4],
}
impl Default for Surface {
    fn default() -> Self {
        Self {
            size: [1.; 2],
            device: [0.; 4],
            core: [0.; 4],
        }
    }
}
impl Surface {
    fn viewport(self) -> [f64; 2] {
        [
            self.size[0] - self.device[0] - self.device[2],
            self.size[1] - self.device[1] - self.device[3],
        ]
    }
    fn attached(self) -> bool {
        self.size[0] > self.core[0] + self.core[2] && self.size[1] > self.core[1] + self.core[3]
    }
    fn axis(self, mode: i32) -> f64 {
        match mode {
            1 => self.size[0].hypot(self.size[1]),
            2 => self.size[0].max(self.size[1]),
            _ => self.size[1],
        }
    }
    fn parse(value: &Json) -> Option<Self> {
        fn array<const N: usize>(value: &Json) -> Option<[f64; N]> {
            let a = value.as_array().filter(|a| a.len() == N)?;
            let mut result = [0.; N];
            for (out, value) in result.iter_mut().zip(a) {
                *out = value.as_f64()?;
            }
            Some(result)
        }
        Some(Self {
            size: array(&value["size"])?,
            device: array(&value["device_insets"])?,
            core: array(&value["core_insets"])?,
        })
    }
}

// No per-part overhead. Only cameras which have been active retain a surface.
#[derive(Clone, Default)]
pub(crate) struct CameraState {
    surfaces: HashMap<String, Surface>,
    motions: HashMap<String, Box<CameraMotion>>,
    projection: std::cell::RefCell<Option<Box<Projection>>>,
    /// The Camera this client made for itself because none had arrived from
    /// the server yet. Until initial replication completes, the place's own
    /// Workspace Camera replaces it when it arrives (see `adopt_received_camera`).
    made: Option<String>,
}

// One numeric entry per world, only after a successful camera query.
// No userdata or encoded CFrame survives here. Node writes advance the
// epoch; viewport receipts and actor synchronization invalidate separately.
#[derive(Clone)]
struct Projection {
    id: std::sync::Arc<str>,
    epoch: u64,
    sequence: u64,
    position: [f64; 3],
    rotation: [f64; 9],
    surface: Surface,
    focal: Lens,
    near: Option<f64>,
}
#[derive(Clone, Copy)]
enum Lens {
    Perspective([f64; 2]),
    Orthographic([f64; 2]), // pixels per stud on each axis, independent of depth
}
impl CameraState {
    // The fork receives current poses through its node graph. Only the
    // initiating VM should advance a motion and signal its completion.
    pub(super) fn fork_for_vm(&self) -> Self {
        Self { surfaces: self.surfaces.clone(), ..Self::default() }
    }

    pub(crate) fn sync_from_root(&mut self, root: &Self, local_namespace: &str) {
        self.projection.get_mut().take();
        let prefix = format!("{local_namespace}:");
        let local = self
            .surfaces
            .iter()
            .filter(|(id, _)| id.starts_with(&prefix) && !root.surfaces.contains_key(*id))
            .map(|(id, surface)| (id.clone(), *surface))
            .collect::<Vec<_>>();
        self.surfaces.clone_from(&root.surfaces);
        self.surfaces.extend(local);
    }
}

/// Both old viewport receipts and modern UI display updates feed the same
/// validated surface. Validate before applying any world-delta actions.
pub(crate) fn display_update(root: &Map<String, Json>) -> Result<Option<Json>, String> {
    let profile = if let Some(display) = root.get("display") {
        display.clone()
    } else if let Some(viewport) = root.get("viewport") {
        let object = viewport.as_object().ok_or("viewport must be an object")?;
        if object
            .keys()
            .any(|k| !["size", "device_safe_insets", "gui_inset"].contains(&k.as_str()))
        {
            return Err("unknown viewport field".into());
        }
        let device = object
            .get("device_safe_insets")
            .cloned()
            .unwrap_or(json!([0, 0, 0, 0]));
        let gui = object.get("gui_inset").cloned().unwrap_or(json!([0, 0]));
        let d = device
            .as_array()
            .filter(|a| a.len() == 4)
            .ok_or("invalid device safe insets")?;
        let g = gui
            .as_array()
            .filter(|a| a.len() == 2)
            .ok_or("invalid GUI inset")?;
        let number = |v: &Json| {
            v.as_f64()
                .filter(|n| n.is_finite() && *n >= 0.)
                .ok_or("invalid viewport inset")
        };
        json!({"size":object.get("size").ok_or("viewport requires size")?, "device_insets":device,
            "core_insets":[number(&d[0])?+number(&g[0])?,number(&d[1])?+number(&g[1])?,number(&d[2])?,number(&d[3])?]})
    } else {
        return Ok(None);
    };
    match InputBridge::plan_display(&profile).map_err(|e| e.to_string())? {
        OwnerAction::Display(display) => Ok(Some(display)),
        _ => unreachable!(),
    }
}

fn camera(ctx: &WorldRef, id: &str) -> mlua::Result<()> {
    // Roblox (checked): a destroyed Camera still projects, casts rays and takes
    // CFrame writes from its last CFrame (Doors calls these every frame on a
    // camera it has destroyed). Only a non-Camera is an error.
    // is_a already looks up the node and returns false for an unknown id.
    if !world::is_a(ctx, id, "Camera") {
        return Err(error("camera operation requires a live Camera"));
    }
    Ok(())
}
/// A headless session has no window manager, so no display update ever
/// arrives. Fall back to the same 1920x1080 surface the GUI layer uses, or
/// every ray/frustum calculation runs against a 1x1 viewport.
fn surface(ctx: &WorldRef, id: &str) -> Surface {
    if let Some(surface) = ctx.borrow().camera_state.surfaces.get(id).copied() {
        return surface;
    }
    let headless_no_display = {
        let w = ctx.borrow();
        w.snapshot.get("display").is_none() && w.snapshot.get("viewport").is_none()
    };
    if headless_no_display && is_current(ctx, id) {
        Surface {
            size: [1920., 1080.],
            device: [0.; 4],
            core: [0.; 4],
        }
    } else {
        Surface::default()
    }
}
fn scalar(ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<f64> {
    world::get_property(ctx, id, key)?
        .as_f64()
        .filter(|n| n.is_finite())
        .ok_or_else(|| error(format!("camera {key} requires a finite number")))
}
fn vertical(ctx: &WorldRef, id: &str) -> mlua::Result<f64> {
    let fov = scalar(ctx, id, "FieldOfView")?;
    if !(1. ..=120.).contains(&fov) {
        return Err(error("camera FieldOfView must be in 1..120"));
    }
    Ok(fov)
}
fn mode_value(value: &Json) -> mlua::Result<i32> {
    if let Some(item) = value.get("$enum") {
        if item.get("type").and_then(Json::as_str) != Some("FieldOfViewMode") {
            return Err(error("FieldOfViewMode expects its own EnumItem"));
        }
    }
    let mode = value
        .as_i64()
        .or_else(|| value.get("$enum").and_then(|v| v.get("value")).and_then(Json::as_i64));
    match mode {
        Some(v @ 0..=2) => Ok(v as i32),
        _ => Err(error("invalid FieldOfViewMode")),
    }
}
fn mode(ctx: &WorldRef, id: &str) -> mlua::Result<i32> {
    match world::get_property(ctx, id, "FieldOfViewMode") {
        Ok(value) => mode_value(&value),
        Err(e) => {
            if ctx.borrow().nodes.server_owned(id) == Some(false) {
                Ok(0)
            } else {
                Err(e)
            }
        }
    }
}
fn mode_json(mode: i32) -> Json {
    let name = ["Vertical", "Diagonal", "MaxAxis"][mode as usize];
    json!({"$enum":{"type":"FieldOfViewMode","name":name,"value":mode}})
}
fn fov_fields(fov: f64, surface: Surface) -> Map<String, Json> {
    let tangent = (fov.to_radians() / 2.).tan();
    [
        ("FieldOfView", fov),
        // A real client squares the diagonal's tangent instead of taking it:
        // tan(D/2) = tan(V/2)^2 + tan(H/2)^2. FieldOfView 70 reads 88.877 on
        // a 1x1 viewport and 123.27 on a 1000x600 one (read on a real 0.751
        // client, 23 Dec 2026), where the true diagonal is 89.438 and 107.38.
        (
            "DiagonalFieldOfView",
            (tangent * surface.axis(1) / surface.size[1])
                .powi(2)
                .atan()
                .to_degrees()
                * 2.,
        ),
        (
            "MaxAxisFieldOfView",
            (tangent * surface.axis(2) / surface.size[1])
                .atan()
                .to_degrees()
                * 2.,
        ),
    ]
    .into_iter()
    .map(|(key, value)| (key.into(), json!(value)))
    .collect()
}

pub(crate) fn refresh(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    initialize_client_camera(lua, ctx)?;
    let changes = update_surface(ctx, &[])?;
    world::pose_events(lua, ctx, changes)
}

pub(crate) fn refresh_after_delta(
    lua: &Lua,
    ctx: &WorldRef,
    delta: &Json,
    before: CameraObservation,
) -> mlua::Result<()> {
    initialize_client_camera(lua, ctx)?;
    adopt_received_camera(lua, ctx)?;
    let actions = delta
        .get("actions")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter(|a| a.get("sequence").and_then(Json::as_u64).unwrap_or(0) > before.sequence)
        .collect::<Vec<_>>();
    let supplied = actions
        .iter()
        .filter_map(|a| {
            let fields = a.get("fields").or_else(|| a.get("node").and_then(|v| v.get("properties")));
            let key = a
                .get("property")
                .or_else(|| a.get("key"))
                .and_then(Json::as_str);
            if fields.is_some_and(|f| f.get("FieldOfView").is_some()) || key == Some("FieldOfView")
            {
                a.get("id")
                    .or_else(|| a.get("node").and_then(|v| v.get("id")))
                    .and_then(Json::as_str)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    let changes = update_surface(ctx, &supplied)?;
    publish_observed(lua, ctx, before, changes, |id, key| {
        actions.iter().any(|a| {
            a.get("id").and_then(Json::as_str) == Some(id)
                && (a.get("fields").is_some_and(|f| f.get(key).is_some())
                    || a.get("property")
                        .or_else(|| a.get("key"))
                        .and_then(Json::as_str)
                        == Some(key))
        })
    })
}

// CurrentCamera is client-owned; the server does not have to replicate one.
// Bootstrap it when Workspace first arrives, preserving any explicit camera
// reference (including references whose target has not arrived yet).
fn initialize_client_camera(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    create_client_camera(lua, ctx, false)
}

// Roblox (checked on a server): after `CurrentCamera = nil` or destroying the current
// camera, CurrentCamera reads nil / the dead camera until the engine assigns a new
// Camera in the Workspace a frame later. A camera outside the Workspace (unparented,
// in a Folder or a ViewportFrame) stays current. A reference to a camera that has not
// arrived yet is left alone.
fn create_client_camera(lua: &Lua, ctx: &WorldRef, replace_lost: bool) -> mlua::Result<()> {
    let workspace = ctx.borrow().services.get("Workspace").cloned();
    let Some(workspace) = workspace else { return Ok(()); };
    if let Ok(current) = world::get_property(ctx, &workspace, "CurrentCamera") {
        let lost = match current.get("$ref").and_then(Json::as_str) {
            Some(id) => {
                let w = ctx.borrow();
                w.nodes.parent(id).is_some() && !w.nodes.is_live(id)
            }
            None => current.is_null(),
        };
        if !replace_lost || !lost || !ctx.borrow().nodes.is_live(&workspace) {
            return Ok(());
        }
    }
    if !world::is_a(ctx, &workspace, "Workspace") {
        return Ok(());
    }
    // A real 0.751 client renders with the Camera the place saved in its
    // Workspace, which the server replicates: workspace has exactly one
    // Camera, "Workspace.Camera", the first descendant of workspace, and it
    // is CurrentCamera (read on a real 0.751 client, 23 Dec 2026, Work at a
    // Pizza Place). Only a place without one gets a camera of the client's
    // own. Replacing a lost camera still makes a new one (see above).
    if !replace_lost {
        if let Some(received) = workspace_camera(ctx, &workspace, None) {
            pin_client_camera_type(ctx, &received, None)?;
            let reference = json!({"$ref": received});
            return world::set_property(lua, ctx, &workspace, "CurrentCamera", reference);
        }
    }
    let camera = world::create_instance(lua, ctx, "Camera", Some(&workspace))?;
    let camera_id = world::instance_id(&camera).ok_or_else(|| error("camera id missing"))?;
    pin_client_camera_type(ctx, &camera_id, None)?;
    if !replace_lost && !world::uses_actor_namespace(ctx) {
        ctx.borrow_mut().camera_state.made = Some(camera_id.clone());
    }
    let reference = values::to_json(lua, &camera)?;
    world::set_property(lua, ctx, &workspace, "CurrentCamera", reference)
}

/// CameraType is a client-only enum that never appears in replication; the
/// engine starts in Custom and scripts switch it. Pin it (or the value the
/// client's previous camera held) so reads and writes both work without a
/// snapshot value. A value the world already holds for this camera stays.
fn pin_client_camera_type(ctx: &WorldRef, id: &str, carried: Option<Json>) -> mlua::Result<()> {
    if carried.is_none() && world::stored_property(ctx, id, "CameraType").is_some() {
        return Ok(());
    }
    let value = carried.unwrap_or_else(|| json!({"$enum":{"type":"CameraType","name":"Custom","value":5}}));
    world::set_engine_property(ctx, id, "CameraType", value, None)
}

/// The first live Camera child of the Workspace, other than `except`.
fn workspace_camera(ctx: &WorldRef, workspace: &str, except: Option<&str>) -> Option<String> {
    let w = ctx.borrow();
    w.first_child_where(workspace, |entry| {
        entry.class_name() == "Camera" && !entry.destroyed() && Some(entry.id()) != except
    })
}

/// Client state Rove's own camera carries over to the place's camera when
/// that one arrives later: what the client's camera scripts set (a real
/// client's camera scripts overwrite the received server values the same way
/// once they run).
const CARRIED_CAMERA_STATE: &[&str] = &[
    "CameraType", "CameraSubject", "CFrame", "Focus", "FieldOfView", "FieldOfViewMode",
    "HeadLocked", "HeadScale", "VRTiltAndRollEnabled",
];

/// During the join the client may bootstrap a camera of its own before the
/// place's Workspace Camera arrives. When it does arrive (before initial
/// replication completes, and while Rove's camera is still current and in
/// the Workspace), retarget CurrentCamera to it and destroy the client's own,
/// so scripts see the single Camera a real client has. CurrentCamera fires
/// Changed like any reassignment; the old camera's own Destroying,
/// ChildRemoved and DescendantRemoving fire as for any Destroy.
fn adopt_received_camera(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    let Some(made) = ctx.borrow().camera_state.made.clone() else { return Ok(()) };
    if world::uses_actor_namespace(ctx) {
        return Ok(());
    }
    let (workspace, still_current, complete) = {
        let w = ctx.borrow();
        let Some(workspace) = w.services.get("Workspace").cloned() else { return Ok(()) };
        let complete = w.snapshot.get("initial_replication_complete").and_then(Json::as_bool) == Some(true);
        let current = world::is_current_camera(&w, &made)
            && w.nodes.is_live(&made)
            && w.nodes.parent(&made).flatten().as_deref() == Some(workspace.as_str());
        (workspace, current, complete)
    };
    // Once a script picks another camera, moves this one or the join
    // completes, the client's camera is simply the current camera.
    if !still_current || complete {
        ctx.borrow_mut().camera_state.made = None;
        return Ok(());
    }
    let received = {
        let w = ctx.borrow();
        w.first_child_where(&workspace, |entry| {
            entry.class_name() == "Camera" && !entry.destroyed() && entry.server_owned() && entry.id() != made
        })
    };
    let Some(received) = received else { return Ok(()) };
    ctx.borrow_mut().camera_state.made = None;
    for &key in CARRIED_CAMERA_STATE {
        let Some(value) = world::stored_parts(&ctx.borrow(), &made, key).0 else { continue };
        if key == "CameraType" {
            pin_client_camera_type(ctx, &received, Some(value))?;
        } else {
            world::set_engine_property(ctx, &received, key, value, None)?;
        }
    }
    pin_client_camera_type(ctx, &received, None)?;
    {
        let mut w = ctx.borrow_mut();
        w.camera_state.motions.remove(&made);
        w.camera_state.surfaces.remove(&made);
    }
    world::set_property(lua, ctx, &workspace, "CurrentCamera", json!({"$ref": received}))?;
    world::destroy_instance(lua, ctx, &made)
}

/// Called once a frame (outside Actor VMs): a CurrentCamera set to nil or destroyed is
/// replaced by a new Workspace camera, as the Roblox engine does a frame later.
pub(crate) fn ensure_current_camera(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    create_client_camera(lua, ctx, true)
}

fn update_surface(ctx: &WorldRef, supplied_fov: &[&str]) -> mlua::Result<Vec<(String, String)>> {
    let (current, display) = {
        let w = ctx.borrow();
        w.camera_state.projection.borrow_mut().take();
        let Some(workspace) = w.services.get("Workspace").cloned() else {
            return Ok(vec![]);
        };
        let display = w.snapshot.get("display").and_then(Surface::parse);
        drop(w);
        let current = world::get_property(ctx, &workspace, "CurrentCamera")
            .ok()
            .and_then(|v| v.get("$ref").and_then(Json::as_str).map(str::to_owned));
        (current, display)
    };
    // Prune only retained cameras, not every node in a large received world.
    {
        let mut w = ctx.borrow_mut();
        let dead = w
            .camera_state
            .surfaces
            .keys()
            .chain(w.camera_state.motions.keys())
            .filter(|id| !w.nodes.is_live(id))
            .cloned()
            .collect::<Vec<_>>();
        for id in dead {
            w.camera_state.surfaces.remove(&id);
            w.camera_state.motions.remove(&id);
        }
    }
    let (Some(id), Some(next)) = (current, display.filter(|d| d.attached())) else {
        return Ok(vec![]);
    };
    // The engine's own display bookkeeping is for live cameras only (scripts
    // may still use a destroyed one, see `camera`).
    if camera(ctx, &id).is_err() || !ctx.borrow().nodes.is_live(&id) {
        return Ok(vec![]);
    }
    let before = surface(ctx, &id);
    if before == next {
        // An active 1x1 surface still counts as initialized. Otherwise the
        // next resize of a received camera looks like its first activation.
        ctx.borrow_mut()
            .camera_state
            .surfaces
            .entry(id)
            .or_insert(next);
        return Ok(vec![]);
    }
    let imported = {
        let w = ctx.borrow();
        !w.camera_state.surfaces.contains_key(&id) && w.nodes.server_owned(&id) == Some(true)
    };
    let old_fov = vertical(ctx, &id).ok();
    let adjusted = match (mode(ctx, &id), old_fov) {
        (Ok(m @ 1..=2), Some(fov)) if !imported && !supplied_fov.contains(&id.as_str()) => {
            let tangent = (fov.to_radians() / 2.).tan() * before.axis(m) / before.size[1];
            Some((tangent * next.size[1] / next.axis(m)).atan().to_degrees() * 2.)
        }
        _ => None,
    };
    let fields = adjusted
        .or(old_fov)
        .map(|f| fov_fields(f.clamp(1., 120.), next));
    let old_fields = old_fov.map(|f| fov_fields(f, before));
    let mut changes = Vec::new();
    if let Some(fields) = fields {
        for (key, value) in fields {
            if old_fields.as_ref().and_then(|f| f.get(&key)) != Some(&value) {
                world::bump_local_revision(ctx, &id)?;
                ctx.borrow_mut()
                    .nodes
                    .get_mut(&id)
                    .unwrap()
                    .local_overrides
                    .insert(key.clone(), value);
                changes.push((id.clone(), key));
            }
        }
    }
    ctx.borrow_mut()
        .camera_state
        .surfaces
        .insert(id.clone(), next);
    if before.viewport() != next.viewport() {
        changes.push((id, "ViewportSize".into()));
    }
    Ok(changes)
}

pub(crate) struct CameraObservation {
    sequence: u64,
    cameras: Vec<(String, Surface, Option<f64>)>,
}
/// Surface viewport size for a camera, used by PlayerMouse.ViewSizeX/Y.
pub(crate) fn viewport_size(ctx: &WorldRef, id: &str) -> [f64; 2] {
    surface(ctx, id).viewport()
}
/// Stable accessor for the client-owned CurrentCamera.
pub(crate) fn current_camera(ctx: &WorldRef) -> Option<String> {
    current(ctx)
}
fn current(ctx: &WorldRef) -> Option<String> {
    let w = ctx.borrow();
    let workspace = w.services.get("Workspace")?;
    world::get_property_from_world(&w, workspace, "CurrentCamera")
        .ok()?
        .get("$ref")?
        .as_str()
        .map(str::to_owned)
}

/// The client's active camera is normally a local override, even on a
/// received Workspace. Re-read the reference on every headless projection
/// without cloning its JSON object, workspace id or camera id.
fn is_current(ctx: &WorldRef, id: &str) -> bool {
    world::is_current_camera(&ctx.borrow(), id)
}
fn observe(ctx: &WorldRef, extra: impl IntoIterator<Item = String>) -> CameraObservation {
    observe_where(ctx, extra, |_| true)
}
fn observe_where(
    ctx: &WorldRef,
    extra: impl IntoIterator<Item = String>,
    keep: impl Fn(&str) -> bool,
) -> CameraObservation {
    let mut ids = ctx
        .borrow()
        .camera_state
        .surfaces
        .keys()
        .cloned()
        .collect::<HashSet<_>>();
    ids.extend(current(ctx));
    ids.extend(extra);
    CameraObservation {
        sequence: ctx.borrow().sequence,
        cameras: ids
            .into_iter()
            .filter(|id| keep(id) && camera(ctx, id).is_ok())
            .map(|id| {
                let surface = surface(ctx, &id);
                let fov = vertical(ctx, &id).ok();
                (id, surface, fov)
            })
            .collect(),
    }
}
pub(crate) fn observe_delta(ctx: &WorldRef, delta: &Json) -> CameraObservation {
    let extra = delta
        .get("actions")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .flat_map(|a| {
            let lens_changed = a
                .get("fields")
                .is_some_and(|f| f.get("FieldOfView").is_some())
                || a.get("property")
                    .or_else(|| a.get("key"))
                    .and_then(Json::as_str)
                    == Some("FieldOfView");
            [
                lens_changed.then(|| a.get("id")).flatten(),
                a.pointer("/fields/CurrentCamera/$ref"),
                a.get("value").and_then(|v| v.get("$ref")),
            ]
        })
        .flatten()
        .filter_map(Json::as_str)
        .map(str::to_owned);
    observe(ctx, extra)
}
/// The cameras an Actor VM can see change during a refresh from root. Only cameras
/// with a listener in that VM (`listened`) are observed: the comparison only feeds
/// their property events, and observing every camera on each refresh of each Actor
/// was a quarter of the VM thread with busy Actors.
pub(crate) fn observe_actor(
    ctx: &WorldRef,
    root: &WorldRef,
    listened: &std::collections::HashSet<std::sync::Arc<str>>,
) -> CameraObservation {
    if listened.is_empty() {
        return CameraObservation { sequence: ctx.borrow().sequence, cameras: Vec::new() };
    }
    let extra = root
        .borrow()
        .camera_state
        .surfaces
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    observe_where(ctx, extra.into_iter().chain(current(root)), |id| listened.contains(id))
}
pub(crate) fn refresh_after_actor_sync(
    lua: &Lua,
    ctx: &WorldRef,
    before: CameraObservation,
    journal: &[Json],
) -> mlua::Result<()> {
    let changes = update_surface(ctx, &[])?;
    publish_observed(lua, ctx, before, changes, |id, key| {
        journal.iter().any(|row| {
            row.get("id").and_then(Json::as_str) == Some(id)
                && row.get("property").and_then(Json::as_str) == Some(key)
        })
    })
}

fn publish_observed(
    lua: &Lua,
    ctx: &WorldRef,
    before: CameraObservation,
    mut changes: Vec<(String, String)>,
    already_reported: impl Fn(&str, &str) -> bool,
) -> mlua::Result<()> {
    for (id, old, old_fov) in before.cameras {
        if camera(ctx, &id).is_err() || !ctx.borrow().nodes.is_live(&id) {
            continue;
        }
        let next = surface(ctx, &id);
        if old.viewport() != next.viewport() {
            changes.push((id.clone(), "ViewportSize".into()));
        }
        if let (Some(old_fov), Ok(new_fov)) = (old_fov, vertical(ctx, &id)) {
            let old_fields = fov_fields(old_fov, old);
            for (key, value) in fov_fields(new_fov, next) {
                if old_fields.get(&key) != Some(&value) {
                    changes.push((id.clone(), key));
                }
            }
        }
    }
    changes.sort_unstable();
    changes.dedup();
    changes.retain(|(id, key)| !already_reported(id, key));
    // Derived changes are local engine state, not outbound game writes. Commit
    // the complete surface and lens before publishing any of these callbacks.
    world::pose_events(lua, ctx, changes)
}

pub(super) fn frame(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<CFrameValue> {
    // Packed overrides contain only full numeric matrices. Match the Lua
    // codec's float32 rounding, without materializing a JSON tree and a
    // temporary userdata per query. Keep wire encodings on the codec path.
    if let Some((position, rotation)) =
        world::local_fields(&ctx.borrow(), id).and_then(|d| d.packed_frame())
    {
        let cf = CFrameValue::new(position, rotation).to_f32();
        validate_frame(&cf)?;
        return Ok(cf);
    }
    let value = values::from_json(lua, &world::get_property(ctx, id, "CFrame")?)?;
    let Value::UserData(value) = value else {
        return Err(error("camera requires a CFrame"));
    };
    let cf = super::cframe::userdata_value(&value)?;
    validate_frame(&cf)?;
    Ok(cf)
}
fn validate_frame(cf: &CFrameValue) -> mlua::Result<()> {
    if !cf.rotation_known
        || cf
            .position
            .iter()
            .chain(&cf.rotation)
            .any(|v| !v.is_finite() || v.abs() > f32::MAX as f64)
    {
        return Err(error("camera requires a complete finite CFrame"));
    }
    for i in 0..3 {
        for j in 0..3 {
            let dot = (0..3)
                .map(|k| cf.rotation[k * 3 + i] * cf.rotation[k * 3 + j])
                .sum::<f64>();
            if (dot - if i == j { 1. } else { 0. }).abs() > 2e-4 {
                return Err(error("camera rotation must be orthonormal"));
            }
        }
    }
    let r = cf.rotation;
    let determinant = r[0] * (r[4] * r[8] - r[5] * r[7]) - r[1] * (r[3] * r[8] - r[5] * r[6])
        + r[2] * (r[3] * r[7] - r[4] * r[6]);
    if determinant < 0. {
        return Err(error("camera rotation must be right handed"));
    }
    Ok(())
}
fn rotate(r: [f64; 9], v: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| (0..3).map(|j| r[i * 3 + j] * v[j]).sum())
}

/// A local Camera defaults to perspective. If it hasn't selected another
/// projection and uses unit stretch, its two numeric fields are the whole
/// lens. Borrow them together; don't decode the default ProjectionType enum
/// and look up reflection metadata on every pixel. Re-read on each call so
/// changes made between queries in one frame are immediately visible.
fn local_perspective_fov(ctx: &WorldRef, id: &str) -> Option<f64> {
    let w = ctx.borrow();
    if w.nodes.server_owned(id)? {
        return None;
    }
    let node = w.nodes.peek(id)?;
    if node.class_name != "Camera" || node.projected.is_some() {
        return None;
    }
    let read = |key: &str| node.local_overrides.get(key).or_else(|| node.properties.get(key));
    if read("ProjectionType").is_some() || read("ViewStretch")?.as_f64()? != 1. {
        return None;
    }
    read("FieldOfView")?.as_f64().filter(|v| (1. ..=120.).contains(v))
}

fn stretched_axes(scale: f64, stretch: f64, [w, h]: [f64; 2], axis: i64) -> [f64; 2] {
    if stretch == 1. {
        return [scale; 2];
    }
    match axis {
        1 => [scale, scale * stretch],
        2 => {
            // Keep the corner-to-corner span fixed in view space while
            // changing the ratio of horizontal to vertical pixel density.
            let y = scale * (w / stretch).hypot(h) / w.hypot(h);
            [y * stretch, y]
        }
        3 if w > h => [scale, scale * stretch],
        _ => [scale * stretch, scale],
    }
}

fn lens(ctx: &WorldRef, id: &str, vp: Surface) -> mlua::Result<Lens> {
    let focal = |fov: f64| vp.size[1] / (2. * (fov.to_radians() / 2.).tan());
    if let Some(fov) = local_perspective_fov(ctx, id) {
        return Ok(Lens::Perspective([focal(fov); 2]));
    }
    let stretch = scalar(ctx, id, "ViewStretch")?;
    if stretch <= 0. {
        return Err(error("camera ViewStretch must be positive"));
    }
    let code = |v: &Json| v.as_i64().or_else(|| v["$enum"]["value"].as_i64());
    if let Ok(kind) = world::get_property(ctx, id, "ProjectionType") {
        match code(&kind) {
            Some(0) => {}
            Some(1) => {
                let size = scalar(ctx, id, "OrthographicSize")?;
                let [width, height] = vp.size;
                let axis = code(&world::get_property(ctx, id, "OrthographicMode")?).unwrap_or(-1);
                let span = match axis {
                    0 => height,
                    1 => width,
                    2 => width.hypot(height),
                    3 => width.max(height),
                    _ => return Err(error("invalid OrthographicMode")),
                };
                let scale = span / size;
                if scale <= 0. || !scale.is_finite() {
                    return Err(error("invalid orthographic camera scale"));
                }
                return Ok(Lens::Orthographic(stretched_axes(scale, stretch, vp.size, axis)));
            }
            _ => return Err(error("invalid ProjectionType")),
        }
    }
    let f = focal(vertical(ctx, id)?);
    if stretch == 1. {
        return Ok(Lens::Perspective([f, f]));
    }
    let axis = match mode(ctx, id)? {
        1 => 2, // Diagonal
        2 => 3, // MaxAxis
        _ => 0,
    };
    Ok(Lens::Perspective(stretched_axes(f, stretch, vp.size, axis)))
}
fn projection(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    ray: bool,
) -> mlua::Result<(CFrameValue, Surface, Lens, Option<f64>)> {
    let (epoch, sequence) = {
        let w = ctx.borrow();
        let cache = w.camera_state.projection.borrow();
        if let Some(p) = cache.as_deref().filter(|p| {
            p.epoch == w.nodes.epoch() && p.sequence == w.sequence && p.id.as_ref() == id
        }) {
            return Ok((CFrameValue::new(p.position, p.rotation), p.surface, p.focal, p.near));
        }
        (w.nodes.epoch(), w.sequence)
    };
    // Preserve the original order of errors. Projecting a point does
    // not need the near plane, and validates the pose before the lens.
    let (cf, vp, focal) = if ray {
        let vp = surface(ctx, id);
        let focal = lens(ctx, id, vp)?;
        (frame(lua, ctx, id)?, vp, focal)
    } else {
        let cf = frame(lua, ctx, id)?;
        let vp = surface(ctx, id);
        (cf, vp, lens(ctx, id, vp)?)
    };
    let w = ctx.borrow();
    if w.nodes.epoch() == epoch && w.sequence == sequence {
        if let Some(id) = w.nodes.shared_id(id) {
            let next = Projection {
                id, epoch, sequence, position: cf.position, rotation: cf.rotation,
                surface: vp, focal, near: None,
            };
            let mut cache = w.camera_state.projection.borrow_mut();
            if let Some(slot) = cache.as_deref_mut() {
                *slot = next;
            } else {
                *cache = Some(Box::new(next));
            }
        }
    }
    Ok((cf, vp, focal, None))
}

fn project(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
    screen: bool,
) -> mlua::Result<MultiValue> {
    camera(ctx, id)?;
    if args.len() != 1 {
        return Err(error("camera projection expects one Vector3"));
    }
    let Value::Vector(p) = args[0] else {
        return Err(error("camera projection expects a Vector3"));
    };
    let p = [p.x() as f64, p.y() as f64, p.z() as f64];
    if p.iter().any(|n| !n.is_finite()) {
        return Err(error("world point must be finite"));
    }
    let (cf, vp, focal, _) = projection(lua, ctx, id, false)?;
    let ([x, y, depth], on_screen) = projected_point(&cf, vp, focal, p);
    let inset = if screen { vp.core } else { vp.device };
    Ok(MultiValue::from_vec(vec![
        Value::Vector(Vector::new(
            (x - inset[0]) as f32,
            (y - inset[1]) as f32,
            depth as f32,
        )),
        Value::Boolean(on_screen),
    ]))
}

pub(super) fn overlay_projection(lua: &Lua, ctx: &WorldRef)
    -> Option<impl Fn([f64; 3]) -> Option<([f64; 2], f64)>> {
    let (cf, vp, lens, _) = projection(lua, ctx, &current(ctx)?, false).ok()?;
    Some(move |point| {
        let ([x, y, _], visible) = projected_point(&cf, vp, lens, point);
        visible.then(|| {
            let distance = (0..3).map(|i| (point[i] - cf.position[i]).powi(2)).sum::<f64>().sqrt();
            ([x, y], distance)
        })
    })
}

fn projected_point(cf: &CFrameValue, vp: Surface, focal: Lens, p: [f64; 3]) -> ([f64; 3], bool) {
    let v = std::array::from_fn::<_, 3, _>(|i| p[i] - cf.position[i]);
    let local = std::array::from_fn::<_, 3, _>(|i| {
        (0..3).map(|j| cf.rotation[j * 3 + i] * v[j]).sum::<f64>()
    });
    let depth = -local[2];
    let (dx, dy) = match focal {
        Lens::Perspective([fx, fy]) => (fx * local[0] / depth, fy * local[1] / depth),
        Lens::Orthographic([sx, sy]) => (sx * local[0], sy * local[1]),
    };
    let x = vp.size[0] / 2. + dx;
    let y = vp.size[1] / 2. - dy;
    // tan(pi/4) can land one ulp below 1. Don't reject an exact frustum
    // boundary because of f64 roundoff; this is much smaller than a pixel.
    let roundoff = 16. * f64::EPSILON * vp.size[0].max(vp.size[1]).max(1.);
    let on_screen = depth > 0.
        && x >= vp.device[0] - roundoff
        && y >= vp.device[1] - roundoff
        && x <= vp.size[0] - vp.device[2] + roundoff
        && y <= vp.size[1] - vp.device[3] + roundoff;
    ([x, y, depth], on_screen)
}
/// Build a world-space ray from a viewport/screen point. Shared with local
/// mouse picking used by VirtualUser and Player:GetMouse().
pub(crate) fn screen_ray(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    point: [f64; 2],
    screen: bool,
) -> mlua::Result<([f64; 3], [f64; 3])> {
    camera(ctx, id)?;
    let (cf, vp, focal, near) = projection(lua, ctx, id, true)?;
    let inset = if screen { vp.core } else { vp.device };
    let x = point[0] + inset[0];
    let y = point[1] + inset[1];
    let dx = x - vp.size[0] / 2.;
    let dy = vp.size[1] / 2. - y;
    let mut start = cf.position;
    let mut direction = match focal {
        Lens::Perspective([fx, fy]) => rotate(cf.rotation, [dx / fx, dy / fy, -1.]),
        Lens::Orthographic([sx, sy]) => {
            let offset = rotate(cf.rotation, [dx / sx, dy / sy, 0.]);
            start = std::array::from_fn(|i| start[i] + offset[i]);
            [-cf.rotation[2], -cf.rotation[5], -cf.rotation[8]]
        }
    };
    let length = direction[0].hypot(direction[1]).hypot(direction[2]);
    if !length.is_finite() || length == 0. {
        return Err(error("camera ray has no finite direction"));
    }
    direction.iter_mut().for_each(|n| *n /= length);
    let forward = -(direction[0] * cf.rotation[2]
        + direction[1] * cf.rotation[5]
        + direction[2] * cf.rotation[8]);
    let near = if let Some(near) = near {
        near
    } else {
        let near = scalar(ctx, id, "NearPlaneZ")?;
        let w = ctx.borrow();
        let mut cache = w.camera_state.projection.borrow_mut();
        if let Some(p) = cache.as_deref_mut().filter(|p| {
            p.epoch == w.nodes.epoch() && p.sequence == w.sequence && p.id.as_ref() == id
        }) {
            p.near = Some(near);
        }
        near
    };
    if near > 0. || forward <= 0. {
        return Err(error("invalid camera near plane"));
    }
    let origin = std::array::from_fn::<_, 3, _>(|i| start[i] - (near / forward) * direction[i]);
    if origin
        .iter()
        .chain(&direction)
        .any(|n| !n.is_finite() || n.abs() > f32::MAX as f64)
    {
        return Err(error("camera ray exceeds finite Vector3 range"));
    }
    Ok((origin, direction))
}

fn point_to_ray(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
    screen: bool,
) -> mlua::Result<MultiValue> {
    if !(2..=3).contains(&args.len()) {
        return Err(error("camera ray expects x, y and optional depth"));
    }
    let number = |v: &Value| -> mlua::Result<f64> {
        let n = match v {
            Value::Integer(n) => *n as f64,
            Value::Number(n) => *n,
            _ => return Err(error("ray coordinates must be numbers")),
        };
        if !n.is_finite() {
            return Err(error("ray coordinates must be finite"));
        }
        Ok(n)
    };
    let x = number(&args[0])?;
    let y = number(&args[1])?;
    let (mut origin, direction) = screen_ray(lua, ctx, id, [x, y], screen)?;
    if args.len() == 3 && !matches!(args[2], Value::Nil) {
        let depth = number(&args[2])?;
        for i in 0..3 {
            origin[i] += depth * direction[i];
        }
    }
    // screen_ray already checked both vectors. An optional depth may
    // still overflow the origin; preserve the codec's exact errors there.
    let ray = if origin.iter().all(|n| n.is_finite() && n.abs() <= f32::MAX as f64) {
        Value::UserData(lua.create_userdata(super::misc_values::Ray {
            origin: origin.map(|n| n as f32),
            direction: direction.map(|n| n as f32),
        })?)
    } else {
        values::from_json(lua, &json!({"$ray":[origin,direction]}))?
    };
    Ok(MultiValue::from_vec(vec![ray]))
}

fn set_lens(lua: &Lua, ctx: &WorldRef, id: &str, key: &str, value: Value) -> mlua::Result<bool> {
    if !world::is_a(ctx, id, "Camera") {
        return Ok(false);
    }
    camera(ctx, id)?;
    let vp = surface(ctx, id);
    let mut fields = if key == "FieldOfViewMode" {
        let m = mode_value(&values::to_json(lua, &value)?)?;
        let mut fields = fov_fields(vertical(ctx, id)?, vp);
        fields.insert(key.into(), mode_json(m));
        fields
    } else {
        let n = match value {
            Value::Integer(n) => n as f64,
            Value::Number(n) => n,
            _ => return Err(error("field of view expects a number")),
        };
        if !n.is_finite() {
            return Err(error("field of view must be finite"));
        }
        let fov = if key == "FieldOfView" {
            n.clamp(1., 120.)
        } else {
            let axis = if key == "DiagonalFieldOfView" { 1 } else { 2 };
            let mut tangent = (n.clamp(1., 179.).to_radians() / 2.).tan();
            // The inverse of the diagonal read above (its tangent squared),
            // so a written DiagonalFieldOfView reads back. The real client's
            // setter itself was not measured.
            if key == "DiagonalFieldOfView" {
                tangent = tangent.sqrt();
            }
            (tangent * vp.size[1] / vp.axis(axis)).atan().to_degrees() * 2.
        };
        fov_fields(fov.clamp(1., 120.), vp)
    };
    let changes = world::apply_pose_batch(
        ctx,
        [world::PoseWrite {
            id: id.into(),
            fields: std::mem::take(&mut fields),
        }],
        false,
    )?;
    world::pose_events(lua, ctx, changes)?;
    Ok(true)
}

/// An explicit subject can belong to another player. Automatic selection
/// only follows the current local character, including during streaming,
/// and only on workspace.CurrentCamera.
fn camera_subject(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<Value>> {
    if !world::is_a(ctx, id, "Camera") {
        return Ok(None);
    }
    let w = ctx.borrow();
    if let Ok(value) = world::get_property_from_world(&w, id, "CameraSubject") {
        if let Some(target) = value.get("$ref").and_then(Json::as_str) {
            if w.nodes.is_live(target) {
                return world::instance(lua, ctx, target).map(Some);
            }
        }
    }
    // Only the client's own camera (workspace.CurrentCamera) follows the
    // local character; any other camera, such as a ViewportFrame's, reads
    // nil until a script sets it (read on a real 0.751 client, 23 Dec 2026).
    if !world::is_current_camera(&w, id) {
        return Ok(Some(Value::Nil));
    }
    // Player.Character already resolves a missing reference by name, but
    // respects an explicit nil. A second name lookup would undo a despawn.
    let subject = super::services::live_local_player(&w)
        .and_then(|player| world::get_property_from_world(&w, player, "Character").ok())
        .and_then(|value| {
            let rig = value.get("$ref")?.as_str()?;
            if !w.nodes.is_live(rig) { return None; }
            w.first_child_of_class(rig, "Humanoid")
        });
    drop(w);
    match subject {
        Some(id) => world::instance(lua, ctx, &id).map(Some),
        None => Ok(Some(Value::Nil)),
    }
}

const IDENTITY_ROT: [f64; 9] = [1., 0., 0., 0., 1., 0., 0., 0., 1.];
const CAMERA_TYPES: [&str; 8] = [
    "Fixed",
    "Attach",
    "Watch",
    "Track",
    "Follow",
    "Custom",
    "Scriptable",
    "Orbital",
];
const MAX_CAST_POINTS: usize = 1024;
const MAX_IGNORE_INSTANCES: usize = 4096;

fn camera_type_json(code: i32) -> Json {
    let name = CAMERA_TYPES.get(code as usize).copied().unwrap_or("Custom");
    json!({"$enum":{"type":"CameraType","name":name,"value":code}})
}

fn parse_camera_type(value: &Json) -> mlua::Result<i32> {
    if let Some(item) = value.get("$enum") {
        if item.get("type").and_then(Json::as_str) != Some("CameraType") {
            return Err(error("CameraType expects Enum.CameraType"));
        }
        if let Some(code) = item.get("value").and_then(Json::as_i64) {
            if (0..=7).contains(&code) {
                return Ok(code as i32);
            }
        }
        if let Some(name) = item.get("name").and_then(Json::as_str) {
            if let Some(idx) = CAMERA_TYPES.iter().position(|&n| n == name) {
                return Ok(idx as i32);
            }
        }
        return Err(error("invalid CameraType"));
    }
    if let Some(code) = value.as_i64() {
        if (0..=7).contains(&code) {
            return Ok(code as i32);
        }
    }
    if let Some(name) = value.as_str() {
        if let Some(idx) = CAMERA_TYPES.iter().position(|&n| n == name) {
            return Ok(idx as i32);
        }
    }
    Err(error("CameraType expects Enum.CameraType"))
}

fn focus_frame(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<CFrameValue> {
    // The client's own camera keeps Rove's starting focus until one is set; any other
    // Camera has the class default (Roblox, checked: Instance.new("Camera").Focus is
    // CFrame.new(0, 0, -5)).
    let focus = match world::stored_property(ctx, id, "Focus") {
        Some(value) => Ok(value),
        None if current_camera(ctx).as_deref() == Some(id) => Ok(Json::Null),
        None => world::get_property(ctx, id, "Focus"),
    };
    match focus {
        Ok(raw) if !raw.is_null() => {
            let val = values::from_json(lua, &raw)?;
            let Value::UserData(ud) = val else {
                return Err(error("Camera.Focus requires a CFrame"));
            };
            let cf = super::cframe::userdata_value(&ud)?;
            validate_frame(&cf)?;
            Ok(cf)
        }
        _ => Ok(CFrameValue::new([0., 0., -20.], IDENTITY_ROT)),
    }
}

fn head_scale_val(ctx: &WorldRef, id: &str) -> f64 {
    world::get_property(ctx, id, "HeadScale")
        .ok()
        .and_then(|v| v.as_f64())
        .filter(|n| n.is_finite() && *n > 0.)
        .unwrap_or(1.0)
}

fn bool_prop_or(ctx: &WorldRef, id: &str, key: &str, default: bool) -> bool {
    world::get_property(ctx, id, key)
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(default)
}

fn set_camera_cframe(lua: &Lua, ctx: &WorldRef, id: &str, cf: CFrameValue) -> mlua::Result<()> {
    // Roblox (checked): a NaN, infinite or huge (beyond f32) Camera.CFrame write
    // is ignored without an error; the camera keeps its previous CFrame (Bee
    // Swarm sets one every frame while a target is missing).
    if cf.position.iter().chain(&cf.rotation).any(|v| !v.is_finite() || v.abs() > f32::MAX as f64) {
        return Ok(());
    }
    validate_frame(&cf)?;
    // A CFrame read from a received part still carries its wire form (a
    // rotation id or packed quaternion); the camera stores the full matrix, so
    // `Camera.CFrame = part.CFrame` works as on Roblox (weird strict dad's CCTV).
    let encoded = super::movement::encode_frame(&cf);
    // A destroyed camera still takes the write (Roblox, checked), but it is out
    // of the world: store it directly instead of as a live pose change.
    if !ctx.borrow().nodes.is_live(id) {
        world::set_engine_property(ctx, id, "CFrame", encoded.clone(), None)?;
        world::set_engine_property(ctx, id, "CoordinateFrame", encoded, None)?;
        return Ok(());
    }
    let changes = world::apply_pose_batch(
        ctx,
        [world::PoseWrite {
            id: id.into(),
            fields: [
                ("CFrame".into(), encoded.clone()),
                ("CoordinateFrame".into(), encoded),
            ]
            .into_iter()
            .collect(),
        }],
        false,
    )?;
    world::pose_events(lua, ctx, changes)
}

fn finite_number_arg(value: Option<&Value>, label: &str) -> mlua::Result<f64> {
    let n = match value {
        Some(Value::Integer(n)) => *n as f64,
        Some(Value::Number(n)) => *n,
        _ => return Err(error(format!("{label} expects a number"))),
    };
    if !n.is_finite() {
        return Err(error(format!("{label} must be finite")));
    }
    Ok(n)
}

fn cframe_arg(value: Option<&Value>, label: &str) -> mlua::Result<CFrameValue> {
    let Some(Value::UserData(ud)) = value else {
        return Err(error(format!("{label} expects a CFrame")));
    };
    let cf = super::cframe::userdata_value(ud)
        .map_err(|_| error(format!("{label} expects a CFrame")))?;
    validate_frame(&cf)?;
    Ok(cf)
}

#[inline]
fn mat_mul(a: [f64; 9], b: [f64; 9]) -> [f64; 9] {
    [
        a[0] * b[0] + a[1] * b[3] + a[2] * b[6],
        a[0] * b[1] + a[1] * b[4] + a[2] * b[7],
        a[0] * b[2] + a[1] * b[5] + a[2] * b[8],
        a[3] * b[0] + a[4] * b[3] + a[5] * b[6],
        a[3] * b[1] + a[4] * b[4] + a[5] * b[7],
        a[3] * b[2] + a[4] * b[5] + a[5] * b[8],
        a[6] * b[0] + a[7] * b[3] + a[8] * b[6],
        a[6] * b[1] + a[7] * b[4] + a[8] * b[7],
        a[6] * b[2] + a[7] * b[5] + a[8] * b[8],
    ]
}

#[inline]
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn normalize3_or(v: [f64; 3], fallback: [f64; 3]) -> [f64; 3] {
    let len = v[0].hypot(v[1]).hypot(v[2]);
    if len.is_finite() && len > 1e-12 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        fallback
    }
}

#[inline]
fn reorthonormalize(r: [f64; 9]) -> [f64; 9] {
    let y_approx = [r[1], r[4], r[7]];
    let z = normalize3_or([r[2], r[5], r[8]], [0., 0., 1.]);
    let x = normalize3_or(cross3(y_approx, z), [1., 0., 0.]);
    let y = normalize3_or(cross3(z, x), [0., 1., 0.]);
    [x[0], y[0], z[0], x[1], y[1], z[1], x[2], y[2], z[2]]
}

#[inline]
fn rodrigues(axis: [f64; 3], theta: f64) -> [f64; 9] {
    let [kx, ky, kz] = axis;
    let (s, c) = theta.sin_cos();
    let omc = 1. - c;
    [
        c + kx * kx * omc,
        kx * ky * omc - kz * s,
        kx * kz * omc + ky * s,
        ky * kx * omc + kz * s,
        c + ky * ky * omc,
        ky * kz * omc - kx * s,
        kz * kx * omc - ky * s,
        kz * ky * omc + kx * s,
        c + kz * kz * omc,
    ]
}

fn get_render_cframe(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    camera(ctx, id)?;
    if !args.is_empty() {
        return Err(error("GetRenderCFrame takes no arguments"));
    }
    let cf = frame(lua, ctx, id)?;
    let _scale = head_scale_val(ctx, id);
    Ok(MultiValue::from_vec(vec![Value::UserData(
        super::cframe::new_userdata(lua, cf)?,
    )]))
}

/// BasePart:GetRenderCFrame() (deprecated): where the part is drawn, which is its CFrame
/// for a client that draws no interpolation. Checked on a Roblox server: it equals
/// part.CFrame, in or out of the Workspace, and extra arguments are ignored.
fn part_render_cframe(lua: &Lua, ctx: &WorldRef, id: &str, _args: MultiValue) -> mlua::Result<MultiValue> {
    if !world::is_a(ctx, id, "BasePart") {
        return Err(error("Expected ':' not '.' calling member function GetRenderCFrame"));
    }
    let read: mlua::Function = lua.load("local part = ...; return part.CFrame").set_name("=[C]").into_function()?;
    let value: Value = read.call(world::instance(lua, ctx, id)?)?;
    Ok(MultiValue::from_vec(vec![value]))
}

fn pan_units(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    camera(ctx, id)?;
    if args.len() != 1 {
        return Err(error("PanUnits expects one numeric argument"));
    }
    let units = finite_number_arg(args.front(), "PanUnits")?;
    let cf = frame(lua, ctx, id)?;
    let focus = focus_frame(lua, ctx, id)?;
    let angle = units * (std::f64::consts::PI / 4.0);
    let (s, c) = angle.sin_cos();
    let ry = [c, 0., s, 0., 1., 0., -s, 0., c];
    let offset = [
        cf.position[0] - focus.position[0],
        cf.position[1] - focus.position[1],
        cf.position[2] - focus.position[2],
    ];
    let rot_offset = rotate(ry, offset);
    let new_pos = [
        focus.position[0] + rot_offset[0],
        focus.position[1] + rot_offset[1],
        focus.position[2] + rot_offset[2],
    ];
    let new_rot = reorthonormalize(mat_mul(ry, cf.rotation));
    set_camera_cframe(lua, ctx, id, CFrameValue::new(new_pos, new_rot))?;
    Ok(MultiValue::new())
}

fn tilt_units(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    camera(ctx, id)?;
    if args.len() != 1 {
        return Err(error("TiltUnits expects one numeric argument"));
    }
    let units = finite_number_arg(args.front(), "TiltUnits")?;
    let cf = frame(lua, ctx, id)?;
    let focus = focus_frame(lua, ctx, id)?;
    let step = units * (std::f64::consts::PI / 18.0);
    let max_elev = 80.0_f64.to_radians();
    let offset = [
        cf.position[0] - focus.position[0],
        cf.position[1] - focus.position[1],
        cf.position[2] - focus.position[2],
    ];
    let dist = offset[0].hypot(offset[1]).hypot(offset[2]);
    let (new_pos, new_rot) = if dist > 1e-6 {
        let horiz = offset[0].hypot(offset[2]);
        let cur_elev = offset[1].atan2(horiz);
        let target_elev = (cur_elev + step).clamp(-max_elev, max_elev);
        let actual_delta = target_elev - cur_elev;
        let axis = if horiz > 1e-9 {
            [offset[2] / horiz, 0., -offset[0] / horiz]
        } else {
            normalize3_or([cf.rotation[0], 0., cf.rotation[6]], [1., 0., 0.])
        };
        let r_pitch = rodrigues(axis, -actual_delta);
        let rot_offset = rotate(r_pitch, offset);
        (
            [
                focus.position[0] + rot_offset[0],
                focus.position[1] + rot_offset[1],
                focus.position[2] + rot_offset[2],
            ],
            reorthonormalize(mat_mul(r_pitch, cf.rotation)),
        )
    } else {
        let cur_elev = cf.rotation[5].clamp(-1., 1.).asin();
        let target_elev = (cur_elev + step).clamp(-max_elev, max_elev);
        let actual_delta = target_elev - cur_elev;
        let axis = normalize3_or([cf.rotation[0], 0., cf.rotation[6]], [1., 0., 0.]);
        let r_pitch = rodrigues(axis, -actual_delta);
        (cf.position, reorthonormalize(mat_mul(r_pitch, cf.rotation)))
    };
    set_camera_cframe(lua, ctx, id, CFrameValue::new(new_pos, new_rot))?;
    Ok(MultiValue::new())
}

fn zoom_limits(ctx: &WorldRef, id: &str) -> (f64, f64) {
    let player = ctx
        .borrow()
        .snapshot
        .get("local_player")
        .and_then(Json::as_str)
        .map(str::to_owned);
    let min_zoom = player
        .as_deref()
        .and_then(|p| world::get_property(ctx, p, "CameraMinZoomDistance").ok())
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite() && *v >= 0.5)
        .unwrap_or(0.5);
    let max_zoom = world::get_property(ctx, id, "MaxZoomDistance")
        .ok()
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite() && *v >= min_zoom)
        .or_else(|| {
            player
                .as_deref()
                .and_then(|p| world::get_property(ctx, p, "CameraMaxZoomDistance").ok())
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite() && *v >= min_zoom)
        })
        .unwrap_or_else(|| 400.0_f64.max(min_zoom));
    (min_zoom, max_zoom)
}

fn zoom_to_extents(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    camera(ctx, id)?;
    let bounds = cframe_arg(args.front(), "ZoomToExtents")?;
    let Some(Value::Vector(size)) = args.get(1) else {
        return Err(error("ZoomToExtents expects a Vector3 size"));
    };
    let half = [size.x(), size.y(), size.z()].map(|n| n.abs() as f64 * 0.5);
    if !half.iter().all(|n| n.is_finite()) {
        return Err(error("ZoomToExtents requires finite dimensions"));
    }
    let (cf, vp, lens, _) = projection(lua, ctx, id, false)?;
    let near = -scalar(ctx, id, "NearPlaneZ")?;
    let [w, h] = vp.size;
    let [left, top, right, bottom] = vp.device;
    let x_room = w * 0.5 - left.max(right);
    let y_room = h * 0.5 - top.max(bottom);
    if x_room <= 0. || y_room <= 0. || near < 0. {
        return Err(error("invalid camera frustum"));
    }
    // Hold the viewing axes fixed. Each corner is distance - z studs
    // ahead of the lens; solve both screen inequalities at that depth.
    // Both the camera and a projected corner round to float32 in world
    // space. Bound their combined translation error on each viewing axis;
    // a relative margin on the box alone misses distant, small objects.
    let rounding = mul_transpose(cf.rotation.map(f64::abs),
        bounds.position.map(|p| p.abs() * f32::EPSILON as f64));
    let mut distance = 0_f64;
    let mut fraction = 0_f64;
    for bits in 0..8 {
        let corner = std::array::from_fn(|i| if bits & (1 << i) == 0 { half[i] } else { -half[i] });
        let [x, y, z] = mul_transpose(cf.rotation, rotate(bounds.rotation, corner));
        let dx = (x.abs() + rounding[0]) / x_room;
        let dy = (y.abs() + rounding[1]) / y_room;
        let z = z + rounding[2];
        distance = distance.max(z + near);
        match lens {
            Lens::Perspective([fx, fy]) => distance = distance.max(z + (dx * fx).max(dy * fy)),
            Lens::Orthographic([sx, sy]) => fraction = fraction.max((dx * sx).max(dy * sy)),
        }
    }
    // Leave room for the f32 round trip of a corner on a frustum plane.
    let margin = 1. + 8. * f32::EPSILON as f64;
    let position = std::array::from_fn(|i| bounds.position[i] + cf.rotation[i * 3 + 2] * distance * margin);
    if position.iter().any(|v| !v.is_finite() || v.abs() > f32::MAX as f64) {
        return Err(error("ZoomToExtents exceeds camera range"));
    }
    if fraction > 0. {
        let span = scalar(ctx, id, "OrthographicSize")? * fraction * margin;
        if !span.is_finite() || span > f32::MAX as f64 {
            return Err(error("ZoomToExtents exceeds orthographic range"));
        }
        world::set_property(lua, ctx, id, "OrthographicSize", json!(span))?;
    }
    set_camera_cframe(lua, ctx, id, CFrameValue::new(position, cf.rotation))?;
    Ok(MultiValue::new())
}

fn zoom(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    camera(ctx, id)?;
    if args.len() != 1 {
        return Err(error("Zoom expects one numeric distance"));
    }
    let requested = finite_number_arg(args.front(), "Zoom")?;
    let cf = frame(lua, ctx, id)?;
    let focus = focus_frame(lua, ctx, id)?;
    let (min_zoom, max_zoom) = zoom_limits(ctx, id);
    let dist = requested.clamp(min_zoom, max_zoom);
    let diff = [
        cf.position[0] - focus.position[0],
        cf.position[1] - focus.position[1],
        cf.position[2] - focus.position[2],
    ];
    let fallback_back = normalize3_or(
        [cf.rotation[2], cf.rotation[5], cf.rotation[8]],
        [0., 0., 1.],
    );
    let dir = normalize3_or(diff, fallback_back);
    let new_pos = [
        focus.position[0] + dir[0] * dist,
        focus.position[1] + dir[1] * dist,
        focus.position[2] + dir[2] * dist,
    ];
    set_camera_cframe(lua, ctx, id, CFrameValue::new(new_pos, cf.rotation))?;
    Ok(MultiValue::from_vec(vec![Value::Boolean(true)]))
}

#[derive(Clone)]
struct CameraMotion {
    from: CFrameValue,
    to: CFrameValue,
    focus_from: CFrameValue,
    focus_to: CFrameValue,
    elapsed: f64,
    duration: f64,
}

pub(super) fn step_interpolations(lua: &Lua, ctx: &WorldRef, dt: f64) -> mlua::Result<()> {
    if dt == 0. || ctx.borrow().camera_state.motions.is_empty() {
        return Ok(());
    }
    // Drop the world borrow before publishing poses or firing signals.
    let mut active = std::mem::take(&mut ctx.borrow_mut().camera_state.motions);
    let result = (|| {
        for (id, motion) in &mut active {
            if !ctx.borrow().nodes.is_live(id) {
                motion.elapsed = motion.duration;
                continue;
            }
            motion.elapsed += dt;
            let t = (motion.elapsed / motion.duration).min(1.) as f32;
            let focus = super::cframe::lerp_frame(&motion.focus_from, &motion.focus_to, t);
            let position = std::array::from_fn(|i| {
                motion.from.position[i] * (1. - t as f64) + motion.to.position[i] * t as f64
            });
            let eye = position.map(|v| v as f32);
            let target = focus.position.map(|v| v as f32);
            let pose = if eye != target {
                CFrameValue::new(position, super::cframe::g3d_look_at(eye, target))
            } else {
                super::cframe::lerp_frame(&motion.from, &motion.to, t)
            };
            set_camera_cframe(lua, ctx, id, pose)?;
            world::set_property(lua, ctx, id, "Focus", super::movement::encode_frame(&focus))?;
            if motion.elapsed >= motion.duration {
                super::signals::fire(lua, ctx, id, "InterpolationFinished", MultiValue::new())?;
            }
        }
        Ok(())
    })();
    active.retain(|_, m| m.elapsed < m.duration);
    let mut w = ctx.borrow_mut();
    active.extend(w.camera_state.motions.drain());
    w.camera_state.motions = active;
    result
}

fn interpolate(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    camera(ctx, id)?;
    if args.len() != 3 {
        return Err(error(
            "Interpolate expects endPos, endFocus, and duration",
        ));
    }
    let end_pos = cframe_arg(args.get(0), "Interpolate endPos")?;
    let end_focus = cframe_arg(args.get(1), "Interpolate endFocus")?;
    let duration = finite_number_arg(args.get(2), "Interpolate duration")?;

    if duration > 0. {
        let motion = CameraMotion {
            from: frame(lua, ctx, id)?,
            to: end_pos,
            focus_from: focus_frame(lua, ctx, id)?,
            focus_to: end_focus,
            elapsed: 0.,
            duration,
        };
        ctx.borrow_mut().camera_state.motions.insert(id.to_owned(), Box::new(motion));
        return Ok(MultiValue::new());
    }
    ctx.borrow_mut().camera_state.motions.remove(id);
    set_camera_cframe(lua, ctx, id, end_pos)?;
    world::set_property(lua, ctx, id, "Focus", super::movement::encode_frame(&end_focus))?;
    super::signals::fire(lua, ctx, id, "InterpolationFinished", MultiValue::new())?;
    Ok(MultiValue::new())
}

// ---------- Zero-materialization spatial wallcheck & popper ray queries ----------

#[derive(Clone, Copy)]
struct CamAabb {
    low: [f64; 3],
    high: [f64; 3],
}

impl CamAabb {
    #[inline]
    fn from_point(p: [f64; 3]) -> Self {
        Self { low: p, high: p }
    }

    #[inline]
    fn extend(&mut self, p: [f64; 3]) {
        for i in 0..3 {
            self.low[i] = self.low[i].min(p[i]);
            self.high[i] = self.high[i].max(p[i]);
        }
    }

    #[inline]
    fn from_segment(a: [f64; 3], b: [f64; 3]) -> Self {
        Self {
            low: [a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2])],
            high: [a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])],
        }
    }

    #[inline]
    fn overlaps_center_extents(self, pos: [f64; 3], ext: [f64; 3]) -> bool {
        pos[0] + ext[0] >= self.low[0]
            && pos[0] - ext[0] <= self.high[0]
            && pos[1] + ext[1] >= self.low[1]
            && pos[1] - ext[1] <= self.high[1]
            && pos[2] + ext[2] >= self.low[2]
            && pos[2] - ext[2] <= self.high[2]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CamPartKind {
    NotCandidate,
    Part,
    Primitive(i64),
    Mesh,
}

#[inline]
fn cam_part_kind(class_name: &str) -> CamPartKind {
    match class_name {
        class if crate::collision_world::ShapeKind::has_shape(class) => CamPartKind::Part,
        "WedgePart" => CamPartKind::Primitive(3),
        "CornerWedgePart" => CamPartKind::Primitive(4),
        "VehicleSeat" | "TrussPart" => CamPartKind::Primitive(1),
        "MeshPart" | "UnionOperation" | "PartOperation" | "NegateOperation"
        | "IntersectOperation" | "TriangleMeshPart" => CamPartKind::Mesh,
        "Terrain" | "Model" | "Folder" | "Attachment" | "WeldConstraint" | "Weld"
        | "Motor6D" | "Motor" | "Snap" | "ManualWeld" | "Script" | "LocalScript"
        | "ModuleScript" | "Humanoid" | "Player" | "Camera" | "ViewportCamera" | "Frame"
        | "TextLabel" | "TextButton" | "TextBox" | "ImageLabel" | "ImageButton"
        | "ScrollingFrame" | "UIStroke" | "UICorner" | "UIListLayout" | "UIPadding"
        | "UIScale" | "UIGradient" | "UIAspectRatioConstraint" | "ScreenGui" | "BillboardGui"
        | "SurfaceGui" | "Decal" | "Texture" | "Sound" | "ParticleEmitter" | "Beam" | "Trail"
        | "PointLight" | "SpotLight" | "SurfaceLight" | "Animation" | "Animator"
        | "AnimationTrack" | "BoolValue" | "NumberValue" | "IntValue" | "StringValue"
        | "ObjectValue" | "Vector3Value" | "CFrameValue" | "Color3Value" | "BrickColorValue"
        | "RayValue" | "RemoteEvent" | "RemoteFunction" | "BindableEvent"
        | "BindableFunction" | "Accessory" | "Tool" | "Shirt" | "Pants" | "BodyColors"
        | "SpecialMesh" | "BlockMesh" | "CylinderMesh" | "SurfaceAppearance" | "Highlight"
        | "ProximityPrompt" | "ClickDetector" | "Configuration" | "DataModel" | "Workspace"
        | "WorldModel" | "ReplicatedStorage" | "Players" | "StarterGui" => {
            CamPartKind::NotCandidate
        }
        _ => {
            let chain = world::class_chain(class_name);
            if chain.iter().any(|c| c == "Terrain") {
                CamPartKind::NotCandidate
            } else if chain.iter().any(|c| c == "TriangleMeshPart") {
                CamPartKind::Mesh
            } else if chain.iter().any(|c| c == "Part") {
                CamPartKind::Part
            } else if chain.iter().any(|c| c == "BasePart") {
                CamPartKind::Primitive(1)
            } else {
                CamPartKind::NotCandidate
            }
        }
    }
}

fn resolve_camera_root<'w>(world: &'w world::World, cam_id: &str) -> Option<&'w str> {
    let mut current = world.nodes.ancestry_ref(cam_id)?.2;
    let mut seen = HashSet::new();
    let mut depth = 0;
    while let Some(id) = current {
        depth += 1;
        if depth > 16 && !seen.insert(id) { return None; }
        let (class, true, parent) = world.nodes.ancestry_ref(id)? else { return None };
        if world::class_is_a_pub(class, "WorldRoot") { return Some(id); }
        current = parent;
    }
    // Standalone cameras still use Workspace.
    let ws = world.services.get("Workspace")?;
    world.nodes.is_live(ws).then_some(ws.as_str())
}

enum IgnoreSet<'a> {
    Empty,
    Small(&'a [String]),
    Large(HashSet<&'a str>),
}

impl<'a> IgnoreSet<'a> {
    fn new(ids: &'a [String]) -> Self {
        if ids.is_empty() {
            Self::Empty
        } else if ids.len() <= 8 {
            Self::Small(ids)
        } else {
            Self::Large(ids.iter().map(String::as_str).collect())
        }
    }

    #[inline]
    fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    #[inline]
    fn contains(&self, id: &str) -> bool {
        match self {
            Self::Empty => false,
            Self::Small(s) => s.iter().any(|x| x == id),
            Self::Large(set) => set.contains(id),
        }
    }
}

fn root_ignored(world: &world::World, root: &str, ignore: &IgnoreSet<'_>) -> bool {
    if ignore.is_empty() { return false; }
    if ignore.contains(root) { return true; }
    let mut cursor = world.nodes.ancestry_ref(root).and_then(|(_, _, p)| p);
    let mut seen = HashSet::new();
    for depth in 0.. {
        let Some(id) = cursor else { break };
        if ignore.contains(id) { return true; }
        if depth >= 16 && !seen.insert(id) { break; }
        cursor = world.nodes.ancestry_ref(id).and_then(|(_, _, p)| p);
    }
    false
}

// Membership and ignore lists are constant across a camera query. Resolve
// shared folders once and keep only borrowed ancestor IDs, never leaf IDs.
fn camera_candidate<'w>(
    world: &'w world::World,
    id: &str,
    root: &str,
    ignore: &IgnoreSet<'_>,
    known: &mut HashMap<&'w str, bool>,
) -> bool {
    if ignore.contains(id) { return false; }
    let Some((_, true, parent)) = world.nodes.ancestry_ref(id) else { return false };
    world::ancestor_match(world, parent, known, |node, class| {
        if node == root { Some(true) }
        else if ignore.contains(node) || matches!(class, "Workspace" | "WorldModel") { Some(false) }
        else { None }
    })
}

#[inline]
fn validate_part_rot(rot: &[f64; 9]) -> Option<bool> {
    if *rot == IDENTITY_ROT {
        return Some(true);
    }
    if !rot.iter().all(|x| x.is_finite()) {
        return None;
    }
    for a in 0..3 {
        for b in a..3 {
            let d = rot[a] * rot[b] + rot[3 + a] * rot[3 + b] + rot[6 + a] * rot[6 + b];
            let target = if a == b { 1. } else { 0. };
            if (d - target).abs() > 1e-3 {
                return None;
            }
        }
    }
    let det = rot[0] * (rot[4] * rot[8] - rot[5] * rot[7])
        - rot[1] * (rot[3] * rot[8] - rot[5] * rot[6])
        + rot[2] * (rot[3] * rot[7] - rot[4] * rot[6]);
    ((det - 1.).abs() <= 1e-3).then_some(false)
}

#[inline]
fn parse_size_json(v: &Json) -> Option<[f64; 3]> {
    let a = v.get("$vector3")?.as_array()?;
    if a.len() != 3 {
        return None;
    }
    let mut out = [0.; 3];
    for i in 0..3 {
        let n = a[i].as_f64()?;
        if !n.is_finite() || n <= 0. || n > f32::MAX as f64 {
            return None;
        }
        out[i] = n;
    }
    Some(out)
}

#[test]
fn camera_frames_distinguish_absent_and_invalid_rotations() {
    assert_eq!(parse_cframe_json(&json!({"position":[1,2,3]})).unwrap().1, IDENTITY_ROT);
    assert!(parse_cframe_json(&json!({"position":[1,2,3],"rotation_id":99})).is_none());
    assert!(parse_cframe_json(&json!({"position":[1,2,3],"rotation":"bad"})).is_none());
}

#[inline]
fn parse_cframe_json(v: &Json) -> Option<([f64; 3], [f64; 9], bool)> {
    let inner = v.get("$cframe").unwrap_or(v);
    let p = inner.get("position")?.as_array()?;
    if p.len() != 3 {
        return None;
    }
    let mut pos = [0.; 3];
    for i in 0..3 {
        let n = p[i].as_f64()?;
        if !n.is_finite() {
            return None;
        }
        pos[i] = n;
    }
    // A received CFrame may carry a rotation id (24 axis-aligned rotations,
    // 2 is the identity) or a packed quaternion instead of nine numbers.
    let Some(r_val) = inner.get("rotation").filter(|value| value.is_array()) else {
        let rot = super::cframe::compact_or_position_only(inner.as_object()?)?;
        let is_id = validate_part_rot(&rot)?;
        return Some((pos, rot, is_id));
    };
    let r = r_val.as_array()?;
    if r.len() != 9 {
        return None;
    }
    let mut rot = [0.; 9];
    for i in 0..9 {
        rot[i] = r[i].as_f64()?;
    }
    let is_id = validate_part_rot(&rot)?;
    Some((pos, rot, is_id))
}

#[inline]
fn obb_extents(rot: &[f64; 9], half: [f64; 3], is_identity: bool) -> [f64; 3] {
    if is_identity {
        return half;
    }
    [
        rot[0].abs() * half[0] + rot[1].abs() * half[1] + rot[2].abs() * half[2],
        rot[3].abs() * half[0] + rot[4].abs() * half[1] + rot[5].abs() * half[2],
        rot[6].abs() * half[0] + rot[7].abs() * half[1] + rot[8].abs() * half[2],
    ]
}

fn read_projected_part_pose(
    world: &world::World,
    proj: &crate::engine_world_projection::ProjectedNode,
    class_name: &str,
    server_owned: bool,
) -> Option<([f64; 3], [f64; 3], [f64; 9], bool)> {
    let raw = proj.raw();
    let check_size = |s: [f64; 3]| -> Option<[f64; 3]> {
        s.iter()
            .all(|&v| v.is_finite() && v > 0. && v <= f32::MAX as f64)
            .then_some(s)
    };
    let mut complete_cached: Option<bool> = None;
    let mut is_complete = || {
        *complete_cached.get_or_insert_with(|| {
            raw.record_field("received_creation_complete") == Some(Json::Bool(true))
        })
    };

    let size = if let Some(key) = proj.size_key().ok()? {
        raw.property_vec3(key).and_then(check_size)?
    } else if is_complete() || world.tolerate_unknown_sets || !server_owned {
        world::constructor_default(class_name, "Size")
            .ok()
            .and_then(|(v, _)| parse_size_json(&v))
            .unwrap_or([4., 1., 2.])
    } else {
        return None;
    };

    let (pos, rot, is_identity) = if !raw.has_property("ReplicationPV") {
        if raw.has_property("CFrame") {
            if let Some((pos, opt_rot)) = proj.property_cframe("CFrame") {
                if !pos.iter().all(|x| x.is_finite()) {
                    return None;
                }
                match opt_rot {
                    // A rotation id or packed quaternion stays undecoded in
                    // the packed read: read the CFrame itself.
                    None => parse_cframe_json(&proj.property("CFrame").ok().flatten()?)?,
                    Some(r) => {
                        let is_id = validate_part_rot(&r)?;
                        (pos, r, is_id)
                    }
                }
            } else {
                let norm = proj.property("CFrame").ok().flatten()?;
                parse_cframe_json(&norm)?
            }
        } else if is_complete() || world.tolerate_unknown_sets || !server_owned {
            world::constructor_default(class_name, "CFrame")
                .ok()
                .and_then(|(v, _)| parse_cframe_json(&v))
                .unwrap_or(([0.; 3], IDENTITY_ROT, true))
        } else {
            return None;
        }
    } else if let Some((pos, rot)) = proj.projected_cframe() {
        let is_id = validate_part_rot(&rot)?;
        (pos, rot, is_id)
    } else if let Some(norm) = proj.property("CFrame").ok().flatten() {
        parse_cframe_json(&norm)?
    } else if is_complete() || world.tolerate_unknown_sets || !server_owned {
        ([0.; 3], IDENTITY_ROT, true)
    } else {
        return None;
    };

    Some((size, pos, rot, is_identity))
}

fn read_node_part_pose(
    world: &world::World,
    node: &world::Node,
    class_name: &str,
) -> Option<([f64; 3], [f64; 3], [f64; 9], bool)> {
    let joint_field = |key: &str| -> Option<&Json> {
        node.data
            .as_deref()?
            .properties
            .get("__RoveJointReceivedPose")?
            .get("fields")?
            .get(key)
    };
    let local_size = node
        .local_overrides
        .get("Size")
        .or_else(|| joint_field("Size"))
        .or_else(|| world::queued_spatial_field(node, "Size"));
    let local_cf = node
        .local_overrides
        .get("CFrame")
        .or_else(|| joint_field("CFrame"))
        .or_else(|| world::queued_spatial_field(node, "CFrame"));

    if let Some(proj) = &node.projected {
        if local_size.is_none() && local_cf.is_none() {
            return read_projected_part_pose(world, proj, class_name, node.server_owned);
        }
        return super::geometry::projected_pose_with_overrides(
            world, proj, class_name, node.server_owned,
            match local_size { Some(v) => Some(parse_size_json(v)?), None => None },
            match local_cf { Some(v) => Some(parse_cframe_json(v)?), None => None },
        );
    }

    let size = if let Some(v) = local_size.or_else(|| node.properties.get("Size")) {
        parse_size_json(v)?
    } else if !node.server_owned || node.received_creation_complete || world.tolerate_unknown_sets {
        [4., 1., 2.]
    } else {
        return None;
    };
    let (pos, rot, is_id) = if let Some(v) = local_cf.or_else(|| node.properties.get("CFrame")) {
        parse_cframe_json(v)?
    } else if !node.server_owned || node.received_creation_complete || world.tolerate_unknown_sets {
        ([0.; 3], IDENTITY_ROT, true)
    } else {
        return None;
    };
    Some((size, pos, rot, is_id))
}

fn read_part_pose_fast(
    world: &world::World,
    id: &str,
    class_name: &str,
) -> Option<([f64; 3], [f64; 3], [f64; 9], bool)> {
    let parsed = if !world.nodes.is_materialized(id) {
        let proj = world.nodes.projected(id)?;
        let server_owned = world.nodes.server_owned(id).unwrap_or(true);
        read_projected_part_pose(world, proj, class_name, server_owned)
    } else if world.nodes.projected(id).is_none() {
        let node = world.nodes.peek(id)?;
        read_node_part_pose(world, node, class_name)
    } else {
        world
            .nodes
            .with_node(id, |node| read_node_part_pose(world, node, class_name))
            .flatten()
    };
    super::geometry::spatial_pose(world, id, parsed)
}

fn read_part_shape_fast(world: &world::World, id: &str, kind: CamPartKind) -> i64 {
    match kind {
        CamPartKind::Primitive(s) => s,
        CamPartKind::Mesh | CamPartKind::NotCandidate => 1,
        CamPartKind::Part => super::geometry::simulation_shape(world, id) as i64,
    }
}

fn read_can_collide_fast(world: &world::World, id: &str) -> bool {
    if !world.nodes.is_materialized(id) {
        let Some(proj) = world.nodes.projected(id) else {
            return true;
        };
        let raw = proj.raw();
        if let Some(b) = raw.property_bool("CanCollide") {
            return b;
        }
        return true;
    }
    if world.nodes.projected(id).is_none() {
        let Some(node) = world.nodes.peek(id) else {
            return true;
        };
        return node
            .local_overrides
            .get("CanCollide")
            .or_else(|| node.properties.get("CanCollide"))
            .and_then(Json::as_bool)
            .unwrap_or(true);
    }
    world::get_property_from_world(world, id, "CanCollide")
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

fn read_transparency_fast(world: &world::World, id: &str) -> f64 {
    if !world.nodes.is_materialized(id) {
        let Some(proj) = world.nodes.projected(id) else {
            return 0.0;
        };
        let raw = proj.raw();
        if let Some(t) = raw.property_f64("Transparency") {
            if t.is_finite() {
                return t;
            }
        }
        return 0.0;
    }
    if world.nodes.projected(id).is_none() {
        let Some(node) = world.nodes.peek(id) else {
            return 0.0;
        };
        return node
            .local_overrides
            .get("Transparency")
            .or_else(|| node.properties.get("Transparency"))
            .and_then(Json::as_f64)
            .filter(|t| t.is_finite())
            .unwrap_or(0.0);
    }
    world::get_property_from_world(world, id, "Transparency")
        .ok()
        .and_then(|v| v.as_f64())
        .filter(|t| t.is_finite())
        .unwrap_or(0.0)
}

#[inline]
fn mul_transpose(r: [f64; 9], v: [f64; 3]) -> [f64; 3] {
    [
        r[0] * v[0] + r[3] * v[1] + r[6] * v[2],
        r[1] * v[0] + r[4] * v[1] + r[7] * v[2],
        r[2] * v[0] + r[5] * v[1] + r[8] * v[2],
    ]
}

#[inline]
fn ray_overlaps_aabb(
    origin: [f64; 3],
    unit_dir: [f64; 3],
    inv_dir: [f64; 3],
    pos: [f64; 3],
    ext: [f64; 3],
    limit: f64,
) -> bool {
    const PAD: f64 = 1e-7;
    let mut t_min = 0.0_f64;
    let mut t_max = limit + PAD;
    for i in 0..3 {
        let lo = pos[i] - ext[i] - PAD;
        let hi = pos[i] + ext[i] + PAD;
        if unit_dir[i] == 0.0 {
            if origin[i] < lo || origin[i] > hi {
                return false;
            }
        } else {
            let t1 = (lo - origin[i]) * inv_dir[i];
            let t2 = (hi - origin[i]) * inv_dir[i];
            t_min = t_min.max(t1.min(t2));
            t_max = t_max.min(t1.max(t2));
            if t_min > t_max {
                return false;
            }
        }
    }
    true
}

fn ray_primitive_dist(
    o: [f64; 3],
    d: [f64; 3],
    half: [f64; 3],
    shape: i64,
    limit: f64,
) -> Option<f64> {
    if shape == 1 {
        let mut near = f64::NEG_INFINITY;
        let mut far = f64::INFINITY;
        for i in 0..3 {
            if d[i] == 0. {
                if o[i] < -half[i] || o[i] > half[i] {
                    return None;
                }
                continue;
            }
            let mut a = (-half[i] - o[i]) / d[i];
            let mut b = (half[i] - o[i]) / d[i];
            if a > b {
                std::mem::swap(&mut a, &mut b);
            }
            near = near.max(a);
            far = far.min(b);
            if near > far && super::geometry::segment_distance(near, far).is_none() {
                return None;
            }
        }
        let t = if near >= 0. { near } else { far };
        return super::geometry::segment_distance(t, limit);
    }
    let half = super::geometry::collision_half(half, shape);
    super::geometry::ray_primitive(o, d, half, shape, limit).map(|hit| hit.0)
}

fn parse_ignore_list(
    ctx: &WorldRef,
    value: Option<&Value>,
    method: &str,
) -> mlua::Result<Vec<String>> {
    let Some(value) = value.filter(|v| !matches!(v, Value::Nil)) else {
        return Ok(Vec::new());
    };
    let Value::Table(list) = value else {
        return Err(error(format!("{method} ignoreList must be a table of Instances")));
    };
    let mut out = Vec::new();
    for i in 1..=(MAX_IGNORE_INSTANCES + 1) {
        let item: Value = list.raw_get(i)?;
        if matches!(item, Value::Nil) {
            break;
        }
        if i > MAX_IGNORE_INSTANCES {
            return Err(error(format!("{method} ignoreList limit exceeded")));
        }
        if !world::instance_belongs_to(&item, ctx) {
            return Err(error(format!(
                "{method} ignoreList Instance belongs to another world or is not an Instance"
            )));
        }
        let id = world::instance_id(&item)
            .ok_or_else(|| error(format!("{method} ignoreList requires Instances")))?;
        out.push(id);
    }
    Ok(out)
}

struct RaySegment {
    unit_dir: [f64; 3],
    inv_dir: [f64; 3],
    dist: f64,
    aabb: CamAabb,
}

fn get_parts_obscuring_target(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    camera(ctx, id)?;
    if args.is_empty() || args.len() > 2 {
        return Err(error(
            "GetPartsObscuringTarget expects castPoints and optional ignoreList",
        ));
    }
    let Some(Value::Table(points_table)) = args.get(0) else {
        return Err(error(
            "GetPartsObscuringTarget castPoints must be a table of Vector3",
        ));
    };
    let mut targets = Vec::new();
    for i in 1..=(MAX_CAST_POINTS + 1) {
        let item: Value = points_table.raw_get(i)?;
        if matches!(item, Value::Nil) {
            break;
        }
        if i > MAX_CAST_POINTS {
            return Err(error("GetPartsObscuringTarget castPoints limit exceeded"));
        }
        let Value::Vector(v) = item else {
            return Err(error("GetPartsObscuringTarget castPoints requires Vector3 values"));
        };
        let p = [v.x() as f64, v.y() as f64, v.z() as f64];
        if p.iter().any(|n| !n.is_finite()) {
            return Err(error(
                "GetPartsObscuringTarget castPoints requires finite Vector3 values",
            ));
        }
        targets.push(p);
    }
    let ignore_ids = parse_ignore_list(ctx, args.get(1), "GetPartsObscuringTarget")?;
    let cam_cf = frame(lua, ctx, id)?;
    let cam_pos = cam_cf.position;

    if targets.is_empty() {
        return Ok(MultiValue::from_vec(vec![Value::Table(
            lua.create_table()?,
        )]));
    }

    let mut union_aabb = CamAabb::from_point(cam_pos);
    let mut segments = Vec::with_capacity(targets.len());
    for target in targets {
        let delta = [
            target[0] - cam_pos[0],
            target[1] - cam_pos[1],
            target[2] - cam_pos[2],
        ];
        let dist = delta[0].hypot(delta[1]).hypot(delta[2]);
        if !dist.is_finite() || dist <= 1e-9 {
            continue;
        }
        union_aabb.extend(target);
        let unit_dir = [delta[0] / dist, delta[1] / dist, delta[2] / dist];
        let inv_dir = [
            if unit_dir[0] != 0. { 1. / unit_dir[0] } else { 0. },
            if unit_dir[1] != 0. { 1. / unit_dir[1] } else { 0. },
            if unit_dir[2] != 0. { 1. / unit_dir[2] } else { 0. },
        ];
        segments.push(RaySegment {
            unit_dir,
            inv_dir,
            dist,
            aabb: CamAabb::from_segment(cam_pos, target),
        });
    }

    if segments.is_empty() {
        return Ok(MultiValue::from_vec(vec![Value::Table(
            lua.create_table()?,
        )]));
    }

    let hit_ids: Vec<String> = {
        let w = ctx.borrow();
        let Some(root) = resolve_camera_root(&w, id) else {
            return Ok(MultiValue::from_vec(vec![Value::Table(
                lua.create_table()?,
            )]));
        };
        let ignore = IgnoreSet::new(&ignore_ids);
        if root_ignored(&w, root, &ignore) {
            return Ok(MultiValue::from_vec(vec![Value::Table(
                lua.create_table()?,
            )]));
        }
        let mut membership = HashMap::new();
        let mut hits = Vec::new();
        let mut mesh_work = 0;

        // Terrain clips line of sight, but is not itself a returned part.
        for terrain in w.nodes.class_ids_unordered(&["Terrain"]) {
            if !w.nodes.is_live(&terrain)
                || !camera_candidate(&w, &terrain, root, &ignore, &mut membership)
            {
                continue;
            }
            let Some(trace) = super::geometry::camera_terrain(
                ctx, &w, &terrain, cam_pos, segments.len(), &mut mesh_work,
            )? else {
                continue;
            };
            for seg in &mut segments {
                if let Some(t) = trace(seg.unit_dir, seg.dist, &mut mesh_work)? {
                    seg.dist = t;
                    let end = std::array::from_fn(|i| cam_pos[i] + seg.unit_dir[i] * t);
                    seg.aabb = CamAabb::from_segment(cam_pos, end);
                }
            }
        }

        let (cache, windowed) = super::geometry::RayCache::spatial_rows(&w, union_aabb.low, union_aabb.high);
        for part_id in cache.spatial_candidates(windowed, union_aabb.low, union_aabb.high) {
            if part_id == root {
                continue;
            }
            let Some(class_name) = w.nodes.class_name(part_id) else {
                continue;
            };
            let kind = cam_part_kind(class_name);
            if kind == CamPartKind::NotCandidate {
                continue;
            }
            let Some((size, pos, rot, is_id)) = read_part_pose_fast(&w, part_id, class_name) else {
                continue;
            };
            let half = [size[0] * 0.5, size[1] * 0.5, size[2] * 0.5];
            let ext = obb_extents(&rot, half, is_id);
            if !union_aabb.overlaps_center_extents(pos, ext) {
                continue;
            }
            let any_broadphase = segments.iter().any(|seg| {
                seg.aabb.overlaps_center_extents(pos, ext)
                    && ray_overlaps_aabb(cam_pos, seg.unit_dir, seg.inv_dir, pos, ext, seg.dist)
            });
            if !any_broadphase {
                continue;
            }
            if !camera_candidate(&w, part_id, root, &ignore, &mut membership) {
                continue;
            }
            let shape = read_part_shape_fast(&w, part_id, kind);
            let mesh = if kind == CamPartKind::Mesh {
                super::geometry::FixedGeometry::camera_mesh(ctx, part_id, &mut mesh_work)?
            } else {
                None
            };
            let delta = [
                cam_pos[0] - pos[0],
                cam_pos[1] - pos[1],
                cam_pos[2] - pos[2],
            ];
            let local_o = if is_id { delta } else { mul_transpose(rot, delta) };
            let mut occluder = mesh.as_ref().map(|m| m.camera_occluder(segments.len()));
            for seg in &segments {
                if !seg.aabb.overlaps_center_extents(pos, ext)
                    || !ray_overlaps_aabb(cam_pos, seg.unit_dir, seg.inv_dir, pos, ext, seg.dist)
                {
                    continue;
                }
                let local_d = if is_id {
                    seg.unit_dir
                } else {
                    mul_transpose(rot, seg.unit_dir)
                };
                let blocked = if let Some(test) = &mut occluder {
                    test(local_o, local_d, seg.dist, &mut mesh_work)?
                } else {
                    ray_primitive_dist(local_o, local_d, half, shape, seg.dist).is_some()
                };
                if blocked {
                    hits.push(part_id.to_owned());
                    break;
                }
            }
        }
        hits
    };

    let out = lua.create_table_with_capacity(hit_ids.len(), 0)?;
    for (idx, part_id) in hit_ids.iter().enumerate() {
        out.raw_set(idx + 1, world::instance(lua, ctx, part_id)?)?;
    }
    Ok(MultiValue::from_vec(vec![Value::Table(out)]))
}

fn get_largest_cutoff_distance(
    lua: &Lua,
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    camera(ctx, id)?;
    if args.len() > 1 {
        return Err(error(
            "GetLargestCutoffDistance expects at most one ignoreList argument",
        ));
    }
    let ignore_ids = parse_ignore_list(ctx, args.get(0), "GetLargestCutoffDistance")?;
    let cam_cf = frame(lua, ctx, id)?;
    let focus_cf = focus_frame(lua, ctx, id)?;
    let origin = focus_cf.position;
    let target = cam_cf.position;
    let delta = [
        target[0] - origin[0],
        target[1] - origin[1],
        target[2] - origin[2],
    ];
    let full_dist = delta[0].hypot(delta[1]).hypot(delta[2]);
    if !full_dist.is_finite() || full_dist <= 1e-9 {
        return Ok(MultiValue::from_vec(vec![Value::Number(0.0)]));
    }
    let unit_dir = [
        delta[0] / full_dist,
        delta[1] / full_dist,
        delta[2] / full_dist,
    ];
    let inv_dir = [
        if unit_dir[0] != 0. { 1. / unit_dir[0] } else { 0. },
        if unit_dir[1] != 0. { 1. / unit_dir[1] } else { 0. },
        if unit_dir[2] != 0. { 1. / unit_dir[2] } else { 0. },
    ];

    let best_hit = {
        let w = ctx.borrow();
        let Some(root) = resolve_camera_root(&w, id) else {
            return Ok(MultiValue::from_vec(vec![Value::Number(0.0)]));
        };
        let ignore = IgnoreSet::new(&ignore_ids);
        if root_ignored(&w, root, &ignore) {
            return Ok(MultiValue::from_vec(vec![Value::Number(0.0)]));
        }
        let mut membership = HashMap::new();
        let mut cur_limit = full_dist;
        let mut ray_aabb = CamAabb::from_segment(origin, target);
        let mut hit_dist: Option<f64> = None;
        let mut mesh_work = 0;
        let mut terrain = Vec::new();

        let (cache, windowed) = super::geometry::RayCache::spatial_rows(&w, ray_aabb.low, ray_aabb.high);
        for part_id in cache.spatial_candidates(windowed, ray_aabb.low, ray_aabb.high) {
            if part_id == root {
                continue;
            }
            let Some(class_name) = w.nodes.class_name(part_id) else {
                continue;
            };
            // Terrain has no part pose. Limit voxel traversal to the segment
            // left over after finding the nearest ordinary part.
            if class_name == "Terrain" {
                if camera_candidate(&w, part_id, root, &ignore, &mut membership)
                {
                    terrain.push(part_id);
                }
                continue;
            }
            let kind = cam_part_kind(class_name);
            if kind == CamPartKind::NotCandidate {
                continue;
            }
            let Some((size, pos, rot, is_id)) = read_part_pose_fast(&w, part_id, class_name) else {
                continue;
            };
            let half = [size[0] * 0.5, size[1] * 0.5, size[2] * 0.5];
            let ext = obb_extents(&rot, half, is_id);
            if !ray_aabb.overlaps_center_extents(pos, ext)
                || !ray_overlaps_aabb(origin, unit_dir, inv_dir, pos, ext, cur_limit)
            {
                continue;
            }
            if !read_can_collide_fast(&w, part_id) || read_transparency_fast(&w, part_id) >= 0.95 {
                continue;
            }
            if !camera_candidate(&w, part_id, root, &ignore, &mut membership) {
                continue;
            }
            let shape = read_part_shape_fast(&w, part_id, kind);
            let rel = [
                origin[0] - pos[0],
                origin[1] - pos[1],
                origin[2] - pos[2],
            ];
            let local_o = if is_id { rel } else { mul_transpose(rot, rel) };
            let local_d = if is_id {
                unit_dir
            } else {
                mul_transpose(rot, unit_dir)
            };
            let mesh = if kind == CamPartKind::Mesh {
                super::geometry::FixedGeometry::camera_mesh(ctx, part_id, &mut mesh_work)?
            } else {
                None
            };
            let distance = if let Some(mesh) = mesh {
                mesh.camera_distance(local_o, local_d, cur_limit, &mut mesh_work)?
            } else {
                ray_primitive_dist(local_o, local_d, half, shape, cur_limit)
            };
            if let Some(t) = distance {
                if hit_dist.is_none_or(|prev| t < prev) {
                    cur_limit = t;
                    let end = [
                        origin[0] + unit_dir[0] * cur_limit,
                        origin[1] + unit_dir[1] * cur_limit,
                        origin[2] + unit_dir[2] * cur_limit,
                    ];
                    ray_aabb = CamAabb::from_segment(origin, end);
                    hit_dist = Some(t);
                }
            }
        }
        for id in terrain {
            let Some(trace) = super::geometry::camera_terrain(ctx, &w, id, origin, 1, &mut mesh_work)? else {
                continue;
            };
            if let Some(t) = trace(unit_dir, cur_limit, &mut mesh_work)? {
                cur_limit = t;
                hit_dist = Some(t);
            }
        }
        hit_dist
    };

    let cutoff = best_hit.map_or(0.0, |hit| (full_dist - hit).max(0.0));
    Ok(MultiValue::from_vec(vec![Value::Number(cutoff)]))
}

pub fn install(lua: &Lua, ctx: &WorldRef) -> mlua::Result<()> {
    for key in ["CFrame", "CoordinateFrame"] {
        world::register_setter(ctx, key, |lua, ctx, id, value| {
            if !world::is_a(ctx, id, "Camera") {
                return Ok(false);
            }
            camera(ctx, id)?;
            let Value::UserData(data) = &value else {
                return Err(error("camera transform requires a CFrame"));
            };
            let cf = super::cframe::userdata_value(data)?;
            set_camera_cframe(lua, ctx, id, cf)?;
            Ok(true)
        });
    }
    world::register_getter(ctx, "CoordinateFrame", |lua, ctx, id| {
        if !world::is_a(ctx, id, "Camera") {
            return Ok(None);
        }
        camera(ctx, id)?;
        values::from_json(lua, &world::get_property(ctx, id, "CFrame")?).map(Some)
    });
    for key in ["Focus", "focus"] {
        world::register_getter(ctx, key, |lua, ctx, id| {
            if !world::is_a(ctx, id, "Camera") {
                return Ok(None);
            }
            camera(ctx, id)?;
            let cf = focus_frame(lua, ctx, id)?;
            Ok(Some(Value::UserData(super::cframe::new_userdata(lua, cf)?)))
        });
        world::register_setter(ctx, key, |lua, ctx, id, value| {
            if !world::is_a(ctx, id, "Camera") {
                return Ok(false);
            }
            camera(ctx, id)?;
            let Value::UserData(data) = &value else {
                return Err(error("Camera.Focus requires a CFrame"));
            };
            validate_frame(&super::cframe::userdata_value(data)?)?;
            let encoded = values::to_json(lua, &value)?;
            world::set_property(lua, ctx, id, "Focus", encoded)?;
            Ok(true)
        });
    }
    world::register_getter(ctx, "CameraType", |lua, ctx, id| {
        if !world::is_a(ctx, id, "Camera") {
            return Ok(None);
        }
        camera(ctx, id)?;
        // The client's own camera starts in Custom; any other Camera has the class
        // default (Roblox, checked: Instance.new("Camera").CameraType is Fixed).
        let stored = world::stored_property(ctx, id, "CameraType");
        let current = current_camera(ctx).as_deref() == Some(id);
        let code = match stored {
            Some(value) => parse_camera_type(&value).ok(),
            None if current => Some(5),
            None => world::get_property(ctx, id, "CameraType")
                .ok()
                .and_then(|v| parse_camera_type(&v).ok()),
        }
        .unwrap_or(5);
        values::from_json(lua, &camera_type_json(code)).map(Some)
    });
    world::register_setter(ctx, "CameraType", |lua, ctx, id, value| {
        if !world::is_a(ctx, id, "Camera") {
            return Ok(false);
        }
        camera(ctx, id)?;
        let encoded = values::to_json(lua, &value)?;
        let code = parse_camera_type(&encoded)?;
        world::set_property(lua, ctx, id, "CameraType", camera_type_json(code))?;
        Ok(true)
    });
    world::register_getter(ctx, "HeadScale", |_, ctx, id| {
        if !world::is_a(ctx, id, "Camera") {
            return Ok(None);
        }
        camera(ctx, id)?;
        Ok(Some(Value::Number(head_scale_val(ctx, id))))
    });
    world::register_setter(ctx, "HeadScale", |lua, ctx, id, value| {
        if !world::is_a(ctx, id, "Camera") {
            return Ok(false);
        }
        camera(ctx, id)?;
        let n = finite_number_arg(Some(&value), "Camera.HeadScale")?;
        if n <= 0. {
            return Err(error("Camera.HeadScale must be positive"));
        }
        world::set_property(lua, ctx, id, "HeadScale", json!(n))?;
        Ok(true)
    });
    for key in ["HeadLocked", "VRTiltAndRollEnabled"] {
        world::register_keyed_getter(ctx, key, |_, ctx, id, key| {
            if !world::is_a(ctx, id, "Camera") {
                return Ok(None);
            }
            camera(ctx, id)?;
            let default = key == "HeadLocked";
            Ok(Some(Value::Boolean(bool_prop_or(ctx, id, key, default))))
        });
        world::register_keyed_setter(ctx, key, |lua, ctx, id, key, value| {
            if !world::is_a(ctx, id, "Camera") {
                return Ok(false);
            }
            camera(ctx, id)?;
            let Value::Boolean(b) = value else {
                return Err(error(format!("Camera.{key} expects a boolean")));
            };
            world::set_property(lua, ctx, id, key, json!(b))?;
            Ok(true)
        });
    }
    world::register_method(ctx, "Camera", "WorldToViewportPoint", |l, c, i, a| {
        project(l, c, i, a, false)
    });
    world::register_method(ctx, "Camera", "WorldToScreenPoint", |l, c, i, a| {
        project(l, c, i, a, true)
    });
    world::register_method(ctx, "Camera", "ViewportPointToRay", |l, c, i, a| {
        point_to_ray(l, c, i, a, false)
    });
    world::register_method(ctx, "Camera", "ScreenPointToRay", |l, c, i, a| {
        point_to_ray(l, c, i, a, true)
    });
    world::register_method(
        ctx,
        "Camera",
        "GetPartsObscuringTarget",
        get_parts_obscuring_target,
    );
    world::register_method(
        ctx,
        "Camera",
        "GetLargestCutoffDistance",
        get_largest_cutoff_distance,
    );
    world::register_method(ctx, "Camera", "GetRenderCFrame", get_render_cframe);
    world::register_method(ctx, "BasePart", "GetRenderCFrame", part_render_cframe);
    world::register_method(ctx, "Camera", "PanUnits", pan_units);
    world::register_method(ctx, "Camera", "TiltUnits", tilt_units);
    world::register_method(ctx, "Camera", "Zoom", zoom);
    world::register_method(ctx, "Camera", "ZoomToExtents", zoom_to_extents);
    world::register_method(ctx, "Camera", "Interpolate", interpolate);
    world::register_getter(ctx, "CameraSubject", camera_subject);
    world::register_getter(ctx, "ViewportSize", |lua, ctx, id| {
        if !world::is_a(ctx, id, "Camera") {
            return Ok(None);
        }
        camera(ctx, id)?;
        values::from_json(lua, &json!({"$vector2":surface(ctx,id).viewport()})).map(Some)
    });
    world::register_setter(ctx, "ViewportSize", |_, ctx, id, _| {
        if world::is_a(ctx, id, "Camera") {
            return Err(error("Camera.ViewportSize is read-only"));
        }
        Ok(false)
    });
    for key in [
        "FieldOfView",
        "DiagonalFieldOfView",
        "MaxAxisFieldOfView",
        "FieldOfViewMode",
    ] {
        world::register_keyed_setter(ctx, key, move |l, c, i, k, v| set_lens(l, c, i, k, v));
    }
    for key in [
        "DiagonalFieldOfView",
        "MaxAxisFieldOfView",
        "FieldOfViewMode",
    ] {
        world::register_keyed_getter(ctx, key, |lua, ctx, id, key| {
            if !world::is_a(ctx, id, "Camera") {
                return Ok(None);
            }
            camera(ctx, id)?;
            let value = if key == "FieldOfViewMode" {
                mode_json(mode(ctx, id)?)
            } else {
                fov_fields(vertical(ctx, id)?, surface(ctx, id))[key].clone()
            };
            values::from_json(lua, &value).map(Some)
        });
    }
    world::register_setter(ctx, "CurrentCamera", |lua, ctx, id, value| {
        if !world::is_a(ctx, id, "Workspace") {
            return Ok(false);
        }
        let encoded = values::to_json(lua, &value)?;
        if !encoded.is_null() {
            let camera_id = encoded
                .get("$ref")
                .and_then(Json::as_str)
                .ok_or_else(|| error("CurrentCamera expects a Camera or nil"))?;
            camera(ctx, camera_id)?;
        }
        world::set_property(lua, ctx, id, "CurrentCamera", encoded)?;
        Ok(true)
    });
    refresh(lua, ctx)
}

#[cfg(test)]
#[path = "camera_tests.rs"]
mod tests;
