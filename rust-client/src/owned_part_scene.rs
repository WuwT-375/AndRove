//! Small physics view of the received scene. Does not retain a world snapshot.
use super::{owned_part_dynamics::{AngularDrive, AngularTarget, Loads, Servo, WorldMoment}, physics_properties as received};
pub(crate) use crate::rust_host::geometry::{primitives_overlap, PosedPrimitive};
use rove_client_core::{
    physics::{OrientedBox, OrientedSurface},
    world::{ReadOnlyField, ReadOnlyNode, WorldView},
};
use serde_json::{json, Value};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    sync::{Arc, OnceLock},
};

fn constructors() -> &'static Value {
    static CATALOG: OnceLock<Value> = OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../runtime/owned-physics-constructors-745.json"
        ))
        .expect("pinned owned physics constructors")
    })
}

pub(crate) fn air_enabled(view:&WorldView,root:&str) -> bool {
    view.get_property(root, "FluidForces")
        .and_then(|v| crate::rust_host::client_data::enum_code("FluidForces", &v)) == Some(1)
}

fn atmosphere(view:&WorldView,id:&str,start:f64) -> Option<(crate::rust_host::frame_phases::local_physics::OwnedAir,f64)> {
    let root = workspace(view,id)?;
    if !air_enabled(view,&root) || view.get_property(id,"EnableFluidForces")==Some(json!(false)) { return None; }
    let density = view.get_property(&root,"AirDensity").and_then(|v|v.as_f64()).unwrap_or(0.0012);
    if density<=0. { return None; }
    let wind = view.get_property(&root,"GlobalWind").as_ref().and_then(vec3_ref).unwrap_or_default();
    let gust = view.get_property(&root,"AirTurbulenceIntensity").and_then(|v|v.as_f64()).unwrap_or_default();
    Some((crate::rust_host::frame_phases::local_physics::OwnedAir::new(wind,density,gust),start))
}

pub(crate) fn gravity(view:&WorldView, root:&str) -> Option<f64> {
    received::property(view,root,"Gravity")?.as_f64()
        .filter(|g|(0.0..=crate::live_physics::MAX_LOCAL_GRAVITY).contains(g))
}

pub(crate) fn field(view: &WorldView, id: &str, name: &str) -> Option<Value> {
    let wire = match name {
        "Size" => Some("size"),
        "Shape" => Some("shape"),
        "MaxFrictionTorque" => crate::rust_host::world_aliases::wire_key(view.class_name(id)?, name),
        _ => None,
    };
    let key = match wire {
        Some(alias) => received::latest_key(&view.read_only_node(id)?, name, alias),
        None => name,
    };
    if let Some(v) = view.get_property(id, key) {
        return Some(v);
    }
    if let Some(v) = received::property(view, id, name) {
        return Some(v);
    }
    if !received::constructor_known(view, id) {
        return None;
    }
    let class = view.class_name(id)?;
    // Non-scriptable constructor fields also used by the Python adapter.
    if class == "Part" && name == "Shape" {
        return Some(json!(1));
    }
    if class == "Workspace" && name == "TouchesUseCollisionGroups" {
        return Some(json!(false));
    }
    // A Seat or VehicleSeat is a Part with a few more fields: the Part's
    // defaults (CanTouch true, ...) hold for the fields the server left out.
    let class = if is_seat(class) && name != "Size" { "Part" } else { class };
    constructors()["classes"][class]["properties"][name]
        .get("value")
        .cloned()
}
fn enum_field(view: &WorldView, id: &str, key: &str, default: i64) -> Option<i64> {
    match view.get_property(id,key) {
        Some(v) if matches!(key, "ActuatorType" | "AngularActuatorType") =>
            Some(crate::rust_host::client_data::actuator_mode(&v)),
        Some(v) => v.as_i64().or_else(|| v["$enum"]["value"].as_i64()),
        None => received::constructor_known(view,id).then_some(default),
    }
}
// Signed infinity is valid for caps only. A negative cap disables its
// drive, not the passive stops or the other axes of the assembly.
pub(crate) fn drive_limit(v: &Value) -> Option<f64> {
    match v.get("$number").and_then(Value::as_str) {
        Some("inf") => Some(f64::INFINITY),
        Some("-inf") => Some(0.),
        _ => v.as_f64(),
    }
}

fn drive_limits(v: &Value) -> Option<[f64;3]> {
    let [x,y,z] = v.get("$vector3").unwrap_or(v).as_array()?.as_slice() else { return None };
    Some([drive_limit(x)?,drive_limit(y)?,drive_limit(z)?])
}

// Only a known zero actuator budget makes the pose irrelevant. A zero
// velocity target can still brake, and rigid drives ignore their caps.
fn powerless_drive(view:&WorldView,id:&str,class:&str) -> bool {
    let Some(node) = view.read_only_node(id) else { return false };
    let zero = |key| node.property(key).as_ref().and_then(drive_limit).is_some_and(|v|v<=0.);
    let axes = || node.property("MaxAxesForce").as_ref().and_then(drive_limits)
        .is_some_and(|v|v.iter().all(|x|*x<=0.));
    let flexible = || field(view,id,"RigidityEnabled")==Some(json!(false));
    match class {
        "VectorForce"|"Torque" => field(view,id,if class=="VectorForce" {"Force"} else {"Torque"})
            .as_ref().and_then(vec3_ref)==Some([0.;3]),
        "LineForce" => node.property("Magnitude").and_then(|v|v.as_f64())==Some(0.)
            || (zero("MaxForce") && node.property_bool("InverseSquareLaw")==Some(true)),
        "SpringConstraint"|"TorsionSpringConstraint" => {
            let torsion = class=="TorsionSpringConstraint";
            // The owned-physics constructor catalog omits both spring classes.
            let off = |key| match node.property(key) {
                Some(v) => v.as_f64().is_some_and(|n|n<=0.),
                None => !torsion && received::constructor_known(view,id),
            };
            let disabled = |key| match node.property(key) {
                Some(v) => v.as_bool()==Some(false),
                None => received::constructor_known(view,id),
            };
            // Limit stops can supply impulses even with no spring torque or force.
            (zero(if torsion {"MaxTorque"} else {"MaxForce"}) || (off("Stiffness") && off("Damping")))
                && disabled("LimitsEnabled") && (!torsion || disabled("LimitEnabled"))
        }
        "AngularVelocity" => zero("MaxTorque"),
        "AlignOrientation" => zero("MaxTorque") && flexible(),
        "AlignPosition" => match enum_field(view,id,"ForceLimitMode",0) {
            Some(0) => zero("MaxForce") && flexible(),
            Some(1) => axes() && flexible(),
            _ => false,
        },
        "LinearVelocity" => {
            if field(view,id,"ForceLimitsEnabled")!=Some(json!(true)) { return false; }
            match (enum_field(view,id,"VelocityConstraintMode",2),enum_field(view,id,"ForceLimitMode",0)) {
                (Some(0),_) | (Some(1|2),Some(0)) => zero("MaxForce"),
                (Some(2),Some(1)) => axes(),
                (Some(1),Some(1)) => node.property("MaxPlanarAxesForce").is_some_and(|v|
                    v.get("$vector2").unwrap_or(&v).as_array().is_some_and(|a|
                        a.len()==2 && a.iter().all(|x|drive_limit(x).is_some_and(|n|n<=0.)))),
                _ => false,
            }
        }
        _ => false,
    }
}

fn inactive_rocket(n: &ReadOnlyNode) -> bool {
    n.property_bool("Active") == Some(false) || !n.has_property("Active")
        || (n.property_f64("MaxThrust") == Some(0.)
            && (n.property_f64("CartoonFactor") == Some(0.)
                || n.property_f64("TurnP") == Some(0.)
                || n.property_vec3("MaxTorque") == Some([0.;3])))
}

fn inactive_body_motor(view:&WorldView,id:&str,class:&str) -> bool {
    let Some(node) = view.read_only_node(id) else { return false };
    // Damping is independent of proportional gain for pose controllers.
    if node.property_f64("P")==Some(0.) &&
        (!matches!(class,"BodyGyro"|"BodyPosition") || node.property_f64("D")==Some(0.)) {
        return true;
    }
    let key = if matches!(class,"BodyGyro"|"BodyAngularVelocity") {"MaxTorque"} else {"MaxForce"};
    node.property_vec3(key)==Some([0.;3])
}

fn vec3_ref(value: &Value) -> Option<[f64; 3]> {
    let values = value.get("$vector3").unwrap_or(value).as_array()?;
    if values.len() != 3 {
        return None;
    }
    let mut result = [0.; 3];
    for (output, value) in result.iter_mut().zip(values) {
        *output = value.as_f64().filter(|n| n.is_finite())?;
    }
    Some(result)
}

fn shared_node_id(view: &WorldView, id: &str) -> Arc<str> {
    view.read_only_node(id)
        .map(|n| n.shared_id())
        .unwrap_or_else(|| Arc::from(id))
}

fn workspace_within(view: &WorldView, id: &str, hops: usize) -> Option<Arc<str>> {
    if hops == 0 {
        return None;
    }
    match view.class_name(id) {
        Some("Workspace") => return view.read_only_node(id).map(|n| n.shared_id()),
        Some("WorldModel") => return None,
        _ => {}
    }
    let mut cursor = view.parent(id)?;
    for _ in 1..hops {
        match view.class_name(cursor) {
            Some("Workspace") => return view.read_only_node(cursor).map(|n| n.shared_id()),
            Some("WorldModel") => return None,
            _ => {}
        }
        cursor = view.parent(cursor)?;
    }
    None
}

pub(crate) fn workspace(view: &WorldView, id: &str) -> Option<Arc<str>> {
    workspace_within(view, id, 256)
}

fn node_workspace(view: &WorldView, node: &ReadOnlyNode) -> Option<Arc<str>> {
    if node.class_name() == "Workspace" {
        return Some(node.shared_id());
    }
    let ReadOnlyField::Value(parent) = node.parent() else {
        return None;
    };
    workspace_within(view, parent, 255)
}

fn size_node(view: &WorldView, node: &ReadOnlyNode) -> Option<[f64; 3]> {
    let raw = if let Some(v) = node.property(received::latest_key(node,"Size","size")) {
        vec3_ref(&v)
    } else if node.class_name() == "Part" && received::constructor_known(view, node.id()) {
        constructors()["classes"]["Part"]["properties"]["Size"]
            .get("value")
            .and_then(vec3_ref)
    } else {
        received::vector(received::property(view, node.id(), "Size"))
    };
    raw.filter(|v| v.iter().all(|v| *v > 0. && *v < 1e9))
}

pub(crate) fn size(view: &WorldView, id: &str) -> Option<[f64; 3]> {
    let node = view.read_only_node(id)?;
    size_node(view, &node)
}

fn explicit_box(node:&ReadOnlyNode) -> bool {
    // Missing fidelity is common on received meshes and does not prove
    // that their hulls can be replaced by the oriented size box.
    node.property("CollisionFidelity").is_some_and(|v|crate::physical_config::fidelity(&v)==Some(2))
}

fn collision_hulls(node:&ReadOnlyNode)->Option<Arc<crate::physical_config::Hulls>> {
    let mode=node.property("CollisionFidelity").and_then(|v|crate::physical_config::fidelity(&v));
    crate::physical_config::collision_hulls(&node.property("PhysicalConfigData")?,mode)
}

fn mesh_class(class:&str)->bool {
    matches!(class,"MeshPart"|"UnionOperation"|"PartOperation"|"NegateOperation"|"IntersectOperation")
}

fn mesh_volume(view:&WorldView,id:&str,size:[f64;3])->Option<f64> {
    if !view.class_name(id).is_some_and(mesh_class) {return None;}
    crate::rust_host::geometry::part_mass_properties::scaled_mesh_geometry(
        size,view.get_property(id,"InitialSize").as_ref(),view.get_property(id,"UnscaledVolume").as_ref()
    ).map(|(_,v)|f64::from(v))
}

// CenterOfMass is already in scaled part coordinates. Like the script
// reader, use it only while no newer shape or mass geometry supersedes it.
fn reported_mesh_center(node: &ReadOnlyNode) -> Option<[f64;3]> {
    if !node.has_property("CenterOfMass") { return None; }
    let created = node.created_sequence().unwrap_or(0);
    let revision = |key| node.metadata_u64("property_revisions",key).unwrap_or(created);
    let report = revision("CenterOfMass");
    if ["Size","size","Shape","shape","InitialSize","UnscaledVolume","UnscaledCofm",
        "PhysicalConfigData","CollisionFidelity"].iter().any(|key| revision(key) > report) {
        return None;
    }
    node.property_vec3("CenterOfMass")
        .or_else(|| vec3_ref(&node.property("CenterOfMass")?))
        .filter(|v| v.iter().all(|x| x.is_finite()))
}

fn received_mesh_offset(node:&ReadOnlyNode,size:impl FnOnce()->Option<[f64;3]>)->Option<[f64;3]> {
    if !mesh_class(node.class_name()) { return None; }
    if let Some(center) = reported_mesh_center(node) { return Some(center); }
    let local = node.property_vec3("UnscaledCofm")
        .or_else(|| vec3_ref(&node.property("UnscaledCofm")?))?;
    let (scale,_) = crate::rust_host::geometry::part_mass_properties::scaled_mesh_geometry(
        size()?,node.property("InitialSize").as_ref(),node.property("UnscaledVolume").as_ref()
    )?;
    Some(std::array::from_fn(|i| {
        let c=local[i] as f32*scale[i];
        if c.is_finite() {f64::from(c)} else {0.}
    }))
}

fn block_marker(node:&ReadOnlyNode)->bool {
    node.small_property("PhysicalConfigData").is_some_and(|v|
        v.as_str()==Some("CSGPHS\0\0\0\0BLOCK") ||
        v["$bytes_hex"].as_str().is_some_and(|s|s.eq_ignore_ascii_case("43534750485300000000424c4f434b")))
}

fn primitive_node(view:&WorldView,node:&ReadOnlyNode) -> Option<i64> {
    match node.class_name() {
        class if crate::collision_world::ShapeKind::has_shape(class) => touch_shape_node(view,node),
        "VehicleSeat" |
        "TrussPart" | "WedgePart" | "CornerWedgePart" => touch_shape_node(view,node),
        class if mesh_class(class) && (explicit_box(node) || block_marker(node) ||
            (node.property_bool("Anchored")!=Some(true) && node.has_property("PhysicalConfigData"))) => Some(1),
        _=>None,
    }
}

pub(crate) fn moving_shape(view: &WorldView,id: &str) -> Option<i64> {
    primitive_node(view,&view.read_only_node(id)?)
}

pub(crate) fn moments(size: [f64;3], shape: i64) -> [f64;3] {
    if matches!(shape,3..=5) {
        if let Some((_,tensor)) = crate::rust_host::frame_phases::local_physics::unit_primitive(size,shape) {
            return std::array::from_fn(|i|tensor[i][i]);
        }
    }
    if shape==0 { return [size.into_iter().fold(f64::INFINITY,f64::min).powi(2)/10.;3]; }
    if shape==2 {
        let r2 = size[1].min(size[2]).powi(2)/4.;
        let transverse = (3.*r2+size[0].powi(2))/12.;
        return [r2/2.,transverse,transverse];
    }
    std::array::from_fn(|i| (size[(i+1)%3].powi(2)+size[(i+2)%3].powi(2))/12.)
}

/// The solid a BasePart touches with, as Enum.PartType numbers (Ball 0,
/// Block 1, Cylinder 2, Wedge 3, CornerWedge 4, Capsule 5). MeshPart, UnionOperation and
/// every other class use the oriented box of Size; a listener narrows that to
/// the hulls in its PhysicalConfigData when they decode (`touch_hulls`).
/// A Part whose Shape was never received is a Block only when its creation
/// was complete (the constructor default).
pub(crate) fn touch_shape(view: &WorldView, id: &str) -> Option<i64> {
    let node = view.read_only_node(id)?;
    touch_shape_node(view, &node)
}

fn touch_shape_node(view: &WorldView, node: &ReadOnlyNode) -> Option<i64> {
    match node.class_name() {
        "WedgePart" => Some(3),
        "CornerWedgePart" => Some(4),
        class if crate::collision_world::ShapeKind::has_shape(class) => match node.property(received::latest_key(node,"Shape","shape")) {
            Some(v) => crate::collision_world::ShapeKind::part_type(&v),
            None => received::constructor_known(view, node.id()).then_some(1),
        },
        _ => Some(1),
    }
}

/// The collision hulls a MeshPart or union replicates (PhysicalConfigData),
/// when they decode; otherwise it touches with its box.
pub(crate) fn touch_hulls(
    node: &ReadOnlyNode,
    parents: &HashMap<String, String>,
) -> Option<Arc<crate::physical_config::Hulls>> {
    if !isa(node.class_name(), "TriangleMeshPart", parents) {
        return None;
    }
    collision_hulls(node)
}

use crate::live_physics::parse_frame_rotation as received_rotation;

fn node_bounds(view: &WorldView, node: &ReadOnlyNode) -> Option<OrientedBox> {
    let frame = crate::physics_properties::node_frame(node)?;
    OrientedBox::new(
        vec3_ref(frame.get("position")?)?,
        size_node(view, node)?.map(|v| v / 2.),
        received_rotation(&frame)?,
    )
    .ok()
}

/// A part's received pose as a `$cframe` (position and 3x3 rotation), with
/// the precedence node_bounds uses.
pub(crate) fn received_cframe(view: &WorldView, id: &str) -> Option<serde_json::Value> {
    let node = view.read_only_node(id)?;
    let b = node_bounds(view, &node)?;
    Some(serde_json::json!({"$cframe":{"position":b.center,"rotation":b.rotation}}))
}

fn bounds(view: &WorldView, id: &str) -> Option<OrientedBox> {
    let node = view.read_only_node(id)?;
    node_bounds(view, &node)
}

fn bytes(v: &Value) -> Option<Cow<'_, [u8]>> {
    if let Some(s) = v.as_str().filter(|s| s.len() <= 4096) {
        return Some(Cow::Borrowed(s.as_bytes()));
    }
    let s = v
        .get("$bytes_hex")?
        .as_str()
        .filter(|s| s.len() <= 8192 && s.len() % 2 == 0)?;
    let mut decoded = Vec::with_capacity(s.len() / 2);
    for c in s.as_bytes().chunks_exact(2) {
        decoded.push(((c[0] as char).to_digit(16)? * 16 + (c[1] as char).to_digit(16)?) as u8);
    }
    Some(Cow::Owned(decoded))
}

fn validate_collision_rows(rows: &[(u8, &str, u32)]) -> Option<()> {
    if rows.is_empty() || rows.len() > 32 {
        return None;
    }
    let mut seen_ids = 0u32;
    let mut names = HashSet::with_capacity(rows.len());
    for &(id, name, _) in rows {
        if id >= 32
            || name.is_empty()
            || name.len() > 100
            || name.contains('\0')
            || (seen_ids & (1u32 << id)) != 0
            || !names.insert(name)
            || (id == 0) != (name == "Default")
        {
            return None;
        }
        seen_ids |= 1u32 << id;
    }
    (seen_ids & 1 != 0).then_some(())
}

fn with_collision_rows<T>(
    view: &WorldView, root: &str,
    read: impl FnOnce(&[(u8, &str, u32)]) -> T,
) -> Option<T> {
    const DEFAULT: &[(u8, &str, u32)] = &[(0, "Default", u32::MAX)];
    // Choose the source before decoding: an explicit empty workspace
    // matrix resets the rules, and malformed rows must not revive stale ones.
    let matrix = |id: &str| {
        let node = view.read_only_node(id)?;
        let key = received::latest_key(&node, "CollisionGroupData", "CollisionGroups");
        Some((key, node.property(key)?))
    };
    let Some((key, value)) = matrix(root).or_else(|| view.physics_service_id().and_then(matrix)) else {
        return received::constructor_known(view, root).then(|| read(DEFAULT));
    };
    let raw = bytes(&value)?;
    if raw.is_empty() {
        return Some(read(DEFAULT));
    }
    let mut rows;
    if key == "CollisionGroupData" {
        if raw.len() < 2 || raw[0] != 1 || !(1..=32).contains(&raw[1]) {
            return None;
        }
        let count = raw[1] as usize;
        rows = Vec::with_capacity(count);
        let mut at = 2;
        for _ in 0..count {
            let header = raw.get(at..at + 7)?;
            if header[1] != 4 {
                return None;
            }
            let (id, mask, len) = (
                header[0],
                u32::from_le_bytes(header[2..6].try_into().ok()?),
                header[6] as usize,
            );
            at += 7;
            let name = std::str::from_utf8(raw.get(at..at + len)?).ok()?;
            at += len;
            rows.push((id, name, mask));
        }
        if at != raw.len() {
            return None;
        }
    } else {
        let text = std::str::from_utf8(&raw).ok()?;
        rows = Vec::new();
        for row in text.split('\\') {
            let mut parts = row.split('^');
            let (Some(f0), Some(f1), Some(f2), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                return None;
            };
            let mask = f2.parse::<i64>().ok()?;
            if !(-(1_i64 << 31)..(1_i64 << 32)).contains(&mask) {
                return None;
            }
            rows.push((f1.parse::<u8>().ok()?, f0, mask as u32));
            if rows.len() > 32 {
                return None;
            }
        }
    }
    validate_collision_rows(&rows)?;
    Some(read(&rows))
}

pub(crate) struct CharacterGroups {
    table: ReceivedGroups,
    excluded: u32,
}

pub(crate) struct ReceivedGroups {
    names: HashMap<String, u8>,
    registered: u32,
    masks: [u32; 32],
}

impl CharacterGroups {
    pub(crate) fn read(view: &WorldView, workspace: &str, root: &str) -> Option<Self> {
        let node = view.read_only_node(root)?;
        let table = ReceivedGroups::read(view, workspace)?;
        let player = table.id(&node).unwrap_or(0);
        let excluded = table.registered & !table.allowed(player);
        (excluded != 0).then_some(Self { table, excluded })
    }

    pub(crate) fn excludes(&self, node: &ReadOnlyNode) -> bool {
        self.excluded & (1 << self.table.id(node).unwrap_or(0)) != 0
    }
}

impl ReceivedGroups {
    pub(crate) fn read(view: &WorldView, workspace: &str) -> Option<Self> {
        with_collision_rows(view, workspace, |rows| {
            let mut masks = [0; 32];
            for &(id, _, mask) in rows { masks[id as usize] = mask; }
            Self {
                names: rows.iter().map(|&(id, name, _)| (name.to_owned(), id)).collect(),
                registered: rows.iter().fold(0, |bits, row| bits | (1 << row.0)),
                masks,
            }
        })
    }

    pub(crate) fn allowed(&self, id: u8) -> u32 {
        let mut allowed = self.masks[id as usize] & self.registered;
        let mut candidates = allowed;
        while candidates != 0 {
            let other = candidates.trailing_zeros();
            if self.masks[other as usize] & (1 << id) == 0 { allowed &= !(1 << other); }
            candidates &= candidates - 1;
        }
        allowed
    }

    pub(crate) fn id(&self, node: &ReadOnlyNode) -> Option<u8> {
        // Preserve the original name > encoded name > id tie-break for
        // snapshots, but honor newer membership changes in any format.
        let name = received::latest_key(node, "CollisionGroup", "CollisionGroupReplicate");
        let key = received::latest_key(node, name, "CollisionGroupId");
        let Some(value) = node.property(key) else { return Some(0) };
        if key != "CollisionGroupId" {
            let raw = bytes(&value)?;
            let encoded = key == "CollisionGroupReplicate";
            let name = raw.get(usize::from(encoded)..)?;
            if encoded && name.is_empty() { return Some(0); }
            return self.names.get(std::str::from_utf8(name).ok()?).copied();
        }
        let id = value.as_u64()?;
        (id < 32 && self.registered & (1 << id) != 0).then_some(id as u8)
    }

    // Isolated bodies need a known membership: an incomplete streamed
    // record without a group field is not evidence of Default.
    fn body_id(&self, view: &WorldView, node: &ReadOnlyNode) -> Option<u8> {
        if !node.has_property("CollisionGroup") && !node.has_property("CollisionGroupReplicate")
            && !node.has_property("CollisionGroupId") && !received::constructor_known(view, node.id())
        { return None; }
        self.id(node)
    }
}
fn isa<'a>(mut class: &'a str, target: &str, parents: &'a HashMap<String, String>) -> bool {
    for _ in 0..128 {
        if class == target {
            return true;
        }
        let Some(p) = parents.get(class) else {
            return false;
        };
        class = p;
    }
    false
}
// Relative to the parent half extents. Signed one-based axis indices
// preserve the slope after a nonuniform resize or parent pose update.
pub(crate) struct MeshPiece {
    center:[f64;3],
    half:[f64;3],
    primitive:Option<(u8,[i8;3])>,
    vertices:Box<[[f64;3]]>,
}

impl MeshPiece {
    fn classify(mask:u8,points:&[[f64;3]],lo:[f64;3],hi:[f64;3])->Option<(u8,[i8;3])> {
        if mask==255 {return Some((1,[1,2,3]));}
        let (shape,corners):(u8,&[usize])=match mask.count_ones() {
            6=>(3,&[0,1,4,5,6,7]),
            5=>(4,&[0,1,3,4,5]),
            _=>return None,
        };
        // Try all 24 proper cube rotations. Matching the extreme corners
        // is necessary but an extra vertex may protrude above a slope.
        for x in 0..3 {
            for y in 0..3 {
                if x==y {continue;}
                let z=3-x-y;
                let parity=if (x+1)%3==y {1i8} else {-1};
                for sx in [-1i8,1] {for sy in [-1i8,1] {
                    let sign=[sx,sy,sx*sy*parity];
                    let axes=[x,y,z];
                    let mut rotated=0u8;
                    for &corner in corners {
                        let mut index=0;
                        for i in 0..3 {
                            if (corner&(1<<i)!=0) != (sign[i]<0) {index|=1usize<<axes[i];}
                        }
                        rotated|=1<<index;
                    }
                    if rotated!=mask {continue;}
                    if points.iter().all(|p|{
                        let [u,v,w]=std::array::from_fn(|i|{
                            let k=axes[i];
                            let t=(p[k]-lo[k])/(hi[k]-lo[k]);
                            if sign[i]<0 {1.-t} else {t}
                        });
                        if shape==3 {v<=w} else {v<=u && v<=1.-w}
                    }) {
                        return Some((shape,std::array::from_fn(|i|sign[i]*(axes[i] as i8+1))));
                    }
                }}
            }
        }
        None
    }

    pub(crate) fn decode(node:&ReadOnlyNode)->Option<Vec<Self>> {
        Self::from_hulls(Self::source(node)?.as_ref())
    }

    pub(crate) fn source(node:&ReadOnlyNode)->Option<Arc<crate::physical_config::Hulls>> {
        if !mesh_class(node.class_name()) { return None; }
        collision_hulls(node)
    }

    pub(crate) fn from_hulls(hulls:&crate::physical_config::Hulls)->Option<Vec<Self>> {
        let extent:[f64;3]=std::array::from_fn(|i|hulls.max[i]-hulls.min[i]);
        if extent.iter().any(|&v|v<=1e-9) {return None;}
        hulls.hulls.iter().map(|points|{
            if points.len()<4 {return None;}
            let mut lo=hulls.max;
            let mut hi=hulls.min;
            for p in points {
                for i in 0..3 {
                    if p[i]<hulls.min[i] || p[i]>hulls.max[i] {return None;}
                    lo[i]=lo[i].min(p[i]);
                    hi[i]=hi[i].max(p[i]);
                }
            }
            if (0..3).any(|i|hi[i]<=lo[i]) {return None;}
            let mut mask=0u8;
            for p in points {
                if (0..3).all(|i|p[i]==lo[i] || p[i]==hi[i]) {
                    let corner=(0..3).fold(0usize,|v,i|v|(usize::from(p[i]==hi[i])<<i));
                    mask|=1<<corner;
                }
            }
            let primitive=Self::classify(mask,points,lo,hi);
            let vertices=if primitive.is_some() {Box::default()} else {
                points.iter().map(|p|std::array::from_fn(|i|
                    (p[i]-hulls.min[i])*2./extent[i]-1.)).collect::<Box<[_]>>()
            };
            Some(Self{
                primitive,vertices,
                center:std::array::from_fn(|i|((lo[i]-hulls.min[i])+(hi[i]-hulls.max[i]))/extent[i]),
                half:std::array::from_fn(|i|(hi[i]-lo[i])/extent[i]),
            })
        }).collect()
    }

    pub(crate) fn walk(&self, parent: &crate::collision_world::Collider,
        mut emit: impl FnMut(crate::collision_world::Collider)) -> Option<()> {
        use crate::collision_world::{Collider,ShapeKind};
        let frame = OrientedBox::new(parent.center,parent.half,parent.rotation).ok()?;
        if let Some((shape,_)) = self.primitive {
            let b = self.placed(frame)?;
            emit(Collider::from_half(ShapeKind::of("Part", Some(shape.into())),
                b.center,b.rotation,b.half_size,false));
        } else {
            let points = self.vertices.iter().map(|p| std::array::from_fn(|i|
                frame.center[i]+(0..3).map(|j|frame.rotation[3*i+j]*frame.half_size[j]*p[j]).sum::<f64>()
            )).collect();
            let hull = crate::rust_host::geometry::FixedGeometry::from_hulls(vec![points]);
            hull.walk_faces(parent.minimum,parent.maximum,1e-6,|face|
                crate::rust_host::frame_phases::local_physics::walk_triangle(face,&mut emit)).then_some(())?;
        }
        Some(())
    }

    fn placed(&self,parent:OrientedBox)->Option<OrientedBox> {
        let center=std::array::from_fn(|i|parent.center[i]+(0..3)
            .map(|j|parent.rotation[3*i+j]*parent.half_size[j]*self.center[j]).sum::<f64>());
        let (_,axes)=self.primitive.unwrap_or((1,[1,2,3]));
        let indices=axes.map(|a|a.unsigned_abs() as usize-1);
        let half=indices.map(|i|parent.half_size[i]*self.half[i]);
        let rotation=std::array::from_fn(|i|parent.rotation[i/3*3+indices[i%3]]*f64::from(axes[i%3].signum()));
        OrientedBox::new(center,half,rotation).ok()
    }
}

#[derive(Clone)]
pub(crate) struct Item {
    group: Option<u8>,
    pub id: String,
    pub workspace: Arc<str>,
    pub bounds: Option<OrientedBox>,
    pub supported: bool,
    pub anchored: bool,
    /// The touch solid (`touch_shape`); listeners only.
    pub shape: Option<i64>,
    /// A MeshPart's or union's decoded collision hulls (PhysicalConfigData),
    /// used instead of its box; listeners only.
    pub hulls: Option<Arc<crate::physical_config::Hulls>>,
}
impl Item {
    pub(crate) fn world_extent(b:&OrientedBox) -> [f64;3] {
        std::array::from_fn(|i| (0..3)
            .map(|j| b.rotation[i*3+j].abs()*b.half_size[j]).sum())
    }
    pub(crate) fn has_collision_group(&self) -> bool { self.group.is_some() }
    /// Whether `source` shares volume with this listener's real solid.
    pub fn overlaps(&self, source: &PosedPrimitive) -> bool {
        let (Some(bounds), Some(shape)) = (self.bounds, self.shape) else {
            return false;
        };
        let target = PosedPrimitive {
            position: bounds.center,
            rotation: bounds.rotation,
            size: bounds.half_size.map(|v| v * 2.),
            shape,
        };
        if primitives_overlap(source, &target) != Some(true) {
            return false;
        }
        let Some(hulls) = &self.hulls else { return true };
        // Inside the box: a union or MeshPart touches with its hulls (a
        // house-shaped hitbox does not reach into the garage cut out of it).
        let r = bounds.rotation;
        hulls.scaled_to(target.size).iter().any(|hull| {
            let world: Vec<[f64; 3]> = hull
                .iter()
                .map(|p| {
                    [0, 1, 2].map(|i| {
                        bounds.center[i] + r[i * 3] * p[0] + r[i * 3 + 1] * p[1] + r[i * 3 + 2] * p[2]
                    })
                })
                .collect();
            crate::rust_host::geometry::hull_overlaps_primitive(&world, source) == Some(true)
        })
    }
}

/// Character sensors can move independently of the rig. Isolated body
/// contacts use the separate, anchored-only list in Scene::build.
fn listener_item(view: &WorldView, parents: &HashMap<String, String>, id: &str) -> Option<Item> {
    let node = view.read_only_node(id)?;
    // A Seat or VehicleSeat is touch-interested without a script: touching
    // one is how a character sits (the server seats it), welded into an
    // unanchored vehicle or not. A disabled seat seats no one.
    let seat = is_seat(node.class_name());
    let anchored = field(view, id, "Anchored").and_then(|v| v.as_bool());
    if !isa(node.class_name(), "BasePart", parents)
        || (!seat && anchored.is_none())
        || (seat && field(view, id, "Disabled") == Some(json!(true)))
        || field(view, id, "CanTouch") != Some(json!(true))
    {
        return None;
    }
    let shape = touch_shape_node(view, &node);
    Some(Item {
        group: None,
        id: id.into(),
        workspace: node_workspace(view, &node)?,
        bounds: node_bounds(view, &node),
        supported: shape.is_some(),
        anchored: anchored.unwrap_or(false),
        shape,
        hulls: touch_hulls(&node, parents),
    })
}

pub(crate) fn is_seat(class: &str) -> bool {
    matches!(class, "Seat" | "VehicleSeat")
}

const INDEX_PENDING_LIMIT: usize = 16384;
const INDEX_REFRESH_SECONDS: f64 = 1.0;

/// Touch listeners kept up to date from replication instead of world scans:
/// one scan for TouchTransmitters, then the created ids of each receipt.
/// A full `Scene::build` scans the world twice (tens of ms in MM2) and
/// creations arrive nearly every tick in busy places.
#[derive(Default)]
pub(crate) struct ListenerIndex {
    scanned: bool,
    /// Keep detached transmitters so a later Parent edit reactivates them.
    transmitters: HashSet<Arc<str>>,
    /// Seats and VehicleSeats (touch-interested without a script).
    seats: HashSet<Arc<str>>,
    created: Vec<String>,
    /// Ids whose touch-relevant fields changed since the items were built.
    changed: bool,
    items: Vec<Item>,
    listener_ids: HashSet<Arc<str>>,
    // Stable sorted item slots until the next membership rebuild.
    moved: HashSet<usize>,
    /// Shared model/folder paths, including detached subtrees that can
    /// return to a Workspace without any update to the listener itself.
    ancestors: HashSet<Arc<str>>,
    built_at: Option<f64>,
    pub scans: u64,
    pub builds: u64,
}

impl ListenerIndex {
    /// The current listeners (as last built), for the report.
    pub fn items(&self) -> &[Item] {
        &self.items
    }
    pub fn observe(&mut self, rows: &[Value]) {
        for action in rows {
            match action["kind"].as_str() {
                Some("create") => {
                    let id = action["node"]["id"].as_str().or_else(|| action["id"].as_str());
                    match id {
                        Some(id) if self.created.len() < INDEX_PENDING_LIMIT => {
                            self.created.push(id.to_owned())
                        }
                        _ => self.scanned = false,
                    }
                }
                Some("remove" | "destroy") => {
                    if let Some(id) = action["id"].as_str() {
                        self.changed |=
                            self.transmitters.contains(id) || self.listener_ids.contains(id)
                            || self.ancestors.contains(id);
                    }
                }
                _ => {
                    let Some(id) = action["id"].as_str() else { continue };
                    if action["fields"].get("Parent").is_some() && self.ancestors.contains(id) {
                        self.changed = true;
                    }
                    if !(self.transmitters.contains(id) || self.listener_ids.contains(id)) {
                        continue;
                    }
                    if let Some(fields) = action["fields"].as_object() {
                        self.changed |= fields.keys().any(|k| {
                            matches!(k.as_str(), "Parent" | "Anchored" | "CanTouch" | "Size" | "size"
                                | "Shape" | "shape" | "PhysicalConfigData" | "CollisionFidelity" | "Disabled")
                        });
                        if !self.changed && ["CFrame","ReplicationPV","Position","Orientation","Rotation"]
                            .iter().any(|key| fields.contains_key(*key)) {
                            if let Ok(slot) = self.items.binary_search_by(|item| item.id.as_str().cmp(id)) {
                                self.moved.insert(slot);
                            }
                        }
                    } else {
                        self.changed = true;
                    }
                }
            }
        }
    }

    /// The current listeners. Rebuilt when one was created, changed or
    /// removed, or its parent chain changed. Keep the periodic refresh
    /// for changes without a corresponding lifecycle action.
    pub fn listeners(
        &mut self,
        view: &WorldView,
        parents: &HashMap<String, String>,
        now: f64,
    ) -> &[Item] {
        let mut dirty = self.changed;
        if !self.scanned {
            self.transmitters.clear();
            self.seats.clear();
            view.for_each_node(|n| {
                if n.class_name() == "TouchTransmitter" {
                    self.transmitters.insert(n.shared_id());
                } else if is_seat(n.class_name()) {
                    self.seats.insert(n.shared_id());
                }
            });
            self.created.clear();
            self.scanned = true;
            self.scans += 1;
            dirty = true;
        }
        for id in std::mem::take(&mut self.created) {
            dirty |= self.ancestors.contains(id.as_str()) || self.listener_ids.contains(id.as_str());
            if let Some(n) = view.read_only_node(&id) {
                if n.class_name() == "TouchTransmitter" {
                    self.transmitters.insert(n.shared_id());
                    dirty = true;
                } else if is_seat(n.class_name()) {
                    self.seats.insert(n.shared_id());
                    dirty = true;
                }
            }
        }
        if dirty || self.built_at.is_none_or(|t| !(now - t < INDEX_REFRESH_SECONDS)) {
            self.moved.clear();
            // Transmitters that left or moved follow the current world.
            self.transmitters.retain(|t| view.class_name(t) == Some("TouchTransmitter"));
            self.seats.retain(|id| view.class_name(id).is_some_and(is_seat));
            self.listener_ids.clear();
            self.listener_ids.extend(self.transmitters.iter().filter_map(|t| view.parent(t))
                .map(|parent| shared_node_id(view,parent)).chain(self.seats.iter().cloned()));
            self.listener_ids.shrink_to(self.listener_ids.len()*2);
            self.ancestors.clear();
            for id in &self.listener_ids {
                let mut cursor = view.parent(id);
                // Each ancestor has one parent. Once another listener has
                // covered this chain, the rest is already indexed.
                while let Some(parent) = cursor {
                    if !self.ancestors.insert(shared_node_id(view,parent)) { break; }
                    if matches!(view.class_name(parent),Some("Workspace"|"WorldModel")) { break; }
                    cursor = view.parent(parent);
                }
            }
            self.ancestors.shrink_to(self.ancestors.len()*2);
            self.items = self
                .listener_ids
                .iter()
                .filter_map(|id| listener_item(view, parents, id))
                .collect();
            self.items.sort_by(|a, b| a.id.cmp(&b.id));
            self.transmitters.shrink_to(self.transmitters.len() * 2);
            self.changed = false;
            self.built_at = Some(now);
            self.builds += 1;
        } else if !self.moved.is_empty() {
            for slot in self.moved.drain() {
                let item = &mut self.items[slot];
                item.bounds = bounds(view,&item.id);
            }
        }
        &self.items
    }
}

pub(crate) fn attachment_part<'a>(view: &'a WorldView, id: &'a str) -> Option<&'a str> {
    attachment_owner(view, id, |_| {}).flatten()
}

// Containers without a frame contribute no transform. Use the same boundary
// rules for scene indexing, hinge readiness, and live pose composition.
// None means incomplete ancestry; Some(None) is a known inactive endpoint.
pub(crate) fn attachment_owner<'a>(
    view: &'a WorldView, id: &'a str, mut visit: impl FnMut(&'a str),
) -> Option<Option<&'a str>> {
    let mut cursor = id;
    for depth in 0..256 {
        let class = view.class_name(cursor)?;
        if matches!(class, "Attachment" | "Bone") {
            visit(cursor);
        } else if depth == 0 {
            return Some(None);
        } else if crate::rust_host::world::class_is_a_pub(class, "BasePart") {
            return Some(Some(cursor));
        } else if crate::rust_host::joint_graph::attachment_boundary(class) {
            return Some(None);
        }
        cursor = view.parent(cursor)?;
    }
    None
}

fn attachment_rest(view: &WorldView, id: &str) -> Option<crate::character_contacts::Frame> {
    let node = view.read_only_node(id)?;
    crate::rust_host::movement::physics_attachment_frame(&node,received::constructor_known(view,id))
}

pub(crate) fn attachment_frame_ready(view:&WorldView,id:&str) -> bool {
    use crate::character_contacts::parse_frame;
    attachment_rest(view,id).is_some() &&
        (view.class_name(id)!=Some("Bone") ||
            view.get_property(id,"Transform").is_none_or(|v|parse_frame(&v).is_some()))
}

fn attachment_pose(view: &WorldView, id: &str, part: &str) -> Option<crate::character_contacts::Frame> {
    use crate::character_contacts::{mul, parse_frame};
    let mut pose = Some(([0.;3], rove_client_core::physics::IDENTITY_ROTATION));
    let owner = attachment_owner(view, id, |cursor| {
        pose = pose.and_then(|mut p| {
            if view.class_name(cursor) == Some("Bone") {
                if let Some(v) = view.get_property(cursor,"Transform") {
                    p = mul(&parse_frame(&v)?, &p);
                }
            }
            Some(mul(&attachment_rest(view,cursor)?, &p))
        });
    })?;
    if owner == Some(part) { pose } else { None }
}

pub(crate) fn kinematic(view:&WorldView,id:&str) -> bool {
    view.get_property(id,"IsKinematic").map_or_else(||!received::constructor_known(view,id),|v|v!=false)
}

use crate::rust_host::frame_phases::local_physics::{legacy_axis,rotate_basis};

pub(crate) fn two_end_drive(class:&str) -> bool {
    legacy_axis(class) || matches!(class,"SpringConstraint"|"RopeConstraint"|"RodConstraint"|"LineForce"|"PlaneConstraint"|"Plane"|
        "BallSocketConstraint"|"UniversalConstraint"|"TorsionSpringConstraint"|"HingeConstraint"|
        "PrismaticConstraint"|"CylindricalConstraint"|"AnimationConstraint")
}

type DistanceEnd = (String,crate::character_contacts::Frame);

// Terrain attachments are relative to world space. Sparse terrain records
// have neither a part pose nor a dynamic body to couple to.
fn support_frame(view: &WorldView, id: &str) -> Option<crate::character_contacts::Frame> {
    if view.class_name(id) == Some("Terrain") {
        return Some(([0.;3], rove_client_core::physics::IDENTITY_ROTATION));
    }
    crate::character_contacts::received_frame(view, id)
}

fn fixed_support(view: &WorldView, id: &str) -> bool {
    view.class_name(id) == Some("Terrain") || field(view,id,"Anchored") == Some(json!(true))
}

pub(crate) fn shape_center(view: &WorldView, node: &ReadOnlyNode, origin: [f64;3],
    frame: Option<crate::character_contacts::Frame>) -> [f64;3] {
    let offset = if mesh_class(node.class_name()) {
        received_mesh_offset(node, || size_node(view,node))
    } else if let Some(shape @ (3|4)) = primitive_node(view,node) {
        size_node(view,node).and_then(|size|
            crate::rust_host::frame_phases::local_physics::unit_primitive(size,shape).map(|p|p.0))
    } else { None };
    let Some(offset) = offset.filter(|p| *p != [0.;3]) else { return origin };
    let Some((_,rotation)) = frame.or_else(|| support_frame(view,node.id())) else { return origin };
    crate::character_contacts::mul(&(origin,rotation),
        &(offset,rove_client_core::physics::IDENTITY_ROTATION)).0
}
use crate::rust_host::frame_phases::local_physics::AnimationSpring;

struct AnimationSettings {
    linear: Option<AnimationSpring>,
    angular: Option<AnimationSpring>,
}

fn animation_settings(view:&WorldView,id:&str) -> Option<AnimationSettings> {
    let complete = received::constructor_known(view,id);
    let number = |key,default| match view.get_property(id,key) {
        Some(v) if matches!(key,"MaxForce"|"MaxTorque") => drive_limit(&v),
        Some(v) => v.as_f64(),
        None => complete.then_some(default),
    };
    let spring = |strength,damping,limit| {
        let strength = number(strength,1.);
        let limit = number(limit,10000.);
        // Either zero disables this channel, even on a partial creation.
        if strength.is_some_and(|v|v<=0.) || limit.is_some_and(|v|v<=0.) {
            return Some(None);
        }
        Some(Some(AnimationSpring::received(strength?,number(damping,1.)?,limit?)))
    };
    Some(AnimationSettings {
        linear:spring("LinearStrength","LinearDamping","MaxForce")?,
        angular:spring("AngularStrength","AngularDamping","MaxTorque")?,
    })
}

// No link (disabled, disconnected, or outside this workspace) is distinct
// from a live link whose attachment pose has not finished replicating.
fn distance_ends(view:&WorldView,id:&str,first_only:Option<&str>)
    -> Option<Result<(DistanceEnd,DistanceEnd,Option<AnimationSettings>),&'static str>> {
    if field(view,id,"Enabled")==Some(json!(false)) { return None; }
    if let Some(class @ ("LineForce"|"SpringConstraint"|"TorsionSpringConstraint")) = view.class_name(id) {
        if powerless_drive(view,id,class) { return None; }
    }
    let animation = view.class_name(id)==Some("AnimationConstraint");
    if animation && kinematic(view,id) { return None; }
    if view.class_name(id).is_some_and(legacy_axis) {
        let first = view.get_property(id,"Part0")?;
        let second = view.get_property(id,"Part1")?;
        let a = first["$ref"].as_str()?;
        let b = second["$ref"].as_str()?;
        if a==b || first_only.is_some_and(|p|p!=a) { return None; }
        let root = workspace(view,a)?;
        if workspace(view,b)?!=root || (workspace(view,id).as_ref()!=Some(&root)
            && view.parent(id).and_then(|p|view.class_name(p))!=Some("JointsService")) { return None; }
        let frame = |key| match view.get_property(id,key) {
            Some(v) => crate::character_contacts::parse_frame(&v).map(rotate_basis),
            None => received::constructor_known(view,id).then(||rotate_basis(([0.;3],rove_client_core::physics::IDENTITY_ROTATION))),
        };
        return Some(match (frame("C0"),frame("C1")) {
            (Some(x),Some(y)) => Ok(((a.to_owned(),x),(b.to_owned(),y),None)),
            _ => Err("distance_reference_unavailable"),
        });
    }
    let root = workspace(view,id)?;
    let endpoint = |key| {
        let reference = view.get_property(id,key)?;
        let socket = reference["$ref"].as_str()?;
        let part = attachment_part(view,socket)?;
        if workspace(view,part)? != root { return None; }
        Some((part.to_owned(),attachment_pose(view,socket,part)))
    };
    let a = endpoint("Attachment0")?;
    if first_only.is_some_and(|part|part!=a.0) { return None; }
    let b = endpoint("Attachment1")?;
    if a.0==b.0 { return None; }
    let settings = if animation {
        let Some(settings) = animation_settings(view,id) else { return Some(Err("distance_reference_unavailable")); };
        if settings.linear.is_none() && settings.angular.is_none() { return None; }
        Some(settings)
    } else { None };
    Some(match (a.1,b.1) {
        (Some(first),Some(second)) => Ok(((a.0,first),(b.0,second),settings)),
        _ => Err("distance_reference_unavailable"),
    })
}

fn joint_drives(view:&WorldView,id:&str,mut a:crate::character_contacts::Frame,
    mut b:crate::character_contacts::Frame,reversed:bool,settings:Option<AnimationSettings>,time:f64)
    -> Option<[Option<crate::rust_host::frame_phases::local_physics::OwnedPosition>;2]> {
    use crate::rust_host::frame_phases::local_physics::{JointStops,OwnedPosition};
    let Some(settings) = settings else {
        return Some([Some(distance_drive(view,id,a,b,reversed,time)?),None]);
    };
    // Transform is relative to Attachment0 even when Attachment1 is the simulated end.
    if let Some(value) = view.get_property(id,"Transform") {
        let first = if reversed { &mut b } else { &mut a };
        *first = crate::character_contacts::mul(first,&crate::character_contacts::parse_frame(&value)?);
    }
    let row = |kind| OwnedPosition { offset:a.0,target:b.0,support:[0.;3],pivot:None,centered:false,
        axes:None,gain:0.,speed:f64::INFINITY,force:f64::INFINITY,distance:None,stops:Some(Box::new(kind)) };
    Some([settings.linear.map(|spring|row(JointStops::AnimationLinear(spring))),
        settings.angular.map(|spring|row(JointStops::AnimationAngular {axes:a.1,other_axes:b.1,spring}))])
}

fn distance_drive(view:&WorldView,id:&str,(offset,axes):crate::character_contacts::Frame,
    (target,other_axes):crate::character_contacts::Frame,reversed:bool,time:f64)
    -> Option<crate::rust_host::frame_phases::local_physics::OwnedPosition> {
    use crate::rust_host::frame_phases::local_physics::{DistanceDrive,Winch,JointStops,Socket,TorsionSpring};
    let number = |key,default:f64| match field(view,id,key) {
        Some(v) if matches!(key,"MaxForce"|"WinchForce") => Some(drive_limit(&v)?.max(0.)),
        Some(v) => Some(v.as_f64()?.max(0.)),
        None => received::constructor_known(view,id).then_some(default),
    };
    let mut stops = None;
    let line = view.class_name(id)==Some("LineForce");
    let centered = line && field(view,id,"ApplyAtCenterOfMass")==Some(json!(true));
    let (distance,force) = if let Some(class @ ("BallSocketConstraint"|"UniversalConstraint")) = view.class_name(id) {
        let socket = Socket::received(class,|key|field(view,id,key));
        stops = Some(Box::new(JointStops::Socket {axes,other_axes,reversed,socket}));
        (None,f64::INFINITY)
    } else if let Some(class @ ("PrismaticConstraint"|"CylindricalConstraint")) = view.class_name(id) {
        use crate::rust_host::frame_phases::local_physics::Rail;
        let angular = if class=="CylindricalConstraint" {Some(enum_field(view,id,"AngularActuatorType",0)?)} else {None};
        let rail = Rail::received(enum_field(view,id,"ActuatorType",0)?,angular,|key|field(view,id,key));
        stops = Some(Box::new(JointStops::Rail {axes,other_axes,reversed,rail}));
        (None,f64::INFINITY)
    } else if let Some(class) = view.class_name(id).filter(|c|legacy_axis(c)) {
        use crate::rust_host::frame_phases::local_physics::HingeSpin;
        let reference = view.get_property(id,"Part0")?;
        let part = reference["$ref"].as_str()?;
        // The anchored end may already have been transformed to world space.
        let axis = match view.get_property(id,"C0") {
            Some(v) => { let (_,r) = crate::character_contacts::parse_frame(&v)?; [r[2],r[5],r[8]] }
            None => [0.,0.,1.],
        };
        let (drive,oscillator) = HingeSpin::received_surface(class,touch_shape(view,part).unwrap_or(1) as u8,axis,
            view.get_property(id,"BaseAngle").and_then(|v|v.as_f64()).unwrap_or(0.),
            |key|view.get_property(part,key),||workspace(view,part)
                .and_then(|w|view.get_property(&w,"DistributedGameTime")).and_then(|v|v.as_f64()),time);
        stops = Some(Box::new(JointStops::Hinge {axes,other_axes,reversed,drive,oscillator}));
        (None,f64::INFINITY)
    } else if view.class_name(id)==Some("HingeConstraint") {
        use crate::rust_host::frame_phases::local_physics::HingeSpin;
        let drive = HingeSpin::received_hinge(enum_field(view,id,"ActuatorType",0)?,|key|field(view,id,key));
        stops = Some(Box::new(JointStops::Hinge {axes,other_axes,reversed,drive,oscillator:None}));
        (None,f64::INFINITY)
    } else if view.class_name(id)==Some("TorsionSpringConstraint") {
        let spring = TorsionSpring::received(|key|field(view,id,key));
        stops = Some(Box::new(JointStops::Torsion {axes,other_axes,spring}));
        (None,f64::INFINITY)
    } else if matches!(view.class_name(id),Some("PlaneConstraint"|"Plane")) {
        let basis = if reversed {other_axes} else {axes};
        let normal = [basis[0],basis[3],basis[6]];
        (Some(DistanceDrive::Plane {normal,reversed}),f64::INFINITY)
    } else if line {
        let magnitude = match field(view,id,"Magnitude") {
            Some(v) => v.as_f64()?,
            None => received::constructor_known(view,id).then_some(1000.)?,
        };
        let inverse_cap = if field(view,id,"InverseSquareLaw")==Some(json!(true)) {
            Some(number("MaxForce",f64::INFINITY)?)
        } else { None };
        (Some(DistanceDrive::Line {magnitude,inverse_cap}),f64::INFINITY)
    } else if view.class_name(id)==Some("RodConstraint") {
        let length = number("Length",5.)?;
        if length>0. && field(view,id,"LimitsEnabled")==Some(json!(true)) {
            let mut limits = [number("LimitAngle0",90.)?,number("LimitAngle1",90.)?]
                .map(|a| a.min(180.).to_radians());
            if reversed { limits.swap(0,1); }
            stops = Some(Box::new(JointStops::Rod(axes,other_axes,limits)));
        }
        ((length>0.).then_some(DistanceDrive::Rod {length}),f64::INFINITY)
    } else if view.class_name(id)==Some("RopeConstraint") {
        let length = number("Length",5.)?;
        let restitution = number("Restitution",0.)?.min(1.);
        let winch = if field(view,id,"WinchEnabled")==Some(json!(true)) {
            Winch::new(length,number("WinchTarget",5.)?,number("WinchSpeed",2.)?,
                number("WinchForce",10000.)?,number("WinchResponsiveness",45.)?)
        } else { None };
        // A zero-length rope pins all three axes rather than picking a radial axis.
        ((length>0.).then_some(DistanceDrive::Rope {length,restitution,winch}),f64::INFINITY)
    } else {
        let limits = if field(view,id,"LimitsEnabled")==Some(json!(true)) {
            let min = number("MinLength",0.)?;
            Some((min,number("MaxLength",5.)?.max(min)))
        } else { None };
        (Some(DistanceDrive::Spring { stiffness:number("Stiffness",0.)?,
            damping:number("Damping",0.)?,rest:number("FreeLength",1.)?,limits }),number("MaxForce",f64::INFINITY)?)
    };
    // At zero length there is no radial direction. Pin the two sockets
    // without imposing any angular restriction or launching offset bodies.
    if (distance.is_none() && stops.is_none()) ||
        matches!(distance,Some(DistanceDrive::Spring {limits:Some((_,0.)),..})) {
        stops = Some(Box::new(JointStops::Socket {axes,other_axes,reversed,socket:Socket::pin_only()}));
        return Some(crate::rust_host::frame_phases::local_physics::OwnedPosition {
            offset,target,support:[0.;3],pivot:None,centered:false,axes:None,
            gain:f64::INFINITY,speed:f64::INFINITY,force:f64::INFINITY,distance:None,stops,
        });
    }
    Some(crate::rust_host::frame_phases::local_physics::OwnedPosition {
        offset:if centered {[0.;3]} else {offset},target,support:[0.;3],pivot:None,centered,axes:None,
        gain:f64::INFINITY,speed:f64::INFINITY,force,distance,stops,
    })
}

enum Physical {
    Mass(f64),
    Surface([f64;6]),
    Default,
}

pub(crate) enum Alignment {
    Position(crate::rust_host::frame_phases::local_physics::OwnedPosition),
    Orientation(crate::rust_host::frame_phases::local_physics::OwnedOrientation),
}

pub(crate) struct Reaction {
    pub contact: Option<(f64,f64)>,
    pub reacts: bool,
    pub first: Arc<str>,
    pub second: Arc<str>,
    pub drive: Option<Box<ReactionDrive>>,
}

// Collision pairs outnumber actual drives quadratically. Keep the large
// alignment and velocity data only on the constraint edges that use it.
pub(crate) struct ReactionDrive {
    pub alignment: Option<Alignment>,
    pub id: Arc<str>,
    pub linear: Option<crate::rust_host::frame_phases::local_physics::OwnedLinear>,
    pub angular: Option<([f64;3],f64)>,
}

#[derive(Default)]
struct MovingMesh {
    geometry: OnceLock<Option<Arc<crate::rust_host::geometry::FixedGeometry>>>,
    moments: OnceLock<Option<Box<SolidMoments>>>,
}

struct SolidMoments {
    volume: f64,
    center: [f64;3],
    tensor: Option<[[f64;3];3]>,
}

#[derive(Default)]
pub(crate) struct Scene {
    support_centers: std::sync::Mutex<HashMap<Arc<str>, Option<crate::live_physics::AttachedCenter>>>,
    pub water: Option<Arc<crate::save_game::terrain::Liquid>>,
    pub(crate) pools: HashMap<Arc<str>, Arc<crate::rust_host::geometry::terrain_voxels::water::OwnedPool>>,
    pub disjoint_flight: bool,
    // Only populated for the current physical step. Unresolved local
    // bodies still block nearby sweeps at their last authoritative pose.
    pub unresolved: HashMap<Arc<str>,OrientedBox>,
    material_service: Option<Arc<str>>,
    variants: Vec<Arc<str>>,
    pub colliders: Vec<Item>,
    // Material codes parallel to contiguous terrain collider ranges.
    terrain_runs: Vec<(usize, Box<[i32]>)>,
    terrain_meshes: HashMap<usize, Arc<crate::rust_host::geometry::FixedGeometry>>,
    mesh_pieces: HashMap<Arc<str>,OnceLock<Option<Vec<MeshPiece>>>>,
    moving_meshes: HashMap<Arc<str>,MovingMesh>,
    pub listeners: Vec<Item>,
    pub forces: HashMap<Arc<str>, Vec<Arc<str>>>,
    pub unsupported_forces: HashSet<Arc<str>>,
    pub overflow: bool,
    groups: HashMap<Arc<str>, ReceivedGroups>,
    pair_rules: HashSet<Arc<str>>,
    exclusions: HashMap<Arc<str>, HashSet<Arc<str>>>,
}
pub(crate) enum TouchFilter {
    All,
    Mask(u32),
}

impl TouchFilter {
    pub(crate) fn allows(&self, target: &Item) -> Option<bool> {
        match self {
            Self::All => Some(true),
            Self::Mask(mask) => Some(mask & (1 << target.group?) != 0),
        }
    }
}

impl Scene {
    pub fn rebuild(&mut self, view: &WorldView, parents: &HashMap<String,String>) {
        let mut next = Self::build(view,parents);
        let centers = self.support_centers.get_mut().unwrap();
        centers.retain(|id, value| value.is_some() && view.read_only_node(id)
            .is_some_and(|n| n.has_property("AssemblyCenterOfMass")));
        *next.support_centers.get_mut().unwrap() = std::mem::take(centers);
        *self = next;
    }

    fn support_center(&self, node: &ReadOnlyNode, pose: crate::character_contacts::Frame) -> Option<[f64;3]> {
        if !node.has_property("AssemblyCenterOfMass") || node.class_name() == "Terrain" {
            return None;
        }
        let mut centers = self.support_centers.lock().unwrap();
        let entry = centers.entry(node.shared_id()).or_default();
        crate::live_physics::AttachedCenter::resolve(entry,node,pose)
    }

    pub fn discard_colliders(&mut self) {
        self.terrain_runs = Vec::new();
        self.terrain_meshes = HashMap::new();
        self.pools = HashMap::new();
        self.colliders=Vec::new();
        self.mesh_pieces=HashMap::new();
        self.moving_meshes=HashMap::new();
    }

    pub(crate) fn touch_filter(&self, view: &WorldView, root: &str, id: &str) -> Option<TouchFilter> {
        if !field(view, id, "CanTouch")?.as_bool()? { return None; }
        if !field(view, root, "TouchesUseCollisionGroups")?.as_bool()? {
            return Some(TouchFilter::All);
        }
        let table = self.groups.get(root)?;
        let group = table.body_id(view, &view.read_only_node(id)?)?;
        Some(TouchFilter::Mask(table.allowed(group)))
    }

    pub fn is_pair_rule(&self, id: &str) -> bool {
        self.pair_rules.contains(id)
    }

    fn add_pair_rule(&mut self, view: &WorldView, node: &ReadOnlyNode) {
        self.pair_rules.insert(node.shared_id());
        if node.property_bool("Enabled") == Some(false) { return; }
        let Some(root) = node_workspace(view, node) else { return };
        let endpoint = |key: &str| {
            let value = node.property(key)?;
            let part = view.read_only_node(value.get("$ref")?.as_str()?)?;
            (node_workspace(view, &part)? == root).then(|| part.shared_id())
        };
        let (Some(a), Some(b)) = (endpoint("Part0"), endpoint("Part1")) else { return };
        if a != b {
            self.exclusions.entry(a.clone()).or_default().insert(b.clone());
            self.exclusions.entry(b).or_default().insert(a);
        }
    }

    // Pose receipts do not change membership or collision policy. Refresh the
    // existing entries from this revision instead of rescanning the world.
    pub fn refresh_poses(&mut self, view: &WorldView, changed: &HashSet<String>) {
        for item in self.colliders.iter_mut().chain(self.listeners.iter_mut()) {
            if changed.contains(&item.id) {
                item.bounds = bounds(view, &item.id);
            }
        }
    }

    /// Re-read every touch listener's box when there are few of them, so a
    /// pose that reached the world by a route the change tracking didn't see
    /// can't leave a listener stale.
    pub fn refresh_listener_bounds(&mut self, view: &WorldView) {
        if self.listeners.len() <= 256 {
            for item in self.listeners.iter_mut() {
                item.bounds = bounds(view, &item.id);
            }
        }
    }

    pub fn pool_overlaps(&self, lo:[f64;3], hi:[f64;3]) -> bool {
        self.pools.values().any(|pool| pool.overlaps(lo,hi))
    }

    fn add_terrain(&mut self,view:&WorldView, n:&ReadOnlyNode) -> Option<()> {
        use crate::rust_host::geometry::{received_water_shell,terrain_voxels::water::{PoolMesh,shell_tanks}};
        if n.property_bool("CanCollide")==Some(false) { return None; }
        let data=n.property("CollisionGeometry")?;
        let root=node_workspace(view,n)?;
        if self.colliders.len()>=65536 {self.overflow=true; return None;}
        if data["kind"]=="voxel_grid" {
            let mut water=Vec::new();
            let mut solids=Vec::new();
            let budget=65536-self.colliders.len();
            if !crate::rust_host::geometry::terrain_physics_grid(&data,budget,|lo,hi,mat| {
                if mat==crate::rust_host::geometry::terrain_voxels::MATERIAL_WATER {
                    water.push((lo,hi));
                } else {solids.push((lo,hi,mat));}
            }) {
                // A checkerboard of materials must not erase a lake or
                // its banks when the material-specific runs exceed budget.
                solids.clear();
                water.clear();
                if !crate::rust_host::geometry::terrain_walk_grid(&data,budget,None,|lo,hi,wet| {
                    if wet {water.push((lo,hi));} else {solids.push((lo,hi,256));}
                }) {return None;}
            }
            let group=self.groups.get(&root).and_then(|table|table.id(n));
            let first=self.colliders.len();
            let mut materials=Vec::with_capacity(solids.len());
            for (lo,hi,mat) in solids {
                materials.push(mat);
                let center=std::array::from_fn(|i|(lo[i]+hi[i])*0.5);
                let half=std::array::from_fn(|i|(hi[i]-lo[i])*0.5);
                let bounds=OrientedBox::new(center,half,rove_client_core::physics::IDENTITY_ROTATION).ok();
                self.colliders.push(Item {group,id:n.id().into(),workspace:root.clone(),
                    bounds,supported:true,anchored:true,shape:None,hulls:None});
            }
            if !materials.is_empty() { self.terrain_runs.push((first,materials.into_boxed_slice())); }
            if !water.is_empty() {
                Arc::get_mut(self.pools.entry(root).or_default())?.add_grid(water);
            }
            return Some(());
        }
        let material=&data["material"];
        if data["kind"]!="triangle_mesh" {return None;}
        let code=material.as_u64().or_else(||material["$enum"]["value"].as_u64())
            .and_then(|v|i32::try_from(v).ok()).unwrap_or(256);
        if code==1792 {return Some(());}
        let pose=if data["local_scaled"]==true {
            let (pos,rot)=crate::character_contacts::received_frame(view,n.id())?;
            Some((pos,rot,size_node(view,n)?))
        } else {None};
        let mut shell=received_water_shell(&data,pose)?;
        if code==2048 {
            if let Some(tanks)=shell_tanks(&shell) {
                Arc::get_mut(self.pools.entry(root).or_default())?.add_grid(tanks);
                return Some(());
            }
            let mesh=PoolMesh::from_shell(&shell)?;
            let pool=Arc::get_mut(self.pools.entry(root).or_default())?;
            if pool.add_shell(mesh).is_none() {self.overflow=true;}
            return Some(());
        }
        // Pad flat axes only for broad-phase culling. The narrow phase
        // keeps the original triangles, including open edges and gaps.
        let (lo,hi)=shell.translated_bounds([0.;3]);
        let center=std::array::from_fn(|i|(lo[i]+hi[i])*0.5);
        let half=std::array::from_fn(|i|((hi[i]-lo[i])*0.5).max(1e-5));
        let bounds=OrientedBox::new(center,half,rove_client_core::physics::IDENTITY_ROTATION).ok()?;
        shell.index_triangles(16*1024*1024);
        let index=self.colliders.len();
        let group=self.groups.get(&root).and_then(|table|table.id(n));
        self.terrain_meshes.insert(index,Arc::new(shell));
        self.terrain_runs.push((index,Box::new([code])));
        self.colliders.push(Item {group,id:n.id().into(),workspace:root,bounds:Some(bounds),
            supported:true,anchored:true,shape:None,hulls:None});
        Some(())
    }

    pub fn build(view: &WorldView, parents: &HashMap<String, String>) -> Self {
        let mut out = Self::default();
        let mut listeners = HashSet::new();
        let mut roots = Vec::new();
        view.for_each_node(|n| {
            match n.class_name() {
                "MaterialService" if out.material_service.is_none() => out.material_service = Some(n.shared_id()),
                "MaterialVariant" if out.variants.len() <= 4096 => out.variants.push(n.shared_id()),
                _ => {}
            }
            if n.class_name() == "Workspace" {
                roots.push(n.shared_id());
            }
            if n.class_name() == "NoCollisionConstraint" {
                // This changes pair eligibility; it exerts no force on
                // either endpoint or on the object parenting the rule.
                out.add_pair_rule(view, &n);
                return;
            }
            if n.class_name() == "TouchTransmitter" {
                if let ReadOnlyField::Value(p) = n.parent() {
                    listeners.insert(shared_node_id(view, p));
                }
            }
            if legacy_axis(n.class_name()) {
                out.pair_rules.insert(n.shared_id());
                for key in ["Part0","Part1"] {
                    let Some(reference) = n.property(key) else { continue };
                    if let Some(part) = reference["$ref"].as_str() {
                        out.forces.entry(shared_node_id(view,part)).or_default().push(n.shared_id());
                    }
                }
                return;
            }
            if two_end_drive(n.class_name()) {
                let Some(root) = node_workspace(view,&n) else { return };
                for key in ["Attachment0","Attachment1"] {
                    let Some(reference) = n.property(key) else { continue };
                    let Some(part) = reference["$ref"].as_str().and_then(|a|attachment_part(view,a)) else { continue };
                    if workspace(view,part).as_ref()==Some(&root) {
                        out.forces.entry(shared_node_id(view,part)).or_default().push(n.shared_id());
                    }
                }
                return;
            }
            if matches!(n.class_name(), "VectorForce" | "Torque" | "AngularVelocity" | "LinearVelocity" | "AlignOrientation" | "AlignPosition") {
                let Some(root) = node_workspace(view, &n) else { return };
                let Some(reference) = n.property("Attachment0") else { return };
                let Some(part) = reference["$ref"].as_str().and_then(|a| attachment_part(view,a)) else { return };
                if workspace(view,part).as_ref() == Some(&root) {
                    out.forces.entry(shared_node_id(view,part)).or_default().push(n.shared_id());
                }
                return;
            }
            if isa(n.class_name(), "BodyMover", parents)
                || isa(n.class_name(), "Constraint", parents)
            {
                if let ReadOnlyField::Value(p) = n.parent() {
                    let parent_id = shared_node_id(view, p);
                    if matches!(n.class_name(), "BodyVelocity" | "BodyPosition" | "BodyForce"
                        | "BodyThrust" | "BodyAngularVelocity" | "BodyGyro" | "RocketPropulsion")
                        || isa(n.class_name(),"Constraint",parents) {
                        out.forces.entry(parent_id).or_default().push(n.shared_id());
                    } else {
                        out.unsupported_forces.insert(parent_id);
                    }
                }
            }
        });
        for root in roots {
            if let Some(table) = ReceivedGroups::read(view, &root) {
                out.groups.insert(root, table);
            }
        }
        if listeners.len() > 4096 {
            out.overflow = true;
            out.forces.shrink_to_fit();
            out.unsupported_forces.shrink_to_fit();
            out.groups.shrink_to_fit();
            return out;
        }
        view.for_each_node(|n| {
            // Water is a force field, never a solid terrain extent.
            if n.class_name()=="Terrain" && out.add_terrain(view,&n).is_some() {return;}
            if !isa(n.class_name(), "BasePart", parents) {
                return;
            }
            let Some(root) = node_workspace(view, &n) else {
                return;
            };
            let anchored = field(view, n.id(), "Anchored") == Some(json!(true));
            let bounds = node_bounds(view, &n);
            if !anchored && mesh_class(n.class_name()) && n.has_property("PhysicalConfigData")
                && !explicit_box(&n) && !block_marker(&n) {
                out.moving_meshes.insert(n.shared_id(),MovingMesh::default());
            }
            let supported = if anchored && mesh_class(n.class_name()) {
                explicit_box(&n) || block_marker(&n)
            } else {primitive_node(view,&n).is_some()};
            let group = out.groups.get(&root).and_then(|table| table.body_id(view, &n));
            if listeners.contains(n.id())
                && anchored
                && field(view, n.id(), "CanTouch") == Some(json!(true))
            {
                // Any primitive or box-approximated solid can be touched.
                let shape = touch_shape_node(view, &n);
                out.listeners.push(Item {
                    group,
                    id: n.id().into(),
                    workspace: Arc::clone(&root),
                    bounds,
                    supported: shape.is_some(),
                    anchored,
                    shape,
                    hulls: touch_hulls(&n, parents),
                });
            }
            if field(view, n.id(), "CanCollide") == Some(json!(true)) {
                if out.colliders.len() >= 65536 {
                    out.overflow = true;
                    return;
                }
                if anchored && !supported && n.has_property("PhysicalConfigData")
                    && isa(n.class_name(),"TriangleMeshPart",parents) {
                    out.mesh_pieces.insert(n.shared_id(),OnceLock::new());
                }
                out.colliders.push(Item {
                    group,
                    id: n.id().into(),
                    workspace: root,
                    bounds,
                    supported,
                    anchored,
                    shape: None,
                    hulls: None,
                });
            }
        });
        out.colliders.shrink_to_fit();
        out.listeners.shrink_to_fit();
        for list in out.forces.values_mut() {
            list.shrink_to_fit();
        }
        out.forces.shrink_to_fit();
        out.unsupported_forces.shrink_to_fit();
        out.groups.shrink_to_fit();
        out
    }
    #[cfg(test)]
    pub fn motion_geometry(
        &self,
        view: &WorldView,
        id: &str,
        root: &str,
        p: [f64; 3],
        v: [f64; 3],
        size: [f64; 3],
        dt: f64,
        gravity: f64,
        loads: &Loads,
    ) -> Result<Vec<OrientedSurface>, &'static str> {
        let bounds = super::owned_part_dynamics::motion_bounds(p,v,dt,gravity,loads);
        self.geometry_in(view,id,root,size,bounds,&loads.peers)
    }

    #[cfg(test)]
    pub fn geometry_in(&self, view: &WorldView, id: &str, root: &str, size: [f64;3],
        bounds:([f64;3],[f64;3]), peers:&[Arc<str>]) -> Result<Vec<OrientedSurface>, &'static str> {
        self.sweep_geometry(view,id,root,size,bounds,peers,&mut Vec::new(),&mut Vec::new(),&mut Vec::new())
    }

    pub fn sweep_geometry(&self, view: &WorldView, id: &str, root: &str, size: [f64;3],
        (low,high): ([f64;3],[f64;3]), peers: &[Arc<str>], piece_shapes:&mut Vec<(usize,u8)>,
        hulls:&mut Vec<(usize,Arc<crate::rust_host::geometry::FixedGeometry>)>,
        materials:&mut Vec<(usize,i32)>) -> Result<Vec<OrientedSurface>, &'static str> {
        materials.clear();
        piece_shapes.clear();
        hulls.clear();
        if self.overflow {
            return Err("scene_geometry_budget");
        }
        if field(view, id, "CanCollide") == Some(json!(false)) {
            return Ok(Vec::new());
        }
        let table = self.groups.get(root).ok_or("collision_matrix_unavailable")?;
        let group = view.read_only_node(id).and_then(|node| table.body_id(view, &node))
            .ok_or("collision_group_unsupported")?;
        let allowed = table.allowed(group);
        let excluded = self.exclusions.get(id);
        if self.disjoint_flight { return Ok(Vec::new()); }
        // A tilted corner can extend farther than the longest half-axis.
        let radius = size[0].hypot(size[1]).hypot(size[2]) * 0.5
            + size.into_iter().fold(f64::INFINITY, f64::min).max(1.);
        let mut output = Vec::new();
        for (index,item) in self.colliders.iter().enumerate() {
            if item.id == id || item.workspace.as_ref() != root {
                continue;
            }
            if excluded.is_some_and(|ids| ids.contains(item.id.as_str()))
                || item.group.is_some_and(|other| allowed & (1 << other) == 0) {
                continue;
            }
            if !item.anchored && peers.iter().any(|p| p.as_ref()==item.id) { continue; }
            let local = if item.anchored || self.unresolved.is_empty() { None }
                else { self.unresolved.get(item.id.as_str()).copied() };
            let b = local.or(item.bounds).ok_or("collision_geometry_unavailable")?;
            let extent = Item::world_extent(&b);
            if (0..3).any(|i| {
                b.center[i] + extent[i] < low[i] - radius
                    || b.center[i] - extent[i] > high[i] + radius
            }) {
                continue;
            }
            if !item.anchored || item.group.is_none() {
                return Err("nearby_collision_geometry_unsupported");
            }
            if !item.supported {
                let unsupported="nearby_collision_geometry_unsupported";
                let cache=self.mesh_pieces.get(item.id.as_str()).ok_or(unsupported)?;
                let pieces=cache.get_or_init(||MeshPiece::decode(&view.read_only_node(&item.id)?))
                    .as_ref().ok_or(unsupported)?;
                for piece in pieces {
                    let bounds=piece.placed(b).ok_or(unsupported)?;
                    let span=Item::world_extent(&bounds);
                    if (0..3).any(|i|bounds.center[i]+span[i]<low[i]-radius ||
                        bounds.center[i]-span[i]>high[i]+radius) {continue;}
                    if output.len()>=65536 {return Err("scene_geometry_budget");}
                    if let Some((shape,_))=piece.primitive {
                        if shape!=1 {piece_shapes.push((output.len(),shape));}
                    } else {
                        let points=piece.vertices.iter().map(|p|std::array::from_fn(|i|
                            b.center[i]+(0..3).map(|j|b.rotation[3*i+j]*b.half_size[j]*p[j]).sum::<f64>()
                        )).collect();
                        hulls.push((output.len(),Arc::new(crate::rust_host::geometry::FixedGeometry::from_hulls(vec![points]))));
                    }
                    output.push(OrientedSurface{node_id:item.id.clone(),bounds});
                }
                continue;
            }
            if output.len()>=65536 {return Err("scene_geometry_budget");}
            if let Some((start,codes))=self.terrain_runs[..self.terrain_runs.partition_point(|(start,_)|*start<=index)].last() {
                if let Some(&mat)=codes.get(index-*start) {
                    materials.push((output.len(),mat));
                    if let Some(mesh)=self.terrain_meshes.get(&index) {
                        hulls.push((output.len(),mesh.clone()));
                    }
                }
            }
            output.push(OrientedSurface {
                node_id: item.id.clone(),
                bounds: b,
            });
        }
        Ok(output)
    }
    pub fn moving_contacts(&self, view: &WorldView, active: impl Fn(&str)->bool, rows: &mut Vec<Reaction>) {
        let mut parts: Vec<_> = self.colliders.iter().filter(|c| !c.anchored && c.group.is_some()
            && active(&c.id) && moving_shape(view,&c.id).is_some()).collect();
        parts.sort_unstable_by_key(|c| &c.id);
        if parts.len()<2 { return; }
        let properties: Vec<_> = parts.iter().map(|c| {
            let surface = match self.physical(view,&c.id,false) {
                Ok(Physical::Surface(p)) => Some(p),
                _ => None,
            };
            (shared_node_id(view,&c.id),surface)
        }).collect();
        for (i,a) in parts.iter().enumerate() {
            let Some(table) = self.groups.get(&a.workspace) else { continue };
            let allowed = table.allowed(a.group.unwrap());
            let excluded = self.exclusions.get(a.id.as_str());
            for (j,b) in parts.iter().enumerate().skip(i+1) {
                if a.workspace!=b.workspace || allowed & (1 << b.group.unwrap()) == 0
                    || excluded.is_some_and(|ids| ids.contains(b.id.as_str())) {
                    continue;
                }
                let contact = crate::rust_host::frame_phases::local_physics::owned_contact(properties[i].1,properties[j].1);
                rows.push(Reaction { contact:Some(contact), reacts:true, drive:None,
                    first:properties[i].0.clone(), second:properties[j].0.clone() });
            }
        }
    }
    pub fn reactions<'a>(&'a self,view: &WorldView, ids: impl Iterator<Item=&'a String>,
        active: impl Fn(&str)->bool, start: impl Fn(&str)->f64) -> Vec<Reaction> {
        let mut rows = Vec::new();
        let candidates = ids.filter_map(|id| self.forces.get_key_value(id.as_str()))
            .flat_map(|(first,drives)| drives.iter().map(move |drive| (first,drive)));
        for (first,drive) in candidates {
            let class = view.class_name(drive);
            if class == Some("RocketPropulsion") {
                let Some(n) = view.read_only_node(drive) else { continue };
                if inactive_rocket(&n) { continue; }
                let Some(target) = n.property("Target") else { continue };
                let Some(second) = target["$ref"].as_str() else { continue };
                if second != first.as_ref() && active(second) && workspace(view,first)==workspace(view,second)
                    && !fixed_support(view,second) {
                    // A pose dependency only: no reaction force or contact.
                    rows.push(Reaction { contact:None, reacts:false, drive:None,
                        first:first.clone(), second:shared_node_id(view,second) });
                }
                continue;
            }
            if class.is_some_and(two_end_drive) {
                let Some(Ok((a,b,settings))) = distance_ends(view,drive,Some(first)) else { continue };
                if !active(&b.0) { continue; }
                let Some(drives) = joint_drives(view,drive,a.1,b.1,false,settings,start(first)) else { continue };
                let reacts = class!=Some("LineForce") || field(view,drive,"ReactionForceEnabled")==Some(json!(true));
                for mut d in drives.into_iter().flatten() {
                    if d.centered { d.target = [0.;3]; }
                    let row = ReactionDrive { id:drive.clone(),linear:None,angular:None,
                        alignment:Some(Alignment::Position(d)) };
                    rows.push(Reaction { contact:None,reacts,first:first.clone(),
                        second:shared_node_id(view,&b.0),drive:Some(Box::new(row)) });
                }
                continue;
            }
            let align = matches!(class,Some("AlignPosition"|"AlignOrientation"));
            let mode = if align { enum_field(view,drive,"Mode",1) } else { enum_field(view,drive,"RelativeTo",2) };
            if !(align || matches!(class,Some("AngularVelocity"|"LinearVelocity")))
                || field(view,drive,"Enabled") != Some(json!(true))
                || mode != Some(1) || class.is_some_and(|c|powerless_drive(view,drive,c)) { continue; }
            let spin = matches!(class,Some("AngularVelocity"|"AlignOrientation"));
            let key = if spin { "ReactionTorqueEnabled" } else { "ReactionForceEnabled" };
            let Some(reacts) = field(view,drive,key).and_then(|v| v.as_bool()) else { continue };
            let Some(reference) = view.get_property(drive,"Attachment1") else { continue };
            let Some(b) = reference["$ref"].as_str() else { continue };
            let Some(second) = attachment_part(view,b) else { continue };
            if first.as_ref()==second || !active(second) || workspace(view,first)!=workspace(view,second)
                || field(view,second,"Anchored") != Some(json!(false)) { continue; }
            let Some((offset,basis)) = attachment_pose(view,b,second) else { continue };
            if !super::physics_sender::validate_rotation(basis) { continue; }
            let mut row = ReactionDrive { id:drive.clone(), linear:None, angular:None, alignment:None };
            if align {
                let Some(reference) = view.get_property(drive,"Attachment0") else { continue };
                let Some(a) = reference["$ref"].as_str() else { continue };
                let Some((arm,axes)) = attachment_pose(view,a,first) else { continue };
                if !super::physics_sender::validate_rotation(axes) { continue; }
                let Ok(alignment) = Self::read_alignment(view,drive,!spin,arm,axes,basis,
                    Some(offset),[0.;3],1) else { continue };
                row.alignment = alignment;
            } else if spin {
                let Some(v) = field(view,drive,"AngularVelocity").as_ref().and_then(vec3_ref) else { continue };
                let Some(cap) = field(view,drive,"MaxTorque").as_ref().and_then(drive_limit) else { continue };
                let target = std::array::from_fn(|i| (0..3).map(|j| basis[3*i+j]*v[j]).sum());
                row.angular = Some((target,cap.max(0.)));
            } else {
                let Ok(linear) = Self::read_linear(view,drive,basis,1,[0.;3]) else { continue };
                row.linear = linear;
                if let Some(d) = &mut row.linear { d.follow_reference(); }
            }
            if row.alignment.is_some() || row.angular.is_some() || row.linear.is_some() {
                rows.push(Reaction { contact:None, reacts, drive:Some(Box::new(row)),
                    first:first.clone(), second:shared_node_id(view,second) });
            }
        }
        rows
    }

    #[cfg(test)]
    pub fn loads(
        &self,
        view: &WorldView,
        id: &str,
        size: [f64; 3],
    ) -> Result<Loads, &'static str> {
        self.independent_loads(view,id,size,&[],0.)
    }

    fn moving_geometry<'a>(cache: &'a MovingMesh, view: &WorldView, id: &str, size: [f64;3])
        -> Option<&'a Arc<crate::rust_host::geometry::FixedGeometry>> {
        cache.geometry.get_or_init(|| {
            let hulls=collision_hulls(&view.read_only_node(id)?)?;
            if (0..3).any(|i|hulls.max[i]-hulls.min[i]<=1e-9) ||
                hulls.hulls.iter().any(|h|h.len()<4 || h.iter().any(|p|
                    (0..3).any(|i|p[i]<hulls.min[i] || p[i]>hulls.max[i]))) {
                return None;
            }
            Some(Arc::new(crate::rust_host::geometry::FixedGeometry::from_hulls(hulls.scaled_to(size))))
        }).as_ref()
    }

    fn solid_moments(&self, view: &WorldView, id: &str, size: [f64;3]) -> Option<&SolidMoments> {
        let cache = self.moving_meshes.get(id)?;
        cache.moments.get_or_init(|| {
            let (volume,center,covariance) = Self::moving_geometry(cache,view,id,size)?.solid_moments()?;
            let tensor = crate::rust_host::frame_phases::local_physics::unit_tensor(covariance);
            Some(Box::new(SolidMoments { volume, center, tensor }))
        }).as_deref()
    }

    fn displacement_volume(&self, view: &WorldView, id: &str, size: [f64;3]) -> Option<f64> {
        mesh_volume(view,id,size).or_else(|| self.solid_moments(view,id,size).map(|m| m.volume))
    }

    pub(crate) fn moving_offset(&self, view: &WorldView, id: &str, size: [f64;3]) -> [f64;3] {
        view.read_only_node(id).and_then(|node| received_mesh_offset(&node, || Some(size))).unwrap_or_else(||
            self.solid_moments(view,id,size).map_or([0.;3],|m| m.center))
    }

    pub fn independent_loads(&self, view: &WorldView, id: &str, size: [f64;3],
        coupled: &[Reaction],start:f64) -> Result<Loads,&'static str> {
        if self.unsupported_forces.contains(id) {
            return Err("force_class_unsupported");
        }
        let shape = moving_shape(view,id).unwrap_or(1);
        let moving_mesh = self.moving_meshes.get(id).map(|cache|
            Self::moving_geometry(cache,view,id,size).cloned().ok_or("moving_mesh_geometry_unavailable")
        ).transpose()?;
        let primitive = (shape!=1).then_some(shape);
        let air = atmosphere(view,id,start);
        let forces = self.forces.get(id).map(Vec::as_slice).unwrap_or_default();
        let pool=if self.disjoint_flight || self.pools.is_empty() { None }
            else { workspace(view,id).and_then(|root|self.pools.get(&root).cloned()) };
        let water=self.water.as_ref().filter(|w|!self.disjoint_flight && !w.empty()).cloned()
            .or_else(||pool.as_ref().map(|_| {
                static EMPTY: OnceLock<Arc<crate::save_game::terrain::Liquid>> = OnceLock::new();
                EMPTY.get_or_init(Default::default).clone()
            }));
        let offset=self.moving_offset(view,id,size);
        let mesh_tensor = view.class_name(id).filter(|class| mesh_class(class)).and_then(|_| {
            crate::rust_host::geometry::part_mass_properties::received_mesh_covariance(
                size, |key| view.get_property(id,key),
            ).and_then(crate::rust_host::frame_phases::local_physics::unit_tensor)
                .or_else(|| self.solid_moments(view,id,size)?.tensor)
        });
        if mesh_tensor.is_none() && offset==[0.;3] && water.is_none() && air.is_none() && forces.is_empty() {
            return Ok(Loads { primitive, moving_mesh, ..Default::default() });
        }
        let wedge = if let Some(tensor) = mesh_tensor {
            Some((offset, tensor))
        } else if offset!=[0.;3] {
            let (_,tensor)=crate::rust_host::frame_phases::local_physics::unit_primitive(size,1)
                .ok_or("invalid_mesh_inertia")?;
            Some((offset,tensor))
        } else if matches!(shape,3|4) {
            Some(crate::rust_host::frame_phases::local_physics::unit_primitive(size,shape)
                .ok_or("invalid_wedge_inertia")?)
        } else { None };
        let center = wedge.map_or([0.;3],|p|p.0);
        let mut motor = None;
        let mut other_linear = Vec::new();
        let mut angular_motor = None;
        let mut others = Vec::new();
        let mut total = [0.; 3];
        let mut thrust = [0.; 3];
        let mut torque = [0.; 3];
        let mut world_moments = Vec::new();
        let mut spin_targets = Vec::new();
        let mut velocity_drives = Vec::new();
        let mut orientations = Vec::new();
        let mut positions = Vec::new();
        let mut rockets = Vec::new();
        for force in forces {
            if coupled.iter().any(|r| r.drive.as_ref().is_some_and(|d| d.id == *force)) { continue; }
            match view.class_name(force) {
                Some(class) if two_end_drive(class) => {
                    let one_way = class=="LineForce" && field(view,force,"ReactionForceEnabled")!=Some(json!(true));
                    let Some(ends) = distance_ends(view,force,one_way.then_some(id)) else { continue };
                    let (mut a,mut b,settings) = ends?;
                    let reversed = a.0!=id;
                    if reversed { std::mem::swap(&mut a,&mut b); }
                    if !one_way && !fixed_support(view,&b.0) {
                        return Err("distance_requires_coupled_body");
                    }
                    let missing = "distance_reference_unavailable";
                    let base = support_frame(view,&b.0).ok_or(missing)?;
                    let goal = crate::character_contacts::mul(&base,&b.1);
                    let drives = joint_drives(view,force,a.1,goal,reversed,settings,start).ok_or(missing)?;
                    let node = view.read_only_node(&b.0).ok_or(missing)?;
                    let center = self.support_center(&node,base).or_else(||
                        drives.iter().flatten().any(|d| d.centered)
                            .then(|| shape_center(view,&node,base.0,Some(base))));
                    let motion = crate::live_physics::SurfaceMotion::received_with_center(view,&node,base.0,center);
                    for mut d in drives.into_iter().flatten() {
                        if let Some(center) = center.filter(|_| d.centered) {
                            d.target = center;
                        }
                        if let Some(m) = motion.filter(|_| d.centered) {
                            // Legacy Velocity is measured at the member origin.
                            // Translate it to the COM once; the center itself
                            // does not orbit the origin during integration.
                            d.support = m.at(d.target);
                        } else if let Some(m) = &motion {
                            d.support = m.linear;
                            if m.spin != [0.;3] { d.pivot = Some((m.center,m.spin)); }
                        }
                        positions.push(d);
                    }
                }
                Some(class @ ("VectorForce" | "Torque" | "AngularVelocity" | "LinearVelocity" | "AlignOrientation" | "AlignPosition")) => {
                    let missing = "attachment_force_unavailable";
                    if !field(view,force,"Enabled").and_then(|v| v.as_bool()).ok_or(missing)? {
                        continue;
                    }
                    if powerless_drive(view,force,class) { continue; }
                    let reference = view.get_property(force,"Attachment0").ok_or(missing)?;
                    let a = reference["$ref"].as_str().ok_or(missing)?;
                    let is_force = class == "VectorForce";
                    let orient = class == "AlignOrientation";
                    let spin = class == "AngularVelocity" || orient;
                    let position = class == "AlignPosition";
                    let linear = class == "LinearVelocity" || position;
                    let mut reference_point = None;
                    let mut pivot = None;
                    let mut support = [0.;3];
                    let relative = if orient || position {
                        match enum_field(view,force,"Mode",1).ok_or(missing)? {
                            0 => 2, 1 => 1, _ => return Err(missing),
                        }
                    } else { match view.get_property(force,"RelativeTo") {
                        Some(v) => v.as_i64().or_else(|| v["$enum"]["value"].as_i64()).ok_or(missing)?,
                        None if received::constructor_known(view,force) => if spin || linear { 2 } else { 0 },
                        None => return Err(missing),
                    }};
                    // Resolve membership before requiring either pose. A disconnected
                    // drive cannot block motion while an attachment is streaming in.
                    let reference = (relative == 1).then(|| view.get_property(force,"Attachment1")).flatten();
                    let second = if relative == 1 {
                        let Some(b) = reference.as_ref().and_then(|v|v["$ref"].as_str()) else { continue };
                        let Some(part) = attachment_part(view,b) else { continue };
                        if (part == id && (spin || linear)) || workspace(view,part) != workspace(view,id) {
                            continue;
                        }
                        Some((b,part))
                    } else { None };
                    let (mut arm, axes) = attachment_pose(view,a,id).ok_or(missing)?;
                    if is_force && field(view,force,"ApplyAtCenterOfMass")
                        .and_then(|v| v.as_bool()).ok_or(missing)? {
                        arm = [0.;3];
                    } else if is_force {
                        for i in 0..3 { arm[i] -= center[i]; }
                    }
                    let (basis,local) = match relative {
                        0 => (axes,true),
                        1 => {
                            let (b,part) = second.ok_or(missing)?;
                            let (offset,axes) = attachment_pose(view,b,part).ok_or(missing)?;
                            let frame = if part != id { Some(support_frame(view,part).ok_or(missing)?) } else { None };
                            if spin || linear {
                                let anchored = fixed_support(view,part);
                                let reaction = if spin { "ReactionTorqueEnabled" } else { "ReactionForceEnabled" };
                                if !anchored && field(view,force,reaction)
                                    .and_then(|v| v.as_bool()).ok_or(missing)? {
                                    return Err(if spin { "angular_reaction_requires_coupled_body" }
                                        else { "linear_reaction_requires_coupled_body" });
                                }
                                let node = view.read_only_node(part).ok_or(missing)?;
                                let base = frame.ok_or(missing)?;
                                let motion = crate::live_physics::SurfaceMotion::received_with_center(
                                    view,&node,base.0,self.support_center(&node,base));
                                if !anchored {
                                    let has_linear = node.has_property("AssemblyLinearVelocity") || node.has_property("Velocity");
                                    let has_spin = node.has_property("AssemblyAngularVelocity") || node.has_property("RotVelocity");
                                    if (linear && !has_linear) || ((position || spin) && !has_spin) {
                                        super::owned_part_poses::velocities(view,&node)?;
                                    }
                                }
                                if let Some(m) = motion {
                                    support = if spin { m.spin } else { m.linear };
                                    if linear && m.spin.iter().any(|v| v.abs()>1e-10) {
                                        pivot = Some((m.center,m.spin));
                                    }
                                }
                            }
                            if !spin && !linear && part != id {
                                let node = view.read_only_node(part).ok_or(missing)?;
                                let base = frame.ok_or(missing)?;
                                if let Some(m) = crate::live_physics::SurfaceMotion::received_with_center(
                                    view,&node,base.0,self.support_center(&node,base)) {
                                    if m.spin != [0.;3] { pivot = Some((m.center,m.spin)); }
                                }
                            }
                            if part == id { (axes,true) } else {
                                let (center, r) = frame.ok_or(missing)?;
                                if position {
                                    let delta = crate::character_contacts::mul(&([0.;3],r),&(offset,axes)).0;
                                    reference_point = Some(std::array::from_fn(|i| center[i]+delta[i]));
                                }
                                (crate::character_contacts::mul(&([0.;3],r), &([0.;3],axes)).1,false)
                            }
                        }
                        2 => (rove_client_core::physics::IDENTITY_ROTATION,false),
                        _ => return Err(missing),
                    };
                    if !super::physics_sender::validate_rotation(basis)
                        || arm.iter().any(|x| !x.is_finite() || x.abs() >= 1e9) {
                        return Err(missing);
                    }
                    if orient || position {
                        match Self::read_alignment(view,force,position,arm,axes,basis,reference_point,support,relative)? {
                            Some(Alignment::Position(mut d)) => {
                                d.pivot = pivot;
                                positions.push(d);
                            }
                            Some(Alignment::Orientation(d)) => orientations.push(d),
                            None => {}
                        }
                        continue;
                    }
                    if linear {
                        if let Some(mut drive) = Self::read_linear(view,force,basis,relative,support)? {
                            if let Some((_,spin)) = pivot { drive.reference_spin = spin; }
                            velocity_drives.push(drive);
                        }
                        continue;
                    }
                    let raw = field(view,force,if is_force { "Force" } else { class })
                        .as_ref().and_then(vec3_ref).ok_or(missing)?;
                    if raw == [0.;3] && !spin { continue; }
                    let v: [f64;3] = std::array::from_fn(|i| (0..3).map(|j| basis[3*i+j]*raw[j]).sum());
                    if spin {
                        let max_torque = field(view,force,"MaxTorque").as_ref().and_then(drive_limit).ok_or(missing)?;
                        if max_torque > 0. {
                            let target = std::array::from_fn(|i| v[i]+support[i]);
                            if target.iter().any(|x| !x.is_finite() || x.abs() >= 1e9) {
                                return Err("invalid_angular_drive");
                            }
                            spin_targets.push(AngularTarget::Constraint { target, local, max_torque, reference_spin:support });
                        }
                        continue;
                    }
                    if let Some((_,spin)) = pivot {
                        if v.iter().any(|x| !x.is_finite() || x.abs()>1e20) {
                            return Err("invalid_body_force");
                        }
                        world_moments.push(WorldMoment::Rotating {vector:v,spin,arm:is_force.then_some(arm)});
                        continue;
                    }
                    if !local && !is_force {
                        world_moments.push(WorldMoment::Torque(v));
                    } else if !local && arm != [0.;3] {
                        world_moments.push(WorldMoment::ForceAt { force:v, local_arm:arm });
                    }
                    for i in 0..3 {
                        let (j,k) = ((i+1)%3,(i+2)%3);
                        match (local,is_force) {
                            (true,true) => {
                                thrust[i] += v[i];
                                torque[i] += arm[j]*v[k] - arm[k]*v[j];
                            }
                            (true,false) => torque[i] += v[i],
                            (false,true) => total[i] += v[i],
                            (false,false) => {}
                        }
                    }
                }
                Some(class @ ("BodyAngularVelocity" | "BodyGyro")) => {
                    if inactive_body_motor(view,force,class) { continue; }
                    if let Some(previous) = angular_motor.replace(force.as_ref()) {
                        others.push(previous);
                    }
                }
                Some("RocketPropulsion") => {
                    // Fire/Abort can change Active without rebuilding the scene.
                    // Zero thrust alone still allows steering torque.
                    let n = view.read_only_node(force).ok_or("force_class_unsupported")?;
                    if inactive_rocket(&n) { continue; }
                    rockets.push(Self::read_rocket(view,force,id,coupled)?);
                }
                Some("BodyThrust") => {
                    let vector = |name| field(view, force, name).as_ref()
                        .and_then(vec3_ref).ok_or("body_thrust_unavailable");
                    let f = vector("Force")?;
                    if f == [0.;3] { continue; }
                    let mut r = vector("Location")?;
                    for i in 0..3 { r[i] -= center[i]; }
                    for i in 0..3 {
                        let (j, k) = ((i + 1) % 3, (i + 2) % 3);
                        thrust[i] += f[i];
                        torque[i] += r[j] * f[k] - r[k] * f[j];
                    }
                }
                Some("BodyForce") => {
                    let value = field(view, force, "Force").as_ref()
                        .and_then(vec3_ref).ok_or("body_force_unavailable")?;
                    for i in 0..3 {
                        total[i] += value[i];
                    }
                }
                Some(class @ ("BodyVelocity" | "BodyPosition")) => {
                    if inactive_body_motor(view,force,class) { continue; }
                    if let Some(previous) = motor.replace(force.as_ref()) {
                        other_linear.push(previous);
                    }
                }
                _ if view.read_only_node(force).is_some_and(|n| n.property_bool("Enabled")==Some(false)) => {}
                _ => return Err("force_class_unsupported"),
            }
        }
        if mesh_tensor.is_none() && offset==[0.;3] && water.is_none() && air.is_none() && motor.is_none() && angular_motor.is_none() && world_moments.is_empty() && spin_targets.is_empty()
            && velocity_drives.is_empty() && orientations.is_empty() && positions.is_empty() && rockets.is_empty()
            && total == [0.; 3] && thrust == [0.; 3] && torque == [0.; 3] {
            return Ok(Loads { primitive, moving_mesh, ..Default::default() });
        }
        let mass = self.body_mass(view,id,size)?;
        let acceleration = total.map(|v| v / mass);
        let local_linear = thrust.map(|f| f / mass);
        let inverse_moments = mesh_tensor.map_or_else(|| moments(size,shape),
            |tensor| std::array::from_fn(|i| tensor[i][i])).map(|m| 1./(mass*m));
        let wedge = wedge.map(|(center,tensor)|
            crate::rust_host::frame_phases::local_physics::inverse_wedge_tensor(tensor,mass)
                .map(|inverse|Box::new((center,inverse)))).transpose()?;
        let local_angular = std::array::from_fn(|i| wedge.as_ref().map_or_else(
            || torque[i]*inverse_moments[i], |w|(0..3).map(|j|w.1[i][j]*torque[j]).sum()));
        if acceleration.iter().chain(&local_linear).chain(&local_angular)
            .any(|v| !v.is_finite() || v.abs() > 1e20) {
            return Err("invalid_body_force");
        }
        let servo = motor.map(|force| Self::read_servo(view, force, mass)).transpose()?;
        let extra_linear = other_linear.into_iter().map(|id| Self::read_servo(view, id, mass))
            .collect::<Result<Vec<_>, _>>()?;
        let mut angular = angular_motor.map(|id| Self::read_angular(view, id, inverse_moments)).transpose()?;
        let mut extra_angular = others.into_iter().map(|id| Self::read_angular(view, id, inverse_moments))
            .collect::<Result<Vec<_>, _>>()?;
        for target in spin_targets {
            let drive = AngularDrive { target, inverse_moments, gain: 0., limits: [0.;3] };
            if let Some(old) = angular.replace(drive) { extra_angular.push(old); }
        }
        Ok(Loads { primitive, floor_patches:Vec::new(), ceiling_patches:Vec::new(), wall_patches:Vec::new(), stack_pressure:0., peers:Vec::new(), shapes: Vec::new(), hulls:Vec::new(), belts: Vec::new(), contacts: Vec::new(), acceleration, servo, extra_linear, local_linear, local_angular, angular,
            moving_mesh,mesh_tensor:mesh_tensor.map(Box::new),mesh_volume:water.as_ref().and_then(|_|self.displacement_volume(view,id,size)),
            water, pool, air, extra_angular, inverse_moments, wedge, world_moments, velocity_drives, mass, orientations, positions, rockets })
    }

    fn read_rocket(view: &WorldView, force: &str, body: &str, coupled: &[Reaction])
        -> Result<crate::rust_host::frame_phases::local_physics::OwnedRocket, &'static str> {
        let invalid = "invalid_rocket_drive";
        let node = view.read_only_node(force).ok_or(invalid)?;
        if node.property_bool("Active") != Some(true) { return Err(invalid); }
        let num = |key, default| match node.property(key) {
            None => Ok(default),
            Some(v) => v.as_f64().filter(|x| x.abs() <= 1e12).map(|x| x.max(0.)).ok_or(invalid),
        };
        let factor = num("CartoonFactor",0.7)?.min(1.);
        let thrust = match node.property("MaxThrust") {
            None => 4000.,
            Some(v) => drive_limit(&v).ok_or(invalid)?.max(0.),
        };
        let torque = match node.property("MaxTorque") {
            None => [400000.,400000.,0.],
            Some(v) => drive_limits(&v).ok_or(invalid)?.map(|x| x.max(0.)),
        };
        let mut goal = match node.property("TargetOffset") {
            None => [0.;3],
            Some(v) => vec3_ref(&v).ok_or(invalid)?,
        };
        let mut motion = [0.;3];
        let mut self_target = false;
        let mut follow = None;
        if let Some(target) = node.property("Target").filter(|v| !v.is_null()) {
            let missing = "rocket_target_unavailable";
            let part = target["$ref"].as_str().ok_or(missing)?;
            self_target = part == body;
            if let Some(row) = coupled.iter().find(|r| r.drive.is_none() && r.contact.is_none()
                && r.first.as_ref()==body && r.second.as_ref()==part) {
                follow = Some((row.second.clone(),goal));
            } else if !self_target {
                let origin = support_frame(view,part).ok_or(missing)?.0;
                for i in 0..3 { goal[i] += origin[i]; }
                if !fixed_support(view,part) {
                    let target = view.read_only_node(part).ok_or(missing)?;
                    if let Some(m) = crate::live_physics::SurfaceMotion::received(view,&target,origin) {
                        motion = m.linear;
                    }
                }
            }
        }
        Ok(crate::rust_host::frame_phases::local_physics::OwnedRocket {
            goal, motion, self_target, follow, thrust, torque, speed:num("MaxSpeed",30.)?,
            p:num("ThrustP",5.)?, d:num("ThrustD",0.001)?,
            turn:factor*num("TurnP",3000.)?, damping:factor*num("TurnD",500.)?,
        })
    }

    fn read_alignment(view: &WorldView, force: &str, position: bool, arm: [f64;3],
        axes: [f64;9], basis: [f64;9], reference_point: Option<[f64;3]>, support: [f64;3],
        relative: i64) -> Result<Option<Alignment>, &'static str> {
        let missing = "attachment_force_unavailable";
        let flag = |key| field(view,force,key).and_then(|v| v.as_bool()).ok_or(missing);
        let number = |key| field(view,force,key).as_ref().and_then(drive_limit).ok_or(missing);
        let rigid = flag("RigidityEnabled")?;
        if position {
            let target = match reference_point {
                Some(goal) => goal,
                None => field(view,force,"Position").as_ref().and_then(vec3_ref).ok_or(missing)?,
            };
            let limits = if !rigid && enum_field(view,force,"ForceLimitMode",0).ok_or(missing)? == 1 {
                let f = field(view,force,"MaxAxesForce").as_ref().and_then(drive_limits)
                    .ok_or(missing)?.map(|x| x.max(0.));
                if f == [0.;3] { return Ok(None); }
                use crate::rust_host::frame_phases::local_physics::ForceFrame;
                let (r,frame) = match enum_field(view,force,"ForceRelativeTo",2).ok_or(missing)? {
                    0 => (axes,ForceFrame::Body),
                    1 => (basis,ForceFrame::Reference),
                    2 => (rove_client_core::physics::IDENTITY_ROTATION,ForceFrame::World),
                    _ => return Err(missing),
                };
                Some((f,r,frame))
            } else { None };
            let max = if rigid || limits.is_some() { f64::INFINITY } else { number("MaxForce")? };
            if max > 0. {
                return Ok(Some(Alignment::Position(crate::rust_host::frame_phases::local_physics::OwnedPosition {
                    target, support, distance:None, stops:None, pivot:None, offset: arm, axes: limits, force: max,
                    centered: flag("ApplyAtCenterOfMass")?,
                    gain: if rigid { f64::INFINITY } else { number("Responsiveness")?.clamp(1.,200.)*0.8 },
                    speed: if rigid { f64::INFINITY } else { number("MaxVelocity")?.max(0.) },
                })));
            }
            return Ok(None);
        }
        let mut kind = enum_field(view,force,"AlignType",5).ok_or(missing)?;
        if kind == 5 && flag("PrimaryAxisOnly")? { kind = 2; }
        let look = if relative == 2 && kind == 4 {
            // LookAtPosition never replicates: the real client keeps it as
            // the position of the goal CFrame (read on a real 0.751 client,
            // 23 Dec 2026), so a received constraint looks at CFrame.Position.
            Some(field(view,force,"LookAtPosition").as_ref().and_then(vec3_ref).or_else(|| {
                let value = field(view,force,"CFrame")?;
                vec3_ref(value.get("$cframe").unwrap_or(&value).get("position")?)
            }).ok_or(missing)?)
        } else { None };
        let goal = if relative == 1 || look.is_some() { basis } else {
            let value = field(view,force,"CFrame").ok_or(missing)?;
            received_rotation(value.get("$cframe").unwrap_or(&value))
                .filter(|r| super::physics_sender::validate_rotation(*r)).ok_or(missing)?
        };
        let (gain,speed,torque) = if rigid {
            (f64::INFINITY,f64::INFINITY,f64::INFINITY)
        } else {
            (number("Responsiveness")?.clamp(1.,200.)*0.5,
             number("MaxAngularVelocity")?.max(0.),number("MaxTorque")?)
        };
        if torque > 0. {
            return Ok(Some(Alignment::Orientation(crate::rust_host::frame_phases::local_physics::OwnedOrientation::new(
                arm,axes,goal,support,kind,look,gain,speed,torque))));
        }
        Ok(None)
    }

    fn material_properties(&self, view: &WorldView, service: &str, base: i64, variant: &str)
        -> Result<[f64;6], &'static str> {
        use crate::rust_host::{override_default, override_field, geometry::part_mass_properties::canonical_physical};
        let missing = "body_velocity_mass_unavailable";
        let builtin = || crate::engine_physical_properties::PhysicalPropertiesValue::from_material(base)
            .map(|p| p.components().map(f64::from)).ok_or(missing);
        // Read live fields in receipt order. A named variant may inherit the
        // service override when its own custom properties are explicitly nil.
        let lookup = |name: &str, allow_absent: bool| -> Result<Option<[f64;6]>, &'static str> {
            if self.variants.len() > 4096 { return Err(missing); }
            for id in &self.variants {
                if view.name(id) != Some(name) { continue; }
                let mut parent = view.parent(id);
                for _ in 0..1024 {
                    let Some(p) = parent else { break };
                    if p == service { break; }
                    parent = view.parent(p);
                }
                if parent != Some(service) { continue; }
                if enum_field(view,id,"BaseMaterial",256).ok_or(missing)? != base { continue; }
                let value = field(view,id,"CustomPhysicalProperties")
                    .or_else(|| received::constructor_known(view,id).then_some(Value::Null)).ok_or(missing)?;
                if value.is_null() { return Ok(None); }
                return Ok(Some(canonical_physical(&value).map_err(|_| missing)?));
            }
            if allow_absent { Ok(None) } else { Err(missing) }
        };
        if !variant.is_empty() {
            if let Some(density) = lookup(variant,false)? { return Ok(density); }
        }
        if let Some(key) = override_field(base) {
            let default = override_default(key);
            let value = view.get_property(service,key);
            let name = match &value {
                None | Some(Value::Null) => default,
                Some(v) => v.as_str().ok_or(missing)?,
            };
            if !name.is_empty() {
                if let Some(density) = lookup(name,name == default)? { return Ok(density); }
            }
        }
        builtin()
    }

    fn physical(&self, view: &WorldView,id: &str, allow_mass: bool) -> Result<Physical,&'static str> {
        use crate::rust_host::geometry::part_mass_properties::canonical_physical;
        let missing = "body_velocity_mass_unavailable";
        let node = view.read_only_node(id).ok_or(missing)?;
        let created = node.created_sequence().unwrap_or(0);
        let revision = |key| node.metadata_field("property_revisions",key)
            .and_then(|v| v.as_u64()).unwrap_or(created);
        let mut material = ["Material","MaterialVariant","MaterialVariantSerialized","CustomPhysicalProperties"]
            .into_iter().map(revision).max().unwrap_or(created);
        let custom = view.get_property(id,"CustomPhysicalProperties").filter(|v| !v.is_null());
        let variant_name = || {
            let (first,second) = if revision("MaterialVariantSerialized") > revision("MaterialVariant") {
                ("MaterialVariantSerialized","MaterialVariant")
            } else { ("MaterialVariant","MaterialVariantSerialized") };
            view.get_property(id,first).or_else(|| view.get_property(id,second))
        };
        // A catalog edit can supersede a report even without a part delta.
        // Per-part custom properties do not inherit catalog changes.
        if custom.is_none() && (node.property("Mass").is_some() || node.property("CurrentPhysicalProperties").is_some()) {
            if let Some(service) = self.material_service.as_deref() {
                let named = variant_name();
                let key = enum_field(view,id,"Material",256).and_then(crate::rust_host::override_field);
                let override_value = key.and_then(|k| view.get_property(service,k));
                let base_name = override_value.as_ref().and_then(Value::as_str)
                    .or_else(|| key.map(crate::rust_host::override_default));
                if let (Some(s),Some(k)) = (view.read_only_node(service),key) {
                    material = material.max(s.metadata_field("property_revisions",k)
                        .and_then(|v| v.as_u64()).unwrap_or(0));
                }
                for variant in &self.variants {
                    let Some(name) = view.name(variant) else { continue };
                    if Some(name) != base_name && Some(name) != named.as_ref().and_then(Value::as_str) { continue; }
                    if let Some(v) = view.read_only_node(variant) {
                        for k in ["Name","Parent","BaseMaterial","CustomPhysicalProperties"] {
                            material = material.max(v.metadata_field("property_revisions",k)
                                .and_then(|n| n.as_u64()).unwrap_or(v.created_sequence().unwrap_or(0)));
                        }
                    }
                }
            }
        }
        let current = revision("CurrentPhysicalProperties");
        if let Some(mass) = view.get_property(id,"Mass").filter(|v| allow_mass && !v.is_null()) {
            let report = revision("Mass");
            // Without an explicit mesh volume the collision hull determines
            // mass, even if the outer dimensions have not changed.
            let geometry_current = || !mesh_class(node.class_name())
                || (revision("PhysicalConfigData") <= report && revision("CollisionFidelity") <= report)
                || size_node(view,&node).and_then(|size| mesh_volume(view,id,size)).is_some();
            if report >= material.max(current) && ["Size","size","Shape","shape","InitialSize","UnscaledVolume"]
                .into_iter().all(|key| revision(key) <= report) && geometry_current() {
                return mass.as_f64().filter(|m| m.is_finite() && *m > 0.).map(Physical::Mass).ok_or(missing);
            }
        }
        // Box volume changes do not invalidate the density report. Custom
        // properties take precedence over any inherited material snapshot.
        let physical = custom
            .or_else(|| (current >= material).then(|| view.get_property(id,"CurrentPhysicalProperties"))
                .flatten().filter(|v| !v.is_null()));
        if let Some(value) = physical {
            canonical_physical(&value).map(Physical::Surface).map_err(|_| missing)
        } else if let Some(service) = self.material_service.as_deref() {
            if field(view,id,"CustomPhysicalProperties") != Some(Value::Null) { return Err(missing); }
            let base = enum_field(view,id,"Material",256).ok_or(missing)?;
            let variant = variant_name();
            let name = match &variant {
                Some(v) => v.as_str().ok_or(missing)?,
                None if received::constructor_known(view,id) => "",
                None => return Err(missing),
            };
            let properties = self.material_properties(view,service,base,name)?;
            if !allow_mass && name.is_empty() && node.property("Material").is_none()
                && Some(properties) == crate::engine_physical_properties::PhysicalPropertiesValue::from_material(256)
                    .map(|p| p.components().map(f64::from)) {
                return Ok(Physical::Default);
            }
            Ok(Physical::Surface(properties))
        } else {
            if !received::constructor_known(view, id)
                || view.get_property(id, "Material").is_some()
                || view.get_property(id, "MaterialVariant").is_some()
                || view.get_property(id, "MaterialVariantSerialized").is_some()
                || field(view, id, "CustomPhysicalProperties") != Some(Value::Null)
            {
                return Err("body_velocity_mass_unavailable");
            }
            Ok(Physical::Default)
        }
    }

    #[cfg(test)]
    pub fn contacts(&self, view: &WorldView, id: &str, surfaces: &[OrientedSurface], loads: &mut Loads) {
        self.surface_contacts(view,id,surfaces,loads,&[]);
    }

    pub fn surface_contacts(&self, view:&WorldView, id:&str, surfaces:&[OrientedSurface],
        loads:&mut Loads, materials:&[(usize,i32)]) {
        loads.contacts.clear();
        loads.shapes.clear();
        loads.belts.clear();
        if surfaces.is_empty() { return; }
        let read = |part: &str| match self.physical(view,part,false) {
            Ok(Physical::Surface(p)) => Some(p),
            _ => None,
        };
        let body = read(id);
        let mut terrain=materials.iter().copied().peekable();
        for (index,surface) in surfaces.iter().enumerate() {
            if let Some((_,mat))=terrain.next_if(|&(i,_)|i==index) {
                let code=i64::from(mat);
                let other=self.material_service.as_deref()
                    .and_then(|service|self.material_properties(view,service,code,"").ok())
                    .or_else(||crate::engine_physical_properties::PhysicalPropertiesValue::from_material(code)
                        .map(|p|p.components().map(f64::from)));
                loads.contacts.push(crate::rust_host::frame_phases::local_physics::owned_contact(body,other));
                continue;
            }
            if let Some(shape) = touch_shape(view,&surface.node_id).filter(|s| *s!=1) {
                loads.shapes.resize(index+1,1);
                loads.shapes[index] = shape as u8;
            }
            let other = read(&surface.node_id);
            let moving = view.read_only_node(&surface.node_id).and_then(|node| {
                let bounds = if self.mesh_pieces.contains_key(surface.node_id.as_str()) {
                    node_bounds(view,&node)?
                } else {surface.bounds};
                let center = self.support_center(&node,(bounds.center,bounds.rotation));
                let motion = crate::live_physics::SurfaceMotion::received_with_center(view,&node,bounds.center,center)?;
                (motion.linear != [0.;3] || motion.spin != [0.;3]).then_some(super::owned_part_dynamics::Belt {
                    index, center:motion.center, linear:motion.linear, angular:motion.spin,
                })
            });
            if let Some(belt) = moving { loads.belts.push(belt); }
            let pair = if body.is_none() && other.is_none() && moving.is_none() { (0.,0.) } else {
                crate::rust_host::frame_phases::local_physics::owned_contact(body,other)
            };
            loads.contacts.push(pair);
        }
    }

    pub fn body_mass(&self, view: &WorldView,id: &str,size: [f64;3]) -> Result<f64,&'static str> {
        let missing = "body_velocity_mass_unavailable";
        let volume = || self.displacement_volume(view,id,size).unwrap_or_else(||
            crate::rust_host::geometry::part_mass_properties::primitive_volume(
                size,moving_shape(view,id).unwrap_or(1)));
        let mass = match self.physical(view,id,true)? {
            Physical::Mass(m) => m,
            Physical::Surface(p) => p[0] * volume(),
            Physical::Default => {
            let p = &constructors()["classes"]["Part"]["properties"];
            let mass = p["Mass"]["value"]
                .as_f64()
                .ok_or("constructor_mass_unavailable")?;
            let dimensions =
                vec3_ref(&p["Size"]["value"]).ok_or("constructor_mass_unavailable")?;
            mass * volume() / dimensions.into_iter().product::<f64>()
            }
        };
        if mass.is_finite() && mass > 0. { Ok(mass) } else { Err(missing) }
    }

    fn read_linear(view: &WorldView, id: &str, basis: [f64;9], relative: i64, support: [f64;3])
        -> Result<Option<crate::rust_host::frame_phases::local_physics::OwnedLinear>, &'static str> {
        let missing = "linear_drive_property_unavailable";
        let vector = |key| field(view,id,key).as_ref().and_then(vec3_ref).ok_or(missing);
        let number = |key| field(view,id,key).and_then(|v| v.as_f64()).ok_or(missing);
        let mode = |key,default| match view.get_property(id,key) {
            Some(v) => v.as_i64().or_else(|| v["$enum"]["value"].as_i64()).ok_or(missing),
            None => received::constructor_known(view,id).then_some(default).ok_or(missing),
        };
        let pair = |key,default| {
            let Some(v) = view.get_property(id,key) else {
                return received::constructor_known(view,id).then_some([default,default,0.]).ok_or(missing);
            };
            let [x,y] = v.get("$vector2").unwrap_or(&v).as_array().ok_or(missing)?.as_slice()
                else { return Err(missing) };
            let component = |v:&Value| if key=="MaxPlanarAxesForce" { drive_limit(v) } else { v.as_f64() };
            Ok([component(x).ok_or(missing)?,component(y).ok_or(missing)?,0.])
        };
        let (dimensions,target,directions) = match mode("VelocityConstraintMode",2)? {
            0 => (1,[number("LineVelocity")?,0.,0.],Some([vector("LineDirection")?,[0.;3]])),
            1 => (2,pair("PlaneVelocity",0.)?, if relative == 2 {
                Some([vector("PrimaryTangentAxis")?,vector("SecondaryTangentAxis")?])
            } else { None }),
            2 => (3,vector("VectorVelocity")?,None),
            _ => return Err(missing),
        };
        let mut cap = f64::INFINITY;
        let mut caps = None;
        if field(view,id,"ForceLimitsEnabled").and_then(|v| v.as_bool()).ok_or(missing)? {
            if dimensions > 1 && mode("ForceLimitMode",0)? == 1 {
                let limits = if dimensions == 2 { pair("MaxPlanarAxesForce",1000.)? }
                    else { field(view,id,"MaxAxesForce").as_ref().and_then(drive_limits).ok_or(missing)? };
                if limits.iter().all(|x| *x <= 0.) { return Ok(None); }
                caps = Some(limits.map(|x| x.max(0.)));
            } else {
                cap = field(view,id,"MaxForce").as_ref().and_then(drive_limit).ok_or(missing)?;
                if cap <= 0. { return Ok(None); }
            }
        }
        Ok(crate::rust_host::frame_phases::local_physics::OwnedLinear::new(
            basis,relative==0,support,dimensions,target,directions,cap,caps))
    }

    fn read_angular(view: &WorldView, id: &str, inverse_moments: [f64;3])
        -> Result<AngularDrive, &'static str> {
        let invalid = "invalid_angular_drive";
        let vector = |name| field(view, id, name).as_ref().and_then(vec3_ref).ok_or(invalid);
        let number = |name| field(view, id, name).and_then(|v| v.as_f64())
            .filter(|v| (0.0..=1e12).contains(v)).ok_or(invalid);
        let limits = field(view,id,"MaxTorque").as_ref().and_then(drive_limits).ok_or(invalid)?;
        if limits.iter().any(|x| *x != f64::INFINITY && !(0.0..=1e20).contains(x))
            || inverse_moments.iter().any(|x| !x.is_finite() || *x <= 0.) {
            return Err(invalid);
        }
        let gain = number("P")?;
        let target = if view.class_name(id) == Some("BodyGyro") {
            // With no proportional term only angular velocity enters the solve.
            let rot = if gain == 0. { rove_client_core::physics::IDENTITY_ROTATION } else {
                let value = field(view, id, "CFrame").ok_or(invalid)?;
                received_rotation(value.get("$cframe").unwrap_or(&value))
                    .filter(|r| super::physics_sender::validate_rotation(*r)).ok_or(invalid)?
            };
            AngularTarget::Orientation(rot, number("D")?)
        } else {
            let speed = vector("AngularVelocity")?;
            if speed.iter().any(|v| v.abs() >= 1e9) { return Err(invalid); }
            AngularTarget::Speed(speed)
        };
        Ok(AngularDrive { target, gain, limits, inverse_moments })
    }

    fn read_servo(view: &WorldView, force: &str, mass: f64) -> Result<Servo, &'static str> {
        if view.class_name(force) == Some("BodyPosition") {
            let missing = "position_servo_property_unavailable";
            let number = |name| field(view, force, name).and_then(|v| v.as_f64()).ok_or(missing);
            let vector = |name| field(view, force, name).as_ref().and_then(vec3_ref).ok_or(missing);
            let gain = number("P")?;
            return Servo {
                position_damping: Some(number("D")?),
                target: if gain == 0. { [0.;3] } else { vector("Position")? },
                max_force: field(view,force,"MaxForce").as_ref().and_then(drive_limits).ok_or(missing)?,
                gain,
                mass,
            }.validated();
        }
        let scalar = |name| {
            field(view, force, name)
                .and_then(|v| v.as_f64())
                .ok_or("velocity_servo_property_unavailable")
        };
        let target = field(view,force,"Velocity").as_ref().and_then(vec3_ref)
            .ok_or("velocity_servo_property_unavailable")?;
        let max_force = field(view,force,"MaxForce").as_ref().and_then(drive_limits)
            .ok_or("velocity_servo_property_unavailable")?;
        Servo { position_damping: None, target, max_force, gain: scalar("P")?, mass }.validated()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rove_client_core::world::WorldStore;
    #[test]
    fn owned_scene_constructor_subset_matches_its_pinned_source() {
        let source: Value =
            serde_json::from_str(include_str!("../../runtime/class-constructors-745.json"))
                .unwrap();
        for (class, entry) in constructors()["classes"].as_object().unwrap() {
            for (name, property) in entry["properties"].as_object().unwrap() {
                assert_eq!(property, &source["classes"][class]["properties"][name]);
            }
        }
    }
    #[test]
    fn owned_mesh_corner_masks_require_the_complete_solid() {
        let mut totals=[0;5];
        for mask in 0..=255u8 {
            let mut points:Vec<_>=(0..8).filter(|i|mask&(1<<i)!=0)
                .map(|i|[0,1,2].map(|k|((i>>k)&1) as f64)).collect();
            let Some((shape,axes))=MeshPiece::classify(mask,&points,[0.;3],[1.;3]) else {continue};
            totals[shape as usize]+=1;
            let local=|p:[f64;3]|axes.map(|axis|{
                let v=p[axis.unsigned_abs() as usize-1];
                if axis<0 {1.-v} else {v}
            });
            for &p in &points {
                let [x,y,z]=local(p);
                assert!(match shape {1=>true,3=>y<=z,4=>y<=x && y+z<=1.,_=>false});
            }
            if shape!=1 {
                let mut extra=[0.5;3];
                extra[axes[1].unsigned_abs() as usize-1]=if axes[1]>0 {0.9} else {0.1};
                points.push(extra);
                assert!(MeshPiece::classify(mask,&points,[0.;3],[1.;3]).is_none());
            }
        }
        assert_eq!(totals,[0,1,0,12,24]);
    }

    #[test]
    fn owned_geometry_distinguishes_block_subclasses_and_non_block_enum_shapes() {
        for class in ["Part","Seat","SpawnLocation","SkateboardPlatform","FlagStand","Platform","VehicleSeat","TrussPart"] {
            let store = WorldStore::from_snapshot(&json!({"version":1,"nodes":[
                {"id":"block","class_name":class,"received_creation_complete":true,"properties":{}},
                {"id":"shaped","class_name":class,"properties":{"Shape":{"$enum":{"value":2}}}}
            ]})).unwrap();
            let view = store.view();
            assert_eq!(moving_shape(&view,"block"),Some(1),"{class}");
            if !matches!(class,"VehicleSeat" | "TrussPart") {
                assert_eq!(moving_shape(&view,"shaped"),Some(2));
                assert_eq!(touch_shape(&view,"shaped"), Some(2));
            }
        }
    }

    #[test]
    fn owned_geometry_uses_both_group_masks_before_testing_shape_support() {
        let parents = HashMap::from([("Part".into(), "BasePart".into())]);
        for (crate_mask, ghost_mask, expected) in [(-5,-1,true),(-1,-3,true),(-1,-1,false)] {
            let store = WorldStore::from_snapshot(&json!({"version":1,"nodes":[
                {"id":"ws","class_name":"Workspace","properties":{
                    "CollisionGroups":format!("Default^0^-1\\Crates^1^{crate_mask}\\Ghost^2^{ghost_mask}")}},
                {"id":"box","class_name":"Part","parent":"ws","received_creation_complete":true,
                 "properties":{"CanCollide":true,"CollisionGroupReplicate":"\u{1}Crates"}},
                {"id":"ground","class_name":"Part","parent":"ws","received_creation_complete":true,
                 "properties":{"Anchored":true,"CanCollide":true,"CollisionGroupId":0,
                    "CFrame":{"position":[0,-1,0],"rotation_id":2},"Size":{"$vector3":[20,2,20]}}},
                {"id":"ghost","class_name":"Part","parent":"ws","received_creation_complete":true,
                 "properties":{"Anchored":false,"CanCollide":true,"CollisionGroup":"Ghost","Shape":0,
                    "CFrame":{"position":[0,1,0],"rotation_id":2},"Size":{"$vector3":[2,2,2]}}}
            ]})).unwrap();
            let view = store.view();
            let scene = Scene::build(&view, &parents);
            let geometry = scene.motion_geometry(&view,"box","ws",[0.,1.,0.],[0.;3],[2.;3],0.02,196.2,&Default::default());
            if expected {
                let surfaces = geometry.unwrap();
                assert_eq!(surfaces.len(),1);
                assert_eq!(surfaces[0].node_id,"ground");
            } else {
                assert_eq!(geometry.unwrap_err(),"nearby_collision_geometry_unsupported");
            }
        }
    }

    #[test]
    fn owned_scene_default_collision_mask_is_received_not_assumed() {
        for (property, value, expected) in [
            ("CollisionGroups", json!("Default^0^-1"), Some(true)),
            ("CollisionGroups", json!("Default^0^0"), Some(false)),
            ("CollisionGroups", json!("Unknown^0^-1"), None),
            (
                "CollisionGroupData",
                json!({"$bytes_hex":"01010004000000000744656661756c74"}),
                Some(false),
            ),
            (
                "CollisionGroupData",
                json!({"$bytes_hex":"01010004ffffffff0744656661756c74"}),
                Some(true),
            ),
            ("CollisionGroupData", json!({"$bytes_hex":"01010004"}), None),
        ] {
            let store = WorldStore::from_snapshot(&json!({"version":1,"nodes":[
                {"id":"root","class_name":"Workspace","properties":{property:value}}
            ]}))
            .unwrap();
            assert_eq!(
                ReceivedGroups::read(&store.view(), "root").map(|table| table.allowed(0) & 1 != 0),
                expected,
                "{property}: {value}"
            );
        }
    }
    #[test]
    fn received_capsule_mass_and_rounded_contacts_follow_shape_updates() {
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"nodes":[
            {"id":"p","class_name":"Part","received_creation_complete":true,
                "properties":{"Size":[2,6,2],"Shape":1,"CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]}}}
        ]})).unwrap();
        for (seq, fields, expected) in [
            (1,json!({"shape":5}),Some(5)),
            (2,json!({"Shape":{"$enum":{"type":"PartType","value":5}}}),Some(5)),
            (3,json!({"shape":{"value":1}}),Some(1)),
            (4,json!({"Shape":{"$enum":{"type":"Material","value":5}}}),None),
            (5,json!({"shape":6}),None),
        ] {
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","id":"p","sequence":seq,"fields":fields}
            ]})).unwrap();
            let view = store.view();
            assert_eq!(touch_shape(&view,"p"),expected);
            assert_eq!(moving_shape(&view,"p"),expected);
            let Some(shape) = expected else { continue };
            let size = size(&view,"p").unwrap();
            let mass = Scene::default().body_mass(&view,"p",size).unwrap();
            let want = if shape == 5 { 16.*std::f64::consts::PI/3. } else { 24. };
            assert!((mass-want).abs()<1e-6,"{mass} vs {want}");
            let rotation = [1.,0.,0.,0.,1.,0.,0.,0.,1.];
            let body = PosedPrimitive { position:[0.;3],rotation,size,shape };
            let probe = |x| PosedPrimitive { position:[x,2.9,0.],rotation,size:[0.1;3],shape:1 };
            assert_eq!(primitives_overlap(&body,&probe(0.)),Some(true));
            assert_eq!(primitives_overlap(&body,&probe(0.9)),Some(shape == 1));
        }
    }

    #[test]
    fn newer_geometry_aliases_drive_contacts_and_mass() {
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"nodes":[
            {"id":"p","class_name":"Part","received_creation_complete":true,
                "properties":{"Size":[2,2,2],"Shape":1,"CustomPhysicalProperties":{"$physical_properties":[1,0,0,1,1]}}}
        ]})).unwrap();
        for (seq,fields,side,shape,mass) in [
            (1,json!({"size":[4,4,4],"shape":0}),4.,0,32.*std::f64::consts::PI/3.),
            (2,json!({"Size":[2,2,2],"Shape":1}),2.,1,8.),
        ] {
            store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","id":"p","sequence":seq,"fields":fields}
            ]})).unwrap();
            let view = store.view();
            assert_eq!(size(&view,"p"),Some([side;3]));
            assert_eq!(field(&view,"p","Shape"),Some(json!(shape)));
            assert_eq!(touch_shape(&view,"p"),Some(shape));
            let actual = Scene::default().body_mass(&view,"p",[side;3]).unwrap();
            assert!((actual-mass).abs()<1e-6,"{actual} vs {mass}");
        }
    }

    #[test]
    fn owned_scene_defaults_require_a_complete_creation_and_keep_aliases() {
        let store=WorldStore::from_snapshot(&json!({"version":1,"nodes":[
            {"id":"partial","class_name":"Part","properties":{}},
            {"id":"full","class_name":"Part","received_creation_complete":true,"properties":{"size":[8,2,4],"CanTouch":false}}
        ]})).unwrap();
        let view = store.view();
        assert_eq!(field(&view, "partial", "CanTouch"), None);
        assert_eq!(field(&view, "full", "CanTouch"), Some(json!(false)));
        assert_eq!(field(&view, "full", "Shape"), Some(json!(1)));
        assert_eq!(size(&view, "full"), Some([8., 2., 4.]));
    }

    #[test]
    fn scene_shares_world_ids_and_shrinks_retained_capacities() {
        let mut nodes = vec![
            json!({"id":"workspace","class_name":"Workspace","received_creation_complete":true,"properties":{}}),
            json!({"id":"1:5","class_name":"Part","parent":"workspace","received_creation_complete":true,
                "properties":{"Anchored":false,"CanCollide":true}}),
            json!({"id":"1:6","class_name":"BodyVelocity","parent":"1:5","received_creation_complete":true,"properties":{}}),
        ];
        for i in 10..45 {
            nodes.push(json!({"id":format!("1:{i}"),"class_name":"Part","parent":"workspace","received_creation_complete":true,
                "properties":{"Anchored":true,"CanCollide":true,"CanTouch":true,
                "CFrame":{"$cframe":{"position":[i as f64 * 4.,0.,0.],"rotation":[1.,0.,0.,0.,1.,0.,0.,0.,1.]}}}}));
            nodes.push(json!({"id":format!("2:{i}"),"class_name":"TouchTransmitter","parent":format!("1:{i}"),"properties":{}}));
        }
        let store = WorldStore::from_snapshot(&json!({"version":1,"nodes":nodes})).unwrap();
        let view = store.view();
        let parents = HashMap::from([
            ("Part".into(), "BasePart".into()),
            ("BodyVelocity".into(), "BodyMover".into()),
        ]);
        let scene = Scene::build(&view, &parents);
        let ws_arc = view.read_only_node("workspace").unwrap().shared_id();
        for item in scene.colliders.iter().chain(&scene.listeners) {
            assert!(Arc::ptr_eq(&item.workspace, &ws_arc));
        }
        let part_arc = view.read_only_node("1:5").unwrap().shared_id();
        let force_arc = view.read_only_node("1:6").unwrap().shared_id();
        let (key, forces) = scene.forces.iter().next().unwrap();
        assert!(Arc::ptr_eq(key, &part_arc));
        assert!(Arc::ptr_eq(&forces[0], &force_arc));
        assert_eq!(scene.colliders.capacity(), scene.colliders.len());
        assert_eq!(scene.listeners.capacity(), scene.listeners.len());
        let servo = scene.loads(&view, "1:5", [4., 1.2, 2.]).unwrap().servo.unwrap();
        assert_eq!(servo.target, [0., 2., 0.]);
        assert_eq!(servo.max_force, [4000., 4000., 4000.]);
    }

    #[test]
    fn a_union_listener_touches_with_its_replicated_hulls() {
        // weird strict dad's house hitbox (a union, CanCollide false): its box
        // holds the garage, its hulls leave the garage out, so walking from
        // the garage into the house begins the touch the objective waits for.
        // The server leaves CanTouch out when it is the default (true): the
        // union is a listener from its class's constructor default.
        let nodes = vec![
            json!({"id":"workspace","class_name":"Workspace","received_creation_complete":true,"properties":{}}),
            json!({"id":"1:7","class_name":"UnionOperation","parent":"workspace","received_creation_complete":true,
                "properties":{"Anchored":true,"CanCollide":false,
                "Size":{"$vector3":[69.13855743408203,25.416210174560547,58.92287063598633]},
                "CFrame":{"$cframe":{"position":[-134.9,14.95,43.5],"rotation":[1.,0.,0.,0.,1.,0.,0.,0.,1.]}},
                "PhysicalConfigData":{"$bytes_hex":crate::physical_config::tests::HOUSE_HITBOX}}}),
            json!({"id":"2:7","class_name":"TouchTransmitter","parent":"1:7","properties":{}}),
        ];
        let store = WorldStore::from_snapshot(&json!({"version":1,"nodes":nodes})).unwrap();
        let view = store.view();
        let parents = HashMap::from([
            ("UnionOperation".into(), "PartOperation".into()),
            ("PartOperation".into(), "TriangleMeshPart".into()),
            ("TriangleMeshPart".into(), "BasePart".into()),
        ]);
        let scene = Scene::build(&view, &parents);
        assert_eq!(scene.listeners.len(), 1);
        let hitbox = &scene.listeners[0];
        assert_eq!(hitbox.hulls.as_ref().map(|h| h.hulls.len()), Some(6));
        let torso = |x: f64, z: f64| PosedPrimitive {
            position: [x, 5.25, z],
            rotation: [1., 0., 0., 0., 1., 0., 0., 0., 1.],
            size: [2., 2., 1.],
            shape: 1,
        };
        // In the garage (inside the box, outside the hulls): no touch.
        assert!(!hitbox.overlaps(&torso(-110., 63.)));
        // Even the single convex hull excludes this outside corner.
        // Only an explicit Box request should close that gap.
        for (fidelity,boxed) in [(json!(2),true),(json!({"$enum":{"value":1}}),false),
            (json!(0),false),(json!(3),false)] {
            let mut variant=nodes.clone();
            variant[1]["properties"]["CollisionFidelity"]=fidelity;
            variant[1]["properties"]["CanCollide"]=json!(true);
            let store=WorldStore::from_snapshot(&json!({"version":1,"nodes":variant})).unwrap();
            let scene=Scene::build(&store.view(),&parents);
            assert_eq!(scene.listeners[0].overlaps(&torso(-110.,63.)),boxed);
            assert_eq!(scene.colliders[0].supported,boxed);
            assert_eq!(moving_shape(&store.view(),"1:7"),boxed.then_some(1));
        }
        // Through the garage door into the house: touching.
        assert!(hitbox.overlaps(&torso(-117., 45.)));
        // Sweep a small box in listener space. A point in the garage
        // stays clear, but crossing the house must reach an actual hull.
        let sweep = |x, z, end_z| {
            let begin = torso(x, z);
            let frame = crate::owned_part_poses::PartFrame {
                id: 1, position: begin.position, rotation: begin.rotation,
                linear: [0.,0.,end_z-z], angular: [0.;3],
            };
            crate::rust_host::frame_phases::local_physics::owned_sensor_crosses(
                &frame, [x,5.25,end_z], begin.size, 1., hitbox, 1,([0.;3],None),None)
        };
        assert!(!sweep(-110., 80., 63.));
        assert!(sweep(-117., 80., 5.));
        // Outside the box entirely.
        assert!(!hitbox.overlaps(&torso(-85., 67.)));
        // Without hulls the box decides, as before.
        let boxed = Item {
            group: None,
            id: hitbox.id.clone(),
            workspace: Arc::clone(&hitbox.workspace),
            bounds: hitbox.bounds,
            supported: true,
            anchored: true,
            shape: hitbox.shape,
            hulls: None,
        };
        assert!(boxed.overlaps(&torso(-110., 63.)));
    }

    #[test]
    fn non_part_baseparts_default_cantouch_true_and_respect_explicit_false() {
        let store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
            {"id":"ws","class_name":"Workspace","received_creation_complete":true,"properties":{}},
            {"id":"1:10","class_name":"MeshPart","parent":"ws","received_creation_complete":true,
             "properties":{"Anchored":true,"Size":{"$vector3":[2,2,2]},
                "CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}},
            {"id":"2:10","class_name":"TouchTransmitter","parent":"1:10","properties":{}},
            {"id":"1:11","class_name":"UnionOperation","parent":"ws","received_creation_complete":true,
             "properties":{"Anchored":true,"Size":{"$vector3":[2,2,2]},
                "CFrame":{"$cframe":{"position":[5,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}},
            {"id":"2:11","class_name":"TouchTransmitter","parent":"1:11","properties":{}},
            {"id":"1:12","class_name":"WedgePart","parent":"ws","received_creation_complete":true,
             "properties":{"Anchored":true,"CanTouch":false,"Size":{"$vector3":[2,2,2]},
                "CFrame":{"$cframe":{"position":[10,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}},
            {"id":"2:12","class_name":"TouchTransmitter","parent":"1:12","properties":{}},
            {"id":"1:13","class_name":"MeshPart","parent":"ws",
             "properties":{"Anchored":true,"Size":{"$vector3":[2,2,2]},
                "CFrame":{"$cframe":{"position":[15,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}},
            {"id":"2:13","class_name":"TouchTransmitter","parent":"1:13","properties":{}}
        ]}))
        .unwrap();
        let view = store.view();
        let parents = HashMap::from([
            ("MeshPart".into(), "BasePart".into()),
            ("UnionOperation".into(), "BasePart".into()),
            ("WedgePart".into(), "BasePart".into()),
        ]);
        assert_eq!(field(&view, "1:10", "CanTouch"), Some(json!(true)));
        assert_eq!(field(&view, "1:11", "CanTouch"), Some(json!(true)));
        assert_eq!(field(&view, "1:12", "CanTouch"), Some(json!(false)));
        assert_eq!(field(&view, "1:13", "CanTouch"), None);

        let mut index = ListenerIndex::default();
        let ids: Vec<_> = index
            .listeners(&view, &parents, 1.0)
            .iter()
            .map(|i| i.id.as_str())
            .collect();
        assert_eq!(ids, ["1:10", "1:11"]);

        let scene = Scene::build(&view, &parents);
        let mut scene_ids: Vec<_> = scene.listeners.iter().map(|i| i.id.as_str()).collect();
        scene_ids.sort();
        assert_eq!(scene_ids, ["1:10", "1:11"]);
    }

    #[test]
    fn listener_index_tracks_late_parented_transmitters_and_model_reparenting() {
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
            {"id":"game","class_name":"DataModel","properties":{}},
            {"id":"ws","class_name":"Workspace","parent":"game","received_creation_complete":true,"properties":{}},
            {"id":"rs","class_name":"ReplicatedStorage","parent":"game","properties":{}},
            {"id":"1:5","class_name":"Model","parent":"rs","properties":{}},
            {"id":"1:6","class_name":"Part","parent":"1:5","received_creation_complete":true,
             "properties":{"Anchored":true,"Size":{"$vector3":[2,2,2]},
                "CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}},
            {"id":"1:7","class_name":"Part","parent":"ws","received_creation_complete":true,
             "properties":{"Anchored":true,"Size":{"$vector3":[2,2,2]},
                "CFrame":{"$cframe":{"position":[4,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}}
        ]}))
        .unwrap();
        let parents = HashMap::from([("Part".into(), "BasePart".into())]);
        let mut index = ListenerIndex::default();
        // Initial scan at t=1.0: no TouchTransmitters yet.
        assert!(index.listeners(&store.view(), &parents, 1.0).is_empty());

        // 1. TouchTransmitter created with Parent = null, then later reparented to 1:7.
        let r1 = vec![json!({"kind":"create","sequence":2,"node":{
            "id":"2:1","class_name":"TouchTransmitter","properties":{}}})];
        store
            .apply_delta(&json!({"version":1,"delta":true,"sequence":2,"actions":r1}))
            .unwrap();
        index.observe(&r1);
        assert!(index.listeners(&store.view(), &parents, 1.05).is_empty());

        let r2 = vec![json!({"kind":"set","sequence":3,"id":"2:1","fields":{"Parent":{"$ref":"1:7"}}})];
        store
            .apply_delta(&json!({"version":1,"delta":true,"sequence":3,"actions":r2}))
            .unwrap();
        index.observe(&r2);
        let ids: Vec<_> = index
            .listeners(&store.view(), &parents, 1.10)
            .iter()
            .map(|i| i.id.clone())
            .collect();
        assert_eq!(ids, ["1:7"]);

        // 2. TouchTransmitter inside Model in ReplicatedStorage -> Model reparented into Workspace.
        let r3 = vec![json!({"kind":"create","sequence":4,"node":{
            "id":"2:2","class_name":"TouchTransmitter","parent":"1:6","properties":{}}})];
        store
            .apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":r3}))
            .unwrap();
        index.observe(&r3);
        let ids: Vec<_> = index
            .listeners(&store.view(), &parents, 1.15)
            .iter()
            .map(|i| i.id.clone())
            .collect();
        assert_eq!(ids, ["1:7"]);

        let r4 = vec![json!({"kind":"set","sequence":5,"id":"1:5","fields":{"Parent":{"$ref":"ws"}}})];
        store
            .apply_delta(&json!({"version":1,"delta":true,"sequence":5,"actions":r4}))
            .unwrap();
        index.observe(&r4);
        let ids: Vec<_> = index
            .listeners(&store.view(), &parents, 1.20)
            .iter()
            .map(|i| i.id.clone())
            .collect();
        assert_eq!(ids, ["1:6", "1:7"]);

        // 3. Model reparented back out of Workspace -> disappears immediately before 1s refresh.
        let r5 = vec![json!({"kind":"set","sequence":6,"id":"1:5","fields":{"Parent":{"$ref":"rs"}}})];
        store
            .apply_delta(&json!({"version":1,"delta":true,"sequence":6,"actions":r5}))
            .unwrap();
        index.observe(&r5);
        let ids: Vec<_> = index
            .listeners(&store.view(), &parents, 1.25)
            .iter()
            .map(|i| i.id.clone())
            .collect();
        assert_eq!(ids, ["1:7"]);
    }
}
