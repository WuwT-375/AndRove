#![cfg(feature = "rust-host")]
use headless_luau::runtime_owner::{successful, Runtime};
use serde_json::json;
use std::time::{Duration, Instant};

fn run(source: &str) {
    run_with_nodes(source, vec![]);
}

fn run_with_nodes(source: &str, mut nodes: Vec<serde_json::Value>) {
    nodes.push(json!({"id":"workspace","class_name":"Workspace","name":"Workspace","properties":{}}));
    let mut vm = Runtime::new(
        json!({"version":1,"sequence":1,
            "services":{"Workspace":"workspace"},"nodes":nodes}),
        32,
    )
    .unwrap();
    let setup = r#"
        local m=Instance.new('Model', workspace)
        local function part(parent,cf,size)
            local p=Instance.new('Part',parent or m)
            p.Anchored=true;p.CFrame=cf or CFrame.new();p.Size=size or Vector3.new(2,2,2)
            return p
        end
        local function same(a,b)
            local av,bv={a:GetComponents()},{b:GetComponents()}
            for i=1,12 do assert(math.abs(av[i]-bv[i])<.0001,tostring(a)..' ~= '..tostring(b)) end
        end
    "#;
    let reply = vm
        .call(json!({"op":"execute","source":format!("{setup}\n{source}"),"timeout_ms":2000}))
        .unwrap();
    successful(&reply).unwrap();
    let job = reply["job_id"].as_u64().unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let status = vm.status(job).unwrap();
        successful(&status).unwrap();
        if status["completed"] == true {
            break;
        }
        assert!(Instant::now() < until, "{status}");
        vm.poll().unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        vm.take_movement_intents().is_empty(),
        "ordinary models must stay local"
    );
}

#[test]
fn terrain_lift_combines_solid_layers_with_parts_but_skips_water_and_air() {
    run_with_nodes(r#"
        local root=part(nil,CFrame.new(-20,1,0));m.PrimaryPart=root
        local ledge=part(workspace,CFrame.new(2,5,2))
        m:MoveTo(Vector3.new(2,1,2));same(root.CFrame,CFrame.new(2,7,2))
        m:MoveTo(root.Position);same(root.CFrame,CFrame.new(2,7,2))
        for _,x in {6,10} do
            m:MoveTo(Vector3.new(x,1,2));same(root.CFrame,CFrame.new(x,1,2))
        end
    "#, vec![json!({"id":"terrain","class_name":"Terrain","name":"Terrain","parent":"workspace",
        "properties":{"CollisionGeometry":{"kind":"voxel_grid","origin":[0,0,0],
            "cell_size":[4,2,4],"dimensions":[3,2,1],"occupancy":[true,true,true,true,false,false],
            "materials":[896,896,2048,2048,896,896]}}})]);
}

#[test]
fn placement_follows_terrain_edits_under_a_secondary_part() {
    run_with_nodes(r#"
        local t=workspace.Terrain
        local root=part(nil,CFrame.new(-20,1,0));m.PrimaryPart=root
        local wing=part(nil,CFrame.new(-12,1,0))
        local size=Vector3.new(4,4,4)
        local goal=Vector3.new(-6,1,2)
        for _,material in {Enum.Material.Rock,Enum.Material.Air,Enum.Material.Water} do
            t:FillBlock(CFrame.new(2,2,2),size,material)
            m:MoveTo(goal)
            local y=if material==Enum.Material.Rock then 5 else 1
            same(root.CFrame,CFrame.new(-6,y,2));same(wing.CFrame,CFrame.new(2,y,2))
        end
    "#, vec![json!({"id":"terrain","class_name":"Terrain","name":"Terrain","parent":"workspace","properties":{}})]);
}

fn cube_shells(centers: impl IntoIterator<Item = [i32; 2]>) -> serde_json::Value {
    let mut vertices = Vec::new();
    let mut triangles = Vec::new();
    for [cx, y] in centers {
        let offset = vertices.len();
        for [x, dy, z] in [
            [-3,-3,-3],[3,-3,-3],[3,3,-3],[-3,3,-3],
            [-3,-3,3],[3,-3,3],[3,3,3],[-3,3,3],
        ] {
            vertices.push([cx + x, y + dy, z]);
        }
        for face in [
            [0,2,1],[0,3,2],[4,5,6],[4,6,7],[0,1,5],[0,5,4],
            [3,7,6],[3,6,2],[0,4,7],[0,7,3],[1,2,6],[1,6,5],
        ] {
            triangles.push(face.map(|i: usize| i + offset));
        }
    }
    json!({"kind":"triangle_mesh","vertices":vertices,"triangles":triangles})
}

#[test]
fn placement_distinguishes_closed_mesh_interiors_from_gaps_between_shells() {
    run_with_nodes(r#"
        local root=part(nil,CFrame.new(-20,0,0))
        m.PrimaryPart=root
        for _,pair in {{0,0},{-6,-2},{6,10},{-3,-2}} do
            m:MoveTo(Vector3.new(0,pair[1],0))
            same(root.CFrame,CFrame.new(0,pair[2],0))
        end
        local mesh=workspace.Shelves
        root.Parent=workspace
        mesh.Parent=m
        m.PrimaryPart=mesh
        root.Position=Vector3.zero
        m:MoveTo(Vector3.zero)
        same(mesh.CFrame,CFrame.new())
        root.Position=Vector3.new(0,6,0)
        m:MoveTo(Vector3.zero)
        same(mesh.CFrame,CFrame.new(0,4,0))
    "#, vec![json!({"id":"mesh","class_name":"MeshPart","name":"Shelves","parent":"workspace",
        "properties":{"CanCollide":true,"Anchored":true,"Size":{"$vector3":[6,18,6]},
        "CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
        "CollisionGeometry":cube_shells([[0,-6],[0,6]])}})]);
}

#[test]
fn normalized_mesh_relocation_keeps_openings_from_distant_coordinates() {
    let mut geometry = cube_shells([[0, -6], [0, 6]]);
    geometry["local_scaled"] = json!(true);
    for point in geometry["vertices"].as_array_mut().unwrap() {
        for i in 0..3 {
            point[i] = json!(point[i].as_f64().unwrap() / [6., 18., 6.][i]);
        }
    }
    run_with_nodes(r#"
        local mesh=workspace.Shelves
        mesh.Parent=m
        m.PrimaryPart=mesh
        local blocker=part(workspace,CFrame.new())
        m:MoveTo(Vector3.zero)
        same(mesh.CFrame,CFrame.new())
        blocker.Position=Vector3.new(0,6,0)
        m:MoveTo(Vector3.zero)
        same(mesh.CFrame,CFrame.new(0,4,0))
    "#, vec![json!({"id":"mesh","class_name":"MeshPart","name":"Shelves","parent":"workspace",
        "properties":{"CanCollide":true,"Anchored":true,"Size":{"$vector3":[6,18,6]},
        "CFrame":{"$cframe":{"position":[1e20,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
        "CollisionGeometry":geometry}})]);
}

#[test]
fn placement_distinguishes_sparse_mesh_pairs_above_the_face_pair_limit() {
    // Even after culling face pairs, testing every containment ray against
    // all 1,812 faces in both directions exceeds the query budget.
    let geometry = cube_shells((-75..=75).map(|i| [13 * i, 0]));
    let rack = |name: &str| json!({"id":name,"class_name":"MeshPart","name":name,"parent":"workspace",
        "properties":{"CanCollide":true,"Anchored":true,"Size":{"$vector3":[1956,6,6]},
        "CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}},
        "CollisionGeometry":geometry}});
    run_with_nodes(r#"
        local mesh=workspace.MovingRack
        mesh.Parent=m
        m.PrimaryPart=mesh
        m:MoveTo(Vector3.new(6.5,0,0))
        same(mesh.CFrame,CFrame.new(6.5,0,0))
        m:MoveTo(Vector3.zero)
        same(mesh.CFrame,CFrame.new(0,6,0))
    "#, vec![rack("MovingRack"), rack("FixedRack")]);
}

#[test]
fn sphere_placement_on_a_tilted_face_uses_perpendicular_clearance() {
    run(r#"
        local root=part(nil,CFrame.new(-20,0,0))
        root.Shape=Enum.PartType.Ball
        m.PrimaryPart=root
        part(workspace,CFrame.Angles(0,0,math.pi/4),Vector3.new(20,2,20))
        for _,x in {-2,0,2} do
            m:MoveTo(Vector3.new(x,x,0))
            same(root.CFrame,CFrame.new(x,x+2*math.sqrt(2),0))
        end
    "#);
}

#[test]
fn sphere_grazing_a_box_corner_does_not_lift_in_either_order() {
    run(r#"
        local root=part(nil,CFrame.new(-20,0,0))
        m.PrimaryPart=root
        local obstacle=part(workspace,CFrame.new())
        for _,reverse in {false,true} do
            local ball,box=if reverse then root else obstacle,if reverse then obstacle else root
            box.Shape=Enum.PartType.Block
            box.Size=Vector3.new(2,6,2)
            ball.Shape=Enum.PartType.Ball
            ball.Size=Vector3.new(10,10,10)
            -- The horizontal clearance to the corner is exactly 5.
            m:MoveTo(Vector3.new(4,0,5))
            same(root.CFrame,CFrame.new(4,0,5))
            m:MoveTo(Vector3.new(4,0,4))
            same(root.CFrame,CFrame.new(4,3+math.sqrt(7),4))
            m:MoveTo(root.Position)
            same(root.CFrame,CFrame.new(4,3+math.sqrt(7),4))
        end
    "#);
}

#[test]
fn placement_uses_round_surfaces_in_both_orders() {
    run(r#"
        local root=part(nil,CFrame.new(-20,0,0))
        m.PrimaryPart=root
        local obstacle=part(workspace,CFrame.new())
        for _,reverse in {false,true} do
            local ball,box=if reverse then root else obstacle,if reverse then obstacle else root
            box.Shape=Enum.PartType.Block
            box.Size=Vector3.new(2,2,2)
            ball.Shape=Enum.PartType.Ball
            ball.Size=Vector3.new(10,10,10)
            m:MoveTo(Vector3.new(5,0,5))
            same(root.CFrame,CFrame.new(5,0,5))
            m:MoveTo(Vector3.new(4,0,0))
            same(root.CFrame,CFrame.new(4,5,0))
        end
        obstacle.Shape=Enum.PartType.Ball
        obstacle.Size=Vector3.new(10,10,10)
        m:MoveTo(Vector3.new(6,0,0))
        same(root.CFrame,CFrame.new(6,8,0))
        m:MoveTo(Vector3.new(6,0,8))
        same(root.CFrame,CFrame.new(6,0,8))
    "#);
}

#[test]
fn placement_uses_slopes_of_wedges_and_corner_wedges() {
    run(r#"
        local root=part(nil,CFrame.new(-20,0,0));m.PrimaryPart=root
        for _,class in {"WedgePart","CornerWedgePart"} do
            local obstacle=Instance.new(class,workspace)
            obstacle.Anchored=true
            obstacle.Size=Vector3.new(10,10,10)
            obstacle.CFrame=CFrame.new()
            m:MoveTo(Vector3.new(0,-1,0))
            same(root.CFrame,CFrame.new(0,2,0))
            m:MoveTo(root.Position)
            same(root.CFrame,CFrame.new(0,2,0))
            obstacle:Destroy()
        end
    "#);
}

#[test]
fn tilted_cylinder_side_cap_and_rim_in_either_order() {
    run(r#"
        local root=part(nil,CFrame.new(-40,0,0))
        m.PrimaryPart=root
        local ball=part(m,CFrame.new(-20,0,0),Vector3.new(4,4,4))
        ball.Shape=Enum.PartType.Ball
        local tilt=CFrame.Angles(0,0,math.pi/4)
        local cylinder=part(workspace,tilt,Vector3.new(10,6,6))
        cylinder.Shape=Enum.PartType.Cylinder
        for _,reverse in {false,true} do
            if reverse then
                ball.Parent=workspace
                ball.CFrame=CFrame.new()
                cylinder.CFrame=root.CFrame*CFrame.new(20,0,0)*tilt
                cylinder.Parent=m
            end
            for _,sample in {{0,5,0},{0,4,math.sqrt(18)},{3,0,7*math.sqrt(2)-3},
                             {math.sqrt(2),0,4*math.sqrt(2)+2}} do
                local x,z,y=table.unpack(sample)
                m:MoveTo(Vector3.new(x-20,0,z))
                same(root.CFrame,CFrame.new(x-20,y,z))
                m:MoveTo(root.Position)
                same(root.CFrame,CFrame.new(x-20,y,z))
            end
        end
    "#);
}

#[test]
fn horizontal_cylinder_rim_clearance_in_either_order() {
    run(r#"
        local root=part(nil,CFrame.new(-20,0,0))
        m.PrimaryPart=root
        local obstacle=part(workspace,CFrame.new())
        for _,reverse in {false,true} do
            local ball,cylinder=if reverse then root else obstacle,if reverse then obstacle else root
            ball.Shape=Enum.PartType.Ball
            ball.Size=Vector3.new(10,10,10)
            cylinder.Shape=Enum.PartType.Cylinder
            cylinder.Size=Vector3.new(4,6,6)
            m:MoveTo(Vector3.new(5,0,7))
            same(root.CFrame,CFrame.new(5,0,7))
            m:MoveTo(Vector3.new(5,0,6))
            same(root.CFrame,CFrame.new(5,math.sqrt(13),6))
            m:MoveTo(root.Position)
            same(root.CFrame,CFrame.new(5,math.sqrt(13),6))
        end
    "#);
}

#[test]
fn upright_cylinder_distinguishes_side_tangency_from_cap_overlap() {
    run(r#"
        local root=part(nil,CFrame.new(-20,0,0),Vector3.new(4,4,4))
        root.Shape=Enum.PartType.Ball
        m.PrimaryPart=root
        local obstacle=part(workspace,CFrame.Angles(0,0,math.pi/2),Vector3.new(10,6,6))
        obstacle.Shape=Enum.PartType.Cylinder
        m:MoveTo(Vector3.new(3,0,4))
        same(root.CFrame,CFrame.new(3,0,4))
        m:MoveTo(Vector3.new(0,0,4))
        same(root.CFrame,CFrame.new(0,5+math.sqrt(3),4))
        m:MoveTo(Vector3.new(0,0,1))
        same(root.CFrame,CFrame.new(0,7,1))
        obstacle.CFrame=CFrame.Angles(0,math.pi/4,0)
        m:MoveTo(Vector3.new(2,0,2))
        same(root.CFrame,CFrame.new(2,math.sqrt(17),2))
    "#);
}

#[test]
fn cylinder_placement_uses_the_curved_side() {
    run(r#"
        local root=part(nil,CFrame.new(-20,0,0));m.PrimaryPart=root
        local obstacle=part(workspace,CFrame.new(),Vector3.new(4,10,10))
        obstacle.Shape=Enum.PartType.Cylinder
        m:MoveTo(Vector3.new(0,0,4))
        same(root.CFrame,CFrame.new(0,5,4))
        m:MoveTo(root.Position)
        same(root.CFrame,CFrame.new(0,5,4))
    "#);
}

#[test]
fn distant_rotated_root_preserves_child_offset_when_placing_model() {
    run(r#"
        local rotation=CFrame.Angles(.31,.72,-.41)
        local shift=Vector3.new(2^27,-2^27,2^27)
        local offset=Vector3.new(32,16,-64)
        local root=part(nil,CFrame.new(shift)*rotation)
        local child=part(nil,CFrame.new(shift+offset)*rotation)
        m.PrimaryPart=root
        m:MoveTo(Vector3.new(3,4,5))
        same(root.CFrame,CFrame.new(3,4,5))
        same(child.CFrame,root.CFrame*CFrame.new(rotation:VectorToObjectSpace(offset)))
    "#);
}

#[test]
fn placement_stops_at_the_first_gap_below_overhead_floors() {
    run(r#"
        local root=part(nil,CFrame.new(-100,1,0))
        m.PrimaryPart=root
        local last
        for i=1,1000 do
            last=part(nil,CFrame.new(-100,1+i*8,0))
            part(workspace,CFrame.new(0,9000+i*8,0))
        end
        -- The first lift reaches the upper part's obstacles. Stop when
        -- the top face just touches the underside of the next floor.
        part(workspace,CFrame.new(0,8011,0))
        part(workspace,CFrame.new(0,8007,0))
        part(workspace,CFrame.new(0,8004,0))
        part(workspace,CFrame.new(0,1,0))
        m:MoveTo(Vector3.new(0,1,0))
        same(root.CFrame,CFrame.new(0,9,0))
        same(last.CFrame,CFrame.new(0,8009,0))
    "#);
}

#[test]
fn stacked_placement_skips_floors_already_below_the_model() {
    run(r#"
        local root=part(nil,CFrame.new(-100,1,0))
        m.PrimaryPart=root
        local last
        for i=1,1000 do
            last=part(nil,CFrame.new(-100,1+i*8,0))
            part(workspace,CFrame.new(0,-i*8,0))
        end
        -- This obstacle's center is below the model but its rotated top
        -- reaches y=2. The bottom of the model must rest on that face.
        part(workspace,CFrame.new(0,-2,0)*CFrame.Angles(0,0,math.pi/2),Vector3.new(8,2,2))
        m:MoveTo(Vector3.new(0,1,0))
        same(root.CFrame,CFrame.new(0,3,0))
        same(last.CFrame,CFrame.new(0,8003,0))
    "#);
}

#[test]
fn sparse_placement_skips_unrelated_pairs_and_lifts_at_the_far_end() {
    run(r#"
        local root=part(nil,CFrame.new(-100,1,0))
        m.PrimaryPart=root
        local last
        for i=1,1000 do
            last=part(nil,CFrame.new(-100,1,i*8))
            part(workspace,CFrame.new(0,1,i*8-4))
        end
        part(workspace,CFrame.new(0,1,8000))
        m:MoveTo(Vector3.new(0,1,0))
        same(root.CFrame,CFrame.new(0,3,0))
        same(last.CFrame,CFrame.new(0,3,8000))
    "#);
}

#[test]
fn primary_origin_ignores_pivot_offset_resets_rotation_and_preserves_part_offsets() {
    run(r#"
        local root=part(nil,CFrame.new(2,3,4)*CFrame.Angles(.2,.7,.1))
        root.PivotOffset=CFrame.new(7,8,9)*CFrame.Angles(.3,.2,.4)
        local relative=CFrame.new(0,3,1)*CFrame.Angles(.1,.2,.3)
        local head=part(nil,root.CFrame*relative)
        m.PrimaryPart=root
        assert(m:MoveTo(Vector3.new(20,30,40))==nil)
        same(root.CFrame,CFrame.new(20,30,40))
        same(head.CFrame,root.CFrame*relative)
        same(m:GetPivot(),root.CFrame*root.PivotOffset)
        same(root.PivotOffset,CFrame.new(7,8,9)*CFrame.Angles(.3,.2,.4))
    "#);
}

#[test]
fn fallback_root_aliases_and_empty_models_work() {
    run(r#"
        m:MoveTo(Vector3.new(9,8,7))
        local root=part(nil,CFrame.new(1,2,3)*CFrame.Angles(0,1,0))
        m:moveTo(Vector3.new(4,5,6));same(root.CFrame,CFrame.new(4,5,6))
        m:move(Vector3.new(7,8,9));same(root.CFrame,CFrame.new(7,8,9))
        local pivot=m:GetPivot()
        root.CFrame=CFrame.new(40,50,60);same(m:GetPivot(),pivot)
    "#);
}

#[test]
fn obstructed_destination_lifts_past_stacked_parts_and_does_not_drift() {
    run(r#"
        local root=part(nil,CFrame.new(-20,1,0));m.PrimaryPart=root
        part(workspace,CFrame.new(0,1,0),Vector3.new(10,2,10))
        part(workspace,CFrame.new(0,4,0),Vector3.new(10,2,10))
        m:MoveTo(Vector3.new(0,1,0));same(root.CFrame,CFrame.new(0,6,0))
        m:MoveTo(root.Position);same(root.CFrame,CFrame.new(0,6,0))
        m:MoveTo(Vector3.new(20,1,0));same(root.CFrame,CFrame.new(20,1,0))
    "#);
}

#[test]
fn collision_placement_ignores_noncollidable_storage_and_other_world_roots() {
    run(r#"
        local root=part(nil,CFrame.new(-20,1,0));m.PrimaryPart=root
        local ghost=part(workspace,CFrame.new(0,1,0),Vector3.new(10,10,10));ghost.CanCollide=false
        local detached=Instance.new('Folder');part(detached,CFrame.new(0,1,0),Vector3.new(10,10,10))
        local other=Instance.new('WorldModel',workspace);part(other,CFrame.new(0,1,0),Vector3.new(10,10,10))
        m:MoveTo(Vector3.new(0,1,0));same(root.CFrame,CFrame.new(0,1,0))
    "#);
}

#[test]
fn failed_arguments_or_foreign_primary_do_not_move_any_part() {
    run(r#"
        local root=part(nil,CFrame.new(3,4,5));m.PrimaryPart=root
        local original=root.CFrame
        assert(not pcall(function() m:MoveTo(CFrame.new()) end))
        assert(not pcall(function() m:MoveTo(Vector3.new(0/0,0,0)) end))
        same(root.CFrame,original)
        -- Reflection ignores surplus parameters. The first point is the destination.
        m:MoveTo(Vector3.new(2,4,5),Vector3.new(100,200,300))
        same(root.CFrame,CFrame.new(2,4,5));m:MoveTo(original.Position)
        same(root.CFrame,original)
        local outside=part(workspace,CFrame.new(99,99,99));m.PrimaryPart=outside
        assert(not pcall(function() m:MoveTo(Vector3.new(1,2,3)) end))
        same(root.CFrame,original);same(outside.CFrame,CFrame.new(99,99,99))
    "#);
}

#[test]
fn rotated_obstacle_bounds_do_not_block_empty_corners() {
    run(r#"
        local root=part(nil,CFrame.new(-20,1,0),Vector3.new(1,1,1));m.PrimaryPart=root
        part(workspace,CFrame.new(0,1,0)*CFrame.Angles(0,math.pi/4,0),Vector3.new(10,2,1))
        m:MoveTo(Vector3.new(3,1,3));same(root.CFrame,CFrame.new(3,1,3))
        m:MoveTo(Vector3.new(2,1,-2));same(root.CFrame,CFrame.new(2,2.5,-2))
    "#);
}

#[test]
fn property_callbacks_observe_the_complete_model_move() {
    run(r#"
        local root=part(nil,CFrame.new());m.PrimaryPart=root
        local head=part(nil,CFrame.new(0,3,0))
        local count,ready=0,true
        root:GetPropertyChangedSignal('Position'):Connect(function()
            count+=1;ready=ready and head.Position==Vector3.new(20,33,40)
        end)
        m:MoveTo(Vector3.new(20,30,40));task.wait()
        assert(count==1 and ready)
    "#);
}
