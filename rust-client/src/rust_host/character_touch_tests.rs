use super::*;
use crate::rust_host::{frame_phases, scheduler};
use serde_json::{json, Value as Json};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

fn part(id: &str, name: &str, parent: &str, anchored: bool, size: [f64; 3], pos: [f64; 3]) -> Json {
    json!({
        "id": id, "class_name": "Part", "name": name, "parent": parent,
        "properties": {
            "Anchored": anchored, "CanCollide": !anchored, "CanTouch": true,
            "Size": {"$vector3": size},
            "Position": {"$vector3": pos},
            "CFrame": {"$cframe": {"position": pos, "rotation": [1, 0, 0, 0, 1, 0, 0, 0, 1]}}
        }
    })
}

/// A world whose local character is driven by the live session's simulator (its Humanoid
/// carries the simulator's state feedback), standing still at the origin, and an anchored,
/// non-colliding part far away.
fn setup(live_driven: bool) -> (Lua, world::WorldRef, scheduler::SchedulerRef) {
    setup_with(live_driven, Vec::new())
}

fn setup_with(live_driven: bool, extra: Vec<Json>) -> (Lua, world::WorldRef, scheduler::SchedulerRef) {
    let mut snapshot = json!({
        "version": 1,
        "sequence": 0,
        "local_player": "lp",
        "services": {"Workspace": "ws", "RunService": "run", "Players": "players"},
        "nodes": [
            {"id": "game", "class_name": "DataModel", "name": "game"},
            {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {"Gravity": 196.2}},
            {"id": "run", "class_name": "RunService", "name": "RunService", "parent": "game"},
            {"id": "players", "class_name": "Players", "name": "Players", "parent": "game"},
            {"id": "lp", "class_name": "Player", "name": "Tester", "parent": "players", "properties": {"Character": {"$ref": "char"}}},
            {"id": "char", "class_name": "Model", "name": "Tester", "parent": "ws", "properties": {"PrimaryPart": {"$ref": "hrp"}}},
            {"id": "hum", "class_name": "Humanoid", "name": "Humanoid", "parent": "char", "properties": {"Health": 100.0, "MaxHealth": 100.0, "RootPart": {"$ref": "hrp"}}},
            part("hrp", "HumanoidRootPart", "char", false, [2.0, 2.0, 1.0], [0.0, 3.0, 0.0]),
            part("torso", "Torso", "char", false, [2.0, 2.0, 1.0], [0.0, 3.0, 0.0]),
            part("head", "Head", "char", false, [2.0, 1.0, 1.0], [0.0, 4.5, 0.0]),
            part("sensor", "Sensor", "ws", true, [4.0, 1.0, 2.0], [-84.0, 211.0, -544.0]),
            {"id": "store", "class_name": "Folder", "name": "Store", "parent": "game"},
            part("stored", "Stored", "store", true, [4.0, 4.0, 4.0], [0.0, 3.0, 0.0])
        ]
    });
    snapshot["nodes"].as_array_mut().unwrap().extend(extra);
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    let ctx = Rc::new(RefCell::new(world::World::from_snapshot(&snapshot, None).unwrap()));
    crate::rust_host::install_bindings(&lua, &ctx).unwrap();
    frame_phases::install_world(&ctx);
    if live_driven {
        world::set_engine_property(&ctx, "hum", "__HumanoidStateFeedback", json!(8), None).unwrap();
    }
    (lua, ctx, sched)
}

fn pump(lua: &Lua, ctx: &world::WorldRef, sched: &scheduler::SchedulerRef, frames: usize) {
    let started = Instant::now();
    for _ in 0..frames {
        let report =
            frame_phases::step(lua, ctx, sched, started, 1.0 / 60.0, Duration::from_millis(20)).unwrap();
        assert!(report.errors.is_empty(), "frame errors: {:?}", report.errors);
    }
}

fn eval<T: mlua::FromLuaMulti>(lua: &Lua, code: &str) -> T {
    lua.load(code).eval().unwrap()
}

#[test]
fn pre_simulation_joint_targets_move_the_limb_before_contacts() {
    let (lua, ctx, sched) = setup(true);
    lua.load(r#"
        local player = workspace.Tester
        local zone = workspace.Sensor
        player.HumanoidRootPart.Anchored = true
        for _,p in {player.HumanoidRootPart,player.Head} do
            p.Massless, p.RootPriority = false, 0
        end
        zone.CFrame = CFrame.new(12,4.5,0)
        local origin = Instance.new("Attachment",player.HumanoidRootPart)
        origin.Position = Vector3.new(0,1.5,0)
        local socket = Instance.new("Attachment",player.Head)
        local neck = Instance.new("AnimationConstraint",player.Head)
        neck.Attachment0, neck.Attachment1, neck.IsKinematic = origin, socket, true
        assert(neck.Active and player.Head.AssemblyRootPart == player.HumanoidRootPart)
        hits, ends = 0, 0
        zone.Touched:Connect(function(part)
            if part == player.Head then hits += 1 end
        end)
        zone.TouchEnded:Connect(function(part)
            if part == player.Head then ends += 1 end
        end)
        goal = CFrame.new(12,0,0)
        game:GetService("RunService").PreSimulation:Connect(function()
            neck.Transform = goal
        end)
    "#).exec().unwrap();
    pump(&lua, &ctx, &sched, 1);
    assert_eq!(eval::<f64>(&lua, "return workspace.Tester.Head.Position.X"), 12.0);
    assert_eq!(eval::<usize>(&lua, "return hits"), 1, "same-frame contact");
    pump(&lua, &ctx, &sched, 2);
    assert_eq!(eval::<usize>(&lua, "return hits"), 1);
    lua.load("goal = CFrame.identity").exec().unwrap();
    pump(&lua, &ctx, &sched, 1);
    assert_eq!(eval::<usize>(&lua, "return ends"), 1, "same-frame separation");
}

#[test]
fn welded_sensor_detects_enclosed_limbs_but_not_empty_corners() {
    let (lua,ctx,sched) = setup(true);
    lua.load(r#"
        local model=Instance.new("Model")
        for _,x in {0,16} do
            local block=Instance.new("Part",model)
            block.Size=Vector3.one*16
            block.Position=Vector3.new(x,4,x)
        end
        zone=game:GetService("GeometryService"):BakeToMeshAsync(model)
        zone.Anchored,zone.CanCollide,zone.CanTouch=true,false,true
        zone.Parent=workspace
        hits,ends=0,0
        local head=workspace.Tester.Head
        zone.Touched:Connect(function(p) if p==head then hits+=1 end end)
        zone.TouchEnded:Connect(function(p) if p==head then ends+=1 end end)
        function touching()
            local contact=table.find(zone:GetTouchingParts(),head)~=nil
            assert((table.find(workspace:GetPartsInPart(head),zone)~=nil)==contact,"mesh target")
            assert((table.find(workspace:GetPartsInPart(zone),head)~=nil)==contact,"mesh source")
            return contact
        end
    "#).exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    assert_eq!(eval::<(usize,usize,bool)>(&lua,"return hits,ends,touching()"),(1,0,true));
    for (x,z,expected) in [(-8,8,(1,1,false)),(-8,-8,(2,1,true)),(8,-8,(2,2,false))] {
        lua.load(format!("zone.Position=Vector3.new({x},4,{z})")).exec().unwrap();
        pump(&lua,&ctx,&sched,2);
        assert_eq!(eval::<(usize,usize,bool)>(&lua,"return hits,ends,touching()"),expected);
    }
}

#[test]
fn an_anchored_part_moved_onto_the_standing_live_character_fires_touched_once_then_touch_ended() {
    let (lua, ctx, sched) = setup(true);
    lua.load(
        r#"
        touched, ended = {}, {}
        local sensor = workspace.Sensor
        sensor.Touched:Connect(function(other) table.insert(touched, other.Name) end)
        sensor.TouchEnded:Connect(function(other) table.insert(ended, other.Name) end)
        workspace.Tester.Head.Touched:Connect(function(other) table.insert(touched, "head:" .. other.Name) end)
    "#,
    )
    .exec()
    .unwrap();
    pump(&lua, &ctx, &sched, 3);
    assert_eq!(eval::<usize>(&lua, "return #touched"), 0, "nothing touches the far part");

    // sUNC's getconnections test: the part is put on the character, 2 studs above the root.
    lua.load("workspace.Sensor.CFrame = workspace.Tester.HumanoidRootPart.CFrame * CFrame.new(0, 2, 0.5)")
        .exec()
        .unwrap();
    pump(&lua, &ctx, &sched, 1);
    let names: String = eval(&lua, "table.sort(touched) return table.concat(touched, ',')");
    // The 4x1x2 part spans y 4.5..5.5: it meets the head (4..5), not the root or torso (2..4).
    assert_eq!(names, "Head,head:Sensor");
    pump(&lua, &ctx, &sched, 5);
    assert_eq!(eval::<usize>(&lua, "return #touched"), 2, "a lasting contact fires once");
    assert_eq!(eval::<usize>(&lua, "return #ended"), 0);

    lua.load("workspace.Sensor.CFrame = CFrame.new(-84, 211, -544)").exec().unwrap();
    pump(&lua, &ctx, &sched, 1);
    let ended: String = eval(&lua, "table.sort(ended) return table.concat(ended, ',')");
    assert_eq!(ended, "Head");
}

#[test]
fn a_disabled_connection_is_skipped_and_runs_again_once_enabled() {
    let (lua, ctx, sched) = setup(true);
    lua.load(
        r#"
        game_hits, own_hits = 0, 0
        local sensor = workspace.Sensor
        sensor.Touched:Connect(function() game_hits += 1 end)
        local conn = getconnections(sensor.Touched)[1]
        conn:Disable()
        own = sensor.Touched:Connect(function() own_hits += 1 end)
        sensor.CFrame = workspace.Tester.HumanoidRootPart.CFrame
    "#,
    )
    .exec()
    .unwrap();
    pump(&lua, &ctx, &sched, 2);
    // At the root's frame the part meets the root and the torso, not the head above them.
    assert_eq!(eval::<(i64, i64)>(&lua, "return game_hits, own_hits"), (0, 2));
    lua.load(
        r#"
        local sensor = workspace.Sensor
        for _, c in getconnections(sensor.Touched) do c:Enable() end
        own:Disconnect()
        sensor.CFrame = CFrame.new(-84, 211, -544)
    "#,
    )
    .exec()
    .unwrap();
    pump(&lua, &ctx, &sched, 1);
    lua.load("workspace.Sensor.CFrame = workspace.Tester.HumanoidRootPart.CFrame").exec().unwrap();
    pump(&lua, &ctx, &sched, 2);
    assert_eq!(eval::<(i64, i64)>(&lua, "return game_hits, own_hits"), (2, 2));
}

#[test]
fn deep_touch_tracks_world_transfers_in_events_and_polling() {
    let mut nodes = vec![json!({"id":"preview","class_name":"WorldModel","parent":"ws"})];
    for i in 0..600 {
        let parent = if i == 0 { "ws".to_owned() } else { format!("layer{}", i-1) };
        nodes.push(json!({"id":format!("layer{i}"),"class_name":"Folder","parent":parent}));
    }
    nodes.push(part("wall","Wall","layer599",true,[3.,1.,2.],[0.,5.,0.]));
    let (lua,ctx,sched) = setup_with(true,nodes);
    lua.globals().set("wall",world::instance(&lua,&ctx,"wall").unwrap()).unwrap();
    lua.load(r#"
        events = {}
        local head = workspace.Tester.Head
        head.Touched:Connect(function(p) if p == wall then table.insert(events,"+") end end)
        wall.TouchEnded:Connect(function(p) if p == head then table.insert(events,"-") end end)
        function touching()
            return table.find(head:GetTouchingParts(),wall) ~= nil
        end
    "#).exec().unwrap();
    for (parent, expected) in [("ws","+"),("preview","+-"),("ws","+-+")] {
        if expected != "+" {
            let seq = ctx.borrow().sequence + 1;
            world::apply_delta_with_lua(&lua,&ctx,&json!({
                "version":1,"delta":true,"sequence":seq,"actions":[
                    {"kind":"set","id":"layer0","sequence":seq,"fields":{"Parent":parent}}
                ]
            }),None).unwrap();
        }
        pump(&lua,&ctx,&sched,2);
        assert_eq!(eval::<String>(&lua,"return table.concat(events)"),expected);
        assert_eq!(eval::<bool>(&lua,"return touching()"),parent == "ws");
    }
}

#[test]
fn character_contacts_follow_local_and_received_world_transfers() {
    let (lua, ctx, sched) = setup(true);
    lua.load(r#"
        sensor, events = workspace.Sensor, {}
        folder = Instance.new("Folder",workspace)
        preview = Instance.new("WorldModel",workspace)
        sensor.Parent = folder
        local root = workspace.Tester.HumanoidRootPart
        sensor.CFrame = root.CFrame
        sensor.Touched:Connect(function(p)
            if p == root then table.insert(events, "+") end
        end)
        sensor.TouchEnded:Connect(function(p)
            if p == root then table.insert(events, "-") end
        end)
    "#).exec().unwrap();
    pump(&lua, &ctx, &sched, 2);
    lua.load("folder.Parent = Instance.new('Folder',workspace); folder.Parent = workspace").exec().unwrap();
    pump(&lua, &ctx, &sched, 2);
    assert_eq!(eval::<String>(&lua, "return table.concat(events)"), "+");
    lua.load("folder.Parent = preview; folder.Parent = workspace").exec().unwrap();
    pump(&lua, &ctx, &sched, 2);
    assert_eq!(eval::<String>(&lua, "return table.concat(events)"), "+-+");
    let id = |name: &str| world::instance_id(&lua.globals().get::<mlua::Value>(name).unwrap()).unwrap();
    for (node, back, expected) in [("folder","workspace","+-+-+"), ("sensor","folder","+-+-+-+")] {
        let start = ctx.borrow().sequence;
        world::apply_delta_with_lua(&lua, &ctx, &json!({
            "version":1,"delta":true,"sequence":start+2,"actions":[
                {"kind":"set","id":id(node),"sequence":start+1,"fields":{"Parent":id("preview")}},
                {"kind":"set","id":id(node),"sequence":start+2,"fields":{"Parent":id(back)}}
            ]
        }), None).unwrap();
        pump(&lua, &ctx, &sched, 2);
        assert_eq!(eval::<String>(&lua, "return table.concat(events)"), expected);
    }
}

#[test]
fn character_touch_restarts_only_interrupted_pairs_between_frames() {
    let (lua, ctx, sched) = setup(true);
    lua.load(r#"
        root, sensor, events = workspace.Tester.HumanoidRootPart, workspace.Sensor, {}
        sensor.CFrame = root.CFrame
        local stable = sensor:Clone()
        stable.Parent = workspace
        root.Touched:Connect(function(p)
            if p == sensor then table.insert(events, "+") end
        end)
        root.TouchEnded:Connect(function(p)
            if p == sensor then table.insert(events, "-") end
            if p == stable then table.insert(events, "unexpected") end
        end)
    "#).exec().unwrap();
    pump(&lua, &ctx, &sched, 2);
    lua.load(r#"
        assert(table.concat(events) == "+")
        for i = 1,2 do
            sensor.CanTouch = false
            assert(not table.find(root:GetTouchingParts(), sensor))
            sensor.CanTouch = true
        end
    "#).exec().unwrap();
    pump(&lua, &ctx, &sched, 2);
    assert_eq!(eval::<String>(&lua, "return table.concat(events)"), "+-+");
    let start = ctx.borrow().sequence;
    world::apply_delta_with_lua(&lua, &ctx, &json!({
        "version":1,"delta":true,"sequence":start+2,"actions":[
            {"kind":"set","id":"sensor","sequence":start+1,"fields":{"CanTouch":false}},
            {"kind":"set","id":"sensor","sequence":start+2,"fields":{"CanTouch":true}}
        ]
    }), None).unwrap();
    pump(&lua, &ctx, &sched, 2);
    assert_eq!(eval::<String>(&lua, "return table.concat(events)"), "+-+-+");
}

#[test]
fn parts_outside_workspace_and_no_touch_parts_never_touch() {
    let (lua, ctx, sched) = setup(true);
    lua.load(
        r#"
        hits = 0
        game.Store.Stored.Touched:Connect(function() hits += 1 end)
        local sensor = workspace.Sensor
        local root = workspace.Tester.HumanoidRootPart
        root.Touched:Connect(function(part)
            if part == sensor then hits += 1 end
        end)
        local connection = sensor.Touched:Connect(function() hits += 1 end)
        sensor.CanTouch = false
        -- Roblox keeps the connection and allows new ones; touches just stop.
        assert(connection.Connected)
        assert(pcall(function() sensor.Touched:Connect(function() hits += 1 end) end))
        sensor.CFrame = root.CFrame
    "#,
    )
    .exec()
    .unwrap();
    pump(&lua, &ctx, &sched, 2);
    assert_eq!(eval::<i64>(&lua, "return hits"), 0);
}

#[test]
fn a_character_local_physics_steps_is_left_to_local_physics() {
    // Without the live simulator's feedback the character belongs to local physics,
    // which tests its touches itself; this pass must not report them a second time.
    let (lua, ctx, sched) = setup(false);
    assert!(local_physics::live_driven_character(&lua, &ctx).is_none());
    lua.load(
        r#"
        hits = 0
        workspace.Sensor.Touched:Connect(function() hits += 1 end)
        workspace.Sensor.CFrame = workspace.Tester.HumanoidRootPart.CFrame
    "#,
    )
    .exec()
    .unwrap();
    pump(&lua, &ctx, &sched, 2);
    assert_eq!(eval::<i64>(&lua, "return hits"), 0);
}

#[test]
fn oriented_boxes_separate_on_a_diagonal_gap_their_bounds_miss() {
    let rotated = |angle: f64, center: [f64; 3]| {
        let (s, c) = angle.sin_cos();
        let r = [c, 0.0, s, 0.0, 1.0, 0.0, -s, 0.0, c];
        let half = [2.0, 0.5, 0.5];
        Box3 {
            center,
            axes: [[r[0], r[3], r[6]], [r[1], r[4], r[7]], [r[2], r[5], r[8]]],
            half,
            extents: [
                r[0].abs() * half[0] + r[1].abs() * half[1] + r[2].abs() * half[2],
                r[3].abs() * half[0] + r[4].abs() * half[1] + r[5].abs() * half[2],
                r[6].abs() * half[0] + r[7].abs() * half[1] + r[8].abs() * half[2],
            ],
        }
    };
    let quarter = std::f64::consts::FRAC_PI_4;
    let a = rotated(quarter, [0.0, 0.0, 0.0]);
    // Parallel bars 1.6 studs apart across their 1-stud thickness (along local Z,
    // world (sin, 0, cos)): their bounds overlap, the boxes don't.
    let b = rotated(quarter, [1.6 * quarter.sin(), 0.0, 1.6 * quarter.cos()]);
    assert!(a.bounds_overlap(
        std::array::from_fn(|i| b.center[i] - b.extents[i]),
        std::array::from_fn(|i| b.center[i] + b.extents[i]),
    ));
    assert!(!a.overlaps(&b));
    let c = rotated(quarter, [0.9 * quarter.sin(), 0.0, 0.9 * quarter.cos()]);
    assert!(a.overlaps(&c));
}

#[test]
fn live_touch_excludes_indirect_welds_and_rechecks_stationary_pairs() {
    let (lua,ctx,sched) = setup(true);
    lua.load(r#"
        head, sensor = workspace.Tester.Head, workspace.Sensor
        sensor.CFrame = CFrame.new(0,5,0)
        local link = Instance.new("Part",workspace)
        link.CanTouch, link.CanCollide = false,false
        link.CFrame = head.CFrame
        local first = Instance.new("WeldConstraint",link)
        first.Part0, first.Part1 = head,link
        last = Instance.new("WeldConstraint",link)
        last.Part0, last.Part1 = link,sensor
        assert(first.Active and last.Active)
        events = {}
        sensor.Touched:Connect(function(p) if p == head then table.insert(events,"enter") end end)
        sensor.TouchEnded:Connect(function(p) if p == head then table.insert(events,"exit") end end)
        function check(active)
            assert((table.find(head:GetTouchingParts(),sensor) ~= nil) == active)
            assert((table.find(sensor:GetTouchingParts(),head) ~= nil) == active)
        end
    "#).exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    assert_eq!(eval::<usize>(&lua,"return #events"),0);
    lua.load("check(false); last.Enabled=false").exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    lua.load("check(true); last.Enabled=true").exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    lua.load("check(false); last:Destroy()").exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    lua.load("check(true)").exec().unwrap();
    assert_eq!(eval::<String>(&lua,"return table.concat(events,',')"),"enter,exit,enter");
}

#[test]
fn stats_include_character_contacts_and_drop_invalidated_pairs() {
    let wall = part("wall","Wall","ws",true,[3.,1.,2.],[0.,5.,0.]);
    let (lua,ctx,sched) = setup_with(true,vec![wall]);
    lua.load(r#"
        stats = game:GetService("Stats")
        local head = workspace.Tester.Head
        workspace.Wall.Touched:Connect(function() end)
        head.Touched:Connect(function() end)
    "#).exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    let duplicate = BTreeSet::from([(Arc::from("head"), Arc::from("wall"))]);
    assert_eq!(additional_contacts(&lua, &ctx, "ws", Some((&duplicate,&CountCache::default()))), 0);
    assert_eq!(additional_contacts(&lua, &ctx, "ws", None), 1);
    lua.load(r#"
        assert(stats.ContactsCount == 1, tostring(stats.ContactsCount))
        assert(stats.ContactsCount == 1)
        workspace.Wall.CanTouch = false
        assert(stats.ContactsCount == 0)
        workspace.Wall.CanTouch = true
    "#).exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    lua.load(r#"
        assert(stats.ContactsCount == 1)
        workspace.Wall.Parent = Instance.new("WorldModel", workspace)
        assert(stats.ContactsCount == 0)
    "#).exec().unwrap();
}

#[test]
fn character_loss_does_not_end_unrelated_movers_or_emit_stale_limb_events() {
    for moving in [false, true] {
        let mut body = part("body","Body","ws",false,[1.;3],[-84.,211.,-544.]);
        body["server_owned"] = json!(true);
        let wall = part("wall","Wall","ws",true,[3.,1.,2.],[0.,5.,0.]);
        let (lua,ctx,sched) = setup_with(true,vec![body,wall]);
        if moving { note_owned_mover(&lua,&ctx,"body"); }
        lua.load(r#"
            limbs, movers = "", ""
            local head, body = workspace.Tester.Head, workspace.Body
            workspace.Wall.Touched:Connect(function(p) if p==head then limbs..="+" end end)
            workspace.Wall.TouchEnded:Connect(function(p) if p==head then limbs..="-" end end)
            workspace.Sensor.Touched:Connect(function(p) if p==body then movers..="+" end end)
            workspace.Sensor.TouchEnded:Connect(function(p) if p==body then movers..="-" end end)
        "#).exec().unwrap();
        let check = |limbs: &str, movers: &str| {
            step(&lua,&ctx).unwrap();
            let result = scheduler::step(&lua,&sched,Instant::now(),Duration::from_millis(100));
            assert!(result.errors.is_empty());
            assert_eq!(eval::<(String,String)>(&lua,"return limbs,movers"),
                (limbs.to_owned(),if moving { movers.to_owned() } else { String::new() }));
        };
        check("+","+");
        world::set_engine_property(&ctx, "lp", "Character", Json::Null, None).unwrap();
        check("+","+");
        lua.load("workspace.Sensor.Position=Vector3.new(100,200,0)").exec().unwrap();
        check("+","+-");
        world::set_engine_property(&ctx, "lp", "Character", json!({"$ref":"char"}), None).unwrap();
        check("++","+-");
    }
}

#[test]
fn received_owner_change_retires_mover_contacts_and_does_not_rearm() {
    let mut body=part("body","Body","ws",false,[1.;3],[-84.,211.,-544.]);
    body["server_owned"]=json!(true);
    body["properties"]["NetworkOwnerV3"]=json!(7);
    let (lua,ctx,sched)=setup_with(true,vec![body]);
    note_owned_mover(&lua,&ctx,"body");
    lua.load(r#"
        events=""
        local s=workspace.Sensor
        s.Touched:Connect(function(p) if p==workspace.Body then events..="+" end end)
        s.TouchEnded:Connect(function(p) if p==workspace.Body then events..="-" end end)
        function check(n)
            assert(#s:GetTouchingParts()==n,"query")
            assert(game:GetService("Stats").ContactsCount==n,"stats")
        end
    "#).exec().unwrap();
    let check=|n:usize,events:&str| {
        lua.load(format!("check({n})")).exec().unwrap();
        for _ in 0..2 { step(&lua,&ctx).unwrap(); }
        let result=scheduler::step(&lua,&sched,Instant::now(),Duration::from_millis(100));
        assert!(result.errors.is_empty());
        assert_eq!(eval::<String>(&lua,"return events"),events);
    };
    check(1,"+");
    for (seq,owner) in [(1,8),(2,7)] {
        world::apply_delta_with_lua(&lua,&ctx,&json!({"version":1,"delta":true,"sequence":seq,
            "actions":[{"kind":"set","sequence":seq,"id":"body","fields":{"NetworkOwnerV3":owner}}]}),None).unwrap();
        check(0,"+-");
    }
    note_owned_mover(&lua,&ctx,"body");
    check(1,"+-+");
    // No physics tick between transfer and return. Repeated assignments
    // of the original owner, including an explicit field override, are safe.
    world::apply_delta_with_lua(&lua,&ctx,&json!({"version":1,"delta":true,"sequence":4,
        "actions":[
            {"kind":"set","sequence":3,"id":"body","fields":{"NetworkOwnerV3":7}},
            {"kind":"set","sequence":4,"id":"body","fields":{"NetworkOwnerV3":8},
                "property":"NetworkOwnerV3","value":7}
        ]}),None).unwrap();
    check(1,"+-+");
    world::set_engine_property(&ctx,"lp","Character",Json::Null,None).unwrap();
    world::apply_delta_with_lua(&lua,&ctx,&json!({"version":1,"delta":true,"sequence":6,
        "actions":[
            {"kind":"set_property","sequence":5,"id":"body","key":"NetworkOwnerV3","value":8},
            {"kind":"set","sequence":6,"id":"body","fields":{"NetworkOwnerV3":7}}
        ]}),None).unwrap();
    check(0,"+-+-");
    note_owned_mover(&lua,&ctx,"body");
    check(1,"+-+-+");
    world::apply_delta_with_lua(&lua,&ctx,&json!({"version":1,"delta":true,"sequence":8,
        "actions":[
            {"kind":"set","sequence":7,"id":"body","fields":{"Anchored":true}},
            {"kind":"set","sequence":8,"id":"body","fields":{"Anchored":false}}
        ]}),None).unwrap();
    check(0,"+-+-+-");
}

#[test]
fn owned_movers_are_unique_and_scoped_to_their_world() {
    let body = part("body","Body","ws",false,[1.;3],[-84.,211.,-544.]);
    let (lua,first,_) = setup_with(false,vec![body.clone()]);
    let (_other,second,_) = setup_with(false,vec![body]);
    for _ in 0..3 { note_owned_mover(&lua,&first,"body"); }
    assert_eq!(owned_movers(&lua,&first,"ws",None,true,&BTreeSet::from(["sensor"])).len(),1);
    assert!(owned_movers(&lua,&second,"ws",None,true,&BTreeSet::from(["sensor"])).is_empty());
    note_owned_mover(&lua,&second,"body");
    assert!(owned_movers(&lua,&first,"ws",None,true,&BTreeSet::from(["sensor"])).is_empty());
    assert_eq!(owned_movers(&lua,&second,"ws",None,false,&BTreeSet::new()).len(),1);
}

#[test]
fn scattered_mover_listeners_find_passive_scenery_and_each_other() {
    let mut extra: Vec<_> = (0..512).map(|i| {
        let mut p = part(&format!("moving{i}"),&format!("Moving{i}"),"ws",false,
            [1.;3],[0.,80.,(i*137%512) as f64*3.]);
        p["server_owned"] = json!(true);
        p
    }).collect();
    extra.push(part("deck","Deck","ws",true,[4.,1.,4.],[0.,79.,0.]));
    let (lua,ctx,_) = setup_with(false,extra);
    let ids: Vec<_> = (0..512).map(|i| format!("moving{i}")).collect();
    for id in &ids { note_owned_mover(&lua,&ctx,id); }
    let listeners = ids.iter().map(String::as_str).collect();
    let active = || sample(&lua,&ctx,&listeners).unwrap();
    let expected = BTreeSet::from([("deck".into(),"moving0".into())]);
    let stats = || eval::<i64>(&lua,"return game:GetService('Stats').ContactsCount");
    assert_eq!(stats(),1);
    assert_eq!(active(),expected);
    let start = Instant::now();
    for _ in 0..10 { assert_eq!(active(),expected); }
    eprintln!("10 samples with 512 scattered listeners: {:?}",start.elapsed());
    lua.load("workspace.Moving511.Position=workspace.Moving0.Position").exec().unwrap();
    let pairs = active();
    assert_eq!(pairs.len(),3);
    assert!(pairs.contains(&("moving0".into(),"moving511".into())));
    assert_eq!(stats(),3);
    lua.load("workspace.Deck.Size=Vector3.new(4,1,3200)").exec().unwrap();
    assert_eq!(active().len(),513);
    assert_eq!(stats(),513);
    assert!(lua.app_data_ref::<ActiveContacts>().is_none());
}

#[test]
fn polling_one_sensor_tracks_movers_entering_and_leaving_cached_bounds() {
    let extra = (0..512).map(|i| {
        let mut p = part(&format!("moving{i}"),&format!("Moving{i}"),"ws",false,
            [1.;3],[i as f64*3.,80.,0.]);
        p["server_owned"] = json!(true);
        p
    }).collect();
    let (lua,ctx,_) = setup_with(false,extra);
    for i in 0..512 { note_owned_mover(&lua,&ctx,&format!("moving{i}")); }
    let poll = || {
        let mut hits = Vec::new();
        append_contacts(&lua,&ctx,"sensor",&mut hits);
        hits
    };
    assert!(poll().is_empty());
    lua.load("workspace.Moving511.Position=workspace.Sensor.Position").exec().unwrap();
    assert_eq!(poll(),["moving511"]);
    let start = Instant::now();
    for _ in 0..100 { assert_eq!(poll(),["moving511"]); }
    eprintln!("100 sensor polls, 512 movers: {:?}",start.elapsed());
    let listeners = BTreeSet::from(["sensor"]);
    let active = || sample(&lua,&ctx,&listeners).unwrap();
    let start = Instant::now();
    for _ in 0..100 {
        assert_eq!(active(),BTreeSet::from([("moving511".into(),"sensor".into())]));
    }
    eprintln!("100 event samples, 512 movers: {:?}",start.elapsed());
    lua.load(r#"
        workspace.Moving511.Position=Vector3.zero
        workspace.Sensor.Position=workspace.Moving32.Position
    "#).exec().unwrap();
    assert_eq!(poll(),["moving32"]);
    assert_eq!(active(),BTreeSet::from([("moving32".into(),"sensor".into())]));
    lua.load("workspace.Moving32.CanTouch=false").exec().unwrap();
    assert!(poll().is_empty());
    assert!(active().is_empty());
    lua.load("workspace.Moving77.Anchored=true").exec().unwrap();
    assert!(active().is_empty());
    assert!(!lua.app_data_ref::<OwnedMovers>().unwrap().ids.contains_key("moving77"));
    lua.load("workspace.Moving78.Parent=game.Store").exec().unwrap();
    assert!(active().is_empty());
    assert!(!lua.app_data_ref::<OwnedMovers>().unwrap().ids.contains_key("moving78"));
    lua.load(r#"
        local terrain = workspace.Terrain
        terrain:FillBlock(CFrame.new(1502,82,2),Vector3.one*4,Enum.Material.Rock)
        assert(table.find(terrain:GetTouchingParts(),workspace.Moving500))
        terrain:Clear()
        assert(not table.find(terrain:GetTouchingParts(),workspace.Moving500))
    "#).exec().unwrap();
}

#[test]
fn later_owned_movers_do_not_evict_an_active_sensor_contact() {
    let extra = (0..300).map(|i| {
        let pos = if i == 0 { [-84.,211.,-544.] } else { [i as f64*5.,80.,0.] };
        let mut p = part(&format!("body{i}"),&format!("Body{i}"),"ws",false,[1.;3],pos);
        p["server_owned"] = json!(true);
        p
    }).collect();
    let (lua,ctx,sched) = setup_with(true,extra);
    note_owned_mover(&lua,&ctx,"body0");
    lua.load(r#"
        seen = ""
        workspace.Sensor.Touched:Connect(function(p) if p==workspace.Body0 then seen..="+" end end)
        workspace.Sensor.TouchEnded:Connect(function(p) if p==workspace.Body0 then seen..="-" end end)
    "#).exec().unwrap();
    let check = |expected| {
        step(&lua,&ctx).unwrap();
        let result = scheduler::step(&lua,&sched,Instant::now(),Duration::from_millis(100));
        assert!(result.errors.is_empty());
        assert_eq!(eval::<String>(&lua,"return seen"),expected);
    };
    check("+");
    for i in 1..300 { note_owned_mover(&lua,&ctx,&format!("body{i}")); }
    check("+");
    lua.load("assert(table.find(workspace.Sensor:GetTouchingParts(),workspace.Body0))").exec().unwrap();
    lua.load("workspace.Body0.Anchored = true").exec().unwrap();
    check("+-");
}

#[test]
fn polling_a_temporarily_disabled_mover_keeps_ownership() {
    let mut mover = part("body","Body","ws",false,[2.;3],[-84.,211.,-544.]);
    mover["server_owned"] = json!(true);
    let (lua,ctx,sched) = setup_with(true,vec![mover]);
    note_owned_mover(&lua,&ctx,"body");
    lua.load(r#"
        body, sensor = workspace.Body, workspace.Sensor
        body.CanTouch = false
        assert(#sensor:GetTouchingParts()==0)
        hits = 0
        sensor.Touched:Connect(function(p) if p == body then hits += 1 end end)
    "#).exec().unwrap();
    pump(&lua,&ctx,&sched,1);
    lua.load("assert(hits==0); body.CanTouch=true").exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    lua.load("assert(hits==1 and table.find(body:GetTouchingParts(),sensor))").exec().unwrap();
}

#[test]
fn polling_contacts_needs_no_connections_and_does_not_consume_events() {
    let mut floor = part("floor","Floor","ws",true,[12.,2.,12.],[0.,1.,0.]);
    floor["properties"]["CanCollide"] = json!(true);
    let (lua,ctx,sched) = setup_with(true,vec![floor]);
    pump(&lua,&ctx,&sched,2);
    lua.load(r#"
        root, floor = workspace.Tester.HumanoidRootPart, workspace.Floor
        stats=game:GetService("Stats")
        assert(stats.ContactsCount==2,tostring(stats.ContactsCount))
        assert(stats.ContactsCount==2)
        function check(expected)
            local a,b = root:GetTouchingParts(), floor:GetTouchingParts()
            assert((table.find(a,floor) ~= nil) == expected, "missing floor")
            assert((table.find(b,root) ~= nil) == expected, "missing character")
            assert(not table.find(a,workspace.Tester.Torso))
        end
        check(true)
        hits = 0
        root.Touched:Connect(function(p) if p == floor then hits += 1 end end)
        check(true)
    "#).exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    lua.load("assert(hits==1); floor.Position=Vector3.new(0,-5,0)").exec().unwrap();
    pump(&lua,&ctx,&sched,1);
    lua.load("check(false); assert(stats.ContactsCount==0)").exec().unwrap();
}

#[test]
fn active_character_contacts_survive_an_earlier_listener_entering() {
    let mut extra: Vec<_> = (0..1024).map(|i|
        part(&format!("zone{i}"),"Zone","ws",true,[0.5;3],[0.,4.5,0.])).collect();
    extra.push(part("early","Early","ws",true,[0.5;3],[0.,44.,0.]));
    let (lua,ctx,sched) = setup_with(true,extra);
    lua.load(r#"
        starts, stops = 0, 0
        local head = workspace.Tester.Head
        head.Touched:Connect(function() starts += 1 end)
        head.TouchEnded:Connect(function() stops += 1 end)
        workspace.Early.Touched:Connect(function() end)
    "#).exec().unwrap();
    let check = |began,ended| {
        step(&lua,&ctx).unwrap();
        let result = scheduler::step(&lua,&sched,Instant::now(),Duration::from_secs(2));
        assert!(result.errors.is_empty());
        assert_eq!(eval::<(usize,usize)>(&lua,"return starts, stops"),(began,ended));
    };
    check(1024,0);
    lua.load("workspace.Early.Position = workspace.Tester.Head.Position").exec().unwrap();
    check(1025,0);
    check(1025,0);
    lua.load("workspace.Early.CanTouch = false").exec().unwrap();
    check(1025,1);
}

#[test]
fn character_poll_returns_all_contacts_without_changing_history() {
    let count = 1061;
    let extra = (0..count).map(|i|
        part(&format!("zone{i}"),"Zone","ws",true,[0.5;3],[0.,4.5,0.])).collect();
    let (lua,ctx,_sched) = setup_with(true,extra);
    lua.globals().set("expected",count).unwrap();
    lua.load(r#"
        local head = workspace.Tester.Head
        local contacts = head:GetTouchingParts()
        assert(#contacts == expected, tostring(#contacts))
        local unique = {}
        for _,part in contacts do
            assert(part.Name == "Zone" and not unique[part])
            unique[part] = true
        end
        contacts[1].CanTouch = false
        assert(#head:GetTouchingParts() == expected-1)
    "#).exec().unwrap();
    assert!(lua.app_data_ref::<ActiveContacts>().is_none());
    let pairs = sample(&lua,&ctx,&BTreeSet::from(["head"])).unwrap();
    assert_eq!(pairs.len(),count-1);
    let head = &pairs.first().unwrap().0;
    assert!(pairs.iter().all(|(id,_)| Arc::ptr_eq(id,head)));
}

#[test]
fn character_touch_resumes_in_full_row_order_when_a_window_opens_mid_poll() {
    let extra = (0..1600).map(|i| {
        let x = if i % 5 == 0 { 0. } else { 500. + i as f64 };
        part(&format!("zone{i}"),"Zone","ws",true,[0.5;3],[x,4.5,0.])
    }).collect();
    let (lua,ctx,_) = setup_with(true,extra);
    let mut expected: Vec<_> = (0..1600).step_by(5).map(|i| format!("zone{i}")).collect();
    expected.sort();
    let poll = || {
        let mut hits = Vec::new();
        append_contacts(&lua,&ctx,"head",&mut hits);
        hits
    };
    assert_eq!(poll(),expected);
    {
        let w = ctx.borrow();
        let (_,windowed) = geometry::RayCache::spatial_rows(&w,[-1.,4.,-1.],[1.,5.,1.]);
        assert!(windowed);
    }
    assert_eq!(poll(),expected);
}

#[test]
fn passive_batches_resume_after_empty_sphere_corners() {
    let extra = (0..400).map(|i| {
        let mut node = part(&format!("ball{i}"),"Ball","ws",true,[2.;3],[1.8,4.5,1.3]);
        node["properties"]["Shape"] = json!(0);
        node
    }).collect();
    let (lua,ctx,_sched) = setup_with(true,extra);
    let last = {
        let w = ctx.borrow();
        let rows = geometry::RayCache::navigation_rows(&w);
        rows.spatial_candidates(false, [-1.,4.,-1.],[1.,5.,1.])
            .filter(|id| id.starts_with("ball")).last().unwrap().to_owned()
    };
    lua.globals().set("target",world::instance(&lua,&ctx,&last).unwrap()).unwrap();
    lua.load("target.Position=Vector3.new(1.6,4.5,1.1)").exec().unwrap();
    let mut hits = Vec::new();
    append_contacts(&lua,&ctx,"head",&mut hits);
    assert_eq!(hits,[last]);
}

#[test]
fn passive_scenery_cannot_hide_a_later_touch_from_a_limb() {
    let extra = (0..=MAX_LISTENERS).map(|i| {
        let mut node = part(&format!("prop{i}"),"Prop","ws",true,[0.5;3],[0.,4.5,0.]);
        node["properties"]["CanTouch"] = json!(false);
        node
    }).collect();
    let (lua,ctx,_sched) = setup_with(true,extra);
    // Pick the last candidate in actual cache order, independent of hash order.
    let last = {
        let w = ctx.borrow();
        let rows = geometry::RayCache::navigation_rows(&w);
        rows.spatial_candidates(false, [-1.,4.,-1.],[1.,5.,1.])
            .filter(|id| id.starts_with("prop")).last().unwrap().to_owned()
    };
    world::set_engine_property(&ctx,&last,"CanTouch",json!(true),None).unwrap();
    let mut hits = Vec::new();
    append_contacts(&lua,&ctx,"head",&mut hits);
    assert_eq!(hits,[last]);
}

#[test]
fn distant_listeners_do_not_starve_nearby_character_contacts() {
    let mut extra: Vec<_> = (0..MAX_LISTENERS).map(|i|
        part(&format!("away{i}"),"Far","ws",true,[1.;3],[500.,500.,500.])).collect();
    extra.push(part("zznear","Near","ws",true,[0.5;3],[0.,4.5,0.]));
    let (lua,ctx,_sched)=setup_with(true,extra);
    let mut ids: Vec<_> = (0..MAX_LISTENERS).map(|i|format!("away{i}")).collect();
    ids.push("zznear".to_owned());
    let listeners = ids.iter().map(String::as_str).collect();
    let pairs = sample(&lua,&ctx,&listeners).unwrap();
    assert_eq!(pairs,BTreeSet::from([("head".into(),"zznear".into())]));
    lua.load(r#"
        workspace.Near.Position=Vector3.one*500
        workspace.Far.CanQuery=false
        workspace.Far.Position=Vector3.new(0,5.25,0)
    "#).exec().unwrap();
    let pairs = sample(&lua,&ctx,&listeners).unwrap();
    assert_eq!(pairs.len(),1);
    let (sensor,limb) = pairs.first().unwrap();
    assert!(sensor.starts_with("away"));
    assert_eq!(limb.as_ref(),"head");
}

#[test]
fn terrain_only_listener_tracks_live_character_without_limb_listeners() {
    let (lua,ctx,sched) = setup(true);
    lua.load(r#"
        local terrain = workspace.Terrain
        events = {}
        terrain.Touched:Connect(function(p) table.insert(events,"+"..p.Name) end)
        terrain.TouchEnded:Connect(function(p) table.insert(events,"-"..p.Name) end)
        terrain:FillBlock(CFrame.new(0,6,0),Vector3.new(8,4,8),Enum.Material.Rock)
    "#).exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    lua.load("workspace.Terrain:Clear()").exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    assert_eq!(eval::<String>(&lua,"return table.concat(events,',')"),
        "+Head,+HumanoidRootPart,+Torso,-Head,-HumanoidRootPart,-Torso");
}

#[test]
fn terrain_contacts_reuse_unchanged_meshes_across_edits() {
    let surface=|y|json!({"kind":"triangle_mesh","material":896,
        "vertices":[[-4,y,-4],[-4,y,4],[4,y,4],[4,y,-4]],
        "triangles":[[0,1,2],[0,2,3]]});
    let (lua,ctx,_sched)=setup_with(true,["west","east"].map(|id|json!({
        "id":id,"class_name":"Terrain","name":id,"parent":"ws",
        "properties":{"CanTouch":true,"CollisionGeometry":surface(2)}
    })).into());
    let get=|id:&str|terrain_surface(&lua,&ctx,id).unwrap();
    let west=get("west");
    let east=get("east");
    assert!(Rc::ptr_eq(&west,&get("west")));
    world::set_engine_property(&ctx,"east","CollisionGeometry",surface(20),None).unwrap();
    assert!(Rc::ptr_eq(&west,&get("west")));
    let moved=get("east");
    assert!(!Rc::ptr_eq(&east,&moved));
    assert_eq!(moved.translated_bounds([0.;3]).0[1],20.);
    let mut water=surface(2);
    water["material"]=json!(2048);
    world::set_engine_property(&ctx,"east","CollisionGeometry",water,None).unwrap();
    assert!(terrain_surface(&lua,&ctx,"east").is_none());
    assert_eq!(lua.app_data_ref::<TouchTerrain>().unwrap().bytes,west.bytes());
    world::set_engine_property(&ctx,"east","CollisionGeometry",surface(2),None).unwrap();
    assert_eq!(get("east").translated_bounds([0.;3]).0[1],2.);
    assert!(Rc::ptr_eq(&west,&get("west")));
}

#[test]
fn character_mesh_terrain_contacts_track_seams_gaps_and_replacements() {
    let platform = |material| json!({
        "kind":"triangle_mesh","material":material,
        "vertices":[[-4,2,-4],[-4,2,4],[4,2,4],[4,2,-4],
                    [12,2,-4],[12,2,4],[20,2,4],[20,2,-4]],
        "triangles":[[0,1,2],[0,2,3],[4,5,6],[4,6,7]]
    });
    let (lua,ctx,sched) = setup_with(true,vec![json!({
        "id":"ground","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CanTouch":true,"CollisionGeometry":platform(896)}
    })]);
    lua.load(r#"
        ground, root, events = workspace.Terrain, workspace.Tester.HumanoidRootPart, {}
        root.Touched:Connect(function(p) if p == ground then table.insert(events,"+") end end)
        root.TouchEnded:Connect(function(p) if p == ground then table.insert(events,"-") end end)
        function check(expected)
            assert((table.find(root:GetTouchingParts(),ground) ~= nil) == expected)
            assert((table.find(ground:GetTouchingParts(),root) ~= nil) == expected)
        end
    "#).exec().unwrap();
    for (x, touching) in [(0,true),(3,true),(8,false),(16,true)] {
        lua.load(format!("root.CFrame=CFrame.new({x},3,0)")).exec().unwrap();
        pump(&lua,&ctx,&sched,2);
        lua.load(format!("check({touching})")).exec().unwrap();
    }
    for material in [2048,1792,896] {
        world::set_engine_property(&ctx,"ground","CollisionGeometry",platform(material),None).unwrap();
        pump(&lua,&ctx,&sched,2);
        lua.load(format!("check({})",material == 896)).exec().unwrap();
    }
    assert_eq!(eval::<String>(&lua,"return table.concat(events)"),"+-+-+");
}

#[test]
fn live_terrain_contacts_follow_received_ground_and_voxel_edits() {
    let (lua,ctx,sched) = setup_with(true,vec![json!({
        "id":"ground","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CanTouch":true,"CollisionGeometry":{"kind":"voxel_grid",
            "origin":[-2,0,-2],"cell_size":[2,2,4],"dimensions":[2,1,1],
            "occupancy":[true,true],"material":896}}
    })]);
    lua.load(r#"
        ground, root, events = workspace.Terrain, workspace.Tester.HumanoidRootPart, {}
        root.Touched:Connect(function(p)
            if p == ground then table.insert(events,"enter") end
        end)
        root.TouchEnded:Connect(function(p)
            if p == ground then table.insert(events,"exit") end
        end)
    "#).exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    assert_eq!(eval::<String>(&lua,"return table.concat(events,',')"),"enter");
    lua.load(r#"
        assert(table.find(root:GetTouchingParts(),ground))
        assert(table.find(ground:GetTouchingParts(),root))
        ground:Clear()
        ground:FillBlock(CFrame.new(0,2,0), Vector3.new(8,4,8), Enum.Material.Water)
    "#).exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    lua.load(r#"
        ground:FillBlock(CFrame.new(0,2,0), Vector3.new(8,4,8), Enum.Material.Rock)
    "#).exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    lua.load("ground.CanTouch = false").exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    assert_eq!(eval::<String>(&lua,"return table.concat(events,',')"),"enter,exit,enter,exit");
}

#[test]
fn character_only_listener_finds_unobserved_parts_in_its_world() {
    let mut wall = part("wall","Wall","ws",true,[3.,1.,2.],[0.,5.,0.]);
    wall["properties"]["CanQuery"] = json!(false);
    let (lua,ctx,sched) = setup_with(true,vec![wall,
        json!({"id":"preview","class_name":"WorldModel","name":"Preview","parent":"ws"}),
        part("other","Other","preview",true,[3.,1.,2.],[0.,5.,0.])]);
    lua.load(r#"
        events = {}
        local head = workspace.Tester.Head
        head.Touched:Connect(function(p) table.insert(events,"+"..p.Name) end)
        head.TouchEnded:Connect(function(p) table.insert(events,"-"..p.Name) end)
    "#).exec().unwrap();
    pump(&lua,&ctx,&sched,3);
    assert_eq!(eval::<String>(&lua,"return table.concat(events,',')"),"+Wall");
    lua.load(r#"
        assert(workspace.Tester.Head:GetTouchingParts()[1] == workspace.Wall)
        workspace.Wall.Touched:Connect(function() end)
    "#).exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    lua.load("workspace.Wall.Position = Vector3.new(100,5,0)").exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    assert_eq!(eval::<String>(&lua,"return table.concat(events,',')"),"+Wall,-Wall");
}

#[test]
fn numeric_sensor_groups_follow_received_membership_and_service_edits() {
    let mut pad = part("pad","Pad","ws",true,[4.,1.,2.],[0.,3.,0.]);
    pad["properties"]["CollisionGroupId"] = json!(3);
    pad["properties"]["CanCollide"] = json!(true);
    pad["server_owned"] = json!(true);
    let (lua,ctx,sched) = setup_with(true,vec![pad,json!({
        "id":"phys","class_name":"PhysicsService","parent":"game",
        "properties":{"CollisionGroups":"Default^0^-9\\Ghost^3^-2"}
    })]);
    world::set_engine_property(&ctx,"ws","TouchesUseCollisionGroups",json!(true),None).unwrap();
    lua.load(r#"
        pad,root = workspace.Pad,workspace.Tester.HumanoidRootPart
        names,ids,changed = 0,0,0
        pad.Changed:Connect(function(key)
            if key == "CollisionGroup" or key == "CollisionGroupId" then changed += 1 end
        end)
        pad:GetPropertyChangedSignal("CollisionGroup"):Connect(function() names += 1 end)
        pad:GetPropertyChangedSignal("CollisionGroupId"):Connect(function() ids += 1 end)
        events = ""
        pad.Touched:Connect(function(p) if p == root then events ..= "+" end end)
        pad.TouchEnded:Connect(function(p) if p == root then events ..= "-" end end)
        function check(group, allowed)
            assert(pad.CollisionGroup == group, tostring(pad.CollisionGroup))
            assert(pad.CollisionGroupId == (if group=="Ghost" then 3 else 0))
            assert(pad:CanCollideWith(root) == allowed)
            local copy = pad:Clone()
            copy.Parent = workspace
            assert(copy.CollisionGroup == group, "clone name: "..copy.CollisionGroup)
            assert(copy.CollisionGroupId == pad.CollisionGroupId, "clone id: "..copy.CollisionGroupId)
            assert(copy:CanCollideWith(root) == allowed)
            copy:Destroy()
            local ray = workspace:Raycast(Vector3.new(1.75,6,0),-Vector3.yAxis*5)
            assert((ray ~= nil and ray.Instance == pad) == allowed)
        end
    "#).exec().unwrap();
    pump(&lua,&ctx,&sched,3);
    lua.load("check('Ghost',false); assert(events=='',events)").exec().unwrap();
    for (seq,key,v,group,events) in [
        (1,"CollisionGroup",json!("Default"),"Default","+"),
        (2,"CollisionGroupId",json!(3),"Ghost","+-"),
        (3,"CollisionGroupReplicate",json!("\u{0}Default"),"Default","+-+"),
        (4,"CollisionGroupId",json!(3),"Ghost","+-+-"),
    ] {
        if seq == 4 {
            lua.load("pad.CollisionGroup = 'Ghost'; pad.CollisionGroup = 'Default'").exec().unwrap();
        }
        world::apply_delta_with_lua(&lua,&ctx,&json!({"version":1,"delta":true,"sequence":seq,
            "actions":[{"kind":"set","sequence":seq,"id":"pad","fields":{(key):v}}]}),None).unwrap();
        pump(&lua,&ctx,&sched,3);
        lua.load(format!("check('{group}',{})",group=="Default")).exec().unwrap();
        assert_eq!(eval::<String>(&lua,"return events"), events);
        let changes = if seq == 4 { 6 } else { seq };
        assert_eq!(eval::<(i32,i32)>(&lua,"return names,ids"), (changes,changes));
    }
    world::apply_delta_with_lua(&lua,&ctx,&json!({"version":1,"delta":true,"sequence":7,
        "actions":[
            {"kind":"set","sequence":5,"id":"pad","fields":{"CollisionGroup":"Ghost","CollisionGroupId":0}},
            {"kind":"set","sequence":6,"id":"pad","fields":{"CollisionGroupId":0}},
            {"kind":"set","sequence":7,"id":"pad","fields":{"CollisionGroupId":3}}
        ]}),None).unwrap();
    pump(&lua,&ctx,&sched,3);
    assert_eq!(eval::<(i32,i32)>(&lua,"return names,ids"), (8,8));
    assert_eq!(eval::<i32>(&lua,"return changed"), 8);
    world::set_engine_property(&ctx,"phys","CollisionGroups",json!("Default^0^-1\\Ghost^3^-1"),None).unwrap();
    pump(&lua,&ctx,&sched,3);
    lua.load("check('Ghost',true); assert(events=='+-+-+',events)").exec().unwrap();
}

#[test]
fn listener_free_stats_follow_group_and_membership_changes() {
    // Keep the bottom face clear of the torso and root at Y=4.
    let mut pad = part("pad","Pad","ws",true,[0.5;3],[0.,4.5,0.]);
    // A noncolliding pad requires a TouchTransmitter for GetTouchingParts.
    pad["properties"]["CanCollide"]=json!(true);
    let (lua,ctx,_) = setup_with(true,vec![pad]);
    let patch = |mask:&str| ctx.borrow_mut().snapshot.patch_client_data(
        [("workspaceSettings".to_owned(),json!({"CollisionGroups":mask,"TouchesUseCollisionGroups":true}))]
            .into_iter().collect());
    patch("Default^0^1\\Ghost^1^2");
    lua.load(r#"
        local pad=workspace.Pad
        local stats=game:GetService("Stats")
        function check(n)
            local parts=pad:GetTouchingParts()
            assert(#parts==n,tostring(#parts))
            if n==1 then assert(parts[1]==workspace.Tester.Head) end
            assert(stats.ContactsCount==n,tostring(stats.ContactsCount))
        end
        check(1)
        pad.CollisionGroup="Ghost"
        check(0)
    "#).exec().unwrap();
    patch("Default^0^3\\Ghost^1^3");
    lua.load("check(1)").exec().unwrap();
    patch("Default^0^1\\Ghost^1^2");
    lua.load("check(0)").exec().unwrap();
    assert!(lua.app_data_ref::<ActiveContacts>().is_none());
}

#[test]
fn character_filter_swap_retires_previous_sensor_before_new_entry() {
    let (lua, ctx, sched) = setup(true);
    world::set_engine_property(&ctx,"ws","CollisionGroups",json!("Default^0^1\\Ghost^1^2"),None).unwrap();
    world::set_engine_property(&ctx,"ws","TouchesUseCollisionGroups",json!(true),None).unwrap();
    lua.load(r#"
        root=workspace.Tester.HumanoidRootPart
        seen=""
        for _,name in {"A","B"} do
            local pad=Instance.new("Part",workspace)
            pad.Name=name
            pad.Anchored=true
            pad.CanCollide=false
            pad.Position=root.Position
            if name=="B" then pad.CollisionGroup="Ghost" end
            pad.Touched:Connect(function(p) if p==root then seen..="+"..name end end)
            pad.TouchEnded:Connect(function(p) if p==root then seen..="-"..name end end)
        end
    "#).exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    for (group, expected) in [("Ghost","+A-A+B"),("Default","+A-A+B-B+A")] {
        world::set_engine_property(&ctx,"hrp","CollisionGroup",json!(group),None).unwrap();
        pump(&lua,&ctx,&sched,2);
        assert_eq!(eval::<String>(&lua,"return seen"),expected);
    }
}

#[test]
fn live_character_queries_and_events_follow_collision_group_changes() {
    let (lua, ctx, sched) = setup(true);
    world::set_engine_property(&ctx,"ws","CollisionGroups",json!("Default^0^1\\Ghost^1^2"),None).unwrap();
    world::set_engine_property(&ctx,"ws","TouchesUseCollisionGroups",json!(true),None).unwrap();
    lua.load(r#"
        sensor, root = workspace.Sensor, workspace.Tester.HumanoidRootPart
        sensor.CollisionGroup = "Ghost"
        sensor.Position = root.Position
        events = {}
        sensor.Touched:Connect(function(p)
            if p == root then table.insert(events,"enter") end
        end)
        sensor.TouchEnded:Connect(function(p)
            if p == root then table.insert(events,"exit") end
        end)
        function check(active)
            for _,pair in {{sensor,root},{root,sensor}} do
                local n = 0
                for _,p in pair[1]:GetTouchingParts() do
                    if p == pair[2] then n += 1 end
                end
                assert(n == (if active then 1 else 0),pair[1].Name.." "..n)
            end
        end
    "#).exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    assert_eq!(eval::<usize>(&lua,"return #events"),0);
    lua.load("check(false); sensor.CollisionGroup='Default'").exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    lua.load("check(true); sensor.CollisionGroup='Ghost'").exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    lua.load("check(false)").exec().unwrap();
    world::set_engine_property(&ctx,"ws","TouchesUseCollisionGroups",json!(false),None).unwrap();
    pump(&lua,&ctx,&sched,2);
    lua.load("check(true)").exec().unwrap();
    assert_eq!(eval::<String>(&lua,"return table.concat(events,',')"),"enter,exit,enter");
}

#[test]
fn moving_union_gap_and_round_sensor_corners_do_not_fire_touches() {
    let mut house=part("house","House","ws",false,[69.13855743408203,25.416210174560547,58.92287063598633],
        [69.1,9.7,-15.5]);
    house["class_name"]=json!("UnionOperation");
    house["server_owned"]=json!(true);
    house["properties"]["PhysicalConfigData"]=json!({"$bytes_hex":crate::physical_config::tests::HOUSE_HITBOX});
    let mut ball=part("ball","Ball","ws",true,[2.;3],[1.8,3.,1.3]);
    ball["properties"]["Shape"]=json!(0);
    let (lua,ctx,sched)=setup_with(true,vec![house,ball,
        part("probe","Probe","ws",true,[2.,2.,1.],[100.,0.,0.])]);
    note_owned_mover(&lua,&ctx,"house");
    lua.load(r#"
        hits, ends = 0, 0
        for _,sensor in {workspace.Probe, workspace.Ball} do
            sensor.Touched:Connect(function(other)
                if other == workspace.House or other.Name == "HumanoidRootPart" then hits += 1 end
            end)
            sensor.TouchEnded:Connect(function(other)
                if other == workspace.House or other.Name == "HumanoidRootPart" then ends += 1 end
            end)
        end
    "#).exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    assert_eq!(eval::<usize>(&lua,"return hits"),0);
    lua.load("workspace.Probe.CFrame=CFrame.new(94.1,0.7,-11.5); workspace.Ball.CFrame=CFrame.new(1.6,3,1.1)").exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    assert_eq!(eval::<usize>(&lua,"return hits"),2);
    lua.load("workspace.Probe.CFrame=CFrame.new(100,0,0); workspace.Ball.CFrame=CFrame.new(1.8,3,1.3)").exec().unwrap();
    pump(&lua,&ctx,&sched,2);
    assert_eq!(eval::<usize>(&lua,"return ends"),2);
}

#[test]
fn a_union_touches_the_character_with_its_replicated_hulls() {
    // weird strict dad's house hitbox: standing in the garage (inside the
    // union's box, outside its hulls) is no touch; inside the house is.
    let (lua, ctx, sched) = setup(true);
    lua.load(
        r#"
        touched = {}
        local u = Instance.new("UnionOperation")
        u.Name = "HouseHitbox"
        u.Anchored = true
        u.CanCollide = false
        u.Size = Vector3.new(69.13855743408203, 25.416210174560547, 58.92287063598633)
        -- The character's root (0, 3, 0) sits at (30.9, -9.7, 15.5) in the union: the garage.
        u.CFrame = CFrame.new(-30.9, 12.7, -15.5)
        u.Parent = workspace
        u.Touched:Connect(function(other) table.insert(touched, other.Name) end)
    "#,
    )
    .exec()
    .unwrap();
    let union = world::children(&ctx, "ws")
        .into_iter()
        .find(|id| ctx.borrow().nodes.get(id).is_some_and(|n| n.name == "HouseHitbox"))
        .unwrap();
    world::set_engine_property(
        &ctx,
        &union,
        "PhysicalConfigData",
        json!({"$bytes_hex": crate::physical_config::tests::HOUSE_HITBOX}),
        None,
    )
    .unwrap();
    pump(&lua, &ctx, &sched, 2);
    assert_eq!(eval::<usize>(&lua, "return #touched"), 0, "the garage is outside the hulls");
    // Into the house: the root at (25, -9, 4) in the union.
    lua.load("workspace.HouseHitbox.CFrame = CFrame.new(-25, 12, -4)").exec().unwrap();
    pump(&lua, &ctx, &sched, 1);
    assert!(eval::<usize>(&lua, "return #touched") > 0, "inside a hull");
}

#[test]
fn an_owned_part_a_script_moves_into_a_listening_part_fires_touched_and_touch_ended_locally() {
    // sUNC after its list: it moves the server's unanchored FreakyBox part,
    // which this client owns, into the anchored "fff" and back, and waits for
    // fff's Touched. A real client simulates its owned part and fires the
    // touch locally (besides reporting it to the server).
    let mut hand = part("hand", "Hand", "ws", false, [4.0, 1.2, 2.0], [0.0, -300.0, 255.0]);
    hand["server_owned"] = json!(true);
    let (lua, ctx, sched) = setup_with(
        true,
        vec![hand, part("fff", "fff", "ws", true, [4.0, 1.0, 2.0], [0.0, -222.0, 450.0])],
    );
    lua.load(
        r#"
        touched, ended, handTouched = {}, {}, {}
        workspace.fff.Touched:Connect(function(other) table.insert(touched, other.Name) end)
        workspace.fff.TouchEnded:Connect(function(other) table.insert(ended, other.Name) end)
        workspace.Hand.Touched:Connect(function(other) table.insert(handTouched, other.Name) end)
    "#,
    )
    .exec()
    .unwrap();
    pump(&lua, &ctx, &sched, 2);
    // Moving a part nothing marked as owned fires nothing (a part this client
    // does not simulate is the server's to touch).
    lua.load("workspace.Hand.CFrame = CFrame.new(0, -221.5235, 451.1351)").exec().unwrap();
    pump(&lua, &ctx, &sched, 2);
    assert_eq!(eval::<usize>(&lua, "return #touched"), 0);
    lua.load("workspace.Hand.CFrame = CFrame.new(0, -255.5215, 450)").exec().unwrap();
    pump(&lua, &ctx, &sched, 2);

    frame_phases::character_touch::note_owned_mover(&lua,&ctx, "hand");
    lua.load("workspace.Hand.CFrame = CFrame.new(0, -221.5235, 451.1351)").exec().unwrap();
    pump(&lua, &ctx, &sched, 1);
    assert_eq!(eval::<String>(&lua, "return table.concat(touched, ',')"), "Hand");
    assert_eq!(eval::<String>(&lua, "return table.concat(handTouched, ',')"), "fff");
    pump(&lua, &ctx, &sched, 4);
    assert_eq!(eval::<usize>(&lua, "return #touched"), 1, "a lasting contact fires once");
    lua.load("workspace.Hand.CFrame = CFrame.new(0, -255.5215, 450)").exec().unwrap();
    pump(&lua, &ctx, &sched, 1);
    assert_eq!(eval::<String>(&lua, "return table.concat(ended, ',')"), "Hand");
    lua.load("workspace.Hand.CFrame = CFrame.new(0, -221.5235, 451.1351)").exec().unwrap();
    pump(&lua, &ctx, &sched, 1);
    assert_eq!(eval::<usize>(&lua, "return #touched"), 2, "each entry fires again");

    // Anchored, it is no longer the client's to simulate: the contact ends
    // silently and no new one starts.
    lua.load("workspace.Hand.Anchored = true workspace.Hand.CFrame = CFrame.new(0, -255.5215, 450) workspace.Hand.CFrame = CFrame.new(0, -221.5235, 451.1351)").exec().unwrap();
    pump(&lua, &ctx, &sched, 2);
    assert_eq!(eval::<usize>(&lua, "return #touched"), 2);
}
