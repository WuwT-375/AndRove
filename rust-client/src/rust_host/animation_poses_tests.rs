use super::*;
use crate::rust_host::{self, scheduler};
fn setup() -> (Lua, WorldRef) {
    let world=Rc::new(RefCell::new(world::World::from_snapshot(&json!({"version":1,"sequence":0,
        "services":{"Workspace":"workspace","RunService":"run"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"workspace","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
        {"id":"run","class_name":"RunService","name":"RunService","parent":"game","properties":{}}
    ]}),None).unwrap()));
    let lua = Lua::new();
    let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &scheduler).unwrap();
    rust_host::install_bindings(&lua, &world).unwrap();
    lua.load(r#"
        rig=Instance.new("Model",workspace);rig.Name="Rig"
        root=Instance.new("Part",rig);root.Name="Root";root.RootPriority=100
        arm=Instance.new("Part",rig);arm.Name="Arm";arm.CFrame=CFrame.new(4,0,0)
        joint=Instance.new("Motor6D",root);joint.Name="DifferentName";joint.Part0=root;joint.Part1=arm;joint.C0=CFrame.new(4,0,0)
        bone=Instance.new("Bone",arm);bone.Name="Bone";bone.CFrame=CFrame.new(0,2,0)
        controller=Instance.new("AnimationController",rig);animator=Instance.new("Animator",controller)
        function load(name)
            local a=Instance.new("Animation");a.AnimationId=name
            return animator:LoadAnimation(a)
        end
        track=load("test")
    "#).exec().unwrap();
    movement::flush_joint_poses(&lua, &world).unwrap();
    world.borrow_mut().effects.clear();
    (lua, world)
}
#[test]
fn repeated_joint_names_follow_the_authored_branch() {
    let (lua, ctx) = setup();
    lua.load(r#"
        function branch(name)
            local side=Instance.new("Part",rig)
            side.Name=name
            local hand=Instance.new("Part",rig)
            hand.Name="Hand"
            local wrist=Instance.new("Motor6D",rig)
            wrist.Part0,wrist.Part1=side,hand
            local finger=Instance.new("Bone",hand)
            finger.Name="Finger"
            local tip=Instance.new("Bone",finger)
            tip.Name="Tip"
            return side,tip
        end
        left,a=branch("Left")
        right,b=branch("Right")
    "#).exec().unwrap();
    let mut data=clip(4.);
    for (i,frame) in data["keyframes"].as_array_mut().unwrap().iter_mut().enumerate() {
        let factor=i as f64;
        frame["poses"]=json!([
            pose(&["Left","Hand","Finger","Tip"], 4.*factor),
            pose(&["Right","Hand","Finger","Tip"], -2.*factor)
        ]);
    }
    complete(&lua,"test",data);
    lua.load("track:Play(0)").exec().unwrap();
    step(&lua,&ctx,0.5);
    lua.load(r#"
        assert(a.Transform.X==1 and b.Transform.X==-0.5,tostring(a.Transform.X)..":"..b.Transform.X)
        assert(track:GetTargetInstance("Tip")==nil)
        left.Name,right.Name="Right","Left"
    "#).exec().unwrap();
    step(&lua,&ctx,0.5);
    lua.load("assert(a.Transform.X==-1 and b.Transform.X==2)").exec().unwrap();
    let mut single=clip(4.);
    for frame in single["keyframes"].as_array_mut().unwrap() {
        frame["poses"]=json!([pose(&["Left","Hand","Finger","Tip"], 3.)]);
    }
    lua.load("track:Stop(0); single=load('single')").exec().unwrap();
    complete(&lua,"single",single);
    lua.load(r#"
        assert(single:GetTargetInstance("Tip")==b)
        single:SetTargetInstance("Tip",a)
        single:Play(0)
    "#).exec().unwrap();
    step(&lua,&ctx,0.1);
    lua.load(r#"
        assert(a.Transform.X==3 and b.Transform.X==0)
        single:SetTargetInstance("Tip",nil)
    "#).exec().unwrap();
    step(&lua,&ctx,0.1);
    lua.load("assert(a.Transform.X==0 and b.Transform.X==3)").exec().unwrap();
    // The nearest ancestor (Hand) matches both, but neither side is
    // Center. A partial suffix must not broadcast the channel to both.
    let mut missing=clip(4.);
    for frame in missing["keyframes"].as_array_mut().unwrap() {
        frame["poses"]=json!([pose(&["Center","Hand","Finger","Tip"], 5.)]);
    }
    lua.load("single:Stop(0); missing=load('missing')").exec().unwrap();
    complete(&lua,"missing",missing);
    lua.load("missing:Play(0)").exec().unwrap();
    step(&lua,&ctx,0.1);
    lua.load(r#"
        assert(a.Transform.X==0 and b.Transform.X==0,tostring(a.Transform.X)..":"..b.Transform.X)
        assert(missing:GetTargetInstance("Tip")==nil)
        missing:SetTargetInstance("Tip",a)
    "#).exec().unwrap();
    step(&lua,&ctx,0.1);
    lua.load("assert(a.Transform.X==5 and b.Transform.X==0);missing:Stop(0)").exec().unwrap();
    let mut short=clip(4.);
    for frame in short["keyframes"].as_array_mut().unwrap() {
        frame["poses"]=json!([pose(&["Finger","Tip"], 2.)]);
    }
    lua.load("single:Stop(0); short=load('short')").exec().unwrap();
    complete(&lua,"short",short);
    lua.load("short:Play(0)").exec().unwrap();
    step(&lua,&ctx,0.1);
    lua.load("assert(a.Transform.X==2 and b.Transform.X==2)").exec().unwrap();
}

#[test]
fn applying_joint_velocities_to_an_idle_animator_still_validates_the_whole_list() {
    let (lua, _ctx)=setup();
    lua.load(r#"
        joint.Enabled=false
        arm.AssemblyLinearVelocity=Vector3.xAxis
        animator:ApplyJointVelocities({})
        animator:ApplyJointVelocities({joint})
        assert(not pcall(animator.ApplyJointVelocities,animator,{joint,root}))
        assert(arm.AssemblyLinearVelocity==Vector3.xAxis)
    "#).exec().unwrap();
}

#[test]
fn apply_joint_velocities_transfers_playback_only_after_separation() {
    let (lua, ctx)=setup();
    complete(&lua,"test",clip(4.));
    lua.load("track:Play(0); track:AdjustSpeed(2)").exec().unwrap();
    step(&lua, &ctx, 0.25);
    lua.load(r#"
        root.AssemblyLinearVelocity=Vector3.new(3,0,0)
        animator:ApplyJointVelocities({joint})
        assert(root.AssemblyLinearVelocity.X==3)
        joint.Enabled=false
        local weld=Instance.new("WeldConstraint",root)
        weld.Part0=root;weld.Part1=arm
        animator:ApplyJointVelocities({joint})
        assert(root.AssemblyLinearVelocity.X==3)
        weld:Destroy()
        arm.AssemblyLinearVelocity=Vector3.zero
        assert(not pcall(animator.ApplyJointVelocities,animator,{joint,arm}))
        assert(arm.AssemblyLinearVelocity==Vector3.zero)
        animator:ApplyJointVelocities({joint})
        local v=arm.AssemblyLinearVelocity
        assert(math.abs(v.X-7)<0.01, tostring(v))
        assert(track.TimePosition==0.5)
        joint.Parent=nil
        track:AdjustSpeed(-1)
        animator:ApplyJointVelocities({joint})
        assert(math.abs(arm.AssemblyLinearVelocity.X-1)<0.01)
        arm.Anchored=true
        root.AssemblyLinearVelocity=Vector3.new(9,0,0)
        local old=arm.AssemblyLinearVelocity
        animator:ApplyJointVelocities({joint})
        assert(arm.AssemblyLinearVelocity==old)
    "#).exec().unwrap();
}

#[test]
fn tiny_fade_on_one_limb_does_not_erase_another_limbs_velocity() {
    let (lua, ctx) = setup();
    lua.load(r#"
        other=load("other")
        leg=Instance.new("Part",rig);leg.Name="Leg"
        hip=Instance.new("Motor6D",root)
        hip.Part0=root;hip.Part1=leg
    "#).exec().unwrap();
    complete(&lua,"test",clip(4.));
    let mut data=clip(2.);
    for frame in data["keyframes"].as_array_mut().unwrap() {
        frame["poses"]=json!([pose(&["Root","Leg"],1.)]);
    }
    complete(&lua,"other",data);
    lua.load("track:Play(0);other:Play(0)").exec().unwrap();
    step(&lua,&ctx,1.);
    lua.load(r#"
        joint.Enabled=false;hip.Enabled=false
        other:AdjustWeight(0,1e-14)
        animator:ApplyJointVelocities({hip,joint})
        assert(math.abs(arm.AssemblyLinearVelocity.X-2)<.001,tostring(arm.AssemblyLinearVelocity))
        assert(math.abs(leg.AssemblyLinearVelocity.X/1e14+1)<.001,tostring(leg.AssemblyLinearVelocity))
    "#).exec().unwrap();
}

#[test]
fn detached_joint_velocity_includes_scaled_track_fades_without_advancing_them() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load(r#"
        rig:ScaleTo(2)
        track:Play(0,1,0);track.TimePosition=1
        track:AdjustWeight(0,.5)
        joint.Enabled=false
        function checkVelocity(expected)
            local before=track.WeightCurrent
            animator:ApplyJointVelocities({joint})
            local v=arm.AssemblyLinearVelocity-root.AssemblyLinearVelocity
            assert(math.abs(v.X-expected)<.001,tostring(v))
            assert(track.WeightCurrent==before and track.TimePosition==1)
        end
    "#).exec().unwrap();
    step(&lua, &ctx, 0.25);
    lua.load("checkVelocity(-8);track:AdjustWeight(1,.25)").exec().unwrap();
    step(&lua, &ctx, 0.2499);
    lua.load("checkVelocity(8)").exec().unwrap();
    step(&lua, &ctx, 0.01);
    lua.load("checkVelocity(0);track:Stop(.25)").exec().unwrap();
    step(&lua, &ctx, 0.125);
    lua.load("checkVelocity(-16)").exec().unwrap();
    step(&lua, &ctx, 0.25);
    lua.load("track:Play(.25,1,0);track.TimePosition=1;checkVelocity(16)").exec().unwrap();
}

#[test]
fn apply_joint_velocities_includes_spin_and_inherited_motion_in_order() {
    let (lua,ctx)=setup();
    let mut data=clip(4.);
    data["keyframes"][1]["poses"][0]["rotation"]=json!([0.,-1.,0.,1.,0.,0.,0.,0.,1.]);
    complete(&lua,"test",data);
    lua.load("track:Play(0)").exec().unwrap();
    step(&lua,&ctx,0.75);
    lua.load(r#"
        joint.Parent=nil
        root.AssemblyAngularVelocity=Vector3.zAxis
        local hand=Instance.new("Part",rig); hand.Name="Bone"
        hand.CFrame=arm.CFrame
        local nextJoint=Instance.new("Motor6D")
        nextJoint.Part0=arm;nextJoint.Part1=hand
        animator:ApplyJointVelocities({joint,nextJoint})
        local v=arm.AssemblyLinearVelocity
        assert(math.abs(v.Y-arm.Position.X)<0.01,tostring(v))
        local w=arm.AssemblyAngularVelocity.Z
        assert(math.abs(w-1-math.pi/4)<0.05,tostring(w))
        local dv=hand.AssemblyLinearVelocity-v
        assert(math.abs(dv.Magnitude-1)<0.01,tostring(dv))
        assert(math.abs(hand.AssemblyAngularVelocity.Z-w)<0.01)
    "#).exec().unwrap();
}

fn pose(path: &[&str], x: f64) -> Json {
    json!({"path":path,"position":[x,0.,0.],"rotation":[1.,0.,0.,0.,1.,0.,0.,0.,1.],"weight":1.})
}
fn clip(x: f64) -> Json {
    json!({"version":1,"kind":"KeyframeSequence","length":2.,"looped":false,"priority":1000,
    "keyframes":[{"time":0.,"name":"Start","markers":[],"poses":[pose(&["Root","Arm"],0.),pose(&["Root","Arm","Bone"],0.)]},
    {"time":2.,"name":"End","markers":[],"poses":[pose(&["Root","Arm"],x),pose(&["Root","Arm","Bone"],x/2.)]}]})
}
fn complete(lua: &Lua, reference: &str, value: Json) {
    super::super::complete_animation_requests(lua, &json!([{"reference":reference,"clip":value}]))
        .unwrap();
}

#[test]
fn animation_player_drives_and_releases_joint_and_bone_poses() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load(r#"
        player=Instance.new("AnimationPlayer",rig)
        player.AnimationContent=Content.fromUri("test")
        player:Play()
    "#).exec().unwrap();
    step(&lua, &ctx, 1.);
    lua.load(r#"
        assert(player.TimePosition==1)
        assert(joint.Transform.X==2 and bone.Transform.X==1, tostring(joint.Transform))
        player:Pause()
    "#).exec().unwrap();
    step(&lua, &ctx, 0.25);
    lua.load("assert(joint.Transform.X==2 and bone.Transform.X==1); player:Play()").exec().unwrap();
    step(&lua, &ctx, 0.5);
    lua.load("assert(joint.Transform.X==3 and bone.Transform.X==1.5); player:Stop()").exec().unwrap();
    step(&lua, &ctx, 0.);
    lua.load("assert(joint.Transform==CFrame.identity and bone.Transform==CFrame.identity)").exec().unwrap();
}

#[test]
fn fast_blends_preserve_clock_pose_and_loop_events() {
    for speed in [600_f64, -600., 200_000., -200_000.] {
        for watched in [false, true] {
            let (lua, ctx) = setup();
            start_blend(&lua);
            step(&lua, &ctx, 0.);
            for name in ["Idle", "Walk", "Run"] { complete(&lua, name, clip(4.)); }
            lua.globals().set("speed", speed).unwrap();
            lua.load(r#"
                movement.Looped = true
                movement.TimePosition = speed > 0 and 0 or 2
                movement:AdjustSpeed(speed)
                loops = 0
            "#).exec().unwrap();
            if watched {
                lua.load("movement.DidLoop:Connect(function() loops += 1 end)").exec().unwrap();
            }
            step(&lua, &ctx, 1. + 0.5 / speed.abs());
            let sched = lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
            scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_secs(1));
            lua.load(r#"
                assert(movement.IsPlaying)
                local expected = speed > 0 and .5 or 1.5
                assert(math.abs(movement.TimePosition - expected) < .001, tostring(movement.TimePosition))
                assert(math.abs(joint.Transform.X - expected * 2) < .001, tostring(joint.Transform.X))
            "#).exec().unwrap();
            let expected = if watched { ((speed.abs() / 2.) as usize).min(1024) } else { 0 };
            assert_eq!(lua.globals().get::<usize>("loops").unwrap(), expected);
        }
    }
}

#[test]
fn blend_event_budget_never_stops_the_graph_clock() {
    for watch in ["", "movement.KeyframeReached:Connect(function() end)",
        "movement:GetMarkerReachedSignal('other'):Connect(function() end)"] {
        let (lua, ctx) = setup();
        start_blend(&lua);
        step(&lua, &ctx, 0.);
        for name in ["Idle", "Walk", "Run"] {
            let mut data = clip(4.);
            data["keyframes"][0]["markers"] = Json::Array(vec![json!({"name":"noise","value":"x"}); 600]);
            complete(&lua, name, data);
        }
        lua.load("movement.Looped=true; movement:AdjustSpeed(400)").exec().unwrap();
        lua.load(watch).exec().unwrap();
        step(&lua, &ctx, 1.00125);
        lua.load(r#"
            assert(movement.IsPlaying, "event overflow stopped graph")
            assert(math.abs(movement.TimePosition - .5) < .001, tostring(movement.TimePosition))
        "#).exec().unwrap();
    }
}

#[test]
fn blend_graph_samples_adjacent_motion_and_extrapolates_position() {
    let (lua,ctx)=setup();
    start_blend(&lua);
    check_blend_samples(&lua, &ctx);
}

fn start_blend(lua: &Lua) {
    start_blend_for(lua, false);
}

#[test]
fn extrapolated_blend_uses_nearest_pair_for_velocity_and_player_pose() {
    for player in [false,true] {
        let (lua,ctx)=setup();
        start_blend_for(&lua,player);
        step(&lua,&ctx,0.);
        for (name,x) in [("Idle",0.),("Walk",4.),("Run",12.)] {
            complete(&lua,name,clip(x));
        }
        lua.load("movement:SetParameter('Travel',1.25)").exec().unwrap();
        step(&lua,&ctx,0.5);
        lua.load(r#"
            assert(math.abs(joint.Transform.X-4)<.001,tostring(joint.Transform.X))
            if not usePlayer then
                joint.Enabled=false
                animator:ApplyJointVelocities({joint})
                assert(math.abs(arm.AssemblyLinearVelocity.X-8)<.01,tostring(arm.AssemblyLinearVelocity.X))
            end
        "#).exec().unwrap();
    }
}

#[test]
fn preload_registered_blend_waits_for_unique_inputs_without_starting_playback() {
    for shared in [false, true] {
        let (lua, ctx) = setup();
        lua.globals().set("sharedWindows", shared).unwrap();
        lua.globals().set("preloadOnly", true).unwrap();
        start_blend_for(&lua, false);
        let sched = lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
        let pump = || {
            let report = scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_millis(100));
            assert!(report.errors.is_empty(), "{:?}", report.errors);
        };
        pump();
        let inputs: &[&str] = if shared { &["Shared"] } else { &["Idle","Walk","Run"] };
        assert_eq!(ctx.borrow().effects.get("animation_requests").and_then(Json::as_array).map(Vec::len), Some(inputs.len()));
        for &name in inputs {
            lua.load("assert(not finished)").exec().unwrap();
            complete(&lua, name, clip(4.));
            pump();
            assert_eq!(lua.globals().get::<mlua::Table>("seen").unwrap().get::<usize>(name).unwrap(), 1);
        }
        lua.load("assert(finished and not movement.IsPlaying and seen[graphId] == 1)").exec().unwrap();
    }
}

#[test]
fn blend_admission_counts_unique_sources_and_never_queues_a_partial_graph() {
    for player in [false, true] {
        for shared in [false, true] {
            let (lua, ctx) = setup();
            // Leave one slot for the graph itself and one for a source.
            let fill = MAX_ANIMATION_REFERENCES - 2 - ensure_store(&lua).animation_count();
            ensure_store(&lua).animation_requested.extend((0..fill).map(|n| format!("pending{n}")));
            lua.globals().set("sharedWindows", shared).unwrap();
            start_blend_for(&lua, player);
            step(&lua, &ctx, 0.);
            let w = ctx.borrow();
            let rows = w.effects.get("animation_requests").and_then(Json::as_array);
            if shared {
                assert_eq!(rows.unwrap(), &[json!({"reference":"Shared"})]);
            } else {
                assert!(rows.is_none_or(Vec::is_empty));
            }
            drop(w);
            assert_eq!(lua.load("return movement.IsPlaying").eval::<bool>().unwrap(), shared);
        }
    }
}

#[test]
fn animation_player_loads_and_blends_graph_inputs_without_an_active_track() {
    let (lua, ctx) = setup();
    start_blend_for(&lua, true);
    step(&lua, &ctx, 0.);
    for (name, x) in [("Idle", 0.), ("Walk", 4.), ("Run", 12.)] {
        assert!(ctx.borrow().effects["animation_requests"].as_array().unwrap()
            .iter().any(|r| r["reference"] == name), "missing {name}");
        complete(&lua, name, clip(x));
    }
    step(&lua, &ctx, 1.);
    lua.load(r#"
        assert(math.abs(joint.Transform.X-1)<.001, tostring(joint.Transform))
        movement:SetParameter("Tempo",0)
        movement:SetParameter("Travel",.75)
    "#).exec().unwrap();
    step(&lua, &ctx, 0.25);
    lua.load(r#"
        assert(movement.TimePosition==1)
        assert(math.abs(joint.Transform.X-4)<.001 and math.abs(bone.Transform.X-2)<.001)
        movement:Destroy()
    "#).exec().unwrap();
    step(&lua, &ctx, 0.);
    lua.load("assert(joint.Transform.X==0 and bone.Transform.X==0)").exec().unwrap();
}

fn start_blend_for(lua: &Lua, player: bool) {
    start_blend_expression(lua,player,"Travel");
}

fn start_blend_expression(lua: &Lua, player: bool, expression: &str) {
    lua.globals().set("usePlayer", player).unwrap();
    lua.globals().set("positionExpression",expression).unwrap();
    lua.load(r#"
        local g=Instance.new("AnimationGraphDefinition")
        g:SetAttribute("Travel",.25)
        g:SetAttribute("Stride",1)
        g:SetAttribute("Grounded",true)
        g:SetAttribute("Move",Vector3.zero)
        g:SetAttribute("Facing",CFrame.new(.25,0,0))
        g:SetAttribute("Stick",Vector2.zero)
        g:SetAttribute("Tint",Color3.new())
        g:SetAttribute("Mode","walk")
        if enumGraph then g:SetAttribute("Motion",Enum.HumanoidStateType.Running) end
        g:SetAttribute("Tempo",1)
        local function node(kind)
            local n=Instance.new("AnimationNodeDefinition",g)
            n.NodeType=kind
            return n
        end
        local function wire(target,key,source)
            local w=Instance.new("ObjectValue",target)
            w.Name,w.Value=key,source
            return w
        end
        local types=Enum.AnimationNodeType
        local blend=node(if planar then types.Blend2DNode else types.Blend1DNode)
        if polar then blend:SetAttribute("InputMode",Enum.AnimationNodeBlend2DInputMode.Polar) end
        if unsynced then blend:SetAttribute("PhaseSync",Enum.AnimationNodePhaseSync.Unsynced) end
        local output=blend
        if nestedBlend then
            output=node(types.AddNode)
            wire(output,"Base",blend)
            local silent=node(types.ClipNode)
            silent:SetAttribute("AnimationId","Idle")
            wire(output,"Additive",silent)
            output:SetAttribute("Weight",0)
        end
        wire(node(types.GraphOutput),"Pose",output)
        local expr=Instance.new("AnimationValueNodeDefinition",g)
        expr.NodeType=Enum.AnimationValueNodeType.Expression
        expr:SetAttribute("Expression",positionExpression)
        wire(blend,if planar then "X" else "Position",Instance.new("AnimationValueOutputDefinition",expr))
        if planar then
            local y=Instance.new("AnimationValueNodeDefinition",g)
            y.NodeType=Enum.AnimationValueNodeType.Expression
            y:SetAttribute("Expression","Stick.Y")
            wire(blend,"Y",Instance.new("AnimationValueOutputDefinition",y))
        end
        local speed=Instance.new("AnimationValueNodeDefinition",g)
        speed.NodeType=Enum.AnimationValueNodeType.Expression
        speed:SetAttribute("Expression","Tempo")
        wire(blend,"Speed",Instance.new("AnimationValueOutputDefinition",speed))
        local function speedWrapper(n)
            local wrapper=node(speedMask and types.MaskNode or types.SpeedNode)
            if staleWrapper then
                wrapper:AddInputPin("Old")
                wire(wrapper,"Old",node(types.ClipNode))
                wrapper:RemoveInputPin("Old")
            end
            if speedMask then
                local mask=wire(wrapper,"Mask",nil)
                mask:SetAttribute("Arm",1)
                mask:SetAttribute("Bone",1)
            end
            wire(wrapper,"Pose",n)
            return wrapper
        end
        for _,pair in {{"Run",1},{"Idle",0},{"Walk",.5}} do
            local n=node(types.ClipNode)
            n:SetAttribute("AnimationId",pair[1])
            if onceRun and pair[1]=="Run" then
                n:SetAttribute("PlayMode",Enum.AnimationNodePlayMode[onceRun])
            end
            if liveStride and pair[1]=="Run" then
                local drive=Instance.new("AnimationValueNodeDefinition",g)
                drive.NodeType=Enum.AnimationValueNodeType.Expression
                drive:SetAttribute("Expression","Stride")
                if usePlayer or speedMask then
                    n=speedWrapper(n)
                end
                wire(n,"Speed",Instance.new("AnimationValueOutputDefinition",drive))
            end
            if childSpeed and pair[1]=="Run" then
                n:SetAttribute("Speed",childSpeed)
                if wrapperSpeed then
                    local wrapper=speedWrapper(n)
                    wrapper:SetAttribute("Speed",wrapperSpeed)
                    n=wrapper
                end
            end
            if bounceRun and pair[1]=="Run" then
                n:SetAttribute("PlayMode",Enum.AnimationNodePlayMode.PingPong)
            end
            if sharedWindows then
                n:SetAttribute("AnimationId","Shared")
                if pair[1]=="Run" then
                    n:SetAttribute("Trim",true)
                    n:SetAttribute("TrimStart",1)
                    n:SetAttribute("TrimEnd",2)
                    n:SetAttribute("Reverse",true)
                end
            end
            blend:AddInputPin(pair[1])
            if maskRun and pair[1]=="Run" then
                for _,amount in {.5,.25} do
                    local m=node(types.MaskNode)
                    wire(m,"Pose",n)
                    local mask=wire(m,"Mask",nil)
                    mask:SetAttribute("Arm",if hideRunArm then 0 else amount)
                    mask:SetAttribute("Bone",1)
                    n=m
                end
            end
            local pin=wire(blend,pair[1],n)
            if planar then
                local xy=planar[pair[1]]
                pin:SetAttribute("X",xy[1])
                pin:SetAttribute("Y",xy[2])
            else pin:SetAttribute("Position",pair[2]) end
            if livePins and livePins[pair[1]] then
                for key,formula in livePins[pair[1]] do
                    local v=Instance.new("AnimationValueNodeDefinition",g)
                    v.NodeType=Enum.AnimationValueNodeType.Expression
                    v:SetAttribute("Expression",formula)
                    wire(pin,key,Instance.new("AnimationValueOutputDefinition",v))
                end
            end
            if removedPin==pair[1] then blend:RemoveInputPin(pair[1]) end
        end
        local id=game:GetService("AnimationClipProvider"):RegisterAnimationClip(g)
        if preloadOnly then
            movement=Instance.new("AnimationPlayer",rig)
            movement.AutoPlay=false
            movement.AnimationContent=Content.fromUri(id)
            graphId=id
            seen={}
            task.spawn(function()
                game:GetService("ContentProvider"):PreloadAsync({id,movement},function(uri,status)
                    if status==Enum.AssetFetchStatus.Success then seen[uri]=(seen[uri] or 0)+1 end
                end)
                finished=true
            end)
            return
        end
        if usePlayer then
            movement=Instance.new("AnimationPlayer",rig)
            movement.AnimationContent=Content.fromUri(id)
            movement:Play()
        else
            movement=load(id)
            movement:Play(0)
        end
    "#).exec().unwrap();
}

#[test]
fn live_blend_pin_coordinates_follow_track_and_player_parameters() {
    for player in [false,true] {
        for planar in [false,true] {
            let (lua,ctx)=setup();
            lua.load(if planar {
                "planar={Idle={0,0},Walk={1,0},Run={0,1}}; livePins={Walk={X='Stride'},Run={Y='Stride'}}"
            } else {
                "livePins={Walk={Position='Stride*.5'}}"
            }).exec().unwrap();
            start_blend_for(&lua,player);
            step(&lua,&ctx,0.);
            for (name,x) in [("Idle",0.),("Walk",4.),("Run",12.)] {
                complete(&lua,name,clip(x));
            }
            if planar {
                lua.load("movement:SetParameter('Stick', Vector2.new(0,.25))").exec().unwrap();
            }
            step(&lua,&ctx,1.);
            let check=|x:f64| {
                let actual:f64=lua.load("return joint.Transform.X").eval().unwrap();
                assert!((actual-x).abs()<0.001,"player={player} planar={planar}: {actual} != {x}");
            };
            check(if planar {2.} else {1.});
            lua.load("movement:SetParameter('Stride',.5)").exec().unwrap();
            step(&lua,&ctx,0.);
            check(if planar {4.} else {2.});
            lua.load("movement:SetParameter('Stride',3)").exec().unwrap();
            step(&lua,&ctx,0.);
            check(if planar {2./3.} else {1.5});
            lua.load("movement:SetParameter('Stride',nil)").exec().unwrap();
            step(&lua,&ctx,0.);
            check(if planar {2.} else {1.});
        }
    }
}

#[test]
fn graph_frame_inputs_match_luau_transforms() {
    let (lua,ctx)=setup();
    start_blend_expression(&lua,false,"Facing.X + math.abs(Facing.LookVector.X)*.5");
    for (name,x) in [("Idle",0.),("Walk",4.),("Run",12.)] {
        complete(&lua,name,clip(x));
    }
    step(&lua,&ctx,1.);
    lua.load("assert(joint.Transform.X==1); movement:SetParameter('Facing',CFrame.new(.25,0,0)*CFrame.Angles(0,math.pi/2,0))").exec().unwrap();
    step(&lua,&ctx,0.);
    lua.load("assert(math.abs(joint.Transform.X-4)<.001);movement:SetParameter('Facing',nil)").exec().unwrap();
    step(&lua,&ctx,0.);
    lua.load("assert(joint.Transform.X==1)").exec().unwrap();
}

#[test]
fn animation_graph_vector_drivers_follow_runtime_and_default_values() {
    let (lua,ctx)=setup();
    start_blend_expression(&lua,false,"Move.Magnitude + Stick.X + Tint.G");
    for (name,x) in [("Idle",0.),("Walk",4.),("Run",12.)] {
        complete(&lua,name,clip(x));
    }
    step(&lua,&ctx,1.);
    lua.load(r#"
        assert(joint.Transform.X==0)
        movement:SetParameter("Move",Vector3.new(.3,0,.4))
        movement:SetParameter("Stick",Vector2.new(.125,0))
        movement:SetParameter("Tint",Color3.new(0,.125,0))
    "#).exec().unwrap();
    step(&lua,&ctx,0.);
    lua.load("assert(math.abs(joint.Transform.X-4)<.001); movement:SetParameter('Move',nil)").exec().unwrap();
    step(&lua,&ctx,0.);
    lua.load("assert(math.abs(joint.Transform.X-1)<.001)").exec().unwrap();
}

#[test]
fn graph_space_conversions_update_locomotion_when_facing_changes() {
    for player in [false,true] {
        let (lua,ctx)=setup();
        start_blend_expression(&lua,player,
            "local v=Facing:VectorToObjectSpace(Move)\nreturn math.abs(v.X)");
        step(&lua,&ctx,0.);
        for (name,x) in [("Idle",0.),("Walk",4.),("Run",12.)] {
            complete(&lua,name,clip(x));
        }
        step(&lua,&ctx,1.);
        lua.load("assert(joint.Transform.X==0); movement:SetParameter('Move',Vector3.xAxis)").exec().unwrap();
        step(&lua,&ctx,0.);
        lua.load("assert(joint.Transform.X==6); movement:SetParameter('Facing',CFrame.new(100,0,10)*CFrame.Angles(0,math.pi/2,0))").exec().unwrap();
        step(&lua,&ctx,0.);
        lua.load("assert(math.abs(joint.Transform.X)<.001); movement:SetParameter('Facing',nil)").exec().unwrap();
        step(&lua,&ctx,0.);
        lua.load("assert(joint.Transform.X==6)").exec().unwrap();
    }
}

#[test]
fn graph_face_parameter_guides_directional_blend() {
    for player in [false, true] {
        let (lua, ctx) = setup();
        start_blend_expression(&lua, player,
            "local axis=Vector3.FromAxis(Enum.Axis.Z) return Vector3.FromNormalId(Mode):Dot(axis)*.5+.5");
        step(&lua, &ctx, 0.);
        for (name, x) in [("Idle", 0.), ("Walk", 4.), ("Run", 12.)] {
            complete(&lua, name, clip(x));
        }
        for (face, x) in [("Enum.NormalId.Back", 6), ("'Front'", 0), ("Enum.NormalId.Top", 2)] {
            lua.load(format!("movement:SetParameter('Mode',{face})")).exec().unwrap();
            step(&lua, &ctx, 1.);
            lua.load(format!("assert(joint.Transform.X=={x},\"{face}: \"..joint.Transform.X)")).exec().unwrap();
        }
    }
}

#[test]
fn graph_enum_blend_tracks_typed_overrides_and_defaults() {
    for player in [false, true] {
        let (lua, ctx) = setup();
        lua.globals().set("enumGraph", true).unwrap();
        start_blend_expression(&lua, player,
            "if Motion==Enum.HumanoidStateType.Running then return 1 end\nreturn if Motion.Name=='Swimming' then 0.5 else 0");
        step(&lua, &ctx, 0.);
        for (name, x) in [("Idle", 0.), ("Walk", 4.), ("Run", 12.)] {
            complete(&lua, name, clip(x));
        }
        step(&lua, &ctx, 1.);
        lua.load("assert(joint.Transform.X==6)").exec().unwrap();
        for (state, expected) in [
            ("Enum.HumanoidStateType.Swimming", 2),
            ("Enum.HumanoidStateType.Jumping", 0),
            ("nil", 6),
        ] {
            lua.load(format!("movement:SetParameter('Motion',{state})")).exec().unwrap();
            step(&lua, &ctx, 0.);
            lua.load(format!("assert(joint.Transform.X=={expected},'{state}: '..joint.Transform.X)")).exec().unwrap();
        }
    }
}

#[test]
fn graph_fuzzy_frame_blend_tracks_translation_and_rotation() {
    for player in [false, true] {
        let (lua, ctx) = setup();
        start_blend_expression(&lua, player,
            "return if Facing:FuzzyEq(CFrame.identity,.01) then 0 else 1");
        step(&lua, &ctx, 0.);
        for (name, x) in [("Idle", 0.), ("Walk", 4.), ("Run", 12.)] {
            complete(&lua, name, clip(x));
        }
        step(&lua, &ctx, 1.);
        for (frame, expected) in [
            ("CFrame.Angles(0,.02,0)", 6),
            ("CFrame.Angles(0,.005,0)", 0),
            ("CFrame.new(0,0,.02)", 6),
            ("CFrame.identity", 0),
            ("nil", 6), // Clearing restores the graph's .25-stud offset.
        ] {
            lua.load(format!("movement:SetParameter('Facing',{frame})")).exec().unwrap();
            step(&lua, &ctx, 0.);
            lua.load(format!("assert(joint.Transform.X=={expected},'{frame}: '..joint.Transform.X)")).exec().unwrap();
        }
    }
}

#[test]
fn graph_yaw_blend_tracks_orientation_changes() {
    for player in [false, true] {
        let (lua, ctx) = setup();
        start_blend_expression(&lua, player,
            "local _,yaw,_=Facing:ToOrientation()\nreturn math.abs(yaw)/(math.pi/2)");
        step(&lua, &ctx, 0.);
        for (name, x) in [("Idle", 0.), ("Walk", 4.), ("Run", 12.)] {
            complete(&lua, name, clip(x));
        }
        step(&lua, &ctx, 1.);
        lua.load("assert(joint.Transform.X==0); movement:SetParameter('Facing',CFrame.fromOrientation(.3,-math.pi/2,.1))").exec().unwrap();
        step(&lua, &ctx, 0.);
        lua.load("assert(math.abs(joint.Transform.X-6)<.001); movement:SetParameter('Facing',nil)").exec().unwrap();
        step(&lua, &ctx, 0.);
        lua.load("assert(joint.Transform.X==0)").exec().unwrap();
    }
}

#[test]
fn graph_aim_frame_follows_live_direction_and_facing() {
    for player in [false, true] {
        let (lua, ctx) = setup();
        start_blend_expression(&lua, player,
            "if Move.Magnitude==0 then return 0 end\nlocal aim=CFrame.lookAlong(Facing.Position,Move,Facing.UpVector)\nreturn math.abs(aim.LookVector:Dot(Facing.RightVector))");
        step(&lua, &ctx, 0.);
        for (name, x) in [("Idle", 0.), ("Walk", 4.), ("Run", 12.)] {
            complete(&lua, name, clip(x));
        }
        step(&lua, &ctx, 1.);
        lua.load("assert(joint.Transform.X==0); movement:SetParameter('Move',Vector3.xAxis*4)").exec().unwrap();
        step(&lua, &ctx, 0.);
        lua.load("assert(joint.Transform.X==6); movement:SetParameter('Facing',CFrame.Angles(0,math.pi/2,0))").exec().unwrap();
        step(&lua, &ctx, 0.);
        lua.load("assert(math.abs(joint.Transform.X)<.001)").exec().unwrap();
    }
}

#[test]
fn graph_turn_angle_drives_directional_blend() {
    for player in [false, true] {
        let (lua, ctx) = setup();
        start_blend_expression(&lua, player,
            "if Move:FuzzyEq(Vector3.zero) then return 0 end\nreturn Facing.LookVector:Angle(Move,Vector3.yAxis) > 0 and 1 or 0");
        step(&lua, &ctx, 0.);
        for (name, x) in [("Idle", 0.), ("Walk", 4.), ("Run", 12.)] {
            complete(&lua, name, clip(x));
        }
        step(&lua, &ctx, 1.);
        lua.load("assert(joint.Transform.X==0); movement:SetParameter('Move',-Vector3.xAxis)").exec().unwrap();
        step(&lua, &ctx, 0.);
        lua.load("assert(joint.Transform.X==6); movement:SetParameter('Move',Vector3.xAxis)").exec().unwrap();
        step(&lua, &ctx, 0.);
        lua.load("assert(joint.Transform.X==0)").exec().unwrap();
    }
}

#[test]
fn graph_vector_methods_drive_live_movement_blends() {
    for player in [false,true] {
        let (lua,ctx)=setup();
        start_blend_expression(&lua,player,
            "local forward = Facing.LookVector:Cross(Vector3.yAxis)\nreturn Move:Lerp(forward, Travel):Dot(forward)");
        step(&lua,&ctx,0.);
        for (name,x) in [("Idle",0.),("Walk",4.),("Run",12.)] {
            complete(&lua,name,clip(x));
        }
        step(&lua,&ctx,1.);
        lua.load("assert(joint.Transform.X==1); movement:SetParameter('Move',Vector3.xAxis)").exec().unwrap();
        step(&lua,&ctx,0.);
        lua.load("assert(joint.Transform.X==6); movement:SetParameter('Move',nil)").exec().unwrap();
        step(&lua,&ctx,0.);
        lua.load("assert(joint.Transform.X==1)").exec().unwrap();
    }
}

#[test]
fn conditional_blend_tracks_live_parameters_and_resets() {
    for player in [false,true] {
        let (lua,ctx)=setup();
        start_blend_expression(&lua,player,
            "if not Grounded then return 0 end\nlocal sprint = 'state_'..Mode == 'state_run'\nreturn if sprint then math.log(2,2) else Travel");
        step(&lua,&ctx,0.);
        for (name,x) in [("Idle",0.),("Walk",4.),("Run",12.)] {
            complete(&lua,name,clip(x));
        }
        step(&lua,&ctx,1.);
        lua.load("assert(joint.Transform.X==1); movement:SetParameter('Mode','run')").exec().unwrap();
        step(&lua,&ctx,0.);
        lua.load("assert(joint.Transform.X==6); movement:SetParameter('Grounded',false)").exec().unwrap();
        step(&lua,&ctx,0.);
        lua.load("assert(joint.Transform.X==0); movement:SetParameter('Grounded',nil); movement:SetParameter('Mode',nil)").exec().unwrap();
        step(&lua,&ctx,0.);
        lua.load("assert(joint.Transform.X==1)").exec().unwrap();
    }
}

fn layer_graph(kind: &str) -> (Lua,WorldRef) {
    masked_layer_graph(kind,1.)
}

fn masked_layer_graph(kind: &str,base_weight:f64) -> (Lua,WorldRef) {
    masked_layer_at_speed(kind,base_weight,1.)
}

fn masked_layer_at_speed(kind: &str,base_weight:f64,speed:f64) -> (Lua,WorldRef) {
    let (lua,ctx)=setup();
    lua.globals().set("layerSpeed",speed).unwrap();
    lua.globals().set("baseWeight",base_weight).unwrap();
    lua.globals().set("layerKind",kind).unwrap();
    lua.load(r#"
        local g=Instance.new("AnimationGraphDefinition")
        g:SetAttribute("Gain",.5)
        local function node(kind)
            local n=Instance.new("AnimationNodeDefinition",g)
            n.NodeType=Enum.AnimationNodeType[kind]
            return n
        end
        local function wire(n,key,v)
            local w=Instance.new("ObjectValue",n)
            w.Name,w.Value=key,v
            return w
        end
        local base,top=node("ClipNode"),node("ClipNode")
        base:SetAttribute("AnimationId","Walk")
        top:SetAttribute("AnimationId","Wave")
        local mask=node("MaskNode")
        mask:SetAttribute("Speed",layerSpeed)
        wire(mask,"Pose",top)
        local weights=wire(mask,"Mask",nil)
        weights:SetAttribute("Arm",.5)
        weights:SetAttribute("Bone",1)
        local over=node(layerKind)
        local walk=node("MaskNode")
        wire(walk,"Pose",base)
        local coverage=wire(walk,"Mask",nil)
        coverage:SetAttribute("Arm",baseWeight)
        coverage:SetAttribute("Bone",1)
        wire(over,if layerKind=="OverNode" then "Over" elseif layerKind=="AddNode" then "Additive" else "B",mask)
        wire(over,if layerKind=="SubtractNode" then "A" else "Base",walk)
        local expr=Instance.new("AnimationValueNodeDefinition",g)
        expr.NodeType=Enum.AnimationValueNodeType.Expression
        expr:SetAttribute("Expression","Gain")
        wire(over,"Weight",Instance.new("AnimationValueOutputDefinition",expr))
        wire(node("GraphOutput"),"Pose",over)
        movement=load(game:GetService("AnimationClipProvider"):RegisterAnimationClip(g))
        marks={}
        movement:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks,v) end)
        movement:Play(0)
    "#).exec().unwrap();
    for (name,x) in [("Walk",4.),("Wave",12.)] {
        let mut data=clip(x);
        if name=="Wave" {
            if kind!="OverNode" {
                data["keyframes"][1]["poses"][0]["rotation"]=json!([0.,-1.,0.,1.,0.,0.,0.,0.,1.]);
            }
            for frame in data["keyframes"].as_array_mut().unwrap() {
                frame["poses"].as_array_mut().unwrap().pop();
            }
        }
        for time in [1.25,0.5] {
            data["keyframes"].as_array_mut().unwrap().insert(1,json!({
                "time":time,"name":name,"poses":[],
                "markers":[{"name":"Step","value":name}]
            }));
        }
        complete(&lua,name,data);
    }
    (lua,ctx)
}

#[test]
fn masked_layer_velocity_does_not_include_the_child_loop_jump() {
    for (kind,expected) in [("AddNode",5.),("SubtractNode",-1.),("OverNode",4.5)] {
        let (lua,ctx)=masked_layer_at_speed(kind,1.,2.);
        // Walk moves at 2; Wave moves at 12 with a combined gain of .25.
        // The child wraps inside the velocity sample, but the parent does not.
        step(&lua,&ctx,1.-1./4096.);
        lua.globals().set("expected",expected).unwrap();
        lua.load(r#"
            joint.Enabled=false
            animator:ApplyJointVelocities({joint})
            assert(math.abs(arm.AssemblyLinearVelocity.X-expected)<.01,
                layerKind.." "..tostring(arm.AssemblyLinearVelocity.X))
            movement:AdjustSpeed(-1)
            movement.TimePosition=1+1/4096
            arm.AssemblyLinearVelocity=Vector3.zero
            animator:ApplyJointVelocities({joint})
            assert(math.abs(arm.AssemblyLinearVelocity.X+expected)<.01,
                layerKind.." reverse "..tostring(arm.AssemblyLinearVelocity.X))
        "#).exec().unwrap();
    }
}

fn start_shot(player:bool) -> (Lua,WorldRef) {
    shot_with_controls(player,false,false)
}

fn shot_with_controls(player:bool,before:bool,timed:bool) -> (Lua,WorldRef) {
    gesture_setup(player,before,timed,false)
}

fn gesture_setup(player:bool,before:bool,timed:bool,locomotion:bool) -> (Lua,WorldRef) {
        let (lua,ctx)=setup();
        lua.globals().set("locomotion",locomotion).unwrap();
        lua.globals().set("usePlayer",player).unwrap();
        lua.globals().set("beforeFinish",before).unwrap();
        lua.globals().set("timed",timed).unwrap();
        lua.load(r#"
            local g=Instance.new("AnimationGraphDefinition")
            g:SetAttribute("Fire",false)
            g:SetAttribute("Abort",false)
            g:SetAttribute("Rate",1)
            g:SetAttribute("Fade",.5)
            local function node(kind)
                local n=Instance.new("AnimationNodeDefinition",g)
                n.NodeType=Enum.AnimationNodeType[kind]
                return n
            end
            local function wire(n,key,v)
                local w=Instance.new("ObjectValue",n)
                w.Name,w.Value=key,v
            end
            local base,top=node("ClipNode"),node("ClipNode")
            base:SetAttribute("AnimationId","Walk")
            top:SetAttribute("AnimationId","Wave")
            local shot=node("OneShotNode")
            if locomotion then
                local blend=node("Blend1DNode")
                local run=node("ClipNode")
                run:SetAttribute("AnimationId","Run")
                for name,input in {Walk=base,Run=run} do
                    blend:AddInputPin(name)
                    local w=Instance.new("ObjectValue",blend)
                    w.Name,w.Value=name,input
                    w:SetAttribute("Position",if name=="Run" then 1 else 0)
                end
                blend:SetAttribute("Position",.25)
                base=blend
            end
            wire(shot,"Base",base)
            wire(shot,"OneShot",top)
            shot:SetAttribute("TransitionInDuration",.5)
            shot:SetAttribute("TransitionOutDuration",.5)
            if beforeFinish then
                shot:SetAttribute("TransitionOutWhen",Enum.AnimationNodeTransitionWhen.BeforeFinished)
            end
            local inputs={Trigger="Fire",Cancel="Abort",Speed="Rate"}
            if timed then
                inputs.TransitionInDuration="Fade"
                inputs.TransitionOutDuration="Fade"
            end
            for key,expr in inputs do
                local v=Instance.new("AnimationValueNodeDefinition",g)
                v.NodeType=Enum.AnimationValueNodeType.Expression
                v:SetAttribute("Expression",expr)
                wire(if key=="Speed" then top else shot,key,Instance.new("AnimationValueOutputDefinition",v))
            end
            wire(node("GraphOutput"),"Pose",shot)
            local id=game:GetService("AnimationClipProvider"):RegisterAnimationClip(g)
            if usePlayer then
                m=Instance.new("AnimationPlayer",rig)
                m.AnimationContent=Content.fromUri(id)
                m.Loop=true
                m:Play()
            else
                m=load(id)
                marks={}
                m:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks,v) end)
                m.Looped=true
                m:Play(0)
            end
        "#).exec().unwrap();
        step(&lua,&ctx,0.);
        (lua,ctx)
}

fn sequence_graph(player:bool,gated:bool) -> (Lua,WorldRef) {
    sequence_setup(player,gated,None)
}

fn sequence_setup(player:bool,gated:bool,seed:Option<i32>) -> (Lua,WorldRef) {
    sequence_layers(player,gated,seed,false)
}

fn sequence_layers(player:bool,gated:bool,seed:Option<i32>,layered:bool) -> (Lua,WorldRef) {
    sequence_with_speed(player,gated,seed,layered,false)
}

fn sequence_with_speed(player:bool,gated:bool,seed:Option<i32>,layered:bool,variable:bool) -> (Lua,WorldRef) {
    sequence_with_mode(player,gated,seed,layered,variable,None)
}

fn sequence_with_mode(player:bool,gated:bool,seed:Option<i32>,layered:bool,variable:bool,mode:Option<&str>) -> (Lua,WorldRef) {
            let (lua,ctx)=setup();
            lua.globals().set("onceMode",mode).unwrap();
            lua.globals().set("variable",variable).unwrap();
            lua.globals().set("layered",layered).unwrap();
            lua.globals().set("randomSeed",seed).unwrap();
            lua.globals().set("gated",gated).unwrap();
            lua.globals().set("player",player).unwrap();
            lua.load(r#"
                local g=Instance.new("AnimationGraphDefinition")
                g:SetAttribute("Advance",false)
                g:SetAttribute("Rate",1)
                local function node(kind)
                    local n=Instance.new("AnimationNodeDefinition",g)
                    n.NodeType=Enum.AnimationNodeType[kind]
                    return n
                end
                local function wire(n,key,v)
                    local w=Instance.new("ObjectValue",n)
                    w.Name,w.Value=key,v
                    return w
                end
                local s=node(if randomSeed then "RandomSequenceNode" else "SequenceNode")
                s:SetAttribute("DefaultTransitionDuration",0)
                if randomSeed then
                    s:SetAttribute("Seed",randomSeed)
                    s:SetAttribute("PlayCount",8)
                else s:SetAttribute("LoopCount",1) end
                s:SetOrderedInputPinNames({"A","B","C"})
                for _,key in {"C","A","B"} do
                    local n=node("ClipNode")
                    n:SetAttribute("AnimationId",key)
                    if randomSeed or key=="C" then n:SetAttribute("PlayMode",Enum.AnimationNodePlayMode.OnceAndHold) end
                    local input=wire(s,key,n)
                    if onceMode and key=="A" then n:SetAttribute("PlayMode",Enum.AnimationNodePlayMode[onceMode]) end
                    if variable and key=="A" then
                        local v=Instance.new("AnimationValueNodeDefinition",g)
                        v.NodeType=Enum.AnimationValueNodeType.Expression
                        v:SetAttribute("Expression","Rate")
                        wire(n,"Speed",Instance.new("AnimationValueOutputDefinition",v))
                    end
                    if variable and randomSeed then
                        input:SetAttribute("TransitionOverrideWhen",Enum.AnimationNodeTransitionWhen.BeforeFinished)
                        input:SetAttribute("TransitionOverrideDuration",2)
                    end
                    if randomSeed then input:SetAttribute("Weight",if key=="B" then 0 else 1) end
                    if gated and key=="A" then
                        input:SetAttribute("TransitionOverrideWaitFor",Enum.AnimationNodeWaitFor.Trigger)
                        local v=Instance.new("AnimationValueNodeDefinition",g)
                        v.NodeType=Enum.AnimationValueNodeType.Expression
                        v:SetAttribute("Expression","Advance")
                        wire(input,"WaitForTrigger",Instance.new("AnimationValueOutputDefinition",v))
                    elseif gated and key=="B" then
                        input:SetAttribute("TransitionOverrideWhen",Enum.AnimationNodeTransitionWhen.BeforeFinished)
                        input:SetAttribute("TransitionOverrideDuration",if variable then 1 else .5)
                    end
                end
                if layered then
                    local base=node("ClipNode")
                    base:SetAttribute("AnimationId","Base")
                    local add=node("AddNode")
                    wire(add,"Base",base)
                    wire(add,"Additive",s)
                    s=add
                end
                wire(node("GraphOutput"),"Pose",s)
                local id=game:GetService("AnimationClipProvider"):RegisterAnimationClip(g)
                if player then
                    m=Instance.new("AnimationPlayer",rig)
                    m.AnimationContent=Content.fromUri(id)
                    m.Loop=true
                    m:Play()
                else
                    m=load(id)
                    m.Looped=true
                    marks={}
                    edges={}
                    m:GetMarkerReachedSignal("Edge"):Connect(function(v) table.insert(edges,v) end)
                    m:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks,v) end)
                    m:Play(0)
                end
            "#).exec().unwrap();
            step(&lua,&ctx,0.);
            if layered { complete(&lua,"Base",clip(2.)); }
            for (name,x,length) in [("A",2.,0.5),("B",4.,1.),("C",12.,2.)] {
                let mut data=clip(x);
                data["length"]=json!(length);
                data["keyframes"][1]["time"]=json!(length);
                data["keyframes"][0]["markers"]=json!([{"name":"Edge","value":format!("{name}+")}]);
                data["keyframes"][1]["markers"]=json!([{"name":"Edge","value":format!("{name}-")}]);
                data["keyframes"].as_array_mut().unwrap().insert(1,json!({
                    "time":0.125,"name":name,"poses":[],
                    "markers":[{"name":"Step","value":name}]
                }));
                complete(&lua,name,data);
            }
            (lua,ctx)
}

#[test]
fn paused_sequence_waits_for_direction_before_firing_start_marker() {
    for player in [false,true] {
        for layered in [false,true] {
            for reverse in [false,true] {
                let (lua,ctx)=sequence_with_mode(player,false,None,layered,true,Some("OnceAndHold"));
                let check = |dt,expected:f64,base:f64,edges:&str| {
                    step(&lua,&ctx,dt);
                    let x=lua.load("return joint.Transform.X").eval::<f64>().unwrap();
                    let want=expected+if layered {base} else {0.};
                    assert!((x-want).abs()<0.001,"player={player} layered={layered} reverse={reverse}: {x} vs {want}");
                    if !player {
                        let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
                        scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
                        assert_eq!(lua.load("return table.concat(edges,',')").eval::<String>().unwrap(),edges);
                    }
                };
                lua.load("m:SetParameter('Rate',0)").exec().unwrap();
                check(0.25,0.,0.25,"");
                let rate=if reverse {-1} else {1};
                lua.load(format!("m:SetParameter('Rate',{rate})")).exec().unwrap();
                let edge=if reverse {"A-"} else {"A+"};
                check(0.125,if reverse {1.5} else {0.5},0.375,edge);
                lua.load("m:SetParameter('Rate',0)").exec().unwrap();
                check(0.25,if reverse {1.5} else {0.5},0.625,edge);
                lua.load(format!("m:SetParameter('Rate',{rate})")).exec().unwrap();
                check(0.5,0.5,1.125,if reverse {"A-,A+,B+"} else {"A+,A-,B+"});
            }
        }
    }
}

#[test]
fn reverse_parent_clock_splits_sequence_at_each_clip_endpoint() {
    for player in [false,true] {
        for layered in [false,true] {
            for split in [false,true] {
                let (lua,ctx)=sequence_layers(player,false,None,layered);
                lua.load("if player then m.Speed=-1 else m:AdjustSpeed(-1) end").exec().unwrap();
                if split {
                    for _ in 0..12 { step(&lua,&ctx,0.125); }
                } else {
                    step(&lua,&ctx,1.5);
                }
                let check=|expected:f64| {
                    let x=lua.load("return joint.Transform.X").eval::<f64>().unwrap();
                    assert!((x-expected).abs()<0.001,"player={player} layered={layered} split={split}: {x} vs {expected}");
                };
                // A and B have finished. C starts at its far endpoint.
                check(if layered {12.5} else {12.});
                step(&lua,&ctx,0.25);
                check(if layered {10.75} else {10.5});
                if !player {
                    let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
                    scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
                    assert_eq!(lua.load("return table.concat(edges,',')").eval::<String>().unwrap(),"A-,A+,B-,B+,C-");
                }
            }
        }
    }
}

#[test]
fn reverse_reset_keeps_origin_while_waiting_for_trigger() {
    for player in [false,true] {
        for layered in [false,true] {
            let (lua,ctx)=sequence_with_mode(player,true,None,layered,true,Some("OnceAndReset"));
            lua.load("m:SetParameter('Rate',-1)").exec().unwrap();
            step(&lua,&ctx,0.75);
            let x=|| lua.load("return joint.Transform.X").eval::<f64>().unwrap();
            assert_eq!(x(),if layered {2.75} else {2.});
            lua.load("m:SetParameter('Rate',0)").exec().unwrap();
            step(&lua,&ctx,0.25);
            assert_eq!(x(),if layered {3.} else {2.});
        }
    }
}

#[test]
fn reverse_once_sequence_can_pause_and_turn_before_finishing() {
    for player in [false,true] {
        for layered in [false,true] {
            let (lua,ctx)=sequence_with_mode(player,false,None,layered,true,Some("OnceAndReset"));
            let sample = |rate:i32, dt:f64, time:f64, pose:f64| {
                lua.load(format!("m:SetParameter('Rate',{rate})")).exec().unwrap();
                step(&lua,&ctx,dt);
                let x = lua.load("return joint.Transform.X").eval::<f64>().unwrap();
                let want = pose + if layered { time } else { 0. };
                assert!((x-want).abs()<0.001,"{player} {layered} at {time}: {x} vs {want}");
            };
            sample(-1,0.,0.,2.);
            sample(-1,0.125,0.125,1.5);
            sample(0,0.25,0.375,1.5);
            // Return to the far endpoint after .125, leaving .25 for B.
            sample(1,0.375,0.75,1.);
        }
    }
}

#[test]
fn reversed_once_sequence_plays_from_end_and_hands_off_at_zero() {
    for player in [false,true] {
        for layered in [false,true] {
            for mode in ["OnceAndHold", "OnceAndReset"] {
                let (lua,ctx)=sequence_with_mode(player,false,None,layered,true,Some(mode));
                lua.load("m:SetParameter('Rate',-1)").exec().unwrap();
                step(&lua,&ctx,0.125);
                let check = |want:f64| {
                    let x = lua.load("return joint.Transform.X").eval::<f64>().unwrap();
                    assert!((x-want).abs()<0.001,"{mode} player={player} layered={layered}: {x} vs {want}");
                };
                check(if layered {1.625} else {1.5});
                step(&lua,&ctx,0.5);
                check(if layered {1.125} else {0.5});
                if !player {
                    let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
                    scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
                    assert_eq!(lua.load("return table.concat(edges,',')").eval::<String>().unwrap(),"A-,A+,B+");
                    assert_eq!(lua.load("return table.concat(marks,',')").eval::<String>().unwrap(),"A,B");
                }
            }
        }
    }
}

#[test]
fn sequence_reversal_markers_survive_fractional_frame_splits() {
    for layered in [false, true] {
        for backwards in [false, true] {
            for speed in [3., 1.7, 2.3] {
                let (lua,ctx) = sequence_with_speed(false,false,None,layered,true);
                let set_rate = |v:f64| lua.load(format!("m:SetParameter('Rate',{v})")).exec().unwrap();
                let sign = if backwards { -1. } else { 1. };
                set_rate(sign);
                step(&lua,&ctx,0.1);
                set_rate(-sign * speed);
                step(&lua,&ctx,0.2);
                let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
                scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
                let edges=lua.load("return table.concat(edges,',')").eval::<String>().unwrap();
                assert_eq!(edges, if backwards { "A-,A-,B+" } else { "A+,A+,B+" },
                    "layered={layered}, backwards={backwards}, speed={speed}");
            }
        }
    }
}

#[test]
fn sequence_reversal_reaches_start_before_handoff() {
    for player in [false,true] {
        for layered in [false,true] {
            for (split, backwards) in [(false,false),(true,false),(false,true),(true,true)] {
                let (lua,ctx)=sequence_with_speed(player,false,None,layered,true);
                if backwards { lua.load("m:SetParameter('Rate',-1)").exec().unwrap(); }
                step(&lua,&ctx,0.375);
                lua.load(if backwards { "m:SetParameter('Rate',1)" } else { "m:SetParameter('Rate',-1)" }).exec().unwrap();
                if split { for _ in 0..4 { step(&lua,&ctx,0.0625); } }
                else { step(&lua,&ctx,0.25); }
                let x = || lua.load("return joint.Transform.X").eval::<f64>().unwrap();
                // A is .125 from its origin; its sibling keeps playing forward.
                let expected = (if backwards { 1.5 } else { 0.5 }) + if layered { 0.625 } else { 0. };
                assert!((x()-expected).abs()<0.001,"{player} {layered} {split}: {}",x());
                step(&lua,&ctx,0.375);
                // A reached zero after .125, leaving .25 for B.
                let expected = 1. + if layered { 1. } else { 0. };
                assert!((x()-expected).abs()<0.001,"{player} {layered} {split}: {}",x());
            }
        }
    }
}

#[test]
fn layered_sequence_splits_time_without_restarting_siblings() {
    for player in [false,true] {
        for split in [false,true] {
            let (lua,ctx)=sequence_layers(player,false,None,true);
            if split {
                for _ in 0..14 { step(&lua,&ctx,0.125); }
            } else { step(&lua,&ctx,1.75); }
            lua.load("assert(math.abs(joint.Transform.X-3.25)<.001,tostring(joint.Transform.X))").exec().unwrap();
            if !player {
                let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
                scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
                lua.load(r#"
                    assert(table.concat(edges,",")=="A+,A-,B+,B-,C+",table.concat(edges,","))
                    assert(table.concat(marks,",")=="A,B,C",table.concat(marks,","))
                "#).exec().unwrap();
            }
        }
    }
}

#[test]
fn sequence_hands_off_start_markers_at_the_exact_boundary() {
    for split in [false,true] {
        let (lua,ctx)=sequence_graph(false,false);
        let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
        let check=|dt,expected:&str| {
            step(&lua,&ctx,dt);
            scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
            assert_eq!(lua.load("return table.concat(edges,',')").eval::<String>().unwrap(),expected);
        };
        if split {
            check(0.5,"A+,A-,B+");
            check(1.,"A+,A-,B+,B-,C+");
        } else {
            check(1.5,"A+,A-,B+,B-,C+");
        }
        check(0.125,"A+,A-,B+,B-,C+");
    }
}

#[test]
fn random_sequence_seed_play_count_and_weight_filter_survive_frame_splits() {
    let run=|seed,small,layered| {
        let (lua,ctx)=sequence_layers(false,false,Some(seed),layered);
        let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
        let play=|| {
            if small { for _ in 0..144 { step(&lua,&ctx,0.125); } }
            else { step(&lua,&ctx,18.); }
            scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
            let events=lua.load("return table.concat(marks,'')").eval::<String>().unwrap();
            assert_eq!(events.len(),8,"{events}");
            assert!(!events.contains('B'));
            events
        };
        let events=play();
        lua.load("marks={};m:Play(0)").exec().unwrap();
        assert_eq!(play(),events);
        events
    };
    let first=run(42,false,false);
    assert_eq!(first,run(42,true,false));
    assert_eq!(first,run(42,true,true));
    assert_eq!(first,run(42,false,true));
    assert_ne!(first,run(17,false,false));
}

#[test]
fn consecutive_full_overlaps_are_frame_independent() {
    for player in [false,true] {
        for layered in [false,true] {
            let run = |steps| {
                let (lua,ctx)=sequence_with_speed(player,false,Some(42),layered,true);
                for _ in 0..steps { step(&lua,&ctx,0.375/steps as f64); }
                lua.load("return joint.Transform.X").eval::<f64>().unwrap()
            };
            let (whole, split) = (run(1),run(6));
            assert!((whole-split).abs()<0.001,"{player} {layered}: {whole} vs {split}");
        }
    }
}

#[test]
fn sequence_full_overlap_starts_without_consuming_a_frame() {
    for player in [false, true] {
        for layered in [false, true] {
            for split in [false, true] {
                let (lua,ctx) = sequence_with_speed(player,true,None,layered,true);
                step(&lua,&ctx,0.25);
                lua.load("m:SetParameter('Advance',true)").exec().unwrap();
                if split {
                    for _ in 0..4 { step(&lua,&ctx,0.125); }
                } else {
                    step(&lua,&ctx,0.5);
                }
                // B and C both began at the trigger. At half a second
                // they contribute equally, and the base never restarted.
                let expected = 2.5 + if layered { 0.75 } else { 0. };
                let x = lua.load("return joint.Transform.X").eval::<f64>().unwrap();
                assert!((x-expected).abs()<0.001,"{player} {layered} {split}: {x}");
            }
        }
    }
}

#[test]
fn sequence_waits_for_trigger_and_overlaps_before_finished() {
    for player in [false,true] {
        let (lua,ctx)=sequence_graph(player,true);
        step(&lua,&ctx,1.25);
        lua.load("assert(math.abs(joint.Transform.X-1)<.001);m:SetParameter('Advance',true)").exec().unwrap();
        step(&lua,&ctx,0.75);
        // B is at .75 seconds, C at .25. Both contribute half.
        lua.load("assert(math.abs(joint.Transform.X-2.25)<.001,tostring(joint.Transform.X))").exec().unwrap();
        step(&lua,&ctx,0.25);
        lua.load("assert(math.abs(joint.Transform.X-3)<.001)").exec().unwrap();
    }
}

#[test]
fn sequence_node_crosses_clips_in_pin_order_and_holds_last_input() {
    for player in [false,true] {
        for small in [false,true] {
            let (lua,ctx)=sequence_graph(player,false);
            if small { for _ in 0..14 { step(&lua,&ctx,0.125); } }
            else { step(&lua,&ctx,1.75); }
            lua.load("assert(math.abs(joint.Transform.X-1.5)<.001,tostring(joint.Transform.X))").exec().unwrap();
            step(&lua,&ctx,3.);
            lua.load("assert(math.abs(joint.Transform.X-12)<.001)").exec().unwrap();
            if !player {
                let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
                scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
                lua.load("assert(table.concat(marks,',')=='A,B,C',table.concat(marks,','))").exec().unwrap();
            }
        }
    }
}

#[test]
fn priority_select_uses_pin_order_and_interrupt_gates() {
    for (gate,split,fast,layered,reverse_parent) in [
        ("Always",false,false,false,false),("Trigger",false,false,false,false),
        ("Finished",true,false,false,false),("Finished",false,false,false,false),
        ("Finished",false,true,false,false),("Finished",false,true,true,false),
        ("Trigger",false,false,true,false),("Finished",true,true,false,false),
        ("Finished",true,true,true,false),("Finished",true,false,false,true),
        ("Finished",false,false,false,true),("Finished",false,true,false,true),
        ("Finished",false,true,true,true),("Finished",true,true,false,true),
        ("Finished",true,true,true,true),
    ] {
        let (lua,ctx)=setup();
        lua.globals().set("layered",layered).unwrap();
        lua.globals().set("gate",gate).unwrap();
        lua.globals().set("fast",fast).unwrap();
        lua.globals().set("reversing",fast && split).unwrap();
        lua.globals().set("pausedStart",fast && split && reverse_parent).unwrap();
        lua.load(r#"
            local g=Instance.new("AnimationGraphDefinition")
            g:SetAttribute("Jumping",false)
            g:SetAttribute("Free",false)
            local function node(kind)
                local n=Instance.new("AnimationNodeDefinition",g)
                n.NodeType=Enum.AnimationNodeType[kind]
                return n
            end
            local function wire(n,key,v)
                local w=Instance.new("ObjectValue",n)
                w.Name,w.Value=key,v
                return w
            end
            local function condition(input,key,expr)
                local v=Instance.new("AnimationValueNodeDefinition",g)
                v.NodeType=Enum.AnimationValueNodeType.Expression
                v:SetAttribute("Expression",expr)
                wire(input,key,Instance.new("AnimationValueOutputDefinition",v))
            end
            local s=node("PrioritySelectNode")
            s:SetAttribute("DefaultTransitionDuration",0)
            s:SetOrderedInputPinNames({"Jump","Walk"})
            local walk,jump=node("ClipNode"),node("ClipNode")
            walk:SetAttribute("AnimationId","walk")
            if reversing then
                g:SetAttribute("WalkRate",if pausedStart then 0 else 2)
                if pausedStart then walk:SetAttribute("PlayMode",Enum.AnimationNodePlayMode.OnceAndHold) end
                condition(walk,"Speed","WalkRate")
            elseif fast then walk:SetAttribute("Speed",2) end
            jump:SetAttribute("AnimationId","jump")
            local fallback=wire(s,"Walk",walk)
            fallback:SetAttribute("Trigger",true)
            fallback:SetAttribute("TransitionOverrideInterruptible",Enum.AnimationNodeInterruptible[gate])
            condition(fallback,"InterruptibleTrigger","Free")
            condition(wire(s,"Jump",jump),"Trigger","Jumping")
            if layered then
                local add=node("AddNode")
                local base=node("ClipNode")
                base:SetAttribute("AnimationId","base")
                wire(add,"Base",base)
                wire(add,"Additive",s)
                s=add
            end
            wire(node("GraphOutput"),"Pose",s)
            m=load(game:GetService("AnimationClipProvider"):RegisterAnimationClip(g))
            m.Looped=true
            m:Play(0)
        "#).exec().unwrap();
        if layered { complete(&lua,"base",clip(0.)); }
        complete(&lua,"walk",clip(4.));
        complete(&lua,"jump",clip(12.));
        let check=|dt,x:f64| {
            step(&lua,&ctx,dt);
            lua.globals().set("expected",x).unwrap();
            lua.load("assert(math.abs(joint.Transform.X-expected)<.001,gate..':'..tostring(joint.Transform.X))").exec().unwrap();
        };
        if fast && split && reverse_parent {
            check(0.25,0.);
            lua.load("m:SetParameter('Jumping',true); m:AdjustSpeed(-1); m:SetParameter('WalkRate',2)").exec().unwrap();
            check(0.25,3.);
            check(1.,10.5);
            continue;
        }
        check(if fast {0.25} else {0.5},1.);
        if reverse_parent {
            lua.load("m:SetParameter('Jumping',true); m:AdjustSpeed(-1)").exec().unwrap();
            // Walk rewinds to its origin, then Jump runs backward for .25.
            if split { check(0.25,0.5); }
            check(if fast || split {0.5} else {0.75},10.5);
            continue;
        }
        lua.load("m:SetParameter('Jumping',true)").exec().unwrap();
        if fast && split {
            lua.load("m:SetParameter('WalkRate',-2)").exec().unwrap();
            check(0.125,0.5);
            // Finish rewinding in .125 seconds, then advance jump by .5.
            check(0.625,3.);
            continue;
        }
        if gate!="Always" { check(if fast {0.25} else {0.5},2.); }
        if gate=="Finished" && split { check(1.,0.); }
        lua.load("m:SetParameter('Free',true)").exec().unwrap();
        check(if fast {1.} else if gate=="Finished" && !split {1.5} else {0.5},3.);
        lua.load("m:SetParameter('Jumping',false)").exec().unwrap();
        check(if fast {0.125} else {0.25},0.5);
    }
}

#[test]
fn select_node_switches_named_inputs_with_destination_fades() {
    for (player,layered) in [(false,false),(true,false),(false,true),(true,true)] {
        let (lua,ctx)=setup();
        lua.globals().set("player",player).unwrap();
        lua.globals().set("layered",layered).unwrap();
        lua.load(r#"
            local g=Instance.new("AnimationGraphDefinition")
            g:SetAttribute("Mode","walk")
            local function node(kind)
                local n=Instance.new("AnimationNodeDefinition",g)
                n.NodeType=Enum.AnimationNodeType[kind]
                return n
            end
            local function wire(n,key,v)
                local w=Instance.new("ObjectValue",n)
                w.Name,w.Value=key,v
                return w
            end
            local s=node("SelectNode")
            s:SetAttribute("DefaultTransitionDuration",.5)
            for _,key in {"run","idle","walk"} do
                local n=node("ClipNode")
                n:SetAttribute("AnimationId",key)
                s:AddInputPin("pose_"..key)
                local w=wire(s,"pose_"..key,n)
                if key=="run" then w:SetAttribute("TransitionOverrideDuration",1) end
            end
            local expr=Instance.new("AnimationValueNodeDefinition",g)
            expr.NodeType=Enum.AnimationValueNodeType.Expression
            expr:SetAttribute("Expression","'pose_'..Mode")
            wire(s,"Selection",Instance.new("AnimationValueOutputDefinition",expr))
            if layered then
                local add=node("AddNode")
                local gesture=node("ClipNode")
                gesture:SetAttribute("AnimationId","gesture")
                wire(add,"Base",s)
                wire(add,"Additive",gesture)
                s=add
            end
            wire(node("GraphOutput"),"Pose",s)
            local id=game:GetService("AnimationClipProvider"):RegisterAnimationClip(g)
            if player then
                m=Instance.new("AnimationPlayer",rig)
                m.AnimationContent=Content.fromUri(id)
                m.Loop=true
                m:Play()
            else
                m=load(id)
                m.Looped=true
                marks={}
                m:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks,v) end)
                m:Play(0)
            end
        "#).exec().unwrap();
        step(&lua,&ctx,0.);
        if layered { complete(&lua,"gesture",clip(2.)); }
        for (name,x) in [("idle",0.),("walk",4.),("run",12.)] {
            let mut data=clip(x);
            for (time,label) in [(1.5,"end"),(0.875,"mid")] {
                data["keyframes"].as_array_mut().unwrap().insert(1,json!({
                    "time":time,"name":name,"poses":[],
                    "markers":[{"name":"Step","value":format!("{name}-{label}")}]
                }));
            }
            data["keyframes"].as_array_mut().unwrap().insert(1,json!({
                "time":0.25,"name":name,"poses":[],
                "markers":[{"name":"Step","value":name}]
            }));
            complete(&lua,name,data);
        }
        let mut time=0.;
        let mut advance=|dt,x:f64| {
            step(&lua,&ctx,dt);
            time+=dt;
            lua.globals().set("expected",x+if layered {time%2.} else {0.}).unwrap();
            lua.load("assert(math.abs(joint.Transform.X-expected)<.001,tostring(joint.Transform.X)..' expected '..expected)").exec().unwrap();
        };
        advance(0.5,1.);
        lua.load("m:SetParameter('Mode','run')").exec().unwrap();
        advance(0.5,2.5);
        advance(0.5,6.);
        lua.load("m:SetParameter('Mode','idle')").exec().unwrap();
        advance(0.25,3.75);
        advance(0.25,0.);
        lua.load("m:SetParameter('Mode',nil)").exec().unwrap();
        advance(0.5,1.);
        if !player {
            let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
            scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
            // The outgoing walk is still audible at .875, but its 1.5
            // marker lands exactly at the end of the crossfade.
            // Idle exits at age 1.0, after the returning walk has started.
            lua.load("assert(table.concat(marks,',')=='walk,run,walk-mid,run-mid,idle,walk,idle-mid',table.concat(marks,','))").exec().unwrap();
            lua.load("marks={};m:Play(0)").exec().unwrap();
            step(&lua,&ctx,0.25);
            scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
            lua.load("assert(table.concat(marks,',')=='walk',table.concat(marks,','))").exec().unwrap();
        }
    }
}

#[test]
fn stacked_gestures_keep_independent_clocks_and_replay_edges() {
    stacked_gestures(false);
}

#[test]
fn nested_gesture_fades_follow_branch_clock_and_marker_cutoff() {
    stacked_gestures(true);
}

fn stacked_gestures(scaled:bool) {
    let (lua,ctx)=setup();
    lua.globals().set("scaled",scaled).unwrap();
    lua.load(r#"
        local graph=Instance.new("AnimationGraphDefinition")
        local function node(kind)
            local n=Instance.new("AnimationNodeDefinition",graph)
            n.NodeType=Enum.AnimationNodeType[kind]
            return n
        end
        local function wire(n,key,value)
            local w=Instance.new("ObjectValue",n)
            w.Name,w.Value=key,value
        end
        local function clip(name)
            local n=node("ClipNode")
            n:SetAttribute("AnimationId",name)
            return n
        end
        local function gesture(base,key)
            graph:SetAttribute(key,false)
            local n=node("OneShotNode")
            n:SetAttribute("BlendMode",Enum.AnimationNodeBlendMode.Add)
            n:SetAttribute("TransitionInDuration",0)
            n:SetAttribute("TransitionOutDuration",0)
            wire(n,"Base",base)
            wire(n,"OneShot",clip(key))
            local v=Instance.new("AnimationValueNodeDefinition",graph)
            v.NodeType=Enum.AnimationValueNodeType.Expression
            v:SetAttribute("Expression",key)
            wire(n,"Trigger",Instance.new("AnimationValueOutputDefinition",v))
            return n
        end
        local wave=gesture(clip("Idle"),"Wave")
        if scaled then
            graph:SetAttribute("Tempo",1)
            graph:SetAttribute("Abort",false)
            wave:SetAttribute("TransitionInDuration",.5)
            wave:SetAttribute("TransitionOutDuration",.5)
            for key,expr in {Speed="Tempo",Cancel="Abort"} do
                local v=Instance.new("AnimationValueNodeDefinition",graph)
                v.NodeType=Enum.AnimationValueNodeType.Expression
                v:SetAttribute("Expression",expr)
                wire(wave,key,Instance.new("AnimationValueOutputDefinition",v))
            end
            local wrapper=node("SpeedNode")
            wrapper:SetAttribute("Speed",.5)
            wire(wrapper,"Pose",wave)
            wave=wrapper
        end
        wire(node("GraphOutput"),"Pose",gesture(wave,"Lift"))
        m=load(game:GetService("AnimationClipProvider"):RegisterAnimationClip(graph))
        marks={}
        m:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks,v) end)
        m.Looped=true
        m:Play(0)
    "#).exec().unwrap();
    step(&lua,&ctx,0.);
    for (id,x) in [("Idle",0.),("Wave",4.),("Lift",8.)] {
        let mut data=clip(x);
        if scaled && id=="Wave" {
            for (time,label) in [(1.,"end"),(0.875,"late"),(0.25,"early")] {
                data["keyframes"].as_array_mut().unwrap().insert(1,json!({
                    "time":time,"name":label,"poses":[],"markers":[{"name":"Step","value":label}]
                }));
            }
        }
        complete(&lua,id,data);
    }
    let check=|dt,expected:f64| {
        step(&lua,&ctx,dt);
        let x:f64=lua.load("return joint.Transform.X").eval().unwrap();
        assert!((x-expected).abs()<0.001,"{x} != {expected}");
    };
    lua.load("m:SetParameter('Wave',true)").exec().unwrap();
    if scaled {
        check(0.5,0.25);
        lua.load("m:SetParameter('Tempo',0)").exec().unwrap();
        check(0.5,0.25);
        lua.load("m:SetParameter('Tempo',4)").exec().unwrap();
        check(0.125,1.);
        lua.load("m:SetParameter('Abort',true);m:SetParameter('Tempo',1)").exec().unwrap();
        check(0.5,0.75);
        check(0.5,0.);
        let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
        scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
        lua.load("assert(table.concat(marks,',')=='early,late',table.concat(marks,','))").exec().unwrap();
        return;
    }
    check(0.5,1.);
    lua.load("m:SetParameter('Lift',true)").exec().unwrap();
    check(0.5,4.);
    check(1.,6.);
    check(0.5,0.);
    lua.load("m:Play(0)").exec().unwrap();
    check(0.5,3.);
}

#[test]
fn one_shot_cancellation_returns_to_moving_blend() {
    for player in [false,true] {
        let (lua,ctx)=gesture_setup(player,false,true,true);
        for (name,x) in [("Walk",4.),("Run",12.),("Wave",16.)] {
            let mut data=clip(x);
            for time in [1.25,0.75,0.25] {
                data["keyframes"].as_array_mut().unwrap().insert(1,json!({
                    "time":time,"name":name,"poses":[],"markers":[{"name":"Step","value":name}]
                }));
            }
            complete(&lua,name,data);
        }
        let check=|dt,x:f64| {
            step(&lua,&ctx,dt);
            let actual:f64=lua.load("return joint.Transform.X").eval().unwrap();
            assert!((actual-x).abs()<0.001,"{actual} != {x}");
        };
        check(0.5,1.5);
        lua.load("m:SetParameter('Fire',true)").exec().unwrap();
        check(0.25,2.125);
        check(0.25,4.);
        lua.load("m:SetParameter('Abort',true)").exec().unwrap();
        check(0.25,4.875);
        check(0.5,5.25);
        if !player {
            let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
            scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
            lua.load("assert(table.concat(marks,',')=='Walk,Walk,Wave,Walk,Wave',table.concat(marks,','))").exec().unwrap();
        }
    }
}

#[test]
fn paused_one_shot_chooses_its_endpoint_on_first_motion() {
    for player in [false, true] {
        for before in [false, true] {
            for reverse in [false, true] {
                let (lua,ctx)=shot_with_controls(player,before,false);
                complete(&lua,"Walk",clip(0.));
                let mut wave=clip(12.);
                for (i,name) in ["low","high"].into_iter().enumerate() {
                    wave["keyframes"][i]["markers"]=json!([{"name":"Step","value":name}]);
                }
                complete(&lua,"Wave",wave);
                lua.load("m:SetParameter('Rate',0); m:SetParameter('Fire',true)").exec().unwrap();
                let sample=|dt,expected:f64| {
                    step(&lua,&ctx,dt);
                    let x=lua.load("return joint.Transform.X").eval::<f64>().unwrap();
                    assert!((x-expected).abs()<0.001,"player={player} before={before} reverse={reverse}: {x} vs {expected}");
                };
                sample(0.5,0.);
                let rate=if reverse {-1} else {1};
                lua.load(format!("m:SetParameter('Rate',{rate})")).exec().unwrap();
                sample(0.25,if reverse {10.5} else {1.5});
                lua.load("m:SetParameter('Rate',0)").exec().unwrap();
                sample(0.25,if reverse {10.5} else {1.5});
                lua.load(format!("m:SetParameter('Rate',{rate})")).exec().unwrap();
                sample(0.25,if reverse {9.} else {3.});
                if !player {
                    let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
                    scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
                    let marks=lua.load("return table.concat(marks,',')").eval::<String>().unwrap();
                    assert_eq!(marks,if reverse {"high"} else {"low"});
                }
            }
        }
    }
}

#[test]
fn cancelling_a_paused_start_does_not_relaunch_on_resume() {
    for player in [false,true] {
        let (lua,ctx)=start_shot(player);
        complete(&lua,"Walk",clip(0.));
        complete(&lua,"Wave",clip(12.));
        lua.load("m:SetParameter('Rate',0); m:SetParameter('Fire',true)").exec().unwrap();
        step(&lua,&ctx,0.5);
        lua.load("m:SetParameter('Abort',true)").exec().unwrap();
        step(&lua,&ctx,0.125);
        lua.load("m:SetParameter('Abort',false); m:SetParameter('Rate',1)").exec().unwrap();
        step(&lua,&ctx,0.125);
        lua.load("assert(joint.Transform.X==0); m:SetParameter('Rate',-1)").exec().unwrap();
        step(&lua,&ctx,0.5);
        lua.load("assert(joint.Transform.X==0); m:SetParameter('Fire',false)").exec().unwrap();
        step(&lua,&ctx,0.);
        lua.load("m:SetParameter('Fire',true)").exec().unwrap();
        step(&lua,&ctx,0.5);
        lua.load("assert(math.abs(joint.Transform.X-9)<.001)").exec().unwrap();
    }
}

#[test]
fn shot_transitions_use_parent_seconds_even_when_the_child_is_paused() {
    for player in [false,true] {
        for timed in [false,true] {
            let (lua,ctx)=shot_with_controls(player,false,timed);
            complete(&lua,"Walk",clip(0.));
            complete(&lua,"Wave",clip(12.));
            lua.load("m:SetParameter('Rate',2); m:SetParameter('Fire',true); m:SetParameter('Fade',1)").exec().unwrap();
            let check=|x:f64| {
                step(&lua,&ctx,0.25);
                let actual:f64=lua.load("return joint.Transform.X").eval().unwrap();
                assert!((actual-x).abs()<0.001,"{actual} expected {x} player={player} timed={timed}");
            };
            check(if timed {0.75} else {1.5});
            lua.load("m:SetParameter('Rate',0)").exec().unwrap();
            check(if timed {1.5} else {3.});
            lua.load("m:SetParameter('Abort',true); m:SetParameter('Fade',.5)").exec().unwrap();
            check(if timed {0.75} else {1.5});
            check(0.);
        }
    }
}

#[test]
fn shot_before_finished_aligns_with_fast_clip_end() {
    for player in [false,true] {
        let (lua,ctx)=shot_with_controls(player,true,false);
        complete(&lua,"Walk",clip(0.));
        complete(&lua,"Wave",clip(12.));
        lua.load("m:SetParameter('Rate',2); m:SetParameter('Fire',true)").exec().unwrap();
        step(&lua,&ctx,0.75);
        lua.load("assert(math.abs(joint.Transform.X-4.5)<.001,tostring(joint.Transform.X))").exec().unwrap();
        step(&lua,&ctx,0.25);
        lua.load("assert(joint.Transform.X==0)").exec().unwrap();
    }
}

#[test]
fn one_shot_reverse_start_and_turnaround_preserve_pose_and_markers() {
    for player in [false, true] {
        for reverse_start in [false, true] {
            for split in [false, true] {
                let (lua,ctx) = start_shot(player);
                complete(&lua,"Walk",clip(4.));
                let mut data = clip(12.);
                for time in [1.75, 1.25, 0.75, 0.25] {
                    data["keyframes"].as_array_mut().unwrap().insert(1,json!({
                        "time":time, "name":"Wave", "poses":[],
                        "markers":[{"name":"Step","value":time.to_string()}]
                    }));
                }
                complete(&lua,"Wave",data);
                let advance = |ticks| {
                    if split { for _ in 0..ticks { step(&lua,&ctx,0.125); } }
                    else { step(&lua,&ctx,ticks as f64 * 0.125); }
                };
                let check = |want:f64| {
                    let x = lua.load("return joint.Transform.X").eval::<f64>().unwrap();
                    assert!((x-want).abs()<0.001,"player={player} reverse={reverse_start} split={split}: {x} vs {want}");
                };
                if reverse_start { lua.load("m:SetParameter('Rate',-1)").exec().unwrap(); }
                lua.load("m:SetParameter('Fire',true)").exec().unwrap();
                advance(4);
                check(if reverse_start { 9. } else { 3. });
                if !reverse_start { lua.load("m:SetParameter('Rate',-1)").exec().unwrap(); }
                advance(2);
                check(if reverse_start { 7.5 } else { 1.5 });
                if reverse_start {
                    advance(8);
                    check(1.5);
                    advance(2);
                    check(0.);
                    advance(2);
                    check(0.25);
                    advance(2);
                    check(1.);
                } else {
                    advance(4);
                    // Rewound through zero at 1s. At 1.25s half of the
                    // moving walk pose has returned.
                    check(1.25);
                    advance(2);
                    check(3.);
                }
                if !player {
                    let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
                    scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
                    let marks=lua.load("return table.concat(marks,',')").eval::<String>().unwrap();
                    assert_eq!(marks, if reverse_start { "1.75,1.25,0.75,0.25" } else { "0.25,0.25" });
                }
            }
        }
    }
}

#[test]
fn one_shot_marker_order_and_cancel_cutoff_are_frame_independent() {
    for (rate,expected) in [
        (0.5,"Walk,Wave,Walk,Walk"),
        (1.,"Wave,Walk,Wave,Walk,Walk"),
        (2.,"Wave,Walk,Wave,Wave,Walk,Walk"),
    ] {
        for small in [false,true] {
            let (lua,ctx)=start_shot(false);
            lua.globals().set("waveRate",rate).unwrap();
            lua.load("m:SetParameter('Rate',waveRate)").exec().unwrap();
            for (name,times) in [("Walk",[0.375,0.875,1.625]),("Wave",[0.25,0.75,1.25])] {
                let mut data=clip(4.);
                for time in times.into_iter().rev() {
                    data["keyframes"].as_array_mut().unwrap().insert(1,json!({
                        "time":time,"name":name,"poses":[],
                        "markers":[{"name":"Step","value":name}]
                    }));
                }
                complete(&lua,name,data);
            }
            lua.load("m:SetParameter('Fire',true)").exec().unwrap();
            let advance=|ticks| {
                if small { for _ in 0..ticks { step(&lua,&ctx,0.125); } }
                else { step(&lua,&ctx,ticks as f64*0.125); }
            };
            advance(5);
            lua.load("m:SetParameter('Abort',true)").exec().unwrap();
            advance(10);
            let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
            scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
            assert_eq!(lua.load("return table.concat(marks,',')").eval::<String>().unwrap(),expected,
                "rate={rate} small={small}");
        }
    }
}

#[test]
fn one_shot_edges_cancel_and_fade_without_restarting_base() {
    for player in [false,true] {
        let (lua,ctx)=start_shot(player);
        for (name,x) in [("Walk",4.),("Wave",12.)] {
            let mut data=clip(x);
            data["keyframes"].as_array_mut().unwrap().insert(1,json!({
                "time":0.5,"name":name,"poses":[],
                "markers":[{"name":"Step","value":name}]
            }));
            complete(&lua,name,data);
        }
        let advance=|dt,x:f64| {
            step(&lua,&ctx,dt);
            lua.globals().set("expected",x).unwrap();
            lua.load("assert(math.abs(joint.Transform.X-expected)<.001,tostring(joint.Transform.X)..' expected '..expected)").exec().unwrap();
        };
        advance(1.,2.);
        lua.load("m:SetParameter('Fire',true)").exec().unwrap();
        advance(0.25,2.);
        advance(0.5,4.5);
        advance(1.5,7.25);
        advance(0.5,3.5);
        lua.load("m:SetParameter('Fire',false)").exec().unwrap();
        advance(0.5,0.5);
        lua.load("m:SetParameter('Fire',true)").exec().unwrap();
        advance(0.5,3.);
        lua.load("m:SetParameter('Abort',true)").exec().unwrap();
        advance(0.5,2.5);
        if !player {
            let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
            scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
            lua.load("assert(table.concat(marks,',')=='Walk,Wave,Walk,Walk,Wave',table.concat(marks,','))").exec().unwrap();
        }
    }
}

#[test]
fn arithmetic_layer_keeps_gesture_when_walk_is_masked() {
    for (kind,sign) in [("AddNode",1.),("SubtractNode",-1.)] {
        for base in [0.,0.25,0.75] {
            let (lua,ctx)=masked_layer_graph(kind,base);
            lua.globals().set("expected",2.*base+sign*1.5).unwrap();
            step(&lua,&ctx,1.);
            lua.load(r#"
                assert(math.abs(joint.Transform.X-expected)<.001,tostring(joint.Transform.X))
                assert(math.abs(bone.Transform.X-1)<.001)
                joint.Enabled=false
                animator:ApplyJointVelocities({joint})
                assert(math.abs(arm.AssemblyLinearVelocity.X-expected)<.01,tostring(arm.AssemblyLinearVelocity.X))
            "#).exec().unwrap();
        }
    }
}

#[test]
fn arithmetic_layers_apply_signed_motion_and_keep_events_at_zero_gain() {
    for (kind,sign) in [("AddNode",1.),("SubtractNode",-1.)] {
        let (lua,ctx)=layer_graph(kind);
        lua.globals().set("sign",sign).unwrap();
        let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
        step(&lua,&ctx,1.);
        lua.load(r#"
            assert(math.abs(joint.Transform.X-(2+sign*1.5))<.001,tostring(joint.Transform.X))
            assert(math.abs(joint.Transform.RightVector.Y-sign*math.sin(math.pi/16))<.001)
            assert(math.abs(bone.Transform.X-1)<.001)
            joint.Enabled=false
            animator:ApplyJointVelocities({joint})
            assert(math.abs(arm.AssemblyLinearVelocity.X-(2+sign*1.5))<.01)
            joint.Enabled=true
            movement:SetParameter("Gain",0)
        "#).exec().unwrap();
        step(&lua,&ctx,0.5);
        scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
        lua.load(r#"
            assert(table.concat(marks,",")=="Walk,Wave,Walk,Wave",table.concat(marks,","))
            assert(math.abs(joint.Transform.X-3)<.001)
        "#).exec().unwrap();
    }
}

#[test]
fn nested_triangle_matches_standalone_rotation_and_translation() {
    let sample=|nested| {
        let (lua,ctx)=setup();
        lua.globals().set("nestedBlend",nested).unwrap();
        lua.load("planar={Idle={0,0},Walk={1,0},Run={0,1}}").exec().unwrap();
        start_blend_for(&lua,false);
        step(&lua,&ctx,0.);
        for (name,x,r) in [
            ("Idle",0.,[1.,0.,0.,0.,1.,0.,0.,0.,1.]),
            ("Walk",4.,[0.,-1.,0.,1.,0.,0.,0.,0.,1.]),
            ("Run",12.,[1.,0.,0.,0.,0.,-1.,0.,1.,0.]),
        ] {
            let mut data=clip(x);
            for frame in data["keyframes"].as_array_mut().unwrap() {
                frame["poses"][0]["rotation"]=json!(r);
            }
            complete(&lua,name,data);
        }
        lua.load("movement:SetParameter('Stick',Vector2.new(0,.5))").exec().unwrap();
        step(&lua,&ctx,1.);
        lua.load("return {joint.Transform:GetComponents()}").eval::<Vec<f64>>().unwrap()
    };
    let direct=sample(false);
    assert_eq!(direct.len(),12);
    assert!((direct[0]-3.5).abs()<0.001 && direct[3]<0.99);
    let nested=sample(true);
    for (x,y) in nested.iter().zip(&direct) {
        assert!((x-y).abs()<0.00001,"{nested:?} vs {direct:?}");
    }
}

#[test]
fn locomotion_blend_under_gesture_keeps_phase_and_dominant_markers() {
    for player in [false,true] {
        for (planar,free,masked) in [(false,false,false),(true,false,false),(false,true,false),(true,true,false),
            (false,false,true),(true,false,true)] {
            let (lua,ctx)=setup();
            lua.globals().set("masked",masked).unwrap();
            lua.globals().set("player",player).unwrap();
            lua.globals().set("planar",planar).unwrap();
            lua.globals().set("free",free).unwrap();
            lua.load(r#"
                local g=Instance.new("AnimationGraphDefinition")
                g:SetAttribute("Travel",.25)
                local function node(kind)
                    local n=Instance.new("AnimationNodeDefinition",g)
                    n.NodeType=Enum.AnimationNodeType[kind]
                    return n
                end
                local function wire(n,k,v)
                    local w=Instance.new("ObjectValue",n)
                    w.Name,w.Value=k,v
                    return w
                end
                local function clip(name)
                    local n=node("ClipNode")
                    n:SetAttribute("AnimationId",name)
                    return n
                end
                local b=node(if planar then "Blend2DNode" else "Blend1DNode")
                local head=Instance.new("MeshPart",rig)
                head.Name="Head"
                face=Instance.new("FaceControls",head)
                if free then b:SetAttribute("PhaseSync",Enum.AnimationNodePhaseSync.Unsynced) end
                for _,name in {"Run","Walk"} do
                    b:AddInputPin(name)
                    local input=clip(name)
                    if masked then
                        local mask=node("MaskNode")
                        wire(mask,"Pose",input)
                        local weights=wire(mask,"Mask",nil)
                        weights:SetAttribute("Arm",if name=="Walk" then .5 else .25)
                        weights:SetAttribute("Head",if name=="Walk" then .5 else .25)
                        input=mask
                    end
                    local pin=wire(b,name,input)
                    pin:SetAttribute(if planar then "X" else "Position",if name=="Run" then 1 else 0)
                    if planar then pin:SetAttribute("Y",0) end
                end
                local e=Instance.new("AnimationValueNodeDefinition",g)
                e.NodeType=Enum.AnimationValueNodeType.Expression
                e:SetAttribute("Expression","Travel")
                wire(b,if planar then "X" else "Position",Instance.new("AnimationValueOutputDefinition",e))
                local add=node("AddNode")
                wire(add,"Base",b)
                wire(add,"Additive",clip("Wave"))
                wire(node("GraphOutput"),"Pose",add)
                local id=game:GetService("AnimationClipProvider"):RegisterAnimationClip(g)
                if player then
                    m=Instance.new("AnimationPlayer",rig)
                    m.AnimationContent=Content.fromUri(id)
                    m:Play()
                else
                    m=load(id)
                    marks={}
                    m:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks,v) end)
                    m:Play(0)
                end
            "#).exec().unwrap();
            step(&lua,&ctx,0.);
            for (name,x,len) in [("Walk",4.,2.),("Run",12.,1.),("Wave",2.,2.)] {
                let mut data=clip(x);
                if masked && name!="Wave" {
                    for frame in data["keyframes"].as_array_mut().unwrap() {
                        frame["number_poses"]=json!([{
                            "path":["Head","FaceControls","JawDrop"],"value":x/16.,"weight":1.
                        }]);
                    }
                }
                data["length"]=json!(len);
                data["keyframes"][1]["time"]=json!(len);
                for phase in [0.625,0.25] {
                    data["keyframes"].as_array_mut().unwrap().insert(1,json!({
                        "time":phase*len,"name":name,"poses":[],"markers":[{"name":"Step","value":name}]
                    }));
                }
                complete(&lua,name,data);
            }
            let check=|dt,x:f64| {
                step(&lua,&ctx,dt);
                let actual:f64=lua.load("return joint.Transform.X").eval().unwrap();
                assert!((actual-x).abs()<0.001,"{actual} != {x}");
            };
            if masked {
                // Per-input coverage is independent of the order of the pins.
                check(0.875,2.);
                lua.load("assert(math.abs(face.JawDrop-.140625)<.001);m:SetParameter('Travel',.75)").exec().unwrap();
                check(0.,2.25);
                lua.load("assert(math.abs(face.JawDrop-.171875)<.001)").exec().unwrap();
                if !player {
                    lua.load(r#"
                        joint.Enabled=false
                        animator:ApplyJointVelocities({joint})
                        assert(math.abs(arm.AssemblyLinearVelocity.X-3.2)<.01)
                    "#).exec().unwrap();
                }
                continue;
            }
            check(0.875,if free {4.8125} else {3.875});
            lua.load("m:SetParameter('Travel',.75)").exec().unwrap();
            check(0.,if free {9.1875} else {5.875});
            check(0.3125,if free {3.46875} else {8.6875});
            if !player {
                let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
                scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
                lua.load(r#"
                    local expected=if free then "Walk,Wave" else "Walk,Wave,Run"
                    assert(table.concat(marks,",")==expected,table.concat(marks,","))
                    joint.Enabled=false
                    animator:ApplyJointVelocities({joint})
                    assert(math.abs(arm.AssemblyLinearVelocity.X-(if free then 10.5 else 9))<.01)
                "#).exec().unwrap();
            }
            if !planar && !free {
                lua.load("m:SetParameter('Travel',1.25);joint.Enabled=true").exec().unwrap();
                check(0.,11.6875);
            }
        }
    }
}

#[test]
fn masked_composite_preserves_underlying_joint_and_face_motion() {
    for player in [false,true] {
        let (lua,ctx)=setup();
        lua.globals().set("player",player).unwrap();
        lua.load(r#"
            local head=Instance.new("MeshPart",rig)
            head.Name="Head"
            face=Instance.new("FaceControls",head)
            local g=Instance.new("AnimationGraphDefinition")
            local function node(kind)
                local n=Instance.new("AnimationNodeDefinition",g)
                n.NodeType=Enum.AnimationNodeType[kind]
                return n
            end
            local function wire(n,key,v)
                local w=Instance.new("ObjectValue",n)
                w.Name,w.Value=key,v
                return w
            end
            local function clip(id)
                local n=node("ClipNode")
                n:SetAttribute("AnimationId",id)
                return n
            end
            local masked=node("MaskNode")
            wire(masked,"Pose",clip("Wave"))
            local weights=wire(masked,"Mask",nil)
            weights:SetAttribute("Arm",.25)
            weights:SetAttribute("Head",.5)
            local group=node("CompositeNode")
            wire(group,"Base",masked)
            local outer=node("OverNode")
            wire(outer,"Base",clip("Walk"))
            wire(outer,"Over",group)
            wire(node("GraphOutput"),"Pose",outer)
            local id=game:GetService("AnimationClipProvider"):RegisterAnimationClip(g)
            if player then
                m=Instance.new("AnimationPlayer",rig)
                m.AnimationContent=Content.fromUri(id)
                m:Play()
            else
                m=load(id)
                m:Play(0)
            end
        "#).exec().unwrap();
        step(&lua,&ctx,0.);
        for (name,x) in [("Walk",4.),("Wave",12.)] {
            let mut data=clip(x);
            for frame in data["keyframes"].as_array_mut().unwrap() {
                frame["number_poses"]=json!([{
                    "path":["Head","FaceControls","JawDrop"],"value":x/16.,"weight":1.
                }]);
            }
            complete(&lua,name,data);
        }
        step(&lua,&ctx,1.);
        lua.load(r#"
            assert(math.abs(joint.Transform.X-3)<.001,tostring(joint.Transform.X))
            assert(math.abs(face.JawDrop-.5)<.001,tostring(face.JawDrop))
            assert(math.abs(bone.Transform.X-1)<.001)
            if not player then
                joint.Enabled=false
                animator:ApplyJointVelocities({joint})
                assert(math.abs(arm.AssemblyLinearVelocity.X-3)<.01)
            end
        "#).exec().unwrap();
    }
}

#[test]
fn nested_masks_scale_completed_branches_without_suppressing_markers() {
    for player in [false,true] {
        let (lua,ctx)=setup();
        lua.globals().set("player",player).unwrap();
        lua.load(r#"
            local g=Instance.new("AnimationGraphDefinition")
            g:SetAttribute("Gain",1)
            local function node(kind)
                local n=Instance.new("AnimationNodeDefinition",g)
                n.NodeType=Enum.AnimationNodeType[kind]
                return n
            end
            local function wire(n,key,v)
                local w=Instance.new("ObjectValue",n)
                w.Name,w.Value=key,v
                return w
            end
            local function clip(name)
                local n=node("ClipNode")
                n:SetAttribute("AnimationId",name)
                return n
            end
            local function mask(input,armWeight)
                local n=node("MaskNode")
                wire(n,"Pose",input)
                local weights=wire(n,"Mask",nil)
                weights:SetAttribute("Arm",armWeight)
                weights:SetAttribute("Bone",1)
                return n
            end
            local inner=node("AddNode")
            wire(inner,"Base",clip("A"))
            wire(inner,"Additive",clip("B"))
            local middle=node("OverNode")
            wire(middle,"Base",mask(inner,.5))
            wire(middle,"Over",clip("C"))
            middle:SetAttribute("Weight",.5)
            local branch=mask(middle,.5)
            local expr=Instance.new("AnimationValueNodeDefinition",g)
            expr.NodeType=Enum.AnimationValueNodeType.Expression
            expr:SetAttribute("Expression","Gain")
            wire(branch,"Weight",Instance.new("AnimationValueOutputDefinition",expr))
            local outer=node("OverNode")
            wire(outer,"Base",clip("Walk"))
            wire(outer,"Over",branch)
            wire(node("GraphOutput"),"Pose",outer)
            local id=game:GetService("AnimationClipProvider"):RegisterAnimationClip(g)
            if player then
                m=Instance.new("AnimationPlayer",rig)
                m.AnimationContent=Content.fromUri(id)
                m:Play()
            else
                m=load(id)
                marks={}
                m:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks,v) end)
                m:Play(0)
            end
        "#).exec().unwrap();
        step(&lua,&ctx,0.);
        for (name,x) in [("Walk",4.),("A",8.),("B",8.),("C",16.)] {
            let mut data=clip(x);
            data["keyframes"].as_array_mut().unwrap().insert(1,json!({
                "time":1.25,"name":name,"poses":[],"markers":[{"name":"Step","value":name}]
            }));
            complete(&lua,name,data);
        }
        step(&lua,&ctx,1.);
        lua.load(r#"
            -- Inner covers half, C covers half of the remainder. The outer
            -- mask leaves 3/8 coverage, so Walk contributes the other 5/8.
            local expected=8*.375 + 2*.625
            assert(math.abs(joint.Transform.X-expected)<.001,tostring(joint.Transform.X))
            assert(math.abs(bone.Transform.X-4)<.001)
            if not player then
                joint.Enabled=false
                animator:ApplyJointVelocities({joint})
                assert(math.abs(arm.AssemblyLinearVelocity.X-expected)<.01)
                joint.Enabled=true
            end
            m:SetParameter("Gain",0)
        "#).exec().unwrap();
        step(&lua,&ctx,0.5);
        let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
        scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
        lua.load(r#"
            assert(math.abs(joint.Transform.X-3)<.001)
            assert(math.abs(bone.Transform.X-1.5)<.001)
            if not player then assert(table.concat(marks,",")=="Walk,A,B,C") end
        "#).exec().unwrap();
    }
}

#[test]
fn nested_speed_clocks_pause_resume_and_order_markers_across_siblings() {
    for (player,dynamic,mask) in [(false,false,false),(true,false,false),
        (false,true,false),(true,true,false),(false,true,true),(true,true,true)] {
        let (lua,ctx)=setup();
        lua.globals().set("maskedClock",mask).unwrap();
        lua.globals().set("player",player).unwrap();
        lua.globals().set("dynamic",dynamic).unwrap();
        lua.load(r#"
            local g=Instance.new("AnimationGraphDefinition")
            g:SetAttribute("Tempo",1)
            g:SetAttribute("Multiplier",2)
            local function node(kind)
                local n=Instance.new("AnimationNodeDefinition",g)
                n.NodeType=Enum.AnimationNodeType[kind]
                return n
            end
            local function wire(n,key,v)
                local w=Instance.new("ObjectValue",n)
                w.Name,w.Value=key,v
            end
            local function clip(name)
                local n=node("ClipNode")
                n:SetAttribute("AnimationId",name)
                return n
            end
            local outer=node("AddNode")
            local inner=node("AddNode")
            local wrapper=node(if maskedClock then "MaskNode" else "SpeedNode")
            if maskedClock then
                local mask=Instance.new("ObjectValue",wrapper)
                mask.Name="Mask"
                mask:SetAttribute("Arm",1)
                mask:SetAttribute("Bone",1)
            end
            wire(node("GraphOutput"),"Pose",outer)
            wire(outer,"Base",clip("Walk"))
            wire(outer,"Additive",wrapper)
            wire(wrapper,"Pose",inner)
            wrapper:SetAttribute("Speed",.5)
            local tempo=Instance.new("AnimationValueNodeDefinition",g)
            tempo.NodeType=Enum.AnimationValueNodeType.Expression
            tempo:SetAttribute("Expression","Tempo")
            wire(inner,"Speed",Instance.new("AnimationValueOutputDefinition",tempo))
            wire(inner,"Base",clip("Wave"))
            local extra=clip("Lift")
            if dynamic then
                local mult=Instance.new("AnimationValueNodeDefinition",g)
                mult.NodeType=Enum.AnimationValueNodeType.Expression
                mult:SetAttribute("Expression","Multiplier")
                wire(extra,"Speed",Instance.new("AnimationValueOutputDefinition",mult))
            else extra:SetAttribute("Speed",2) end
            wire(inner,"Additive",extra)
            local id=game:GetService("AnimationClipProvider"):RegisterAnimationClip(g)
            if player then
                m=Instance.new("AnimationPlayer",rig)
                m.AnimationContent=Content.fromUri(id)
                m:Play()
            else
                m=load(id)
                marks={}
                m:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks,v) end)
                m:Play(0)
            end
        "#).exec().unwrap();
        step(&lua,&ctx,0.);
        for (name,x) in [("Walk",2.),("Wave",4.),("Lift",6.)] {
            let mut data=clip(x);
            data["keyframes"].as_array_mut().unwrap().insert(1,json!({
                "time":0.75,"name":name,"poses":[],"markers":[{"name":"Step","value":name}]
            }));
            complete(&lua,name,data);
        }
        let check=|dt,expected:f64| {
            step(&lua,&ctx,dt);
            let actual:f64=lua.load("return joint.Transform.X").eval().unwrap();
            assert!((actual-expected).abs()<0.001,"{actual} != {expected}");
        };
        check(0.5,2.5);
        lua.load("m:SetParameter('Tempo',0)").exec().unwrap();
        check(0.5,3.);
        lua.load("m:SetParameter('Tempo',2)").exec().unwrap();
        check(0.,3.);
        check(0.5,7.5);
        if dynamic {
            lua.load("m:SetParameter('Multiplier',0)").exec().unwrap();
            check(0.125,7.875);
        }
        if !player {
            let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
            scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
            lua.load(r#"
                assert(table.concat(marks,",")=="Walk,Lift,Wave",table.concat(marks,","))
                joint.Enabled=false
                animator:ApplyJointVelocities({joint})
                assert(math.abs(arm.AssemblyLinearVelocity.X-(if dynamic then 3 else 9))<.01)
            "#).exec().unwrap();
        }
    }
}

#[test]
fn nested_layer_bases_keep_order_weights_and_zero_gain_arithmetic_events() {
    for (player,branch,muted) in [(false,false,false),(true,false,false),(false,true,false),(true,true,false),(false,true,true)] {
        let (lua,ctx)=setup();
        lua.globals().set("player",player).unwrap();
        lua.globals().set("branch",branch).unwrap();
        lua.globals().set("muted",muted).unwrap();
        lua.load(r#"
            local g=Instance.new("AnimationGraphDefinition")
            g:SetAttribute("Power",.5)
            g:SetAttribute("Opacity",.25)
            local function node(kind)
                local n=Instance.new("AnimationNodeDefinition",g)
                n.NodeType=Enum.AnimationNodeType[kind]
                return n
            end
            local function clip(id)
                local n=node("ClipNode")
                n:SetAttribute("AnimationId",id)
                return n
            end
            local function wire(n,key,v)
                local w=Instance.new("ObjectValue",n)
                w.Name,w.Value=key,v
                return w
            end
            local sub=node(if muted then "OverNode" else "SubtractNode")
            local over=node("OverNode")
            local add=node("AddNode")
            wire(node("GraphOutput"),"Pose",sub)
            if branch then
                local right=node("OverNode")
                wire(right,"Base",clip("Lower"))
                local inner=node("AddNode")
                wire(inner,"Base",clip("Upper"))
                wire(inner,"Additive",clip("Extra"))
                wire(right,"Over",inner)
                wire(sub,if muted then "Over" else "B",right)
                sub:SetAttribute("Weight",if muted then 0 else .5)
                right:SetAttribute("Weight",.5)
            else
                wire(sub,"B",clip("Lower"))
            end
            wire(sub,if muted then "Base" else "A",over)
            wire(over,"Over",clip("Cover"))
            wire(over,"Base",add)
            local opacity=Instance.new("AnimationValueNodeDefinition",g)
            opacity.NodeType=Enum.AnimationValueNodeType.Expression
            opacity:SetAttribute("Expression","Opacity")
            wire(over,"Weight",Instance.new("AnimationValueOutputDefinition",opacity))
            wire(add,"Additive",clip("Raise"))
            wire(add,"Base",clip("Walk"))
            local v=Instance.new("AnimationValueNodeDefinition",g)
            v.NodeType=Enum.AnimationValueNodeType.Expression
            v:SetAttribute("Expression","Power")
            wire(add,"Weight",Instance.new("AnimationValueOutputDefinition",v))
            local id=game:GetService("AnimationClipProvider"):RegisterAnimationClip(g)
            if player then
                m=Instance.new("AnimationPlayer",rig)
                m.AnimationContent=Content.fromUri(id)
                m:Play()
            else
                m=load(id)
                marks={}
                m:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks,v) end)
                m:Play(0)
            end
        "#).exec().unwrap();
        step(&lua,&ctx,0.);
        for (name,x) in [("Walk",4.),("Raise",8.),("Cover",16.),("Lower",2.),("Upper",6.),("Extra",4.)] {
            if !branch && matches!(name,"Upper"|"Extra") { continue; }
            let mut data=clip(x);
            data["keyframes"].as_array_mut().unwrap().insert(1,json!({
                "time":1.25,"name":name,"poses":[],"markers":[{"name":"Step","value":name}]
            }));
            complete(&lua,name,data);
        }
        step(&lua,&ctx,1.);
        lua.load("assert(math.abs(joint.Transform.X-(if muted then 5 elseif branch then 3.5 else 4))<.001);m:SetParameter('Power',0);m:SetParameter('Opacity',0)").exec().unwrap();
        step(&lua,&ctx,0.5);
        let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
        scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
        lua.load(r#"
            local speed=if muted then 2 elseif branch then .5 else 1
            assert(math.abs(joint.Transform.X-1.5*speed)<.001,tostring(joint.Transform.X))
            if not player then
                local expected=if muted then "Walk,Raise" elseif branch then "Walk,Raise,Lower,Upper,Extra" else "Walk,Raise,Lower"
                assert(table.concat(marks,",")==expected,table.concat(marks,","))
                joint.Enabled=false
                animator:ApplyJointVelocities({joint})
                assert(math.abs(arm.AssemblyLinearVelocity.X-speed)<.01)
            end
        "#).exec().unwrap();
    }
}

#[test]
fn composite_cycles_are_rejected_without_expanding_their_children() {
    let (lua,_)=setup();
    lua.load(r#"
        local graph=Instance.new("AnimationGraphDefinition")
        local c=Instance.new("AnimationNodeDefinition",graph)
        c.NodeType=Enum.AnimationNodeType.CompositeNode
        c:AddInputPin("Recursive")
        local output=Instance.new("AnimationNodeDefinition",graph)
        output.NodeType=Enum.AnimationNodeType.GraphOutput
        local function wire(parent,key,source)
            local link=Instance.new("ObjectValue",parent)
            link.Name,link.Value=key,source
        end
        wire(output,"Pose",c)
        wire(c,"Recursive",c)
        local id=game:GetService("AnimationClipProvider"):RegisterAnimationClip(graph)
        local ok,message=pcall(load,id)
        assert(not ok and string.find(tostring(message),"unsupported animation graph output",1,true))
    "#).exec().unwrap();
}

#[test]
fn composite_folds_layers_in_pin_order_with_live_weights_and_event_filtering() {
    for (player,rest,nested) in [(false,false,false),(true,false,false),(false,true,false),(true,true,false),
        (false,false,true),(true,false,true),(false,true,true),(true,true,true)] {
        let (lua,ctx)=setup();
        lua.globals().set("player",player).unwrap();
        lua.globals().set("rest",rest).unwrap();
        lua.globals().set("nested",nested).unwrap();
        lua.load(r#"
            local head=Instance.new("MeshPart",rig)
            head.Name="Head"
            face=Instance.new("FaceControls",head)
            local g=Instance.new("AnimationGraphDefinition")
            g:SetAttribute("Mix",.5)
            g:SetAttribute("Extend",false)
            local function node(kind)
                local n=Instance.new("AnimationNodeDefinition",g)
                n.NodeType=Enum.AnimationNodeType[kind]
                return n
            end
            local function wire(n,key,v)
                local w=Instance.new("ObjectValue",n)
                w.Name,w.Value=key,v
                return w
            end
            local c=node("CompositeNode")
            for _,name in {"Raise","Cover","Lower","Silent"} do c:AddInputPin(name) end
            for _,name in {"Silent","Lower","Cover","Base","Raise"} do
                if rest and name=="Base" then continue end
                local n=node("ClipNode")
                n:SetAttribute("AnimationId",name)
                if nested and name=="Cover" then
                    local add=node("AddNode")
                    local extra=node("ClipNode")
                    extra:SetAttribute("AnimationId","Extra")
                    wire(add,"Base",n)
                    wire(add,"Additive",extra)
                    local group=node("CompositeNode")
                    group:AddInputPin("Detail")
                    local detail=wire(group,"Detail",add)
                    local strength=Instance.new("AnimationValueNodeDefinition",g)
                    strength.NodeType=Enum.AnimationValueNodeType.Expression
                    strength:SetAttribute("Expression","DetailWeight")
                    g:SetAttribute("DetailWeight",1)
                    wire(detail,"Weight",Instance.new("AnimationValueOutputDefinition",strength))
                    local speed=node("SpeedNode")
                    speed:SetAttribute("Speed",.5)
                    group:SetAttribute("Speed",2)
                    wire(speed,"Pose",group)
                    local mask=node("MaskNode")
                    wire(mask,"Pose",speed)
                    local map=wire(mask,"Mask",nil)
                    map:SetAttribute("Arm",1)
                    map:SetAttribute("Head",1)
                    map:SetAttribute("Bone",0)
                    n=mask
                end
                local pin=wire(c,name,n)
                if name=="Raise" then pin:SetAttribute("BlendMode",Enum.AnimationNodeBlendMode.Add)
                elseif name=="Lower" then pin:SetAttribute("BlendMode",Enum.AnimationNodeBlendMode.Subtract)
                elseif name=="Silent" then pin:SetAttribute("Weight",-1)
                elseif name=="Cover" then
                    for key,expr in {Weight="Mix",Extrapolate="Extend"} do
                        local v=Instance.new("AnimationValueNodeDefinition",g)
                        v.NodeType=Enum.AnimationValueNodeType.Expression
                        v:SetAttribute("Expression",expr)
                        wire(pin,key,Instance.new("AnimationValueOutputDefinition",v))
                    end
                end
            end
            wire(node("GraphOutput"),"Pose",c)
            local id=game:GetService("AnimationClipProvider"):RegisterAnimationClip(g)
            if player then
                m=Instance.new("AnimationPlayer",rig)
                m.AnimationContent=Content.fromUri(id)
                m:Play()
            else
                m=load(id)
                marks={}
                m:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks,v) end)
                m:Play(0)
            end
        "#).exec().unwrap();
        step(&lua,&ctx,0.);
        for (name,x) in [("Base",4.),("Raise",6.),("Cover",if nested {12.} else {16.}),("Lower",2.),("Silent",100.),("Extra",4.)] {
            if !nested && name=="Extra" { continue; }
            if rest && name=="Base" { continue; }
            let mut data=clip(x);
            for frame in data["keyframes"].as_array_mut().unwrap() {
                frame["number_poses"]=json!([{
                    "path":["Head","FaceControls","JawDrop"],"value":x/32.,"weight":1.
                }]);
            }
            data["keyframes"].as_array_mut().unwrap().insert(1,json!({
                "time":0.5,"name":name,"poses":[],"markers":[{"name":"Step","value":name}]
            }));
            complete(&lua,name,data);
        }
        step(&lua,&ctx,1.);
        let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
        scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
        lua.load(r#"
            local expected=if rest then 4.5 else 5.5
            assert(math.abs(joint.Transform.X-expected)<.001,tostring(joint.Transform.X))
            if nested then
                assert(math.abs(bone.Transform.X-(if rest then 1 else 2))<.001,tostring(bone.Transform.X))
            end
            assert(math.abs(face.JawDrop-expected/16)<.001,tostring(face.JawDrop))
            if not player then
                local order=(if rest then "" else "Base,").."Raise,Cover,"..(if nested then "Extra," else "").."Lower"
                assert(table.concat(marks,",")==order,table.concat(marks,","))
                joint.Enabled=false
                animator:ApplyJointVelocities({joint})
                assert(math.abs(arm.AssemblyLinearVelocity.X-expected)<.01)
                joint.Enabled=true
            end
            m:SetParameter("Mix",2)
        "#).exec().unwrap();
        step(&lua,&ctx,0.);
        lua.load("assert(math.abs(joint.Transform.X-7)<.001);m:SetParameter('Extend',true)").exec().unwrap();
        step(&lua,&ctx,0.);
        lua.load("assert(math.abs(joint.Transform.X-(if rest then 12 else 10))<.001)").exec().unwrap();
        if nested {
            lua.load("m:SetParameter('DetailWeight',.5)").exec().unwrap();
            step(&lua,&ctx,0.);
            lua.load("assert(math.abs(joint.Transform.X-(if rest then 4 else 2))<.001)").exec().unwrap();
        }
    }
}

#[test]
fn over_node_preserves_masked_and_missing_channels_and_both_marker_sources() {
    let (lua,ctx)=layer_graph("OverNode");
    let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
    let advance=|dt| {
        step(&lua,&ctx,dt);
        scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
    };
    advance(1.);
    lua.load(r#"
        assert(math.abs(joint.Transform.X-3)<.001,tostring(joint.Transform.X))
        assert(math.abs(bone.Transform.X-1)<.001)
        assert(table.concat(marks,",")=="Walk,Wave",table.concat(marks,","))
        joint.Enabled=false
        animator:ApplyJointVelocities({joint})
        assert(math.abs(arm.AssemblyLinearVelocity.X-3)<.01)
        joint.Enabled=true
        movement:SetParameter("Gain",0)
    "#).exec().unwrap();
    advance(0.5);
    lua.load("assert(table.concat(marks,',')=='Walk,Wave,Walk');assert(math.abs(joint.Transform.X-3)<.001)").exec().unwrap();
}

#[test]
fn nested_masks_affect_only_their_blend_input() {
    let (lua,ctx)=setup();
    lua.globals().set("maskRun",true).unwrap();
    start_blend_for(&lua,true);
    step(&lua,&ctx,0.);
    for (name,x) in [("Idle",0.),("Walk",4.),("Run",12.)] {
        complete(&lua,name,clip(x));
    }
    lua.load("movement:SetParameter('Travel',.75)").exec().unwrap();
    step(&lua,&ctx,1.);
    lua.load(r#"
        assert(math.abs(joint.Transform.X-1.375)<.001,tostring(joint.Transform.X))
        assert(math.abs(bone.Transform.X-2)<.001,tostring(bone.Transform.X))
    "#).exec().unwrap();
}

#[test]
fn mask_graph_filters_joints_not_markers_and_snapshots_shared_weights() {
    for shared in [false,true] {
        let (lua,ctx)=setup();
        lua.globals().set("shared",shared).unwrap();
        lua.load(r#"
            local g=Instance.new("AnimationGraphDefinition")
            g:SetAttribute("Strength",.5)
            g:SetAttribute("Flipped",true)
            local function node(kind)
                local n=Instance.new("AnimationNodeDefinition",g)
                n.NodeType=Enum.AnimationNodeType[kind]
                return n
            end
            local function wire(n,key,v)
                local link=Instance.new("ObjectValue",n)
                link.Name,link.Value=key,v
                return link
            end
            local n=node("ClipNode")
            n:SetAttribute("AnimationId","Masked")
            local m=node("MaskNode")
            m:SetAttribute("Invert",true)
            wire(m,"Pose",n)
            local weights=if shared then Instance.new("Folder") else nil
            local mask=wire(m,"Mask",weights)
            weights=weights or mask
            weights:SetAttribute("Arm",.25)
            weights:SetAttribute("Bone",1)
            local expr=Instance.new("AnimationValueNodeDefinition",g)
            expr.NodeType=Enum.AnimationValueNodeType.Expression
            expr:SetAttribute("Expression","Strength")
            wire(m,"Weight",Instance.new("AnimationValueOutputDefinition",expr))
            local invert=Instance.new("AnimationValueNodeDefinition",g)
            invert.NodeType=Enum.AnimationValueNodeType.Expression
            invert:SetAttribute("Expression","Flipped")
            wire(m,"Invert",Instance.new("AnimationValueOutputDefinition",invert))
            wire(node("GraphOutput"),"Pose",m)
            local id=game:GetService("AnimationClipProvider"):RegisterAnimationClip(g)
            weights:SetAttribute("Arm",1)
            movement=load(id)
            hits=0
            movement:GetMarkerReachedSignal("Step"):Connect(function() hits+=1 end)
            movement:Play(0)
        "#).exec().unwrap();
        let mut data=clip(8.);
        data["keyframes"][0]["markers"]=json!([{"name":"Step","value":"event"}]);
        complete(&lua,"Masked",data);
        step(&lua,&ctx,1.);
        let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
        scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
        lua.load(r#"
            assert(hits==1 and bone.Transform==CFrame.identity)
            assert(math.abs(joint.Transform.X-1.5)<.001,tostring(joint.Transform.X))
            movement:SetParameter("Strength",2)
        "#).exec().unwrap();
        step(&lua,&ctx,0.);
        lua.load(r#"
            assert(math.abs(joint.Transform.X-3)<.001)
            joint.Enabled=false
            animator:ApplyJointVelocities({joint})
            assert(math.abs(arm.AssemblyLinearVelocity.X-3)<.01)
            joint.Enabled=true
            movement:SetParameter("Flipped",false)
        "#).exec().unwrap();
        step(&lua,&ctx,0.);
        lua.load(r#"
            assert(math.abs(joint.Transform.X-1)<.001,tostring(joint.Transform.X))
            assert(math.abs(bone.Transform.X-2)<.001,tostring(bone.Transform.X))
        "#).exec().unwrap();
        complete(&lua,"test",clip(4.));
        lua.load(r#"
            track:Play(0);track.TimePosition=1
            joint.Enabled=false
            movement:SetParameter("Strength",0)
            movement:AdjustWeight(0,1e-14)
            root.AssemblyLinearVelocity=Vector3.zero
            arm.AssemblyLinearVelocity=Vector3.zero
            assert(track.WeightCurrent==1 and track.TimePosition==1)
            -- No intervening animation step: use the live mask parameter.
            animator:ApplyJointVelocities({joint})
            assert(math.abs(arm.AssemblyLinearVelocity.X-2)<.001,tostring(arm.AssemblyLinearVelocity))
        "#).exec().unwrap();
    }
}

#[test]
fn blend2d_drives_pose_velocity_and_dominant_events() {
    for player in [false,true] {
        let (lua,ctx)=setup();
        lua.load("planar={Idle={0,0},Walk={1,0},Run={0,1}}").exec().unwrap();
        start_blend_for(&lua,player);
        step(&lua,&ctx,0.);
        for (name,x) in [("Idle",0.),("Walk",4.),("Run",12.)] {
            let mut data=clip(x);
            data["keyframes"].as_array_mut().unwrap().insert(1,json!({
                "time":0.5,"name":name,"poses":[],
                "markers":[{"name":"Step","value":name}]
            }));
            complete(&lua,name,data);
        }
        lua.load(r#"
            movement:SetParameter("Stick",Vector2.new(0,.5))
            if not usePlayer then
                marks={}
                movement:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks,v) end)
            end
        "#).exec().unwrap();
        step(&lua,&ctx,1.);
        let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
        scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
        lua.load(r#"
            assert(math.abs(joint.Transform.X-3.5)<.001,tostring(joint.Transform.X))
            if not usePlayer then
                assert(table.concat(marks,",")=="Run")
                joint.Enabled=false
                animator:ApplyJointVelocities({joint})
                assert(math.abs(arm.AssemblyLinearVelocity.X-3.5)<.01)
                joint.Enabled=true
            end
            movement:SetParameter("Travel",1)
            movement:SetParameter("Stick",Vector2.zero)
        "#).exec().unwrap();
        step(&lua,&ctx,0.);
        lua.load("assert(math.abs(joint.Transform.X-2)<.001)").exec().unwrap();
    }
}

#[test]
fn live_child_speed_preserves_phase_across_pause_and_resume() {
    for independent in [false,true] {
        for (player,mask) in [(false,false),(true,false),(false,true),(true,true)] {
            let (lua,ctx)=setup();
            lua.globals().set("speedMask",mask).unwrap();
            lua.globals().set("liveStride",true).unwrap();
            lua.globals().set("unsynced",independent).unwrap();
            start_blend_for(&lua,player);
            step(&lua,&ctx,0.);
            for name in ["Idle","Walk","Run"] {
                let mut data=clip(8.);
                data["keyframes"][1]["markers"]=json!([{"name":"Step","value":name}]);
                complete(&lua,name,data);
            }
            lua.load(r#"
                movement:SetParameter("Travel",1)
                if usePlayer then movement.Loop=true else
                    movement.Looped=true
                    marks={}
                    movement:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks,v) end)
                end
            "#).exec().unwrap();
            step(&lua,&ctx,0.5);
            for (speed,dt,expected) in [(0.,2.5,2.),(2.,0.,2.),(2.,0.5,6.),(1.,0.75,1.)] {
                lua.globals().set("pace",speed).unwrap();
                lua.globals().set("expected",expected).unwrap();
                lua.load("movement:SetParameter('Stride',pace)").exec().unwrap();
                step(&lua,&ctx,dt);
                lua.load("assert(math.abs(joint.Transform.X-expected)<.001,tostring(joint.Transform.X))").exec().unwrap();
            }
            if !player {
                let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
                scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
                lua.load("assert(table.concat(marks,',')=='Run',table.concat(marks,','))").exec().unwrap();
            }
            lua.load("movement:SetParameter('Stride',-1)").exec().unwrap();
            step(&lua,&ctx,0.125);
            lua.load(r#"
                assert(math.abs(joint.Transform.X-.5)<.001,tostring(joint.Transform.X))
                if not usePlayer then
                    joint.Enabled=false
                    animator:ApplyJointVelocities({joint})
                    assert(math.abs(arm.AssemblyLinearVelocity.X+4)<.01)
                end
            "#).exec().unwrap();
        }
    }
}

#[test]
fn blend_scales_child_clips_and_speed_nodes() {
    for independent in [false,true] {
        for (player,mask) in [(false,false),(true,false),(false,true),(true,true)] {
            let (lua,ctx)=setup();
            lua.globals().set("speedMask",mask).unwrap();
            lua.globals().set("childSpeed",4.).unwrap();
            lua.globals().set("wrapperSpeed",0.5).unwrap();
            lua.globals().set("unsynced",independent).unwrap();
            start_blend_for(&lua,player);
            step(&lua,&ctx,0.);
            for (name,x) in [("Idle",0.),("Walk",4.),("Run",12.)] {
                complete(&lua,name,clip(x));
            }
            lua.load("movement:SetParameter('Travel',.75)").exec().unwrap();
            step(&lua,&ctx,0.75);
            // Durations are 2 and 1 seconds: phase .5 when synchronized,
            // otherwise each clip advances .75 seconds at its own rate.
            lua.load(r#"
                local x=if unsynced then 5.25 else 4
                assert(math.abs(joint.Transform.X-x)<.001,tostring(joint.Transform.X))
                if not usePlayer then
                    joint.Enabled=false
                    animator:ApplyJointVelocities({joint})
                    local v=if unsynced then 7 else 16/3
                    assert(math.abs(arm.AssemblyLinearVelocity.X-v)<.01)
                end
            "#).exec().unwrap();
        }
    }
}

#[test]
fn paused_blend_input_uses_first_motion_for_pose_and_markers() {
    for player in [false,true] {
        for nested in [false,true] {
            for reverse_parent in [false,true] {
                let (lua,ctx)=setup();
                lua.globals().set("onceRun","OnceAndHold").unwrap();
                lua.globals().set("nestedBlend",nested).unwrap();
                lua.globals().set("unsynced",true).unwrap();
                lua.globals().set("liveStride",true).unwrap();
                start_blend_for(&lua,player);
                step(&lua,&ctx,0.);
                for (name,x) in [("Idle",0.),("Walk",4.),("Run",12.)] {
                    let mut data=clip(x);
                    if name=="Run" {
                        data["keyframes"][0]["markers"]=json!([{"name":"Edge","value":"start"}]);
                        data["keyframes"][1]["markers"]=json!([{"name":"Edge","value":"end"}]);
                    }
                    complete(&lua,name,data);
                }
                lua.load(r#"
                    movement:SetParameter("Travel",1)
                    movement:SetParameter("Stride",0)
                    if usePlayer then movement.Loop=true else
                        edges={}
                        movement:GetMarkerReachedSignal("Edge"):Connect(function(v) table.insert(edges,v) end)
                        movement.Looped=true
                    end
                "#).exec().unwrap();
                let check=|dt,want:f64,events:&str| {
                    step(&lua,&ctx,dt);
                    let x=lua.load("return joint.Transform.X").eval::<f64>().unwrap();
                    assert!((x-want).abs()<0.001,"player={player} nested={nested} reverse_parent={reverse_parent}: {x} vs {want}");
                    if !player {
                        let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
                        scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
                        assert_eq!(lua.load("return table.concat(edges,',')").eval::<String>().unwrap(),events);
                    }
                };
                check(0.25,0.,"");
                if reverse_parent {
                    lua.load("if usePlayer then movement.Speed=-1 else movement:AdjustSpeed(-1) end; movement:SetParameter('Stride',1)").exec().unwrap();
                } else {
                    lua.load("movement:SetParameter('Stride',-1)").exec().unwrap();
                }
                check(0.5,9.,"end");
                lua.load("movement:SetParameter('Stride',0)").exec().unwrap();
                check(0.25,9.,"end");
            }
        }
    }
}

#[test]
fn once_blend_combines_parent_and_input_directions() {
    for player in [false,true] {
        for nested in [false,true] {
            for child in [None,Some(1),Some(-1)] {
                let (lua,ctx)=setup();
                lua.globals().set("onceRun","OnceAndReset").unwrap();
                lua.globals().set("nestedBlend",nested).unwrap();
                lua.globals().set("unsynced",true).unwrap();
                lua.globals().set("liveStride",child.is_some()).unwrap();
                start_blend_for(&lua,player);
                step(&lua,&ctx,0.);
                for (name,x) in [("Idle",0.),("Walk",4.),("Run",12.)] {
                    let mut data=clip(x);
                    if name=="Run" {
                        data["keyframes"][0]["markers"]=json!([{"name":"Edge","value":"start"}]);
                        data["keyframes"][1]["markers"]=json!([{"name":"Edge","value":"end"}]);
                    }
                    complete(&lua,name,data);
                }
                lua.globals().set("stride",child.unwrap_or(1)).unwrap();
                lua.load(r#"
                    movement:SetParameter("Travel",1)
                    movement:SetParameter("Stride",stride)
                    if usePlayer then movement.Loop=true; movement.Speed=-1
                    else
                        edges={}
                        movement:GetMarkerReachedSignal("Edge"):Connect(function(v) table.insert(edges,v) end)
                        movement.Looped=true
                        movement:AdjustSpeed(-1)
                    end
                "#).exec().unwrap();
                let check = |dt,expected:f64| {
                    step(&lua,&ctx,dt);
                    let x=lua.load("return joint.Transform.X").eval::<f64>().unwrap();
                    assert!((x-expected).abs()<0.001,"player={player} nested={nested} child={child:?}: {x} vs {expected}");
                };
                let reverse = child != Some(-1);
                check(0.5,if reverse {9.} else {3.});
                check(1.5,if reverse {12.} else {0.});
                if !player {
                    let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
                    scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
                    let edges=lua.load("return table.concat(edges,',')").eval::<String>().unwrap();
                    assert_eq!(edges,if reverse {"end,start"} else {"start,end"});
                }
                lua.load("if usePlayer then movement.Speed=1 else movement:AdjustSpeed(1) end").exec().unwrap();
                check(0.25,if reverse {1.5} else {10.5});
                // Returning to the original timestamp is not a fresh play.
                check(1.75,if reverse {12.} else {0.});
                check(0.125,if reverse {12.} else {0.});
            }
        }
    }
}

#[test]
fn reversed_once_blends_match_authored_speed_at_and_after_completion() {
    for player in [false,true] {
        for nested in [false,true] {
            for mode in ["OnceAndHold","OnceAndReset"] {
                let run = |live:bool| {
                    let (lua,ctx)=setup();
                    lua.globals().set("onceRun",mode).unwrap();
                    lua.globals().set("nestedBlend",nested).unwrap();
                    lua.globals().set("unsynced",true).unwrap();
                    if live { lua.globals().set("liveStride",true).unwrap(); }
                    else { lua.globals().set("childSpeed",-2).unwrap(); }
                    start_blend_for(&lua,player);
                    step(&lua,&ctx,0.);
                    for (name,x) in [("Idle",0.),("Walk",4.),("Run",12.)] {
                        complete(&lua,name,clip(x));
                    }
                    lua.load("movement:SetParameter('Travel',1); movement:SetParameter('Stride',-2)").exec().unwrap();
                    [0.,0.75,0.25,0.25].map(|dt| {
                        step(&lua,&ctx,dt);
                        lua.load("return joint.Transform.X").eval::<f64>().unwrap()
                    })
                };
                let end = if mode=="OnceAndReset" {12.} else {0.};
                let authored=run(false);
                assert_eq!(authored,[12.,3.,end,end]);
                assert_eq!(run(true),authored,"{mode} player={player} nested={nested}");
            }
        }
    }
}

#[test]
fn independent_once_blend_reverses_from_end_without_jumping_on_rate_changes() {
    for player in [false,true] {
        for mode in ["OnceAndHold","OnceAndReset"] {
            let (lua,ctx)=setup();
            lua.globals().set("onceRun",mode).unwrap();
            lua.globals().set("unsynced",true).unwrap();
            lua.globals().set("liveStride",true).unwrap();
            start_blend_for(&lua,player);
            step(&lua,&ctx,0.);
            for (name,x) in [("Idle",0.),("Walk",4.),("Run",12.)] {
                let mut data=clip(x);
                if name=="Run" {
                    for time in [1.75,1.25] {
                        data["keyframes"].as_array_mut().unwrap().insert(1,json!({
                            "time":time,"name":"Keyframe","poses":[],"markers":[{"name":"Hit","value":time.to_string()}]
                        }));
                    }
                }
                complete(&lua,name,data);
            }
            lua.load(r#"
                movement:SetParameter("Travel",1)
                if not usePlayer then
                    hits={}
                    movement:GetMarkerReachedSignal("Hit"):Connect(function(v) table.insert(hits,v) end)
                end
            "#).exec().unwrap();
            let check=|speed:i32,dt:f64,want:f64| {
                lua.load(format!("movement:SetParameter('Stride',{speed})")).exec().unwrap();
                step(&lua,&ctx,dt);
                let x=lua.load("return joint.Transform.X").eval::<f64>().unwrap();
                assert!((x-want).abs()<0.001,"{mode} player={player} speed={speed}: {x} vs {want}");
            };
            check(-1,0.5,9.);
            if !player {
                lua.load(r#"
                    joint.Enabled=false
                    animator:ApplyJointVelocities({joint})
                    assert(math.abs(arm.AssemblyLinearVelocity.X+6)<.01)
                    joint.Enabled=true
                "#).exec().unwrap();
            }
            check(0,0.125,9.);
            check(-2,0.25,6.);
            check(1,0.5,9.);
            if !player {
                let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
                scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
                assert_eq!(lua.load("return table.concat(hits,',')").eval::<String>().unwrap(),"1.75,1.25,1.25");
            }
        }
    }
}

#[test]
fn independent_child_can_pause_or_reverse_without_stopping_its_neighbor() {
    for (speed,expected) in [(0.,0.5),(-2.,3.5)] {
        let (lua,ctx)=setup();
        lua.globals().set("childSpeed",speed).unwrap();
        lua.globals().set("unsynced",true).unwrap();
        start_blend(&lua);
        for (name,x) in [("Idle",0.),("Walk",4.),("Run",12.)] {
            complete(&lua,name,clip(x));
        }
        lua.load("movement:SetParameter('Travel',.75)").exec().unwrap();
        step(&lua,&ctx,0.5);
        lua.globals().set("expected",expected).unwrap();
        lua.load("assert(math.abs(joint.Transform.X-expected)<.001,tostring(joint.Transform.X))").exec().unwrap();
    }
}

#[test]
fn independent_marker_replay_preserves_order_and_bounds_catch_up() {
    for cycles in [300usize, 2048] {
        let (lua, ctx) = setup();
        let speed = 2. * cycles as f64 + 0.5;
        lua.globals().set("childSpeed", speed).unwrap();
        lua.globals().set("unsynced", true).unwrap();
        start_blend(&lua);
        for name in ["Idle", "Walk", "Run"] {
            let mut data = clip(4.);
            data["keyframes"][0]["markers"] = json!([{"name":"Step","value":"A"}]);
            data["keyframes"][1]["markers"] = json!([{"name":"Step","value":"B"}]);
            complete(&lua, name, data);
        }
        lua.load(r#"
            movement:SetParameter("Travel", 1)
            marks = {}
            movement:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks, v) end)
        "#).exec().unwrap();
        let sched = lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
        let advance = |dt| {
            step(&lua, &ctx, dt);
            let report = scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_secs(1));
            assert!(report.errors.is_empty());
            lua.load("return table.concat(marks)").eval::<String>().unwrap()
        };
        let marks = advance(1.);
        assert_eq!(marks.len(), 1 + 2 * cycles.min(1024));
        assert_eq!(marks, format!("{}A", "AB".repeat(cycles.min(1024))));
        lua.load(r#"
            assert(movement.IsPlaying and movement.TimePosition == 1)
            assert(math.abs(joint.Transform.X - 1) < .001)
            marks = {}
        "#).exec().unwrap();
        assert_eq!(advance(1.75 / speed), "BA");
    }
}

#[test]
fn independent_fast_clip_markers_follow_local_cycles() {
    let (lua,ctx)=setup();
    lua.globals().set("childSpeed",4.).unwrap();
    lua.globals().set("unsynced",true).unwrap();
    start_blend(&lua);
    for name in ["Idle","Walk","Run"] {
        let mut data=clip(4.);
        data["keyframes"][1]["markers"]=json!([{"name":"Step","value":name}]);
        complete(&lua,name,data);
    }
    lua.load(r#"
        movement:SetParameter("Travel",1)
        marks={}
        movement:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks,v) end)
    "#).exec().unwrap();
    step(&lua,&ctx,1.625);
    let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
    scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
    lua.load("assert(table.concat(marks,',')=='Run,Run,Run');assert(math.abs(joint.Transform.X-1)<.001)").exec().unwrap();
}

#[test]
fn blend_inputs_share_clip_but_not_trim_or_direction() {
    for independent in [false,true] {
        let (lua,ctx)=setup();
        lua.globals().set("sharedWindows",true).unwrap();
        lua.globals().set("unsynced",independent).unwrap();
        start_blend(&lua);
        complete(&lua,"Shared",clip(8.));
        lua.load("movement:SetParameter('Travel',.75)").exec().unwrap();
        // At half the synced cycle the two samples are 4 and 6.
        // Independent clocks reach 3 and 5 at the same wall time.
        step(&lua,&ctx,0.75);
        lua.load("assert(math.abs(joint.Transform.X-(if unsynced then 4 else 5))<.001,tostring(joint.Transform.X))").exec().unwrap();
    }
}

#[test]
fn late_blend_listener_does_not_receive_previous_restart() {
    let (lua, ctx) = setup();
    start_blend(&lua);
    for name in ["Idle", "Walk", "Run"] { complete(&lua, name, clip(4.)); }
    lua.load("movement.Looped = true").exec().unwrap();
    step(&lua, &ctx, 2.);
    lua.load("marks = {}; movement.KeyframeReached:Connect(function(v) table.insert(marks,v) end)").exec().unwrap();
    let sched = lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
    for (dt, expected) in [(0.125, ""), (1.875, "EndStart")] {
        step(&lua, &ctx, dt);
        let report = scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_secs(1));
        assert!(report.errors.is_empty());
        assert_eq!(lua.load("return table.concat(marks)").eval::<String>().unwrap(), expected);
    }
}

#[test]
fn synced_blend_restarts_markers_on_the_loop_tick() {
    for reverse in [false, true] {
        let (lua, ctx) = setup();
        start_blend(&lua);
        for name in ["Idle", "Walk", "Run"] {
            let mut data = clip(4.);
            for i in [0, 1] {
                data["keyframes"][i]["markers"] = json!([{"name":"Step","value":i.to_string()}]);
            }
            complete(&lua, name, data);
        }
        lua.load(r#"
            movement.Looped = true
            marks = {}
            movement:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks,v) end)
            movement.DidLoop:Connect(function() table.insert(marks,"L") end)
        "#).exec().unwrap();
        if reverse {
            lua.load("movement.TimePosition = 2; movement:AdjustSpeed(-1)").exec().unwrap();
        }
        let sched = lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
        for dt in [4., 0.125] {
            step(&lua, &ctx, dt);
            let report = scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_secs(1));
            assert!(report.errors.is_empty());
            let marks = lua.load("return table.concat(marks)").eval::<String>().unwrap();
            assert_eq!(marks, if reverse { "0L10L1" } else { "01L01L0" });
        }
    }
}

#[test]
fn ping_pong_velocity_stays_on_the_current_leg_near_a_turn() {
    for independent in [false,true] {
        let (lua,ctx)=setup();
        lua.globals().set("bounceRun",true).unwrap();
        lua.globals().set("unsynced",independent).unwrap();
        start_blend(&lua);
        for name in ["Idle","Walk","Run"] {
            let mut data=clip(4.);
            if name=="Run" {
                data["length"]=json!(0.5);
                data["keyframes"][1]["time"]=json!(0.5);
            }
            complete(&lua,name,data);
        }
        lua.load(r#"
            movement.Looped=true
            movement:SetParameter("Travel",1)
            function velocity(expected)
                joint.Enabled=false
                arm.AssemblyLinearVelocity=Vector3.zero
                animator:ApplyJointVelocities({joint})
                local actual=arm.AssemblyLinearVelocity.X-root.AssemblyLinearVelocity.X
                assert(math.abs(actual-expected)<.01,tostring(actual).." vs "..expected)
                joint.Enabled=true
            end
        "#).exec().unwrap();
        let epsilon=1./8192.;
        step(&lua,&ctx,0.5-epsilon);
        lua.load("velocity(8)").exec().unwrap();
        step(&lua,&ctx,epsilon);
        lua.load("velocity(-8)").exec().unwrap();
        step(&lua,&ctx,epsilon);
        lua.load("velocity(-8); movement:AdjustSpeed(-1); velocity(8)").exec().unwrap();
        step(&lua,&ctx,epsilon);
        lua.load("velocity(-8)").exec().unwrap();
        step(&lua,&ctx,0.5);
        lua.load("velocity(8)").exec().unwrap();
    }
}

#[test]
fn ping_pong_blend_crosses_multiple_turns_without_duplicate_events() {
    for independent in [false,true] {
        let (lua,ctx)=setup();
        lua.globals().set("bounceRun",true).unwrap();
        lua.globals().set("unsynced",independent).unwrap();
        start_blend(&lua);
        for name in ["Idle","Walk","Run"] {
            let mut data=clip(4.);
            if name=="Run" {
                data["length"]=json!(0.5);
                data["keyframes"][1]["time"]=json!(0.5);
                for i in [0,1] {
                    data["keyframes"][i]["markers"]=json!([{"name":"Step","value":i.to_string()}]);
                }
            }
            complete(&lua,name,data);
        }
        lua.load(r#"
            movement.Looped=true
            movement:SetParameter("Travel",1)
            marks={}
            movement:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks,v) end)
        "#).exec().unwrap();
        step(&lua,&ctx,2.75);
        let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
        let report=scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
        assert!(report.errors.is_empty());
        lua.load(r#"
            assert(table.concat(marks,",")=="0,1,0,1,0,1",table.concat(marks,","))
            assert(math.abs(joint.Transform.X-2)<.001)
            joint.Enabled=false
            animator:ApplyJointVelocities({joint})
            assert(math.abs(arm.AssemblyLinearVelocity.X+8)<.01)
        "#).exec().unwrap();
    }
}

#[test]
fn ping_pong_clip_turns_once_at_each_boundary() {
    for player in [false,true] {
        let (lua,ctx)=reverse_graph(player,"PingPong");
        step(&lua,&ctx,1.);
        lua.load("assert(math.abs(joint.Transform.X-2)<.001,tostring(joint.Transform.X))").exec().unwrap();
        step(&lua,&ctx,1.125);
        lua.load("assert(m.TimePosition==.125 and math.abs(joint.Transform.X-5.5)<.001)").exec().unwrap();
        if !player {
            let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
            let flush=|| {
                let r=scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
                assert!(r.errors.is_empty());
            };
            flush();
            lua.load(r#"
                assert(m.Length==2)
                assert(table.concat(marks,",")=="3,2,1,2,3",table.concat(marks,","))
                marks={}
                m:AdjustSpeed(-1)
            "#).exec().unwrap();
            step(&lua,&ctx,1.5);
            flush();
            lua.load(r#"
                assert(table.concat(marks,",")=="3,2,1",table.concat(marks,","))
                assert(math.abs(joint.Transform.X-3.5)<.001)
            "#).exec().unwrap();
        }
    }
}

#[test]
fn once_graph_velocity_follows_rewind_without_measuring_reset_jump() {
    for mode in ["OnceAndHold", "OnceAndReset"] {
        let (lua, ctx) = reverse_graph(false, mode);
        let epsilon = 1./8192.;
        step(&lua, &ctx, 1.-epsilon);
        lua.load(r#"
            function checkSpeed(speed, expected)
                m:AdjustSpeed(speed)
                joint.Enabled = false
                animator:ApplyJointVelocities({joint})
                -- Re-enabling the joint shares momentum with the root.
                -- Measure the contribution of the animation, not assembly drift.
                local v = arm.AssemblyLinearVelocity.X - root.AssemblyLinearVelocity.X
                assert(math.abs(v - expected) < .01, tostring(v))
                joint.Enabled = true
            end
            checkSpeed(1, -4)
        "#).exec().unwrap();
        step(&lua, &ctx, epsilon);
        lua.load(r#"
            assert(m.TimePosition == 1)
            checkSpeed(1, 0)
            checkSpeed(0, 0)
            checkSpeed(-1, 4)
        "#).exec().unwrap();
        step(&lua, &ctx, 1.-epsilon);
        lua.load("checkSpeed(-1, 4)").exec().unwrap();
        step(&lua, &ctx, epsilon);
        lua.load(r#"
            assert(m.TimePosition == 0)
            checkSpeed(-1, 0)
            checkSpeed(1, -4)
        "#).exec().unwrap();
    }
}

#[test]
fn once_graph_rewinds_to_start_without_wrapping_or_stopping() {
    for player in [false, true] {
        for mode in ["OnceAndHold", "OnceAndReset"] {
            for looped in [false, true] {
                let (lua, ctx) = reverse_graph(player, mode);
                lua.globals().set("looped", looped).unwrap();
                lua.load(r#"
                    if usePlayer then
                        m.Loop = looped
                    else
                        m.Looped = looped
                        m.DidLoop:Connect(function() table.insert(marks,"L") end)
                    end
                "#).exec().unwrap();
                step(&lua, &ctx, 0.5);
                lua.load("if usePlayer then m.Speed = -1 else m:AdjustSpeed(-1) end").exec().unwrap();
                step(&lua, &ctx, 0.75);
                step(&lua, &ctx, 0.25);
                let sched = lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
                let report = scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_secs(1));
                assert!(report.errors.is_empty());
                lua.load(r#"
                    assert(m.TimePosition == 0, tostring(m.TimePosition))
                    assert(math.abs(joint.Transform.X - 6) < .001, tostring(joint.Transform.X))
                    if usePlayer then m.Speed = 1 else
                        assert(m.IsPlaying)
                        assert(table.concat(marks,",") == "3,2,2,3", table.concat(marks,","))
                        m:AdjustSpeed(1)
                    end
                "#).exec().unwrap();
                step(&lua, &ctx, 0.25);
                lua.load("assert(m.TimePosition == .25 and math.abs(joint.Transform.X - 5) < .001)").exec().unwrap();
            }
        }
    }
}

#[test]
fn once_nonlooping_graph_retains_pose_until_stopped() {
    for player in [false,true] {
        let (lua,ctx)=reverse_graph(player,"OnceAndHold");
        lua.load("if usePlayer then m.Loop=false else m.Looped=false end").exec().unwrap();
        step(&lua,&ctx,1.25);
        step(&lua,&ctx,0.5);
        lua.load(r#"
            assert(m.TimePosition==1 and math.abs(joint.Transform.X-2)<.001)
            if usePlayer then m:Stop() else m:Stop(0) end
        "#).exec().unwrap();
        step(&lua,&ctx,0.);
        lua.load("assert(joint.Transform==CFrame.identity)").exec().unwrap();
    }
}

#[test]
fn once_clip_keeps_terminal_pose_without_replaying_markers() {
    for player in [false,true] {
        for (mode,x) in [("OnceAndHold",2.),("OnceAndReset",6.)] {
            let (lua,ctx)=reverse_graph(player,mode);
            step(&lua,&ctx,3.25);
            step(&lua,&ctx,0.25);
            lua.globals().set("expected",x).unwrap();
            lua.load("assert(math.abs(joint.Transform.X-expected)<.001,tostring(joint.Transform.X))").exec().unwrap();
            if !player {
                let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
                scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
                lua.load(r#"
                    assert(table.concat(marks,",")=="3,2,1",table.concat(marks,","))
                    joint.Enabled=false
                    animator:ApplyJointVelocities({joint})
                    assert(arm.AssemblyLinearVelocity.Magnitude<.001)
                    joint.Enabled=true
                "#).exec().unwrap();
            }
            lua.load("if usePlayer then m:Stop();m:Play() else m:Play(0) end").exec().unwrap();
            step(&lua,&ctx,0.25);
            lua.load("assert(math.abs(joint.Transform.X-5)<.001)").exec().unwrap();
        }
    }
}

#[test]
fn once_blend_finishes_while_other_inputs_continue() {
    for independent in [false,true] {
        for (mode,x) in [("OnceAndHold",6.5),("OnceAndReset",0.5)] {
            let (lua,ctx)=setup();
            lua.globals().set("onceRun",mode).unwrap();
            lua.globals().set("unsynced",independent).unwrap();
            start_blend(&lua);
            for (name,x) in [("Idle",0.),("Walk",4.),("Run",12.)] {
                complete(&lua,name,clip(x));
            }
            lua.load("movement.Looped=true; movement:SetParameter('Travel',.75)").exec().unwrap();
            let epsilon=1./8192.;
            step(&lua,&ctx,2.-epsilon);
            lua.load(r#"
                function velocity(expected)
                    joint.Enabled=false
                    animator:ApplyJointVelocities({joint})
                    local v=arm.AssemblyLinearVelocity.X-root.AssemblyLinearVelocity.X
                    assert(math.abs(v-expected)<.01,tostring(v))
                    joint.Enabled=true
                end
                velocity(4)
            "#).exec().unwrap();
            step(&lua,&ctx,2.5+epsilon);
            lua.load("velocity(1)").exec().unwrap();
            lua.globals().set("expected",x).unwrap();
            lua.load("assert(math.abs(joint.Transform.X-expected)<.001,tostring(joint.Transform.X))").exec().unwrap();
        }
    }
}

fn reverse_graph(player:bool,mode:&str) -> (Lua,WorldRef) {
        let (lua,ctx)=setup();
        lua.globals().set("playMode",mode).unwrap();
        lua.globals().set("usePlayer",player).unwrap();
        lua.load(r#"
            local g=Instance.new("AnimationGraphDefinition")
            local n=Instance.new("AnimationNodeDefinition",g)
            n.NodeType=Enum.AnimationNodeType.ClipNode
            n:SetAttribute("AnimationId","sample")
            n:SetAttribute("Trim",true)
            n:SetAttribute("TrimStart",.5)
            n:SetAttribute("TrimEnd",1.5)
            n:SetAttribute("Reverse",true)
            n:SetAttribute("PlayMode",Enum.AnimationNodePlayMode[playMode])
            local out=Instance.new("AnimationNodeDefinition",g)
            out.NodeType=Enum.AnimationNodeType.GraphOutput
            local w=Instance.new("ObjectValue",out)
            w.Name,w.Value="Pose",n
            id=game:GetService("AnimationClipProvider"):RegisterAnimationClip(g)
            if usePlayer then
                m=Instance.new("AnimationPlayer",rig)
                m.AnimationContent=Content.fromUri(id)
                m.Loop=true
                m:Play()
            else
                m=load(id)
                m.Looped=true
                marks={}
                m:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks,v) end)
                m:Play(0)
            end
        "#).exec().unwrap();
        step(&lua,&ctx,0.);
        let mut data=clip(8.);
        for (i,time) in [0.25,0.5,1.25,1.5,1.75].into_iter().enumerate() {
            data["keyframes"].as_array_mut().unwrap().insert(i+1,json!({
                "time":time,"name":format!("k{i}"),"poses":[],
                "markers":[{"name":"Step","value":i.to_string()}]
            }));
        }
        complete(&lua,"sample",data);
        (lua,ctx)
}

#[test]
fn trimmed_reverse_graph_maps_pose_duration_velocity_and_markers() {
    for player in [false,true] {
        let (lua,ctx)=reverse_graph(player,"Loop");
        step(&lua,&ctx,0.25);
        lua.load("assert(math.abs(joint.Transform.X-5)<.001,tostring(joint.Transform.X))").exec().unwrap();
        step(&lua,&ctx,0.875);
        lua.load("assert(m.TimePosition==.125 and math.abs(joint.Transform.X-5.5)<.001)").exec().unwrap();
        if !player {
            let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
            scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
            lua.load(r#"
                assert(m.Length==1 and load(id).Length==1 and m:GetTimeOfKeyframe("k2")==.25)
                assert(not pcall(m.GetTimeOfKeyframe,m,"k4"))
                assert(table.concat(marks,",")=="3,2,1,3",table.concat(marks,","))
                joint.Enabled=false
                animator:ApplyJointVelocities({joint})
                assert(math.abs(arm.AssemblyLinearVelocity.X+4)<.01)
            "#).exec().unwrap();
        }
    }
}

#[test]
fn removed_wrapper_pin_does_not_break_nested_clip_playback() {
    for mask in [false,true] {
        let (lua,ctx)=setup();
        lua.globals().set("speedMask",mask).unwrap();
        lua.load("staleWrapper=true; childSpeed=1; wrapperSpeed=1; removedPin='Walk'").exec().unwrap();
        start_blend(&lua);
        for (name,x) in [("Idle",0.),("Run",12.)] {
            complete(&lua,name,clip(x));
        }
        lua.load("movement:SetParameter('Travel',.5)").exec().unwrap();
        step(&lua,&ctx,1.);
        lua.load("assert(math.abs(joint.Transform.X-3)<.001,tostring(joint.Transform.X))").exec().unwrap();
    }
}

#[test]
fn removed_blend_pin_excludes_stale_wire_but_keeps_value_inputs() {
    let (lua,ctx)=setup();
    lua.globals().set("removedPin","Walk").unwrap();
    start_blend(&lua);
    for (name,x) in [("Idle",0.),("Run",12.)] {
        complete(&lua,name,clip(x));
    }
    lua.load("movement:SetParameter('Travel',.5)").exec().unwrap();
    step(&lua,&ctx,1.);
    lua.load("assert(math.abs(joint.Transform.X-3)<.001,tostring(joint.Transform.X))").exec().unwrap();
}

#[test]
fn unsynced_blend_keeps_independent_clocks_across_loops_and_seeks() {
    for player in [false,true] {
        let (lua,ctx)=setup();
        lua.globals().set("unsynced",true).unwrap();
        start_blend_for(&lua,player);
        step(&lua,&ctx,0.);
        for (name,x,length) in [("Idle",0.,2.),("Walk",4.,2.),("Run",12.,4.)] {
            let mut data=clip(x);
            data["length"]=json!(length);
            data["keyframes"][1]["time"]=json!(length);
            complete(&lua,name,data);
        }
        lua.load("movement:SetParameter('Travel',.75); if usePlayer then movement.Loop=true else movement.Looped=true end").exec().unwrap();
        step(&lua,&ctx,1.);
        lua.load("assert(math.abs(joint.Transform.X-2.5)<.001,tostring(joint.Transform.X))").exec().unwrap();
        step(&lua,&ctx,1.5);
        lua.load("assert(math.abs(joint.Transform.X-4.25)<.001,tostring(joint.Transform.X)); movement.TimePosition=1").exec().unwrap();
        step(&lua,&ctx,0.);
        lua.load("assert(math.abs(joint.Transform.X-2.5)<.001,tostring(joint.Transform.X))").exec().unwrap();
    }
}

#[test]
fn separated_joint_velocity_is_independent_of_world_translation() {
    let (lua,ctx)=setup();
    complete(&lua,"test",clip(1./16384.));
    lua.load("track:Play(0)").exec().unwrap();
    step(&lua,&ctx,0.5);
    lua.load(r#"
        joint.Enabled=false
        for _,offset in {{0,4},{2^30,4},{-2^30,4},{0,2^30},{0,4,2^30}} do
            local origin=offset[1]
            joint.C1=CFrame.new(offset[3] or 0,0,0)
            root.CFrame=CFrame.new(origin,origin,0)*CFrame.Angles(0,math.pi/2,0)
            for _,angle in {0,math.pi/2} do
                joint.C0=CFrame.new(offset[2],0,0)*CFrame.Angles(0,0,angle)
                animator:ApplyJointVelocities({joint})
                local expected=(root.CFrame*joint.C0).RightVector/32768
                local actual=arm.AssemblyLinearVelocity-root.AssemblyLinearVelocity
                assert((actual-expected).Magnitude<1e-9,tostring(origin).." "..tostring(actual))
            end
        end
    "#).exec().unwrap();
}

#[test]
fn detached_joint_keeps_both_centroid_offsets_at_distant_origins() {
    let (lua, ctx) = setup();
    let mut data = clip(0.);
    data["keyframes"][1]["poses"][0]["rotation"] = json!([0.,-1.,0.,1.,0.,0.,0.,0.,1.]);
    complete(&lua, "test", data);
    lua.load("track:Play(0)").exec().unwrap();
    step(&lua, &ctx, 1.);
    lua.load(r#"
        joint.Enabled=false
        root.Name="OldRoot"
        arm.Name="OldArm"
        local parent=Instance.new("WedgePart",rig)
        local child=Instance.new("WedgePart",rig)
        parent.Name="Root"
        child.Name="Arm"
        parent.Size=Vector3.new(12,12,12)
        child.Size=Vector3.new(6,6,6)
        joint.Part0,joint.Part1=parent,child
        joint.C0=CFrame.identity
        for _,origin in {0,2^60,-2^60} do
            parent.CFrame=CFrame.new(0,origin,origin)
            child.CFrame=parent.CFrame
            parent.AssemblyAngularVelocity=Vector3.zAxis*2
            animator:ApplyJointVelocities({joint})
            -- The parent spins about y=-2, the child about y=-1.
            -- Parent rotation contributes -2 on X and child spin adds pi/4.
            local v=child.AssemblyLinearVelocity
            assert(math.abs(child.AssemblyAngularVelocity.Z-2-math.pi/4)<.002)
            assert((v-Vector3.xAxis*(math.pi/4-2)).Magnitude<.002,tostring(origin)..": "..tostring(v))
        end
    "#).exec().unwrap();
}

#[test]
fn rotating_joint_velocity_includes_the_child_socket_arm() {
    let (lua,ctx)=setup();
    let mut data=clip(0.);
    data["keyframes"][1]["poses"][0]["rotation"]=json!([0.,-1.,0.,1.,0.,0.,0.,0.,1.]);
    complete(&lua,"test",data);
    lua.load("track:Play(0)").exec().unwrap();
    step(&lua,&ctx,1.);
    lua.load(r#"
        joint.Enabled=false
        joint.C1=CFrame.new(2,0,0)*CFrame.Angles(0,0,math.pi/2)
        animator:ApplyJointVelocities({joint})
        -- Inverse C1 places the child at (0,2), then the joint turns 45 degrees.
        local v=arm.AssemblyLinearVelocity
        local expected=-math.sqrt(2)*math.pi/4
        assert(math.abs(v.X-expected)<.002 and math.abs(v.Y-expected)<.002,tostring(v))
        assert(math.abs(arm.AssemblyAngularVelocity.Z-math.pi/4)<.002)
    "#).exec().unwrap();
}

#[test]
fn masked_short_child_does_not_shrink_the_visible_motor_clock() {
    let (lua,ctx)=setup();
    lua.load("unsynced=true;maskRun=true;hideRunArm=true").exec().unwrap();
    start_blend(&lua);
    complete(&lua,"Idle",clip(0.));
    complete(&lua,"Walk",clip(4.));
    let mut run=clip(1.);
    run["length"]=json!(1e-17);
    run["keyframes"][1]["time"]=json!(1e-17);
    complete(&lua,"Run",run);
    lua.load("movement:SetParameter('Travel',.75)").exec().unwrap();
    step(&lua,&ctx,0.5);
    lua.load(r#"
        assert(math.abs(joint.Transform.X-.5)<.001,tostring(joint.Transform))
        joint.Enabled=false
        for _,direction in {1,-1} do
            movement:AdjustSpeed(direction)
            animator:ApplyJointVelocities({joint})
            assert(math.abs(arm.AssemblyLinearVelocity.X-direction)<.001,tostring(arm.AssemblyLinearVelocity))
        end
    "#).exec().unwrap();
}

#[test]
fn fast_child_velocity_uses_its_own_sampling_interval() {
    for live in [false,true] {
        for ping_pong in [false,true] {
            let (lua,ctx)=setup();
            lua.globals().set("unsynced",true).unwrap();
            lua.globals().set("bounceRun",ping_pong).unwrap();
            if live {
                lua.globals().set("liveStride",true).unwrap();
            } else {
                lua.globals().set("childSpeed",32.).unwrap();
            }
            start_blend(&lua);
            complete(&lua,"Idle",clip(0.));
            complete(&lua,"Walk",clip(4.));
            let mut run=clip(0.125);
            run["length"]=json!(0.015625);
            run["keyframes"][1]["time"]=json!(0.015625);
            complete(&lua,"Run",run);
            lua.load("movement:SetParameter('Travel',.75);movement:SetParameter('Stride',32)").exec().unwrap();
            step(&lua,&ctx,1./8192.);
            // The two equally weighted inputs move at 2 and 256 studs/s.
            lua.load(r#"
                joint.Enabled=false
                for _,direction in {1,-1} do
                    movement:AdjustSpeed(direction)
                    animator:ApplyJointVelocities({joint})
                    local v=arm.AssemblyLinearVelocity.X
                    assert(math.abs(v-129*direction)<.01,tostring(v))
                end
            "#).exec().unwrap();
        }
    }
}

#[test]
fn unsynced_blend_velocity_does_not_spike_at_child_loop() {
    let (lua,ctx)=setup();
    lua.globals().set("unsynced",true).unwrap();
    start_blend_for(&lua,false);
    for (name,length) in [("Idle",2.),("Walk",2.),("Run",1.)] {
        let mut data=clip(4.);
        data["length"]=json!(length);
        data["keyframes"][1]["time"]=json!(length);
        complete(&lua,name,data);
    }
    lua.load("movement:SetParameter('Travel',1)").exec().unwrap();
    step(&lua,&ctx,0.9999);
    lua.load(r#"
        joint.Enabled=false
        animator:ApplyJointVelocities({joint})
        assert(math.abs(arm.AssemblyLinearVelocity.X-4)<.01,tostring(arm.AssemblyLinearVelocity))
    "#).exec().unwrap();
}

#[test]
fn unsynced_blend_child_loops_emit_markers_in_both_directions() {
    let (lua,ctx)=setup();
    lua.globals().set("unsynced",true).unwrap();
    start_blend_for(&lua,false);
    for (name,length) in [("Idle",2.),("Walk",2.),("Run",0.75)] {
        let mut data=clip(4.);
        data["length"]=json!(length);
        data["keyframes"][1]["time"]=json!(length);
        data["keyframes"].as_array_mut().unwrap().insert(1,json!({
            "time":0.25,"name":name,"poses":[],"markers":[{"name":"Step","value":name}]
        }));
        complete(&lua,name,data);
    }
    lua.load(r#"
        movement.Looped=true
        movement:SetParameter("Travel",1)
        marks={}
        movement:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks,v) end)
    "#).exec().unwrap();
    let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
    for speed in [1,-1] {
        lua.load(format!("movement:AdjustSpeed({speed})")).exec().unwrap();
        step(&lua,&ctx,2.625);
        let report=scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
        assert!(report.errors.is_empty(),"{report:?}");
        lua.load("assert(table.concat(marks,',')=='Run,Run,Run,Run',table.concat(marks,',')); marks={}").exec().unwrap();
    }
}

#[test]
fn synced_graph_duration_tracks_weights_without_phase_jumps() {
    for player in [false,true] {
        let (lua,ctx)=setup();
        start_blend_for(&lua,player);
        step(&lua,&ctx,0.);
        for (name,x,length) in [("Idle",0.,2.),("Walk",4.,2.),("Run",12.,4.)] {
            let mut data=clip(x);
            data["length"]=json!(length);
            data["keyframes"][1]["time"]=json!(length);
            complete(&lua,name,data);
        }
        lua.load("movement:SetParameter('Travel',.75)").exec().unwrap();
        // Equal weights give a three-second cycle. At quarter phase
        // the blended translation is (4 + 12) / 2 / 4.
        step(&lua,&ctx,0.75);
        lua.load("assert(math.abs(joint.Transform.X-2)<.001,tostring(joint.Transform.X)); movement:SetParameter('Travel',1)").exec().unwrap();
        step(&lua,&ctx,0.);
        lua.load("assert(math.abs(joint.Transform.X-3)<.001)").exec().unwrap();
        step(&lua,&ctx,1.);
        lua.load("assert(math.abs(joint.Transform.X-6)<.001)").exec().unwrap();
    }
}

#[test]
fn graph_markers_follow_dominant_input_at_normalized_phase() {
    let (lua,ctx)=setup();
    start_blend_for(&lua,false);
    for (name,length,at) in [("Idle",2.,0.125),("Walk",2.,0.75),("Run",4.,1.)] {
        let mut data=clip(4.);
        data["length"]=json!(length);
        data["keyframes"][1]["time"]=json!(length);
        data["keyframes"].as_array_mut().unwrap().insert(1,json!({
            "time":at,"name":name,"poses":[],"markers":[{"name":"Step","value":name}]
        }));
        complete(&lua,name,data);
    }
    lua.load(r#"
        movement:SetParameter("Travel",.875)
        marks={}
        movement:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks,v) end)
    "#).exec().unwrap();
    let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
    let advance=|dt| {
        step(&lua,&ctx,dt);
        let report=scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
        assert!(report.errors.is_empty(),"{report:?}");
    };
    advance(1.5);
    lua.load(r#"
        assert(table.concat(marks,",")=="Run",table.concat(marks,","))
        marks={}
        movement:AdjustSpeed(-1)
    "#).exec().unwrap();
    advance(1.25);
    lua.load(r#"
        assert(table.concat(marks,",")=="Run")
        marks={}
        movement:SetParameter("Travel",.5)
        movement:AdjustSpeed(1)
    "#).exec().unwrap();
    advance(0.75);
    lua.load("assert(table.concat(marks,',')=='Walk')").exec().unwrap();
    lua.load(r#"
        marks={}
        movement.Looped=true
        movement.TimePosition=1.875
        movement:SetParameter("Travel",.875)
    "#).exec().unwrap();
    advance(1.09375);
    lua.load("assert(table.concat(marks,',')=='Run')").exec().unwrap();
    advance(0.5);
    lua.load("assert(table.concat(marks,',')=='Run')").exec().unwrap();
}

#[test]
fn separated_joint_velocities_match_blend_weights_and_graph_speed() {
    let (lua,ctx)=setup();
    start_blend_for(&lua,false);
    for (name,x) in [("Idle",0.),("Walk",4.),("Run",12.)] {
        let mut data=clip(x);
        if name=="Run" {
            data["length"]=json!(4.);
            data["keyframes"][1]["time"]=json!(4.);
        }
        complete(&lua,name,data);
    }
    lua.load("movement:SetParameter('Tempo',2)").exec().unwrap();
    step(&lua,&ctx,0.25);
    lua.load(r#"
        joint.Enabled=false
        local function check(expected)
            arm.AssemblyLinearVelocity=Vector3.zero
            animator:ApplyJointVelocities({joint})
            assert(math.abs(arm.AssemblyLinearVelocity.X-expected)<.01,tostring(arm.AssemblyLinearVelocity))
        end
        check(2)
        movement:SetParameter("Travel",.75)
        check(16/3)
        movement:AdjustSpeed(-.5)
        check(-8/3)
        movement:SetParameter("Tempo",0)
        check(0)
    "#).exec().unwrap();
}

#[test]
fn detached_motor_velocity_resolves_bone_and_body_constraint_ancestors() {
    let (lua,ctx)=setup();
    let mut data=clip(2.);
    for (i,frame) in data["keyframes"].as_array_mut().unwrap().iter_mut().enumerate() {
        frame["poses"]=json!([
            pose(&["Left","Driver","Hand","Finger"],4.*i as f64),
            pose(&["Right","Hand","Finger"],-2.*i as f64)
        ]);
    }
    complete(&lua,"test",data);
    lua.load(r#"
        local function branch(name)
            local side=Instance.new("Part",rig)
            side.Name=name
            local mount=Instance.new("Attachment",side)
            local driver=Instance.new("Bone",mount)
            driver.Name="Driver"
            local hand=Instance.new("Part",rig)
            hand.Name="Hand"
            local wrist=Instance.new("AnimationConstraint",rig)
            wrist.IsKinematic=true
            wrist.Attachment0=Instance.new("Attachment",driver)
            wrist.Attachment1=Instance.new("Attachment",hand)
            local finger=Instance.new("Part",rig)
            finger.Name="Finger"
            local motor=Instance.new("Motor6D")
            motor.Part0,motor.Part1=hand,finger
            return motor,finger,side
        end
        l,a,left=branch("Left")
        r,b,right=branch("Right")
        track:Play(0)
    "#).exec().unwrap();
    step(&lua,&ctx,0.5);
    lua.load(r#"
        animator:ApplyJointVelocities({r,l})
        assert(a.AssemblyLinearVelocity.X==2 and b.AssemblyLinearVelocity.X==-1,
            tostring(a.AssemblyLinearVelocity)..":"..tostring(b.AssemblyLinearVelocity))
        left.Name,right.Name="Right","Left"
        animator:ApplyJointVelocities({l,r})
        assert(a.AssemblyLinearVelocity.X==-1 and b.AssemblyLinearVelocity.X==2)
    "#).exec().unwrap();
}

#[test]
fn repeated_limb_names_do_not_couple_unrelated_velocity_clocks() {
    let (lua,ctx)=setup();
    lua.load(r#"
        other=load("other")
        local function branch(name)
            local side=Instance.new("Part",rig)
            side.Name=name
            local limb=Instance.new("Part",rig)
            limb.Name="Arm"
            local elbow=Instance.new("Motor6D",rig)
            elbow.Part0,elbow.Part1=side,limb
            local hand=Instance.new("Part",rig)
            hand.Name="Hand"
            local wrist=Instance.new("Motor6D")
            wrist.Part0,wrist.Part1=limb,hand
            return wrist,hand
        end
        l,a=branch("Left")
        r,b=branch("Right")
    "#).exec().unwrap();
    for (name,side) in [("test","Left"),("other","Right")] {
        let mut data=clip(2.);
        for (i,frame) in data["keyframes"].as_array_mut().unwrap().iter_mut().enumerate() {
            frame["poses"]=json!([pose(&[side,"Arm","Hand"],4.*i as f64)]);
        }
        complete(&lua,name,data);
    }
    lua.load("track:Play(0);other:Play(0)").exec().unwrap();
    step(&lua,&ctx,1.);
    lua.load(r#"
        other:AdjustWeight(0,1e-14)
        for _,list in {{l,r},{r,l},{l}} do
            animator:ApplyJointVelocities(list)
            assert(math.abs(a.AssemblyLinearVelocity.X-2)<.001,tostring(a.AssemblyLinearVelocity))
            assert(math.abs(b.AssemblyLinearVelocity.X/2e14+1)<.001,tostring(b.AssemblyLinearVelocity))
        end
    "#).exec().unwrap();
}

#[test]
fn separated_motors_match_specific_ancestor_paths() {
    let (lua,ctx)=setup();
    let mut data=clip(2.);
    for (i,frame) in data["keyframes"].as_array_mut().unwrap().iter_mut().enumerate() {
        frame["poses"]=json!([pose(&["Left","Arm","Hand"],4.*i as f64),
                              pose(&["Right","Arm","Hand"],-2.*i as f64)]);
    }
    complete(&lua,"test",data);
    lua.load(r#"
        local function branch(name)
            local side=Instance.new("Part",rig)
            side.Name=name
            local limb=Instance.new("Part",rig)
            limb.Name="Arm"
            local elbow=Instance.new("Motor6D",rig)
            elbow.Part0,elbow.Part1=side,limb
            local hand=Instance.new("Part",rig)
            hand.Name="Hand"
            local wrist=Instance.new("Motor6D")
            wrist.Part0,wrist.Part1=limb,hand
            return wrist,hand
        end
        l,a=branch("Left")
        r,b=branch("Right")
        -- A detached pair has the same endpoint names but no matching
        -- ancestors. It must not steal motion from a more specific path.
        local limb=Instance.new("Part",rig)
        limb.Name="Arm"
        orphan=Instance.new("Part",rig)
        orphan.Name="Hand"
        detached=Instance.new("Motor6D")
        detached.Part0,detached.Part1=limb,orphan
        track:Play(0)
    "#).exec().unwrap();
    step(&lua,&ctx,0.5);
    lua.load(r#"
        for _,list in {{detached,r,l},{l,r,detached}} do
            orphan.AssemblyLinearVelocity=Vector3.new(7,0,0)
            animator:ApplyJointVelocities(list)
            assert(orphan.AssemblyLinearVelocity.X==7,tostring(orphan.AssemblyLinearVelocity))
        end
        assert(math.abs(a.AssemblyLinearVelocity.X-2)<.01,tostring(a.AssemblyLinearVelocity))
        assert(math.abs(b.AssemblyLinearVelocity.X+1)<.01)
        animator:ApplyJointVelocities({l})
        assert(math.abs(a.AssemblyLinearVelocity.X-2)<.01)
        -- With no known ancestor on either channel the short path is
        -- still usable, and both contributions have equal specificity.
        animator:ApplyJointVelocities({detached})
        assert(math.abs(orphan.AssemblyLinearVelocity.X-.5)<.01)
        detached.Parent=rig
        track:SetTargetInstance("Hand",orphan)
        detached.Parent=nil
        detached.Part0.AssemblyLinearVelocity=Vector3.zero
        orphan.AssemblyLinearVelocity=Vector3.zero
        animator:ApplyJointVelocities({l,detached,r})
        assert(math.abs(orphan.AssemblyLinearVelocity.X-.5)<.01,tostring(orphan.AssemblyLinearVelocity))
    "#).exec().unwrap();
}

#[test]
fn failed_blend_input_releases_player_pose_and_does_not_poison_new_content() {
    let (lua, ctx) = setup();
    start_blend_for(&lua, true);
    step(&lua, &ctx, 0.);
    complete(&lua, "Idle", clip(0.));
    complete(&lua, "Walk", clip(4.));
    complete(&lua, "test", clip(8.));
    step(&lua, &ctx, 1.);
    lua.load(r#"
        assert(movement.IsPlaying and joint.Transform.X==1)
        other=Instance.new("AnimationPlayer",workspace)
        other.AnimationContent=Content.fromUri("test")
        other:Play()
    "#).exec().unwrap();
    super::super::complete_loaded_animation_requests(&lua, &json!([
        {"reference":"Run","error":"animation_download_failed"}
    ])).unwrap();
    lua.load(r#"
        assert(not movement.IsPlaying and other.IsPlaying)
        movement:Play()
        assert(not movement.IsPlaying)
        local copy=Instance.new("AnimationPlayer",workspace)
        copy.AnimationContent=movement.AnimationContent
        copy:Play()
        assert(not copy.IsPlaying)
    "#).exec().unwrap();
    step(&lua, &ctx, 0.25);
    lua.load(r#"
        assert(joint.Transform.X==0 and bone.Transform.X==0)
        assert(other.TimePosition==.25)
        movement.AnimationContent=Content.fromUri("test")
        movement:Play()
    "#).exec().unwrap();
    step(&lua, &ctx, 0.5);
    lua.load("assert(movement.IsPlaying and joint.Transform.X==2)").exec().unwrap();
}

#[test]
fn blend_input_failure_stops_only_dependent_tracks_and_blocks_replay() {
    let (lua, _ctx)=setup();
    start_blend(&lua);
    lua.load("track:Play(0); assert(movement.IsPlaying)").exec().unwrap();
    super::super::complete_loaded_animation_requests(&lua,&json!([
        {"reference":"Run","error":"animation_download_failed"},
        {"reference":"Idle","clip":clip(0.)},
        {"reference":"test","clip":clip(2.)}
    ])).unwrap();
    lua.load(r#"
        assert(not movement.IsPlaying and track.IsPlaying)
        movement:Play(0)
        assert(not movement.IsPlaying)
    "#).exec().unwrap();
}

fn check_blend_samples(lua: &Lua, ctx: &WorldRef) {
    for (name,x) in [("Idle",0.),("Walk",4.),("Run",12.)] {
        let mut data = clip(x);
        if name == "Run" {
            for key in data["keyframes"].as_array_mut().unwrap() {
                key["poses"].as_array_mut().unwrap().push(pose(&["Root","Arm","Toe"],0.));
            }
        }
        complete(lua,name,data);
    }
    lua.load(r#"
        local toe=Instance.new("Bone",arm)
        toe.Name="Toe"
        assert(table.concat(movement:GetTargetNames(),",")=="Arm,Bone,Toe")
        assert(movement:GetTargetInstance("Toe")==toe)
        movement:SetTargetInstance("Toe",bone)
        assert(movement:GetTargetInstance("Toe")==bone)
        movement:SetTargetInstance("Toe",nil)
        assert(movement:GetTargetInstance("Toe")==toe)
    "#).exec().unwrap();
    lua.load("movement:SetParameter('Tempo',2)").exec().unwrap();
    step(lua,ctx,0.25);
    lua.load("assert(movement.TimePosition==.5 and movement.Speed==1); movement:SetParameter('Tempo',nil)").exec().unwrap();
    step(lua,ctx,0.5);
    lua.load("assert(math.abs(joint.Transform.X-1)<.001);movement:AdjustSpeed(0)").exec().unwrap();
    for (position,x) in [(0.75,4.),(-1.,-4.),(-0.15,-0.6),(2.,14.),(0.5,2.)] {
        lua.load(format!("movement:SetParameter('Travel',{position})")).exec().unwrap();
        step(lua,ctx,0.01);
        lua.load(format!("assert(math.abs(joint.Transform.X-({x}))<.001,tostring(joint.Transform.X));assert(math.abs(bone.Transform.X-({}))<.001)",x/2.)).exec().unwrap();
    }
}

#[test]
fn extrapolated_cadence_uses_both_periods_and_only_dominant_markers() {
    let (lua,ctx)=setup();
    start_blend(&lua);
    for (name,x,length) in [("Idle",0.,2.),("Walk",4.,2.),("Run",12.,4.)] {
        let mut data=clip(x);
        data["length"]=json!(length);
        data["keyframes"][1]["time"]=json!(length);
        data["keyframes"].as_array_mut().unwrap().insert(1,json!({
            "time":length/2.,"name":name,"poses":[],
            "markers":[{"name":"Step","value":name}]
        }));
        complete(&lua,name,data);
    }
    lua.load(r#"
        movement:SetParameter("Travel",1.25)
        marks={}
        movement:GetMarkerReachedSignal("Step"):Connect(function(v) table.insert(marks,v) end)
    "#).exec().unwrap();
    // -.5 * 2 + 1.5 * 4 = five seconds per cycle.
    step(&lua,&ctx,2.5);
    let sched=lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
    scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
    lua.load(r#"
        assert(math.abs(joint.Transform.X-8)<.001,tostring(joint.Transform.X))
        assert(table.concat(marks,",")=="Run",table.concat(marks,","))
    "#).exec().unwrap();
}

#[test]
fn unsupported_loaded_clips_fail_one_track_without_aborting_other_completions() {
    let (lua,ctx)=setup();
    lua.load("track:Play(0); good=load('good')").exec().unwrap();
    super::super::complete_loaded_animation_requests(&lua,&json!([
        {"reference":"test","clip":{"kind":"CurveAnimation"}},
        {"reference":"good","clip":clip(4.)}
    ])).unwrap();
    lua.load("assert(not track.IsPlaying); assert(good.Length==2); track:Play(); assert(not track.IsPlaying)").exec().unwrap();
    assert_eq!(ctx.borrow().effects["animation_load_errors"][0]["error"],"animation_clip_rejected");
}

#[test]
fn manual_clip_completion_wins_over_a_delayed_loader_result() {
    let (lua,_)=setup();
    complete(&lua,"test",clip(4.));
    super::super::complete_loaded_animation_requests(&lua,&json!([{"reference":"test","error":"animation_download_failed"}])).unwrap();
    lua.load("assert(track.Length==2);track:Play(0)").exec().unwrap();
}
fn step(lua: &Lua, ctx: &WorldRef, delta: f64) {
    super::super::step(lua, ctx, delta).unwrap();
    assert!(
        ctx.borrow().effects.get("animation_pose_errors").is_none(),
        "{:?}",
        ctx.borrow().effects
    );
}
#[test]
fn track_targets_bind_independently_and_stop_writing_outside_the_rig() {
    let (lua, ctx) = setup();
    lua.load(
        r#"
        assert(#track:GetTargetNames()==0 and not track:GetTargetInstance("Arm"))
        assert(not pcall(track.SetTargetInstance,track,"Arm",joint))
    "#,
    )
    .exec()
    .unwrap();
    complete(&lua, "test", clip(4.));
    lua.load(
        r#"
        local names=track:GetTargetNames()
        assert(#names==2 and names[1]=="Arm" and names[2]=="Bone")
        names[1]="new"
        assert(track:GetTargetNames()[1]=="Arm")
        assert(track:GetTargetInstance("Arm")==joint)
        assert(track:GetTargetInstance("Bone")==bone)
        assert(track:GetTargetInstance("unknown")==nil)
        assert(not pcall(track.SetTargetInstance,track,"unknown",joint))
        assert(not pcall(track.SetTargetInstance,track,"Arm",controller))
        otherTrack=load("test")
        alt=Instance.new("Bone",arm);alt.Name="Other"
        track:SetTargetInstance("Bone",alt)
        assert(track:GetTargetInstance("Bone")==alt)
        assert(otherTrack:GetTargetInstance("Bone")==bone)
        track:Play(0,1,0)
        track.TimePosition=1
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.);
    lua.load(
        r#"
        assert(joint.Transform.X==2)
        assert(alt.Transform.X==1 and bone.Transform.X==0)
        outside=Instance.new("Part",workspace)
        alt.Parent=outside
        assert(not track:GetTargetInstance("Bone"))
        assert(not pcall(track.SetTargetInstance,track,"Bone",alt))
        alt.Transform=CFrame.new(12,0,0)
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.);
    lua.load(
        r#"
        assert(alt.Transform.X==12 and bone.Transform.X==0)
        track:SetTargetInstance("Bone",nil)
        assert(track:GetTargetInstance("Bone")==bone)
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.);
    lua.load("assert(bone.Transform.X==1 and alt.Transform.X==12)")
        .exec()
        .unwrap();
}

#[test]
fn explicit_part_targets_follow_the_live_incoming_joint() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load(
        r#"
        leg=Instance.new("Part",rig);leg.Name="Leg"
        ankle=Instance.new("Motor6D",root);ankle.Part0=root;ankle.Part1=leg
        track:SetTargetInstance("Arm",leg)
        assert(track:GetTargetInstance("Arm")==leg)
        track:Play(0,1,0);track.TimePosition=1
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.);
    lua.load(
        r#"
        assert(ankle.Transform.X==2 and joint.Transform.X==0)
        ankle.Part1=nil
        assert(not track:GetTargetInstance("Arm"))
        joint.Part1=leg
        assert(track:GetTargetInstance("Arm")==leg)
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.);
    lua.load(
        r#"
        assert(ankle.Transform.X==0 and joint.Transform.X==2)
        ankle.Part1=leg
        assert(not track:GetTargetInstance("Arm"))
        assert(not pcall(track.SetTargetInstance,track,"Arm",leg))
        track:SetTargetInstance("Arm",ankle)
        assert(track:GetTargetInstance("Arm")==ankle)
        ankle:Destroy()
        assert(not track:GetTargetInstance("Arm"))
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.);
}

#[test]
fn one_track_fast_path_matches_general_mix_bit_for_bit() {
    for angle in [0., -0.31, 1.57, std::f64::consts::PI, 4.5] {
        let (s, c) = angle.sin_cos();
        let frame = CFrameValue::new(
            [-0., 1.25, -2.71],
            [1., 0., 0., 0., c, -s, 0., s, c],
        );
        for weight in [1., 1.5, 5.] {
            let sample = || Contribution { priority: 2, frame: frame.clone(), weight };
            let quick = blend(&mut [sample()]).unwrap();
            let reference = blend(&mut [
                sample(),
                Contribution { priority: 1, frame: identity(), weight: 1. },
            ]).unwrap();
            assert_eq!(quick.position.map(f64::to_bits), reference.position.map(f64::to_bits));
            assert_eq!(quick.rotation.map(f64::to_bits), reference.rotation.map(f64::to_bits));
        }
    }
}

#[test]
fn translation_blends_match_the_quaternion_path_through_fades() {
    let a = CFrameValue::new([-0., -3.25, 10.], cframe::IDENTITY_ROT);
    let b = CFrameValue::new([8., 0., -0.5], cframe::IDENTITY_ROT);
    let rest = identity();
    for (x, y) in [(0., 0.), (0., 0.25), (0.125, 0.5), (0.25, 0.75), (1., 1.), (2., 3.)] {
        let mut inputs = [
            Contribution { priority: 2, frame: a.clone(), weight: x },
            Contribution { priority: 2, frame: b.clone(), weight: y },
        ];
        let actual = blend(&mut inputs).unwrap();
        let sum: f64 = x + y;
        let mut weighted = Vec::new();
        if sum > 0. {
            weighted.push((&a, x / sum * sum.min(1.)));
            weighted.push((&b, y / sum * sum.min(1.)));
        }
        if sum < 1. {
            weighted.push((&rest, 1. - sum));
        }
        let reference = blend_rotations(&weighted).unwrap();
        assert_eq!(actual.position.map(f64::to_bits), reference.position.map(f64::to_bits));
        assert_eq!(actual.rotation.map(f64::to_bits), reference.rotation.map(f64::to_bits));
    }
}

#[test]
fn grouped_faces_match_ordered_reference_for_overlaps_and_unordered_keys() {
    let mut groups: FrameMap<Rc<str>, FaceGroup> = FrameMap::default();
    let mut count = 0;
    let mut reference: BTreeMap<FaceKey, Vec<NumberContribution>> = BTreeMap::new();
    for i in 0..620 {
        let face: Rc<str> = format!("face-{}", (17 * i) % 6).into();
        let key: Rc<str> = format!("key-{}", (7 * i + i / 83) % 42).into();
        let sample = NumberContribution {
            priority: i % 5 - 1, value: (i % 23) as f64 / 23., weight: (i % 13) as f64 / 11.,
        };
        groups.entry(face.clone()).or_default().add(&key, sample, &mut count).unwrap();
        reference.entry((face, key)).or_default().push(sample);
    }
    assert_eq!(count, reference.len());
    let values = finish_faces(groups, count);
    assert_eq!(values.len(), reference.len());
    for ((key, actual), (expected, mut inputs)) in values.into_iter().zip(reference) {
        assert_eq!(key, expected);
        assert_eq!(actual.to_bits(), blend_numbers(&mut inputs).to_bits());
    }
    let mut group = FaceGroup::default();
    let one = NumberContribution { priority: 1, value: 0.5, weight: 1. };
    count = 4095;
    group.add(&"b".into(), one, &mut count).unwrap();
    group.add(&"b".into(), one, &mut count).unwrap();
    assert!(group.add(&"a".into(), one, &mut count).is_err());
    assert!(group.add(&"a".into(), one, &mut count).is_err());
    assert_eq!(count, 4096);
}

#[test]
fn inline_face_mix_promotes_without_losing_track_order_or_weights() {
    let channel = |priority, value, weight| NumberContribution { priority, value, weight };
    for value in [-1., -0., 0.2, 1., 2.] {
        let input = channel(1, value, 1.);
        assert_eq!(FaceMix::Single(input).value().to_bits(), blend_numbers(&mut [input]).to_bits());
    }
    let mut tracks = vec![channel(0, 0.2, 0.7)];
    let mut mix = FaceMix::Single(tracks[0]);
    assert_eq!(mix.value(), blend_numbers(&mut tracks.clone()));
    for next in [channel(2, 0.63, 0.4), channel(2, 0.1, 0.35), channel(2, 1., 0.9)] {
        tracks.push(next);
        mix.push(next);
        assert_eq!(mix.value().to_bits(), blend_numbers(&mut tracks.clone()).to_bits());
    }
}

#[test]
fn face_diff_orders_releases_after_writes_and_skips_only_untouched_values() {
    let (lua, ctx) = setup();
    lua.load(r#"
        face=Instance.new("FaceControls",arm)
        face.JawDrop=.25; face.JawLeft=.5; face.JawRight=.75; face.TongueOut=1
    "#).exec().unwrap();
    let id = Rc::<str>::from(world::instance_id(&lua.globals().get("face").unwrap()).unwrap());
    let item = |key: &str, v| ((id.clone(), Rc::<str>::from(key)), v);
    let old = vec![item("JawDrop", 0.25), item("JawLeft", 0.5), item("JawRight", 1.),
        item("TongueOut", 1.)];
    let next = vec![item("JawLeft", 0.5), item("MouthLeft", 0.125)];
    let mut touched = FrameMap::default();
    let keys = |writes: Vec<FaceWrite>| writes.into_iter()
        .map(|(_, key, value)| (key.to_string(), value)).collect::<Vec<_>>();
    let initial = keys(face_changes(&ctx, &old, &next, true, &touched));
    assert_eq!(initial, vec![("MouthLeft".into(), 0.125), ("JawDrop".into(), 0.), ("TongueOut".into(), 0.)]);
    let mut all = initial;
    all.insert(0, ("JawLeft".into(), 0.5));
    assert_eq!(keys(face_changes(&ctx, &old, &next, false, &touched)), all);
    touched.insert(id.as_ref().into(), ());
    assert_eq!(keys(face_changes(&ctx, &old, &next, true, &touched)), all);
}

#[test]
fn facial_channels_resolve_each_authored_head_branch() {
    let (lua,ctx) = setup();
    let mut data = clip(2.);
    for frame in data["keyframes"].as_array_mut().unwrap() {
        frame["number_poses"] = json!([
            {"path":["Left","Head","FaceControls","JawDrop"],"value":0.75,"weight":1.},
            {"path":["Right","Head","FaceControls","JawDrop"],"value":0.25,"weight":1.},
            {"path":["Left","Head","FaceControls","JawLeft"],"value":0.5,"weight":1.},
            {"path":["Center","Head","FaceControls","JawRight"],"value":0.5,"weight":1.}
        ]);
    }
    complete(&lua,"test",data);
    lua.load(r#"
        local function branch(name)
            local side=Instance.new("Part",rig)
            side.Name=name
            local head=Instance.new("MeshPart",rig)
            head.Name="Head"
            local neck=Instance.new("Motor6D",rig)
            neck.Part0,neck.Part1=side,head
            return side,Instance.new("FaceControls",head)
        end
        left,a=branch("Left")
        right,b=branch("Right")
        track:Play(0,1,0)
    "#).exec().unwrap();
    step(&lua,&ctx,0.);
    lua.load(r#"
        assert(a.JawDrop==.75 and b.JawDrop==.25,tostring(a.JawDrop)..":"..b.JawDrop)
        assert(a.JawLeft==.5 and b.JawLeft==0)
        assert(a.JawRight==0 and b.JawRight==0)
        assert(track:GetTargetInstance("FaceControls")==nil)
        left.Name,right.Name="Right","Left"
    "#).exec().unwrap();
    step(&lua,&ctx,0.);
    lua.load(r#"
        assert(a.JawDrop==.25 and b.JawDrop==.75)
        assert(a.JawLeft==0 and b.JawLeft==.5)
        track:SetTargetInstance("FaceControls",a)
    "#).exec().unwrap();
    step(&lua,&ctx,0.);
    lua.load("assert(a.JawDrop==.5 and b.JawDrop==0 and b.JawLeft==0 and a.JawRight==.5)").exec().unwrap();
    let mut single = clip(2.);
    for frame in single["keyframes"].as_array_mut().unwrap() {
        frame["number_poses"] = json!([
            {"path":["Left","Head","FaceControls","JawDrop"],"value":0.625,"weight":1.}
        ]);
    }
    lua.load("track:Stop(0); single=load('oneHead')").exec().unwrap();
    complete(&lua,"oneHead",single);
    lua.load(r#"
        assert(single:GetTargetInstance("FaceControls")==b)
        single:Play(0,1,0)
    "#).exec().unwrap();
    step(&lua,&ctx,0.);
    lua.load("assert(a.JawDrop==0 and b.JawDrop==.625)").exec().unwrap();
}

#[test]
fn multiple_face_channels_notify_once_and_preserve_priority_with_repeated_paths() {
    let (lua, ctx) = setup();
    let mut value = clip(2.);
    for i in 0..2 {
        value["keyframes"][i]["number_poses"] = json!([
            {"path":["Root","Head","FaceControls","JawDrop"],"value":0.75,"weight":1.},
            {"path":["Head","FaceControls","JawDrop"],"value":0.25,"weight":1.},
            {"path":["Head","FaceControls","JawLeft"],"value":0.125,"weight":1.}
        ]);
    }
    complete(&lua, "test", value);
    lua.load(r#"
        local head = Instance.new("MeshPart",rig)
        head.Name = "Head"
        face = Instance.new("FaceControls",head)
        other = Instance.new("FaceControls",head)
        changes, drops = {}, 0
        face.Changed:Connect(function(k) table.insert(changes,k) end)
        face:GetPropertyChangedSignal("JawDrop"):Connect(function() drops += 1 end)
        track:Play(0, 1, 0)
    "#).exec().unwrap();
    let sched = lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
    let run = || {
        step(&lua, &ctx, 0.);
        let report = scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_secs(1));
        assert!(report.errors.is_empty(), "{report:?}");
    };
    run();
    run();
    lua.load(r#"
        assert(face.JawDrop==.5 and face.JawLeft==.125 and other.JawDrop==.5 and other.JawLeft==.125)
        assert(table.concat(changes,",")=="JawDrop,JawLeft" and drops==1)
        track:Stop(0)
    "#).exec().unwrap();
    run();
    lua.load(r#"
        assert(face.JawDrop==0 and face.JawLeft==0 and other.JawDrop==0)
        assert(table.concat(changes,",")=="JawDrop,JawLeft,JawDrop,JawLeft" and drops==2)
    "#).exec().unwrap();
}

#[test]
fn steady_face_channels_respect_external_edits_and_release_only_their_values() {
    let (lua, ctx) = setup();
    let mut value = clip(2.);
    for i in 0..2 {
        value["keyframes"][i]["number_poses"] =
            json!([{"path":["Head","FaceControls","JawDrop"],"value":0.5,"weight":1.},
                   {"path":["Head","FaceControls","JawLeft"],"value":0.,"weight":1.}]);
    }
    complete(&lua, "test", value);
    lua.load(r#"
        head = Instance.new("MeshPart", rig)
        head.Name = "Head"
        face = Instance.new("FaceControls", head)
        track:Play(0, 1, 0)
    "#).exec().unwrap();
    for _ in 0..3 {
        step(&lua, &ctx, 0.);
    }
    lua.load("assert(face.JawDrop == .5 and face.JawLeft == 0); face.JawLeft = 1").exec().unwrap();
    step(&lua, &ctx, 0.);
    lua.load("assert(face.JawLeft == 0); face.JawLeft = .25; track:Stop(0)").exec().unwrap();
    step(&lua, &ctx, 0.);
    lua.load("assert(face.JawDrop == 0 and face.JawLeft == .25)").exec().unwrap();
}

#[test]
fn unbound_facial_keys_do_not_block_other_channels_or_animate_instance_fields() {
    let (lua, ctx) = setup();
    let mut value = clip(4.);
    for frame in value["keyframes"].as_array_mut().unwrap() {
        frame["number_poses"] = json!([
            {"path":["Head","FaceControls","JawDrop"],"value":0.75},
            {"path":["Head","FaceControls","UnknownMuscle"],"value":0.5},
            {"path":["Head","FaceControls","Name"],"value":0.25}
        ]);
    }
    complete(&lua, "test", value);
    lua.load(r#"
        head=Instance.new("MeshPart",rig);head.Name="Head"
        face=Instance.new("FaceControls",head);face.Name="Expression"
        track:Play(0,1,0);track.TimePosition=1
    "#).exec().unwrap();
    step(&lua, &ctx, 0.);
    lua.load(r#"
        assert(face.Name=="Expression" and face.JawDrop==.75 and joint.Transform.X==2)
        assert(not pcall(function() return face.UnknownMuscle end))
        track:Stop(0)
    "#).exec().unwrap();
    step(&lua, &ctx, 0.);
    lua.load("assert(face.JawDrop==0 and joint.Transform.X==0)").exec().unwrap();
}

#[test]
fn inherited_facial_channels_play_on_custom_face_controls() {
    let (lua, ctx) = setup();
    let mut value = clip(4.);
    for frame in value["keyframes"].as_array_mut().unwrap() {
        frame["number_poses"] = json!([
            {"path":["Head","FaceControls","JawLeft"],"value":0.5},
            {"path":["Head","FaceControls","JawDrop"],"value":0.75}
        ]);
    }
    complete(&lua, "test", value);
    world::apply_delta_with_lua(&lua, &ctx, &json!({
        "version":1,"delta":true,"sequence":2,"actions":[
            {"sequence":1,"kind":"create","node":{"id":"head","name":"Head","class_name":"MeshPart","parent":"workspace"}},
            {"sequence":2,"kind":"create","node":{"id":"custom","name":"Expression","class_name":"CustomFaceControls",
                "parent":"head","properties":{}}}
        ]
    }), None).unwrap();
    lua.load(r#"
        head=workspace.Head;head.Parent=rig
        face=head.Expression
        assert(face.JawLeft==0 and face.JawDrop==0)
        assert(not pcall(function() return face.UnknownMuscle end))
        changes=0
        face:GetPropertyChangedSignal("JawLeft"):Connect(function() changes+=1 end)
        assert(track:GetTargetInstance("FaceControls")==face)
        track:Play(0,1,0)
    "#).exec().unwrap();
    step(&lua, &ctx, 0.);
    lua.load(r#"
        assert(face.JawLeft==.5 and face.JawDrop==.75)
        face.JawDrop=.25
        track:Stop(0)
    "#).exec().unwrap();
    step(&lua, &ctx, 0.);
    let sched = lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
    let report = scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_secs(1));
    assert!(report.errors.is_empty(), "{report:?}");
    lua.load("assert(face.JawLeft==0 and face.JawDrop==.25 and changes==2)").exec().unwrap();
}

#[test]
fn face_target_changes_redirect_only_numeric_channels() {
    let (lua, ctx) = setup();
    let mut value = clip(4.);
    for i in 0..2 {
        value["keyframes"][i]["number_poses"] =
            json!([{"path":["Head","FaceControls","JawDrop"],"value":i as f64,"weight":1.}]);
    }
    complete(&lua, "test", value);
    lua.load(
        r#"
        head=Instance.new("MeshPart",rig);head.Name="Head"
        face=Instance.new("FaceControls",head)
        second=Instance.new("MeshPart",rig);second.Name="Second"
        alt=Instance.new("FaceControls",second)
        assert(#track:GetTargetNames()==3 and track:GetTargetInstance("FaceControls")==face)
        assert(not pcall(track.SetTargetInstance,track,"Arm",alt))
        assert(not pcall(track.SetTargetInstance,track,"FaceControls",bone))
        track:SetTargetInstance("FaceControls",alt)
        track:Play(0,1,0);track.TimePosition=1
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.);
    lua.load(
        r#"
        assert(alt.JawDrop==.5 and face.JawDrop==0 and joint.Transform.X==2)
        track:SetTargetInstance("FaceControls",nil)
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.);
    lua.load("assert(alt.JawDrop==0 and face.JawDrop==.5)")
        .exec()
        .unwrap();
}

#[test]
fn ik_queries_resolve_segments_and_drive_two_bone_reach_in_simulation() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(
        r#"
        assert(ik:GetChainCount()==2)
        assert(math.abs(ik:GetChainLength()-7)<1e-5)
        assert(ik:GetNodeWorldCFrame(0)==CFrame.identity)
        assert(ik:GetNodeWorldCFrame(4)==CFrame.identity)
        assert(ik:GetNodeLocalCFrame(-1)==CFrame.identity)
        assert(not pcall(ik.GetNodeLocalCFrame,ik,"oops"))
        assert(ik:GetNodeWorldCFrame(3).Position==Vector3.new(7,0,0))
        ik.Enabled=true
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 1. / 60.);
    lua.load(
        r#"
        local goal=Vector3.new(4,3,0)
        assert(ik:GetRawFinalTarget().Position==goal)
        assert(ik:GetSmoothedFinalTarget().Position==goal)
        assert((ik:GetNodeWorldCFrame(3).Position-goal).Magnitude<.001)
        local prev=ik:GetNodeWorldCFrame(1)
        for i=2,3 do
            local cf=ik:GetNodeWorldCFrame(i)
            assert(((prev*ik:GetNodeLocalCFrame(i)).Position-cf.Position).Magnitude<.001)
            prev=cf
        end
        assert(math.abs(hand.Position.X-7)<.001,"motors must wait for the simulation phase")
    "#,
    )
    .exec()
    .unwrap();
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load(
        r#"
        assert((hand.Position-goal.Position).Magnitude<.001,tostring(hand.Position))
        assert((arm.Position-Vector3.new(4,0,0)).Magnitude<.001,tostring(arm.Position))
        assert(joint.C0.X==4 and wrist.C0.X==3)
        goal.CFrame=CFrame.new(0,20,0)
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 1. / 60.);
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load(
        r#"
        assert((hand.Position-Vector3.new(0,7,0)).Magnitude<.001,tostring(hand.Position))
        ik.Enabled=false
        wrist.Transform=CFrame.new(1,0,0)
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 1. / 60.);
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load("assert(joint.Transform==CFrame.identity and wrist.Transform.X==1)")
        .exec()
        .unwrap();
}

const IK_RIG: &str = r#"
    hand=Instance.new("Part",rig);hand.Name="Hand"
    hand.CFrame=CFrame.new(7,0,0)
    wrist=Instance.new("Motor6D",arm);wrist.Name="Wrist"
    wrist.Part0=arm;wrist.Part1=hand;wrist.C0=CFrame.new(3,0,0)
    goal=Instance.new("Part",workspace);goal.Anchored=true;goal.CFrame=CFrame.new(4,3,0)
    pole=Instance.new("Attachment",root);pole.Position=Vector3.new(4,-1,0)
    ik=Instance.new("IKControl",controller)
    assert(ik:GetChainCount()==0 and ik:GetChainLength()==0)
    assert(ik:GetNodeLocalCFrame(1)==CFrame.identity)
    ik.Enabled=false;ik.SmoothTime=0
    ik.Type=Enum.IKControlType.Position
    ik.ChainRoot=root;ik.EndEffector=hand;ik.Target=goal;ik.Pole=pole
"#;

#[test]
fn sorted_ownership_follows_controls_and_discards_one_frame_releases() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load(IK_RIG).exec().unwrap();
    let check = |expected| {
        let store = ensure_store(&lua);
        let owned = &store.animation_poses.owned;
        assert_eq!(owned.len(), expected);
        assert!(owned.windows(2).all(|w| w[0].0 < w[1].0));
        if expected == 0 {
            assert_eq!(owned.capacity(), 0);
        }
    };
    lua.load("track:Play(0,1,0); track.TimePosition=1").exec().unwrap();
    step(&lua, &ctx, 0.);
    check(2);
    lua.load("ik.Enabled=true").exec().unwrap();
    step(&lua, &ctx, 0.01);
    check(3);
    lua.load("ik.Enabled=false").exec().unwrap();
    step(&lua, &ctx, 0.01);
    check(2);
    lua.load(r#"
        assert(joint.Transform.X==2 and bone.Transform.X==1 and wrist.Transform==CFrame.identity)
        wrist.Transform=CFrame.new(9,0,0)
        track:Stop(0)
    "#).exec().unwrap();
    step(&lua, &ctx, 0.);
    check(0);
    lua.load("assert(joint.Transform.X==0 and bone.Transform.X==0 and wrist.Transform.X==9)")
        .exec().unwrap();
}

#[test]
fn ik_two_hinges_choose_the_reachable_branch_and_nearest_stop() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        torso=Instance.new("Part",rig)
        torso.Anchored=true
        torso.CFrame=CFrame.new(8,2,-1)*CFrame.Angles(.3,.4,.5)
        shoulder=Instance.new("Motor6D",torso)
        shoulder.Part0=torso; shoulder.Part1=root
        shoulder.C0=CFrame.new(1,2,0)
        shoulder.C1=CFrame.new(-1,0,0)
        function hinge(motor)
            local axis=CFrame.Angles(0,-math.pi/2,0)
            local a=Instance.new("Attachment",motor.Part0)
            local b=Instance.new("Attachment",motor.Part1)
            a.CFrame=motor.C0*axis
            b.CFrame=motor.C1*axis
            local h=Instance.new("HingeConstraint",motor.Part1)
            h.Attachment0=a; h.Attachment1=b
            h.LimitsEnabled=true; h.LowerAngle=-120; h.UpperAngle=120
            return h
        end
        s=hinge(shoulder); e=hinge(joint)
        ik.Enabled=true
        ik.Type=Enum.IKControlType.Transform
        ik.Pole=nil
        base=torso.CFrame*shoulder.C0
        function tilt(t)
            local axis=CFrame.Angles(0,-math.pi/2,0)
            tiltFrame=CFrame.Angles(math.rad(t),0,0)
            e.Attachment0.CFrame=joint.C0*tiltFrame*axis
            e.Attachment1.CFrame=joint.C1*tiltFrame*axis
        end
        tiltFrame=CFrame.identity
        function at(a,b)
            return base*CFrame.Angles(0,0,math.rad(a))*CFrame.new(5,0,0)
                *tiltFrame*CFrame.Angles(0,0,math.rad(b))*tiltFrame:Inverse()*CFrame.new(3,0,0)
        end
        goal.CFrame=at(50,-90)
        s.LowerAngle=20
    "#).exec().unwrap();
    for (edit,a,b) in [
        ("",50.,-90.),
        ("goal.CFrame=at(30,60); e.LowerAngle=0",30.,60.),
        ("s.UpperAngle=40; goal.CFrame=base*CFrame.Angles(0,0,math.rad(40))*CFrame.new(5,6,0)",40.,90.),
        ("e.UpperAngle=45",40.,45.),
        ("goal.CFrame=at(25,35)*CFrame.new(0,0,3)",25.,35.),
        ("tilt(90); goal.CFrame=at(31,29)",31.,29.),
        ("goal.CFrame=at(35,60)",35.,45.),
        ("goal.CFrame=at(35,44.8)*CFrame.new(2,0,0)",35.,44.8),
        ("e.UpperAngle=120; tilt(38); goal.CFrame=at(24,101)",24.,101.),
        ("e.LowerAngle=-120; tilt(-66); goal.CFrame=at(38,-75)",38.,-75.),
        ("s.UpperAngle=20; tilt(90); goal.CFrame=at(20,27)",20.,27.),
        ("s.UpperAngle=120; tilt(180); goal.CFrame=at(53,80); e.LowerAngle=0",53.,80.),
    ] {
        lua.load(edit).exec().unwrap();
        step(&lua, &ctx, 0.02);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(format!(r#"
            local expected=at({a},{b}).Position
            assert(hand.Position:FuzzyEq(expected,.001),tostring(hand.Position).." vs "..tostring(expected))
            assert(ik:GetNodeWorldCFrame(3).Position:FuzzyEq(expected,.001))
            assert(hand.CFrame.UpVector:FuzzyEq(goal.CFrame.UpVector,.001))
            for _,m in {{shoulder,joint,wrist}} do assert(m.Transform.Position.Magnitude<.001) end
        "#)).exec().unwrap();
    }
}

#[test]
fn ik_ball_shoulder_rolls_inside_cone_and_twist_to_reach_with_hinged_elbow() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        local torso=Instance.new("Part",rig)
        torso.Anchored=true
        torso.CFrame=CFrame.new(3,1,2)*CFrame.Angles(.2,.4,.6)
        shoulder=Instance.new("Motor6D",torso)
        shoulder.Part0=torso; shoulder.Part1=root
        shoulder.C0=CFrame.new(0,1,0)
        shoulder.C1=CFrame.new(-1,0,0)
        local function connect(h,m,axis)
            local a=Instance.new("Attachment",m.Part0)
            local b=Instance.new("Attachment",m.Part1)
            a.CFrame=m.C0*axis; b.CFrame=m.C1*axis
            h.Attachment0=a; h.Attachment1=b
        end
        ball=Instance.new("BallSocketConstraint",root)
        connect(ball,shoulder,CFrame.identity)
        local elbow=Instance.new("HingeConstraint",arm)
        connect(elbow,joint,CFrame.Angles(0,-math.pi/2,0))
        elbow.LimitsEnabled=true; elbow.LowerAngle=0; elbow.UpperAngle=120
        base=torso.CFrame*shoulder.C0
        ik.Enabled=true
        ik.Type=Enum.IKControlType.Transform
        function aim(twist)
            goal.CFrame=base*CFrame.Angles(math.rad(twist),0,0)*CFrame.new(5,3,0)
            pole.Position=base:PointToWorldSpace(Vector3.new(-1,4,0))
        end
        aim(0)
    "#).exec().unwrap();
    for edit in [
        "",
        "ball.LimitsEnabled=true;ball.UpperAngle=20",
        "ball.TwistLimitsEnabled=true;ball.TwistLowerAngle=-5;ball.TwistUpperAngle=5",
        "aim(35); ball.TwistUpperAngle=35;ball.TwistLowerAngle=35",
        "ball.UpperAngle=0",
    ] {
        lua.load(edit).exec().unwrap();
        step(&lua, &ctx, 0.02);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(r#"
            assert(hand.Position:FuzzyEq(goal.Position,.001),"cone "..ball.UpperAngle..": "..tostring(hand.Position).." vs "..tostring(goal.Position))
            assert(ik:GetNodeWorldCFrame(3).Position:FuzzyEq(goal.Position,.001))
            assert(hand.CFrame.UpVector:FuzzyEq(goal.CFrame.UpVector,.001))
            assert(joint.Transform.RightVector:FuzzyEq(Vector3.yAxis,.001))
            for _,m in {shoulder,joint,wrist} do assert(m.Transform.Position.Magnitude<.001) end
            if ball.LimitsEnabled then
                assert(shoulder.Transform.RightVector.X>=math.cos(math.rad(ball.UpperAngle))-.001)
            end
        "#).exec().unwrap();
    }
}

#[test]
fn ik_offset_wrist_stays_pinned_during_rotation_and_weighted_aim() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        wrist.C1=CFrame.new(-.75,.25,0)*CFrame.Angles(.2,0,0)
        ik.Enabled=true
        ik.Type=Enum.IKControlType.Rotation
        ik.EndEffectorOffset=CFrame.new(.3,0,.1)*CFrame.Angles(0,.3,0)
        goal.CFrame=CFrame.new(5,3,-4)*CFrame.Angles(.6,.4,.3)
    "#).exec().unwrap();
    for edit in ["", "ik.Type=Enum.IKControlType.LookAt", "ik.Weight=.35",
                 "ik.SmoothTime=.2;goal.Position=Vector3.new(9,-3,-4)"] {
        lua.load(edit).exec().unwrap();
        step(&lua, &ctx, 0.02);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(r#"
            local grip=hand.CFrame*ik.EndEffectorOffset
            assert(wrist.Transform.Position.Magnitude<.001,tostring(wrist.Transform))
            assert((arm.CFrame*wrist.C0).Position:FuzzyEq((hand.CFrame*wrist.C1).Position,.001))
            if ik.Type==Enum.IKControlType.Rotation then
                assert(grip.LookVector:FuzzyEq(goal.CFrame.LookVector,.001))
                assert(hand.Position:FuzzyEq(ik:GetRawFinalTarget().Position,.001))
            else
                local ray=ik:GetSmoothedFinalTarget().Position-grip.Position
                assert(grip.LookVector:FuzzyEq(ray.Unit,.001))
            end
        "#).exec().unwrap();
    }
}

#[test]
fn ik_rotates_about_offset_motor_pins_with_and_without_an_elbow_limit() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        torso=Instance.new("Part",rig)
        torso.Anchored=true
        torso.CFrame=CFrame.new(-2,2,3)*CFrame.Angles(.3,.4,-.1)
        shoulder=Instance.new("Motor6D",torso)
        shoulder.Part0=torso; shoulder.Part1=root
        shoulder.C0=CFrame.new(1,0,1)
        shoulder.C1=CFrame.new(-1,0,0)*CFrame.Angles(0,.4,0)
        joint.C1=CFrame.new(-.5,0,0)
        wrist.C1=CFrame.new(-.75,.25,0)*CFrame.Angles(.2,0,0)
        base=torso.CFrame*shoulder.C0
        local a=Instance.new("Attachment",root)
        local b=Instance.new("Attachment",arm)
        local axis=CFrame.Angles(0,-math.pi/2,0)
        a.CFrame=joint.C0*axis; b.CFrame=joint.C1*axis
        elbow=Instance.new("HingeConstraint",arm)
        elbow.Attachment0=a; elbow.Attachment1=b
        elbow.Enabled=false
        elbow.LimitsEnabled=true; elbow.LowerAngle=-120; elbow.UpperAngle=0
        ik.Enabled=true; ik.Type=Enum.IKControlType.Transform
        function aim(x,y,z)
            goal.CFrame=base*CFrame.new(x,y,z)*CFrame.Angles(.4,.1,-.3)*wrist.C1:Inverse()
        end
    "#).exec().unwrap();
    for edit in ["aim(5,3.5,0)", "elbow.Enabled=true", "aim(0,3.5,5)",
                 "elbow.Enabled=false; aim(3.5,0,-5)"] {
        lua.load(edit).exec().unwrap();
        step(&lua, &ctx, 0.02);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(r#"
            for _,m in {shoulder,joint,wrist} do
                assert(m.Transform.Position.Magnitude<.001,m.Name..": "..tostring(m.Transform.Position))
                assert((m.Part0.CFrame*m.C0).Position:FuzzyEq((m.Part1.CFrame*m.C1).Position,.001))
            end
            assert(hand.Position:FuzzyEq(goal.Position,.001),tostring(hand.Position))
            assert(hand.CFrame.UpVector:FuzzyEq(goal.CFrame.UpVector,.001))
            assert(root.Position:FuzzyEq(ik:GetNodeWorldCFrame(1).Position,.001))
            if elbow.Enabled then assert(joint.Transform.RightVector:FuzzyEq(-Vector3.yAxis,.001)) end
        "#).exec().unwrap();
    }
}

#[test]
fn ik_free_shoulder_recovers_reach_with_a_one_sided_elbow() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        local torso=Instance.new("Part",rig)
        torso.Anchored=true
        shoulder=Instance.new("Motor6D",torso)
        shoulder.Part0=torso; shoulder.Part1=root
        local a=Instance.new("Attachment",root)
        local b=Instance.new("Attachment",arm)
        local axis=CFrame.Angles(0,-math.pi/2,0)
        a.CFrame=joint.C0*axis
        b.CFrame=joint.C1*axis
        elbow=Instance.new("HingeConstraint",arm)
        elbow.Attachment0=a; elbow.Attachment1=b
        elbow.LimitsEnabled=true; elbow.LowerAngle=-120; elbow.UpperAngle=0
        ik.Enabled=true
        ik.Type=Enum.IKControlType.Transform
        goal.CFrame=CFrame.new(4,3,0)*CFrame.Angles(.2,.3,.4)
    "#).exec().unwrap();
    for (edit, bend, reach) in [
        ("", -90., 5.),
        ("goal.Position=Vector3.new(0,3,4)", -90., 5.),
        ("elbow.LowerAngle=-60", -60., 37_f64.sqrt()),
        ("elbow.UpperAngle=120; elbow.LowerAngle=0", 90., 5.),
        ("goal.Position=Vector3.new(4,3,0); pole.Position=Vector3.new(0,5,0)", 90., 5.),
    ] {
        lua.load(edit).exec().unwrap();
        step(&lua, &ctx, 0.02);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(format!(r#"
            local expected=goal.Position.Unit*{reach}
            assert(hand.Position:FuzzyEq(expected,.001),tostring(hand.Position))
            assert(ik:GetNodeWorldCFrame(3).Position:FuzzyEq(expected,.001))
            assert(hand.CFrame.LookVector:FuzzyEq(goal.CFrame.LookVector,.001))
            assert(joint.Transform.RightVector:FuzzyEq(CFrame.Angles(0,0,math.rad({bend})).RightVector,.001))
            assert(joint.Transform.Position.Magnitude<.001 and wrist.Transform.Position.Magnitude<.001)
            assert(math.abs(arm.Position.Magnitude-4)<.001)
            assert(math.abs((hand.Position-arm.Position).Magnitude-3)<.001)
            local ray=goal.Position.Unit
            local lateral=arm.Position-ray*arm.Position:Dot(ray)
            local hint=pole.Position-ray*pole.Position:Dot(ray)
            assert(lateral.Unit:FuzzyEq(hint.Unit,.001),tostring(arm.Position))
        "#)).exec().unwrap();
    }
}

#[test]
fn ik_root_hinge_carries_the_forearm_and_respects_the_wrist_stop() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        ik.ChainRoot=arm
        ik.Enabled=true
        ik.Pole=nil
        function hinge(motor,maximum)
            local h=Instance.new("HingeConstraint",rig)
            local axis=CFrame.Angles(0,-math.pi/2,0)
            local a=Instance.new("Attachment",motor.Part0)
            local b=Instance.new("Attachment",motor.Part1)
            a.CFrame=motor.C0*axis
            b.CFrame=motor.C1*axis
            h.Attachment0=a;h.Attachment1=b
            h.LimitsEnabled=true
            h.LowerAngle=-maximum;h.UpperAngle=maximum
        end
        hinge(joint,30)
    "#).exec().unwrap();
    for (edit, angle) in [("", -60), ("hinge(wrist,10)",20)] {
        lua.load(edit).exec().unwrap();
        step(&lua, &ctx, 0.02);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(format!(r#"
            local reach=CFrame.Angles(0,0,math.rad(30)).RightVector
            local expected=Vector3.new(4,0,0)+3*reach
            assert(arm.CFrame.RightVector:FuzzyEq(reach,.001),tostring(arm.CFrame))
            assert(hand.Position:FuzzyEq(expected,.001),tostring(hand.Position))
            assert(ik:GetNodeWorldCFrame(2).Position:FuzzyEq(expected,.001))
            local facing=CFrame.Angles(0,0,math.rad({angle})).RightVector
            assert(hand.CFrame.RightVector:FuzzyEq(facing,.001),tostring(hand.CFrame))
        "#)).exec().unwrap();
    }
}

#[test]
fn ik_motor_limits_follow_nested_attachments_and_live_edits() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        ik.Enabled=true
        ik.Type=Enum.IKControlType.Rotation
        goal.CFrame=CFrame.Angles(0,0,math.pi/2)
        local a=Instance.new("Attachment",arm)
        a.CFrame=wrist.C0
        local b=Instance.new("Attachment",hand)
        b.CFrame=wrist.C1
        x=Instance.new("Attachment",a)
        y=Instance.new("Attachment",b)
        x.CFrame=CFrame.Angles(0,-math.pi/2,0)
        y.CFrame=x.CFrame
        h=Instance.new("HingeConstraint",hand)
        h.Attachment0=x;h.Attachment1=y
        h.LimitsEnabled=true;h.LowerAngle=-10;h.UpperAngle=30
    "#).exec().unwrap();
    for (edit, angle) in [
        ("",30),
        ("h.UpperAngle=55",55),
        ("h.Enabled=false",90),
        ("h.Enabled=true; y.Position=Vector3.xAxis",90),
        ("y.Position=Vector3.zero; h.Parent=workspace",90),
        ("h.Parent=rig; h.Attachment1=nil",90),
        ("h.Attachment1=y; goal.CFrame=CFrame.Angles(0,0,-1)",-10),
        ("h.LimitsEnabled=false; goal.CFrame=CFrame.Angles(1,0,0)",0),
        ("h:Destroy(); x.CFrame=CFrame.identity; y.CFrame=CFrame.identity;
          ball=Instance.new('BallSocketConstraint',rig);ball.Attachment0=x;ball.Attachment1=y;
          ball.LimitsEnabled=true;ball.UpperAngle=35;goal.CFrame=CFrame.Angles(0,0,1.5)",35),
        ("ball.UpperAngle=60",60),
    ] {
        lua.load(edit).exec().unwrap();
        step(&lua, &ctx, 0.02);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(format!(r#"
            local expected=CFrame.Angles(0,0,math.rad({angle}))
            for _,at in {{hand.CFrame,ik:GetNodeWorldCFrame(3)}} do
                assert(at.RightVector:FuzzyEq(expected.RightVector,.001),tostring(at))
                assert(at.UpVector:FuzzyEq(expected.UpVector,.001),tostring(at))
                assert(at.Position:FuzzyEq(Vector3.new(7,0,0),.001))
            end
        "#)).exec().unwrap();
    }
    lua.load(r#"
        ball.TwistLimitsEnabled=true;ball.TwistLowerAngle=-15;ball.TwistUpperAngle=20
        goal.CFrame=CFrame.Angles(0,0,1.4)*CFrame.Angles(-1,0,0)
    "#).exec().unwrap();
    step(&lua, &ctx, 0.02);
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load(r#"
        local expected=CFrame.Angles(0,0,math.rad(60))*CFrame.Angles(math.rad(-15),0,0)
        assert(hand.CFrame.UpVector:FuzzyEq(expected.UpVector,.001),tostring(hand.CFrame))
    "#).exec().unwrap();
}

#[test]
fn zero_weight_ik_keeps_smoothing_until_settled_or_disabled() {
    for mode in ["Position", "Transform", "Rotation", "LookAt"] {
        let (lua, ctx) = setup();
        lua.load(IK_RIG).exec().unwrap();
        lua.load(format!(r#"
            ik.Type=Enum.IKControlType.{mode}
            ik.Pole=nil
            ik.SmoothTime=.2
            ik.Enabled=true
            goal.CFrame=CFrame.new(4,3,-1)*CFrame.Angles(0,1,0)
        "#)).exec().unwrap();
        for edit in ["", "ik.Weight=0"] {
            lua.load(edit).exec().unwrap();
            step(&lua, &ctx, 0.02);
            movement::flush_joint_poses(&lua, &ctx).unwrap();
        }
        lua.load(r#"
            local at=ik:GetSmoothedFinalTarget()
            assert(at~=ik:GetRawFinalTarget())
            if ik.Type==Enum.IKControlType.LookAt then
                assert(hand.CFrame.LookVector:FuzzyEq((at.Position-hand.Position).Unit,.001))
            else
                assert(hand.Position:FuzzyEq(at.Position,.001),tostring(hand.Position))
                assert(hand.CFrame.LookVector:FuzzyEq(at.LookVector,.001))
            end
        "#).exec().unwrap();
        for edit in ["", "ik.Weight=1", "ik.Weight=0; ik.Enabled=false"] {
            lua.load(edit).exec().unwrap();
            step(&lua, &ctx, if edit.is_empty() { 6. } else { 0.02 });
            movement::flush_joint_poses(&lua, &ctx).unwrap();
            if edit != "ik.Weight=1" {
                lua.load("assert(joint.Transform==CFrame.identity and wrist.Transform==CFrame.identity)").exec().unwrap();
                assert!(ensure_store(&lua).animation_poses.owned.is_empty());
            }
        }
    }
}

#[test]
fn zero_weight_pole_can_bend_an_elbow_without_moving_the_hand() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        wrist.C0=CFrame.new(0,3,0)
        goal.Position=Vector3.new(-2,0,0)
        pole.Position=Vector3.new(0,4,0)
        ik.Weight=0
        ik.Enabled=true
    "#).exec().unwrap();
    for edit in ["", "ik.Pole=nil"] {
        lua.load(edit).exec().unwrap();
        step(&lua, &ctx, 0.02);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(r#"
            assert(hand.Position:FuzzyEq(Vector3.new(4,3,0),.001),tostring(hand.Position))
            if ik.Pole then
                assert(arm.Position.Y>3,tostring(arm.Position))
            else
                assert(arm.Position:FuzzyEq(Vector3.new(4,0,0),.001))
            end
        "#).exec().unwrap();
    }
}

#[test]
fn ik_queries_target_offsets_rotation_smoothing_and_priority() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(
        r#"
        ik.Enabled=true
        ik.Offset=CFrame.new(0,1,0)
        ik.EndEffectorOffset=CFrame.new(1,0,0)
        ik.Weight=.5
        ik.SmoothTime=.2
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.01);
    lua.load(
        r#"
        local raw=ik:GetRawFinalTarget()
        assert(raw.Position==Vector3.new(5,2,0),tostring(raw))
        assert(ik:GetSmoothedFinalTarget()==raw)
        goal.CFrame=CFrame.new(0,3,0)
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.05);
    lua.load(
        r#"
        local raw=ik:GetRawFinalTarget()
        local smooth=ik:GetSmoothedFinalTarget()
        assert(raw.X==3,tostring(raw))
        assert(smooth.X>3 and smooth.X<5,tostring(smooth))
        assert(ik:GetSmoothedFinalTarget()==smooth)
        ik.Type=Enum.IKControlType.Rotation
        ik.SmoothTime=0;ik.Weight=1;ik.Offset=CFrame.identity;ik.EndEffectorOffset=CFrame.identity
        goal.CFrame=CFrame.new(2,1,0)*CFrame.Angles(0,math.pi/2,0)
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.01);
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load(
        r#"
        assert((hand.CFrame.LookVector-goal.CFrame.LookVector).Magnitude<.001)
        assert((hand.Position-Vector3.new(7,0,0)).Magnitude<.001)
        rival=ik:Clone(); rival.Priority=5; rival.Parent=controller
        rival.Type=Enum.IKControlType.LookAt
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.01);
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load(
        r#"
        assert((hand.CFrame.LookVector-(goal.Position-hand.Position).Unit).Magnitude<.001)
        rival.Priority=-1
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.01);
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load("assert((hand.CFrame.LookVector-goal.CFrame.LookVector).Magnitude<.001)")
        .exec()
        .unwrap();
}

#[test]
fn ik_weighted_look_at_reports_the_actual_aim_point_before_and_after_smoothing() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        ik.Enabled=true
        ik.Type=Enum.IKControlType.LookAt
        ik.Weight=.5
        goal.Position=Vector3.new(11,0,0)
        function checkAim()
            local at=hand.CFrame*ik.EndEffectorOffset
            local delta=ik:GetSmoothedFinalTarget().Position-at.Position
            assert(at.LookVector:FuzzyEq(delta.Unit,.001),tostring(at.LookVector).." vs "..tostring(delta.Unit))
            assert(hand.Position:FuzzyEq(Vector3.new(7,0,0),.001))
        end
    "#).exec().unwrap();
    for (edit, check) in [
        ("", "assert(hand.CFrame.LookVector:FuzzyEq(Vector3.new(1,0,-1).Unit,.001))"),
        ("ik.EndEffectorOffset=CFrame.new(.5,.25,0)*CFrame.Angles(0,.2,0); ik.Weight=.25", ""),
        ("ik.SmoothTime=.2; goal.Position=Vector3.new(7,4,-1)", "assert(ik:GetRawFinalTarget()~=ik:GetSmoothedFinalTarget())"),
        ("ik.Weight=1; ik.SmoothTime=0", "assert(ik:GetRawFinalTarget().Position==goal.Position)"),
        ("ik.Weight=0", "assert(hand.CFrame.LookVector:FuzzyEq(-Vector3.zAxis,.001))"),
    ] {
        lua.load(edit).exec().unwrap();
        step(&lua, &ctx, 0.02);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(check).exec().unwrap();
        lua.load("checkAim()").exec().unwrap();
    }
}

#[test]
fn ik_look_at_aims_from_the_rotated_grip_not_its_rest_position() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        grip=Instance.new("Attachment",hand)
        grip.CFrame=CFrame.new(1,0,0)*CFrame.Angles(0,0,math.pi/2)
        ik.EndEffector=grip
        ik.EndEffectorOffset=CFrame.new(.5,0,0)
        ik.Type=Enum.IKControlType.LookAt
        ik.Enabled=true
        function checkAim()
            local at=grip.WorldCFrame*ik.EndEffectorOffset
            local ray=(goal.Position-at.Position).Unit
            assert((at.LookVector-ray).Magnitude<.001,tostring(at.LookVector).." vs "..tostring(ray))
            assert((hand.Position-Vector3.new(7,0,0)).Magnitude<.001)
        end
    "#).exec().unwrap();
    for target in ["4,3,0","8,0,4","7,0,-2"] {
        lua.load(format!("goal.Position=Vector3.new({target})")).exec().unwrap();
        step(&lua, &ctx, 0.02);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load("checkAim()").exec().unwrap();
    }
    lua.load(r#"
        grip.CFrame=CFrame.new(0,0,3)
        ik.EndEffectorOffset=CFrame.identity
        goal.Position=Vector3.new(7,0,1)
    "#).exec().unwrap();
    step(&lua, &ctx, 0.02);
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load("checkAim();assert(hand.CFrame.LookVector.Z<-.999)").exec().unwrap();
}

#[test]
fn ik_rigid_mount_keeps_driving_bone_as_a_joint() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        bracket=Instance.new("Part",rig)
        bracket.Massless=true
        inner=Instance.new("Attachment",bracket)
        outer=Instance.new("Attachment",bone)
        outer.Position=Vector3.new(.5,0,0)
        mount=Instance.new("RigidConstraint",bracket)
        mount.Attachment0=inner;mount.Attachment1=outer
        wrist.Part0=bracket
        wrist.C0=CFrame.new(2.5,0,0)
        ik.ChainRoot=arm
        ik.Enabled=true
        goal.Position=Vector3.new(6,3,0)
    "#).exec().unwrap();
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    for (action,count,len) in [
        ("",2,5),
        ("mount.Attachment0=outer;mount.Attachment1=inner;ik.ChainRoot=bone;goal.Position=Vector3.new(4,5,0)",1,3),
    ] {
        lua.load(action).exec().unwrap();
        step(&lua, &ctx, 0.02);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(format!(r#"
            assert(ik:GetChainCount()=={count},tostring(ik:GetChainCount()))
            assert(math.abs(ik:GetChainLength()-{len})<.001,tostring(ik:GetChainLength()))
            assert((hand.Position-goal.Position).Magnitude<.001,tostring(hand.Position))
            local socket=bone.TransformedWorldCFrame*outer.CFrame
            assert((inner.WorldPosition-socket.Position).Magnitude<.001,tostring(inner.WorldPosition))
        "#)).exec().unwrap();
    }
}

#[test]
fn ik_rigid_mount_uses_current_socket_offsets_in_both_directions() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        bracket=Instance.new("Part",rig)
        bracket.Massless=true
        inner=Instance.new("Attachment",bracket)
        inner.CFrame=CFrame.new(.25,0,0)
        outer=Instance.new("Attachment",arm)
        outer.CFrame=CFrame.new(.75,0,0)
        mount=Instance.new("RigidConstraint",bracket)
        mount.Attachment0=inner;mount.Attachment1=outer
        wrist.Part0=bracket
        wrist.C0=CFrame.new(2.5,0,0)
        ik.Enabled=true
    "#).exec().unwrap();
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    for (action,len) in [
        ("",7),
        ("outer.CFrame=CFrame.new(1.75,0,0)",8),
        ("mount.Attachment0=outer;mount.Attachment1=inner;inner.Position=Vector3.new(1.25,0,0)",7),
    ] {
        lua.load(action).exec().unwrap();
        step(&lua, &ctx, 0.02);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(format!(r#"
            assert(ik:GetChainCount()==2,tostring(ik:GetChainCount()))
            assert(math.abs(ik:GetChainLength()-{len})<.001,tostring(ik:GetChainLength()))
            assert((hand.Position-goal.Position).Magnitude<.001,tostring(hand.Position))
            assert((inner.WorldPosition-outer.WorldPosition).Magnitude<.001)
        "#)).exec().unwrap();
    }
    lua.load("mount.Enabled=false;assert(ik:GetChainCount()==0)").exec().unwrap();
}

#[test]
fn ik_folds_rotated_welds_between_motors_and_at_chain_root() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        root.Anchored=true
        function bracket(parent, motor, length)
            local part=Instance.new("Part",rig)
            part.Massless=true
            local offset=CFrame.new(.5,0,0)*CFrame.Angles(0,0,math.pi/2)
            part.CFrame=parent.CFrame*offset
            local weld=Instance.new("Weld",part)
            weld.Part0=part;weld.Part1=parent;weld.C1=offset
            motor.Part0=part
            motor.C0=offset:Inverse()*CFrame.new(length,0,0)
            return weld
        end
        mount=bracket(arm,wrist,3)
        ik.Enabled=true
    "#).exec().unwrap();
    for action in ["", "bracket(root,joint,4);goal.Position=Vector3.new(3,4,0)"] {
        lua.load(action).exec().unwrap();
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load("assert(ik:GetChainCount()==2,tostring(ik:GetChainCount()))").exec().unwrap();
        step(&lua, &ctx, 0.02);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(r#"
            assert(math.abs(ik:GetChainLength()-7)<.001,tostring(ik:GetChainLength()))
            assert((hand.Position-goal.Position).Magnitude<.001,tostring(hand.Position))
            assert((ik:GetNodeWorldCFrame(2).Position-arm.Position).Magnitude<.001)
        "#).exec().unwrap();
    }
    lua.load("mount.Enabled=false;assert(ik:GetChainCount()==0)").exec().unwrap();
}

#[test]
fn ik_welded_end_effector_preserves_the_mount_and_releases_on_disconnect() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        handle=Instance.new("Part",rig)
        handle.Massless=true
        mount=CFrame.new(0,.5,0)*CFrame.Angles(0,0,math.pi/2)
        handle.CFrame=hand.CFrame*mount
        weld=Instance.new("Weld",handle)
        weld.Part0=handle;weld.Part1=hand;weld.C1=mount
        grip=Instance.new("Attachment",handle)
        grip.Position=Vector3.xAxis*.5
        ik.EndEffector=grip
        ik.EndEffectorOffset=CFrame.new(.25,0,0)
        ik.Type=Enum.IKControlType.Transform
        ik.Enabled=true
        goal.CFrame=CFrame.new(4,3,0)*CFrame.Angles(0,0,math.pi/2)
        assert(ik:GetChainCount()==2,tostring(ik:GetChainCount()))
    "#).exec().unwrap();
    for action in ["", "ik.EndEffector=handle;goal.CFrame=CFrame.new(3,2,0)"] {
        lua.load(action).exec().unwrap();
        step(&lua, &ctx, 0.02);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(r#"
            local at=if ik.EndEffector==grip then grip.WorldCFrame else handle.CFrame
            local result=at*ik.EndEffectorOffset
            assert((result.Position-goal.Position).Magnitude<.001,tostring(result))
            assert((result.RightVector-goal.CFrame.RightVector).Magnitude<.001)
            assert(math.abs(ik:GetChainLength()-7)<.001)
        "#).exec().unwrap();
    }
    lua.load("weld.Enabled=false;assert(ik:GetChainCount()==0)").exec().unwrap();
    step(&lua, &ctx, 0.02);
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load("assert(ik:GetChainCount()==0 and wrist.Transform==CFrame.identity)").exec().unwrap();
}

#[test]
fn ik_nested_grip_and_target_include_rotated_attachment_offsets() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        local mount=Instance.new("Attachment",hand)
        mount.CFrame=CFrame.new(0,.5,0)*CFrame.Angles(0,0,math.pi/2)
        grip=Instance.new("Attachment",mount)
        grip.Position=Vector3.new(.5,0,0)
        local aim=Instance.new("Attachment",goal)
        aim.CFrame=mount.CFrame
        tip=Instance.new("Attachment",aim)
        tip.Position=grip.Position
        ik.Target=tip
        ik.EndEffector=grip
        ik.Type=Enum.IKControlType.Transform
        ik.Enabled=true
        assert(ik:GetChainCount()==2)
    "#).exec().unwrap();
    step(&lua, &ctx, 0.02);
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load(r#"
        assert((hand.Position-goal.Position).Magnitude<.001,tostring(hand.Position))
        assert((hand.CFrame.RightVector-goal.CFrame.RightVector).Magnitude<.001)
    "#).exec().unwrap();
}

#[test]
fn ik_follows_another_controls_first_pose_and_release_without_tracks() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        local other=Instance.new("Model",workspace)
        local base=Instance.new("Part",other);base.Anchored=true
        local guide=Instance.new("Part",other)
        local drive=Instance.new("Motor6D",base)
        drive.Part0=base;drive.Part1=guide
        drive.C0=CFrame.new(4,2,0)
        marker=Instance.new("Attachment",guide)
        marker.Position=Vector3.xAxis
        local ctrl=Instance.new("AnimationController",other)
        Instance.new("Animator",ctrl)
        source=Instance.new("IKControl",ctrl)
        source.ChainRoot=base;source.EndEffector=guide;source.Target=goal
        source.Type=Enum.IKControlType.Rotation
        source.Priority=1;source.Enabled=true;source.SmoothTime=0
        goal.CFrame=CFrame.Angles(0,0,math.pi/2)
        ik.Priority=2;ik.Target=marker;ik.Enabled=true
    "#).exec().unwrap();
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    for (action,x,y) in [("",4,3),("goal.CFrame=CFrame.Angles(0,0,-math.pi/2)",4,1),("source.Enabled=false",5,2)] {
        lua.load(action).exec().unwrap();
        step(&lua, &ctx, 0.02);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(format!(r#"
            local point=Vector3.new({x},{y},0)
            assert((marker.WorldPosition-point).Magnitude<.001,tostring(marker.WorldPosition))
            assert((hand.Position-point).Magnitude<.001,tostring(hand.Position))
        "#)).exec().unwrap();
    }
}

#[test]
fn ik_target_under_world_root_uses_identity_frame() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        marker=Instance.new("Attachment",workspace)
        marker.CFrame=CFrame.new(4,3,0)
        ik.Enabled=true
        ik.Target=marker
    "#).exec().unwrap();
    for edit in ["", "marker.Parent=Instance.new('WorldModel',workspace); marker.Position=Vector3.new(5,2,0)"] {
        lua.load(edit).exec().unwrap();
        step(&lua, &ctx, 0.02);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load("assert(hand.Position:FuzzyEq(marker.WorldPosition,.001),tostring(hand.Position))")
            .exec().unwrap();
    }
}

#[test]
fn ik_tracks_another_models_animated_primary_pivot_without_frame_lag() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        other=Instance.new("Model",workspace)
        other.Name="Other"
        local base=Instance.new("Part",other)
        base.Anchored=true
        base.Name="Root"
        guide=Instance.new("Part",other)
        guide.Name="Guide"
        guide.PivotOffset=CFrame.new(.5,0,0)*CFrame.Angles(0,0,-math.pi/2)
        other.PrimaryPart=guide
        local motor=Instance.new("Motor6D",base)
        motor.Part0=base;motor.Part1=guide
        motor.C0=CFrame.new(4,2,0)*CFrame.Angles(0,0,math.pi/2)
        marker=Instance.new("Bone",other)
        marker.Name="Marker"
        tip=Instance.new("Attachment",marker)
        tip.Position=Vector3.xAxis*.25
        local ctrl=Instance.new("AnimationController",other)
        local anim=Instance.new("Animator",ctrl)
        local clip=Instance.new("Animation")
        clip.AnimationId="test"
        track=anim:LoadAnimation(clip)
        ik.Enabled=true;ik.Target=tip
    "#).exec().unwrap();
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    let mut data = clip(4.);
    for (i, frame) in data["keyframes"].as_array_mut().unwrap().iter_mut().enumerate() {
        frame["poses"] = json!([
            pose(&["Root","Guide"], i as f64),
            pose(&["Other","Marker"], i as f64)
        ]);
    }
    complete(&lua, "test", data);
    lua.load("track:Play(0)").exec().unwrap();
    for (action,x,y) in [
        ("",4.5,2.75),
        ("ik.Target=marker",4.5,3.),
        ("guide.PivotOffset=CFrame.new(.25,0,0)",4.,3.75),
        ("track:Stop(0)",4.,2.25),
    ] {
        lua.load(action).exec().unwrap();
        step(&lua, &ctx, 0.5);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(format!(r#"
            local expected=Vector3.new({x},{y},0)
            local actual=marker.TransformedWorldCFrame
            if ik.Target==tip then actual=actual*tip.CFrame end
            assert(actual.Position:FuzzyEq(expected,.001),tostring(actual.Position))
            local raw=ik:GetRawFinalTarget().Position
            assert(raw:FuzzyEq(expected,.001),"stale target: "..tostring(raw))
            assert(hand.Position:FuzzyEq(expected,.001),tostring(hand.Position))
        "#)).exec().unwrap();
    }
}

#[test]
fn ik_reads_motor_driven_targets_before_joint_flush() {
    check_motor_target(false, false);
    check_motor_target(true, false);
    check_motor_target(true, true);
}

fn check_motor_target(separate: bool, welded: bool) {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        guide=Instance.new("Part",rig);guide.Name="Guide"
        drive=Instance.new("Motor6D",root)
        drive.Part0=root;drive.Part1=guide
        drive.C0=CFrame.new(4,2,0)*CFrame.Angles(0,0,math.pi/2)
        marker=Instance.new("Bone",guide);marker.Name="Marker"
        tip=Instance.new("Attachment",marker);tip.Position=.25*Vector3.xAxis
        ik.Target=tip;ik.Enabled=true
    "#).exec().unwrap();
    if separate {
        lua.load(r#"
            local other=Instance.new("Model",workspace)
            local base=Instance.new("Part",other)
            base.Anchored=true;base.Name="Root"
            drive.Part0=base;drive.Parent=base;guide.Parent=other
            local ctrl=Instance.new("AnimationController",other)
            local anim=Instance.new("Animator",ctrl)
            local clip=Instance.new("Animation")
            clip.AnimationId="test"
            track=anim:LoadAnimation(clip)
        "#).exec().unwrap();
    }
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    if welded {
        lua.load(r#"
            local handle=Instance.new("Part",guide.Parent)
            handle.Massless=true
            handle.CFrame=guide.CFrame*CFrame.new(.5,0,0)
            local weld=Instance.new("Weld",handle)
            weld.Part0=handle;weld.Part1=guide;weld.C1=CFrame.new(.5,0,0)
            local cap=Instance.new("Part",guide.Parent)
            cap.Massless=true
            cap.CFrame=handle.CFrame*CFrame.new(.25,0,0)
            local lock=Instance.new("WeldConstraint",cap)
            lock.Part0=handle;lock.Part1=cap
            tip.Parent=cap;tip.Position=-.5*Vector3.xAxis
        "#).exec().unwrap();
        movement::flush_joint_poses(&lua, &ctx).unwrap();
    }
    let mut data = clip(4.);
    for (i, frame) in data["keyframes"].as_array_mut().unwrap().iter_mut().enumerate() {
        frame["poses"] = json!([
            pose(&["Root","Guide"], i as f64),
            pose(&["Root","Guide","Marker"], 0.5*i as f64)
        ]);
    }
    complete(&lua, "test", data);
    lua.load("track:Play(0)").exec().unwrap();
    let first = if welded { 2.5 } else { 2.625 };
    for (action,y) in [("",first),("ik.Target=guide",2.5),("track:Stop(0);ik.Target=tip",2.25)] {
        lua.load(action).exec().unwrap();
        step(&lua, &ctx, 0.5);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(format!(r#"
            local expected=Vector3.new(4,{y},0)
            local actual=guide.Position
            if ik.Target==tip then
                actual=if tip.Parent==marker then (marker.TransformedWorldCFrame*tip.CFrame).Position else tip.WorldPosition
            end
            assert((actual-expected).Magnitude<.001,tostring(actual))
            local raw=ik:GetRawFinalTarget().Position
            assert((raw-actual).Magnitude<.001,tostring(raw))
            assert((hand.Position-actual).Magnitude<.001,tostring(hand.Position))
        "#)).exec().unwrap();
    }
}

#[test]
fn ik_follows_current_animated_target_ancestors_and_release() {
    for model_root in [false, true] {
        check_animated_target(model_root);
    }
}

fn check_animated_target(model_root: bool) {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        base=Instance.new("Part",rig)
        base.Name="Guide"
        base.Anchored=true
        base.CFrame=CFrame.new(4,2,0)*CFrame.Angles(0,0,math.pi/2)
        pivot=Instance.new("Bone",base)
        pivot.Name="Pivot"
        marker=Instance.new("Bone",pivot)
        marker.Name="Marker"
        tip=Instance.new("Attachment",marker)
        tip.Position=Vector3.xAxis*.25
        ik.Target=tip
        ik.Enabled=true
    "#).exec().unwrap();
    if model_root {
        lua.load(r#"
            local guide=Instance.new("Model",rig)
            guide.Name="Guide"
            guide.WorldPivot=base.CFrame
            pivot.Parent=guide
            base:Destroy()
        "#).exec().unwrap();
    }
    let mut data = clip(4.);
    for (i, frame) in data["keyframes"].as_array_mut().unwrap().iter_mut().enumerate() {
        frame["poses"] = json!([
            pose(&["Guide","Pivot"], i as f64),
            pose(&["Guide","Pivot","Marker"], 0.5*i as f64)
        ]);
    }
    complete(&lua, "test", data);
    lua.load("track:Play(0)").exec().unwrap();
    for (action, y) in [
        ("", 2.625),
        ("ik.Target=marker", 2.75),
        ("track:Stop(0)", 2.0),
        ("pivot.Transform=CFrame.new(1,0,0)", 3.0),
    ] {
        lua.load(action).exec().unwrap();
        step(&lua, &ctx, 0.5);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(format!(r#"
            local expected=Vector3.new(4,{y},0)
            local actual=marker.TransformedWorldCFrame
            if ik.Target==tip then actual=actual*tip.CFrame end
            assert((actual.Position-expected).Magnitude<.001, tostring(actual))
            local raw=ik:GetRawFinalTarget().Position
            assert((raw-expected).Magnitude<.001,tostring(raw))
            assert((hand.Position-expected).Magnitude<.001,tostring(hand.Position))
        "#)).exec().unwrap();
    }
}

#[test]
fn ik_uses_driven_socket_animation_and_release_in_the_same_frame() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        wrist:Destroy()
        socket=Instance.new("Bone",hand)
        socket.Name="Socket"
        link=Instance.new("AnimationConstraint",arm)
        link.Attachment0=Instance.new("Attachment",arm)
        link.Attachment0.Position=Vector3.new(3,0,0)
        link.Attachment1=Instance.new("Attachment",socket)
        link.IsKinematic=true
        goal.Position=Vector3.new(4,2,0)
        ik.Enabled=true
    "#).exec().unwrap();
    let mut data = clip(4.);
    for (i, frame) in data["keyframes"].as_array_mut().unwrap().iter_mut().enumerate() {
        frame["poses"] = json!([pose(&["Hand","Socket"], i as f64)]);
    }
    complete(&lua, "test", data);
    lua.load("track:Play(0)").exec().unwrap();
    for (action, x) in [("", 0.25), ("", 0.5), ("track:Stop(0)", 0.0),
                        ("socket.Transform=CFrame.new(-0.25,0,0)", -0.25)] {
        lua.load(action).exec().unwrap();
        step(&lua, &ctx, 0.5);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(format!(r#"
            assert(socket.Transform.X=={x}, tostring(socket.Transform))
            assert(math.abs(ik:GetChainLength()-(7-({x})))<.001, tostring(ik:GetChainLength()))
            assert((hand.Position-goal.Position).Magnitude<.001, tostring(hand.Position))
        "#)).exec().unwrap();
    }
}

#[test]
fn ik_replacing_a_socket_on_the_same_part_refreshes_queries_and_smoothing() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        wrist:Destroy()
        link=Instance.new("AnimationConstraint",hand)
        link.IsKinematic=true
        link.Attachment0=Instance.new("Attachment",arm)
        link.Attachment0.Position=Vector3.new(3,0,0)
        link.Attachment1=Instance.new("Attachment",hand)
        alt=Instance.new("Attachment",arm)
        alt.Position=Vector3.new(5,0,0)
        inner=Instance.new("Attachment",hand)
        inner.Position=Vector3.xAxis
        driver=Instance.new("Attachment",arm)
        driver.Position=Vector3.xAxis
        spacer=Instance.new("Attachment",arm)
        spacer.Position=Vector3.xAxis
        driven=Instance.new("Attachment",hand)
        driven.Position=Vector3.xAxis
        ik.SmoothTime=.5
        ik.Enabled=true
    "#).exec().unwrap();
    step(&lua, &ctx, 0.02);
    for (edit, len) in [("link.Attachment0=alt; goal.Position=Vector3.new(5,3,0)",9),
                        ("link.Attachment1=inner; goal.Position=Vector3.new(4,2,0)",8),
                        ("alt.Parent=driver; goal.Position=Vector3.new(5,3,0)",9),
                        ("driver.Parent=spacer; goal.Position=Vector3.new(4,3,0)",10),
                        ("inner.Parent=driven; goal.Position=Vector3.new(5,2,0)",9)] {
        lua.load(edit).exec().unwrap();
        lua.load(format!("assert(ik:GetChainLength()=={len},tostring(ik:GetChainLength()))")).exec().unwrap();
        step(&lua, &ctx, 0.02);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load("assert(hand.Position:FuzzyEq(goal.Position,.001),tostring(hand.Position))").exec().unwrap();
    }
}

#[test]
fn ik_bone_remount_on_same_parent_refreshes_the_solved_chain() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        local mount=Instance.new("Attachment",bone)
        mount.Position=Vector3.yAxis
        spacer=Instance.new("Attachment",mount)
        spacer.Position=Vector3.yAxis
        other=Instance.new("Attachment",bone)
        other.Position=3*Vector3.yAxis
        finger=Instance.new("Bone",spacer)
        finger.Position=Vector3.yAxis
        ik.ChainRoot=bone; ik.EndEffector=finger
        ik.Enabled=true
    "#).exec().unwrap();
    step(&lua, &ctx, 0.02);
    lua.load(r#"
        assert(math.abs(ik:GetChainLength()-3)<.001)
        spacer.Parent=other
        assert(math.abs(ik:GetChainLength()-5)<.001,tostring(ik:GetChainLength()))
    "#).exec().unwrap();
    lua.load(r#"
        local folder=Instance.new("Folder",rig)
        other.Parent=folder
        ik.ChainRoot=finger
        ik.Type=Enum.IKControlType.Rotation
        ik.Enabled=false
        local frame=ik:GetNodeWorldCFrame(1)
        assert(frame.Position:FuzzyEq(finger.WorldPosition,.001),tostring(frame))
    "#).exec().unwrap();
}

#[test]
fn ik_kinematic_constraint_matches_limits_through_nested_mounts() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        wrist:Destroy()
        local mount=Instance.new("Attachment",arm)
        mount.CFrame=CFrame.new(2,0,0)*CFrame.Angles(0,0,math.pi/2)
        link=Instance.new("AnimationConstraint",hand)
        link.IsKinematic=true
        link.Attachment0=Instance.new("Attachment",mount)
        link.Attachment0.CFrame=CFrame.new(0,-1,0)*CFrame.Angles(0,0,-math.pi/2)
        link.Attachment1=Instance.new("Attachment",hand)
        local axis=CFrame.Angles(0,-math.pi/2,0)
        hinge=Instance.new("HingeConstraint",arm)
        hinge.Attachment0=Instance.new("Attachment",arm)
        hinge.Attachment0.CFrame=CFrame.new(3,0,0)*axis
        hinge.Attachment1=Instance.new("Attachment",hand)
        hinge.Attachment1.CFrame=axis
        hinge.LimitsEnabled=true;hinge.LowerAngle=-20;hinge.UpperAngle=30
        ik.Enabled=true
        ik.Type=Enum.IKControlType.Rotation
        goal.CFrame=CFrame.Angles(0,0,math.pi/2)
    "#).exec().unwrap();
    for (edit, angle) in [("",30),("hinge.UpperAngle=45",45),
        ("hinge.Attachment0.Position=Vector3.new(2,0,0)",90),
        ("link.Attachment0.Position=Vector3.zero",45)] {
        lua.load(edit).exec().unwrap();
        step(&lua, &ctx, 0.02);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(format!(r#"
            local expected=CFrame.Angles(0,0,math.rad({angle})).RightVector
            assert(hand.CFrame.RightVector:FuzzyEq(expected,.001),tostring(hand.CFrame))
            assert(ik:GetNodeWorldCFrame(3).RightVector:FuzzyEq(expected,.001))
        "#)).exec().unwrap();
    }
}

#[test]
fn ik_constraint_follows_bone_and_reads_live_socket_offsets() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        wrist:Destroy()
        outer=Instance.new("Attachment",bone)
        outer.Position=Vector3.xAxis
        inner=Instance.new("Attachment",hand)
        inner.Position=-Vector3.xAxis
        link=Instance.new("AnimationConstraint",arm)
        link.Attachment0=Instance.new("Attachment",outer)
        link.Attachment1=Instance.new("Attachment",inner)
        link.IsKinematic=true
        ik.ChainRoot=arm
        assert(ik:GetChainCount()==2)
        assert(math.abs(ik:GetChainLength()-4)<.001)
        inner.Position=-2*Vector3.xAxis
        assert(math.abs(ik:GetChainLength()-5)<.001)
        assert(ik:GetNodeWorldCFrame(3).Position==Vector3.new(7,2,0))
        outer.Parent=arm
        assert(ik:GetChainCount()==1)
        outer.Parent=bone
        goal.Position=Vector3.new(6,3,0)
        ik.Enabled=true
    "#).exec().unwrap();
    step(&lua, &ctx, 0.02);
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load("assert((hand.Position-goal.Position).Magnitude<.001,tostring(hand.Position))")
        .exec().unwrap();
}

#[test]
fn bone_chain_folds_static_attachment_offsets_and_refreshes_after_reparenting() {
    let (lua,ctx)=setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        mount=Instance.new("Attachment",bone)
        mount.CFrame=CFrame.new(0,.5,0)
        spacer=Instance.new("Attachment",mount)
        spacer.CFrame=CFrame.new(0,.25,0)
        finger=Instance.new("Bone",spacer)
        finger.Name="Finger"
        finger.CFrame=CFrame.new(0,1.25,0)
        nail=Instance.new("Bone",finger)
        nail.CFrame=CFrame.new(0,2,0)
        ik.ChainRoot=bone
        ik.EndEffector=nail
        ik.Enabled=false
        assert(ik:GetChainCount()==2 and ik:GetChainLength()==4,tostring(ik:GetChainCount()))
    "#).exec().unwrap();
    let mut data=clip(2.);
    for frame in data["keyframes"].as_array_mut().unwrap() {
        frame["poses"]=json!([pose(&["Bone","Finger"],1.)]);
    }
    complete(&lua,"test",data);
    lua.load("track:Play(0)").exec().unwrap();
    step(&lua,&ctx,0.1);
    lua.load(r#"
        assert(track:GetTargetInstance("Finger")==finger and finger.Transform.X==1)
        mount.Parent=arm
        assert(ik:GetChainCount()==0)
    "#).exec().unwrap();
    step(&lua,&ctx,0.1);
    lua.load("assert(finger.Transform.X==0);mount.Parent=bone;mount.CFrame=CFrame.new(0,1.5,0)").exec().unwrap();
    step(&lua,&ctx,0.1);
    lua.load("assert(finger.Transform.X==1);track:Stop(0)").exec().unwrap();
    step(&lua,&ctx,0.1);
    lua.load(r#"
        assert(ik:GetChainLength()==5,tostring(ik:GetChainLength()))
        mount.CFrame=CFrame.new(0,.5,0)
        assert(ik:GetChainLength()==4)
        ik.Type=Enum.IKControlType.Transform
        goal.CFrame=CFrame.new(6,4,0)
        ik.Enabled=true
    "#).exec().unwrap();
    step(&lua,&ctx,0.02);
    lua.load(r#"
        local at=ik:GetNodeWorldCFrame(3)
        assert((at.Position-goal.Position).Magnitude<.001,tostring(at))
        assert((nail.TransformedWorldCFrame.Position-at.Position).Magnitude<.001)
    "#).exec().unwrap();
}

#[test]
fn ik_queries_bone_attachments_and_invalidated_hierarchy() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(
        r#"
        finger=Instance.new("Bone",bone);finger.CFrame=CFrame.new(0,2,0)
        nail=Instance.new("Bone",finger);nail.CFrame=CFrame.new(0,2,0)
        grip=Instance.new("Attachment",nail);grip.CFrame=CFrame.new(0,.25,0)
        ik.ChainRoot=bone;ik.EndEffector=grip;ik.Enabled=true
        ik.Type=Enum.IKControlType.Transform
        goal.CFrame=CFrame.new(6,4.25,0)
        assert(ik:GetChainCount()==2 and ik:GetChainLength()==4)
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.02);
    lua.load(
        r#"
        local at=ik:GetNodeWorldCFrame(3)
        assert((at.Position-Vector3.new(6,4,0)).Magnitude<.001,tostring(at))
        assert((nail.TransformedWorldCFrame.Position-at.Position).Magnitude<.001)
        assert((nail.TransformedWorldCFrame*grip.CFrame).Position:FuzzyEq(goal.Position,.001))
        finger.Parent=arm
        assert(ik:GetChainCount()==0)
        assert(ik:GetNodeWorldCFrame(1)==CFrame.identity)
        finger.Parent=bone
        assert(ik:GetChainCount()==2)
        animator:Destroy()
        assert(ik:GetChainLength()==0)
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.02);
    lua.load("assert(finger.Transform==CFrame.identity and nail.Transform==CFrame.identity)")
        .exec()
        .unwrap();
}

#[test]
fn ik_switching_from_look_at_does_not_smooth_from_a_distant_aim_point() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        ik.Type=Enum.IKControlType.LookAt
        ik.Enabled=true
        ik.SmoothTime=.5
        goal.Position=Vector3.new(0,0,-500)
    "#).exec().unwrap();
    step(&lua, &ctx, 0.02);
    lua.load("ik.Type=Enum.IKControlType.Position;goal.Position=Vector3.new(4,3,0)").exec().unwrap();
    step(&lua, &ctx, 0.02);
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load(r#"
        assert((hand.Position-goal.Position).Magnitude<.001,tostring(hand.Position))
        assert(ik:GetSmoothedFinalTarget()==ik:GetRawFinalTarget())
    "#).exec().unwrap();
}

#[test]
fn ik_long_chain_handles_near_extension_and_unreachable_inner_targets() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        tip=Instance.new("Part",rig)
        extension=Instance.new("Motor6D",hand)
        extension.Part0=hand;extension.Part1=tip
        extension.C0=CFrame.new(2,0,0)
        ik.EndEffector=tip;ik.Enabled=true
    "#).exec().unwrap();
    for (middle, target, expected) in [(3.,8.999,8.999),(10.,1.,4.),(10.,4.001,4.001),(3.,0.,0.)] {
        lua.load(format!("wrist.C0=CFrame.new({middle},0,0);goal.Position=Vector3.new({target},0,0)")).exec().unwrap();
        step(&lua, &ctx, 0.02);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load(format!(r#"
            assert((tip.Position-Vector3.new({expected},0,0)).Magnitude<.0001,tostring(tip.Position))
            assert(math.abs((tip.Position-hand.Position).Magnitude-2)<.0001)
            assert(math.abs((hand.Position-arm.Position).Magnitude-{middle})<.0001)
            assert(math.abs((arm.Position-root.Position).Magnitude-4)<.0001)
        "#)).exec().unwrap();
    }
}

#[test]
fn ik_queries_longer_chain_uses_live_endpoints_and_releases_the_manual_rest_pose() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(
        r#"
        tip=Instance.new("Part",rig);tip.CFrame=CFrame.new(9,0,0)
        extension=Instance.new("Motor6D",hand);extension.Part0=hand;extension.Part1=tip
        extension.C0=CFrame.new(2,0,0)
        extension.Transform=CFrame.new(.25,0,0)
        ik.EndEffector=tip;ik.Enabled=true
        assert(ik:GetChainCount()==3)
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.02);
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load(
        r#"
        assert((tip.Position-goal.Position).Magnitude<.001,tostring(tip.Position))
        assert(math.abs(ik:GetChainLength()-9.25)<.0001,tostring(ik:GetChainLength()))
        extension.Part0=root
        assert(ik:GetChainCount()==1)
        extension.Part0=hand
        assert(ik:GetChainCount()==3)
        goal:Destroy()
        assert(ik:GetChainCount()==0 and ik:GetChainLength()==0)
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.02);
    lua.load("assert(extension.Transform.X==.25,tostring(extension.Transform))")
        .exec()
        .unwrap();
}

#[test]
fn ik_same_motors_on_replacement_parts_drop_stale_nodes_and_smoothing() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load("ik.Enabled=true;ik.SmoothTime=.5").exec().unwrap();
    step(&lua, &ctx, 0.02);
    lua.load(r#"
        local replacement=Instance.new("Part",rig)
        replacement.Name=arm.Name
        joint.Part1=replacement
        wrist.Part0=replacement
        joint.C0=CFrame.new(5,0,0)
        goal.Position=Vector3.new(3,4,0)
        assert(ik:GetChainCount()==2)
        assert(ik:GetChainLength()==8,tostring(ik:GetChainLength()))
        assert(ik:GetNodeWorldCFrame(2).Position==Vector3.new(5,0,0))
        assert(ik:GetRawFinalTarget().Position==goal.Position)
        assert(ik:GetSmoothedFinalTarget().Position==goal.Position)
    "#).exec().unwrap();
    step(&lua, &ctx, 0.02);
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load(r#"
        assert(hand.Position:FuzzyEq(goal.Position,.001),tostring(hand.Position))
        assert(ik:GetSmoothedFinalTarget()==ik:GetRawFinalTarget())
        goal.Position=Vector3.new(5,2,0)
        Instance.new("Folder",rig)
    "#).exec().unwrap();
    step(&lua, &ctx, 0.02);
    lua.load("assert(ik:GetSmoothedFinalTarget()~=ik:GetRawFinalTarget())").exec().unwrap();
}

#[test]
fn ik_queries_keep_the_solved_chain_across_unrelated_topology_edits() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load("ik.Enabled=true; ik.SmoothTime=.25").exec().unwrap();
    step(&lua, &ctx, 0.02);
    lua.load("goal.Position=Vector3.new(2,4,0)").exec().unwrap();
    step(&lua, &ctx, 0.02);
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load(r#"
        local solved=ik:GetNodeWorldCFrame(3)
        local localPose=ik:GetNodeLocalCFrame(3)
        local raw=ik:GetRawFinalTarget()
        local smoothed=ik:GetSmoothedFinalTarget()
        assert(raw~=smoothed and solved.Position:FuzzyEq(hand.Position,.001))
        function checkSolved()
            local at=ik:GetNodeWorldCFrame(3)
            assert(at.Position:FuzzyEq(solved.Position,.001),tostring(at))
            assert(ik:GetNodeLocalCFrame(3).Position:FuzzyEq(localPose.Position,.001))
            assert(ik:GetRawFinalTarget()==raw and ik:GetSmoothedFinalTarget()==smoothed)
        end
        local scenery=Instance.new("Part",workspace)
        scenery.Anchored=true
        checkSolved()
        Instance.new("Folder",rig)
        checkSolved()
        scenery:Destroy()
        checkSolved()
        wrist.Enabled=false
        assert(ik:GetChainCount()==0 and ik:GetNodeWorldCFrame(3)==CFrame.identity)
        wrist.Enabled=true
        wrist.Part0=root
        assert(ik:GetChainCount()==1 and ik:GetNodeWorldCFrame(3)==CFrame.identity)
    "#).exec().unwrap();
}

#[test]
fn ik_queries_layer_on_a_playing_clip_without_replacing_its_rest_pose() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load(IK_RIG).exec().unwrap();
    lua.load(
        r#"
        track:Play(0)
        ik.Enabled=true
        ik.Type=Enum.IKControlType.Transform
        goal.CFrame=CFrame.new(6,2,0)*CFrame.Angles(0,math.pi/3,0)
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 1.);
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load(
        r#"
        assert(math.abs(ik:GetChainLength()-9)<.001,tostring(ik:GetChainLength()))
        assert((hand.Position-goal.Position).Magnitude<.001,tostring(hand.Position))
        assert((hand.CFrame.LookVector-goal.CFrame.LookVector).Magnitude<.001)
        ik.Enabled=false
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.1);
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load(
        r#"
        assert(math.abs(arm.Position.X-6.2)<.01,tostring(arm.Position))
        assert(math.abs(hand.Position.X-9.2)<.01,tostring(hand.Position))
        assert(wrist.Transform==CFrame.identity)
        assert(track.IsPlaying)
        track:Stop(0)
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.1);
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load("assert((hand.Position-Vector3.new(7,0,0)).Magnitude<.001)")
        .exec()
        .unwrap();
}

#[test]
fn repeated_constraint_branches_resolve_body_and_bone_paths() {
    let (lua,ctx)=setup();
    lua.load(r#"
        local function branch(name)
            local side=Instance.new("Part",rig)
            side.Name=name
            local limb=Instance.new("Part",rig)
            limb.Name="Limb"
            local elbow=Instance.new("Motor6D",rig)
            elbow.Part0,elbow.Part1=side,limb
            local driver=Instance.new("Bone",limb)
            driver.Name="Driver"
            local hand=Instance.new("Part",rig)
            hand.Name="Hand"
            local link=Instance.new("AnimationConstraint",hand)
            link.IsKinematic=true
            link.Attachment0=Instance.new("Attachment",driver)
            link.Attachment1=Instance.new("Attachment",hand)
            local tip=Instance.new("Bone",hand)
            tip.Name="Tip"
            local finger=Instance.new("Part",rig)
            finger.Name="Finger"
            local knuckle=Instance.new("AnimationConstraint",finger)
            knuckle.IsKinematic=true
            knuckle.Attachment0=Instance.new("Attachment",tip)
            knuckle.Attachment1=Instance.new("Attachment",finger)
            return link,tip,knuckle
        end
        left,a,l=branch("Left")
        right,b,r=branch("Right")
    "#).exec().unwrap();
    let mut data=clip(4.);
    for frame in data["keyframes"].as_array_mut().unwrap() {
        frame["poses"]=json!([
            pose(&["Left","Limb","Hand"],3.),
            pose(&["Right","Limb","Driver","Hand"],5.),
            pose(&["Left","Limb","Hand","Tip"],7.),
            pose(&["Right","Limb","Driver","Hand","Tip"],9.),
            pose(&["Left","Limb","Hand","Tip","Finger"],11.),
            pose(&["Right","Limb","Driver","Hand","Finger"],13.)
        ]);
    }
    complete(&lua,"test",data);
    lua.load("track:Play(0)").exec().unwrap();
    step(&lua,&ctx,0.1);
    lua.load(r#"
        assert(left.Transform.X==3 and right.Transform.X==5,tostring(left.Transform)..":"..tostring(right.Transform))
        assert(a.Transform.X==7 and b.Transform.X==9,tostring(a.Transform)..":"..tostring(b.Transform))
        assert(l.Transform.X==11 and r.Transform.X==13,tostring(l.Transform)..":"..tostring(r.Transform))
    "#).exec().unwrap();
}

#[test]
fn nested_model_bone_keeps_pivot_and_mount_during_ik() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load(r#"
        sub=Instance.new("Model",rig)
        sub.Name="Secondary"
        sub.WorldPivot=CFrame.new(10,2,0)*CFrame.Angles(0,math.pi/2,0)
        mount=Instance.new("Attachment",sub)
        mount.CFrame=CFrame.new(1,0,0)*CFrame.Angles(0,0,math.pi/2)
        pivot=Instance.new("Bone",mount)
        pivot.Name="Swivel"
        pivot.CFrame=CFrame.new(0,2,0)
        tip=Instance.new("Bone",pivot)
        tip.Name="Tip"
        tip.CFrame=CFrame.new(0,1,0)
        ik.ChainRoot=pivot
        ik.EndEffector=pivot
        ik.Type=Enum.IKControlType.Rotation
        ik.Enabled=true
        goal.CFrame=CFrame.Angles(0.25,0.5,0.75)
    "#).exec().unwrap();
    for edit in ["", "mount.CFrame=CFrame.Angles(1,0,0)", "mount.Parent=rig"] {
        lua.load(edit).exec().unwrap();
        step(&lua, &ctx, 0.02);
        lua.load(r#"
            local at=pivot.TransformedWorldCFrame
            assert(at.LookVector:FuzzyEq(goal.CFrame.LookVector,.001),tostring(at))
            assert(at.UpVector:FuzzyEq(goal.CFrame.UpVector,.001))
            assert(at.Position:FuzzyEq((mount.WorldCFrame*pivot.CFrame).Position,.001))
        "#).exec().unwrap();
    }
    lua.load(r#"
        mount.Parent=sub
        local data=Instance.new("AnimationRigData")
        assert(data:LoadFromModel(rig))
        local i=assert(table.find(data:GetNames(),"Swivel"),"nested root omitted")
        local j=assert(table.find(data:GetNames(),"Tip"))
        assert(data:GetParents()[i]==0 and data:GetParents()[j]==i)
        assert(data:GetPreTransforms()[i]==mount.CFrame*pivot.CFrame)
        assert(data:GetTransforms()[i]==pivot.Transform)
    "#).exec().unwrap();
}

#[test]
fn model_rooted_bone_folds_static_mounts_in_authoring_and_playback() {
    let (lua, ctx) = setup();
    lua.load(r#"
        mount=Instance.new("Attachment",rig)
        mount.CFrame=CFrame.new(0,3,0)*CFrame.Angles(0,0,math.pi/2)
        local spacer=Instance.new("Attachment",mount)
        spacer.CFrame=CFrame.new(2,0,0)
        hip=Instance.new("Bone",spacer)
        hip.Name="Hip"
        hip.CFrame=CFrame.new(1,0,0)
        local data=Instance.new("AnimationRigData")
        assert(data:LoadFromModel(rig))
        local index=assert(table.find(data:GetNames(),"Hip"),"missing mounted root")
        assert(data:GetParents()[index]==0)
        assert(data:GetPreTransforms()[index]==mount.CFrame*spacer.CFrame*hip.CFrame)
    "#).exec().unwrap();
    let mut data = clip(4.);
    for frame in data["keyframes"].as_array_mut().unwrap() {
        frame["poses"] = json!([pose(&["Rig","Hip"], 3.)]);
    }
    complete(&lua, "test", data);
    lua.load("track:Play(0)").exec().unwrap();
    step(&lua, &ctx, 0.1);
    lua.load("assert(hip.Transform.X==3); mount.Parent=arm").exec().unwrap();
    step(&lua, &ctx, 0.1);
    lua.load("assert(hip.Transform.X==0); mount.Parent=rig").exec().unwrap();
    step(&lua, &ctx, 0.1);
    lua.load("assert(hip.Transform.X==3)").exec().unwrap();
}

#[test]
fn nested_constraint_binds_driving_bone_to_driven_part() {
    let (lua, ctx) = setup();
    lua.load(r#"
        hand=Instance.new("Part",rig)
        hand.Name="Hand"
        outer=Instance.new("Attachment",bone)
        inner=Instance.new("Attachment",hand)
        link=Instance.new("AnimationConstraint",hand)
        link.IsKinematic=true
        link.Attachment0=Instance.new("Attachment",outer)
        link.Attachment1=Instance.new("Attachment",inner)
    "#).exec().unwrap();
    let mut data = clip(4.);
    for frame in data["keyframes"].as_array_mut().unwrap() {
        frame["poses"] = json!([pose(&["Arm","Bone","Hand"], 3.)]);
    }
    complete(&lua, "test", data);
    lua.load("track:Play(0)").exec().unwrap();
    step(&lua, &ctx, 0.1);
    lua.load(r#"
        assert(link.Transform.X==3, tostring(link.Transform))
        assert(track:GetTargetInstance("Hand")==link)
        outer.Parent=arm
    "#).exec().unwrap();
    step(&lua, &ctx, 0.1);
    lua.load("assert(link.Transform.X==0); outer.Parent=bone").exec().unwrap();
    step(&lua, &ctx, 0.1);
    lua.load("assert(link.Transform.X==3); track:Stop(0); body=load('body')").exec().unwrap();
    let mut body = clip(4.);
    for frame in body["keyframes"].as_array_mut().unwrap() {
        frame["poses"] = json!([pose(&["Arm","Hand"], 5.)]);
    }
    complete(&lua, "body", body);
    lua.load("body:Play(0)").exec().unwrap();
    step(&lua, &ctx, 0.1);
    lua.load("assert(link.Transform.X==5); link.Attachment0=bone").exec().unwrap();
    step(&lua, &ctx, 0.1);
    lua.load("assert(link.Transform.X==5)").exec().unwrap();
}

#[test]
fn cached_direct_socket_follows_reparenting_and_independent_bone_motion() {
    let (lua, ctx) = setup();
    lua.load(r#"
        anchor = Instance.new("Part", workspace)
        anchor.Anchored = true
        limb = Instance.new("Part", workspace)
        outer = Instance.new("Attachment", anchor)
        inner = Instance.new("Attachment", limb)
        socketLink = Instance.new("AnimationConstraint", limb)
        socketLink.Attachment0, socketLink.Attachment1 = outer, inner
        socketLink.IsKinematic = true
    "#).exec().unwrap();
    let flush = || movement::flush_joint_poses(&lua, &ctx).unwrap();
    world::internal_frame(&ctx, || {
        for x in [1, 2, 3] {
            lua.load(format!("socketLink.Transform=CFrame.new({x},0,0)")).exec().unwrap();
            flush();
            lua.load(format!("assert(limb.Position.X=={x})")).exec().unwrap();
        }
        lua.load(r#"
            spine=Instance.new("Bone",anchor)
            spine.CFrame=CFrame.new(0,2,0)
            outer.Parent=spine
            socketLink.Transform=CFrame.new(4,0,0)
        "#).exec().unwrap();
        flush();
        lua.load("assert(limb.Position==Vector3.new(4,2,0)); spine.Transform=CFrame.new(0,5,0)").exec().unwrap();
        flush();
        lua.load("assert(limb.Position==Vector3.new(4,7,0)); outer.Parent=anchor; outer.Position=Vector3.yAxis").exec().unwrap();
        flush();
        lua.load("assert(limb.Position==Vector3.new(4,1,0))").exec().unwrap();
    });
}

#[test]
fn numeric_motor_keeps_last_applied_frame_for_pre_simulation_edits() {
    let (lua, ctx) = setup();
    let mut only_joint = clip(4.);
    for frame in only_joint["keyframes"].as_array_mut().unwrap() {
        frame["poses"].as_array_mut().unwrap().truncate(1);
    }
    complete(&lua, "test", only_joint);
    lua.load("track:Play(0)").exec().unwrap();
    world::internal_frame(&ctx, || {
        step(&lua, &ctx, 0.5);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load("assert(arm.Position.X==5)").exec().unwrap();
        step(&lua, &ctx, 0.5);
        lua.load(r#"
            assert(joint.Transform.X==2 and arm.Position.X==5)
            joint.C0=CFrame.new(8,0,0)
            assert(arm.Position.X==9, tostring(arm.Position))
            joint.Transform=CFrame.new(3,0,0)
        "#).exec().unwrap();
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load("assert(arm.Position.X==11)").exec().unwrap();
        lua.load(r#"
            transformCount=0
            joint:GetPropertyChangedSignal("Transform"):Connect(function() transformCount+=1 end)
        "#).exec().unwrap();
        step(&lua, &ctx, 0.25);
        movement::flush_joint_poses(&lua, &ctx).unwrap();
    });
    let sched = lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
    let report = scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_secs(1));
    assert!(report.errors.is_empty(), "{report:?}");
    lua.load("assert(arm.Position.X==10.5 and transformCount==1)").exec().unwrap();
}

#[test]
fn internal_simulation_preserves_part_and_derived_notifications() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load(r#"
        track:Play(0)
        local tip=Instance.new("Attachment",arm)
        tipCount, changes, propCount = 0, {}, 0
        tip:GetPropertyChangedSignal("WorldPosition"):Connect(function() tipCount += 1 end)
    "#).exec().unwrap();
    let sched = lua.app_data_ref::<scheduler::SchedulerRef>().unwrap().clone();
    let run = || {
        world::internal_frame(&ctx, || {
            step(&lua, &ctx, 0.5);
            movement::flush_joint_poses(&lua, &ctx).unwrap();
        });
        let report = scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_secs(1));
        assert!(report.errors.is_empty(), "{report:?}");
    };
    run();
    lua.load(r#"
        assert(arm.Position.X==5 and tipCount==1)
        arm.Changed:Connect(function(k) table.insert(changes,k) end)
        arm:GetPropertyChangedSignal("Position"):Connect(function() propCount += 1 end)
    "#).exec().unwrap();
    run();
    lua.load(r#"
        assert(arm.Position.X==6 and tipCount==2 and propCount==1)
        assert(table.concat(changes,",")=="CFrame,Position",table.concat(changes,","))
    "#).exec().unwrap();
}

#[test]
fn decoded_bone_track_carries_rigid_socket_across_cached_frames() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load(r#"
        accessory = Instance.new("Part",workspace)
        accessory.Massless = true
        local link = Instance.new("RigidConstraint",accessory)
        link.Attachment0 = bone
        link.Attachment1 = Instance.new("Attachment",accessory)
        track:Play(0)
    "#).exec().unwrap();
    world::internal_frame(&ctx, || {
        for _ in 0..3 {
            step(&lua, &ctx, 0.5);
            movement::flush_joint_poses(&lua, &ctx).unwrap();
            lua.load(r#"
                assert(bone.Transform.X > 0)
                assert((accessory.Position-bone.TransformedWorldCFrame.Position).Magnitude < .001,
                    tostring(accessory.Position).." vs "..tostring(bone.TransformedWorldCFrame.Position))
            "#).exec().unwrap();
        }
    });
}

#[test]
fn decoded_tracks_drive_motor_and_bone_then_move_parts_at_simulation() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load("track:Play(0)").exec().unwrap();
    step(&lua, &ctx, 1.);
    lua.load("assert(joint.Transform.X==2 and arm.Position.X==4);assert(bone.Transform.X==1)")
        .exec()
        .unwrap();
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load("assert(root.Position.X==0 and arm.Position.X==6);assert(bone.TransformedWorldCFrame.X==7);assert(joint.C0.X==4)").exec().unwrap();
}
#[test]
fn tracks_blend_by_priority_per_joint_and_leave_neutral_remainder() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load("other=load('other')").exec().unwrap();
    let mut high = clip(12.);
    for frame in high["keyframes"].as_array_mut().unwrap() {
        frame["poses"].as_array_mut().unwrap().pop();
    }
    complete(&lua, "other", high);
    lua.load("track:Play(0,1,0);track.TimePosition=1;other.Priority=Enum.AnimationPriority.Action;other:Play(0,.25,0);other.TimePosition=1").exec().unwrap();
    step(&lua, &ctx, 0.);
    lua.load("assert(joint.Transform.X==3);assert(bone.Transform.X==1)")
        .exec()
        .unwrap();
    lua.load("track:AdjustWeight(.25,0);other:Stop(0)")
        .exec()
        .unwrap();
    step(&lua, &ctx, 0.);
    lua.load("assert(joint.Transform.X==.5 and bone.Transform.X==.25)")
        .exec()
        .unwrap();
}
#[test]
fn equal_priority_weights_normalize_and_ignore_lower_priority() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load("other=load('other')").exec().unwrap();
    complete(&lua, "other", clip(12.));
    lua.load("track:Play(0,2,0);track.TimePosition=1;other:Play(0,2,0);other.TimePosition=1")
        .exec()
        .unwrap();
    step(&lua, &ctx, 0.);
    lua.load("assert(joint.Transform.X==4 and bone.Transform.X==2)")
        .exec()
        .unwrap();
}
#[test]
fn stopping_fades_to_neutral_and_releases_ownership() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load("track:Play(0,1,0);track.TimePosition=1;track:Stop(1)")
        .exec()
        .unwrap();
    step(&lua, &ctx, 0.5);
    lua.load("assert(joint.Transform.X==1)").exec().unwrap();
    step(&lua, &ctx, 0.5);
    lua.load("assert(joint.Transform.X==0 and bone.Transform.X==0)")
        .exec()
        .unwrap();
    lua.load("joint.Transform=CFrame.new(9,0,0)")
        .exec()
        .unwrap();
    step(&lua, &ctx, 1.);
    lua.load("assert(joint.Transform.X==9)").exec().unwrap();
}
#[test]
fn loop_reverse_seek_and_pause_sample_the_track_position() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load("track.Looped=true;track:Play(0);track.TimePosition=1.75")
        .exec()
        .unwrap();
    step(&lua, &ctx, 0.5);
    lua.load("assert(track.TimePosition==.25 and joint.Transform.X==.5)")
        .exec()
        .unwrap();
    lua.load("track:AdjustSpeed(-1)").exec().unwrap();
    step(&lua, &ctx, 0.5);
    lua.load("assert(track.TimePosition==1.75 and joint.Transform.X==3.5);track:AdjustSpeed(0);track.TimePosition=.75").exec().unwrap();
    step(&lua, &ctx, 1.);
    lua.load("assert(joint.Transform.X==1.5)").exec().unwrap();
}
#[test]
fn names_rewire_bindings_and_stopped_tracks_preserve_new_script_writes() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load("track:Play(0,1,0);track.TimePosition=1")
        .exec()
        .unwrap();
    step(&lua, &ctx, 0.);
    lua.load("arm.Name='Renamed'").exec().unwrap();
    step(&lua, &ctx, 0.);
    lua.load("assert(joint.Transform.X==0);arm.Name='Arm'")
        .exec()
        .unwrap();
    step(&lua, &ctx, 0.);
    lua.load("assert(joint.Transform.X==2);track:Stop(0);joint.Transform=CFrame.new(7,0,0)")
        .exec()
        .unwrap();
    step(&lua, &ctx, 0.);
    lua.load("assert(joint.Transform.X==7)").exec().unwrap();
}
#[test]
fn invalid_response_is_atomic_and_can_be_retried() {
    let (lua, ctx) = setup();
    lua.load("other=load('other')").exec().unwrap();
    let mut bad = clip(4.);
    bad["keyframes"][1]["poses"][0]["rotation"] = json!(vec![0.; 9]);
    assert!(super::super::complete_animation_requests(
        &lua,
        &json!([
            {"reference":"test","clip":clip(4.)},{"reference":"other","clip":bad}
        ])
    )
    .is_err());
    lua.load("assert(track.Length==0 and other.Length==0)")
        .exec()
        .unwrap();
    complete(&lua, "test", clip(4.));
    lua.load("track:Play(0)").exec().unwrap();
    step(&lua, &ctx, 1.);
    lua.load("assert(joint.Transform.X==2)").exec().unwrap();
}
#[test]
fn destroyed_animator_releases_previous_pose() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load("track:Play(0,1,0);track.TimePosition=1")
        .exec()
        .unwrap();
    step(&lua, &ctx, 0.);
    lua.load("animator:Destroy()").exec().unwrap();
    step(&lua, &ctx, 0.);
    lua.load("assert(joint.Transform.X==0 and bone.Transform.X==0)")
        .exec()
        .unwrap();
}

fn actor_vm(ctx: &WorldRef) -> (Lua, WorldRef) {
    let actor = Rc::new(RefCell::new(ctx.borrow().fork_for_actor("worker")));
    let lua = Lua::new();
    let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &scheduler).unwrap();
    rust_host::install_bindings(&lua, &actor).unwrap();
    lua.load(
        r#"
        rig=workspace.Rig;root=rig.Root;arm=rig.Arm;joint=root.DifferentName;bone=arm.Bone
        animator=rig.AnimationController.Animator
        local animation=Instance.new("Animation");animation.AnimationId="actor-test"
        track=animator:LoadAnimation(animation)
        track:Play(0,1,0);track.TimePosition=1
    "#,
    )
    .exec()
    .unwrap();
    complete(&lua, "actor-test", clip(4.));
    (lua, actor)
}
#[test]
fn actor_animation_batch_replays_and_uses_current_root_position() {
    let (lua, ctx) = setup();
    let (alua, actor) = actor_vm(&ctx);
    step(&alua, &actor, 0.);
    movement::flush_joint_poses(&alua, &actor).unwrap();
    lua.load("root.CFrame=CFrame.new(10,0,0)").exec().unwrap();
    let journal = actor.borrow().effects["mutations"]
        .as_array()
        .unwrap()
        .clone();
    let result =
        rust_host::actor_shadow::merge_actor_journal(&lua, &ctx, &actor, "worker", &journal)
            .unwrap();
    assert!(result.conflicts.is_empty(), "{result:?}");
    lua.load("assert(root.Position.X==10 and arm.Position.X==16 and bone.Transform.X==1)")
        .exec()
        .unwrap();
}
#[test]
fn actor_animation_stale_names_reject_and_restore_the_whole_batch() {
    let (lua, ctx) = setup();
    let (alua, actor) = actor_vm(&ctx);
    step(&alua, &actor, 0.);
    movement::flush_joint_poses(&alua, &actor).unwrap();
    lua.load("arm.Name='NewName'").exec().unwrap();
    let journal = actor.borrow().effects["mutations"]
        .as_array()
        .unwrap()
        .clone();
    let result =
        rust_host::actor_shadow::merge_actor_journal(&lua, &ctx, &actor, "worker", &journal)
            .unwrap();
    assert!(
        result
            .conflicts
            .iter()
            .any(|v| v == "joint_animation:stale_input"),
        "{result:?}"
    );
    for vm in [&lua, &alua] {
        vm.load("assert(joint.Transform.X==0 and bone.Transform.X==0 and arm.Position.X==4)")
            .exec()
            .unwrap();
    }
}
#[test]
fn destroyed_animation_target_rejects_the_batch_before_commit() {
    let (lua, ctx) = setup();
    let joint = world::instance_id(&lua.globals().get::<Value>("joint").unwrap()).unwrap();
    let bone = world::instance_id(&lua.globals().get::<Value>("bone").unwrap()).unwrap();
    lua.load("bone:Destroy()").exec().unwrap();
    let mut pose = identity();
    pose.position[0] = 5.;
    let err = movement::apply_animation_poses(&lua, &ctx, &[(joint, pose), (bone, identity())], &[])
        .unwrap_err();
    assert!(err.to_string().contains("pivot receiver is unavailable or destroyed"));
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    lua.load("assert(joint.Transform.X==0 and arm.Position.X==4)").exec().unwrap();
}

#[test]
fn duplicate_targets_are_rejected_before_any_transform_is_written() {
    let (lua, ctx) = setup();
    let joint = world::instance_id(&lua.globals().get::<Value>("joint").unwrap()).unwrap();
    let bone = world::instance_id(&lua.globals().get::<Value>("bone").unwrap()).unwrap();
    let mut pose = identity();
    pose.position[0] = 5.;
    for ids in [[&joint, &joint, &bone], [&joint, &bone, &joint], [&bone, &joint, &joint]] {
        let targets = ids.map(|id| (id.clone(), pose.clone()));
        let error = world::internal_frame(&ctx, || {
            movement::apply_animation_poses(&lua, &ctx, &targets, &[])
        }).unwrap_err();
        assert!(error.to_string().contains("duplicate animation target"));
        movement::flush_joint_poses(&lua, &ctx).unwrap();
        lua.load("assert(joint.Transform.X==0 and bone.Transform.X==0 and arm.Position.X==4)")
            .exec().unwrap();
    }
}

#[test]
fn malformed_target_cannot_partially_update_a_rig() {
    let (lua, ctx) = setup();
    let joint = world::instance_id(&lua.globals().get::<Value>("joint").unwrap()).unwrap();
    let bone = world::instance_id(&lua.globals().get::<Value>("bone").unwrap()).unwrap();
    let mut good = identity();
    good.position[0] = 5.;
    let mut bad = identity();
    bad.rotation = [f64::NAN; 9];
    assert!(
        movement::apply_animation_poses(&lua, &ctx, &[(joint, good), (bone, bad)], &[]).is_err()
    );
    lua.load("assert(joint.Transform.X==0 and bone.Transform.X==0)")
        .exec()
        .unwrap();
}
#[test]
fn natural_completion_restores_pose_and_rotations_remain_rigid() {
    let (lua, ctx) = setup();
    let mut data = clip(4.);
    data["keyframes"][1]["poses"][0]["rotation"] = json!([-1., 0., 0., 0., -1., 0., 0., 0., 1.]);
    complete(&lua, "test", data);
    lua.load("track:Play(0)").exec().unwrap();
    step(&lua, &ctx, 1.);
    lua.load("assert(math.abs(joint.Transform.RightVector.Y-1)<.001)")
        .exec()
        .unwrap();
    movement::flush_joint_poses(&lua, &ctx).unwrap();
    step(&lua, &ctx, 1.);
    lua.load("assert(not track.IsPlaying and joint.Transform==CFrame.new())")
        .exec()
        .unwrap();
}

#[test]
fn local_registration_validates_enum_types_and_does_not_request_network_assets() {
    let (lua, ctx) = setup();
    ctx.borrow_mut().effects.clear();
    lua.load(
        r#"
        local provider=game:GetService("KeyframeSequenceProvider")
        assert(not pcall(function() provider:RegisterKeyframeSequence(root) end))
        local sequence=Instance.new("KeyframeSequence")
        local key=Instance.new("Keyframe",sequence);key.Time=2
        local pose=Instance.new("Pose",key);pose.Name="Root"
        assert(pose.EasingStyle==Enum.PoseEasingStyle.Linear)
        assert(pose.EasingDirection==Enum.PoseEasingDirection.In)
        -- Roblox (checked with oc-luau): a new KeyframeSequence's Priority is Action.
        assert(sequence.Priority==Enum.AnimationPriority.Action)
        assert(not pcall(function() pose.EasingStyle=Enum.EasingStyle.Linear end))
        assert(not pcall(function() sequence.Priority=Enum.Material.Plastic end))
        local hash=provider:RegisterKeyframeSequence(sequence)
        local active=provider:RegisterActiveKeyframeSequence(sequence)
        assert(string.sub(hash,1,7)=="hash://" and string.sub(active,1,9)=="active://")
        local a=Instance.new("Animation");a.AnimationId=hash
        local t=animator:LoadAnimation(a);assert(t.Length==2)
        key.Time=9;assert(t.Length==2)
    "#,
    )
    .exec()
    .unwrap();
    assert!(ctx.borrow().effects.get("animation_requests").is_none());
}
#[test]
fn separate_animators_do_not_bind_identical_names_in_other_models() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load(
        r#"
        local copy=rig:Clone();copy.Name="Rig2";copy.Parent=workspace
        local animation=Instance.new("Animation");animation.AnimationId="second"
        other=copy.AnimationController.Animator:LoadAnimation(animation)
        track:Play(0,1,0);track.TimePosition=1
        other:Play(0,1,0);other.TimePosition=.5
    "#,
    )
    .exec()
    .unwrap();
    complete(&lua, "second", clip(12.));
    step(&lua, &ctx, 0.);
    lua.load("assert(joint.Transform.X==2 and workspace.Rig2.Root.DifferentName.Transform.X==3)")
        .exec()
        .unwrap();
}
#[test]
fn face_only_track_does_not_mask_scaled_joint_track_or_script_edits() {
    let (lua, ctx) = setup();
    let mut facial = clip(0.);
    for i in 0..2 {
        facial["keyframes"][i]["poses"] = json!([]);
        facial["keyframes"][i]["number_poses"] = json!([
            {"path":["Head","FaceControls","JawDrop"],"value":i,"weight":1.},
            {"path":["Head","FaceControls","JawLeft"],"value":0.,"weight":1.}
        ]);
    }
    complete(&lua, "test", facial);
    lua.load(r#"
        head = Instance.new("MeshPart",rig)
        head.Name="Head"
        face = Instance.new("FaceControls", head)
        rig:ScaleTo(2)
        other=load("body")
    "#).exec().unwrap();
    complete(&lua, "body", clip(4.));
    lua.load("track:Play(0); other:Play(0)").exec().unwrap();
    step(&lua, &ctx, 0.5);
    lua.load("assert(joint.Transform.X==2 and face.JawDrop==.25); face.JawLeft=1")
        .exec().unwrap();
    step(&lua, &ctx, 0.5);
    lua.load("assert(joint.Transform.X==4 and face.JawDrop==.5 and face.JawLeft==0)")
        .exec().unwrap();
    let store = ensure_store(&lua);
    let p = plan(&ctx, &store).unwrap();
    assert!(p.numbers.is_empty(), "the engine's own writes need no reread");
}

#[test]
fn scaling_ik_resizes_cached_rest_pose_and_refreshes_chain_length() {
    let (lua, ctx) = setup();
    lua.load(IK_RIG).exec().unwrap();
    lua.load("wrist.Transform=CFrame.new(.5,0,0);ik.Enabled=true").exec().unwrap();
    step(&lua, &ctx, 0.02);
    lua.load(r#"
        assert(math.abs(ik:GetChainLength()-7.5)<.001)
        assert(not pcall(function() rig:ScaleTo(1e38) end))
        assert(math.abs(ik:GetChainLength()-7.5)<.001)
        for i=1,10 do
            rig:ScaleTo(.7)
            rig:ScaleTo(1.3)
            rig:ScaleTo(1)
        end
        rig:ScaleTo(2)
        assert(math.abs(ik:GetChainLength()-15)<.001,tostring(ik:GetChainLength()))
        ik.Enabled=false
    "#).exec().unwrap();
    step(&lua, &ctx, 0.02);
    lua.load("assert(wrist.Transform==CFrame.new(1,0,0),tostring(wrist.Transform))").exec().unwrap();
}

#[test]
fn scaling_a_script_edit_to_the_previous_clip_value_does_not_reclaim_it() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load("track:Play(0,1,0);track.TimePosition=1").exec().unwrap();
    step(&lua, &ctx, 0.);
    lua.load(r#"
        assert(joint.Transform.X==2 and bone.Transform.X==1)
        joint.Transform=CFrame.new(1,0,0)
        assert(not pcall(function() rig:ScaleTo(1e38) end))
        assert(rig:GetScale()==1 and joint.Transform.X==1 and bone.Transform.X==1)
        rig:ScaleTo(2)
        assert(joint.Transform.X==2)
        rig:ScaleTo(.75)
        rig:ScaleTo(2)
        track:Stop(0)
    "#).exec().unwrap();
    step(&lua, &ctx, 0.);
    lua.load(r#"
        assert(joint.Transform.X==2,tostring(joint.Transform))
        assert(bone.Transform==CFrame.identity,tostring(bone.Transform))
    "#).exec().unwrap();
}

#[test]
fn scaling_then_stopping_before_the_next_step_releases_only_owned_poses() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load("track:Play(0,1,0);track.TimePosition=1").exec().unwrap();
    step(&lua, &ctx, 0.);
    lua.load(r#"
        rig:ScaleTo(2)
        assert(joint.Transform.X==4 and bone.Transform.X==2)
        track:Stop(0)
    "#).exec().unwrap();
    step(&lua, &ctx, 0.);
    lua.load(r#"
        assert(joint.Transform==CFrame.identity,tostring(joint.Transform))
        assert(bone.Transform==CFrame.identity,tostring(bone.Transform))
        track:Play(0,1,0);track.TimePosition=1
    "#).exec().unwrap();
    step(&lua, &ctx, 0.);
    lua.load(r#"
        joint.Transform=CFrame.new(10,0,0)
        rig:ScaleTo(3)
        bone.Transform=CFrame.new(11,0,0)
        track:Stop(0)
    "#).exec().unwrap();
    step(&lua, &ctx, 0.);
    lua.load("assert(joint.Transform.X==15 and bone.Transform.X==11)").exec().unwrap();
}

#[test]
fn playing_rig_rechecks_scale_after_edits_and_a_lost_log() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load("track:Play(0,1,0); track.TimePosition=1").exec().unwrap();
    for scale in [1, 2, 2, 3, 1] {
        if scale == 3 {
            // The previous cursor no longer describes this map.
            let replacement = ctx.borrow().nodes.clone();
            ctx.borrow_mut().nodes = replacement;
        }
        lua.load(format!("rig:ScaleTo({scale})")).exec().unwrap();
        step(&lua, &ctx, 0.);
        lua.load(format!("assert(joint.Transform.X == {} and bone.Transform.X == {scale})", 2 * scale))
            .exec().unwrap();
    }
}

#[test]
fn scaled_rigs_play_with_scaled_translations() {
    // Steal An Egg calls Model:ScaleTo on an animated rig: Roblox allows it (the Animator
    // has nothing to write) and scales the clip's translations by the model's scale.
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load("rig:ScaleTo(2); assert(rig:GetScale()==2); track:Play(0)").exec().unwrap();
    step(&lua, &ctx, 1.);
    lua.load("assert(math.abs(joint.Transform.X-4)<1e-5, tostring(joint.Transform)); assert(math.abs(bone.Transform.X-2)<1e-5)")
        .exec()
        .unwrap();
}
#[test]
fn rigs_stay_cached_while_other_models_change_and_follow_their_own_changes() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load("track:Play(0,1,0);track.TimePosition=1").exec().unwrap();
    step(&lua, &ctx, 0.);
    let builds = TEST_RIG_BUILDS.get();
    lua.load("other=Instance.new('Model',workspace);for i=1,5 do Instance.new('Part',other).Name='P'..i end;other.Name='Other';other:Destroy()")
        .exec()
        .unwrap();
    step(&lua, &ctx, 0.);
    assert_eq!(TEST_RIG_BUILDS.get(), builds, "a change in another model rebuilt the rig");
    lua.load("assert(joint.Transform.X==2)").exec().unwrap();
    // A joint and part built elsewhere are bound once they move into the rig.
    lua.load(
        "holder=Instance.new('Model',workspace);arm2=Instance.new('Part',holder);arm2.Name='Arm'
        joint2=Instance.new('Motor6D',holder);joint2.Part0=root;joint2.Part1=arm2",
    )
    .exec()
    .unwrap();
    step(&lua, &ctx, 0.);
    lua.load("assert(joint2.Transform.X==0);arm2.Parent=rig;joint2.Parent=root").exec().unwrap();
    step(&lua, &ctx, 0.);
    lua.load("assert(joint2.Transform.X==2)").exec().unwrap();
    // An ancestor leaving the Workspace takes the rig out.
    lua.load("folder=Instance.new('Folder',workspace);rig.Parent=folder").exec().unwrap();
    step(&lua, &ctx, 0.);
    let builds = TEST_RIG_BUILDS.get();
    lua.load("folder.Parent=nil").exec().unwrap();
    step(&lua, &ctx, 0.);
    assert!(TEST_RIG_BUILDS.get() > builds, "an ancestor leaving the Workspace kept the rig");
}

#[test]
fn a_joint_rebound_to_another_part_between_frames_is_followed_without_a_rebuild_elsewhere() {
    let (lua, ctx) = setup();
    complete(&lua, "test", clip(4.));
    lua.load("track:Play(0,1,0);track.TimePosition=1").exec().unwrap();
    for _ in 0..3 {
        step(&lua, &ctx, 0.);
    }
    lua.load("assert(joint.Transform.X==2)").exec().unwrap();
    // Part1 is a property, not a header: only the joint's own record changes.
    lua.load("leg=Instance.new('Part',rig);leg.Name='Leg';joint.Part1=leg;joint.Transform=CFrame.new()")
        .exec()
        .unwrap();
    step(&lua, &ctx, 0.);
    step(&lua, &ctx, 0.);
    lua.load("assert(joint.Transform.X==0, joint.Transform.X)").exec().unwrap();
    lua.load("joint.Part1=arm").exec().unwrap();
    step(&lua, &ctx, 0.);
    lua.load("assert(joint.Transform.X==2, joint.Transform.X)").exec().unwrap();
    lua.load("joint.Part0=nil;joint.Transform=CFrame.new()").exec().unwrap();
    step(&lua, &ctx, 0.);
    step(&lua, &ctx, 0.);
    lua.load("assert(joint.Transform.X==0, joint.Transform.X)").exec().unwrap();
}
