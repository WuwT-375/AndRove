#![cfg(feature = "rust-host")]
//! Actual VM writes cross the shared-world bridge without claiming a receipt.
use headless_luau::{
    engine_world_projection::ProjectionContext,
    engine_world_view::SharedWorldView,
    live_runtime::compact_snapshot,
    runtime_owner::{successful, Runtime},
};
use rove_client_core::{schema::Schema, world::WorldStore};
use serde_json::json;
use std::collections::HashMap;

fn runtime() -> (Runtime, WorldStore) {
    let mut store=WorldStore::from_snapshot(&json!({"version":1,"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","properties":{}},
        {"id":"workspace","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}}
    ]})).unwrap();
    store.apply_delta(&json!({"version":1,"delta":true,"sequence":10,"actions":[
        {"kind":"create","sequence":10,"node":{"id":"1:7","class_name":"Part","name":"Loose","parent":"workspace",
            "received_creation_complete":true,"properties":{"NetworkOwnerV3":9,"Anchored":false,
                "CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}}}
    ]})).unwrap();
    let schema = Schema {
        version: 3,
        flags: 0,
        enums: vec![],
        classes: vec![],
        properties: vec![],
        events: vec![],
        strings: vec![],
        names: vec![],
        lr_types: vec![],
        parent_property_id: 0,
        decoded_bytes: 0,
    };
    let view = SharedWorldView::projected(
        store.view(),
        ProjectionContext::new(&schema, HashMap::new()).unwrap(),
    );
    let mut snapshot = store.to_snapshot();
    snapshot["services"] = json!({"Workspace":"workspace"});
    compact_snapshot(&mut snapshot, &view).unwrap();
    (
        Runtime::new_with_shared_world(snapshot, 32, &view).unwrap(),
        store,
    )
}

#[test]
fn owned_part_cframe_and_position_writes_preserve_receipt_evidence() {
    let (mut vm, store) = runtime();
    let result=vm.execute_control("workspace.Loose.CFrame=CFrame.new(20,420,67); workspace.Loose.Position=Vector3.new(67,350,67); assert(workspace.Loose.Position==Vector3.new(67,350,67)); return true".into(),2000).unwrap();
    successful(&result).unwrap();
    let intents = vm.take_movement_intents();
    // A later pose of the same part supersedes the queued one (the sender
    // keeps only the latest per part anyway), so a script moving many parts
    // every frame can't fill the queue.
    assert_eq!(intents.len(), 1, "{result}");
    for intent in &intents {
        assert_eq!(intent["kind"], "OwnedPartCFrame");
        assert_eq!(intent["received_owner"], 9);
        assert_eq!(intent["created_sequence"], 10);
        assert_eq!(intent["received_sequence"], 10);
    }
    assert_eq!(
        intents[0]["cframe"]["$cframe"]["position"],
        json!([67., 350., 67.])
    );
    assert_eq!(
        store.get_property("1:7", "CFrame").unwrap()["$cframe"]["position"],
        json!([0, 0, 0])
    );
}

#[test]
fn owned_part_written_again_with_the_same_cframe_still_queues_its_pose() {
    // A script holding an owned part in place writes the same CFrame every
    // frame. On a real client each write wakes the part, so it keeps being
    // sent (Sober, observer place, 8 Dec 2026); the sender needs the write.
    let (mut vm, _) = runtime();
    let mut write = || {
        successful(&vm.execute_control("workspace.Loose.CFrame=CFrame.new(20,420,67)".into(), 2000).unwrap()).unwrap();
        vm.take_movement_intents().len()
    };
    assert_eq!((write(), write(), write()), (1, 1, 1));
}

#[test]
fn owned_part_later_local_edits_invalidate_pending_network_poses() {
    for later in ["workspace.Loose.Anchored=true", "workspace.Loose.Parent=nil", "workspace.Loose:Destroy()",
        "local p=Instance.new('Part');p.Parent=workspace;local w=Instance.new('WeldConstraint');w.Part0=workspace.Loose;w.Part1=p;w.Parent=workspace"] {
        let (mut vm,_)=runtime();
        let result=vm.execute_control(format!("workspace.Loose.CFrame=CFrame.new(20,420,67); {later}; return true"),2000).unwrap();
        successful(&result).unwrap();
        assert!(vm.take_movement_intents().is_empty(),"{later}: {result}");
    }
}

#[test]
fn owned_part_locally_created_bodies_never_acquire_received_authority() {
    let (mut vm, _) = runtime();
    let result=vm.execute_control("local p=Instance.new('Part');p.Parent=workspace;p.CFrame=CFrame.new(1,2,3);return p.Position".into(),2000).unwrap();
    successful(&result).unwrap();
    assert!(vm.take_movement_intents().is_empty());
}

#[test]
fn owned_part_later_job_stops_an_already_published_body() {
    for later in [
        "workspace.Loose.Anchored=true",
        "workspace.Loose.Parent=nil",
        "workspace.Loose:Destroy()",
        "workspace.Loose.Size=Vector3.new(10,10,10)",
    ] {
        let (mut vm, _) = runtime();
        successful(
            &vm.execute_control("workspace.Loose.CFrame=CFrame.new(1,2,3)".into(), 2000)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(vm.take_movement_intents().len(), 1);
        successful(&vm.execute_control(later.into(), 2000).unwrap()).unwrap();
        let intents = vm.take_movement_intents();
        assert_eq!(intents.len(), 1, "{later}: {intents:?}");
        assert_eq!(intents[0]["kind"], "OwnedPartStop");
        assert_eq!(intents[0]["instance_id"], "1:7");
    }
}

#[test]
fn a_part_another_machine_owns_moves_locally_without_a_pose_row() {
    // MM2's client turns every coin's welded, unanchored, server-owned visual
    // parts each frame. A real client sends no pose for a part it doesn't
    // simulate; queuing a row for each (the sender refused them later) cost
    // most of a frame with 200 coins.
    let mut store=WorldStore::from_snapshot(&json!({"version":1,"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","properties":{}},
        {"id":"workspace","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
        {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{}}
    ]})).unwrap();
    let part = |seq: u64, id: &str, name: &str, parent: &str, owner: u64| json!({"kind":"create","sequence":seq,"node":{"id":id,"class_name":"Part","name":name,"parent":parent,
        "received_creation_complete":true,"properties":{"NetworkOwnerV3":owner,"Anchored":false,
            "CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}}});
    store.apply_delta(&json!({"version":1,"delta":true,"sequence":10,"actions":[
        {"kind":"create","sequence":6,"node":{"id":"1:2","class_name":"Player","name":"Me","parent":"players",
            "received_creation_complete":true,"properties":{"Character":{"$ref":"1:3"}}}},
        {"kind":"create","sequence":7,"node":{"id":"1:3","class_name":"Model","name":"Me","parent":"workspace",
            "received_creation_complete":true,"properties":{}}},
        part(8,"1:4","HumanoidRootPart","1:3",9),
        part(9,"1:7","Mine","workspace",9),
        part(10,"1:8","Theirs","workspace",12)
    ]})).unwrap();
    let schema = Schema {
        version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![], events: vec![],
        strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0,
    };
    let view = SharedWorldView::projected(store.view(), ProjectionContext::new(&schema, HashMap::new()).unwrap());
    let mut snapshot = store.to_snapshot();
    snapshot["services"] = json!({"Workspace":"workspace","Players":"players"});
    snapshot["local_player"] = json!("1:2");
    compact_snapshot(&mut snapshot, &view).unwrap();
    let mut vm = Runtime::new_with_shared_world(snapshot, 32, &view).unwrap();
    let result=vm.execute_control("for i=1,300 do workspace.Theirs.CFrame=CFrame.new(i,5,0) end; assert(workspace.Theirs.Position==Vector3.new(300,5,0)); workspace.Mine.CFrame=CFrame.new(1,2,3); return true".into(),2000).unwrap();
    successful(&result).unwrap();
    let intents = vm.take_movement_intents();
    assert_eq!(intents.len(), 1, "{intents:?}");
    assert_eq!(intents[0]["kind"], "OwnedPartCFrame");
    assert_eq!(intents[0]["instance_id"], "1:7");
}
