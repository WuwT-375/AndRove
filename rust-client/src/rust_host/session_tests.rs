use super::*;

#[test]
fn packed_lag_limit_counts_only_delayed_data() {
    let mut delta = json!({"sequence":3,"actions":[{"fields":{"name":"🚀\n","fraction":0.1234567890123456}}]});
    let bytes = serde_json::to_vec(&delta).unwrap();
    delta["input_events"] = json!(["a".repeat(2048)]);
    delta["engine_poses"] = json!([0,1,2]);
    delta["viewport"] = json!({"size":[1280,720]});
    delta["display"] = json!({"size":[1920,1080]});
    let packed = pack_replication(&delta,bytes.len()).unwrap();
    assert_eq!(packed.as_ref(),bytes.as_slice());
    assert!(pack_replication(&delta,bytes.len()-1).is_err());
}

#[test]
fn offline_lag_never_replays_old_screen_sizes_or_delays_local_input() {
    let mut session = Session::new();
    command(&mut session, json!({"op":"init","memory_mb":32,"snapshot":{
        "version":1,"sequence":1,"offline_sandbox":true,"initial_replication_complete":true,
        "input_capabilities":{"TouchEnabled":false},"display":{"size":[640,480]},
        "services":{"Workspace":"ws"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"part","class_name":"Part","name":"Before","parent":"ws"}
        ]
    }}));
    let start = command(&mut session,json!({"op":"execute","source":"settings().Network.IncomingReplicationLag=60"}));
    assert_eq!(start["ok"],true,"{start}");
    let mixed = json!({"op":"update","delta":{"version":1,"delta":true,"sequence":2,
        "viewport":{"size":[800,600]},"input_capabilities":{"TouchEnabled":true},
        "actions":[{"kind":"set","id":"part","sequence":2,"fields":{"Name":"After"}}]}});
    let reply = command(&mut session,mixed.clone());
    assert_eq!(reply["ok"],true,"{reply}");
    let render = json!({"op":"render","parts":false});
    assert_eq!(command(&mut session,render.clone())["frame"]["viewport"],json!([800,600]));
    let status = command(&mut session,json!({"op":"execute","source":r#"
        return workspace:FindFirstChild("Before")~=nil,game:GetService("UserInputService").TouchEnabled
    "#}));
    assert_eq!(status["values"],json!([true,true]),"{status}");
    let mut invalid = mixed;
    invalid["delta"]["viewport"]["size"]=json!([-1,0]);
    assert_eq!(command(&mut session,invalid)["ok"],false);
    assert_eq!(session.vm.as_ref().unwrap().lagged.len(),1);
    command(&mut session,json!({"op":"update","delta":{"version":1,"delta":true,
        "actions":[],"display":{"size":[1024,768]}}}));
    command(&mut session,json!({"op":"execute","source":"settings().Network.IncomingReplicationLag=0"}));
    command(&mut session,json!({"op":"poll"}));
    assert_eq!(command(&mut session,render)["frame"]["viewport"],json!([1024,768]));
    assert_eq!(session.vm.as_ref().unwrap().world.borrow().sequence,2);
}

#[test]
fn offline_replication_lag_holds_order_and_releases_events_on_poll() {
    let mut session = Session::new();
    command(&mut session, json!({"op":"init","memory_mb":32,"snapshot":{
        "version":1,"sequence":1,"offline_sandbox":true,"initial_replication_complete":true,
        "services":{"Workspace":"ws"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"n","class_name":"IntValue","name":"Counter","parent":"ws","properties":{"Value":0}}
        ]
    }}));
    let init = command(&mut session, json!({"op":"execute","source":r#"
        settings().Network.IncomingReplicationLag=60
        seen={}
        workspace.Counter.Changed:Connect(function(v) table.insert(seen,v) end)
        return workspace.Counter.Value
    "#}));
    assert_eq!(init["values"],json!([0.0]),"{init}");
    let update = |seq| json!({"op":"update","delta":{"version":1,"delta":true,"sequence":seq,
        "actions":[{"kind":"set","id":"n","sequence":seq,"fields":{"Value":seq}}]}});
    command(&mut session, update(2));
    command(&mut session, update(3));
    let read = json!({"op":"execute","source":"return workspace.Counter.Value,table.concat(seen,',')"});
    assert_eq!(command(&mut session,read.clone())["values"],json!([0.0,""]));
    let first = session.vm.as_mut().unwrap().lagged.front_mut().unwrap();
    first.0 -= Duration::from_secs(61);
    command(&mut session,json!({"op":"poll"}));
    assert_eq!(command(&mut session,read.clone())["values"],json!([2.0,"2"]));
    command(&mut session,json!({"op":"execute","source":"settings().Network.IncomingReplicationLag=0"}));
    command(&mut session,json!({"op":"poll"}));
    assert_eq!(command(&mut session,read.clone())["values"],json!([3.0,"2,3"]));
    command(&mut session, update(4));
    assert_eq!(command(&mut session,read)["values"],json!([4.0,"2,3,4"]));
    command(&mut session,json!({"op":"execute","source":"settings().Network.IncomingReplicationLag=60"}));
    let mut malformed = update(5);
    malformed["delta"]["actions"][0]["kind"] = json!("invalid_kind");
    command(&mut session,malformed);
    command(&mut session,update(6));
    let vm = session.vm.as_ref().unwrap();
    assert_eq!(vm.lagged_bytes,vm.lagged.iter().map(|(_,b)| b.len()).sum::<usize>());
    command(&mut session,json!({"op":"execute","source":"settings().Network.IncomingReplicationLag=0"}));
    let vm = session.vm.as_mut().unwrap();
    assert!(vm.request(&json!({"op":"poll"}),None,true,None).is_err());
    assert_eq!(vm.lagged.len(),1);
    vm.request(&json!({"op":"poll"}),None,true,None).unwrap();
    assert_eq!(vm.lagged_bytes,0);
    assert_eq!(vm.world.borrow().sequence,6);
}

#[test]
fn body_mover_legacy_snapshots_and_received_changes_share_force() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let schema = Schema {
        version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
        events: vec![], strings: vec![], names: vec![], lr_types: vec![],
        parent_property_id: 0, decoded_bytes: 0,
    };
    let context = ProjectionContext::new(&schema, Default::default()).unwrap();
    for shared in [false, true] {
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"p","class_name":"Part","name":"P","parent":"ws"},
            {"id":"f","class_name":"BodyForce","name":"F","parent":"p","received_creation_complete":true,
             "properties":{"force":{"$vector3":[12,0,0]}}}
        ]})).unwrap();
        let view = SharedWorldView::projected(store.view(), context.clone());
        let mut session = Session::new();
        let mut snapshot = store.to_snapshot();
        snapshot["services"] = json!({"Workspace":"ws"});
        session.request_value_with_world(&json!({"op":"init","memory_mb":32,"snapshot":snapshot}), shared.then_some(&view)).unwrap();
        let initial = command(&mut session, json!({"op":"execute","source":r#"
            f=workspace.P.F
            local start=f.Force.X
            f.force=Vector3.new(24,0,0)
            changes=0
            f:GetPropertyChangedSignal("force"):Connect(function() changes+=1 end)
            return start,f.Force.X
        "#}));
        assert_eq!(initial["values"], json!([12.0,24.0]), "shared={shared}: {initial}");
        let delta = json!({"version":1,"delta":true,"sequence":5,"actions":[
            {"kind":"set","sequence":2,"id":"f","fields":{"force":{"$vector3":[36,0,0]}}},
            {"kind":"set","sequence":3,"id":"f","fields":{"force":{"$vector3":[36,0,0]}}},
            {"kind":"set","sequence":4,"id":"f","fields":{"Force":{"$vector3":[48,0,0]}}},
            {"kind":"set","sequence":5,"id":"f","fields":{"force":{"$vector3":[60,0,0]}}}
        ]});
        store.apply_delta(&delta).unwrap();
        let next = SharedWorldView::projected(store.view(), context.clone());
        let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":50,"delta":delta}), shared.then_some(&next)).unwrap();
        assert_eq!(update["ok"], true, "{update}");
        let result = command(&mut session, json!({"op":"execute","source":"return f.force.X,f.Force.X,changes,f:Clone().Force.X"}));
        assert_eq!(result["values"], json!([60.0,60.0,3.0,60.0]), "shared={shared}: {result}");
    }
}

#[test]
fn queued_body_mover_aliases_drive_the_same_force_as_luau() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let schema = Schema { version:3, flags:0, enums:vec![], classes:vec![], properties:vec![], events:vec![],
        strings:vec![], names:vec![], lr_types:vec![], parent_property_id:0, decoded_bytes:0 };
    let context = ProjectionContext::new(&schema, Default::default()).unwrap();
    for shared in [false,true] {
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{"Gravity":0}}
        ]})).unwrap();
        let mut session = Session::new();
        let mut snapshot = store.to_snapshot();
        snapshot["services"] = json!({"Workspace":"ws"});
        let view = SharedWorldView::projected(store.view(),context.clone());
        session.request_value_with_world(&json!({"op":"init","memory_mb":32,"snapshot":snapshot}),shared.then_some(&view)).unwrap();
        session.with_host_world(|_,ctx| {
            ctx.borrow_mut().tolerate_unknown_sets = true;
            Ok(())
        }).unwrap().unwrap();
        let create = json!({"kind":"create","sequence":4,"node":{"id":"f","name":"F","parent":"ws",
            "class_name":"BodyForce","properties":{},"received_creation_complete":true}});
        let queued = json!({"version":1,"delta":true,"sequence":4,"actions":[
            {"kind":"set","sequence":2,"id":"f","fields":{"Force":{"$vector3":[0,0,0]}}},
            {"kind":"set","sequence":3,"id":"f","fields":{"force":{"$vector3":[480,0,0]}}},create]});
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":[create]})).unwrap();
        let next = SharedWorldView::projected(store.view(),context.clone());
        let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":100,"delta":queued}),shared.then_some(&next)).unwrap();
        assert_eq!(update["ok"],true,"{}",update["error"]);
        let vm = session.vm.as_ref().unwrap();
        vm.lua.load(r#"
            f=workspace.F
            body=Instance.new("Part",workspace)
            body.Size=Vector3.new(2,2,2)
            body.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
            body.CanCollide=false
            f.Parent=body
            function step(force)
                assert(f.Force.X == force and f.force.X == force, tostring(f.Force))
                assert(f:Clone().Force == f.Force)
                -- Session updates can advance physics. Isolate one fixed step.
                body.AssemblyLinearVelocity = Vector3.zero
                workspace:StepPhysics(1/60)
                assert(math.abs(body.AssemblyLinearVelocity.X-force/480)<.001,tostring(body.AssemblyLinearVelocity))
            end
            step(480)
        "#).exec().unwrap();
        let delta = json!({"version":1,"delta":true,"sequence":5,"actions":[
            {"kind":"set","id":"f","sequence":5,"fields":{"Force":{"$vector3":[-480,0,0]}}}]});
        store.apply_delta(&delta).unwrap();
        let next = SharedWorldView::projected(store.view(),context.clone());
        let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":100,"delta":delta}),shared.then_some(&next)).unwrap();
        assert_eq!(update["ok"],true,"{}",update["error"]);
        session.vm.as_ref().unwrap().lua.load("step(-480)").exec().unwrap();
        // Mix old and new spellings on both sides of creation. Check the
        // remaining movers without attaching them to the simulated body.
        let mut actions = Vec::new();
        let mut creates = Vec::new();
        let mut checks = String::new();
        for (i, &(class,keys)) in super::super::world_aliases::MOVER_FIELDS.iter().enumerate() {
            let id = format!("mover{i}");
            let value = |x| if keys[0] == "CFrame" {
                json!({"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}})
            } else { json!({"$vector3":[x,0,0]}) };
            let seq = 6 + 3*i;
            actions.push(json!({"kind":"set","sequence":seq,"id":id,"fields":{(keys[0]):value(1)}}));
            actions.push(json!({"kind":"set","sequence":seq+1,"id":id,"fields":{(keys[1]):value(2)}}));
            let props = if i%2 == 0 { json!({(keys[0]):value(3)}) } else { json!({}) };
            let create = json!({"kind":"create","sequence":seq+2,"node":{"id":id,"name":id,
                "class_name":class,"parent":"ws","properties":props,"received_creation_complete":true}});
            actions.push(create.clone());
            creates.push(create);
            let expected = if i%2 == 0 {3} else {2};
            checks.push_str(&format!("do local m=workspace.{id}; assert(m.{}.X=={expected} and m.{}==m.{} and m:Clone().{}==m.{},'{class}.{}') end\n",
                keys[0],keys[1],keys[0],keys[0],keys[0],keys[0]));
        }
        let seq = 5+actions.len();
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":creates})).unwrap();
        let next = SharedWorldView::projected(store.view(),context.clone());
        let delta = json!({"version":1,"delta":true,"sequence":seq,"actions":actions});
        let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":100,"delta":delta}),shared.then_some(&next)).unwrap();
        assert_eq!(update["ok"],true,"{}",update["error"]);
        session.vm.as_ref().unwrap().lua.load(checks).exec().unwrap();
    }
}

#[test]
fn body_mover_legacy_properties_share_the_solver_value() {
    let mut session = Session::new();
    let init = command(&mut session, json!({"op":"init","memory_mb":32,"snapshot":{
        "version":1,"sequence":0,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"}
        ]}}));
    assert_eq!(init["ok"], true, "{init}");
    session.vm.as_ref().unwrap().lua.load(r#"
        for class, pairs in {
            BodyForce={force="Force"},
            BodyThrust={force="Force",location="Location"},
            BodyGyro={cframe="CFrame",maxTorque="MaxTorque"},
            BodyPosition={position="Position",maxForce="MaxForce"},
            BodyVelocity={velocity="Velocity",maxForce="MaxForce"},
            BodyAngularVelocity={angularvelocity="AngularVelocity",maxTorque="MaxTorque"},
        } do
            local mover=Instance.new(class)
            for alias, key in pairs do
                local a=if key=="CFrame" then CFrame.new(1,2,3) else Vector3.new(1,2,3)
                local b=if key=="CFrame" then CFrame.new(4,5,6) else Vector3.new(4,5,6)
                assert(mover:GetPropertyChangedSignal(alias)==mover:GetPropertyChangedSignal(key))
                mover[alias]=a
                assert(mover[key]==a,class.."."..alias.." write")
                mover[key]=b
                assert(mover[alias]==b,class.."."..alias.." read")
            end
        end
    "#).exec().unwrap();
}

#[test]
fn idle_wake_tracks_actor_timers_across_cancellation_and_removal() {
    use super::super::{actors, shared_tables::SharedTableRegistry};
    let mut session = Session::new();
    let init = command(&mut session, json!({"op":"init","memory_mb":32,"snapshot":{
        "version":1,"sequence":0,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"a","class_name":"Actor","name":"First","parent":"ws"},
            {"id":"b","class_name":"Actor","name":"Second","parent":"ws"}
        ]}}));
    assert_eq!(init["ok"], true, "{init}");
    let vm = session.vm.as_ref().unwrap();
    let pool = vm.lua.app_data_ref::<SharedTableRegistry>().unwrap().clone();
    for id in ["a", "b"] {
        actors::ensure_actor(&vm.lua, &vm.world, &pool, id).unwrap();
    }
    let run = |id, source: &str| {
        actors::with_actor(&vm.lua, id, |lua, _, _| lua.load(source).exec()).unwrap().unwrap();
    };
    let start = Instant::now();
    let cutoff = start + Duration::from_secs(3);
    vm.lua.load("task.delay(60, function() end)").exec().unwrap();
    let wake = || session.next_timer_wake(cutoff).unwrap().duration_since(start).as_secs();
    assert_eq!(wake(), 60);
    run("a", "task.delay(1, function() end); timer=task.delay(10, function() end)");
    run("b", "task.delay(25, function() end)");
    assert_eq!(wake(), 10);
    run("a", "task.cancel(timer)");
    assert_eq!(wake(), 25);
    world::destroy_instance(&vm.lua, &vm.world, "b").unwrap();
    assert_eq!(wake(), 60);
}

#[test]
fn idle_timer_tracks_cleanup_independently_of_short_task_waits() {
    let mut session = Session::new();
    let init = command(&mut session, json!({"op":"init","memory_mb":32,"snapshot":{
        "version":1,"sequence":0,"nodes":[{"id":"game","class_name":"DataModel","name":"game"}]
    }}));
    assert_eq!(init["ok"], true, "{init}");
    let start = Instant::now();
    let result = command(&mut session, json!({"op":"execute","source":r#"
        local d = game:GetService("Debris")
        early = Instance.new("Folder", game)
        late = Instance.new("Folder", game)
        d:AddItem(late, 60)
        d:AddItem(early, 20)
        task.delay(5, function() end)
        middle = task.delay(15, function() end)
    "#}));
    assert_eq!(result["ok"], true, "{result}");
    let wake = |s: &Session, minimum| s.next_timer_wake(start + Duration::from_secs(minimum))
        .unwrap().duration_since(start).as_secs();
    assert_eq!(wake(&session, 0), 5);
    assert_eq!(wake(&session, 10), 15);
    assert_eq!(wake(&session, 16), 20);
    assert_eq!(wake(&session, 25), 60);
    assert_eq!(wake(&session, 10), 15);
    let result = command(&mut session, json!({"op":"execute","source":"task.cancel(middle)"}));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(wake(&session, 10), 20);
    let result = command(&mut session, json!({"op":"execute","source":"early:Destroy()"}));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(wake(&session, 10), 60);
}

#[test]
fn authored_environment_is_an_overlay_over_persistent_executor_globals() {
    let mut session = Session::new();
    command(&mut session, json!({"op":"init","memory_mb":32,"snapshot":{
        "version":1,"sequence":0,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"}
        ]}}));
    let result = command(&mut session, json!({"op":"execute","source":r#"
        local root = getgenv()
        assert(root ~= getfenv(0))
        root.sharedValue = 'root'
        getfenv().threadValue = 'thread'
        assert(root.threadValue == nil)
        assert(sharedValue == 'root')
        sharedValue = 'shadow'
        assert(sharedValue == 'shadow' and root.sharedValue == 'root')
        sharedValue = nil
        assert(sharedValue == 'root')
        getfenv(getgenv).probe = true
        assert(getgenv().probe == nil)
        local nested = assert(loadstring('return getgenv(), sharedValue'))
        local nestedRoot, nestedValue = nested()
        assert(nestedRoot == root and nestedValue == 'root')
        return true
    "#}));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["values"], json!([true]), "{result}");

    let later = command(&mut session, json!({"op":"execute","source":
        "assert(getgenv().sharedValue == 'root'); assert(getgenv().threadValue == nil); assert(threadValue == 'thread'); return true"}));
    assert_eq!(later["ok"], true, "{later}");
    assert_eq!(later["values"], json!([true]), "{later}");
}

#[test]
fn streamed_appearance_completion_updates_state_without_client_signal() {
    let mut session = Session::new();
    command(&mut session, json!({"op":"init","memory_mb":32,"snapshot":{
        "version":1,"sequence":0,"local_player":"p","services":{"Players":"players"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"players","class_name":"Players","name":"Players","parent":"game"},
            {"id":"p","class_name":"Player","name":"Tester","parent":"players",
             "properties":{"Character":{"$ref":"late"}}}
        ]}}));
    let initial = command(&mut session, json!({"op":"execute","source":r#"
        p=game.Players.LocalPlayer
        added,completed=0,0
        p.CharacterAdded:Connect(function(model) if model==p.Character then added+=1 end end)
        p.CharacterAppearanceLoaded:Connect(function() completed+=1 end)
    "#}));
    assert_eq!(initial["ok"], true, "{initial}");
    for (sequence, action, expected) in [
        (1, json!({"kind":"event","sequence":1,"id":"p","name":"CharacterAppearanceLoaded",
            "arguments":[{"$ref":"late"}]}), json!([false,0.0,0.0])),
        (2, json!({"kind":"create","sequence":2,"node":{
            "id":"late","class_name":"Model","name":"Late","parent":"game","properties":{}
        }}), json!([true,1.0,0.0])),
        (3, json!({"kind":"event","sequence":3,"id":"p","name":"CharacterAppearanceLoaded",
            "arguments":[{"$ref":"late"}]}), json!([true,1.0,0.0])),
    ] {
        let update = command(&mut session, json!({"op":"update","timeout_ms":50,"delta":{
            "version":1,"delta":true,"sequence":sequence,"actions":[action]
        }}));
        assert_eq!(update["ok"], true, "{update}");
        let result = command(&mut session, json!({"op":"execute","source":
            "return p:HasAppearanceLoaded(),added,completed"}));
        assert_eq!(result["values"], expected, "sequence {sequence}: {result}");
    }
}

#[test]
fn constrained_values_deliver_each_received_number_in_order() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;
    let schema = Schema {
        version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
        events: vec![], strings: vec![], names: vec![], lr_types: vec![],
        parent_property_id: 0, decoded_bytes: 0,
    };
    let context = ProjectionContext::new(&schema, HashMap::new()).unwrap();
    for shared in [false, true] {
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"i","class_name":"IntConstrainedValue","name":"I","parent":"ws","received_creation_complete":true,
             "properties":{"value":3}},
            {"id":"d","class_name":"DoubleConstrainedValue","name":"D","parent":"ws","received_creation_complete":true,
             "properties":{"value":0.25}},
            {"id":"z","class_name":"IntConstrainedValue","name":"Z","parent":"ws","received_creation_complete":true}
        ]})).unwrap();
        let view = SharedWorldView::projected(store.view(), context.clone());
        let mut session = Session::new();
        let mut snapshot = store.to_snapshot();
        snapshot["services"] = json!({"Workspace":"ws"});
        session.request_value_with_world(&json!({"op":"init","memory_mb":32,"snapshot":snapshot}), shared.then_some(&view)).unwrap();
        let first = command(&mut session, json!({"op":"execute","source":r#"
            i,d,z=workspace.I,workspace.D,workspace.Z
            ints,doubles,count={},{},0
            i.Changed:Connect(function(v) table.insert(ints,v) end)
            d.Changed:Connect(function(v) table.insert(doubles,v) end)
            i:GetPropertyChangedSignal("Value"):Connect(function() count+=1 end)
            return i.Value,d.Value,z.Value
        "#}));
        assert_eq!(first["values"], json!([3.0,0.25,0.0]), "shared={shared}: {first}");
        let delta = json!({"version":1,"delta":true,"sequence":8,"actions":[
            {"kind":"set","sequence":2,"id":"i","fields":{"value":5}},
            {"kind":"set","sequence":3,"id":"d","fields":{"value":0.5}},
            {"kind":"set","sequence":4,"id":"i","fields":{"value":5}},
            {"kind":"set","sequence":5,"id":"d","fields":{"value":0.75}},
            {"kind":"set","sequence":6,"id":"i","fields":{"value":8}},
            {"kind":"set","sequence":7,"id":"z","fields":{"value":2}},
            {"kind":"set","sequence":8,"id":"i","fields":{"Value":9,"value":4}}
        ]});
        store.apply_delta(&delta).unwrap();
        let next = SharedWorldView::projected(store.view(), context.clone());
        let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":50,"delta":delta}), shared.then_some(&next)).unwrap();
        assert_eq!(update["ok"], true, "{update}");
        let result = command(&mut session, json!({"op":"execute","source":r#"
            return i.Value,d.Value,z.Value,table.concat(ints,","),table.concat(doubles,","),count
        "#}));
        assert_eq!(result["values"], json!([9.0,0.75,2.0,"5,8,9","0.5,0.75",3.0]), "shared={shared}: {result}");
        // A public field wins a tie, but must not shadow subsequent wire
        // updates. Changed carries each intermediate number, including zero.
        let delta = json!({"version":1,"delta":true,"sequence":16,"actions":[
            {"kind":"set","sequence":9,"id":"i","fields":{"value":0}},
            {"kind":"set","sequence":10,"id":"d","fields":{"Value":0.125}},
            {"kind":"set","sequence":11,"id":"i","fields":{"Value":0}},
            {"kind":"set","sequence":12,"id":"d","fields":{"value":0.125}},
            {"kind":"set","sequence":13,"id":"i","fields":{"value":6}},
            {"kind":"set","sequence":14,"id":"d","fields":{"value":0.625}},
            {"kind":"set","sequence":15,"id":"i","fields":{"value":6}},
            {"kind":"set","sequence":16,"id":"d","fields":{"value":0.625}}
        ]});
        store.apply_delta(&delta).unwrap();
        let next = SharedWorldView::projected(store.view(), context.clone());
        let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":100,"delta":delta}),shared.then_some(&next)).unwrap();
        assert_eq!(update["ok"],true,"{}",update["error"]);
        let result = command(&mut session,json!({"op":"execute","source":r#"
            return i.Value,d.Value,i:Clone().Value,d:Clone().Value,
                table.concat(ints,","),table.concat(doubles,","),count
        "#}));
        assert_eq!(result["values"],json!([6.,0.625,6.,0.625,"5,8,9,0,6","0.5,0.75,0.125,0.625",5.]),
            "shared={shared}: {}",result["error"]);
    }
}

#[test]
fn received_effect_properties_replace_local_edits_and_deduplicate_events() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;
    let schema = Schema {
        version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
        events: vec![], strings: vec![], names: vec![], lr_types: vec![],
        parent_property_id: 0, decoded_bytes: 0,
    };
    let context = ProjectionContext::new(&schema, HashMap::new()).unwrap();
    for shared in [false, true] {
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"f","class_name":"Fire","name":"F","parent":"ws","received_creation_complete":true,
             "properties":{"heat_xml":-3,"size_xml":8}},
            {"id":"s","class_name":"Smoke","name":"S","parent":"ws","received_creation_complete":true,
             "properties":{"opacity_xml":0.25,"size_xml":6,"riseVelocity_xml":-4}},
            {"id":"a","class_name":"Sound","name":"A","parent":"ws","received_creation_complete":true,
             "properties":{"xmlRead_MinDistance_3":4,"xmlRead_MaxDistance_3":200}}
        ]})).unwrap();
        let view = SharedWorldView::projected(store.view(), context.clone());
        let mut session = Session::new();
        let mut snapshot = store.to_snapshot();
        snapshot["services"] = json!({"Workspace":"ws"});
        session.request_value_with_world(&json!({"op":"init","memory_mb":32,"snapshot":snapshot}), shared.then_some(&view)).unwrap();
        let first = command(&mut session, json!({"op":"execute","source":r#"
            f,s,a=workspace.F,workspace.S,workspace.A
            fields={{f,"Heat"},{f,"Size"},{s,"Opacity"},{s,"Size"},{s,"RiseVelocity"},
                    {a,"RollOffMinDistance"},{a,"RollOffMaxDistance"}}
            function read()
                local values={}
                for i,p in fields do values[i]=p[1][p[2]] end
                return table.unpack(values)
            end
            return read()
        "#}));
        assert_eq!(first["values"], json!([-3.0,8.0,0.25,6.0,-4.0,4.0,200.0]), "shared={shared}: {first}");
        let edit = command(&mut session, json!({"op":"execute","source":r#"
            f.Size,s.Opacity,a.RollOffMinDistance=9,0.75,7
            counts={}
            for i,p in fields do
                counts[i]=0
                p[1]:GetPropertyChangedSignal(p[2]):Connect(function() counts[i]+=1 end)
            end
            return f.Size,s.Opacity,a.RollOffMinDistance
        "#}));
        assert_eq!(edit["values"], json!([9.0,0.75,7.0]), "{edit}");
        for seq in [2,5] {
            let delta = json!({"version":1,"delta":true,"sequence":seq+2,"actions":[
                {"kind":"set","sequence":seq,"id":"f","fields":{"heat_xml":5,"size_xml":8}},
                {"kind":"set","sequence":seq+1,"id":"s","fields":{"opacity_xml":0.75,"size_xml":4,"riseVelocity_xml":2}},
                {"kind":"set","sequence":seq+2,"id":"a","fields":{"xmlRead_MinDistance_3":6,"xmlRead_MaxDistance_3":150}}
            ]});
            store.apply_delta(&delta).unwrap();
            let next = SharedWorldView::projected(store.view(), context.clone());
            let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":50,"delta":delta}), shared.then_some(&next)).unwrap();
            assert_eq!(update["ok"], true, "{update}");
            let result = command(&mut session, json!({"op":"execute","source":"return table.concat(counts,','),read()"}));
            assert_eq!(result["values"], json!(["1,1,0,1,1,1,1",5.0,8.0,0.75,4.0,2.0,6.0,150.0]), "shared={shared}: {result}");
        }
        for (seq,fire,smoke,sound,expected) in [
            (8,json!({"Heat":2,"Size":5}),json!({"Opacity":0.5,"Size":8,"RiseVelocity":6}),
                json!({"RollOffMinDistance":8,"RollOffMaxDistance":100}),
                json!(["2,2,1,2,2,2,2",2.,5.,0.5,8.,6.,8.,100.])),
            (11,json!({"heat_xml":4,"size_xml":9}),json!({"opacity_xml":0.25,"size_xml":7,"riseVelocity_xml":2}),
                json!({"xmlRead_MinDistance_3":3,"xmlRead_MaxDistance_3":150}),
                json!(["3,3,2,3,3,3,3",4.,9.,0.25,7.,2.,3.,150.])),
            (14,json!({"Heat":4,"Size":9}),json!({"Opacity":0.25,"Size":7,"RiseVelocity":2}),
                json!({"RollOffMinDistance":3,"RollOffMaxDistance":150}),
                json!(["3,3,2,3,3,3,3",4.,9.,0.25,7.,2.,3.,150.])),
        ] {
            let delta = json!({"version":1,"delta":true,"sequence":seq+2,"actions":[
                {"kind":"set","sequence":seq,"id":"f","fields":fire},
                {"kind":"set","sequence":seq+1,"id":"s","fields":smoke},
                {"kind":"set","sequence":seq+2,"id":"a","fields":sound}
            ]});
            store.apply_delta(&delta).unwrap();
            let next = SharedWorldView::projected(store.view(), context.clone());
            let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":100,"delta":delta}), shared.then_some(&next)).unwrap();
            assert_eq!(update["ok"],true,"{}",update["error"]);
            let result = command(&mut session,json!({"op":"execute","source":r#"
                for _,p in fields do
                    local copy = p[1]:Clone()
                    assert(copy[p[2]] == p[1][p[2]], "clone mismatch: "..p[2])
                    copy:Destroy()
                end
                return table.concat(counts,','),read()
            "#}));
            assert_eq!(result["values"],expected,"shared={shared} seq={seq}: {}",result["error"]);
        }
    }
}

#[test]
fn stored_service_settings_select_r15_joints_and_track_updates() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;
    let schema = Schema {
        version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
        events: vec![], strings: vec![], names: vec![], lr_types: vec![],
        parent_property_id: 0, decoded_bytes: 0,
    };
    let context = ProjectionContext::new(&schema, HashMap::new()).unwrap();
    for shared in [false, true] {
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"sp","class_name":"StarterPlayer","name":"StarterPlayer","parent":"game",
             "properties":{"AvatarJointUpgrade_SerializedRollout":1}},
            {"id":"ms","class_name":"MaterialService","name":"MaterialService","parent":"game",
             "properties":{"Use2022MaterialsXml":true}},
            {"id":"t","class_name":"Terrain","name":"Terrain","parent":"ws",
             "properties":{"AcquisitionMethod":4}},
            {"id":"p","class_name":"PackageLink","name":"Link","parent":"ws",
             "properties":{"VersionIdSerialize":4294967297_i64}}
        ]})).unwrap();
        let view = SharedWorldView::projected(store.view(), context.clone());
        let mut session = Session::new();
        let mut snapshot = store.to_snapshot();
        snapshot["services"] = json!({"Workspace":"ws"});
        session.request_value_with_world(&json!({"op":"init","memory_mb":32,"snapshot":snapshot}), shared.then_some(&view)).unwrap();
        let first = command(&mut session, json!({"op":"execute","source":r#"
            function build()
                local rig = Instance.new("Model",workspace)
                local h = Instance.new("Humanoid",rig)
                h.RigType,h.AutomaticScalingEnabled=Enum.HumanoidRigType.R15,false
                local root,head=Instance.new("Part",rig),Instance.new("Part",rig)
                root.Name,head.Name="HumanoidRootPart","Head"
                local a,b=Instance.new("Attachment",root),Instance.new("Attachment",head)
                a.Name,b.Name="NeckRigAttachment","NeckRigAttachment"
                h:BuildRigFromAttachments()
                firstRig = firstRig or rig
                return head.Neck.ClassName
            end
            return build()
        "#}));
        assert_eq!(first["values"], json!(["Motor6D"]), "shared={shared}: {first}");
        let settings = |session: &mut Session| session.with_host_world(|_, ctx| {
            let read = |id, key| world::get_property(ctx, id, key).unwrap();
            Ok(json!([read("ms","Use2022Materials"),read("t","LastUsedModificationMethod")["$enum"]["name"],
                read("p","VersionNumber"),read("sp","AvatarJointUpgrade")["$enum"]["name"]]))
        }).unwrap().unwrap();
        assert_eq!(settings(&mut session), json!([true,"Import",4294967297_i64,"Disabled"]));
        let delta = json!({"version":1,"delta":true,"sequence":5,"actions":[
            {"kind":"set","sequence":2,"id":"sp","fields":{"AvatarJointUpgrade_SerializedRollout":{"$enum":{"type":"RolloutState","value":2}}}},
            {"kind":"set","sequence":3,"id":"ms","fields":{"Use2022MaterialsXml":false}},
            {"kind":"set","sequence":4,"id":"t","fields":{"AcquisitionMethod":3}},
            {"kind":"set","sequence":5,"id":"p","fields":{"VersionIdSerialize":4294967298_i64}}
        ]});
        store.apply_delta(&delta).unwrap();
        let next = SharedWorldView::projected(store.view(), context.clone());
        let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":50,"delta":delta}), shared.then_some(&next)).unwrap();
        assert_eq!(update["ok"], true, "{update}");
        assert_eq!(settings(&mut session), json!([false,"Generate",4294967298_i64,"Enabled"]));
        let result = command(&mut session, json!({"op":"execute","source":r#"
            local head,h=firstRig.Head,firstRig.Humanoid
            deaths=0
            h.Died:Connect(function() deaths+=1 end)
            local original=head.Neck
            original.Transform=CFrame.new(0,0.25,0)
            local custom=Instance.new("Motor6D",head)
            custom.Name="Custom"
            h:BuildRigFromAttachments()
            assert(original.Parent==nil,"old rig joint still connected")
            assert(custom.Parent==head and h.Health>0)
            local current=head.Neck
            assert(current:IsA("AnimationConstraint") and current.Transform==CFrame.new(0,0.25,0))
            h:BuildRigFromAttachments()
            assert(head.Neck==current and custom.Parent==head)
            return build()
        "#}));
        assert_eq!(result["values"], json!(["AnimationConstraint"]), "shared={shared}: {result}");
        let reset = json!({"version":1,"delta":true,"sequence":6,"actions":[
            {"kind":"set","sequence":6,"id":"sp","fields":{"AvatarJointUpgrade_SerializedRollout":1}}
        ]});
        store.apply_delta(&reset).unwrap();
        let next = SharedWorldView::projected(store.view(), context.clone());
        let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":50,"delta":reset}), shared.then_some(&next)).unwrap();
        assert_eq!(update["ok"], true, "{update}");
        let result = command(&mut session, json!({"op":"execute","source":r#"
            local head,h=firstRig.Head,firstRig.Humanoid
            local constraint=head.Neck
            h:BuildRigFromAttachments()
            assert(constraint.Parent==nil and head.Custom:IsA("Motor6D"))
            assert(head.Neck.Transform==CFrame.new(0,0.25,0))
            return head.Neck.ClassName,h.Health>0,deaths
        "#}));
        assert_eq!(result["values"], json!(["Motor6D",true,0.0]), "shared={shared}: {result}");
    }
}

#[test]
fn stored_humanoid_health_preserves_intermediate_events_and_death() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;
    let schema = Schema {
        version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
        events: vec![], strings: vec![], names: vec![], lr_types: vec![],
        parent_property_id: 0, decoded_bytes: 0,
    };
    let context = ProjectionContext::new(&schema, HashMap::new()).unwrap();
    for shared in [false, true] {
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"rig","class_name":"Model","name":"Rig","parent":"ws"},
            {"id":"h","class_name":"Humanoid","name":"H","parent":"rig","received_creation_complete":true,
             "properties":{"Health_XML":75,"MaxHealth":100,"BreakJointsOnDeath":false}},
            {"id":"b","class_name":"Humanoid","name":"B","parent":"rig",
             "properties":{"Health":90,"Health_XML":80,"MaxHealth":100}}
        ]})).unwrap();
        let view = SharedWorldView::projected(store.view(), context.clone());
        let mut session = Session::new();
        let mut snapshot = store.to_snapshot();
        snapshot["services"] = json!({"Workspace":"ws"});
        session.request_value_with_world(&json!({"op":"init","memory_mb":32,"snapshot":snapshot}), shared.then_some(&view)).unwrap();
        let first = command(&mut session, json!({"op":"execute","source":r#"
            h,b=workspace.Rig.H,workspace.Rig.B
            changes,deaths,values,other=0,0,{},0
            h:GetPropertyChangedSignal("Health"):Connect(function() changes+=1 end)
            h.HealthChanged:Connect(function(v) table.insert(values,v) end)
            h.Died:Connect(function() deaths+=1 end)
            b.HealthChanged:Connect(function() other+=1 end)
            b.Died:Connect(function() other+=1 end)
            return h.Health,b.Health
        "#}));
        assert_eq!(first["values"], json!([75.0,90.0]), "shared={shared}: {first}");
        let delta = json!({"version":1,"delta":true,"sequence":6,"actions":[
            {"kind":"set","sequence":2,"id":"h","fields":{"Health_XML":40}},
            {"kind":"set","sequence":3,"id":"h","fields":{"Health_XML":40}},
            {"kind":"set","sequence":4,"id":"h","fields":{"Health_XML":0}},
            {"kind":"set","sequence":5,"id":"h","fields":{"Health_XML":0}},
            {"kind":"set","sequence":6,"id":"b","fields":{"Health_XML":0}}
        ]});
        store.apply_delta(&delta).unwrap();
        let next = SharedWorldView::projected(store.view(), context.clone());
        let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":50,"delta":delta}), shared.then_some(&next)).unwrap();
        assert_eq!(update["ok"], true, "{update}");
        let result = command(&mut session, json!({"op":"execute","source":r#"
            return h.Health,changes,table.concat(values,","),deaths,h:GetState()==Enum.HumanoidStateType.Dead,b.Health,other
        "#}));
        assert_eq!(result["values"], json!([0.0,2.0,"40,0",1.0,true,90.0,0.0]), "shared={shared}: {result}");

        command(&mut session, json!({"op":"execute","source":r#"
            transitions={}
            h.StateChanged:Connect(function(a,b) table.insert(transitions,a.Name..">"..b.Name) end)
            h.Died:Connect(function() table.insert(transitions,"Died") end)
        "#}));
        let delta = json!({"version":1,"delta":true,"sequence":10,"actions":[
            {"kind":"set","sequence":7,"id":"h","fields":{"Health_XML":75,"HumanoidStateType":3}},
            {"kind":"set","sequence":8,"id":"h","fields":{"Health_XML":0}},
            {"kind":"set","sequence":9,"id":"h","fields":{"HumanoidStateType":15}},
            {"kind":"set","sequence":10,"id":"h","fields":{"Health_XML":100,"HumanoidStateType":8}}
        ]});
        store.apply_delta(&delta).unwrap();
        let next = SharedWorldView::projected(store.view(), context.clone());
        let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":50,"delta":delta}), shared.then_some(&next)).unwrap();
        assert_eq!(update["ok"], true, "{update}");
        let result = command(&mut session, json!({"op":"execute","source":r#"
            return h.Health,h:GetState().Name,table.concat(transitions,",")
        "#}));
        assert_eq!(result["values"], json!([100.0,"Running","Dead>Jumping,Jumping>Dead,Died,Dead>Running"]), "shared={shared}: {result}");

        // The switch at the time of death matters, not its value at dispatch.
        for (sequence, enabled, expected) in [
            (11, false, json!(["Running","Died"])),
            (14, true, json!(["Dead","Running>Dead,Died"])),
        ] {
            command(&mut session, json!({"op":"execute","source":"transitions={}"}));
            let delta = json!({"version":1,"delta":true,"sequence":sequence+2,"actions":[
                {"kind":"set","sequence":sequence,"id":"h","fields":{"Health_XML":100,"EvaluateStateMachine":enabled}},
                {"kind":"set","sequence":sequence+1,"id":"h","fields":{"Health_XML":0}},
                {"kind":"set","sequence":sequence+2,"id":"h","fields":{"EvaluateStateMachine":!enabled}}
            ]});
            store.apply_delta(&delta).unwrap();
            let next = SharedWorldView::projected(store.view(), context.clone());
            let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":50,"delta":delta}), shared.then_some(&next)).unwrap();
            assert_eq!(update["ok"], true, "{update}");
            let result = command(&mut session, json!({"op":"execute","source":r#"
                return h:GetState().Name,table.concat(transitions,",")
            "#}));
            assert_eq!(result["values"], expected, "shared={shared} enabled={enabled}: {result}");
        }
    }
}

#[test]
fn humanoid_death_uses_collision_rules_before_later_rig_changes() {
    for split in [true, false] {
        let mut session = Session::new();
        let init = command(&mut session, json!({"op":"init","memory_mb":32,"snapshot":{
            "version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[
                {"id":"game","class_name":"DataModel","name":"game"},
                {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
                {"id":"a","class_name":"Model","name":"A","parent":"ws"},
                {"id":"p","class_name":"Part","name":"Head","parent":"a","properties":{"CanCollide":false}},
                {"id":"q","class_name":"Part","name":"HumanoidRootPart","parent":"a","properties":{"CanCollide":true}},
                {"id":"hand","class_name":"Part","name":"LeftHand","parent":"a","properties":{"CanCollide":false}},
                {"id":"foot","class_name":"Part","name":"LeftFoot","parent":"a","properties":{"CanCollide":false}},
                {"id":"h","class_name":"Humanoid","name":"H","parent":"a",
                 "properties":{"Health_XML":75,"MaxHealth":100,"BreakJointsOnDeath":false,"RigType":0}}
            ]
        }}));
        assert_eq!(init["ok"], true, "{init}");
        let actions = [
            json!({"kind":"set","sequence":2,"id":"h","fields":{"RigType":1,"UsesAvatarCollider":true}}),
            json!({"kind":"set","sequence":3,"id":"h","fields":{"Health_XML":0}}),
            json!({"kind":"set","sequence":4,"id":"h","fields":{"RigType":0,"UsesAvatarCollider":false}}),
            json!({"kind":"set","sequence":5,"id":"hand","fields":{"CanCollide":false}}),
            json!({"kind":"set","sequence":6,"id":"foot","fields":{"Name":"MovedFoot","Parent":{"$ref":"ws"}}}),
            json!({"kind":"create","sequence":7,"node":{"id":"new","class_name":"Part","name":"RightHand",
                  "parent":"a","properties":{"CanCollide":false}}}),
        ];
        for rows in actions.chunks(if split { 1 } else { actions.len() }) {
            let update = command(&mut session, json!({"op":"update","delta":{
                "version":1,"delta":true,"sequence":rows.last().unwrap()["sequence"],"actions":rows
            }}));
            assert_eq!(update["ok"], true, "{update}");
        }
        let result = command(&mut session, json!({"op":"execute","source":r#"
            return workspace.A.Head.CanCollide,workspace.A.HumanoidRootPart.CanCollide,
                workspace.A.LeftHand.CanCollide,workspace.MovedFoot.CanCollide,workspace.A.RightHand.CanCollide
        "#}));
        assert_eq!(result["values"], json!([true,false,false,true,false]), "split={split}: {result}");
    }
}

#[test]
fn humanoid_death_breaks_only_the_rig_at_the_health_edge() {
    for split in [false, true] {
        for breaks in [true, false] {
            let mut session = Session::new();
            let init = command(&mut session, json!({"op":"init","memory_mb":32,"snapshot":{
                "version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[
                    {"id":"game","class_name":"DataModel","name":"game"},
                    {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
                    {"id":"a","class_name":"Model","name":"A","parent":"ws"},
                    {"id":"b","class_name":"Model","name":"B","parent":"ws"},
                    {"id":"p","class_name":"Part","name":"P","parent":"a"},
                    {"id":"q","class_name":"Part","name":"Q","parent":"b"},
                    {"id":"j","class_name":"Weld","name":"J","parent":"a","properties":{"Part0":{"$ref":"p"}}},
                    {"id":"k","class_name":"Weld","name":"K","parent":"b","properties":{"Part0":{"$ref":"q"}}},
                    {"id":"h","class_name":"Humanoid","name":"H","parent":"a",
                     "properties":{"Health_XML":75,"MaxHealth":100,"BreakJointsOnDeath":breaks}}
                ]
            }}));
            assert_eq!(init["ok"], true, "{init}");
            let actions = [
                json!({"kind":"set","sequence":2,"id":"h","fields":{"Health_XML":0}}),
                json!({"kind":"set","sequence":3,"id":"h","fields":{"Parent":{"$ref":"b"},"BreakJointsOnDeath":!breaks}}),
                json!({"kind":"create","sequence":4,"node":{"id":"replacement","class_name":"Motor6D",
                    "name":"Replacement","parent":"a","properties":{"Part0":{"$ref":"p"}}}}),
                json!({"kind":"create","sequence":5,"node":{"id":"att","class_name":"Attachment",
                    "name":"Attachment","parent":"p"}}),
                json!({"kind":"create","sequence":6,"node":{"id":"anim","class_name":"AnimationConstraint",
                    "name":"Animated","parent":"a","properties":{"Attachment0":{"$ref":"att"}}}}),
            ];
            for rows in actions.chunks(if split { 1 } else { actions.len() }) {
                let update = command(&mut session, json!({"op":"update","delta":{
                    "version":1,"delta":true,"sequence":rows.last().unwrap()["sequence"],"actions":rows
                }}));
                assert_eq!(update["ok"], true, "{update}");
            }
            let result = command(&mut session, json!({"op":"execute","source":r#"
                return workspace.A:FindFirstChild("J")~=nil,workspace.B:FindFirstChild("K")~=nil,
                    workspace.B:FindFirstChild("H")~=nil,workspace.A:FindFirstChild("Replacement")~=nil,
                    workspace.A:FindFirstChild("Animated")~=nil
            "#}));
            assert_eq!(result["values"], json!([!breaks,true,true,true,true]), "split={split} breaks={breaks}: {result}");
        }
    }
}

#[test]
fn received_mesh_and_part_fields_track_geometry_and_public_signals() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;
    let schema = Schema {
        version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
        events: vec![], strings: vec![], names: vec![], lr_types: vec![],
        parent_property_id: 0, decoded_bytes: 0,
    };
    let context = ProjectionContext::new(&schema, HashMap::new()).unwrap();
    for shared in [false, true] {
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"m","class_name":"MeshPart","name":"M","parent":"ws","received_creation_complete":true,
             "properties":{"InitialSize":{"$vector3":[2,3,4]},"FluidFidelityInternal":2,
                "Size":{"$vector3":[4,3,4]},"UnscaledVolume":12,
                "CustomPhysicalProperties":{"$physical_properties":[1,0.3,0.5,1,1]}}},
            {"id":"u","class_name":"UnionOperation","name":"U","parent":"ws","received_creation_complete":true,
             "properties":{"InitialSize":{"$vector3":[5,6,7]},"FluidFidelityInternal":1}},
            {"id":"t","class_name":"TrussPart","name":"T","parent":"ws","received_creation_complete":true,
             "properties":{"style":2}},
            {"id":"p","class_name":"Part","name":"P","parent":"ws","received_creation_complete":true,
             "properties":{"formFactorRaw":3}}
        ]})).unwrap();
        let view = SharedWorldView::projected(store.view(), context.clone());
        let mut session = Session::new();
        let mut snapshot = store.to_snapshot();
        snapshot["services"] = json!({"Workspace":"ws"});
        session.request_value_with_world(&json!({"op":"init","memory_mb":32,"snapshot":snapshot}), shared.then_some(&view)).unwrap();
        let first = command(&mut session, json!({"op":"execute","source":r#"
            m,u,t,p=workspace.M,workspace.U,workspace.T,workspace.P
            assert(m.MeshSize==Vector3.new(2,3,4),tostring(m.MeshSize))
            assert(m:GetMass()==24)
            assert(m.FluidFidelity==Enum.FluidFidelity.UsePreciseGeometry)
            assert(u.MeshSize==Vector3.new(5,6,7))
            assert(u.FluidFidelity==Enum.FluidFidelity.UseCollisionGeometry)
            assert(t.Style==Enum.Style.NoSupports)
            assert(p.FormFactor==Enum.FormFactor.Custom)
            changes=0
            for _,pair in {{m,"MeshSize"},{m,"Mass"},{m,"FluidFidelity"},{t,"Style"},{p,"FormFactor"}} do
                pair[1]:GetPropertyChangedSignal(pair[2]):Connect(function() changes+=1 end)
            end
            return changes
        "#}));
        assert_eq!(first["values"], json!([0.0]), "shared={shared}: {first}");
        for seq in [2,5] {
            let delta = json!({"version":1,"delta":true,"sequence":seq+2,"actions":[
                {"kind":"set","sequence":seq,"id":"m","fields":{"InitialSize":{"$vector3":[4,3,4]},"FluidFidelityInternal":0}},
                {"kind":"set","sequence":seq+1,"id":"t","fields":{"style":1}},
                {"kind":"set","sequence":seq+2,"id":"p","fields":{"formFactorRaw":2}}
            ]});
            store.apply_delta(&delta).unwrap();
            let next = SharedWorldView::projected(store.view(), context.clone());
            let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":50,"delta":delta}), shared.then_some(&next)).unwrap();
            assert_eq!(update["ok"], true, "{update}");
            let result = command(&mut session, json!({"op":"execute","source":r#"
                assert(m.MeshSize==m.Size and m:GetMass()==12)
                assert(m.FluidFidelity==Enum.FluidFidelity.Automatic)
                assert(t.Style==Enum.Style.BridgeStyleSupports)
                assert(p.FormFactor==Enum.FormFactor.Plate)
                return changes
            "#}));
            assert_eq!(result["values"], json!([5.0]), "shared={shared}: {result}");
        }
    }
}

#[test]
fn streamed_weld_endpoints_retarget_detach_and_reconnect() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let schema = Schema { version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
        events: vec![], strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0 };
    let context = ProjectionContext::new(&schema, Default::default()).unwrap();
    let part = |id: &str, mass: i32| json!({"id":id,"class_name":"Part","name":id,"parent":"ws",
        "received_creation_complete":true,"properties":{"Anchored":false,"Massless":false,"Mass":mass}});
    for shared in [false,true] {
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            part("a",1),part("b",2),part("c",4),
            {"id":"j","class_name":"WeldConstraint","name":"Joint","parent":"ws",
             "received_creation_complete":true,"properties":{"Enabled":true,"Part0":{"$ref":"a"},"Part1":{"$ref":"b"}}}
        ]})).unwrap();
        let mut session = Session::new();
        let view = SharedWorldView::projected(store.view(), context.clone());
        let mut snapshot = store.to_snapshot();
        snapshot["services"] = json!({"Workspace":"ws"});
        session.request_value_with_world(&json!({"op":"init","memory_mb":32,"snapshot":snapshot}),shared.then_some(&view)).unwrap();
        let result = command(&mut session,json!({"op":"execute","source":r#"
            j=workspace.Joint
            changes=0
            for _,key in {"Part0","Part1"} do
                j:GetPropertyChangedSignal(key):Connect(function() changes+=1 end)
            end
            function state()
                local copy = j:Clone()
                assert(copy.Part0 == j.Part0 and copy.Part1 == j.Part1, "stale cloned endpoint")
                copy:Destroy()
                return j.Part0 and j.Part0.Name or "-", j.Part1 and j.Part1.Name or "-",
                    workspace.a.AssemblyMass,workspace.b.AssemblyMass,workspace.c.AssemblyMass,changes
            end
            return state()
        "#}));
        assert_eq!(result["values"],json!(["a","b",3.,3.,4.,0.]),"{}",result["error"]);
        for (sequence,fields,expected) in [
            (2,json!({"Part1Internal":{"$ref":"c"}}),json!(["a","c",5.,2.,5.,1.])),
            (3,json!({"Part0Internal":null}),json!(["-","c",1.,2.,4.,2.])),
            (4,json!({"Part0":{"$ref":"b"}}),json!(["b","c",1.,6.,6.,3.])),
            (5,json!({"Part1":{"$ref":"a"}}),json!(["b","a",3.,3.,4.,4.])),
            (6,json!({"Part1Internal":{"$ref":"a"}}),json!(["b","a",3.,3.,4.,4.])),
            (7,json!({"Part0":{"$ref":"a"},"Part0Internal":null}),json!(["-","a",1.,2.,4.,5.])),
        ] {
            let delta = json!({"version":1,"delta":true,"sequence":sequence,"actions":[
                {"kind":"set","sequence":sequence,"id":"j","fields":fields}]});
            store.apply_delta(&delta).unwrap();
            let next = SharedWorldView::projected(store.view(), context.clone());
            let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":100,"delta":delta}),shared.then_some(&next)).unwrap();
            assert_eq!(update["ok"],true,"{}",update["error"]);
            let result = command(&mut session,json!({"op":"execute","source":"return state()"}));
            assert_eq!(result["values"],expected,"shared={shared} seq={sequence}: {}",result["error"]);
        }
        session.with_host_world(|_,ctx| {
            ctx.borrow_mut().tolerate_unknown_sets = true;
            Ok(())
        }).unwrap().unwrap();
        let create = json!({"sequence":10,"kind":"create","node":{"id":"late","class_name":"WeldConstraint",
            "name":"Late","parent":"ws","properties":{"Enabled":true},"received_creation_complete":true}});
        let delta = json!({"version":1,"delta":true,"sequence":10,"actions":[
            {"sequence":8,"kind":"set","id":"late","fields":{"Part0":{"$ref":"c"},"Part1Internal":null}},
            {"sequence":9,"kind":"set","id":"late","fields":{"Part0Internal":{"$ref":"a"},"Part1":{"$ref":"b"}}},
            create]});
        store.apply_delta(&json!({"version":1,"delta":true,"sequence":10,"actions":[create]})).unwrap();
        let next = SharedWorldView::projected(store.view(), context.clone());
        let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":100,"delta":delta}),shared.then_some(&next)).unwrap();
        assert_eq!(update["ok"],true,"{}",update["error"]);
        let result = command(&mut session,json!({"op":"execute","source":"j=workspace.Late; return state()"}));
        assert_eq!(result["values"],json!(["a","b",3.,3.,4.,5.]),"shared={shared}: {}",result["error"]);
    }
}

#[test]
fn serialized_material_variant_drives_density_and_mass_updates() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;
    let schema = Schema {
        version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
        events: vec![], strings: vec![], names: vec![], lr_types: vec![],
        parent_property_id: 0, decoded_bytes: 0,
    };
    let context = ProjectionContext::new(&schema, HashMap::new()).unwrap();
    for shared in [false, true] {
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"ms","class_name":"MaterialService","name":"MaterialService","parent":"game"},
            {"id":"dense","class_name":"MaterialVariant","name":"Dense","parent":"ms","properties":{
                "BaseMaterial":{"$enum":{"type":"Material","value":256}},
                "CustomPhysicalProperties":{"$physical_properties":[2,0.5,0.25,1,1,0]}}},
            {"id":"p","class_name":"Part","name":"Target","parent":"ws","received_creation_complete":true,
             "properties":{"shape":1,"Size":{"$vector3":[2,2,2]},"MaterialVariantSerialized":"Dense",
                "CustomPhysicalProperties":null,"Material":{"$enum":{"type":"Material","value":256}}}}
        ]})).unwrap();
        let view = SharedWorldView::projected(store.view(), context.clone());
        let mut session = Session::new();
        let mut snapshot = store.to_snapshot();
        snapshot["services"] = json!({"Workspace":"ws","MaterialService":"ms"});
        session.request_value_with_world(&json!({"op":"init","memory_mb":32,"snapshot":snapshot}),shared.then_some(&view)).unwrap();
        let initial = command(&mut session, json!({"op":"execute","source":r#"
            p=workspace.Target
            masses,variants=0,0
            p:GetPropertyChangedSignal("Mass"):Connect(function() masses+=1 end)
            p:GetPropertyChangedSignal("MaterialVariant"):Connect(function() variants+=1 end)
            function check()
                local density=p.MaterialVariant=="Dense" and 2 or .7
                assert(math.abs(p.CurrentPhysicalProperties.Density-density)<.001)
                assert(math.abs(p:GetMass()-density*8)<.001)
                return p.MaterialVariant,masses,variants
            end
            return check()
        "#}));
        assert_eq!(initial["values"], json!(["Dense",0.0,0.0]), "shared={shared}: {initial}");
        for (sequence, name, count) in [(2,"",1.0),(3,"Dense",2.0),(4,"Dense",2.0)] {
            let delta = json!({"version":1,"delta":true,"sequence":sequence,"actions":[
                {"kind":"set","sequence":sequence,"id":"p","fields":{"MaterialVariantSerialized":name}}
            ]});
            store.apply_delta(&delta).unwrap();
            let next = SharedWorldView::projected(store.view(), context.clone());
            let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":50,"delta":delta}), shared.then_some(&next)).unwrap();
            assert_eq!(update["ok"], true, "{update}");
            let result = command(&mut session, json!({"op":"execute","source":"return check()"}));
            assert_eq!(result["values"], json!([name,count,count]), "shared={shared}: {result}");
        }
        // The shared create snapshot can lack updates sent before the part.
        // Both spellings may occur in the queue, in either order.
        session.with_host_world(|_,ctx| {
            ctx.borrow_mut().tolerate_unknown_sets = true;
            Ok(())
        }).unwrap().unwrap();
        let mut actions = Vec::new();
        for (id,first,last) in [("a","MaterialVariant","MaterialVariantSerialized"),
                                ("b","MaterialVariantSerialized","MaterialVariant")] {
            for (key,value) in [(first,""),(last,"Dense")] {
                actions.push(json!({"kind":"set","sequence":5+actions.len(),"id":id,
                    "property":key,"value":value}));
            }
            actions.push(json!({"kind":"create","sequence":5+actions.len(),"node":{
                "id":id,"class_name":"Part","name":id,"parent":"ws","received_creation_complete":true,
                "properties":{"shape":1,"Size":{"$vector3":[2,2,2]},"CustomPhysicalProperties":null,
                    "Material":{"$enum":{"type":"Material","value":256}}}}}));
        }
        let delta = json!({"version":1,"delta":true,"sequence":10,"actions":actions});
        let creates = json!({"version":1,"delta":true,"sequence":10,"actions":[actions[2],actions[5]]});
        store.apply_delta(&creates).unwrap();
        let next = SharedWorldView::projected(store.view(), context.clone());
        let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":100,"delta":delta}), shared.then_some(&next)).unwrap();
        assert_eq!(update["ok"], true, "{update}");
        let result = command(&mut session, json!({"op":"execute","source":r#"
            function checkStreamed(name,density)
                for _, part in {workspace.a,workspace.b} do
                    assert(part.MaterialVariant == name, part.Name..":"..part.MaterialVariant)
                    assert(math.abs(part.CurrentPhysicalProperties.Density-density)<.001)
                    assert(math.abs(part:GetMass()-8*density)<.001)
                    local copy = part:Clone()
                    assert(copy.MaterialVariant == name, "clone variant "..tostring(copy.MaterialVariant))
                    assert(math.abs(copy:GetMass()-8*density)<.001)
                    copy:Destroy()
                end
                return true
            end
            return checkStreamed("Dense",2)
        "#}));
        assert_eq!(result["values"], json!([true]), "shared={shared}: {result}");
        let delta = json!({"version":1,"delta":true,"sequence":12,"actions":[
            {"kind":"set","sequence":11,"id":"a","fields":{"MaterialVariant":""}},
            {"kind":"set","sequence":12,"id":"b","fields":{"MaterialVariantSerialized":""}}
        ]});
        store.apply_delta(&delta).unwrap();
        let next = SharedWorldView::projected(store.view(), context.clone());
        let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":100,"delta":delta}), shared.then_some(&next)).unwrap();
        assert_eq!(update["ok"], true, "{update}");
        let result = command(&mut session, json!({"op":"execute","source":r#"return checkStreamed("",.7)"#}));
        assert_eq!(result["values"], json!([true]), "shared={shared}: {result}");
    }
}

#[test]
fn stored_part_shape_tracks_geometry_mass_and_luau_in_both_world_modes() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;
    for shared in [false, true] {
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"part","class_name":"Part","name":"Target","parent":"ws","received_creation_complete":true,
             "properties":{"shape":0,"Size":{"$vector3":[2,2,2]},"Anchored":true,
                "CanQuery":true,"CanCollide":true,"CollisionGroup":"Default",
                "CustomPhysicalProperties":{"$physical_properties":[1,0.3,0.5,1,1]},
                "CFrame":{"$cframe":{"position":[0,10,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}}
        ]})).unwrap();
        let schema=Schema {version:3,flags:0,enums:vec![],classes:vec![],properties:vec![],events:vec![],strings:vec![],names:vec![],lr_types:vec![],parent_property_id:0,decoded_bytes:0};
        let context = ProjectionContext::new(&schema, HashMap::new()).unwrap();
        let view = SharedWorldView::projected(store.view(), context.clone());
        let mut session = Session::new();
        let mut snapshot = store.to_snapshot();
        snapshot["services"] = json!({"Workspace":"ws"});
        session.request_value_with_world(&json!({"op":"init","memory_mb":32,"snapshot":snapshot}),shared.then_some(&view)).unwrap();
        let initial = command(&mut session, json!({"op":"execute","source":r#"
            p=workspace.Target
            changes=0
            massChanges=0
            p:GetPropertyChangedSignal("Mass"):Connect(function() massChanges+=1 end)
            p:GetPropertyChangedSignal("Shape"):Connect(function() changes+=1 end)
            function check(kind,volume,corner)
                local hit=workspace:Raycast(Vector3.new(.9,15,.9),Vector3.new(0,-10,0))
                assert(p.Shape==kind,tostring(p.Shape))
                assert(math.abs(p:GetMass()-volume)<.001,tostring(p:GetMass()))
                assert((hit~=nil)==corner,"corner")
                assert(massChanges==changes,tostring(massChanges))
                return changes
            end
            return check(Enum.PartType.Ball,4*math.pi/3,false)
        "#}));
        assert_eq!(initial["values"],json!([0.0]),"shared={shared}: {initial}");
        for (sequence, shape, source) in [
            (2,2,"return check(Enum.PartType.Cylinder,2*math.pi,true)"),
            (3,1,"return check(Enum.PartType.Block,8,true)"),
            (4,0,"return check(Enum.PartType.Ball,4*math.pi/3,false)"),
            (5,0,"return check(Enum.PartType.Ball,4*math.pi/3,false)"),
        ] {
            let delta=json!({"version":1,"delta":true,"sequence":sequence,"actions":[
                {"kind":"set","sequence":sequence,"id":"part","fields":{"shape":shape}}
            ]});
            store.apply_delta(&delta).unwrap();
            let next=SharedWorldView::projected(store.view(),context.clone());
            let update=session.request_value_with_world(&json!({"op":"update","timeout_ms":50,"delta":delta}),shared.then_some(&next)).unwrap();
            assert_eq!(update["ok"],true,"{update}");
            let result=command(&mut session,json!({"op":"execute","source":source}));
            assert_eq!(result["values"],json!([(sequence-1).min(3) as f64]),"shared={shared}: {result}");
        }
    }
}

#[test]
fn received_players_capacity_tracks_internal_fields_in_shared_and_eager_worlds() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;
    for shared in [false, true] {
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"players","class_name":"Players","name":"Players","parent":"game",
             "received_creation_complete":true,"properties":{"MaxPlayersInternal":32,"PreferredPlayersInternal":24}}
        ]})).unwrap();
        let schema=Schema {version:3,flags:0,enums:vec![],classes:vec![],properties:vec![],events:vec![],strings:vec![],names:vec![],lr_types:vec![],parent_property_id:0,decoded_bytes:0};
        let context = ProjectionContext::new(&schema, HashMap::new()).unwrap();
        let view = SharedWorldView::projected(store.view(), context.clone());
        let mut session = Session::new();
        let mut snapshot = store.to_snapshot();
        snapshot["services"] = json!({"Players":"players"});
        session.request_value_with_world(&json!({"op":"init","memory_mb":32,"snapshot":snapshot}),shared.then_some(&view)).unwrap();
        let initial = command(&mut session, json!({"op":"execute","source":r#"
            players=game:GetService("Players")
            maxChanges,prefChanges=0,0
            players:GetPropertyChangedSignal("MaxPlayers"):Connect(function() maxChanges+=1 end)
            players:GetPropertyChangedSignal("PreferredPlayers"):Connect(function() prefChanges+=1 end)
            assert(not pcall(function() players.MaxPlayers=10 end))
            assert(not pcall(function() players.PreferredPlayers=10 end))
            return players.MaxPlayers,players.PreferredPlayers
        "#}));
        assert_eq!(initial["values"], json!([32.0,24.0]), "shared={shared}: {initial}");
        for sequence in 2..=3 {
            let delta = json!({"version":1,"delta":true,"sequence":sequence,"actions":[
                {"kind":"set","sequence":sequence,"id":"players","fields":{
                    "MaxPlayersInternal":100,"PreferredPlayersInternal":0}}
            ]});
            store.apply_delta(&delta).unwrap();
            let next = SharedWorldView::projected(store.view(), context.clone());
            let update = session.request_value_with_world(&json!({"op":"update","timeout_ms":50,"delta":delta}),shared.then_some(&next)).unwrap();
            assert_eq!(update["ok"],true,"{update}");
            let result = command(&mut session,json!({"op":"execute","source":
                "return players.MaxPlayers,players.PreferredPlayers,maxChanges,prefChanges"}));
            assert_eq!(result["values"], json!([100.0,0.0,1.0,1.0]), "shared={shared}: {result}");
        }
    }
}

#[test]
fn creator_events_follow_visible_owner_across_product_and_session_sources() {
    let mut session = Session::new();
    let product = json!({"AssetTypeId":9,"UniverseId":77,
        "Creator":{"CreatorType":"Group","CreatorTargetId":7}});
    command(&mut session,json!({"op":"init","memory_mb":32,"snapshot":{
        "version":1,"sequence":0,
        "session_place":{"PlaceId":42,"GameId":77,"CreatorId":7,"CreatorType":1},
        "client_api":{"productInfo":{"Asset":{"43":product}}},
        "nodes":[{"id":"game","class_name":"DataModel","name":"game","properties":{"GameId":77}}]
    }}));
    let setup = command(&mut session,json!({"op":"execute","source":r#"
        ids,kinds=0,0
        game:GetPropertyChangedSignal("CreatorId"):Connect(function() ids+=1 end)
        game:GetPropertyChangedSignal("CreatorType"):Connect(function() kinds+=1 end)
    "#}));
    assert_eq!(setup["ok"],true,"{setup}");
    for (seq,fields,owner,group,ids,kinds) in [
        (1,json!({"PlaceId":43}),7.,true,0.,0.),
        (2,json!({"GameId":78}),0.,false,1.,1.),
        (3,json!({"GameId":77}),7.,true,2.,2.),
        (4,json!({"CreatorId":7}),7.,false,2.,3.),
        (5,json!({"PlaceId":42}),7.,true,2.,4.),
    ] {
        let update = command(&mut session,json!({"op":"update","delta":{
            "version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","id":"game","sequence":seq,"fields":fields}
            ]}}));
        assert_eq!(update["ok"],true,"{update}");
        let result = command(&mut session,json!({"op":"execute","source":
            "return game.CreatorId,game.CreatorType==Enum.CreatorType.Group,ids,kinds"}));
        assert_eq!(result["values"],json!([owner,group,ids,kinds]),"step {seq}: {result}");
    }
}

#[test]
fn place_creator_requires_consistent_product_identity() {
    for (field, value, expected) in [
        ("placeId",42,7.), ("placeId",43,0.), ("assetId",43,0.),
        ("targetId",43,0.), ("assetTypeId",8,0.), ("universeId",78,0.),
    ] {
        let mut row = json!({"AssetTypeId":9,"AssetId":42,"UniverseId":77,
            "Creator":{"CreatorType":"Group","CreatorTargetId":7}});
        row[field] = json!(value);
        let mut session = Session::new();
        command(&mut session,json!({"op":"init","memory_mb":32,"snapshot":{
            "version":1,"sequence":0,"session_place":{"PlaceId":42,"GameId":77},
            "client_api":{"productInfo":{"Asset":{"42":row}}},
            "nodes":[{"id":"game","class_name":"DataModel","name":"game"}]
        }}));
        let result = command(&mut session,json!({"op":"execute","source":
            "return game.CreatorId,game.CreatorType==Enum.CreatorType.Group"}));
        assert_eq!(result["values"],json!([expected,expected!=0.]),"{field}: {result}");
    }
}

#[test]
fn partial_creator_updates_never_mix_conflicting_owners() {
    for change_type in [false, true] {
        let mut session = Session::new();
        command(&mut session,json!({"op":"init","memory_mb":32,"snapshot":{
            "version":1,"sequence":0,
            "session_place":{"PlaceId":42,"GameId":77,"CreatorId":7,"CreatorType":1},
            "nodes":[{"id":"game","class_name":"DataModel","name":"game"}]
        }}));
        let setup = command(&mut session,json!({"op":"execute","source":r#"
            ids,kinds=0,0
            game:GetPropertyChangedSignal("CreatorId"):Connect(function() ids+=1 end)
            game:GetPropertyChangedSignal("CreatorType"):Connect(function() kinds+=1 end)
        "#}));
        assert_eq!(setup["ok"],true,"{setup}");
        for (seq, matches) in [(1,false),(2,false),(3,true)] {
            let fields = if change_type {
                json!({"CreatorType":{"$enum":{"type":"CreatorType",
                    "name":if matches {"Group"} else {"User"},"value":i32::from(matches)}}})
            } else { json!({"CreatorId":if matches {7} else {18}}) };
            let update = command(&mut session,json!({"op":"update","delta":{
                "version":1,"delta":true,"sequence":seq,"actions":[
                    {"kind":"set","id":"game","sequence":seq,"fields":fields}
                ]}}));
            assert_eq!(update["ok"],true,"{update}");
            let result = command(&mut session,json!({"op":"execute","source":
                "return game.CreatorId,game.CreatorType==Enum.CreatorType.Group,ids,kinds"}));
            let owner = if matches {7.} else if change_type {0.} else {18.};
            let changes = if matches {2.} else {1.};
            assert_eq!(result["values"],json!([owner,matches,changes,changes]),"step {seq}: {result}");
        }
    }
}

#[test]
fn place_reassignment_notifies_only_changed_session_metadata() {
    let mut session = Session::new();
    command(&mut session,json!({"op":"init","memory_mb":32,"snapshot":{
        "version":1,"sequence":0,
        "session_place":{"PlaceId":42,"GameId":77,"PlaceVersion":819,"CreatorId":7,"CreatorType":1},
        "nodes":[{"id":"game","class_name":"DataModel","name":"game","properties":{"PlaceVersion":123}}]
    }}));
    let setup = command(&mut session,json!({"op":"execute","source":r#"
        changes={GameId=0,PlaceVersion=0,CreatorId=0,CreatorType=0}
        for key in changes do
            game:GetPropertyChangedSignal(key):Connect(function() changes[key]+=1 end)
        end
        assert(game.GameId==77 and game.PlaceVersion==123 and game.CreatorType==Enum.CreatorType.Group)
    "#}));
    assert_eq!(setup["ok"],true,"{setup}");
    for (seq,place,count) in [(1,43,1),(2,44,1),(3,42,2),(4,43,3),(5,42,4)] {
        let mut fields = json!({"PlaceId":place});
        if seq == 4 { fields["GameId"] = json!(91); }
        let update = command(&mut session,json!({"op":"update","delta":{
            "version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","id":"game","sequence":seq,"fields":fields}
            ]}}));
        assert_eq!(update["ok"],true,"{update}");
        let result = command(&mut session,json!({"op":"execute","source":r#"
            return game.GameId,game.PlaceVersion,game.CreatorId,game.CreatorType==Enum.CreatorType.Group,
                changes.GameId,changes.PlaceVersion,changes.CreatorId,changes.CreatorType
        "#}));
        let game_id = if seq >= 4 { 91. } else if place == 42 { 77. } else { 0. };
        assert_eq!(result["values"],json!([game_id,123.,if place==42 {7.} else {0.},place==42,
            count.min(3) as f64,0.,count as f64,count as f64]),"step {seq}: {result}");
    }
}

#[test]
fn script_preferences_compare_against_visible_host_values() {
    let mut session = Session::new();
    command(&mut session,json!({"op":"init","memory_mb":32,"snapshot":{
        "version":1,"sequence":0,
        "client_api":{"clientSettings":{"MouseSensitivity":2.5,"GamepadCameraSensitivity":1.75,
            "SavedQualityLevel":7,"CameraYInverted":true}},
        "nodes":[{"id":"game","class_name":"DataModel","name":"game"}]
    }}));
    let setup = command(&mut session,json!({"op":"execute","source":r#"
        gs=UserSettings().GameSettings
        assert(gs.MouseSensitivity==2.5 and gs:GetCameraYInvertValue()==-1)
        counts={0,0,0,0}
        for i,key in {"MouseSensitivity","GamepadCameraSensitivity","SavedQualityLevel","CameraYInverted"} do
            gs:GetPropertyChangedSignal(key):Connect(function() counts[i]+=1 end)
        end
        gs.MouseSensitivity=2.5
        gs.GamepadCameraSensitivity=1
        gs.SavedQualityLevel=Enum.SavedQualitySetting.QualityLevel7
        gs.CameraYInverted=false
    "#}));
    assert_eq!(setup["ok"],true,"{setup}");
    let result = command(&mut session,json!({"op":"execute","source":r#"
        return counts[1],counts[2],counts[3],counts[4],
            gs.MouseSensitivity,gs.GamepadCameraSensitivity,gs:GetCameraYInvertValue(),
            gs.SavedQualityLevel==Enum.SavedQualitySetting.QualityLevel7
    "#}));
    assert_eq!(result["values"],json!([0.,1.,0.,1.,2.5,1.,1.,true]),"{result}");
}

#[test]
fn player_host_properties_follow_identity_binding_and_locale_service() {
    let mut session = Session::new();
    command(&mut session,json!({"op":"init","memory_mb":32,"snapshot":{
        "version":1,"sequence":0,"services":{"LocalizationService":"loc"},
        "client_api":{"clientSettings":{"RobloxLocaleId":"fr-FR"},
            "playerLocales":{"8":"de-DE"},"partyId":{"8":"blue"},"initialPartyId":{"7":"red"}},
        "nodes":[{"id":"game","class_name":"DataModel","name":"game"},
            {"id":"loc","class_name":"LocalizationService","name":"LocalizationService","parent":"game"},
            {"id":"p","class_name":"Player","name":"Tester","parent":"game",
             "received_creation_complete":true,"properties":{"UserId":7}}]
    }}));
    let setup = command(&mut session,json!({"op":"execute","source":r#"
        p=game.Tester
        locales,parties=0,0
        p:GetPropertyChangedSignal("LocaleId"):Connect(function() locales+=1 end)
        p:GetPropertyChangedSignal("PartyId"):Connect(function() parties+=1 end)
        return p.LocaleId,p.PartyId
    "#}));
    assert_eq!(setup["values"],json!(["en-us","red"]),"{setup}");
    for (seq,id,fields,binding,locale,party,l,p) in [
        (1,"p",json!({}),Some("p"),"fr-fr","red",1.,0.),
        (2,"loc",json!({"RobloxLocaleId":"ja-JP"}),Some("p"),"ja-jp","red",2.,0.),
        (3,"p",json!({"UserId":8}),Some("p"),"de-de","blue",3.,1.),
        (4,"p",json!({"PartyId":"other","LocaleId":"de-de"}),None,"de-de","blue",3.,1.),
        (5,"p",json!({"UserId":7}),None,"de-de","other",3.,2.),
        (6,"p",json!({"PartyId":""}),None,"de-de","",3.,3.),
    ] {
        let actions = if seq==1 { json!([]) } else {
            json!([{"kind":"set","id":id,"sequence":seq,"fields":fields}])
        };
        let update = command(&mut session,json!({"op":"update","delta":{
            "version":1,"delta":true,"sequence":seq,"local_player":binding,"actions":actions}}));
        assert_eq!(update["ok"],true,"{update}");
        let result = command(&mut session,json!({"op":"execute","source":
            "return p.LocaleId,p.PartyId,locales,parties"}));
        assert_eq!(result["values"],json!([locale,party,l,p]),"step {seq}: {result}");
    }
}

#[test]
fn received_user_id_refreshes_appearance_and_local_session_defaults() {
    let mut session = Session::new();
    command(&mut session,json!({"op":"init","memory_mb":32,"snapshot":{
        "version":1,"sequence":0,"local_player":"p",
        "session_player":{"user":7,"properties":{"CharacterAppearanceId":83,"AccountAge":100}},
        "nodes":[{"id":"game","class_name":"DataModel","name":"game"},
            {"id":"p","class_name":"Player","name":"Tester","parent":"game",
             "received_creation_complete":true,"properties":{"UserId":0}},
            {"id":"q","class_name":"Player","name":"Other","parent":"game",
             "received_creation_complete":true,"properties":{"UserId":0}}]
    }}));
    let setup = command(&mut session,json!({"op":"execute","source":r#"
        p,q=game.Tester,game.Other
        a,b,c=0,0,0
        p:GetPropertyChangedSignal("CharacterAppearanceId"):Connect(function() a+=1 end)
        p:GetPropertyChangedSignal("AccountAge"):Connect(function() b+=1 end)
        q:GetPropertyChangedSignal("CharacterAppearanceId"):Connect(function() c+=1 end)
    "#}));
    assert_eq!(setup["ok"],true,"{setup}");
    for (step,user,appearance,count) in [(1,7,83,1),(2,7,83,1),(3,9,9,2),(4,7,83,3)] {
        let seq = step*2;
        let update = command(&mut session,json!({"op":"update","delta":{
            "version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","id":"p","sequence":seq-1,"fields":{"UserId":user}},
                {"kind":"set","id":"q","sequence":seq,"property":"UserId","value":user+10}
            ]}}));
        assert_eq!(update["ok"],true,"{update}");
        let result = command(&mut session,json!({"op":"execute","source":
            "return p.CharacterAppearanceId,q.CharacterAppearanceId,a,b,c"}));
        assert_eq!(result["values"],json!([appearance as f64,(user+10) as f64,count as f64,
            count as f64,count as f64]),"step {step}: {result}");
    }
}

#[test]
fn player_binding_notifies_only_changed_session_defaults() {
    let mut session = Session::new();
    command(&mut session,json!({"op":"init","memory_mb":32,"snapshot":{
        "version":1,"sequence":0,"session_player":{"user":7,"properties":{
            "CharacterAppearanceId":83,"AccountAge":100,"HasVerifiedBadge":true}},
        "nodes":[{"id":"game","class_name":"DataModel","name":"game"},
            {"id":"p","class_name":"Player","name":"Tester","parent":"game",
             "received_creation_complete":true,"properties":{"UserId":7,"HasVerifiedBadge":false}},
            {"id":"q","class_name":"Player","name":"Other","parent":"game",
             "received_creation_complete":true,"properties":{"UserId":8}}]
    }}));
    let setup = command(&mut session,json!({"op":"execute","source":r#"
        p=game.Tester
        changes={CharacterAppearanceId=0,AccountAge=0,HasVerifiedBadge=0}
        for key in changes do
            p:GetPropertyChangedSignal(key):Connect(function() changes[key]+=1 end)
        end
        other=0
        game.Other.Changed:Connect(function(k) if changes[k] then other+=1 end end)
    "#}));
    assert_eq!(setup["ok"],true,"{setup}");
    for (seq, binding, appearance, count) in [
        (1,Some("p"),83,1), (2,Some("p"),83,1), (3,Some("q"),7,2),
        (4,Some("p"),83,3), (5,None,7,4), (6,Some("p"),95,5),
    ] {
        let actions = if seq == 6 { json!([{"kind":"set","id":"p","sequence":seq,
            "fields":{"CharacterAppearanceId":95,"AccountAgeReplicate":50}}]) } else { json!([]) };
        let update = command(&mut session,json!({"op":"update","delta":{
            "version":1,"delta":true,"sequence":seq,"local_player":binding,"actions":actions}}));
        assert_eq!(update["ok"],true,"{update}");
        let result = command(&mut session,json!({"op":"execute","source":
            "return p.CharacterAppearanceId,changes.CharacterAppearanceId,changes.AccountAge,changes.HasVerifiedBadge,other"}));
        assert_eq!(result["values"],json!([appearance as f64,count as f64,count as f64,0.,0.]),"step {seq}: {result}");
    }
}

#[test]
fn received_player_aliases_track_changes_in_shared_and_eager_worlds() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;
    for shared in [false,true] {
        let mut store=WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"p","class_name":"Player","name":"Tester","parent":"game","received_creation_complete":true,
             "properties":{"UserId":7,"HasVerifiedBadge":false,"AccountAgeReplicate":235,"FollowUserIdReplicated":9000000001_i64,"MembershipTypeReplicate":4}}
        ]})).unwrap();
        let schema=Schema {version:3,flags:0,enums:vec![],classes:vec![],properties:vec![],events:vec![],strings:vec![],names:vec![],lr_types:vec![],parent_property_id:0,decoded_bytes:0};
        let context=ProjectionContext::new(&schema,HashMap::new()).unwrap();
        let view=SharedWorldView::projected(store.view(),context.clone());
        let mut session=Session::new();
        let mut initial_world = store.to_snapshot();
        initial_world["local_player"] = json!("p");
        initial_world["session_player"] = json!({"user":7,"properties":{
            "AccountAge":1,"MembershipType":1,"FollowUserId":2,"HasVerifiedBadge":true,
            "CharacterAppearanceId":83,"AgeChecked":1
        }});
        session.request_value_with_world(&json!({"op":"init","memory_mb":32,"snapshot":initial_world}),shared.then_some(&view)).unwrap();
        let initial=command(&mut session,json!({"op":"execute","source":r#"
            p=game.Tester
            assert(p.HasVerifiedBadge==false)
            assert(p.CharacterAppearanceId==83)
            assert(p.AgeChecked==Enum.AgeCheckStatus.Checked)
            changes={}
            for _,key in {"AccountAge","FollowUserId","MembershipType","CharacterAppearanceId"} do
                changes[key]=0
                p:GetPropertyChangedSignal(key):Connect(function() changes[key]+=1 end)
            end
            return p.AccountAge,p.FollowUserId,p.MembershipType==Enum.MembershipType.Premium
        "#}));
        assert_eq!(initial["values"],json!([235.0,9000000001.0,true]),"{initial}");
        for sequence in 2..=3 {
            let delta=json!({"version":1,"delta":true,"sequence":sequence,"actions":[
                {"kind":"set","sequence":sequence,"id":"p","fields":{
                    "AccountAgeReplicate":236,"FollowUserIdReplicated":0,"MembershipTypeReplicate":0,
                    "CharacterAppearanceId":0,"AgeChecked":{"$enum":{"type":"AgeCheckStatus","name":"Unchecked","value":0}}}}
            ]});
            store.apply_delta(&delta).unwrap();
            let next=SharedWorldView::projected(store.view(),context.clone());
            let update=session.request_value_with_world(&json!({"op":"update","timeout_ms":50,"delta":delta}),shared.then_some(&next)).unwrap();
            assert_eq!(update["ok"],true,"{update}");
            let result=command(&mut session,json!({"op":"execute","source":r#"
                assert(p.CharacterAppearanceId==0 and changes.CharacterAppearanceId==1)
                assert(p.AgeChecked==Enum.AgeCheckStatus.Unchecked)
                return p.AccountAge,p.FollowUserId,p.MembershipType==Enum.MembershipType.None,
                    changes.AccountAge,changes.FollowUserId,changes.MembershipType
            "#}));
            assert_eq!(result["values"],json!([236.0,0.0,true,1.0,1.0,1.0]),"{result}");
        }
    }
}

#[test]
fn streamed_part_color_tracks_wire_changes_and_brick_palette() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let schema = Schema { version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
        events: vec![], strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0 };
    let context = ProjectionContext::new(&schema, Default::default()).unwrap();
    for shared in [false,true] {
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"p","class_name":"Part","name":"Target","parent":"game","received_creation_complete":true,
                "properties":{"Color":{"$color3":[1,0,0]}}}
        ]})).unwrap();
        let view = SharedWorldView::projected(store.view(), context.clone());
        let mut session = Session::new();
        session.request_value_with_world(&json!({"op":"init","memory_mb":32,"snapshot":store.to_snapshot()}), shared.then_some(&view)).unwrap();
        let initial = command(&mut session,json!({"op":"execute","source":r#"
            p=game.Target
            colors, bricks = 0, 0
            p:GetPropertyChangedSignal("Color"):Connect(function() colors+=1 end)
            p:GetPropertyChangedSignal("BrickColor"):Connect(function() bricks+=1 end)
            function checkColor(r,g,b)
                local expected=Color3.fromRGB(r,g,b)
                local copy=p:Clone()
                assert(copy.Color == p.Color and copy.BrickColor == p.BrickColor, "stale clone color")
                copy:Destroy()
                return p.Color == expected,p.BrickColor == BrickColor.new(expected),colors,bricks
            end
        "#}));
        assert_eq!(initial["ok"],true,"{}",initial["error"]);
        for (sequence,fields,rgb,colors,bricks) in [
            (2,json!({"Color3uint8":[0,0,255]}),"0,0,255",1.,1.),
            (3,json!({"Color":{"$color3":[0,1,0]}}),"0,255,0",2.,2.),
            (4,json!({"Color3uint8":{"$color3":[0,1,0]}}),"0,255,0",2.,2.),
            (5,json!({"Color3uint8":[0,254,0]}),"0,254,0",3.,2.),
            (6,json!({"Color":{"$color3":[1,0,0]},"Color3uint8":[0,0,255]}),"255,0,0",4.,3.),
            (7,json!({"Color3uint8":{"r":0,"g":0,"b":255}}),"0,0,255",5.,4.),
        ] {
            let delta=json!({"version":1,"delta":true,"sequence":sequence,"actions":[
                {"kind":"set","sequence":sequence,"id":"p","fields":fields}]});
            store.apply_delta(&delta).unwrap();
            let next=SharedWorldView::projected(store.view(),context.clone());
            let update=session.request_value_with_world(&json!({"op":"update","timeout_ms":100,"delta":delta}),shared.then_some(&next)).unwrap();
            assert_eq!(update["ok"],true,"{}",update["error"]);
            let result=command(&mut session,json!({"op":"execute","source":format!("return checkColor({rgb})")}));
            assert_eq!(result["values"],json!([true,true,colors,bricks]),"shared={shared} seq={sequence}: {}",result["error"]);
        }
    }
}

#[test]
fn received_archivable_alias_tracks_server_changes_in_shared_and_eager_worlds() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;
    for (shared, omitted) in [(false,false),(true,false),(false,true),(true,true)] {
        let mut store=WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"p","class_name":"Part","name":"Display","parent":"game","received_creation_complete":true,
             "properties":if omitted {json!({})} else {json!({"archivable":true,"Transparency":0.4})}},
            {"id":"q","class_name":"Part","name":"Unknown","parent":"game","properties":{}},
            {"id":"t","class_name":"TouchTransmitter","name":"TouchInterest","parent":"p","received_creation_complete":true,"properties":{}}
        ]})).unwrap();
        let schema=Schema {version:3,flags:0,enums:vec![],classes:vec![],properties:vec![],events:vec![],strings:vec![],names:vec![],lr_types:vec![],parent_property_id:0,decoded_bytes:0};
        let context=ProjectionContext::new(&schema,HashMap::new()).unwrap();
        let view=SharedWorldView::projected(store.view(),context.clone());
        let mut session=Session::new();
        session.request_value_with_world(&json!({"op":"init","memory_mb":32,"snapshot":store.to_snapshot()}),shared.then_some(&view)).unwrap();
        let initial=command(&mut session,json!({"op":"execute","source":
            format!("p=game.Display;assert(p.Archivable and p.archivable);assert(p.TouchInterest.Archivable == true);assert(p.Transparency=={});assert(not pcall(function() return game.Unknown.Archivable end));assert(not pcall(function() return game.Unknown.Transparency end)); changes=0;p:GetPropertyChangedSignal('Archivable'):Connect(function() changes+=1 end)", if omitted {0.0} else {0.4})}));
        assert_eq!(initial["ok"],true,"{initial}");
        for sequence in 2..=5 {
            if sequence==3 {
                let changed=command(&mut session,json!({"op":"execute","source":"p.Archivable=true;assert(p.Archivable)"}));
                assert_eq!(changed["ok"],true,"{changed}");
            }
            let delta=json!({"version":1,"delta":true,"sequence":sequence,"actions":[
                {"kind":"set","sequence":sequence,"id":"p","fields":if sequence==4 {
                    json!({"Archivable":true})
                } else { json!({"archivable":false}) }}
            ]});
            store.apply_delta(&delta).unwrap();
            let next=SharedWorldView::projected(store.view(),context.clone());
            let update=session.request_value_with_world(&json!({"op":"update","timeout_ms":50,"delta":delta}),shared.then_some(&next)).unwrap();
            assert_eq!(update["ok"],true,"{update}");
            let result=command(&mut session,json!({"op":"execute","source":"return p.Archivable,p.archivable,changes,p:Clone() ~= nil"}));
            let enabled = sequence == 4;
            assert_eq!(result["values"],json!([enabled,enabled,if sequence==2 {1.} else {sequence as f64},enabled]),"shared={shared} seq={sequence} {}",result["error"]);
        }
    }
    assert!(super::super::world_aliases::from_wire("Part","archivable",&json!("false")).is_err());
}

#[test]
fn answered_root_invocations_do_not_exhaust_unbound_actor_queues() {
    let mut session=Session::new();
    command(&mut session,json!({"op":"init","memory_mb":32,"snapshot":{
        "version":1,"sequence":0,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"actor","class_name":"Actor","name":"actor","parent":"ws"},
            {"id":"remote","class_name":"RemoteFunction","name":"F","parent":"ws","server_owned":true}
        ]}}));
    {
        let vm=session.vm.as_ref().unwrap();
        let pool=vm.lua.app_data_ref::<super::super::shared_tables::SharedTableRegistry>().unwrap().clone();
        super::super::actors::ensure_actor(&vm.lua,&vm.world,&pool,"actor").unwrap();
    }
    let result=command(&mut session,json!({"op":"execute","source":
        "workspace.F.OnClientInvoke=function(value) return value+1 end"}));
    assert_eq!(result["ok"],true,"{result}");
    for request in 1..=520 {
        let result=command(&mut session,json!({"op":"update","timeout_ms":50,"delta":{
            "version":1,"delta":true,"sequence":request,"actions":[
                {"kind":"event","sequence":request,"id":"remote","name":"RemoteOnInvokeClient",
                 "arguments":[request,[request]]}
            ]}}));
        assert_eq!(result["ok"],true,"request {request}: {result}");
        let replies=result["remote_client_replies"].as_array().unwrap();
        assert_eq!(replies.len(),1,"request {request}: {result}");
        assert_eq!(replies[0]["request_id"],request);
        assert_eq!(replies[0]["ok"],true);
    }
}

#[test]
fn fresh_received_tag_defaults_reach_the_shared_vm_without_hiding_unknown_data() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;
    let mut store=WorldStore::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[
        {"id":"game","class_name":"DataModel","name":"game"}
    ]})).unwrap();
    store.apply_delta(&json!({"version":1,"delta":true,"sequence":2,"actions":[
        {"sequence":1,"kind":"create","id":"p","node":{"id":"p","class_name":"Part","name":"Probe",
            "parent":"game","received_creation_complete":true,"properties":{}}},
        {"sequence":2,"kind":"create","id":"q","node":{"id":"q","class_name":"Part","name":"Unknown",
            "parent":"game","received_creation_complete":true,"properties":{"Tags":{"$bytes_hex":"ff"}}}}
    ]})).unwrap();
    let schema=Schema {version:3,flags:0,enums:vec![],classes:vec![],properties:vec![],events:vec![],strings:vec![],names:vec![],lr_types:vec![],parent_property_id:0,decoded_bytes:0};
    let context=ProjectionContext::new(&schema,HashMap::new()).unwrap();
    let view=SharedWorldView::projected(store.view(),context);
    for shared in [None,Some(&view)] {
        let mut session=Session::new();
        session.request_value_with_world(&json!({"op":"init","memory_mb":32,"snapshot":store.to_snapshot()}),shared).unwrap();
        let result=command(&mut session,json!({"op":"execute","source":r#"
            assert(not game.Probe:HasTag('absent'))
            game.Probe:RemoveTag('absent')
            game.Probe:AddTag('local')
            assert(game.Probe:HasTag('local'))
            -- Unreceived tag state reads as no tags, as a Roblox script sees it.
            assert(game.Unknown:HasTag('absent') == false)
            assert(pcall(function() game.Unknown:RemoveTag('absent') end))
            return true
        "#}));
        assert_eq!(result["ok"],true,"{result}");
        assert_eq!(result["values"],json!([true]),"{result}");
    }
}

#[test]
fn message_out_delivers_real_output_once_with_message_types() {
    let mut session = Session::new();
    command(&mut session, json!({"op":"init","memory_mb":32,"snapshot":{
        "version":1,"sequence":0,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"log","class_name":"LogService","name":"LogService","parent":"game"},
            {"id":"folder","class_name":"Folder","name":"Folder","parent":"game"}
        ]}}));
    let result = command(&mut session, json!({"op":"execute","source":r#"
        print('before subscription')
        rows={}
        local signal=game:GetService('LogService').MessageOut
        assert(typeof(signal)=='RBXScriptSignal')
        assert(not pcall(function() return game.Folder.MessageOut end))
        connection=signal:Connect(function(message, kind, context)
            assert(context==nil)
            table.insert(rows,{message,kind.Name})
        end)
        print('hello',5)
        warn('careful')
        printidentity('identity')
    "#}));
    assert_eq!(result["ok"], true, "{result}");
    for _ in 0..3 { command(&mut session, json!({"op":"poll","timeout_ms":25})); }
    let result = command(&mut session, json!({"op":"execute","source":
        "connection:Disconnect(); print('after disconnect')"}));
    assert_eq!(result["ok"], true, "{result}");
    session.vm.as_ref().unwrap().lua.load(r#"
        -- Roblox (checked): delivery waits for the queue to run dry, so a
        -- connection made later in the same cycle gets the earlier print.
        assert(#rows==4)
        assert(rows[1][1]=='before subscription' and rows[1][2]=='MessageOutput')
        assert(rows[2][1]=='hello 5' and rows[2][2]=='MessageOutput')
        assert(rows[3][1]=='careful' and rows[3][2]=='MessageWarning')
        assert(string.sub(rows[4][1],1,9)=='identity ' and rows[4][2]=='MessageOutput')
    "#).set_environment(session.vm.as_ref().unwrap().authored_environment.clone()).exec().unwrap();
    command(&mut session, json!({"op":"poll","timeout_ms":25}));
    assert_eq!(session.vm.as_ref().unwrap().lua.load("return #rows").set_environment(session.vm.as_ref().unwrap().authored_environment.clone()).eval::<i64>().unwrap(),4);
}

#[test]
fn message_out_preserves_binary_strings_while_console_uses_valid_text() {
    let mut session = Session::new();
    command(&mut session, json!({"op":"init","memory_mb":32,"snapshot":{
        "version":1,"sequence":0,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"log","class_name":"LogService","name":"LogService","parent":"game"}
        ]}}));
    let result = command(&mut session, json!({"op":"execute","source":r#"
        binary_rows={}
        game:GetService('LogService').MessageOut:Connect(function(message, kind)
            table.insert(binary_rows,{message,kind.Name})
        end)
        local bytes=string.char(255,0,128)
        print(bytes,'hello')
        warn(setmetatable({}, {__tostring=function() return bytes end}))
        print()
        print('caf\195\169')
        assert(not pcall(print,setmetatable({}, {__tostring=function() error('expected') end})))
        return 'continued'
    "#}));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["values"], json!(["continued"]), "{result}");
    let output = result["output"].as_str().unwrap();
    assert!(output.contains('\u{fffd}'), "{result}");
    assert!(output.contains("café"), "{result}");
    for _ in 0..3 { command(&mut session, json!({"op":"poll","timeout_ms":25})); }
    session.vm.as_ref().unwrap().lua.load(r#"
        assert(#binary_rows==4)
        -- Roblox (checked): print/warn drop NUL bytes and join with spaces.
        local bytes=string.char(255,128)
        assert(binary_rows[1][1]==bytes..' hello' and binary_rows[1][2]=='MessageOutput')
        assert(binary_rows[2][1]==bytes and binary_rows[2][2]=='MessageWarning')
        assert(binary_rows[3][1]=='')
        assert(binary_rows[4][1]=='caf\195\169')
    "#).set_environment(session.vm.as_ref().unwrap().authored_environment.clone()).exec().unwrap();
}

#[test]
fn message_out_listener_can_log_without_recursive_borrows() {
    let mut session = Session::new();
    command(&mut session, json!({"op":"init","memory_mb":32,"snapshot":{
        "version":1,"sequence":0,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"log","class_name":"LogService","name":"LogService","parent":"game"}
        ]}}));
    let result=command(&mut session,json!({"op":"execute","source":r#"
        count=0
        game:GetService('LogService').MessageOut:Connect(function(message)
            count+=1
            if message=='outer' then print('inner') end
        end)
        print('outer')
    "#}));
    assert_eq!(result["ok"],true,"{result}");
    for _ in 0..3 { command(&mut session,json!({"op":"poll","timeout_ms":25})); }
    // Roblox (checked): a message logged by a MessageOut handler is dropped.
    assert_eq!(session.vm.as_ref().unwrap().authored_environment.get::<i64>("count").unwrap(),1);
}

#[test]
fn bounded_receive_batch_keeps_each_view_and_delivers_notifications_on_final_step() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;
    let snapshot=json!({"version":1,"sequence":0,"nodes":[
        {"id":"game","class_name":"DataModel","name":"game"},
        {"id":"p","class_name":"Folder","name":"Probe","parent":"game","attributes_known":true,"attributes":{"score":0}}
    ]});
    let schema = Schema {version:3,flags:0,enums:vec![],classes:vec![],properties:vec![],events:vec![],strings:vec![],names:vec![],lr_types:vec![],parent_property_id:0,decoded_bytes:0};
    let context=ProjectionContext::new(&schema,HashMap::new()).unwrap();
    let mut store=WorldStore::from_snapshot(&snapshot).unwrap();
    let view=SharedWorldView::projected(store.view(),context.clone());
    let mut session=Session::new();
    session.request_value_with_world(&json!({"op":"init","memory_mb":32,"snapshot":snapshot}),Some(&view)).unwrap();
    command(&mut session,json!({"op":"execute","source":"count=0; game.Probe:GetAttributeChangedSignal('score'):Connect(function() count+=1 end)"}));
    for sequence in 1..=2 {
        let delta=json!({"version":1,"delta":true,"sequence":sequence,"actions":[
            {"kind":"attribute","id":"p","sequence":sequence,"attribute_update":{"name":"score","known":true,"value":sequence}}
        ]});
        store.apply_delta(&delta).unwrap();
        let current=SharedWorldView::projected(store.view(),context.clone());
        let reply=session.request_value_with_world(&json!({"op":"update","delta":delta,"defer_script_step":sequence==1}),Some(&current)).unwrap();
        assert_eq!(reply["ok"],true,"{reply}");
        let vm=session.vm.as_ref().unwrap();
        assert_eq!(vm.lua.load("return game.Probe:GetAttribute('score')").eval::<i32>().unwrap(),sequence);
        assert_eq!(vm.authored_environment.get::<i32>("count").unwrap(),if sequence==1 {0} else {2});
        assert_eq!(reply["script_step_deferred"]==true,sequence==1);
    }
    assert!(session.vm.as_ref().unwrap().deferred_receipts.is_empty());
    assert_eq!(view.lookup_node("p").unwrap().raw().metadata_field("attributes","score"),Some(json!(0)));
}

fn command(session: &mut Session, request: Json) -> Json {
    serde_json::from_slice(
        &session
            .request(&serde_json::to_vec(&request).unwrap())
            .unwrap(),
    )
    .unwrap()
}

#[test]
fn counted_json_limits_match_wire_bytes_including_escaping_and_unicode() {
    for value in [json!(null), json!({}), json!([1, -0.0, 1.234567890123]),
        json!({"quoted\"key":"line\n\t\u{0}slash\\ and unicode \u{1f600}","array":[true,false,null]})] {
        let encoded = serde_json::to_vec(&value).unwrap();
        assert!(json_fits(&value, encoded.len()));
        assert!(!json_fits(&value, encoded.len() - 1));
    }
    assert!(!json_fits(&json!({"ok":true,"values":["x".repeat(MAX_RESULT)]}), MAX_RESULT));
}

#[test]
fn direct_requests_keep_the_byte_parsers_nesting_limit() {
    for object in [false, true] {
        for depth in 124..=130 {
            let mut value = Json::Null;
            for _ in 0..depth {
                value = if object { json!({"nested":value}) } else { json!([value]) };
            }
            let wire = serde_json::to_vec(&value).unwrap();
            let accepted = serde_json::from_slice::<Json>(&wire).is_ok();
            assert_eq!(json_parser_depth(&value, 128), accepted, "depth={depth}, object={object}");
            if !accepted {
                let error = Session::new().request_value_with_world(&value, None).unwrap_err();
                assert!(error.contains("recursion limit exceeded"));
            }
        }
    }
}

#[test]
fn direct_and_byte_requests_return_the_same_values_and_preserve_session_state() {
    let mut direct = Session::new();
    let mut wire = Session::new();
    for request in [
        json!({"op":"init","snapshot":empty_snapshot("direct-request-test"),"memory_mb":16}),
        json!({"op":"execute","source":"shared.total=7; return shared.total, nil, {yes=true, n=1.25}, Vector3.new(1,2,3)"}),
        json!({"op":"execute","source":"shared.total+=5; return shared.total, 'line\\nquote\\\"'"}),
        json!({"op":"execute","source":"error('ordinary script failure')"}),
        json!({"op":"execute","source":"return shared.total"}),
    ] {
        let a = direct.request_value_with_world(&request, None).unwrap();
        let b = command(&mut wire, request);
        for field in ["ok", "values", "error", "persistent"] {
            assert_eq!(a.get(field), b.get(field), "{field}: direct={a}; wire={b}");
        }
    }
}

#[test]
fn rendered_chat_bubbles_track_parts_and_respect_limits() {
    let mut session = Session::new();
    let init = command(&mut session, json!({"op":"init","snapshot":empty_snapshot("bubble"),"memory_mb":16}));
    assert_eq!(init["ok"], true, "{init}");
    let mut render = |source: &str| {
        let ran = command(&mut session, json!({"op":"execute","source":source}));
        assert_eq!(ran["ok"], true, "{ran}");
        let result = command(&mut session, json!({"op":"render","parts":false}));
        result["frame"]["gui"].clone()
    };
    let gui = render(r#"
        workspace.CurrentCamera.CFrame = CFrame.new()
        target = Instance.new("Part", workspace)
        target.Anchored = true
        target.Position = Vector3.new(0,0,-12)
        chat = game:GetService("TextChatService")
        chat.BubbleChatConfiguration.MaxBubbles = 1
        chat:DisplayBubble(target, "first")
        chat:DisplayBubble(target, "second")
    "#);
    assert_eq!(gui[0]["text"], "second", "{gui}");
    assert_eq!(gui.as_array().unwrap().len(), 1);
    let moved = render("target.Position = Vector3.new(2,0,-12)");
    assert!(moved[0]["box"][0].as_f64().unwrap() > gui[0]["box"][0].as_f64().unwrap());
    assert_eq!(render("target.Position = Vector3.new(0,0,12)"), json!([]));
    assert_eq!(render("target.Position = Vector3.new(0,0,-12); target.Parent = nil"), json!([]));
    let far = render("target.Parent = workspace; target.Position = Vector3.new(0,0,-60)");
    assert_eq!(far[0]["text"], "…");
    assert_eq!(render("chat.BubbleChatConfiguration.MaxDistance = 20"), json!([]));
    let styled = render(r#"
        local avatar = Instance.new("Model", workspace)
        target.Name = "HumanoidRootPart"
        target.Parent = avatar
        target.Position = Vector3.new(0,0,-12)
        chat.OnBubbleAdded = function()
            local props = Instance.new("BubbleChatMessageProperties")
            props.TextSize = 24
            props.FontFace = Font.fromEnum(Enum.Font.Code)
            Instance.new("UICorner", props).CornerRadius = UDim.new(0, 4)
            return props
        end
        chat:DisplayBubble(avatar, "<b>avatar</b>\nsecond line")
    "#);
    assert_eq!(styled[0]["contentText"], "avatar\nsecond line");
    assert!(styled[0]["richRuns"].is_array());
    assert_eq!(styled[0]["cornerRadius"].as_f64(), Some(4.));
    assert!(styled[0]["fontFace"]["family"].as_str().unwrap().contains("Inconsolata"));
    assert!(styled[0]["box"][3].as_f64().unwrap() >= 60.);
    assert_eq!(styled[0]["textSize"].as_f64(), Some(24.));
    let small = render("chat.BubbleChatConfiguration.MinimizeDistance = 5");
    assert_eq!(small[0]["text"], "…");
    assert!(small[0].get("richRuns").is_none() && small[0].get("contentText").is_none());
    assert_eq!(render("target:Destroy()"), json!([]));
}

#[test]
fn drawings_persist_across_response_drain_and_repeated_render() {
    let mut session = Session::new();
    let initialized = command(
        &mut session,
        json!({"op":"init","snapshot":empty_snapshot("drawings-fixture"),"memory_mb":16}),
    );
    assert_eq!(initialized["ok"], true, "{initialized}");
    let executed = command(
        &mut session,
        json!({"op":"execute","source":"mark = Drawing.new('Circle'); mark.Visible = true; mark.Position = Vector2.new(20,30); mark.Radius = 8"}),
    );
    assert_eq!(executed["ok"], true, "{executed}");
    for _ in 0..2 {
        let rendered = command(&mut session, json!({"op":"render"}));
        assert_eq!(rendered["ok"], true, "{rendered}");
        assert_eq!(
            rendered["frame"]["drawings"].as_array().unwrap().len(),
            1,
            "{rendered}"
        );
        let polled = command(&mut session, json!({"op":"poll"}));
        assert!(
            polled.get("drawing_scene").is_none(),
            "render data leaked into effects: {polled}"
        );
    }
    let removed = command(
        &mut session,
        json!({"op":"execute","source":"mark:Remove()"}),
    );
    assert_eq!(removed["ok"], true, "{removed}");
    let rendered = command(&mut session, json!({"op":"render"}));
    assert!(
        rendered["frame"]["drawings"].as_array().unwrap().is_empty(),
        "{rendered}"
    );
}

#[test]
fn text_service_reply_reaches_the_waiting_persistent_job() {
    let mut snapshot = empty_snapshot("text-fixture");
    snapshot["services"]["TextService"] = json!("text");
    snapshot["nodes"].as_array_mut().unwrap().push(json!({"id":"text","class_name":"TextService","name":"TextService","parent":"game","properties":{}}));
    let mut session = Session::new();
    let initialized = command(
        &mut session,
        json!({"op":"init","snapshot":snapshot,"memory_mb":16}),
    );
    assert_eq!(initialized["ok"], true, "{initialized}");
    let executed = command(
        &mut session,
        json!({"op":"execute","source":"local family = game:GetService('TextService'):GetFamilyInfoAsync('rbxasset://fonts/families/Test.json'); return family.Name, #family.Faces"}),
    );
    assert_eq!(executed["completed"], false, "{executed}");
    let request = &executed["text_service_requests"][0];
    let id = request["request_id"].as_u64().unwrap();
    assert_eq!(
        executed["active_text_service_requests"],
        json!([id]),
        "{executed}"
    );
    let completed = command(
        &mut session,
        json!({"op":"poll","text_service_responses":[{"request_id":id,"result":{"Name":"Fixture font","Faces":[{"Name":"Regular","Weight":400,"Style":0}]}}]}),
    );
    let jobs = completed["completed_jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 1, "{completed}");
    assert_eq!(jobs[0]["job_id"], executed["job_id"], "{completed}");
    assert_eq!(
        jobs[0]["values"],
        json!(["Fixture font", 1.0]),
        "{completed}"
    );
    assert_eq!(
        completed["active_text_service_requests"],
        json!([]),
        "{completed}"
    );
}

#[test]
fn interaction_effects_require_received_signature_and_keep_local_signals() {
    let mut snapshot = empty_snapshot("interaction-fixture");
    snapshot["class_event_signatures"] =
        json!({"ProximityPrompt":{"TriggeredActionReplicated":[28],"TriggerEndedActionReplicated":[28]}});
    snapshot["nodes"].as_array_mut().unwrap().extend([
        json!({"id":"prompt","class_name":"ProximityPrompt","name":"Prompt","parent":"workspace","properties":{},"received_creation_complete":true,"server_owned":true}),
        json!({"id":"a","class_name":"Part","name":"A","parent":"workspace","properties":{},"server_owned":true}),
        json!({"id":"b","class_name":"Part","name":"B","parent":"workspace","properties":{},"server_owned":true}),
    ]);
    let mut session = Session::new();
    let initialized = command(
        &mut session,
        json!({"op":"init","snapshot":snapshot,"memory_mb":16}),
    );
    assert_eq!(initialized["ok"], true, "{initialized}");
    let fired = command(
        &mut session,
        json!({"op":"execute","source":"touches=0; prompt_events={}; workspace.Prompt.Triggered:Connect(function() table.insert(prompt_events,'triggered') end); workspace.Prompt.TriggerEnded:Connect(function() table.insert(prompt_events,'ended') end); workspace.A.Touched:Connect(function(other) assert(other==workspace.B); touches+=1 end); fireproximityprompt(workspace.Prompt); firetouchinterest(workspace.A,workspace.B,false)"}),
    );
    assert_eq!(fired["ok"], true, "{fired}");
    assert_eq!(
        fired["remote_server_events"],
        json!([
            {"node":"prompt","event":"TriggeredActionReplicated","argument_types":[28],"arguments":[{"$ref":null}]},
            {"node":"prompt","event":"TriggerEndedActionReplicated","argument_types":[28],"arguments":[{"$ref":null}]},
            {"touch":{"first":"a","second":"b","began":true}}
        ])
    );
    let checked = command(
        &mut session,
        json!({"op":"execute","source":"assert(touches==1); assert(#prompt_events==2 and prompt_events[1]=='triggered' and prompt_events[2]=='ended'); assert(not pcall(firetouchinterest,workspace.A,workspace.B,2)); local localPrompt=Instance.new('ProximityPrompt'); fireproximityprompt(localPrompt); return true"}),
    );
    assert_eq!(checked["ok"], true, "{checked}");
    assert_eq!(checked["remote_server_events"], json!([]));
    session.vm.as_mut().unwrap().world.borrow_mut().snapshot["class_event_signatures"] = json!({});
    let rejected = command(
        &mut session,
        json!({"op":"execute","source":"return pcall(fireproximityprompt,workspace.Prompt)"}),
    );
    assert_eq!(rejected["values"][0], false, "{rejected}");
    assert_eq!(rejected["remote_server_events"], json!([]));
}

#[test]
fn fireclickdetector_fires_local_mouse_signals_without_parenting_the_detector() {
    let mut session = Session::new();
    let mut snapshot = empty_snapshot("clickdetector-fixture");
    snapshot["local_player"] = json!("player");
    snapshot["services"]["Players"] = json!("players");
    snapshot["nodes"].as_array_mut().unwrap().extend([
        json!({"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{"LocalPlayer":{"$ref":"player"}},"server_owned":true}),
        json!({"id":"player","class_name":"Player","name":"LocalPlayer","parent":"players","properties":{},"server_owned":true}),
    ]);
    let initialized = command(
        &mut session,
        json!({"op":"init","snapshot":snapshot,"memory_mb":16}),
    );
    assert_eq!(initialized["ok"], true, "{initialized}");
    let fired = command(&mut session, json!({"op":"execute","source":r#"
        local detector = Instance.new("ClickDetector")
        local clicked = false
        detector.MouseClick:Once(function(player)
            clicked = player == game.Players.LocalPlayer
        end)
        fireclickdetector(detector)
        task.wait()
        assert(detector.Parent == nil)
        assert(clicked, "MouseClick listener was not resumed")

        local events = {}
        detector.MouseClick:Connect(function() events.MouseClick = true end)
        detector.RightMouseClick:Connect(function() events.RightMouseClick = true end)
        detector.MouseHoverEnter:Connect(function() events.MouseHoverEnter = true end)
        detector.MouseHoverLeave:Connect(function() events.MouseHoverLeave = true end)
        for _, name in ipairs({"MouseClick", "RightMouseClick", "MouseHoverEnter", "MouseHoverLeave"}) do
            fireclickdetector(detector, 0, name)
            task.wait()
        end
        for _, name in ipairs({"MouseClick", "RightMouseClick", "MouseHoverEnter", "MouseHoverLeave"}) do
            assert(events[name], "listener did not fire for " .. name)
        end
        return true
    "#}));
    assert_eq!(fired["ok"], true, "{fired}");
    assert_eq!(fired["remote_server_events"], json!([]), "{fired}");
    let job_id = fired["job_id"].as_u64().unwrap();
    let completion = |reply: &Json| {
        reply["completed_jobs"].as_array().and_then(|rows| {
            rows.iter().find(|row| row["job_id"].as_u64() == Some(job_id)).cloned()
        })
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut finished = completion(&fired);
    while finished.is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
        let reply = command(&mut session, json!({"op":"poll","timeout_ms":10}));
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(reply["remote_server_events"], json!([]), "{reply}");
        finished = completion(&reply);
    }
    let finished = finished.expect("click detector job did not finish its authored waits");
    assert_eq!(finished["ok"], true, "{finished}");
    assert_eq!(finished["values"], json!([true]), "{finished}");
}

#[test]
fn proximity_prompt_hold_is_waited_out_before_the_trigger_replicates() {
    let mut snapshot = empty_snapshot("prompt-hold-fixture");
    snapshot["class_event_signatures"] = json!({"ProximityPrompt":{"TriggeredActionReplicated":[28],"TriggerEndedActionReplicated":[28]}});
    snapshot["nodes"].as_array_mut().unwrap().push(json!({
        "id":"prompt","class_name":"ProximityPrompt","name":"Prompt","parent":"workspace",
        "received_creation_complete":true,"properties":{"HoldDuration":0.06},"server_owned":true
    }));
    let mut session = Session::new();
    let initialized = command(&mut session, json!({"op":"init","snapshot":snapshot,"memory_mb":16}));
    assert_eq!(initialized["ok"], true, "{initialized}");
    let started = command(&mut session, json!({"op":"execute","source":r#"
        prompt_events={}
        workspace.Prompt.PromptButtonHoldBegan:Connect(function() table.insert(prompt_events,'begin') end)
        workspace.Prompt.PromptButtonHoldEnded:Connect(function() table.insert(prompt_events,'hold-ended') end)
        workspace.Prompt.Triggered:Connect(function() table.insert(prompt_events,'triggered') end)
        workspace.Prompt.TriggerEnded:Connect(function() table.insert(prompt_events,'ended') end)
        task.spawn(function() fireproximityprompt(workspace.Prompt); prompt_done=true end)
    "#}));
    assert_eq!(started["ok"], true, "{started}");
    assert_eq!(started["remote_server_events"], json!([]), "must not report a trigger before its hold completes");
    std::thread::sleep(std::time::Duration::from_millis(25));
    let waiting = command(&mut session, json!({"op":"poll","timeout_ms":10}));
    assert_eq!(waiting["remote_server_events"], json!([]), "{waiting}");
    std::thread::sleep(std::time::Duration::from_millis(60));
    let completed = command(&mut session, json!({"op":"poll","timeout_ms":10}));
    assert_eq!(completed["remote_server_events"], json!([
        {"node":"prompt","event":"TriggeredActionReplicated","argument_types":[28],"arguments":[{"$ref":null}]},
        {"node":"prompt","event":"TriggerEndedActionReplicated","argument_types":[28],"arguments":[{"$ref":null}]}
    ]), "{completed}");
    let checked = command(&mut session, json!({"op":"execute","source":"assert(prompt_done); return table.concat(prompt_events, ',')"}));
    // The hold is waited out without pressing the button: no hold signals.
    assert_eq!(checked["values"], json!(["triggered,ended"]), "{checked}");
    assert_eq!(checked["remote_server_events"], json!([]), "the local signal result is not a server acknowledgement");
}

#[test]
fn compiler_owned_program_uses_bounded_vm_and_current_context() {
    let bytes = include_bytes!("../../../tests/fixtures/luau-v9/calculation.luac");
    let result =
        run_program_bytes(bytes, &[2., 5.], "00000000-0000-4000-8000-000000000001").unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["values"], json!([8 ^ 0x1234, "owned-v9"]));
    assert_eq!(result["runtime_protected_integrity"]["failures"], 0);
    assert!(
        result["runtime_protected_integrity"]["constructions"]
            .as_u64()
            .unwrap()
            > 0
    );
    let context = include_bytes!("../../../tests/fixtures/luau-session-context/source.luac");
    for suffix in [1, 2] {
        let job = format!("00000000-0000-4000-8000-{suffix:012}");
        let result = run_program_bytes(context, &[7., 11.], &job).unwrap();
        assert_eq!(result["values"], json!([job, false, 7, 11]), "{result}");
    }
}

#[test]
fn program_context_has_no_authored_io_capabilities() {
    let bytes=mlua::chunk::Compiler::new().compile(b"return request==nil, readfile==nil, loadstring==nil, debug==nil, setclipboard==nil, game:FindService('HttpService')==nil").unwrap();
    let result =
        run_program_bytes(&bytes, &[1., 2.], "00000000-0000-4000-8000-000000000001").unwrap();
    assert_eq!(
        result["values"],
        json!([true, true, true, true, true, true]),
        "{result}"
    );
    assert!(run_program_bytes(&bytes, &[1., 2.], "unissued-session").is_err());
    assert!(run_program_bytes(
        &bytes,
        &[f64::NAN, 2.],
        "00000000-0000-4000-8000-000000000001"
    )
    .is_err());
}

#[test]
fn verified_program_has_seeded_random_and_session_local_globals() {
    let bytes = mlua::chunk::Compiler::new()
        .compile(br#"
            local a, b = ...
            program_seed = a + b
            local random = Random.new(program_seed)
            local copy = random:Clone()
            local draw = random:NextInteger(1, 2147483647)
            assert(draw == copy:NextInteger(1, 2147483647))
            assert(not pcall(function() Random.new = function() end end))
            return draw, game.JobId, typeof(random),
                DateTime == nil, request == nil, loadstring == nil
        "#)
        .unwrap();
    let first = run_program_bytes(&bytes, &[2., 5.], "00000000-0000-4000-8000-000000000001").unwrap();
    let second = run_program_bytes(&bytes, &[7., 11.], "00000000-0000-4000-8000-000000000002").unwrap();
    for (result, job) in [(&first, "00000000-0000-4000-8000-000000000001"), (&second, "00000000-0000-4000-8000-000000000002")] {
        assert_eq!(result["ok"], true, "{result}");
        let values = result["values"].as_array().unwrap();
        assert!((1..=2_147_483_647).contains(&values[0].as_i64().unwrap()));
        assert_eq!(&values[1..], &[json!(job), json!("Random"), json!(true), json!(true), json!(true)]);
        assert_eq!(result["runtime_protected_integrity"]["failures"], 0);
    }
    assert_ne!(first["values"][0], second["values"][0]);
}

#[test]
fn request_requires_init_and_retains_a_single_vm() {
    let mut session = Session::new();
    assert!(session.request(br#"{"op":"poll"}"#).is_err());
    let init = serde_json::to_vec(
        &json!({"op":"init","snapshot":empty_snapshot("offline-fixture-session"),"memory_mb":16}),
    )
    .unwrap();
    let result: Json = serde_json::from_slice(&session.request(&init).unwrap()).unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert!(session.request(&init).is_err());
    let result: Json = serde_json::from_slice(
        &session
            .request(br#"{"op":"execute","source":"error('deadline is just text')"}"#)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(result["ok"], false, "{result}");
    assert_eq!(result["timed_out"], false, "{result}");
    let result: Json = serde_json::from_slice(
        &session
            .request(br#"{"op":"execute","source":"return 6 * 7"}"#)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["values"][0].as_f64(), Some(42.));
}

#[test]
fn reentrancy_depth_matches_roblox_for_task_defer_and_events() {
    // All expectations checked on a Roblox server (2 Dec 2026): one depth counts deferred
    // resumptions from task.defer and from events alike; task.spawn and coroutines run at
    // their caller's depth; a thread woken from task.wait starts again at 0. Past 80,
    // task.defer logs a MessageError (no ScriptContext.Error) and returns its thread
    // unscheduled, and an event's handlers are dropped.
    let mut session = Session::new();
    command(&mut session, json!({"op":"init","memory_mb":64,"snapshot":{
        "version":1,"sequence":0,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"log","class_name":"LogService","name":"LogService","parent":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"}
        ]}}));
    let result = command(&mut session, json!({"op":"execute","source":r#"
        r = {msgs = {}}
        game:GetService('LogService').MessageOut:Connect(function(m, t)
            if m:find('re%-entrancy') then table.insert(r.msgs, t.Name .. '|' .. m) end
        end)
        -- plain defer chain
        local d = 0
        local function step()
            d += 1
            if d == 80 then
                local th = task.defer(step)
                r.ret = typeof(th) .. ':' .. coroutine.status(th)
                r.after = true
                return
            end
            task.defer(step)
        end
        task.defer(step)
        -- 50 nested event deliveries, then a defer chain: 31 more
        local be = Instance.new('BindableEvent')
        local n, d2 = 0, 0
        local function step2() d2 += 1; task.defer(step2) end
        be.Event:Connect(function() n += 1; if n < 50 then be:Fire() else step2() end end)
        be:Fire()
        -- defer and task.spawn alternating: spawn keeps the depth
        local d3 = 0
        local function step3()
            d3 += 1
            if d3 > 300 then return end
            if d3 % 2 == 0 then task.spawn(step3) else task.defer(step3) end
        end
        task.defer(step3)
        -- a wait in between resets the depth
        local d4 = 0
        local function step4() d4 += 1; if d4 > 120 then return end; task.wait(); task.defer(step4) end
        task.defer(step4)
        function results() return d, d2, n, d3, d4, r.ret, r.after, #r.msgs, r.msgs[1] end
    "#}));
    assert_eq!(result["ok"], true, "{result}");
    for _ in 0..200 { command(&mut session, json!({"op":"poll","timeout_ms":10})); }
    let result = command(&mut session, json!({"op":"execute","source":"return results()"}));
    let values = &result["values"];
    assert_eq!(values[0].as_f64(), Some(80.0), "{result}");
    assert_eq!(values[1].as_f64(), Some(31.0), "{result}");
    assert_eq!(values[2].as_f64(), Some(50.0), "{result}");
    assert_eq!(values[3].as_f64(), Some(159.0), "{result}");
    assert_eq!(values[4].as_f64(), Some(121.0), "{result}");
    assert_eq!(values[5], "thread:suspended", "{result}");
    assert_eq!(values[6], true, "{result}");
    assert_eq!(values[7].as_f64(), Some(3.0), "{result}");
    let message = values[8].as_str().unwrap();
    assert!(message.starts_with("MessageError|Maximum re-entrancy depth (80) exceeded calling task.defer\n    Stack Begin\n    Script '"), "{message}");
    assert!(message.ends_with("- function step\n    Stack End"), "{message}");
}

#[test]
fn deferred_callbacks_have_no_queue_limit() {
    // Roblox (checked) runs 200,000 task.defer calls and 300,000 deferred handler
    // deliveries at one resumption point; Rove once failed past 16,384 queued tasks.
    let mut session = Session::new();
    command(&mut session, json!({"op":"init","memory_mb":256,"snapshot":{
        "version":1,"sequence":0,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"}
        ]}}));
    let result = command(&mut session, json!({"op":"execute","source":r#"
        ran, handled = 0, 0
        for i = 1, 40000 do task.defer(function() ran += 1 end) end
        local be = Instance.new('BindableEvent')
        be.Event:Connect(function() handled += 1 end)
        for i = 1, 20000 do be:Fire(i) end
    "#,"resume_across_frames":true}));
    assert_eq!(result["ok"], true, "{result}");
    for _ in 0..400 {
        command(&mut session, json!({"op":"poll","timeout_ms":20}));
        let done = command(&mut session, json!({"op":"execute","source":"return ran == 40000 and handled == 20000"}));
        if done["values"][0] == true {
            return;
        }
    }
    panic!("deferred work did not finish");
}

#[test]
fn loggers_and_prompt_holds_answer_as_roblox_does() {
    // Roblox (checked): GetLogger hands out one Logger per name whose writes
    // reach LogService and its own MessageOut; a client's InputHoldBegin on
    // a prompt without a HoldDuration triggers it, and InputHoldEnd ends it.
    let mut session = Session::new();
    command(&mut session, json!({"op":"init","memory_mb":64,"snapshot":{
        "version":1,"sequence":0,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"log","class_name":"LogService","name":"LogService","parent":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"}
        ]}}));
    let result = command(&mut session, json!({"op":"execute","source":r#"
        r = {}
        local logs = game:GetService('LogService')
        logs.MessageOut:Connect(function(m, t) if m:find('lgr') then table.insert(r, 'log|' .. t.Name .. '|' .. m) end end)
        local logger = logs:GetLogger('nb')
        logger.MessageOut:Connect(function(m, t, c) table.insert(r, 'logger|' .. t.Name .. '|' .. m .. '|' .. typeof(c)) end)
        assert(rawequal(logger, logs:GetLogger('nb')) and typeof(logger) == 'Object')
        assert(logger:GetLogger('sub').FullPath == 'nb.sub')
        assert(select(2, pcall(logs.GetLogger, logs, '')) == 'Logger name cannot be empty')
        logger:Warn('lgr-warn')
        logger:Error('lgr-err')
        local prompt = Instance.new('ProximityPrompt', Instance.new('Part', workspace))
        prompt.HoldDuration = 0
        prompt.Triggered:Connect(function() table.insert(r, 'Triggered') end)
        prompt.TriggerEnded:Connect(function() table.insert(r, 'TriggerEnded') end)
        prompt:InputHoldBegin()
        prompt:InputHoldBegin()
        prompt:InputHoldEnd()
        prompt:InputHoldEnd()
        function results() table.sort(r) return table.concat(r, ',') end
    "#}));
    assert_eq!(result["ok"], true, "{result}");
    for _ in 0..20 { command(&mut session, json!({"op":"poll","timeout_ms":10})); }
    let result = command(&mut session, json!({"op":"execute","source":"return results()"}));
    assert_eq!(
        result["values"][0],
        "TriggerEnded,Triggered,logger|MessageError|lgr-err|table,logger|MessageWarning|lgr-warn|table,log|MessageError|lgr-err,log|MessageWarning|lgr-warn",
        "{result}"
    );
}

#[test]
fn local_rig_churn_sweeps_unreachable_nodes_early_and_preserves_held_handles() {
    let mut session = Session::new();
    command(&mut session, json!({"op":"init","memory_mb":64,"snapshot":{
        "version":1,"sequence":0,"services":{"Workspace":"ws"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}}
        ]}}));
    let vm = session.vm.as_mut().unwrap();
    vm.lua.load(r#"
        local template=Instance.new("Model")
        for i=1,64 do
            local p=Instance.new("Part",template)
            p.Name="Limb"..tostring(i)
        end
        function churn(n)
            for i=1,n do
                local r=template:Clone()
                held=held or r.Limb1
                r:Destroy()
            end
        end
        churn(8)
    "#).exec().unwrap();
    let base = Instant::now();
    vm.last_destroyed_sweep=base;
    vm.lua.gc_collect().unwrap();
    vm.forget_unreachable_destroyed(base+Duration::from_secs(1));
    assert_eq!(vm.destroyed_forgotten,0);
    vm.lua.load("churn(56)").exec().unwrap();
    vm.lua.gc_collect().unwrap();
    vm.forget_unreachable_destroyed(base+Duration::from_secs(2));
    assert_eq!(vm.destroyed_forgotten,64*65-1);
    vm.lua.load("assert(held.Name=='Limb1' and not held.Parent); churn(1)").exec().unwrap();
    vm.lua.gc_collect().unwrap();
    vm.forget_unreachable_destroyed(base+Duration::from_secs(3));
    assert_eq!(vm.destroyed_forgotten,64*65-1);
    vm.forget_unreachable_destroyed(base+Duration::from_secs(8));
    assert_eq!(vm.destroyed_forgotten,65*65-1);
}

#[test]
fn destroyed_instances_nothing_references_are_forgotten_over_a_long_session() {
    // A server that loads and removes a map every round (MM2, Natural Disaster
    // Survival) used to leave every removed instance in the world for the rest
    // of the session, so the map and order grew by thousands of records a
    // minute and every full scan of them grew with the session.
    let mut session = Session::new();
    command(&mut session, json!({"op":"init","memory_mb":64,"snapshot":{
        "version":1,"sequence":0,"services":{"Workspace":"ws"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
            {"id":"lobby","class_name":"Part","name":"Lobby","parent":"ws","properties":{}}
        ]}}));
    let baseline = session.vm.as_ref().unwrap().world.borrow().nodes.len();
    let mut sequence = 0u64;
    // Each action takes the next sequence; the envelope carries the last.
    let mut update = |session: &mut Session, actions: Vec<Json>| {
        let actions: Vec<Json> = actions.into_iter().map(|mut action| {
            sequence += 1;
            action["sequence"] = json!(sequence);
            action
        }).collect();
        let vm = session.vm.as_mut().unwrap();
        // Let the once-a-second pass and the sweep run on this pump.
        vm.last_prune = Instant::now() - Duration::from_secs(10);
        vm.last_destroyed_sweep = Instant::now() - Duration::from_secs(10);
        let reply = command(session, json!({"op":"update","timeout_ms":50,"delta":
            {"version":1,"delta":true,"sequence":sequence,"actions":actions}}));
        assert_eq!(reply["ok"], true, "{reply}");
    };
    for round in 0..30 {
        let mut actions = vec![json!({"kind":"create","node":{"id":format!("map{round}"),
            "class_name":"Model","name":"Map","parent":"ws","properties":{}}})];
        for part in 0..50 {
            actions.push(json!({"kind":"create","node":{"id":format!("map{round}_{part}"),
                "class_name":"Part","name":format!("P{part}"),"parent":format!("map{round}"),"properties":{}}}));
        }
        update(&mut session, actions);
        if round == 0 {
            // A script keeps one part of the first map.
            let kept = command(&mut session, json!({"op":"execute","source":"kept = workspace.Map.P7; return #workspace.Map:GetChildren()"}));
            assert_eq!(kept["values"], json!([50.0]), "{kept}");
        }
        update(&mut session, vec![json!({"kind":"destroy","id":format!("map{round}")})]);
        session.vm.as_ref().unwrap().lua.gc_collect().unwrap();
    }
    update(&mut session, vec![]);
    let vm = session.vm.as_ref().unwrap();
    let world = vm.world.borrow();
    // Only the part the script holds is left of 30 maps of 51 instances.
    let maps: Vec<&str> = world.nodes.ids().filter(|id| id.starts_with("map")).collect();
    assert_eq!(maps, ["map0_7"]);
    let ordered: Vec<&str> = world.header_order().filter(|id| id.starts_with("map")).collect();
    assert_eq!(ordered, ["map0_7"]);
    assert!(world.nodes.len() < baseline + 5, "records: {}", world.nodes.len());
    drop(world);
    // The held part reads as a destroyed instance does on Roblox.
    let read = command(&mut session, json!({"op":"execute","source":
        "local maps = 0 for _, c in workspace:GetChildren() do if c.Name == 'Map' then maps += 1 end end
         return kept.Name, kept.Parent == nil, maps, workspace.Lobby.Name"}));
    assert_eq!(read["values"], json!(["P7", true, 0.0, "Lobby"]), "{read}");
    // An id the server sends again (streamed back in) is a new instance.
    update(&mut session, vec![json!({"kind":"create","node":{"id":"map3",
        "class_name":"Model","name":"Again","parent":"ws","properties":{}}})]);
    let again = command(&mut session, json!({"op":"execute","source":
        "return workspace.Again.Parent == workspace, #workspace.Again:GetChildren(), workspace:FindFirstChild('Map') == nil"}));
    assert_eq!(again["values"], json!([true, 0.0, true]), "{again}");
}

/// fireclickdetector on a server ClickDetector sends each event as the action
/// a Roblox server reads from MouseActionReplicated (checked on a live server,
/// 9 Dec 2026: 0 MouseClick, 1 MouseHoverEnter, 2 MouseHoverLeave, 3 RightMouseClick).
#[test]
fn fireclickdetector_sends_each_mouse_event_as_its_server_action() {
    let mut snapshot = empty_snapshot("click-actions-fixture");
    snapshot["class_event_signatures"] = json!({"ClickDetector":{"MouseActionReplicated":[28,10]}});
    snapshot["nodes"].as_array_mut().unwrap().extend([
        json!({"id":"part","class_name":"Part","name":"P","parent":"workspace","properties":{},"server_owned":true}),
        json!({"id":"cd","class_name":"ClickDetector","name":"ClickDetector","parent":"part","properties":{},"received_creation_complete":true,"server_owned":true}),
    ]);
    let mut session = Session::new();
    let initialized = command(&mut session, json!({"op":"init","snapshot":snapshot,"memory_mb":16}));
    assert_eq!(initialized["ok"], true, "{initialized}");
    let fired = command(&mut session, json!({"op":"execute","source":r#"
        local cd = workspace.P.ClickDetector
        fireclickdetector(cd)
        fireclickdetector(cd, 0, "RightMouseClick")
        fireclickdetector(cd, 0, "MouseHoverEnter")
        fireclickdetector(cd, 0, "MouseHoverLeave")
    "#}));
    assert_eq!(fired["ok"], true, "{fired}");
    let actions: Vec<_> = fired["remote_server_events"].as_array().unwrap().iter()
        .map(|row| (row["event"].clone(), row["arguments"][1].clone())).collect();
    assert_eq!(actions, vec![
        (json!("MouseActionReplicated"), json!(0)),
        (json!("MouseActionReplicated"), json!(3)),
        (json!("MouseActionReplicated"), json!(1)),
        (json!("MouseActionReplicated"), json!(2)),
    ]);
}
