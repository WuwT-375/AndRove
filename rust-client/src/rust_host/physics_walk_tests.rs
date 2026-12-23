//! Compare locally simulated Humanoids with the terrain cases in humanoid_motion.
use super::*;

fn run(body: &str) {
    run_after(body, "");
}

fn run_after(body: &str, after: &str) {
    let (lua, world, sched) = tests::setup_world(vec![]);
    let setup = r#"
        local v = Vector3.new
        local function block(x, y, z, sx, sy, sz, class)
            local p = Instance.new(class or "Part", workspace)
            p.Anchored = true
            p.Size = v(sx, sy, sz)
            p.CFrame = CFrame.new(x, y, z)
            return p
        end
        local rig = Instance.new("Model", workspace)
        local root = Instance.new("Part", rig)
        root.Name = "HumanoidRootPart"
        root.Size = v(2,2,1)
        root.CFrame = CFrame.new(0,3,0)
        local h = Instance.new("Humanoid", rig)
        h.HipHeight = 2
        h.WalkSpeed = 16
        local function walk()
            h:Move(v(1,0,0), false)
        end
        local function steps(n)
            for i=1,n do workspace:StepPhysics(1/60) end
        end
        local function ramp()
            local p = block(12,5,0,20,10,20,"WedgePart")
            p.CFrame = p.CFrame * CFrame.Angles(0,math.pi/2,0)
            return p
        end
    "#;
    lua.load(format!("{setup}\n{body}"))
        .set_name("walk")
        .exec()
        .unwrap();
    if !after.is_empty() {
        tests::pump_frames(&lua, &world, &sched, 1, 1./60.);
        lua.load(after).exec().unwrap();
    }
}

#[test]
fn filtered_step_drives_a_humanoid_through_a_welded_member() {
    run(r#"
        local limb = Instance.new("Part", rig)
        limb.Size = Vector3.one
        limb.CFrame = root.CFrame + v(0,2,0)
        limb.CanCollide = false
        limb.Massless = true
        local weld = Instance.new("WeldConstraint", root)
        weld.Part0, weld.Part1 = root, limb
        local loose = Instance.new("Part", rig)
        loose.Position = v(0,10,10)
        walk()
        workspace:StepPhysics(1/60, {loose})
        assert(root.Position == v(0,3,0))
        local frozen = loose.Position
        for i=1,20 do workspace:StepPhysics(1/60, {limb}) end
        assert(root.Position.X > 2, tostring(root.Position))
        assert(math.abs(root.Position.Y - 3) < .05, tostring(root.Position))
        assert((limb.Position - root.Position - v(0,2,0)).Magnitude < .01)
        assert(loose.Position == frozen)
    "#)
}

#[test]
fn disabled_state_machine_leaves_motion_and_collision_to_parts() {
    run(r#"
        h.EvaluateStateMachine=false
        h.Jump=true
        walk()
        steps(20)
        assert(math.abs(root.Position.X)<.001,tostring(root.Position))
        assert(math.abs(root.Position.Y-1)<.01,tostring(root.Position))
        assert(h.MoveDirection.X>.9,tostring(h.MoveDirection))
        h.Jump=false
        root.CanCollide=false
        steps(15)
        assert(root.Position.Y<0,tostring(root.Position))
        root.CFrame=CFrame.new(0,3,0)
        root.AssemblyLinearVelocity=v(0,0,0)
        h.EvaluateStateMachine=true
        steps(10)
        assert(root.Position.X>2 and math.abs(root.Position.Y-3)<.01,tostring(root.Position))
    "#);
}

#[test]
fn moving_between_worlds_discards_the_last_conveyor_sample() {
    run(r#"
        local belt = block(0,-1,0,80,2,12)
        belt.AssemblyLinearVelocity = v(6,0,0)
        local scene = Instance.new("WorldModel",workspace)
        local other = block(0,-1,0,80,2,12)
        other.Parent = scene
        other.AssemblyLinearVelocity = v(-4,0,0)
        steps(3)
        assert(h:GetRelativeVelocityAtFloor().Magnitude < .01)
        rig.Parent = scene
        local relative = h:GetRelativeVelocityAtFloor()
        assert(math.abs(relative.X-root.AssemblyLinearVelocity.X-4)<.01,tostring(relative))
        scene:StepPhysics(1/60)
        assert(math.abs(root.AssemblyLinearVelocity.X+4)<.01,tostring(root.AssemblyLinearVelocity))
        assert(h:GetRelativeVelocityAtFloor().Magnitude < .01)
    "#);
}

#[test]
fn sampled_rider_rechecks_hip_clearance_and_slope_before_next_step() {
    run(r#"
        workspace.Gravity=0
        local ramp=block(0,0,0,12,1,12)
        ramp.CFrame=CFrame.new(0,20,0)*CFrame.Angles(0,0,math.rad(15))*CFrame.new(0,-.5,0)
        root.CFrame=CFrame.new(0,23,0)
        ramp.Material=Enum.Material.Brick
        ramp.AssemblyLinearVelocity=v(0,0,4)
        h.MaxSlopeAngle=40
        h:Move(Vector3.zero,false)
        steps(3)
        local function check(on,why)
            local m=h.FloorMaterial
            assert(m==(on and Enum.Material.Brick or Enum.Material.Air),why..": "..tostring(m))
            local rel=h:GetRelativeVelocityAtFloor()
            assert(math.abs(rel.Z-(on and 0 or 4))<.001,why..": "..tostring(rel))
        end
        check(true,"initial")
        h.HipHeight=1
        check(false,"shorter")
        h.HipHeight=2
        check(true,"restored")
        steps(1)
        h.MaxSlopeAngle=5
        check(false,"steep")
        h.MaxSlopeAngle=40
        check(true,"walkable")
        h.HipHeight=1
        h.Jump=true
        steps(1)
        assert(h.FloorMaterial==Enum.Material.Air)
        assert(math.abs(root.AssemblyLinearVelocity.Y)<.001,tostring(root.AssemblyLinearVelocity))
    "#);
}

#[test]
fn unsampled_floor_reads_follow_slope_limit_changes() {
    run(r#"
        local scene=Instance.new("WorldModel",workspace)
        rig.Parent=scene
        local ramp=block(0,0,0,10,1,10)
        ramp.Parent=scene
        ramp.CFrame=CFrame.Angles(0,0,math.rad(45))*CFrame.new(0,-.5,0)
        ramp.Material=Enum.Material.Brick
        ramp.AssemblyLinearVelocity=v(0,0,4)
        h.MaxSlopeAngle=30
        assert(h.FloorMaterial==Enum.Material.Air,tostring(h.FloorMaterial))
        assert(h:GetRelativeVelocityAtFloor().Magnitude<.001)
        h.MaxSlopeAngle=50
        assert(h.FloorMaterial==Enum.Material.Brick,tostring(h.FloorMaterial))
        assert(math.abs(h:GetRelativeVelocityAtFloor().Z+4)<.001)
    "#);
}

#[test]
fn corner_floor_probe_tracks_terrain_edits_and_partial_water_cells() {
    run(r#"
        local t=workspace.Terrain
        root.CFrame=CFrame.new(-.5,23,-.25)
        local lip=block(.4,19.9,.2,.18,.2,.18)
        lip.Material=Enum.Material.Slate
        lip.AssemblyLinearVelocity=v(7,0,0)
        local function check(visible, label)
            local material=if visible then Enum.Material.Slate else Enum.Material.Air
            assert(h.FloorMaterial==material,label.." "..tostring(h.FloorMaterial))
            local relative=h:GetRelativeVelocityAtFloor()
            assert(math.abs(relative.X+(if visible then 7 else 0))<.001,label.." "..tostring(relative))
        end
        check(true,"initial")
        local function fill(mat)
            t:FillBlock(CFrame.new(2,22,2),v(4,4,4),mat)
        end
        fill(Enum.Material.Rock)
        check(false,"solid")
        fill(Enum.Material.Air)
        check(true,"dug out")
        fill(Enum.Material.Water)
        check(true,"water")
        local region=Region3.new(v(0,20,0),v(4,24,4))
        local mats,occ=t:ReadVoxels(region,4)
        occ[1][1][1]=.5
        t:WriteVoxels(region,4,mats,occ)
        check(true,"partial water")
        fill(Enum.Material.Rock)
        check(false,"refill")
    "#);
}

#[test]
fn embedded_corner_cannot_sense_a_hidden_ledge() {
    run(r#"
        root.CFrame=CFrame.new(0,23,0)
        local lip=block(.9,19.9,.45,.18,.2,.18)
        lip.Material=Enum.Material.Slate
        lip.AssemblyLinearVelocity=v(7,0,0)
        local wall=block(.9,23,.45,.2,12,.2)
        local function check(visible)
            local material=if visible then Enum.Material.Slate else Enum.Material.Air
            assert(h.FloorMaterial==material,tostring(h.FloorMaterial))
            local relative=h:GetRelativeVelocityAtFloor()
            assert(math.abs(relative.X+(if visible then 7 else 0))<.001,tostring(relative))
        end
        check(false)
        wall.CanCollide=false
        check(true)
        wall.CanCollide=true
        local skip=Instance.new("NoCollisionConstraint",workspace)
        skip.Part0,skip.Part1=root,wall
        check(true)
        skip:Destroy()
        wall.Shape=Enum.PartType.Ball
        wall.Size=v(.2,.2,.2)
        check(false)
        wall.Position=v(.98,23,.53)
        check(true)
    "#);
}

#[test]
fn unsampled_ledge_support_drives_material_and_relative_velocity_together() {
    run(r#"
        local scene=Instance.new("WorldModel",workspace)
        rig.Parent=scene
        local base=block(0,-1.5,0,12,1,12)
        base.Parent=scene
        base.Material=Enum.Material.Grass
        base.AssemblyLinearVelocity=v(-3,0,0)
        local lip=block(.9,-.1,.45,.15,.2,.15)
        lip.Parent=scene
        lip.Material=Enum.Material.Slate
        lip.AssemblyLinearVelocity=v(7,0,0)
        local function check(material,speed)
            assert(h.FloorMaterial==material,tostring(h.FloorMaterial))
            local relative=h:GetRelativeVelocityAtFloor()
            assert(math.abs(relative.X-speed)<.001,tostring(relative))
        end
        check(Enum.Material.Slate,-7)
        local pair=Instance.new("NoCollisionConstraint",scene)
        pair.Part0,pair.Part1=root,lip
        check(Enum.Material.Air,0)
        root.CFrame=CFrame.new(0,2,0)
        check(Enum.Material.Grass,3)
        root.CFrame=CFrame.new(0,3,0)
        pair:Destroy()
        base:Destroy()
        check(Enum.Material.Slate,-7)
        lip.Position=v(.9,2.5,.45)
        check(Enum.Material.Air,0)
    "#);
}

#[test]
fn floor_material_before_first_step_tracks_local_support_and_air() {
    run(r#"
        local scene = Instance.new("WorldModel",workspace)
        rig.Parent = scene
        local function check(material)
            assert(h.FloorMaterial==material,tostring(h.FloorMaterial).." expected "..tostring(material))
        end
        check(Enum.Material.Air)
        local belt = block(0,-1,0,16,2,16)
        belt.Material = Enum.Material.Slate
        belt.Parent = scene
        check(Enum.Material.Slate)
        belt.Material = Enum.Material.Grass
        check(Enum.Material.Grass)
        local pair = Instance.new("NoCollisionConstraint",scene)
        pair.Part0,pair.Part1 = root,belt
        check(Enum.Material.Air)
        pair:Destroy()
        belt.CanCollide = false
        check(Enum.Material.Air)
        belt.CanCollide = true
        root.CFrame = CFrame.new(0,30,0)
        check(Enum.Material.Air)
        root.CFrame = CFrame.new(0,3,0)
        check(Enum.Material.Grass)
        h.EvaluateStateMachine = false
        check(Enum.Material.Air)
    "#);
}

#[test]
fn unsampled_floor_and_controller_sensor_observe_enabled_collision_pairs() {
    let (lua, ctx, _) = tests::hero_world();
    world::set_engine_property(&ctx, "hum", "FloorMaterial", json!(256), None).unwrap();
    lua.load(r#"
        local root = workspace.Hero.HumanoidRootPart
        local h = workspace.Hero.Humanoid
        local sensor = Instance.new("ControllerPartSensor",root)
        sensor.SearchDistance = 5
        sensor.UpdateType = Enum.SensorUpdateType.OnRead
        local belt = Instance.new("Part",workspace)
        belt.Anchored = true
        belt.Size = Vector3.new(20,1,20)
        belt.Position = Vector3.new(0,.5,0)
        belt.AssemblyLinearVelocity = Vector3.new(8,0,0)
        workspace.Baseplate.AssemblyLinearVelocity = Vector3.new(-3,0,0)
        local pair = Instance.new("NoCollisionConstraint",workspace)
        pair.Part0,pair.Part1 = belt,root
        local function check(part,velocity)
            local rel = h:GetRelativeVelocityAtFloor()
            assert(math.abs(rel.X-velocity)<.01,tostring(rel))
            assert(sensor.SensedPart==part,tostring(sensor.SensedPart))
        end
        check(workspace.Baseplate,3)
        local child = Instance.new("Part",belt)
        child.Anchored = true
        child.Size = Vector3.new(10,.25,10)
        child.Position = Vector3.new(0,.5,0)
        child.AssemblyLinearVelocity = Vector3.new(12,0,0)
        check(child,-12)
        child:Destroy()
        pair.Enabled = false
        check(belt,-8)
        pair.Enabled = true
        pair.Part0,pair.Part1 = root,belt
        check(workspace.Baseplate,3)
        pair.Parent = Instance.new("WorldModel",workspace)
        check(belt,-8)
        local foot = Instance.new("Part",workspace.Hero)
        foot.Position = Vector3.new(4,3,0)
        local weld = Instance.new("WeldConstraint",root)
        weld.Part0,weld.Part1 = root,foot
        pair.Part0 = foot
        pair.Parent = workspace
        local unrelated = Instance.new("NoCollisionConstraint",workspace)
        unrelated.Part0,unrelated.Part1 = belt,workspace.Baseplate
        check(workspace.Baseplate,3)
        weld.Enabled = false
        check(belt,-8)
    "#).exec().unwrap();
}

#[test]
fn unsampled_floor_velocity_uses_the_characters_own_world() {
    let (lua, ctx, _) = tests::hero_world();
    world::set_engine_property(&ctx, "hum", "FloorMaterial", json!(256), None).unwrap();
    lua.load(r#"
        local char = workspace.Hero
        local h = char.Humanoid
        local root = char.HumanoidRootPart
        root.CFrame = CFrame.new(0,3,0)
        root.AssemblyLinearVelocity = Vector3.new(3,0,0)
        workspace.Baseplate.AssemblyLinearVelocity = Vector3.new(6,0,0)
        local model = Instance.new("WorldModel", workspace)
        local belt = Instance.new("Part", model)
        belt.Anchored = true
        belt.Size = Vector3.new(20,2,20)
        belt.Position = Vector3.new(0,-1,0)
        belt.AssemblyLinearVelocity = Vector3.new(-8,0,0)
        char.Parent = model
        local function check(x)
            local rel = h:GetRelativeVelocityAtFloor()
            assert(math.abs(rel.X-x)<.01,tostring(rel).." expected "..x)
        end
        check(11)
        belt:Destroy()
        check(3)
        char.Parent = workspace
        check(-3)
        char.Parent = nil
        check(3)
    "#).exec().unwrap();
}

#[test]
fn unsampled_r6_floor_velocity_reaches_past_the_leg_and_ignores_decoration() {
    let (lua, ctx, _) = tests::hero_world();
    world::set_engine_property(&ctx, "hum", "RigType", json!(0), None).unwrap();
    world::set_engine_property(&ctx, "hum", "FloorMaterial", json!(256), None).unwrap();
    lua.load(r#"
        local char=workspace.Hero
        local h=char.Humanoid
        h.HipHeight=0
        local leg=Instance.new("Part",char)
        leg.Name="Left Leg"
        leg.Size=Vector3.new(1,2,1)
        workspace.Baseplate.AssemblyLinearVelocity=Vector3.new(6,0,0)
        local trim=Instance.new("Part",workspace)
        trim.Anchored=true
        trim.CanCollide=false
        trim.Size=Vector3.new(8,0.2,8)
        trim.Position=Vector3.new(0,1,0)
        assert(h.FloorMaterial==Enum.Material.Plastic and h.RigType==Enum.HumanoidRigType.R6)
        local rel=h:GetRelativeVelocityAtFloor()
        assert(math.abs(rel.X+6)<0.01,tostring(rel))
        workspace.Baseplate.AssemblyAngularVelocity=Vector3.new(0,2,0)
        char.HumanoidRootPart.CFrame=CFrame.new(0,3,2)
        rel=h:GetRelativeVelocityAtFloor()
        assert(math.abs(rel.X+10)<0.01,tostring(rel))
    "#).exec().unwrap();
}

#[test]
fn r6_leg_edits_refresh_active_and_sleeping_support_without_a_root_move() {
    let (lua, ctx, sched) = tests::hero_world();
    world::set_engine_property(&ctx, "hum", "RigType", json!(0), None).unwrap();
    let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1./60.);
    lua.load(r#"
        h=workspace.Hero.Humanoid
        root=workspace.Hero.HumanoidRootPart
        h.HipHeight=0
        leg=Instance.new("Part",workspace.Hero)
        leg.Name="Left Leg"
        leg.Anchored=true
        leg.CanCollide=false
        leg.CanTouch=false
        leg.Size=Vector3.new(1,2,1)
        workspace.Baseplate.AssemblyLinearVelocity=Vector3.new(6,0,0)
        h:Move(Vector3.zero,false)
    "#).exec().unwrap();
    step(5);
    lua.load(r#"
        assert(h.FloorMaterial==Enum.Material.Plastic,"initial: "..tostring(root.Position))
        assert(h:GetRelativeVelocityAtFloor().Magnitude<.01)
        leg.Size=Vector3.one
        assert(h.FloorMaterial==Enum.Material.Air,"moving: "..tostring(h.FloorMaterial))
        assert(math.abs(h:GetRelativeVelocityAtFloor().X-6)<.01,tostring(root.AssemblyLinearVelocity)..":"..tostring(h:GetRelativeVelocityAtFloor()))
        leg.Size=Vector3.new(1,2,1)
        assert(h.FloorMaterial==Enum.Material.Plastic)
        workspace.Baseplate.AssemblyLinearVelocity=Vector3.zero
    "#).exec().unwrap();
    step(30);
    let state = ensure_state(&lua);
    let runs = state.borrow().runs;
    step(5);
    assert_eq!(runs,state.borrow().runs);
    lua.load(r#"
        leg.Size=Vector3.one
        assert(h.FloorMaterial==Enum.Material.Air,"sleeping: "..tostring(h.FloorMaterial))
    "#).exec().unwrap();
    step(30);
    lua.load(r#"
        assert(math.abs(root.Position.Y-2)<.01,tostring(root.Position))
        leg.Name="OldLeg"
        assert(h.FloorMaterial==Enum.Material.Air,"renamed: "..tostring(h.FloorMaterial))
    "#).exec().unwrap();
    step(30);
    lua.load("assert(math.abs(root.Position.Y-1)<.01,tostring(root.Position))").exec().unwrap();
}

#[test]
fn changing_hip_height_resettles_a_sleeping_rig() {
    let (lua, ctx, sched) = tests::hero_world();
    let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1./60.);
    lua.load(r#"
        h=workspace.Hero.Humanoid
        root=workspace.Hero.HumanoidRootPart
        h:Move(Vector3.zero)
    "#).exec().unwrap();
    step(30);
    let state = ensure_state(&lua);
    let runs = state.borrow().runs;
    step(10);
    assert_eq!(state.borrow().runs, runs, "rig never slept");
    lua.load("h.HipHeight=4").exec().unwrap();
    step(30);
    lua.load("assert(math.abs(root.Position.Y-5)<.01,tostring(root.Position)); h.HipHeight=1").exec().unwrap();
    lua.load("assert(h.FloorMaterial==Enum.Material.Air,tostring(h.FloorMaterial))").exec().unwrap();
    step(30);
    lua.load("assert(math.abs(root.Position.Y-2)<.01,tostring(root.Position))").exec().unwrap();
}

#[test]
fn toggling_evaluation_wakes_and_resettles_a_sleeping_rig() {
    let (lua, ctx, sched) = tests::hero_world();
    let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1./60.);
    lua.load(r#"
        h=workspace.Hero.Humanoid
        root=workspace.Hero.HumanoidRootPart
        root.CanCollide=true
        materials={}
        h:GetPropertyChangedSignal("FloorMaterial"):Connect(function()
            table.insert(materials,h.FloorMaterial.Name)
        end)
        workspace.Baseplate.Material=Enum.Material.Brick
        h:Move(Vector3.zero)
    "#).exec().unwrap();
    step(5);
    lua.load("h.EvaluateStateMachine=false").exec().unwrap();
    step(30);
    lua.load("assert(math.abs(root.Position.Y-1)<.01,tostring(root.Position))").exec().unwrap();
    let state = ensure_state(&lua);
    let runs = state.borrow().runs;
    step(10);
    assert_eq!(state.borrow().runs, runs, "disabled controller kept stepping");
    lua.load(r#"
        assert(table.concat(materials,",")=="Brick,Air",table.concat(materials,","))
        workspace.Baseplate.Material=Enum.Material.Slate
    "#).exec().unwrap();
    step(5);
    lua.load(r#"
        assert(h.FloorMaterial==Enum.Material.Air and #materials==2)
        h.EvaluateStateMachine=true
    "#).exec().unwrap();
    step(5);
    lua.load("assert(table.concat(materials,',')=='Brick,Air,Slate',table.concat(materials,','))").exec().unwrap();
    lua.load("assert(math.abs(root.Position.Y-3)<.01,tostring(root.Position))").exec().unwrap();
}

#[test]
fn move_to_uses_only_the_remaining_time_before_its_deadline() {
    for (target, expected, reached) in [(3., 3., true), (4.8, 4., true), (9., 4., false)] {
        let (lua, ctx, sched) = tests::hero_world();
        lua.load(r#"
            h=workspace.Hero.Humanoid
            root=workspace.Hero.HumanoidRootPart
            h.WalkSpeed=0
            results={}
            h.MoveToFinished:Connect(function(ok) table.insert(results,ok) end)
        "#).exec().unwrap();
        lua.globals().set("goal",target).unwrap();
        lua.load(r#"
            h:MoveTo(Vector3.new(goal,3,0))
            for i=1,7 do workspace:StepPhysics(1) end
            workspace:StepPhysics(.8)
            assert(root.Position.X==0)
            h.WalkSpeed=20
            workspace:StepPhysics(.5)
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
        lua.globals().set("expected",expected).unwrap();
        lua.globals().set("reached",reached).unwrap();
        lua.load(r#"
            assert(math.abs(root.Position.X-expected)<.01,tostring(root.Position))
            assert(#results==1 and results[1]==reached,tostring(results[1]))
            assert(h.MoveDirection==Vector3.zero)
            assert(root.AssemblyLinearVelocity.Magnitude<.01)
        "#).exec().unwrap();
    }
}

#[test]
fn crossings_after_the_fractional_deadline_do_not_turn_timeouts_into_arrivals() {
    for moving in [false,true] {
        let (lua, ctx, sched) = tests::hero_world();
        lua.globals().set("moving",moving).unwrap();
        lua.load(r#"
            workspace.Gravity=0
            local h=workspace.Hero.Humanoid
            local root=workspace.Hero.HumanoidRootPart
            local target=Instance.new("Part",workspace)
            target.CanCollide=false
            target.Position=Vector3.new(5,3,0)
            h.WalkSpeed=0
            results={}
            h.MoveToFinished:Connect(function(ok) table.insert(results,tostring(ok)) end)
            h:MoveTo(target.Position,if moving then target else nil)
            for i=1,7 do workspace:StepPhysics(1) end
            workspace:StepPhysics(.995)
            -- At 5ms the separation is still 3 studs. At 12.5ms they cross.
            if moving then
                target.AssemblyLinearVelocity=Vector3.new(-400,0,0)
            else
                workspace.Baseplate.AssemblyLinearVelocity=Vector3.new(400,0,0)
            end
            workspace:StepPhysics(1/60)
            assert(math.abs((root.Position.X-target.Position.X)-5/3)<.01)
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
        lua.load("assert(table.concat(results,',')=='false',table.concat(results,','))").exec().unwrap();
    }
}

#[test]
fn staggered_move_deadlines_share_a_frame_without_stopping_other_walkers() {
    let (lua, ctx, sched) = tests::hero_world();
    lua.load(r#"
        local function walker(z)
            local rig = Instance.new("Model",workspace)
            local root = Instance.new("Part",rig)
            root.Name="HumanoidRootPart"
            root.Size=Vector3.new(2,2,1)
            root.CFrame=CFrame.new(0,3,z)
            local h=Instance.new("Humanoid",rig)
            h.HipHeight=2
            h.WalkSpeed=0
            return h,root
        end
        local a,ra=walker(8)
        local b,rb=walker(16)
        local c,rc=walker(24)
        a:MoveTo(Vector3.new(20,3,8))
        workspace:StepPhysics(.006)
        b:MoveTo(Vector3.new(20,3,16))
        for i=1,7 do workspace:StepPhysics(1) end
        workspace:StepPhysics(.99)
        a.WalkSpeed=100
        b.WalkSpeed=100
        c.WalkSpeed=100
        c:Move(Vector3.xAxis,false)
        workspace:StepPhysics(1/60)
        assert(math.abs(ra.Position.X-.4)<.001,tostring(ra.Position))
        assert(math.abs(rb.Position.X-1)<.001,tostring(rb.Position))
        assert(math.abs(rc.Position.X-100/60)<.001,tostring(rc.Position))
        assert(a.MoveDirection==Vector3.zero and b.MoveDirection==Vector3.zero)
        assert(c.MoveDirection==Vector3.xAxis)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
}

#[test]
fn fractional_deadline_stops_walking_but_not_conveyor_transport() {
    let (lua, ctx, sched) = tests::hero_world();
    lua.load(r#"
        local h=workspace.Hero.Humanoid
        local root=workspace.Hero.HumanoidRootPart
        h.WalkSpeed=0
        results={}
        h.MoveToFinished:Connect(function(ok) table.insert(results,tostring(ok)) end)
        h:MoveTo(Vector3.new(8,3,0))
        for i=1,7 do workspace:StepPhysics(1) end
        workspace:StepPhysics(.805)
        h.WalkSpeed=20
        workspace.Baseplate.AssemblyLinearVelocity=Vector3.new(10,0,0)
        workspace:StepPhysics(.5)
        -- Only .195s of walking, but the belt runs the entire .5s.
        assert(math.abs(root.Position.X-8.9)<.01,tostring(root.Position))
        assert(math.abs(root.AssemblyLinearVelocity.X-10)<.01,tostring(root.AssemblyLinearVelocity))
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
    lua.load("assert(table.concat(results,',')=='false',table.concat(results,','))").exec().unwrap();
}

#[test]
fn passive_move_to_expires_without_driving_the_body() {
    let (lua, ctx, sched) = tests::hero_world();
    lua.load(r#"
        local h=workspace.Hero.Humanoid
        local root=workspace.Hero.HumanoidRootPart
        root.CanCollide=true
        h.EvaluateStateMachine=false
        results={}
        h.MoveToFinished:Connect(function(ok) table.insert(results,tostring(ok)) end)
        h:MoveTo(Vector3.new(30,3,0))
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 85, 0.1);
    lua.load(r#"
        assert(table.concat(results,",")=="false",table.concat(results,","))
        assert(math.abs(workspace.Hero.HumanoidRootPart.Position.X)<.001)
    "#).exec().unwrap();
}

#[test]
fn manual_states_still_fire_without_automatic_evaluation() {
    let (lua, ctx, sched) = tests::hero_world();
    lua.load(r#"
        local h=workspace.Hero.Humanoid
        h.EvaluateStateMachine=false
        states={}
        h.StateChanged:Connect(function(_,new) table.insert(states,new.Name) end)
        h:ChangeState(Enum.HumanoidStateType.Flying)
        workspace:StepPhysics(.2)
        assert(h:GetState().Name=="Flying",h:GetState().Name)
        assert(workspace.Hero.HumanoidRootPart.Position.Y<0)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
    lua.load("assert(table.concat(states,',')=='Flying',table.concat(states,','))").exec().unwrap();
}

#[test]
fn disabled_running_does_not_emit_a_rejected_entry_speed() {
    let (lua, ctx, sched) = tests::hero_world();
    lua.load(r#"
        h=workspace.Hero.Humanoid
        speeds={}
        h.Running:Connect(function(speed) table.insert(speeds,speed) end)
        h:SetStateEnabled(Enum.HumanoidStateType.Running,false)
        h:ChangeState(Enum.HumanoidStateType.Freefall)
        h:Move(Vector3.xAxis)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 4, 1./60.);
    lua.load(r#"
        assert(#speeds==0,table.concat(speeds,","))
        h:SetStateEnabled(Enum.HumanoidStateType.Running,true)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
    lua.load("assert(#speeds==1 and speeds[1]==20,table.concat(speeds,','))").exec().unwrap();
}

#[test]
fn moving_goal_tracks_spin_acquired_halfway_through_ball_flight() {
    for side in [-1, 1] {
        run(&format!(r#"
        workspace.Gravity=0
        local floor=block(0,18,0,60,2,20)
        local target=block(0,22,0,2,2,2)
        target.Shape=Enum.PartType.Ball
        target.Anchored=false
        target.CanTouch=false
        target.CustomPhysicalProperties=PhysicalProperties.new(1,1,1)
        floor.CustomPhysicalProperties=target.CustomPhysicalProperties
        floor.AssemblyLinearVelocity=v(528,0,0)
        target.AssemblyLinearVelocity=v(0,-240,0)
        root.CFrame=CFrame.new(9,3,0)
        local side={side}
        h:MoveTo(target.Position+v(0,side*10,0),target)
        workspace:StepPhysics(1/60)
        -- Only the lower marker swings right past the rig. Both markers
        -- miss at the start, impact and end of this step.
        assert(target.CFrame.UpVector.Y<-.99,tostring(target.CFrame.UpVector))
        assert(target.AssemblyAngularVelocity.Z>370,tostring(target.AssemblyAngularVelocity))
        assert((h.MoveDirection==Vector3.zero)==(side<0),"wrong post-impact arc")
    "#));
    }
}

#[test]
fn moving_goal_follows_wall_rebound_even_without_touch_events() {
    for shape in ["Block", "Ball"] {
        run(&format!(r#"
            workspace.Gravity=0
            local target=block(4,20,0,1,1,1)
            target.Shape=Enum.PartType.{shape}
            target.Anchored=false
            target.CanTouch=false
            local wall=block(-3,20,0,1,6,12)
            wall.CustomPhysicalProperties=PhysicalProperties.new(1,0,1)
            target.CustomPhysicalProperties=wall.CustomPhysicalProperties
            target.AssemblyLinearVelocity=v(-720,0,0)
            h:MoveTo(target.Position,target)
            workspace:StepPhysics(1/60)
            assert(math.abs(target.Position.X-4)<.01,tostring(target.Position))
            assert(h.MoveDirection==Vector3.zero,"missed rebound crossing: {shape}")
        "#));
    }
}

#[test]
fn moving_goal_orbit_checks_height_at_the_crossing() {
    for height in [3, 20] {
        run(&format!(r#"
            workspace.Gravity=0
            local target=block(0,{height},10,1,1,1)
            target.CanCollide=false
            target.CanTouch=false
            target.Anchored=false
            target.AssemblyAngularVelocity=v(0,120*math.pi,0)
            h:MoveTo(v(10,{height},10),target)
            workspace:StepPhysics(1/60)
            assert((h.MoveDirection==Vector3.zero)==({height}==3),"wrong orbit height")
        "#));
    }
}

#[test]
fn moving_goal_turns_around_inside_the_arrival_radius() {
    run(r#"
        workspace.Gravity=0
        local target=block(4,3,5,1,1,1)
        target.Anchored=false
        target.CanTouch=false
        local wall=block(0,3,5,1,6,2)
        wall.CustomPhysicalProperties=PhysicalProperties.new(1,0,1)
        target.CustomPhysicalProperties=wall.CustomPhysicalProperties
        target.AssemblyLinearVelocity=v(-360,0,0)
        h:MoveTo(v(4,3,0),target)
        workspace:StepPhysics(1/60)
        assert(math.abs(target.Position.X-4)<.01,tostring(target.Position))
        assert(h.MoveDirection==Vector3.zero,"missed closest approach at impact")
    "#);
}

#[test]
fn moving_goal_turn_at_substep_boundary_matches_separate_steps() {
    for split in [false, true] {
        run(&format!(r#"
            workspace.Gravity=0
            local target=block(4,3,5,1,1,1)
            target.Anchored=false
            target.CanTouch=false
            local wall=block(0,3,5,1,6,2)
            wall.CustomPhysicalProperties=PhysicalProperties.new(1,0,1)
            target.CustomPhysicalProperties=wall.CustomPhysicalProperties
            target.AssemblyLinearVelocity=v(-180,0,0)
            h:MoveTo(v(4,3,0),target)
            if {split} then steps(2) else workspace:StepPhysics(2/60) end
            assert(math.abs(target.Position.X-4)<.01,tostring(target.Position))
            assert(h.MoveDirection==Vector3.zero,"missed substep boundary, split={split}")
        "#));
    }
}

#[test]
fn moving_goal_checks_the_rotated_offset_not_the_chord() {
    run(r#"
        workspace.Gravity=0
        local target=block(0,3,0,1,1,1)
        target.CanCollide=false
        target.CanTouch=false
        target.Anchored=false
        target.AssemblyAngularVelocity=v(0,60*math.pi,0)
        h:MoveTo(v(10,3,0),target)
        workspace:StepPhysics(1/60)
        assert(h.MoveDirection.Magnitude>.9,"chord crossed but goal stayed ten studs away")
    "#);
}

#[test]
fn moving_goal_detects_mid_orbit_arrival_even_after_a_full_turn() {
    run(r#"
        workspace.Gravity=0
        local target=block(0,3,10,1,1,1)
        target.CanCollide=false
        target.CanTouch=false
        target.Anchored=false
        target.AssemblyAngularVelocity=v(0,120*math.pi,0)
        h:MoveTo(v(10,3,10),target)
        workspace:StepPhysics(1/60)
        assert(h.MoveDirection==Vector3.zero,tostring(h.MoveDirection))
    "#);
}

#[test]
fn moving_goal_steers_each_substep_like_individual_frames() {
    run(r#"
        workspace.Gravity=0
        local target=block(18,3,0,1,1,1)
        target.CanCollide=false
        target.Anchored=false
        target.AssemblyLinearVelocity=v(0,0,30)
        h:MoveTo(target.Position,target)
        workspace:StepPhysics(.5)
        local pos,vel,dir=root.Position,root.AssemblyLinearVelocity,h.MoveDirection
        assert(pos.Z>2 and dir.Z>.5,tostring(pos).." "..tostring(dir))
        root.CFrame=CFrame.new(0,3,0)
        root.AssemblyLinearVelocity=v(0,0,0)
        target.CFrame=CFrame.new(18,3,0)
        target.AssemblyLinearVelocity=v(0,0,30)
        h:MoveTo(target.Position,target)
        steps(30)
        assert((pos-root.Position).Magnitude<.01,tostring(root.Position))
        assert((vel-root.AssemblyLinearVelocity).Magnitude<.01,tostring(root.AssemblyLinearVelocity))
        assert((dir-h.MoveDirection).Magnitude<.01,tostring(h.MoveDirection))
    "#);
}

#[test]
fn moving_goal_crosses_walker_and_finishes_once_inside_a_long_step() {
    let (lua, ctx, sched) = tests::hero_world();
    lua.load(r#"
        workspace.Gravity=0
        local h=workspace.Hero.Humanoid
        local root=workspace.Hero.HumanoidRootPart
        local target=Instance.new("Part",workspace)
        target.CanCollide=false
        target.Position=Vector3.new(12,3,0)
        target.AssemblyLinearVelocity=Vector3.new(-40,0,0)
        results={}
        h.MoveToFinished:Connect(function(ok) table.insert(results,tostring(ok)) end)
        h:MoveTo(target.Position,target)
        workspace:StepPhysics(.5)
        assert(math.abs(target.Position.X+8)<.01,tostring(target.Position))
        assert(math.abs(root.Position.X-4)<.35,tostring(root.Position))
        assert(h.MoveDirection==Vector3.zero)
        assert(root.AssemblyLinearVelocity.Magnitude<.01)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
    lua.load("assert(table.concat(results,',')=='true',table.concat(results,','))").exec().unwrap();
}

#[test]
fn moving_goal_uses_rotated_weld_member_and_local_offset() {
    run(r#"
        workspace.Gravity=0
        local carrier=block(12,3,10,2,2,2)
        local marker=block(12,3,2,1,1,1)
        marker.CFrame=marker.CFrame*CFrame.Angles(0,math.pi/2,0)
        carrier.RootPriority=100
        carrier.CanCollide=false
        marker.CanCollide=false
        local weld=Instance.new("WeldConstraint",carrier)
        weld.Part0=carrier
        weld.Part1=marker
        carrier.Anchored=false
        marker.Anchored=false
        carrier.AssemblyLinearVelocity=v(-44,0,0)
        h:MoveTo(v(12,3,0),marker)
        workspace:StepPhysics(.5)
        assert(math.abs(marker.Position.X+10)<.02,tostring(marker.Position))
        assert(math.abs(root.Position.X-3.2)<.3,tostring(root.Position))
        assert(h.MoveDirection==Vector3.zero)
    "#);
}

#[test]
fn moving_goal_escaping_the_original_destination_does_not_finish() {
    run(r#"
        workspace.Gravity=0
        local target=block(8,3,0,1,1,1)
        target.CanCollide=false
        target.Anchored=false
        target.AssemblyLinearVelocity=v(24,0,0)
        h:MoveTo(target.Position,target)
        workspace:StepPhysics(.5)
        assert(target.Position.X>19,tostring(target.Position))
        assert(h.MoveDirection.X>.9,tostring(h.MoveDirection))
        assert(root.AssemblyLinearVelocity.X>15,tostring(root.AssemblyLinearVelocity))
    "#);
}

#[test]
fn conveyor_carries_character_past_a_move_goal_without_losing_arrival() {
    let (lua, ctx, sched) = tests::hero_world();
    lua.load(r#"
        local h=workspace.Hero.Humanoid
        local root=workspace.Hero.HumanoidRootPart
        workspace.Baseplate.AssemblyLinearVelocity=Vector3.new(36,0,0)
        results={}
        h.MoveToFinished:Connect(function(ok) table.insert(results,tostring(ok)) end)
        h:MoveTo(Vector3.new(7,3,0))
        workspace:StepPhysics(.5)
        assert(root.Position.X>18 and root.Position.X<21,tostring(root.Position))
        assert(h.MoveDirection==Vector3.zero,tostring(h.MoveDirection))
        assert(math.abs(root.AssemblyLinearVelocity.X-36)<.01,tostring(root.AssemblyLinearVelocity))
        assert(h:GetRelativeVelocityAtFloor().Magnitude<.01)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
    lua.load("assert(table.concat(results,',')=='true',table.concat(results,','))").exec().unwrap();
}

#[test]
fn arrival_on_a_belt_does_not_restore_speed_blocked_by_a_wall() {
    run(r#"
        workspace.Baseplate.AssemblyLinearVelocity=v(36,0,0)
        block(12,6,0,.5,12,12)
        h:MoveTo(v(7,3,0), workspace.Baseplate)
        workspace:StepPhysics(.5)
        assert(h.MoveDirection==Vector3.zero,tostring(h.MoveDirection))
        assert(math.abs(root.Position.X-11)<.02,tostring(root.Position))
        assert(math.abs(root.AssemblyLinearVelocity.X)<.01,tostring(root.AssemblyLinearVelocity))
        assert(math.abs(h:GetRelativeVelocityAtFloor().X+36)<.01)
    "#);
}

#[test]
fn conveyor_passing_beside_a_goal_does_not_finish_the_walk() {
    run(r#"
        workspace.Baseplate.AssemblyLinearVelocity=v(0,0,36)
        h:MoveTo(v(7,3,0))
        workspace:StepPhysics(.5)
        assert(h.MoveDirection.Magnitude>.9,tostring(h.MoveDirection))
    "#);
}

#[test]
fn explicit_step_respects_disabled_jump_and_landing_states() {
    let (lua, ctx, sched) = tests::hero_world();
    lua.load(r#"
        local h, root = workspace.Hero.Humanoid, workspace.Hero.HumanoidRootPart
        local states = Enum.HumanoidStateType
        changes = {}
        h.StateChanged:Connect(function(_,new) table.insert(changes,new.Name) end)
        h:SetStateEnabled(states.Jumping,false)
        h.Jump = true
        workspace:StepPhysics(.05)
        assert(math.abs(root.Position.Y - 3) < .001, root.Position.Y)
        assert(h:GetState() == states.Running)
        h:SetStateEnabled(states.Jumping,true)
        h:SetStateEnabled(states.Landed,false)
        h.JumpPower = 30
        h.Jump = true
        workspace:StepPhysics(.45)
        assert(h:GetState() == states.Running, h:GetState().Name)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load(r#"
        local log = table.concat(changes,",")
        assert(log=="Jumping,Freefall,Running",log)
    "#).exec().unwrap();
}

#[test]
fn complete_jump_in_one_step_preserves_landing_events() {
    let (lua, ctx, sched) = tests::hero_world();
    lua.load(r#"
        local h = workspace.Hero.Humanoid
        states, airborne = {}, {}
        h.StateChanged:Connect(function(_,new) table.insert(states,new.Name) end)
        h.FreeFalling:Connect(function(on) table.insert(airborne,tostring(on)) end)
        h.JumpPower = 30
        h.Jump = true
        workspace:StepPhysics(.45)
        assert(h:GetState().Name=="Running", h:GetState().Name)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load(r#"
        local log = table.concat(states,",")
        assert(log=="Jumping,Freefall,Landed,Running",log)
        assert(table.concat(airborne,",")=="true,false",table.concat(airborne,","))
    "#).exec().unwrap();
}

#[test]
fn steps_onto_ledge_lower_than_the_hips() {
    run(r#"
        block(12,0.75,0,16,1.5,10)
        walk()
        steps(45)
        assert(root.Position.X > 10 and math.abs(root.Position.Y-4.5)<0.05, tostring(root.Position))
    "#);
}

#[test]
fn tall_wall_blocks_a_walking_character() {
    run(r#"
        block(12,1.5,0,16,3,10)
        walk()
        steps(45)
        assert(root.Position.X > 2 and root.Position.X < 4 and math.abs(root.Position.Y-3)<0.05, tostring(root.Position))
    "#);
}

#[test]
fn short_rig_cannot_step_through_a_wall_above_its_hips() {
    run(r#"
        h.HipHeight = 0.5
        root.CFrame = CFrame.new(0,1.5,0)
        block(12,0.55,0,16,1.1,10)
        walk()
        steps(45)
        assert(root.Position.X < 4 and math.abs(root.Position.Y-1.5)<0.05, tostring(root.Position))
    "#);
}

#[test]
fn short_steps_down_keep_running() {
    run(r#"
        for i=0,4 do block(3*i, (5-i)/2, 0, 3,5-i,10) end
        root.CFrame = CFrame.new(0,8,0)
        walk()
        for i=1,64 do
            steps(1)
            assert(h:GetState() == Enum.HumanoidStateType.Running, i..": "..tostring(root.Position).." "..h:GetState().Name)
        end
        assert(root.Position.X > 15 and math.abs(root.Position.Y-3)<0.05, tostring(root.Position))
    "#);
}

#[test]
fn ascends_oriented_wedge_instead_of_its_bounding_box() {
    run(r#"
        ramp()
        h.MaxSlopeAngle = 50
        walk()
        steps(45)
        local p = root.Position
        assert(p.X>10 and math.abs(p.Y-(3+0.5*(p.X-2)))<0.6, tostring(p))
        assert(h:GetState()==Enum.HumanoidStateType.Running)
    "#);
}

#[test]
fn steep_wedge_sheds_a_character_below_its_slope_limit() {
    run(r#"
        ramp()
        h.MaxSlopeAngle = 20
        root.CFrame = CFrame.new(12,8.5,0)
        h:Move(v(0,0,0), false)
        steps(120)
        assert(root.Position.X < 11, tostring(root.Position))
    "#);
}

#[test]
fn rotated_box_does_not_fill_its_bounding_box() {
    run(r#"
        local p=block(6,2.5,6,8,5,8)
        p.CFrame = p.CFrame*CFrame.Angles(0,math.pi/4,0)
        root.CFrame=CFrame.new(1,10,1)
        steps(60)
        assert(math.abs(root.Position.Y-3)<0.05, tostring(root.Position))
    "#);
}

#[test]
fn curved_shapes_use_their_real_tops() {
    run(r#"
        local p=block(0,5,0,10,10,10)
        p.Shape = Enum.PartType.Ball
        root.CFrame=CFrame.new(0,15,0)
        steps(50)
        assert(math.abs(root.Position.Y-13)<0.05,tostring(root.Position))
        root.CFrame=CFrame.new(4.9,15,4.9)
        steps(55)
        assert(math.abs(root.Position.Y-3)<0.05,tostring(root.Position))
        p.Shape=Enum.PartType.Cylinder
        root.CFrame=CFrame.new(0,15,3)
        steps(55)
        assert(math.abs(root.Position.Y-12)<0.06,tostring(root.Position))
    "#);
}

#[test]
fn jump_can_leave_the_floor_but_not_from_a_stale_ground_flag() {
    run(r#"
        walk()
        steps(3)
        root.CFrame = CFrame.new(0,30,0)
        h.Jump = true
        steps(2)
        assert(root.AssemblyLinearVelocity.Y<0,tostring(root.AssemblyLinearVelocity))
        steps(50)
        h.Jump = true
        steps(1)
        assert(h:GetState()==Enum.HumanoidStateType.Jumping)
        steps(6)
        assert(root.AssemblyLinearVelocity.Y>0)
        assert(h:GetState()==Enum.HumanoidStateType.Freefall,h:GetState().Name)
    "#);
}

#[test]
fn collision_filters_still_exclude_solids_and_sensors() {
    run(r#"
        local wall=block(4,6,0,1,12,10)
        local filter=Instance.new("NoCollisionConstraint",root)
        filter.Part0,filter.Part1=root,wall
        block(7,6,0,1,12,10).CanCollide = false
        block(11,6,0,1,12,10)
        walk()
        steps(54)
        assert(math.abs(root.Position.X-9.75)<0.01,tostring(root.Position))
    "#);
}

#[test]
fn moving_goal_waits_for_vertical_overlap_even_with_a_simulated_marker() {
    for x in [1, 4] {
        let (lua, ctx, sched) = tests::hero_world();
        lua.globals().set("x", x).unwrap();
        lua.load(r#"
            workspace.Gravity=0
            root=workspace.Hero.HumanoidRootPart
            h=workspace.Hero.Humanoid
            target=Instance.new("Part",workspace)
            target.CanCollide=false
            target.Position=Vector3.new(x,20,0)
            results={}
            h.MoveToFinished:Connect(function(ok) table.insert(results,ok) end)
            h:MoveTo(target.Position,target)
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 24, 1./60.);
        lua.load(r#"
            assert(#results==0,"arrived below stationary marker")
            assert(math.abs(root.Position.X-x)<.1,tostring(root.Position))
            target.AssemblyLinearVelocity=Vector3.new(0,-30,0)
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 20, 1./60.);
        lua.load(r#"
            assert(target.Position.Y>9 and target.Position.Y<11,tostring(target.Position))
            assert(#results==0,"arrived before descent reached walker")
            target.AssemblyLinearVelocity=Vector3.new(0,-1200,0)
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 3, 1./60.);
        lua.load(r#"
            assert(target.Position.Y<0,tostring(target.Position))
            assert(#results==1 and results[1]==true,"missed vertical crossing")
        "#).exec().unwrap();
    }
}

#[test]
fn filtered_move_to_does_not_count_a_frozen_marker_as_a_flyby() {
    for collide in [false,true] {
        let (lua,ctx,sched) = tests::hero_world();
        lua.globals().set("collide",collide).unwrap();
        lua.load(r#"
            workspace.Gravity=0
            root=workspace.Hero.HumanoidRootPart
            h=workspace.Hero.Humanoid
            target=Instance.new("Part",workspace)
            target.CanCollide=collide
            target.Position=Vector3.new(1,20,0)
            target.AssemblyLinearVelocity=Vector3.new(300,0,0)
            results={}
            h.MoveToFinished:Connect(function(ok) table.insert(results,ok) end)
            h:MoveTo(target.Position,target)
            workspace:StepPhysics(.1,{root})
            assert(target.Position.X==1)
            assert(root.Position.X>.8,"finished below excluded marker: "..tostring(root.Position))
            target.Anchored=true
            target.CanCollide=false
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
        lua.load(r#"
            assert(#results==0,"premature arrival")
            target.Position=Vector3.new(1,3,0)
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,2,1./60.);
        lua.load("assert(#results==1 and results[1]==true)").exec().unwrap();
    }
}

#[test]
fn move_to_welded_marker_on_an_anchored_deck_is_not_a_flyby() {
    let (lua, ctx, sched) = tests::hero_world();
    lua.load(r#"
        local v = Vector3.new
        local deck=Instance.new("Part",workspace)
        deck.Anchored=true
        deck.Position=v(0,19,0)
        local marker=Instance.new("Part",workspace)
        marker.CanCollide=false
        marker.Position=v(0,20,0)
        local weld=Instance.new("WeldConstraint",deck)
        weld.Part0,weld.Part1=deck,marker
        local h=workspace.Hero.Humanoid
        results={}
        h.MoveToFinished:Connect(function(ok) table.insert(results,ok) end)
        h:MoveTo(marker.Position,marker)
    "#).exec().unwrap();
    tests::pump_frames(&lua,&ctx,&sched,4,1./60.);
    lua.load("assert(#results==0,'arrived underneath welded marker')").exec().unwrap();
}

#[test]
fn anchored_move_to_tracks_the_floor_after_platform_relocation() {
    for duration in [1./60., 0.5] {
        let (lua, ctx, sched) = tests::hero_world();
        lua.globals().set("duration", duration).unwrap();
        lua.load(r#"
            local v = Vector3.new
            deck = Instance.new("Part",workspace)
            deck.Anchored = true
            deck.Size = v(16,2,16)
            deck.CFrame = CFrame.new(6,19,0)
            h = workspace.Hero.Humanoid
            root = workspace.Hero.HumanoidRootPart
            results = {}
            h.MoveToFinished:Connect(function(ok) table.insert(results,ok) end)
            h:MoveTo(v(4,20,0),deck)
            workspace:StepPhysics(duration)
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,24,1./60.);
        lua.load(r#"
            assert(#results==0,"arrived underneath deck at "..tostring(root.Position))
            deck.CFrame = CFrame.new(12,-1,0)*CFrame.Angles(0,math.pi/2,0)
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,45,1./60.);
        lua.load(r#"
            assert(#results==1 and results[1]==true,tostring(results[1]))
            assert((root.Position-Vector3.new(12,3,2)).Magnitude<=1.51,tostring(root.Position))
        "#).exec().unwrap();
    }
}

#[test]
fn coarse_move_to_finishes_on_landing_before_belt_carries_rider_away() {
    run_after(r#"
        workspace.Gravity=120
        workspace.Baseplate.AssemblyLinearVelocity=v(24,0,0)
        block(-8,19,0,16,2,12)
        root.CFrame=CFrame.new(-2,23,0)
        results={}
        h.MoveToFinished:Connect(function(ok) table.insert(results,ok) end)
        h:MoveTo(v(4,0,0))
        workspace:StepPhysics(1)
        assert(root.Position.X>7,tostring(root.Position))
        assert(h.MoveDirection==Vector3.zero,tostring(h.MoveDirection))
    "#, "assert(#results==1 and results[1]==true,tostring(results[1]))");
}

#[test]
fn coarse_move_to_keeps_full_speed_during_drops_and_climbs() {
    for coarse in [true,false] {
        let step = if coarse { "workspace:StepPhysics(1)" } else { "steps(60)" };
        run_after(&format!(r#"
            workspace.Gravity=80
            block(-8,19,0,16,2,12)
            root.CFrame=CFrame.new(-2,23,0)
            results={{}}
            h.MoveToFinished:Connect(function(ok) table.insert(results,ok) end)
            h:MoveTo(v(4,0,0))
            {step}
            assert(math.abs(root.Position.Y-3)<.02,tostring(root.Position))
            assert(math.abs(root.Position.X-4)<1.5,tostring(root.Position))
        "#), "assert(#results==1 and results[1]==true,tostring(results[1]))");
        run_after(&format!(r#"
            block(3,4,0,2,8,2,"TrussPart")
            block(3,12,0,2,8,2,"TrussPart")
            block(12,8,0,16,16,16)
            results={{}}
            h.MoveToFinished:Connect(function(ok) table.insert(results,ok) end)
            h:MoveTo(v(2,16,0))
            {step}
            assert(root.Position.Y>12,tostring(root.Position))
            {step}
            assert(math.abs(root.Position.Y-19)<.02,tostring(root.Position))
            assert(math.abs(root.Position.X-2)<1.5,tostring(root.Position))
        "#), "assert(#results==1 and results[1]==true,tostring(results[1]))");
    }
}

#[test]
fn move_to_drop_waits_for_lower_floor_and_times_out_over_a_void() {
    for (gravity, reached) in [(50, true), (0, false)] {
        let (lua, ctx, sched) = tests::hero_world();
        lua.globals().set("gravity", gravity).unwrap();
        lua.load(r#"
            workspace.Gravity=gravity
            local deck=Instance.new("Part",workspace)
            deck.Anchored=true
            deck.Size=Vector3.new(16,2,12)
            deck.Position=Vector3.new(-8,19,0)
            root=workspace.Hero.HumanoidRootPart
            root.CFrame=CFrame.new(-2,23,0)
            h=workspace.Hero.Humanoid
            results={}
            h.MoveToFinished:Connect(function(ok) table.insert(results,ok) end)
            h:MoveTo(Vector3.new(4,0,0))
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,26,1./60.);
        lua.load(r#"
            assert(root.Position.Y>12,tostring(root.Position))
            assert(#results==0,"finished in midair at "..tostring(root.Position))
        "#).exec().unwrap();
        if !reached {
            lua.load("for i=1,8 do workspace:StepPhysics(1) end").exec().unwrap();
        }
        tests::pump_frames(&lua,&ctx,&sched,65,1./60.);
        lua.globals().set("reached",reached).unwrap();
        lua.load(r#"
            assert(#results==1 and results[1]==reached,tostring(results[1]).." "..tostring(root.Position))
            if reached then
                assert(math.abs(root.Position.Y-3)<.02 and math.abs(root.Position.X-4)<1.5,tostring(root.Position))
            end
        "#).exec().unwrap();
    }
}

#[test]
fn move_to_climb_waypoint_stays_active_until_the_upper_landing() {
    run_after(r#"
        block(3,4,0,2,8,2,"TrussPart")
        block(3,12,0,2,8,2,"TrussPart")
        block(12,8,0,16,16,16)
        local path=game:GetService("PathfindingService"):CreatePath({
            AgentCanClimb=true,AgentCanJump=false
        })
        path:ComputeAsync(root.Position,v(12,18,0))
        assert(path.Status==Enum.PathStatus.Success,tostring(path.Status))
        local points=path:GetWaypoints()
        local landing
        for i,wp in points do
            if wp.Label=="Climb" then landing=points[i+1].Position end
        end
        assert(landing and landing.Y==16,tostring(landing))
        results={}
        h.MoveToFinished:Connect(function(ok) table.insert(results,ok) end)
        h:MoveTo(landing)
        steps(35)
        assert(h:GetState()==Enum.HumanoidStateType.Climbing,
            tostring(root.Position).." toward "..tostring(landing))
        steps(80)
        assert(root.Position.Y>18.9,tostring(root.Position))
        assert(h.MoveDirection==Vector3.zero,tostring(h.MoveDirection))
    "#, "assert(#results==1 and results[1]==true,tostring(results[1]))");
}

#[test]
fn character_climbs_stacked_trusses_and_regular_rungs_to_the_deck() {
    for ladder in [
        r#"block(3,4,0,2,8,2,"TrussPart")
           block(3,12,0,2,8,2,"TrussPart")"#,
        r#"for y=1,15,2 do block(2.5,y+.5,0,1,1,4) end"#,
    ] {
        run(&format!(r#"
            block(12,8,0,16,16,16)
            {ladder}
            walk()
            steps(55)
            assert(h:GetState()==Enum.HumanoidStateType.Climbing,tostring(root.Position))
            steps(60)
            assert(root.Position.Y>18.9 and root.Position.X>4,tostring(root.Position))
        "#));
    }
}

#[test]
fn climbing_trusses_respects_state_enablement() {
    run(r#"
        block(4,12,0,2,24,2,"TrussPart")
        h:SetStateEnabled(Enum.HumanoidStateType.Climbing,false)
        walk()
        steps(25)
        assert(math.abs(root.Position.Y-3)<0.01,tostring(root.Position))
        h:SetStateEnabled(Enum.HumanoidStateType.Climbing,true)
        steps(30)
        assert(h:GetState()==Enum.HumanoidStateType.Climbing, h:GetState().Name)
        assert(root.Position.Y>7,tostring(root.Position))
        assert(math.abs(root.AssemblyLinearVelocity.Y-11.2)<0.01)
        local y = root.Position.Y
        h:Move(v(0,0,0),false)
        steps(18)
        assert(h:GetState()==Enum.HumanoidStateType.Climbing)
        assert(math.abs(root.Position.Y-y)<0.05,tostring(root.Position))
        h:Move(v(-1,0,0),false)
        steps(8)
        assert(root.Position.Y<y-1 and h:GetState()==Enum.HumanoidStateType.Climbing,tostring(root.Position))
    "#);
}

#[test]
fn walks_turn_gradually_unless_auto_rotate_is_off() {
    run(r#"
        h.AutoRotate=false
        walk()
        steps(15)
        assert(root.CFrame.LookVector.Z < -0.99)
        h.AutoRotate=true
        steps(1)
        assert(root.CFrame.LookVector.X>0 and root.CFrame.LookVector.X<0.5)
        steps(45)
        assert(root.CFrame.LookVector.X>0.99,tostring(root.CFrame.LookVector))
    "#);
}

#[test]
fn stair_clearance_includes_the_sides_of_the_head() {
    run(r#"
        block(12,.75,0,16,1.5,10)
        local roof=block(9,5.5,.7,22,.2,.8)
        walk()
        steps(45)
        assert(root.Position.X<=4.01 and math.abs(root.Position.Y-3)<.05,tostring(root.Position))
        roof.Position=v(9,5.5,1.3)
        steps(35)
        assert(root.Position.X>9 and math.abs(root.Position.Y-4.5)<.05,tostring(root.Position))
    "#);
}

#[test]
fn low_ceiling_stops_steps_without_trapping_a_character() {
    run(r#"
        block(12,0.75,0,16,1.5,10)
        local roof=block(9,5.5,0,22,0.2,10)
        walk()
        steps(45)
        assert(root.Position.X <= 4.01 and math.abs(root.Position.Y-3)<0.05,tostring(root.Position))
        h:Move(v(-1,0,0),false)
        steps(18)
        assert(root.Position.X<0,tostring(root.Position))
        roof:Destroy()
        walk()
        steps(45)
        assert(root.Position.X>9 and math.abs(root.Position.Y-4.5)<0.05,tostring(root.Position))
    "#);
}

#[test]
fn fast_walking_does_not_skip_thin_walls() {
    run(r#"
        block(5,5,0,0.1,10,10)
        h.WalkSpeed=200
        walk()
        steps(4)
        assert(math.abs(root.Position.X-4.20)<0.02,tostring(root.Position))
    "#);
}

#[test]
fn passive_rig_releases_floor_material_and_conveyor_velocity() {
    run(r#"
        local belt=block(0,1,0,60,2,12)
        belt.Material=Enum.Material.Slate
        belt.AssemblyLinearVelocity=v(9,0,0)
        root.CFrame=CFrame.new(0,5,0)
        h:Move(v(0,0,0),false)
        steps(2)
        assert(h.FloorMaterial==Enum.Material.Slate)
        assert(h:GetRelativeVelocityAtFloor().Magnitude<.01)
        h.EvaluateStateMachine=false
        root.CanCollide=false
        root.AssemblyLinearVelocity=v(13,0,0)
        assert(h:GetRelativeVelocityAtFloor()==root.AssemblyLinearVelocity)
        steps(1)
        local relative=h:GetRelativeVelocityAtFloor()
        assert((relative-root.AssemblyLinearVelocity).Magnitude<.01,tostring(relative))
        belt:Destroy()
        steps(15)
        assert(h.FloorMaterial==Enum.Material.Air,tostring(h.FloorMaterial))
        local replacement=block(0,1,0,60,2,12)
        replacement.Material=Enum.Material.Brick
        h.EvaluateStateMachine=true
        root.CFrame=CFrame.new(0,5,0)
        root.AssemblyLinearVelocity=v(0,0,0)
        steps(2)
        assert(h.FloorMaterial==Enum.Material.Brick,tostring(h.FloorMaterial))
    "#);
}

#[test]
fn floor_material_tracks_support_and_takeoff() {
    run(r#"
        local wedge=ramp()
        wedge.Material=Enum.Material.Slate
        walk()
        steps(36)
        assert(h.FloorMaterial==Enum.Material.Slate, tostring(h.FloorMaterial))
        wedge.Material=Enum.Material.Brick
        steps(1)
        assert(h.FloorMaterial==Enum.Material.Brick,tostring(h.FloorMaterial))
        h.Jump=true
        steps(1)
        assert(h.FloorMaterial==Enum.Material.Air,tostring(h.FloorMaterial))
    "#);
}

#[test]
fn jump_rechecks_climbing_contact_before_takeoff() {
    for change in ["ladder:Destroy()", "ladder.CanCollide=false", "ladder.Position=v(40,15,0)"] {
        run(&format!(r#"
            local ladder=block(4,15,0,2,30,2,"TrussPart")
            walk()
            steps(30)
            assert(h:GetState()==Enum.HumanoidStateType.Climbing)
            {change}
            h.Jump=true
            steps(3)
            assert(h:GetState()==Enum.HumanoidStateType.Freefall,h:GetState().Name)
            assert(root.AssemblyLinearVelocity.Y<12,tostring(root.AssemblyLinearVelocity))
        "#));
    }
}

#[test]
fn jumping_from_trusses_separates_before_regripping() {
    run(r#"
        block(4,15,0,2,30,2,"TrussPart")
        walk()
        steps(30)
        assert(h:GetState()==Enum.HumanoidStateType.Climbing)
        h.Jump=true
        steps(3)
        assert(h:GetState()~=Enum.HumanoidStateType.Climbing,h:GetState().Name)
        assert(root.AssemblyLinearVelocity.Y>20,tostring(root.AssemblyLinearVelocity))
    "#);
}

#[test]
fn floor_material_follows_the_actual_terrain_cell() {
    run(r#"
        local t=workspace.Terrain
        t:FillBlock(CFrame.new(-2,2,-2),v(4,4,4),Enum.Material.Grass)
        t:FillBlock(CFrame.new(2,2,-2),v(4,4,4),Enum.Material.Rock)
        root.CFrame=CFrame.new(-2,7,-2)
        walk()
        steps(5)
        assert(h.FloorMaterial==Enum.Material.Grass,tostring(h.FloorMaterial))
        steps(10)
        assert(h.FloorMaterial==Enum.Material.Rock,tostring(h.FloorMaterial))
    "#);
}

#[test]
fn climbing_speed_survives_passing_the_top_in_one_step() {
    let (lua, ctx, sched) = tests::hero_world();
    lua.load(r#"
        local h=workspace.Hero.Humanoid
        speeds={}
        h.Climbing:Connect(function(s) table.insert(speeds,s) end)
        local p=Instance.new("TrussPart", workspace)
        p.Size=Vector3.new(2,8,2)
        p.CFrame=CFrame.new(4,4,0)
        p.Anchored=true
        h:Move(Vector3.xAxis,false)
        workspace:StepPhysics(1)
        assert(h:GetState().Name~="Climbing")
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load(r#"
        assert(#speeds==1 and math.abs(speeds[1]-14)<.01,"climb speeds: "..table.concat(speeds,","))
    "#).exec().unwrap();
}

#[test]
fn climbing_signal_tracks_hanging_and_reversing() {
    let (lua, ctx, sched) = tests::hero_world();
    let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1. / 60.);
    lua.load(
        r#"
        h=workspace.Hero.Humanoid
        speeds={}
        h.Climbing:Connect(function(s) table.insert(speeds,s) end)
        local p=Instance.new("TrussPart", workspace)
        p.Size=Vector3.new(2,32,2)
        p.CFrame=CFrame.new(4,16,0)
        p.Anchored=true
        h:Move(Vector3.xAxis,false)
    "#,
    )
    .exec()
    .unwrap();
    step(35);
    lua.load(
        r#"
        assert(#speeds==1 and math.abs(speeds[1]-14)<0.01,table.concat(speeds,","))
        h:Move(Vector3.zero,false)
    "#,
    )
    .exec()
    .unwrap();
    step(10);
    lua.load(
        r#"
        assert(#speeds==2 and speeds[2]==0,table.concat(speeds,","))
        h:Move(-Vector3.xAxis,false)
    "#,
    )
    .exec()
    .unwrap();
    step(8);
    lua.load(
        r#"
        assert(#speeds==3 and math.abs(speeds[3]+14)<0.01,table.concat(speeds,","))
    "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn sleeping_welded_rider_tracks_deck_edits_and_chassis_motion() {
    let (lua, ctx, sched) = tests::hero_world();
    let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1. / 60.);
    lua.load(r#"
        h = workspace.Hero.Humanoid
        root = workspace.Hero.HumanoidRootPart
        root.CFrame = CFrame.new(0,5,0)
        chassis = Instance.new("Part",workspace)
        deck = Instance.new("Part",workspace)
        for _,part in {chassis,deck} do
            part.Size = Vector3.new(18,1,14)
            part.CustomPhysicalProperties = PhysicalProperties.new(5,0,0)
        end
        chassis.RootPriority = 100
        chassis.CFrame = CFrame.new(0,.5,0)
        root.CanTouch, chassis.CanTouch, deck.CanTouch = false, false, false
        local a,b = Instance.new("Part",workspace), Instance.new("Part",workspace)
        a.Anchored,b.Anchored = true,true
        a.CFrame,b.CFrame = CFrame.new(50,1,0),CFrame.new(52,1,0)
        unrelated = Instance.new("WeldConstraint",a)
        unrelated.Part0,unrelated.Part1 = a,b
        deck.CFrame = CFrame.new(0,1.5,0)
        deck.Material = Enum.Material.Slate
        local weld = Instance.new("WeldConstraint",chassis)
        weld.Part0,weld.Part1 = chassis,deck
        chassis.AssemblyLinearVelocity = Vector3.new(0,-1,0)
        h:Move(Vector3.xAxis,false)
    "#).exec().unwrap();
    step(3);
    lua.load("h:Move(Vector3.zero,false)").exec().unwrap();
    step(16);
    let state = ensure_state(&lua);
    let before = state.borrow().runs;
    step(10);
    assert_eq!(before, state.borrow().runs, "resting rider never slept");
    lua.load("unrelated.Enabled=false").exec().unwrap();
    step(3);
    assert_eq!(before, state.borrow().runs, "unrelated weld woke the platform");
    lua.load(r#"
        assert(h.FloorMaterial==Enum.Material.Slate,tostring(h.FloorMaterial))
        changes = {}
        h:GetPropertyChangedSignal("FloorMaterial"):Connect(function()
            table.insert(changes,h.FloorMaterial.Name)
        end)
        deck.Material = Enum.Material.Brick
    "#).exec().unwrap();
    step(8);
    lua.load(r#"
        assert(table.concat(changes,",")=="Brick",table.concat(changes,","))
        offset = root.Position.X - deck.Position.X
        chassis.AssemblyLinearVelocity = Vector3.new(4,0,0)
    "#).exec().unwrap();
    step(30);
    lua.load(r#"
        assert(deck.Position.X>1.9,tostring(deck.Position))
        assert(math.abs(root.Position.X-deck.Position.X-offset)<.15,tostring(root.Position))
        assert(table.concat(changes,",")=="Brick",table.concat(changes,","))
        chassis.AssemblyLinearVelocity = Vector3.zero
    "#).exec().unwrap();
    step(16);
    let stopped = state.borrow().runs;
    step(10);
    assert_eq!(stopped, state.borrow().runs, "rider stayed active after stopping");
    lua.load("chassis.WeldConstraint.Enabled=false").exec().unwrap();
    step(12);
    lua.load(r#"
        assert(deck.AssemblyRootPart==deck)
        assert(math.abs(root.Position.Y-5)<.05,tostring(root.Position))
        assert(table.concat(changes,",")=="Brick",table.concat(changes,","))
        chassis:Destroy()
    "#).exec().unwrap();
    step(30);
    lua.load(r#"
        assert(math.abs(deck.Position.Y-.5)<.05,tostring(deck.Position))
        assert(math.abs(root.Position.Y-4)<.05,tostring(root.Position))
        assert(h.FloorMaterial==Enum.Material.Brick,tostring(h.FloorMaterial))
    "#).exec().unwrap();
}

#[test]
fn sleeping_loose_support_wakes_for_a_jump_and_catches_the_same_rider() {
    let (lua, ctx, sched) = tests::hero_world();
    let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1. / 60.);
    lua.load(
        r#"
        h=workspace.Hero.Humanoid
        root=workspace.Hero.HumanoidRootPart
        root.CFrame=CFrame.new(0,5,0)
        platform=Instance.new("Part",workspace)
        platform.Size=Vector3.new(18,2,14)
        platform.CFrame=CFrame.new(0,1,0)
        platform.Material=Enum.Material.Slate
        platform.AssemblyLinearVelocity=Vector3.new(0,-1,0)
        h:Move(Vector3.xAxis,false)
    "#,
    )
    .exec()
    .unwrap();
    step(3);
    lua.load("h:Move(Vector3.zero,false)").exec().unwrap();
    step(16);
    lua.load(
        r#"
        assert(math.abs(root.Position.Y-5)<0.05,tostring(root.Position))
        assert(h.FloorMaterial==Enum.Material.Slate,tostring(h.FloorMaterial))
    "#,
    )
    .exec()
    .unwrap();
    let state = ensure_state(&lua);
    let before = state.borrow().runs;
    step(10);
    assert_eq!(before, state.borrow().runs, "resting rider never slept");
    lua.load("h.Jump=true").exec().unwrap();
    step(7);
    lua.load("assert(root.Position.Y>7,tostring(root.Position))")
        .exec()
        .unwrap();
    step(60);
    lua.load(
        r#"
        assert(math.abs(root.Position.Y-5)<0.05,tostring(root.Position))
        assert(h.FloorMaterial==Enum.Material.Slate,tostring(h.FloorMaterial))
        platform:Destroy()
    "#,
    )
    .exec()
    .unwrap();
    step(30);
    lua.load("assert(math.abs(root.Position.Y-3)<0.05,tostring(root.Position))")
        .exec()
        .unwrap();
}

#[test]
fn fast_landing_stops_at_first_deck_without_loading_the_lower_one() {
    for reverse in [false,true] {
        run_after(&format!(r#"
            local function lift(y,material)
                local p=block(0,y,0,20,.2,10)
                p.Anchored=false
                p.Material=material
                p.CustomPhysicalProperties=PhysicalProperties.new(50,0,0)
                local drive=Instance.new("BodyVelocity",p)
                drive.MaxForce=v(1e9,1e9,1e9)
                drive.P=1e9
                drive.Velocity=v(3,0,0)
                p.AssemblyLinearVelocity=drive.Velocity
                return p
            end
            local top,bottom
            if {reverse} then
                top=lift(22,Enum.Material.Slate)
                bottom=lift(19,Enum.Material.Brick)
            else
                bottom=lift(19,Enum.Material.Brick)
                top=lift(22,Enum.Material.Slate)
            end
            touchedLower=false
            root.Touched:Connect(function(p) if p==bottom then touchedLower=true end end)
            root.CFrame=CFrame.new(0,27,0)
            root.AssemblyLinearVelocity=v(0,-600,0)
            h:Move(Vector3.zero,false)
            steps(1)
            assert(math.abs(bottom.AssemblyLinearVelocity.Y)<.001,tostring(bottom.AssemblyLinearVelocity))
            assert(math.abs(root.Position.Y-top.Position.Y-3.1)<.01,tostring(root.Position))
            assert(h.FloorMaterial==Enum.Material.Slate,tostring(h.FloorMaterial))
            assert(table.find(root:GetTouchingParts(),top))
        "#),r#"assert(not touchedLower,"touched lower deck")"#);
    }
}

#[test]
fn fast_landings_catch_thin_moving_decks_and_welded_panels() {
    for welded in [false,true] {
        run(&format!(r#"
            local deck=block(0,20,0,30,.1,12)
            deck.Material=Enum.Material.Slate
            deck.Anchored=false
            deck.CustomPhysicalProperties=PhysicalProperties.new(50,0,0)
            local base=deck
            if {welded} then
                base=block(12,18,0,2,2,2)
                base.Anchored=false
                base.RootPriority=100
                local weld=Instance.new("WeldConstraint",base)
                weld.Part0,weld.Part1=base,deck
            end
            local drive=Instance.new("BodyVelocity",base)
            drive.MaxForce=v(1e9,1e9,1e9)
            drive.P=1e9
            drive.Velocity=v(4,2,0)
            base.AssemblyLinearVelocity=drive.Velocity
            root.CFrame=CFrame.new(0,25,0)
            root.AssemblyLinearVelocity=v(0,-420,0)
            h:Move(Vector3.zero,false)
            for i=1,6 do
                steps(1)
                assert(math.abs(root.Position.Y-deck.Position.Y-3.05)<.02,tostring(root.Position))
                assert(h.FloorMaterial==Enum.Material.Slate,tostring(h.FloorMaterial))
                assert(table.find(root:GetTouchingParts(),deck))
            end
            assert(deck.Position.X>.3)
        "#));
    }
}

#[test]
fn thin_moving_platform_wins_over_floor_below_within_ground_snap() {
    run(r#"
        local slide=block(0,0.25,0,28,0.5,12)
        slide.CustomPhysicalProperties=PhysicalProperties.new(5,0,0)
        slide.Anchored=false
        slide.AssemblyLinearVelocity=v(5,0,0)
        root.CFrame=CFrame.new(0,3.5,0)
        h:Move(Vector3.zero,false)
        steps(30)
        assert(slide.Position.X>2,tostring(slide.Position))
        assert(math.abs(slide.Position.X-root.Position.X)<0.18,tostring(root.Position))
        assert(h:GetRelativeVelocityAtFloor().Magnitude<0.05,tostring(h:GetRelativeVelocityAtFloor()))
        slide:Destroy()
        h.Jump=true
        steps(6)
        assert(root.Position.Y<=3.5,tostring(root.Position))
    "#);
}

#[test]
fn sleeping_rider_wakes_on_a_belt_start_and_runs_relative_to_support() {
    let (lua, ctx, sched) = tests::hero_world();
    let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1. / 60.);
    lua.load(
        r#"
        h=workspace.Hero.Humanoid
        root=workspace.Hero.HumanoidRootPart
        h:Move(Vector3.zero,false)
        speeds={}
        h.Running:Connect(function(speed) table.insert(speeds,speed) end)
    "#,
    )
    .exec()
    .unwrap();
    step(15);
    lua.load("workspace.Baseplate.AssemblyLinearVelocity=Vector3.new(6,0,0)")
        .exec()
        .unwrap();
    lua.load("assert(math.abs(h:GetRelativeVelocityAtFloor().X+6)<.001,tostring(h:GetRelativeVelocityAtFloor()))")
        .exec()
        .unwrap();
    step(15);
    lua.load(
        r#"
        assert(root.Position.X>1.3,tostring(root.Position))
        assert(h:GetRelativeVelocityAtFloor().Magnitude<0.05)
        assert(#speeds==0 or (#speeds==1 and speeds[1]==0),table.concat(speeds,","))
        table.clear(speeds)
        h:Move(Vector3.xAxis,false)
    "#,
    )
    .exec()
    .unwrap();
    step(12);
    lua.load("h:Move(Vector3.zero,false)").exec().unwrap();
    step(12);
    lua.load(
        r#"
        assert(#speeds==2 and speeds[1]==20 and speeds[2]==0,table.concat(speeds,","))
        assert(math.abs(root.AssemblyLinearVelocity.X-6)<0.05)
    "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn diagonal_walk_and_fast_small_rigs_stop_on_the_near_side() {
    run(r#"
        local dir=v(1,0,-1).Unit
        local wall=block(0,3,0,12,12,.05)
        local center=v(0,3,0)+dir*.88
        wall.CFrame=CFrame.lookAt(center,center+dir)
        h.WalkSpeed=62
        h:Move(dir,false)
        steps(1)
        assert(math.abs((center-root.Position):Dot(dir)-.775)<.01,tostring(root.Position))
    "#);
    run(r#"
        local belt=block(0,1,0,100,2,12)
        belt.AssemblyLinearVelocity=v(1500,0,0)
        block(.6,7,0,.05,14,12)
        root.Size=v(.5,2,.5)
        root.CFrame=CFrame.new(0,5,0)
        h:Move(Vector3.zero,false)
        steps(1)
        assert(math.abs(root.Position.X-.325)<.01,tostring(root.Position))
    "#);
}

#[test]
fn diagonal_turntable_reversal_cannot_cross_a_thin_wall() {
    run(r#"
        local turn=block(0,1,0,80,2,80)
        local start=v(10,5,10)
        local dir=v(1,0,-1).Unit
        local wall=block(0,7,0,12,14,.05)
        local center=start+dir*.88
        wall.CFrame=CFrame.lookAt(center,center+dir)
        root.CFrame=CFrame.new(start)
        turn.AssemblyAngularVelocity=v(0,-.1,0)
        h:Move(Vector3.zero,false)
        steps(1)
        turn.AssemblyAngularVelocity=v(0,4.45,0)
        steps(1)
        local gap=(center-root.Position):Dot(dir)
        assert(math.abs(gap-.775)<.01,tostring(gap))
        assert(root.AssemblyLinearVelocity:Dot(dir)<.01,tostring(root.AssemblyLinearVelocity))
        turn.AssemblyAngularVelocity=v(0,-4.45,0)
        steps(1)
        assert((center-root.Position):Dot(dir)>1.7,tostring(root.Position))
    "#);
}

#[test]
fn belt_transfer_expands_the_wall_query_again_within_the_same_tick() {
    run(r#"
        workspace.Gravity=0
        local first=block(-2,1,0,10,2,12)
        local second=block(23,1,0,40,2,12)
        block(12,6,0,.1,12,12)
        root.CFrame=CFrame.new(0,5.5,0)
        root.AssemblyLinearVelocity=v(0,-300,0)
        h:Move(Vector3.zero,false)
        first.AssemblyLinearVelocity=v(360,0,0)
        second.AssemblyLinearVelocity=v(1800,0,0)
        steps(1)
        assert(math.abs(root.Position.X-11.2)<.01,tostring(root.Position))
        assert(math.abs(root.AssemblyLinearVelocity.X)<.01,tostring(root.AssemblyLinearVelocity))
        assert(math.abs(h:GetRelativeVelocityAtFloor().X+1800)<.01)
    "#);
}

#[test]
fn high_speed_belt_acceleration_cannot_skip_a_wall() {
    run(r#"
        local belt=block(0,1,0,120,2,12)
        belt.AssemblyLinearVelocity=v(1,0,0)
        block(1.7,7,0,0.1,14,10)
        root.CFrame=CFrame.new(0,5,0)
        h:Move(Vector3.zero,false)
        steps(2)
        belt.AssemblyLinearVelocity=v(200,0,0)
        steps(3)
        assert(math.abs(root.Position.X-0.9)<0.02,tostring(root.Position))
    "#);
}

#[test]
fn welded_floor_seam_keeps_each_moving_panel_until_the_rider_leaves() {
    run_after(r#"
        local chassis=block(0,.5,0,24,1,12)
        local left=block(-6,1.5,0,12,1,12)
        local right=block(6,1.5,0,12,1,12)
        chassis.RootPriority=100
        for _,p in {chassis,left,right} do
            p.CustomPhysicalProperties=PhysicalProperties.new(5,0,0)
            p.Anchored=false
            if p~=chassis then
                local weld=Instance.new("WeldConstraint",chassis)
                weld.Part0,weld.Part1=chassis,p
            end
        end
        chassis.AssemblyLinearVelocity=v(4,0,0)
        root.CFrame=CFrame.new(0,5,0)
        h:Move(Vector3.zero,false)
        visits={}
        root.Touched:Connect(function(p) if p==right then table.insert(visits,"begin") end end)
        root.TouchEnded:Connect(function(p) if p==right then table.insert(visits,"end") end end)
        for i=1,15 do
            steps(1)
            local t=root:GetTouchingParts()
            assert(table.find(t,left) and table.find(t,right),"moving seam "..i)
            assert(not table.find(t,chassis))
        end
        assert(chassis.Position.X>.8)
        h:Move(v(-1,0,0),false)
        steps(10)
        local t=root:GetTouchingParts()
        assert(table.find(t,left) and not table.find(t,right))
    "#, r#"assert(table.concat(visits,",")=="begin,end",table.concat(visits,","))"#);
}

#[test]
fn jump_uses_remaining_welded_panel_when_primary_contact_is_filtered() {
    run(r#"
        local chassis=block(0,.5,0,24,1,12)
        local left=block(-6,1.5,0,12,1,12)
        local right=block(6,1.5,0,12,1,12)
        left.Material=Enum.Material.Brick
        right.Material=Enum.Material.Slate
        chassis.RootPriority=100
        for _,p in {chassis,left,right} do
            p.CustomPhysicalProperties=PhysicalProperties.new(5,0,0)
            p.Anchored=false
            if p~=chassis then
                local weld=Instance.new("WeldConstraint",chassis)
                weld.Part0,weld.Part1=chassis,p
            end
        end
        chassis.AssemblyLinearVelocity=v(4,0,0)
        root.CFrame=CFrame.new(0,5,0)
        h:Move(Vector3.zero,false)
        steps(5)
        local primary=if h.FloorMaterial==left.Material then left else right
        local remaining=if primary==left then right else left
        assert(h.FloorMaterial==primary.Material)
        chassis.AssemblyLinearVelocity=v(-6,0,0)
        local relative=h:GetRelativeVelocityAtFloor()
        assert(math.abs(relative.X-10)<.05,tostring(relative))
        local skip=Instance.new("NoCollisionConstraint",workspace)
        skip.Part0,skip.Part1=root,primary
        assert(h.FloorMaterial==remaining.Material,tostring(h.FloorMaterial))
        h.Jump=true
        steps(1)
        local velocity=root.AssemblyLinearVelocity
        assert(velocity.Y>30 and math.abs(velocity.X+6)<.05,tostring(velocity))
        assert(h.FloorMaterial==Enum.Material.Air)
    "#);
}

#[test]
fn welded_rider_follows_chassis_edits_and_mass_redistribution() {
    run(r#"
        local chassis=block(0,.5,0,24,1,12)
        local deck=block(0,1.5,0,24,1,12)
        chassis.RootPriority=100
        local ballast
        for _,x in {-6,6} do
            ballast=block(x,1,0,4,1,4)
            ballast.CanCollide=false
            ballast.Anchored=false
            ballast.CustomPhysicalProperties=PhysicalProperties.new(5,0,0)
            local link=Instance.new("WeldConstraint",chassis)
            link.Part0,link.Part1=chassis,ballast
        end
        for _,part in {chassis,deck} do
            part.CustomPhysicalProperties=PhysicalProperties.new(5,0,0)
            part.Anchored=false
        end
        local weld=Instance.new("WeldConstraint",chassis)
        weld.Part0,weld.Part1=chassis,deck
        root.CFrame=CFrame.new(0,5,0)
        h:Move(Vector3.zero,false)
        chassis.AssemblyLinearVelocity=v(6,0,0)
        steps(3)
        local function check(label)
            local before=root.Position
            local expected=deck:GetVelocityAtPosition(before-v(0,3,0))
            local sampled=root.AssemblyLinearVelocity-h:GetRelativeVelocityAtFloor()
            assert(h.FloorMaterial~=Enum.Material.Air,label)
            assert((sampled-expected).Magnitude<.02,label.." sampled "..tostring(sampled).." vs "..tostring(expected))
            workspace:StepPhysics(1/240)
            local actual=(root.Position-before)*240
            assert(((actual-expected)*v(1,0,1)).Magnitude<.2,label.." "..tostring(actual).." vs "..tostring(expected))
        end
        chassis.AssemblyLinearVelocity=v(-12,0,0)
        chassis.AssemblyAngularVelocity=v(0,2,0)
        check("reverse")
        ballast.CustomPhysicalProperties=PhysicalProperties.new(100,0,0)
        check("mass")
    "#);
}

#[test]
fn moving_welded_platform_reports_the_deck_instead_of_the_chassis() {
    run(r#"
        local chassis = block(0,.5,0,24,1,12)
        local deck = block(0,1.5,0,24,1,12)
        chassis.RootPriority = 100
        chassis.Material = Enum.Material.Metal
        deck.Material = Enum.Material.Slate
        for _,part in {chassis,deck} do
            part.CustomPhysicalProperties = PhysicalProperties.new(5,0,0)
            part.Anchored = false
        end
        local weld = Instance.new("WeldConstraint",chassis)
        weld.Part0,weld.Part1 = chassis,deck
        chassis.AssemblyLinearVelocity = v(4,0,0)
        root.CFrame = CFrame.new(0,5,0)
        h:Move(Vector3.zero,false)
        steps(5)
        assert(deck.AssemblyRootPart==chassis)
        assert(h.FloorMaterial==Enum.Material.Slate,tostring(h.FloorMaterial))
        deck.Material = Enum.Material.Brick
        for i=1,30 do
            steps(1)
            assert(h.FloorMaterial==Enum.Material.Brick,tostring(h.FloorMaterial))
        end
        assert(h:GetRelativeVelocityAtFloor().Magnitude<.05)
        h.Jump = true
        steps(6)
        assert(root.Position.Y>7,tostring(root.Position))
        assert(math.abs(root.AssemblyLinearVelocity.X-4)<.1,tostring(root.AssemblyLinearVelocity))
    "#);
}

#[test]
fn raised_corner_precedes_lower_center_on_vertical_and_diagonal_landings() {
    for speed in [0, 16] {
        run_after(&format!(r#"
            workspace.Gravity=0
            local lower=block(0,19.5,0,12,1,12)
            expected=.9+{speed}/180
            local lip=block(expected,20.9,.45,.12,.2,.12)
            root.CFrame=CFrame.new(0,25,0)
            root.AssemblyLinearVelocity=v(0,-180,0)
            h.WalkSpeed={speed}
            walk()
            root:BindToCollisionSummaries(function(rows)
                for _,p in rows do
                    if p.Part1==lip then first=first or p end
                    if p.Part1==lower then below=below or p.Time end
                end
            end)
            steps(1)
            assert(math.abs(root.Position.Y-24)<.0001,tostring(root.Position))
            if h.WalkSpeed==0 then
                workspace.Gravity=180
                steps(4)
                assert(math.abs(root.Position.Y-24)<.0001,tostring(root.Position))
                root.CFrame=CFrame.new(2,24,0)
                steps(12)
                assert(math.abs(root.Position.Y-23)<.0001,tostring(root.Position))
            end
        "#),r#"
            assert(first and math.abs(first.Time-1/180)<.000001,"missed lip")
            assert((first.Point-Vector3.new(expected,21,.45)).Magnitude<.0001,tostring(first.Point))
            assert(not below or below>1/60+1e-6,"hit lower floor first")
        "#);
    }
}

#[test]
fn diagonal_fall_uses_the_footprint_at_impact_not_either_frame_endpoint() {
    run_after(r#"
        workspace.Gravity=180
        local t=2/(120+math.sqrt(120^2+360))
        expectedX=16*t
        local target=block(expectedX,19.5,0,.08,1,.2)
        local stale=block(0,19.75,0,.08,1,.2)
        local late=block(16/60,19.75,0,.08,1,.2)
        root.CFrame=CFrame.new(0,24,0)
        root.AssemblyLinearVelocity=v(0,-120,0)
        walk()
        root:BindToCollisionSummaries(function(rows)
            for _,p in rows do
                if p.Part1==target then landed=landed or p end
                if p.Part1==stale then wrong=true end
                if p.Part1==late then nextStep=nextStep or p.Time end
            end
        end)
        steps(1)
        assert(math.abs(root.Position.Y-23)<.0001,tostring(root.Position))
    "#,r#"
        assert(landed,"missing target")
        assert(not wrong,"landed on departed platform")
        assert(nextStep and nextStep>1/60+1e-6,tostring(nextStep))
        assert(math.abs(landed.Time-expectedX/16)<1e-6,tostring(landed.Time))
        assert((landed.Point-Vector3.new(expectedX,20,0)).Magnitude<.0001,tostring(landed.Point))
    "#);
}

#[test]
fn landing_on_a_rolling_ramp_includes_walls_beyond_the_bounding_box_speed() {
    run(r#"
        workspace.Gravity=0
        local wedge=ramp()
        -- The top edge is stationary, but halfway down the ramp the
        -- surface travels toward the wall at 500 studs per second.
        wedge.AssemblyAngularVelocity=v(-100,0,0)
        wedge.AssemblyLinearVelocity=v(0,0,100*(10-wedge.AssemblyCenterOfMass.Y))
        block(12,8,5,10,8,.1)
        root.CFrame=CFrame.new(12,9,0)
        root.AssemblyLinearVelocity=v(0,-240,0)
        h:Move(Vector3.zero,false)
        steps(1)
        assert(math.abs(root.Position.Z-4.2)<.01,tostring(root.Position))
        assert(math.abs(root.AssemblyLinearVelocity.Z)<.001,tostring(root.AssemblyLinearVelocity))
    "#);
}

#[test]
fn fast_fall_onto_a_belt_includes_walls_beyond_the_initial_walk_range() {
    run(r#"
        workspace.Gravity=0
        local belt=block(0,19.5,0,40,1,40)
        belt.AssemblyLinearVelocity=v(600,0,0)
        block(3,23,0,.1,6,10)
        root.CFrame=CFrame.new(0,26,0)
        root.AssemblyLinearVelocity=v(0,-360,0)
        h:Move(Vector3.zero,false)
        steps(1)
        assert(math.abs(root.Position.X-2.2)<.01,tostring(root.Position))
        assert(math.abs(root.AssemblyLinearVelocity.X)<.001,tostring(root.AssemblyLinearVelocity))
    "#);
}

#[test]
fn landing_near_the_axis_does_not_skip_a_full_turn_of_wall_contacts() {
    run_after(r#"
        workspace.Gravity=0
        local turn=block(0,19.5,0,60,1,60)
        turn.AssemblyAngularVelocity=v(0,240*math.pi,0)
        local wall=block(0,23,-1.5,12,6,.1)
        root.CFrame=CFrame.new(0,25,0)
        root.AssemblyLinearVelocity=v(0,-240,0)
        h.WalkSpeed=90
        root:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==wall then impact=impact or p end end
        end)
        walk()
        steps(1)
    "#,r#"
        assert(impact and impact.Time>1/120 and impact.Time<1/60,tostring(impact))
    "#);
}

#[test]
fn turntable_landing_bounds_the_arc_from_the_touchdown_point() {
    run(r#"
        workspace.Gravity=0
        local turn=block(0,19.5,0,60,1,60)
        turn.AssemblyAngularVelocity=v(0,120*math.pi,0)
        local wall=block(0,23,-7,60,6,.1)
        root.CFrame=CFrame.new(0,26,0)
        root.AssemblyLinearVelocity=v(0,-240,0)
        h.WalkSpeed=600
        walk()
        steps(1)
        assert(table.find(root:GetTouchingParts(),wall),tostring(root.Position))
    "#);
}

#[test]
fn conveyor_and_turntable_only_carry_for_the_grounded_part_of_a_landing() {
    run(r#"
        workspace.Gravity=0
        local belt=block(0,19.5,0,40,1,40)
        belt.AssemblyLinearVelocity=v(12,0,0)
        root.CFrame=CFrame.new(0,24,0)
        root.AssemblyLinearVelocity=v(0,-120,0)
        walk()
        steps(1)
        assert(math.abs(root.Position.X-(16/60+12/120))<.0001,tostring(root.Position))
        assert(math.abs(root.AssemblyLinearVelocity.X-28)<.001,tostring(root.AssemblyLinearVelocity))
        steps(1)
        assert(math.abs(root.Position.X-(16/60+12/120+28/60))<.0001,tostring(root.Position))
    "#);
    run(r#"
        workspace.Gravity=0
        local turn=block(0,19.5,0,40,1,40)
        turn.AssemblyAngularVelocity=v(0,6,0)
        root.CFrame=CFrame.new(2,24,0)
        root.AssemblyLinearVelocity=v(0,-120,0)
        walk()
        steps(1)
        local angle=6/120
        local x=2+16/120
        local expected=v(x*math.cos(angle)+16*math.sin(angle)/6,23,-x*math.sin(angle)-16*(1-math.cos(angle))/6)
        assert((root.Position-expected).Magnitude<.0001,tostring(root.Position))
        assert((root.AssemblyLinearVelocity-v(16+6*expected.Z,0,-6*expected.X)).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
    "#);
}

#[test]
fn fixed_floor_summary_tracks_ballistic_touchdown_on_a_corner_probe() {
    run_after(r#"
        workspace.Gravity=180
        local deck=block(.9,19.5,.45,.25,1,.25)
        deck.AssemblyLinearVelocity=v(3,0,0)
        deck.CanTouch=false
        root.CFrame=CFrame.new(0,25,0)
        root.AssemblyLinearVelocity=v(0,-180,0)
        h:Move(Vector3.zero,false)
        root:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==deck then first=first or p end end
        end)
        deck:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==root then second=second or p end end
        end)
        steps(1)
    "#,r#"
        assert(first and second,"missing touchdown report")
        local speed=math.sqrt(180^2+2*180*2)
        assert(math.abs(first.Time-4/(180+speed))<.000001,tostring(first.Time))
        assert((first.Point-Vector3.new(.9,20,.45)).Magnitude<.001,tostring(first.Point))
        assert(first.Normal.Y>.99 and second.Normal.Y<-.99)
        assert((first.RelativeVelocity-Vector3.new(3,speed,0)).Magnitude<.001,tostring(first.RelativeVelocity))
        assert(second.RelativeVelocity==-first.RelativeVelocity and second.Point==first.Point)
    "#);
}

#[test]
fn removing_support_in_zero_gravity_does_not_attach_a_lower_belt() {
    run(r#"
        workspace.Gravity=0
        local belt=block(0,19,0,40,1,40)
        belt.AssemblyLinearVelocity=v(12,0,0)
        local deck=block(0,19.75,0,40,.5,40)
        root.CFrame=CFrame.new(0,23,0)
        h:Move(Vector3.zero,false)
        steps(1)
        deck:Destroy()
        steps(3)
        assert(h.FloorMaterial==Enum.Material.Air,tostring(h.FloorMaterial))
        assert((root.Position-v(0,23,0)).Magnitude<.0001,tostring(root.Position))
        assert(root.AssemblyLinearVelocity.Magnitude<.001,tostring(root.AssemblyLinearVelocity))
    "#);
}

#[test]
fn airborne_gap_does_not_attach_to_a_belt_before_contact() {
    for gap in [0.04, 0.34] {
        run(&format!(r#"
            workspace.Gravity=0
            local belt=block(0,19.5,0,12,1,12)
            belt.Material=Enum.Material.Slate
            belt.AssemblyLinearVelocity=v(12,0,0)
            root.CFrame=CFrame.new(0,23+{gap},0)
            local vy=if {gap}>.1 then -18 else 0
            root.AssemblyLinearVelocity=v(0,vy,0)
            h:Move(Vector3.zero,false)
            assert(h.FloorMaterial==Enum.Material.Air,"premature floor before step")
            assert(math.abs(h:GetRelativeVelocityAtFloor().X)<.001,"premature belt before step")
            steps(1)
            assert(h.FloorMaterial==Enum.Material.Air,tostring(h.FloorMaterial))
            assert((root.Position-v(0,23.04,0)).Magnitude<.0001,tostring(root.Position))
            assert((root.AssemblyLinearVelocity-v(0,vy,0)).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
            assert(not table.find(root:GetTouchingParts(),belt))
            if vy==0 then
                steps(3)
                assert((root.Position-v(0,23.04,0)).Magnitude<.0001,tostring(root.Position))
                h.Jump=true
                steps(1)
                assert(math.abs(root.AssemblyLinearVelocity.Y)<.001,"jumped across an air gap")
            else
                steps(1)
                assert(h.FloorMaterial==Enum.Material.Slate)
                assert(math.abs(root.Position.X-12*(1/60-.04/18))<.0001,tostring(root.Position))
            end
        "#));
    }
}

#[test]
fn short_jump_returns_to_floor_at_the_descending_crossing_within_one_step() {
    run(r#"
        workspace.Gravity=1800
        block(0,19.5,0,8,1,8)
        root.CFrame=CFrame.new(0,23,0)
        walk()
        h.JumpPower=16
        h.UseJumpPower=true
        h.Jump=true
        steps(1)
        -- Past the apex but not back at the floor until the next frame.
        assert(math.abs(root.Position.Y-(23+1/60))<.0001,tostring(root.Position))
        assert(math.abs(root.AssemblyLinearVelocity.Y+14)<.001,tostring(root.AssemblyLinearVelocity))
        assert(h.FloorMaterial==Enum.Material.Air)
        steps(1)
        assert(math.abs(root.Position.Y-23)<.0001,tostring(root.Position))
    "#);
    run_after(r#"
        workspace.Gravity=1800
        local deck=block(0,19.5,0,8,1,8)
        deck.Material=Enum.Material.Slate
        root.CFrame=CFrame.new(0,23,0)
        root:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==deck then landed=landed or p end end
        end)
        walk()
        h.JumpPower=12
        h.UseJumpPower=true
        h.Jump=true
        steps(1)
        assert(math.abs(root.Position.Y-23)<.0001,tostring(root.Position))
        assert(math.abs(root.AssemblyLinearVelocity.Y)<.001,tostring(root.AssemblyLinearVelocity))
        assert(h.FloorMaterial==Enum.Material.Slate,tostring(h.FloorMaterial))
    "#,r#"
        local t=24/1800
        assert(landed and math.abs(landed.Time-t)<1e-6,"missing return contact")
        assert(math.abs(landed.Point.X-16*t)<1e-5,tostring(landed.Point))
        assert(math.abs(landed.RelativeVelocity.Y-12)<.001,tostring(landed.RelativeVelocity))
    "#);
}

#[test]
fn ceiling_return_lands_on_new_belt_and_carries_only_after_contact() {
    run_after(r#"
        workspace.Gravity=1800
        block(0,19.5,0,8,1,8)
        block(0,25.375,0,8,.5,8)
        local roofTime=.25/(120+math.sqrt(120^2-450))
        landingTime=roofTime+math.sqrt(.125/1800)
        local belt=block(16*landingTime,20,0,.09,.125,.2)
        belt.AssemblyLinearVelocity=v(10,0,0)
        belt.Material=Enum.Material.Slate
        root.CFrame=CFrame.new(0,23,0)
        root:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==belt then landed=landed or p end end
        end)
        walk()
        h.JumpPower=120
        h.UseJumpPower=true
        h.Jump=true
        steps(1)
        local expected=v(16/60+10*(1/60-landingTime),23.0625,0)
        assert((root.Position-expected).Magnitude<.0001,tostring(root.Position))
        assert(math.abs(root.AssemblyLinearVelocity.X-26)<.001,tostring(root.AssemblyLinearVelocity))
        assert(h.FloorMaterial==Enum.Material.Slate)
        assert(math.abs(h:GetRelativeVelocityAtFloor().X-16)<.001)
    "#,r#"
        assert(landed and math.abs(landed.Time-landingTime)<1e-6,"missing belt impact")
        assert(math.abs(landed.Point.X-16*landingTime)<.0001,tostring(landed.Point))
    "#);
}

#[test]
fn ceiling_hit_integrates_remaining_fall_and_can_land_in_the_same_step() {
    run(r#"
        workspace.Gravity=180
        block(0,6.25,0,8,.5,8)
        walk()
        h.JumpPower=180
        h.UseJumpPower=true
        h.Jump=true
        steps(1)
        local remaining=1/60-2/(180+math.sqrt(180^2-360))
        assert(math.abs(root.AssemblyLinearVelocity.Y+180*remaining)<.001,tostring(root.AssemblyLinearVelocity))
        assert(math.abs(root.Position.Y-(4-90*remaining^2))<.0001,tostring(root.Position))
        assert(math.abs(root.Position.X-16/60)<.0001,tostring(root.Position))
    "#);
    run_after(r#"
        workspace.Gravity=1800
        local floor=block(0,19.5,0,8,1,8)
        local roof=block(0,25.375,0,8,.5,8)
        root.CFrame=CFrame.new(0,23,0)
        root:BindToCollisionSummaries(function(rows)
            for _,p in rows do
                if p.Part1==roof then top=top or p end
                if p.Part1==floor then bottom=bottom or p end
            end
        end)
        h.JumpPower=120
        h.UseJumpPower=true
        h.Jump=true
        steps(1)
        assert(math.abs(root.Position.Y-23)<.0001,tostring(root.Position))
        assert(math.abs(root.AssemblyLinearVelocity.Y)<.001,tostring(root.AssemblyLinearVelocity))
    "#,r#"
        assert(top and bottom,"missing roof or floor")
        local t=.25/(120+math.sqrt(120^2-450))
        assert(math.abs(top.Time-t)<1e-6,tostring(top.Time))
        assert(math.abs(bottom.Time-t-math.sqrt(.25/1800))<1e-6,tostring(bottom.Time))
        assert(math.abs(bottom.RelativeVelocity.Y-math.sqrt(450))<.001,tostring(bottom.RelativeVelocity))
    "#);
}

#[test]
fn wall_during_ceiling_return_does_not_inherit_the_landing_belt() {
    run_after(r#"
        workspace.Gravity=1800
        block(0,19.5,0,8,1,8)
        block(0,25.375,0,8,.5,8)
        local roof=.25/(120+math.sqrt(120^2-450))
        local landing=roof+math.sqrt(.125/1800)
        local belt=block(16*landing,20,0,.09,.125,.2)
        belt.AssemblyLinearVelocity=v(10,0,0)
        local wall=block(1,23,0,.25,8,8)
        root.CFrame=CFrame.new(0,23,0)
        root:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==wall then hit=hit or p end end
        end)
        walk()
        h.UseJumpPower=true
        h.JumpPower=120
        h.Jump=true
        steps(1)
    "#,r#"
        local t=.125/16
        local roof=.25/(120+math.sqrt(120^2-450))
        assert(hit and math.abs(hit.Time-t)<1e-6,tostring(hit and hit.Time))
        assert((hit.RelativeVelocity-Vector3.new(-16,1800*(t-roof),0)).Magnitude<.001,tostring(hit.RelativeVelocity))
    "#);
}

#[test]
fn wall_contacts_follow_both_sides_of_a_ceiling_strike() {
    for gap in [0.0625, 0.1875] {
        run_after(&format!(r#"
            workspace.Gravity=180
            block(0,6.25,0,8,.5,8)
            local wall=block(.875+{gap},4,0,.25,8,8)
            root:BindToCollisionSummaries(function(rows)
                for _,p in rows do if p.Part1==wall then hit=hit or p end end
            end)
            walk()
            h.UseJumpPower=true
            h.JumpPower=180
            h.Jump=true
            steps(1)
        "#), &format!(r#"
            local t={gap}/16
            local roof=2/(180+math.sqrt(180^2-360))
            local vy=t<roof and 180-180*t or -180*(t-roof)
            local y=t<roof and 3.5+180*t-90*t*t or 4.5-90*(t-roof)^2
            assert(hit and math.abs(hit.Time-t)<1e-6,tostring(hit and hit.Time))
            assert(math.abs(hit.RelativeVelocity.Y+vy)<.001,tostring(hit.RelativeVelocity))
            assert(math.abs(hit.Point.Y-y)<.0001,tostring(hit.Point))
        "#));
    }
}

#[test]
fn wall_before_landing_reports_the_fall_without_belt_velocity() {
    run_after(r#"
        workspace.Gravity=180
        local belt=block(0,19.5,0,40,1,40)
        belt.AssemblyLinearVelocity=v(12,0,0)
        local wall=block(.9375,23,0,.25,8,8)
        root.CFrame=CFrame.new(0,24,0)
        root.AssemblyLinearVelocity=v(0,-120,0)
        root:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==wall then hit=hit or p end end
        end)
        walk()
        steps(1)
    "#,r#"
        local t=.0625/16
        assert(hit and math.abs(hit.Time-t)<1e-6,tostring(hit and hit.Time))
        assert(math.abs(hit.Point.Y-(24.5-120*t-90*t*t))<.0001,tostring(hit.Point))
        assert((hit.RelativeVelocity-Vector3.new(-16,120+180*t,0)).Magnitude<.001,tostring(hit.RelativeVelocity))
    "#);
}

#[test]
fn wall_after_landing_uses_only_the_grounded_interval_for_belt_motion() {
    for speed in [0, 16] {
        run_after(&format!(r#"
            workspace.Gravity=0
            local belt=block(0,19.5,0,40,1,40)
            belt.AssemblyLinearVelocity=v(12,0,0)
            local wall=block(.875+{speed}/120+.05,23,0,.25,8,8)
            root.CFrame=CFrame.new(0,24,0)
            root.AssemblyLinearVelocity=v(0,-120,0)
            root:BindToCollisionSummaries(function(rows)
                for _,p in rows do if p.Part1==wall then hit=hit or p end end
            end)
            h.WalkSpeed={speed}
            walk()
            steps(1)
        "#), &format!(r#"
            local t=1/120+.05/({speed}+12)
            assert(hit and math.abs(hit.Time-t)<1e-6,tostring(hit and hit.Time))
            assert(math.abs(hit.Point.Y-23.5)<.001,tostring(hit.Point))
            assert((hit.RelativeVelocity-Vector3.new(-{speed}-12,0,0)).Magnitude<.001,tostring(hit.RelativeVelocity))
        "#));
    }
}

#[test]
fn short_stride_corner_reports_both_impacts_in_time_order() {
    run_after(r#"
        local side=block(.9375,5,0,.25,10,8)
        local endWall=block(0,5,1,8,10,.25)
        hits={}
        root:BindToCollisionSummaries(function(rows)
            for _,p in rows do
                if (p.Part1==side or p.Part1==endWall) and p.Time<=1/60 then
                    table.insert(hits,p)
                end
            end
        end)
        h.WalkSpeed=20
        h:Move(v(.6,0,.8),false)
        steps(1)
        assert((root.Position-v(.0625,3,.125)).Magnitude<.0001,tostring(root.Position))
    "#,r#"
        assert(#hits==2,tostring(#hits))
        local a,b=hits[1],hits[2]
        assert(math.abs(a.Time-.0625/12)<1e-6,tostring(a.Time))
        assert(math.abs(b.Time-.125/16)<1e-6,tostring(b.Time))
        assert((a.RelativeVelocity-Vector3.new(-12,0,-16)).Magnitude<.001,tostring(a.RelativeVelocity))
        assert((b.RelativeVelocity-Vector3.new(0,0,-16)).Magnitude<.001,tostring(b.RelativeVelocity))
    "#);
}

#[test]
fn short_stride_wall_summary_uses_contact_time_and_incoming_jump_speed() {
    for power in [0, 48] {
        run_after(&format!(r#"
            workspace.Gravity=180
            local wall=block(1,5,0,.25,10,8)
            root:BindToCollisionSummaries(function(rows)
                for _,p in rows do
                    if p.Part1==wall and p.Time<=1/60 then
                        assert(not hit,"duplicate wall contact")
                        hit=p
                    end
                end
            end)
            walk()
            h.JumpPower={power}
            h.UseJumpPower=true
            h.Jump={power}>0
            steps(1)
            assert(math.abs(root.Position.X-.125)<.0001,tostring(root.Position))
        "#), &format!(r#"
            local t=.125/16
            assert(hit and math.abs(hit.Time-t)<1e-6,tostring(hit and hit.Time))
            local vy={power}>0 and {power}-180*t or 0
            assert((hit.RelativeVelocity-Vector3.new(-16,-vy,0)).Magnitude<.001,tostring(hit.RelativeVelocity))
            local y=3.5+({power}>0 and {power}*t-90*t*t or 0)
            assert((hit.Point-Vector3.new(.875,y,0)).Magnitude<.0001,tostring(hit.Point))
        "#));
    }
}

#[test]
fn walking_jump_reports_ballistic_ceiling_contact_even_on_short_rises() {
    for (power, gap) in [(180, 1.), (36, 0.25)] {
        run_after(&format!(r#"
            workspace.Gravity=180
            local roof=block(0,5.25+{gap},0,8,.5,8)
            root:BindToCollisionSummaries(function(rows)
                for _,p in rows do if p.Part1==roof then hit=hit or p end end
            end)
            walk()
            h.JumpPower={power}
            h.UseJumpPower=true
            h.Jump=true
            expectedSpeed=math.sqrt({power}^2-360*{gap})
            expectedTime=2*{gap}/({power}+expectedSpeed)
            steps(1)
        "#), &format!(r#"
            assert(hit,"missing ceiling report")
            assert(math.abs(hit.Time-expectedTime)<1e-6,tostring(hit.Time))
            assert((hit.Point-Vector3.new(16*expectedTime,5+{gap},0)).Magnitude<.0001,tostring(hit.Point))
            assert((hit.RelativeVelocity-Vector3.new(-16,-expectedSpeed,0)).Magnitude<.001,tostring(hit.RelativeVelocity))
        "#));
    }
}

#[test]
fn falling_ceiling_does_not_hit_before_the_gap_closes() {
    run(r#"
        workspace.Gravity=3600
        local roof=block(0,24.35,0,10,.2,10)
        roof.Anchored=false
        roof.AssemblyLinearVelocity=v(0,-30,0)
        root.CFrame=CFrame.new(0,20,0)
        root.AssemblyLinearVelocity=v(0,90,0)
        h:Move(Vector3.zero,false)
        steps(1)
        assert(math.abs(root.AssemblyLinearVelocity.Y-30)<.001,tostring(root.AssemblyLinearVelocity))
    "#);
}

#[test]
fn falling_ceiling_hits_at_constant_relative_speed() {
    run_after(r#"
        workspace.Gravity=3600
        local roof=block(0,23.1,0,10,.2,10)
        roof.Anchored=false
        roof.AssemblyLinearVelocity=v(0,-30,0)
        root.CFrame=CFrame.new(0,20,0)
        root.AssemblyLinearVelocity=v(0,90,0)
        h:Move(Vector3.zero,false)
        root:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==roof then impact=impact or p end end
        end)
        steps(1)
    "#,r#"
        assert(impact,"missing falling roof report")
        local t=1/120
        assert(math.abs(impact.Time-t)<.000001,tostring(impact.Time))
        assert(math.abs(impact.Point.Y-(22+90*t-1800*t*t))<.001,tostring(impact.Point))
        assert(math.abs(impact.RelativeVelocity.Y+120)<.001,tostring(impact.RelativeVelocity))
    "#);
}

#[test]
fn local_line_release_keeps_only_free_conveyor_motion() {
    for diagonal in [false, true] {
        run(&format!(r#"
            local axis=if {diagonal} then v(1,0,1).Unit else Vector3.xAxis
            local free=v(-axis.Z,0,axis.X)
            local belt=block(0,1,0,80,2,80)
            belt.AssemblyLinearVelocity=axis*12+free*3
            root.CFrame=CFrame.new(0,5,0)
            h.AutoRotate=false
            local d=Instance.new("LinearVelocity",root)
            d.Attachment0=Instance.new("Attachment",root)
            d.RelativeTo=Enum.ActuatorRelativeTo.World
            d.VelocityConstraintMode=Enum.VelocityConstraintMode.Line
            d.LineDirection=axis
            d.LineVelocity=6
            d.ForceLimitsEnabled=false
            h:Move(free,false)
            steps(1)
            h.Jump=true
            steps(1)
            local horizontal=v(1,0,1)
            local speed=root.AssemblyLinearVelocity
            assert(speed.Y>30 and (speed*horizontal-axis*6-free*19).Magnitude<.001,tostring(speed))
            d:Destroy()
            h:Move(Vector3.zero,false)
            steps(2)
            speed=root.AssemblyLinearVelocity
            assert((speed*horizontal-free*3).Magnitude<.001,tostring(speed))
        "#));
    }
}

#[test]
fn vertical_force_and_line_drive_share_the_same_external_acceleration() {
    for vertical in [false, true] {
        for reverse in [false, true] {
            run(&format!(r#"
                workspace.Gravity=100
                root.CFrame=CFrame.new(0,10,0)
                local f=Instance.new("BodyForce")
                f.Force=Vector3.yAxis*root.AssemblyMass*60
                local d=Instance.new("LinearVelocity")
                d.Attachment0=Instance.new("Attachment",root)
                d.RelativeTo=Enum.ActuatorRelativeTo.World
                d.VelocityConstraintMode=Enum.VelocityConstraintMode.Line
                d.LineDirection=if {vertical} then Vector3.yAxis else Vector3.xAxis
                d.LineVelocity=6
                d.ForceLimitsEnabled=true
                d.MaxForce=100*root.AssemblyMass
                if {reverse} then d.Parent=root end
                f.Parent=root
                d.Parent=root
                h:Move(Vector3.zAxis,false)
                steps(12)
                local goal=if {vertical} then v(0,10.9,3.2) else v(1.02,9.2,3.2)
                local speed=if {vertical} then v(0,6,16) else v(6,-8,16)
                assert((root.Position-goal).Magnitude<.001,tostring(root.Position))
                assert((root.AssemblyLinearVelocity-speed).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
            "#));
        }
    }
}

#[test]
fn orientation_only_blocks_auto_rotate_on_constrained_yaw() {
    for two in [false,true] {
        run(&format!(r#"
            local hold=Instance.new("AlignOrientation",root)
            local a=Instance.new("Attachment",root)
            hold.Attachment0=a
            hold.RigidityEnabled=true
            local b=Instance.new("Attachment",block(40,3,0,1,1,1))
            if {two} then
                hold.Attachment1=b
            else
                hold.Mode=Enum.OrientationAlignmentMode.OneAttachment
            end
            local up=CFrame.fromMatrix(Vector3.zero,Vector3.yAxis,-Vector3.xAxis)
            local function check(kind,axis,goal,turn)
                root.CFrame=CFrame.new(0,3,0)
                root.AssemblyAngularVelocity=Vector3.zero
                a.CFrame=axis
                b.CFrame=goal
                hold.CFrame=goal
                hold.AlignType=kind
                walk()
                steps(6)
                local x=root.CFrame.LookVector.X
                assert(turn and x>.5 or not turn and math.abs(x)<.001,tostring(kind)..": "..tostring(x))
                assert(math.abs(root.Position.X-1.6)<.001,tostring(root.Position))
            end
            check(Enum.AlignType.PrimaryAxisParallel,up,up,true)
            check(Enum.AlignType.PrimaryAxisParallel,CFrame.identity,CFrame.identity,false)
            check(Enum.AlignType.PrimaryAxisPerpendicular,CFrame.identity,up,true)
            check(Enum.AlignType.PrimaryAxisPerpendicular,CFrame.identity,CFrame.Angles(0,math.pi/2,0),false)
            check(Enum.AlignType.AllAxes,up,up,false)
        "#));
    }
}

#[test]
fn orientation_holds_facing_during_swimming() {
    for legacy in [false,true] {
        run(&format!(r#"
            workspace.Terrain:FillBlock(CFrame.new(0,12,0),v(64,16,64),Enum.Material.Water)
            root.CFrame=CFrame.new(0,10,0)
            local hold
            if {legacy} then
                hold=Instance.new("BodyGyro",root)
                hold.MaxTorque=Vector3.yAxis*1e6
            else
                hold=Instance.new("AlignOrientation",root)
                hold.Attachment0=Instance.new("Attachment",root)
                hold.Mode=Enum.OrientationAlignmentMode.OneAttachment
                hold.RigidityEnabled=true
            end
            hold.CFrame=CFrame.identity
            walk()
            steps(12)
            assert(h:GetState()==Enum.HumanoidStateType.Swimming)
            assert((root.Position-v(2.8,10,0)).Magnitude<.001,tostring(root.Position))
            assert((root.CFrame.LookVector+Vector3.zAxis).Magnitude<.001,tostring(root.CFrame))
        "#));
    }
}

#[test]
fn angular_drives_own_facing_without_taking_over_translation() {
    for legacy in [false,true] {
        run(&format!(r#"
            workspace.Gravity=100
            root.CFrame=CFrame.new(0,8,0)
            local spin
            if {legacy} then
                spin=Instance.new("BodyAngularVelocity",root)
                spin.MaxTorque=Vector3.yAxis*1e6
                spin.P=1e6
            else
                spin=Instance.new("AngularVelocity",root)
                spin.Attachment0=Instance.new("Attachment",root)
                spin.RelativeTo=Enum.ActuatorRelativeTo.World
                spin.MaxTorque=1e6
            end
            spin.AngularVelocity=Vector3.yAxis*3
            walk()
            steps(6)
            assert((root.Position-v(1.6,7.5,0)).Magnitude<.001,tostring(root.Position))
            assert((root.CFrame.LookVector-CFrame.Angles(0,.3,0).LookVector).Magnitude<.001,tostring(root.CFrame))
            assert((root.AssemblyLinearVelocity-v(16,-10,0)).Magnitude<.001)
            spin.AngularVelocity=Vector3.zero
            steps(6)
            assert((root.Position-v(3.2,6,0)).Magnitude<.001,tostring(root.Position))
            assert((root.CFrame.LookVector-CFrame.Angles(0,.3,0).LookVector).Magnitude<.001)
            spin:Destroy()
            steps(6)
            assert(root.CFrame.LookVector.X>0)
        "#));
    }
}

#[test]
fn counter_torque_restores_walking_until_disabled() {
    run(r#"
        workspace.Gravity=100
        root.CFrame=CFrame.new(0,8,0)
        local f=Instance.new("VectorForce",root)
        f.Attachment0=Instance.new("Attachment",root)
        f.Attachment0.Position=v(1,0,0)
        f.Force=Vector3.yAxis*root.AssemblyMass*100
        local t=Instance.new("Torque",root)
        t.Attachment0=Instance.new("Attachment",root)
        t.Attachment0.CFrame=CFrame.Angles(0,math.pi/2,0)
        t.Torque=Vector3.xAxis*f.Force.Y
        walk()
        steps(6)
        assert((root.Position-v(1.6,8,0)).Magnitude<.001,tostring(root.Position))
        assert(root.AssemblyAngularVelocity.Magnitude<.001)
        t.Enabled=false
        steps(3)
        assert(root.AssemblyAngularVelocity.Magnitude>1)
    "#);
}

#[test]
fn mirrored_angled_thrusters_walk_only_when_yaw_also_balances() {
    for yaw in [0, 20] {
        run(&format!(r#"
            workspace.Gravity=100
            root.CFrame=CFrame.new(0,8,0)
            for _,sign in ipairs({{-1,1}}) do
                local f=Instance.new("VectorForce",root)
                f.Attachment0=Instance.new("Attachment",root)
                f.Attachment0.Position=v(sign,1,0)
                -- The rig turns toward its walk direction; the thrust axes
                -- must turn with the lever arms to stay balanced.
                f.RelativeTo=Enum.ActuatorRelativeTo.Attachment0
                f.Force=v(-30*sign,50,{yaw}*sign)*root.AssemblyMass
            end
            walk()
            steps(6)
            if {yaw}==0 then
                assert((root.Position-v(1.6,8,0)).Magnitude<.001,tostring(root.Position))
                assert(root.AssemblyAngularVelocity.Magnitude<.001,tostring(root.AssemblyAngularVelocity))
            else
                assert(math.abs(root.AssemblyAngularVelocity.Y)>1,tostring(root.AssemblyAngularVelocity))
            end
        "#));
    }
}

#[test]
fn balanced_vertical_thrusters_preserve_walking_until_one_cuts_out() {
    run(r#"
        workspace.Gravity=100
        root.CFrame=CFrame.new(0,8,0)
        local left=Instance.new("VectorForce",root)
        left.Attachment0=Instance.new("Attachment",root)
        left.Attachment0.Position=v(-2,0,-1)
        left.Force=Vector3.yAxis*root.AssemblyMass*40
        local right=Instance.new("BodyThrust",root)
        right.Location=v(1,0,.5)
        right.Force=Vector3.yAxis*root.AssemblyMass*80
        walk()
        steps(6)
        assert((root.Position-v(1.6,8.1,0)).Magnitude<.001,tostring(root.Position))
        assert(root.AssemblyAngularVelocity.Magnitude<.001)
        left.Enabled=false
        steps(3)
        assert(root.AssemblyAngularVelocity.Magnitude>1)
    "#);
}

#[test]
fn attachment_force_through_mass_center_preserves_walking_but_offset_spins() {
    for offset in [0,1] {
        run(&format!(r#"
            workspace.Gravity=100
            root.CFrame=CFrame.new(0,8,0)
            local a=Instance.new("Attachment",root)
            a.Position=v({offset},2,0)
            local f=Instance.new("VectorForce",root)
            f.Attachment0=a
            f.RelativeTo=Enum.ActuatorRelativeTo.World
            f.Force=Vector3.yAxis*root.AssemblyMass*100
            walk()
            steps(6)
            if {offset}==0 then
                assert((root.Position-v(1.6,8,0)).Magnitude<.001,tostring(root.Position))
                assert(root.AssemblyAngularVelocity.Magnitude<.001)
            else
                assert(root.AssemblyAngularVelocity.Magnitude>1)
            end
        "#));
    }
}

#[test]
fn centered_attachment_lift_tracks_rotation_while_walking() {
    for reference in [false, true] {
        run(&format!(r#"
            workspace.Gravity=100
            root.CFrame=CFrame.new(0,8,0)
            local f=Instance.new("VectorForce",root)
            f.Attachment0=Instance.new("Attachment",root)
            f.ApplyAtCenterOfMass=true
            local axis=f.Attachment0
            if {reference} then
                axis=Instance.new("Attachment",block(50,3,0,1,1,1))
                f.Attachment1=axis
                f.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
            end
            axis.CFrame=CFrame.Angles(0,0,math.pi/2)
            f.Force=Vector3.xAxis*root.AssemblyMass*100
            walk()
            steps(6)
            assert((root.Position-v(1.6,8,0)).Magnitude<.001,tostring(root.Position))
            axis.CFrame=CFrame.Angles(0,0,-math.pi/2)
            steps(6)
            assert((root.Position-v(3.2,7,0)).Magnitude<.001,tostring(root.Position))
            assert((root.AssemblyLinearVelocity-v(16,-20,0)).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
        "#));
    }
}

#[test]
fn centered_vertical_forces_preserve_walking_and_integrate_net_weight() {
    for legacy in [false, true] {
        run(&format!(r#"
            workspace.Gravity=100
            root.CFrame=CFrame.new(0,4,0)
            local f
            if {legacy} then
                f=Instance.new("BodyForce",root)
            else
                f=Instance.new("VectorForce",root)
                f.Attachment0=Instance.new("Attachment",root)
                f.RelativeTo=Enum.ActuatorRelativeTo.World
                f.ApplyAtCenterOfMass=true
            end
            local weight=Vector3.yAxis*root.AssemblyMass*100
            f.Force=weight*.5
            walk()
            steps(6)
            assert((root.Position-v(1.6,3.75,0)).Magnitude<.001,tostring(root.Position))
            assert((root.AssemblyLinearVelocity-v(16,-5,0)).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
            steps(8)
            assert(math.abs(root.Position.Y-3)<.001,tostring(root.Position))
            local extra=Instance.new("BodyForce",root)
            extra.Force=weight
            steps(6)
            assert(math.abs(root.Position.Y-3.25)<.001,tostring(root.Position))
            assert((root.AssemblyLinearVelocity-v(16,5,0)).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
            extra:Destroy()
            f:Destroy()
            steps(12)
            assert(math.abs(root.Position.Y-3)<.001,tostring(root.Position))
        "#));
    }
}

#[test]
fn submerged_vertical_drives_spend_force_on_motion_not_weight() {
    for legacy in [false, true] {
        run(&format!(r#"
            workspace.Gravity=240
            workspace.Terrain:FillBlock(CFrame.new(0,12,0),v(64,16,64),Enum.Material.Water)
            root.CFrame=CFrame.new(0,10,0)
            local drive
            if {legacy} then
                drive=Instance.new("BodyVelocity",root)
                drive.P=10000*root.AssemblyMass
                drive.MaxForce=Vector3.yAxis*120*root.AssemblyMass
                drive.Velocity=Vector3.yAxis*9
            else
                drive=Instance.new("LinearVelocity",root)
                drive.Attachment0=Instance.new("Attachment",root)
                drive.RelativeTo=Enum.ActuatorRelativeTo.World
                drive.VelocityConstraintMode=Enum.VelocityConstraintMode.Line
                drive.LineDirection=Vector3.yAxis
                drive.LineVelocity=9
                drive.ForceLimitsEnabled=true
                drive.MaxForce=120*root.AssemblyMass
            end
            walk()
            steps(12)
            local expected=v(2.8,10+9*(.2-.075/2),0)
            assert((root.Position-expected).Magnitude<.001,tostring(root.Position))
            assert((root.AssemblyLinearVelocity-v(14,9,0)).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
            assert(h:GetState()==Enum.HumanoidStateType.Swimming)
            workspace.Terrain:Clear()
            steps(1)
            assert(math.abs(root.AssemblyLinearVelocity.Y-7)<.001,tostring(root.AssemblyLinearVelocity))
        "#));
    }
}

#[test]
fn line_drive_preserves_dry_walking_and_swimming_across_water_edges() {
    run(r#"
        workspace.Terrain:FillBlock(CFrame.new(12,4,0),v(16,8,64),Enum.Material.Water)
        local d=Instance.new("LinearVelocity",root)
        d.Attachment0=Instance.new("Attachment",root)
        d.RelativeTo=Enum.ActuatorRelativeTo.World
        d.VelocityConstraintMode=Enum.VelocityConstraintMode.Line
        d.LineDirection=Vector3.xAxis
        d.LineVelocity=60
        d.ForceLimitsEnabled=false
        h:Move(Vector3.zAxis,false)
        local function check(x,z,swimming)
            assert(math.abs(root.Position.X-x)<.001,tostring(root.Position))
            assert(math.abs(root.Position.Y-3)<.001,tostring(root.Position))
            assert((root.AssemblyLinearVelocity-v(60,0,z)).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
            assert((h:GetState()==Enum.HumanoidStateType.Swimming)==swimming,tostring(h:GetState()))
        end
        steps(2)
        check(2,16,false)
        steps(8)
        check(10,14,true)
        steps(14)
        check(24,16,false)
    "#);
}

#[test]
fn legacy_body_velocity_keeps_walking_and_integrates_proportional_force() {
    for low_gain in [false, true] {
        run(&format!(r#"
            workspace.Gravity=100
            root.CFrame=CFrame.new(0,4,0)
            local drive=Instance.new("BodyVelocity",root)
            drive.Velocity=v(12,100,100)
            drive.P=({low_gain} and 6 or 10000)*root.AssemblyMass
            drive.MaxForce=v(120,0,0)*root.AssemblyMass
            h:Move(Vector3.zAxis,false)
            local x,speed=0,0
            for i=1,12 do
                local nextSpeed=if {low_gain} then speed+.1*(12-speed) else math.min(12,speed+2)
                x+=(speed+nextSpeed)/120
                speed=nextSpeed
                steps(1)
            end
            assert((root.Position-v(x,3,3.2)).Magnitude<.001,tostring(root.Position))
            assert((root.AssemblyLinearVelocity-v(speed,0,16)).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
            drive:Destroy()
            steps(1)
            assert((root.AssemblyLinearVelocity-v(0,0,16)).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
        "#));
    }
}

#[test]
fn multiple_character_drives_release_independent_axes_on_removal() {
    for reverse in [false, true] {
        run(&format!(r#"
            workspace.Gravity=100
            root.CFrame=CFrame.new(0,4,0)
            local function line(axis,speed,cap)
                local d=Instance.new("LinearVelocity",root)
                d.Attachment0=Instance.new("Attachment",root)
                d.RelativeTo=Enum.ActuatorRelativeTo.World
                d.VelocityConstraintMode=Enum.VelocityConstraintMode.Line
                d.LineDirection=axis
                d.LineVelocity=speed
                d.ForceLimitsEnabled=true
                d.MaxForce=cap*root.AssemblyMass
                return d
            end
            local x,z
            if {reverse} then z=line(Vector3.zAxis,8,80) end
            x=line(Vector3.xAxis,6,120)
            if not z then z=line(Vector3.zAxis,8,80) end
            h:Move(-Vector3.zAxis,false)
            steps(12)
            assert((root.Position-v(1.05,3,1.2)).Magnitude<.001,tostring(root.Position))
            assert((root.AssemblyLinearVelocity-v(6,0,8)).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
            z:Destroy()
            steps(3)
            assert((root.AssemblyLinearVelocity-v(6,0,-16)).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
            x:Destroy()
            steps(3)
            assert((root.AssemblyLinearVelocity-v(0,0,-16)).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
        "#));
    }
}

#[test]
fn two_way_drive_shares_impulse_without_overriding_walking() {
    for depth in [1, 2] {
        for vector in [false, true] {
            run(&format!(r#"
                workspace.Gravity=0
                h.AutoRotate=false
                local support=block(40,20,0,2,2,{depth})
                support.Anchored=false
                local d=Instance.new("LinearVelocity",root)
                d.Attachment0=Instance.new("Attachment",root)
                d.Attachment1=Instance.new("Attachment",support)
                d.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
                d.ReactionForceEnabled=true
                d.ForceLimitsEnabled=true
                d.MaxForce=120*root.AssemblyMass
                if {vector} then
                    d.VelocityConstraintMode=Enum.VelocityConstraintMode.Vector
                    d.VectorVelocity=v(9,0,12)
                    h:Move(Vector3.zero,false)
                else
                    d.VelocityConstraintMode=Enum.VelocityConstraintMode.Line
                    d.LineDirection=Vector3.xAxis
                    d.LineVelocity=15
                    h:Move(Vector3.zAxis,false)
                end
                local axis=if {vector} then v(.6,0,.8) else Vector3.xAxis
                local free=if {vector} then Vector3.zero else Vector3.zAxis*16
                local mass=root.AssemblyMass
                local other=support.AssemblyMass
                local speed=15*other/(mass+other)
                steps(12)
                local u=root.AssemblyLinearVelocity-free
                local w=support.AssemblyLinearVelocity
                assert((u-w-axis*15).Magnitude<.001,tostring(u-w))
                assert((u*mass+w*other).Magnitude<.001,tostring(u*mass+w*other))
                local goal=v(0,3,0)+axis*speed*(.2-speed/240)+free*.2
                assert((root.Position-goal).Magnitude<.001,tostring(root.Position))
            "#));
        }
    }
}

#[test]
fn reference_drive_tracks_support_velocity_and_attachment_rotation() {
    for anchored in [true, false] {
        run(&format!(r#"
            workspace.Gravity=0
            h.AutoRotate=false
            local support=block(40,20,0,2,2,2)
            support.Anchored={anchored}
            local d=Instance.new("LinearVelocity",root)
            d.Attachment0=Instance.new("Attachment",root)
            d.Attachment1=Instance.new("Attachment",support)
            d.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
            d.ReactionForceEnabled={anchored}
            d.VelocityConstraintMode=Enum.VelocityConstraintMode.Line
            d.LineDirection=Vector3.xAxis
            d.LineVelocity=7
            d.ForceLimitsEnabled=true
            d.MaxForce=120*root.AssemblyMass
            for _,yaw in {{0,math.pi/2}} do
                d.Attachment1.CFrame=CFrame.Angles(0,yaw,0)
                local axis=d.Attachment1.WorldCFrame.RightVector
                local free=v(-axis.Z,0,axis.X)
                support.AssemblyLinearVelocity=axis*5+free*3
                root.CFrame=CFrame.new(0,3,0)
                root.AssemblyLinearVelocity=Vector3.zero
                h:Move(free,false)
                steps(12)
                local goal=v(0,3,0)+axis*1.8+free*3.2
                assert((root.Position-goal).Magnitude<.001,tostring(root.Position))
                assert((root.AssemblyLinearVelocity-axis*12-free*16).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
                assert((support.AssemblyLinearVelocity-axis*5-free*3).Magnitude<.001)
            end
        "#));
    }
}

#[test]
fn attachment_drive_rotates_powered_and_free_axes_with_character() {
    for vector in [false, true] {
        run(&format!(r#"
            h.AutoRotate=false
            local a=Instance.new("Attachment",root)
            a.CFrame=CFrame.Angles(0,-math.pi/2,0)
            local d=Instance.new("LinearVelocity",root)
            d.Attachment0=a
            d.RelativeTo=Enum.ActuatorRelativeTo.Attachment0
            d.ForceLimitsEnabled=true
            if {vector} then
                d.VelocityConstraintMode=Enum.VelocityConstraintMode.Vector
                d.ForceLimitMode=Enum.ForceLimitMode.PerAxis
                d.VectorVelocity=v(12,50,50)
                d.MaxAxesForce=v(120,0,0)*root.AssemblyMass
            else
                d.VelocityConstraintMode=Enum.VelocityConstraintMode.Line
                d.LineDirection=Vector3.xAxis
                d.LineVelocity=12
                d.MaxForce=120*root.AssemblyMass
            end
            for _,yaw in {{0,math.pi/2,math.pi}} do
                root.CFrame=CFrame.new(0,3,0)*CFrame.Angles(0,yaw,0)
                root.AssemblyLinearVelocity=Vector3.zero
                local axis=a.WorldCFrame.RightVector
                local free=v(-axis.Z,0,axis.X)
                h:Move(free,false)
                steps(12)
                local goal=v(0,3,0)+axis*1.8+free*3.2
                assert((root.Position-goal).Magnitude<.001,tostring(root.Position))
                assert((root.AssemblyLinearVelocity-axis*12-free*16).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
            end
        "#));
    }
}

#[test]
fn world_vector_drives_only_powered_axes_on_a_character() {
    for (caps, position, velocity) in [
        ("120,0,0", "1.05,3,3.2", "6,0,16"),
        ("120,0,80", "1.05,3,1.2", "6,0,8"),
        ("120,200,0", "1.05,5.5,3.2", "6,10,16"),
        ("120,200,80", "1.05,5.5,1.2", "6,10,8"),
    ] {
        run(&format!(r#"
            workspace.Gravity=100
            root.CFrame=CFrame.new(0,4,0)
            local drive=Instance.new("LinearVelocity",root)
            drive.Attachment0=Instance.new("Attachment",root)
            drive.RelativeTo=Enum.ActuatorRelativeTo.World
            drive.VelocityConstraintMode=Enum.VelocityConstraintMode.Vector
            drive.VectorVelocity=v(6,10,8)
            drive.ForceLimitsEnabled=true
            drive.ForceLimitMode=Enum.ForceLimitMode.PerAxis
            drive.MaxAxesForce=v({caps})*root.AssemblyMass
            h:Move(Vector3.zAxis,false)
            steps(12)
            assert((root.Position-v({position})).Magnitude<.001,tostring(root.Position))
            assert((root.AssemblyLinearVelocity-v({velocity})).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
        "#));
    }
}

#[test]
fn world_vector_drive_spends_one_force_budget_against_gravity() {
    run(r#"
        workspace.Gravity=100
        root.CFrame=CFrame.new(0,10,0)
        local drive=Instance.new("LinearVelocity",root)
        drive.Attachment0=Instance.new("Attachment",root)
        drive.RelativeTo=Enum.ActuatorRelativeTo.World
        drive.VelocityConstraintMode=Enum.VelocityConstraintMode.Vector
        drive.VectorVelocity=v(6,10,8)
        drive.ForceLimitsEnabled=true
        drive.ForceLimitMode=Enum.ForceLimitMode.Magnitude
        drive.MaxForce=v(60,200,80).Magnitude*root.AssemblyMass
        h:Move(Vector3.zAxis,false)
        steps(12)
        assert((root.Position-v(.9,11.5,1.2)).Magnitude<.001,tostring(root.Position))
        assert((root.AssemblyLinearVelocity-drive.VectorVelocity).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
    "#);
}

#[test]
fn world_plane_preserves_free_motion_and_respects_force_budgets() {
    for vertical in [false, true] {
        for separate in [false, true] {
            run(&format!(r#"
                workspace.Gravity=if {vertical} then 0 else 100
                root.CFrame=CFrame.new(0,4,0)
                local drive=Instance.new("LinearVelocity",root)
                drive.Attachment0=Instance.new("Attachment",root)
                drive.RelativeTo=Enum.ActuatorRelativeTo.World
                drive.VelocityConstraintMode=Enum.VelocityConstraintMode.Plane
                drive.PrimaryTangentAxis=Vector3.xAxis
                drive.SecondaryTangentAxis=if {vertical} then Vector3.yAxis else Vector3.zAxis
                drive.PlaneVelocity=Vector2.new(6,8)
                drive.ForceLimitsEnabled=true
                drive.MaxForce=100*root.AssemblyMass
                if {separate} then
                    drive.ForceLimitMode=Enum.ForceLimitMode.PerAxis
                    drive.MaxPlanarAxesForce=Vector2.new(120,80)*root.AssemblyMass
                end
                h:Move(Vector3.zAxis,false)
                steps(12)
                local x=if {separate} then 1.05 else .9
                local goal=if {vertical} then v(x,5.2,3.2) else v(x,3,1.2)
                local speed=if {vertical} then v(6,8,16) else v(6,0,8)
                assert((root.Position-goal).Magnitude<.001,tostring(root.Position))
                assert((root.AssemblyLinearVelocity-speed).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
            "#));
        }
    }
}

#[test]
fn world_line_preserves_cross_axis_walking_and_floor_height() {
    for limited in [false, true] {
        for diagonal in [false, true] {
            run(&format!(r#"
                local axis=if {diagonal} then v(3,0,4).Unit else Vector3.xAxis
                local across=v(-axis.Z,0,axis.X)
                local drive=Instance.new("LinearVelocity",root)
                drive.Attachment0=Instance.new("Attachment",root)
                drive.RelativeTo=Enum.ActuatorRelativeTo.World
                drive.VelocityConstraintMode=Enum.VelocityConstraintMode.Line
                drive.LineDirection=axis
                drive.LineVelocity=12
                drive.ForceLimitsEnabled={limited}
                drive.MaxForce=120*root.AssemblyMass
                h:Move(across,false)
                steps(12)
                local distance=if {limited} then 1.8 else 2.4
                local goal=v(0,3,0)+axis*distance+across*3.2
                assert((root.Position-goal).Magnitude<.001,tostring(root.Position))
                assert((root.AssemblyLinearVelocity-axis*12-across*16).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
            "#));
        }
    }
}

#[test]
fn vertical_drive_hovers_walks_and_lands_on_a_belt() {
    for limited in [false, true] {
        run(&format!(r#"
            workspace.Gravity=120
            local belt=block(0,9.5,0,80,1,80)
            belt.AssemblyLinearVelocity=v(0,0,6)
            root.CFrame=CFrame.new(0,15,0)
            local drive=Instance.new("LinearVelocity",root)
            drive.Attachment0=Instance.new("Attachment",root)
            drive.RelativeTo=Enum.ActuatorRelativeTo.World
            drive.VelocityConstraintMode=Enum.VelocityConstraintMode.Line
            drive.LineDirection=-Vector3.yAxis
            drive.LineVelocity=0
            drive.ForceLimitsEnabled={limited}
            drive.MaxForce=2400*root.AssemblyMass
            walk()
            steps(6)
            assert((root.Position-v(1.6,15,0)).Magnitude<.001,tostring(root.Position))
            drive.LineVelocity=30
            steps(12)
            assert(belt.AssemblyLinearVelocity.Z==6,tostring(belt.AssemblyLinearVelocity))
            assert(math.abs(root.Position.Y-13)<.001,tostring(root.Position))
            assert((root.AssemblyLinearVelocity-v(16,0,6)).Magnitude<.001,tostring(root.AssemblyLinearVelocity))
            assert(h:GetState()==Enum.HumanoidStateType.Running,tostring(h:GetState()))
            drive.LineVelocity=-30
            steps(2)
            assert(root.Position.Y>13.5,tostring(root.Position))
            assert(math.abs(root.AssemblyLinearVelocity.Z-6)<.001,tostring(root.AssemblyLinearVelocity))
            drive:Destroy()
            steps(1)
            assert(math.abs(root.AssemblyLinearVelocity.Z-6)<.001,tostring(root.AssemblyLinearVelocity))
        "#));
    }
}

#[test]
fn vertical_lift_coasts_after_reaching_speed_in_either_direction() {
    for initial in [0, 60] {
        for n in [1, 2, 5] {
            run(&format!(r#"
                workspace.Gravity=600
                root.CFrame=CFrame.new(0,20,0)
                root.AssemblyLinearVelocity=v(0,{initial},0)
                local lift=Instance.new("LinearVelocity",root)
                lift.Attachment0=Instance.new("Attachment",root)
                lift.RelativeTo=Enum.ActuatorRelativeTo.World
                lift.VelocityConstraintMode=Enum.VelocityConstraintMode.Line
                lift.LineDirection=Vector3.yAxis
                lift.LineVelocity=30
                lift.ForceLimitsEnabled=true
                lift.MaxForce=({initial}==0 and 4200 or 3000)*root.AssemblyMass
                h:Move(Vector3.zero,false)
                for i=1,{n} do workspace:StepPhysics(1/(60*{n})) end
                local expected=20+({initial}+30)/240+30/120
                assert(math.abs(root.Position.Y-expected)<.0001,tostring(root.Position))
                assert(math.abs(root.AssemblyLinearVelocity.Y-30)<.001,tostring(root.AssemblyLinearVelocity))
            "#));
        }
    }
}

#[test]
fn moving_ceiling_measures_lift_speed_at_impact() {
    // Both trajectories reach the roof at 1/120 s. The roof is
    // free to fall, but only the character experiences the drive.
    for (initial, target, rise, speed) in [(0, 200, 0.125, 30), (90, 30, 0.625, 60)] {
        run_after(&format!(r#"
            workspace.Gravity=0
            local roof=block(0,22.1+{rise},0,10,.2,10)
            roof.Anchored=false
            roof.AssemblyLinearVelocity=v(3,0,0)
            root.CFrame=CFrame.new(0,20,0)
            root.AssemblyLinearVelocity=v(0,{initial},0)
            local lift=Instance.new("LinearVelocity",root)
            lift.Attachment0=Instance.new("Attachment",root)
            lift.RelativeTo=Enum.ActuatorRelativeTo.World
            lift.VelocityConstraintMode=Enum.VelocityConstraintMode.Line
            lift.LineDirection=Vector3.yAxis
            lift.LineVelocity={target}
            lift.ForceLimitsEnabled=true
            lift.MaxForce=3600*root.AssemblyMass
            h:Move(Vector3.zero,false)
            root:BindToCollisionSummaries(function(rows)
                for _,p in rows do if p.Part1==roof then impact=impact or p end end
            end)
            steps(1)
        "#),&format!(r#"
            assert(impact,"missing lift impact")
            assert(math.abs(impact.Time-1/120)<.00001,tostring(impact.Time))
            assert(math.abs(impact.Point.Y-(22+{rise}))<.001,tostring(impact.Point))
            assert(math.abs(impact.RelativeVelocity.Y+{speed})<.01,tostring(impact.RelativeVelocity))
        "#));
    }
}

#[test]
fn moving_ceiling_reports_contact_before_the_jump_slows() {
    run_after(r#"
        workspace.Gravity=3600
        local roof=block(0,23.1,0,10,.2,10)
        roof.Anchored=false
        local drive=Instance.new("BodyVelocity",roof)
        drive.MaxForce=v(1e9,1e9,1e9)
        drive.P=1e9
        drive.Velocity=v(0,10,0)
        roof.AssemblyLinearVelocity=drive.Velocity
        root.CFrame=CFrame.new(0,20,0)
        root.AssemblyLinearVelocity=v(0,120,0)
        h:Move(Vector3.zero,false)
        root:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==roof then impact=impact or p end end
        end)
        steps(1)
    "#,r#"
        assert(impact,"missing rising roof report")
        local t=1/90
        assert(math.abs(impact.Time-t)<.00001,tostring(impact.Time))
        assert(math.abs(impact.Point.Y-(23+10*t))<.001,tostring(impact.Point))
        assert(math.abs(impact.RelativeVelocity.Y+70)<.01,tostring(impact.RelativeVelocity))
    "#);
}

#[test]
fn moving_ceiling_catches_a_jump_between_clear_endpoints() {
    run_after(r#"
        workspace.Gravity=3600
        local roof=block(0,22.2,0,10,.2,10)
        roof.Anchored=false
        local drive=Instance.new("BodyVelocity",roof)
        drive.MaxForce=v(1e9,1e9,1e9)
        drive.P=1e9
        drive.Velocity=v(6,0,0)
        roof.AssemblyLinearVelocity=drive.Velocity
        root.CFrame=CFrame.new(0,20,0)
        root.AssemblyLinearVelocity=v(0,30,0)
        h:Move(Vector3.zero,false)
        root:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==roof then impact=impact or p end end
        end)
        steps(1)
        after=root.AssemblyLinearVelocity.Y
    "#,r#"
        assert(impact,"missing roof report")
        local speed=math.sqrt(30^2-2*3600*.1)
        assert(math.abs(impact.Time-(30-speed)/3600)<.00001,tostring(impact.Time))
        assert(math.abs(impact.Point.Y-22.1)<.001,tostring(impact.Point))
        assert(math.abs(impact.RelativeVelocity.Y+speed)<.01,tostring(impact.RelativeVelocity))
        assert(impact.Normal.Y<-.99 and after < -30,tostring(after))
    "#);
}

#[test]
fn fixed_ceiling_report_uses_sphere_impact_point_time_and_jump_velocity() {
    run_after(r#"
        workspace.Gravity=0
        local roof=block(0,6.25,0,8,.5,8)
        roof.CanTouch=false
        roof.AssemblyLinearVelocity=v(3,0,0)
        root:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==roof then first=first or p end end
        end)
        roof:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==root then second=second or p end end
        end)
        h.JumpPower=180
        h.UseJumpPower=true
        h.Jump=true
        steps(1)
    "#,r#"
        assert(first and second,"missing roof report")
        assert(math.abs(first.Time-1/180)<.00001,tostring(first.Time))
        assert(first.Area==0 and first.Point==second.Point)
        assert((first.Point-Vector3.new(0,6,0)).Magnitude<.001,tostring(first.Point))
        assert(first.Normal.Y<-.99 and second.Normal.Y>.99)
        assert((first.RelativeVelocity-Vector3.new(3,-180,0)).Magnitude<.001,tostring(first.RelativeVelocity))
        assert(second.RelativeVelocity==-first.RelativeVelocity)
    "#);
}

#[test]
fn moving_bank_lands_on_the_highest_supported_corner() {
    for angle in [20, -20] {
        run_after(&format!(r#"
            workspace.Gravity=0
            local bank=block(.9,20,0,.3,.2,8)
            bank.CFrame=bank.CFrame*CFrame.Angles(math.rad({angle}),0,0)
            bank.Anchored=false
            bank.AssemblyLinearVelocity=v(0,12,0)
            local n=bank.CFrame.UpVector
            local z=math.sign(n.Z)*-.45
            local y=20+(.1-z*n.Z)/n.Y
            expectedTime=(22-y)/282
            expectedPoint=v(.9,y+12*expectedTime,z)
            root.CFrame=CFrame.new(0,25,0)
            root.AssemblyLinearVelocity=v(0,-270,0)
            h:Move(Vector3.zero,false)
            root:BindToCollisionSummaries(function(rows)
                for _,p in rows do if p.Part1==bank then first=first or p end end
            end)
            steps(1)
            clearance=root.Position.Y-bank.Position.Y-(y-20)
        "#),r#"
            assert(first,"missed moving edge")
            assert((first.Point-expectedPoint).Magnitude<.001,tostring(first.Point).." vs "..tostring(expectedPoint))
            assert(math.abs(first.Time-expectedTime)<.00001,tostring(first.Time))
            assert(math.abs(clearance-3)<.001,tostring(clearance))
        "#);
    }
}

#[test]
fn landing_summary_follows_a_tilted_moving_deck_surface() {
    for speed in [3, -180, 180] {
        run_after(&format!(r#"
        workspace.Gravity=0
        speed={speed}
        local deck=block(0,20,0,20,.2,10)
        deck.CFrame=deck.CFrame*CFrame.Angles(0,0,math.rad(20))
        normal=deck.CFrame.UpVector
        deck.Anchored=false
        deck.AssemblyLinearVelocity=v(speed,30,0)
        root.CFrame=CFrame.new(0,25,0)
        root.AssemblyLinearVelocity=v(0,-270,0)
        h:Move(Vector3.zero,false)
        deck:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==root then landing=landing or p end end
        end)
        root:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==deck then reaction=reaction or p end end
        end)
        steps(1)
    "#),r#"
        assert(landing and reaction,"missing landing")
        assert((landing.Normal+normal).Magnitude<.001,tostring(landing.Normal))
        local center=Vector3.new(0,20,0)+Vector3.new(speed,30,0)*landing.Time
        assert(math.abs((landing.Point-center):Dot(normal)-.1)<.001,tostring(landing.Point))
        assert(math.abs(landing.Point.Y-(22-270*landing.Time))<.001,tostring(landing.Time))
        assert(math.abs(landing.Point.X)<.0001,tostring(landing.Point))
        assert((landing.RelativeVelocity-Vector3.new(-speed,-300,0)).Magnitude<.001,tostring(landing.RelativeVelocity))
        assert(landing.Normal==-reaction.Normal and landing.Point==reaction.Point)
        assert(landing.RelativeVelocity==-reaction.RelativeVelocity)
        "#);
    }
}

#[test]
fn landing_summary_catches_a_deck_after_relative_motion_reverses() {
    run_after(r#"
        workspace.Gravity=3600
        local deck=block(0,20,0,20,.2,10)
        deck.Anchored=false
        local drive=Instance.new("BodyVelocity",deck)
        drive.MaxForce=v(1e9,1e9,1e9)
        drive.P=1e9
        drive.Velocity=v(6,-10,0)
        deck.AssemblyLinearVelocity=drive.Velocity
        root.CFrame=CFrame.new(0,23.3,0)
        h:Move(Vector3.zero,false)
        root:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==deck then landing=landing or p end end
        end)
        steps(1)
    "#,r#"
        assert(landing,"missing landing")
        local t=(10+math.sqrt(100+7200*.2))/3600
        assert(math.abs(landing.Time-t)<.000001,tostring(landing.Time))
        assert(math.abs(landing.RelativeVelocity.Y-(3600*t-10))<.001,tostring(landing.RelativeVelocity))
        assert(math.abs(landing.Point.Y-20.1+10*t)<.001,tostring(landing.Point))
    "#);
}

#[test]
fn landing_summary_preserves_relative_speed_under_shared_gravity() {
    // A third body forces height sorting. The faster fall puts the
    // rider's root below the deck at frame end, reversing pair order.
    for speed in [180, 360] {
        run_after(&format!(r#"
        workspace.Gravity=3600
        block(50,10,0,2,2,2).Anchored=false
        local deck=block(0,20,0,20,.2,10)
        deck.Anchored=false
        deck.AssemblyLinearVelocity=v(0,-30,0)
        root.CFrame=CFrame.new(0,25,0)
        closing={speed}
        root.AssemblyLinearVelocity=v(0,-30-closing,0)
        h:Move(Vector3.zero,false)
        deck:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==root then landing=landing or p end end
        end)
        root:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==deck then reaction=reaction or p end end
        end)
        steps(1)
    "#),r#"
        assert(landing and reaction,"missing landing")
        local t=1.9/closing
        assert(math.abs(landing.RelativeVelocity.Y+closing)<.001,tostring(landing.RelativeVelocity))
        assert(math.abs(landing.Time-t)<.000001,tostring(landing.Time))
        assert(math.abs(landing.Point.Y-(20.1-30*t-1800*t*t))<.001,tostring(landing.Point))
        assert(landing.Point==reaction.Point and landing.Time==reaction.Time)
        assert(landing.RelativeVelocity==-reaction.RelativeVelocity)
    "#);
    }
}

#[test]
fn landing_summary_samples_accelerating_rider_at_touchdown() {
    run_after(r#"
        workspace.Gravity=360
        local deck=block(0,20,0,20,.2,10)
        deck.Anchored=false
        local drive=Instance.new("BodyVelocity",deck)
        drive.MaxForce=v(1e9,1e9,1e9)
        drive.P=1e9
        drive.Velocity=v(0,30,0)
        deck.AssemblyLinearVelocity=drive.Velocity
        root.CFrame=CFrame.new(0,25,0)
        root.AssemblyLinearVelocity=v(0,-270,0)
        h:Move(Vector3.zero,false)
        deck:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==root then landing=landing or p end end
        end)
        steps(1)
    "#,r#"
        assert(landing,"missing landing")
        local t=3.8/(300+math.sqrt(300^2+720*1.9))
        assert(math.abs(landing.RelativeVelocity.Y+300+360*t)<.001,tostring(landing.RelativeVelocity))
        assert(math.abs(landing.Time-t)<.000001,tostring(landing.Time))
        assert(math.abs(landing.Point.Y-20.1-30*t)<.001,tostring(landing.Point))
    "#);
}

#[test]
fn landing_summary_uses_the_moving_deck_at_contact_not_frame_end() {
    run_after(r#"
        workspace.Gravity=0
        local deck=block(0,20,0,20,.2,10)
        deck.Anchored=false
        deck.AssemblyLinearVelocity=v(0,30,0)
        root.CFrame=CFrame.new(0,25,0)
        root.AssemblyLinearVelocity=v(0,-270,0)
        h:Move(Vector3.zero,false)
        deck:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==root then landing=landing or p end end
        end)
        steps(1)
    "#,r#"
        assert(landing,"missing landing")
        local t=1.9/300
        assert(math.abs(landing.Time-t)<.00001,tostring(landing.Time))
        assert(math.abs(landing.Point.Y-20.1-30*t)<.001,tostring(landing.Point))
        assert(landing.Normal.Y<-.99 and landing.RelativeVelocity.Y==-300)
    "#);
}

#[test]
fn driven_side_panel_meets_the_capsule_at_the_jump_apex() {
    run_after(r#"
        workspace.Gravity=3600
        local panel=block(-4,21.35,0,.1,.1,8)
        panel.Anchored=false
        local drive=Instance.new("BodyVelocity",panel)
        drive.MaxForce=v(1e9,1e9,1e9)
        drive.P=1e9
        drive.Velocity=v(384,0,0)
        panel.AssemblyLinearVelocity=drive.Velocity
        root.CFrame=CFrame.new(0,20,0)
        root.AssemblyLinearVelocity=v(0,30,0)
        h:Move(Vector3.zero,false)
        root:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==panel then impact=impact or p end end
        end)
        steps(1)
        spin=panel.AssemblyAngularVelocity
    "#,r#"
        assert(impact,"missing panel at apex")
        assert(math.abs(impact.Time-1/120)<.000001,tostring(impact.Time))
        assert(impact.Normal.X>.99,tostring(impact.Normal))
        assert((impact.Point-Vector3.new(-.75,21.35,0)).Magnitude<.001,tostring(impact.Point))
        assert((impact.RelativeVelocity-Vector3.new(384,0,0)).Magnitude<.001,tostring(impact.RelativeVelocity))
        assert(spin.Magnitude<.001,tostring(spin))
    "#);
}

#[test]
fn falling_side_panel_keeps_the_contact_centered_during_free_fall() {
    run_after(r#"
        workspace.Gravity=3600
        local panel=block(-4,20,0,.1,5,8)
        panel.Anchored=false
        panel.AssemblyLinearVelocity=v(480,-30,0)
        root.CFrame=CFrame.new(0,20,0)
        root.AssemblyLinearVelocity=v(0,-30,0)
        h:Move(Vector3.zero,false)
        root:BindToCollisionSummaries(function(rows)
            for _,p in rows do if p.Part1==panel then impact=impact or p end end
        end)
        steps(1)
        spin=panel.AssemblyAngularVelocity
    "#,r#"
        assert(impact,"missing falling side panel")
        local t=3.2/480
        assert(math.abs(impact.Time-t)<.000001,tostring(impact.Time))
        assert(impact.Normal.X>.99 and math.abs(impact.Point.X+.75)<.001)
        assert(math.abs(impact.Point.Y-(20-30*t-1800*t*t))<.001,tostring(impact.Point))
        assert((impact.RelativeVelocity-Vector3.new(480,0,0)).Magnitude<.001,tostring(impact.RelativeVelocity))
        assert(spin.Magnitude<.001,tostring(spin))
    "#);
}

#[test]
fn swept_character_summaries_use_hit_member_time_and_preimpact_motion() {
    for side in [false,true] {
        run_after(&format!(r#"
            workspace.Gravity=0
            sideways={side}
            local panel=if sideways then block(-4,3,0,.1,5,8) else block(0,7,0,6,.1,6)
            local frame=block(0,10,10,1,1,1)
            frame.RootPriority=100
            frame.Anchored=false
            panel.Anchored=false
            panel.CanTouch=false
            local link=Instance.new("WeldConstraint",frame)
            link.Part0,link.Part1=frame,panel
            incoming=if sideways then v(480,0,0) else v(0,-240,0)
            frame.AssemblyLinearVelocity=incoming
            h:Move(Vector3.zero,false)
            root:BindToCollisionSummaries(function(rows)
                for _,p in rows do if p.Part1==panel then impact=impact or p end end
            end)
            panel:BindToCollisionSummaries(function(rows)
                for _,p in rows do if p.Part1==root then reaction=reaction or p end end
            end)
            steps(1)
            assert(not table.find(root:GetTouchingParts(),panel))
        "#),r#"
            assert(impact and reaction,"missing reciprocal report")
            assert(impact.Part0==reaction.Part1 and impact.Part1==reaction.Part0)
            assert(impact.Point==reaction.Point and impact.Normal==-reaction.Normal)
            assert(impact.RelativeVelocity==incoming and reaction.RelativeVelocity==-incoming)
            assert(impact.Time==reaction.Time and impact.Area==0)
            local t=if sideways then 3.2/480 else 1.95/240
            assert(math.abs(impact.Time-t)<.00001,tostring(impact.Time))
            if sideways then
                assert(math.abs(impact.Point.X+.75)<.001 and impact.Normal.X>.99)
            else
                assert(math.abs(impact.Point.Y-5)<.001 and impact.Normal.Y<-.99)
            end
        "#);
    }
}

#[test]
fn single_and_split_panels_drive_a_walker_along_an_oblique_head_beam() {
    for (angle, count) in [(-45,1), (30,1), (60,1), (-45,2), (30,2), (60,3)] {
        run(&format!(r#"
            workspace.Gravity=0
            root.CFrame=CFrame.new(0,53,0)
            local theta=math.rad({angle})
            local beam=block(0,54.25,0,.2,.25,6)
            beam.CFrame=CFrame.new(.02,54.25,0)*CFrame.Angles(0,theta,0)*CFrame.new(.85,0,0)
            local panels={{}}
            local m,M=0,root.AssemblyMass
            for i=1,{count} do
                local panel=block(-3,53+(i-1)*.375,0,.2,.25,16/{count})
                panel.Anchored=false
                panel.AssemblyLinearVelocity=v(150,0,0)
                m+=panel.AssemblyMass
                panels[i]=panel
            end
            h:Move(Vector3.zero,false)
            local s,c=math.sin(theta),math.cos(theta)
            local speed=150*m/(M+m)
            local remaining=.35/150-.02/speed
            local tangent=150*m*s/(M+m*s*s)
            local vx,vz=tangent*s,tangent*c
            steps(1)
            local function check(value,target)
                assert(math.abs(value-target)<.001,tostring(value).." expected "..target)
            end
            check(root.Position.Z,vz*remaining)
            check(root.Position.X,.02+vx*remaining)
            check(root.AssemblyLinearVelocity.X,vx)
            check(root.AssemblyLinearVelocity.Z,vz)
            for _,panel in panels do
                check(panel.Position.X,root.Position.X-.85)
                check(panel.AssemblyLinearVelocity.X,vx)
            end
        "#))
    }
}

#[test]
fn sideways_push_stops_at_head_height_beam_and_respects_exclusions() {
    run_after(r#"
        local beam=block(2.5,4.3,0,.1,.3,10)
        local ignored=block(1.6,4.3,0,.1,.3,10)
        local rule=Instance.new("NoCollisionConstraint",ignored)
        rule.Part0,rule.Part1=root,ignored
        local above=block(1.3,5.2,0,.1,.2,10)
        local wall=block(-4,3,0,.1,1.5,8)
        wall.Anchored=false
        wall.CustomPhysicalProperties=PhysicalProperties.new(20,0,0)
        wall.AssemblyLinearVelocity=v(480,0,0)
        h:Move(Vector3.zero,false)
        beamEvents={}
        root.Touched:Connect(function(p) if p==beam then table.insert(beamEvents,"begin") end end)
        root.TouchEnded:Connect(function(p) if p==beam then table.insert(beamEvents,"end") end end)
        steps(1)
        assert(math.abs(root.Position.X-1.7)<.01,tostring(root.Position))
        assert(math.abs(wall.AssemblyLinearVelocity.X)<.01)
        local parts=root:GetTouchingParts()
        assert(table.find(parts,beam),"head contact")
        assert(not table.find(parts,above) and not table.find(parts,ignored))
        beam.Position=v(8,4.3,0)
        steps(1)
        assert(not table.find(root:GetTouchingParts(),beam))
    "#,r#"assert(table.concat(beamEvents,",")=="begin,end",table.concat(beamEvents,","))"#);
}

#[test]
fn moving_wall_cannot_push_a_walker_through_a_fixed_wall() {
    run(r#"
        block(2.5,3,0,.1,6,10)
        local wall=block(-4,3,0,.1,5,8)
        wall.Anchored=false
        wall.CustomPhysicalProperties=PhysicalProperties.new(20,0,0)
        wall.AssemblyLinearVelocity=v(480,0,0)
        h:Move(Vector3.zero,false)
        steps(1)
        assert(root.Position.X>1 and root.Position.X<1.71,tostring(root.Position))
        assert(wall.Position.X+.79<root.Position.X,tostring(wall.Position))
        assert(math.abs(wall.AssemblyLinearVelocity.X)<.01,tostring(wall.AssemblyLinearVelocity))
    "#);
}

#[test]
fn diagonal_beam_bounds_do_not_push_or_touch_a_distant_walker() {
    for welded in [false,true] {
        run_after(&format!(r#"
            workspace.Gravity=0
            local beam=block(3,3.125,0,10,.1,.1)
            beam.CFrame=beam.CFrame*CFrame.Angles(0,math.pi/4,0)
            beam.Anchored=false
            local drive=beam
            if {welded} then
                drive=block(3,8,0,1,1,1)
                drive.RootPriority=100
                drive.Anchored=false
                local link=Instance.new("WeldConstraint",drive)
                link.Part0,link.Part1=drive,beam
            end
            drive.AssemblyAngularVelocity=v(0,1,0)
            h:Move(Vector3.zero,false)
            root:BindToCollisionSummaries(function(rows)
                for _,hit in rows do if hit.Part1==beam then phantom=true end end
            end)
            root.Touched:Connect(function(other) if other==beam then phantom=true end end)
            steps(1)
            assert((root.Position-v(0,3,0)).Magnitude<.001,tostring(root.Position))
        "#),r#"assert(not phantom,"bounding box produced a false contact")"#);
    }
}

#[test]
fn spinning_beam_strikes_head_before_passing_below_it() {
    for grounded in [false, true] {
        run_after(&format!(r#"
            workspace.Gravity=0
            root.CFrame=CFrame.new(0,53,0)
            if {grounded} then block(0,49.5,0,40,1,40) end
            local beam=block(4,54.25,0,10,.1,.1)
            beam.CFrame=beam.CFrame*CFrame.Angles(0,0,-math.pi/4)
            beam.Anchored=false
            beam.AssemblyAngularVelocity=v(0,0,30*math.pi)
            h:Move(Vector3.zero,false)
            root:BindToCollisionSummaries(function(rows)
                for _,hit in rows do if hit.Part1==beam then contact=contact or hit end end
            end)
            steps(1)
            wasGrounded={grounded}
            height=root.Position.Y
            vertical=root.AssemblyLinearVelocity.Y
            floorMaterial=h.FloorMaterial
            spin=beam.AssemblyAngularVelocity.Z
        "#),r#"
            assert(contact,"missed rotating overhead beam")
            local expected=(math.pi/4-math.asin(.8/4))/(30*math.pi)
            assert(math.abs(contact.Time-expected)<.00001,tostring(contact.Time))
            assert(contact.Normal.Y<-.97,tostring(contact.Normal))
            assert(math.abs(contact.Point.Y-(54.25+.75*math.sqrt(.96)))<.001,tostring(contact.Point))
            assert(spin<30*math.pi-.01,tostring(spin))
            if wasGrounded then
                assert(height>=52.999 and vertical>=-.001,tostring(height))
            else
                assert(floorMaterial==Enum.Material.Air,tostring(floorMaterial))
                assert(vertical<0,tostring(vertical))
            end
        "#)
    }
}

#[test]
fn rotating_weld_reports_velocity_about_the_mass_center_at_impact() {
    run_after(r#"
        workspace.Gravity=0
        local beam=block(4,3.125,0,10,.1,.1)
        beam.CFrame=beam.CFrame*CFrame.Angles(0,-math.pi/4,0)
        local pivot=block(5,3.125,0,.2,.2,.2)
        pivot.RootPriority=100
        pivot.Massless=false
        beam.Anchored=false
        pivot.Anchored=false
        local link=Instance.new("WeldConstraint",pivot)
        link.Part0,link.Part1=pivot,beam
        initial=pivot.AssemblyCenterOfMass
        assert((initial-pivot.Position).Magnitude>.5,tostring(initial))
        omega=v(0,30*math.pi,0)
        pivot.AssemblyAngularVelocity=omega
        h:Move(Vector3.zero,false)
        root:BindToCollisionSummaries(function(rows)
            for _,hit in rows do if hit.Part1==beam then contact=contact or hit end end
        end)
        beam:BindToCollisionSummaries(function(rows)
            for _,hit in rows do if hit.Part1==root then reverse=reverse or hit end end
        end)
        steps(1)
    "#,r#"
        assert(contact and reverse,"missing rotating member contact")
        local expected=omega:Cross(contact.Point-initial)
        assert((contact.RelativeVelocity-expected).Magnitude<.01,tostring(contact.RelativeVelocity).." expected "..tostring(expected))
        assert(reverse.RelativeVelocity==-contact.RelativeVelocity)
    "#);
}

#[test]
fn spinning_beam_hits_a_stationary_torso_between_clear_endpoints() {
    run_after(r#"
        workspace.Gravity=0
        local beam=block(4,3.125,0,10,.1,.1)
        beam.CFrame=beam.CFrame*CFrame.Angles(0,-math.pi/4,0)
        beam.Anchored=false
        beam.CanTouch=false
        beam.AssemblyAngularVelocity=v(0,30*math.pi,0)
        h:Move(Vector3.zero,false)
        root:BindToCollisionSummaries(function(rows)
            for _,hit in rows do if hit.Part1==beam then contact=contact or hit end end
        end)
        steps(1)
        pushed=root.AssemblyLinearVelocity.Z
        carried=root.Position.Z
        finalSpin=beam.AssemblyAngularVelocity.Y
        finalRight=beam.CFrame.RightVector
        beamDelta=beam.Position-v(4,3.125,0)
        beamSpeed=beam.AssemblyLinearVelocity
    "#,r#"
        assert(contact,"spinning beam missed stationary character")
        local expected=(math.pi/4-math.asin(.8/4))/(30*math.pi)
        assert(math.abs(contact.Time-expected)<.00001,tostring(contact.Time))
        assert(contact.Normal.Z>.95,tostring(contact.Normal))
        assert(pushed>0,tostring(pushed))
        local remaining=1/60-contact.Time
        assert(math.abs(carried-pushed*remaining)<.001,tostring(carried))
        assert((beamDelta-beamSpeed*remaining).Magnitude<.001,tostring(beamDelta))
        local angle=-math.pi/4+30*math.pi*contact.Time+finalSpin*remaining
        assert(math.abs(finalRight.Z+math.sin(angle))<.001,tostring(finalRight))
    "#);
}

#[test]
fn moving_thin_rail_hits_between_torso_samples_at_the_actual_contact_height() {
    for ball in [false, true] {
        run_after(&format!(r#"
            workspace.Gravity=0
            local rail=block(-4,3.125,0,.1,.1,if {ball} then .1 else 6)
            if {ball} then rail.Shape=Enum.PartType.Ball end
            rail.Anchored=false
            rail.AssemblyLinearVelocity=v(480,0,0)
            h:Move(Vector3.zero,false)
            root:BindToCollisionSummaries(function(rows)
                for _,hit in rows do if hit.Part1==rail then contact=contact or hit end end
            end)
            steps(1)
        "#),r#"
            assert(contact,"rail crossed the torso")
            assert(math.abs(contact.Time-3.2/480)<.00001,tostring(contact.Time))
            assert(math.abs(contact.Point.X+.75)<.001 and contact.Normal.X>.99,tostring(contact.Point))
            assert(math.abs(contact.Point.Y-3.125)<.001,tostring(contact.Point))
        "#);
    }
}

#[test]
fn slower_panel_releases_when_a_simultaneous_hit_pushes_the_walker_ahead() {
    for offset in [-0.25, 0.25] {
        run_after(&format!(r#"
            workspace.Gravity=0
            root.CFrame=CFrame.new(0,53,0)
            local slow=block(-1.25,53+({offset}),0,.2,.25,4)
            local fast=block(-5.25,53-({offset}),0,.2,.25,12)
            slow.Anchored=false
            fast.Anchored=false
            slow.AssemblyLinearVelocity=v(32,0,0)
            fast.AssemblyLinearVelocity=v(352,0,0)
            h:Move(Vector3.zero,false)
            expected=352*fast.AssemblyMass/(root.AssemblyMass+fast.AssemblyMass)
            assert(expected>32)
            contacts={{}}
            root:BindToCollisionSummaries(function(rows)
                for _,hit in rows do
                    if hit.Part1==slow or hit.Part1==fast then
                        local speed=hit.Part1==slow and 32 or 352
                        contacts[speed]=contacts[speed] or hit
                    end
                end
            end)
            steps(1)
            slowX=slow.AssemblyLinearVelocity.X
            fastX=fast.AssemblyLinearVelocity.X
            walkerX=root.AssemblyLinearVelocity.X
            position=root.Position.X
        "#),r#"
            assert(math.abs(slowX-32)<.001,tostring(slowX))
            assert(math.abs(fastX-expected)<.001,tostring(fastX))
            assert(math.abs(walkerX-expected)<.001,tostring(walkerX))
            assert(math.abs(position-expected*(1/60-.0125))<.001,tostring(position))
            for _,speed in {32,352} do
                assert(math.abs(contacts[speed].Time-.0125)<.00001,tostring(contacts[speed].Time))
                assert(math.abs(contacts[speed].RelativeVelocity.X)==speed)
            end
        "#);
    }
}

#[test]
fn simultaneous_panels_share_one_walker_response_across_contact_heights() {
    for flip in [-1, 1] {
        run_after(&format!(r#"
            workspace.Gravity=0
            root.CFrame=CFrame.new(0,53,0)
            local panels={{}}
            for i,side in {{1,-1,1}} do
                local panel=block(3*side*{flip},52.75+.5*(i-1),0,.2,.25,4)
                panel.Anchored=false
                panel.AssemblyLinearVelocity=v(-150*side*{flip},0,0)
                panels[i]=panel
            end
            h:Move(Vector3.zero,false)
            local m=panels[1].AssemblyMass
            expected=-150*{flip}*m/(root.AssemblyMass+3*m)
            contacts={{}}
            root:BindToCollisionSummaries(function(rows)
                for _,hit in rows do
                    local index=table.find(panels,hit.Part1)
                    if index and not contacts[index] then contacts[index]=hit end
                end
            end)
            steps(1)
            speeds={{root.AssemblyLinearVelocity.X}}
            for _,panel in panels do table.insert(speeds,panel.AssemblyLinearVelocity.X) end
        "#),r#"
            for _,speed in speeds do assert(math.abs(speed-expected)<.001,tostring(speed).." expected "..expected) end
            for i=1,3 do
                assert(math.abs(contacts[i].Time-2.15/150)<.00001)
                assert(math.abs(contacts[i].RelativeVelocity.X)==150)
            end
        "#);
    }
}

#[test]
fn unequal_crossing_panels_preserve_momentum_along_a_diagonal_stop() {
    run(r#"
        workspace.Gravity=0
        root.CFrame=CFrame.new(0,53,0)
        local beam=block(0,54.25,0,.2,.25,6)
        beam.CFrame=CFrame.new(.02,54.25,.02)*CFrame.Angles(0,-math.pi/4,0)*CFrame.new(.85,0,0)
        local a=block(-3,52.75,0,.2,.25,16)
        local b=block(0,53.25,-3,8,.25,.2)
        a.Anchored=false
        b.Anchored=false
        a.AssemblyLinearVelocity=v(150,0,0)
        b.AssemblyLinearVelocity=v(0,0,150)
        h:Move(Vector3.zero,false)
        local m,x,z=root.AssemblyMass,a.AssemblyMass,b.AssemblyMass
        local vx,vz=150*x/(m+x),150*z/(m+z)
        local time=.04/(vx+vz)
        local slide=150*(x-z)/(2*m+x+z)
        local px=vx*time+slide*(.35/150-time)
        local pz=.04-px
        steps(1)
        local function check(value,target)
            assert(math.abs(value-target)<.001,tostring(value).." expected "..target)
        end
        check(root.Position.X,px)
        check(root.Position.Z,pz)
        check(root.AssemblyLinearVelocity.X,slide)
        check(root.AssemblyLinearVelocity.Z,-slide)
        check(a.Position.X,px-.85)
        check(b.Position.Z,pz-.85)
        check(a.AssemblyLinearVelocity.X,slide)
        check(b.AssemblyLinearVelocity.Z,-slide)
    "#)
}

#[test]
fn crossing_panels_slide_along_a_beam_until_a_second_stop() {
    for angle in [0, 1, -30] {
        run(&format!(r#"
            workspace.Gravity=0
            root.CFrame=CFrame.new(0,53,0)
            block(.87,54.25,0,.2,.25,4)
            if {angle}~=0 then
                local beam=block(0,54.25,.89,4,.25,.2)
                if {angle}<0 then
                    beam.CFrame=CFrame.new(.02,54.25,.04)*CFrame.Angles(0,math.rad({angle}),0)*CFrame.new(0,0,.85)
                end
            end
            local a=block(-3,52.75,0,.2,.25,16)
            local b=block(0,53.25,-3,16,.25,.2)
            a.Anchored=false
            b.Anchored=false
            a.AssemblyLinearVelocity=v(150,0,0)
            b.AssemblyLinearVelocity=v(0,0,150)
            h:Move(Vector3.zero,false)
            local speed=150*a.AssemblyMass/(root.AssemblyMass+a.AssemblyMass)
            local z={angle}~=0 and .04 or speed*.35/150
            local vz={angle}~=0 and 0 or speed
            steps(1)
            local function check(value,target)
                assert(math.abs(value-target)<.001,tostring(value).." expected "..target)
            end
            check(root.Position.X,.02)
            check(root.Position.Z,z)
            check(root.AssemblyLinearVelocity.X,0)
            check(root.AssemblyLinearVelocity.Z,vz)
            check(a.Position.X,.02-.85)
            check(b.Position.Z,z-.85)
            check(a.AssemblyLinearVelocity.X,0)
            check(b.AssemblyLinearVelocity.Z,vz)
        "#))
    }
}

#[test]
fn simultaneous_panel_pushes_check_head_room_after_combining_impulses() {
    for ratio in [1, 2, 4] {
        run(&format!(r#"
            workspace.Gravity=0
            root.CFrame=CFrame.new(0,53,0)
            -- The head has .05 studs of clearance to the right.
            block(.90,54.25,0,.2,.25,4)
            local a=block(-3,53,0,.2,1,4*{ratio})
            local b=block(3,53,0,.2,1,4)
            a.Anchored=false
            b.Anchored=false
            a.AssemblyLinearVelocity=v(150,0,0)
            b.AssemblyLinearVelocity=v(-150,0,0)
            h:Move(Vector3.zero,false)
            local speed=150*(a.AssemblyMass-b.AssemblyMass)/(root.AssemblyMass+a.AssemblyMass+b.AssemblyMass)
            local x=math.min(.05,speed*.35/150)
            steps(1)
            for _,part in {{root,a,b}} do
                local offset=part==a and -.85 or part==b and .85 or 0
                -- The leading panel can coast away when the head stops.
                local stopped=x==.05 and part~=b
                local target=offset+(stopped and x or speed*.35/150)
                assert(math.abs(part.Position.X-target)<.001,tostring(part.Position.X).." expected "..target)
                local expected=stopped and 0 or speed
                assert(math.abs(part.AssemblyLinearVelocity.X-expected)<.001,tostring(part.AssemblyLinearVelocity.X))
            end
        "#))
    }
}

#[test]
fn simultaneous_side_hits_share_the_preimpact_walker_velocity() {
    for ratio in [1, 2] {
        run_after(&format!(r#"
            workspace.Gravity=0
            root.CFrame=CFrame.new(0,53,0)
            local a=block(-3,53,0,.2,1,4)
            local b=block(3,53,0,.2,1,4*{ratio})
            a.Anchored=false
            b.Anchored=false
            a.AssemblyLinearVelocity=v(150,0,0)
            b.AssemblyLinearVelocity=v(-150,0,0)
            h:Move(Vector3.zero,false)
            expected=150*(a.AssemblyMass-b.AssemblyMass)/(root.AssemblyMass+a.AssemblyMass+b.AssemblyMass)
            root:BindToCollisionSummaries(function(rows)
                for _,hit in rows do
                    if hit.Part1==a then left=left or hit end
                    if hit.Part1==b then right=right or hit end
                end
            end)
            steps(1)
            final=root.Position.X
            speeds={{root.AssemblyLinearVelocity.X,a.AssemblyLinearVelocity.X,b.AssemblyLinearVelocity.X}}
        "#),r#"
            for _,speed in speeds do assert(math.abs(speed-expected)<.001,tostring(speed)) end
            assert(math.abs(final-expected*.35/150)<.001,tostring(final))
            assert(left and right,"missing paired report")
            assert(math.abs(left.Time-right.Time)<1e-6,tostring(left.Time).." "..tostring(right.Time))
            assert(left.RelativeVelocity.X==150 and right.RelativeVelocity.X==-150)
        "#);
    }
}

#[test]
fn opposite_panels_hit_a_single_walker_on_successive_flights() {
    run_after(r#"
        workspace.Gravity=0
        root.CFrame=CFrame.new(0,53,0)
        local early=block(-2,53.5,0,.2,1,4)
        local late=block(4,53,0,.2,1,4)
        early.Anchored=false
        late.Anchored=false
        local skip=Instance.new("NoCollisionConstraint",early)
        skip.Part0,skip.Part1=early,late
        early.AssemblyLinearVelocity=v(240,0,0)
        late.AssemblyLinearVelocity=v(-240,0,0)
        h:Move(Vector3.zero,false)
        carried=240*early.AssemblyMass/(early.AssemblyMass+root.AssemblyMass)
        root:BindToCollisionSummaries(function(rows)
            for _,hit in rows do
                if hit.Part1==early then first=first or hit end
                if hit.Part1==late then second=second or hit end
            end
        end)
        steps(1)
    "#,r#"
        assert(first and second,"missing panel contact")
        local t=1.15/240
        local dt=2/(240+carried)
        assert(math.abs(first.Time-t)<.00001,tostring(first.Time))
        assert(math.abs(second.Time-t-dt)<.00001,tostring(second.Time))
        assert(math.abs(second.Point.X-(.75+carried*dt))<.001,tostring(second.Point))
        assert(math.abs(second.RelativeVelocity.X+240+carried)<.001,tostring(second.RelativeVelocity))
    "#);
}

#[test]
fn independent_walker_impacts_keep_identical_motion_across_contact_blocks() {
    run(r#"
        workspace.Gravity=0
        local characters={}
        for i=1,64 do
            local model=if i==1 then rig else rig:Clone()
            model.Parent=workspace
            local body=model.HumanoidRootPart
            body.CFrame=CFrame.new(0,53,12*i)
            model.Humanoid:Move(Vector3.zero,false)
            local panel=block(-4,53,12*i+2,.2,1,6)
            panel.Anchored=false
            panel.AssemblyLinearVelocity=v(240,0,0)
            table.insert(characters,body)
        end
        steps(1)
        local expected=characters[1].AssemblyLinearVelocity.X
        assert(expected>0)
        for _,body in characters do
            assert(math.abs(body.AssemblyLinearVelocity.X-expected)<.001,tostring(body.AssemblyLinearVelocity))
        end
    "#);
}

#[test]
fn walker_induced_spin_hits_second_character_on_outgoing_arc() {
    for (touch, height) in [(false, 3.2), (true, 3.2), (false, 2.9), (true, 2.9)] {
        run_after(&format!(r#"
            workspace.Gravity=0
            root.CFrame=CFrame.new(0,53,0)
            local panel=block(-4,53.1,2,.2,1,6)
            panel.CanTouch={touch}
            panel.Anchored=false
            panel.AssemblyLinearVelocity=v(240,0,0)
            local second=rig:Clone()
            second.Parent=workspace
            local other=second.HumanoidRootPart
            other.CFrame=CFrame.new(.95,50+{height},4.4)
            second.Humanoid:Move(Vector3.zero,false)
            h:Move(Vector3.zero,false)
            panel:BindToCollisionSummaries(function(rows)
                for _,hit in rows do
                    if hit.Part1==root then first=first or hit end
                    if hit.Part1==other then nextHit=nextHit or hit end
                end
            end)
            steps(1)
            pushed=other.AssemblyLinearVelocity.X
            local impulse=root.AssemblyLinearVelocity.X*root.AssemblyMass
            turn=2*impulse/(panel.AssemblyMass*(36+.04)/12)
            travel=240-impulse/panel.AssemblyMass
        "#),r#"
            assert(first and nextHit,"missing second character impact")
            assert(nextHit.Time>first.Time and nextHit.Time<1/60,tostring(nextHit.Time))
            assert(nextHit.Normal.Z>.01,tostring(nextHit.Normal))
            local dt=nextHit.Time-first.Time
            local angle=turn*dt
            assert(math.abs(nextHit.Normal.Z-math.sin(angle))<.001,tostring(nextHit.Normal.Z).." expected "..math.sin(angle))
            local gap=(1.8-travel*dt)*math.cos(angle)-2.4*math.sin(angle)
            assert(math.abs(gap-.85)<.001,tostring(gap))
            assert(pushed>0,tostring(pushed))
        "#);
    }
}

#[test]
fn walker_induced_spin_does_not_rotate_the_incoming_sensor_path() {
    run_after(r#"
        workspace.Gravity=0
        local panel=block(-4,3,2,.2,1,6)
        panel.Anchored=false
        panel.AssemblyLinearVelocity=v(240,0,0)
        local crossed=block(-3.8,3,4.8,.05,.05,.05)
        local behind=block(-4.35,3,-.8,.05,.05,.05)
        -- Beyond the final center's translation and clear of the final tip.
        local turning=block(.05,3,4.8,.05,.05,.05)
        crossed.CanCollide=false
        behind.CanCollide=false
        turning.CanCollide=false
        panel.Touched:Connect(function(p)
            if p==crossed then entered=true end
            if p==behind then phantom=true end
            if p==turning then swept=true end
        end)
        h:Move(Vector3.zero,false)
        steps(1)
        assert(panel.AssemblyAngularVelocity.Y>0)
    "#,r#"
        assert(entered,"missed incoming sensor")
        assert(swept,"missed sensor on the outgoing arc")
        assert(not phantom,"retroactive rotation touched a sensor behind the panel")
    "#);
}

#[test]
fn offset_walker_impact_transfers_momentum_into_spin() {
    for offset in [-2, 0, 2] {
        run(&format!(r#"
            workspace.Gravity=0
            local panel=block(-4,3,{offset},.2,1,6)
            panel.Anchored=false
            panel.AssemblyLinearVelocity=v(240,0,0)
            h:Move(Vector3.zero,false)
            local m=panel.AssemblyMass
            local riderMass=root.AssemblyMass
            steps(1)
            local speed=panel.AssemblyLinearVelocity.X
            local impulse=root.AssemblyLinearVelocity.X*riderMass
            assert(impulse>0 and math.abs(impulse-m*(240-speed))<.001,tostring(impulse))
            local inertia=m*(6*6+.2*.2)/12
            local spin=panel.AssemblyAngularVelocity.Y
            assert(math.abs(spin*inertia - {offset}*impulse)<.001,tostring(spin))
            assert(math.abs(speed-spin*{offset}-root.AssemblyLinearVelocity.X)<.001)
            -- Contact at x=-.85 leaves .85 studs of the original flight.
            local remaining=.85/240
            assert(math.abs(root.Position.X-root.AssemblyLinearVelocity.X*remaining)<.001,tostring(root.Position))
            assert(math.abs(panel.Position.X-(-.85+speed*remaining))<.001,tostring(panel.Position))
            assert(math.abs(panel.CFrame.RightVector.Z+math.sin(spin*remaining))<.001,tostring(panel.CFrame))
        "#));
    }
}

#[test]
fn fast_side_impact_pushes_a_walker_instead_of_crossing_it() {
    for welded in [false,true] {
        run_after(&format!(r#"
            local wall=block(-4,3,0,.1,5,8)
            wall.Anchored=false
            wall.CustomPhysicalProperties=PhysicalProperties.new(20,0,0)
            local base=wall
            if {welded} then
                base=block(-4,3,6,1,1,1)
                base.RootPriority=100
                base.Anchored=false
                local weld=Instance.new("WeldConstraint",base)
                weld.Part0,weld.Part1=base,wall
            end
            base.AssemblyLinearVelocity=v(480,0,0)
            h:Move(Vector3.zero,false)
            hitWall=false
            root.Touched:Connect(function(p) if p==wall then hitWall=true end end)
            steps(1)
            assert(root.Position.X>wall.Position.X+.79,tostring(root.Position).." "..tostring(wall.Position))
            assert(root.AssemblyLinearVelocity.X>0,tostring(root.AssemblyLinearVelocity))
            assert(math.abs(root.AssemblyLinearVelocity.X-wall.AssemblyLinearVelocity.X)<.1)
            assert(math.abs(root.Position.Y-3)<.01)
        "#),r#"assert(hitWall,"missed side impact")"#);
    }
}

#[test]
fn fast_jump_only_hits_first_moving_underside_even_with_offset_roots() {
    for welded in [false,true] {
        run_after(&format!(r#"
            local lower=block(0,6,0,10,.2,8)
            local upper=block(0,8,0,10,.2,8)
            local frame=block(12,12,0,3,3,3)
            frame.RootPriority=100
            for _,p in {{lower,upper,frame}} do
                p.CustomPhysicalProperties=PhysicalProperties.new(50,0,0)
                p.Anchored=false
                if p==lower or (p==upper and {welded}) then
                    local joint=Instance.new("WeldConstraint",frame)
                    joint.Part0,joint.Part1=frame,p
                end
            end
            frame.AssemblyLinearVelocity=v(2,0,0)
            upper.AssemblyLinearVelocity=v(2,0,0)
            hits={{}}
            root.Touched:Connect(function(p)
                if p==lower then table.insert(hits,"lower") end
                if p==upper then table.insert(hits,"upper") end
            end)
            h.JumpPower=420
            h.UseJumpPower=true
            h.Jump=true
            steps(1)
            assert(math.abs(root.Position.Y+2.1-lower.Position.Y)<.01,tostring(root.Position))
            assert(table.find(root:GetTouchingParts(),lower))
            if not {welded} then
                assert(math.abs(upper.AssemblyLinearVelocity.Y+workspace.Gravity/60)<.01,tostring(upper.AssemblyLinearVelocity))
            end
        "#),r#"assert(table.concat(hits,",")=="lower",table.concat(hits,","))"#);
    }
}

#[test]
fn fast_falling_panels_cannot_cross_the_head_between_steps() {
    run(r#"
        -- Put distant bodies between the panel and rider in height order,
        -- so the collision must survive block culling.
        for i=1,64 do
            local p=block(50+i*3,2.99+i*.0008,0,1,1,1)
            p.Anchored=false
        end
        local panel=block(0,7,0,4,.1,4)
        local miss=block(.72,7,.72,.1,.1,.1)
        local ignored=block(0,7,0,2,.1,2)
        for _,pair in {{panel,miss},{panel,ignored},{miss,ignored}} do
            local skip=Instance.new("NoCollisionConstraint",pair[1])
            skip.Part0,skip.Part1=pair[1],pair[2]
        end
        local rule=Instance.new("NoCollisionConstraint",ignored)
        rule.Part0,rule.Part1=root,ignored
        for _,p in {panel,miss,ignored} do
            p.Anchored=false
            p.AssemblyLinearVelocity=v(0,-240,0)
        end
        h:Move(Vector3.zero,false)
        steps(1)
        assert(math.abs(panel.Position.Y-5.05)<.01,tostring(panel.Position))
        assert(math.abs(panel.AssemblyLinearVelocity.Y)<.01)
        assert(table.find(root:GetTouchingParts(),panel))
        assert(miss.Position.Y<4 and ignored.Position.Y<4)
    "#);
}

#[test]
fn falling_platform_rests_on_controller_head_and_releases_on_departure() {
    for welded in [false,true] {
        run_after(&format!(r#"
            local panel=block(0,7,0,4,.5,6)
            panel.Anchored=false
            if {welded} then
                local beam=block(0,7.5,0,6,.5,6)
                beam.RootPriority=100
                beam.Anchored=false
                local weld=Instance.new("WeldConstraint",beam)
                weld.Part0,weld.Part1=beam,panel
            end
            h:Move(Vector3.zero,false)
            hits={{}}
            root.Touched:Connect(function(p) if p==panel then table.insert(hits,"begin") end end)
            root.TouchEnded:Connect(function(p) if p==panel then table.insert(hits,"end") end end)
            steps(15)
            for i=1,8 do
                steps(1)
                assert(math.abs(panel.Position.Y-5.25)<.01,tostring(panel.Position))
                assert(math.abs(root.Position.Y-3)<.01,tostring(root.Position))
                assert(table.find(root:GetTouchingParts(),panel),"missing panel")
            end
            walk()
            steps(22)
            assert(panel.Position.Y<4,tostring(panel.Position))
            assert(not table.find(root:GetTouchingParts(),panel))
        "#),r#"assert(table.concat(hits,",")=="begin,end",table.concat(hits,","))"#);
    }
}

#[test]
fn rising_lift_stops_at_head_clearance_and_resumes_after_roof_removal() {
    run_after(r#"
        local lift=block(0,20,0,20,2,20)
        local roof=block(0,27.05,0,12,.1,12)
        local ignored=block(0,26.45,0,12,.1,12)
        local exclusion=Instance.new("NoCollisionConstraint",ignored)
        exclusion.Part0,exclusion.Part1=root,ignored
        local sensor=block(0,26.75,0,12,.1,12)
        sensor.CanCollide=false
        roofEvents={}
        root.Touched:Connect(function(part)
            if part==roof then table.insert(roofEvents,"begin") end
        end)
        root.TouchEnded:Connect(function(part)
            if part==roof then table.insert(roofEvents,"end") end
        end)
        lift.Anchored=false
        lift.Material=Enum.Material.Slate
        local drive=Instance.new("BodyVelocity",lift)
        drive.MaxForce=v(0,1e8,0)
        drive.P=1e8
        drive.Velocity=v(0,6,0)
        root.CFrame=CFrame.new(0,24,0)
        h:Move(Vector3.zero,false)
        steps(12)
        for i=1,16 do
            steps(1)
            assert(math.abs(root.Position.Y-25)<.02,tostring(root.Position))
            assert(math.abs(lift.Position.Y-21)<.02,tostring(lift.Position))
            assert(math.abs(root.AssemblyLinearVelocity.Y)<.02,tostring(root.AssemblyLinearVelocity))
            assert(math.abs(lift.AssemblyLinearVelocity.Y)<.02,tostring(lift.AssemblyLinearVelocity))
            assert(h.FloorMaterial==Enum.Material.Slate,tostring(h.FloorMaterial))
            assert(table.find(root:GetTouchingParts(),roof),"missing roof")
            assert(table.find(roof:GetTouchingParts(),root),"missing rider")
        end
        roof.Position=v(0,40,0)
        steps(12)
        assert(not table.find(root:GetTouchingParts(),roof))
        assert(root.Position.Y>26 and lift.Position.Y>22,tostring(root.Position))
    "#, r#"assert(table.concat(roofEvents,",")=="begin,end",table.concat(roofEvents,","))"#);
}

#[test]
fn head_contacts_follow_roof_seams_and_touch_filters_without_a_lift() {
    run(r#"
        block(0,-1,0,20,2,20)
        local left=block(-2,5.05,0,4,.1,4)
        local right=block(2,5.05,0,4,.1,4)
        local corner=block(.45,5.05,.45,.1,.1,.1)
        local excluded=block(0,5.05,0,4,.1,4)
        local constraint=Instance.new("NoCollisionConstraint",excluded)
        constraint.Part0,constraint.Part1=root,excluded
        h:Move(Vector3.zero,false)
        steps(2)
        local parts=root:GetTouchingParts()
        assert(table.find(parts,left) and table.find(parts,right),"roof seam")
        assert(not table.find(parts,corner),"outside sphere")
        assert(not table.find(parts,excluded),"excluded roof")
        left.CanTouch=false
        right.Position=v(2,5.1,0)
        steps(1)
        parts=root:GetTouchingParts()
        assert(not table.find(parts,left),"disabled touch")
        assert(not table.find(parts,right),"separated roof")
    "#);
}

#[test]
fn filtered_steps_recheck_omitted_character_head_contacts() {
    run_after(r#"
        block(0,-1,0,20,2,20)
        local roof=block(0,5.05,0,4,.1,4)
        local remote=block(30,20,0,1,1,1)
        remote.Anchored=false
        events={}
        root.Touched:Connect(function(p) if p==roof then table.insert(events,"begin") end end)
        root.TouchEnded:Connect(function(p) if p==roof then table.insert(events,"end") end end)
        h:Move(Vector3.zero,false)
        steps(1)
        assert(table.find(root:GetTouchingParts(),roof),"initial")
        workspace:StepPhysics(1/60,{remote})
        assert(table.find(root:GetTouchingParts(),roof),"omitted")
        roof.Position=v(0,6,0)
        workspace:StepPhysics(1/60,{remote})
        assert(not table.find(root:GetTouchingParts(),roof),"moved")
    "#, r#"assert(table.concat(events,",")=="begin,end",table.concat(events,","))"#);
}

#[test]
fn unpowered_lift_does_not_ground_a_falling_rider() {
    run(r#"
        local lift=block(0,30,0,20,2,20)
        lift.Anchored=false
        lift.Material=Enum.Material.Slate
        local drive=Instance.new("BodyVelocity",lift)
        drive.MaxForce=v(0,1e8,0)
        drive.P=1e8
        drive.Velocity=Vector3.zero
        root.CFrame=CFrame.new(0,34,0)
        h:Move(Vector3.zero,false)
        steps(8)
        assert(h.FloorMaterial==Enum.Material.Slate,tostring(h.FloorMaterial))
        drive:Destroy()
        steps(3)
        assert(h.FloorMaterial==Enum.Material.Air,tostring(h.FloorMaterial))
        assert(root.AssemblyLinearVelocity.Y < -8,tostring(root.AssemblyLinearVelocity))
        h.Jump=true
        steps(2)
        assert(root.AssemblyLinearVelocity.Y < -14,tostring(root.AssemblyLinearVelocity))
    "#);
}

#[test]
fn floor_seam_keeps_both_contacts_without_changing_the_primary_support() {
    run_after(r#"
        workspace.Baseplate.Position=v(0,-12,0)
        local left=block(-2.2,-.5,0,4,1,6)
        local right=block(1.8,-.5,0,4,1,6)
        right.Material=Enum.Material.Slate
        local below=block(0,-.55,0,6,1,6)
        local excluded=block(-.9,-.5,0,.3,1,6)
        local rule=Instance.new("NoCollisionConstraint",excluded)
        rule.Part0,rule.Part1=root,excluded
        local remote=block(40,20,0,1,1,1)
        remote.Anchored=false
        seam={}
        root.Touched:Connect(function(p) if p==left then table.insert(seam,"begin") end end)
        root.TouchEnded:Connect(function(p) if p==left then table.insert(seam,"end") end end)
        h:Move(Vector3.zero,false)
        steps(4)
        local function check()
            local parts=root:GetTouchingParts()
            assert(table.find(parts,left) and table.find(parts,right),"missing seam contact")
            assert(not table.find(parts,below) and not table.find(parts,excluded))
            assert(h.FloorMaterial==Enum.Material.Slate,tostring(h.FloorMaterial))
        end
        check()
        workspace:StepPhysics(1/60,{remote})
        check()
        walk()
        steps(10)
        local parts=root:GetTouchingParts()
        assert(not table.find(parts,left) and table.find(parts,right),"crossed seam")
    "#, r#"assert(table.concat(seam,",")=="begin,end",table.concat(seam,","))"#);
}

#[test]
fn rider_retains_floor_contacts_until_jump_or_support_removal() {
    for moving in [false,true] {
        run_after(&format!(r#"
            local deck=block(0,20,0,20,2,20)
            local distant=block(40,30,0,1,1,1)
            distant.Anchored=false
            if {moving} then
                deck.Anchored=false
                local drive=Instance.new("BodyVelocity",deck)
                drive.MaxForce=v(1e8,1e8,1e8)
                drive.P=1e8
                drive.Velocity=v(3,2,0)
            end
            root.CFrame=CFrame.new(0,24,0)
            h:Move(Vector3.zero,false)
            floorEvents={{}}
            root.Touched:Connect(function(p) if p==deck then table.insert(floorEvents,"begin") end end)
            root.TouchEnded:Connect(function(p) if p==deck then table.insert(floorEvents,"end") end end)
            for i=1,12 do
                steps(1)
                assert(table.find(root:GetTouchingParts(),deck),"missing floor "..i)
                assert(table.find(deck:GetTouchingParts(),root),"missing rider")
            end
            workspace:StepPhysics(1/60,{{distant}})
            assert(table.find(root:GetTouchingParts(),deck),"omitted floor")
            if {moving} then
                h.Jump=true
                steps(4)
            else
                deck.Position=v(0,15,0)
                workspace:StepPhysics(1/60,{{distant}})
            end
            assert(not table.find(root:GetTouchingParts(),deck),"stale floor")
        "#), r#"assert(table.concat(floorEvents,",")=="begin,end",table.concat(floorEvents,","))"#);
    }
}

#[test]
fn finishing_a_walk_on_a_rising_lift_does_not_trigger_jumping() {
    run_after(r#"
        local lift=block(0,20,0,20,2,20)
        lift.Anchored=false
        local drive=Instance.new("BodyVelocity",lift)
        drive.MaxForce=v(1e8,1e8,1e8)
        drive.P=1e8
        drive.Velocity=v(0,6,0)
        lift.AssemblyLinearVelocity=drive.Velocity
        root.CFrame=CFrame.new(0,24,0)
        root.AssemblyLinearVelocity=drive.Velocity
        h:Move(Vector3.zero,false)
        steps(6)
        jumps=0
        h.Jumping:Connect(function(active) if active then jumps+=1 end end)
        h.MoveToFinished:Connect(function(ok) arrived=ok end)
        h:MoveTo(root.Position)
        steps(2)
    "#,r#"
        assert(arrived==true,tostring(arrived))
        assert(jumps==0,tostring(jumps))
    "#);
}

#[test]
fn powered_lift_supports_riders_in_both_directions() {
    for speed in [6, -6] {
        run(&format!(r#"
            local lift=block(0,20,0,20,2,20)
            lift.Anchored=false
            lift.Material=Enum.Material.Slate
            lift.CustomPhysicalProperties=PhysicalProperties.new(5,0,0)
            local drive=Instance.new("BodyVelocity",lift)
            drive.MaxForce=v(1e8,1e8,1e8)
            drive.P=1e8
            drive.Velocity=v(3,{speed},0)
            lift.AssemblyLinearVelocity=drive.Velocity
            root.CFrame=CFrame.new(0,24,0)
            root.AssemblyLinearVelocity=drive.Velocity
            h:Move(Vector3.zero,false)
            steps(3)
            for i=1,30 do
                steps(1)
                assert(h.FloorMaterial==Enum.Material.Slate,tostring(h.FloorMaterial))
                assert(math.abs(root.Position.Y-lift.Position.Y-4)<.05,tostring(root.Position))
                assert(h:GetRelativeVelocityAtFloor().Magnitude<.05,tostring(h:GetRelativeVelocityAtFloor()))
            end
            assert(math.abs(lift.Position.Y-20-({speed})*33/60)<.1,tostring(lift.Position))
            assert(math.abs(lift.Position.X-root.Position.X)<.15,tostring(root.Position))
            h.UseJumpPower=true
            h.JumpPower=50
            h.Jump=true
            steps(1)
            local relative=h:GetRelativeVelocityAtFloor()
            assert(math.abs(relative.Y-(50-workspace.Gravity/60))<.05,tostring(relative))
            assert(math.abs(root.AssemblyLinearVelocity.Y-relative.Y-({speed}))<.05)
            steps(4)
            assert(root.Position.Y-lift.Position.Y>6,tostring(root.Position))
            assert(h.FloorMaterial==Enum.Material.Air)
        "#));
    }
}

#[test]
fn moving_deck_carries_a_new_rider_on_the_first_step() {
    run(r#"
        local deck=block(0,1,0,28,2,12)
        deck.CustomPhysicalProperties=PhysicalProperties.new(5,0,0)
        deck.Anchored=false
        deck.AssemblyLinearVelocity=v(60,0,0)
        root.CFrame=CFrame.new(0,5,0)
        h:Move(Vector3.zero,false)
        steps(1)
        assert(math.abs(root.Position.X-deck.Position.X)<.001,tostring(root.Position))
        deck.AssemblyLinearVelocity=v(-30,0,0)
        steps(1)
        assert(math.abs(root.Position.X-deck.Position.X)<.001,tostring(root.Position))
    "#);
}

#[test]
fn shared_floor_check_keeps_each_riders_support_independent() {
    run(r#"
        local decks, riders = {}, {}
        for i=1,8 do
            local x=i*20
            local deck=block(x,1,0,16,2,12)
            deck.AssemblyLinearVelocity=v(6,0,0)
            local model=Instance.new("Model",workspace)
            local rider=block(x,5,0,2,2,1)
            rider.Name="HumanoidRootPart"
            rider.Anchored=false
            rider.Parent=model
            local walker=Instance.new("Humanoid",model)
            walker.HipHeight=2
            walker:Move(Vector3.zero,false)
            decks[i],riders[i]=deck,rider
        end
        steps(3)
        local deck=decks[5]
        deck.CustomPhysicalProperties=PhysicalProperties.new(5,0,0)
        deck.Anchored=false
        deck.AssemblyLinearVelocity=v(-30,0,0)
        steps(1)
        for i,rider in ipairs(riders) do
            local expected=i*20+(i==5 and -.2 or .4)
            assert(math.abs(rider.Position.X-expected)<.002,i.." "..tostring(rider.Position))
        end
    "#);
}

#[test]
fn walking_transfers_from_a_fixed_floor_to_a_live_deck_without_a_lost_step() {
    for mode in ["unanchor", "destroy", "move", "disable"] {
        run(&format!(r#"
            local old=block(0,1,0,28,2,12)
            old.AssemblyLinearVelocity=v(6,0,0)
            root.CFrame=CFrame.new(0,5,0)
            h:Move(Vector3.zero,false)
            steps(3)
            assert(h.FloorMaterial~=Enum.Material.Air)
            local mode="{mode}"
            local deck=old
            if mode~="unanchor" then
                if mode=="destroy" then old:Destroy()
                elseif mode=="move" then old.Position=v(100,1,0)
                else old.CanCollide=false end
                deck=block(0,1,0,28,2,12)
            end
            deck.CustomPhysicalProperties=PhysicalProperties.new(5,0,0)
            deck.Anchored=false
            deck.AssemblyLinearVelocity=v(-30,0,0)
            local offset=root.Position.X-deck.Position.X
            steps(1)
            assert(math.abs(root.Position.X-deck.Position.X-offset)<.001,mode.." "..tostring(root.Position))
            assert(h.FloorMaterial~=Enum.Material.Air)
        "#));
    }
}

#[test]
fn moving_deck_does_not_carry_a_separated_or_ascending_rider() {
    for (height, speed) in [(5.5, 0), (5., 20)] {
        run(&format!(r#"
            local deck=block(0,1,0,28,2,12)
            deck.Anchored=false
            deck.AssemblyLinearVelocity=v(60,0,0)
            root.CFrame=CFrame.new(0,{height},0)
            root.AssemblyLinearVelocity=v(0,{speed},0)
            h:Move(Vector3.zero,false)
            steps(1)
            assert(deck.Position.X>.9)
            assert(root.Position.Y>5 and math.abs(root.Position.X)<.001,tostring(root.Position))
            assert(h.FloorMaterial==Enum.Material.Air,tostring(h.FloorMaterial))
        "#));
    }
}

#[test]
fn dynamic_platform_rider_can_jump_after_being_carried() {
    run(r#"
        local slide=block(0,1,0,28,2,12)
        slide.Material=Enum.Material.Slate
        slide.CustomPhysicalProperties=PhysicalProperties.new(5,0,0)
        slide.Anchored=false
        slide.AssemblyLinearVelocity=v(5,0,0)
        root.CFrame=CFrame.new(0,5,0)
        h:Move(v(0,0,0),false)
        steps(30)
        assert(slide.Position.X>2,tostring(slide.Position))
        assert(math.abs(slide.Position.X-root.Position.X)<0.18,tostring(root.Position))
        assert(h.FloorMaterial==Enum.Material.Slate,tostring(h.FloorMaterial))
        assert(h:GetRelativeVelocityAtFloor().Magnitude<0.05,tostring(h:GetRelativeVelocityAtFloor()))
        h.Jump=true
        steps(6)
        assert(root.Position.Y>7,tostring(root.Position))
        assert(math.abs(root.AssemblyLinearVelocity.X-5)<0.1,tostring(root.AssemblyLinearVelocity))
    "#);
}

#[test]
fn high_jump_clips_an_offset_ceiling_without_a_center_ray_hit() {
    run(r#"
        local roof=block(0,6.3,.7,20,.1,.8)
        h.JumpPower=180
        h.UseJumpPower=true
        h.Jump=true
        walk()
        steps(1)
        assert(root.Position.Y<4.55,tostring(root.Position))
        assert(root.Position.X>.2,tostring(root.Position))
        assert(root.AssemblyLinearVelocity.Y<50,tostring(root.AssemblyLinearVelocity))
    "#);
    run(r#"
        block(0,6.3,1.3,20,.1,.8)
        h.JumpPower=180
        h.UseJumpPower=true
        h.Jump=true
        steps(1)
        assert(root.Position.Y>5.9,tostring(root.Position))
    "#);
}

#[test]
fn jumping_does_not_tunnel_through_a_thin_ceiling() {
    run(r#"
        block(0,6.3,0,40,0.1,16)
        h.JumpPower=150
        h.UseJumpPower=true
        h.Jump=true
        steps(1)
        assert(root.Position.Y<=4.26,tostring(root.Position))
        assert(root.AssemblyLinearVelocity.Y<0.01,tostring(root.AssemblyLinearVelocity))
        steps(40)
        assert(math.abs(root.Position.Y-3)<0.05,tostring(root.Position))
    "#);
}

#[test]
fn fast_belt_stops_at_a_thin_wall_without_reporting_idle() {
    run(r#"
        local belt=block(0,1,0,120,2,12)
        belt.AssemblyLinearVelocity=v(200,0,0)
        block(5,7,0,0.1,14,10)
        root.CFrame=CFrame.new(0,5,0)
        h:Move(v(0,0,0),false)
        steps(5)
        assert(math.abs(root.Position.X-4.20)<0.02,tostring(root.Position))
        assert(math.abs(h:GetRelativeVelocityAtFloor().X+200)<0.05,tostring(h:GetRelativeVelocityAtFloor()))
    "#);
}

#[test]
fn rotating_welded_seam_prefers_center_support_in_either_member_order() {
    for side in [-1, 1] {
        run(&format!(r#"
            local chassis=block(0,.5,0,10,1,10)
            local first=block({side}*2.5,1.5,0,5,1,10)
            local second=block(-({side})*2.5,1.5,0,5,1,10)
            first.Material=Enum.Material.Brick
            second.Material=Enum.Material.Slate
            chassis.RootPriority=100
            for _,panel in {{chassis,first,second}} do
                panel.CustomPhysicalProperties=PhysicalProperties.new(5,0,0)
                panel.Anchored=false
                if panel~=chassis then
                    local weld=Instance.new("WeldConstraint",chassis)
                    weld.Part0,weld.Part1=chassis,panel
                end
            end
            chassis.AssemblyAngularVelocity=v(0,1,0)
            h:Move(Vector3.zero,false)
            for _,x in {{.4,-.4}} do
                root.CFrame=CFrame.new(x,5,0)
                local center=if {side}*x>0 then first else second
                for i=1,8 do
                    workspace:StepPhysics(1/240)
                    assert(math.abs(chassis.AssemblyAngularVelocity.Y)>.9)
                    local base=chassis:GetVelocityAtPosition(root.Position-v(0,3,0))
                    local sampled=root.AssemblyLinearVelocity-h:GetRelativeVelocityAtFloor()
                    assert((sampled-base).Magnitude<.02,tostring(sampled).." vs "..tostring(base))
                    assert(h.FloorMaterial==center.Material,tostring(h.FloorMaterial).." at "..tostring(root.Position).." frame "..i.." side "..({side}))
                end
            end
        "#));
    }
}

#[test]
fn spinning_baked_roof_only_blocks_jumps_under_material() {
    for x in [0, -6, 6] {
        run_after(&format!(r#"
            workspace.Gravity=0
            local model=Instance.new("Model")
            for _,offset in {{-6,6}} do
                local panel=Instance.new("Part",model)
                panel.Size=v(6,.5,8)
                panel.Position=v(offset,0,0)
            end
            local roof=game:GetService("GeometryService"):BakeToMeshAsync(model)
            roof.Anchored=false
            roof.CFrame=CFrame.new(0,23,0)
            roof.Parent=workspace
            roof.AssemblyAngularVelocity=v(0,2,0)
            roof.AssemblyLinearVelocity=v(0,-1,0)
            root.CFrame=CFrame.new({x},20,0)
            root.AssemblyLinearVelocity=v(0,120,0)
            h:Move(Vector3.zero,false)
            root:BindToCollisionSummaries(function(rows)
                for _,p in rows do if p.Part1==roof then impact=impact or p end end
            end)
            steps(1)
            speed=root.AssemblyLinearVelocity.Y
            gap={x}==0
        "#),r#"
            if gap then
                assert(not impact and math.abs(speed-120)<.01,tostring(speed))
            else
                assert(impact and impact.Normal.Y<-.99 and speed<100,tostring(speed))
            end
        "#);
    }
}

#[test]
fn low_step_of_moving_mesh_supports_walker_at_local_height() {
    for (initial, asymmetric) in [(4.99, true), (4.99, false), (5., false), (10., false)] {
        run(&format!(r#"
            local model=Instance.new("Model")
            local offsets=if {asymmetric} then {{-8,8}} else {{-10,0,10}}
            local low=if {asymmetric} then -8 else 0
            for _,x in offsets do
                local panel=Instance.new("Part",model)
                local height=if x==low then 2 else 8
                panel.Size=v(8,height,8)
                panel.Position=v(x,height/2,0)
            end
            local deck=game:GetService("GeometryService"):BakeToMeshAsync(model)
            deck.Anchored=false
            deck.CustomPhysicalProperties=PhysicalProperties.new(10,0,0,100,1)
            deck.CFrame=CFrame.new(0,4,0)
            deck.Parent=workspace
            deck.AssemblyLinearVelocity=v(2,0,0)
            root.CFrame=CFrame.new(low,{initial},0)
            h:Move(Vector3.zero,false)
            for i=1,32 do
                steps(1)
                local p=root.Position
                assert(deck.AssemblyAngularVelocity.Magnitude<.001,tostring(deck.AssemblyAngularVelocity))
                assert(math.abs(deck.Position.Y-4)<.002,tostring(deck.Position))
                assert(p.Y<=math.max(5,{initial})+.02 and math.abs(p.Z)<.02,tostring(p).." frame "..i)
            end
            assert(math.abs(root.Position.Y-5)<.03,tostring(root.Position))
            assert(h:GetRelativeVelocityAtFloor().Magnitude<.03,tostring(h:GetRelativeVelocityAtFloor()))
        "#));
    }
}

#[test]
fn loose_baked_deck_keeps_its_opening_for_walkers() {
    for x in [0, -8, 8] {
        run(&format!(r#"
            local model=Instance.new("Model")
            for _,offset in {{-8,8}} do
                local panel=Instance.new("Part",model)
                panel.Size=v(8,2,8)
                panel.Position=v(offset,0,0)
            end
            local deck=game:GetService("GeometryService"):BakeToMeshAsync(model)
            deck.Anchored=false
            deck.CustomPhysicalProperties=PhysicalProperties.new(10,0,0,100,1)
            deck.CFrame=CFrame.new(0,1,0)*CFrame.Angles(0,math.pi/2,0)
            deck.Parent=workspace
            deck.AssemblyLinearVelocity=v(2,0,0)
            root.CFrame=CFrame.new(0,12,{x})
            h:Move(Vector3.zero,false)
            steps(32)
            local expected=if {x}==0 then 3 else 5
            assert(math.abs(root.Position.Y-expected)<.03,tostring(root.Position))
            assert((table.find(root:GetTouchingParts(),deck)~=nil)==({x}~=0),"mesh touch")
        "#));
    }
}

#[test]
fn loose_turntable_carries_the_supporting_corner_after_pair_solves() {
    for side in [-1, 1] {
        run(&format!(r#"
            local offset=v({side}*.9,0,.45)
            local deck=block(offset.X,1,offset.Z,.55,2,.55)
            deck.CustomPhysicalProperties=PhysicalProperties.new(100,0,0,100,1)
            deck.Anchored=false
            deck.AssemblyAngularVelocity=v(0,3,0)
            root.CFrame=CFrame.new(0,5,0)
            h:Move(Vector3.zero,false)
            local horizontal=v(1,0,1)
            for i=1,4 do
                steps(1)
                assert(h.FloorMaterial~=Enum.Material.Air,"lost support")
                local point=root.Position+offset-v(0,3,0)
                local base=deck:GetVelocityAtPosition(point)
                local sampled=root.AssemblyLinearVelocity-h:GetRelativeVelocityAtFloor()
                assert(((sampled-base)*horizontal).Magnitude<.02,tostring(sampled).." vs "..tostring(base))
            end
            assert(math.abs(deck.AssemblyAngularVelocity.Y)>2)
            local expected=deck:GetVelocityAtPosition(root.Position+offset-v(0,3,0))
            h.Jump=true
            steps(1)
            assert(root.AssemblyLinearVelocity.Y>30)
            assert(((root.AssemblyLinearVelocity-expected)*horizontal).Magnitude<.05,tostring(root.AssemblyLinearVelocity))
        "#));
    }
}

#[test]
fn rotating_ledge_uses_the_supporting_corner_for_relative_speed_and_jump() {
    for anchored in [true, false] {
        run(&format!(r#"
            local deck=block(.9,19,.45,.4,2,.4)
            deck.Anchored={anchored}
            deck.AssemblyLinearVelocity=v(4,0,0)
            deck.AssemblyAngularVelocity=v(0,3,0)
            root.CFrame=CFrame.new(0,23,0)
            local point=v(.9,20,.45)
            local expected=deck:GetVelocityAtPosition(point)
            local relative=h:GetRelativeVelocityAtFloor()
            assert((relative+expected).Magnitude<.001,"relative "..tostring(relative))
            h.Jump=true
            steps(1)
            local launch=root.AssemblyLinearVelocity
            assert(launch.Y>30 and ((launch-expected)*v(1,0,1)).Magnitude<.05,
                "launch "..tostring(launch).." expected "..tostring(expected))
        "#));
    }
}

#[test]
fn jump_samples_a_new_loose_platform_before_the_first_pair_solve() {
    run(r#"
        local deck=block(0,1,0,28,2,12)
        deck.CustomPhysicalProperties=PhysicalProperties.new(5,0,0)
        deck.Anchored=false
        deck.AssemblyLinearVelocity=v(6,0,0)
        root.CFrame=CFrame.new(0,5,0)
        h.Jump=true
        steps(1)
        local velocity=root.AssemblyLinearVelocity
        assert(velocity.Y>30 and math.abs(velocity.X-6)<.05,tostring(velocity))
        assert(h.FloorMaterial==Enum.Material.Air)
    "#);
}

#[test]
fn jump_transfers_to_a_replacement_deck_only_with_contact() {
    for mode in ["solid", "gap", "filtered", "sensor"] {
        run(&format!(r#"
            local deck=block(0,1,0,20,2,12)
            deck.Anchored=false
            root.CFrame=CFrame.new(0,5,0)
            steps(4)
            assert(h.FloorMaterial~=Enum.Material.Air)
            deck:Destroy()
            local next=block(0,1,0,20,2,12)
            next.Anchored=false
            next.AssemblyLinearVelocity=v(-7,0,0)
            local mode="{mode}"
            if mode=="filtered" then
                local skip=Instance.new("NoCollisionConstraint",workspace)
                skip.Part0,skip.Part1=root,next
            elseif mode=="sensor" then
                next.CanCollide=false
            elseif mode=="gap" then
                root.CFrame=CFrame.new(0,6,0)
            end
            h.Jump=true
            steps(1)
            local velocity=root.AssemblyLinearVelocity
            if mode=="solid" then
                assert(velocity.Y>30 and math.abs(velocity.X+7)<.05,tostring(velocity))
            else
                assert(velocity.Y<1,mode.." "..tostring(velocity))
            end
        "#));
    }
}

#[test]
fn wall_on_first_unsupported_step_stops_conveyor_momentum() {
    run(r#"
        local belt=block(-4.95,1,0,10,2,80)
        belt.AssemblyLinearVelocity=v(12,0,7)
        -- The rear foot is clear of the belt at X=1. The capsule meets
        -- the wall at X=1.1 on the first step without floor support.
        local wall=block(2.1,8,0,.5,16,40)
        root.CFrame=CFrame.new(0,5,0)
        h:Move(Vector3.zero,false)
        steps(5)
        assert(math.abs(root.Position.X-1)<.001,tostring(root.Position))
        steps(1)
        assert(h.FloorMaterial==Enum.Material.Air,tostring(h.FloorMaterial))
        assert(math.abs(root.AssemblyLinearVelocity.X)<.001,tostring(root.AssemblyLinearVelocity))
        wall:Destroy()
        steps(1)
        local speed=root.AssemblyLinearVelocity
        assert(math.abs(speed.X)<.001 and math.abs(speed.Z-7)<.001,tostring(speed))
    "#);
}

#[test]
fn airborne_wall_hit_keeps_only_tangential_conveyor_momentum() {
    run(r#"
        local belt=block(0,1,0,80,2,80)
        belt.AssemblyLinearVelocity=v(12,0,7)
        local wall=block(1.25,8,0,.5,16,40)
        root.CFrame=CFrame.new(0,5,0)
        h:Move(Vector3.zero,false)
        h.Jump=true
        steps(2)
        assert(math.abs(root.AssemblyLinearVelocity.X)<.001,tostring(root.AssemblyLinearVelocity))
        wall:Destroy()
        steps(1)
        local speed=root.AssemblyLinearVelocity
        assert(math.abs(speed.X)<.001 and math.abs(speed.Z-7)<.001,tostring(speed))
    "#);
}

#[test]
fn local_jump_switches_conveyors_at_the_ballistic_contact_time() {
    run(r#"
        workspace.Gravity=200
        local belt=block(0,1,0,80,2,80)
        belt.AssemblyLinearVelocity=v(12,0,0)
        root.CFrame=CFrame.new(0,5,0)
        h:Move(Vector3.zero,false)
        h.UseJumpPower=true
        h.JumpPower=10.5
        h.Jump=true
        steps(1)
        belt.AssemblyLinearVelocity=v(-4,0,0)
        steps(5)
        assert(math.abs(root.Position.X-1.2)<.0001,tostring(root.Position))
        steps(1)
        local flight=2*10.5/200
        local expected=12*flight-4*(7/60-flight)
        assert(math.abs(root.Position.X-expected)<.0001,tostring(root.Position).." expected "..expected)
        assert(math.abs(root.AssemblyLinearVelocity.X+4)<.001,tostring(root.AssemblyLinearVelocity))
        assert(h:GetRelativeVelocityAtFloor().Magnitude<.001)
    "#);
}

#[test]
fn immediate_jump_inherits_the_actual_support() {
    run(r#"
        local belt=block(0,1,0,120,2,12)
        belt.AssemblyLinearVelocity=v(6,0,0)
        root.CFrame=CFrame.new(0,5,0)
        h.Jump=true
        steps(2)
        assert(math.abs(root.AssemblyLinearVelocity.X-6)<0.05,tostring(root.AssemblyLinearVelocity))
        assert(math.abs(h:GetRelativeVelocityAtFloor().X)<0.05,tostring(h:GetRelativeVelocityAtFloor()))
    "#);
}

#[test]
fn moving_a_rider_clear_of_a_belt_discards_old_support_without_a_world_change() {
    run(r#"
        workspace.Gravity=0
        local belt=block(0,19.5,0,14,1,12)
        belt.Material=Enum.Material.Slate
        belt.AssemblyLinearVelocity=v(12,0,0)
        root.CFrame=CFrame.new(0,23,0)
        h:Move(Vector3.zero,false)
        steps(2)
        assert(h.FloorMaterial==Enum.Material.Slate)
        root.CFrame=CFrame.new(0,23.1,0)
        root.AssemblyLinearVelocity=Vector3.zero
        assert(h:GetRelativeVelocityAtFloor().Magnitude<.001,tostring(h:GetRelativeVelocityAtFloor()))
        assert(h.FloorMaterial==Enum.Material.Air,tostring(h.FloorMaterial))
        steps(2)
        assert(h.FloorMaterial==Enum.Material.Air,tostring(h.FloorMaterial))
        assert((root.Position-v(0,23.1,0)).Magnitude<.001,tostring(root.Position))
        local other=block(30,19.5,0,12,1,12)
        other.Material=Enum.Material.Grass
        other.AssemblyLinearVelocity=v(-7,0,0)
        root.CFrame=CFrame.new(30,23,0)
        assert(math.abs(h:GetRelativeVelocityAtFloor().X-7)<.001,tostring(h:GetRelativeVelocityAtFloor()))
        assert(h.FloorMaterial==Enum.Material.Grass,tostring(h.FloorMaterial))
        steps(1)
        assert(h.FloorMaterial==Enum.Material.Grass)
        assert(math.abs(root.Position.X-(30-7/60))<.001,tostring(root.Position))
    "#);
}

#[test]
fn sleeping_rider_loses_floor_when_its_folder_enters_a_world_model() {
    run(r#"
        local room=Instance.new("WorldModel",workspace)
        local folder=Instance.new("Folder",workspace)
        local deck=block(0,19.5,0,40,1,12)
        deck.Parent=folder
        deck.Material=Enum.Material.Slate
        root.CFrame=CFrame.new(0,23,0)
        h:Move(Vector3.zero,false)
        steps(90)
        assert(h.FloorMaterial==Enum.Material.Slate)
        folder.Parent=room
        assert(h.FloorMaterial==Enum.Material.Air,tostring(h.FloorMaterial))
        folder.Parent=workspace
        assert(h.FloorMaterial==Enum.Material.Slate)
        folder.Parent=rig
        assert(h.FloorMaterial==Enum.Material.Air,tostring(h.FloorMaterial))
        folder.Parent=workspace
        assert(h.FloorMaterial==Enum.Material.Slate)
    "#);
}

#[test]
fn sampled_floor_follows_support_folder_out_of_workspace_between_steps() {
    run(r#"
        local folder=Instance.new("Folder",workspace)
        local belt=block(0,19.5,0,40,1,12)
        belt.Parent=folder
        belt.Material=Enum.Material.Slate
        belt.AssemblyLinearVelocity=v(9,0,0)
        root.CFrame=CFrame.new(0,23,0)
        h:Move(Vector3.zero,false)
        steps(3)
        assert(h.FloorMaterial==Enum.Material.Slate)
        folder.Parent=nil
        assert(h.FloorMaterial==Enum.Material.Air,"stale floor: "..tostring(h.FloorMaterial))
        local rel=h:GetRelativeVelocityAtFloor()
        assert((rel-root.AssemblyLinearVelocity).Magnitude<.001,tostring(rel))
        folder.Parent=workspace
        assert(h.FloorMaterial==Enum.Material.Slate)
        assert(h:GetRelativeVelocityAtFloor().Magnitude<.001)
        folder.Parent=rig
        assert(h.FloorMaterial==Enum.Material.Air,"character floor: "..tostring(h.FloorMaterial))
        assert((h:GetRelativeVelocityAtFloor()-root.AssemblyLinearVelocity).Magnitude<.001)
        folder.Parent=workspace
        assert(h.FloorMaterial==Enum.Material.Slate)
    "#);
}

#[test]
fn floor_exclusion_follows_its_container_between_worlds() {
    for (speed, frames) in [(9, 3), (0, 90)] {
        run(&format!(r#"
        local room=Instance.new("WorldModel",workspace)
        local folder=Instance.new("Folder",room)
        local belt=block(0,19.5,0,40,1,12)
        belt.Material=Enum.Material.Slate
        belt.AssemblyLinearVelocity=v({speed},0,0)
        root.CFrame=CFrame.new(0,23,0)
        h:Move(Vector3.zero,false)
        local rule=Instance.new("NoCollisionConstraint",folder)
        rule.Part0,rule.Part1=root,belt
        steps({frames})
        assert(h.FloorMaterial==Enum.Material.Slate)
        folder.Parent=workspace
        assert(h.FloorMaterial==Enum.Material.Air,"entered: "..tostring(h.FloorMaterial))
        assert((h:GetRelativeVelocityAtFloor()-root.AssemblyLinearVelocity).Magnitude<.001)
        folder.Parent=room
        assert(h.FloorMaterial==Enum.Material.Slate,"left: "..tostring(h.FloorMaterial))
        assert(h:GetRelativeVelocityAtFloor().Magnitude<.001)
        "#));
    }
}

#[test]
fn floor_exclusion_follows_a_weld_between_remote_rig_members() {
    run(r#"
        local belt=block(0,19.5,0,40,1,12)
        belt.Material=Enum.Material.Slate
        root.CFrame=CFrame.new(0,23,0)
        h:Move(Vector3.zero,false)
        local function extra(x)
            local p=block(x,25,0,1,1,1)
            p.Anchored=false
            p.CanCollide=false
            p.Massless=true
            return p
        end
        local a,b=extra(2),extra(4)
        local first=Instance.new("WeldConstraint",workspace)
        first.Part0,first.Part1=root,a
        local link=Instance.new("WeldConstraint",workspace)
        link.Enabled=false
        link.Part0,link.Part1=a,b
        local rule=Instance.new("NoCollisionConstraint",workspace)
        rule.Part0,rule.Part1=b,belt
        steps(3)
        assert(h.FloorMaterial==Enum.Material.Slate)
        link.Enabled=true
        assert(b.AssemblyRootPart==root)
        assert(h.FloorMaterial==Enum.Material.Air,"joined: "..tostring(h.FloorMaterial))
        link.Enabled=false
        assert(h.FloorMaterial==Enum.Material.Slate,"split: "..tostring(h.FloorMaterial))
    "#);
}

#[test]
fn sampled_floor_tracks_welded_collision_exclusions_between_steps() {
    run(r#"
        local belt=block(0,19.5,0,40,1,12)
        belt.Material=Enum.Material.Slate
        belt.AssemblyLinearVelocity=v(9,0,0)
        root.CFrame=CFrame.new(0,23,0)
        h:Move(Vector3.zero,false)
        local extra=block(0,25,0,1,1,1)
        extra.Anchored=false
        extra.CanCollide=false
        local link=Instance.new("WeldConstraint",workspace)
        link.Enabled=false
        link.Part0,link.Part1=root,extra
        local rule=Instance.new("NoCollisionConstraint",workspace)
        rule.Part0,rule.Part1=extra,belt
        steps(3)
        assert(h.FloorMaterial==Enum.Material.Slate)
        link.Enabled=true
        assert(h.FloorMaterial==Enum.Material.Air,"stale floor: "..tostring(h.FloorMaterial))
        local rel=h:GetRelativeVelocityAtFloor()
        assert((rel-root.AssemblyLinearVelocity).Magnitude<.001,tostring(rel))
        link.Enabled=false
        assert(h.FloorMaterial==Enum.Material.Slate)
    "#);
}

#[test]
fn sampled_floor_tracks_collision_rules_between_steps() {
    crate::rust_host::services::allow_collision_group_definitions();
    run(r#"
        local physics=game:GetService("PhysicsService")
        physics:RegisterCollisionGroup("Deck")
        physics:RegisterCollisionGroup("Ghost")
        physics:CollisionGroupSetCollidable("Ghost","Deck",false)
        local belt=block(0,19.5,0,40,1,12)
        belt.Material=Enum.Material.Slate
        belt.CollisionGroup="Deck"
        belt.AssemblyLinearVelocity=v(9,0,0)
        root.CFrame=CFrame.new(0,23,0)
        h:Move(Vector3.zero,false)
        local rule=Instance.new("NoCollisionConstraint",workspace)
        rule.Enabled=false
        rule.Part0,rule.Part1=root,belt
        local function check(on,label)
            local mat=h.FloorMaterial
            assert(mat==(on and Enum.Material.Slate or Enum.Material.Air),label..": "..tostring(mat))
            local rel=h:GetRelativeVelocityAtFloor()
            assert(math.abs(rel.X-(on and 0 or 9))<.001,label..": "..tostring(rel))
        end
        steps(3)
        check(true,"initial")
        rule.Enabled=true
        check(false,"pair")
        rule.Enabled=false
        check(true,"disabled")
        steps(1)
        physics:CollisionGroupSetCollidable("Default","Deck",false)
        check(false,"matrix")
        physics:CollisionGroupSetCollidable("Default","Deck",true)
        check(true,"restored")
        steps(1)
        root.CollisionGroup="Ghost"
        check(false,"group")
        root.CollisionGroup="Default"
        check(true,"default")
    "#);
}

#[test]
fn grounded_reads_follow_belt_edits_before_the_next_step() {
    run(r#"
        local belt=block(0,19.5,0,20,1,12)
        belt.Material=Enum.Material.Slate
        belt.AssemblyLinearVelocity=v(12,0,0)
        root.CFrame=CFrame.new(0,23,0)
        h:Move(Vector3.zero,false)
        steps(3)
        assert(h:GetRelativeVelocityAtFloor().Magnitude<.001)
        belt.AssemblyLinearVelocity=v(-5,0,0)
        local rel=h:GetRelativeVelocityAtFloor()
        assert(math.abs(rel.X-17)<.001,tostring(rel))
        belt.Material=Enum.Material.Grass
        assert(h.FloorMaterial==Enum.Material.Grass,tostring(h.FloorMaterial))
        belt.CFrame=CFrame.new(40,19.5,0)
        assert(h.FloorMaterial==Enum.Material.Air,tostring(h.FloorMaterial))
        assert((h:GetRelativeVelocityAtFloor()-root.AssemblyLinearVelocity).Magnitude<.001)
        belt.CFrame=CFrame.new(0,19.5,0)
        steps(1)
        belt:Destroy()
        assert(h.FloorMaterial==Enum.Material.Air,tostring(h.FloorMaterial))
    "#);
}

#[test]
fn moving_floor_carries_a_stationary_character_and_is_cached_in_air() {
    run(r#"
        local belt=block(0,1,0,80,2,12)
        belt.AssemblyLinearVelocity=v(6,0,0)
        root.CFrame=CFrame.new(0,5,0)
        h:Move(v(0,0,0),false)
        steps(30)
        assert(math.abs(root.Position.X-3)<0.06,tostring(root.Position))
        assert(math.abs(root.AssemblyLinearVelocity.X-6)<0.02)
        assert(h:GetRelativeVelocityAtFloor().Magnitude<0.01,tostring(h:GetRelativeVelocityAtFloor()))
        walk()
        steps(10)
        assert(math.abs(root.AssemblyLinearVelocity.X-22)<0.02,tostring(root.AssemblyLinearVelocity))
        assert(math.abs(h:GetRelativeVelocityAtFloor().X-16)<0.02)
        h.Jump=true
        steps(2)
        assert(h.FloorMaterial==Enum.Material.Air)
        belt.AssemblyLinearVelocity=v(-10,0,0)
        steps(4)
        local rel=h:GetRelativeVelocityAtFloor()
        assert(math.abs(root.AssemblyLinearVelocity.X-22)<0.02 and math.abs(rel.X-16)<0.02,tostring(rel))
        assert(math.abs(rel.Y-root.AssemblyLinearVelocity.Y)<0.02)
        belt:Destroy()
        steps(60)
        assert(h:GetState()==Enum.HumanoidStateType.Running,h:GetState().Name)
        assert(math.abs(root.AssemblyLinearVelocity.X-16)<0.02,tostring(root.AssemblyLinearVelocity))
        assert(math.abs(h:GetRelativeVelocityAtFloor().X-16)<0.02)
    "#);
}

#[test]
fn jumping_from_a_loose_deck_uses_current_motion_and_requires_contact() {
    run(r#"
        local deck=block(0,1,0,40,2,40)
        deck.CustomPhysicalProperties=PhysicalProperties.new(5,0,0)
        deck.Anchored=false
        deck.AssemblyLinearVelocity=v(3,0,0)
        root.CFrame=CFrame.new(6,5,0)
        h:Move(Vector3.zero,false)
        steps(4)
        assert(h.FloorMaterial~=Enum.Material.Air)
        deck.AssemblyLinearVelocity=v(-7,0,0)
        deck.AssemblyAngularVelocity=v(0,2,0)
        local launch=deck:GetVelocityAtPosition(root.Position)*v(1,0,1)
        h.Jump=true
        steps(1)
        local velocity=root.AssemblyLinearVelocity
        assert(velocity.Y>30,tostring(velocity))
        assert((velocity*v(1,0,1)-launch).Magnitude<.05,tostring(velocity).." expected "..tostring(launch))
        assert((h:GetRelativeVelocityAtFloor()*v(1,0,1)).Magnitude<.05)
    "#);
    run(r#"
        local deck=block(0,1,0,40,2,40)
        deck.Anchored=false
        deck.AssemblyLinearVelocity=v(3,0,0)
        root.CFrame=CFrame.new(6,5,0)
        h:Move(Vector3.zero,false)
        steps(4)
        assert(h.FloorMaterial~=Enum.Material.Air)
        deck:Destroy()
        h.Jump=true
        steps(1)
        assert(root.AssemblyLinearVelocity.Y<0,tostring(root.AssemblyLinearVelocity))
        assert(h.FloorMaterial==Enum.Material.Air)
    "#);
}

#[test]
fn loose_turntable_preserves_orbit_while_translating() {
    run(r#"
        local turn=block(0,1,0,40,2,40)
        turn.CustomPhysicalProperties=PhysicalProperties.new(5,0,0)
        turn.Anchored=false
        turn.AssemblyLinearVelocity=v(3,0,0)
        turn.AssemblyAngularVelocity=v(0,math.pi,0)
        root.CFrame=CFrame.new(6,5,0)
        h:Move(Vector3.zero,false)
        steps(2)
        local horizontal=v(1,0,1)
        local start=(root.Position-turn.Position)*horizontal
        for quarter=1,4 do
            steps(30)
            local expected=CFrame.Angles(0,quarter*math.pi/2,0):VectorToWorldSpace(start)
            local r=(root.Position-turn.Position)*horizontal
            assert((expected-r).Magnitude<.01,tostring(r).." vs "..tostring(expected))
            local tangent=turn.AssemblyLinearVelocity+turn.AssemblyAngularVelocity:Cross(r)
            assert((root.AssemblyLinearVelocity-tangent).Magnitude<.02,tostring(root.AssemblyLinearVelocity))
            assert(h:GetRelativeVelocityAtFloor().Magnitude<.02)
        end
        local launch=root.AssemblyLinearVelocity*horizontal
        h.Jump=true
        steps(6)
        assert(root.Position.Y>7,tostring(root.Position))
        assert((root.AssemblyLinearVelocity*horizontal-launch).Magnitude<.02,tostring(root.AssemblyLinearVelocity))
    "#);
}

#[test]
fn turntable_preserves_radius_and_tangent_velocity_across_full_turns() {
    run(r#"
        local turn=block(0,1,0,80,2,80)
        root.CFrame=CFrame.new(6,5,0)
        h:Move(Vector3.zero,false)
        for _,sign in {1,-1} do
            local omega=sign*math.pi
            turn.AssemblyAngularVelocity=v(0,omega,0)
            for quarter=1,8 do
                steps(30)
                local angle=sign*quarter*math.pi/2
                local offset=v(6*math.cos(angle),0,-6*math.sin(angle))
                assert((root.Position-v(0,5,0)-offset).Magnitude<.002,tostring(root.Position))
                local tangent=v(0,omega,0):Cross(offset)
                assert((root.AssemblyLinearVelocity-tangent).Magnitude<.01,tostring(root.AssemblyLinearVelocity))
                assert(h:GetRelativeVelocityAtFloor().Magnitude<.01)
            end
        end
    "#);
}

#[test]
fn turntable_walk_and_takeoff_use_the_final_contact_point() {
    run(r#"
        local turn=block(0,1,0,80,2,80)
        turn.AssemblyAngularVelocity=v(0,2,0)
        turn.AssemblyLinearVelocity=v(3,0,0)
        root.CFrame=CFrame.new(6,5,0)
        walk()
        steps(20)
        local r=root.Position-v(0,5,0)
        local base=v(3,0,0)+v(0,2,0):Cross(r)
        local walking=v(16,0,0)
        assert((h:GetRelativeVelocityAtFloor()-walking).Magnitude<.001)
        assert((root.AssemblyLinearVelocity-base-walking).Magnitude<.001)
        h.Jump=true
        steps(2)
        assert(h.FloorMaterial==Enum.Material.Air)
        turn.AssemblyAngularVelocity=v(0,-2,0)
        steps(4)
        local horizontal=v(1,0,1)
        assert(((root.AssemblyLinearVelocity-base-walking)*horizontal).Magnitude<.001,
            tostring(root.AssemblyLinearVelocity))
        assert((h:GetRelativeVelocityAtFloor()*horizontal-walking).Magnitude<.001)
    "#);
}

#[test]
fn rolling_floor_reports_velocity_at_the_end_of_each_stride() {
    run(r#"
        local roller=block(0,1,0,40,2,12)
        roller.AssemblyAngularVelocity=v(0,0,2)
        root.CFrame=CFrame.new(0,5,0)
        walk()
        for i=1,10 do
            steps(1)
            local point=v(root.Position.X,2,root.Position.Z)
            local expected=root.AssemblyLinearVelocity-roller:GetVelocityAtPosition(point)
            local actual=h:GetRelativeVelocityAtFloor()
            assert((actual-expected).Magnitude<.001,tostring(actual).." vs "..tostring(expected))
        end
    "#);
}

#[test]
fn spinning_platform_supplies_velocity_at_the_character_not_its_center() {
    run(r#"
        local turn=block(0,1,0,24,2,24)
        turn.AssemblyAngularVelocity=v(0,1,0)
        root.CFrame=CFrame.new(6,5,0)
        h:Move(v(0,0,0),false)
        steps(20)
        assert(root.Position.Z < -1.8 and math.abs((root.Position-v(0,5,0)).Magnitude-6)<0.05,tostring(root.Position))
        assert(h:GetRelativeVelocityAtFloor().Magnitude<0.03,tostring(h:GetRelativeVelocityAtFloor()))
        turn.AssemblyAngularVelocity=v(0,0,0)
        steps(2)
        assert(root.AssemblyLinearVelocity.Magnitude<0.01,tostring(root.AssemblyLinearVelocity))
    "#);
}

#[test]
fn relative_velocity_uses_body_motion_and_not_desired_speed() {
    run(r#"
        block(4,6,0,1,12,10)
        walk()
        steps(30)
        assert(h:GetMoveVelocity().X>15)
        assert(h:GetRelativeVelocityAtFloor().Magnitude<0.01)
        root:Destroy()
        assert(h:GetRelativeVelocityAtFloor()==Vector3.zero)
    "#);
}

#[test]
fn sleeping_character_senses_floor_changes_once_and_can_jump() {
    let (lua, ctx, sched) = tests::hero_world();
    let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1. / 60.);
    lua.load(
        r#"
        h=workspace.Hero.Humanoid
        materials={}
        h:GetPropertyChangedSignal("FloorMaterial"):Connect(function()
            table.insert(materials, h.FloorMaterial.Name)
        end)
        workspace.Baseplate.Material=Enum.Material.Brick
        h:Move(Vector3.xAxis,false)
    "#,
    )
    .exec()
    .unwrap();
    step(10);
    lua.load("h:Move(Vector3.zero,false)").exec().unwrap();
    step(8);
    let state = ensure_state(&lua);
    let before = state.borrow().runs;
    step(10);
    assert_eq!(before, state.borrow().runs);
    lua.load(
        r#"
        assert(table.concat(materials,",")=="Brick",table.concat(materials,","))
        workspace.Baseplate.Material=Enum.Material.Slate
    "#,
    )
    .exec()
    .unwrap();
    step(4);
    lua.load(
        r#"
        assert(table.concat(materials,",")=="Brick,Slate",table.concat(materials,","))
        h.Jump=true
    "#,
    )
    .exec()
    .unwrap();
    step(6);
    lua.load(
        r#"
        assert(table.concat(materials,",")=="Brick,Slate,Air",table.concat(materials,","))
    "#,
    )
    .exec()
    .unwrap();
    step(60);
    lua.load(
        r#"
        assert(table.concat(materials,",")=="Brick,Slate,Air,Slate",table.concat(materials,","))
    "#,
    )
    .exec()
    .unwrap();
}
