use super::*;
use crate::rust_host::{self, actor_shadow, scheduler};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

fn setup() -> (Lua, WorldRef, scheduler::SchedulerRef) {
    let world=Rc::new(RefCell::new(world::World::from_snapshot(&json!({"version":1,"sequence":0,"services":{"Workspace":"workspace"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"workspace","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
        {"id":"worker","class_name":"Actor","name":"worker","parent":"workspace","properties":{}}
    ]}),None).unwrap()));
    let (lua, queue) = vm(&world);
    (lua, world, queue)
}
fn vm(world: &WorldRef) -> (Lua, scheduler::SchedulerRef) {
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &queue).unwrap();
    rust_host::install_bindings(&lua, world).unwrap();
    (lua, queue)
}
fn rows(world: &WorldRef) -> Vec<Json> {
    world
        .borrow()
        .effects
        .get("mutations")
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default()
}
fn step(lua: &Lua, queue: &scheduler::SchedulerRef) {
    scheduler::step(lua, queue, Instant::now(), Duration::from_secs(1));
    assert!(scheduler::drain_errors(queue).is_empty());
}

#[test]
fn float_curve_key_mutation_and_transport_roundtrip() {
    let (lua, _, _) = setup();
    let value: Value = lua
        .load(
            r#"
        local k=FloatCurveKey.new(-2,5)
        assert(typeof(k)=='FloatCurveKey' and k.Interpolation==Enum.KeyInterpolationMode.Cubic)
        assert(k.LeftTangent==nil and k.RightTangent==nil)
        k.Time=3;k.Value=6;k.LeftTangent=-2;k.RightTangent=4
        k.Interpolation=Enum.KeyInterpolationMode.Linear
        assert(k.RightTangent==nil and k.LeftTangent==-2)
        assert(not pcall(function()k.RightTangent=2 end))
        assert(not pcall(function()k.Interpolation=Enum.EasingStyle.Linear end))
        assert(not pcall(function()k.Other=1 end))
        return k
    "#,
        )
        .eval()
        .unwrap();
    let wire = values::to_json(&lua, &value).unwrap();
    assert_eq!(wire, json!({"$float_curve_key":[3.,6.,1,-2.,null]}));
    let copy = values::from_json(&lua, &wire).unwrap();
    assert_eq!(values::to_json(&lua, &copy).unwrap(), wire);
    assert!(values::from_json(&lua, &json!({"$float_curve_key":[0,1,1,null,2]})).is_err());
}

#[test]
fn ordered_keys_are_independent_and_duplicate_times_are_stable() {
    let (lua, _, _) = setup();
    lua.load(r#"
        local c=Instance.new('FloatCurve')
        assert(c.Length==0 and c:GetValueAtTime(0)==nil)
        local empty=c:GetKeyIndicesAtTime(0);assert(empty[1]==0 and empty[2]==0)
        local k=FloatCurveKey.new(2,20,Enum.KeyInterpolationMode.Linear)
        assert(c:SetKeys({k,FloatCurveKey.new(-1,-10),FloatCurveKey.new(2,99),FloatCurveKey.new(0,0)})==3)
        k.Value=500
        assert(c.Length==3 and c:GetKeyAtIndex(3).Value==20)
        local copy=c:GetKeys();copy[1].Value=300;copy[2].Time=100
        assert(c:GetKeyAtIndex(1).Value==-10 and c:GetKeyAtIndex(2).Time==0)
        for _,case in {{-2,1,1},{-1,1,1},{-.5,1,2},{0,2,2},{1,2,3},{5,3,3}} do
            local pair=c:GetKeyIndicesAtTime(case[1]);assert(pair[1]==case[2] and pair[2]==case[3])
        end
        local added=c:InsertKey(FloatCurveKey.new(1,10));assert(added[1] and added[2]==3)
        local replaced=c:InsertKey(FloatCurveKey.new(1,11));assert(not replaced[1] and replaced[2]==3)
        assert(c:RemoveKeyAtIndex(2,2)==2 and c.Length==2)
        assert(c:RemoveKeyAtIndex(2,100)==1 and c.Length==1)
        assert(c:RemoveKeyAtIndex(1)==1 and c.Length==0)
    "#).exec().unwrap();
}

#[test]
fn float_sampling_uses_time_scaled_tangents_and_exact_boundaries() {
    let (lua, _, _) = setup();
    lua.load(
        r#"
        local c=Instance.new('FloatCurve')
        local a=FloatCurveKey.new(0,0);local b=FloatCurveKey.new(2,2)
        a.RightTangent=1;b.LeftTangent=1;c:SetKeys({a,b})
        for _,time in {0,.1,.5,1,1.75,2} do assert(math.abs(c:GetValueAtTime(time)-time)<1e-12) end
        assert(c:GetValueAtTime(-10)==0 and c:GetValueAtTime(10)==2)
        a.Interpolation=Enum.KeyInterpolationMode.Constant;c:InsertKey(a)
        assert(c:GetValueAtTime(1.999)==0 and c:GetValueAtTime(2)==2)
        a.Interpolation=Enum.KeyInterpolationMode.Linear;c:InsertKey(a)
        assert(c:GetValueAtTime(.5)==.5)
        a=FloatCurveKey.new(0,0);b=FloatCurveKey.new(1,1)
        a.RightTangent=10;b.LeftTangent=-10;c:SetKeys({a,b})
        assert(math.abs(c:GetValueAtTime(.5)-3)<1e-12)
        c:SetKeys({FloatCurveKey.new(0,0),FloatCurveKey.new(1,1)})
        assert(math.abs(c:GetValueAtTime(.25)-.15625)<1e-12)
    "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn received_subtree_deletion_releases_curve_storage_only_after_commit() {
    let (lua, root, _) = setup();
    lua.load(r#"
        local folder=Instance.new("Folder",workspace)
        folder.Name="CurveRemovalTarget"
        for i=1,32 do
            local curve=Instance.new("FloatCurve",folder)
            curve:InsertKey(FloatCurveKey.new(0,i))
        end
        local keep=Instance.new("MarkerCurve",workspace)
        keep.Name="Keep"
        keep:InsertMarkerAtTime(0,"survives")
    "#).exec().unwrap();
    let peer = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let mut w = root.borrow_mut();
    let id = w.nodes.matching_class_ids(|c| c=="Folder")
        .find(|id| w.nodes.get(id).unwrap().name=="CurveRemovalTarget").unwrap().to_owned();
    let seq = w.sequence + 1;
    let remove = json!({"kind":"remove","id":id,"sequence":seq});
    let bad = json!({"version":1,"delta":true,"sequence":seq+1,"actions":[
        remove,{"kind":"invalid","sequence":seq+1}]});
    assert!(w.apply_delta(&bad,None).is_err());
    assert_eq!(w.curve_state.entries.len(),33);
    assert!(Arc::ptr_eq(&w.curve_state.entries,&peer.borrow().curve_state.entries));
    let valid = json!({"version":1,"delta":true,"sequence":seq,"actions":[remove]});
    w.apply_delta(&valid,None).unwrap();
    assert_eq!(w.curve_state.entries.len(),1);
    assert!(w.curve_state.entries.capacity() <= 4, "retained {} slots", w.curve_state.entries.capacity());
    let (id, entry) = w.curve_state.entries.iter().next().unwrap();
    assert_eq!(w.curve_state.bytes,id.len()+entry.data.bytes());
    assert_eq!(peer.borrow().curve_state.entries.len(),33);
    peer.borrow_mut().sync_actor_fork(&w);
    assert!(Arc::ptr_eq(&w.curve_state.entries,&peer.borrow().curve_state.entries));
    drop(w);
    lua.load("assert(workspace.Keep:GetMarkerAtIndex(1).Value=='survives')").exec().unwrap();
}

#[test]
fn curve_edits_keep_only_surviving_key_storage() {
    let (lua, root, _) = setup();
    lua.load(r#"
        c=Instance.new("FloatCurve",workspace)
        local keys={}
        for i=1,1024 do keys[i]=FloatCurveKey.new(i,i) end
        c:SetKeys(keys)
        copy=c:Clone()
        assert(c:RemoveKeyAtIndex(2,1022)==1022)
        assert(c.Length==2 and c:GetKeyAtIndex(2).Time==1024)
        assert(copy.Length==1024 and copy:GetKeyAtIndex(2).Time==2)
    "#).exec().unwrap();
    let check = |len| {
        let w = root.borrow();
        let keys = w.curve_state.entries.values().find_map(|entry| match &*entry.data {
            Data::Float(keys) if keys.len() == len => Some(keys),
            _ => None,
        }).unwrap();
        assert_eq!(keys.capacity(),len);
    };
    check(2);
    lua.load("c:InsertKey(FloatCurveKey.new(4,4)); assert(c:GetKeyAtIndex(2).Time==4)").exec().unwrap();
    check(3);
    lua.load("c:RemoveKeyAtIndex(1,3)").exec().unwrap();
    check(0);
    lua.load("c:SetKeys(table.create(1024,FloatCurveKey.new(5,6)))").exec().unwrap();
    check(1);
}

#[test]
fn local_curve_subtree_deletion_reclaims_capacity_with_or_without_peers() {
    for shared in [false, true] {
        let (lua, root, _) = setup();
        lua.load(r#"
            tracks=Instance.new("Folder",workspace)
            for i=1,256 do
                local c=Instance.new("MarkerCurve",tracks)
                c:InsertMarkerAtTime(0,"idle")
            end
        "#).exec().unwrap();
        let peer = shared.then(|| root.borrow().fork_for_actor("worker"));
        let capacity = root.borrow().curve_state.entries.capacity();
        assert!(capacity >= 256);
        lua.load("tracks:Destroy()").exec().unwrap();
        let w = root.borrow();
        assert_eq!(w.curve_state.bytes, 0);
        assert_eq!(w.curve_state.entries.capacity(), 0);
        if let Some(peer) = peer {
            assert_eq!(peer.curve_state.entries.len(), 256);
            assert_eq!(peer.curve_state.entries.capacity(), capacity);
        }
    }
}

#[test]
fn curve_maps_are_shared_between_idle_peers_and_independent_after_a_write() {
    let (lua, root, _) = setup();
    lua.load(
        r#"
        for i = 1, 64 do
            local c=Instance.new("MarkerCurve",workspace)
            c.Name="Track"..i
            c:InsertMarkerAtTime(0,"idle")
        end
    "#,
    )
    .exec()
    .unwrap();
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let (alua, _) = vm(&actor);
    let shared = || {
        Arc::ptr_eq(
            &root.borrow().curve_state.entries,
            &actor.borrow().curve_state.entries,
        )
    };
    assert!(shared());
    let check_bytes = |world: &WorldRef| {
        let current = &world.borrow().curve_state;
        assert_eq!(
            current.bytes,
            current
                .entries
                .iter()
                .map(|(id, e)| id.len() + e.data.bytes())
                .sum::<usize>()
        );
    };
    check_bytes(&root);
    alua.load("workspace.Track1:InsertMarkerAtTime(0,'Actor edited')")
        .exec()
        .unwrap();
    assert!(!shared());
    check_bytes(&actor);
    lua.load("assert(workspace.Track1:GetMarkerAtIndex(1).Value=='idle')")
        .exec()
        .unwrap();
    let report =
        actor_shadow::merge_actor_journal(&lua, &root, &actor, "worker", &rows(&actor)).unwrap();
    assert_eq!(report.applied, 1);
    assert!(shared());
    check_bytes(&root);
    let actor_ptr = Arc::as_ptr(&actor.borrow().curve_state.entries);
    actor.borrow_mut().curve_state.remove("not-a-curve");
    assert!(shared());
    for _ in 0..32 {
        actor.borrow_mut().sync_actor_fork(&root.borrow());
        assert_eq!(actor_ptr, Arc::as_ptr(&actor.borrow().curve_state.entries));
    }
    lua.load(
        "for _, c in workspace:GetChildren() do if c:IsA('MarkerCurve') then c:Destroy() end end",
    )
    .exec()
    .unwrap();
    assert_eq!(root.borrow().curve_state.bytes, 0);
    assert_eq!(actor.borrow().curve_state.entries.len(), 64);
    actor.borrow_mut().sync_actor_fork(&root.borrow());
    assert!(shared());
    check_bytes(&actor);
}

#[test]
fn curve_state_handles_local_overlays_and_rejects_overbudget_edits_before_detaching() {
    let mut root = CurveState::default();
    let entry = |text: &str| Entry {
        data: Arc::new(Data::Marker(vec![Marker {
            time: 1.,
            value: text.into(),
        }])),
        received_revision: None,
    };
    root.put("main", entry("main")).unwrap();
    let mut peer = root.clone();
    peer.put("local:actor:x:1", entry("private")).unwrap();
    peer.put("local:actor:xyz:2", entry("not mine")).unwrap();
    peer.sync_from_root(&root, "local:actor:x");
    assert_eq!(peer.entries.len(), 2);
    assert_eq!(
        peer.bytes,
        root.bytes + "local:actor:x:1".len() + entry("private").data.bytes()
    );
    root.put("local:actor:x:1", entry("now published")).unwrap();
    peer.sync_from_root(&root, "local:actor:x");
    assert!(Arc::ptr_eq(&peer.entries, &root.entries));
    let prior_bytes = root.bytes;
    let huge = Entry {
        data: Arc::new(Data::Rotation(vec![
            RotationKey {
                time: 0.,
                rotation: [0.; 9],
                interpolation: 0,
                left: None,
                right: None
            };
            MAX_BYTES
                / std::mem::size_of::<RotationKey>()
                + 1
        ])),
        received_revision: None,
    };
    assert!(peer.put("main", huge).is_err());
    assert!(Arc::ptr_eq(&peer.entries, &root.entries));
    assert_eq!(peer.bytes, prior_bytes);
}

#[test]
fn value_curve_linear_and_cubic_sampling_for_datatypes() {
    let (lua, _, _) = setup();
    lua.load(
        r#"
        local E = Enum.KeyInterpolationMode
        local K = ValueCurveKey.new
        local function between(a,b)
            local c=Instance.new("ValueCurve")
            assert(c:InsertKeyValue(0,a,E.Linear)[1])
            assert(c:InsertKeyValue(2,b)[1])
            assert(c:GetValueAtTime(-10)==a and c:GetValueAtTime(4)==b, typeof(a))
            assert(c:GetValueAtTime(0)==a and c:GetValueAtTime(2)==b,typeof(a))
            return c:GetValueAtTime(1)
        end
        for _,row in {
            {0,10,5},
            {Color3.new(1,0,1),Color3.new(0,1,0),Color3.new(.5,.5,.5)},
            {Vector2.new(3,1),Vector2.new(7,3),Vector2.new(5,2)},
            {Vector3.new(0,-4,2),Vector3.new(4,8,2),Vector3.new(2,2,2)},
            {UDim.new(.25,8),UDim.new(.75,-4),UDim.new(.5,2)},
            {UDim2.fromScale(1,.25),UDim2.fromOffset(4,8),UDim2.new(.5,2,.125,4)},
            {Rect.new(-6,0,1,4),Rect.new(-2,-2,3,8),Rect.new(-4,-1,2,6)},
            {NumberRange.new(1,5),NumberRange.new(7,11),NumberRange.new(4,8)},
            {"Idle","Run","Idle"},
            {false,true,false},
            {Enum.EasingStyle.Linear,Enum.EasingStyle.Quint,Enum.EasingStyle.Linear},
            {string.char(0,255),"abc",string.char(0,255)}
        } do
            local actual=between(row[1],row[2])
            assert(actual==row[3], typeof(row[1])..": "..tostring(actual))
        end
        local f=between(CFrame.identity,CFrame.new(2,4,0)*CFrame.Angles(0,math.pi/2,0))
        assert((f.Position-Vector3.new(1,2,0)).Magnitude<1e-4)
        assert((f.LookVector-CFrame.Angles(0,math.pi/4,0).LookVector).Magnitude<1e-4)
        local c = Instance.new("ValueCurve")
        local a = K(0,1,E.Cubic)
        local b = K(2,5)
        a.RightTangent=4
        b.LeftTangent=0
        assert(c:SetKeys({a,b})==2 and c:GetValueAtTime(1)==4)
        c:SetKeys({})
        c:InsertKeyValue(0, Vector3.zero, E.Cubic)
        c:InsertKeyValue(2, Vector3.new(64,0,0))
        assert(c:GetValueAtTime(.5)==Vector3.new(10,0,0))
        c:SetKeys({})
        c:InsertKeyValue(.1,1)
        local replaced=c:InsertKeyValue(.1+2^-32,2)
        assert(not replaced[1] and c:GetKeyIndicesAtTime(.1)[2]==1 and c:GetValueAtTime(.1)==2)
    "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn value_curve_sequence_keys_and_actor_clones_are_independent() {
    let (lua, root, _) = setup();
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let (alua, _) = vm(&actor);
    alua.load(
        r#"
        local c=Instance.new("ValueCurve",workspace)
        c.Name="Palette"
        c:InsertKeyValue(0,ColorSequence.new(Color3.new(1,0,0),Color3.new(0,1,0)))
        c:InsertKeyValue(2,ColorSequence.new(Color3.new(0,0,1)))
        local copy=c:Clone()
        copy.Name="Frozen"
        copy.Parent=workspace
        c:SetKeys({})
        c:InsertKeyValue(0,NumberSequence.new(0,5))
    "#,
    )
    .exec()
    .unwrap();
    let report =
        actor_shadow::merge_actor_journal(&lua, &root, &actor, "worker", &rows(&actor)).unwrap();
    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
    lua.load(
        r#"
        local c=workspace.Palette
        assert(c.Length==1 and c.ValueType=="NumberSequence")
        assert(c:GetValueAtTime(2).Keypoints[2].Value==5)
        local saved=workspace.Frozen
        assert(saved.Length==2 and saved.ValueType=="ColorSequence")
        assert(saved:GetValueAtTime(1).Keypoints[2].Value==Color3.new(0,1,0))
        assert(saved:GetValueAtTime(2).Keypoints[1].Value==Color3.new(0,0,1))
    "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn value_curve_key_mutability_codec_and_strict_payloads() {
    let (lua, _, _) = setup();
    let key: Value = lua
        .load(
            r#"
        local k = ValueCurveKey.new(0, "Idle")
        local E = Enum.KeyInterpolationMode
        assert(typeof(k) == "ValueCurveKey" and k.Interpolation == E.Constant)
        assert(k.Time == 0 and k.Value == "Idle" and k.LeftTangent == nil and k.RightTangent == nil)
        assert(not pcall(function() k.RightTangent=4 end))
        k.Time = -2
        k.Value = Color3.new(1, .25, 0)
        k.Interpolation = E.Cubic
        k.LeftTangent = -1
        k.RightTangent = 4
        k.Interpolation = E.Linear
        assert(k.LeftTangent == -1 and k.RightTangent == nil)
        assert(not pcall(function() k.Interpolation = Enum.RotationOrder.ZXY end))
        assert(not pcall(function() k.Value = function() end end))
        assert(not pcall(function() k.Time = 0/0 end))
        assert(k.Time == -2 and k.Value == Color3.new(1, .25, 0))
        return k
    "#,
        )
        .eval()
        .unwrap();
    let mut wire = values::to_json(&lua, &key).unwrap();
    assert_eq!(wire["$value_curve_key"]["interpolation"], 1);
    let copy = values::from_json(&lua, &wire).unwrap();
    assert_eq!(values::to_json(&lua, &copy).unwrap(), wire);
    wire["$value_curve_key"]["right"] = json!(1.);
    assert!(values::from_json(&lua, &wire).is_err());
    wire["$value_curve_key"]["right"] = Json::Null;
    for bad in [
        json!({"$unknown":true}),
        json!({"$vector3":[1.,2.]}),
        json!({"$value_curve_key":{}}),
        json!({"$number_sequence":[]}),
    ] {
        wire["$value_curve_key"]["value"] = bad;
        assert!(values::from_json(&lua, &wire).is_err());
    }
}

#[test]
fn value_curve_mixed_inputs_indices_and_component_events() {
    let (lua, _, queue) = setup();
    lua.load(
        r#"
        local c=Instance.new("ValueCurve")
        local K=ValueCurveKey.new
        local E=Enum.KeyInterpolationMode
        local changes, lengths=0, 0
        c:GetPropertyChangedSignal("ValueType"):Connect(function() changes+=1 end)
        c:GetPropertyChangedSignal("Length"):Connect(function() lengths+=1 end)
        function numEvents() return changes, lengths end
        assert(c.Length == 0 and c.ValueType=="nil" and c:GetValueAtTime(0)==nil)
        local i = c:GetKeyIndicesAtTime(0)
        assert(i[1]==0 and i[2]==0)
        local k=K(2,10,E.Cubic)
        assert(c:SetKeys({k,K(-2,-10,E.Linear),K(2,40),K(0,0,E.Linear)})==3)
        k.Value=500
        local copy = c:GetKeys()
        copy[1].Value=800
        assert(c:GetKeyAtIndex(1).Value==-10 and c:GetKeyAtIndex(3).Value==10)
        assert(c.ValueType=="number" and c:GetValueAtTime(1)==5)
        i=c:GetKeyIndicesAtTime(-1)
        assert(i[1]==1 and i[2]==2)
        local bad=c:InsertKeyValue(3,false)
        assert(not bad[1] and bad[2]==-1)
        local mismatch=c:InsertKey(K(2,"bad"))
        assert(not mismatch[1] and mismatch[2]==-1)
        assert(c:SetKeys({K(1,"Idle")})==0 and c.Length==3)
        assert(c:SetKeys({K(1,0), K(1,"Idle")})==0 and c.Length==3)
        assert(not pcall(function()c.ValueType="string"end))
        assert(not pcall(function()c.Length=3 end))
        local replaced=c:InsertKeyValue(2,9)
        assert(not replaced[1] and replaced[2]==3)
        assert(c:RemoveKeyAtIndex(2,30)==2 and c.Length==1)
        local snapshot=c:Clone()
        assert(c:SetKeys({})==0 and c.ValueType=="nil")
        assert(c:InsertKeyValue(1, "Idle")[1] and c.ValueType=="string")
        assert(snapshot.ValueType=="number" and snapshot:GetValueAtTime(8)==-10)
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &queue);
    assert_eq!(
        lua.load("return numEvents()")
            .eval::<(usize, usize)>()
            .unwrap(),
        (3, 4)
    );
}

#[test]
fn rotation_curves_ignore_translation_and_take_the_short_arc() {
    let (lua, _, _) = setup();
    lua.load(r#"
        local c=Instance.new('RotationCurve');assert(c:GetValueAtTime(3)==CFrame.identity)
        local a=RotationCurveKey.new(0,CFrame.new(10,20,30)*CFrame.Angles(0,math.rad(170),0),Enum.KeyInterpolationMode.Linear)
        local b=RotationCurveKey.new(1,CFrame.Angles(0,math.rad(-170),0))
        c:SetKeys({b,a});assert(c:GetKeyAtIndex(1).Value.Position==Vector3.zero)
        local middle=c:GetValueAtTime(.5)
        assert(middle.Position==Vector3.zero and math.abs(middle.LookVector.Z-1)<1e-6)
        a=RotationCurveKey.new(0,CFrame.identity);b=RotationCurveKey.new(1,CFrame.Angles(0,math.pi/2,0))
        c:SetKeys({a,b})
        assert(c:GetValueAtTime(.25):FuzzyEq(CFrame.Angles(0,math.pi/2*.15625,0),1e-6))
        a.RightTangent=1;b.LeftTangent=1;c:SetKeys({a,b})
        assert(c:GetValueAtTime(.25):FuzzyEq(CFrame.Angles(0,math.pi/8,0),1e-6))
        a.Interpolation=Enum.KeyInterpolationMode.Constant;c:InsertKey(a)
        assert(c:GetValueAtTime(.9)==CFrame.identity and c:GetValueAtTime(1):FuzzyEq(b.Value,1e-6))
        local copy=c:GetKeys();copy[1].Value=CFrame.Angles(1,0,0)
        assert(c:GetValueAtTime(0)==CFrame.identity)
    "#).exec().unwrap();
}

#[test]
fn axis_curves_are_lazy_and_euler_orders_compose_in_radians() {
    let (lua, _, _) = setup();
    lua.load(r#"
        local c=Instance.new('Vector3Curve')
        local values=c:GetValueAtTime(0);assert(values[1]==nil and values[2]==nil and values[3]==nil)
        assert(#c:GetChildren()==0)
        local wrong=Instance.new('Folder',c);wrong.Name='X'
        local first=c:X();assert(first.ClassName=='FloatCurve' and first.Name=='X' and first.Parent==c)
        assert(c:X()==first)
        local second=Instance.new('FloatCurve',c);second.Name='X';second:InsertKey(FloatCurveKey.new(0,9))
        first:InsertKey(FloatCurveKey.new(0,2));c:Z():InsertKey(FloatCurveKey.new(0,4))
        local v=c:GetValueAtTime(5);assert(v[1]==2 and v[2]==nil and v[3]==4)
        first:Destroy();assert(c:X()==second)
        local e=Instance.new('EulerRotationCurve');assert(e.RotationOrder==Enum.RotationOrder.XYZ)
        assert(e:GetRotationAtTime(0)==CFrame.identity and #e:GetChildren()==0)
        e:X():InsertKey(FloatCurveKey.new(0,.2));e:Y():InsertKey(FloatCurveKey.new(0,.4));e:Z():InsertKey(FloatCurveKey.new(0,.7))
        for _,order in Enum.RotationOrder:GetEnumItems() do
            e.RotationOrder=order
            assert(e:GetRotationAtTime(10):FuzzyEq(CFrame.fromEulerAngles(.2,.4,.7,order),1e-6))
        end
        assert(not pcall(function()e.RotationOrder=Enum.EasingStyle.Linear end))
        local angles=e:GetAnglesAtTime(0);assert(angles[1]==.2 and angles[2]==.4 and angles[3]==.7)
        local clone=e:Clone();clone:X():InsertKey(FloatCurveKey.new(0,3))
        assert(e:X():GetValueAtTime(0)==.2 and clone:X():GetValueAtTime(0)==3)
    "#).exec().unwrap();
}

#[test]
fn invalid_input_and_budget_failures_are_atomic() {
    let (lua, ctx, _) = setup();
    lua.load("c=Instance.new('FloatCurve');c:SetKeys({FloatCurveKey.new(0,5)})")
        .exec()
        .unwrap();
    ctx.borrow_mut().effects.clear();
    for source in [
        "c:SetKeys({FloatCurveKey.new(0,3),RotationCurveKey.new(1,CFrame.identity)})",
        "c:SetKeys({[1]=FloatCurveKey.new(0,3),[3]=FloatCurveKey.new(1,4)})",
        "c:SetKeys({extra=FloatCurveKey.new(0,3)})",
        "c:InsertKey(FloatCurveKey.new(0/0,3))",
        "c:InsertKey(FloatCurveKey.new(0,math.huge))",
        "c:RemoveKeyAtIndex(0)",
        "c:RemoveKeyAtIndex(1,-1)",
        "c:GetKeyAtIndex(2)",
        "c:GetValueAtTime(0/0)",
        "c.Length=3",
    ] {
        assert!(lua.load(source).exec().is_err(), "{source}");
        lua.load("assert(c.Length==1 and c:GetValueAtTime(0)==5)")
            .exec()
            .unwrap();
        assert!(rows(&ctx).is_empty());
    }
    ctx.borrow_mut().effects.insert(
        "mutations".into(),
        json!(vec![json!({"kind":"padding"}); 4096]),
    );
    assert!(lua.load("c:SetKeys({})").exec().is_err());
    lua.load("assert(c.Length==1)").exec().unwrap();
}

#[test]
fn adjacent_received_ticks_survive_float_time_collisions() {
    let (lua,ctx,_)=setup();
    let mut bytes=vec![2,0,0,0,2,0,0,0];
    for n in [1f64,2.] {
        bytes.extend([0,0,9,0,0,0,6]);
        bytes.extend(n.to_le_bytes());
        bytes.extend([0;8]);
    }
    // At 8192 seconds ticks 2 and 3 round to the same float.
    let tick=8192*2400;
    for word in [1i32,2,tick+2,tick+3] { bytes.extend(word.to_le_bytes()); }
    world::apply_delta_with_lua(&lua,&ctx,&json!({
        "version":1,"delta":true,"sequence":1,"actions":[
        {"kind":"create","sequence":1,"node":{"id":"long","class_name":"ValueCurve","name":"Long",
        "parent":"workspace","properties":{"ValuesAndTimes":{"$bytes_hex":values::hex_encode(&bytes)}},
        "attributes":{},"attributes_known":true,"collection_tags":[],"collection_tags_known":true}}
    ]}),None).unwrap();
    lua.load(r#"
        local c=workspace.Long
        local keys=c:GetKeys()
        assert(keys[1].Time==keys[2].Time)
        assert(c:SetKeys({keys[2],keys[1]})==2,"lost a tick")
        keys[2].Value=9
        local edit=c:InsertKey(keys[2])
        assert(not edit[1] and edit[2]==2)
        assert(c:GetKeyAtIndex(1).Value==1 and c:GetKeyAtIndex(2).Value==9)
        local pair=c:GetKeyIndicesAtTime(keys[2].Time)
        assert(pair[1]==pair[2] and c:GetValueAtTime(keys[2].Time)==c:GetKeyAtIndex(pair[1]).Value)
    "#).exec().unwrap();
}

#[test]
fn received_value_curve_decodes_typed_keys_and_rejects_corrupt_updates() {
    let (lua,ctx,_)=setup();
    let payload = |rows: &[Vec<u8>]| {
        let mut bytes=vec![2,0,0,0,2,0,0,0];
        for row in rows {
            bytes.extend([1,0]);
            bytes.extend((row.len() as u32).to_le_bytes());
            bytes.extend(row);
            bytes.extend([0;8]);
        }
        for word in [1i32,2,-2400,2400] { bytes.extend(word.to_le_bytes()); }
        bytes
    };
    let vector = |x:f32| {
        let mut row=vec![17];
        for n in [x,2.,3.] { row.extend(n.to_le_bytes()); }
        row
    };
    let bytes=payload(&[vector(0.),vector(4.)]);
    for end in 0..bytes.len() { assert!(variant::decode_binary(&bytes[..end]).is_none()); }
    assert!(variant::decode_binary(&payload(&[vector(1.),vec![3,1]])).is_none());
    let wire=|bytes:&[u8]| json!({"$bytes_hex":values::hex_encode(bytes)});
    world::apply_delta_with_lua(&lua,&ctx,&json!({"version":1,"delta":true,"sequence":1,"actions":[
        {"kind":"create","sequence":1,"node":{"id":"v","class_name":"ValueCurve","name":"Motion",
        "parent":"workspace","properties":{"Archivable":true,"ValuesAndTimes":wire(&bytes)},
        "attributes":{},"attributes_known":true,"collection_tags":[],"collection_tags_known":true}}
    ]}),None).unwrap();
    lua.load(r#"
        local c=workspace.Motion
        assert(c.Length==2 and c.ValueType=="Vector3")
        assert(c:GetValueAtTime(0)==Vector3.new(2,2,3))
        copy=c:Clone()
        assert(copy:GetKeys()[1].Time==-1)
    "#).exec().unwrap();
    let update=|seq,bytes:&[u8]| world::apply_delta_with_lua(&lua,&ctx,&json!({
        "version":1,"delta":true,"sequence":seq,"actions":[
        {"kind":"set","sequence":seq,"id":"v","property":"ValuesAndTimes","value":wire(bytes)}
    ]}),None).unwrap();
    update(2,&payload(&[vec![3,1],vec![3,0]]));
    lua.load("assert(workspace.Motion:GetValueAtTime(0)==true and workspace.Motion:GetValueAtTime(1)==false)").exec().unwrap();
    update(3,&bytes[..12]);
    lua.load("assert(not pcall(function() workspace.Motion:GetKeys() end) and copy.ValueType=='Vector3')").exec().unwrap();
}

#[test]
fn received_rotation_curve_retains_tangents_and_step_keys() {
    let (lua,ctx,_)=setup();
    let mut bytes=vec![1,0,0,0,3,0,0,0];
    for (tag,y,w) in [(14,0f32,1f32),(12,1.,1.),(13,0.,1.)] {
        bytes.push(tag);
        for v in [0.,y,0.,w,1.,2.] { bytes.extend(v.to_le_bytes()); }
    }
    for word in [1i32,3,-2400,0,2400] { bytes.extend(word.to_le_bytes()); }
    let payload=json!({"$bytes_hex":values::hex_encode(&bytes)});
    world::apply_delta_with_lua(&lua,&ctx,&json!({"version":1,"delta":true,"sequence":1,"actions":[
        {"kind":"create","sequence":1,"node":{"id":"turn","class_name":"RotationCurve","name":"Turn",
        "parent":"workspace","properties":{"Archivable":true,"ValuesAndTimes":payload},
        "attributes":{},"attributes_known":true,"collection_tags":[],"collection_tags_known":true}}
    ]}),None).unwrap();
    lua.load(r#"
        local c=workspace.Turn
        local k=c:GetKeys()
        assert(#k==3 and k[1].Time==-1 and k[1].RightTangent==2)
        assert(k[2].LeftTangent==1 and k[2].Interpolation==Enum.KeyInterpolationMode.Constant)
        assert(math.abs(c:GetValueAtTime(.99).LookVector.X+1)<.00001)
        assert(c:GetValueAtTime(1).LookVector.Z==-1)
    "#).exec().unwrap();
}

#[test]
fn received_marker_keys_refresh_and_clone_independently() {
    let (lua,ctx,_)=setup();
    let mut bytes=vec![2,0,0,0,1,0,0,0];
    bytes.extend(b"beat\0");
    for word in [1i32,1,-1200] { bytes.extend(word.to_le_bytes()); }
    let payload=json!({"$bytes_hex":values::hex_encode(&bytes)});
    world::apply_delta_with_lua(&lua,&ctx,&json!({"version":1,"delta":true,"sequence":1,"actions":[
        {"kind":"create","sequence":1,"node":{"id":"received","class_name":"MarkerCurve","name":"Received",
        "parent":"workspace","properties":{"Archivable":true,"ValuesAndTimes":payload},
        "attributes":{},"attributes_known":true,"collection_tags":[],"collection_tags_known":true}}
    ]}),None).unwrap();
    lua.load(r#"
        local c=workspace.Received
        assert(c.Length==1 and c:GetMarkerAtIndex(1).Time==-.5)
        copy=c:Clone()
        copy:InsertMarkerAtTime(1,"new")
        assert(c.Length==1 and copy.Length==2)
    "#).exec().unwrap();
    world::apply_delta_with_lua(&lua,&ctx,&json!({"version":1,"delta":true,"sequence":2,"actions":[
        {"kind":"set","sequence":2,"id":"received","property":"ValuesAndTimes","value":{"$bytes_hex":"02"}}
    ]}),None).unwrap();
    lua.load("assert(not pcall(function() workspace.Received:GetMarkers() end) and copy:GetMarkers()[1].Value=='beat')").exec().unwrap();
}

#[test]
fn received_float_keys_drive_sampling_cloning_and_clip_duration() {
    let (lua, ctx, _) = setup();
    let payload = |ticks:u32| {
        let mut bytes = Vec::new();
        for word in [2u32,2] { bytes.extend(word.to_le_bytes()); }
        for (mode, value, right) in [(2,1_f32,4_f32),(1,5.,0.)] {
            bytes.extend([mode,0]);
            for number in [value,0.,right] { bytes.extend(number.to_le_bytes()); }
        }
        for word in [1,2,0,ticks] { bytes.extend(word.to_le_bytes()); }
        json!({"$bytes_hex":values::hex_encode(&bytes)})
    };
    world::apply_delta_with_lua(&lua,&ctx,&json!({"version":1,"delta":true,"sequence":1,"actions":[
        {"kind":"create","sequence":1,"node":{"id":"received","class_name":"FloatCurve","name":"Received",
        "parent":"workspace","properties":{"Archivable":true,"ValuesAndTimes":payload(4800)},
        "attributes":{},"attributes_known":true,"collection_tags":[],"collection_tags_known":true}}
    ]}),None).unwrap();
    lua.load(r#"
        local c=workspace.Received
        assert(c.Length==2 and c:GetValueAtTime(1)==4)
        local clip=Instance.new("CurveAnimation")
        local folder=Instance.new("Folder",clip)
        local copy=c:Clone()
        copy.Parent=folder
        assert(clip.Length==2 and not pcall(function() clip.Length=3 end))
        copy:InsertKey(FloatCurveKey.new(3.5,6))
        assert(clip.Length==3.5 and c.Length==2)
        copy:RemoveKeyAtIndex(3)
        assert(clip.Length==2)
        folder.Parent=nil
        assert(clip.Length==0)
    "#).exec().unwrap();
    world::apply_delta_with_lua(&lua,&ctx,&json!({"version":1,"delta":true,"sequence":2,"actions":[
        {"kind":"set","sequence":2,"id":"received","property":"ValuesAndTimes","value":payload(2400)}
    ]}),None).unwrap();
    lua.load("assert(workspace.Received:GetValueAtTime(1)==5)").exec().unwrap();
}

#[test]
fn received_curves_remain_unknown_until_explicitly_replaced() {
    let (lua, ctx, _) = setup();
    world::apply_delta_with_lua(&lua,&ctx,&json!({"version":1,"delta":true,"sequence":1,"actions":[{"kind":"create","sequence":1,"node":{"id":"received","class_name":"FloatCurve","name":"Received","parent":"workspace","properties":{"Archivable":true},"attributes":{},"attributes_known":true,"collection_tags":[],"collection_tags_known":true}}]}),None).unwrap();
    lua.load(
        r#"
        local c=workspace.Received
        assert(not pcall(function()c:GetKeys()end))
        local clone=c:Clone();assert(not pcall(function()clone:GetKeys()end))
        c:SetKeys({FloatCurveKey.new(0,7)})
        assert(c:GetValueAtTime(0)==7)
        assert(not pcall(function()clone:GetKeys()end))
    "#,
    )
    .exec()
    .unwrap();
    world::apply_delta_with_lua(&lua,&ctx,&json!({"version":1,"delta":true,"sequence":2,"actions":[{"kind":"set","sequence":2,"id":"received","property":"ValuesAndTimes","value":{"$bytes_hex":"02"}}]}),None).unwrap();
    lua.load("assert(not pcall(function()workspace.Received:GetKeys()end))")
        .exec()
        .unwrap();
}

#[test]
fn actors_replay_key_edits_clones_and_axis_creation_in_order() {
    let (lua, root, _) = setup();
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let (alua, _) = vm(&actor);
    alua.load(
        r#"
        local v=Instance.new('Vector3Curve',workspace);v.Name='Vector'
        v:X():InsertKey(FloatCurveKey.new(0,5));v:X():InsertKey(FloatCurveKey.new(1,10))
        local copy=v:Clone();copy.Name='Copy';copy.Parent=workspace
        v:X():InsertKey(FloatCurveKey.new(0,8))
        copy:X():RemoveKeyAtIndex(2)
    "#,
    )
    .exec()
    .unwrap();
    let report =
        actor_shadow::merge_actor_journal(&lua, &root, &actor, "worker", &rows(&actor)).unwrap();
    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
    lua.load("assert(workspace.Vector:X().Length==2 and workspace.Vector:X():GetValueAtTime(0)==8);assert(workspace.Copy:X().Length==1 and workspace.Copy:X():GetValueAtTime(0)==5)").exec().unwrap();
}

#[test]
fn stale_actor_edits_are_rejected_and_peer_events_see_committed_keys() {
    let (lua, root, queue) = setup();
    lua.load(
        "c=Instance.new('FloatCurve',workspace);c.Name='Curve';c:SetKeys({FloatCurveKey.new(0,1)})",
    )
    .exec()
    .unwrap();
    root.borrow_mut().effects.clear();
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let (alua, aq) = vm(&actor);
    alua.load("workspace.Curve:SetKeys({FloatCurveKey.new(0,2)})")
        .exec()
        .unwrap();
    lua.load("c:SetKeys({FloatCurveKey.new(0,3)})")
        .exec()
        .unwrap();
    let report =
        actor_shadow::merge_actor_journal(&lua, &root, &actor, "worker", &rows(&actor)).unwrap();
    assert_eq!(report.applied, 0);
    assert_eq!(report.conflicts, vec!["curve_keys:stale_input"]);
    alua.load("assert(workspace.Curve:GetValueAtTime(0)==3);getgenv().events=0;workspace.Curve:GetPropertyChangedSignal('Length'):Connect(function()events+=1;assert(workspace.Curve.Length==2)end)").exec().unwrap();
    root.borrow_mut().effects.clear();
    lua.load("c:InsertKey(FloatCurveKey.new(1,4))")
        .exec()
        .unwrap();
    world::sync_actor_fork_with_lua(&alua, &actor, &root, &rows(&root)).unwrap();
    step(&alua, &aq);
    step(&lua, &queue);
    alua.load("assert(events==1 and workspace.Curve:GetValueAtTime(1)==4)")
        .exec()
        .unwrap();
}

#[test]
fn curve_size_and_clone_journal_limits_leave_originals_intact() {
    let (lua, ctx, _) = setup();
    lua.load("c=Instance.new('FloatCurve');c:SetKeys({FloatCurveKey.new(0,7)})")
        .exec()
        .unwrap();
    let id = world::instance_id(&lua.globals().get::<Value>("c").unwrap()).unwrap();
    let oversized = Data::Float(
        (0..=MAX_KEYS)
            .map(|i| FloatCurveKey {
                time: i as f64,
                value: 0.,
                interpolation: 2,
                left: None,
                right: None,
            })
            .collect(),
    );
    assert!(commit(&lua, &ctx, &id, oversized).is_err());
    lua.load("assert(c.Length==1 and c:GetValueAtTime(0)==7)")
        .exec()
        .unwrap();
    let actor = Rc::new(RefCell::new(ctx.borrow().fork_for_actor("worker")));
    let (alua, _) = vm(&actor);
    alua.globals()
        .set("c", world::instance(&alua, &actor, &id).unwrap())
        .unwrap();
    actor.borrow_mut().effects.insert(
        "mutations".into(),
        json!(vec![json!({"kind":"padding"}); 4096]),
    );
    let before = actor.borrow().nodes.len();
    assert!(alua.load("return c:Clone()").eval::<Value>().is_err());
    assert_eq!(actor.borrow().nodes.len(), before);
    alua.load("assert(c:GetValueAtTime(0)==7)").exec().unwrap();
}

#[test]
fn curve_edits_invalidate_a_stale_actor_destroy() {
    let (lua, root, _) = setup();
    lua.load(
        "c=Instance.new('FloatCurve',workspace);c.Name='Curve';c:InsertKey(FloatCurveKey.new(0,1))",
    )
    .exec()
    .unwrap();
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let (alua, _) = vm(&actor);
    alua.load("workspace.Curve:Destroy()").exec().unwrap();
    lua.load("c:InsertKey(FloatCurveKey.new(1,2))")
        .exec()
        .unwrap();
    let report =
        actor_shadow::merge_actor_journal(&lua, &root, &actor, "worker", &rows(&actor)).unwrap();
    assert_eq!(report.applied, 0);
    assert_eq!(report.conflicts.len(), 1);
    assert!(report.conflicts[0].starts_with("stale Actor destroy mutation"));
    lua.load("assert(workspace.Curve.Length==2)")
        .exec()
        .unwrap();
}

#[test]
fn markers_are_sorted_snapshots_and_replace_at_float_precision() {
    let (lua, _, queue) = setup();
    lua.load(
        r#"
        local c = Instance.new("MarkerCurve")
        local changes = 0
        c:GetPropertyChangedSignal("Length"):Connect(function() changes += 1 end)
        function markerChanges() return changes end
        assert(c.Length == 0 and #c:GetMarkers() == 0)
        local a = c:InsertMarkerAtTime(2, "land")
        local b = c:InsertMarkerAtTime(0.25, "start")
        local d = c:InsertMarkerAtTime(1, "jump")
        assert(a[1] and a[2] == 1 and b[1] and b[2] == 1 and d[1] and d[2] == 2)
        local snapshot = c:GetMarkers()
        assert(#snapshot == 3 and snapshot[1].Time == 0.25 and snapshot[3].Value == "land")
        snapshot[1].Value = "changed"
        assert(c:GetMarkerAtIndex(1).Value == "start")
        local old = c:Clone()
        local r = c:InsertMarkerAtTime(1 + 2^-26, "stop")
        assert(not r[1] and r[2] == 2 and c.Length == 3)
        assert(c:GetMarkerAtIndex(2).Value == "stop" and snapshot[2].Value == "jump")
        assert(c:RemoveMarkerAtIndex(2, 0) == 0)
        assert(c:RemoveMarkerAtIndex(2, 8) == 2 and c.Length == 1)
        assert(c:RemoveMarkerAtIndex(1) == 1 and c.Length == 0)
        assert(old.Length == 3 and old:GetMarkerAtIndex(2).Value == "jump")
    "#,
    )
    .exec()
    .unwrap();
    step(&lua, &queue);
    assert_eq!(lua.load("return markerChanges()").eval::<i32>().unwrap(), 5);
}

#[test]
fn invalid_marker_edits_do_not_mutate_or_emit_changes() {
    let (lua, world, _) = setup();
    lua.load(
        r#"
        c = Instance.new("MarkerCurve")
        c:InsertMarkerAtTime(1, string.rep("a", 64))
    "#,
    )
    .exec()
    .unwrap();
    let before = rows(&world);
    lua.load(r#"
        for i, bad in {string.rep("a",65), "two\nlines", "a\0b", string.char(127), string.char(255)} do
            assert(not pcall(c.InsertMarkerAtTime, c, 1, bad), "accepted invalid marker #" .. i)
        end
        assert(not pcall(c.InsertMarkerAtTime, c, 0/0, "invalid"))
        assert(not pcall(c.InsertMarkerAtTime, c, math.huge, "invalid"))
        assert(not pcall(c.GetMarkerAtIndex, c, 0))
        assert(not pcall(c.GetMarkerAtIndex, c, 2))
        assert(not pcall(c.RemoveMarkerAtIndex, c, 1, -1))
        assert(not pcall(function() c.Length = 10 end))
        assert(c.Length == 1 and c:GetMarkerAtIndex(1).Value == string.rep("a",64))
    "#).exec().unwrap();
    assert_eq!(rows(&world), before);
    // The common method-parameter layer casts values before the string check.
    lua.load(
        r#"
        c:InsertMarkerAtTime(1, {})
        c:InsertMarkerAtTime(2, false)
        assert(c:GetMarkerAtIndex(1).Value == "{}" and c:GetMarkerAtIndex(2).Value == "false")
    "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn marker_records_reject_invalid_order_class_and_text() {
    let (_, world, _) = setup();
    for (class, keys) in [
        (
            "MarkerCurve",
            json!([{"time":1.0,"value":"a"},{"time":1.0,"value":"b"}]),
        ),
        ("MarkerCurve", json!([{"time":0.0,"value":"a\tb"}])),
        ("RotationCurve", json!([{"time":0.0,"value":"b"}])),
    ] {
        let record = json!({"class_name":class,"curve_state":{"kind":"Marker","keys":keys}});
        assert!(import_state(&world, "marker", &record).is_err());
    }
}

#[test]
fn root_marker_journal_records_changes_without_copying_all_previous_keys() {
    let (lua, world, _) = setup();
    let start = Instant::now();
    lua.load(
        r#"
        local curve = Instance.new("MarkerCurve")
        for i = 1, 144 do curve:InsertMarkerAtTime(i / 8, "footstep") end
        assert(curve.Length == 144 and curve:GetMarkerAtIndex(144).Time == 18)
    "#,
    )
    .exec()
    .unwrap();
    let elapsed = start.elapsed();
    let changes = rows(&world);
    let bytes = serde_json::to_vec(&changes).unwrap().len();
    eprintln!("144 marker edits: {elapsed:?}, {bytes} journal bytes");
    assert_eq!(changes.last().unwrap()["length"], 144);
    assert_eq!(changes.last().unwrap()["old_length"], 143);
    // The journal also holds the create rows of the engine services a client
    // starts with (world::REAL_CLIENT_SERVICES) and of the children the
    // engine makes under them (Stats' items and the like), about 5 KiB.
    assert!(bytes < 30 * 1024);
}

#[test]
fn marker_journal_limit_is_atomic_and_actor_payloads_survive_replay() {
    let (lua, root, _) = setup();
    lua.load(
        r#"
        c = Instance.new("MarkerCurve", workspace)
        c.Name = "Track"
        c:InsertMarkerAtTime(1, "initial")
    "#,
    )
    .exec()
    .unwrap();
    root.borrow_mut().effects.insert(
        "mutations".into(),
        json!([{"kind":"other","padding":"x".repeat(JOURNAL_BYTES)}]),
    );
    assert!(lua
        .load("c:InsertMarkerAtTime(2, 'blocked')")
        .exec()
        .is_err());
    lua.load("assert(c.Length == 1 and c:GetMarkerAtIndex(1).Value == 'initial')")
        .exec()
        .unwrap();
    root.borrow_mut().effects.clear();
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let (alua, _) = vm(&actor);
    alua.load(
        r#"
        local c = workspace.Track
        c:InsertMarkerAtTime(1, "replaced")
        c:InsertMarkerAtTime(2, "appended")
        c:RemoveMarkerAtIndex(1)
    "#,
    )
    .exec()
    .unwrap();
    let journal = rows(&actor);
    assert_eq!(journal.len(), 3);
    assert!(journal
        .iter()
        .all(|r| r["before"].is_string() && r["data"]["kind"] == "Marker"));
    let report =
        actor_shadow::merge_actor_journal(&lua, &root, &actor, "worker", &journal).unwrap();
    assert!(report.conflicts.is_empty());
    assert_eq!(report.applied, 3);
    lua.load("assert(c.Length == 1 and c:GetMarkerAtIndex(1).Value == 'appended')")
        .exec()
        .unwrap();
    assert!(rows(&root)
        .iter()
        .all(|r| r.get("data").is_none() && r.get("before").is_none()));
}

#[test]
fn composite_layouts_are_named_ordered_lazy_and_sample_as_engine_types() {
    let (lua, _, _) = setup();
    lua.load(r#"
        local T = Enum.CompositeValueCurveType
        for _, case in {
            {T.ColorRGB, {"R","G","B"}, {.25,.5,.75}, Color3.new(.25,.5,.75)},
            {T.ColorHSV, {"H","S","V"}, {.5,1,1}, Color3.new(0,1,1)},
            {T.NumberRange, {"Min","Max"}, {-4,9}, NumberRange.new(-4,9)},
            {T.Rect, {"MinX","MaxX","MinY","MaxY"}, {-3,7,-5,12}, Rect.new(-3,-5,7,12)},
            {T.UDim, {"Scale","Offset"}, {.25,-6}, UDim.new(.25,-6)},
            {T.UDim2, {"ScaleX","OffsetX","ScaleY","OffsetY"}, {.5,8,.75,-4}, UDim2.new(.5,8,.75,-4)},
            {T.Vector2, {"X","Y"}, {-2,6}, Vector2.new(-2,6)},
            {T.Vector3, {"X","Y","Z"}, {-3,4,-2}, Vector3.new(-3,4,-2)}
        } do
            local parent = Instance.new("CompositeValueCurve")
            assert(parent.CurveType == T.NumberRange)
            parent.CurveType = case[1]
            local zero = parent:GetValueAtTime(0)
            assert(typeof(zero) == typeof(case[4]) and #parent:GetChildren() == 0)
            local first = Instance.new("FloatCurve", parent)
            first.Name = case[2][1]
            local children = parent:GetComponentCurves()
            assert(#children == #case[2] and children[1] == first)
            for i, child in children do
                assert(child.Name == case[2][i] and child.ClassName == "FloatCurve")
                assert(child.Length == 0 and child.Parent == parent)
                child:InsertKey(FloatCurveKey.new(0,0,Enum.KeyInterpolationMode.Linear))
                child:InsertKey(FloatCurveKey.new(2,2 * case[3][i]))
                assert(parent:GetComponentCurves()[i] == child)
            end
            local sample = parent:GetValueAtTime(1)
            assert(sample == case[4], tostring(case[1])..": "..tostring(sample))
            assert(parent:Clone():GetValueAtTime(1) == sample)
        end
    "#).exec().unwrap();
}

#[test]
fn composite_sampling_selects_float_children_without_changing_the_hierarchy() {
    let (lua, _, _) = setup();
    lua.load(
        r#"
        local c = Instance.new("CompositeValueCurve")
        c.CurveType = Enum.CompositeValueCurveType.ColorRGB
        Instance.new("Folder", c).Name = "R"
        local g = Instance.new("FloatCurve", c)
        g.Name = "G"
        g:InsertKey(FloatCurveKey.new(1,.75))
        assert(c:GetValueAtTime(1) == Color3.new(0,.75,0))
        assert(#c:GetChildren() == 2)
        assert(c:GetComponentCurves()[2] == g and #c:GetChildren() == 4)
        assert(not pcall(function() c.CurveType = Enum.RotationOrder.XYZ end))
        c.CurveType = Enum.CompositeValueCurveType.Vector2
        assert(c:GetValueAtTime(1) == Vector2.zero and #c:GetChildren() == 4)
        g.Name = "X"
        assert(c:GetValueAtTime(1) == Vector2.new(.75, 0))
        c:GetComponentCurves()[2]:Destroy()
        assert(c:GetValueAtTime(1) == Vector2.new(.75, 0))
    "#,
    )
    .exec()
    .unwrap();
}
