use super::*;
use crate::rust_host;

fn setup() -> (Lua, WorldRef, scheduler::SchedulerRef) {
    let lua = Lua::new();
    let world = Rc::new(RefCell::new(world::World::from_snapshot(&json!({"version":1,"sequence":0,
        "services":{"Workspace":"workspace"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"workspace","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}}
    ]}),None).unwrap()));
    let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &scheduler).unwrap();
    rust_host::install_bindings(&lua, &world).unwrap();
    (lua, world, scheduler)
}
fn run(lua: &Lua, scheduler: &scheduler::SchedulerRef) {
    scheduler::step(lua, scheduler, Instant::now(), Duration::from_secs(1));
    let errors = scheduler::drain_errors(scheduler);
    assert!(errors.is_empty(), "{errors:?}");
}
fn start(lua: &Lua, scheduler: &scheduler::SchedulerRef, source: &str) -> mlua::Thread {
    let thread = scheduler::enqueue(
        lua,
        lua.load(source).into_function().unwrap(),
        MultiValue::new(),
    )
    .unwrap();
    run(lua, scheduler);
    thread
}
fn finish(lua: &Lua, ctx: &WorldRef, scheduler: &scheduler::SchedulerRef) -> usize {
    for frame in 1..2000 {
        ctx.borrow_mut().effects.clear();
        step(lua).unwrap();
        {
            let effects = &ctx.borrow().effects;
            assert!(
                effects
                    .get("mutations")
                    .and_then(Json::as_array)
                    .map_or(0, Vec::len)
                    <= NODES_PER_FRAME
            );
            assert!(serde_json::to_vec(effects).unwrap().len() < BYTES_PER_FRAME);
        }
        run(lua, scheduler);
        if state(lua).borrow().pending.is_empty() {
            return frame;
        }
    }
    panic!("animation request did not finish");
}
fn fixture() -> Json {
    animation_codec::decode(include_bytes!(
        "../../../tests/fixtures/animations/two-keyframes.rbxmx"
    ))
    .unwrap()
}
fn complete(lua: &Lua, clip: Json) {
    complete_loaded_animation_requests(lua, &json!([{"reference":"asset","clip":clip}])).unwrap();
}

#[test]
fn connected_expression_inputs_drive_track_speed_and_reject_cycles() {
    let (lua, ctx, scheduler) = setup();
    start(&lua, &scheduler, r#"
        local provider=game:GetService("AnimationClipProvider")
        local g=Instance.new("AnimationGraphDefinition")
        g:SetAttribute("Rate",2)
        g:SetAttribute("Input",100)
        local function expression(text)
            local n=Instance.new("AnimationValueNodeDefinition",g)
            n.NodeType=Enum.AnimationValueNodeType.Expression
            n:SetAttribute("Expression",text)
            return Instance.new("AnimationValueOutputDefinition",n)
        end
        local function wire(parent,key,value)
            local w=Instance.new("ObjectValue",parent)
            w.Name,w.Value=key,value
            return w
        end
        local root=Instance.new("AnimationNodeDefinition",g)
        root.NodeType=Enum.AnimationNodeType.GraphOutput
        local clip=Instance.new("AnimationNodeDefinition",g)
        clip.NodeType=Enum.AnimationNodeType.ClipNode
        clip:SetAttribute("AnimationId","asset")
        wire(root,"Pose",clip)
        local result=expression("local x=Input.X; return if Enabled then x+x else 0")
        local vector=expression("Vector3.new(Rate/4,0,0)")
        local gate=expression("Rate>0")
        wire(result.Parent,"Input",vector)
        wire(result.Parent,"Enabled",gate)
        wire(clip,"Speed",result)
        local animator=Instance.new("Animator",Instance.new("AnimationController",workspace))
        local function load()
            local animation=Instance.new("Animation")
            animation.AnimationId=provider:RegisterAnimationClip(g)
            return animator:LoadAnimation(animation)
        end
        track=load()
        track:Play(0)
        wire(vector.Parent,"Rate",result)
        assert(not pcall(load),"cycle accepted")
        verified=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("verified").unwrap());
    complete(&lua,fixture());
    super::super::step(&lua,&ctx,0.125).unwrap();
    lua.load("assert(track.TimePosition==.125); track:SetParameter('Rate',4)").exec().unwrap();
    super::super::step(&lua,&ctx,0.125).unwrap();
    lua.load("assert(track.TimePosition==.375); track:SetParameter('Rate',-1)").exec().unwrap();
    super::super::step(&lua,&ctx,0.125).unwrap();
    lua.load("assert(track.TimePosition==.375)").exec().unwrap();
}

#[test]
fn speed_expression_follows_per_track_overrides_and_restores_defaults() {
    let (lua, ctx, scheduler) = setup();
    start(&lua, &scheduler, r#"
        local provider=game:GetService("AnimationClipProvider")
        local graph=Instance.new("AnimationGraphDefinition")
        graph:SetAttribute("MovementSpeed",1.5)
        graph:SetAttribute("MaxSpeed",4)
        local output=Instance.new("AnimationNodeDefinition",graph)
        output.NodeType=Enum.AnimationNodeType.GraphOutput
        local clip=Instance.new("AnimationNodeDefinition",graph)
        clip.Name,clip.NodeType="Source",Enum.AnimationNodeType.ClipNode
        clip:SetAttribute("AnimationId","asset")
        local pose=Instance.new("ObjectValue",output)
        pose.Name,pose.Value="Pose",clip
        local expr=Instance.new("AnimationValueNodeDefinition",graph)
        expr.Name,expr.NodeType="Rate",Enum.AnimationValueNodeType.Expression
        expr:SetAttribute("Expression","math.clamp((MovementSpeed + 0.5) / MaxSpeed, 0, 1)")
        local result=Instance.new("AnimationValueOutputDefinition",expr)
        result.Name="Result"
        local wire=Instance.new("ObjectValue",clip)
        wire.Name,wire.Value="Speed",result
        local id=provider:RegisterAnimationClip(graph)
        graph:Destroy()
        local copy=provider:GetAnimationClipAsync(id)
        assert(copy.Source.Speed.Value==copy.Rate.Result)
        assert(provider:RegisterAnimationClip(copy)==id)
        local a=Instance.new("Animation")
        a.AnimationId=id
        local animator=Instance.new("Animator",Instance.new("AnimationController",workspace))
        first,second=animator:LoadAnimation(a),animator:LoadAnimation(a)
        first:SetParameter("MovementSpeed",10)
        first:Play(0)
        second:Play(0)
    "#);
    finish(&lua,&ctx,&scheduler);
    complete(&lua,fixture());
    super::super::step(&lua,&ctx,0.125).unwrap();
    lua.load(r#"
        assert(first.TimePosition==.125 and second.TimePosition==.0625,
            tostring(first.TimePosition)..","..tostring(second.TimePosition))
        first:SetParameter("MovementSpeed",nil)
        second:SetParameter("MovementSpeed",-1)
    "#).exec().unwrap();
    super::super::step(&lua,&ctx,0.125).unwrap();
    lua.load("assert(first.TimePosition==.1875 and second.TimePosition==.0625)").exec().unwrap();
}

#[test]
fn graph_speed_chain_scales_clip_time_without_overwriting_track_speed() {
    let (lua, ctx, scheduler) = setup();
    start(&lua, &scheduler, r#"
        local provider=game:GetService("AnimationClipProvider")
        local seq=Instance.new("KeyframeSequence")
        for i=0,2 do
            local frame=Instance.new("Keyframe",seq)
            frame.Time=i*.5
            Instance.new("Pose",frame).Name="Root"
            if i==1 then Instance.new("KeyframeMarker",frame).Name="Beat" end
        end
        local graph=Instance.new("AnimationGraphDefinition")
        local function node(kind,source)
            local n=Instance.new("AnimationNodeDefinition",graph)
            n.NodeType=kind
            if source then
                local link=Instance.new("ObjectValue",n)
                link.Name,link.Value="Pose",source
            end
            return n
        end
        local types=Enum.AnimationNodeType
        local clip=node(types.ClipNode)
        clip:SetAttribute("AnimationId",provider:RegisterAnimationClip(seq))
        clip:SetAttribute("Speed",.5)
        local slow=node(types.SpeedNode,clip)
        slow:SetAttribute("Speed",.5)
        local fast=node(types.SpeedNode,slow)
        fast:SetAttribute("Speed",8)
        node(types.GraphOutput,fast)
        local animator=Instance.new("Animator",Instance.new("AnimationController",workspace))
        local function load()
            local a=Instance.new("Animation")
            a.AnimationId=provider:RegisterAnimationClip(graph)
            return animator:LoadAnimation(a)
        end
        track=load()
        hits=0
        track:GetMarkerReachedSignal("Beat"):Connect(function() hits+=1 end)
        track:Play(0,1,.5)
        slow:SetAttribute("Speed",0)
        paused=load()
        paused:Play(0)
        slow.Pose.Value=fast
        assert(not pcall(load),"cycle must not play")
    "#);
    super::super::step(&lua, &ctx, 0.25).unwrap();
    lua.load("assert(track.TimePosition==.25 and track.Speed==.5);track:AdjustSpeed(1)").exec().unwrap();
    super::super::step(&lua, &ctx, 0.25).unwrap();
    run(&lua,&scheduler);
    lua.load("assert(track.TimePosition==.75 and hits==1 and paused.TimePosition==0 and paused.IsPlaying)").exec().unwrap();
}

#[test]
fn graph_loads_source_asynchronously_without_overwriting_graph_settings() {
    let (lua, ctx, _) = setup();
    lua.load(r#"
        local provider=game:GetService("AnimationClipProvider")
        local graph=Instance.new("AnimationGraphDefinition")
        graph.Priority=Enum.AnimationPriority.Action3
        graph.Loop=true
        local output=Instance.new("AnimationNodeDefinition",graph)
        output.NodeType=Enum.AnimationNodeType.GraphOutput
        local source=Instance.new("AnimationNodeDefinition",graph)
        source.NodeType=Enum.AnimationNodeType.ClipNode
        source:SetAttribute("AnimationId","asset")
        local link=Instance.new("ObjectValue",output)
        link.Name,link.Value="Pose",source
        local a=Instance.new("Animation")
        a.AnimationId=provider:RegisterActiveAnimationClip(graph)
        local animator=Instance.new("Animator",Instance.new("AnimationController",workspace))
        track=animator:LoadAnimation(a)
        track:Play(0)
    "#).exec().unwrap();
    assert_eq!(ctx.borrow().effects["animation_requests"][0]["reference"], "asset");
    let mut clip=fixture();
    clip["looped"]=json!(false);
    clip["priority"]=json!(0);
    complete(&lua,clip);
    super::super::step(&lua, &ctx, 0.125).unwrap();
    lua.load(r#"
        assert(track.Looped and track.Priority==Enum.AnimationPriority.Action3)
        assert(track.Length>0 and math.abs(track.TimePosition-.125)<.001)
    "#).exec().unwrap();
}

#[test]
fn graph_output_plays_a_registered_clip_and_rebinds_copied_links() {
    let (lua, ctx, scheduler) = setup();
    start(&lua, &scheduler, r#"
        local provider=game:GetService("AnimationClipProvider")
        local seq=Instance.new("KeyframeSequence")
        for i=0,1 do
            local frame=Instance.new("Keyframe",seq)
            frame.Time=i
            frame.Name="Beat"..i
            Instance.new("Pose",frame).Name="Root"
        end
        local graph=Instance.new("AnimationGraphDefinition")
        graph.Priority=Enum.AnimationPriority.Action
        graph.Loop=false
        local output=Instance.new("AnimationNodeDefinition",graph)
        output.Name,output.NodeId,output.NodeType="Out","out",Enum.AnimationNodeType.GraphOutput
        local clip=Instance.new("AnimationNodeDefinition",graph)
        clip.Name,clip.NodeId,clip.NodeType="Source","src",Enum.AnimationNodeType.ClipNode
        clip:SetAttribute("AnimationId",provider:RegisterAnimationClip(seq))
        local link=Instance.new("ObjectValue",output)
        link.Name,link.Value="Pose",clip
        link:SetAttribute("Position",.75)
        local id=provider:RegisterAnimationClip(graph)
        graph:Destroy()
        local copy=provider:GetAnimationClipAsync(id)
        assert(copy.Out.Pose.Value==copy.Source and copy.Out.Pose:GetAttribute("Position")==.75)
        assert(provider:RegisterAnimationClip(copy)==id)
        local a=Instance.new("Animation")
        a.AnimationId=id
        local animator=Instance.new("Animator",Instance.new("AnimationController",workspace))
        track=animator:LoadAnimation(a)
        assert(track.Length==1 and track:GetTimeOfKeyframe("Beat1")==1)
        assert(track.Priority==Enum.AnimationPriority.Action and not track.Looped)
        track:Play(0)
    "#);
    finish(&lua, &ctx, &scheduler);
    lua.load("assert(track.IsPlaying)").exec().unwrap();
    super::super::step(&lua, &ctx, 0.25).unwrap();
    lua.load("assert(math.abs(track.TimePosition-.25)<.001)").exec().unwrap();
}

#[test]
fn priority_select_nested_condition_round_trips_with_local_references() {
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local provider=game:GetService("AnimationClipProvider")
        local graph=Instance.new("AnimationGraphDefinition")
        local select=Instance.new("AnimationNodeDefinition",graph)
        select.Name,select.NodeType="Choose",Enum.AnimationNodeType.PrioritySelectNode
        select:AddInputPin("Jump")
        local clip=Instance.new("AnimationNodeDefinition",graph)
        clip.Name,clip.NodeType="Motion",Enum.AnimationNodeType.ClipNode
        local expr=Instance.new("AnimationValueNodeDefinition",graph)
        expr.Name,expr.NodeType="Enabled",Enum.AnimationValueNodeType.Expression
        expr:SetAttribute("Expression","true")
        local value=Instance.new("AnimationValueOutputDefinition",expr)
        value.Name="Result"
        local input=Instance.new("ObjectValue",select)
        input.Name,input.Value="Jump",clip
        local trigger=Instance.new("ObjectValue",input)
        trigger.Name,trigger.Value="Trigger",value
        local id=provider:RegisterAnimationClip(graph)
        graph:Destroy()
        local copy=provider:GetAnimationClipAsync(id)
        assert(copy.Choose.Jump.Value==copy.Motion)
        assert(copy.Choose.Jump.Trigger.Value==copy.Enabled.Result)
        assert(provider:RegisterAnimationClip(copy)==id)
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn graph_value_nodes_keep_interleaved_wires_and_forward_references() {
    let (lua, ctx, scheduler) = setup();
    start(&lua, &scheduler, r#"
        local provider=game:GetService("AnimationClipProvider")
        local graph=Instance.new("AnimationGraphDefinition")
        local function node(name)
            local n=Instance.new("AnimationValueNodeDefinition",graph)
            n.Name=name
            return n
        end
        local function child(n,name,output)
            local c=Instance.new(output and "AnimationValueOutputDefinition" or "ObjectValue",n)
            c.Name=name
            return c
        end
        local a,b=node("First"),node("Second")
        local x=child(a,"X")
        local out=child(a,"Result",true)
        local y=child(a,"Y")
        local other=child(a,"Other",true)
        child(b,"Input").Value=other
        x.Value=child(b,"Output",true)
        y.Value=out
        local id=provider:RegisterAnimationClip(graph)
        graph:Destroy()
        local copy=provider:GetAnimationClipAsync(id)
        local first,second=copy.First,copy.Second
        local children=first:GetChildren()
        assert(children[1]==first.X and children[2]==first.Result)
        assert(children[3]==first.Y and children[4]==first.Other)
        assert(second:GetChildren()[1]==second.Input)
        assert(first.X.Value==second.Output and first.Y.Value==first.Result)
        assert(second.Input.Value==first.Other)
        assert(provider:RegisterAnimationClip(copy)==id)
        first.Y:Destroy()
        child(first,"Y").Value=first.Result
        assert(provider:RegisterAnimationClip(copy)~=id)
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn graph_rig_roundtrip_keeps_joint_data_and_wire_indices() {
    let (lua, ctx, scheduler) = setup();
    start(&lua, &scheduler, r#"
        local provider=game:GetService("AnimationClipProvider")
        local g=Instance.new("AnimationGraphDefinition")
        local output=Instance.new("AnimationNodeDefinition",g)
        output.NodeType=Enum.AnimationNodeType.GraphOutput
        local rig=Instance.new("AnimationRigData",g)
        rig.Name="Skeleton"
        rig:SetAttribute("Version",3)
        local model=Instance.new("Model")
        local root=Instance.new("Bone",model)
        root.Name="Root"
        local tip=Instance.new("Bone",root)
        tip.Name="Tip"
        tip.Transform=CFrame.new(1,2,3)
        assert(rig:LoadFromModel(model))
        local clip=Instance.new("AnimationNodeDefinition",g)
        clip.NodeType=Enum.AnimationNodeType.ClipNode
        clip:SetAttribute("AnimationId","Run")
        local wire=Instance.new("ObjectValue",output)
        wire.Name,wire.Value="Pose",clip
        local id=provider:RegisterAnimationClip(g)
        tip.Name="Edited"
        assert(rig:LoadFromModel(model) and provider:RegisterAnimationClip(g)~=id)
        g:Destroy()
        local copy=provider:GetAnimationClipAsync(id)
        local out,data,source=unpack(copy:GetChildren())
        assert(out.Pose.Value==source and source:GetAttribute("AnimationId")=="Run")
        assert(data.Name=="Skeleton" and data:GetAttribute("Version")==3)
        assert(table.concat(data:GetNames(),",")=="Root,Tip" and data:GetParents()[2]==1)
        assert(data:GetTransforms()[2]==tip.Transform)
        assert(provider:RegisterAnimationClip(copy)==id)
        assert(data:LoadFromModel(model))
        local again=provider:GetAnimationClipAsync(id)
        assert(again.Skeleton:GetNames()[2]=="Tip")
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn graph_nodes_preserve_order_attributes_and_independent_pin_lists() {
    let (lua, ctx, scheduler) = setup();
    start(&lua, &scheduler, r#"
        local provider=game:GetService("AnimationClipProvider")
        local graph=Instance.new("AnimationGraphDefinition")
        graph:SetAttribute("Speed",4)
        local blend=Instance.new("AnimationNodeDefinition",graph)
        blend.NodeId,blend.Name="blend","Movement"
        blend.NodeType=Enum.AnimationNodeType.Blend1DNode
        blend:SetOrderedInputPinNames({"Walk","Run"})
        blend:SetAttribute("Threshold",.5)
        local param=Instance.new("AnimationValueNodeDefinition",graph)
        param.Name,param.NodeId="Rate","rate"
        param:SetAttribute("Parameter","Speed")
        local id=provider:RegisterAnimationClip(graph)
        local clone=graph:Clone()
        assert(table.concat(clone.Movement:GetOrderedInputPinNames(),",")=="Walk,Run")
        assert(provider:RegisterAnimationClip(clone)==id)
        clone.Movement:AddInputPin("Sprint")
        assert(#blend:GetOrderedInputPinNames()==2)
        blend:RemoveInputPin("Run")
        assert(table.concat(clone.Movement:GetOrderedInputPinNames(),",")=="Walk,Run,Sprint")
        clone:Destroy()
        assert(provider:RegisterAnimationClip(graph)~=id)
        graph:Destroy()
        local copy=provider:GetAnimationClipAsync(id)
        local a,b=unpack(copy:GetChildren())
        assert(a.Name=="Movement" and a.NodeId=="blend" and a.NodeType==Enum.AnimationNodeType.Blend1DNode)
        assert(a:GetAttribute("Threshold")==.5 and copy:GetAttribute("Speed")==4)
        assert(b.Name=="Rate" and b.NodeId=="rate" and b:GetAttribute("Parameter")=="Speed")
        assert(table.concat(a:GetOrderedInputPinNames(),",")=="Walk,Run")
        assert(provider:RegisterAnimationClip(copy)==id)
        a:RemoveInputPin("Run")
        local other=provider:GetAnimationClipAsync(id)
        assert(#other.Movement:GetOrderedInputPinNames()==2)
        completed=true
    "#);
    finish(&lua, &ctx, &scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn locally_registered_graph_copies_are_editable_and_do_not_request_assets() {
    let (lua, ctx, scheduler) = setup();
    start(&lua, &scheduler, r#"
        local provider = game:GetService("AnimationClipProvider")
        local graph = Instance.new("AnimationGraphDefinition")
        graph.Name, graph.Loop, graph.Priority = "Movement", false, Enum.AnimationPriority.Movement
        graph:SetAttribute("Direction", Vector3.yAxis)
        graph:SetAttribute("Speed", 3)
        local id = provider:RegisterAnimationClip(graph)
        graph:Destroy()
        local first = provider:GetAnimationClipAsync(id)
        assert(first:IsA("AnimationGraphDefinition") and first.Parent == nil)
        assert(first.Name == "Movement" and not first.Loop and first.Priority == Enum.AnimationPriority.Movement)
        assert(first:GetAttribute("Direction") == Vector3.yAxis)
        first:SetAttribute("Speed", 8)
        local second = provider:GetAnimationClipAsync(id)
        assert(first ~= second and second:GetAttribute("Speed") == 3)
        assert(provider:RegisterAnimationClip(first) ~= id)
        assert(not pcall(function()
            game:GetService("KeyframeSequenceProvider"):GetKeyframeSequenceAsync(id)
        end))
        completed = true
    "#);
    assert!(ctx.borrow().effects.get("animation_requests").is_none());
    finish(&lua, &ctx, &scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn imported_quaternion_rotation_drives_evaluator_and_editable_curve() {
    check_imported_rotation(-0.70710677, -0.70710677, std::f64::consts::FRAC_PI_2);
    check_imported_rotation(-1., 0., std::f64::consts::PI);
}

fn check_imported_rotation(end_y: f32, end_w: f32, angle: f64) {
    use base64::Engine;
    let mut bytes=vec![1,0,0,0,2,0,0,0];
    for (y,w) in [(0f32,1f32),(end_y,end_w)] {
        bytes.push(13);
        for v in [0.,y,0.,w,0.,0.] { bytes.extend(v.to_le_bytes()); }
    }
    for word in [1u32,2,0,2400] { bytes.extend(word.to_le_bytes()); }
    let encoded=base64::engine::general_purpose::STANDARD.encode(bytes);
    let mut typed=vec![2,0,0,0,2,0,0,0];
    for value in [2f64,6.] {
        typed.extend([2,3,9,0,0,0,6]);
        typed.extend(value.to_le_bytes());
        typed.extend(4f32.to_le_bytes());
        typed.extend(4f32.to_le_bytes());
    }
    for word in [1u32,2,0,2400] { typed.extend(word.to_le_bytes()); }
    let typed=base64::engine::general_purpose::STANDARD.encode(typed);
    let xml=format!(r#"<roblox version="4">
        <Item class="CurveAnimation" referent="a"><Properties><string name="Name">Turn</string></Properties>
        <Item class="ValueCurve" referent="v"><Properties><string name="Name">Gain</string>
        <BinaryString name="ValuesAndTimes">{typed}</BinaryString></Properties></Item>
        <Item class="Folder" referent="b"><Properties><string name="Name">Root</string></Properties>
        <Item class="RotationCurve" referent="c"><Properties><string name="Name">Rotation</string>
        <BinaryString name="ValuesAndTimes">{encoded}</BinaryString></Properties></Item></Item></Item></roblox>"#);
    let (clip,_)=animation_codec::decode_packed(xml.as_bytes()).unwrap();
    let (lua,ctx,scheduler)=setup();
    lua.globals().set("expectedAngle",angle).unwrap();
    start(&lua,&scheduler,r#"
        local provider=game:GetService("AnimationClipProvider")
        local copy=provider:GetAnimationClipAsync("asset")
        local rot=copy.Root.Rotation
        assert(copy.Gain.ValueType=="number" and copy.Gain:GetValueAtTime(.25)==3)
        assert(copy.Gain:GetKeyAtIndex(1).RightTangent==4)
        assert(rot.Length==2 and copy.Length==1)
        local ev=provider:GetClipEvaluatorAsync("asset")
        local function check(frame,t)
            local expected=CFrame.Angles(0,t*expectedAngle,0)
            assert((frame.LookVector-expected.LookVector).Magnitude<.00001)
        end
        check(rot:GetValueAtTime(.37),.37)
        rot:SetKeys({})
        check(ev:Sample(.37).Root,.37)
        local seq=game:GetService("KeyframeSequenceProvider"):GetKeyframeSequenceAsync("asset")
        check(seq:GetKeyframes()[16].Root.CFrame,.5)
        completed=true
    "#);
    complete(&lua,clip);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn imported_marker_and_value_edits_stay_on_the_matching_motion_tick() {
    use base64::Engine;
    let mut marker = vec![2,0,0,0,1,0,0,0];
    marker.extend(b"beat\0");
    for word in [1u32,1,640] { marker.extend(word.to_le_bytes()); }
    let mut typed = vec![2,0,0,0,2,0,0,0];
    for value in [1f64,2.] {
        typed.extend([1,0,9,0,0,0,6]);
        typed.extend(value.to_le_bytes());
        typed.extend([0;8]);
    }
    for word in [1u32,2,0,640] { typed.extend(word.to_le_bytes()); }
    let mut motion = vec![2,0,0,0,2,0,0,0];
    for value in [0f32,1.] {
        motion.extend([0,0]);
        motion.extend(value.to_le_bytes());
        motion.extend([0;8]);
    }
    for word in [1u32,2,0,640] { motion.extend(word.to_le_bytes()); }
    let encode = base64::engine::general_purpose::STANDARD;
    let xml = format!(r#"<roblox version="4"><Item class="CurveAnimation" referent="a">
        <Item class="MarkerCurve" referent="b"><Properties><string name="Name">Cue</string>
        <BinaryString name="ValuesAndTimes">{}</BinaryString></Properties></Item>
        <Item class="ValueCurve" referent="v"><Properties><string name="Name">Gain</string>
        <BinaryString name="ValuesAndTimes">{}</BinaryString></Properties></Item>
        <Item class="Folder" referent="c"><Properties><string name="Name">Root</string></Properties>
        <Item class="Vector3Curve" referent="d"><Properties><string name="Name">Position</string></Properties>
        <Item class="FloatCurve" referent="e"><Properties><string name="Name">X</string>
        <BinaryString name="ValuesAndTimes">{}</BinaryString></Properties></Item></Item></Item>
        </Item></roblox>"#, encode.encode(marker), encode.encode(typed), encode.encode(motion));
    let (clip,_)=animation_codec::decode_packed(xml.as_bytes()).unwrap();
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local provider=game:GetService("AnimationClipProvider")
        local copy=provider:GetAnimationClipAsync("asset")
        local cue=copy.Cue
        local result=cue:InsertMarkerAtTime(cue:GetMarkerAtIndex(1).Time,"edited")
        assert(not result[1] and cue.Length==1)
        local gain=copy.Gain
        local key=gain:GetKeyAtIndex(2)
        key.Time=key.Time
        key.Value=3
        assert(not gain:InsertKey(key)[1])
        gain:SetKeys(gain:GetKeys())
        assert(gain.Length==2 and gain:GetValueAtTime(key.Time)==3)
        local id=provider:RegisterAnimationClip(copy)
        local frames=game:GetService("KeyframeSequenceProvider"):GetKeyframeSequenceAsync(id):GetKeyframes()
        assert(#frames==2,tostring(#frames))
        assert(frames[2].Root.CFrame.X==1 and frames[2].Cue.Value=="edited")
        completed=true
    "#);
    complete(&lua,clip);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn imported_marker_curves_drive_track_events_and_editable_keys() {
    use base64::Engine;
    let mut bytes = vec![2,0,0,0, 2,0,0,0];
    bytes.extend(b"left\0right\0");
    for word in [1u32,2,600,2400] { bytes.extend(word.to_le_bytes()); }
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    let xml = format!(r#"<roblox version="4">
        <Item class="CurveAnimation" referent="a"><Properties><string name="Name">Steps</string></Properties>
        <Item class="Folder" referent="b"><Properties><string name="Name">Events</string></Properties>
        <Item class="MarkerCurve" referent="c"><Properties><string name="Name">Foot</string>
        <BinaryString name="ValuesAndTimes">{encoded}</BinaryString></Properties></Item></Item></Item></roblox>"#);
    let (clip,_)=animation_codec::decode_packed(xml.as_bytes()).unwrap();
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local provider=game:GetService("AnimationClipProvider")
        local copy=provider:GetAnimationClipAsync("asset")
        local foot=copy.Events.Foot
        assert(copy:IsA("CurveAnimation") and foot.Length==2 and copy.Length==1)
        assert(foot:GetMarkerAtIndex(1).Time==.25 and foot:GetMarkerAtIndex(2).Value=="right")
        foot:InsertMarkerAtTime(.25,"edited")
        local seq=game:GetService("KeyframeSequenceProvider"):GetKeyframeSequenceAsync("asset")
        assert(seq:GetKeyframes()[2].Foot.Value=="left")
        local animator=Instance.new("Animator",Instance.new("AnimationController",workspace))
        local a=Instance.new("Animation")
        a.AnimationId="asset"
        track=animator:LoadAnimation(a)
        hits={}
        track:GetMarkerReachedSignal("Foot"):Connect(function(v) table.insert(hits,v) end)
        track:Play(0)
    "#);
    complete(&lua,clip);
    finish(&lua,&ctx,&scheduler);
    super::super::step(&lua,&ctx,0.25).unwrap();
    run(&lua,&scheduler);
    lua.load("assert(#hits==1 and hits[1]=='left')").exec().unwrap();
}

#[test]
fn imported_curve_asset_preserves_authored_steps_and_editable_keys() {
    use base64::Engine;
    let mut bytes = Vec::new();
    for word in [2u32,2] { bytes.extend(word.to_le_bytes()); }
    for value in [0_f32,1.] {
        bytes.extend([0,0]);
        bytes.extend(value.to_le_bytes());
        bytes.extend([0;8]);
    }
    for word in [1u32,2,0,2400] {bytes.extend(word.to_le_bytes());}
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    let xml = format!(r#"<roblox version="4">
        <Item class="CurveAnimation" referent="a"><Properties><string name="Name">Move</string></Properties>
        <Item class="AnimationRigData" referent="rig"><Properties><string name="Name">Skeleton</string>
        <BinaryString name="Generic">gAD9</BinaryString></Properties></Item>
        <Item class="Folder" referent="torso"><Properties><string name="Name">Torso</string></Properties>
        <Item class="Folder" referent="guideface"><Properties><string name="Name">FaceControls</string></Properties>
        <Item class="FloatCurve" referent="jaw"><Properties><string name="Name">JawDrop</string>
        <BinaryString name="ValuesAndTimes">{encoded}</BinaryString></Properties></Item></Item></Item>
        <Item class="Folder" referent="b"><Properties><string name="Name">Head</string></Properties>
        <Item class="IntValue" referent="note"><Properties><string name="Name">Null</string></Properties>
        <Item class="FloatCurve" referent="unused"><Properties><string name="Name">X</string></Properties></Item>
        </Item>
        <Item class="Vector3Curve" referent="guide"><Properties><string name="Name">Guide</string></Properties>
        <Item class="FloatCurve" referent="aux"><Properties><string name="Name">Y</string>
        <BinaryString name="ValuesAndTimes">{encoded}</BinaryString></Properties></Item></Item>
        <Item class="Vector3Curve" referent="c"><Properties><string name="Name">Position</string></Properties>
        <Item class="FloatCurve" referent="d"><Properties><string name="Name">X</string>
        <BinaryString name="ValuesAndTimes">{encoded}</BinaryString></Properties></Item>
        </Item></Item></Item></roblox>"#);
    let (packed,size)=animation_codec::decode_packed(xml.as_bytes()).unwrap();
    let plain=animation_codec::decode(xml.as_bytes()).unwrap();
    assert_eq!(size,serde_json::to_vec(&plain).unwrap().len());
    for clip in [plain,packed] {
        let (lua,ctx,scheduler)=setup();
        start(&lua,&scheduler,r#"
            local provider=game:GetService("AnimationClipProvider")
            local ev=provider:GetClipEvaluatorAsync("asset")
            assert(ev:Sample(.999).Head.X==0 and ev:Sample(1).Head.X==1)
            assert(ev:Sample(1).Head.Y==0)
            local copy=provider:GetAnimationClipAsync("asset")
            assert(copy:IsA("CurveAnimation") and copy.Name=="Move")
            assert(ev:Sample(1).JawDrop==nil)
            assert(copy.Torso.FaceControls.JawDrop:GetValueAtTime(1)==1)
            assert(copy.Head.Guide:Y():GetValueAtTime(1)==1)
            assert(copy.Head.Position:Y().Length==0)
            assert(copy.Skeleton:IsA("AnimationRigData"))
            local seq=game:GetService("KeyframeSequenceProvider"):GetKeyframeSequenceAsync("asset")
            assert(seq.Skeleton:IsA("AnimationRigData"))
            local x=copy.Head.Position:X()
            assert(x.Length==2 and x:GetValueAtTime(.999)==0)
            x:SetKeys({})
            assert(ev:Sample(1).Head.X==1)
            completed=true
        "#);
        complete(&lua,clip);
        finish(&lua,&ctx,&scheduler);
        assert!(lua.globals().get::<bool>("completed").unwrap());
        let ids=ctx.borrow().nodes.class_ids("AnimationRigData");
        assert_eq!(ids.len(),2);
        for id in ids {
            assert_eq!(world::get_property(&ctx,&id,"Generic").unwrap(),json!({"$bytes_hex":"8000fd"}));
        }
    }
}

#[test]
fn curve_evaluator_preserves_steps_and_cubic_motion_between_preview_frames() {
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local provider=game:GetService("AnimationClipProvider")
        local clip=Instance.new("CurveAnimation")
        local head=Instance.new("Folder",clip)
        head.Name="Head"
        local pos=Instance.new("Vector3Curve",head)
        pos.Name="Position"
        local function stepped(axis)
            axis:SetKeys({FloatCurveKey.new(0,0,Enum.KeyInterpolationMode.Constant),
                FloatCurveKey.new(1,1)})
        end
        stepped(pos:X())
        pos:Y():SetKeys({FloatCurveKey.new(0,0),FloatCurveKey.new(1,10)})
        local face=Instance.new("Folder",head)
        face.Name="FaceControls"
        local jaw=Instance.new("FloatCurve",face)
        jaw.Name="JawDrop"
        stepped(jaw)
        local id=provider:RegisterAnimationClip(clip)
        local expected=pos:Y():GetValueAtTime(1/60)
        clip:Destroy()
        local ev=provider:GetClipEvaluatorAsync(id)
        local before=ev:Sample(.999)
        assert(before.Head.X==0 and before.JawDrop==0, tostring(before.Head.X))
        assert(ev:Sample(1).Head.X==1 and ev:Sample(1).JawDrop==1)
        assert(math.abs(ev:Sample(1/60).Head.Y-expected)<1e-6)
        local seq=game:GetService("KeyframeSequenceProvider"):GetKeyframeSequenceAsync(id)
        local replay=provider:GetClipEvaluatorAsync(provider:RegisterAnimationClip(seq))
        local held=replay:Sample(.999)
        assert(held.Head.X==0,"early step: "..tostring(held.Head.X))
        assert(held.Head.Y>9.99 and held.JawDrop==0)
        assert(replay:Sample(1).Head.X==1)
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn editable_pose_values_survive_playback_normalization() {
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local provider=game:GetService("AnimationClipProvider")
        local seq=Instance.new("KeyframeSequence")
        for i=1,2 do
            local f=Instance.new("Keyframe",seq)
            f.Name="Frame"..i
            for j=1,2 do
                local p=Instance.new("Pose",f)
                p.Name="Root"
                p.CFrame=CFrame.new(i,j,0, 1,0,0, 0,1,0, 0,0,1.001+i*j/1000)
                p.Weight=i+j
            end
        end
        local hash=provider:RegisterAnimationClip(seq)
        local copy=provider:GetAnimationClipAsync(hash)
        for i=1,2 do
            local original=seq["Frame"..i]:GetPoses()
            for j,p in copy["Frame"..i]:GetPoses() do
                assert(p.CFrame==original[j].CFrame,"edited rotation changed")
                assert(p.Weight==original[j].Weight,"edited weight changed")
            end
        end
        assert(provider:RegisterAnimationClip(copy)==hash)
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn only_face_folders_drive_numeric_channels_and_only_pose_chains_drive_joints() {
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local provider=game:GetService("AnimationClipProvider")
        local seq=Instance.new("KeyframeSequence")
        local f=Instance.new("Keyframe",seq)
        local head=Instance.new("Pose",f)
        head.Name="Head"
        for i,class in {"Folder","Pose"} do
            local face=Instance.new(class,head)
            face.Name="FaceControls"
            local jaw=Instance.new("NumberPose",face)
            jaw.Name="JawDrop"
            jaw.Value=i/4
            local tip=Instance.new("Pose",jaw)
            tip.Name="Tip"
            tip.CFrame=CFrame.new(i,0,0)
            tip.Weight=0.5
            tip:SetAttribute("Index",i)
        end
        collisionId=provider:RegisterAnimationClip(seq)
        local copy=provider:GetAnimationClipAsync(collisionId)
        for i,face in copy:GetKeyframes()[1].Head:GetChildren() do
            local jaw=face.JawDrop
            assert(jaw.Value==i/4 and jaw.Tip.CFrame.X==i and jaw.Tip.Weight==0.5)
            assert(jaw.Tip:GetAttribute("Index")==i)
        end
        assert(provider:RegisterAnimationClip(copy)==collisionId)
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
    let id=lua.globals().get::<String>("collisionId").unwrap();
    let store=ensure_store(&lua);
    let clip=&store.animation_clips[&id];
    let poses=clip.poses();
    assert_eq!(poses.numbers.len(),1);
    assert_eq!(clip.sample_number(0,&poses.numbers[0],0.).unwrap().0,0.25);
    assert_eq!(poses.channels.len(),2);
}

#[test]
fn nested_number_poses_survive_local_clip_registration() {
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local provider=game:GetService("AnimationClipProvider")
        local seq=Instance.new("KeyframeSequence")
        local frame=Instance.new("Keyframe",seq)
        local head=Instance.new("Pose",frame)
        head.Name="Head"
        local face=Instance.new("Folder",head)
        face.Name="FaceControls"
        local jaw=Instance.new("NumberPose",face)
        jaw.Name="JawDrop"
        jaw.Value=0.25
        for i,parent in {frame,jaw} do
            local n=Instance.new("NumberPose",parent)
            n.Name="Custom"
            n.Value=i/4
            n.Weight=0.75
            n.EasingStyle=Enum.PoseEasingStyle.Constant
            n:SetAttribute("Index",i)
            local p=Instance.new("Pose",n)
            p.Name="Tip"
            p.CFrame=CFrame.new(i,0,0)
        end
        local id=provider:RegisterAnimationClip(seq)
        frame.Custom.Value=0
        assert(provider:RegisterAnimationClip(seq)~=id)
        seq:Destroy()
        local copy=provider:GetAnimationClipAsync(id)
        local f=copy:GetKeyframes()[1]
        local j=f.Head.FaceControls.JawDrop
        assert(j.Value==0.25)
        for i,parent in {f,j} do
            local n=parent.Custom
            assert(n:IsA("NumberPose") and n.Value==i/4 and n.Weight==0.75)
            assert(n.EasingStyle==Enum.PoseEasingStyle.Constant and n:GetAttribute("Index")==i)
            assert(n.Tip.CFrame==CFrame.new(i,0,0))
        end
        assert(provider:RegisterAnimationClip(copy)==id)
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn local_facial_branches_keep_parents_empty_folders_and_sibling_order() {
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local provider=game:GetService("AnimationClipProvider")
        local seq=Instance.new("KeyframeSequence")
        local f=Instance.new("Keyframe",seq)
        for i=1,2 do
            local head=Instance.new("Pose",f)
            head.Name="Head"
            local face=Instance.new("Folder",head)
            face.Name="FaceControls"
            face:SetAttribute("Index",i)
            for j=1,2 do
                local jaw=Instance.new("NumberPose",face)
                jaw.Name="JawDrop"
                jaw.Value=(i*2+j)/8
                jaw:SetAttribute("Row",i*10+j)
            end
            Instance.new("Pose",head).Name="FaceControls"
            Instance.new("Folder",head).Name="FaceControls"
            Instance.new("KeyframeMarker",f).Name="Step"
        end
        local hash=provider:RegisterAnimationClip(seq)
        seq:Destroy()
        local copy=provider:GetAnimationClipAsync(hash)
        local nodes=copy:GetKeyframes()[1]:GetChildren()
        assert(#nodes==4)
        for i=1,2 do
            assert(nodes[i*2].Name=="Step")
            local children=nodes[i*2-1]:GetChildren()
            assert(#children==3 and children[2]:IsA("Pose"))
            assert(children[1]:GetAttribute("Index")==i)
            assert(children[3]:IsA("Folder") and #children[3]:GetChildren()==0)
            local jaws=children[1]:GetChildren()
            assert(#jaws==2)
            for j,jaw in jaws do
                assert(jaw.Value==(i*2+j)/8 and jaw:GetAttribute("Row")==i*10+j)
            end
        end
        assert(provider:RegisterAnimationClip(copy)==hash)
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn local_pose_order_and_repeated_branches_survive_registration() {
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local provider=game:GetService("AnimationClipProvider")
        local seq=Instance.new("KeyframeSequence")
        for i=1,2 do
            local f=Instance.new("Keyframe",seq)
            f.Name="Frame"..i
            for j,name in {"Z","A","Z"} do
                local p=Instance.new("Pose",f)
                p.Name=name
                p.CFrame=CFrame.new(i,j,0)
                p:SetAttribute("Index",j)
                local child=Instance.new("Pose",p)
                child.Name="Child"
                child.Weight=j/4
            end
        end
        local hash=provider:RegisterAnimationClip(seq)
        seq:Destroy()
        local copy=provider:GetAnimationClipAsync(hash)
        for i=1,2 do
            local poses=copy["Frame"..i]:GetPoses()
            assert(#poses==3,"missing repeated branch")
            for j,name in {"Z","A","Z"} do
                local p=poses[j]
                assert(p.Name==name and p:GetAttribute("Index")==j)
                assert(p.CFrame.Position==Vector3.new(i,j,0))
                assert(#p:GetSubPoses()==1 and p.Child.Weight==j/4)
            end
        end
        assert(provider:RegisterAnimationClip(copy)==hash)
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn sequence_attributes_follow_frames_paths_and_marker_indices() {
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local provider=game:GetService("AnimationClipProvider")
        local seq=Instance.new("KeyframeSequence")
        seq:SetAttribute("Take",3)
        for i,time in {2,0,0} do
            local frame=Instance.new("Keyframe",seq)
            frame.Name="Frame"..i
            frame.Time=time
            frame:SetAttribute("Index",i)
            local head=Instance.new("Pose",frame)
            head.Name="Head"
            head:SetAttribute("Weight",i)
            local folder=Instance.new("Folder",head)
            folder.Name="FaceControls"
            folder:SetAttribute("Locked",false)
            local jaw=Instance.new("NumberPose",folder)
            jaw.Name="JawDrop"
            jaw:SetAttribute("Scale",Vector3.new(i,0,0))
            for j=1,2 do
                local marker=Instance.new("KeyframeMarker",frame)
                marker.Name="Step"
                marker:SetAttribute("Foot",i*10+j)
            end
        end
        local hash=provider:RegisterAnimationClip(seq)
        seq.Frame2.Head:SetAttribute("Weight",99)
        assert(hash~=provider:RegisterAnimationClip(seq),"pose metadata missing")
        seq:Destroy()
        local copy=provider:GetAnimationClipAsync(hash)
        assert(copy:GetAttribute("Take")==3)
        for i=1,3 do
            local f=copy["Frame"..i]
            assert(f:GetAttribute("Index")==i and f.Head:GetAttribute("Weight")==i)
            assert(f.Head.FaceControls:GetAttribute("Locked")==false)
            assert(f.Head.FaceControls.JawDrop:GetAttribute("Scale").X==i)
            for j,m in f:GetMarkers() do assert(m:GetAttribute("Foot")==i*10+j) end
        end
        assert(provider:RegisterAnimationClip(copy)==hash)
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn curve_preview_attributes_are_snapshotted_and_isolated() {
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local provider=game:GetService("AnimationClipProvider")
        local clip=Instance.new("CurveAnimation")
        local folder=Instance.new("Folder",clip)
        folder.Name="Arm"
        local pos=Instance.new("Vector3Curve",folder)
        pos.Name="Position"
        local x=pos:X()
        x:InsertKey(FloatCurveKey.new(1,2))
        local bare=provider:RegisterAnimationClip(clip)
        clip:SetAttribute("Take",3)
        folder:SetAttribute("Offset",Vector3.new(1,2,3))
        pos:SetAttribute("Locked",false)
        x:SetAttribute("Unit","stud")
        local id=provider:RegisterAnimationClip(clip)
        assert(id~=bare,"metadata missing from clip identity")
        clip:Destroy()
        local copy=provider:GetAnimationClipAsync(id)
        assert(copy:GetAttribute("Take")==3)
        assert(copy.Arm:GetAttribute("Offset")==Vector3.new(1,2,3))
        assert(copy.Arm.Position:GetAttribute("Locked")==false)
        assert(copy.Arm.Position:X():GetAttribute("Unit")=="stud")
        assert(provider:RegisterAnimationClip(copy)==id)
        copy.Arm.Position:X():SetAttribute("Unit","changed")
        assert(provider:GetAnimationClipAsync(id).Arm.Position:X():GetAttribute("Unit")=="stud")
        assert(provider:GetAnimationClipAsync(bare):GetAttribute("Take")==nil)
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn stepped_joints_and_facial_keys_hold_through_intervening_events() {
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local provider=game:GetService("AnimationClipProvider")
        local clip=Instance.new("CurveAnimation")
        local head=Instance.new("Folder",clip)
        head.Name="Head"
        local pos=Instance.new("Vector3Curve",head)
        pos.Name="Position"
        local face=Instance.new("Folder",head)
        face.Name="FaceControls"
        local jaw=Instance.new("FloatCurve",face)
        jaw.Name="JawDrop"
        local hold=Enum.KeyInterpolationMode.Constant
        for _,axis in {pos:X(),jaw} do
            axis:SetKeys({FloatCurveKey.new(0,0,hold),FloatCurveKey.new(60,1)})
        end
        local rotation=Instance.new("RotationCurve",head)
        rotation.Name="Rotation"
        rotation:SetKeys({RotationCurveKey.new(0,CFrame.identity,hold),
            RotationCurveKey.new(60,CFrame.Angles(0,1,0))})
        local marker=Instance.new("MarkerCurve",clip)
        marker.Name="Cue"
        marker:InsertMarkerAtTime(20,"hold")
        local id=provider:RegisterAnimationClip(clip)
        local seq=game:GetService("KeyframeSequenceProvider"):GetKeyframeSequenceAsync(id)
        local frames=seq:GetKeyframes()
        assert(#frames==3 and frames[2].Cue.Value=="hold",tostring(#frames))
        for i=1,2 do
            local h=frames[i].Head
            assert(h.EasingStyle==Enum.PoseEasingStyle.Constant)
            assert(h.FaceControls.JawDrop.EasingStyle==Enum.PoseEasingStyle.Constant)
        end
        local replay=provider:GetClipEvaluatorAsync(provider:RegisterAnimationClip(seq))
        local before=replay:Sample(59.99)
        assert(before.Head.X==0 and before.JawDrop==0 and before.Head.LookVector.X==0)
        assert(replay:Sample(60).Head.X==1 and replay:Sample(60).JawDrop==1)
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn stationary_segments_keep_tangent_motion_and_events_inside_holds() {
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local clip=Instance.new("CurveAnimation")
        local root=Instance.new("Folder",clip)
        root.Name="Root"
        local pos=Instance.new("Vector3Curve",root)
        pos.Name="Position"
        local bend=FloatCurveKey.new(60,1)
        bend.RightTangent=4
        pos:X():SetKeys({FloatCurveKey.new(0,0),FloatCurveKey.new(1,1),bend,FloatCurveKey.new(61,1)})
        local rot=Instance.new("RotationCurve",root)
        rot.Name="Rotation"
        rot:SetKeys({RotationCurveKey.new(0,CFrame.identity),RotationCurveKey.new(61,CFrame.identity)})
        local cue=Instance.new("MarkerCurve",clip)
        cue.Name="Cue"
        cue:InsertMarkerAtTime(30,"hold")
        local id=game:GetService("AnimationClipProvider"):RegisterAnimationClip(clip)
        local seq=game:GetService("KeyframeSequenceProvider"):GetKeyframeSequenceAsync(id)
        local frames=seq:GetKeyframes()
        assert(#frames==63,tostring(#frames))
        assert(frames[32].Cue.Value=="hold" and frames[32].Root.CFrame.X==1)
        assert(frames[48].Time==60.5 and frames[48].Root.CFrame.X==1.5)
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn separate_motion_windows_skip_idle_frames_but_keep_early_and_gap_events() {
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local clip=Instance.new("CurveAnimation")
        local root=Instance.new("Folder",clip)
        root.Name="Root"
        local pos=Instance.new("Vector3Curve",root)
        pos.Name="Position"
        local linear=Enum.KeyInterpolationMode.Linear
        pos:X():SetKeys({FloatCurveKey.new(10,1,linear),FloatCurveKey.new(11,3)})
        pos:Y():SetKeys({FloatCurveKey.new(60,4,linear),FloatCurveKey.new(61,6)})
        pos:Z():InsertKey(FloatCurveKey.new(0,7))
        local cue=Instance.new("MarkerCurve",clip)
        cue.Name="Cue"
        cue:InsertMarkerAtTime(2,"early")
        cue:InsertMarkerAtTime(30,"gap")
        local id=game:GetService("AnimationClipProvider"):RegisterAnimationClip(clip)
        local seq=game:GetService("KeyframeSequenceProvider"):GetKeyframeSequenceAsync(id)
        local frames=seq:GetKeyframes()
        assert(#frames==65,tostring(#frames))
        assert(frames[2].Cue.Value=="early" and frames[2].Root.CFrame.X==1)
        assert(frames[18].Time==10.5 and frames[18].Root.CFrame.X==2)
        assert(frames[34].Cue.Value=="gap" and frames[34].Root.CFrame.Position==Vector3.new(3,4,7))
        assert(frames[50].Time==60.5 and frames[50].Root.CFrame.Y==5)
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn simultaneous_markers_keep_tree_order_across_registration() {
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local clip=Instance.new("CurveAnimation")
        local function cue(parent,value)
            local m=Instance.new("MarkerCurve",parent)
            m.Name="Cue"
            m:InsertMarkerAtTime(.5,value)
        end
        local left=Instance.new("Folder",clip)
        left.Name="Left"
        cue(left,"first")
        cue(Instance.new("Folder",left),"nested")
        cue(left,"third")
        cue(clip,"root")
        cue(Instance.new("Folder",clip),"last")
        local provider=game:GetService("AnimationClipProvider")
        for pass=1,2 do
            local id=provider:RegisterAnimationClip(clip)
            local seq=game:GetService("KeyframeSequenceProvider"):GetKeyframeSequenceAsync(id)
            local events=seq:GetKeyframes()[2]:GetMarkers()
            assert(#events==5)
            for i,value in {"first","nested","third","root","last"} do
                assert(events[i].Value==value,events[i].Value)
            end
            clip=provider:GetAnimationClipAsync(id)
        end
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn late_markers_keep_exact_times_without_padding_registered_animation() {
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local clip=Instance.new("CurveAnimation")
        local root=Instance.new("Folder",clip)
        root.Name="Root"
        local pos=Instance.new("Vector3Curve",root)
        pos.Name="Position"
        pos:X():SetKeys({FloatCurveKey.new(0,0),FloatCurveKey.new(1,2)})
        local cue=Instance.new("MarkerCurve",clip)
        cue.Name="Cue"
        cue:InsertMarkerAtTime(3.125,"hold")
        cue:InsertMarkerAtTime(60,"end")
        local id=game:GetService("AnimationClipProvider"):RegisterAnimationClip(clip)
        local seq=game:GetService("KeyframeSequenceProvider"):GetKeyframeSequenceAsync(id)
        local frames=seq:GetKeyframes()
        assert(seq.Length==60 and #frames==33,tostring(#frames))
        assert(frames[31].Time==1 and frames[32].Time==3.125 and frames[32].Cue.Value=="hold")
        assert(frames[33].Time==60 and frames[33].Cue.Value=="end" and frames[33].Root.CFrame.X==2)
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn auxiliary_keys_extend_registered_duration_without_creating_joints() {
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local provider=game:GetService("AnimationClipProvider")
        local clip=Instance.new("CurveAnimation")
        local gain=Instance.new("ValueCurve",clip)
        gain.Name="Gain"
        gain:InsertKeyValue(3,42)
        local only=provider:RegisterAnimationClip(clip)
        local root=Instance.new("Folder",clip)
        root.Name="Root"
        local pos=Instance.new("Vector3Curve",root)
        pos.Name="Position"
        pos:X():InsertKey(FloatCurveKey.new(1,7))
        local mixed=provider:RegisterAnimationClip(clip)
        clip:Destroy()
        for _,id in {only,mixed} do
            local copy=provider:GetAnimationClipAsync(id)
            assert(copy.Length==3 and copy.Gain:GetValueAtTime(3)==42)
            local seq=game:GetService("KeyframeSequenceProvider"):GetKeyframeSequenceAsync(id)
            local frames=seq:GetKeyframes()
            local last=frames[#frames]
            assert(seq.Length==3 and last.Time==3 and #last:GetMarkers()==0)
            if id==only then
                assert(#frames==2 and #last:GetPoses()==0)
            else
                assert(#last:GetPoses()==1 and last.Root.CFrame.X==7)
            end
        end
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn local_preroll_shapes_initial_pose_without_moving_markers_to_zero() {
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local provider=game:GetService("AnimationClipProvider")
        local clip=Instance.new("CurveAnimation")
        local root=Instance.new("Folder",clip)
        root.Name="Root"
        local pos=Instance.new("Vector3Curve",root)
        pos.Name="Position"
        local linear=Enum.KeyInterpolationMode.Linear
        pos:X():SetKeys({FloatCurveKey.new(-1,2,linear), FloatCurveKey.new(1,6)})
        local rot=Instance.new("RotationCurve",root)
        rot.Name="Rotation"
        rot:SetKeys({RotationCurveKey.new(-1,CFrame.identity,linear),
            RotationCurveKey.new(1,CFrame.Angles(0,math.pi/2,0))})
        local step=Instance.new("MarkerCurve",clip)
        step.Name="Step"
        step:InsertMarkerAtTime(-.5,"before")
        step:InsertMarkerAtTime(0,"start")
        local id=provider:RegisterAnimationClip(clip)
        local copy=provider:GetAnimationClipAsync(id)
        assert(copy.Length==1 and copy.Step:GetMarkerAtIndex(1).Time==-.5)
        assert(copy.Root.Position:X():GetKeyAtIndex(1).Time==-1)
        assert(copy.Root.Rotation:GetKeyAtIndex(1).Time==-1)
        local first=game:GetService("KeyframeSequenceProvider"):GetKeyframeSequenceAsync(id):GetKeyframes()[1]
        assert(first.Time==0 and #first:GetMarkers()==1 and first.Step.Value=="start")
        local live=provider:GetClipEvaluatorAsync(id):Sample(0).Root
        for _,frame in {first.Root.CFrame,live} do
            assert(frame.X==4 and math.abs(frame.LookVector.X+math.sqrt(.5))<1e-5)
        end
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn dense_local_curves_keep_exact_keys_and_marker_times_when_preview_is_thinned() {
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local provider=game:GetService("AnimationClipProvider")
        local clip=Instance.new("CurveAnimation")
        local function leaf(parent, create)
            for i=1,32 do
                if create then Instance.new("Folder",parent).Name="Joint"..i end
                parent=parent["Joint"..i]
            end
            return parent
        end
        local pos=Instance.new("Vector3Curve",leaf(clip,true))
        pos.Name="Position"
        local keys={}
        for i=0,2048 do
            keys[i+1]=FloatCurveKey.new(i/256,i%2,Enum.KeyInterpolationMode.Constant)
        end
        pos:X():SetKeys(keys)
        for _,name in {"Left","Right"} do
            local marker=Instance.new("MarkerCurve",clip)
            marker.Name=name
            marker:InsertMarkerAtTime(1/512,"step")
        end
        denseId=provider:RegisterAnimationClip(clip)
        clip:Destroy()
        local copy=provider:GetAnimationClipAsync(denseId)
        assert(leaf(copy,false).Position:X().Length==2049)
        local ev=provider:GetClipEvaluatorAsync(denseId)
        assert(ev:Sample(1/256).Joint32.X==1 and ev:Sample(2/256).Joint32.X==0)
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
    let id=lua.globals().get::<String>("denseId").unwrap();
    let store=ensure_store(&lua);
    let frames=store.animation_clips[&id].keyframes();
    assert!(frames.len()*33+3<=65_536);
    assert_eq!(frames.first().unwrap().time,0.);
    assert_eq!(frames.last().unwrap().time,8.);
    let step=frames.iter().find(|f|f.time==1./512.).unwrap();
    assert_eq!(step.markers().len(),2);
}

#[test]
fn local_curve_registration_snapshots_motion_and_markers() {
    let (lua,ctx,scheduler)=setup();
    start(&lua,&scheduler,r#"
        local provider=game:GetService("AnimationClipProvider")
        local clip=Instance.new("CurveAnimation")
        clip.Name="Reach"
        clip.Loop=false
        local root=Instance.new("Folder",clip)
        root.Name="Root"
        local pos=Instance.new("Vector3Curve",root)
        pos.Name="Position"
        local x=pos:X()
        x:SetKeys({FloatCurveKey.new(0,1,Enum.KeyInterpolationMode.Linear),FloatCurveKey.new(1,5)})
        local rot=Instance.new("RotationCurve",root)
        rot.Name="Rotation"
        rot:SetKeys({RotationCurveKey.new(0,CFrame.identity,Enum.KeyInterpolationMode.Linear),
            RotationCurveKey.new(1,CFrame.Angles(0,math.pi/2,0))})
        local marker=Instance.new("MarkerCurve",clip)
        marker.Name="Step"
        marker:InsertMarkerAtTime(.5,"left")
        local head=Instance.new("Folder",root)
        head.Name="Head"
        local angles=Instance.new("EulerRotationCurve",head)
        angles.Name="Rotation"
        angles.RotationOrder=Enum.RotationOrder.YXZ
        angles:X():InsertKey(FloatCurveKey.new(0,.4))
        angles:Y():InsertKey(FloatCurveKey.new(0,.3))
        local expected=angles:GetRotationAtTime(.5)
        local face=Instance.new("Folder",head)
        face.Name="FaceControls"
        local jaw=Instance.new("FloatCurve",face)
        jaw.Name="JawDrop"
        jaw:InsertKey(FloatCurveKey.new(.5,.75))
        assert(not pcall(function() game:GetService("KeyframeSequenceProvider"):RegisterKeyframeSequence(clip) end))
        local linear=provider:RegisterAnimationClip(clip)
        local a,b=FloatCurveKey.new(0,1),FloatCurveKey.new(1,5)
        a.RightTangent=4
        b.LeftTangent=4
        x:SetKeys({a,b})
        local hash=provider:RegisterAnimationClip(clip)
        assert(hash~=linear and hash==provider:RegisterAnimationClip(clip))
        x:InsertKey(FloatCurveKey.new(.5,9))
        local active=provider:RegisterActiveAnimationClip(clip)
        clip:Destroy()
        for _,id in {hash,active} do
            local editable=provider:GetAnimationClipAsync(id)
            assert(editable:IsA("CurveAnimation") and editable.Length==1 and not editable.Loop)
            local axis=editable.Root.Position:X()
            assert(axis:GetKeyAtIndex(1).RightTangent==4)
            assert(axis:GetValueAtTime(.5)==(if id==hash then 3 else 9))
            assert(editable.Root.Head.Rotation.RotationOrder==Enum.RotationOrder.YXZ)
            assert(editable.Step:GetMarkerAtIndex(1).Value=="left")
            axis:SetKeys({})
            local again=provider:GetAnimationClipAsync(id)
            assert(again.Root.Position:X().Length==(if id==hash then 2 else 3))
            local copy=game:GetService("KeyframeSequenceProvider"):GetKeyframeSequenceAsync(id)
            assert(copy.Name=="Reach" and not copy.Loop and copy.Length==1)
            local mid=copy:GetKeyframes()[16]
            assert(mid.Time==.5 and mid.Root.CFrame.X==(if id==hash then 3 else 9))
            assert(math.abs(mid.Root.CFrame.LookVector.X+math.sqrt(.5))<.0001)
            assert(mid.Step.Value=="left")
            assert((mid.Root.Head.CFrame.LookVector-expected.LookVector).Magnitude<.00001)
            assert(mid.Root.Head.FaceControls.JawDrop.Value==.75)
        end
        completed=true
    "#);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn providers_return_independent_editable_trees_and_register_edits() {
    let (lua, ctx, scheduler) = setup();
    start(
        &lua,
        &scheduler,
        r#"
        local provider=game:GetService("AnimationClipProvider")
        local original=provider:GetAnimationClipAsync("asset")
        assert(original.Parent==nil and original:IsA("KeyframeSequence"))
        assert(original.Priority==Enum.AnimationPriority.Movement and original.Loop)
        local frames=original:GetKeyframes()
        assert(#frames==2 and frames[2].Time==2 and original.Length==2)
        local arm=frames[2]:GetPoses()[1]:GetSubPoses()[1]
        assert(arm.CFrame.X==4 and arm:GetSubPoses()[1].CFrame.X==2)
        assert(frames[2]:GetMarkers()[1].Value=="right")
        arm.CFrame=CFrame.new(9,0,0); arm.MaskWeight=0.25
        arm.EasingStyle=Enum.PoseEasingStyle.Cubic
        original.AuthoredHipHeight=2.5; original.Name="Edited"
        frames[2].Time=3
        assert(original.Length==3)
        local hash=provider:RegisterAnimationClip(original)
        assert(hash:sub(1,7)=="hash://")
        local copy=game:GetService("KeyframeSequenceProvider"):GetKeyframeSequenceAsync(hash)
        assert(copy.Name=="Edited" and copy.AuthoredHipHeight==2.5 and copy.Length==3)
        local pose=copy:GetKeyframes()[2]:GetPoses()[1]:GetSubPoses()[1]
        assert(pose.CFrame.X==9 and pose.MaskWeight==0.25 and pose.EasingStyle==Enum.PoseEasingStyle.Cubic)
        copy:Destroy()
        local again=provider:GetAnimationClipAsync("asset")
        assert(again~=original and again:GetKeyframes()[2].Root.Arm.CFrame.X==4)
        completed=true
    "#,
    );
    assert_eq!(
        ctx.borrow().effects["animation_requests"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    complete(&lua, fixture());
    finish(&lua, &ctx, &scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn child_methods_filter_direct_children_and_keep_removed_nodes_alive() {
    let (lua, _, _) = setup();
    lua.load(
        r#"
        local s=Instance.new("KeyframeSequence")
        local k=Instance.new("Keyframe");s:AddKeyframe(k)
        local folder=Instance.new("Folder");s:AddKeyframe(folder)
        assert(folder.Parent==s and #s:GetKeyframes()==1)
        local nested=Instance.new("Keyframe",folder)
        assert(#s:GetKeyframes()==1)
        local p=Instance.new("Pose");k:AddPose(p)
        local child=Instance.new("Pose");p:AddSubPose(child)
        local m=Instance.new("KeyframeMarker");k:AddMarker(m)
        assert(#k:GetPoses()==1 and #k:GetMarkers()==1 and #p:GetSubPoses()==1)
        p:RemoveSubPose(child);k:RemoveMarker(m);k:RemovePose(p);s:RemoveKeyframe(k)
        assert(child.Parent==nil and m.Parent==nil and p.Parent==nil and k.Parent==nil)
        s:AddKeyframe(k);k:AddPose(p);p:AddSubPose(child)
        assert(#k:GetPoses()==1 and child.Parent==p)
        assert(not pcall(function() k:AddPose({}) end))
        assert(not pcall(function() child:AddSubPose(p) end))
        assert(not pcall(function() s:RemoveKeyframe(nil) end))
        m:Destroy();assert(not pcall(function() k:AddMarker(m) end))
    "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn equal_time_body_keys_survive_preview_roundtrip() {
    let (lua, ctx, scheduler) = setup();
    start(&lua, &scheduler, r#"
        local provider = game:GetService("AnimationClipProvider")
        local seq = Instance.new("KeyframeSequence")
        for i = 1, 3 do
            local key = Instance.new("Keyframe", seq)
            key.Name = "Pose"..i
            key.Time = 1
            local root = Instance.new("Pose", key)
            root.Name = "Root"
            root.CFrame = CFrame.new(i, 0, 0)
            local arm = Instance.new("Pose", root)
            arm.Name = "Arm"
            arm.CFrame = CFrame.new(0, i*2, 0)
            arm.Weight = i/4
        end
        local id = provider:RegisterActiveAnimationClip(seq)
        seq:Destroy()
        local preview = provider:GetAnimationClipAsync(id)
        assert(#preview:GetKeyframes() == 3)
        for i = 1, 3 do
            local key = preview["Pose"..i]
            assert(key.Time == 1 and key.Root.CFrame.X == i)
            assert(key.Root.Arm.CFrame.Y == i*2 and key.Root.Arm.Weight == i/4)
        end
        completed = true
    "#);
    finish(&lua, &ctx, &scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn sparse_facial_tracks_rebuild_shared_zero_weight_parents_per_frame() {
    let (lua, ctx, scheduler) = setup();
    let mut clip = fixture();
    for (i, frame) in clip["keyframes"].as_array_mut().unwrap().iter_mut().enumerate() {
        frame["poses"] = if i == 0 {
            json!([{"path":["Root"],"position":[2,0,0],"rotation":[1,0,0,0,1,0,0,0,1],"weight":0.5}])
        } else { json!([]) };
        frame["number_poses"] = json!([
            {"path":["Root","Head","FaceControls","JawDrop"],"value":0.25},
            {"path":["Root","Head","FaceControls","LeftEyeClosed"],"value":0.75}
        ]);
    }
    start(&lua, &scheduler, r#"
        local provider=game:GetService("AnimationClipProvider")
        local function check(sequence)
            local frames=sequence:GetKeyframes()
            assert(#frames==2)
            for i,frame in frames do
                assert(#frame:GetPoses()==1 and #frame.Root:GetSubPoses()==1)
                assert(frame.Root.Weight==(if i==1 then .5 else 0))
                assert(frame.Root.CFrame.X==(if i==1 then 2 else 0))
                local head=frame.Root.Head
                assert(head.Weight==0 and #head:GetChildren()==1)
                local face=head.FaceControls
                assert(face:IsA("Folder") and #face:GetChildren()==2)
                assert(face.JawDrop.Value==.25 and face.LeftEyeClosed.Value==.75)
            end
        end
        local seq=provider:GetAnimationClipAsync("asset")
        check(seq)
        local jaw=seq:GetKeyframes()[1].Root.Head.FaceControls.JawDrop
        local note=Instance.new("StringValue",jaw)
        local preview=provider:GetAnimationClipAsync(provider:RegisterActiveAnimationClip(seq))
        check(preview)
        assert(#preview:GetKeyframes()[1].Root.Head.FaceControls.JawDrop:GetChildren()==0)
        assert(note.Parent==jaw)
        completed=true
    "#);
    complete(&lua, clip);
    finish(&lua, &ctx, &scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn facial_folder_does_not_merge_with_a_same_named_body_pose() {
    let (lua, ctx, scheduler) = setup();
    let mut clip = fixture();
    clip["keyframes"][0]["poses"] = json!([{
        "path":["Head","FaceControls"],"position":[3,0,0],"rotation":[1,0,0,0,1,0,0,0,1]
    }]);
    clip["keyframes"][0]["number_poses"] = json!([
        {"path":["Head","FaceControls","JawDrop"],"value":0.5}
    ]);
    start(&lua, &scheduler, r#"
        local provider = game:GetService("AnimationClipProvider")
        local function check(seq)
            local head = seq:GetKeyframes()[1].Head
            local body = head:FindFirstChildOfClass("Pose")
            local folder = head:FindFirstChildOfClass("Folder")
            assert(body and body.Name == "FaceControls" and body.CFrame.X == 3)
            assert(folder and folder.Name == "FaceControls" and folder.JawDrop.Value == .5)
            assert(#body:GetChildren() == 0 and #head:GetChildren() == 2)
        end
        local seq = provider:GetAnimationClipAsync("asset")
        check(seq)
        check(provider:GetAnimationClipAsync(provider:RegisterActiveAnimationClip(seq)))
        completed = true
    "#);
    complete(&lua, clip);
    finish(&lua, &ctx, &scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn authored_rig_survives_local_preview_roundtrip() {
    let (lua, ctx, scheduler) = setup();
    start(&lua, &scheduler, r#"
        local provider=game:GetService("AnimationClipProvider")
        local seq=Instance.new("KeyframeSequence")
        Instance.new("Keyframe",seq)
        local rig=Instance.new("AnimationRigData",seq)
        rig.Name="Skeleton"
        local model=Instance.new("Model")
        local a,b,c=Instance.new("Part",model),Instance.new("Part",model),Instance.new("Part",model)
        b.Name,c.Name="Torso","Head"
        local neck=Instance.new("Motor6D",model)
        neck.Name,neck.Part0,neck.Part1="Neck",b,c
        neck.C0=CFrame.new(0,1,2)*CFrame.Angles(0,.4,0)
        neck.C1=CFrame.new(0,-1,0)
        neck.Transform=CFrame.new(.5,0,0)
        local root=Instance.new("Motor6D",model)
        root.Part0,root.Part1=a,b
        assert(rig:LoadFromModel(model))
        local hash=provider:RegisterAnimationClip(seq)
        local curve=Instance.new("CurveAnimation")
        local marker=Instance.new("MarkerCurve",curve)
        marker:InsertMarkerAtTime(.5,"step")
        rig.Parent=curve
        local curveHash=provider:RegisterAnimationClip(curve)
        rig.Parent=seq
        curve:Destroy()
        c.Name="Changed"
        assert(rig:LoadFromModel(model))
        assert(provider:RegisterAnimationClip(seq)~=hash,"rig change ignored")
        seq:Destroy()
        local copy=provider:GetAnimationClipAsync(hash)
        local data=copy.Skeleton
        assert(table.concat(data:GetNames(),",")=="Torso,Head")
        assert(table.concat(data:GetParents(),",")=="0,1")
        assert(data:GetLabels()[2]==Enum.RigLabel.Neck)
        assert(data:GetPreTransforms()[2]==neck.C0)
        assert(data:GetPostTransforms()[2]==neck.C1:Inverse())
        assert(data:GetTransforms()[2]==neck.Transform)
        assert(provider:RegisterAnimationClip(copy)==hash)
        local editable=provider:GetAnimationClipAsync(curveHash)
        assert(editable:IsA("CurveAnimation"))
        assert(table.concat(editable.Skeleton:GetNames(),",")=="Torso,Head")
        assert(editable.Skeleton:GetTransforms()[2]==neck.Transform)
        assert(provider:RegisterAnimationClip(editable)==curveHash)
        completed=true
    "#);
    finish(&lua, &ctx, &scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn auxiliary_facial_and_binary_rig_data_survive_retrieval_and_registration() {
    let (lua, ctx, scheduler) = setup();
    let mut clip = fixture();
    clip["keyframes"][0]["poses"]
        .as_array_mut()
        .unwrap()
        .push(json!({"path":["Head"],"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}));
    clip["keyframes"][0]["number_poses"] = json!([{"path":["Head","FaceControls","Smile"],"value":0.75,"weight":0.5,"easing_style":2,"easing_direction":1}]);
    clip["rig_data"] = json!([{"name":"RigBytes","fields":{"name":{"bytes_hex":"00ff7f"},"transform":{"bytes_hex":"010002"}},"interpreted":false}]);
    clip["rig_data"][0]["fields"]["Generic"] = json!({"bytes_hex":"8000fd"});
    start(
        &lua,
        &scheduler,
        r#"
        local p=game:GetService("AnimationClipProvider")
        local s=p:GetAnimationClipAsync("asset")
        local b=s.RigBytes
        -- Roblox (checked with oc-luau): AnimationRigData's fields are not scriptable,
        -- so a script reads them through gethiddenproperty; `b.name` is b.Name and
        -- `b.transform` is no member.
        assert(b.name=="RigBytes" and not pcall(function() return b.transform end))
        assert(gethiddenproperty(b,"name")==string.char(0,255,127) and gethiddenproperty(b,"transform")==string.char(1,0,2))
        local n=s:GetKeyframes()[1].Head.FaceControls.Smile
        assert(n:IsA("NumberPose") and n.Value==0.75 and n.Weight==0.5)
        n.Value=0.25
        local copy=p:GetAnimationClipAsync(p:RegisterActiveAnimationClip(s))
        assert(gethiddenproperty(copy.RigBytes,"Generic")==string.char(128,0,253))
        assert(gethiddenproperty(copy.RigBytes,"name")==gethiddenproperty(b,"name"))
        assert(copy:GetKeyframes()[1].Head.FaceControls.Smile.Value==0.25)
        completed=true
    "#,
    );
    complete(&lua, clip);
    finish(&lua, &ctx, &scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

fn large_clip(frames: usize) -> Json {
    let mut clip = fixture();
    let template = clip["keyframes"][0].clone();
    clip["keyframes"] = Json::Array(
        (0..frames)
            .map(|i| {
                let mut frame = template.clone();
                frame["time"] = json!(i);
                frame
            })
            .collect(),
    );
    clip["length"] = json!(frames - 1);
    clip
}
#[test]
fn large_result_is_built_across_bounded_frames() {
    let (lua, ctx, scheduler) = setup();
    start(
        &lua,
        &scheduler,
        r#"result=game:GetService("AnimationClipProvider"):GetAnimationClipAsync("asset");assert(#result:GetKeyframes()==400)"#,
    );
    complete(&lua, large_clip(400));
    assert!(finish(&lua, &ctx, &scheduler) > 10);
    assert!(lua.globals().get::<Value>("result").unwrap().is_userdata());
}
#[test]
fn cancelled_graph_fetch_cleans_up_nodes_across_frame_boundaries() {
    let (lua, ctx, scheduler) = setup();
    let thread = start(&lua, &scheduler, r#"
        local provider=game:GetService("AnimationClipProvider")
        local graph=Instance.new("AnimationGraphDefinition")
        for i=1,150 do
            local n=Instance.new("AnimationNodeDefinition",graph)
            n.NodeId=tostring(i)
            n.NodeType=Enum.AnimationNodeType.SpeedNode
        end
        local id=provider:RegisterActiveAnimationClip(graph)
        graph:Destroy()
        provider:GetAnimationClipAsync(id)
        escaped=true
    "#);
    ctx.borrow_mut().effects.clear();
    step(&lua).unwrap();
    let created = match state(&lua).borrow().pending[0].builder.as_ref().unwrap() {
        Builder::Graph(_, ids, ..) => ids.clone(),
        Builder::Timeline(_) => panic!("expected graph"),
    };
    assert!((2..=NODES_PER_FRAME).contains(&created.len()));
    lua.globals().set("pending", thread).unwrap();
    lua.load("task.cancel(pending)").exec().unwrap();
    finish(&lua, &ctx, &scheduler);
    assert!(lua.globals().get::<Value>("escaped").unwrap().is_nil());
    assert!(created.iter().all(|id| !ctx.borrow().nodes.is_live(id)));
}

#[test]
fn cancelled_request_destroys_partial_tree_without_resuming_the_script() {
    let (lua, ctx, scheduler) = setup();
    let thread = start(
        &lua,
        &scheduler,
        r#"game:GetService("AnimationClipProvider"):GetAnimationClipAsync("asset");escaped=true"#,
    );
    complete(&lua, large_clip(400));
    ctx.borrow_mut().effects.clear();
    step(&lua).unwrap();
    let created = match state(&lua).borrow().pending[0].builder.as_ref().unwrap() {
        Builder::Timeline(tree) => tree.created.clone(),
        Builder::Graph(..) => panic!("expected timeline"),
    };
    assert!(!created.is_empty());
    lua.globals().set("pending", thread).unwrap();
    lua.load("task.cancel(pending)").exec().unwrap();
    finish(&lua, &ctx, &scheduler);
    assert!(lua.globals().get::<Value>("escaped").unwrap().is_nil());
    assert!(created
        .iter()
        .all(|id| ctx.borrow().nodes.get(id).unwrap().destroyed));
}
#[test]
fn failures_and_timeouts_are_catchable_and_late_results_do_not_resume_twice() {
    let (lua, ctx, scheduler) = setup();
    start(
        &lua,
        &scheduler,
        r#"ok,reason=pcall(function() return game:GetService("AnimationClipProvider"):GetAnimationClipAsync("asset") end)"#,
    );
    complete_loaded_animation_requests(
        &lua,
        &json!([{"reference":"asset","error":"animation_download_failed"}]),
    )
    .unwrap();
    finish(&lua, &ctx, &scheduler);
    lua.load("assert(not ok and string.find(reason,'animation_download_failed'))")
        .exec()
        .unwrap();
    assert_eq!(
        ctx.borrow()
            .nodes
            .values()
            .filter(|n| n.class_name == "KeyframeSequence")
            .count(),
        0
    );
    start(
        &lua,
        &scheduler,
        r#"local p=game:GetService("AnimationClipProvider");ok,reason=pcall(function() return p:GetAnimationClipAsync("slow") end);finished=(finished or 0)+1"#,
    );
    state(&lua).borrow_mut().pending[0].deadline = Instant::now() - Duration::from_secs(1);
    finish(&lua, &ctx, &scheduler);
    complete_loaded_animation_requests(&lua, &json!([{"reference":"slow","clip":fixture()}]))
        .unwrap();
    finish(&lua, &ctx, &scheduler);
    lua.load("assert(not ok and string.find(reason,'timed out') and finished==1)")
        .exec()
        .unwrap();
}
#[test]
fn local_registration_replaces_failed_fetch_only_after_validation() {
    let source = r#"
        provider = game:GetService("AnimationClipProvider")
        seq = Instance.new("KeyframeSequence")
        Instance.new("Keyframe", seq)
    "#;
    let (first, _world, _) = setup();
    first.load(source).exec().unwrap();
    let key: String = first.load("return provider:RegisterAnimationClip(seq)").eval().unwrap();
    let (lua, ctx, _) = setup();
    lua.load(source).exec().unwrap();
    assert!(request_animation(&mut ensure_store(&lua), &ctx, &key));
    complete_animation_requests(&lua, &json!([{"reference":key,"error":"unavailable"}])).unwrap();
    ensure_store(&lua).animation_clip_bytes = ANIMATION_CLIP_BUDGET;
    let register = || lua.load("return provider:RegisterAnimationClip(seq)").eval::<String>();
    assert!(register().is_err());
    assert_eq!(ensure_store(&lua).animation_errors[&key], "unavailable");
    ensure_store(&lua).animation_clip_bytes = 0;
    assert_eq!(register().unwrap(), key);
    let store = ensure_store(&lua);
    assert_eq!(store.animation_count(), 1);
    assert!(store.animation_clips.contains_key(&key));
    assert!(store.animation_requested.is_empty() && store.animation_errors.is_empty());
}

#[test]
fn saturated_registry_rejects_new_fetch_without_parking_or_blocking_an_existing_clip() {
    let (lua, ctx, scheduler) = setup();
    start(&lua, &scheduler, r#"
        provider = game:GetService("AnimationClipProvider")
        first = provider:GetAnimationClipAsync("asset")
    "#);
    ensure_store(&lua).animation_requested.extend((1..4096).map(|i| i.to_string()));
    start(&lua, &scheduler, r#"
        ok,reason = pcall(provider.GetAnimationClipAsync, provider, "overflow")
    "#);
    lua.load("assert(ok == false and string.find(tostring(reason),'request limit'))").exec().unwrap();
    assert_eq!(state(&lua).borrow().pending.len(), 1);
    complete(&lua, fixture());
    finish(&lua, &ctx, &scheduler);
    start(&lua, &scheduler, "second = provider:GetAnimationClipAsync('asset')");
    finish(&lua, &ctx, &scheduler);
    lua.load("assert(first and second and first ~= second)").exec().unwrap();
}

#[test]
fn waiting_for_clip_does_not_expand_frame_journal_until_building() {
    let (lua, ctx, scheduler) = setup();
    start(&lua, &scheduler, r#"result=game:GetService("AnimationClipProvider"):GetAnimationClipAsync("asset")"#);
    world::internal_frame(&ctx, || {
        step(&lua).unwrap();
        assert!(ctx.borrow().numeric_poses());
        complete(&lua, fixture());
        step(&lua).unwrap();
        assert!(!ctx.borrow().numeric_poses());
    });
    finish(&lua, &ctx, &scheduler);
    lua.load("assert(result)").exec().unwrap();
}

#[test]
fn concurrent_waiters_share_a_request_and_enforce_the_pending_limit() {
    let (lua, ctx, scheduler) = setup();
    for _ in 0..32 {
        start(
            &lua,
            &scheduler,
            r#"game:GetService("AnimationClipProvider"):GetAnimationClipAsync("asset")"#,
        );
    }
    start(
        &lua,
        &scheduler,
        r#"ok,reason=pcall(function() game:GetService("AnimationClipProvider"):GetAnimationClipAsync("asset") end)"#,
    );
    lua.load("assert(not ok and string.find(reason,'too many pending'))")
        .exec()
        .unwrap();
    assert_eq!(
        ctx.borrow().effects["animation_requests"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    complete(&lua, fixture());
    finish(&lua, &ctx, &scheduler);
    assert_eq!(
        ctx.borrow()
            .nodes
            .values()
            .filter(|n| n.class_name == "KeyframeSequence" && !n.destroyed)
            .count(),
        32
    );
}
#[test]
fn sparse_preview_preserves_empty_frames_and_displaced_parents() {
    let (lua, ctx, scheduler) = setup();
    let mut clip = fixture();
    clip["length"] = json!(128);
    let pose = |path:Json, x:f64| json!({"path":path,"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]});
    clip["keyframes"] = json!((0..128).map(|i| {
        let name = format!("Joint{}", i/2);
        let poses = if i%4==3 { vec![] } else {
            vec![pose(json!([name,"Child"]),i as f64+0.1), pose(json!([name]),i as f64)]
        };
        json!({"time":i/2,"name":format!("Frame{i}"),"poses":poses,"markers":[]})
    }).collect::<Vec<_>>());
    let compiled=animation_clip::Clip::compile(&clip).unwrap();
    assert_eq!(compiled.sparse_preview().unwrap().len(),192);
    start(&lua, &scheduler, r#"
        local seq=game:GetService("AnimationClipProvider"):GetAnimationClipAsync("asset")
        assert(#seq:GetKeyframes()==128)
        for i=0,127 do
            local f=seq["Frame"..i]
            if i%4==3 then
                assert(#f:GetPoses()==0)
            else
                local root=f["Joint"..math.floor(i/2)]
                assert(#f:GetPoses()==1 and root.CFrame.X==i)
                assert(math.abs(root.Child.CFrame.X-i-.1)<.00001)
            end
        end
        completed=true
    "#);
    complete(&lua,clip);
    finish(&lua,&ctx,&scheduler);
    assert!(lua.globals().get::<bool>("completed").unwrap());
}

#[test]
fn equal_time_frames_keep_their_own_pose_sets() {
    let (lua, ctx, scheduler) = setup();
    let mut clip = fixture();
    clip["keyframes"][0]["poses"] =
        json!([{"path":["One"],"position":[1,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}]);
    clip["keyframes"][1]["poses"] =
        json!([{"path":["Two"],"position":[2,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}]);
    clip["keyframes"][1]["time"] = json!(0);
    clip["length"] = json!(0);
    start(
        &lua,
        &scheduler,
        r#"local s=game:GetService("AnimationClipProvider"):GetAnimationClipAsync("asset");local f=s:GetKeyframes();assert(#f[1]:GetPoses()==1 and f[1]:GetPoses()[1].Name=="One");assert(#f[2]:GetPoses()==1 and f[2]:GetPoses()[1].Name=="Two")"#,
    );
    complete(&lua, clip);
    finish(&lua, &ctx, &scheduler);
}

#[test]
fn timeout_is_not_starved_by_other_world_effects() {
    let (lua, ctx, scheduler) = setup();
    start(
        &lua,
        &scheduler,
        r#"ok,reason=pcall(function() game:GetService("AnimationClipProvider"):GetAnimationClipAsync("asset") end)"#,
    );
    state(&lua).borrow_mut().pending[0].deadline = Instant::now() - Duration::from_secs(1);
    world::emit(&ctx, "other_effects", json!("x".repeat(BYTES_PER_FRAME)));
    step(&lua).unwrap();
    run(&lua, &scheduler);
    assert!(state(&lua).borrow().pending.is_empty());
    lua.load("assert(not ok and reason:find('timed out'))")
        .exec()
        .unwrap();
}

#[test]
fn cyclic_preview_rig_rejected_before_creating_sequence() {
    let (lua, ctx, scheduler) = setup();
    let mut clip = fixture();
    let frames = [[0.;12];3];
    clip["rig_data"] = json!([{"fields":{},"authored_joints":[["Head",1,0,frames]]}]);
    start(&lua, &scheduler, r#"
        ok,reason=pcall(function() game:GetService("AnimationClipProvider"):GetAnimationClipAsync("asset") end)
    "#);
    complete(&lua, clip);
    finish(&lua, &ctx, &scheduler);
    lua.load("assert(not ok and reason:find('Invalid animation rig joint'))").exec().unwrap();
    assert!(!ctx.borrow().nodes.values().any(|n| n.class_name=="KeyframeSequence"));
}

#[test]
fn malformed_auxiliary_data_is_rejected_before_creating_a_result() {
    let (lua, ctx, scheduler) = setup();
    let mut clip = fixture();
    clip["rig_data"] = json!([{"fields":{"transform":{"bytes_hex":"0nothex"}}}]);
    start(
        &lua,
        &scheduler,
        r#"ok,reason=pcall(function() game:GetService("AnimationClipProvider"):GetAnimationClipAsync("asset") end)"#,
    );
    complete(&lua, clip);
    finish(&lua, &ctx, &scheduler);
    lua.load("assert(not ok and reason:find('invalid animation rig bytes'))")
        .exec()
        .unwrap();
    assert_eq!(
        ctx.borrow()
            .nodes
            .values()
            .filter(|n| n.class_name == "KeyframeSequence")
            .count(),
        0
    );
}

#[test]
fn descendant_walk_keeps_breadth_first_order_and_handles_changed_headers() {
    let snapshot=json!({"version":1,"sequence":0,"nodes":[
        {"id":"root","class_name":"Folder","parent":null},
        {"id":"x","class_name":"Folder","parent":"a"},
        {"id":"b","class_name":"Folder","parent":"root"},
        {"id":"a","class_name":"Folder","parent":"root"},
        {"id":"y","class_name":"Folder","parent":"b"},
        {"id":"z","class_name":"Folder","parent":"a"},
        {"id":"dead","class_name":"Folder","parent":"a","destroyed":true},
        {"id":"hidden","class_name":"Folder","parent":"dead"}
    ]});
    let ctx=Rc::new(RefCell::new(world::World::from_snapshot(&snapshot,None).unwrap()));
    assert_eq!(world::descendants(&ctx,"root"),vec!["b","a","y","x","z"]);
    ctx.borrow_mut().nodes.get_mut("x").unwrap().parent=Some("b".into());
    assert_eq!(world::descendants(&ctx,"root"),vec!["b","a","x","y","z"]);
    ctx.borrow_mut().nodes.get_mut("b").unwrap().destroyed=true;
    assert_eq!(world::descendants(&ctx,"root"),vec!["a","z"]);
    ctx.borrow_mut().nodes.get_mut("a").unwrap().parent=Some("z".into());
    assert_eq!(world::descendants(&ctx,"a"),vec!["z"]);
}

#[test]
fn evaluator_samples_compact_pose_and_manual_step_is_scoped() {
    let (lua,ctx,s)=setup();
    start(&lua,&s,r#"
        ev=game:GetService("AnimationClipProvider"):GetClipEvaluatorAsync("asset")
        assert(typeof(ev)=="ClipEvaluator" and ev.Length==2)
        local pose=ev:Sample(1)
        assert(pose.Arm.X==2 and pose.Tip.X==1 and pose["Root/Arm"]==pose.Arm)
        assert(not pcall(ev.Sample,ev,0/0))
        completed=true
    "#);
    complete(&lua,fixture());
    finish(&lua,&ctx,&s);
    assert!(lua.globals().get::<bool>("completed").unwrap());
    lua.load(r#"
        local provider=game:GetService("AnimationClipProvider")
        local k=Instance.new("KeyframeSequence")
        local a=Instance.new("Keyframe",k)
        local b=Instance.new("Keyframe",k)
        b.Time=2
        local anim=Instance.new("Animation")
        anim.AnimationId=provider:RegisterAnimationClip(k)
        local function play()
            local root=Instance.new("Model",workspace)
            local ac=Instance.new("AnimationController",root)
            local animator=Instance.new("Animator",ac)
            local track=animator:LoadAnimation(anim)
            track:Play(0)
            return animator,track
        end
        local a,x=play()
        local b,y=play()
        evaluated=0
        a:RegisterEvaluationParallelCallback(function(delta) evaluated+=delta end)
        a:StepAnimations(.5)
        assert(x.TimePosition==.5 and y.TimePosition==0)
        assert(not pcall(b.StepAnimations,b,-1))
    "#).exec().unwrap();
    run(&lua,&s);
    assert_eq!(lua.globals().get::<f64>("evaluated").unwrap(),0.5);
    assert_eq!(ensure_store(&lua).clock,0.);
}
