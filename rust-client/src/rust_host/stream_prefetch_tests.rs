use super::{scheduler, world};
use crate::stream_prefetch::Prefetch;
use mlua::Lua;
use serde_json::json;
use std::{
    cell::RefCell,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

#[test]
fn workspace_settings_prefer_received_values_then_typed_host_data_then_defaults() {
    let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&json!({
        "version":1, "sequence":1, "services":{"Workspace":"w"},
        "client_api":{"workspaceSettings":{
            "InsertPoint":{"$vector3":[1,2,3]},
            "AvatarUnificationMode":"Enabled",
            "AuthorityMode":"Server",
            "NextGenerationPhysicsSolver":{"$enum":{"type":"RolloutState","value":2}},
            "PredictiveStreamingMode":2,
            "StreamOutBehavior":{"$enum":{"type":"StreamOutBehavior","name":"LowMemory","value":1}}
        }},
        "nodes":[
            {"id":"game","name":"game","class_name":"DataModel","parent":null,"properties":{}},
            {"id":"w","name":"Workspace","class_name":"Workspace","parent":"game","properties":{}}
        ]
    }), None).unwrap()));
    let lua = Lua::new();
    super::install_bindings(&lua, &ctx).unwrap();
    lua.load(r#"
        assert(workspace.AuthorityMode==Enum.AuthorityMode.Server)
        assert(workspace.InsertPoint==Vector3.new(1,2,3))
        assert(not pcall(function() return workspace.AvatarUnificationMode end))
        assert(workspace.NextGenerationPhysicsSolver==Enum.RolloutState.Enabled)
        assert(workspace.PredictiveStreamingMode==Enum.PredictiveStreamingMode.Disabled)
        assert(workspace.StreamOutBehavior==Enum.StreamOutBehavior.LowMemory)
        assert(workspace.ExplorerIconContent==Content.none)
    "#).exec().unwrap();
    world::set_engine_property(&ctx, "w", "StreamOutBehavior",
        json!({"$enum":{"type":"StreamOutBehavior","value":2}}), None).unwrap();
    lua.load("assert(workspace.StreamOutBehavior==Enum.StreamOutBehavior.Opportunistic)").exec().unwrap();
    ctx.borrow_mut().snapshot["client_api"]["workspaceSettings"] = json!({
        "AuthorityMode":{"$enum":{"type":"RolloutState","value":0}},
        "InsertPoint":{"$vector3":[1,2,1e100]},
        "NextGenerationPhysicsSolver":{"name":false,"value":2},
        "PredictiveStreamingMode":{"$enum":{"name":"Enabled","value":2}}
    });
    lua.load(r#"
        assert(workspace.AuthorityMode==Enum.AuthorityMode.Automatic)
        assert(workspace.InsertPoint==Vector3.zero)
        assert(workspace.NextGenerationPhysicsSolver==Enum.RolloutState.Default)
        assert(workspace.PredictiveStreamingMode==Enum.PredictiveStreamingMode.Default)
    "#).exec().unwrap();
    assert!(world::stored_property(&ctx, "w", "AuthorityMode").is_none());
    ctx.borrow_mut().snapshot["client_api"]["workspaceSettings"] = json!({
        "InsertPoint":[-2,3,4],
        "NextGenerationPhysicsSolver":{"name":"Enabled","value":"2"}
    });
    lua.load(r#"
        assert(workspace.InsertPoint==Vector3.new(-2,3,4))
        assert(workspace.NextGenerationPhysicsSolver==Enum.RolloutState.Default)
    "#).exec().unwrap();
}

#[test]
fn workspace_host_physics_drives_motion_and_respects_overrides() {
    let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&json!({
        "version":1, "sequence":1, "services":{"Workspace":"w"},
        "client_api":{"workspaceSettings":{
            "Gravity":60, "GlobalWind":{"$vector3":[3,0,-4]},
            "AirDensity":0.01, "AirTurbulenceIntensity":0.25,
            "FallHeightEnabled":false, "FallenPartsDestroyHeight":-120
        }},
        "nodes":[
            {"id":"game","name":"game","class_name":"DataModel","parent":null,"properties":{}},
            {"id":"w","name":"Workspace","class_name":"Workspace","parent":"game",
             "properties":{"AirTurbulenceIntensity":0.5}}
        ]
    }), None).unwrap()));
    let lua = Lua::new();
    super::install_bindings(&lua, &ctx).unwrap();
    lua.load(r#"
        assert(workspace.Gravity==60 and workspace.AirTurbulenceIntensity==.5)
        assert(not workspace.FallHeightEnabled and workspace.FallenPartsDestroyHeight==-120)
        assert(workspace.GlobalWind==Vector3.new(3,0,-4))
        assert(math.abs(workspace.AirDensity-.01)<1e-6)
        local p=Instance.new("Part", workspace)
        p.Position=Vector3.new(0,50,0)
        workspace:StepPhysics(1/60)
        assert(math.abs(p.AssemblyLinearVelocity.Y+1)<.001, tostring(p.AssemblyLinearVelocity))
        workspace.Gravity=120
        workspace:StepPhysics(1/60)
        assert(math.abs(p.AssemblyLinearVelocity.Y+3)<.001, tostring(p.AssemblyLinearVelocity))
    "#).exec().unwrap();
    assert!(world::stored_property(&ctx,"w","GlobalWind").is_none());
    ctx.borrow_mut().snapshot["client_api"]["workspaceSettings"] = json!({
        "GlobalWind":[25,0,0], "AirDensity":0.01,
        "FluidForces":{"$enum":{"type":"FluidForces","name":"Experimental","value":1}},
        "FallHeightEnabled":false, "FallenPartsDestroyHeight":-120
    });
    lua.load(r#"
        assert(not pcall(function() return workspace.FluidForces end))
        probe=Instance.new("Part",workspace)
        probe.Position=Vector3.new(10,-125,0)
        force=Instance.new("FluidForceSensor",probe)
        assert(force.Force.X>0, "missing wind load")
        workspace:StepPhysics(1/60,{probe})
        assert(probe.Parent==workspace and probe.AssemblyLinearVelocity.X>0)
        probe.EnableFluidForces=false
        assert(force.Force==Vector3.zero)
        probe.EnableFluidForces=true
    "#).exec().unwrap();
    ctx.borrow_mut().snapshot["client_api"]["workspaceSettings"]["FluidForces"] =
        json!({"name":"Default","value":1});
    lua.load("assert(force.Force==Vector3.zero)").exec().unwrap();
    ctx.borrow_mut().snapshot["client_api"]["workspaceSettings"]["FluidForces"] = json!("Experimental");
    lua.load("assert(force.Force.X>0)").exec().unwrap();
    for (mode, enabled) in [
        (json!({"$enum":{"type":"Material","value":1}}), false),
        (json!({"$enum":{"name":"Default","value":1}}), false),
        (json!({"$enum":{"name":"Experimental"}}), true),
        (json!({"$enum":1}), true),
    ] {
        world::set_engine_property(&ctx,"w","FluidForces",mode,None).unwrap();
        assert_eq!(lua.load("return force.Force.X>0").eval::<bool>().unwrap(), enabled);
    }
    world::set_engine_property(&ctx,"w","FluidForces",
        json!({"$enum":{"type":"FluidForces","value":0}}),None).unwrap();
    lua.load(r#"
        assert(force.Force==Vector3.zero)
        workspace.FallHeightEnabled=true
        workspace:StepPhysics(1/60,{probe})
        assert(not probe.Parent)
    "#).exec().unwrap();
    ctx.borrow_mut().snapshot["client_api"]["workspaceSettings"] = json!({
        "GlobalWind":[1,2,1e100], "AirDensity":-1, "FallHeightEnabled":0, "Gravity":0
    });
    lua.load(r#"
        assert(workspace.Gravity==120 and workspace.FallHeightEnabled)
        assert(workspace.GlobalWind==Vector3.zero and math.abs(workspace.AirDensity-.0012)<1e-7)
    "#).exec().unwrap();
}

#[test]
fn streaming_receipts_reconfigure_or_release_pending_lua_requests() {
    let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&json!({
        "version":1,"sequence":0,"local_player":"a","services":{"Players":"p","Workspace":"w"},
        "nodes":[
            {"id":"game","name":"game","class_name":"DataModel"},
            {"id":"w","name":"Workspace","class_name":"Workspace","parent":"game",
             "properties":{"StreamingEnabled":true,"StreamingMinRadius":64}},
            {"id":"p","name":"Players","class_name":"Players","parent":"game"},
            {"id":"a","name":"A","class_name":"Player","parent":"p","properties":{"UserId":1}}
        ]
    }),None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &ctx).unwrap();
    let queue = Arc::new(Prefetch::default());
    lua.set_app_data(queue.clone());
    let now = Instant::now();
    let tick = |ms| {
        let report = scheduler::step(&lua,&sched,now + Duration::from_millis(ms),Duration::from_millis(100));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    };
    lua.load(r#"
        done = 0
        function request()
            task.spawn(function()
                game.Players.LocalPlayer:RequestStreamAroundAsync(Vector3.zero)
                done += 1
            end)
        end
        request()
    "#).exec().unwrap();
    tick(0);
    assert!(queue.active());
    let apply = |delta| world::apply_delta_with_lua(&lua,&ctx,&delta,None).unwrap();
    // An invalid receipt must not wake the waiter or alter its range.
    let invalid = json!({"version":1,"delta":true,"sequence":1,"local_player":null,"actions":[
        {"kind":"set","sequence":1,"id":"w","property":"StreamingEnabled","value":false},
        {"kind":"invalid","sequence":2}
    ]});
    assert!(world::apply_delta_with_lua(&lua, &ctx, &invalid, None).is_err());
    assert!(queue.active());
    apply(json!({"version":1,"delta":true,"sequence":1,"actions":[
        {"kind":"set","sequence":1,"id":"w","fields":{"StreamingMinRadius":192}}
    ]}));
    assert_eq!(queue.service(now,false,false, |_| false),
        Some(rove_client_core::replication_out::stream_prefetch_request([0.;3],192.,0.).unwrap()));
    apply(json!({"version":1,"delta":true,"sequence":2,"actions":[
        {"kind":"set","sequence":2,"id":"w","property":"StreamingEnabled","value":false}
    ]}));
    assert!(!queue.active());
    tick(100);
    lua.load("assert(done == 1)").exec().unwrap();
    apply(json!({"version":1,"delta":true,"sequence":3,"actions":[
        {"kind":"set","sequence":3,"id":"w","property":"StreamingEnabled","value":true}
    ]}));
    lua.load("request()").exec().unwrap();
    tick(200);
    assert!(queue.active());
    apply(json!({"version":1,"delta":true,"sequence":4,"local_player":null,"actions":[]}));
    assert!(!queue.active());
    tick(300);
    lua.load("assert(done == 2)").exec().unwrap();
}

#[test]
fn stream_prefetch_host_updates_resume_waiters_without_listeners() {
    use crate::runtime_owner::Runtime;
    let mut vm = Runtime::new(json!({
        "version":1,"sequence":0,"offline_sandbox":true,"initial_replication_complete":true,
        "local_player":"a","services":{"Players":"p","Workspace":"w"},
        "client_api":{"workspaceSettings":{"StreamingEnabled":true,"StreamingMinRadius":128}},
        "nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"w","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"p","class_name":"Players","name":"Players","parent":"game"},
            {"id":"a","class_name":"Player","name":"A","parent":"p","properties":{"UserId":1}}
        ]
    }),32).unwrap();
    let queue = Arc::new(Prefetch::default());
    vm.with_host_world(|lua, _| {
        lua.set_app_data(queue.clone());
        Ok(())
    }).unwrap().unwrap();
    let now = Instant::now();
    let pos = [12., 3., 45.];
    let short = queue.request(pos, 128., 1., true, now).unwrap();
    let waiting = queue.request(pos, 128., 0., true, now).unwrap();
    let packet = |radius| rove_client_core::replication_out::stream_prefetch_request(pos, radius, 0.).unwrap();
    let poll = |ms| queue.service(now + Duration::from_millis(ms), false, false, |_| false);
    assert_eq!(poll(0), Some(packet(128.)));
    let settings = json!({"workspaceSettings":{"StreamingEnabled":true,"StreamingMinRadius":256}});
    vm.patch_client_data(settings.clone()).unwrap();
    assert_eq!(poll(100), None);
    assert_eq!(poll(200), Some(packet(256.)));
    vm.patch_client_data(settings).unwrap();
    assert_eq!(poll(1100), None);
    assert!(short.done(now + Duration::from_millis(1100)));
    assert!(!waiting.done(now + Duration::from_millis(1100)));
    vm.patch_client_data(json!({"workspaceSettings":{"StreamingEnabled":false}})).unwrap();
    assert!(waiting.done(now) && !queue.active());
    assert_eq!(poll(1300), None);
}

#[test]
fn stream_prefetch_merges_destinations_and_cancels_under_pressure() {
    let q = Prefetch::default();
    let now = Instant::now();
    let a = q.request([32., 12., -4.], 64., 0., false, now).unwrap();
    let b = q.request([32., 12., -4.], 64., 0.25, false, now).unwrap();
    let first = q.service(now, true, false, |_| false).unwrap();
    assert_eq!(
        first,
        rove_client_core::replication_out::stream_prefetch_request([32., 12., -4.], 64., 0.)
            .unwrap()
    );
    let later = now + Duration::from_millis(300);
    assert!(q.service(later, true, false, |_| false).is_none());
    assert!(!a.done(later) && b.done(later));
    assert!(q.service(later, true, true, |_| false).is_none());
    assert!(a.done(later) && !q.active());
    let unsent = q.request([0.; 3], 64., 0., false, later).unwrap();
    drop(unsent);
    assert!(q.service(later, true, false, |_| false).is_none());
    assert!(!q.active());
    let unavailable = q.request([0.; 3], 64., 0., false, later).unwrap();
    assert!(q.service(later, false, false, |_| false).is_none());
    assert!(unavailable.done(later) && !q.active());
}

#[test]
fn shorter_callers_do_not_cancel_or_strand_the_longer_request() {
    let q = Prefetch::default();
    let now = Instant::now();
    let pos = [2., 10., 0.];
    let packet = |timeout| {
        rove_client_core::replication_out::stream_prefetch_request(pos, 64., timeout).unwrap()
    };
    let tick = |ms| now + Duration::from_millis(ms);
    let service = |ms| q.service(tick(ms), true, false, |_| false);
    let short = q.request(pos, 64., 0.15, false, now).unwrap();
    let long = q.request(pos, 64., 2., false, now).unwrap();
    assert_eq!(service(0), Some(packet(2.)));
    assert!(short.done(tick(300)) && !long.done(tick(300)));
    let infinite = q.request(pos, 64., 0., false, tick(300)).unwrap();
    assert_eq!(service(300), None);
    assert_eq!(service(2000), Some(packet(0.)));
    assert!(long.done(tick(2000)) && !infinite.done(tick(2000)));
    assert_eq!(service(4000), None);
    assert_eq!(q.service(tick(4500), true, false, |_| true), None);
    assert!(infinite.done(tick(4500)) && !q.active());
}

#[test]
fn player_stream_prefetch_validates_yields_and_resumes_on_arrival() {
    check_prefetch(json!({"StreamingEnabled":true,"StreamingMinRadius":96}),96.);
}

#[test]
fn missing_stream_properties_use_host_radius_and_enabled_flag() {
    check_prefetch(json!({}),128.);
}

fn check_prefetch(properties: serde_json::Value, radius:f64) {
    let ctx=Rc::new(RefCell::new(world::World::from_snapshot(&json!({"version":1,"sequence":1,"local_player":"a","services":{"Players":"p","Workspace":"w"},
    "client_api":{"workspaceSettings":{"StreamingEnabled":true,"StreamingMinRadius":128}},"nodes":[
        {"id":"game","name":"game","class_name":"DataModel","parent":null,"properties":{}},
        {"id":"w","name":"Workspace","class_name":"Workspace","parent":"game","properties":properties},
        {"id":"p","name":"Players","class_name":"Players","parent":"game","properties":{}},
        {"id":"a","name":"A","class_name":"Player","parent":"p","properties":{"UserId":1}},
        {"id":"b","name":"B","class_name":"Player","parent":"p","properties":{"UserId":2}}
    ]}),None).unwrap()));
    let lua = Lua::new();
    let s = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &s).unwrap();
    super::install_bindings(&lua, &ctx).unwrap();
    assert_eq!(lua.load("return workspace.StreamingMinRadius").eval::<f64>().unwrap(),radius);
    lua.load(
        r##"
        p=game:GetService("Players").LocalPlayer
        assert(select("#",p:RequestStreamAroundAsync(Vector3.zero))==0)
        assert(not pcall(p.RequestStreamAroundAsync,game.Players.B,Vector3.zero))
        assert(not pcall(p.RequestStreamAroundAsync,p,{}))
        assert(not pcall(p.RequestStreamAroundAsync,p,Vector3.new(math.huge,0,0)))
        assert(not pcall(p.RequestStreamAroundAsync,p,Vector3.zero,-2))
    "##,
    )
    .exec()
    .unwrap();
    let q = Arc::new(Prefetch::default());
    lua.set_app_data(q.clone());
    lua.load(
        r#"
        task.spawn(function()
            p:RequestStreamAroundAsync(Vector3.new(100,0,-1),2)
            done=true
        end)
    "#,
    )
    .exec()
    .unwrap();
    let now = Instant::now();
    let run = |at| {
        let report = scheduler::step(&lua, &s, at, Duration::from_millis(100));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    };
    run(now);
    // StreamingEnabled arrived with the Workspace but no region has arrived yet.
    let packet = q.service(now, false, false, |_| false).unwrap();
    assert_eq!(
        packet,
        rove_client_core::replication_out::stream_prefetch_request([100., 0., -1.], radius, 2.)
            .unwrap()
    );
    lua.load("assert(not done)").exec().unwrap();
    let later = now + Duration::from_millis(120);
    assert!(q
        .service(later, true, false, |pos| pos == [100., 0., -1.])
        .is_none());
    run(later);
    lua.load("assert(done)").exec().unwrap();
    assert!(!q.active());
}
