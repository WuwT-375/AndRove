use super::{World, WorldRef};
use crate::rust_host::signals;
use crate::rust_host::{install_bindings, scheduler};
use mlua::{Lua, MultiValue, Result, Value};
use serde_json::json;
use std::time::{Duration, Instant};
use std::{cell::RefCell, rc::Rc};

fn setup() -> Result<(Lua, WorldRef, scheduler::SchedulerRef)> {
    let lua = Lua::new();
    let world = Rc::new(RefCell::new(
        World::from_snapshot(
            &json!({
                "version":1,"sequence":1,"services":{"Workspace":"ws","RunService":"run"},
                "nodes":[
                    {"id":"game","class_name":"DataModel","name":"game"},
                    {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
                    {"id":"run","class_name":"RunService","name":"RunService","parent":"game","server_owned":true}
                ]
            }),
            None,
        )
        .unwrap(),
    ));
    let queue = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &queue)?;
    install_bindings(&lua, &world)?;
    lua.load(
        "cs = game:GetService('CollectionService'); folder = Instance.new('Folder',workspace)",
    )
    .exec()?;
    Ok((lua, world, queue))
}

fn drain(lua: &Lua, queue: &scheduler::SchedulerRef) {
    let report = scheduler::step(lua, queue, Instant::now(), Duration::from_secs(1));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

#[test]
fn membership_and_reverse_lookup_are_live_and_scoped() -> Result<()> {
    let (lua, _world, _queue) = setup()?;
    lua.load(
        r#"
        local a, b = Instance.new("Part",folder), Instance.new("Part",workspace)
        a:AddTag("Quest")
        b:AddTag("Quest")
        local all = cs:CreateCollection("BasePart.Quest")
        local localOnly = cs:CreateCollection("Part.Quest[$Score>=3]", folder)
        assert(typeof(all) == "Collection")
        assert(all.Query == "BasePart.Quest" and all.Root == workspace and localOnly.Root == folder)
        assert(all.Enabled and all:GetCount() == 2 and localOnly:GetCount() == 0)
        assert(cs:GetCollections(a)[1] == all and #cs:GetCollections(b) == 1)
        a:SetAttribute("Score", 4)
        assert(localOnly:GetCount() == 1 and table.find(cs:GetCollections(a),localOnly))
        local seen = {}
        function localOnly.OnAdded(p) table.insert(seen,"+" .. p.Name) end
        function localOnly.OnRemoved(p) table.insert(seen,"-" .. p.Name) end
        assert(#seen == 1 and seen[1] == "+Part")
        a:RemoveTag("Quest")
        assert(localOnly:GetCount() == 0 and all:GetCount() == 1 and #cs:GetCollections(a) == 0)
        b:SetAttribute("Score", 6)
        b.Name = "Second"
        b.Parent = folder
        b:SetAttribute("Score", 6)
        assert(#seen == 3 and seen[2] == "-Part" and seen[3] == "+Second",
            table.concat(seen,",") .. ":" .. tostring(localOnly:GetCount()) .. ":" .. #folder:QueryDescendants(localOnly.Query))
        localOnly.Enabled = false
        localOnly.Enabled = false
        assert(localOnly:GetCount()==0 and #seen == 4 and #cs:GetCollections(b) == 1)
        localOnly.Enabled = true
        assert(localOnly:GetCount()==1 and #seen == 5)
        localOnly:Destroy()
        localOnly:Destroy()
        assert(#seen == 6 and #cs:GetCollections(b) == 1)
        assert(not pcall(function() localOnly:ForEach(function() end) end))
        folder:Destroy()
        assert(all:GetCount() == 0 and #cs:GetCollections(b) == 0)
    "#,
    )
    .exec()
}

#[test]
fn callbacks_can_read_and_update_the_joining_instance() -> Result<()> {
    let (lua, _world, queue) = setup()?;
    lua.load(
        r#"
        local entered, exited = 0, 0
        local c = cs:CreateCollection("Part#Ready[Anchored=true]", folder)
        function c.OnAdded(p)
            assert(p.Name == "Ready" and p.Anchored and p.Parent == folder)
            entered += 1
            p.Transparency = 0.5
            p.Name = "Done"
        end
        function c.OnRemoved(p)
            assert(p.Name == "Done" and p.Transparency == 0.5)
            exited += 1
        end
        local part = Instance.new("Part")
        part.Name, part.Anchored = "Ready",true
        part.Parent = folder
        assert(entered == 1 and exited == 1 and c:GetCount() == 0)
        part.Name = "Ready"
        assert(entered == 2 and exited == 2 and c:GetCount() == 0)
        part.Anchored = false
        part.Name = "Ready"
        part.Anchored = true
        assert(entered == 3 and exited == 3 and c:GetCount() == 0)
    "#,
    )
    .exec()?;
    drain(&lua, &queue);
    Ok(())
}

#[test]
fn collection_callbacks_never_observe_partial_or_stale_joins() -> Result<()> {
    let (lua, _world, queue) = setup()?;
    lua.load(
        r#"
        local group = Instance.new("Model")
        local a = Instance.new("Part", group)
        local b = Instance.new("Part", group)
        local c = cs:CreateCollection("Model > Part", folder)
        local added, removed, partial, stale = 0, 0, false, false
        function c.OnAdded(p)
            partial = partial or c:GetCount() ~= added or table.find(cs:GetCollections(p),c) ~= nil
            stale = stale or p.Parent ~= group
            added += 1
            local other = p == a and b or a
            other.Parent = workspace
        end
        function c.OnRemoved() removed += 1 end
        group.Parent = folder
        assert(not partial, "OnAdded observed itself before finishing")
        assert(not stale, "OnAdded called after a sibling left")
        assert(added == 1 and removed == 0 and c:GetCount() == 1)
        c:Destroy()
        assert(removed == 1)
    "#,
    )
    .exec()?;
    drain(&lua, &queue);
    Ok(())
}

#[test]
fn callback_loops_are_isolated_from_other_collections_and_world_edits() -> Result<()> {
    let (lua, _world, queue) = setup()?;
    lua.load(
        r#"
        local looping = cs:CreateCollection("Part#Loop", folder)
        local healthy = cs:CreateCollection("Part", folder)
        function looping.OnAdded(p) p.Name = "Other" end
        function looping.OnRemoved(p) p.Name = "Loop" end
        local item = Instance.new("Part", folder)
        item.Name = "Loop"
        assert(not looping.Enabled and healthy:GetCount() == 1)
        item.Name = "Done"
        assert(#cs:GetCollections(item) == 1 and cs:GetCollections(item)[1] == healthy)
    "#,
    )
    .exec()?;
    drain(&lua, &queue);
    Ok(())
}

#[test]
fn collection_can_reenable_itself_from_a_removal_callback() -> Result<()> {
    let (lua, _world, queue) = setup()?;
    lua.load(
        r#"
        for _ = 1, 3 do Instance.new("Part", folder) end
        local c = cs:CreateCollection("Part", folder)
        local removed, added = 0, 0
        function c.OnAdded() added += 1 end
        function c.OnRemoved()
            removed += 1
            if removed == 1 then c.Enabled = true end
        end
        c.Enabled = false
        assert(c.Enabled and c:GetCount() == 3, "lost members during re-enable")
        assert(added == 6 and removed == 3, "missed transition")
        c:Destroy()
        assert(removed == 6)
    "#,
    )
    .exec()?;
    drain(&lua, &queue);
    Ok(())
}

#[test]
fn a_disabled_collection_does_not_leave_partially_bound_members_on_reentry() -> Result<()> {
    let (lua, world, queue) = setup()?;
    lua.load(
        r#"
        c = cs:CreateCollection("Part", folder)
        entered, exited, beats = 0, 0, 0
        function c.OnAdded(p)
            entered += 1
            if entered == 1 then c.Enabled = false end
        end
        function c.OnRemoved() exited += 1 end
        function c.OnHeartbeat() beats += 1 end
        local p = Instance.new("Part", folder)
        assert(not c.Enabled and c:GetCount() == 0 and entered == 1 and exited == 1)
        c.Enabled = true
        assert(c:GetCount() == 1 and entered == 2)
    "#,
    )
    .exec()?;
    signals::fire(
        &lua,
        &world,
        "run",
        "Heartbeat",
        MultiValue::from_vec(vec![Value::Number(0.1)]),
    )?;
    drain(&lua, &queue);
    lua.load("assert(beats == 1)").exec()
}

#[test]
fn radius_queries_handle_stacked_targets_and_weld_motion() -> Result<()> {
    let (lua, _world, _queue) = setup()?;
    lua.load(r#"
        local root=Instance.new("Part",folder)
        local beacon=Instance.new("Part",folder)
        beacon.Name="Beacon"
        root.CFrame=CFrame.new(0,-8,0)
        beacon.CFrame=CFrame.new(0,-4,0)
        local weld=Instance.new("WeldConstraint",root)
        weld.Part0=root; weld.Part1=beacon
        local target=Instance.new("Part",folder)
        target.Name="Target"
        target.CFrame=CFrame.new(0,0,0)
        local q="Part#Target:in-radius(1,#Beacon)"
        local nearby=cs:CreateCollection(q,folder)
        local events=""
        function nearby.OnAdded() events ..= "+" end
        function nearby.OnRemoved() events ..= "-" end
        root.CFrame=CFrame.new(0,-5,0)
        assert(beacon.Position.Y==-1 and events=="+","weld in")
        root.CFrame=CFrame.new(0,-8,0)
        assert(beacon.Position.Y==-4 and events=="+-","weld out")
        nearby:Destroy()
        for i=1,1500 do
            local b=Instance.new("Part",folder)
            b.Name="Beacon"
            b.CFrame=CFrame.new(0,i*4,0)
            local t=Instance.new("Part",folder)
            t.Name="Target"
            t.CFrame=CFrame.new(0,i*4+2,0)
        end
        assert(#folder:QueryDescendants(q)==0)
        local live=cs:CreateCollection(q,folder)
        target.CFrame=CFrame.new(0,6001,0)
        assert(live:GetCount()==1 and folder:QueryDescendants(q)[1]==target)
    "#).exec()
}

#[test]
fn radius_motion_callbacks_and_disabled_frame_delivery() -> Result<()> {
    let (lua, world, queue) = setup()?;
    lua.load(
        r#"
        local anchor = Instance.new("Part",folder)
        anchor.Name = "Beacon"
        anchor.CFrame = CFrame.new(0, 0, 0)
        part = Instance.new("Part",folder)
        part.Name = "Mover"
        part.CFrame = CFrame.new(0, 0, 25)
        nearby = cs:CreateCollection("Part#Mover:in-radius(8,#Beacon)",folder)
        local hits = {}
        function nearby.OnAdded(obj) table.insert(hits, "in") end
        function nearby.OnRemoved(obj) table.insert(hits, "out") end
        part.Position = Vector3.new(0,0,5)
        assert(#hits==1 and hits[1]=="in", "Position")
        anchor.CFrame = CFrame.new(0,0,-10)
        assert(#hits==2 and hits[2]=="out", "CFrame")
        anchor.CFrame = CFrame.new()
        ticks = 0
        function nearby.OnHeartbeat() ticks += 1 end
    "#,
    )
    .exec()?;
    signals::fire(
        &lua,
        &world,
        "run",
        "Heartbeat",
        MultiValue::from_vec(vec![Value::Number(0.25)]),
    )?;
    lua.load("nearby.Enabled=false; nearby.Enabled=true")
        .exec()?;
    drain(&lua, &queue);
    lua.load("assert(ticks==0, 'pending heartbeat survived')")
        .exec()
}

#[test]
fn received_updates_subtree_moves_and_legacy_collection_lookup() -> Result<()> {
    let (lua, world, queue) = setup()?;
    lua.load(
        r#"
        local item=Instance.new("Configuration",folder)
        local unparented=Instance.new("Configuration")
        assert(#cs:GetCollection("Configuration")==1 and cs:GetCollection("Configuration")[1]==item)
        item:Destroy()
        assert(#cs:GetCollection("Configuration")==0)
        local model = Instance.new("Model")
        local p = Instance.new("Part",model)
        local byClass=cs:CreateCollection("BasePart", folder)
        assert(byClass:GetCount()==0)
        model.Parent=folder
        assert(byClass:GetCount()==1)
        model.Parent=nil
        assert(byClass:GetCount()==0)
        remote=cs:CreateCollection("Part#Reward")
        trace=""
        function remote.OnAdded(p) trace..="+" end
        function remote.OnRemoved(p) trace..="-" end
    "#,
    )
    .exec()?;
    let apply = |seq: u64, act: serde_json::Value| {
        super::apply_delta_with_lua(
            &lua,
            &world,
            &json!({"version":1,"delta":true,"sequence":seq,"actions":act}),
            None,
        )
    };
    apply(
        2,
        json!([{"sequence":2,"kind":"create","node":{"id":"coin","class_name":"Part","name":"Reward","parent":"ws"}}]),
    )?;
    assert!(apply(
        4,
        json!([
            {"sequence":3,"kind":"set","id":"coin","property":"Name","value":"Hidden"},
            {"sequence":4,"kind":"create","node":{"name":"Invalid"}}
        ])
    )
    .is_err());
    lua.load("assert(trace=='+' and remote:GetCount()==1)")
        .exec()?;
    apply(3, json!([{"sequence":3,"kind":"destroy","id":"coin"}]))?;
    drain(&lua, &queue);
    lua.load("assert(trace=='+-' and remote:GetCount()==0)")
        .exec()
}

#[test]
fn joint_selectors_follow_competing_welds_and_vehicle_hinges() -> Result<()> {
    let (lua, _world, _queue) = setup()?;
    lua.load(r#"
        local a,b=Instance.new("Part",folder),Instance.new("Part",folder)
        local x,y=Instance.new("WeldConstraint",folder),Instance.new("WeldConstraint",folder)
        x.Part0=a; x.Part1=b
        y.Part0=a; y.Part1=b
        local q="WeldConstraint[Active=true]"
        local active=cs:CreateCollection(q,folder)
        local function check()
            assert(x.Active~=y.Active,"redundant weld")
            local expected=x.Active and x or y
            assert(active:GetCount()==1,"live active count")
            assert(table.find(cs:GetCollections(expected),active),"wrong live weld")
            local found=folder:QueryDescendants(q)
            assert(#found==1 and found[1]==expected,"active weld")
        end
        check()
        local first=x.Active and x or y
        first.Enabled=false
        check()
        assert(not first.Active)
        local seat=Instance.new("VehicleSeat",folder)
        local hinges="VehicleSeat[AreHingesDetected>0]"
        local seats=cs:CreateCollection(hinges,folder)
        local hinge=Instance.new("Rotate",folder)
        hinge.Part0=seat; hinge.Part1=b
        assert(seat.AreHingesDetected==1,"hinge")
        assert(seats:GetCount()==1 and #folder:QueryDescendants(hinges)==1)
        hinge.Part1=nil
        assert(seat.AreHingesDetected==0 and seats:GetCount()==0)
        local button=Instance.new("TextButton",folder)
        button.Active=true
        assert(folder:QueryDescendants("TextButton[Active=true]")[1]==button)
    "#).exec()
}

#[test]
fn mass_selectors_follow_welded_members_and_anchor_changes() -> Result<()> {
    let (lua, _world, _queue) = setup()?;
    lua.load(r#"
        local a=Instance.new("Part",folder)
        a.Name="Root"
        a.Size=Vector3.one
        local b=Instance.new("Part",folder)
        b.Size=Vector3.one
        local weld=Instance.new("WeldConstraint",folder)
        weld.Part0=a; weld.Part1=b
        local heavy=cs:CreateCollection("Part#Root[AssemblyMass>10]",folder)
        local large=cs:CreateCollection("Part[Mass>10]",folder)
        local events=""
        function heavy.OnAdded(p) assert(p==a); events ..= "+" end
        function heavy.OnRemoved(p) assert(p==a); events ..= "-" end
        local function check(n,m)
            assert((a.AssemblyMass>10)==(n==1))
            assert(heavy:GetCount()==n,"live assembly")
            assert(large:GetCount()==m,"live part")
            assert(#folder:QueryDescendants("Part#Root[AssemblyMass>10]")==n,"assembly")
            assert(#folder:QueryDescendants("Part[Mass>10]")==m,"part")
        end
        check(0,0)
        b.Size=Vector3.one*4
        check(1,1)
        weld.Enabled=false
        assert(events=="+-",events)
        check(0,1)
        weld.Enabled=true
        assert(events=="+-+",events)
        check(1,1)
        weld.Part1=nil
        check(0,1)
        weld.Part1=b
        check(1,1)
        b.Size=Vector3.one
        check(0,0)
        b.Anchored=true
        check(1,0)
        b.Anchored=false
        check(0,0)
    "#).exec()
}

#[test]
fn nested_selectors_only_rescan_for_inputs_they_read() -> Result<()> {
    let (lua, world, _queue) = setup()?;
    lua.load(r#"
        group=Instance.new("Model",folder)
        p=Instance.new("Part",group)
        p.Name="Mover"
        beacon=Instance.new("Part",folder)
        beacon.Name="Beacon"
        children=cs:CreateCollection("Model > Part#Mover",folder)
        tagged=cs:CreateCollection("Model > Part:not(.Hidden)",folder)
        nearby=cs:CreateCollection("Part#Mover:in-radius(8,#Beacon)",folder)
        visible=cs:CreateCollection("Model > Part:not([Transparency>=0.5])",folder)
        for i=1,20 do
            p.Transparency=i/20
            assert(visible:GetCount()==(if i<10 then 1 else 0))
        end
        assert(children:GetCount()==1 and tagged:GetCount()==1 and nearby:GetCount()==1)
    "#).exec()?;
    let counts = || super::live_collections::scan_counts(&lua, &world);
    assert_eq!(&counts()[..3], &[1, 1, 1]);
    lua.load(r#"
        p.Position=Vector3.new(20,0,0)
        assert(nearby:GetCount()==0)
        p:AddTag("Hidden")
        assert(tagged:GetCount()==0)
        assert(children:GetCount()==1)
    "#).exec()?;
    assert_eq!(counts()[0], 1);
    lua.load(r#"
        p.Name="Other"
        assert(children:GetCount()==0)
        p.Name="Mover"
        assert(children:GetCount()==1)
        group.Parent=workspace
        assert(children:GetCount()==0)
    "#).exec()
}

#[test]
fn simple_selectors_track_many_leaf_edits_without_rescanning() -> Result<()> {
    let (lua, world, _queue) = setup()?;
    lua.load(
        r#"
        local scope=Instance.new("Model",folder)
        local q=cs:CreateCollection("BasePart.Beacon[$Index>0]",folder)
        local alive=cs:CreateCollection("BasePart.Beacon:not([$Dead])",folder)
        for i=1,256 do
            local p=Instance.new("Part",scope)
            p.Name="Item"..i
            p:AddTag("Beacon")
            p:SetAttribute("Index", i)
            assert(q:GetCount()==i)
            assert(alive:GetCount()==i)
            p:SetAttribute("Dead", true)
            assert(alive:GetCount()==i-1)
            p:SetAttribute("Dead", nil)
            assert(alive:GetCount()==i)
        end
        scope.Parent=workspace
        assert(q:GetCount()==0)
        scope.Parent=folder
        assert(q:GetCount()==256)
        scope:Destroy()
        assert(q:GetCount()==0)
    "#,
    )
    .exec()?;
    assert_eq!(
        super::live_collections::scan_counts(&lua, &world),
        vec![1, 1]
    );
    Ok(())
}

#[test]
fn snapshots_lifetime_and_validation() -> Result<()> {
    let (lua, _world, _queue) = setup()?;
    lua.load(
        r#"
        a = Instance.new("Part",folder)
        do
            local c = cs:CreateCollection("Part",folder)
            seen = 0
            function c.OnAdded(item) seen += 1 end
        end
    "#,
    )
    .exec()?;
    lua.gc_collect()?;
    lua.load(
        r#"
        local c = cs:GetCollections(a)[1]
        assert(c and c:GetCount() == 1 and seen == 1)
        assert(not pcall(function() c.OnAdded=function() end end))
        assert(not pcall(function() c.Enabled = "no" end))
        assert(not pcall(function() c.Root = workspace end))
        assert(not pcall(function() c.Query = "Model" end))
        assert(not pcall(function() c.OnTuched = function() end end))
        assert(not pcall(function() c.OnPropertyChanged.NotARealProperty = function() end end))
        assert(not pcall(function() c.OnRemoved = true end))
        assert(not pcall(function() c:ForEach(function() coroutine.yield() end) end))
        assert(not pcall(function() cs:CreateCollection("Part >") end))
        local b = Instance.new("Part",folder)
        local n = 0
        c:ForEach(function(p)
            assert(p == a or p == b)
            n += 1
            p:Destroy()
            Instance.new("Part",folder)
        end)
        assert(n == 2 and seen == 4 and c:GetCount() == 2)
        local removed = 0
        function c.OnRemoved() removed += 1 end
        folder:Destroy()
        assert(removed == 2 and c:GetCount() == 0)
    "#,
    )
    .exec()
}

#[test]
fn member_signals_and_frame_callbacks_skip_departed_members() -> Result<()> {
    let (lua, world, queue) = setup()?;
    lua.load(
        r#"
        a = Instance.new("Part", folder)
        b = Instance.new("Folder", folder)
        c = cs:CreateCollection("Part, Folder",folder)
        events = {}
        function c.OnPropertyChanged.Transparency(p)
            table.insert(events, p == a and "prop" or "wrong")
        end
        function c.OnAttributeChanged.State(p)
            table.insert(events, p == a and "attr" or "wrong")
        end
        function c.OnChildAdded(p, child)
            table.insert(events, p == a and child.Name or "wrong")
        end
        ticks = {}
        local original = game:GetService("RunService")
        function c.OnHeartbeat(p,dt) ticks[p] = (ticks[p] or 0)+dt end
        assert(original == game:GetService("RunService"), "collection replaced RunService")
        a.Transparency = 0.25
        a:SetAttribute("State",5)
        Instance.new("StringValue", a).Name = "Payload"
    "#,
    )
    .exec()?;
    signals::fire(
        &lua,
        &world,
        "run",
        "Heartbeat",
        MultiValue::from_vec(vec![Value::Number(0.25)]),
    )?;
    drain(&lua, &queue);
    lua.load(r#"
        assert(#events == 3 and table.find(events,"attr") and table.find(events,"prop") and table.find(events,"Payload"))
        assert(ticks[a] == 0.25 and ticks[b] == 0.25, tostring(ticks[a])..":"..tostring(ticks[b]))
        a.Transparency = 0.5
        a:SetAttribute("State",6)
        a.Parent = workspace
        assert(c:GetCount() == 1)
        a.Parent = folder
        a:SetAttribute("State",7)
        b:Destroy()
    "#).exec()?;
    signals::fire(
        &lua,
        &world,
        "run",
        "Heartbeat",
        MultiValue::from_vec(vec![Value::Number(0.5)]),
    )?;
    drain(&lua, &queue);
    lua.load(
        r#"
        assert(#events == 4 and events[4] == "attr", table.concat(events,","))
        assert(ticks[a] == 0.75 and ticks[b] == 0.25)
        c.Enabled = false
        a.Transparency = 1
        c:Destroy()
    "#,
    )
    .exec()?;
    signals::fire(
        &lua,
        &world,
        "run",
        "Heartbeat",
        MultiValue::from_vec(vec![Value::Number(1.)]),
    )?;
    drain(&lua, &queue);
    lua.load("assert(#events == 4 and ticks[a] == 0.75)").exec()
}
