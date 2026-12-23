//! Physics-only reads of received values and pinned constructor defaults.
//! Defaults require a fully decoded creation record (ordinary or streamed),
//! or an identified global service. They never establish network ownership.

use rove_client_core::world::{ReadOnlyNode, WorldView};
use serde_json::Value;
use std::sync::OnceLock;

// Deltas can switch spellings without deleting the previous entry.
// Only decode revision metadata when both spellings are present.
pub(crate) fn latest_key<'a>(node: &ReadOnlyNode, public: &'a str, wire: &'a str) -> &'a str {
    node.latest_key(public, wire)
}

// Preserve internal endpoint precedence on ties. Select the key before
// decoding the reference: an explicit null disconnects the old endpoint.
pub(crate) fn joint_keys(node: &ReadOnlyNode) -> [&'static str; 2] {
    if node.class_name() == "WeldConstraint" {
        [latest_key(node, "Part0Internal", "Part0"), latest_key(node, "Part1Internal", "Part1")]
    } else {
        ["Part0", "Part1"]
    }
}

fn constructors() -> &'static Value {
    static VALUES: OnceLock<Value> = OnceLock::new();
    VALUES.get_or_init(|| {
        serde_json::from_str(include_str!("../../runtime/physics-constructors-745.json"))
            .expect("pinned constructor catalog")
    })
}

pub fn constructor_known(view: &WorldView, id: &str) -> bool {
    let Some(node) = view.read_only_node(id) else {
        return false;
    };
    if node.record_field("received_creation_complete") == Some(Value::Bool(true)) {
        return true;
    }
    // Workspace is a global singleton service; snapshot and streamed worlds may
    // omit transport-only top_container_flags.
    node.class_name() == "Workspace"
}

fn is_basepart_class(class: &str) -> bool {
    matches!(
        class,
        "CornerWedgePart"
            | "FlagStand"
            | "IntersectOperation"
            | "MeshPart"
            | "NegateOperation"
            | "Part"
            | "PartOperation"
            | "Seat"
            | "SkateboardPlatform"
            | "SpawnLocation"
            | "TrussPart"
            | "UnionOperation"
            | "VehicleSeat"
            | "WedgePart"
    )
}

pub fn property(view: &WorldView, id: &str, name: &str) -> Option<Value> {
    if let Some(value) = view.get_property(id, name) {
        return Some(value);
    }
    if !matches!(
        name,
        "Anchored"
            | "CanCollide"
            | "CanTouch"
            | "Gravity"
            | "WalkSpeed"
            | "HipHeight"
            | "RigType"
            | "Shape"
            | "Size"
    ) || !constructor_known(view, id)
    {
        return None;
    }
    let class = view.class_name(id)?;
    match (class, name) {
        ("Workspace", "Gravity") => return Some(Value::from(196.2)),
        ("Humanoid", "RigType") => return Some(Value::from(0)),
        ("Part", "Shape") => return Some(Value::from(1)),
        (_, "CanTouch") if is_basepart_class(class) => return Some(Value::Bool(true)),
        _ => {}
    }
    constructors()
        .get("classes")?
        .get(class)?
        .get("properties")?
        .get(name)?
        .get("value")
        .cloned()
}

pub fn vector(value: Option<Value>) -> Option<[f64; 3]> {
    let value = value?;
    let values = value.get("$vector3").unwrap_or(&value).as_array()?;
    if values.len() != 3 {
        return None;
    }
    let mut result = [0.; 3];
    for (output, value) in result.iter_mut().zip(values) {
        *output = value.as_f64().filter(|n| n.is_finite())?;
    }
    Some(result)
}

pub fn frame(view: &WorldView, id: &str) -> Option<Value> {
    node_frame(&view.read_only_node(id)?)
}

// Match the projected script pose: creation is the implicit revision and
// only a strictly newer physics receipt supersedes an explicit CFrame.
pub(crate) fn node_frame(node: &rove_client_core::world::ReadOnlyNode) -> Option<Value> {
    node_frame_source(node, true).map(|(frame, _)| frame)
}

// The flag identifies a reliable position, independent of which update
// supplied the axes. Rewind can request the last non-physics pose alone.
pub(crate) fn node_frame_source(node: &ReadOnlyNode, include_pv: bool) -> Option<(Value, bool)> {
    let created = node.created_sequence().unwrap_or(0);
    let revision = |key| node.metadata_u64("property_revisions", key).unwrap_or(created);
    let keys = if revision("ReplicationPV") > revision("CFrame") {
        ["ReplicationPV", "CFrame"]
    } else {
        ["CFrame", "ReplicationPV"]
    };
    let base = keys.into_iter().find_map(|key| {
        if !include_pv && key == "ReplicationPV" { return None; }
        let mut value = node.property(key)?;
        if let Value::Object(map) = &mut value {
            if let Some(frame) = map.remove("$cframe") { value = frame; }
        }
        let position = value.get("position")?;
        let xyz = position.get("$vector3").unwrap_or(position).as_array()?;
        (xyz.len() == 3 && xyz.iter().all(|v| v.as_f64().is_some_and(f64::is_finite)))
            .then_some((key, value))
    });
    // A split observation replaces only its own component. Prefer the
    // complete frame on ties; a missing frame has no implicit rotation.
    let newer = |key| node.has_property(key)
        && base.as_ref().is_none_or(|(source, _)| revision(key) > revision(source));
    let moved = newer("Position");
    let reliable = moved || matches!(base, Some(("CFrame", _)));
    let angles = node.latest_key("Orientation", "Rotation");
    let turned = newer(angles);
    let mut frame = match base {
        Some((_, value)) => value,
        None if moved => Value::Object(Default::default()),
        None => return None,
    };
    if moved {
        frame["position"] = serde_json::json!(vector(node.property("Position"))?);
    }
    if turned {
        let [x,y,z] = vector(node.property(angles))?.map(f64::to_radians);
        let rotation = crate::movement_math::euler_rotation(x,y,z,angles == "Orientation");
        if !rotation.iter().all(|n| n.is_finite()) { return None; }
        let fields = frame.as_object_mut()?;
        fields.remove("rotation_id");
        fields.remove("packed_rotation");
        frame["rotation"] = serde_json::json!(crate::movement_math::orthonormal_rotation(rotation));
    }
    Some((frame, reliable))
}

pub fn name_is(view: &WorldView, id: &str, expected: &str) -> bool {
    if let Some(name) = view.name(id) {
        return name == expected;
    }
    match view.get_property(id, "Name") {
        Some(Value::String(name)) => name == expected,
        Some(Value::Object(value)) if value.len() == 1 => value
            .get("$bytes_hex")
            .and_then(Value::as_str)
            .and_then(|hex| rove_client_core::runtime_snapshot::decode_name_hex(hex).ok())
            .is_some_and(|name| name == expected),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rove_client_core::world::WorldStore;
    use serde_json::json;

    #[test]
    fn split_frames_respect_missing_axes_and_revision_ties() {
        let world = WorldStore::from_snapshot(&json!({"version":1,"sequence":8,"nodes":[
            {"id":"center","class_name":"Part","properties":{"Position":[1,2,3]}},
            {"id":"angles","class_name":"Part","properties":{
                "Position":{"$vector3":[2,3,4]},"Orientation":[90,90,0],"Rotation":[90,90,0]}},
            {"id":"full","class_name":"Part","properties":{
                "Position":[9,9,9],"Rotation":[90,0,0],
                "CFrame":{"$cframe":{"position":[1,2,3],"rotation_id":2}}}},
            {"id":"missing","class_name":"Part","properties":{"Orientation":[0,0,0]}}
        ]})).unwrap();
        let view = world.view();
        assert_eq!(frame(&view, "center"), Some(json!({"position":[1.,2.,3.]})));
        let angles = frame(&view, "angles").unwrap();
        assert_eq!(angles["position"], json!([2.,3.,4.]));
        assert_eq!(crate::live_physics::parse_frame_rotation(&angles),
            Some([0.,1.,0., 0.,0.,-1., -1.,0.,0.]));
        assert_eq!(frame(&view, "full"), Some(json!({"position":[1,2,3],"rotation_id":2})));
        assert_eq!(frame(&view, "missing"), None);
    }

    #[test]
    fn physics_defaults_equal_the_pinned_constructor_values() {
        let source: Value =
            serde_json::from_str(include_str!("../../runtime/class-constructors-745.json"))
                .unwrap();
        for (class, entry) in constructors()["classes"].as_object().unwrap() {
            for (name, property) in entry["properties"].as_object().unwrap() {
                assert_eq!(
                    property["value"],
                    source["classes"][class]["properties"][name]["value"]
                );
            }
        }
    }

    #[test]
    fn incomplete_creation_stays_unknown_and_received_false_is_preserved() {
        let source = json!({"version":1,"nodes":[
            {"id":"1:1","class_name":"Part","properties":{}},
            {"id":"1:2","class_name":"Part","received_creation_complete":true,"properties":{}},
            {"id":"1:3","class_name":"Part","received_creation_complete":true,
                "properties":{"Anchored":true,"CanCollide":false}}
        ]});
        let world = WorldStore::from_snapshot(&source).unwrap();
        let view = world.view();
        assert_eq!(property(&view, "1:1", "Anchored"), None);
        assert_eq!(property(&view, "1:2", "Anchored"), Some(json!(false)));
        assert_eq!(property(&view, "1:2", "CanCollide"), Some(json!(true)));
        assert_eq!(property(&view, "1:3", "Anchored"), Some(json!(true)));
        assert_eq!(property(&view, "1:3", "CanCollide"), Some(json!(false)));
        assert_eq!(property(&view, "1:2", "NetworkOwnerV3"), None);
    }

    #[test]
    fn workspace_gravity_and_part_humanoid_defaults_resolve_without_container_flags() {
        let source = json!({"version":1,"nodes":[
            {"id":"ws","class_name":"Workspace","properties":{}},
            {"id":"ws_custom","class_name":"Workspace","properties":{"Gravity":50.0}},
            {"id":"spawn","class_name":"SpawnLocation","received_creation_complete":true,"properties":{}},
            {"id":"wedge","class_name":"WedgePart","received_creation_complete":true,"properties":{}},
            {"id":"cwedge","class_name":"CornerWedgePart","received_creation_complete":true,"properties":{}},
            {"id":"truss","class_name":"TrussPart","received_creation_complete":true,"properties":{}},
            {"id":"mesh","class_name":"MeshPart","received_creation_complete":true,"properties":{}},
            {"id":"part","class_name":"Part","received_creation_complete":true,"properties":{}},
            {"id":"hum","class_name":"Humanoid","received_creation_complete":true,"properties":{}},
            {"id":"hum_incomplete","class_name":"Humanoid","properties":{}}
        ]});
        let world = WorldStore::from_snapshot(&source).unwrap();
        let view = world.view();
        assert!(constructor_known(&view, "ws"));
        assert_eq!(property(&view, "ws", "Gravity"), Some(json!(196.2)));
        assert_eq!(property(&view, "ws_custom", "Gravity"), Some(json!(50.0)));
        assert_eq!(property(&view, "ws", "StreamingEnabled"), None);
        for id in ["spawn", "wedge", "cwedge", "truss", "mesh", "part"] {
            assert_eq!(property(&view, id, "Anchored"), Some(json!(false)), "{id}");
            assert_eq!(property(&view, id, "CanCollide"), Some(json!(true)), "{id}");
            assert_eq!(property(&view, id, "CanTouch"), Some(json!(true)), "{id}");
            assert!(vector(property(&view, id, "Size")).is_some(), "{id}");
        }
        assert_eq!(property(&view, "part", "Shape"), Some(json!(1)));
        assert_eq!(property(&view, "hum", "WalkSpeed"), Some(json!(16)));
        assert_eq!(property(&view, "hum", "HipHeight"), Some(json!(0)));
        assert_eq!(property(&view, "hum", "RigType"), Some(json!(0)));
        assert_eq!(property(&view, "hum_incomplete", "WalkSpeed"), None);
    }
}
