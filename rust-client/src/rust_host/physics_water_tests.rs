use super::*;

const SETUP: &str = r#"
    local t, v, cf = workspace.Terrain, Vector3.new, CFrame.new
    local function part(x,y,density)
        local p = Instance.new("Part",workspace)
        p.Size = v(2,2,2)
        p.CFrame = cf(x,y,0)
        p.CustomPhysicalProperties = PhysicalProperties.new(density,0,0)
        return p, Instance.new("BuoyancySensor",p)
    end
    local function fill(material)
        t:FillBlock(cf(0,24,0),v(32,32,32),material or Enum.Material.Water)
    end
    local function near(x,y,tol)
        assert(math.abs(x-y)<(tol or .001),tostring(x).." vs "..tostring(y))
    end
"#;

fn run(scenario: &str) {
    let (lua, _ctx, _sched) = tests::setup_world(Vec::new());
    lua.load(format!("{SETUP}\n{scenario}"))
        .set_name("terrain water")
        .exec()
        .unwrap();
}

#[test]
fn capsule_sensors_and_physics_agree_at_the_waterline() {
    run(r#"
        fill()
        local p,probe=part(0,42,0.25)
        p.Shape=Enum.PartType.Capsule
        p.Size=v(2,6,2)
        local sensor=Instance.new("FluidForceSensor",p)
        local volume=16*math.pi/3
        local function displaced()
            return sensor.BuoyancyForce.Y/workspace.Gravity
        end
        assert(probe.TouchingSurface and not probe.FullySubmerged)
        near(displaced(),volume/8)
        workspace:StepPhysics(1/240,{p})
        assert(p.AssemblyLinearVelocity.Y<0,"a single wet cap should sink")
        p.AssemblyLinearVelocity=Vector3.zero
        p.CFrame=cf(0,40,0)
        near(displaced(),volume/2)
        workspace:StepPhysics(1/240,{p})
        assert(p.AssemblyLinearVelocity.Y>0,"half immersion should lift")
        p.CFrame=cf(0,24,0)
        assert(probe.TouchingSurface and probe.FullySubmerged)
        near(displaced(),volume)
        -- A corner of the bounding box overlaps the pool, but the cap clears it.
        p.CFrame=cf(16.9,42.9,0)
        near(displaced(),0)
        assert(not probe.TouchingSurface,"dry rounded corner")
        p.CFrame=cf(16.6,42.6,0)
        assert(probe.TouchingSurface and displaced()>0,"wet rounded corner")
    "#)
}

#[test]
fn buoyant_crossing_splits_a_dry_rail_at_its_turnaround() {
    run(r#"
        fill()
        workspace.Gravity=3000
        local base=part(0,40.25,1)
        base.Anchored,base.CanCollide=true,false
        local slider=part(0,40.25,1)
        slider.Size=Vector3.one*.25
        local rail=Instance.new("PrismaticConstraint",workspace)
        rail.Attachment0=Instance.new("Attachment",base)
        rail.Attachment1=Instance.new("Attachment",slider)
        rail.LimitsEnabled,rail.Restitution=true,1
        rail.LowerLimit,rail.UpperLimit=-1,1
        -- This noncolliding member still needs its own cached volume.
        local neutral=part(-8,24,1)
        neutral.CanCollide,neutral.CanTouch=false,false
        local buoy=part(1.5,38.85,.01)
        buoy.Size=Vector3.one*.25
        slider.AssemblyLinearVelocity=v(120,0,0)
        workspace:StepPhysics(1/60)
        -- The buoy rises through the extended path after the rail turns.
        -- Its first two kicks are both fully submerged.
        near(slider.Position.X,0)
        near(slider.AssemblyLinearVelocity.X,-120)
        local speed,y=0,38.85
        for n=1,2 do
            speed=(speed+3000*99/120)/(1+100*28/120)
            y+=speed/120
        end
        near(buoy.Position.Y,y)
        near(buoy.AssemblyLinearVelocity.Y,speed)
        near(neutral.Position.Y,24)
        near(neutral.AssemblyLinearVelocity.Y,0)
        -- Move the buoy inside the stop. Its rise must now be interrupted.
        slider.CFrame=base.CFrame
        slider.AssemblyLinearVelocity=v(120,0,0)
        buoy.CFrame=cf(1,39.25,0)
        buoy.AssemblyLinearVelocity=Vector3.zero
        workspace:StepPhysics(1/60)
        assert(buoy.Position.Y<39.25+y-38.85-.01,tostring(buoy.Position))
    "#)
}

#[test]
fn adaptive_stepping_applies_external_force_before_fluid_drag() {
    let (lua,ctx,_) = tests::setup_world(Vec::new());
    for (key,value) in [("PhysicsSteppingMethod",2),("FluidForces",1)] {
        world::set_engine_property(&ctx,"ws",key,json!({"$enum":{"type":key,"value":value}}),None).unwrap();
    }
    let scenario = r#"
        fill()
        workspace.Gravity=0
        workspace.AirDensity=.01
        for _,case in {{.05,7200,1},{.2,18000,2},{.05,60000,4},{.01,15000,2,true}} do
            local density,accel,steps,air=table.unpack(case)
            local p=part(air and 60 or 0,24,density)
            p.Size=Vector3.one
            p.CanCollide=false
            p.EnableFluidForces=air==true
            local drive=Instance.new("BodyForce",p)
            drive.Force=v(p:GetMass()*accel,0,0)
            local h=1/(60*steps)
            local x,speed=p.Position.X,0
            for n=1,steps do
                speed+=accel*h
                if air then
                    local rho=workspace.AirDensity*20^(-24/100000)
                    speed-=.5*rho*speed^2*h/p:GetMass()
                else
                    speed/=1+h*(10+.3*math.min(speed,60))/p:GetMass()
                end
                x+=speed*h
            end
            workspace:StepPhysics(1/60)
            near(p.Position.X,x)
            near(p.AssemblyLinearVelocity.X,speed)
            p:Destroy()
        end
    "#;
    lua.load(format!("{SETUP}\n{scenario}")).exec().unwrap();
}

#[test]
fn adaptive_stepping_samples_buoyancy_after_implicit_drag() {
    let (lua,ctx,_) = tests::setup_world(Vec::new());
    world::set_engine_property(&ctx,"ws","PhysicsSteppingMethod",
        json!({"$enum":{"type":"PhysicsSteppingMethod","value":2}}),None).unwrap();
    let scenario = r#"
        fill()
        workspace.Gravity=3000
        -- The dry part occupies a volume-cache slot before the wet pair.
        -- The neutral part has eight times the volume of the test cube.
        local dry=part(-50,24,1)
        local neutral=part(-10,24,1)
        for _,case in {{2/3,1},{.25,2},{.1,2},{.05,4}} do
            local density,steps=case[1],case[2]
            local p=part(0,24,density)
            p.Size=Vector3.one
            p.CanCollide=false
            local ratio=1/p:GetMass()
            local h=1/(60*steps)
            local y,speed=24,0
            for n=1,steps do
                speed+=3000*h*(ratio-1)
                speed/=1+h*ratio*(10+.3*math.min(math.abs(speed),60))
                y+=speed*h
            end
            workspace:StepPhysics(1/60)
            near(p.Position.Y,y)
            near(p.AssemblyLinearVelocity.Y,speed)
            near(neutral.Position.Y,24)
            near(neutral.AssemblyLinearVelocity.Y,0)
            p:Destroy()
        end
    "#;
    lua.load(format!("{SETUP}\n{scenario}")).exec().unwrap();
}

#[test]
fn dense_snapshot_mesh_respects_drained_and_restored_cells() {
    check_snapshot_mesh([4,4,4],[12,12,20]);
}

#[test]
fn mixed_resolution_snapshot_mesh_respects_drained_and_restored_cells() {
    check_snapshot_mesh([6,3,5],[8,16,16]);
}

fn check_snapshot_mesh(pitch:[usize;3], dimensions:[usize;3]) {
    check_mesh_edits(json!({
            "kind":"voxel_grid","origin":[-24,40,-40],"cell_size":pitch,
            "dimensions":dimensions,"occupancy":vec![true;dimensions.iter().product::<usize>()],
            "material":{"$enum":{"type":"Material","value":2048}}
    }));
}

#[test]
fn distant_water_pools_mesh_respects_drained_and_restored_cells() {
    let mut mesh = pool_geometry([0, 100000]);
    for v in mesh["vertices"].as_array_mut().unwrap() {
        v[0] = json!(v[0].as_i64().unwrap() * 6);
        v[1] = json!(v[1].as_i64().unwrap() * 3 + 16);
        v[2] = json!(v[2].as_i64().unwrap() * 10);
    }
    check_mesh_edits(mesh);
}

fn check_mesh_edits(geometry: Json) {
    let (lua,_,_)=tests::setup_world(vec![json!({
        "id":"lake","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CanCollide":true,"CollisionGeometry":geometry}
    }),json!({
        "id":"bars","class_name":"MeshPart","name":"Bars","parent":"ws",
        "received_creation_complete":true,"properties":{
            "Size":{"$vector3":[48,40,80]},"InitialSize":{"$vector3":[48,40,80]},
            "UnscaledVolume":102400,"Anchored":false,"Massless":false,
            "CFrame":{"$cframe":{"position":[0,60,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
            "PhysicalConfigData":{"$bytes_hex":crate::physical_config::tests::platform_hex(1)}
        }
    })]);
    lua.load(format!("{SETUP}\n{}",r#"
        local p=workspace.Bars
        local probe=Instance.new("BuoyancySensor",p)
        local s=Instance.new("FluidForceSensor",p)
        assert(probe.FullySubmerged)
        t:FillBlock(cf(-16,64,0),v(16,48,80),Enum.Material.Rock)
        near(s.BuoyancyForce.Y/workspace.Gravity,51200,.1)
        near(s.BuoyancyTorque.Z/workspace.Gravity,819200,1)
        t:FillBlock(cf(16,64,0),v(16,48,80),Enum.Material.Rock)
        near(s.BuoyancyForce.Y,0)
        assert(not probe.FullySubmerged)
        t:FillBlock(cf(0,64,0),v(24,48,80),Enum.Material.Rock)
        assert(not probe.TouchingSurface)
        t:FillBlock(cf(14,62,2),v(4,4,4),Enum.Material.Water)
        assert(probe.TouchingSurface)
        near(s.BuoyancyForce.Y/workspace.Gravity,64,.01)
    "#)).exec().unwrap();
}

#[test]
fn sampled_water_in_a_received_hull_gap_produces_no_lift() {
    // More than 512 disjoint cells, all between the two bars. The eight
    // sample columns across X hit wet cells only in the central quarter.
    let mut cells = Vec::new();
    for x in 0..32 {
        for y in 0..32 {
            for z in 0..32 {
                cells.push((12..20).contains(&x) && (x + y + z) % 2 == 0);
            }
        }
    }
    let (lua, _, _) = tests::setup_world(vec![json!({
        "id":"lake","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[-64,0,-64],"cell_size":[4,4,4],
            "dimensions":[32,32,32],"occupancy":cells,
            "material":{"$enum":{"type":"Material","value":2048}}
        }}
    }), json!({
        "id":"bars","class_name":"MeshPart","name":"Bars","parent":"ws",
        "received_creation_complete":true,"properties":{
            "Size":{"$vector3":[128,128,128]},"InitialSize":{"$vector3":[128,128,128]},
            "UnscaledVolume":1398101.33333333,"Anchored":false,"Massless":false,
            "CFrame":{"$cframe":{"position":[0,64,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
            "PhysicalConfigData":{"$bytes_hex":crate::physical_config::tests::platform_hex(1)}
        }
    })]);
    lua.load(format!("{SETUP}\n{}",r#"
        local sensor=Instance.new("FluidForceSensor",workspace.Bars)
        local probe=Instance.new("BuoyancySensor",workspace.Bars)
        near(sensor.BuoyancyForce.Y/workspace.Gravity,0)
        assert(not probe.TouchingSurface,"fragmented water inside the gap")
        t:FillBlock(cf(48,64,0),v(32,128,128),Enum.Material.Water)
        assert(probe.TouchingSurface,"water inside the right bar")
        near(sensor.BuoyancyForce.Y/workspace.Gravity,32*128*128,1)
        near(sensor.BuoyancyTorque.Z/workspace.Gravity,48*32*128*128,10)
    "#)).exec().unwrap();
}

#[test]
fn fragmented_gap_does_not_hide_submerged_bars() {
    let mut cells = Vec::new();
    for x in 0..36 {
        for y in 0..33 {
            for z in 0..32 {
                cells.push(x<12 || x>=24 || ((14..22).contains(&x) && (x+y+z)%2==0));
            }
        }
    }
    let (lua,_,_) = tests::setup_world(vec![json!({
        "id":"lake","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[-72,0,-64],"cell_size":[4,4,4],
            "dimensions":[36,33,32],"occupancy":cells,
            "material":{"$enum":{"type":"Material","value":2048}}
        }}
    }), json!({
        "id":"bars","class_name":"MeshPart","name":"Bars","parent":"ws",
        "received_creation_complete":true,"properties":{
            "Size":{"$vector3":[144,128,128]},"InitialSize":{"$vector3":[144,128,128]},
            "UnscaledVolume":1572864,"Anchored":false,"Massless":false,
            "CFrame":{"$cframe":{"position":[0,64,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
            "PhysicalConfigData":{"$bytes_hex":crate::physical_config::tests::platform_hex(1)}
        }
    })]);
    lua.load(format!("{SETUP}\n{}",r#"
        local probe=Instance.new("BuoyancySensor",workspace.Bars)
        assert(probe.FullySubmerged,"wet bars with a fragmented gap")
        t:FillBlock(cf(42,130,2),v(4,4,4),Enum.Material.Air)
        assert(not probe.FullySubmerged,"hole above the bar")
        t:FillBlock(cf(42,130,2),v(4,4,4),Enum.Material.Water)
        assert(probe.FullySubmerged,"restored headroom")
        t:FillBlock(cf(-42,62,2),v(4,4,4),Enum.Material.Air)
        assert(not probe.FullySubmerged,"hole inside the bar")
        local s=Instance.new("FluidForceSensor",workspace.Bars)
        near(s.BuoyancyForce.Y/workspace.Gravity,1572864-64,1)
    "#)).exec().unwrap();
}

#[test]
fn received_hull_gaps_exclude_water_from_touch_lift_and_overhead() {
    let (lua,_,_)=tests::setup_world(vec![json!({
        "id":"bars","class_name":"MeshPart","name":"Bars","parent":"ws",
        "received_creation_complete":true,"properties":{
            "Size":{"$vector3":[48,4,4]},"InitialSize":{"$vector3":[48,4,4]},
            "UnscaledVolume":512,"Anchored":false,"Massless":false,
            "CFrame":{"$cframe":{"position":[0,22,2],"rotation":[1,0,0,0,1,0,0,0,1]}},
            "PhysicalConfigData":{"$bytes_hex":crate::physical_config::tests::platform_hex(1)}
        }
    })]);
    lua.load(format!("{SETUP}\n{}",r#"
        local p=workspace.Bars
        local probe=Instance.new("BuoyancySensor",p)
        local s=Instance.new("FluidForceSensor",p)
        t:FillBlock(cf(0,22,2),v(8,4,4),Enum.Material.Water)
        assert(not probe.TouchingSurface,"water only in gap")
        near(s.BuoyancyForce.Y,0)
        t:Clear()
        t:FillBlock(cf(-20,22,2),v(8,4,4),Enum.Material.Water)
        near(s.BuoyancyForce.Y/workspace.Gravity,128)
        near(s.BuoyancyTorque.Z/workspace.Gravity,-2560)
        for _,x in {-16,16} do
            t:FillBlock(cf(x,24,2),v(16,8,4),Enum.Material.Water)
        end
        assert(probe.FullySubmerged,"no overhead water needed above gap")
        t:Clear()
        p.Size=v(48,80,80)
        p.CFrame=cf(0,80,0)
        t:FillBlock(cf(0,80,0),v(8,80,80),Enum.Material.Water)
        assert(not probe.TouchingSurface,"800 cells in the gap")
        near(s.BuoyancyForce.Y,0)
        t:Clear()
        for _,x in {-16,16} do
            t:FillBlock(cf(x,82,0),v(16,84,80),Enum.Material.Water)
        end
        assert(probe.FullySubmerged,"fragmented overhead")
        near(s.BuoyancyForce.Y/workspace.Gravity,204800,0.1)
        t:FillBlock(cf(14,122,2),v(4,4,4),Enum.Material.Air)
        assert(not probe.FullySubmerged,"dry patch on the rim")
        t:FillBlock(cf(14,122,2),v(4,4,4),Enum.Material.Water)
        assert(probe.FullySubmerged,"restored overhead")
        t:FillBlock(cf(14,82,2),v(4,4,4),Enum.Material.Air)
        near(s.BuoyancyForce.Y/workspace.Gravity,204800-64,0.1)
        assert(not probe.FullySubmerged,"dry patch inside the body")
        t:FillBlock(cf(14,82,2),v(4,4,4),Enum.Material.Water)
        -- Over 512 disconnected cells between the bars, all created locally.
        for x=-6,6,4 do
            for y=42,122,4 do
                for z=-38,38,4 do
                    if (x+y+z)%8==2 then
                        t:FillBlock(cf(x,y,z),v(4,4,4),Enum.Material.Water)
                    end
                end
            end
        end
        assert(probe.FullySubmerged,"fragmented local gap")
        -- More grid cells than the probe region: use the bounded row walk.
        t:FillBlock(cf(200,80,0),v(80,80,80),Enum.Material.Water)
        assert(probe.FullySubmerged,"distant pool changed coverage")
        t:FillBlock(cf(14,82,2),v(4,4,4),Enum.Material.Air)
        assert(not probe.FullySubmerged,"drained after local fragmentation")
        near(s.BuoyancyForce.Y/workspace.Gravity,204800-64,0.1)
    "#)).exec().unwrap();
}

#[test]
fn underwater_channel_subtracts_displacement_on_the_cut_side_only() {
    run(r#"
        fill()
        local block=part(0,40,1)
        block.Size=v(6,6,4)
        local tool=part(1,38.5,1)
        tool.Size=v(2,2,6)
        local cut=game:GetService("GeometryService"):SubtractAsync(block,{tool})[1]
        block:Destroy()
        tool:Destroy()
        cut.Parent=workspace
        local s=Instance.new("FluidForceSensor",cut)
        local g=workspace.Gravity
        near(s.BuoyancyForce.Y,56*g,.01)
        near(s.BuoyancyTorque.Z,(-16+56/8)*g,.01)
        cut.CFrame=cf(0,40,0)*CFrame.Angles(math.pi,0,0)
        near(s.BuoyancyForce.Y,72*g,.01)
        near(s.BuoyancyTorque.Z,72/8*g,.01)
    "#)
}

#[test]
fn mesh_overhead_excludes_open_channels_but_not_solid_rims() {
    run(r#"
        fill()
        local block=part(0,24,1)
        block.Size=v(16,8,16)
        local tool=part(0,24,1)
        tool.Size=v(8,12,8)
        local ring=game:GetService("GeometryService"):SubtractAsync(block,{tool})[1]
        block:Destroy()
        tool:Destroy()
        ring.Parent=workspace
        local probe=Instance.new("BuoyancySensor",ring)
        assert(probe.FullySubmerged)
        t:FillBlock(cf(0,30,0),v(8,4,8),Enum.Material.Air)
        assert(probe.FullySubmerged,"air over open channel")
        t:FillBlock(cf(6,30,2),v(4,4,4),Enum.Material.Air)
        assert(not probe.FullySubmerged,"missing water over rim")
        t:FillBlock(cf(6,30,2),v(4,4,4),Enum.Material.Water)
        assert(probe.FullySubmerged,"restored rim")
    "#)
}

#[test]
fn closed_mesh_waterline_tracks_rotation_and_center_of_lift() {
    run(r#"
        fill()
        local assets=game:GetService("AssetService")
        local m=assets:CreateEditableMesh()
        local a,b,c,d=m:AddVertex(Vector3.zero),m:AddVertex(v(2,0,0)),m:AddVertex(v(0,2,0)),m:AddVertex(v(0,0,2))
        m:AddTriangle(a,c,b);m:AddTriangle(a,b,d);m:AddTriangle(a,d,c);m:AddTriangle(b,c,d)
        local mesh=assets:CreateMeshPartAsync(Content.fromObject(m))
        mesh.Parent=workspace
        mesh.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
        mesh.CFrame=cf(0,40,0)
        local s=Instance.new("FluidForceSensor",mesh)
        local weight=mesh.Mass*workspace.Gravity
        near(s.BuoyancyForce.Y,weight*7/8,.01)
        near(s.BuoyancyTorque.Z,weight/32,.01)
        near(s.BuoyancyTorque.X,-weight/32,.01)
        mesh.CFrame=cf(0,40,0)*CFrame.Angles(0,0,math.pi)
        near(s.BuoyancyForce.Y,weight/8,.01)
        mesh.CFrame=cf(16,24,0)
        near(s.BuoyancyForce.Y,weight*7/8,.01)
        near(s.BuoyancyTorque.Z,-3*weight/32,.01)
        mesh.CFrame=cf(-16,24,0)
        near(s.BuoyancyForce.Y,weight/8,.01)
        near(s.BuoyancyTorque.Z,3*weight/32,.01)
        -- Two disjoint dry tips each remove one eighth of the volume.
        mesh.CFrame=cf(16,40,0)
        near(s.BuoyancyForce.Y,weight*3/4,.01)
        near(s.BuoyancyTorque.Z,-weight/16,.01)
        near(s.BuoyancyTorque.X,-weight/16,.01)
        mesh.CFrame=cf(16,40,16)
        near(s.BuoyancyForce.Y,weight*5/8,.01)
        near(s.BuoyancyTorque.Z,-weight/32,.01)
        near(s.BuoyancyTorque.X,weight/32,.01)
        mesh.CFrame=cf(16,40,0)*CFrame.Angles(0,0,math.pi/2)
        near(s.BuoyancyForce.Y,weight/8,.01)
        -- At the opposite corner only the bounding box overlaps the water.
        local probe=Instance.new("BuoyancySensor",mesh)
        mesh.CFrame=cf(-16,24,-16)
        assert(probe.TouchingSurface,"tip touches the shore")
        near(s.BuoyancyForce.Y,0,.01)
        mesh.CFrame=cf(-16.25,24,-16.25)
        assert(not probe.TouchingSurface,"dry mesh corner")
        mesh.CFrame=cf(-16.25,24,-16.25)*CFrame.Angles(0,math.pi,0)
        assert(probe.TouchingSurface,"rotated mesh enters the lake")
        mesh.CFrame=cf(0,41,0)
        assert(probe.TouchingSurface and not probe.FullySubmerged,"face-only contact")
        near(s.BuoyancyForce.Y,0,.01)
        mesh.CFrame=cf(0,24,0)
        assert(probe.TouchingSurface and probe.FullySubmerged)
        mesh.Size=v(10,10,10)
        t:FillBlock(cf(6,26,6),v(4,4,4),Enum.Material.Air)
        assert(probe.FullySubmerged,"empty tetrahedron corner")
        t:FillBlock(cf(6,26,6),v(4,4,4),Enum.Material.Water)
        t:FillBlock(cf(6,34,6),v(4,4,4),Enum.Material.Air)
        assert(probe.FullySubmerged,"air above empty tetrahedron corner")
        mesh.CFrame=cf(0,24,0)*CFrame.Angles(0,math.pi,0)
        assert(not probe.FullySubmerged,"air above rotated solid corner")
        mesh.CFrame=cf(0,24,0)
        t:FillBlock(cf(-2,22,-2),v(4,4,4),Enum.Material.Air)
        assert(not probe.FullySubmerged,"dry voxel crosses tetrahedron")
        fill()
        mesh.Size=v(2,2,2)
        near(s.BuoyancyTorque.Magnitude,0,.01)
        workspace:StepPhysics(.1,{mesh})
        near(mesh.AssemblyAngularVelocity.Magnitude,0)
        near(mesh.AssemblyLinearVelocity.Magnitude,0)
        mesh.CFrame=cf(0,40,0)
        workspace:StepPhysics(1/240,{mesh})
        assert(mesh.AssemblyAngularVelocity.Z>0 and mesh.AssemblyAngularVelocity.X<0)
        -- One cell strictly inside the solid, then inside only its bounds.
        fill(Enum.Material.Air)
        t:FillBlock(cf(2,22,2),v(4,4,4),Enum.Material.Water)
        mesh.Size=v(32,32,32)
        mesh.CFrame=cf(12,32,12)
        assert(probe.TouchingSurface and not probe.FullySubmerged)
        mesh.CFrame=cf(-8,32,-8)
        assert(not probe.TouchingSurface)
    "#)
}

#[test]
fn fluid_sensor_uses_the_solver_displacement_and_center() {
    run(r#"
        fill()
        for _,case in {
            {Enum.PartType.Ball, .5, 5/32},
            {Enum.PartType.Cylinder, .5, 1/3-math.sqrt(3)/(4*math.pi)},
            {Enum.PartType.Wedge, 0, .75},
            {Enum.PartType.CornerWedge, 0, .875},
        } do
            local p = part(0,40+case[2],1)
            p.Shape = case[1]
            local s = Instance.new("FluidForceSensor", p)
            near(s.BuoyancyForce.Y, p.Mass*workspace.Gravity*case[3], .01)
            if case[1] == Enum.PartType.Wedge then
                assert(s.BuoyancyTorque.X > 0)
            end
            p.Position = v(0,24,0)
            near(s.BuoyancyTorque.Magnitude, 0, .01)
            p:Destroy()
        end
    "#)
}

#[test]
fn cylinder_and_wedge_bank_lift_follow_each_shore_normal() {
    run(r#"
        fill()
        local p=part(0,24,1)
        local sensor=Instance.new("FluidForceSensor",p)
        local function check(axis, rotation, fraction, offset)
            p.CFrame=cf(v(0,24,0)+axis*16.5)*rotation
            local lift=p.Mass*workspace.Gravity*fraction
            near(sensor.BuoyancyForce.Y,lift,.01)
            local expected=(-axis*offset):Cross(v(0,lift,0))
            near((sensor.BuoyancyTorque-expected).Magnitude,0,.02)
        end
        for _,axis in {v(1,0,0),v(-1,0,0),v(0,0,1),v(0,0,-1)} do
            local r=CFrame.fromMatrix(Vector3.zero,axis:Cross(Vector3.yAxis),axis)
            p.Shape=Enum.PartType.Cylinder
            local f=1/3-math.sqrt(3)/(4*math.pi)
            check(axis,r,f,math.sqrt(3)/(4*math.pi*f))
            p.Shape=Enum.PartType.Wedge
            -- The wet trapezoid is the bottom quarter of the prism.
            check(axis,r,7/16,3/7)
        end
        p.Shape=Enum.PartType.Cylinder
        p.CFrame=cf(0,7.5,0)
        near(sensor.BuoyancyForce.Y,p.Mass*workspace.Gravity*(1/3-math.sqrt(3)/(4*math.pi)),.01)
        near(sensor.BuoyancyTorque.Magnitude,0,.01)
    "#)
}

#[test]
fn sphere_bank_force_and_torque_follow_the_wet_cap() {
    run(r#"
        fill()
        local p = part(0,24,1)
        p.Shape = Enum.PartType.Ball
        local sensor = Instance.new("FluidForceSensor", p)
        -- A cap of height 0.5 on a unit sphere has its centroid 0.675
        -- studs from the center, pointing toward the water.
        local force = p.Mass * workspace.Gravity * 5/32
        for _,axis in {v(1,0,0),v(-1,0,0),v(0,0,1),v(0,0,-1)} do
            p.Position = v(0,24,0)+axis*16.5
            near(sensor.BuoyancyForce.Y, force, .01)
            local expected = (-axis*.675):Cross(v(0,force,0))
            near((sensor.BuoyancyTorque-expected).Magnitude,0,.01)
        end
        p.Position = v(0,7.5,0)
        near(sensor.BuoyancyForce.Y, force, .01)
        near(sensor.BuoyancyTorque.Magnitude,0)
    "#)
}

#[test]
fn sphere_at_a_stepped_shore_uses_octant_moments() {
    run(r#"
        local p = part(0,24,1)
        p.Shape = Enum.PartType.Ball
        local s = Instance.new("FluidForceSensor",p)
        local lift = workspace.Gravity*p.Mass/8
        local function cell(x,y,z)
            t:FillBlock(cf(x,y,z),v(4,4,4),Enum.Material.Water)
        end
        cell(2,22,2)
        near(s.BuoyancyForce.Y,lift,.005)
        near(s.BuoyancyTorque.X,-.375*lift,.01)
        near(s.BuoyancyTorque.Z,.375*lift,.01)
        cell(-2,26,2)
        near(s.BuoyancyForce.Y,2*lift,.005)
        near(s.BuoyancyTorque.X,-.75*lift,.02)
        near(s.BuoyancyTorque.Z,0,.01)
        p.CustomPhysicalProperties = PhysicalProperties.new(.25,0,0)
        workspace:StepPhysics(1/60,{p})
        near(p.AssemblyLinearVelocity.Y,0)
        assert(p.AssemblyAngularVelocity.X<0)
    "#)
}

#[test]
fn sloped_parts_at_water_corners_exclude_empty_space() {
    run(r#"
        t:FillBlock(cf(2,22,2),v(4,4,4),Enum.Material.Water)
        local body,probe=part(0,24,1)
        local s=Instance.new("FluidForceSensor",body)
        for _,shape in {Enum.PartType.Wedge,Enum.PartType.CornerWedge} do
            body.Shape=shape
            if shape==Enum.PartType.Wedge then
                body.Position=v(0,19.25,4.75)
            else
                body.Position=v(0,19.25,-.75)
            end
            assert(not probe.TouchingSurface,tostring(shape))
            near(s.BuoyancyForce.Y,0)
            body.Position=v(0,24,0)
            local g=workspace.Gravity
            if shape==Enum.PartType.Wedge then
                near(s.BuoyancyForce.Y,g,.01)
                near(s.BuoyancyTorque.X,-g/6,.01)
                near(s.BuoyancyTorque.Z,g/2,.01)
            else
                near(s.BuoyancyForce.Y,g/2,.01)
                near(s.BuoyancyTorque.X,-7*g/24,.01)
                near(s.BuoyancyTorque.Z,g/8,.01)
            end
        end
    "#)
}

#[test]
fn rotated_box_at_a_water_corner_uses_triangle_centroid_and_rejects_empty_corners() {
    run(r#"
        t:FillBlock(cf(2,22,2),v(4,4,4),Enum.Material.Water)
        local body,probe=part(0,22,1)
        local s=Instance.new("FluidForceSensor",body)
        local yaw=CFrame.Angles(0,math.pi/4,0)
        body.CFrame=cf(-.8,22,-.8)*yaw
        assert(not probe.TouchingSurface)
        near(s.BuoyancyForce.Y,0)
        for _,offset in {0,.25,.5} do
            body.CFrame=cf(-offset,22,-offset)*yaw
            local leg=math.sqrt(2)-2*offset
            local lift=workspace.Gravity*leg*leg
            near(s.BuoyancyForce.Y,lift,.01)
            near(s.BuoyancyTorque.X,-lift*(leg/3+offset),.01)
            near(s.BuoyancyTorque.Z,lift*(leg/3+offset),.01)
        end
    "#)
}

#[test]
fn tilted_cylinder_uses_the_wet_section_of_each_disk() {
    run(r#"
        t:FillBlock(cf(2,22,2),v(4,4,4),Enum.Material.Water)
        local body,probe=part(0,22,1)
        body.Shape=Enum.PartType.Cylinder
        body.Size=v(4,2,2)
        local sensor=Instance.new("FluidForceSensor",body)
        for _,spin in {0,.4,1.7} do
            body.CFrame=cf(0,22,0)*CFrame.Angles(0,-math.pi/4,0)*CFrame.Angles(spin,0,0)
            -- The wet axial interval is [abs(radial horizontal coordinate),2].
            local g=workspace.Gravity
            local torque=g*15*math.pi/(8*math.sqrt(2))
            near(sensor.BuoyancyForce.Y,g*(2*math.pi-4/3),.08)
            near(sensor.BuoyancyTorque.X,-torque,.08)
            near(sensor.BuoyancyTorque.Z,torque,.08)
        end
        body.CFrame=cf(-1,22,-1)*CFrame.Angles(0,math.pi/4,0)
        assert(not probe.TouchingSurface)
        near(sensor.BuoyancyForce.Y,0)
    "#)
}

#[test]
fn cylinders_at_water_corners_clip_the_disk_and_axial_span() {
    run(r#"
        t:FillBlock(cf(2,22,2),v(4,4,4),Enum.Material.Water)
        local body,probe=part(0,24,1)
        body.Shape=Enum.PartType.Cylinder
        local s=Instance.new("FluidForceSensor",body)
        local lift=workspace.Gravity*body.Mass/8
        local disk=4/(3*math.pi)
        for _,case in {
            {CFrame.identity,.5,disk,v(0,24.8,-.8)},
            {CFrame.Angles(0,0,math.pi/2),disk,disk,v(-.8,24,-.8)},
            {CFrame.Angles(0,math.pi/2,0),disk,.5,v(-.8,24.8,0)},
        } do
            body.CFrame=cf(0,24,0)*case[1]
            near(s.BuoyancyForce.Y,lift,.01)
            near(s.BuoyancyTorque.X,-case[3]*lift,.01)
            near(s.BuoyancyTorque.Z,case[2]*lift,.01)
            body.CFrame=cf(case[4])*case[1]
            assert(not probe.TouchingSurface)
            near(s.BuoyancyForce.Y,0)
        end
        body.CFrame=cf(0,24,0)
        t:FillBlock(cf(-2,26,2),v(4,4,4),Enum.Material.Water)
        near(s.BuoyancyForce.Y,2*lift,.01)
        near(s.BuoyancyTorque.X,-2*disk*lift,.01)
        near(s.BuoyancyTorque.Z,0,.01)
    "#)
}

#[test]
fn dry_ball_beyond_water_corner_gets_no_lift() {
    run(r#"
        t:FillBlock(cf(2,22,2),v(4,4,4),Enum.Material.Water)
        local p,probe = part(0,22,1)
        p.Shape = Enum.PartType.Ball
        local s = Instance.new("FluidForceSensor", p)
        p.Position = v(-.8,22,-.8)
        assert(not probe.TouchingSurface)
        assert(s.BuoyancyForce == Vector3.zero)
        workspace:StepPhysics(1/60,{p})
        near(p.AssemblyLinearVelocity.Y,-workspace.Gravity/60)
        p.Position = v(-.6,22,-.6)
        assert(probe.TouchingSurface and s.BuoyancyForce.Y > 0)
    "#)
}

#[test]
fn stretched_round_parts_displace_only_their_physical_radius() {
    run(r#"
        fill()
        for _,case in {
            {Enum.PartType.Ball, v(2,6,4), 5/32},
            {Enum.PartType.Ball, v(4,6,2), 5/32},
            {Enum.PartType.Cylinder, v(4,6,2), 1/3-math.sqrt(3)/(4*math.pi)},
            {Enum.PartType.Cylinder, v(4,2,6), 1/3-math.sqrt(3)/(4*math.pi)},
        } do
            local body,probe=part(0,42,case[3])
            body.Shape=case[1]
            body.Size=case[2]
            local sensor=Instance.new("FluidForceSensor",body)
            for _,angle in {0,.7,math.pi/2} do
                body.CFrame=cf(0,42,0)*CFrame.Angles(angle,0,0)
                near(sensor.BuoyancyForce.Y,0)
                assert(not probe.TouchingSurface)
                body.CFrame=cf(0,40.5,0)*CFrame.Angles(angle,0,0)
                near(sensor.BuoyancyForce.Y,workspace.Gravity*body.Mass,.01)
                near(sensor.BuoyancyTorque.Magnitude,0,.01)
            end
            workspace:StepPhysics(.25,{body})
            near(body.Position.Y,40.5)
            near(body.AssemblyLinearVelocity.Magnitude,0)
            body:Destroy()
        end
    "#)
}

#[test]
fn round_waterlines_ignore_spin_and_spheres_displace_a_cap() {
    run(r#"
        fill()
        for _,shape in {Enum.PartType.Ball, Enum.PartType.Cylinder} do
            local p,s = part(0,41.1,1)
            p.Shape = shape
            p.CFrame = cf(0,41.1,0)*CFrame.Angles(math.pi/4,0,0)
            assert(not s.TouchingSurface, "rotated dry rim")
            p.CFrame = cf(0,41,0)*CFrame.Angles(math.pi/4,0,0)
            assert(s.TouchingSurface, "tangent rim "..tostring(shape))
            p:Destroy()
        end
        -- The bottom quarter of the diameter encloses 5/32 of the volume.
        for _,angle in {0,math.pi/4} do
            local p = part(0,40.5,5/32)
            p.Shape = Enum.PartType.Ball
            p.CFrame = cf(0,40.5,0)*CFrame.Angles(angle,0,0)
            workspace:StepPhysics(.25,{p})
            near(p.Position.Y,40.5)
            near(p.AssemblyLinearVelocity.Y,0)
            p:Destroy()
        end
    "#)
}

#[test]
fn floating_cylinders_balance_at_the_segment_depth_and_right_themselves() {
    run(r#"
        fill()
        local p = part(0,40.5,1/3-math.sqrt(3)/(4*math.pi))
        p.Shape = Enum.PartType.Cylinder
        p.Size = v(8,2,2)
        workspace:StepPhysics(.25,{p})
        near(p.Position.Y,40.5)
        near(p.AssemblyLinearVelocity.Y,0)
        p.CustomPhysicalProperties = PhysicalProperties.new(.5,0,0)
        for _,sign in {-1,1} do
            p.CFrame = cf(0,40,0)*CFrame.Angles(0,0,sign*.4)
            p.AssemblyAngularVelocity = Vector3.zero
            p.AssemblyLinearVelocity = Vector3.zero
            workspace:StepPhysics(1/60,{p})
            assert(sign*p.AssemblyAngularVelocity.Z < -.1,"lower end should rise")
            near(p.AssemblyLinearVelocity.Y,0)
        end
    "#)
}

#[test]
fn tilted_plank_lifts_its_low_end_without_vertical_drift() {
    run(r#"
        fill()
        local p = part(0,40,.5)
        p.Size = v(10,1,3)
        for _,sign in {-1,1} do
            p.CFrame = cf(0,40,0)*CFrame.Angles(0,0,sign*.25)
            p.AssemblyAngularVelocity = Vector3.zero
            p.AssemblyLinearVelocity = Vector3.zero
            workspace:StepPhysics(1/60,{p})
            assert(sign*p.AssemblyAngularVelocity.Z < -.1,"plank did not right itself")
            near(p.AssemblyLinearVelocity.Y,0)
            workspace:StepPhysics(1,{p})
            near(p.Position.Y,40,.01)
            assert(math.abs(p.CFrame.RightVector.Y)<.05,"plank did not settle")
        end
    "#)
}

#[test]
fn wedge_buoyancy_only_tips_partially_immersed_parts() {
    run(r#"
        fill()
        for _,class in {"WedgePart","CornerWedgePart"} do
            local p = Instance.new(class, workspace)
            p.Size = v(4,2,4)
            p.CustomPhysicalProperties = PhysicalProperties.new(1,0,0)
            p.CFrame = cf(0,24,0)*CFrame.Angles(.4,.7,.6)
            workspace:StepPhysics(.25,{p})
            near(p.AssemblyAngularVelocity.Magnitude,0)
            near(p.AssemblyLinearVelocity.Magnitude,0)
            local wedge = class == "WedgePart"
            p.CustomPhysicalProperties = PhysicalProperties.new(wedge and .75 or .875,0,0)
            p.CFrame = cf(0,40,0)
            workspace:StepPhysics(1/60,{p})
            near(p.AssemblyLinearVelocity.Y,0)
            local spin = p.AssemblyAngularVelocity
            if wedge then
                assert(spin.X > .01, "expected lift under the thin edge")
                near(spin.Z,0)
            else
                assert(spin.X < -.01 and spin.Z < -.01, "expected lift opposite the apex")
            end
            p:Destroy()
        end
    "#)
}

#[test]
fn mixed_cell_replacements_preserve_unmatched_channels_and_water_counts() {
    let (lua,ctx,_sched)=tests::setup_world(vec![]);
    lua.load(format!("{SETUP}\n{}",r#"
        local r=Region3.new(v(0,16,0),v(4,20,4))
        local wide=Region3.new(v(-8,12,-8),v(8,24,8))
        local m=Enum.Material
        local function reset()
            t:WriteVoxelChannels(r,4,{
                SolidMaterial={{{m.Rock}}},SolidOccupancy={{{.5}}},LiquidOccupancy={{{.25}}}
            })
        end
        local function check(mat,solid,water)
            local c=t:ReadVoxelChannels(r,4,{"SolidMaterial","SolidOccupancy","LiquidOccupancy"})
            assert(c.SolidMaterial[1][1][1]==mat,"wrong solid")
            near(c.SolidOccupancy[1][1][1],solid,.005)
            near(c.LiquidOccupancy[1][1][1],water,.005)
        end
        for _,region in {r,wide} do
            reset()
            t:ReplaceMaterial(region,4,m.Water,m.Air)
            check(m.Rock,.5,0)
            reset()
            t:ReplaceMaterial(region,4,m.Rock,m.Air)
            check(m.Air,0,.25)
            local hit=workspace:Raycast(v(2,22,2),v(0,-10,0))
            assert(hit.Material==m.Water)
            near(hit.Position.Y,17,.01)
            reset()
            t:ReplaceMaterial(region,4,m.Rock,m.Water)
            check(m.Air,0,.75)
            reset()
            t:ReplaceMaterial(region,4,m.Rock,m.Sand)
            check(m.Sand,.5,.25)
            t:ReplaceMaterial(region,4,m.Water,m.Sand)
            check(m.Sand,.75,0)
            reset()
            t:ReplaceMaterial(region,4,m.Water,m.Ice)
            check(m.Rock,.75,0)
            t:WriteVoxelChannels(r,4,{
                SolidMaterial={{{m.Rock}}},SolidOccupancy={{{.25}}},LiquidOccupancy={{{.5}}}
            })
            t:ReplaceMaterial(region,4,m.Water,m.Ice)
            check(m.Ice,.75,0)
        end
    "#)).exec().unwrap();
    let id=ctx.borrow().nodes.first_live_id_of_class("Terrain").unwrap();
    assert!(!geometry::terrain_voxels::water::present(&ctx,&id));
}

#[test]
fn mixed_terrain_cell_has_distinct_solid_and_liquid_surfaces() {
    run(r#"
        local m=Enum.Material
        t:WriteVoxelChannels(Region3.new(v(-4,16,-4),v(0,20,0)),4,{
            SolidMaterial={{{m.Rock}}}, SolidOccupancy={{{.5}}}, LiquidOccupancy={{{.25}}}
        })
        local top=16+4*192/255
        local floor=16+4*128/255
        local o,d=v(-2,25,-2),v(0,-14,0)
        local params=RaycastParams.new()
        for _,ignore in {false,true} do
            params.IgnoreWater=ignore
            local height=ignore and floor or top
            local expected=ignore and m.Rock or m.Water
            local ray=workspace:Raycast(o,d,params)
            assert(ray.Material==expected,"wrong layer")
            near(ray.Position.Y,height)
            local box=workspace:Blockcast(cf(o),v(1,1,1),d,params)
            assert(box.Material==expected)
            near(box.Distance,24.5-height,.005)
            local ball=workspace:Spherecast(o,.5,d,params)
            near(ball.Distance,24.5-height,.005)
        end
        assert(workspace:Raycast(v(-2,18.5,-2),d).Material==m.Rock)
        assert(not workspace:Raycast(v(-2,17,-2),-d),"internal face")
        assert(#workspace:GetPartBoundsInRadius(v(-2,18.8,-2),.25)==0)
        assert(#workspace:GetPartBoundsInBox(cf(-2,18.8,-2),v(1,.5,1))==0)
        local p=part(-2,25,10)
        p.Position=o
        workspace:StepPhysics(1,{p})
        near(p.Position.Y,floor+1,.02)
    "#)
}

#[test]
fn welded_force_sensors_follow_terrain_collision_switch() {
    let (lua, ctx, _) = tests::setup_world(vec![]);
    lua.load(format!("{SETUP}\n{}", r#"
        fill()
        -- Only the left pontoon displaces water, 11 studs from the mass center.
        left, gauge = part(-3,24,.25)
        right = part(19,24,.25)
        local weld = Instance.new("WeldConstraint",left)
        weld.Part0=left; weld.Part1=right
        a=Instance.new("FluidForceSensor",left)
        b=Instance.new("FluidForceSensor",right)
        function check(wet)
            local expected = wet and 8*workspace.Gravity or 0
            near(a.BuoyancyForce.Y,expected,.01)
            near(b.BuoyancyForce.Y,expected,.01)
            near(a.BuoyancyTorque.Z,-11*expected,.01)
            near(b.BuoyancyTorque.Z,-11*expected,.01)
            assert(gauge.FullySubmerged,"the water geometry is unchanged")
        end
        check(true)
    "#)).exec().unwrap();
    let terrain = ctx.borrow().nodes.first_live_id_of_class("Terrain").unwrap();
    for enabled in [false, true] {
        world::set_engine_property(&ctx, &terrain, "CanCollide", json!(enabled), None).unwrap();
        lua.load(format!(r#"
            check({enabled})
            left.AssemblyLinearVelocity=Vector3.zero
            workspace:StepPhysics(1/60,{{left}})
            assert((left.AssemblyLinearVelocity.Y>0)=={enabled}, "wrong buoyancy direction")
            assert((left.AssemblyAngularVelocity.Z<-.001)=={enabled}, "wrong buoyancy torque")
        "#)).exec().unwrap();
    }
}

fn pool_geometry(centers: [i32; 2]) -> Json {
    let mut vertices = Vec::new();
    let mut triangles = Vec::new();
    for x in centers {
        let base = vertices.len();
        for [dx,y,z] in [[-4,8,-4],[4,8,-4],[4,24,-4],[-4,24,-4],
                         [-4,8,4],[4,8,4],[4,24,4],[-4,24,4]] {
            vertices.push([x+dx,y,z]);
        }
        for face in [[0,2,1],[0,3,2],[4,5,6],[4,6,7],[0,1,5],[0,5,4],
                     [3,7,6],[3,6,2],[0,4,7],[0,7,3],[1,2,6],[1,6,5]] {
            triangles.push(face.map(|i| i+base));
        }
    }
    json!({"kind":"triangle_mesh","material":2048,"vertices":vertices,"triangles":triangles})
}

#[test]
fn mesh_pool_and_scripted_extension_keep_narrow_drain_and_lift_arm() {
    let mut mesh = pool_geometry([-8,8]);
    for v in mesh["vertices"].as_array_mut().unwrap() {
        for i in [0,2] { v[i] = json!(v[i].as_i64().unwrap()*64); }
    }
    let (lua,ctx,_) = tests::setup_world(vec![json!({
        "id":"pond","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CanCollide":true,"CollisionGeometry":mesh}
    })]);
    // The original mesh ends at X=-256. Extend its top layer to -64.
    lua.load(format!("{SETUP}\nt:FillBlock(cf(-160,22,0),v(192,4,384),Enum.Material.Water)"))
        .exec().unwrap();
    for material in ["Rock","Water","Air","Water"] {
        lua.load(format!("{SETUP}\nt:FillBlock(cf(-66,22,0),v(4,4,384),Enum.Material.{material})"))
            .exec().unwrap();
        let dry = if material=="Water" {0.} else {4.};
        let wet = geometry::terrain_voxels::water::sample(
            &ctx,"pond",[-448.,23.,-192.],[-64.,25.,192.],false);
        let fraction = (384.-dry)/768.;
        assert!((wet.fraction-fraction).abs()<1e-9,"{material}: {wet:?}");
        assert!((wet.gradient-fraction).abs()<1e-9);
        assert!((wet.center[0]+256.+dry*0.5).abs()<1e-9);
    }
}

#[test]
fn closed_terrain_water_mesh_large_lake_edits() {
    let mut mesh = pool_geometry([-8,8]);
    for v in mesh["vertices"].as_array_mut().unwrap() {
        for i in [0,2] { v[i] = json!(v[i].as_i64().unwrap()*64); }
    }
    let (lua, ctx, _) = tests::setup_world(vec![json!({
        "id":"pond","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CanCollide":true,"CollisionGeometry":mesh}
    })]);
    lua.load(format!("{SETUP}\n{}",r#"
        for i=1,12 do
            local p=v(-640+8*i,20,8*i)
            local cell=Region3.new(p,p+v(4,4,4))
            t:FillRegion(cell,4,Enum.Material.Air)
            t:FillRegion(cell,4,Enum.Material.Water)
            local hit=workspace:Raycast(p+v(2,10,2),v(0,-32,0))
            near(hit.Position.Y,24)
        end
    "#)).exec().unwrap();
    assert_eq!(geometry::terrain_geometry(&ctx.borrow(),"pond").unwrap()["triangles"].as_array().unwrap().len(),24);
    lua.load(format!("{SETUP}\n{}",r#"
        local function level(x)
            return workspace:Raycast(v(x,30,2),v(0,-32,0)).Position.Y
        end
        local r=Region3.new(v(-512,20,0),v(-508,24,4))
        near(level(-510),24)
        t:FillRegion(r,4,Enum.Material.Air)
        near(level(-510),20)
        near(level(-514),24)
        near(level(510),24)
        local m=t:ReadVoxels(r,4)
        assert(m[1][1][1]==Enum.Material.Air)
        t:FillRegion(r,4,Enum.Material.Water)
        near(level(-510),24)
        local s=Region3.new(v(508,20,0),v(512,24,4))
        t:ReplaceMaterial(s,4,Enum.Material.Water,Enum.Material.Air)
        near(level(510),20)
        near(level(-510),24)
        local tooBig=Region3.new(v(-768,8,-256),v(768,24,256))
        local ok,why=pcall(function()
            t:ReplaceMaterial(tooBig,4,Enum.Material.Water,Enum.Material.Ice)
        end)
        assert(not ok and string.find(why,"65536"),tostring(why))
        near(level(510),20)
        near(level(-510),24)
        local whole=Region3.new(v(-768,8,-256),v(-256,24,256))
        t:ReplaceMaterial(whole,4,Enum.Material.Water,Enum.Material.Air)
        assert(workspace:Raycast(v(-510,30,2),v(0,-32,0))==nil)
        near(level(510),20)
    "#)).exec().unwrap();
}

#[test]
fn closed_terrain_water_mesh_reads_distant_pools_and_partial_shores() {
    let (lua, ctx, _) = tests::setup_world(vec![json!({
        "id":"pond","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CanCollide":true,"CollisionGeometry":pool_geometry([-8, 100002])}
    })]);
    lua.load(format!("{SETUP}\n{}",r#"
        local r=Region3.new(v(99996,12,-4),v(100012,16,0))
        local m,o=t:ReadVoxels(r,4)
        local c=t:ReadVoxelChannels(r,4,{"LiquidOccupancy"})
        for x,value in ipairs({.5,1,.5,0}) do
            assert(m[x][1][1]==(value>0 and Enum.Material.Water or Enum.Material.Air))
            near(o[x][1][1],value,.003)
            near(c.LiquidOccupancy[x][1][1],value,.003)
        end
        assert(t:CountCells()==40,t:CountCells())
    "#)).exec().unwrap();
    assert_eq!(geometry::terrain_geometry(&ctx.borrow(),"pond").unwrap()["kind"], "triangle_mesh");
}

#[test]
fn closed_terrain_water_mesh_capacity_failure_is_atomic() {
    let (lua, ctx, _) = tests::setup_world(vec![json!({
        "id":"pond","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CanCollide":true,"CollisionGeometry":pool_geometry([-8,100000])}
    })]);
    let epoch = ctx.borrow().nodes.terrain_epoch();
    let bytes = geometry::terrain_voxels::storage_bytes(&ctx);
    lua.load(format!("{SETUP}\n{}",r#"
        local r=Region3.new(v(0,32,0),v(128,288,128))
        local ok,why=pcall(function() t:FillRegion(r,4,Enum.Material.Rock) end)
        assert(not ok and string.find(why,"65536"),tostring(why))
        assert(t:CountCells()==32,t:CountCells())
    "#)).exec().unwrap();
    assert_eq!(ctx.borrow().nodes.terrain_epoch(),epoch);
    assert_eq!(geometry::terrain_voxels::storage_bytes(&ctx),bytes);
    assert_eq!(geometry::terrain_geometry(&ctx.borrow(),"pond").unwrap()["kind"],"triangle_mesh");
    // 32 existing wet cells plus 32 * 2047 new cells fit exactly.
    lua.load(format!("{SETUP}\n{}",r#"
        local r=Region3.new(v(0,32,0),v(128,8220,4))
        t:FillRegion(r,4,Enum.Material.Rock)
        assert(t:CountCells()==65536,t:CountCells())
        local m=t:ReadVoxels(Region3.new(v(-12,8,-4),v(-8,12,0)),4)
        assert(m[1][1][1]==Enum.Material.Water)
    "#)).exec().unwrap();
}

#[test]
fn closed_terrain_water_mesh_noop_brushes_keep_the_original_shell() {
    for centers in [[-10,10],[-8,100000]] {
        let (lua, ctx, _) = tests::setup_world(vec![json!({
            "id":"pond","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
            "properties":{"CanCollide":true,"CollisionGeometry":pool_geometry(centers)}
        })]);
        let epoch = ctx.borrow().nodes.terrain_epoch();
        lua.load(format!("{SETUP}\n{}",r#"
            local wet=Region3.new(v(-12,12,-4),v(-8,16,0))
            local gap=Region3.new(v(0,12,-4),v(4,16,0))
            local m=Enum.Material
            t:FillBall(v(2,14,-2),1,m.Air)
            t:FillRegion(wet,4,m.Water)
            t:ReplaceMaterial(wet,4,m.Air,m.Rock)
            t:ReplaceMaterial(wet,4,m.Rock,m.Ice)
            t:ReplaceMaterial(gap,4,m.Water,m.Ice)
            t:ClearVoxelsAsync_beta(gap,{"LiquidOccupancy"})
        "#)).exec().unwrap();
        assert_eq!(geometry::terrain_geometry(&ctx.borrow(),"pond").unwrap()["kind"], "triangle_mesh");
        assert_eq!(ctx.borrow().nodes.terrain_epoch(),epoch);
        assert!(!geometry::terrain_has_sparse_voxels(&ctx,"pond"));
    }
}

#[test]
fn closed_terrain_water_mesh_rejects_invalid_writes_without_converting() {
    for centers in [[-10,10],[-8,100000]] {
        let (lua, ctx, _) = tests::setup_world(vec![json!({
            "id":"pond","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
            "properties":{"CanCollide":true,"CollisionGeometry":pool_geometry(centers)}
        })]);
        let epoch = ctx.borrow().nodes.terrain_epoch();
        lua.load(format!("{SETUP}\n{}",r#"
            local r=Region3.new(v(-12,12,-4),v(-4,16,0))
            local m,o=t:ReadVoxels(r,4)
            local c=t:ReadVoxelChannels(r,4,{"LiquidOccupancy"})
            t:WriteVoxels(r,4,m,o)
            t:WriteVoxelChannels(r,4,c)
            local p=Vector3int16.new(-3,3,-1)
            local copy=t:CopyRegion(Region3int16.new(p,Vector3int16.new(-1,4,0)))
            t:PasteRegion(copy,p,false)
            t:PasteRegion(copy,p,true)
            o[1][1][1]=0
            o[2][1][1]="bad"
            assert(not pcall(function() t:WriteVoxels(r,4,m,o) end))
            c.LiquidOccupancy[1][1][1]=0
            c.LiquidOccupancy[2][1][1]="bad"
            assert(not pcall(function() t:WriteVoxelChannels(r,4,c) end))
            local after=t:ReadVoxels(r,4)
            assert(after[1][1][1]==Enum.Material.Water)
        "#)).exec().unwrap();
        assert_eq!(geometry::terrain_geometry(&ctx.borrow(),"pond").unwrap()["kind"], "triangle_mesh");
        assert_eq!(ctx.borrow().nodes.terrain_epoch(),epoch);
        assert!(!geometry::terrain_has_sparse_voxels(&ctx,"pond"));
        lua.load(format!("{SETUP}\n{}",r#"
            local r=Region3.new(v(-12,12,-4),v(-4,16,0))
            local c=t:ReadVoxelChannels(r,4,{"LiquidOccupancy"})
            c.LiquidOccupancy[1][1][1]=0
            t:WriteVoxelChannels(r,4,c)
            local m=t:ReadVoxels(r,4)
            assert(m[1][1][1]==Enum.Material.Air and m[2][1][1]==Enum.Material.Water)
        "#)).exec().unwrap();
        assert_ne!(ctx.borrow().nodes.terrain_epoch(),epoch);
    }
}

#[test]
fn closed_terrain_water_mesh_edits_preserve_partial_shorelines() {
    let (lua, ctx, _) = tests::setup_world(vec![json!({
        "id":"pond","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CanCollide":true,"CollisionGeometry":pool_geometry([-10, 10])}
    })]);
    lua.load(format!("{SETUP}\n{}",r#"
        local function hit(x)
            return workspace:Raycast(v(x,30,1),v(0,-28,0))
        end
        local region=Region3.new(v(-16,8,-4),v(-12,24,4))
        assert(hit(-13) and not hit(-15))
        t:FillRegion(region,4,Enum.Material.Air)
        assert(not hit(-13),"drained shoreline still hits")
        assert(hit(-11) and hit(13) and not hit(15),"adjacent shore changed")
        assert(t:CountCells()==40,t:CountCells())
        local other=Region3.new(v(12,8,-4),v(16,24,4))
        t:ReplaceMaterial(other,4,Enum.Material.Water,Enum.Material.Ice)
        assert(hit(13).Material==Enum.Material.Ice and not hit(15))
        local m,o=t:ReadVoxels(other,4)
        assert(m[1][1][1]==Enum.Material.Ice)
        near(o[1][1][1],.5,.003)
    "#)).exec().unwrap();
    assert_eq!(geometry::terrain_geometry(&ctx.borrow(),"pond").unwrap()["cell_size"],json!([2.,4.,4.]));
}

#[test]
fn closed_terrain_water_mesh_edits_do_not_expand_dry_gaps() {
    let (lua, ctx, _) = tests::setup_world(vec![json!({
        "id":"pond","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CanCollide":true,"CollisionGeometry":pool_geometry([-8, 100000])}
    })]);
    lua.load(format!("{SETUP}\n{}",r#"
        local r=Region3.new(v(99996,8,-4),v(100004,24,4))
        local _,far=part(100000,16,1)
        local _,close=part(-8,16,1)
        assert(t:CountCells()==32 and far.FullySubmerged and close.FullySubmerged)
        t:FillRegion(r,4,Enum.Material.Air)
        assert(t:CountCells()==16,"distant pool was not drained")
        assert(not far.TouchingSurface and close.FullySubmerged)
        assert(not workspace:Raycast(v(100002,30,0),v(0,-10,0)))
        t:FillRegion(r,4,Enum.Material.Water)
        assert(t:CountCells()==32 and far.FullySubmerged)
        t:ReplaceMaterial(r,4,Enum.Material.Water,Enum.Material.Rock)
        assert(not far.TouchingSurface and close.FullySubmerged)
        local hit=workspace:Raycast(v(100002,30,0),v(0,-10,0))
        assert(hit and hit.Material==Enum.Material.Rock)
    "#)).exec().unwrap();
    assert!(geometry::terrain_voxels::storage_bytes(&ctx) < 65536);
}

#[test]
fn concave_water_sweeps_cross_drained_bank_and_dry_notch() {
    // Extrude y=10+0.75*abs(x) above the floor y=8.
    let mut vertices=Vec::new();
    let mut triangles=Vec::new();
    for z in [-4,4] {
        for [x,y] in [[-8,8],[8,8],[8,16],[0,10],[-8,16]] {
            vertices.push([x,y,z]);
        }
    }
    for [a,b,c] in [[0,1,3],[1,2,3],[3,4,0]] {
        triangles.extend([[a,c,b],[a+5,b+5,c+5]]);
    }
    for i in 0..5 {
        let j=(i+1)%5;
        triangles.extend([[i,j,j+5],[i,j+5,i+5]]);
    }
    let (lua,_ctx,_)=tests::setup_world(vec![json!({
        "id":"pond","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CollisionGeometry":{"kind":"triangle_mesh","material":2048,
            "vertices":vertices,"triangles":triangles}}
    })]);
    lua.load(format!("{SETUP}\n{}",r#"
        t:FillBlock(cf(-2,14,2),v(4,4,4),Enum.Material.Air)
        local o=v(-3.75,12.4,2)
        for i,cast in ipairs({
            function(o,d) return workspace:Spherecast(o,.15,d) end,
            function(o,d) return workspace:Blockcast(cf(o),v(.3,.3,.3),d) end
        }) do
            assert(not cast(o,v(6,0,0)),"bridged notch")
            local bank=cast(o,v(10,0,0))
            assert(bank and bank.Material==Enum.Material.Water,"missed far bank")
            near(bank.Distance,3.75+3.2-(i==1 and .25 or .35))
            near(bank.Normal.X,-.6)
            near(bank.Normal.Y,.8)
            local back=cast(v(0,12.4,2),v(-7,0,0))
            assert(back and back.Material==Enum.Material.Water,"missed vertical drain wall")
            near(back.Distance,3.85)
            near(back.Normal.X,1)
            assert(not cast(v(6,12.4,2),v(-13,0,0)),"cast began submerged")
            local bottom=cast(o,v(0,-2,0))
            assert(bottom and bottom.Material==Enum.Material.Water,"missed drain floor")
            near(bottom.Distance,.25)
            near(bottom.Normal.Y,1)
        end
    "#)).exec().unwrap();
}

#[test]
fn sloping_water_preserves_primitive_cuts_between_distant_edits() {
    let (lua, ctx, _) = tests::setup_world(vec![json!({
        "id":"pond","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CollisionGeometry":{"kind":"triangle_mesh","material":2048,
            "vertices":[[-4,8,-4],[4,8,-4],[4,16,-4],[-4,8,4],[4,8,4],[4,16,4]],
            "triangles":[[0,2,1],[3,4,5],[0,1,4],[0,4,3],[1,2,5],[1,5,4],[2,0,3],[2,3,5]]}}
    })]);
    let rot = [1.,0.,0.,0.,1.,0.,0.,0.,1.];
    let probe = |shape| physics_water::immersion(&ctx, "pond", "probe", shape,
        [0.,12.5,0.], &rot, [1.;3], false);
    let before = [0,1,2,3,4].map(probe);
    lua.load(format!("{SETUP}\n{}",r#"
        for _,d in {-22,22} do
            t:FillBlock(cf(d,12+d,d),v(4,4,4),Enum.Material.Rock)
        end
    "#)).exec().unwrap();
    for (shape, expected) in before.into_iter().enumerate() {
        let actual = probe(shape as u8);
        assert!((actual.fraction - expected.fraction).abs() < 1e-9,
            "{shape}: {actual:?} vs {expected:?}");
        assert_eq!(actual.center, expected.center);
        assert_eq!(actual.gradient, expected.gradient);
    }
    // A rock in the overhead sensor band cannot make a dry ball touch
    // the bank, even when the ball's bounding box intersects the water.
    lua.load(format!("{SETUP}\n{}",r#"
        t:FillBlock(cf(2,18,2),v(4,4,4),Enum.Material.Rock)
    "#)).exec().unwrap();
    let sense = |y| physics_water::immersion(&ctx, "pond", "probe", 0,
        [0.,y,0.], &rot, [1.;3], true);
    assert!(!sense(13.5).touches);
    assert!(sense(12. + 2_f64.sqrt()).touches);
    assert!(!sense(12.5).submerged);
    // A real override inside the probe still replaces the shell.
    lua.load(format!("{SETUP}\n{}",r#"
        t:FillBlock(cf(0,12,0),v(8,8,8),Enum.Material.Rock)
    "#)).exec().unwrap();
    for shape in 0..=4 {
        assert_eq!(probe(shape).fraction, 0.);
    }
}

#[test]
fn edited_mesh_water_checks_the_actual_submerged_silhouette() {
    let (lua,ctx,_) = tests::setup_world(vec![json!({
        "id":"pond","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CollisionGeometry":{"kind":"triangle_mesh","material":2048,
            "vertices":[[-20,0,-8],[20,0,-8],[20,40,-8],[-20,0,8],[20,0,8],[20,40,8]],
            "triangles":[[0,2,1],[3,4,5],[0,1,4],[0,4,3],[1,2,5],[1,5,4],[2,0,3],[2,3,5]]}}
    })]);
    let h = 0.5_f64.sqrt();
    let rot = [h,0.,-h,0.,1.,0.,h,0.,h];
    let sense = |shape,d:f64| physics_water::immersion(&ctx,"pond","probe",shape,
        [-d,8.,-d],&rot,[1.;3],true);
    // Both the overhead column and the body intersect the positive X/Z
    // quadrant only through empty corners of their bounding boxes.
    for y in [14,10] {
        lua.load(format!("{SETUP}\nt:FillBlock(cf(2,{y},2),v(4,4,4),Enum.Material.Rock)"))
            .exec().unwrap();
        for shape in [0,1] {
            let builds = || geometry::terrain_voxels::water::SHORE_BUILDS.with(|n| n.get());
            let before = builds();
            let clear = sense(shape,0.8);
            assert!(clear.submerged,"{shape} at {y}: {clear:?}");
            assert!(builds()-before<=1,"rebuilt the same shoreline for shape {shape} at {y}");
            let blocked = sense(shape,0.6);
            assert!(blocked.touches && !blocked.submerged,"{shape} at {y}: {blocked:?}");
        }
    }
}

#[test]
fn distant_water_islands_preserve_rotated_shore_moments() {
    let mut vertices = Vec::new();
    let mut triangles = Vec::new();
    for i in 0..65 {
        let base = vertices.len();
        for [x,y,z] in [[-4,8,-4],[4,8,-4],[4,16,-4],[-4,8,4],[4,8,4],[4,16,4]] {
            vertices.push([x + 12*i,y,z]);
        }
        for face in [[0,2,1],[3,4,5],[0,1,4],[0,4,3],[1,2,5],[1,5,4],[2,0,3],[2,3,5]] {
            triangles.push(face.map(|j| base+j));
        }
    }
    let (_lua,ctx,_) = tests::setup_world(vec![json!({
        "id":"pond","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CollisionGeometry":{"kind":"triangle_mesh","material":2048,
            "vertices":vertices,"triangles":triangles}}
    })]);
    // The water clips local Y and Z at their midpoints. About local X
    // the wet prism has unit-mass inertia (1² + 1²)/12.
    let h = 0.5_f64.sqrt();
    let r = [h,-h,0.,h,h,0.,0.,0.,1.];
    let wet = geometry::terrain_voxels::water::sample_bounds(
        &ctx,"pond",[-2.*h,12.-2.*h,3.],[2.*h,12.+2.*h,5.],false,None,None,
        Some(([0.,12.,4.],r,[1.;3],1)),None,Some([h,h,0.]),None);
    assert!((wet.fraction-0.25).abs()<1e-10,"{wet:?}");
    assert!(len3(sub3(wet.center,[h/2.,12.-h/2.,3.5]))<1e-10,"{wet:?}");
    assert!(len3(sub3(wet.spin_load.unwrap(),[h/6.,h/6.,0.]))<1e-10,"{wet:?}");
}

#[test]
fn dense_water_banks_reject_empty_sphere_corners() {
    // All 520 faces lie inside the padded crop, even for the dry probe.
    // The closest point on the first wedge is (3/8, 1/2, 0).
    let mut vertices = Vec::new();
    let mut triangles = Vec::new();
    for i in 0..65 {
        let base = vertices.len();
        for [x,y,z] in [[3,4,0],[5,4,0],[5,5,0],[3,4,1],[5,4,1],[5,5,1]] {
            vertices.push([x as f64/8., y as f64/8., (i*2+z) as f64/256.]);
        }
        for face in [[0,2,1],[3,4,5],[0,1,4],[0,4,3],[1,2,5],[1,5,4],[2,0,3],[2,3,5]] {
            triangles.push(face.map(|j| base+j));
        }
    }
    let (_lua,ctx,_) = tests::setup_world(vec![json!({
        "id":"pond","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CollisionGeometry":{"kind":"triangle_mesh","material":2048,
            "vertices":vertices,"triangles":triangles}}
    })]);
    let ball = |radius:f64| geometry::terrain_voxels::water::sample_bounds(
        &ctx,"pond",[-radius;3],[radius;3],true,Some(([0.;3],radius)),None,None,None,None,None);
    assert!(!ball(0.62).touches);
    assert!(ball(0.625).touches);
    assert!(ball(0.63).touches);
}

#[test]
fn sloping_water_shell_local_buoyancy_and_sensor() {
    let (lua,ctx,_) = tests::setup_world(vec![json!({
        "id":"pond","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CollisionGeometry":{"kind":"triangle_mesh","material":2048,
            "vertices":[[-4,8,-4],[4,8,-4],[4,16,-4],[-4,8,4],[4,8,4],[4,16,4]],
            "triangles":[[0,2,1],[3,4,5],[0,1,4],[0,4,3],[1,2,5],[1,5,4],[2,0,3],[2,3,5]]}}
    })]);
    let wet = geometry::terrain_voxels::water::sample(&ctx,"pond",[-1.,11.,-1.],[1.,13.,1.],false);
    // The sloping shore and the Z bank cut two different faces. A fitted
    // box with the same centroid would miss the XY product of inertia.
    let corner = geometry::terrain_voxels::water::sample_bounds(
        &ctx,"pond",[-1.,11.,3.],[1.,13.,5.],false,None,None,None,None,Some([1.,2.,-3.]),None);
    assert!((corner.fraction-0.25).abs()<1e-10,"{corner:?}");
    let load=corner.spin_load.unwrap();
    assert!(len3(sub3(load,[1./12.,0.5,-4./3.]))<1e-10,"{load:?}");
    assert!((wet.fraction-0.5).abs()<1e-10,"{wet:?}");
    assert!((wet.gradient-0.5).abs()<1e-10,"{wet:?}");
    for (a,b) in wet.center.into_iter().zip([1./3.,12.-1./3.,0.]) {
        assert!((a-b).abs()<1e-10,"{wet:?}");
    }
    let ball = |p: [f64;3],sensor| geometry::terrain_voxels::water::sample_bounds(
        &ctx,"pond",p.map(|v| v-1.),p.map(|v| v+1.),sensor,Some((p,1.)),None,None,None,None,None);
    let h = 0.5_f64.sqrt();
    let cap = ball([0.,12.+h,0.],false);
    let underwater = ball([2.,10.,0.],true);
    assert!(underwater.touches && !underwater.submerged,"{underwater:?}");
    let deep = geometry::terrain_voxels::water::sample_bounds(
        &ctx,"pond",[3.,9.,-0.25],[3.5,9.5,0.25],true,
        Some(([3.25,9.25,0.],0.25)),None,None,None,None,None);
    assert!(deep.touches && deep.submerged,"{deep:?}");
    assert!((cap.fraction-0.15625).abs()<1e-10,"{cap:?}");
    assert!((cap.gradient-0.5625*h).abs()<1e-10,"{cap:?}");
    assert!((cap.center[0]-0.675*h).abs()<1e-10,"{cap:?}");
    let dry = ball([0.,13.5,0.],true);
    assert!(!dry.touches && dry.fraction==0.,"{dry:?}");
    assert!(ball([0.,12.+2.*h,0.],true).touches);
    assert!(!ball([0.,13.,4.8],true).touches,"sphere misses the shore edge");
    assert!(ball([0.,13.,4.+h],true).touches,"sphere tangent to shore edge");
    assert!(ball([0.,13.,4.65],true).touches);
    assert_eq!(ball([0.,13.,4.8],false).fraction,0.);
    assert_eq!(ball([0.,13.,4.+h],false).fraction,0.);
    let quarter = ball([0.,12.,4.],false);
    assert!((quarter.fraction-0.25).abs()<1e-8,"{quarter:?}");
    assert!((quarter.gradient-0.375*h).abs()<1e-8,"{quarter:?}");
    assert!((quarter.center[0]-0.375*h).abs()<1e-8,"{quarter:?}");
    assert!((quarter.center[2]-3.625).abs()<1e-8,"{quarter:?}");
    let slice = ball([0.,12.+h,4.],false);
    assert!((slice.fraction-0.15625/2.).abs()<1e-8,"{slice:?}");
    assert!((slice.gradient-0.5625*h/2.).abs()<1e-8,"{slice:?}");
    let wall = ball([4.5,11.,0.],false);
    assert!((wall.fraction-0.15625).abs()<1e-10,"{wall:?}");
    assert_eq!(wall.gradient,0.);
    // Local Y is normal to the water. At the midpoint, the dry half
    // of a wedge is a similar prism and that of a corner wedge a pyramid.
    let rot = [h,-h,0.,h,h,0.,0.,0.,1.];
    let part = |shape,y,sensor| physics_water::immersion(&ctx,"pond","probe",shape,
        [0.,y,0.],&rot,[1.;3],sensor);
    for (shape,fraction) in [(1,0.5),(2,0.5),(3,0.75),(4,0.875)] {
        let cut = part(shape,12.,false);
        assert!((cut.fraction-fraction).abs()<1e-9,"{shape}: {cut:?}");
        let slope = (part(shape,11.99999,false).fraction-part(shape,12.00001,false).fraction)/2e-5;
        assert!((cut.gradient-slope).abs()<1e-6,"{shape}: {cut:?} vs {slope}");
        assert!(!part(shape,13.6,true).touches,"{shape}");
        assert!(part(shape,12.,true).touches,"{shape}");
    }
    let block = part(1,12.,false);
    // The shoreline ends at z=4, cutting the wet half in two. A rotated
    // cube has a different lift arm here than its enclosing world box.
    let corner = physics_water::immersion(&ctx,"pond","probe",1,[0.,12.,4.],&rot,[1.;3],false);
    assert!((corner.fraction-0.25).abs()<1e-9,"{corner:?}");
    assert!((corner.center[0]-0.5*h).abs()<1e-9,"{corner:?}");
    assert!((corner.center[1]-12.+0.5*h).abs()<1e-9,"{corner:?}");
    assert!((corner.center[2]-3.5).abs()<1e-9,"{corner:?}");
    assert!((corner.gradient-0.25*h).abs()<1e-9,"{corner:?}");
    // In unit coordinates integrate y <= min(x,z) over z <= 1/2.
    let identity = [1.,0.,0.,0.,1.,0.,0.,0.,1.];
    let wedge = physics_water::immersion(&ctx,"pond","probe",3,[0.,12.,4.],&identity,[1.;3],false);
    // Horizontal barrel: the X cap reaches x=1 and the lower rim
    // must reach y=13 at z=4, not merely touch the pool bounds.
    let barrel_sensor = |y| physics_water::immersion(&ctx,"pond","probe",2,
        [0.,y,4.8],&identity,[1.;3],true).touches;
    assert!(!barrel_sensor(13.7));
    assert!(barrel_sensor(13.5));
    let drum = |p,frame:&[f64;9]| physics_water::immersion(&ctx,"pond","probe",2,p,frame,[1.;3],false);
    assert_eq!(drum([0.,13.7,4.8],&identity).fraction,0.);
    assert!(drum([0.,13.5,4.8],&identity).fraction>0.);
    // Two perpendicular planes through the axle leave a quarter disk.
    let q = drum([0.,12.,4.],&rot);
    let arm = 4./(3.*std::f64::consts::PI);
    assert!((q.fraction-0.25).abs()<1e-8,"{q:?}");
    assert!((q.center[0]-arm*h).abs()<1e-8,"{q:?}");
    assert!((q.center[2]-4.+arm).abs()<1e-8,"{q:?}");
    assert!((q.gradient-h/std::f64::consts::PI).abs()<1e-8,"{q:?}");
    assert!((wedge.fraction-5./24.).abs()<1e-9,"{wedge:?}");
    assert!((block.center[0]-0.5*h).abs()<1e-9);
    assert!((block.center[1]-12.+0.5*h).abs()<1e-9);
    let barrel = physics_water::immersion(&ctx,"pond","probe",2,[4.,11.,0.],&rot,[1.;3],false);
    assert!((barrel.fraction-0.5).abs()<1e-9 && barrel.gradient==0.,"{barrel:?}");
    lua.load(format!("{SETUP}\n{}",r#"
        local assets=game:GetService("AssetService")
        local m=assets:CreateEditableMesh()
        local a,b,c,d=m:AddVertex(Vector3.zero),m:AddVertex(v(2,0,0)),m:AddVertex(v(0,2,0)),m:AddVertex(v(0,0,2))
        m:AddTriangle(a,c,b);m:AddTriangle(a,b,d);m:AddTriangle(a,d,c);m:AddTriangle(b,c,d)
        local mesh=assets:CreateMeshPartAsync(Content.fromObject(m))
        mesh.Parent=workspace
        mesh.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
        local s=Instance.new("FluidForceSensor",mesh)
        local weight=mesh.Mass*workspace.Gravity
        -- Local Y follows the shore normal. Removing the upper half
        -- of the height removes just 1/8 of this tetrahedron.
        mesh.CFrame=cf(0,12,0)*CFrame.Angles(0,0,math.pi/4)
        near(s.BuoyancyForce.Y/weight,7/8,.0001)
        -- The slope and the end wall each cut away a distinct 1/8 tip.
        mesh.CFrame=cf(0,12,4)*CFrame.Angles(0,0,math.pi/4)
        near(s.BuoyancyForce.Y/weight,3/4,.0001)
        mesh.CFrame=cf(0,12,-4)*CFrame.Angles(0,0,math.pi/4)
        near(s.BuoyancyForce.Y/weight,1/8,.0001)
        mesh.CFrame=cf(0,12,0)*CFrame.Angles(0,0,-3*math.pi/4)
        near(s.BuoyancyForce.Y/weight,1/8,.0001)
        local probe=Instance.new("BuoyancySensor",mesh)
        mesh.CFrame=cf(0,13.25,0)*CFrame.Angles(0,0,-math.pi/2)
        assert(not probe.TouchingSurface,"dry mesh corner")
        -- At the negative end, only the tip with local Z >= 0
        -- lies inside the pool. It first touches at y=11.
        mesh.CFrame=cf(0,11.25,-4)*CFrame.Angles(0,0,-math.pi/2)
        assert(not probe.TouchingSurface,"empty mesh space crossed the bank")
        mesh.CFrame=cf(0,11,-4)*CFrame.Angles(0,0,-math.pi/2)
        assert(probe.TouchingSurface,"missing tangent mesh contact")
        mesh.CFrame=cf(0,10.75,-4)*CFrame.Angles(0,0,-math.pi/2)
        assert(probe.TouchingSurface and not probe.FullySubmerged)
        mesh:Destroy()
    "#)).exec().unwrap();
    lua.load(format!("{SETUP}\n{}",r#"
        local p,s=part(0,12,.25)
        local _,dry=part(-2,14,1)
        assert(s.TouchingSurface and not s.FullySubmerged)
        assert(not dry.TouchingSurface)
        workspace:StepPhysics(.03,{p})
        assert(p.AssemblyLinearVelocity.Y>0,"no buoyancy")
        t:FillBlock(cf(2,10,2),v(4,4,4),Enum.Material.Rock)
    "#)).exec().unwrap();
    let sample = |z| geometry::terrain_voxels::water::sample(&ctx,"pond",
        [1.,9.,z],[3.,11.,z+2.],false).fraction;
    assert_eq!(sample(1.),0.);
    assert!((sample(-3.)-1.).abs()<1e-10);
    // Rock replaces the positive X half of the rotated cube. The
    // remaining triangular prism has variances (1/9, 1/3, 1/3).
    let drained = geometry::terrain_voxels::water::sample_bounds(
        &ctx,"pond",[-2.*h,10.-2.*h,1.],[2.*h,10.+2.*h,3.],false,None,None,
        Some(([0.,10.,2.],rot,[1.;3],1)),None,Some([1.,2.,-3.]),None);
    assert!((drained.fraction-0.5).abs()<1e-10,"{drained:?}");
    assert!(len3(sub3(drained.center,[-2.*h/3.,10.,2.]))<1e-10,"{drained:?}");
    assert!(len3(sub3(drained.spin_load.unwrap(),[2./3.,8./9.,-4./3.]))<1e-10,"{drained:?}");
    let hemisphere = ball([0.,10.,2.],false);
    assert!((hemisphere.center[0]+0.375).abs()<1e-8,"{hemisphere:?}");
    // At the bank the nearest remaining water is either across the
    // drain wall or above it. Both edges miss the first sphere even
    // though its bounding cube crosses both of them.
    let bank = |d: f64| ball([d,12.-d,4.+d],true);
    assert!(!bank(0.8).touches,"{:?}",bank(0.8));
    assert!(bank(h).touches,"missing tangent at the drained bank");
    assert!(bank(0.6).touches);
    lua.load(format!("{SETUP}\n{}",r#"
        local r=Region3.new(v(-4,8,-4),v(4,16,0))
        local m,o=t:ReadVoxels(r,4)
        local c=t:ReadVoxelChannels(r,4,{"LiquidOccupancy"})
        for x,row in ipairs({{.5,0},{1,.5}}) do
            for y,f in ipairs(row) do
                assert(m[x][y][1]==(f>0 and Enum.Material.Water or Enum.Material.Air))
                near(o[x][y][1],f,.003)
                near(c.LiquidOccupancy[x][y][1],f,.003)
            end
        end
        assert(t:CountCells()==6,t:CountCells())
        local vi=Vector3int16.new
        local saved=t:CopyRegion(Region3int16.new(vi(-1,2,-1),vi(1,4,0)))
        t:FillBlock(cf(2,10,2),v(4,4,4),Enum.Material.Air)
        assert(t:CountCells()==5,t:CountCells())
        local params=RaycastParams.new()
        params.FilterType=Enum.RaycastFilterType.Include
        params.FilterDescendantsInstances={t}
        local function ray(o,d) return workspace:Raycast(o,d,params) end
        assert(not ray(v(2,6,2),v(0,5,0)),"drained floor still hit")
        local floor=ray(v(2,6,2),v(0,10,0))
        assert(floor and floor.Material==Enum.Material.Water)
        near(floor.Position.Y,12)
        near(floor.Normal.Y,-1)
        local wall=ray(v(2,10,2),v(0,0,-6))
        assert(wall and wall.Material==Enum.Material.Water)
        near(wall.Position.Z,0)
        near(wall.Normal.Z,1)
        for _,cast in ipairs({
            function(o,d) return workspace:Spherecast(o,.25,d,params) end,
            function(o,d) return workspace:Blockcast(cf(o),v(.5,.5,.5),d,params) end
        }) do
            assert(not cast(v(2,6,2),v(0,5,0)),"removed bottom face")
            local ceiling=cast(v(2,6,2),v(0,10,0))
            assert(ceiling and ceiling.Material==Enum.Material.Water)
            near(ceiling.Distance,5.75)
            near(ceiling.Normal.Y,-1)
            local side=cast(v(2,10,2),v(0,0,-6))
            assert(side and side.Material==Enum.Material.Water)
            near(side.Distance,1.75)
            near(side.Normal.Z,1)
            params.IgnoreWater=true
            assert(not cast(v(2,10,2),v(0,0,-6)))
            params.IgnoreWater=false
        end
        near(ray(v(2,20,2),v(0,-15,0)).Position.Y,14)
        local slope=workspace:Spherecast(v(2,20,2),.25,v(0,-15,0),params)
        near(slope.Distance,6-.25*math.sqrt(2))
        near(slope.Normal.Y,math.sqrt(.5))
        near(slope.Normal.X,-math.sqrt(.5))
        local box=workspace:Blockcast(cf(2,20,2),v(.5,.5,.5),v(0,-15,0),params)
        near(box.Distance,5.5)
        near(box.Normal.Y,math.sqrt(.5))
        params.IgnoreWater=true
        assert(not ray(v(2,10,2),v(0,0,-6)))
        params.IgnoreWater=false
        t:PasteRegion(saved,vi(4,2,-1),true)
        assert(t:CountCells()==8,t:CountCells())
        local _,copy=t:ReadVoxels(Region3.new(v(16,8,-4),v(24,16,0)),4)
        near(copy[1][1][1],.5,.003)
        near(copy[2][1][1],1)
        near(copy[2][2][1],.5,.003)
    "#)).exec().unwrap();
    assert_eq!(sample(1.),0.);
    assert!((sample(-3.)-1.).abs()<1e-10);
    assert!(!bank(0.8).touches,"air drain left a phantom contact");
    assert!(bank(h).touches);
    lua.load(format!("{SETUP}\n{}",r#"
        t:FillBlock(cf(2,10,-2),v(4,4,4),Enum.Material.Air)
        local params=RaycastParams.new()
        params.FilterType=Enum.RaycastFilterType.Include
        params.FilterDescendantsInstances={t}
        assert(not workspace:Raycast(v(2,10,2),v(0,0,-8),params),"phantom seam between drains")
        assert(not workspace:Spherecast(v(2,10,2),.25,v(0,0,-8),params),"sphere hit drain seam")
        assert(not workspace:Blockcast(cf(2,10,2),v(.5,.5,.5),v(0,0,-8),params),"box hit drain seam")
        local hit=workspace:Raycast(v(2,10,2),v(-5,0,0),params)
        assert(hit and hit.Material==Enum.Material.Water)
        near(hit.Position.X,0)
        near(hit.Normal.X,1)
    "#)).exec().unwrap();
}

#[test]
fn closed_terrain_water_mesh_displaces_only_inside_the_shell() {
    let mut data = pool_geometry([-8, 8]);
    let (lua, ctx, _) = tests::setup_world(vec![json!({
        "id":"pond","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CanCollide":true,"CollisionGeometry":data}
    })]);
    let wet = || geometry::terrain_voxels::water::present(&ctx,"pond");
    assert!(wet());
    lua.load(format!("{SETUP}\n{}",r#"
        assert(t:CountCells()==32)
        local r=Region3.new(v(-12,12,-4),v(12,16,0))
        local m=t:ReadVoxels(r,4)
        local c=t:ReadVoxelChannels(r,4,{"LiquidOccupancy"})
        for x=1,6 do
            local pool=x<=2 or x>=5
            assert(m[x][1][1]==(pool and Enum.Material.Water or Enum.Material.Air))
            assert(c.LiquidOccupancy[x][1][1]==(pool and 1 or 0))
        end
    "#)).exec().unwrap();
    assert_eq!(geometry::terrain_geometry(&ctx.borrow(),"pond").unwrap()["kind"], "triangle_mesh");
    lua.load(format!("{SETUP}\n{}",r#"
        local p,s=part(-8,16,.5)
        local _,other=part(8,16,1)
        local _,gap=part(0,16,1)
        local _,below=part(8,6,1)
        local _,surface=part(8,24,1)
        assert(s.FullySubmerged and other.FullySubmerged)
        assert(not gap.TouchingSurface and not below.TouchingSurface)
        assert(surface.TouchingSurface and not surface.FullySubmerged)
        workspace:StepPhysics(.1,{p})
        assert(p.AssemblyLinearVelocity.Y>0,"no buoyancy")
        t:FillBlock(cf(8,16,0),v(8,8,8),Enum.Material.Rock)
        assert(not other.TouchingSurface,"solid edit did not displace water")
        assert(s.FullySubmerged,"unrelated pool changed")
    "#)).exec().unwrap();
    lua.load(format!("{SETUP}\n{}",r#"
        local _,s=part(-8,16,1)
        local _,other=part(8,16,1)
        t:FillBlock(cf(8,16,0),v(8,8,8),Enum.Material.Air)
        assert(not other.TouchingSurface,"draining rock restored the original water")
        local r=Region3.new(v(-12,12,-4),v(-4,20,4))
        local m=t:ReadVoxels(r,4)
        assert(m[1][1][1]==Enum.Material.Water,"missing unedited water")
        t:FillRegion(r,4,Enum.Material.Air)
        assert(not s.TouchingSurface,"water remained in drained volume")
        assert(t:CountCells()==16,t:CountCells())
        t:Clear()
        assert(t:CountCells()==0)
    "#)).exec().unwrap();
    assert!(!wet());
    data["triangles"].as_array_mut().unwrap().pop();
    world::set_engine_property(&ctx,"pond","CollisionGeometry",data,None).unwrap();
    assert!(!wet(), "an open mesh has no defined volume");
}

#[test]
fn replacing_common_snapshot_material_updates_support_and_water_sensors() {
    let (lua, ctx, _sched) = tests::setup_world(vec![json!({
        "id":"pond","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CanCollide":true,"CollisionGeometry":{
            "kind":"voxel_grid","origin":[-8,8,-4],"cell_size":[8,8,8],
            "dimensions":[2,2,1],"occupancy":[true,true,true,true],
            "material":{"$enum":{"type":"Material","value":896}}
        }}
    })]);
    let wet = || geometry::terrain_voxels::water::present(&ctx,"pond");
    assert!(!wet());
    lua.load(format!("{SETUP}\n{}",r#"
        local m=Enum.Material
        local p=part(-2,28,2)
        local probe,s=part(-2,14,1)
        probe.Anchored=true
        probe.CanCollide=false
        workspace:StepPhysics(.5,{p})
        near(p.Position.Y,25,.02)
        assert(not s.TouchingSurface)
        local r=Region3.new(v(-8,8,-4),v(0,24,4))
        t:ReplaceMaterial(r,4,m.Rock,m.Water)
        assert(s.FullySubmerged,"sensor did not see new water")
        local mat=t:ReadVoxels(Region3.new(v(-4,8,0),v(4,12,4)),4)
        assert(mat[1][1][1]==m.Water and mat[2][1][1]==m.Rock)
        workspace:StepPhysics(.3,{p})
        assert(p.Position.Y<24 and p.Position.Y>17,"stale support or no drag")
    "#)).exec().unwrap();
    assert!(wet());
    lua.load(format!("{SETUP}\nt:ReplaceMaterial(Region3.new(v(-8,8,-4),v(0,24,4)),4,Enum.Material.Water,Enum.Material.Ice)")).exec().unwrap();
    assert!(!wet());
}

#[test]
fn automatic_buoyancy_notices_initial_and_updated_snapshot_water() {
    for wet in [true, false] {
        let grid = |filled| json!({
            "kind":"voxel_grid","origin":[-8,8,-8],"cell_size":[16,32,16],
            "dimensions":[1,1,1],"occupancy":[filled],"materials":[2048]
        });
        let (lua, ctx, sched) = tests::setup_world(vec![json!({
            "id":"lake","class_name":"Terrain","name":"Terrain","parent":"ws","server_owned":true,
            "properties":{"CanCollide":true,"CollisionGeometry":grid(wet)}
        })]);
        lua.load(format!("{SETUP}\nfloat=part(0,24,.5); dry=part(20,24,.5)")).exec().unwrap();
        let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1./60.);
        if !wet {
            step(4);
            lua.load("assert(float.Position.Y==24)").exec().unwrap();
            world::set_engine_property(&ctx,"lake","CollisionGeometry",grid(true),None).unwrap();
        }
        step(4);
        lua.load("assert(float.Position.Y>24,'motion missing'); assert(dry.Position.Y==24)").exec().unwrap();
        step(270);
        lua.load("assert(math.abs(float.Position.Y-40)<.01)").exec().unwrap();
        world::set_engine_property(&ctx,"lake","CollisionGeometry",grid(false),None).unwrap();
        step(6);
        lua.load("assert(float.Position.Y<39.9,'stale snapshot support')").exec().unwrap();
    }
}

#[test]
fn mixed_pool_projected_headroom_excludes_dry_corners() {
    for height in [10.,9.99] {
        let (lua,ctx,_)=tests::setup_world(vec![
            json!({"id":"bank","class_name":"Terrain","parent":"ws","server_owned":true,
                "properties":{"CollisionGeometry":{"kind":"triangle_mesh","material":2048,
                "vertices":[[-7,8,-4],[0,8,-4],[0,8,3],[-7,24,-4],[0,24,-4],[0,24,3]],
                "triangles":[[0,2,1],[3,4,5],[0,1,4],[0,4,3],[1,2,5],[1,5,4],[2,0,3],[2,3,5]]}}}),
            json!({"id":"tank","class_name":"Terrain","parent":"ws","server_owned":true,
                "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[0,8,-4],
                "cell_size":[4,height,8],"dimensions":[1,1,1],"occupancy":[true],"materials":[2048]}}})
        ]);
        // The bank z=x+3 clears the disk and yawed square but cuts their bounds.
        lua.globals().set("full_column",height==10.).unwrap();
        lua.load(r#"
            local assets=game:GetService("AssetService")
            local m=assets:CreateEditableMesh()
            local v=Vector3.new
            local a,b,c,d=m:AddVertex(v(0,0,0)),m:AddVertex(v(4,0,0)),m:AddVertex(v(0,4,0)),m:AddVertex(v(0,0,4))
            m:AddTriangle(a,c,b);m:AddTriangle(a,b,d);m:AddTriangle(a,d,c);m:AddTriangle(b,c,d)
            local mesh=assets:CreateMeshPartAsync(Content.fromObject(m))
            mesh.Parent=workspace
            mesh.CFrame=CFrame.new(0,12,-1.5)
            mesh.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
            local f=Instance.new("FluidForceSensor",mesh)
            local weight=mesh.Mass*workspace.Gravity
            assert(math.abs(f.BuoyancyForce.Y-weight)<.01,tostring(f.BuoyancyForce.Y/weight))
            assert(f.BuoyancyTorque.Magnitude<.01,tostring(f.BuoyancyTorque))
            local sensor=Instance.new("BuoyancySensor",mesh)
            assert(sensor.TouchingSurface and sensor.FullySubmerged==full_column,"initial")
            mesh.CFrame=CFrame.new(0,12,0)
            assert(sensor.TouchingSurface and not sensor.FullySubmerged,"exposed tip")
            assert(f.BuoyancyForce.Y<weight-.01)
            -- Same bounding box, but the dry corner is outside the rotated hull.
            mesh.CFrame=CFrame.new(0,12,0,0,0,-1,0,1,0,1,0,0)
            assert(sensor.TouchingSurface and sensor.FullySubmerged==full_column,"rotated")
            assert(math.abs(f.BuoyancyForce.Y-weight)<.01)
            assert(f.BuoyancyTorque.Magnitude<.01)
        "#).exec().unwrap();
        let upright=[0.,-1.,0.,1.,0.,0.,0.,0.,1.];
        let c=std::f64::consts::FRAC_1_SQRT_2;
        let yaw=[c,0.,c,0.,1.,0.,-c,0.,c];
        let tilt=[0.8*c,-0.6*c,-c,0.6,0.8,0.,0.8*c,-0.6*c,c];
        for (shape,rot,half) in [(0,upright,[2.;3]),(2,upright,[2.;3]),(1,yaw,[2.;3]),
            (3,yaw,[2.;3]),(4,yaw,[2.;3]),(2,yaw,[2.;3]),(2,tilt,[2.,1.,1.])] {
            let wet=geometry::terrain_voxels::water::combined_sample(&ctx,
                &["bank","tank"].map(Arc::from),None,shape,[0.,12.,0.],&rot,half,None,true).unwrap();
            assert!(wet.fraction>=1.-1e-9,"{shape}: {}",wet.fraction);
            assert_eq!(wet.submerged,height==10.,"{shape}: {height} {rot:?}");
        }
    }
}

#[test]
fn long_snapshot_channels_preserve_dry_gaps_across_compaction() {
    let lakes = [0,1].map(|i| json!({
        "id":format!("lake{i}"),"class_name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[0,8,0],
            "cell_size":[1,1,1],"dimensions":[300,1,128],
            "occupancy":(0..300*128).map(|n|n%4==i).collect::<Vec<_>>(),
            "materials":vec![2048;300*128]}}
    }));
    let (_,ctx,_) = tests::setup_world(lakes.into());
    let ids = ["lake0","lake1"].map(Arc::from);
    let center = [150.,8.5,64.];
    let half = [150.,0.5,64.];
    let (_,wet) = physics_water::pool_sample(&ctx,&ids,"probe",1,center,&IDENTITY_ROT,half,None);
    assert!((wet.fraction-0.5).abs()<1e-9,"wet fraction {}",wet.fraction);
    assert!(len3(sub3(wet.center,[150.,8.5,63.]))<1e-8);
}

#[test]
fn wide_snapshot_pools_merge_before_the_fragment_budget() {
    let lakes = [0,4].map(|z| json!({
        "id":format!("lake{z}"),"class_name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[0,8,z],
            "cell_size":[4,4,4],"dimensions":[96,96,1],
            "occupancy":vec![true;96*96],"materials":vec![2048;96*96]}}
    }));
    let (_,ctx,_) = tests::setup_world(lakes.into());
    let center = [192.,200.,4.];
    let half = [192.,192.,4.];
    let ids = ["lake0","lake4"].map(Arc::from);
    let bounds = Aabb3::from_center_extents(center,half);
    let (_,depth) = physics_water::pool_depth(&ctx,&ids,bounds);
    assert!((depth-1.).abs()<1e-9,"combined depth {depth}");
    let (_,wet) = physics_water::pool_sample(&ctx,&ids,"probe",1,center,&IDENTITY_ROT,half,None);
    assert!((wet.fraction-1.).abs()<1e-9,"wet fraction {}",wet.fraction);
    assert!(len3(sub3(wet.center,center))<1e-8);
}

#[test]
fn sloped_and_voxel_lakes_share_wet_volume_without_internal_walls() {
    let (_,ctx,_)=tests::setup_world(vec![
        json!({"id":"ramp","class_name":"Terrain","parent":"ws","server_owned":true,
            "properties":{"CollisionGeometry":{"kind":"triangle_mesh","material":2048,
            "vertices":[[-4,8,-4],[4,8,-4],[4,16,-4],[-4,8,4],[4,8,4],[4,16,4]],
            "triangles":[[0,2,1],[3,4,5],[0,1,4],[0,4,3],[1,2,5],[1,5,4],[2,0,3],[2,3,5]]}}}),
        json!({"id":"tank","class_name":"Terrain","parent":"ws","server_owned":true,
            "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[-4,8,-4],
            "cell_size":[4,4,4],"dimensions":[1,2,2],"occupancy":[true,true,true,true],
            "materials":[2048,2048,2048,2048]}}})
    ]);
    let bounds=Aabb3::from_center_extents([0.,12.,0.],[4.;3]);
    for ids in [["tank","ramp"],["ramp","tank"]] {
        let (_,depth)=physics_water::pool_depth(&ctx,&ids.map(Arc::from),bounds);
        assert!((depth-0.875).abs()<1e-7,"{depth}");
    }
}

#[test]
fn edited_sloping_pool_preserves_overlapping_neighbor_and_refill() {
    let (lua,ctx,_)=tests::setup_world(vec![
        json!({"id":"ramp","name":"Ramp","class_name":"Terrain","parent":"ws","server_owned":true,
            "properties":{"CollisionGeometry":{"kind":"triangle_mesh","material":2048,
            "vertices":[[-4,8,-4],[4,8,-4],[4,16,-4],[-4,8,4],[4,8,4],[4,16,4]],
            "triangles":[[0,2,1],[3,4,5],[0,1,4],[0,4,3],[1,2,5],[1,5,4],[2,0,3],[2,3,5]]}}}),
        json!({"id":"tank","name":"Tank","class_name":"Terrain","parent":"ws","server_owned":true,
            "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[-4,8,-4],
            "cell_size":[4,4,4],"dimensions":[1,2,2],"occupancy":[true,true,true,true],
            "materials":[2048,2048,2048,2048]}}})
    ]);
    let bounds=Aabb3::from_center_extents([0.,12.,0.],[4.;3]);
    let check=|volume:f64| {
        let (_,depth)=physics_water::pool_depth(&ctx,&["tank","ramp"].map(Arc::from),bounds);
        assert!((depth*512.-volume).abs()<1e-6,"{} vs {volume}",depth*512.);
    };
    check(448.);
    lua.load("workspace.Ramp:FillBlock(CFrame.new(-2,10,2),Vector3.one*4,Enum.Material.Air)").exec().unwrap();
    check(448.);
    lua.load("workspace.Ramp:FillBlock(CFrame.new(2,14,2),Vector3.one*4,Enum.Material.Air)").exec().unwrap();
    check(416.);
    lua.load("workspace.Ramp:FillBlock(CFrame.new(2,14,2),Vector3.one*4,Enum.Material.Water)").exec().unwrap();
    check(480.);
}

#[test]
fn overlapping_sloped_lakes_share_displacement_and_buoyancy_center() {
    for reverse in [false,true] {
        let lakes=[0,2].into_iter().enumerate().map(|(i,x)| {
            let mut triangles=[[0,2,1],[3,4,5],[0,1,4],[0,4,3],[1,2,5],[1,5,4],[2,0,3],[2,3,5]];
            if (i==1)==reverse {for face in &mut triangles {face.swap(1,2);}}
            json!({"id":format!("pond{i}"),"class_name":"Terrain","name":format!("Lake{i}"),
                "parent":"ws","server_owned":true,"properties":{"CanCollide":true,
                "CollisionGeometry":{"kind":"triangle_mesh","material":2048,
                    "vertices":[[x,8,0],[x+4,8,0],[x+4,12,0],[x,8,4],[x+4,8,4],[x+4,12,4]],
                    "triangles":triangles}}})
        }).collect();
        let (lua,_ctx,_sched)=tests::setup_world(lakes);
        lua.load(r#"
            workspace.Gravity=100
            local p=Instance.new("Part",workspace)
            p.CanCollide=false
            p.Position=Vector3.new(3,10,2)
            p.Size=Vector3.new(6,4,4)
            p.CustomPhysicalProperties=PhysicalProperties.new(.5,0,0)
            local f=Instance.new("FluidForceSensor",p)
            -- Cross-section: y=x on [0,4], then y=x-2 on [4,6].
            assert(math.abs(f.BuoyancyForce.Y-5600)<.1,tostring(f.BuoyancyForce))
            assert(math.abs(f.BuoyancyTorque.Z-4000)<.1,tostring(f.BuoyancyTorque))
            workspace:StepPhysics(.004,{p})
            assert(p.AssemblyLinearVelocity.Y>0 and p.AssemblyAngularVelocity.Z>0)
        "#).exec().unwrap();
    }
}

#[test]
fn joined_lakes_upright_cylinder_preserves_waterline_and_spin() {
    let lakes=[-4,0].into_iter().enumerate().map(|(i,x)|json!({
        "id":format!("lake{i}"),"class_name":"Terrain","parent":"ws","server_owned":true,
        "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[x,8,-4],
            "cell_size":[4,4,4],"dimensions":[1,2,2],"occupancy":vec![true;4],
            "materials":vec![2048;4]}}
    })).collect();
    let (_,ctx,_)=tests::setup_world(lakes);
    for sign in [-1.,1.] {
        let rot=[0.,-sign,0.,sign,0.,0.,0.,0.,1.];
        let wet=geometry::terrain_voxels::water::combined_sample(&ctx,
            &["lake0","lake1"].map(Arc::from),None,2,[0.,16.,0.],&rot,[3.,2.,2.],
            Some([1.,2.,-1.]),false).unwrap();
        assert!((wet.fraction-0.5).abs()<1e-9);
        assert!((wet.gradient-1./6.).abs()<1e-9,"gradient {}",wet.gradient);
        assert!(len3(sub3(wet.center,[0.,14.5,0.]))<1e-9);
        // Radius 2, wet height 3: transverse inertia 1+9/12, axial inertia 2.
        assert!(len3(sub3(wet.spin_load.unwrap(),[1.75,4.,-1.75]))<1e-9);
    }
}

#[test]
fn joined_lakes_sensor_tracks_quarter_turns_edits_and_motion() {
    let lakes=[-4,0].into_iter().enumerate().map(|(i,x)|json!({
        "id":format!("lake{i}"),"class_name":"Terrain","name":format!("Lake{i}"),
        "parent":"ws","server_owned":true,"properties":{"CollisionGeometry":{
            "kind":"voxel_grid","origin":[x,8,-4],"cell_size":[4,4,4],
            "dimensions":[1,3,2],"occupancy":vec![true;6],"materials":vec![2048;6]
        }}
    })).collect();
    let (lua,ctx,sched)=tests::setup_world(lakes);
    lua.globals().set("dispatch",lua.create_function(move |lua,()| {
        tests::pump_frames(lua,&ctx,&sched,1,1./60.);
        Ok(())
    }).unwrap()).unwrap();
    lua.load(r#"
        for _,shape in {Enum.PartType.Cylinder,Enum.PartType.Block} do
            local p=Instance.new("Part",workspace)
            p.Anchored=true
            p.Size=Vector3.new(6,4,4)
            p.Shape=shape
            local s=Instance.new("BuoyancySensor",p)
            local changes=0
            s:GetPropertyChangedSignal("FullySubmerged"):Connect(function() changes+=1 end)
            for _,angle in {math.pi/2,-math.pi/2} do
                p.CFrame=CFrame.new(0,13,0)*CFrame.Angles(0,0,angle)
                assert(s.FullySubmerged and s.TouchingSurface,tostring(shape).." at exact depth")
                p.Position+=Vector3.yAxis*.01
                assert(not s.FullySubmerged and s.TouchingSurface,"shallow")
            end
            p.Position=Vector3.new(0,13,0)
            assert(s.FullySubmerged)
            local function fill(material)
                workspace.Lake1:FillBlock(CFrame.new(2,18,2),Vector3.one*4,material)
                s:Sense()
            end
            fill(Enum.Material.Air)
            assert(not s.FullySubmerged and s.TouchingSurface,"drained")
            fill(Enum.Material.Water)
            dispatch()
            assert(s.FullySubmerged and changes==7,"refill "..changes)
            p:Destroy()
        end
    "#).exec().unwrap();
}

#[test]
fn overlapping_snapshot_lakes_displace_each_volume_once() {
    let lakes=[-6,-2,-2].into_iter().enumerate().map(|(i,x)|json!({
        "id":format!("lake{i}"),"class_name":"Terrain","name":format!("Lake{i}"),
        "parent":"ws","server_owned":true,"properties":{"CanCollide":true,"CollisionGeometry":{
            "kind":"voxel_grid","origin":[x,8,-8],"cell_size":[4,4,4],
            "dimensions":[2,8,4],"occupancy":vec![true;64],"materials":vec![2048;64]
        }}
    })).collect();
    let (lua,_ctx,_sched)=tests::setup_world(lakes);
    lua.load(r#"
        workspace.Gravity=100
        for _,shape in {Enum.PartType.Block,Enum.PartType.Ball,Enum.PartType.Cylinder} do
            local p=Instance.new("Part",workspace)
            p.Position=Vector3.new(0,20,0)
            p.Shape=shape
            p.Size=Vector3.one*8
            p.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
            local f=Instance.new("FluidForceSensor",p)
            assert(math.abs(f.BuoyancyForce.Y-100*p.Mass)<.1,tostring(f.BuoyancyForce))
            assert(f.BuoyancyTorque.Magnitude<.1,tostring(f.BuoyancyTorque))
            assert(Instance.new("BuoyancySensor",p).FullySubmerged)
            workspace:StepPhysics(.05,{p})
            assert(math.abs(p.Position.Y-20)<.001)
            p:Destroy()
        end
        -- The union covers x=[-1,6] of an eight-stud block centered at 3.
        local p=Instance.new("Part",workspace)
        p.Position=Vector3.new(3,20,0)
        p.Size=Vector3.one*8
        local f=Instance.new("FluidForceSensor",p)
        assert(math.abs(f.BuoyancyForce.Y-44800)<.1,tostring(f.BuoyancyForce))
        assert(math.abs(f.BuoyancyTorque.Z+22400)<.1,tostring(f.BuoyancyTorque))
        assert(not Instance.new("BuoyancySensor",p).FullySubmerged)
    "#).exec().unwrap();
}

#[test]
fn independent_snapshot_lakes_drive_forces_in_each_pool() {
    let lakes = [-40,40].map(|x|json!({
        "id":format!("lake{x}"),"class_name":"Terrain","name":format!("Lake{x}"),
        "parent":"ws","server_owned":true,"properties":{"CanCollide":true,"CollisionGeometry":{
            "kind":"voxel_grid","origin":[x-8,8,-8],"cell_size":[4,4,4],
            "dimensions":[4,8,4],"occupancy":vec![true;128],"materials":vec![2048;128]
        }}
    }));
    let (lua,_ctx,_sched)=tests::setup_world(lakes.into());
    lua.load(r#"
        workspace.Gravity=100
        local parts={}
        for _,x in {-40,40} do
            local p=Instance.new("Part",workspace)
            p.Position=Vector3.new(x,20,0)
            p.Size=Vector3.one*2
            p.CustomPhysicalProperties=PhysicalProperties.new(.5,0,0)
            local s=Instance.new("BuoyancySensor",p)
            assert(s.FullySubmerged,"dry pool "..x)
            local f=Instance.new("FluidForceSensor",p)
            assert(math.abs(f.BuoyancyForce.Y-800)<.01,"force "..x.." "..tostring(f.BuoyancyForce))
            table.insert(parts,p)
        end
        workspace:StepPhysics(.1,parts)
        assert(parts[1].Position.Y>20 and parts[2].Position.Y>20,"missing lift")
        assert(math.abs(parts[1].Position.Y-parts[2].Position.Y)<.001)
    "#).exec().unwrap();
}

#[test]
fn snapshot_water_drives_buoyancy_drag_and_sensors() {
    let (lua, _ctx, _sched) = tests::setup_world(vec![json!({
        "id":"lake", "class_name":"Terrain", "name":"Terrain", "parent":"ws",
        "server_owned":true, "properties":{"CanCollide":true,"CollisionGeometry":{
            "kind":"voxel_grid", "origin":[-10,8,-6], "cell_size":[5,2,3],
            "dimensions":[4,16,4], "occupancy":vec![true;256],
            "materials":(0..256).map(|i| if i<192 {2048} else {1280}).collect::<Vec<_>>()
        }}
    })]);
    lua.load(format!("{SETUP}\n{}",r#"
        local p,s=part(-4,20,.4)
        local dense,d=part(2,30,2)
        local dry,air=part(12,30,2)
        assert(s.FullySubmerged and s.TouchingSurface,"snapshot water missing")
        assert(not air.TouchingSurface,"outside lake")
        local edge,e=part(-7,41,1)
        edge.Anchored=true
        assert(e.TouchingSurface and not e.FullySubmerged,"surface contact")
        edge.Position=v(-7,35,0)
        assert(e.FullySubmerged,"four studs overhead")
        edge.Position=v(-7,35.1,0)
        assert(not e.FullySubmerged,"shallow coverage")
        workspace:StepPhysics(.2,{p,dense,dry})
        assert(p.Position.Y>20,"no buoyancy")
        assert(dense.Position.Y<30 and dense.Position.Y>dry.Position.Y,"no drag")
        for _=1,3 do workspace:StepPhysics(1,{p}) end
        near(p.Position.Y,40.2,.2)
        local edited,probe=part(-6,22,1)
        edited.Anchored=true
        edited.Position=v(-6,22,2)
        assert(probe.FullySubmerged)
        t:FillBlock(cf(-6,22,2),v(4,4,4),Enum.Material.Rock)
        assert(not probe.TouchingSurface and not probe.FullySubmerged,"solid edit")
        edited.Position=v(-4,22,2)
        assert(probe.TouchingSurface and not probe.FullySubmerged,"partial edit")
        edited.Position=v(-6,22,2)
        t:FillBlock(cf(-6,22,2),v(4,4,4),Enum.Material.Water)
        assert(probe.FullySubmerged,"water edit")
    "#)).exec().unwrap();
}

#[test]
fn sloped_submersion_excludes_empty_space_beneath_the_overhead_layer() {
    run(r#"
        fill()
        local p,s=part(0,24,1)
        p.Anchored=true
        p.Size=v(10,18,18)
        t:FillBlock(cf(2,26,-10),v(4,4,4),Enum.Material.Air)
        for _,shape in {Enum.PartType.Wedge,Enum.PartType.Cylinder} do
            p.Shape=shape
            p.CFrame=cf(0,19,0)
            assert(s.FullySubmerged,tostring(shape))
            p.CFrame=cf(0,26,0)*CFrame.Angles(0,math.pi,0)
            assert(not s.FullySubmerged,tostring(shape))
        end
    "#)
}

#[test]
fn cylinder_overhead_tracks_projected_barrel_and_elliptical_caps() {
    run(r#"
        local p,s=part(0,24,1)
        p.Anchored=true
        p.Shape=Enum.PartType.Cylinder
        p.Size=v(16,4,4)
        for _,tilt in {0,math.asin(.6),-math.asin(.6)} do
            fill()
            local y=if tilt==0 then 26 else 24
            local gap=cf(6,if tilt==0 then 30 else 34,6)
            t:FillBlock(gap,v(4,4,4),Enum.Material.Air)
            for _,spin in {0,1.1} do
                local pose=CFrame.Angles(0,0,tilt)*CFrame.Angles(spin,0,0)
                p.CFrame=cf(0,y,0)*CFrame.Angles(0,math.pi/4,0)*pose
                assert(s.FullySubmerged,"dry corner outside cylinder")
                p.CFrame=cf(0,y,0)*CFrame.Angles(0,-math.pi/4,0)*pose
                assert(not s.FullySubmerged,"missing water over barrel")
            end
        end
        -- End of the projected barrel at x=6.4. Only the elliptical cap
        -- reaches into the missing cell starting at x=8 after translation.
        fill()
        t:FillBlock(cf(10,34,2),v(4,4,4),Enum.Material.Air)
        local rot=CFrame.Angles(0,0,math.asin(.6))
        p.CFrame=cf(.6,24,0)*rot
        assert(not s.FullySubmerged,"missing water over cap")
        p.CFrame=cf(.6,24,-1.5)*rot
        assert(s.FullySubmerged,"dry corner outside ellipse")
    "#)
}

#[test]
fn overhead_coverage_follows_rotated_polyhedron_footprints() {
    run(r#"
        local p,s=part(0,24,1)
        p.Anchored=true
        p.Size=v(8,8,8)
        for _,shape in {Enum.PartType.Block,Enum.PartType.Wedge,Enum.PartType.CornerWedge} do
            fill()
            p.Shape=shape
            p.CFrame=cf(0,24,0)*CFrame.Angles(0,math.pi/4,0)
            t:FillBlock(cf(6,30,6),v(4,4,4),Enum.Material.Air)
            assert(s.FullySubmerged,"dry cell outside rotated footprint: "..tostring(shape))
            t:FillBlock(cf(6,30,2),v(4,4,4),Enum.Material.Air)
            assert(not s.FullySubmerged,"dry strip over projected tip: "..tostring(shape))
            t:FillBlock(cf(6,30,2),v(4,4,4),Enum.Material.Water)
            assert(s.FullySubmerged,"refilled tip: "..tostring(shape))
        end
        -- On its side a wedge casts a triangular, not rectangular, footprint.
        fill()
        p.Shape=Enum.PartType.Wedge
        p.Size=v(8,16,16)
        p.CFrame=cf(0,24,0)*CFrame.Angles(0,0,math.pi/2)
        t:FillBlock(cf(-6,30,-6),v(4,4,4),Enum.Material.Air)
        assert(s.FullySubmerged,"gap above empty side of wedge")
        p.CFrame=cf(0,24,0)*CFrame.Angles(0,0,-math.pi/2)
        assert(not s.FullySubmerged,"gap above solid side of wedge")
    "#);
}

#[test]
fn fragmented_pool_sensor_ignores_water_outside_round_footprint() {
    for scripted in [false, true] {
        check_fragmented_sensor(scripted);
    }
}

fn check_fragmented_sensor(scripted: bool) {
    let mut cells = Vec::new();
    for x in -16_i32..16 {
        for y in 0..9 {
            for z in -16_i32..16 {
                let near = |n: i32| n.max(-n-1).max(0);
                let inside = near(x).pow(2) + near(z).pow(2) < 16*16;
                cells.push(inside || (x+y+z)%2 == 0);
            }
        }
    }
    let (lua, _, _) = tests::setup_world(vec![json!({
        "id":"lake", "class_name":"Terrain", "name":"Terrain", "parent":"ws",
        "server_owned":true, "properties":{"CanCollide":true,"CollisionGeometry":{
            "kind":"voxel_grid", "origin":[-64,8,-64], "cell_size":[4,4,4],
            "dimensions":[32,9,32], "occupancy":cells,
            "material":{"$enum":{"type":"Material","value":2048}}
        }}
    })]);
    if scripted {
        lua.load(format!("{SETUP}\n{}", r#"
            t:Clear()
            t:FillBlock(cf(0,26,0),v(128,36,128),Enum.Material.Water)
            for x=-16,15 do
                for z=-16,15 do
                    local dx,dz=math.max(x,-x-1),math.max(z,-z-1)
                    if dx*dx+dz*dz>=256 then
                        for y=0,8 do
                            if (x+y+z)%2~=0 then
                                t:FillBlock(cf(4*x+2,4*y+10,4*z+2),v(4,4,4),Enum.Material.Air)
                            end
                        end
                    end
                end
            end
        "#)).exec().unwrap();
    }
    lua.load(format!("{SETUP}\n{}", r#"
        local p,s=part(0,24,1)
        p.Anchored=true
        p.Shape=Enum.PartType.Cylinder
        p.Size=v(32,128,128)
        p.CFrame=cf(0,24,0)*CFrame.Angles(0,0,math.pi/2)
        assert(s.FullySubmerged,"fragmented dry corners are outside the disk")
        local force=Instance.new("FluidForceSensor",p)
        local volume=math.pi*64*64*32
        near(force.BuoyancyForce.Y/workspace.Gravity,volume,.1)
        for _,y in {14,42} do
            -- One complete cell inside the disk, or just above the top.
            t:FillBlock(cf(54,y,2),v(4,4,4),Enum.Material.Rock)
            near(force.BuoyancyForce.Y/workspace.Gravity,volume-(if y==14 then 64 else 0),.1)
            near(force.BuoyancyTorque.Z/workspace.Gravity,if y==14 then -54*64 else 0,.1)
            t:FillBlock(cf(54,y,2),v(4,4,4),Enum.Material.Water)
            near(force.BuoyancyForce.Y/workspace.Gravity,volume,.1)
        end
        for _,y in {14,42} do
            t:FillBlock(cf(62,y,2),v(4,4,4),Enum.Material.Rock)
            assert(not s.FullySubmerged,"missing water over or inside the disk")
            t:FillBlock(cf(62,y,2),v(4,4,4),Enum.Material.Water)
            assert(s.FullySubmerged,"restored disk")
        end
    "#)).exec().unwrap();
}

#[test]
fn large_round_sensor_checks_actual_rim_across_dense_water() {
    for snapshot in [false, true] {
        let (lua, _, _) = tests::setup_world(vec![json!({
            "id":"lake", "class_name":"Terrain", "name":"Terrain", "parent":"ws",
            "server_owned":true, "properties":{"CanCollide":true,"CollisionGeometry":{
                "kind":"voxel_grid", "origin":[-48,8,-48], "cell_size":[4,4,4],
                "dimensions":[24,25,24], "occupancy":vec![true;14400],
                "material":{"$enum":{"type":"Material","value":2048}}
            }}
        })]);
        if !snapshot {
            lua.load(format!("{SETUP}\nt:Clear(); t:FillBlock(cf(0,58,0),v(96,100,96),Enum.Material.Water)"))
                .exec().unwrap();
        }
        lua.load(format!("{SETUP}\n{}", r#"
            local p,s=part(0,56,1)
            p.Anchored=true
            p.Size=v(96,96,96)
            local function cell(x,y,z,mat)
                t:FillBlock(cf(x,y,z),v(4,4,4),mat)
            end
            for _,shape in {Enum.PartType.Ball,Enum.PartType.Cylinder} do
                p.Shape=shape
                p.CFrame=cf(0,56,0)*CFrame.Angles(0,0,math.pi/2)
                cell(46,58,46,Enum.Material.Rock)
                cell(46,106,46,Enum.Material.Rock)
                assert(s.FullySubmerged,"dry corner outside circular footprint")
                cell(46,106,2,Enum.Material.Rock)
                assert(not s.FullySubmerged,"overhead gap above rim")
                cell(46,106,2,Enum.Material.Water)
                assert(s.FullySubmerged,"overhead repaired")
                cell(46,58,2,Enum.Material.Rock)
                assert(not s.FullySubmerged,"gap inside rim")
                cell(46,58,2,Enum.Material.Water)
            end
            p.Shape=Enum.PartType.Block
            assert(not s.FullySubmerged,"dry corner inside box")
        "#)).exec().unwrap();
    }
}

#[test]
fn round_submersion_ignores_dry_corners_but_requires_water_over_the_rim() {
    run(r#"
        fill()
        local p,s=part(0,24,1)
        p.Anchored=true
        p.Size=v(10,10,10)
        local function cell(x,y,z,mat)
            t:FillBlock(cf(x,y,z),v(4,4,4),mat)
        end
        for _,shape in {Enum.PartType.Ball,Enum.PartType.Cylinder,Enum.PartType.Capsule} do
            p.Shape=shape
            p.CFrame=cf(0,24,0)*CFrame.Angles(0,0,math.pi/2)
            cell(6,26,6,Enum.Material.Air)
            cell(6,34,6,Enum.Material.Air)
            assert(s.FullySubmerged,"dry corner outside circular footprint")
            cell(6,34,2,Enum.Material.Air)
            assert(not s.FullySubmerged,"missing water over the rim")
            cell(6,34,2,Enum.Material.Water)
            assert(s.FullySubmerged,"overhead repaired")
            cell(6,26,2,Enum.Material.Air)
            assert(not s.FullySubmerged,"missing water inside the rim")
            cell(6,26,2,Enum.Material.Water)
        end
        p.Shape=Enum.PartType.Block
        assert(not s.FullySubmerged,"the same dry corner cuts a box")
    "#);
}

#[test]
fn sensor_reads_current_parent_bounds_and_requires_coverage_overhead() {
    run(r#"
        local p,s = part(0,32,1)
        p.Anchored = true
        p.CanCollide = false
        assert(not s.TouchingSurface and not s.FullySubmerged)
        fill()
        assert(s.FullySubmerged and s.TouchingSurface, "deep water")
        p.Position = v(0,35,0)
        assert(s.FullySubmerged, "four studs overhead")
        p.Position = v(0,35.001,0)
        assert(not s.FullySubmerged and s.TouchingSurface, "just under four studs")
        p.Position = v(0,41,0)
        assert(s.TouchingSurface and not s.FullySubmerged, "face contact")
        p.Position = v(0,41.01,0)
        assert(not s.TouchingSurface, "air")
        p.CFrame = cf(0,42,0)*CFrame.Angles(0,0,math.pi/2)
        p.Size = v(6,1,1)
        assert(s.TouchingSurface, "rotated long part")
        t:Clear()
        assert(not s.TouchingSurface, "drained")
    "#);
}

#[test]
fn sensor_updates_as_one_sample_on_read_and_manual_outputs_are_stable() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    let step = lua
        .create_function(move |lua, ()| {
            tests::pump_frames(lua, &ctx, &sched, 1, 1. / 60.);
            Ok(())
        })
        .unwrap();
    lua.globals().set("dispatch", step).unwrap();
    let script = r#"
        local p,s = part(-4,20,1)
        p.Anchored = true
        local changes, touches, full = 0, 0, 0
        local callback
        s.OnSensorOutputChanged:Connect(function(...)
            assert(select('#',...) == 0)
            changes += 1
            callback = {s.TouchingSurface,s.FullySubmerged}
        end)
        s:GetPropertyChangedSignal("TouchingSurface"):Connect(function()
            touches += 1
        end)
        s:GetPropertyChangedSignal("FullySubmerged"):Connect(function()
            full += 1
        end)
        fill()
        dispatch()
        assert(changes==0 and touches==0 and full==0, "eager update")
        assert(s.TouchingSurface and s.FullySubmerged)
        dispatch()
        assert(changes==1 and touches==1 and full==1, "missing change signals "..changes..","..touches..","..full)
        assert(callback[1] and callback[2], "callback observed a half-written result")
        s:Sense()
        dispatch()
        assert(s.FullySubmerged and changes==1, "repeat")
        s.UpdateType = Enum.SensorUpdateType.Manual
        t:Clear()
        assert(s.FullySubmerged and changes==1, "manual mode must freeze outputs")
        s.TouchingSurface = false
        s.TouchingSurface = false
        dispatch()
        assert(changes==2 and touches==2 and full==1, "manual edge")
        assert(not s.TouchingSurface and s.FullySubmerged)
        s.UpdateType = Enum.SensorUpdateType.OnRead
        s:Sense()
        dispatch()
        assert(changes==3 and full==2 and not s.FullySubmerged, "refresh")
    "#;
    lua.load(format!("{SETUP}\n{script}")).exec().unwrap();
}

#[test]
fn sensor_parent_and_world_boundaries_are_respected() {
    run(r#"
        fill()
        local p,s = part(0,25,1)
        local q = part(50,25,1)
        assert(s.TouchingSurface)
        s.Parent = q
        assert(not s.TouchingSurface)
        s.Parent = p
        assert(s.FullySubmerged)
        p.Parent = Instance.new("WorldModel",workspace)
        assert(not s.TouchingSurface, "cannot leak Workspace water into a second world")
        p.Parent = workspace
        assert(s.TouchingSurface)
        s.Parent = Instance.new("Folder",p)
        assert(not s.TouchingSurface, "needs direct parent")
        s.Parent = nil
        assert(not s.TouchingSurface)
    "#);
}

#[test]
fn light_rises_neutral_holds_dense_sinks_and_water_is_not_contact() {
    run(r#"
        fill()
        local p,s = part(-8,30,.5)
        local q = part(0,30,1)
        local r = part(8,30,4)
        workspace:StepPhysics(1/60)
        assert(p.AssemblyLinearVelocity.Y > 0, "no lift")
        near(q.AssemblyLinearVelocity.Y,0)
        assert(r.AssemblyLinearVelocity.Y < 0, "no sinking")
        assert(not table.find(p:GetTouchingParts(), t), "water became a solid")
        workspace:StepPhysics(2)
        near(p.Position.Y,40,.1)
        assert(s.TouchingSurface and not s.FullySubmerged)
        near(q.Position.Y,30)
        assert(r.Position.Y < 8, tostring(r.Position))
        t:Clear()
        workspace:StepPhysics(.25)
        assert(p.Position.Y<36 and not s.TouchingSurface, "drain did not remove lift")
    "#);
}

#[test]
fn shape_volume_matches_mass_at_neutral_density_and_filters_exclude_other_parts() {
    run(r#"
        fill()
        local p = part(0,22,1)
        local other = part(-8,32,.25)
        for _,shape in ipairs({Enum.PartType.Ball,Enum.PartType.Cylinder,Enum.PartType.Block}) do
            p.Shape = shape
            p.CFrame = cf(0,22,0)*CFrame.Angles(.3,.6,1.1)
            p.Size = v(4,4,4)
            p.CanCollide = false
            p.CanTouch = false
            workspace:StepPhysics(.25,{p})
            near(p.Position.Y,22)
            near(p.AssemblyLinearVelocity.Magnitude,0)
            near(p.AssemblyAngularVelocity.Magnitude,0)
            near(other.Position.Y,32)
        end
        p.CustomPhysicalProperties = PhysicalProperties.new(.5,0,0)
        workspace:StepPhysics(.1,{p})
        assert(p.Position.Y > 22)
    "#);
}

#[test]
fn passive_crate_wakes_on_flood_sleeps_at_the_surface_and_wakes_on_drain() {
    let (lua, ctx, sched) = tests::setup_world(Vec::new());
    lua.load(format!(
        "{SETUP}\n{}",
        r#"
        crate, gauge = part(0,1,.5)
        crate.CanTouch = false
        function flood()
            t:FillBlock(cf(0,8,0),v(16,16,16),Enum.Material.Water)
        end
    "#
    ))
    .exec()
    .unwrap();
    let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1. / 60.);
    step(3);
    lua.load("flood()").exec().unwrap();
    step(270);
    lua.load("assert(math.abs(crate.Position.Y-16)<.01, 'did not float '..crate.Position.Y)")
        .exec()
        .unwrap();
    let st = ensure_state(&lua);
    assert_eq!(st.borrow().sleeping.len(), 1, "missing water support");
    lua.load("assert(crate.AssemblyLinearVelocity.Magnitude==0, 'residual motion '..crate.AssemblyLinearVelocity.Magnitude)").exec().unwrap();
    let runs = st.borrow().runs;
    step(10);
    assert_eq!(st.borrow().runs, runs, "settled body still ticking");
    lua.load("workspace.Terrain:Clear()").exec().unwrap();
    step(60);
    lua.load("assert(math.abs(crate.Position.Y-1)<.01, 'still afloat '..crate.Position.Y)")
        .exec()
        .unwrap();
}

#[test]
fn displacement_off_center_rolls_a_welded_pair_without_splitting_it() {
    run(r#"
        t:FillBlock(cf(8,24,0), v(16,32,16), Enum.Material.Water)
        local p = part(-3,24,.5)
        local q = part(3,24,.5)
        p.RootPriority = 100
        local w = Instance.new("WeldConstraint",p)
        w.Part0, w.Part1 = p,q
        workspace:StepPhysics(1/60)
        near(p.AssemblyLinearVelocity.Y,0)
        assert(p.AssemblyAngularVelocity.Z > .1, "right pontoon should rise")
        near((q.Position-p.Position).Magnitude,6)
        near((p.Position.Y+q.Position.Y)/2,24)
        near((p.AssemblyAngularVelocity-q.AssemblyAngularVelocity).Magnitude,0)
    "#);
}

#[test]
fn spinning_mesh_matches_equivalent_wedge_in_water() {
    run(r#"
        workspace.Gravity=0
        fill()
        local assets=game:GetService("AssetService")
        local m=assets:CreateEditableMesh()
        local a,b,c,d,e,f= m:AddVertex(v(-1,-1,-1)),m:AddVertex(v(1,-1,-1)),
            m:AddVertex(v(1,-1,1)),m:AddVertex(v(-1,-1,1)),
            m:AddVertex(v(-1,1,1)),m:AddVertex(v(1,1,1))
        m:AddTriangle(a,b,c);m:AddTriangle(a,c,d)
        m:AddTriangle(a,d,e);m:AddTriangle(b,f,c)
        m:AddTriangle(d,c,f);m:AddTriangle(d,f,e)
        m:AddTriangle(a,e,f);m:AddTriangle(a,f,b)
        local mesh=assets:CreateMeshPartAsync(Content.fromObject(m))
        mesh.Parent=workspace
        local wedge=Instance.new("WedgePart",workspace)
        for _,frame in ipairs({cf(0,24,0),cf(0,40,0),
            cf(0,39,0)*CFrame.Angles(.35,-.25,.1),
            cf(0,24,-16)*CFrame.Angles(.15,.4,-.25),
            cf(0,40,-16)*CFrame.Angles(.15,.4,-.25)}) do
            for i,p in ipairs({mesh,wedge}) do
                p.Size=v(4,6,8)
                p.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
                p.CFrame=cf(i*12-18,0,0)*frame
                p.AssemblyLinearVelocity=Vector3.zero
                p.AssemblyAngularVelocity=v(8,0,0)
            end
            near(mesh.Mass,wedge.Mass)
            workspace:StepPhysics(1/240,{mesh,wedge})
            near((mesh.AssemblyAngularVelocity-wedge.AssemblyAngularVelocity).Magnitude,0,.0001)
            near((mesh.AssemblyLinearVelocity-wedge.AssemblyLinearVelocity).Magnitude,0,.0001)
        end
    "#)
}

#[test]
fn spinning_hull_drag_is_independent_of_weld_subdivision() {
    run(r#"
        workspace.Gravity=0
        fill()
        local function hull(z,y,count)
            local root
            for i=1,count do
                local p=part(0,y,1)
                p.Size=v(12/count,2,2)
                p.CFrame=cf(-6+(i-.5)*12/count,y,z)
                if not root then
                    root=p
                    p.RootPriority=100
                else
                    local joint=Instance.new("WeldConstraint",root)
                    joint.Part0,joint.Part1=root,p
                end
            end
            root.AssemblyAngularVelocity=v(0,4,0)
            return root
        end
        -- At y=16 only the outer two studs of each end touch water.
        t:FillBlock(cf(0,16,0),v(8,8,32),Enum.Material.Air)
        for _,y in ipairs({24,40,16}) do
            local solid=hull(-10,y,1)
            local halves=hull(0,y,2)
            local blocks=hull(10,y,6)
            workspace:StepPhysics(y==16 and 1/240 or 1/60)
            local expected=solid.AssemblyAngularVelocity.Y
            near(halves.AssemblyAngularVelocity.Y,expected)
            near(blocks.AssemblyAngularVelocity.Y,expected)
            assert(expected>0 and expected<4)
            for _,p in ipairs({solid,halves,blocks}) do
                near(p.AssemblyLinearVelocity.Magnitude,0)
            end
        end
    "#)
}

#[test]
fn separated_submerged_pontoons_damp_yaw_by_span_not_root_order() {
    run(r#"
        workspace.Gravity=0
        fill()
        local function pair(z,r,density,reverse,axis)
            local a,b=part(-r,24,density),part(r,24,density)
            a.CFrame,b.CFrame=cf(-r,24,z),cf(r,24,z)
            local root=reverse and b or a
            root.RootPriority=100
            local joint=Instance.new("WeldConstraint",root)
            joint.Part0,joint.Part1=a,b
            root.AssemblyAngularVelocity=axis*4
            return root
        end
        local narrow=pair(-12,2,1,false,Vector3.yAxis)
        local wide=pair(-6,8,1,false,Vector3.yAxis)
        local reversed=pair(0,8,1,true,Vector3.yAxis)
        local axial=pair(6,8,1,false,Vector3.xAxis)
        local light=pair(12,8,.01,false,Vector3.yAxis)
        workspace:StepPhysics(1/60)
        local function spin(p) return p.AssemblyAngularVelocity.Magnitude end
        assert(spin(wide)+.05<spin(narrow),"faster wet tips should resist yaw more")
        assert(spin(narrow)<spin(axial),"rolling along the beam should have no tip drag")
        near(spin(wide),spin(reversed))
        assert(light.AssemblyAngularVelocity.Y>=0 and spin(light)<spin(wide))
        for _,p in ipairs({narrow,wide,reversed,axial,light}) do
            near(p.AssemblyLinearVelocity.Magnitude,0)
        end
    "#)
}

#[test]
fn submerged_offset_resists_vertical_drift_and_roll_at_the_wet_end() {
    run(r#"
        workspace.Gravity=0
        t:FillBlock(cf(8,24,0),v(16,32,32),Enum.Material.Water)
        local function pair(z,vy,wz)
            local a,b=part(-3,24,1),part(3,24,1)
            a.CFrame,b.CFrame=cf(-3,24,z),cf(3,24,z)
            a.RootPriority=100
            local joint=Instance.new("WeldConstraint",a)
            joint.Part0,joint.Part1=a,b
            a.AssemblyLinearVelocity=v(0,vy,0)
            a.AssemblyAngularVelocity=v(0,0,wz)
            return a
        end
        local up=pair(-9,10,0)
        local down=pair(-3,-10,0)
        local rolling=pair(3,0,2)
        local pivot=pair(9,-6,2)
        workspace:StepPhysics(1/60)
        assert(up.AssemblyAngularVelocity.Z<-.01,"wet end should lag behind rising dry end")
        near(up.AssemblyAngularVelocity.Z,-down.AssemblyAngularVelocity.Z)
        near(up.AssemblyLinearVelocity.Y,-down.AssemblyLinearVelocity.Y)
        assert(rolling.AssemblyLinearVelocity.Y<-.01,"rolling wet end must transfer momentum")
        -- The wet point starts at rest: v + omega x r = 0.
        near(pivot.AssemblyLinearVelocity.Y,-6)
        for _,a in ipairs({up,down,rolling,pivot}) do
            local function energy()
                return a.AssemblyLinearVelocity.Magnitude^2+(9+2/3)*a.AssemblyAngularVelocity.Magnitude^2
            end
            local before=energy()
            workspace:StepPhysics(.1,{a})
            assert(energy()<=before+.001)
        end
    "#);
}

#[test]
fn off_center_water_drag_couples_drift_and_spin_without_adding_energy() {
    run(r#"
        workspace.Gravity=0
        t:FillBlock(cf(8,24,0),v(16,32,32),Enum.Material.Water)
        local function raft(z,linear,spin)
            local p,q=part(-3,24,1),part(3,24,1)
            p.CFrame,q.CFrame=cf(-3,24,z),cf(3,24,z)
            p.RootPriority=100
            local w=Instance.new("WeldConstraint",p)
            w.Part0,w.Part1=p,q
            p.AssemblyLinearVelocity=v(0,0,linear)
            p.AssemblyAngularVelocity=v(0,spin,0)
            return p,q
        end
        local drift,wet=raft(-6,10,0)
        local spin,tip=raft(6,0,2)
        local function energy(p)
            return p.AssemblyLinearVelocity.Magnitude^2+(9+2/3)*p.AssemblyAngularVelocity.Magnitude^2
        end
        local a,b=energy(drift),energy(spin)
        workspace:StepPhysics(1/60)
        assert(drift.AssemblyAngularVelocity.Y>.01,"drag must slow the wet pontoon first")
        assert(spin.AssemblyLinearVelocity.Z>.01,"spinning pontoon should push against water")
        for i=1,12 do
            local c,d=energy(drift),energy(spin)
            assert(c<=a+.001 and d<=b+.001,"water added kinetic energy")
            a,b=c,d
            near((wet.Position-drift.Position).Magnitude,6)
            near((tip.Position-spin.Position).Magnitude,6)
            workspace:StepPhysics(1/60)
        end
    "#);
}

#[test]
fn water_damps_momentum_but_dry_air_does_not() {
    run(r#"
        workspace.Gravity = 0
        fill()
        local p = part(-8,24,1)
        local q = part(-8,50,1)
        for _,item in ipairs({p,q}) do
            item.AssemblyAngularVelocity = v(0,5,0)
            item.AssemblyLinearVelocity = v(10,0,0)
        end
        workspace:StepPhysics(.5)
        assert(p.AssemblyLinearVelocity.X > 0 and p.AssemblyLinearVelocity.X < 1)
        assert(p.AssemblyAngularVelocity.Y > 0 and p.AssemblyAngularVelocity.Y < 1)
        near(q.AssemblyLinearVelocity.X,10)
        near(q.AssemblyAngularVelocity.Y,5)
    "#);
}

#[test]
fn mixed_voxels_partial_water_replacement_and_region_paste_refresh_the_sampler() {
    run(r#"
        local r = Region3.new(v(-4,16,-4),v(0,20,0))
        local p,s = part(-2,17,1)
        p.Position = v(-2,17,-2)
        p.Size = v(.25,.25,.25)
        p.Anchored = true
        local m = Enum.Material
        t:WriteVoxelChannels(r,4,{LiquidOccupancy={{{0.5}}}})
        assert(s.TouchingSurface)
        p.Position = v(-2,19,-2)
        assert(not s.TouchingSurface, "above the partial water surface")
        t:WriteVoxelChannels(r,4,{SolidMaterial={{{m.Rock}}},SolidOccupancy={{{.5}}}})
        assert(s.TouchingSurface, "mixed cell lost liquid")
        p.Position = v(-2,17,-2)
        assert(not s.TouchingSurface, "in rock")
        t:FillBlock(cf(-2,18,-2),v(4,4,4),m.Water)
        local vi = Vector3int16.new
        local saved = t:CopyRegion(Region3int16.new(vi(-1,4,-1),vi(0,5,0)))
        t:ReplaceMaterial(r,4,m.Water,m.Ice)
        assert(not s.TouchingSurface, "frozen cell")
        t:ReplaceMaterial(r,4,m.Ice,m.Water)
        assert(s.TouchingSurface)
        t:Clear()
        assert(not s.TouchingSurface)
        t:PasteRegion(saved,vi(-1,4,-1),true)
        assert(s.TouchingSurface)
        saved:Destroy()
    "#);
}

#[test]
fn replacement_world_does_not_inherit_water_at_the_same_address() {
    let (lua, ctx, _sched) = tests::setup_world(vec![]);
    lua.load(format!("{SETUP}\nfill()")).exec().unwrap();
    let terrain = ctx
        .borrow()
        .nodes
        .first_live_id_of_class("Terrain")
        .unwrap();
    let wet = || geometry::terrain_voxels::water::present(&ctx, &terrain);
    assert!(wet());
    let fresh = ctx.borrow().fork_for_vm();
    ctx.replace(fresh);
    assert!(!wet(), "old world retained");
    step_auto(&lua, &ctx, 1. / 60.).unwrap();
    assert!(ensure_state(&lua).borrow().active_roots.is_empty());
}

#[test]
fn moving_mixed_containers_into_water_wakes_nested_parts() {
    for class in ["Configuration", "Tool", "Part", "Model"] {
        let (lua, ctx, sched) = tests::setup_world(vec![]);
        lua.load(format!(r#"{SETUP}
            fill()
            holder = Instance.new("{class}")
            if holder:IsA("BasePart") then
                holder.Anchored = true
                holder.Position = v(100,25,0)
            end
            local inner = Instance.new("Folder",holder)
            if holder.ClassName=="Model" then
                for i=1,300 do Instance.new("NumberValue",inner) end
            end
            buoy, gauge = part(0,25,.5)
            buoy.Parent = inner
        "#)).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 4, 1. / 60.);
        lua.load(r#"
            assert(buoy.Position.Y == 25)
            holder.Parent = workspace
            if holder.ClassName=="Tool" or holder.ClassName=="Model" then
                workspace.Terrain:FillBlock(CFrame.new(256,24,0), Vector3.one*8, Enum.Material.Water)
            end
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 4, 1. / 60.);
        lua.load("assert(gauge.FullySubmerged and buoy.Position.Y > 25, holder.ClassName)")
            .exec().unwrap();
    }
}

#[test]
fn moving_a_folder_into_a_pond_wakes_its_local_parts_only() {
    let (lua, ctx, sched) = tests::setup_world(vec![]);
    lua.load(format!(
        "{SETUP}\n{}",
        r#"
        fill()
        parent = Instance.new("Folder")
        crate, gauge = part(0,25,.5)
        crate.Parent = parent
        remote = part(100,25,.5)
        anchored = part(4,25,.5)
        anchored.Anchored = true
    "#
    ))
    .exec()
    .unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 4, 1. / 60.);
    lua.load("assert(crate.Position.Y == 25); parent.Parent = workspace")
        .exec()
        .unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 4, 1. / 60.);
    lua.load(
        "assert(crate.Position.Y > 25 and remote.Position.Y == 25 and anchored.Position.Y == 25)",
    )
    .exec()
    .unwrap();
}

const RIG: &str = r#"
    fill()
    local rig = Instance.new("Model", workspace)
    local root = Instance.new("Part", rig)
    root.Name = "HumanoidRootPart"
    root.Size = v(2,2,1)
    root.CFrame = cf(0,24,0)
    root.CanCollide = false
    local h = Instance.new("Humanoid", rig)
    h.HipHeight = 2
    h.WalkSpeed = 16
    local states = Enum.HumanoidStateType
    local function state(expected)
        assert(h:GetState() == expected, tostring(h:GetState()).." vs "..tostring(expected))
    end
"#;

#[test]
fn swimming_uses_documented_speed_and_three_axis_controls_then_returns_to_land() {
    run(&format!(
        "{RIG}\n{}",
        r#"
        h:Move(v(1,0,0),false)
        workspace:StepPhysics(.25)
        state(states.Swimming)
        near(root.Position.X,3.5)
        near(root.Position.Y,24)
        near(root.AssemblyLinearVelocity.Magnitude,14)
        assert(h.FloorMaterial == Enum.Material.Air)
        h:Move(v(0,-1,0),false)
        workspace:StepPhysics(.25)
        near(root.Position.Y,20.5)
        near(root.Position.X,3.5)
        h:Move(v(0,1,1),false)
        workspace:StepPhysics(.25)
        near(root.AssemblyLinearVelocity.Magnitude,14)
        near(root.Position.Y,20.5+3.5/math.sqrt(2))
        h:Move(v(0,0,0),false)
        workspace:StepPhysics(.25)
        near(root.AssemblyLinearVelocity.Magnitude,0)
        t:Clear()
        workspace:StepPhysics(.05)
        state(states.Freefall)
        workspace:StepPhysics(1)
        state(states.Running)
        near(root.Position.Y,3)
    "#
    ));
}

#[test]
fn local_swim_jump_requires_live_surface_contact() {
    run(&format!(r#"{RIG}
        h:Move(Vector3.zero)
        workspace:StepPhysics(.05)
        state(states.Swimming)
        h.Jump=true
        workspace:StepPhysics(1/60)
        state(states.Swimming)
        near(root.AssemblyLinearVelocity.Y,14)
    "#));
    for (change, launch) in [
        ("", true),
        ("t:Clear()", false),
        ("h:SetStateEnabled(states.Swimming,false)", false),
        ("h:SetStateEnabled(states.Jumping,false)", false),
        ("root.CFrame=cf(0,41.5,0)", false),
    ] {
        run(&format!(r#"{RIG}
            h:Move(Vector3.zero)
            workspace:StepPhysics(.05)
            state(states.Swimming)
            root.CFrame=cf(0,40,0)
            workspace:StepPhysics(1/60)
            state(states.Swimming)
            {change}
            h.UseJumpPower,h.JumpPower=true,40
            h.Jump=true
            workspace:StepPhysics(1/60)
            local vy=root.AssemblyLinearVelocity.Y
            assert((vy>30)=={launch}, tostring(vy).." "..h:GetState().Name)
            if {launch} then
                near(vy,40-workspace.Gravity/60,.05)
                assert(root.Position.Y>40.5)
                h.Jump=true
                workspace:StepPhysics(1/60)
                assert(root.AssemblyLinearVelocity.Y<vy,"repeat boost")
            end
        "#));
    }
}

#[test]
fn drained_swimmer_lands_even_when_freefall_is_disabled() {
    run(&format!("{RIG}\n{}", r#"
        h:Move(Vector3.zero)
        workspace:StepPhysics(.05)
        state(states.Swimming)
        h:SetStateEnabled(states.Freefall,false)
        t:Clear()
        workspace:StepPhysics(.05)
        assert(root.Position.Y < 24)
        workspace:StepPhysics(.6)
        near(root.Position.Y,3)
        state(states.Running)
        assert(h.FloorMaterial ~= Enum.Material.Air)
    "#));
}

#[test]
fn disabled_swimming_respects_gravity_and_a_dry_jump_stays_ballistic() {
    run(&format!(
        "{RIG}\n{}",
        r#"
        h:SetStateEnabled(states.Swimming,false)
        h:Move(v(0,1,0))
        workspace:StepPhysics(.125)
        state(states.Freefall)
        assert(root.Position.Y < 23 and root.AssemblyLinearVelocity.Y < -20)
        h:SetStateEnabled(states.Swimming,true)
        workspace:StepPhysics(.125)
        state(states.Swimming)
        near(root.AssemblyLinearVelocity.Y,14)
        t:Clear()
        root.CFrame = cf(0,3,0)
        root.AssemblyLinearVelocity = v(0,0,0)
        workspace:StepPhysics(.1)
        state(states.Running)
        near(root.Position.Y,3)
        h.UseJumpPower = true
        h.JumpPower = 35
        h.Jump = true
        workspace:StepPhysics(.1)
        assert(root.Position.Y > 5 and root.AssemblyLinearVelocity.Y > 14)
    "#
    ));
}

#[test]
fn pool_visit_between_dry_endpoints_reports_ordered_state_changes() {
    let (lua, ctx, sched) = tests::setup_world(vec![]);
    lua.load(format!(
        "{SETUP}\n{RIG}\n{}",
        r#"
        root.Position = v(-20,24,0)
        h.WalkSpeed = 240
        h:Move(v(1,0,0))
        changes, falling, strokes = {}, {}, {}
        h.Swimming:Connect(function(speed) table.insert(strokes,speed) end)
        h.StateChanged:Connect(function(old,new)
            table.insert(changes,old.Name..">"..new.Name)
        end)
        h.FreeFalling:Connect(function(on) table.insert(falling,tostring(on)) end)
        workspace:StepPhysics(.2)
        assert(root.Position.X>16,tostring(root.Position))
        state(states.Freefall)
    "#
    )).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 1, 1./60.);
    lua.load(r#"
        local log = table.concat(changes,",")
        assert(log=="Running>Freefall,Freefall>Swimming,Swimming>Freefall",log)
        assert(table.concat(falling,",")=="true,false,true",table.concat(falling,","))
        assert(#strokes==1 and math.abs(strokes[1]-210)<.001, "swim speeds: "..table.concat(strokes,","))
    "#).exec().unwrap();
}

#[test]
fn fast_vertical_stroke_leaves_the_surface_and_falls_back_into_water() {
    run(&format!(
        "{RIG}\n{}",
        r#"
        root.Position = v(0,38,0)
        h.WalkSpeed = 480
        h:Move(v(0,1,0))
        workspace:StepPhysics(1/60)
        state(states.Freefall)
        assert(root.Position.Y>44 and root.AssemblyLinearVelocity.Y<420, tostring(root.Position))
        root.AssemblyLinearVelocity = v(0,-480,0)
        h:Move(v(0,0,0))
        workspace:StepPhysics(1/60)
        state(states.Swimming)
        assert(root.Position.Y>39 and root.Position.Y<=40, tostring(root.Position))
        near(root.AssemblyLinearVelocity.Y,0)
    "#
    ));
}

#[test]
fn fast_pool_crossings_switch_gait_within_one_frame() {
    run(&format!(
        "{RIG}\n{}",
        r#"
        root.Position = v(14,24,0)
        h.WalkSpeed = 480
        h:Move(v(1,0,0))
        workspace:StepPhysics(1/60)
        state(states.Freefall)
        assert(root.Position.X>21 and root.Position.Y<24, tostring(root.Position))
        near(root.AssemblyLinearVelocity.X,480)
        h:Move(v(-1,0,0))
        workspace:StepPhysics(1/60)
        state(states.Swimming)
        near(root.AssemblyLinearVelocity.X,-420)
        near(root.AssemblyLinearVelocity.Y,0)
    "#
    ));
}

#[test]
fn fast_dive_checks_platforms_below_the_previous_stroke() {
    run(&format!(
        "{RIG}\n{}",
        r#"
        local shelf = Instance.new("Part", workspace)
        shelf.Anchored = true
        shelf.Size = v(16,.1,16)
        shelf.CFrame = cf(0,17.95,0)
        h.WalkSpeed = 480
        h:Move(v(0,1,0))
        workspace:StepPhysics(1/240)
        near(root.Position.Y,25.75)
        h:Move(v(0,-1,0))
        workspace:StepPhysics(1/60)
        state(states.Swimming)
        near(root.Position.Y,21)
        near(root.AssemblyLinearVelocity.Y,0)
        assert(h.FloorMaterial == Enum.Material.Air)
    "#
    ));
}

#[test]
fn fast_ascent_after_diving_hits_a_thin_submerged_ceiling() {
    run(&format!(
        "{RIG}\n{}",
        r#"
        local roof = Instance.new("Part", workspace)
        roof.Anchored = true
        roof.Size = v(16,.1,16)
        roof.CFrame = cf(0,29.05,0)
        h.WalkSpeed = 480
        h:Move(v(0,-1,0))
        workspace:StepPhysics(1/240)
        near(root.Position.Y,22.25)
        h:Move(v(0,1,0))
        workspace:StepPhysics(1/60)
        state(states.Swimming)
        near(root.Position.Y,27)
        near(root.AssemblyLinearVelocity.Y,0)
    "#
    ));
}

#[test]
fn swimmer_collides_with_walls_then_exits_the_side_of_the_pool() {
    run(&format!(
        "{RIG}\n{}",
        r#"
        local wall = Instance.new("Part", workspace)
        wall.Anchored = true
        wall.Size = v(1,16,16)
        wall.CFrame = cf(5,24,0)
        h:Move(v(1,0,0))
        workspace:StepPhysics(.6)
        state(states.Swimming)
        assert(root.Position.X>2 and root.Position.X<4.51, "crossed wall "..root.Position.X)
        wall:Destroy()
        workspace:StepPhysics(1.1)
        assert(root.Position.X > 16 and root.Position.Y < 24, "did not exit")
        state(states.Freefall)
    "#
    ));
}

#[test]
fn automatic_swimming_reports_changes_only_and_leaves_the_water_after_drain() {
    let (lua, ctx, sched) = tests::setup_world(vec![]);
    lua.load(format!(
        "{SETUP}\n{RIG}\n{}",
        r#"
        hum, body, speeds, events = h, root, {}, {}
        h.Swimming:Connect(function(s) table.insert(speeds,s) end)
        h.StateChanged:Connect(function(old,new) table.insert(events,new.Name) end)
    "#
    ))
    .exec()
    .unwrap();
    let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1. / 60.);
    step(4);
    lua.load("assert(hum:GetState().Name=='Swimming'); assert(#speeds==1 and speeds[1]==0)")
        .exec()
        .unwrap();
    let st = ensure_state(&lua);
    let before = st.borrow().runs;
    step(30);
    assert_eq!(st.borrow().runs, before, "idle swimmer kept stepping");
    lua.load("hum:Move(Vector3.new(1,0,0),false)")
        .exec()
        .unwrap();
    step(6);
    lua.load("assert(#speeds==2 and speeds[2]==14); hum.WalkSpeed=8")
        .exec()
        .unwrap();
    step(3);
    lua.load("assert(#speeds==3 and speeds[3]==7); hum:Move(Vector3.zero)")
        .exec()
        .unwrap();
    step(4);
    lua.load("assert(#events==1 and events[1]=='Swimming'); assert(#speeds==4 and speeds[4]==0); workspace.Terrain:Clear()").exec().unwrap();
    step(3);
    lua.load("assert(hum:GetState().Name=='Freefall' and events[2]=='Freefall')")
        .exec()
        .unwrap();
}

#[test]
fn dry_move_to_starts_diving_on_pool_entry_in_the_same_update() {
    run(&format!(
        "{RIG}\n{}",
        r#"
        workspace.Gravity=0
        root.Position=v(-18,24,0)
        h:MoveTo(v(-9,17,0))
        workspace:StepPhysics(.5)
        state(states.Swimming)
        assert(root.Position.Y<21,tostring(root.Position))
        assert(h.MoveDirection.X>.6 and h.MoveDirection.X<.8,tostring(h.MoveDirection))
        near(root.AssemblyLinearVelocity.Magnitude,14)
        workspace:StepPhysics(.5)
        near((root.Position-v(-9,17,0)).Magnitude,0)
        near(root.AssemblyLinearVelocity.Magnitude,0)
    "#
    ));
}

#[test]
fn fast_move_to_dive_scans_below_the_initial_horizontal_path() {
    run(&format!(
        "{RIG}\n{}",
        r#"
        workspace.Gravity=0
        root.Position=v(-17,24,0)
        local shelf=Instance.new("Part",workspace)
        shelf.Anchored=true
        shelf.Size=v(12,.1,12)
        shelf.Position=v(-14,15.95,0)
        h.WalkSpeed=900
        h:MoveTo(v(-14,10,0))
        workspace:StepPhysics(1/60)
        state(states.Swimming)
        near(root.Position.Y,19)
        near(root.AssemblyLinearVelocity.Y,0)
        assert(h.MoveDirection.X>0,tostring(h.MoveDirection))
    "#
    ));
}

#[test]
fn swim_move_to_regains_horizontal_speed_after_leaving_pool() {
    run(&format!(
        "{RIG}\n{}",
        r#"
        workspace.Gravity=0
        root.Position=v(15,24,0)
        h:MoveTo(v(27,12,0))
        workspace:StepPhysics(.5)
        state(states.Freefall)
        near(root.AssemblyLinearVelocity.X,16)
        near(h.MoveDirection.X,1)
        assert(root.Position.X>21,tostring(root.Position))
    "#
    ));
}

#[test]
fn moving_goal_tracks_underwater_height_during_a_long_step() {
    run(&format!(
        "{RIG}\n{}",
        r#"
        workspace.Gravity=0
        -- Keep the target moving through the water despite drag.
        local marker=part(11,24,10)
        marker.CanCollide=false
        marker.AssemblyLinearVelocity=v(0,12,0)
        h:MoveTo(marker.Position,marker)
        workspace:StepPhysics(.5)
        state(states.Swimming)
        assert(marker.Position.Y>26,tostring(marker.Position))
        assert(root.Position.Y>24.5 and root.Position.X>5,tostring(root.Position))
        near(root.AssemblyLinearVelocity.Magnitude,14)
        local delta=marker.Position-root.Position
        assert(root.AssemblyLinearVelocity.Unit:Dot(delta.Unit)>.99,tostring(root.AssemblyLinearVelocity))
    "#
    ));
}

#[test]
fn vertical_swim_goal_tracks_height_and_stops_without_overshoot() {
    run(&format!(
        "{RIG}\n{}",
        r#"
        h:MoveTo(v(0,16,0))
        workspace:StepPhysics(.25)
        state(states.Swimming)
        near(root.Position.Y,20.5)
        workspace:StepPhysics(.5)
        near(root.Position.Y,16)
        near(root.AssemblyLinearVelocity.Magnitude,0)
        workspace:StepPhysics(.5)
        near(root.Position.Y,16)
        h:MoveTo(v(6,24,0))
        workspace:StepPhysics(1)
        near((root.Position-v(6,24,0)).Magnitude,0)
        near(root.AssemblyLinearVelocity.Magnitude,0)
    "#
    ));
}

#[test]
fn thin_low_density_boards_settle_instead_of_skipping_across_the_surface() {
    run(r#"
        fill()
        for i,case in ipairs({{.1,.1},{.05,.08},{.2,.03},{.2,.8}}) do
            local thickness, density = case[1],case[2]
            local p = part(-12+5*i,39,density)
            p.Size = v(2,thickness,2)
            p.CanCollide = false
            workspace:StepPhysics(2,{p})
            workspace:StepPhysics(2,{p})
            near(p.Position.Y,40+thickness*(.5-density),.002)
            near(p.AssemblyLinearVelocity.Y,0,.005)
        end
    "#);
}

#[test]
fn distant_raft_lift_is_independent_of_world_origin() {
    for origin in [0., 100_000., -100_000., 1_000_000.] {
        let (_, ctx, _) = tests::setup_world(vec![json!({
            "id":"lake", "class_name":"Terrain", "name":"Terrain", "parent":"ws",
            "server_owned":true, "properties":{"CanCollide":true,"CollisionGeometry":{
                "kind":"voxel_grid", "origin":[origin,36.,origin], "cell_size":[4,4,4],
                "dimensions":[63,1,63], "occupancy":vec![true;3969],
                "material":{"$enum":{"type":"Material","value":2048}}
            }}
        })]);
        let wet = geometry::terrain_voxels::water::sample(
            &ctx, "lake", [origin,39.7,origin], [origin+252.,41.7,origin+252.], false);
        assert!((wet.fraction - 0.15).abs() < 1e-11, "{wet:?}");
        for axis in [0, 2] {
            let arm = wet.center[axis] - (origin + 126.);
            assert!(arm.abs() < 1e-9, "origin {origin}, axis {axis}: false lift arm {arm}");
        }
    }
}

#[test]
fn large_scripted_overrides_keep_unedited_snapshot_water() {
    let lakes = [("Left",-384),("Right",0)].map(|(name,x)| json!({
        "id":name,"class_name":"Terrain","name":name,"parent":"ws","server_owned":true,
        "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[x,36,-128],
            "cell_size":[4,4,4],"dimensions":[96,2,64],"occupancy":vec![true;96*2*64],
            "material":{"$enum":{"type":"Material","value":2048}}}}
    }));
    let (lua,ctx,_) = tests::setup_world(lakes.into());
    let check = |dry:f64| {
        for ids in [["Left","Right"],["Right","Left"]] {
            let ids=ids.map(Arc::from);
            let (_,wet)=physics_water::pool_sample(&ctx,&ids,"probe",1,
                [0.,40.,0.],&IDENTITY_ROT,[384.,4.,128.],None);
            assert!((wet.fraction-(768.-dry)/768.).abs()<1e-9,"dry {dry}: {wet:?}");
            assert!((wet.center[0]+dry/2.).abs()<1e-8);
        }
    };
    check(0.);
    for material in ["Rock","Air","Rock","Water","Air","Water"] {
        lua.load(format!("workspace.Right:FillBlock(CFrame.new(240,40,0),Vector3.new(288,8,256),Enum.Material.{material})"))
            .exec().unwrap();
        check(if material=="Water" {0.} else {288.});
    }
}

#[test]
fn joined_scripted_pools_track_large_fills_drains_and_refills() {
    let lakes = ["Left","Right"].map(|name| json!({
        "id":name,"class_name":"Terrain","name":name,"parent":"ws","server_owned":true
    }));
    let (lua,ctx,_) = tests::setup_world(lakes.into());
    lua.load(r#"
        local v,cf=Vector3.new,CFrame.new
        workspace.Left:FillBlock(cf(-96,40,0),v(192,8,256),Enum.Material.Water)
        workspace.Right:FillBlock(cf(96,40,0),v(192,8,256),Enum.Material.Water)
        local p=Instance.new("Part",workspace)
        p.Anchored,p.Size,p.Position=true,v(384,4,256),v(0,38,0)
        sensor=Instance.new("BuoyancySensor",p)
        function strip(material)
            workspace.Right:FillBlock(cf(180,40,0),v(24,8,256),material)
        end
    "#).exec().unwrap();
    let ids = ["Left","Right"].map(Arc::from);
    let center = [0.,40.,0.];
    let half = [192.,4.,128.];
    let check = |dry:f64| {
        let (_,wet) = physics_water::pool_sample(&ctx,&ids,"probe",1,center,&IDENTITY_ROT,half,None);
        assert!((wet.fraction-(384.-dry)/384.).abs()<1e-9,"wet fraction {}",wet.fraction);
        assert!((wet.center[0]+dry/2.).abs()<1e-8);
        assert_eq!(lua.load("return sensor.FullySubmerged").eval::<bool>().unwrap(),dry==0.);
    };
    check(0.);
    for material in ["Air","Water","Rock","Water"] {
        lua.load(format!("strip(Enum.Material.{material})")).exec().unwrap();
        check(if material=="Water" {0.} else {24.});
    }
}

#[test]
fn wide_scripted_pool_keeps_shores_and_refreshes_after_edits() {
    let (lua, ctx, _) = tests::setup_world(vec![json!({
        "id":"lake", "class_name":"Terrain", "name":"Terrain", "parent":"ws",
        "server_owned":true, "properties":{"CanCollide":true}
    })]);
    lua.load(format!("{SETUP}\nt:FillBlock(cf(192,38,192),v(384,4,384),Enum.Material.Water)"))
        .exec().unwrap();
    let check = |dry: f64| {
        for _ in 0..2 {
            let wet = geometry::terrain_voxels::water::sample(
                &ctx, "lake", [-4.,39.,0.], [380.,41.,384.], false);
            let fraction = (384. - dry) / 768.;
            assert!((wet.fraction - fraction).abs() < 1e-10, "dry {dry}: {wet:?}");
            assert!((wet.gradient - fraction).abs() < 1e-10);
            assert!((wet.center[0] - (188. + dry * 0.5)).abs() < 1e-9);
        }
    };
    check(4.);
    for (material, dry) in [("Rock", 8.), ("Water", 4.), ("Air", 8.), ("Water", 4.)] {
        lua.load(format!("{SETUP}\nt:FillBlock(cf(2,38,192),v(4,4,384),Enum.Material.{material})"))
            .exec().unwrap();
        check(dry);
    }
}

#[test]
fn wide_raft_keeps_narrow_snapshot_shore_and_local_edits() {
    for pitch in [4, 3] {
        let n = 384 / pitch;
        let (lua, ctx, _) = tests::setup_world(vec![json!({
            "id":"lake", "class_name":"Terrain", "name":"Terrain", "parent":"ws",
            "server_owned":true, "properties":{"CanCollide":true,"CollisionGeometry":{
                "kind":"voxel_grid", "origin":[0,36,0], "cell_size":[pitch,4,pitch],
                "dimensions":[n,1,n], "occupancy":vec![true;n*n],
                "material":{"$enum":{"type":"Material","value":2048}}
            }}
        })]);
        // The first four studs of the raft are over dry land. None of
        // the eight fallback columns would land on that overhang.
        let check = |dry: f64| {
            let wet = geometry::terrain_voxels::water::sample(
                &ctx, "lake", [-4.,39.,0.], [380.,41.,384.], false);
            let fraction = (384. - dry) / 768.;
            assert!((wet.fraction - fraction).abs() < 1e-10, "pitch {pitch}: {wet:?}");
            assert!((wet.gradient - fraction).abs() < 1e-10);
            assert!((wet.center[0] - (188. + dry * 0.5)).abs() < 1e-9);
        };
        check(4.);
        for (material, dry) in [("Rock", 8.), ("Water", 4.)] {
            lua.load(format!("{SETUP}\nt:FillBlock(cf(2,38,192),v(4,4,384),Enum.Material.{material})"))
                .exec().unwrap();
            check(dry);
        }
    }
}

#[test]
fn wide_raft_keeps_a_thin_drain_among_thousands_of_scripted_cells() {
    let (lua,ctx,_) = tests::setup_world(vec![json!({
        "id":"lake","class_name":"Terrain","name":"Terrain","parent":"ws",
        "server_owned":true,"properties":{"CanCollide":true,"CollisionGeometry":{
            "kind":"voxel_grid","origin":[-192,36,-192],"cell_size":[4,4,4],
            "dimensions":[96,1,96],"occupancy":vec![true;96*96],
            "material":{"$enum":{"type":"Material","value":2048}}
        }}
    })]);
    lua.load(format!("{SETUP}\nt:FillBlock(cf(96,38,0),v(192,4,384),Enum.Material.Air)\nt:FillBlock(cf(96,38,0),v(192,4,384),Enum.Material.Water)"))
        .exec().unwrap();
    for material in ["Rock","Water","Air","Water"] {
        lua.load(format!("{SETUP}\nt:FillBlock(cf(190,38,0),v(4,4,384),Enum.Material.{material})"))
            .exec().unwrap();
        let dry = if material=="Water" {0.} else {4.};
        let wet = geometry::terrain_voxels::water::sample(
            &ctx,"lake",[-192.,39.,-192.],[192.,41.,192.],false);
        let fraction = (384.-dry)/768.;
        assert!((wet.fraction-fraction).abs()<1e-9,"{material}: {wet:?}");
        assert!((wet.gradient-fraction).abs()<1e-9);
        assert!((wet.center[0]+dry*0.5).abs()<1e-9);
    }
}

#[test]
fn broad_raft_resolves_one_cell_wide_drain_between_sample_columns() {
    for snapshot in [false, true] {
        let terrain = json!({
            "id":"lake", "class_name":"Terrain", "name":"Terrain", "parent":"ws",
            "server_owned":true, "properties":{"CanCollide":true,"CollisionGeometry":{
                "kind":"voxel_grid", "origin":[-48,36,-48], "cell_size":[4,4,4],
                "dimensions":[24,1,24], "occupancy":vec![true;576],
                "material":{"$enum":{"type":"Material","value":2048}}
            }}
        });
        let (lua, ctx, _) = tests::setup_world(vec![terrain]);
        if !snapshot {
            lua.load(format!("{SETUP}\n{}", r#"
                t:Clear()
                t:FillBlock(cf(0,38,0),v(96,4,96),Enum.Material.Water)
            "#)).exec().unwrap();
        }
        lua.load(format!("{SETUP}\n{}", r#"
            t:FillBlock(cf(-46,38,0),v(4,4,96),Enum.Material.Rock)
        "#)).exec().unwrap();
        let wet = geometry::terrain_voxels::water::sample(
            &ctx, "lake", [-48.,39.,-48.], [48.,41.,48.], false);
        assert!((wet.fraction - 23./48.).abs() < 1e-9, "{snapshot}: {wet:?}");
        assert!((wet.gradient - 23./48.).abs() < 1e-9);
        assert!((wet.center[0] - 2.).abs() < 1e-9);
        lua.load(format!("{SETUP}\n{}", r#"
            local raft = part(0,40,.5)
            raft.Size = v(96,2,96)
            local sensor = Instance.new("FluidForceSensor",raft)
            near(sensor.BuoyancyForce.Y/workspace.Gravity,92*96,.01)
            near(sensor.BuoyancyTorque.Z/workspace.Gravity,2*92*96,.01)
            t:FillBlock(cf(-46,38,0),v(4,4,96),Enum.Material.Water)
            near(sensor.BuoyancyForce.Y/workspace.Gravity,96*96,.01)
            near(sensor.BuoyancyTorque.Z,0,.01)
        "#)).exec().unwrap();
    }
}

#[test]
fn broad_snapshot_raft_displaces_continuous_depth_across_local_edits() {
    let (lua, ctx, _sched) = tests::setup_world(vec![json!({
        "id":"lake", "class_name":"Terrain", "name":"Terrain", "parent":"ws",
        "server_owned":true, "properties":{"CanCollide":true,"CollisionGeometry":{
            "kind":"voxel_grid", "origin":[-64,8.25,-64], "cell_size":[4,2,4],
            "dimensions":[32,16,32], "occupancy":vec![true;16384],
            "material":{"$enum":{"type":"Material","value":2048}}
        }}
    })]);
    let sample = || geometry::terrain_voxels::water::sample(
        &ctx,"lake",[-48.,39.55,-48.],[48.,41.55,48.],false);
    let wet = sample();
    assert!((wet.fraction-0.35).abs()<1e-9, "{wet:?}");
    assert!((wet.gradient-0.5).abs()<1e-9);
    assert!((wet.center[1]-39.9).abs()<1e-9);
    lua.load(format!("{SETUP}\n{}",r#"
        local p = part(0,40,.35)
        p.Size = v(96,2,96)
        workspace:StepPhysics(2)
        workspace:StepPhysics(2)
        near(p.Position.Y,40.55,.005)
        near(p.AssemblyLinearVelocity.Y,0,.01)
        near(p.AssemblyAngularVelocity.Magnitude,0)
        t:FillBlock(cf(-24,42,0),v(48,4,96),Enum.Material.Rock)
    "#)).exec().unwrap();
    let cut = sample();
    assert!((cut.fraction-0.2875).abs()<1e-9,"{cut:?}");
    assert!((cut.gradient-0.5).abs()<1e-9);
    assert!((cut.center[0]-24.*0.25/1.15).abs()<1e-9);
}

#[test]
fn broad_raft_keeps_a_continuous_waterline_instead_of_bouncing_between_layers() {
    run(r#"
        t:FillBlock(cf(0,24,0),v(128,32,128),Enum.Material.Water)
        local p = part(0,40,.35)
        p.Size = v(100,2,100)
        workspace:StepPhysics(2)
        workspace:StepPhysics(2)
        near(p.Position.Y,40.3,.005)
        near(p.AssemblyLinearVelocity.Y,0,.01)
        near(p.AssemblyAngularVelocity.Magnitude,0)
    "#);
}

#[test]
fn long_steps_find_rock_above_a_rising_float() {
    run(r#"
        t:FillBlock(cf(0,28,0),v(16,40,16),Enum.Material.Water)
        t:FillBlock(cf(0,26,0),v(16,4,16),Enum.Material.Rock)
        local p = part(0,10,.1)
        workspace:StepPhysics(2)
        near(p.Position.Y,23,.01)
        assert(p.AssemblyLinearVelocity.Y < .01, "passed the roof")
    "#);
}

#[test]
fn tethered_local_float_wakes_only_when_released() {
    let (lua, ctx, sched) = tests::setup_world(vec![]);
    lua.load(format!(
        "{SETUP}\n{}",
        r#"
        fill()
        local pier = part(4,24,1)
        pier.Anchored = true
        buoy = part(0,24,.5)
        weld = Instance.new("WeldConstraint",pier)
        weld.Part0,weld.Part1 = pier,buoy
    "#
    ))
    .exec()
    .unwrap();
    let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1. / 60.);
    step(4);
    let state = ensure_state(&lua);
    let before = state.borrow().runs;
    step(10);
    assert_eq!(
        state.borrow().runs,
        before,
        "anchored weld kept full solver awake"
    );
    lua.load("assert(buoy.Position.Y == 24); weld:Destroy()")
        .exec()
        .unwrap();
    step(5);
    lua.load("assert(buoy.Position.Y>24,'buoy did not lift after release')")
        .exec()
        .unwrap();
}

#[test]
fn sleeping_swimmer_obeys_swimming_toggle_without_a_move_command() {
    let (lua, ctx, sched) = tests::setup_world(vec![]);
    lua.load(format!(
        "{SETUP}\n{RIG}\nhum,body,swim = h,root,states.Swimming"
    ))
    .exec()
    .unwrap();
    let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1. / 60.);
    step(8);
    lua.load("assert(hum:GetState()==swim); hum:SetStateEnabled(swim,false)")
        .exec()
        .unwrap();
    step(6);
    lua.load("assert(hum:GetState().Name=='Freefall' and body.Position.Y<23.5,'still floating'); hum:SetStateEnabled(swim,true)").exec().unwrap();
    step(6);
    lua.load("assert(hum:GetState()==swim and body.AssemblyLinearVelocity.Y==0,'still falling')")
        .exec()
        .unwrap();
}

#[test]
fn sleeping_float_tracks_density_and_velocity_edits() {
    let (lua, ctx, sched) = tests::setup_world(vec![]);
    lua.load(format!("{SETUP}\nfill(); buoy = part(0,24,1)"))
        .exec()
        .unwrap();
    let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1. / 60.);
    step(8);
    let st = ensure_state(&lua);
    assert_eq!(st.borrow().sleeping.len(), 1);
    lua.load("buoy.AssemblyLinearVelocity = Vector3.new(20,0,0)")
        .exec()
        .unwrap();
    step(60);
    lua.load("assert(buoy.Position.X > 1 and buoy.AssemblyLinearVelocity.X == 0, 'impulse never settled'); buoy.CustomPhysicalProperties = PhysicalProperties.new(1.6,0,0)").exec().unwrap();
    step(6);
    lua.load("assert(buoy.Position.Y < 23.9, 'changed density ignored')")
        .exec()
        .unwrap();
}

const FLOAT_PAIR: &str = r#"
    fill()
    left = part(-3,40,.5)
    right = part(3,40,.5)
    left.RootPriority = 100
    joint = Instance.new("WeldConstraint",left)
    joint.Part0, joint.Part1 = left,right
"#;

#[test]
fn distant_edits_leave_rafts_idle_but_flood_and_part_edits_still_wake() {
    let (lua, ctx, sched) = tests::setup_world(vec![]);
    lua.load(format!("{SETUP}\n{FLOAT_PAIR}\n{}", r#"
        dry = part(82, 22, .5)
        function pond(x, material)
            t:FillBlock(cf(x,22,2),v(4,4,8),material)
        end
    "#)).exec().unwrap();
    let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1. / 60.);
    step(8);
    let state = ensure_state(&lua);
    assert_eq!(state.borrow().sleeping.len(), 1);
    let before = state.borrow().runs;
    lua.load("pond(62, Enum.Material.Water); pond(66, Enum.Material.Rock)").exec().unwrap();
    step(3);
    assert_eq!(state.borrow().runs, before, "distant cells restarted raft physics");
    lua.load("pond(82, Enum.Material.Water)").exec().unwrap();
    step(3);
    lua.load("assert(dry.Position.Y > 22, 'new pond ignored')").exec().unwrap();
    lua.load(r#"
        dry:Destroy()
        local p = Instance.new("Part",workspace)
        p.Size = Vector3.one*2
        p.Position = Vector3.new(100,22,0)
        p.CustomPhysicalProperties = PhysicalProperties.new(.5,0,0)
        moved = p
    "#).exec().unwrap();
    step(2);
    lua.load("moved.Position=Vector3.new(0,24,0); pond(62, Enum.Material.Air)").exec().unwrap();
    step(3);
    lua.load("assert(moved.Position.Y > 24, 'part moved into existing water ignored')").exec().unwrap();
}

#[test]
fn draining_water_under_a_noncontact_pontoon_wakes_the_raft() {
    let (lua, ctx, sched) = tests::setup_world(vec![]);
    lua.load(format!("{SETUP}\n{FLOAT_PAIR}\nright.CanTouch=false; right.CanCollide=false"))
        .exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 8, 1./60.);
    assert_eq!(ensure_state(&lua).borrow().sleeping.len(), 1);
    lua.load(r#"
        workspace.Terrain:FillBlock(CFrame.new(2,38,0),Vector3.new(4,4,8),Enum.Material.Air)
    "#).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 4, 1./60.);
    lua.load("assert(right.Position.Y < left.Position.Y-.02, 'loss of buoyancy ignored')")
        .exec().unwrap();
}

#[test]
fn balanced_raft_sleeps_until_a_member_changes_mass() {
    let (lua, ctx, sched) = tests::setup_world(vec![]);
    lua.load(format!("{SETUP}\n{FLOAT_PAIR}")).exec().unwrap();
    let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1. / 60.);
    step(4);
    let st = ensure_state(&lua);
    let before = st.borrow().runs;
    step(20);
    assert_eq!(st.borrow().runs, before, "balanced raft did not sleep");
    lua.load("right.CustomPhysicalProperties = PhysicalProperties.new(2,0,0)")
        .exec()
        .unwrap();
    step(4);
    lua.load("assert(right.Position.Y < left.Position.Y-.02,'ballast ignored')")
        .exec()
        .unwrap();
}

#[test]
fn sleeping_weld_split_wakes_both_pontoons() {
    let (lua, ctx, sched) = tests::setup_world(vec![]);
    lua.load(format!("{SETUP}\n{FLOAT_PAIR}")).exec().unwrap();
    let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1. / 60.);
    step(5);
    let st = ensure_state(&lua);
    assert_eq!(st.borrow().sleeping.len(), 1, "one welded body");
    lua.load("joint:Destroy()").exec().unwrap();
    step(5);
    assert_eq!(st.borrow().sleeping.len(), 2, "two independent bodies");
    lua.load("workspace.Terrain:Clear()").exec().unwrap();
    step(8);
    lua.load("assert(right.Position.Y<39 and left.Position.Y<39,'lost support')")
        .exec()
        .unwrap();
}

#[test]
fn a_load_can_land_on_the_far_pontoon_but_not_between_pontoons() {
    let (lua, ctx, sched) = tests::setup_world(vec![]);
    lua.load(format!(
        "{SETUP}\n{FLOAT_PAIR}\n{}",
        r#"
        hits,wrong = 0,0
        right.Touched:Connect(function(other) if other == cargo then hits+=1 end end)
        left.Touched:Connect(function(other) if other == cargo then wrong+=1 end end)
        function drop()
            cargo = part(3,44,2)
            miss = part(0,44,2)
            cargo.AssemblyLinearVelocity = v(0,-1,0)
            miss.AssemblyLinearVelocity = v(0,-1,0)
        end
    "#
    ))
    .exec()
    .unwrap();
    let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1. / 60.);
    step(5);
    lua.load("drop()").exec().unwrap();
    step(16);
    lua.load(
        r#"
        assert(right.Position.Y < 39.9, "cargo missed pontoon: "..right.Position.Y)
        -- The off-center load tips the raft. Check the cargo's lowest
        -- support point against the actual deck, not the world Y axis.
        local deck = right.CFrame
        local center = deck:PointToObjectSpace(cargo.Position)
        local n = cargo.CFrame:VectorToObjectSpace(deck.UpVector)
        local radius = (math.abs(n.X)+math.abs(n.Y)+math.abs(n.Z))*0.5*cargo.Size.X
        local gap = center.Y - right.Size.Y*0.5 - radius
        assert(math.abs(gap)<.04, "cargo to deck gap "..gap)
        assert(math.abs(center.X)<1 and math.abs(center.Z)<1, "cargo slid off the deck")
        assert(right.Position.Y<left.Position.Y, "raft did not tip toward the load")
        assert(miss.Position.Y < cargo.Position.Y-1, "solid gap")
        assert(hits>0 and wrong==0, "wrong contact "..hits.." / "..wrong)
    "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn welded_float_catches_a_ledge_above_its_far_end() {
    run(r#"
        fill()
        local a = part(-3,20,.4)
        local b = part(3,20,.4)
        a.RootPriority = 100
        local joint = Instance.new("WeldConstraint",a)
        joint.Part0, joint.Part1 = a,b
        local roof = part(3,27,1)
        roof.Anchored=true
        local inGap = part(0,25,1)
        inGap.Anchored=true
        workspace:StepPhysics(1)
        near(a.Position.Y,25)
        near(b.Position.Y,25)
        b.CanCollide = false
        workspace:StepPhysics(.3)
        assert(a.Position.Y>26, "ghost pontoon blocked the raft")
    "#);
}

#[test]
fn horizontal_weld_sweeps_stop_at_the_first_colliding_member() {
    run(r#"
        workspace.Gravity = 0
        local base = part(0,20,1)
        local tip = part(5,20,1)
        base.RootPriority = 100
        base.CanCollide = false
        local joint = Instance.new("WeldConstraint",base)
        joint.Part0, joint.Part1 = base,tip
        local wall = part(10,20,1)
        wall.Anchored = true
        base.AssemblyLinearVelocity = v(20,0,0)
        workspace:StepPhysics(.5)
        near(tip.Position.X,8)
        near(base.Position.X,3)
        local ncc = Instance.new("NoCollisionConstraint",wall)
        ncc.Part0,ncc.Part1 = wall,tip
        base.AssemblyLinearVelocity = v(20,0,0)
        workspace:StepPhysics(.5)
        near(tip.Position.X,18)
        near(base.Position.X,13)
    "#);
}

#[test]
fn a_filtered_raft_still_sweeps_terrain_at_the_unselected_end() {
    run(r#"
        t:FillBlock(cf(0,24,0),v(96,32,16),Enum.Material.Water)
        t:FillBlock(cf(22,26,2),v(4,4,4),Enum.Material.Rock)
        local a = part(-22,17,.5)
        local b = part(22,17,.5)
        a.Position = v(-22,17,2)
        b.Position = v(22,17,2)
        a.RootPriority = 100
        local weld = Instance.new("WeldConstraint",a)
        weld.Part0, weld.Part1 = a,b
        workspace:StepPhysics(1,{a})
        near(a.Position.Y,23,.01)
        near(b.Position.Y,23,.01)
        near((a.Position-b.Position).Magnitude,44,.01)
    "#);
}

#[test]
fn sleeping_welded_beam_notices_loss_of_its_only_solid_foot() {
    let (lua, ctx, sched) = tests::setup_world(vec![]);
    lua.load(format!(
        "{SETUP}\n{}",
        r#"
        shelf = part(0,12,1)
        shelf.Anchored = true
        shelf.CanTouch = false
        -- Balance both ends about the only foot so the beam can sleep
        -- on the shelf and land level after the foot stops colliding.
        core = part(-5,20,1)
        counter = part(5,20,1)
        foot = part(0,20,1)
        local balance = Instance.new("WeldConstraint",counter)
        balance.Part0,balance.Part1 = core,counter
        core.RootPriority = 100
        weld = Instance.new("WeldConstraint",core)
        weld.Part0,weld.Part1 = core,foot
        core.AssemblyLinearVelocity = v(0,-1,0)
    "#
    ))
    .exec()
    .unwrap();
    let step = |n| tests::pump_frames(&lua, &ctx, &sched, n, 1. / 60.);
    step(30);
    lua.load("assert(math.abs(core.Position.Y-14)<.01,'not on shelf'); foot.CanCollide=false")
        .exec()
        .unwrap();
    step(35);
    lua.load(
        "assert(math.abs(core.Position.Y-1)<.01,'beam stayed on invisible foot '..core.Position.Y)",
    )
    .exec()
    .unwrap();
}
