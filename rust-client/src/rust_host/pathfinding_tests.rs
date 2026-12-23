use super::{
    install_bindings,
    scheduler::{self, Scheduler},
    world::{World, WorldRef},
};
use mlua::Lua;
use serde_json::json;
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

fn base_world() -> WorldRef {
    let snapshot = json!({
        "version": 1,
        "sequence": 1,
        "services": {
            "Workspace": "workspace"
        },
        "nodes": [
            {
                "id": "game",
                "class_name": "DataModel",
                "name": "game",
                "parent": null,
                "properties": {},
                "server_owned": true
            },
            {
                "id": "workspace",
                "class_name": "Workspace",
                "name": "Workspace",
                "parent": "game",
                "properties": {},
                "server_owned": true
            }
        ]
    });
    Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()))
}

pub(super) fn setup() -> (Lua, WorldRef, Rc<RefCell<Scheduler>>) {
    let lua = Lua::new();
    let world = base_world();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    install_bindings(&lua, &world).unwrap();
    (lua, world, sched)
}

#[test]
fn deep_model_modifiers_follow_reparenting_and_nearest_override() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v=Vector3.new
        local floor=Instance.new("Part",workspace)
        floor.Anchored=true
        floor.Size=v(60,1,20)
        floor.Position=v(0,-.5,0)
        local doors=Instance.new("Model",workspace)
        local pass=Instance.new("PathfindingModifier",doors)
        pass.PassThrough=true
        local group=Instance.new("Model",doors)
        local parent=group
        for i=1,48 do parent=Instance.new("Folder",parent) end
        local walls={}
        for _,x in {-4,4} do
            local wall=Instance.new("Part",parent)
            wall.Anchored=true
            wall.Size=v(1,15,60)
            wall.Position=v(x,7,0)
            table.insert(walls,wall)
        end
        local path=game:GetService("PathfindingService"):CreatePath({AgentCanJump=false})
        path:ComputeAsync(v(-20,2,0),v(20,2,0))
        assert(path.Status==Enum.PathStatus.Success,"deep pass-through")
        assert(path:CheckOcclusionAsync(1)==-1)
        local override=Instance.new("PathfindingModifier",group)
        assert(path:CheckOcclusionAsync(1)>0,"nearer solid group")
        override:Destroy()
        local solid=Instance.new("PathfindingModifier",walls[2])
        assert(path:CheckOcclusionAsync(1)>0,"part override")
        solid:Destroy()
        assert(path:CheckOcclusionAsync(1)==-1,"restored group")
        group.Parent=workspace
        assert(path:CheckOcclusionAsync(1)>0,"moved outside")
        group.Parent=doors
        assert(path:CheckOcclusionAsync(1)==-1,"moved inside")
    "#).exec()
}

#[test]
fn enclosed_mesh_volume_blocks_routes_and_modifier_costs() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local floor=Instance.new("Part",workspace)
        floor.Anchored=true
        floor.Size=Vector3.new(50,1,40)
        floor.Position=Vector3.new(0,-.5,0)
        local block=Instance.new("Part")
        block.Size=Vector3.new(80,80,80)
        local mesh=game:GetService("GeometryService"):BakeToMeshAsync(block)
        mesh.Anchored=true
        mesh.Parent=workspace
        local function route(cost)
            local path=game:GetService("PathfindingService"):CreatePath({
                AgentCanJump=false,Costs={Restricted=cost}
            })
            path:ComputeAsync(Vector3.new(-12,2,0),Vector3.new(12,2,0))
            return path
        end
        -- The top is within endpoint snap range, but the floor inside isn't usable.
        local roof=route(1)
        assert(roof.Status==Enum.PathStatus.Success,"reachable roof")
        for _,wp in roof:GetWaypoints() do assert(math.abs(wp.Position.Y-40)<.01,"inside solid") end
        mesh.Size=Vector3.one*180
        assert(route(1).Status==Enum.PathStatus.NoPath,"roof beyond snap range")
        local modifier=Instance.new("PathfindingModifier",mesh)
        modifier.PassThrough=true
        modifier.Label="Restricted"
        assert(route(math.huge).Status==Enum.PathStatus.NoPath,"inside forbidden zone")
        local clear=route(1)
        assert(clear.Status==Enum.PathStatus.Success,"pass through")
        assert(clear:GetWaypoints()[2].Label=="Restricted","interior label")
        mesh.Position=Vector3.new(0,200,0)
        assert(route(math.huge).Status==Enum.PathStatus.Success,"moved away")
        mesh:Destroy()
        -- A second box shares one vertical edge with the first. The
        -- entire route is in the first volume, away from all triangles.
        local model=Instance.new("Model")
        block.Parent=model
        local second=block:Clone()
        second.Position=Vector3.new(80,0,80)
        second.Parent=model
        local welded=game:GetService("GeometryService"):BakeToMeshAsync(model)
        welded.Anchored,welded.Parent=true,workspace
        local zone=Instance.new("PathfindingModifier",welded)
        zone.PassThrough,zone.Label=true,"Restricted"
        assert(route(math.huge).Status==Enum.PathStatus.NoPath,"welded exclusion")
        local allowed=route(1)
        assert(allowed.Status==Enum.PathStatus.Success,"welded pass through")
        assert(allowed:GetWaypoints()[2].Label=="Restricted","welded interior label")
        -- Empty corner inside the overall bounds but outside both boxes.
        welded.Position=Vector3.new(-40,0,40)
        assert(route(math.huge).Status==Enum.PathStatus.Success,"welded empty corner")
    "#).exec()
}

#[test]
fn mesh_door_clearance_follows_agent_size_and_pose() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local g=game:GetService("GeometryService")
        local pfs=game:GetService("PathfindingService")
        local floor=Instance.new("Part",workspace)
        floor.Anchored=true
        floor.Size=Vector3.new(24,1,40)
        floor.Position=Vector3.new(0,-.5,0)
        local model=Instance.new("Model")
        local function block(size,pos)
            local p=Instance.new("Part",model)
            p.Anchored=true
            p.Size=size
            p.Position=pos
        end
        for _,side in {-1,1} do
            block(Vector3.new(16,14,4),Vector3.new(side*11,7,0))
        end
        block(Vector3.new(6,8,4),Vector3.new(0,10,0))
        local door=g:BakeToMeshAsync(model)
        door.Anchored=true
        door.Parent=workspace
        local function route(radius,height)
            local path=pfs:CreatePath({AgentRadius=radius,AgentHeight=height,AgentCanJump=false})
            path:ComputeAsync(Vector3.new(0,2,-15),Vector3.new(0,2,15))
            return path
        end
        local path=route(1,5)
        assert(path.Status==Enum.PathStatus.Success,"open doorway")
        assert(path:CheckOcclusionAsync(1)==-1)
        assert(route(4,5).Status==Enum.PathStatus.NoPath,"too wide")
        assert(route(1,8).Status==Enum.PathStatus.NoPath,"too tall")
        door.Position+=Vector3.xAxis*6
        assert(path:CheckOcclusionAsync(1)~=-1,"shifted wall")
        assert(route(1,5).Status==Enum.PathStatus.Success,"shifted opening")
        door:Destroy()
        local hull=g:BakeToMeshAsync(model,{CollisionFidelity=Enum.CollisionFidelity.Hull})
        hull.Anchored=true
        hull.Parent=workspace
        assert(route(1,5).Status==Enum.PathStatus.NoPath,"convex hull closes the gap")
        hull:Destroy()
        floor:Destroy()
        local bridge=Instance.new("Part")
        bridge.Size=Vector3.new(10,2,40)
        local deck=g:BakeToMeshAsync(bridge,{CollisionFidelity=Enum.CollisionFidelity.Hull})
        deck.Anchored=true
        deck.Position=Vector3.new(0,-1,0)
        deck.Parent=workspace
        local crossing=route(1,5)
        assert(crossing.Status==Enum.PathStatus.Success,"convex bridge")
        for _,wp in crossing:GetWaypoints() do assert(math.abs(wp.Position.Y)<.01,"deck height") end
    "#).exec()
}

#[test]
fn create_path_validates_parameters_and_exposes_readonly_members() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(
        r#"
        local pfs = game:GetService("PathfindingService")
        assert(pfs ~= nil and pfs.ClassName == "PathfindingService")
        assert(pfs == game:GetService("PathfindingService"))

        -- Path is not directly creatable via Instance.new
        local ok_new = pcall(function() return Instance.new("Path") end)
        assert(not ok_new, "Path should not be creatable via Instance.new")

        local path = pfs:CreatePath()
        assert(typeof(path) == "Instance")
        assert(path.ClassName == "Path" and path:IsA("Path") and path:IsA("Instance"))
        assert(path.Status == Enum.PathStatus.NoPath)
        assert(#path:GetWaypoints() == 0)
        assert(#path:GetPointCoordinates() == 0)
        assert(typeof(path.Blocked) == "RBXScriptSignal")
        assert(typeof(path.Unblocked) == "RBXScriptSignal")

        local ok_set_status = pcall(function() path.Status = Enum.PathStatus.Success end)
        assert(not ok_set_status, "Path.Status must be read-only")

        local ok_set_blocked = pcall(function() path.Blocked = nil end)
        assert(not ok_set_blocked, "Path.Blocked must be read-only")

        -- Parameter validation checks
        assert(not pcall(function() pfs:CreatePath("bad") end))
        assert(not pcall(function() pfs:CreatePath({ AgentRadius = 0 }) end))
        assert(not pcall(function() pfs:CreatePath({ AgentRadius = -2 }) end))
        assert(not pcall(function() pfs:CreatePath({ AgentHeight = 0 }) end))
        assert(not pcall(function() pfs:CreatePath({ AgentCanJump = 1 }) end))
        assert(not pcall(function() pfs:CreatePath({ AgentCanClimb = "no" }) end))
        assert(not pcall(function() pfs:CreatePath({ WaypointSpacing = 0 }) end))
        assert(not pcall(function() pfs:CreatePath({ WaypointSpacing = -4 }) end))
        assert(not pcall(function() pfs:CreatePath({ Costs = { Bad = 0 } }) end))
        assert(not pcall(function() pfs:CreatePath({ Costs = { Bad = -5 } }) end))
        assert(not pcall(function() pfs:CreatePath({ Costs = { [1] = 2 } }) end))

        local huge_spacing = pfs:CreatePath({ WaypointSpacing = math.huge, Costs = { Danger = math.huge, Road = 0.5 } })
        assert(huge_spacing.Status == Enum.PathStatus.NoPath)
        "#,
    )
    .exec()
}

#[test]
fn straight_walk_subdivides_by_waypoint_spacing_and_supports_helper_methods() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(
        r#"
        local floor = Instance.new("Part")
        floor.Anchored = true
        floor.Size = Vector3.new(100, 2, 100)
        floor.Position = Vector3.new(0, -1, 0) -- top surface at y = 0
        floor.Parent = workspace

        local pfs = game:GetService("PathfindingService")
        local path = pfs:CreatePath({ WaypointSpacing = 4 })
        path:ComputeAsync(Vector3.new(-10, 3, 0), Vector3.new(10, 3, 0))
        assert(path.Status == Enum.PathStatus.Success, "expected Success, got " .. tostring(path.Status))

        local wps = path:GetWaypoints()
        assert(#wps == 6, "expected 6 waypoints (0,4,8,12,16,20), got " .. tostring(#wps))
        local positions = path:GetPointCoordinates()
        assert(#positions == #wps)
        assert(path:CheckOcclusionAsync(#wps) == -1)
        assert(not pcall(function() path:CheckOcclusionAsync(#wps + 1) end), "past end must error")
        assert(not pcall(function() path:CheckOcclusionAsync(-1) end))
        assert(not pcall(function() path:CheckOcclusionAsync(math.huge) end))
        assert(path:CheckOcclusionAsync(1) == -1)
        for i, wp in ipairs(wps) do
            assert(typeof(wp) == "PathWaypoint")
            assert(typeof(positions[i]) == "Vector3" and positions[i] == wp.Position)
            assert(wp.Action == Enum.PathWaypointAction.Walk)
            assert(wp.Label == "")
            local expected_x = -10 + (i - 1) * 4
            assert(math.abs(wp.Position.X - expected_x) < 0.05, "unexpected X at " .. i .. ": " .. tostring(wp.Position))
            assert(math.abs(wp.Position.Y - 0) < 0.05, "unexpected Y at " .. i .. ": " .. tostring(wp.Position))
            assert(math.abs(wp.Position.Z - 0) < 0.05)
        end

        table.clear(positions)
        assert(#path:GetPointCoordinates() == #wps)
        -- WaypointSpacing = math.huge emits only corner/endpoint waypoints
        local unspaced = pfs:CreatePath({ WaypointSpacing = math.huge })
        unspaced:ComputeAsync(Vector3.new(-10, 2, 0), Vector3.new(10, 2, 0))
        assert(unspaced.Status == Enum.PathStatus.Success)
        local uwps = unspaced:GetWaypoints()
        assert(#uwps == 2, "expected 2 waypoints for math.huge spacing, got " .. tostring(#uwps))

        -- FindPathAsync, ComputeSmoothPathAsync, ComputeRawPathAsync
        local found = pfs:FindPathAsync(Vector3.new(-8, 2, 0), Vector3.new(8, 2, 0))
        assert(found.Status == Enum.PathStatus.Success and #found:GetWaypoints() == 5)

        local smooth = pfs:ComputeSmoothPathAsync(Vector3.new(-8, 2, 0), Vector3.new(8, 2, 0), 50)
        assert(smooth.Status == Enum.PathStatus.Success and #smooth:GetWaypoints() == 5)

        local raw = pfs:ComputeRawPathAsync(Vector3.new(-8, 2, 0), Vector3.new(8, 2, 0), 50)
        assert(raw.Status == Enum.PathStatus.Success and #raw:GetWaypoints() >= 2)

        local out_of_range = pfs:ComputeSmoothPathAsync(Vector3.new(-8, 2, 0), Vector3.new(8, 2, 0), 5)
        assert(out_of_range.Status == Enum.PathStatus.ClosestOutOfRange)
        assert(#out_of_range:GetWaypoints() == 0)
        "#,
    )
    .exec()
}

#[test]
fn tiny_agents_cannot_cross_thin_walls_between_samples() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v = Vector3.new
        local function block(size, pos)
            local p = Instance.new("Part", workspace)
            p.Anchored, p.Size, p.Position = true, size, pos
            return p
        end
        block(v(32,2,12),v(0,-1,0))
        local service = game:GetService("PathfindingService")
        local function route(jump)
            local path = service:CreatePath({AgentRadius=0.05,AgentCanJump=jump,WaypointSpacing=32})
            path:ComputeAsync(v(-8,1,0),v(8,1,0))
            return path
        end
        local open = route(false)
        assert(open.Status==Enum.PathStatus.Success and open:CheckOcclusionAsync(1)==-1)
        local wall = block(v(.05,16,32),v(.2,8,0))
        assert(open:CheckOcclusionAsync(1)>0,"missed new wall")
        assert(route(false).Status==Enum.PathStatus.NoPath,"walked through wall")
        assert(route(true).Status==Enum.PathStatus.NoPath,"jumped through wall")
        wall.CanCollide=false
        assert(open:CheckOcclusionAsync(1)==-1)
        assert(route(false).Status==Enum.PathStatus.Success)
    "#).exec()
}

#[test]
fn routes_around_tall_wall_and_ignores_non_collidable_parts() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(
        r#"
        local floor = Instance.new("Part")
        floor.Anchored = true
        floor.Size = Vector3.new(120, 2, 120)
        floor.Position = Vector3.new(0, -1, 0)
        floor.Parent = workspace

        -- Tall wall (14 studs > 7.2 jump limit) spanning z in [-12, 12], x in [-2, 2]
        local wall = Instance.new("Part")
        wall.Anchored = true
        wall.Size = Vector3.new(4, 14, 24)
        wall.Position = Vector3.new(0, 7, 0)
        wall.Parent = workspace

        -- Decorative non-collidable curtain across the detour
        local ghost = Instance.new("Part")
        ghost.Anchored = true
        ghost.CanCollide = false
        ghost.Size = Vector3.new(4, 14, 80)
        ghost.Position = Vector3.new(0, 7, 20)
        ghost.Parent = workspace

        local pfs = game:GetService("PathfindingService")
        local path = pfs:CreatePath({ AgentRadius = 2, AgentHeight = 5, AgentCanJump = true, WaypointSpacing = 3 })
        path:ComputeAsync(Vector3.new(-14, 2, 0), Vector3.new(14, 2, 0))
        assert(path.Status == Enum.PathStatus.Success, "expected detour around tall wall, got " .. tostring(path.Status))

        local wps = path:GetWaypoints()
        assert(#wps >= 4)
        local max_abs_z = 0
        for _, wp in ipairs(wps) do
            max_abs_z = math.max(max_abs_z, math.abs(wp.Position.Z))
            -- Every waypoint must keep AgentRadius clearance outside the wall box [-2, 2] x [-12, 12]
            local inside_wall_x = math.abs(wp.Position.X) < (2 + 1.8)
            local inside_wall_z = math.abs(wp.Position.Z) < (12 + 1.8)
            assert(not (inside_wall_x and inside_wall_z), "waypoint clipped into wall: " .. tostring(wp.Position))
        end
        assert(max_abs_z >= 13.5, "expected route to go around Z >= 13.5, got max |Z| = " .. tostring(max_abs_z))
        assert((wps[#wps].Position - Vector3.new(14, 0, 0)).Magnitude < 0.1)
        "#,
    )
    .exec()
}

#[test]
fn thin_step_above_walk_limit_needs_a_jump_between_samples() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v=Vector3.new
        local floor=Instance.new("Part",workspace)
        floor.Anchored,floor.Size,floor.Position=true,v(48,1,16),v(0,-.5,0)
        local function route(jump,dir)
            local p=game:GetService("PathfindingService"):CreatePath({
                AgentCanJump=jump,WaypointSpacing=math.huge
            })
            p:ComputeAsync(v(-16*dir,1,0),v(16*dir,1,0))
            return p
        end
        local clear=route(false,1)
        assert(#clear:GetWaypoints()==2)
        local curb=Instance.new("Part",workspace)
        curb.Anchored=true
        local function set(h)
            curb.Size=v(.06,h,24)
            curb.Position=v(.37,h/2,0)
        end
        set(1.4)
        assert(clear:CheckOcclusionAsync(1)==2,"missed raised strip")
        for _,dir in {-1,1} do
            assert(route(false,dir).Status==Enum.PathStatus.NoPath,"walked through strip")
            local jump=route(true,dir)
            local jumped=false
            for _,wp in jump:GetWaypoints() do
                if wp.Action==Enum.PathWaypointAction.Jump then jumped=true end
            end
            assert(jumped and jump:CheckOcclusionAsync(1)==-1,"missing jump")
        end
        set(.8)
        assert(clear:CheckOcclusionAsync(1)==-1,"walkable curb")
        assert(route(false,1).Status==Enum.PathStatus.Success)
        set(1.4)
        curb.CFrame=curb.CFrame*CFrame.Angles(.01,0,0)
        assert(clear:CheckOcclusionAsync(1)==2,"tilted curb")
        curb.Shape=Enum.PartType.Cylinder
        curb.Size=v(.06,1.4,1.4)
        assert(clear:CheckOcclusionAsync(1)==2,"round curb")
        local function diagonal()
            curb.CFrame=CFrame.new(curb.Position)*CFrame.Angles(0,math.pi/6,0)
        end
        diagonal()
        assert(clear:CheckOcclusionAsync(1)==2,"diagonal cylinder")
        curb:Destroy()
        curb=Instance.new("WedgePart",workspace)
        curb.Anchored=true
        set(2.4)
        assert(clear:CheckOcclusionAsync(1)==2,"raised wedge")
        diagonal()
        assert(clear:CheckOcclusionAsync(1)==2,"diagonal wedge")
        set(1.4)
        assert(clear:CheckOcclusionAsync(1)==-1,"low side of wedge")
        curb:Destroy()
        local source=Instance.new("Part")
        source.Size=v(.06,1.4,24)
        for _,options in {{},{CollisionFidelity=Enum.CollisionFidelity.Hull}} do
            curb=game:GetService("GeometryService"):BakeToMeshAsync(source,options)
            curb.Anchored,curb.Parent=true,workspace
            set(1.4)
            assert(clear:CheckOcclusionAsync(1)==2,"raised mesh")
            diagonal()
            assert(clear:CheckOcclusionAsync(1)==2,"diagonal mesh")
            set(.8)
            assert(clear:CheckOcclusionAsync(1)==-1,"low mesh")
            for _,dir in {-1,1} do
                assert(route(false,dir).Status==Enum.PathStatus.Success,"low mesh route")
            end
            curb.Size=v(.06,.4,24)
            curb.Position=v(.37,.6,0)
            assert(clear:CheckOcclusionAsync(1)==2,"floating mesh with same top")
            curb:Destroy()
        end
    "#).exec()
}

#[test]
fn rotated_bridge_checks_real_faces_instead_of_box_corners() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v=Vector3.new
        local function deck(x)
            local p=Instance.new("Part",workspace)
            p.Anchored,p.Size,p.Position=true,v(32,1,12),v(x,-.5,0)
            return p
        end
        deck(-15.8)
        deck(16.8)
        local filler=deck(.5)
        local path=game:GetService("PathfindingService"):CreatePath({
            AgentCanJump=false,WaypointSpacing=math.huge
        })
        path:ComputeAsync(v(-16,1,0),v(16,1,0))
        assert(#path:GetWaypoints()==2)
        filler:Destroy()
        local source=Instance.new("Part")
        source.Size=v(1,.1,1)
        local hull=game:GetService("GeometryService"):BakeToMeshAsync(source,{
            CollisionFidelity=Enum.CollisionFidelity.Hull
        })
        for _,bridge in {Instance.new("Part"),Instance.new("WedgePart"),Instance.new("CornerWedgePart"),hull} do
            bridge.Size=source.Size
            bridge.Anchored,bridge.Parent=true,workspace
            local function check(z,expected)
                bridge.CFrame=CFrame.new(.5,-.06,z)*CFrame.Angles(0,math.pi/4,0)*CFrame.Angles(.01,0,0)
                assert(path:CheckOcclusionAsync(1)==expected,bridge.ClassName.." offset "..z)
            end
            check(0,-1)
            check(.6,2)
            check(-.6,2)
            check(.2,-1)
            bridge:Destroy()
        end
    "#).exec()
}

#[test]
fn round_bridge_edges_do_not_support_their_bounding_box_corners() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v=Vector3.new
        local function part(size,pos)
            local p=Instance.new("Part",workspace)
            p.Anchored,p.Size,p.Position=true,size,pos
            return p
        end
        part(v(32,1,12),v(-15.8,-.5,0))
        part(v(32,1,12),v(16.8,-.5,0))
        local bridge=part(v(.8,1,2),v(.5,-.5,0))
        local path=game:GetService("PathfindingService"):CreatePath({
            AgentCanJump=false,WaypointSpacing=math.huge
        })
        path:ComputeAsync(v(-16,1,0),v(16,1,0))
        assert(#path:GetWaypoints()==2)
        for _,shape in {Enum.PartType.Cylinder,Enum.PartType.Ball} do
            bridge.Shape=shape
            bridge.Size=v(1,1,1)
            local function move(z)
                bridge.CFrame=CFrame.new(.5,-.5,z)*CFrame.Angles(0,0,math.pi/2)
            end
            move(0)
            assert(path:CheckOcclusionAsync(1)==-1,"centered "..shape.Name)
            -- The box still spans the gap, but at this offset the
            -- half-width of the actual chord is only .14 studs.
            move(.48)
            assert(path:CheckOcclusionAsync(1)==2,"corner "..shape.Name)
            move(.2)
            assert(path:CheckOcclusionAsync(1)==-1,"reconnected "..shape.Name)
        end
    "#).exec()
}

#[test]
fn mesh_shell_does_not_support_a_walk_across_an_internal_slot() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v=Vector3.new
        local model=Instance.new("Model")
        for _,side in {-1,1} do
            local deck=Instance.new("Part",model)
            deck.Size=v(32,1,12)
            deck.Position=v(.5+side*16.3,-.5,0)
        end
        local mesh=game:GetService("GeometryService"):BakeToMeshAsync(model)
        mesh.Anchored=true
        mesh.Parent=workspace
        local bridge=Instance.new("Part",workspace)
        bridge.Anchored,bridge.Size,bridge.Position=true,v(.8,1,12),v(.5,-.5,0)
        local function route()
            local p=game:GetService("PathfindingService"):CreatePath({
                AgentCanJump=false,WaypointSpacing=math.huge
            })
            p:ComputeAsync(v(-16,1,0),v(16,1,0))
            return p
        end
        local p=route()
        assert(#p:GetWaypoints()==2 and p:CheckOcclusionAsync(1)==-1,"connected deck")
        bridge.CanCollide=false
        assert(p:CheckOcclusionAsync(1)==2,"mesh bounds hid the slot")
        assert(route().Status==Enum.PathStatus.NoPath,"walked over mesh slot")
        bridge.CanCollide=true
        assert(p:CheckOcclusionAsync(1)==-1,"rejoined deck")
    "#).exec()
}

#[test]
fn sliding_bridge_detects_gaps_between_walk_samples() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v=Vector3.new
        local function deck(x)
            local p=Instance.new("Part",workspace)
            p.Anchored,p.Size,p.Position=true,v(32,1,12),v(x,-.5,0)
            return p
        end
        deck(-15.8)
        local right=deck(16.2)
        local function route(dir)
            local p=game:GetService("PathfindingService"):CreatePath({
                AgentCanJump=false,WaypointSpacing=math.huge
            })
            p:ComputeAsync(v(-16*dir,1,0),v(16*dir,1,0))
            return p
        end
        local path=route(1)
        assert(#path:GetWaypoints()==2 and path:CheckOcclusionAsync(1)==-1)
        -- The opening from x=.2 to .8 sits between whole-stud samples.
        right.Position=v(16.8,-.5,0)
        assert(path:CheckOcclusionAsync(1)==2,"missed gap")
        for _,dir in {-1,1} do
            assert(route(dir).Status==Enum.PathStatus.NoPath,"walked over gap")
        end
        local bridge=deck(.5)
        bridge.Size=v(.8,1,2)
        bridge.Position=v(.5,-.5,4)
        local detour=route(1)
        assert(detour.Status==Enum.PathStatus.Success,"side bridge")
        assert(#detour:GetWaypoints()>2 and detour:CheckOcclusionAsync(1)==-1,"smoothed over gap")
        bridge.Position=v(.5,-.5,0)
        assert(path:CheckOcclusionAsync(1)==-1,"bridge restored")
    "#).exec()
}

#[test]
fn jumps_over_low_wall_and_gap_when_allowed_vs_nopath_when_disabled() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(
        r#"
        -- Corridor bounded by tall side walls so the ONLY route across X = 0 is over the low wall
        local floor = Instance.new("Part")
        floor.Anchored = true
        floor.Size = Vector3.new(60, 2, 16)
        floor.Position = Vector3.new(0, -1, 0)
        floor.Parent = workspace

        local wall_north = Instance.new("Part")
        wall_north.Anchored = true
        wall_north.Size = Vector3.new(60, 16, 2)
        wall_north.Position = Vector3.new(0, 8, -9)
        wall_north.Parent = workspace

        local wall_south = Instance.new("Part")
        wall_south.Anchored = true
        wall_south.Size = Vector3.new(60, 16, 2)
        wall_south.Position = Vector3.new(0, 8, 9)
        wall_south.Parent = workspace

        -- Low wall of height 4.5 studs (> 2.5 step climb, <= 7.2 max jump) sealing corridor at X = 0
        local hurdle = Instance.new("Part")
        hurdle.Anchored = true
        hurdle.Size = Vector3.new(2, 4.5, 20)
        hurdle.Position = Vector3.new(0, 2.25, 0)
        hurdle.Parent = workspace

        local pfs = game:GetService("PathfindingService")

        -- 1. AgentCanJump = false -> NoPath
        local no_jump = pfs:CreatePath({ AgentRadius = 2, AgentHeight = 5, AgentCanJump = false })
        no_jump:ComputeAsync(Vector3.new(-12, 2, 0), Vector3.new(12, 2, 0))
        assert(no_jump.Status == Enum.PathStatus.NoPath, "expected NoPath without jump, got " .. tostring(no_jump.Status))
        assert(#no_jump:GetWaypoints() == 0)

        -- 2. AgentCanJump = true -> Success with Enum.PathWaypointAction.Jump emitted at takeoff!
        local can_jump = pfs:CreatePath({ AgentRadius = 2, AgentHeight = 5, AgentCanJump = true })
        can_jump:ComputeAsync(Vector3.new(-12, 2, 0), Vector3.new(12, 2, 0))
        assert(can_jump.Status == Enum.PathStatus.Success, "expected Success with jump, got " .. tostring(can_jump.Status))

        local wps = can_jump:GetWaypoints()
        local jump_takeoffs = 0
        for i, wp in ipairs(wps) do
            if wp.Action == Enum.PathWaypointAction.Jump then
                jump_takeoffs += 1
                assert(wp.Label == "Jump", "automatic jumps should be labeled")
                -- Takeoff must occur before crossing the hurdle at X = 0
                assert(wp.Position.X < 0, "expected Jump action at takeoff before hurdle, got " .. tostring(wp.Position))
                assert(i < #wps, "Jump takeoff cannot be final waypoint")
            end
        end
        assert(jump_takeoffs >= 1, "expected at least one Jump waypoint")
        assert((wps[#wps].Position - Vector3.new(12, 0, 0)).Magnitude < 0.1)

        -- 3. Gap jump test between two disconnected platforms separated by a 6-stud chasm
        floor:Destroy()
        hurdle:Destroy()
        local plat_a = Instance.new("Part")
        plat_a.Anchored = true
        plat_a.Size = Vector3.new(16, 2, 16)
        plat_a.Position = Vector3.new(-11, -1, 0) -- spans X in [-19, -3]
        plat_a.Parent = workspace

        local plat_b = Instance.new("Part")
        plat_b.Anchored = true
        plat_b.Size = Vector3.new(16, 2, 16)
        plat_b.Position = Vector3.new(11, -1, 0) -- spans X in [3, 19], 6-stud gap [-3, 3]
        plat_b.Parent = workspace

        no_jump:ComputeAsync(Vector3.new(-10, 2, 0), Vector3.new(10, 2, 0))
        assert(no_jump.Status == Enum.PathStatus.NoPath)

        can_jump:ComputeAsync(Vector3.new(-10, 2, 0), Vector3.new(10, 2, 0))
        assert(can_jump.Status == Enum.PathStatus.Success)
        local gap_wps = can_jump:GetWaypoints()
        local saw_gap_jump = false
        for _, wp in ipairs(gap_wps) do
            if wp.Action == Enum.PathWaypointAction.Jump and wp.Position.X <= -3 then
                saw_gap_jump = true
            end
        end
        assert(saw_gap_jump, "expected Jump action at platform edge before gap")
        "#,
    )
    .exec()
}

#[test]
fn pathfinding_climbs_regular_rungs_but_not_a_wall_or_broken_ladder() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v=Vector3.new
        local function block(size,pos)
            local p=Instance.new("Part",workspace)
            p.Anchored,p.Size,p.Position=true,size,pos
            return p
        end
        block(v(24,2,16),v(-8,-1,0))
        block(v(16,16,16),v(12,8,0))
        local function route(enabled,expected)
            local p=game:GetService("PathfindingService"):CreatePath({
                AgentCanClimb=enabled, AgentCanJump=false
            })
            p:ComputeAsync(v(-8,2,0),v(12,18,0))
            assert(p.Status==(if expected then Enum.PathStatus.Success else Enum.PathStatus.NoPath),
                tostring(p.Status).." expected success="..tostring(expected))
            return p
        end
        local wall=block(v(1,16,4),v(2.5,8,0))
        route(true,false)
        wall:Destroy()
        local rungs={}
        for y=1,15,2 do rungs[y]=block(v(1,1,4),v(2.5,y+.5,0)) end
        route(false,false)
        local p=route(true,true)
        assert(p:CheckOcclusionAsync(1)==-1)
        rungs[7].CanCollide=false
        assert(p:CheckOcclusionAsync(1)>1)
        route(true,false)
        rungs[7].CanCollide=true
        assert(p:CheckOcclusionAsync(1)==-1)
        local cover=block(v(.1,16,4),v(2.05,8,0))
        assert(p:CheckOcclusionAsync(1)>1,"solid face hid the rung gaps")
        route(true,false)
        cover:Destroy()
        assert(p:CheckOcclusionAsync(1)==-1)
    "#).exec()
}

#[test]
fn stacked_trusses_require_continuous_support_and_clear_headroom() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v = Vector3.new
        local function part(class,size,pos)
            local p = Instance.new(class,workspace)
            p.Anchored,p.Size,p.Position = true,size,pos
            return p
        end
        part("Part",v(16,2,24),v(0,-1,-8))
        part("Part",v(16,16,16),v(0,8,12))
        local lower = part("TrussPart",v(2,8,2),v(0,4,3))
        local upper = part("TrussPart",v(2,8,2),v(0,12,3))
        local function route(expected)
            local p = game:GetService("PathfindingService"):CreatePath({
                AgentCanClimb=true,AgentCanJump=false
            })
            p:ComputeAsync(v(0,2,-8),v(0,18,12))
            assert(p.Status == (if expected then Enum.PathStatus.Success else Enum.PathStatus.NoPath),
                tostring(p.Status).." expected success="..tostring(expected))
            return p
        end
        local p = route(true)
        assert(p:CheckOcclusionAsync(1)==-1)
        upper.Position = v(20,12,3)
        assert(p:CheckOcclusionAsync(1)>1)
        route(false)
        upper.Position = v(0,13,3)
        assert(p:CheckOcclusionAsync(1)>1,"bridged missing ladder section")
        route(false)
        upper.Position = v(0,12,3)
        assert(p:CheckOcclusionAsync(1)==-1)
        local beam = part("Part",v(24,1,12),v(0,10,-4))
        assert(p:CheckOcclusionAsync(1)>1,"climbed through beam")
        route(false)
        beam:Destroy()
        assert(p:CheckOcclusionAsync(1)==-1)
        route(true)
    "#).exec()
}

#[test]
fn baked_stairs_keep_walkable_treads_in_both_directions() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v=Vector3.new
        local stairs=Instance.new("Model",workspace)
        for i=0,5 do
            local tread=Instance.new("Part",stairs)
            local h=1+i*.8
            tread.Anchored=true
            tread.Size=v(6,h,12)
            tread.Position=v(i*6,h/2-1,0)
        end
        local function check(label)
            for _,dir in {-1,1} do
                local path=game:GetService("PathfindingService"):CreatePath({
                    AgentCanJump=false,AgentRadius=1.5,WaypointSpacing=3
                })
                path:ComputeAsync(v(15-dir*15,4-dir*2,0),v(15+dir*15,4+dir*2,0))
                assert(path.Status==Enum.PathStatus.Success,label.." direction "..dir)
                assert(path:CheckOcclusionAsync(1)==-1,label.." self occlusion "..dir)
                for _,wp in path:GetWaypoints() do
                    assert(wp.Action==Enum.PathWaypointAction.Walk)
                end
            end
        end
        check("parts")
        local mesh=game:GetService("GeometryService"):BakeToMeshAsync(stairs)
        stairs:Destroy()
        mesh.Anchored,mesh.Parent=true,workspace
        check("mesh")
    "#).exec()
}

#[test]
fn climbs_stairs_and_wedges_and_drops_down_safe_ledges() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(
        r#"
        local ground = Instance.new("Part")
        ground.Anchored = true
        ground.Size = Vector3.new(80, 2, 12)
        ground.Position = Vector3.new(0, -1, 0)
        ground.Parent = workspace

        -- Full-width stairs rising by 2.0 studs per step up to Y = 6, then a ledge drop back to Y = 0.
        -- On a Roblox server these are NoPath without AgentCanJump and Success with 4 Jump waypoints
        -- with it: a 2-stud rise is a ledge to jump onto, not a step.
        for s = 1, 3 do
            local step = Instance.new("Part")
            step.Anchored = true
            step.Size = Vector3.new(6, s * 2, 12)
            step.Position = Vector3.new(-12 + s * 6, s, 0)
            step.Parent = workspace
        end

        local pfs = game:GetService("PathfindingService")
        local walker = pfs:CreatePath({ AgentRadius = 1.5, AgentHeight = 5, AgentCanJump = false, WaypointSpacing = 3 })
        walker:ComputeAsync(Vector3.new(-14, 2, 0), Vector3.new(18, 2, 0))
        assert(walker.Status == Enum.PathStatus.NoPath, "expected 2-stud stairs NoPath without jump, got " .. tostring(walker.Status))

        local jumper = pfs:CreatePath({ AgentRadius = 1.5, AgentHeight = 5, AgentCanJump = true, WaypointSpacing = 3 })
        jumper:ComputeAsync(Vector3.new(-14, 2, 0), Vector3.new(18, 2, 0))
        assert(jumper.Status == Enum.PathStatus.Success, "expected stairs + drop Success with jump, got " .. tostring(jumper.Status))
        local wps = jumper:GetWaypoints()
        local peak_y, jumps = 0, 0
        for _, wp in ipairs(wps) do
            if wp.Action == Enum.PathWaypointAction.Jump then jumps += 1 end
            peak_y = math.max(peak_y, wp.Position.Y)
        end
        assert(jumps >= 1, "expected Jump waypoints up the steps, got " .. jumps)
        -- (Roblox's path tops out on the 6-stud step; this one may jump from the second step
        -- straight past it, so only the climb itself is checked)
        assert(peak_y >= 3.9, "expected the path to climb the steps, peak was " .. tostring(peak_y))
        assert(math.abs(wps[#wps].Position.Y - 0) < 0.1)

        -- Also test WedgePart ramp ascent onto an elevated platform
        for _, c in ipairs(workspace:GetChildren()) do
            if c ~= ground then c:Destroy() end
        end
        ground.Size = Vector3.new(80, 2, 40)
        local ramp = Instance.new("WedgePart")
        ramp.Anchored = true
        ramp.Size = Vector3.new(10, 6, 16)
        -- Default WedgePart slopes upward from -Z (bottom) to +Z (top)
        ramp.Position = Vector3.new(0, 3, 0)
        ramp.Parent = workspace

        local top_deck = Instance.new("Part")
        top_deck.Anchored = true
        top_deck.Size = Vector3.new(12, 6, 12)
        top_deck.Position = Vector3.new(0, 3, 14) -- top at Y = 6
        top_deck.Parent = workspace

        walker:ComputeAsync(Vector3.new(0, 2, -14), Vector3.new(0, 8, 16))
        assert(walker.Status == Enum.PathStatus.Success, "expected WedgePart ramp ascent, got " .. tostring(walker.Status))
        local rwps = walker:GetWaypoints()
        assert(math.abs(rwps[#rwps].Position.Y - 6) < 0.15)

        -- TrussPart climbing (14 studs tall > 7.2 max jump height) when AgentCanClimb = true vs false
        ramp:Destroy()
        top_deck.Size = Vector3.new(16, 14, 16)
        top_deck.Position = Vector3.new(0, 7, 12) -- top at Y = 14
        local truss = Instance.new("TrussPart")
        truss.Anchored = true
        truss.Size = Vector3.new(2, 14, 2)
        truss.Position = Vector3.new(0, 7, 3)
        truss.Parent = workspace

        local non_climber = pfs:CreatePath({ AgentCanJump = true, AgentCanClimb = false })
        non_climber:ComputeAsync(Vector3.new(0, 2, -8), Vector3.new(0, 16, 12))
        assert(non_climber.Status == Enum.PathStatus.NoPath)

        local climber = pfs:CreatePath({ AgentCanJump = true, AgentCanClimb = true })
        climber:ComputeAsync(Vector3.new(0, 2, -8), Vector3.new(0, 16, 12))
        assert(climber.Status == Enum.PathStatus.Success, "expected TrussPart climb Success, got " .. tostring(climber.Status))
        assert(climber:CheckOcclusionAsync(1) == -1, "valid climb reported blocked")
        local tookTruss = false
        local points = climber:GetWaypoints()
        for i, wp in ipairs(points) do
            if wp.Label == "Climb" then
                assert(wp.Action == Enum.PathWaypointAction.Walk)
                assert(points[i+1].Position.Y - wp.Position.Y > 10)
                tookTruss = true
            end
        end
        assert(tookTruss)
        truss:Destroy()
        assert(climber:CheckOcclusionAsync(1) > 1)
        "#,
    )
    .exec()
}

/// Dropped Paths go away whatever the collector's timing: fewer than the old
/// 128-Path threshold used to stay for good (a collection finishing mid-loop
/// left 107 of 220 behind in the test below).
#[test]
fn dropped_paths_are_pruned_below_the_old_threshold() -> mlua::Result<()> {
    let (lua, world, _sched) = setup();
    lua.load(
        r#"
        local pfs = game:GetService("PathfindingService")
        for _ = 1, 100 do
            local tmp = pfs:CreatePath()
            assert(tmp.Status == Enum.PathStatus.NoPath)
        end
        "#,
    )
    .exec()?;
    lua.gc_collect()?;
    lua.gc_collect()?;
    lua.load(
        r#"
        kept = game:GetService("PathfindingService"):CreatePath()
        "#,
    )
    .exec()?;
    let path_nodes = world
        .borrow()
        .nodes
        .ids()
        .filter(|id| id.starts_with("__path_"))
        .count();
    assert!(
        path_nodes <= 32,
        "expected the 100 dropped Path nodes to be pruned, found {path_nodes}"
    );
    // A Path a script still holds is never pruned.
    lua.gc_collect()?;
    lua.load(
        r#"
        local pfs = game:GetService("PathfindingService")
        for _ = 1, 100 do pfs:CreatePath() end
        assert(kept.Status == Enum.PathStatus.NoPath)
        assert(#kept:GetWaypoints() == 0)
        "#,
    )
    .exec()?;
    Ok(())
}

#[test]
fn path_clones_have_independent_routes_and_keep_agent_costs() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v=Vector3.new
        local floor=Instance.new("Part",workspace)
        floor.Anchored=true
        floor.Size=v(80,1,24)
        floor.Position=v(0,-.5,0)
        local p=game:GetService("PathfindingService"):CreatePath({
            AgentCanJump=false,Costs={Ice=math.huge},WaypointSpacing=math.huge
        })
        p:ComputeAsync(v(-20,2,0),v(20,2,0))
        assert(p.Status==Enum.PathStatus.Success)
        local copy=p:Clone()
        assert(copy~=p)
        assert(copy.Status==p.Status and #copy:GetWaypoints()==#p:GetWaypoints())
        copy:ComputeAsync(v(-10,2,0),v(10,2,0))
        assert(copy.Status==Enum.PathStatus.Success)
        assert(#copy:GetWaypoints()==2)
        assert(copy:GetWaypoints()[1].Position.X==-10)
        assert(p:GetWaypoints()[1].Position.X==-20)
        local folder=Instance.new("Folder")
        copy.Parent=folder
        local nested=folder:Clone():FindFirstChildOfClass("Path")
        folder:Destroy()
        floor.Material=Enum.Material.Ice
        nested:ComputeAsync(v(-10,2,0),v(10,2,0))
        assert(nested.Status==Enum.PathStatus.NoPath)
        assert(p.Status==Enum.PathStatus.Success)
    "#).exec()
}

#[test]
fn material_costs_and_unreferenced_path_pruning_stay_bounded() -> mlua::Result<()> {
    let (lua, world, _sched) = setup();
    lua.load(
        r#"
        local pfs = game:GetService("PathfindingService")

        local start_pad = Instance.new("Part")
        start_pad.Anchored = true
        start_pad.Size = Vector3.new(12, 2, 28)
        start_pad.Position = Vector3.new(-14, -1, 0)
        start_pad.Parent = workspace

        local finish_pad = Instance.new("Part")
        finish_pad.Anchored = true
        finish_pad.Size = Vector3.new(12, 2, 28)
        finish_pad.Position = Vector3.new(14, -1, 0)
        finish_pad.Parent = workspace

        local mud_lane = Instance.new("Part")
        mud_lane.Anchored = true
        mud_lane.Material = Enum.Material.Mud
        mud_lane.Size = Vector3.new(16, 2, 8)
        mud_lane.Position = Vector3.new(0, -1, -7)
        mud_lane.Parent = workspace

        local stone_lane = Instance.new("Part")
        stone_lane.Anchored = true
        stone_lane.Material = Enum.Material.Slate
        stone_lane.Size = Vector3.new(16, 2, 8)
        stone_lane.Position = Vector3.new(0, -1, 7)
        stone_lane.Parent = workspace

        local clean_shoes = pfs:CreatePath({ AgentCanJump = false, Costs = { Mud = 25, Slate = 1 } })
        clean_shoes:ComputeAsync(Vector3.new(-14, 2, -7), Vector3.new(14, 2, -7))
        assert(clean_shoes.Status == Enum.PathStatus.Success)
        local used_stone = false
        for _, wp in ipairs(clean_shoes:GetWaypoints()) do
            if math.abs(wp.Position.X) < 5 and wp.Position.Z >= 2.9 then
                used_stone = true
            end
        end
        assert(used_stone, "expected weighted Material cost to prefer Slate lane over Mud lane")

        -- Create and discard 220 transient Path instances to verify bounded pruning
        for _ = 1, 220 do
            local tmp = pfs:CreatePath()
            assert(tmp.Status == Enum.PathStatus.NoPath)
        end
        "#,
    )
    .exec()?;

    lua.gc_collect()?;
    lua.gc_collect()?;
    lua.load(
        r#"
        local after_gc = game:GetService("PathfindingService"):CreatePath()
        assert(after_gc.Status == Enum.PathStatus.NoPath)
        "#,
    )
    .exec()?;

    // Ensure transient unreferenced `__path_*` instances were pruned well below 220!
    let path_nodes = world
        .borrow()
        .nodes
        .ids()
        .filter(|id| id.starts_with("__path_"))
        .count();
    assert_eq!(world.borrow().header_order().filter(|id| id.starts_with("__path_")).count(), path_nodes);
    assert!(
        path_nodes < 64,
        "expected unreferenced Path nodes to be pruned, found {path_nodes}"
    );
    Ok(())
}

#[test]
fn respects_pathfinding_modifier_passthrough_labels_and_costs() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(
        r#"
        local pfs = game:GetService("PathfindingService")

        -- Part 1: PassThrough door in a sealed hallway
        local floor = Instance.new("Part")
        floor.Anchored = true
        floor.Size = Vector3.new(40, 2, 12)
        floor.Position = Vector3.new(0, -1, 0)
        floor.Parent = workspace

        for _, z in ipairs({ -7, 7 }) do
            local side = Instance.new("Part")
            side.Anchored = true
            side.Size = Vector3.new(40, 14, 2)
            side.Position = Vector3.new(0, 7, z)
            side.Parent = workspace
        end

        local door = Instance.new("Part")
        door.Anchored = true
        door.Size = Vector3.new(2, 12, 12)
        door.Position = Vector3.new(0, 6, 0)
        door.Parent = workspace

        local blocked_path = pfs:CreatePath({ AgentCanJump = true })
        blocked_path:ComputeAsync(Vector3.new(-12, 2, 0), Vector3.new(12, 2, 0))
        assert(blocked_path.Status == Enum.PathStatus.NoPath)

        local mod = Instance.new("PathfindingModifier")
        mod.PassThrough = true
        mod.Label = "SecretDoor"
        mod.Parent = door

        local open_path = pfs:CreatePath({ WaypointSpacing = 2 })
        open_path:ComputeAsync(Vector3.new(-12, 2, 0), Vector3.new(12, 2, 0))
        assert(open_path.Status == Enum.PathStatus.Success)
        local saw_door_label = false
        for _, wp in ipairs(open_path:GetWaypoints()) do
            if wp.Label == "SecretDoor" then
                saw_door_label = true
            end
        end
        assert(saw_door_label, "expected waypoint passing through door modifier to carry SecretDoor label")

        -- Setting Costs = { SecretDoor = math.huge } makes even a PassThrough zone impassable!
        local forbidden_door = pfs:CreatePath({ Costs = { SecretDoor = math.huge } })
        forbidden_door:ComputeAsync(Vector3.new(-12, 2, 0), Vector3.new(12, 2, 0))
        assert(forbidden_door.Status == Enum.PathStatus.NoPath)

        -- Part 2: Two parallel bridges (Bridge North has Danger = math.huge, Bridge South is safe)
        workspace:ClearAllChildren()

        local start_island = Instance.new("Part")
        start_island.Anchored = true
        start_island.Size = Vector3.new(12, 2, 32)
        start_island.Position = Vector3.new(-16, -1, 0)
        start_island.Parent = workspace

        local end_island = Instance.new("Part")
        end_island.Anchored = true
        end_island.Size = Vector3.new(12, 2, 32)
        end_island.Position = Vector3.new(16, -1, 0)
        end_island.Parent = workspace

        local danger_bridge = Instance.new("Part")
        danger_bridge.Anchored = true
        danger_bridge.Size = Vector3.new(20, 2, 8)
        danger_bridge.Position = Vector3.new(0, -1, -8) -- shorter route if start/finish at Z = -8
        danger_bridge.Parent = workspace

        local danger_mod = Instance.new("PathfindingModifier")
        danger_mod.Label = "Danger"
        danger_mod.Parent = danger_bridge

        local safe_bridge = Instance.new("Part")
        safe_bridge.Anchored = true
        safe_bridge.Size = Vector3.new(20, 2, 8)
        safe_bridge.Position = Vector3.new(0, -1, 8)
        safe_bridge.Parent = workspace

        local cautious = pfs:CreatePath({ AgentCanJump = false, Costs = { Danger = math.huge } })
        cautious:ComputeAsync(Vector3.new(-16, 2, -8), Vector3.new(16, 2, -8))
        assert(cautious.Status == Enum.PathStatus.Success, "expected detour over safe bridge")

        local crossed_south = false
        for _, wp in ipairs(cautious:GetWaypoints()) do
            assert(wp.Label ~= "Danger", "must never step on impassable Danger bridge")
            if math.abs(wp.Position.X) < 6 and wp.Position.Z >= 3.9 then
                crossed_south = true
            end
        end
        assert(crossed_south, "expected path to cross south safe_bridge")
        "#,
    )
    .exec()
}

#[test]
fn unsupported_and_duplicate_stops_do_not_crowd_out_a_working_ferry() -> mlua::Result<()> {
    let (lua, world, _sched) = setup();
    lua.load(r#"
        local function stop(x)
            local dock = Instance.new("Part", workspace)
            dock.Anchored = true
            dock.Size = Vector3.new(16,2,16)
            dock.Position = Vector3.new(x,-1,0)
            local point = Instance.new("Attachment", dock)
            point.Position = Vector3.yAxis
            return point
        end
        west, east = stop(-24), stop(24)
        floating = Instance.new("Attachment", west.Parent)
        floating.Position = Vector3.new(24,1,0)
        for i=1,513 do
            local link = Instance.new("PathfindingLink", workspace)
            link.Attachment0, link.Attachment1 = floating, east
        end
    "#).exec()?;
    // Link selection uses lexical IDs, not creation order.
    let last = world.borrow().nodes.class_ids_unordered(&["PathfindingLink"]).iter().max().unwrap().to_owned();
    lua.globals().set("ferry",super::world::instance(&lua,&world,&last)?)?;
    lua.load(r#"
        local path = game:GetService("PathfindingService"):CreatePath({AgentCanJump=false})
        ferry.Attachment0 = west
        path:ComputeAsync(west.WorldPosition,east.WorldPosition)
        assert(path.Status == Enum.PathStatus.Success, "missed ferry")
        assert(path:CheckOcclusionAsync(1) == -1)
        ferry.Attachment0 = floating
        assert(path:CheckOcclusionAsync(1) == 2)
        ferry.Attachment0 = west
        assert(path:CheckOcclusionAsync(1) == -1)

        -- Reverse-only copies cannot substitute for the final outbound service.
        for _,link in workspace:GetChildren() do
            if link:IsA("PathfindingLink") then
                link.IsBidirectional = false
                link.Attachment0, link.Attachment1 = east, west
            end
        end
        ferry.Attachment0, ferry.Attachment1 = west, east
        assert(path:CheckOcclusionAsync(1) == -1, "duplicates displaced outbound service")
        local n = 0
        for _,link in workspace:GetChildren() do
            if link:IsA("PathfindingLink") and link ~= ferry then
                n += 1
                link.Label = "Return" .. n
            end
        end
        assert(n == 512)
        assert(path:CheckOcclusionAsync(1) == -1, "unrelated crossings hid an active ferry")
        ferry.Attachment0 = floating
        assert(path:CheckOcclusionAsync(1) == 2)
        ferry.Attachment0 = west
        assert(path:CheckOcclusionAsync(1) == -1, "restored ferry still blocked")
        path:ComputeAsync(west.WorldPosition,east.WorldPosition)
        assert(path.Status == Enum.PathStatus.Success, "parallel returns displaced outbound search")
        -- The winning label must be selected per agent, not per map.
        local discounted = game:GetService("PathfindingService"):CreatePath({
            AgentCanJump=false, Costs={Return512=0.2}
        })
        discounted:ComputeAsync(east.WorldPosition,west.WorldPosition)
        assert(discounted:GetWaypoints()[1].Label == "Return512")
        assert(discounted:CheckOcclusionAsync(1) == -1)
        -- 32 x 16 distinct inbound pairs, followed by the only way out.
        local function markers(dock,count)
            local points = {}
            for i=1,count do
                local p = Instance.new("Attachment",dock.Parent)
                p.Position = Vector3.new(0,1,i*0.25-4)
                points[i] = p
            end
            return points
        end
        local starts,ends = markers(east,32),markers(west,16)
        n = 0
        for _,link in workspace:GetChildren() do
            if link:IsA("PathfindingLink") and link ~= ferry then
                link.Attachment0 = starts[n%32+1]
                link.Attachment1 = ends[math.floor(n/32)+1]
                n += 1
            end
        end
        path:ComputeAsync(west.WorldPosition,east.WorldPosition)
        assert(path.Status == Enum.PathStatus.Success, "missing 513th distinct ferry")
        assert(path:CheckOcclusionAsync(1) == -1)
        for _,link in workspace:GetChildren() do
            if link:IsA("PathfindingLink") then
                link.Label = ""
                if link ~= ferry then link.Attachment0, link.Attachment1 = east, west end
            end
        end
        path:ComputeAsync(east.WorldPosition,west.WorldPosition)
        assert(path.Status == Enum.PathStatus.Success, "lost reverse service")
        -- Identical stops may still have different prices.
        ferry.Attachment0, ferry.Attachment1 = east, west
        ferry.Label = "Express"
        local cheap = game:GetService("PathfindingService"):CreatePath({
            AgentCanJump=false, Costs={Express=0.1}
        })
        cheap:ComputeAsync(east.WorldPosition,west.WorldPosition)
        assert(cheap:GetWaypoints()[1].Label == "Express", "lost cheaper crossing")
        ferry:Destroy()
        assert(cheap:CheckOcclusionAsync(1) == 2)
        assert(path:CheckOcclusionAsync(1) == -1)
    "#).exec()
}

#[test]
fn pathfinding_links_join_separate_docks_in_the_allowed_direction() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(
        r#"
        local function dock(x, offset)
            local part = Instance.new("Part")
            part.Anchored = true
            part.Size = Vector3.new(16, 2, 12)
            part.Position = Vector3.new(x, -1, 0)
            part.Parent = workspace
            local point = Instance.new("Attachment", part)
            point.Position = Vector3.new(offset, 2, 0.5)
            return point
        end
        local a, b = dock(-24, 4.25), dock(24, -4.25)
        local start, goal = Vector3.new(-28, 0, 0), Vector3.new(28, 0, 0)
        local path = game:GetService("PathfindingService"):CreatePath({
            AgentCanJump = false, WaypointSpacing = 1
        })
        path:ComputeAsync(start, goal)
        assert(path.Status == Enum.PathStatus.NoPath)

        local link = Instance.new("PathfindingLink", workspace)
        link.Attachment0, link.Attachment1 = a, b
        link.Label = "Ferry"
        assert(link.IsBidirectional == true)
        local function crosses(from, to, first, last)
            path:ComputeAsync(from, to)
            assert(path.Status == Enum.PathStatus.Success, "expected the ferry to join the docks")
            local points = path:GetWaypoints()
            assert(points[1].Position == from and points[#points].Position == to)
            local crossings = 0
            for i, p in ipairs(points) do
                if p.Action == Enum.PathWaypointAction.Custom then
                    crossings += 1
                    assert(p.Label == "Ferry" and p.Position == first.WorldPosition - Vector3.yAxis)
                    assert(points[i+1].Position == last.WorldPosition - Vector3.yAxis)
                else
                    assert(p.Action == Enum.PathWaypointAction.Walk and p.Label == "")
                    if points[i+1] then
                        local length = (points[i+1].Position - p.Position).Magnitude
                        assert(length > 0 and length <= 1.001, "bad approach spacing")
                    end
                end
            end
            assert(crossings == 1)
            assert(path:CheckOcclusionAsync(1) == -1, "open water isn't an obstruction")
        end
        crosses(start, goal, a, b)
        crosses(goal, start, b, a)
        link.IsBidirectional = false
        assert(path:CheckOcclusionAsync(1) > 1)
        path:ComputeAsync(goal, start)
        assert(path.Status == Enum.PathStatus.NoPath and #path:GetWaypoints() == 0)
        crosses(start, goal, a, b)
        link:Destroy()
        assert(path:CheckOcclusionAsync(1) > 1)
        path:ComputeAsync(start, goal)
        assert(path.Status == Enum.PathStatus.NoPath)
        "#,
    )
    .exec()
}

#[test]
fn pathfinding_one_way_link_does_not_block_walking_back_on_a_transfer_deck() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local function deck(x, width)
            local p = Instance.new("Part", workspace)
            p.Anchored, p.Size, p.Position = true, Vector3.new(width,2,width), Vector3.new(x,-1,0)
            return function(dx)
                local a = Instance.new("Attachment",p)
                a.Position = Vector3.new(dx,1,0)
                return a
            end
        end
        local function link(a,b,label)
            local l = Instance.new("PathfindingLink",workspace)
            l.Attachment0, l.Attachment1, l.Label, l.IsBidirectional = a,b,label,false
        end
        local mid = deck(1,1)
        local a, b = mid(-0.25), mid(0.25)
        local start, goal = deck(-32,12)(0), deck(32,12)(0)
        link(b,a,"Reverse")
        link(start,a,"Arrival")
        link(b,goal,"Departure")
        local path = game:GetService("PathfindingService"):CreatePath({
            AgentCanJump=false, WaypointSpacing=math.huge
        })
        path:ComputeAsync(start.WorldPosition,goal.WorldPosition)
        assert(path.Status == Enum.PathStatus.Success, "missing walk across deck")
        local points = path:GetWaypoints()
        assert(#points == 4 and points[1].Label == "Arrival" and points[3].Label == "Departure")
        assert(points[2].Action == Enum.PathWaypointAction.Walk and points[2].Position == a.WorldPosition)
        assert(path:CheckOcclusionAsync(1) == -1)
        path:ComputeAsync(goal.WorldPosition,start.WorldPosition)
        assert(path.Status == Enum.PathStatus.NoPath)
    "#).exec()
}

#[test]
fn pathfinding_links_choose_affordable_routes_and_preserve_transfers() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(
        r#"
        local pfs = game:GetService("PathfindingService")
        local function station(x, y, width)
            local part = Instance.new("Part")
            part.Anchored = true
            part.Size = Vector3.new(width, 2, width)
            part.Position = Vector3.new(x, y-1, 0)
            part.Parent = workspace
            local stop = Instance.new("Attachment", part)
            stop.Position = Vector3.yAxis
            return stop
        end
        local function connect(a, b, label)
            local link = Instance.new("PathfindingLink", workspace)
            link.Attachment0, link.Attachment1 = a, b
            link.Label = label
            return link
        end
        local a, b, c = station(-32, 0, 12), station(0.75, 0, 0.5), station(32, 16, 12)
        local ferry = connect(a, b, "Ferry")
        local lift = connect(b, c, "Lift")
        local air = connect(a, c, "Air")
        local function route(costs, ...)
            local path = pfs:CreatePath({AgentCanJump=false, Costs=costs, WaypointSpacing=math.huge})
            path:ComputeAsync(a.WorldPosition, c.WorldPosition)
            local expect = {...}
            local points = path:GetWaypoints()
            if #expect == 0 then
                assert(path.Status == Enum.PathStatus.NoPath and #points == 0)
                return
            end
            assert(path.Status == Enum.PathStatus.Success and #points == #expect+1)
            for i, label in ipairs(expect) do
                assert(points[i].Action == Enum.PathWaypointAction.Custom)
                assert(points[i].Label == label, "wrong route: "..points[i].Label)
            end
            assert(points[#points].Action == Enum.PathWaypointAction.Walk)
            assert(points[#points].Label == "" and points[#points].Position == c.WorldPosition)
            assert(path:CheckOcclusionAsync(1) == -1)
        end
        route({Air=8}, "Ferry", "Lift")
        route({Air=0.25}, "Air")
        route({Air=math.huge}, "Ferry", "Lift")
        route({Air=math.huge, Lift=math.huge})
        air:Destroy()
        route({}, "Ferry", "Lift")
        lift.Attachment0 = nil
        route({})
        lift.Attachment0 = b
        b.Parent:Destroy()
        route({})
        "#,
    )
    .exec()
}

#[test]
fn lift_marker_under_a_ceiling_stays_on_the_lower_deck() -> mlua::Result<()> {
    let (lua, world, sched) = setup();
    let refresh = || -> mlua::Result<()> {
        for _ in 0..3 {
            super::pathfinding::refresh(&lua, &world, 0.12)?;
            let report = scheduler::step(&lua,&sched,Instant::now(),Duration::from_millis(50));
            assert!(report.errors.is_empty(), "{:?}", report.errors);
        }
        Ok(())
    };
    lua.load(r#"
        local v = Vector3.new
        local function deck(y,marker)
            local part = Instance.new("Part",workspace)
            part.Anchored,part.Size,part.Position = true,v(20,1,20),v(0,y-.5,0)
            local a = Instance.new("Attachment",part)
            a.Position = v(0,.5+marker,0)
            return a
        end
        low = deck(0,4.9)
        deck(7,0)
        high = deck(24,0)
        lift = Instance.new("PathfindingLink",workspace)
        lift.Attachment0,lift.Attachment1,lift.Label = low,high,"Lift"
        lift.IsBidirectional = false
        function route(y)
            local p = game:GetService("PathfindingService"):CreatePath({
                AgentCanJump=false, Costs={Ice=math.huge}
            })
            p:ComputeAsync(v(0,y+2,0),v(0,26,0))
            return p
        end
        path = route(0)
        assert(path.Status==Enum.PathStatus.Success,tostring(path.Status))
        local w = path:GetWaypoints()
        assert(#w==2 and w[1].Position.Y==0 and w[1].Label=="Lift")
        assert(w[1].Action==Enum.PathWaypointAction.Custom and w[2].Position.Y==24)
        events = {}
        path.Blocked:Connect(function(i) table.insert(events,"+"..i) end)
        path.Unblocked:Connect(function(i) table.insert(events,"-"..i) end)
    "#).exec()?;
    refresh()?;
    lua.load("lift.Attachment0=nil").exec()?;
    refresh()?;
    lua.load(r#"
        assert(table.concat(events)=="+2",table.concat(events))
        assert(path:CheckOcclusionAsync(1)==2)
        lift.Attachment0=low
    "#).exec()?;
    refresh()?;
    lua.load(r#"
        assert(table.concat(events)=="+2-2",table.concat(events))
        assert(path:CheckOcclusionAsync(1)==-1)
        low.Parent.Material=Enum.Material.Ice
        assert(route(7).Status==Enum.PathStatus.NoPath,"lift moved up through ceiling")
    "#).exec()
}

#[test]
fn pathfinding_links_resolve_rotated_nested_attachments_and_reject_bad_stops() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(
        r#"
        local pfs = game:GetService("PathfindingService")
        local function platform(y)
            local part = Instance.new("Part", workspace)
            part.Anchored = true
            part.Size = Vector3.new(18, 2, 18)
            part.CFrame = CFrame.new(0, y-1, 0) * CFrame.Angles(0,math.pi/2,0)
            local holder = Instance.new("Attachment", part)
            holder.Position = Vector3.new(1,1,0)
            local point = Instance.new("Attachment", holder)
            point.Position = Vector3.new(3,0,0)
            return point
        end
        local low, high = platform(0), platform(24)
        local link = Instance.new("PathfindingLink", low.Parent.Parent)
        link.Attachment0, link.Attachment1 = low, high
        link.Label = string.rep("a",127).."🚠"
        local path = pfs:CreatePath({AgentCanJump=false})
        local start, goal = low.WorldPosition, high.WorldPosition
        assert((start-Vector3.new(0,0,-4)).Magnitude < 0.001)
        local function route(expected)
            path:ComputeAsync(start, goal)
            assert(path.Status == (if expected then Enum.PathStatus.Success else Enum.PathStatus.NoPath))
        end
        route(true)
        local points = path:GetWaypoints()
        assert(#points == 2 and points[1].Label == string.rep("a",127))
        assert(points[1].Action == Enum.PathWaypointAction.Custom)
        assert((points[1].Position-start).Magnitude < 0.001)
        assert((points[2].Position-goal).Magnitude < 0.001)
        assert(path:CheckOcclusionAsync(1) == -1)
        link.Label = "Lift"
        assert(path:CheckOcclusionAsync(1) == 2)
        assert(path:CheckOcclusionAsync(2) == -1)
        route(true)
        high.Position = Vector3.new(40, 0, 0)
        assert(path:CheckOcclusionAsync(1) == 2)
        route(false)
        high.Position = Vector3.new(3, 30, 0)
        route(false)
        high.Position = Vector3.new(3, 0, 0)
        local parent = high.Parent
        high.Parent = nil
        route(false)
        high.Parent = parent
        link.Parent = Instance.new("WorldModel", workspace)
        route(false)
        link.Parent = nil
        route(false)
        link.Parent = workspace
        route(true)
        local blocker = Instance.new("Part", workspace)
        blocker.Anchored = true
        blocker.Size = Vector3.new(2,12,2)
        blocker.Position = goal + Vector3.new(0,6,0)
        route(false)
        "#,
    )
    .exec()
}

#[test]
fn pathfinding_links_compete_with_walks_and_service_paths() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(
        r#"
        local pfs = game:GetService("PathfindingService")
        local floor = Instance.new("Part", workspace)
        floor.Anchored, floor.Size = true, Vector3.new(80,2,16)
        floor.Position = Vector3.new(0,-1,0)
        local a, b = Instance.new("Attachment", floor), Instance.new("Attachment", floor)
        a.Position, b.Position = Vector3.new(-30,1,0), Vector3.new(30,1,0)
        local link = Instance.new("PathfindingLink", workspace)
        link.Attachment0, link.Attachment1, link.Label = a, b, "Express"
        local start, goal = Vector3.new(-20,0,0), Vector3.new(30,0,0)
        for _, fare in ipairs({2, math.huge, 0.25}) do
            local p = pfs:CreatePath({Costs={Express=fare}, WaypointSpacing=math.huge})
            p:ComputeAsync(start, goal)
            assert(p.Status == Enum.PathStatus.Success)
            local points = p:GetWaypoints()
            if fare == 0.25 then
                assert(points[2].Action == Enum.PathWaypointAction.Custom)
                assert(points[2].Label == "Express" and points[2].Position == a.WorldPosition)
                assert(points[3].Position == goal and #points == 3)
            else
                assert(#points == 2 and points[1].Action == Enum.PathWaypointAction.Walk)
            end
        end
        local wall = Instance.new("Part",workspace)
        wall.Anchored, wall.Size = true, Vector3.new(8,30,32)
        wall.Position = Vector3.new(0,15,0)
        link.Label = ""
        for _,p in ipairs({
            pfs:FindPathAsync(start, goal),
            pfs:ComputeSmoothPathAsync(start, goal, 128),
            pfs:ComputeRawPathAsync(start, goal, 128)
        }) do
            assert(p.Status == Enum.PathStatus.Success)
            local points = p:GetWaypoints()
            local src = points[#points-1]
            assert(src.Action == Enum.PathWaypointAction.Custom and src.Label == "")
            assert(src.Position == a.WorldPosition and points[#points].Position == goal)
            assert(#points == #p:GetPointCoordinates())
            assert(p:CheckOcclusionAsync(1) == -1)
        end
        "#,
    )
    .exec()
}

#[test]
fn pathfinding_sees_terrain_edits_material_costs_and_carved_gaps() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(
        r#"
        local t = workspace.Terrain
        local pfs = game:GetService("PathfindingService")
        local path = pfs:CreatePath({AgentCanJump=false, Costs={Rock=math.huge, Water=math.huge}})
        local a, b = Vector3.new(-24, 1, 0), Vector3.new(24, 1, 0)
        local function reaches(expected)
            path:ComputeAsync(a,b)
            assert(path.Status == (if expected then Enum.PathStatus.Success else Enum.PathStatus.NoPath),
                "unexpected terrain route: "..tostring(path.Status))
        end
        local floor = CFrame.new(0,-2,0)
        t:FillBlock(floor, Vector3.new(64,4,16), Enum.Material.Grass)
        assert(t:CountCells() == 64)
        reaches(true)
        assert(path:GetWaypoints()[1].Position.Y == 0)
        assert(path:CheckOcclusionAsync(1) == -1)
        local function bridge(mat)
            t:FillBlock(floor, Vector3.new(16,4,16), mat)
        end
        bridge(Enum.Material.Air)
        assert(path:CheckOcclusionAsync(1) > 1)
        reaches(false)
        bridge(Enum.Material.Rock)
        reaches(false)
        assert(pfs:FindPathAsync(a,b).Status == Enum.PathStatus.Success)
        bridge(Enum.Material.Water)
        reaches(false)
        assert(pfs:FindPathAsync(a,b).Status == Enum.PathStatus.Success)
        bridge(Enum.Material.Grass)
        reaches(true)
        t:FillBlock(CFrame.new(0,6,0), Vector3.new(8,12,16), Enum.Material.Sand)
        assert(path:CheckOcclusionAsync(1) > 1)
        reaches(false)
        t:Clear()
        reaches(false)
        "#,
    )
    .exec()
}

#[test]
fn pathfinding_reuses_local_bounds_and_tracks_distant_walls_entering_the_route() -> mlua::Result<()> {
    let (lua, world, _) = setup();
    lua.load(r#"
        local v = Vector3.new
        local floor = Instance.new("Part", workspace)
        floor.Anchored, floor.Size, floor.Position = true, v(80,2,20), v(0,-1,0)
        for i=1,600 do
            wall = Instance.new("Part", workspace)
            wall.Anchored, wall.Size, wall.Position = true, v(4,24,40), v(0,12,1000+i)
        end
        route = game:GetService("PathfindingService"):CreatePath({AgentCanJump=false})
        function compute(open)
            route:ComputeAsync(v(-24,1,0), v(24,1,0))
            assert(route.Status == (open and Enum.PathStatus.Success or Enum.PathStatus.NoPath))
        end
        compute(true)
    "#).exec()?;
    {
        let w = world.borrow();
        let (rows, windowed) = super::geometry::RayCache::spatial_rows(&w, [-24.,0.,0.], [24.,1.,0.]);
        assert!(windowed, "route did not seed a reusable spatial window");
        assert_eq!(rows.spatial_from(windowed,0,[-24.,0.,0.],[24.,1.,0.]).count(),1);
    }
    lua.load(r#"
        wall.Position = Vector3.new(0,12,0)
        assert(route:CheckOcclusionAsync(1) > 0)
        compute(false)
        wall.Position = Vector3.new(0,12,1600)
        compute(true)
        assert(route:CheckOcclusionAsync(1) == -1)
    "#).exec()
}

#[test]
fn pathfinding_signals_follow_moving_obstacles_without_polling() -> mlua::Result<()> {
    let (lua, world, sched) = setup();
    let frame = || -> mlua::Result<()> {
        let report = super::frame_phases::step(
            &lua, &world, &sched, Instant::now(), 0.15, Duration::from_millis(60),
        )?;
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        Ok(())
    };
    lua.load(r#"
        local floor = Instance.new("Part", workspace)
        floor.Anchored, floor.Size = true, Vector3.new(64,2,16)
        floor.Position = Vector3.new(0,-1,0)
        wall = Instance.new("Part", workspace)
        wall.Anchored, wall.Size = true, Vector3.new(4, 20, 16)
        wall.Position = Vector3.new(0,10,64)
        local pfs = game:GetService("PathfindingService")
        route = pfs:CreatePath({AgentCanJump=false, WaypointSpacing=4})
        route:ComputeAsync(Vector3.new(-24,0,0), Vector3.new(24,0,0))
        assert(route.Status == Enum.PathStatus.Success)
        blocked, cleared = {}, {}
        local cachedSignal = route.Blocked
        connect = function()
            return cachedSignal:Connect(function(i) table.insert(blocked, i) end)
        end
        listener = connect()
        clearListener = route.Unblocked:Connect(function(i) table.insert(cleared, i) end)
        wall.Position = Vector3.new(0,10,0)
    "#).exec()?;
    frame()?;
    frame()?;
    lua.load(r#"
        assert(#blocked == 1 and #cleared == 0, "moving wall did not block the path")
        assert(route:CheckOcclusionAsync(1) == blocked[1])
        assert(route:CheckOcclusionAsync(#route:GetWaypoints()) == -1)
        wall.CanCollide = false
    "#).exec()?;
    frame()?;
    frame()?;
    lua.load(r#"
        assert(#blocked == 1 and #cleared == 1 and cleared[1] == blocked[1])
        listener:Disconnect()
        clearListener:Disconnect()
        wall.CanCollide = true
    "#).exec()?;
    frame()?;
    lua.load(r#"
        assert(#blocked == 1 and #cleared == 1)
        listener = connect()
    "#).exec()?;
    frame()?;
    lua.load(r#"
        assert(#blocked == 2 and blocked[2] == blocked[1])
        route:Destroy()
        wall:Destroy()
    "#).exec()?;
    frame()?;
    lua.load("assert(#blocked == 2 and #cleared == 1)").exec()
}

#[test]
fn pathfinding_events_cover_multiple_npcs_and_terrain_without_duplicate_delivery() -> mlua::Result<()> {
    let (lua, world, sched) = setup();
    let step = |frames: usize| -> mlua::Result<()> {
        for _ in 0..frames {
            super::pathfinding::refresh(&lua, &world, 0.12)?;
            let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(50));
            assert!(report.errors.is_empty(), "{:?}", report.errors);
        }
        Ok(())
    };
    lua.load(r#"
        terrain = workspace.Terrain
        terrain:FillBlock(CFrame.new(0,-2,0),Vector3.new(64,4,16),Enum.Material.Grass)
        local pfs = game:GetService("PathfindingService")
        paths, hit, clear = {}, {}, {}
        for i = 1, 11 do
            local p = pfs:CreatePath({AgentCanJump=false})
            p:ComputeAsync(Vector3.new(-24,1,0),Vector3.new(24,1,0))
            assert(p.Status == Enum.PathStatus.Success)
            p.Blocked:Connect(function(n)
                assert(hit[i] == nil, "duplicate blockage")
                hit[i] = n
            end)
            p.Unblocked:Once(function(n) clear[i] = n end)
            paths[i] = p
        end
        terrain:FillBlock(CFrame.new(0,-2,0),Vector3.new(16,4,16),Enum.Material.Air)
    "#).exec()?;
    step(8)?;
    lua.load(r#"
        for i, p in ipairs(paths) do
            assert(hit[i] and hit[i] > 1 and clear[i] == nil)
            assert(p:CheckOcclusionAsync(1) == hit[i])
        end
        paths[1]:Destroy()
        paths[2]:ComputeAsync(Vector3.new(-24,1,0),Vector3.new(-16,1,0))
        terrain:FillBlock(CFrame.new(0,-2,0),Vector3.new(16,4,16),Enum.Material.Grass)
    "#).exec()?;
    step(8)?;
    lua.load(r#"
        assert(clear[1] == nil and clear[2] == nil)
        for i = 3, 11 do assert(clear[i] == hit[i]) end
    "#).exec()
}

#[test]
fn pathfinding_drops_do_not_insert_floating_waypoints() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local deck = Instance.new("Part", workspace)
        deck.Anchored, deck.Size = true, Vector3.new(24,2,16)
        deck.Position = Vector3.new(-12,19,0)
        local ground = Instance.new("Part", workspace)
        ground.Anchored, ground.Size = true, Vector3.new(24,2,16)
        ground.Position = Vector3.new(12,-1,0)
        local p = game:GetService("PathfindingService"):CreatePath({AgentCanJump=false,WaypointSpacing=2})
        p:ComputeAsync(Vector3.new(-16,20,0),Vector3.new(16,0,0))
        assert(p.Status == Enum.PathStatus.Success)
        for _,wp in ipairs(p:GetWaypoints()) do
            assert(wp.Position.Y == 0 or wp.Position.Y == 20, "floating in the drop")
        end
        assert(p:CheckOcclusionAsync(1) == -1)
    "#).exec()
}

#[test]
fn navigation_generator_coverage_tracks_position_only_receipts() -> mlua::Result<()> {
    let nodes = vec![
        json!({"id":"game","class_name":"DataModel","name":"game","parent":null}),
        json!({"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}}),
        json!({"id":"base","class_name":"Part","name":"Base","parent":"ws","properties":{
            "CFrame":{"$cframe":{"position":[0,0,0],"rotation_id":2}},
            "Size":{"$vector3":[1,1,1]},"CanCollide":false,"Anchored":true}}),
        json!({"id":"g","class_name":"NavigationGenerator","name":"Region","parent":"base",
            "properties":{"Enabled":true,"Radius":12,"CFrame":{"$cframe":{"position":[30,0,0]}}}}),
    ];
    for projected in [false,true] {
        let (lua, _world, _sched) = navigation_snapshot(projected, nodes.clone());
        lua.load(r#"
            local nav = game:GetService("NavigationService")
            local floor = Instance.new("Part",workspace)
            floor.Anchored, floor.Size, floor.Position = true, Vector3.new(100,2,100), Vector3.new(0,-1,0)
            local base, cfg = workspace.Base, Instance.new("NavigationMeshConfiguration")
            base.Region:AddNavigationMeshConfiguration(cfg)
            local opts = {AutoGenerateNavigation=false, NavigationMeshConfiguration=cfg}
            local function check(center, outside)
                assert((base.Region.WorldPosition-center).Magnitude < .001)
                assert(nav:ProjectToNavMesh(center,opts) ~= nil,"uncovered center")
                assert(nav:ProjectToNavMesh(outside,opts) == nil,"stale coverage")
                local path = nav:FindPathAsync(center,center+Vector3.new(5,0,0),opts)
                assert(path.status.Name == "Success")
            end
            local x, z = Vector3.new(30,0,0), Vector3.new(0,0,-30)
            check(x,z)
            base.CFrame = CFrame.Angles(0,math.pi/2,0)
            check(z,x)
            base.Region.Enabled = false
            assert(nav:ProjectToNavMesh(z,opts) == nil)
        "#).exec()?;
    }
    Ok(())
}

#[test]
fn pathfinding_reads_received_links_and_local_edits_without_expanding_the_map() -> mlua::Result<()> {
    let part = |id: &str, x: i32| json!({
        "id":id,"name":id,"class_name":"Part","parent":"ws",
        "properties":{"Size":{"$vector3":[16,2,16]},"Anchored":true,"CanCollide":true,
                      "CFrame":{"$cframe":{"position":[x,-1,0],"rotation_id":2}}},
        "received_creation_complete":true
    });
    let stop = |id: &str, parent: &str| json!({
        "id":id,"name":id,"class_name":"Attachment","parent":parent,
        "properties":{"CFrame":{"$cframe":{"position":[0,1,0],"rotation_id":2}}},
        "received_creation_complete":true
    });
    let nodes = vec![
        json!({"id":"game","class_name":"DataModel","name":"game","parent":null}),
        json!({"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}}),
        part("West",-24), part("East",24), stop("A","West"), stop("B","East"),
        json!({"id":"Ferry","name":"Ferry","class_name":"PathfindingLink","parent":"ws",
            "properties":{"Attachment0":{"$ref":"A"},"Attachment1":{"$ref":"B"},"Label":"Boat",
            "IsBidirectional":false},"received_creation_complete":true}),
    ];
    for projected in [true, false] {
        // A stop needs the leaf's translation and its parents' frames,
        // not a rotation that has not yet arrived for the leaf itself.
        let mut partial = nodes.clone();
        partial[4]["properties"]["CFrame"] = json!({"$cframe":{"position":[0,1,0]}});
        partial[4]["received_creation_complete"] = json!(false);
        let (lua, _world, _sched) = navigation_snapshot(projected, partial);
        lua.load(r#"
            local a = workspace.West.A
            assert(a.WorldPosition == Vector3.new(-24,0,0))
            local path = game:GetService("PathfindingService"):CreatePath({AgentCanJump=false})
            path:ComputeAsync(a.WorldPosition,workspace.East.B.WorldPosition)
            assert(path.Status == Enum.PathStatus.Success, "position-only stop")
            assert(path:CheckOcclusionAsync(1) == -1)
            workspace.West.Position = Vector3.new(-26,-1,0)
            assert(path:CheckOcclusionAsync(1) == 2, "moved stop")
            workspace.West.Position = Vector3.new(-24,-1,0)
            assert(path:CheckOcclusionAsync(1) == -1, "restored stop")
        "#).exec()?;
        let (lua, world, _sched) = navigation_snapshot(projected, nodes.clone());
        lua.load(r#"
            service = game:GetService("PathfindingService")
            path = service:CreatePath({AgentCanJump=false})
            a, b = Vector3.new(-24,0,0),Vector3.new(24,0,0)
            path:ComputeAsync(b,a)
            assert(path.Status == Enum.PathStatus.NoPath, "received direction")
            path:ComputeAsync(a,b)
            assert(path.Status == Enum.PathStatus.Success, "received link not found")
            local points = path:GetWaypoints()
            assert(#points == 2 and points[1].Action == Enum.PathWaypointAction.Custom)
            assert(points[1].Label == "Boat" and path:CheckOcclusionAsync(1) == -1)
        "#).exec()?;
        if projected {
            for id in ["West","East","A","B","Ferry"] {
                assert!(!world.borrow().nodes.is_materialized(id), "expanded {id}");
            }
        }
        lua.load(r#"
            workspace.Ferry.IsBidirectional = true
            workspace.Ferry.Label = "Return"
            path:ComputeAsync(b,a)
            assert(path.Status == Enum.PathStatus.Success and path:GetWaypoints()[1].Label == "Return")
            workspace.East.B.Position = Vector3.new(4,1,0)
            assert(path:CheckOcclusionAsync(1) == 2)
            path:ComputeAsync(b,a)
            assert(path:GetWaypoints()[2].Position == Vector3.new(28,0,0))
            workspace.East.CanCollide = false
            assert(path:CheckOcclusionAsync(1) == 1, "overridden collision ignored")
            workspace.East.CanCollide = true
            workspace.East.Position = Vector3.new(24,15,0)
            assert(path:CheckOcclusionAsync(1) == 1, "moved floor ignored")
            path:ComputeAsync(Vector3.new(28,16,0),a)
            assert(path.Status == Enum.PathStatus.Success and #path:GetWaypoints() == 2)
        "#).exec().map_err(|e| mlua::Error::RuntimeError(format!("projected={projected}: {e}")))?;
    }
    Ok(())
}

#[test]
fn isolated_discount_does_not_exhaust_long_walk_search() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v=Vector3.new
        local floor=Instance.new("Part",workspace)
        floor.Anchored,floor.Size,floor.Position=true,v(640,2,320),v(240,-1,0)
        local island=Instance.new("Part",workspace)
        island.Anchored,island.Size,island.Position=true,v(8,2,8),v(-30,15,60)
        island.Material=Enum.Material.Ice
        local path=game:GetService("PathfindingService"):CreatePath({
            AgentCanJump=false,WaypointSpacing=math.huge,Costs={Ice=.01,Shuttle=.1}
        })
        for _,x in {-30,240,510} do
            island.Position=v(x,15,60)
            for _,reverse in {false,true} do
                local a,b=Vector3.zero,v(480,0,0)
                if reverse then a,b=b,a end
                path:ComputeAsync(a,b)
                assert(path.Status==Enum.PathStatus.Success,tostring(path.Status).." at "..x.." from "..tostring(a))
                assert(#path:GetWaypoints()==2)
            end
        end
        local second=island:Clone()
        second.Position=v(-30,15,-60)
        second.Parent=workspace
        for _,x in {0,480} do
            path:ComputeAsync(v(x,0,0),v(480-x,0,0))
            assert(path.Status==Enum.PathStatus.Success,"separate discounts hid the full-price gap")
            assert(#path:GetWaypoints()==2)
        end
        -- A fare above the island's price is still cheaper than walking.
        -- Its pickup lies behind the agent, outside the island's bounds.
        local function stop(x)
            local a=Instance.new("Attachment",floor)
            a.Position=v(x-240,1,0)
            return a
        end
        local link=Instance.new("PathfindingLink",workspace)
        link.Attachment0,link.Attachment1,link.Label=stop(-10),stop(490),"Shuttle"
        link.IsBidirectional=true
        for _,x in {0,480} do
            path:ComputeAsync(v(x,0,0),v(480-x,0,0))
            local points=path:GetWaypoints()
            assert(#points==4 and points[2].Label=="Shuttle","missed discounted transfer")
        end
    "#).exec()
}

#[test]
fn pathfinding_discounted_dead_end_does_not_exhaust_the_search_budget() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local ground = Instance.new("Part",workspace)
        ground.Anchored, ground.Size = true, Vector3.new(640,2,320)
        ground.Position = Vector3.new(240,-1,0)
        local function stop(x)
            local a = Instance.new("Attachment",ground)
            a.Position = Vector3.new(x-240,1,0)
            return a
        end
        local link = Instance.new("PathfindingLink",workspace)
        link.IsBidirectional = false
        link.Attachment0, link.Attachment1, link.Label = stop(-10),stop(-40),"Shuttle"
        local path = game:GetService("PathfindingService"):CreatePath({
            AgentCanJump=false, WaypointSpacing=math.huge, Costs={Shuttle=0.01}
        })
        path:ComputeAsync(Vector3.zero,Vector3.new(480,0,0))
        assert(path.Status == Enum.PathStatus.Success and #path:GetWaypoints()==2,
            "a cheap detour must not make a direct walk disappear")
        link.Attachment1 = stop(450)
        path:ComputeAsync(Vector3.zero,Vector3.new(480,0,0))
        local points=path:GetWaypoints()
        assert(#points==4 and points[2].Label=="Shuttle" and points[3].Position.X==450)
    "#).exec()
}

#[test]
fn pathfinding_suffix_does_not_clear_an_unchecked_incoming_door() -> mlua::Result<()> {
    let (lua, world, sched) = setup();
    let tick = || -> mlua::Result<()> {
        super::pathfinding::refresh(&lua, &world, 0.15)?;
        let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(50));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        Ok(())
    };
    lua.load(r#"
        local v=Vector3.new
        local floor=Instance.new("Part",workspace)
        floor.Anchored=true
        floor.Size=v(64,2,20)
        floor.Position=v(0,-1,0)
        local doors=Instance.new("Model",workspace)
        pass=Instance.new("PathfindingModifier",doors)
        pass.PassThrough=true
        local parent=doors
        for i=1,48 do parent=Instance.new("Folder",parent) end
        local wall=Instance.new("Part",parent)
        wall.Anchored=true
        wall.Size=v(1,12,20)
        wall.Position=v(0,6,0)
        path=game:GetService("PathfindingService"):CreatePath({AgentCanJump=false,WaypointSpacing=math.huge})
        path:ComputeAsync(v(-20,0,0),v(20,0,0))
        assert(#path:GetWaypoints()==2)
        events={}
        path.Blocked:Connect(function(i) table.insert(events,"+"..i) end)
        path.Unblocked:Connect(function(i) table.insert(events,"-"..i) end)
    "#).exec()?;
    tick()?;
    lua.load("pass.PassThrough=false").exec()?;
    tick()?;
    lua.load(r#"
        assert(table.concat(events)=="+2",table.concat(events))
        assert(path:CheckOcclusionAsync(2)==-1)
        assert(path:CheckOcclusionAsync(1)==2)
    "#).exec()?;
    tick()?;
    lua.load("assert(table.concat(events)=='+2',table.concat(events)); pass.PassThrough=true").exec()?;
    tick()?;
    lua.load("assert(table.concat(events)=='+2-2',table.concat(events))").exec()
}

#[test]
fn pathfinding_suffix_extending_a_wall_preserves_its_original_event() -> mlua::Result<()> {
    let (lua, _world, sched) = setup();
    let flush = || {
        let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(50));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    };
    lua.load(r#"
        local floor=Instance.new("Part",workspace)
        floor.Anchored=true
        floor.Size=Vector3.new(100,2,20)
        floor.Position=Vector3.new(0,-1,0)
        path=game:GetService("PathfindingService"):CreatePath({WaypointSpacing=4,AgentCanJump=false})
        path:ComputeAsync(Vector3.new(-32,0,0),Vector3.new(32,0,0))
        hits,clears={},{}
        path.Blocked:Connect(function(i) table.insert(hits,i) end)
        path.Unblocked:Connect(function(i) table.insert(clears,i) end)
        wall=Instance.new("Part",workspace)
        wall.Anchored=true
        wall.Size=Vector3.new(2,12,12)
        wall.Position=Vector3.new(0,6,0)
        first=path:CheckOcclusionAsync(1)
        assert(first>1)
        local nextIndex=first+1
        while path:CheckOcclusionAsync(nextIndex)~=-1 do nextIndex+=1 end
        wall.Size=Vector3.new(18,12,12)
        wall.Position=Vector3.new(8,6,0)
        assert(path:CheckOcclusionAsync(nextIndex)==nextIndex)
        assert(path:CheckOcclusionAsync(1)==first)
    "#).exec()?;
    flush();
    lua.load(r#"
        assert(#hits==1 and hits[1]==first,"duplicate hits: "..table.concat(hits,","))
        assert(#clears==0,"spurious clear")
        wall:Destroy()
        assert(path:CheckOcclusionAsync(1)==-1)
    "#).exec()?;
    flush();
    lua.load("assert(#clears==1 and clears[1]==first)").exec()
}

#[test]
fn pathfinding_reports_separate_blockages_and_clears_them_independently() -> mlua::Result<()> {
    let (lua, world, sched) = setup();
    let frame = || -> mlua::Result<()> {
        super::pathfinding::refresh(&lua, &world, 0.15)?;
        let report = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(50));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        Ok(())
    };
    lua.load(r#"
        local function part(pos, size)
            local p = Instance.new("Part",workspace)
            p.Anchored, p.Size, p.Position = true,size,pos
            return p
        end
        part(Vector3.new(0,-1,0),Vector3.new(80,2,20))
        path = game:GetService("PathfindingService"):CreatePath({AgentCanJump=false, WaypointSpacing=2})
        path:ComputeAsync(Vector3.new(-32,0,0), Vector3.new(32,0,0))
        hits,clears = {},{}
        path.Blocked:Connect(function(i) table.insert(hits,i) end)
        path.Unblocked:Connect(function(i) table.insert(clears,i) end)
        left = part(Vector3.new(-16,6,0),Vector3.new(6,12,12))
    "#).exec()?;
    frame()?;
    lua.load(r#"
        assert(#hits==1 and #clears==0)
        right=left:Clone()
        right.Position=Vector3.new(16,6,0)
        right.Parent=workspace
    "#).exec()?;
    frame()?;
    lua.load(r#"
        assert(#hits==2 and #clears==0 and hits[2]>hits[1], "second wall missed")
        assert(path:CheckOcclusionAsync(1)==hits[1])
        assert(path:CheckOcclusionAsync(hits[1]+1)==hits[1]+1)
        assert(path:CheckOcclusionAsync(17)==hits[2])
        right:Destroy()
    "#).exec()?;
    frame()?;
    lua.load(r#"
        assert(#hits==2 and #clears==1 and clears[1]==hits[2], "polling inside a wall duplicated the event")
        left:Destroy()
    "#).exec()?;
    frame()?;
    lua.load("assert(#hits==2 and #clears==2 and clears[2]==hits[1])").exec()
}

#[test]
fn pathfinding_can_transfer_across_two_stops_on_the_same_narrow_platform() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local function platform(x,width)
            local p = Instance.new("Part",workspace)
            p.Anchored, p.Size = true,Vector3.new(width,2,10)
            p.Position = Vector3.new(x,-1,0)
            return p
        end
        local function stop(p,x)
            local a=Instance.new("Attachment",p)
            a.Position=Vector3.new(x,1,0)
            return a
        end
        local function join(a,b,name)
            local l=Instance.new("PathfindingLink",workspace)
            l.Attachment0, l.Attachment1, l.Label=a,b,name
        end
        local raft=platform(1,1.5)
        join(stop(platform(-32,8),0),stop(raft,-0.5),"West")
        join(stop(raft,0.5),stop(platform(32,8),0),"East")
        local path=game:GetService("PathfindingService"):CreatePath({AgentCanJump=false})
        path:ComputeAsync(Vector3.new(-32,0,0),Vector3.new(32,0,0))
        assert(path.Status==Enum.PathStatus.Success,"transfer across a narrow raft")
        local points=path:GetWaypoints()
        assert(#points==4 and points[1].Label=="West" and points[3].Label=="East")
        assert(points[2].Position.X==0.5 and points[3].Position.X==1.5)
        assert(path:CheckOcclusionAsync(1)==-1)
    "#).exec()
}

#[test]
fn check_occlusion_async_fires_blocked_and_unblocked_signals() -> mlua::Result<()> {
    let (lua, _world, sched) = setup();
    lua.load(
        r#"
        local floor = Instance.new("Part")
        floor.Anchored = true
        floor.Size = Vector3.new(80, 2, 40)
        floor.Position = Vector3.new(0, -1, 0)
        floor.Parent = workspace

        local pfs = game:GetService("PathfindingService")
        test_path = pfs:CreatePath({ AgentRadius = 2, AgentHeight = 5, WaypointSpacing = 4 })
        blocked_events = {}
        unblocked_events = {}
        test_path.Blocked:Connect(function(idx)
            table.insert(blocked_events, idx)
        end)
        test_path.Unblocked:Connect(function(idx)
            table.insert(unblocked_events, idx)
        end)

        test_path:ComputeAsync(Vector3.new(-12, 2, 0), Vector3.new(12, 2, 0))
        assert(test_path.Status == Enum.PathStatus.Success)
        assert(test_path:CheckOcclusionAsync(1) == -1)

        -- Spawn a solid wall across X = 0 (blocking the middle of the path)
        spawned_wall = Instance.new("Part")
        spawned_wall.Anchored = true
        spawned_wall.Size = Vector3.new(4, 12, 20)
        spawned_wall.Position = Vector3.new(0, 6, 0)
        spawned_wall.Parent = workspace

        first_hit = test_path:CheckOcclusionAsync(1)
        assert(first_hit >= 2, "expected blocked waypoint index >= 2, got " .. tostring(first_hit))

        -- Re-checking while still blocked returns the same index without re-firing Blocked
        second_hit = test_path:CheckOcclusionAsync(1)
        assert(second_hit == first_hit)

        -- Checking past the wall (e.g. from waypoint 6 at X = 8 -> X = 12) is clear (-1)
        assert(test_path:CheckOcclusionAsync(#test_path:GetWaypoints() - 1) == -1)
        "#,
    )
    .exec()?;

    scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(50));
    let (blocked_count, blocked_first, expected_hit): (i64, i64, i64) = lua
        .load("return #blocked_events, blocked_events[1] or -1, first_hit")
        .eval()?;
    assert_eq!(blocked_count, 1);
    assert_eq!(blocked_first, expected_hit);

    lua.load(
        r#"
        spawned_wall:Destroy()
        after_clear = test_path:CheckOcclusionAsync(1)
        assert(after_clear == -1, "expected -1 once obstacle is destroyed")
        "#,
    )
    .exec()?;

    scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(50));
    let (unblocked_count, unblocked_first): (i64, i64) = lua
        .load("return #unblocked_events, unblocked_events[1] or -1")
        .eval()?;
    assert_eq!(unblocked_count, 1);
    assert_eq!(unblocked_first, expected_hit);
    Ok(())
}

#[test]
fn dense_snapshot_floor_keeps_material_seams_and_air_gaps() -> mlua::Result<()> {
    for hole in [false,true] {
        let mut occupancy=Vec::new();
        let mut materials=Vec::new();
        for x in 0..128 {
            for _ in 0..96 {
                let strip=(58..70).contains(&x);
                occupancy.push(!hole || !strip);
                materials.push(if strip { 2048 } else { 1280 });
            }
        }
        let snapshot=json!({
            "version":1,"sequence":1,"services":{"Workspace":"ws"},
            "nodes":[
                {"id":"game","class_name":"DataModel","name":"game","parent":null},
                {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
                {"id":"grid","class_name":"Terrain","name":"Terrain","parent":"ws",
                 "server_owned":true,"properties":{"CollisionGeometry":{
                     "kind":"voxel_grid","origin":[-64,-2,-24],"cell_size":[1,2,0.5],
                     "dimensions":[128,1,96],"occupancy":occupancy,"materials":materials
                 }}}
            ]
        });
        let world=Rc::new(RefCell::new(World::from_snapshot(&snapshot,None).unwrap()));
        let lua=Lua::new();
        install_bindings(&lua,&world)?;
        lua.globals().set("hole",hole)?;
        lua.load(r#"
            local function route(cost)
                local p=game:GetService("PathfindingService"):CreatePath({
                    AgentCanJump=false, Costs={Water=cost}
                })
                p:ComputeAsync(Vector3.new(-40,2,0),Vector3.new(40,2,0))
                return p
            end
            local p=route(1)
            assert(p.Status==(if hole then Enum.PathStatus.NoPath else Enum.PathStatus.Success),"floor")
            for _,wp in p:GetWaypoints() do assert(math.abs(wp.Position.Y)<.01) end
            assert(route(math.huge).Status==Enum.PathStatus.NoPath,"material barrier")
        "#).exec()?;
    }
    Ok(())
}

#[test]
fn terrain_mesh_routes_follow_world_pose_gaps_and_material() -> mlua::Result<()> {
    for (material, gap, scaled) in [(1792,false,false), (896,false,true), (896,true,true), (2048,false,true)] {
        let triangles = if gap { json!([[0,1,2],[0,2,3],[4,5,6],[4,6,7]]) }
            else { json!([[0,1,6],[0,6,7]]) };
        let snapshot = json!({
            "version":1,"sequence":1,"services":{"Workspace":"ws"},
            "nodes":[
                {"id":"game","class_name":"DataModel","name":"game","parent":null},
                {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
                {"id":"land","class_name":"Terrain","name":"Terrain","parent":"ws",
                 "server_owned":true,"properties":{
                    "CFrame":{"$cframe":{"position":[100,10,0],"rotation":[0,0,1,0,1,0,-1,0,0]}},
                    "Size":{"$vector3":[80,1,24]},
                    "CollisionGeometry":{
                        "kind":"triangle_mesh","local_scaled":scaled,"material":material,
                        "vertices":if scaled { json!([[-0.5,0,-0.5],[-0.5,0,0.5],[-0.1,0,0.5],[-0.1,0,-0.5],
                            [0.1,0,-0.5],[0.1,0,0.5],[0.5,0,0.5],[0.5,0,-0.5]]) }
                            else { json!([[88,10,40],[112,10,40],[0,0,0],[0,0,0],[0,0,0],[0,0,0],[112,10,-40],[88,10,-40]]) },
                        "triangles":triangles
                    }
                 }}
            ]
        });
        let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot,None).unwrap()));
        let lua = Lua::new();
        install_bindings(&lua,&world)?;
        lua.globals().set("canCross", !gap && material != 1792)?;
        lua.globals().set("dry", material != 2048)?;
        lua.load(r#"
            for _,cost in {1,math.huge} do
                local p = game:GetService("PathfindingService"):CreatePath({
                    AgentCanJump=false, Costs={Water=cost}
                })
                p:ComputeAsync(Vector3.new(100,12,26),Vector3.new(100,12,-26))
                local ok = canCross and (dry or cost == 1)
                assert(p.Status == (if ok then Enum.PathStatus.Success else Enum.PathStatus.NoPath),
                    tostring(p.Status).." expected success="..tostring(ok))
                for _,wp in p:GetWaypoints() do assert(math.abs(wp.Position.Y-10)<.01) end
            end
        "#).exec()?;
    }
    Ok(())
}

#[test]
fn reports_honest_failure_statuses_and_supports_terrain_voxels() -> mlua::Result<()> {
    // Build a snapshot containing Terrain with a real voxel_grid floor
    let mut occ = Vec::new();
    // 10 x 2 x 10 grid: bottom layer (iy = 0) occupied, top layer (iy = 1) air
    for _ix in 0..10 {
        for iy in 0..2 {
            for _iz in 0..10 {
                occ.push(iy == 0);
            }
        }
    }
    let snapshot = json!({
        "version": 1,
        "sequence": 1,
        "services": { "Workspace": "workspace" },
        "nodes": [
            { "id": "game", "class_name": "DataModel", "name": "game", "parent": null, "properties": {}, "server_owned": true },
            { "id": "workspace", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {}, "server_owned": true },
            {
                "id": "terrain",
                "class_name": "Terrain",
                "name": "Terrain",
                "parent": "workspace",
                "properties": {
                    "CollisionGeometry": {
                        "kind": "voxel_grid",
                        "origin": [-20.0, -4.0, -20.0],
                        "cell_size": [4.0, 4.0, 4.0],
                        "dimensions": [10, 2, 10],
                        "occupancy": occ,
                        "material": { "$enum": { "type": "Material", "name": "Grass", "value": 1280 } }
                    }
                },
                "server_owned": true
            }
        ]
    });
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched)?;
    install_bindings(&lua, &world)?;

    lua.load(
        r#"
        local pfs = game:GetService("PathfindingService")
        local path = pfs:CreatePath()

        -- 1. Walk across Terrain voxel floor (top at y = 0)
        path:ComputeAsync(Vector3.new(-14, 2, 0), Vector3.new(14, 2, 0))
        assert(path.Status == Enum.PathStatus.Success, "expected Terrain floor walk Success, got " .. tostring(path.Status))
        assert(#path:GetWaypoints() >= 6)

        -- 2. An endpoint buried in a block snaps to the block's top, as on
        -- Roblox (which never reports FailStartNotEmpty/FailFinishNotEmpty):
        -- the start drops off it, while a goal up there can't be reached.
        local block = Instance.new("Part")
        block.Anchored = true
        block.Size = Vector3.new(8, 10, 8)
        block.Position = Vector3.new(-10, 5, 0)
        block.Parent = workspace

        path:ComputeAsync(Vector3.new(-10, 4, 0), Vector3.new(12, 2, 0))
        assert(path.Status == Enum.PathStatus.Success, "expected Success from inside the block, got " .. tostring(path.Status))
        local first = path:GetWaypoints()[1].Position
        assert(math.abs(first.Y - 10) < 0.05 and math.abs(first.X + 10) < 0.05, "expected the start on the block's top, got " .. tostring(first))

        path:ComputeAsync(Vector3.new(12, 2, 0), Vector3.new(-10, 4, 0))
        assert(path.Status == Enum.PathStatus.NoPath, "expected NoPath to the block's top, got " .. tostring(path.Status))

        -- 3. ClosestOutOfRange when distance exceeds search bound
        path:ComputeAsync(Vector3.new(0, 2, 0), Vector3.new(5000, 2, 0))
        assert(path.Status == Enum.PathStatus.ClosestOutOfRange)

        -- 4. Empty space with no floor -> NoPath
        path:ComputeAsync(Vector3.new(200, 50, 200), Vector3.new(220, 50, 200))
        assert(path.Status == Enum.PathStatus.NoPath)
        "#,
    )
    .exec()
}

/// Endpoint snapping and characters, each case checked against a Roblox
/// server with the same parts (Dec 2026; ~/luraph-agents/wsdfix-work/pf*.lua).
#[test]
fn smoothing_preserves_cheaper_routes_between_same_material_endpoints() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v=Vector3.new
        local function slab(z,width,material)
            local p=Instance.new("Part",workspace)
            p.Anchored,p.Size,p.Position=true,v(48,1,width),v(0,-.5,z)
            p.Material=material
        end
        slab(0,6,Enum.Material.Ice)
        slab(9,12,Enum.Material.Plastic)
        local function route(ice,plastic)
            local p=game:GetService("PathfindingService"):CreatePath({
                AgentCanJump=false,WaypointSpacing=math.huge,Costs={Ice=ice,Plastic=plastic}
            })
            p:ComputeAsync(v(-16,1,0),v(16,1,0))
            assert(p.Status==Enum.PathStatus.Success and p:CheckOcclusionAsync(1)==-1)
            local z=0
            for _,wp in p:GetWaypoints() do z=math.max(z,wp.Position.Z) end
            return z
        end
        assert(route(1,1)==0,"equal prices should allow a straight path")
        assert(route(20,1)>3,"smoothing erased a detour off expensive ice")
        assert(route(1,.05)>3,"search missed a discounted lane")
        assert(route(.05,.05)==0,"uniform discounts should allow a straight path")
    "#).exec()
}

#[test]
fn smoothing_combines_floor_prices_with_zone_multipliers() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v=Vector3.new
        local function part(size,pos)
            local p=Instance.new("Part",workspace)
            p.Anchored,p.Size,p.Position=true,size,pos
            return p
        end
        part(v(48,1,32),v(0,-.5,0))
        local zone=part(v(48,4,32),v(0,2,0))
        zone.CanCollide=false
        Instance.new("PathfindingModifier",zone).Label="District"
        -- Crossing adds 7.84 units of travel at the district rate,
        -- more than the two diagonal approaches to a six-stud detour.
        local strip=part(v(.16,1,8),v(.37,-.5,0))
        strip.Material=Enum.Material.Ice
        local function route(multiplier)
            local p=game:GetService("PathfindingService"):CreatePath({
                AgentCanJump=false,WaypointSpacing=math.huge,Costs={District=100*multiplier,Ice=50}
            })
            p:ComputeAsync(v(-16,1,0),v(16,1,0))
            assert(p.Status==Enum.PathStatus.Success and p:CheckOcclusionAsync(1)==-1)
            return p:GetWaypoints()
        end
        local z=0
        for _,wp in route(1) do z=math.max(z,math.abs(wp.Position.Z)) end
        assert(z>=4,"district price hid a more expensive ice crossing: "..z)
        strip.Position=v(.37,-.5,10)
        assert(#route(.0025)==2,"discount prevented smoothing on a uniform floor")
    "#).exec()
}

#[test]
fn expensive_pass_through_zones_between_grid_columns_affect_route_choice() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v=Vector3.new
        local floor=Instance.new("Part",workspace)
        floor.Anchored,floor.Size,floor.Position=true,v(48,1,32),v(0,-.5,0)
        local zone=Instance.new("Part",workspace)
        zone.Anchored,zone.Size,zone.Position=true,v(.06,4,8),v(.5,2,0)
        local m=Instance.new("PathfindingModifier",zone)
        m.PassThrough,m.Label=true,"Danger"
        local function route(cost,dir)
            local p=game:GetService("PathfindingService"):CreatePath({
                AgentRadius=.25,AgentCanJump=false,WaypointSpacing=math.huge,Costs={Danger=cost}
            })
            p:ComputeAsync(v(-12*dir,1,0),v(12*dir,1,0))
            assert(p.Status==Enum.PathStatus.Success and p:CheckOcclusionAsync(1)==-1)
            local z=0
            for _,wp in p:GetWaypoints() do z=math.max(z,math.abs(wp.Position.Z)) end
            return z
        end
        for _,dir in {-1,1} do
            assert(route(1000,dir)>=4,"crossed expensive zone")
            assert(route(1,dir)==0,"detoured around neutral zone")
        end
        zone.Position=v(.5,12,0)
        assert(route(1000,1)==0,"detoured around overhead zone")
        zone.Position=v(.5,2,0)
        zone.Size=v(.06,4,40)
        assert(route(1000,1)==0,"finite cost blocked the only route")
    "#).exec()
}

#[test]
fn thin_expensive_floor_affects_search_and_smoothing_without_blocking() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v=Vector3.new
        local floor=Instance.new("Part",workspace)
        floor.Anchored,floor.Size,floor.Position=true,v(48,1,32),v(0,-.5,0)
        local strip=Instance.new("Part",workspace)
        strip.Anchored,strip.Size,strip.Position=true,v(.06,1,8),v(.37,-.5,0)
        strip.Material=Enum.Material.Ice
        local function route(cost)
            local p=game:GetService("PathfindingService"):CreatePath({
                AgentCanJump=false,WaypointSpacing=math.huge,Costs={Ice=cost}
            })
            p:ComputeAsync(v(-16,1,0),v(16,1,0))
            assert(p.Status==Enum.PathStatus.Success and p:CheckOcclusionAsync(1)==-1)
            local z=0
            for _,wp in p:GetWaypoints() do z=math.max(z,math.abs(wp.Position.Z)) end
            return z
        end
        assert(route(1000)>=4,"ignored narrow expensive floor")
        assert(route(1)==0,"neutral floor added a detour")
        strip.Size=v(.06,1,40)
        assert(route(1000)==0,"finite cost made a necessary crossing impassable")
    "#).exec()
}

#[test]
fn thin_hull_materials_affect_new_and_existing_routes() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v=Vector3.new
        local floor=Instance.new("Part",workspace)
        floor.Anchored,floor.Size,floor.Position=true,v(64,1,20),v(0,-.5,0)
        local function route(cost)
            local path=game:GetService("PathfindingService"):CreatePath({
                AgentCanJump=false,WaypointSpacing=math.huge,Costs={Ice=cost}
            })
            path:ComputeAsync(v(-20,1,0),v(20,1,0))
            return path
        end
        local path=route(math.huge)
        assert(#path:GetWaypoints()==2)
        local source=Instance.new("Part")
        source.Size=v(.06,1,40)
        local strip=game:GetService("GeometryService"):BakeToMeshAsync(source,{
            CollisionFidelity=Enum.CollisionFidelity.Hull
        })
        strip.Anchored,strip.Material=true,Enum.Material.Ice
        strip.Position=v(.37,-.5,0)
        strip.Parent=workspace
        assert(path:CheckOcclusionAsync(1)==2,"missed mesh strip")
        assert(route(math.huge).Status==Enum.PathStatus.NoPath,"crossed forbidden mesh")
        assert(route(1).Status==Enum.PathStatus.Success,"neutral mesh")
        strip.Position=v(.37,-2,0)
        assert(path:CheckOcclusionAsync(1)==-1,"buried mesh")
        strip.Size=v(.06,1,8)
        strip.Position=v(.37,-.5,0)
        local detour=route(1000)
        assert(detour.Status==Enum.PathStatus.Success and #detour:GetWaypoints()>2,"no detour")
    "#).exec()
}

#[test]
fn curved_material_crossings_track_caps_sides_and_elevation() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v=Vector3.new
        local floor=Instance.new("Part",workspace)
        floor.Anchored,floor.Size,floor.Position=true,v(60,1,20),v(0,-.5,0)
        local function route()
            local path=game:GetService("PathfindingService"):CreatePath({
                AgentCanJump=false,WaypointSpacing=math.huge,Costs={Ice=math.huge}
            })
            path:ComputeAsync(v(-20,1,0),v(20,1,0))
            return path
        end
        local path=route()
        assert(#path:GetWaypoints()==2)
        local strip=Instance.new("Part",workspace)
        strip.Anchored,strip.Material=true,Enum.Material.Ice
        for _,mode in {"ball","side","cap","tilted"} do
            strip.Shape=if mode=="ball" then Enum.PartType.Ball else Enum.PartType.Cylinder
            strip.Size=if mode=="side" then v(40,.08,.08) else v(.08,.08,.08)
            local rot=if mode=="side" then CFrame.Angles(0,math.pi/2,0)
                else CFrame.Angles(0,0,if mode=="tilted" then .6 else math.pi/2)
            local function check(x,y,z,expected)
                strip.CFrame=CFrame.new(x,y,z)*rot
                assert(path:CheckOcclusionAsync(1)==expected,mode.." at "..tostring(strip.Position))
            end
            check(.37,-1,0,-1)
            check(.37,0,0,2)
            if mode=="side" then assert(route().Status==Enum.PathStatus.NoPath,"crossed cylinder") end
            check(-.37,0,0,2)
            check(-.37,0,22,-1)
        end
    "#).exec()
}

#[test]
fn thin_sloped_materials_block_walks_between_samples() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v=Vector3.new
        local floor=Instance.new("Part",workspace)
        floor.Anchored,floor.Size,floor.Position=true,v(60,1,20),v(0,-.5,0)
        local function route()
            local path=game:GetService("PathfindingService"):CreatePath({
                AgentCanJump=false,WaypointSpacing=math.huge,Costs={Ice=math.huge}
            })
            path:ComputeAsync(v(-20,1,0),v(20,1,0))
            return path
        end
        local path=route()
        assert(#path:GetWaypoints()==2)
        for _,class in {"Part","WedgePart","CornerWedgePart"} do
            local strip=Instance.new(class,workspace)
            strip.Anchored,strip.Size=true,v(.06,.1,40)
            strip.Material=Enum.Material.Ice
            local tilt=if class=="Part" then .1 else 0
            local function place(y)
                strip.CFrame=CFrame.new(.37,y,0)*CFrame.Angles(0,0,tilt)
            end
            place(-1)
            assert(path:CheckOcclusionAsync(1)==-1,class.." buried")
            place(0)
            assert(path:CheckOcclusionAsync(1)==2,class.." missed")
            assert(route().Status==Enum.PathStatus.NoPath,class.." walked across")
            strip:Destroy()
            assert(path:CheckOcclusionAsync(1)==-1)
        end
    "#).exec()
}

#[test]
fn thin_material_barrier_blocks_existing_and_new_walk_segments() -> mlua::Result<()> {
    let (lua, world, sched) = setup();
    let step = || -> mlua::Result<()> {
        for _ in 0..3 {
            super::pathfinding::refresh(&lua, &world, 0.12)?;
            let r = scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(50));
            assert!(r.errors.is_empty(), "{:?}", r.errors);
        }
        Ok(())
    };
    lua.load(r#"
        local v = Vector3.new
        local base = Instance.new("Part",workspace)
        base.Anchored,base.Size,base.Position = true,v(80,1,24),v(0,-.5,0)
        strip = Instance.new("Part",workspace)
        strip.Anchored,strip.Size = true,v(.06,1,40)
        strip.Position = v(.37,-.5,0)
        function route()
            local p = game:GetService("PathfindingService"):CreatePath({
                AgentCanJump=false, WaypointSpacing=math.huge, Costs={Ice=math.huge}
            })
            p:ComputeAsync(v(-20,2,0),v(20,2,0))
            return p
        end
        p,events = route(),{}
        assert(#p:GetWaypoints()==2)
        p.Blocked:Connect(function(i) table.insert(events,"+"..i) end)
        p.Unblocked:Connect(function(i) table.insert(events,"-"..i) end)
    "#).exec()?;
    step()?;
    lua.load("strip.Material=Enum.Material.Ice").exec()?;
    step()?;
    lua.load(r#"
        assert(table.concat(events)=="+2","expected blockage: "..table.concat(events))
        assert(p:CheckOcclusionAsync(1)==2)
        assert(route().Status==Enum.PathStatus.NoPath)
        strip.Material=Enum.Material.Plastic
    "#).exec()?;
    step()?;
    lua.load(r#"
        assert(table.concat(events)=="+2-2",table.concat(events))
        assert(p:CheckOcclusionAsync(1)==-1)
        assert(route().Status==Enum.PathStatus.Success)
        strip.CFrame = CFrame.new(.37,-.5,0)*CFrame.Angles(0,.31,0)
        strip.Material = Enum.Material.Ice
        assert(p:CheckOcclusionAsync(1)==2)
        assert(route().Status==Enum.PathStatus.NoPath)
        strip.Position = Vector3.new(.37,-4,0)
        assert(p:CheckOcclusionAsync(1)==-1)
        assert(route().Status==Enum.PathStatus.Success)
    "#).exec()
}

#[test]
fn forbidden_mesh_strip_checks_both_triangle_windings() -> mlua::Result<()> {
    let (lua, _world, _sched) = navigation_snapshot(false,vec![
        json!({"id":"game","class_name":"DataModel","name":"game","parent":null}),
        json!({"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"}),
        json!({
        "id":"land","class_name":"Terrain","name":"Terrain","parent":"ws",
        "properties":{"CollisionGeometry":{"kind":"triangle_mesh","material":896,
            "vertices":[[0.34,0,-20],[0.4,0,-20],[0.4,0,20],[0.34,0,20]],
            "triangles":[[0,1,2],[3,2,0]]}}
    })]);
    lua.load(r#"
        local v=Vector3.new
        local base=Instance.new("Part",workspace)
        base.Anchored,base.Size,base.Position = true,v(80,1,24),v(0,-.5,0)
        local p = game:GetService("PathfindingService"):CreatePath({
            AgentCanJump=false,WaypointSpacing=math.huge,Costs={Ice=math.huge}
        })
        p:ComputeAsync(v(-20,2,0),v(20,2,0))
        assert(#p:GetWaypoints()==2)
        workspace.Terrain:SetMaterialSlot(8,Enum.Material.Ice,"",Color3.new())
        assert(p:CheckOcclusionAsync(1)==2)
        p:ComputeAsync(v(20,2,0),v(-20,2,0))
        assert(p.Status==Enum.PathStatus.NoPath)
    "#).exec()
}

#[test]
fn stacked_routes_keep_upper_storeys_above_duplicate_surfaces() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v = Vector3.new
        local function floor(y)
            local p = Instance.new("Part",workspace)
            p.Anchored = true
            p.Size = v(80,1,24)
            p.Position = v(0,y-.5,0)
        end
        local function cross(y)
            local p = game:GetService("PathfindingService"):CreatePath({AgentCanJump=false})
            p:ComputeAsync(v(-20,y+2,0),v(20,y+2,0))
            assert(p.Status==Enum.PathStatus.Success,"floor "..y.." "..tostring(p.Status))
            for _,wp in p:GetWaypoints() do
                assert(math.abs(wp.Position.Y-y)<.02,tostring(wp.Position))
            end
            assert(p:CheckOcclusionAsync(1)==-1)
        end
        for level=0,7 do floor(8*level) end
        cross(56)
        cross(32)
        cross(0)
        for i=1,32 do floor(0) end
        cross(56)
        cross(8)
    "#).exec()
}

#[test]
fn stacked_endpoints_do_not_snap_through_a_forbidden_floor() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(r#"
        local v,m = Vector3.new,Enum.Material
        local function floor(top)
            local p = Instance.new("Part",workspace)
            p.Anchored = true
            p.Size = v(80,1,24)
            p.Position = v(0,top-.5,0)
            return p
        end
        local base,deck = floor(0),floor(7)
        local function route(y,expected)
            local path = game:GetService("PathfindingService"):CreatePath({
                AgentCanJump=false, Costs={Grass=math.huge,Danger=math.huge}
            })
            path:ComputeAsync(v(-20,y,0),v(20,y,0))
            if not expected then
                assert(path.Status == Enum.PathStatus.NoPath, tostring(path.Status))
                return
            end
            assert(path.Status == Enum.PathStatus.Success, tostring(path.Status))
            for _,wp in path:GetWaypoints() do
                assert(math.abs(wp.Position.Y-expected)<.02, tostring(wp.Position))
            end
        end
        route(7,7)
        route(2,0)
        route(6,0)
        deck.Material = m.Grass
        route(9,nil)
        route(2,0)
        deck.Material = m.Plastic
        local zone = floor(10)
        zone.CanCollide = false
        local mod = Instance.new("PathfindingModifier",zone)
        mod.Label = "Danger"
        route(9,nil)
        route(2,0)
        -- Only one endpoint is forbidden. Neither direction may silently
        -- move that endpoint to the lower storey or outside the zone.
        zone.Size = v(8,1,8)
        zone.Position = v(20,9.5,0)
        for _,x in {-20,20} do
            local p = game:GetService("PathfindingService"):CreatePath({Costs={Danger=math.huge}})
            p:ComputeAsync(v(x,9,0),v(-x,9,0))
            assert(p.Status == Enum.PathStatus.NoPath, tostring(p.Status))
            assert(#p:GetWaypoints() == 0)
        end
        zone:Destroy()
        route(9,7)
    "#).exec()
}

#[test]
fn endpoints_snap_to_walkable_ground_and_characters_never_block_like_roblox() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(
        r#"
        local pfs = game:GetService("PathfindingService")
        local function part(size, pos, parent)
            local p = Instance.new("Part")
            p.Anchored = true
            p.Size = size
            p.Position = pos
            p.Parent = parent or workspace
            return p
        end
        part(Vector3.new(240, 1, 240), Vector3.new(0, -0.5, 0)) -- top at y = 0, edges at +-120
        local function run(from, to)
            local path = pfs:CreatePath({ AgentCanJump = true })
            path:ComputeAsync(from, to)
            local w = path:GetWaypoints()
            return path.Status, w[1] and w[1].Position, w[#w] and w[#w].Position
        end
        local function near(v, x, y, z, tol)
            tol = tol or 0.05
            return v ~= nil and math.abs(v.X - x) <= tol and math.abs(v.Y - y) <= tol and math.abs(v.Z - z) <= tol
        end
        local S = Enum.PathStatus

        -- A character: the path from its HumanoidRootPart starts on the floor
        -- under it (Roblox: Success, first waypoint (0, 0, 0)).
        local rig = Instance.new("Model")
        rig.Name = "Rig"
        local root = part(Vector3.new(2, 2, 1), Vector3.new(0, 3, 0), rig)
        root.Name = "HumanoidRootPart"
        part(Vector3.new(2, 2, 1), Vector3.new(0, 3, 0), rig).Name = "Torso"
        part(Vector3.new(1, 2, 1), Vector3.new(-0.5, 1, 0), rig).Name = "Left Leg"
        part(Vector3.new(1, 2, 1), Vector3.new(0.5, 1, 0), rig).Name = "Right Leg"
        part(Vector3.new(2, 1, 1), Vector3.new(0, 4.5, 0), rig).Name = "Head"
        Instance.new("Humanoid").Parent = rig
        rig.PrimaryPart = root
        rig.Parent = workspace
        local st, a, b = run(root.Position, Vector3.new(40, 3, 40))
        assert(st == S.Success, "from a HumanoidRootPart: " .. tostring(st))
        assert(near(a, 0, 0, 0) and near(b, 40, 0, 40), "from a HumanoidRootPart: " .. tostring(a) .. " " .. tostring(b))
        st, a, b = run(Vector3.new(40, 3, 40), root.Position)
        assert(st == S.Success and near(b, 0, 0, 0), "to a HumanoidRootPart: " .. tostring(st) .. " " .. tostring(b))
        rig:Destroy()

        -- A wall inside a model with a Humanoid, even nested, doesn't block
        -- (Roblox: a straight 40-stud path); the same wall alone does.
        local npc = Instance.new("Model")
        local inner = Instance.new("Model")
        part(Vector3.new(1, 12, 80), Vector3.new(20, 6, 0), inner)
        inner.Parent = npc
        Instance.new("Humanoid").Parent = npc
        npc.Parent = workspace
        local path = pfs:CreatePath({ AgentCanJump = true })
        path:ComputeAsync(Vector3.new(0, 3, 0), Vector3.new(40, 3, 0))
        assert(path.Status == S.Success and #path:GetWaypoints() == 11, "through a character's wall: " .. tostring(path.Status) .. " " .. #path:GetWaypoints())
        npc:Destroy()
        local wall = part(Vector3.new(1, 12, 80), Vector3.new(20, 6, 0))
        path:ComputeAsync(Vector3.new(0, 3, 0), Vector3.new(40, 3, 0))
        assert(path.Status == S.Success and #path:GetWaypoints() > 11, "around a plain wall: " .. tostring(path.Status) .. " " .. #path:GetWaypoints())
        wall:Destroy()

        -- Start inside a 4-stud cube: on its top (Roblox (0, 4, 0)); goal
        -- inside one: on its top, reached by a jump (Roblox (40, 4, 40)).
        local box = part(Vector3.new(4, 4, 4), Vector3.new(0, 2, 0))
        st, a = run(Vector3.new(0, 3, 0), Vector3.new(40, 3, 40))
        assert(st == S.Success and near(a, 0, 4, 0), "start in a 4-stud cube: " .. tostring(st) .. " " .. tostring(a))
        box.Position = Vector3.new(40, 2, 40)
        st, a, b = run(Vector3.new(0, 3, 0), Vector3.new(40, 2, 40))
        assert(st == S.Success and near(b, 40, 4, 40), "goal in a 4-stud cube: " .. tostring(st) .. " " .. tostring(b))
        box:Destroy()

        -- Goal inside an 8-stud cube: its top is out of jumping reach, so
        -- NoPath (Roblox: NoPath for goals at y = 1, 4 and 7).
        box = part(Vector3.new(8, 8, 8), Vector3.new(40, 4, 40))
        for _, y in { 1, 4, 7 } do
            st = run(Vector3.new(0, 3, 0), Vector3.new(40, y, 40))
            assert(st == S.NoPath, "goal in an 8-stud cube at y=" .. y .. ": " .. tostring(st))
        end
        box:Destroy()

        -- A 20-stud cube: from 17 studs under its top the start goes onto
        -- the top (Roblox (0, 20, 0)); a goal 18 under it goes to the floor
        -- beside it (Roblox (30, 0, 40), at the face; Rove's standing spot
        -- keeps the agent's radius from the face).
        box = part(Vector3.new(20, 20, 20), Vector3.new(0, 10, 0))
        st, a = run(Vector3.new(0, 3, 0), Vector3.new(40, 3, 40))
        assert(st == S.Success and near(a, 0, 20, 0), "start in a 20-stud cube: " .. tostring(st) .. " " .. tostring(a))
        box.Position = Vector3.new(40, 10, 40)
        st, a, b = run(Vector3.new(0, 3, 0), Vector3.new(40, 2, 40))
        assert(st == S.Success and b and b.Y < 0.05 and b.X > 27.5 and b.X <= 30.05 and math.abs(b.Z - 40) < 0.05,
            "goal low in a 20-stud cube: " .. tostring(st) .. " " .. tostring(b))
        st = run(Vector3.new(0, 3, 0), Vector3.new(40, 10, 40))
        assert(st == S.NoPath, "goal in the middle of a 20-stud cube: " .. tostring(st))
        box:Destroy()

        -- In the air or past the floor's edge: ground within 64 studs on
        -- each axis (Roblox: Success at 63, NoPath at 66).
        st, a = run(Vector3.new(0, 63, 0), Vector3.new(40, 3, 40))
        assert(st == S.Success and near(a, 0, 0, 0), "63 above: " .. tostring(st) .. " " .. tostring(a))
        st = run(Vector3.new(0, 66, 0), Vector3.new(40, 3, 40))
        assert(st == S.NoPath, "66 above: " .. tostring(st))
        st, a = run(Vector3.new(0, -5, 0), Vector3.new(40, 3, 40))
        assert(st == S.Success and near(a, 0, 0, 0), "under the floor: " .. tostring(st) .. " " .. tostring(a))
        st, a, b = run(Vector3.new(40, 3, 40), Vector3.new(180, 3, 0))
        assert(st == S.Success and b and b.X > 115 and b.X <= 120.05 and math.abs(b.Y) < 0.05, "60 past the edge: " .. tostring(st) .. " " .. tostring(b))
        st = run(Vector3.new(40, 3, 40), Vector3.new(190, 3, 0))
        assert(st == S.NoPath, "70 past the edge: " .. tostring(st))
        "#,
    )
    .exec()
}

/// A wall turned 90 degrees about Y, received the way Roblox sends it: a
/// rotation id (32: right axis toward Front, up axis Top) instead of nine
/// numbers. Raycasts and paths must see it along X, as `wall.CFrame` reads.
fn turned_wall_world(projected: bool) -> (Lua, WorldRef, Rc<RefCell<Scheduler>>) {
    let part = |id: &str, size: [f64; 3], position: [f64; 3], rotation_id: u64| {
        json!({"id": id, "class_name": "Part", "name": id, "parent": "ws", "properties": {
            "Size": {"$vector3": size},
            "CFrame": {"$cframe": {"position": position, "rotation_id": rotation_id}},
            "Anchored": true, "CanCollide": true
        }, "received_creation_complete": true})
    };
    let nodes = vec![
        json!({"id": "game", "class_name": "DataModel", "name": "game", "parent": null}),
        json!({"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {}}),
        part("Floor", [120.0, 1.0, 120.0], [0.0, -0.5, 0.0], 2),
        // Size 2 x 12 x 40 turned 90 degrees: x in [-20, 20], z in [-1, 1].
        part("Wall", [2.0, 12.0, 40.0], [0.0, 6.0, 0.0], 32),
    ];
    navigation_snapshot(projected, nodes)
}

fn navigation_snapshot(projected: bool, nodes: Vec<serde_json::Value>) -> (Lua, WorldRef, Rc<RefCell<Scheduler>>) {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let world = if projected {
        let store = WorldStore::from_snapshot(&json!({"version": 1, "sequence": 1, "nodes": nodes})).unwrap();
        let schema = Schema { version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![], events: vec![],
            strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0 };
        let mut roots = std::collections::HashMap::new();
        roots.insert("ws".into(), ("Workspace".into(), "game".into()));
        let view = SharedWorldView::projected(store.view(), ProjectionContext::new(&schema, roots).unwrap());
        let snapshot = json!({"version": 1, "sequence": 1, "services": {"Workspace": "ws"}, "nodes": []});
        World::from_snapshot(&snapshot, Some(&view)).unwrap()
    } else {
        World::from_snapshot(&json!({"version": 1, "sequence": 1, "services": {"Workspace": "ws"}, "nodes": nodes}), None).unwrap()
    };
    let world = Rc::new(RefCell::new(world));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched).unwrap();
    install_bindings(&lua, &world).unwrap();
    (lua, world, sched)
}

#[test]
fn raycasts_and_paths_see_parts_turned_by_a_received_rotation_id() -> mlua::Result<()> {
    for projected in [true, false] {
        let (lua, _world, _sched) = turned_wall_world(projected);
        lua.load(
            r#"
            local function len(path)
                local w, total = path:GetWaypoints(), 0
                for i = 2, #w do total += (w[i].Position - w[i - 1].Position).Magnitude end
                return total
            end
            -- The rays touch only the wall's and floor's geometry, never their
            -- Lua properties, so a projected world keeps them unmaterialized.
            local top = workspace:Raycast(Vector3.new(-10, 20, 0), Vector3.new(0, -30, 0))
            assert(top and math.abs(top.Position.Y - 12) < 1e-3, "ray onto the turned wall: " .. tostring(top and top.Position))
            local beside = workspace:Raycast(Vector3.new(0, 20, 10), Vector3.new(0, -30, 0))
            assert(beside and math.abs(beside.Position.Y) < 1e-3, "ray beside the turned wall: " .. tostring(beside and beside.Position))
            local pfs = game:GetService("PathfindingService")
            local along = pfs:CreatePath({ AgentCanJump = false })
            along:ComputeAsync(Vector3.new(-10, 3, -6), Vector3.new(10, 3, -6))
            assert(along.Status == Enum.PathStatus.Success and len(along) < 20.5, "along the wall: " .. tostring(along.Status) .. " " .. len(along))
            local across = pfs:CreatePath({ AgentCanJump = false })
            across:ComputeAsync(Vector3.new(-10, 3, -6), Vector3.new(-10, 3, 6))
            assert(across.Status == Enum.PathStatus.Success and len(across) > 20, "around the wall's end: " .. tostring(across.Status) .. " " .. len(across))
            -- And the wall reads back turned.
            local wall = workspace.Wall
            assert((wall.CFrame.RightVector - Vector3.new(0, 0, -1)).Magnitude < 1e-5, tostring(wall.CFrame.RightVector))
            "#,
        )
        .exec()
        .map_err(|e| mlua::Error::RuntimeError(format!("projected={projected}: {e}")))?;
    }
    Ok(())
}

/// A server-made WeldConstraint replicates its parts as Part0Internal and
/// Part1Internal (weird strict dad's doors: the leaf is welded that way to an
/// anchored hinge); Part0, Part1 and the assembly read them.
#[test]
fn received_weld_constraint_parts_read_back_and_join_the_assembly() -> mlua::Result<()> {
    let part = |id: &str, position: [f64; 3], anchored: bool| {
        json!({"id": id, "class_name": "Part", "name": id, "parent": "ws", "properties": {
            "Size": {"$vector3": [1.0, 8.0, 1.0]},
            "CFrame": {"$cframe": {"position": position, "rotation_id": 2}},
            "Anchored": anchored, "CanCollide": true
        }, "received_creation_complete": true})
    };
    let snapshot = json!({"version": 1, "sequence": 1, "services": {"Workspace": "ws"}, "nodes": [
        {"id": "game", "class_name": "DataModel", "name": "game", "parent": null},
        {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {}},
        part("Hinge", [0.0, 5.0, 0.0], true),
        part("Leaf", [3.0, 5.0, 0.0], false),
        {"id": "weld", "class_name": "WeldConstraint", "name": "WeldConstraint", "parent": "Leaf", "properties": {
            "Part0Internal": {"$ref": "Hinge"}, "Part1Internal": {"$ref": "Leaf"}, "Enabled": true
        }, "received_creation_complete": true}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched)?;
    install_bindings(&lua, &world)?;
    lua.load(
        r#"
        local weld = workspace.Leaf.WeldConstraint
        assert(weld.Part0 == workspace.Hinge and weld.Part1 == workspace.Leaf, tostring(weld.Part0) .. " " .. tostring(weld.Part1))
        assert(workspace.Leaf.AssemblyRootPart == workspace.Hinge, tostring(workspace.Leaf.AssemblyRootPart))
        "#,
    )
    .exec()
}

#[test]
fn received_conveyor_member_reads_anchored_root_motion_before_first_step() -> mlua::Result<()> {
    let part = |name: &str, x: i32, anchored: bool| json!({
        "id":name,"name":name,"class_name":"Part","parent":"ws","received_creation_complete":true,
        "properties":{"Anchored":anchored,"Massless":false,"RootPriority":0,
            "Size":{"$vector3":[2,2,2]},"CFrame":{"$cframe":{"position":[x,4,0],"rotation_id":2}}}
    });
    let mut pin = part("Pin",0,true);
    pin["properties"]["AssemblyLinearVelocity"] = json!({"$vector3":[5,0,0]});
    pin["properties"]["AssemblyAngularVelocity"] = json!({"$vector3":[0,2,0]});
    let snapshot = json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
        pin,part("Pad",3,false),
        {"id":"link","name":"Link","class_name":"WeldConstraint","parent":"Pin","received_creation_complete":true,
            "properties":{"Part0Internal":{"$ref":"Pin"},"Part1Internal":{"$ref":"Pad"},"Enabled":true,
                "CFrame0":{"$cframe":{"position":[3,0,0],"rotation_id":2}}}}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched)?;
    install_bindings(&lua, &world)?;
    lua.load(r#"
        local pin, pad = workspace.Pin, workspace.Pad
        assert(pad.AssemblyRootPart == pin)
        assert(pad.AssemblyLinearVelocity == Vector3.new(5,0,0))
        assert(pad.AssemblyAngularVelocity == Vector3.new(0,2,0))
        assert(pad:GetVelocityAtPosition(pad.Position) == Vector3.new(5,0,-6))
        assert(pad.Velocity == pin:GetVelocityAtPosition(pad.Position))
        pin.Link.Enabled = false
        local ok, speed = pcall(function() return pad.AssemblyLinearVelocity end)
        assert(not ok or speed ~= Vector3.new(5,0,0))
    "#).exec()
}

fn received_free_assembly() -> mlua::Result<(Lua, WorldRef)> {
    let part = |name: &str, x: f64, priority: i32| json!({
        "id":name,"name":name,"class_name":"Part","parent":"ws","received_creation_complete":true,
        "properties":{"Anchored":false,"Massless":false,"RootPriority":priority,
            "Mass":1,"Shape":1,"Material":256,
            "Size":{"$vector3":[2,2,2]},"CFrame":{"$cframe":{"position":[x,4,0],"rotation_id":2}}}
    });
    let weld = |id: &str, a: &str, b: &str, x: f64| json!({
        "id":id,"class_name":"WeldConstraint","parent":a,"received_creation_complete":true,
        "properties":{"Part0Internal":{"$ref":a},"Part1Internal":{"$ref":b},"Enabled":true,
            "CFrame0":{"$cframe":{"position":[x,0,0],"rotation_id":2}}}
    });
    let mut base = part("Base",0.,100);
    base["properties"]["AssemblyLinearVelocity"] = json!({"$vector3":[1,2,3]});
    base["properties"]["AssemblyAngularVelocity"] = json!({"$vector3":[0,1,0]});
    let mut other = part("Other",30.,110);
    other["properties"]["AssemblyLinearVelocity"] = json!({"$vector3":[0,5,0]});
    other["properties"]["AssemblyAngularVelocity"] = json!({"$vector3":[0,0,3]});
    let mut alternate = weld("alternate","Other","Panel",1.);
    alternate["properties"]["Enabled"] = json!(false);
    let snapshot = json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
        part("Panel",2.,0),base,part("Trim",3.,0),other,alternate,
        weld("w1","Panel","Base",-2.),weld("w2","Panel","Trim",1.)
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched)?;
    install_bindings(&lua, &world)?;
    Ok((lua, world))
}

#[test]
fn received_mixed_speed_fields_keep_point_motion_on_the_reporting_part() -> mlua::Result<()> {
    let (lua, world) = received_free_assembly()?;
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":2,"actions":[
            {"kind":"set","sequence":2,"id":"Base","fields":{
                "AssemblyLinearVelocity":{"$vector3":[7,0,0]},"Velocity":{"$vector3":[8,0,0]},
                "AssemblyAngularVelocity":{"$vector3":[0,2,0]},"RotVelocity":{"$vector3":[0,4,0]}}}
        ]
    }), None)?;
    lua.load(r#"
        local root = workspace.Base
        assert(root.Velocity.X == 8 and root.RotVelocity.Y == 4)
        assert(root.AssemblyLinearVelocity.X == 7 and root.AssemblyAngularVelocity.Y == 2)
        for _, part in ipairs({workspace.Panel, workspace.Trim}) do
            assert(part.AssemblyLinearVelocity == root.AssemblyLinearVelocity, tostring(part.AssemblyLinearVelocity))
            assert(part.AssemblyAngularVelocity == root.AssemblyAngularVelocity, tostring(part.AssemblyAngularVelocity))
        end
    "#).exec()
}

#[test]
fn received_legacy_root_speed_survives_weld_refresh() -> mlua::Result<()> {
    let (lua, world) = received_free_assembly()?;
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":2,"actions":[
            {"kind":"set","sequence":2,"id":"Base","fields":{
                "Velocity":{"$vector3":[8,0,0]},"RotVelocity":{"$vector3":[0,4,0]}}}
        ]
    }), None)?;
    let read = || lua.load("local t = workspace.Trim; return t.AssemblyLinearVelocity.X, t.AssemblyAngularVelocity.Y")
        .eval::<(i32, i32)>();
    let root = || lua.load("local t = workspace.Base; return t.AssemblyLinearVelocity.X, t.AssemblyAngularVelocity.Y")
        .eval::<(i32, i32)>();
    assert_eq!(root()?, (8,4));
    assert_eq!(read()?, (8,4));
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":3,"actions":[
            {"kind":"set","sequence":3,"id":"Base","fields":{"RootPriority":101}}
        ]
    }), None)?;
    assert_eq!(read()?, (8,4));
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":4,"actions":[
            {"kind":"set","sequence":4,"id":"Base","fields":{"AssemblyLinearVelocity":{"$vector3":[7,0,0]}}}
        ]
    }), None)?;
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":5,"actions":[
            {"kind":"set","sequence":5,"id":"Base","fields":{"RootPriority":102}}
        ]
    }), None)?;
    assert_eq!(read()?, (7,4));
    assert_eq!(root()?, (7,4));
    lua.load(r#"
        local t = workspace.Base
        assert((t.Velocity - t:GetVelocityAtPosition(t.Position)).Magnitude < 1e-5, tostring(t.Velocity))
    "#).exec()?;
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":6,"actions":[
            {"kind":"set","sequence":6,"id":"Base","fields":{"AssemblyAngularVelocity":{"$vector3":[0,0,0]}}}
        ]
    }), None)?;
    lua.load(r#"
        local t = workspace.Base
        assert(t.RotVelocity == Vector3.zero)
        assert(t.Velocity == Vector3.new(7,0,0))
    "#).exec()?;
    Ok(())
}

#[test]
fn received_late_weld_endpoint_refreshes_existing_branch() -> mlua::Result<()> {
    let (lua, world) = received_free_assembly()?;
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":3,"actions":[
            {"kind":"set","sequence":2,"id":"w1","fields":{"Part1Internal":{"$ref":"late"}}},
            {"kind":"set","sequence":3,"id":"Panel","fields":{
                "AssemblyLinearVelocity":{"$vector3":[9,0,0]},"AssemblyAngularVelocity":{"$vector3":[0,3,0]}}}
        ]
    }), None)?;
    lua.load("assert(workspace.Trim.AssemblyLinearVelocity.X == 9)").exec()?;
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":4,"actions":[
            {"kind":"create","sequence":4,"node":{"id":"late","name":"Late","class_name":"Part",
                "parent":"ws","received_creation_complete":true,"properties":{
                    "Anchored":false,"Massless":false,"RootPriority":100,"Mass":1,"Shape":1,"Material":256,
                    "Size":{"$vector3":[2,2,2]},"CFrame":{"$cframe":{"position":[0,4,0],"rotation_id":2}},
                    "AssemblyLinearVelocity":{"$vector3":[7,0,0]},"AssemblyAngularVelocity":{"$vector3":[0,2,0]}}}}
        ]
    }), None)?;
    lua.load(r#"
        assert(workspace.Trim.AssemblyRootPart == workspace.Late)
        assert(workspace.Trim.AssemblyLinearVelocity.X == 7)
        assert(workspace.Trim.AssemblyAngularVelocity.Y == 2)
    "#).exec()
}

#[test]
fn received_socket_moves_refresh_inherited_motion() -> mlua::Result<()> {
    let (lua, world) = received_free_assembly()?;
    let socket = |id: &str, parent: &str| json!({
        "id":id,"class_name":"Attachment","parent":parent,"received_creation_complete":true,
        "properties":{"CFrame":{"$cframe":{"position":[0,0,0],"rotation_id":2}}}
    });
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":7,"actions":[
            {"kind":"set","sequence":2,"id":"w1","fields":{"Enabled":false}},
            {"kind":"create","sequence":3,"node":socket("a","Base")},
            {"kind":"create","sequence":4,"node":socket("b","Panel")},
            {"kind":"create","sequence":5,"node":{"id":"link","class_name":"RigidConstraint",
                "parent":"ws","received_creation_complete":true,"properties":{
                    "Attachment0":{"$ref":"a"},"Attachment1":{"$ref":"b"},"Enabled":true}}},
            {"kind":"set","sequence":6,"id":"Panel","fields":{
                "AssemblyLinearVelocity":{"$vector3":[9,0,0]},"AssemblyAngularVelocity":{"$vector3":[0,3,0]}}},
            {"kind":"set","sequence":7,"id":"Base","fields":{
                "AssemblyLinearVelocity":{"$vector3":[6,0,0]},"AssemblyAngularVelocity":{"$vector3":[0,2,0]}}}
        ]
    }), None)?;
    lua.load("assert(workspace.Trim.AssemblyRootPart == workspace.Base and workspace.Trim.AssemblyLinearVelocity.X == 6)").exec()?;
    for (edit, root, motion) in [
        (json!({"kind":"set","sequence":8,"id":"a","fields":{"Parent":{"$ref":"Other"}}}), "Other", (0,5,0,3)),
        (json!({"kind":"destroy","sequence":9,"id":"a"}), "Panel", (9,0,3,0)),
        (json!({"kind":"set","sequence":10,"id":"link","fields":{"Attachment0":{"$ref":"late"}}}), "Panel", (9,0,3,0)),
        (json!({"kind":"create","sequence":11,"node":socket("late","Base")}), "Base", (6,0,2,0)),
    ] {
        super::world::apply_delta_with_lua(&lua, &world, &json!({
            "version":1,"delta":true,"sequence":edit["sequence"],"actions":[edit]
        }), None)?;
        assert_eq!(lua.load("return workspace.Trim.AssemblyRootPart.Name").eval::<String>()?, root);
        assert_eq!(lua.load("local t = workspace.Trim; local v, w = t.AssemblyLinearVelocity, t.AssemblyAngularVelocity; return v.X, v.Y, w.Y, w.Z")
            .eval::<(i32,i32,i32,i32)>()?, motion, "{edit}");
    }
    // A replacement can change the offset even if both endpoint IDs survive.
    let mut shifted = socket("late", "Base");
    shifted["properties"]["CFrame"]["$cframe"]["position"] = json!([5,0,0]);
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":12,"actions":[
            {"kind":"create","sequence":12,"node":shifted}
        ]
    }), None)?;
    assert_eq!(lua.load("return workspace.Panel.Position.X - workspace.Base.Position.X").eval::<f64>()?, 5.);
    // Replacing the other endpoint leaves Panel outside the new constraint.
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":13,"actions":[
            {"kind":"create","sequence":13,"node":socket("b","Other")}
        ]
    }), None)?;
    lua.load(r#"
        assert(workspace.Trim.AssemblyRootPart == workspace.Panel)
        assert(workspace.Trim.AssemblyLinearVelocity.X == 9)
        assert(workspace.Trim.AssemblyAngularVelocity.Y == 3)
    "#).exec()?;
    Ok(())
}

#[test]
fn received_weld_container_moves_refresh_both_sides_of_the_split() -> mlua::Result<()> {
    let (lua, world) = received_free_assembly()?;
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":5,"actions":[
            {"kind":"create","sequence":2,"node":{"id":"links","class_name":"Folder","parent":"ws"}},
            {"kind":"set","sequence":3,"id":"w1","fields":{"Parent":{"$ref":"links"}}},
            {"kind":"set","sequence":4,"id":"Panel","fields":{
                "AssemblyLinearVelocity":{"$vector3":[9,0,0]},"AssemblyAngularVelocity":{"$vector3":[0,3,0]}}},
            {"kind":"set","sequence":5,"id":"Base","fields":{
                "AssemblyLinearVelocity":{"$vector3":[6,0,0]},"AssemblyAngularVelocity":{"$vector3":[0,2,0]}}}
        ]
    }), None)?;
    lua.load("assert(workspace.Trim.AssemblyLinearVelocity.X==6)").exec()?;
    for (edit, root, speed, spin) in [
        (json!({"kind":"set","sequence":6,"id":"links","fields":{"Parent":null}}), "Panel",9,3),
        (json!({"kind":"set","sequence":7,"id":"links","fields":{"Parent":{"$ref":"ws"}}}), "Base",6,2),
        (json!({"kind":"destroy","sequence":8,"id":"links"}), "Panel",9,3),
    ] {
        super::world::apply_delta_with_lua(&lua,&world,&json!({
            "version":1,"delta":true,"sequence":edit["sequence"],"actions":[edit]
        }),None)?;
        assert_eq!(lua.load("return workspace.Trim.AssemblyRootPart.Name").eval::<String>()?, root, "{edit}");
        assert_eq!(lua.load("return workspace.Trim.AssemblyLinearVelocity.X").eval::<i32>()?,speed,"{edit}");
        assert_eq!(lua.load("return workspace.Trim.AssemblyAngularVelocity.Y").eval::<i32>()?,spin,"{edit}");
    }
    Ok(())
}

#[test]
fn received_split_refreshes_inferred_speed_on_the_detached_branch() -> mlua::Result<()> {
    for edit in [
        json!({"kind":"set","sequence":4,"id":"w1","fields":{"Enabled":false}}),
        json!({"kind":"destroy","sequence":4,"id":"w1"}),
        json!({"kind":"set","sequence":4,"id":"w1","fields":{"Part0Internal":{"$ref":"Other"}}}),
    ] {
        let (lua, world) = received_free_assembly()?;
        super::world::apply_delta_with_lua(&lua, &world, &json!({
            "version":1,"delta":true,"sequence":3,"actions":[
                {"kind":"set","sequence":2,"id":"Panel","fields":{
                    "AssemblyLinearVelocity":{"$vector3":[9,0,0]},"AssemblyAngularVelocity":{"$vector3":[0,3,0]}}},
                {"kind":"set","sequence":3,"id":"Base","fields":{
                    "AssemblyLinearVelocity":{"$vector3":[6,0,0]},"AssemblyAngularVelocity":{"$vector3":[0,2,0]}}}
            ]
        }), None)?;
        lua.load("assert(workspace.Trim.AssemblyLinearVelocity.X==6 and workspace.Trim.AssemblyAngularVelocity.Y==2)").exec()?;
        super::world::apply_delta_with_lua(&lua,&world,&json!({
            "version":1,"delta":true,"sequence":4,"actions":[edit]
        }),None)?;
        assert_eq!(lua.load("return workspace.Trim.AssemblyRootPart.Name").eval::<String>()?, "Panel", "{edit}");
        assert_eq!(lua.load("return workspace.Trim.AssemblyLinearVelocity.X").eval::<i32>()?,9,"{edit}");
        assert_eq!(lua.load("return workspace.Trim.AssemblyAngularVelocity.Y").eval::<i32>()?,3,"{edit}");
        lua.load("assert(workspace.Base.AssemblyLinearVelocity.X==6)").exec()?;
    }
    Ok(())
}

#[test]
fn received_root_rank_changes_refresh_inferred_speeds_without_rewelding() -> mlua::Result<()> {
    let (lua, world) = received_free_assembly()?;
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":3,"actions":[
            {"kind":"set","sequence":2,"id":"Panel","fields":{"AssemblyLinearVelocity":{"$vector3":[9,0,0]}}},
            {"kind":"set","sequence":3,"id":"Base","fields":{"AssemblyLinearVelocity":{"$vector3":[6,0,0]}}}
        ]
    }), None)?;
    lua.load("assert(workspace.Trim.AssemblyLinearVelocity.X==6)").exec()?;
    for (seq, fields, name, speed) in [
        (4,json!({"RootPriority":120}),"Panel",9),
        (5,json!({"Massless":true}),"Base",6),
        (6,json!({"Anchored":true}),"Panel",9),
        (7,json!({"Anchored":false}),"Base",6),
        (8,json!({"Massless":false,"RootPriority":100,"Size":{"$vector3":[3,3,3]}}),"Panel",9),
        (9,json!({"Size":{"$vector3":[1,1,1]}}),"Base",6),
        (10,json!({"Name":"HumanoidRootPart"}),"HumanoidRootPart",9),
        (11,json!({"Name":"Panel"}),"Base",6),
    ] {
        super::world::apply_delta_with_lua(&lua,&world,&json!({
            "version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":"Panel","fields":fields}
            ]
        }),None)?;
        assert_eq!(lua.load("return workspace.Trim.AssemblyRootPart.Name").eval::<String>()?, name);
        assert_eq!(lua.load("return workspace.Trim.AssemblyLinearVelocity.X").eval::<i32>()?,speed,"{fields}");
        lua.load("local p=workspace:FindFirstChild('Panel') or workspace.HumanoidRootPart; assert(p.AssemblyLinearVelocity.X==9 and workspace.Base.AssemblyLinearVelocity.X==6)").exec()?;
    }
    Ok(())
}

#[test]
fn received_free_assembly_follows_only_its_moving_root() -> mlua::Result<()> {
    let (lua, world) = received_free_assembly()?;
    let update = |seq, id: &str, x| super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":seq,"actions":[
            {"kind":"set","sequence":seq,"id":id,"fields":{
                "ReplicationPV":{"$cframe":{"position":[x,4,0],"rotation_id":32,
                    "decoded_velocities":[[4,0,0],[0,2,0]]}}}}
        ]
    }), None);
    lua.load(r#"
        local v=Vector3.new
        assert(workspace.Panel.AssemblyLinearVelocity==v(1,2,3))
        assert(workspace.Trim.AssemblyAngularVelocity==v(0,1,0))
        assert(workspace.Trim.RotVelocity==v(0,1,0))
        assert((workspace.Panel:GetVelocityAtPosition(workspace.Trim.Position)-v(1,2,5/3)).Magnitude<1e-5)
        local weld=workspace.Panel:FindFirstChildOfClass("WeldConstraint")
        weld.Enabled=false
        local ok, speed=pcall(function() return workspace.Trim.AssemblyLinearVelocity end)
        assert(not ok or speed~=v(1,2,3))
        weld.Enabled=true
        assert(workspace.Trim.AssemblyLinearVelocity==v(1,2,3))
    "#).exec()?;
    update(2,"Base",10)?;
    lua.load(r#"
        local v=Vector3.new
        assert(workspace.Panel.AssemblyRootPart==workspace.Base)
        assert(workspace.Panel.Position==v(10,4,-2), tostring(workspace.Panel.Position))
        assert(workspace.Trim.Position==v(10,4,-3), tostring(workspace.Trim.Position))
        for _,p in ipairs({workspace.Base,workspace.Panel,workspace.Trim}) do
            assert(p.AssemblyLinearVelocity==v(4,0,0), p.Name..": "..tostring(p.AssemblyLinearVelocity))
            assert(p.AssemblyAngularVelocity==v(0,2,0), p.Name..": "..tostring(p.AssemblyAngularVelocity))
            local speed=p:GetVelocityAtPosition(workspace.Trim.Position)
            assert((speed-v(4/3,0,0)).Magnitude<1e-5, p.Name..": "..tostring(speed))
            local expected=p:GetVelocityAtPosition(p.Position)
            assert((p.Velocity-expected).Magnitude<1e-5, p.Name..": "..tostring(p.Velocity).." vs "..tostring(expected))
        end
    "#).exec()?;
    update(3,"Trim",20)?;
    lua.load(r#"
        local v=Vector3.new
        assert(workspace.Base.Position==v(10,4,0))
        assert(workspace.Panel.Position==v(10,4,-2))
        assert(workspace.Trim.Position==v(20,4,0))
    "#).exec()?;
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":5,"actions":[
            {"kind":"set","sequence":4,"id":"Panel","fields":{"AssemblyLinearVelocity":{"$vector3":[9,0,0]}}},
            {"kind":"set","sequence":5,"id":"Base","fields":{"AssemblyLinearVelocity":{"$vector3":[6,0,0]}}}
        ]
    }), None)?;
    lua.load(r#"
        local v=Vector3.new
        assert(workspace.Panel.AssemblyLinearVelocity==v(9,0,0))
        assert(workspace.Trim.AssemblyLinearVelocity==v(6,0,0))
        assert(workspace.Trim.Position==v(20,4,0))
        assert(workspace.Panel.AssemblyAngularVelocity==v(0,2,0))
    "#).exec()?;
    update(6,"Base",12)?;
    lua.load(r#"
        assert(workspace.Panel.AssemblyLinearVelocity==Vector3.new(4,0,0))
        assert(workspace.Trim.RotVelocity==Vector3.new(0,2,0))
    "#).exec()?;
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":8,"actions":[
            {"kind":"set","sequence":7,"id":"w1","fields":{"Enabled":false}},
            {"kind":"set","sequence":8,"id":"alternate","fields":{"Enabled":true}}
        ]
    }), None)?;
    lua.load(r#"
        local v=Vector3.new
        assert(workspace.Panel.AssemblyRootPart==workspace.Other)
        assert(workspace.Panel.AssemblyLinearVelocity==v(0,5,0), tostring(workspace.Panel.AssemblyLinearVelocity))
        assert(workspace.Trim.AssemblyAngularVelocity==v(0,0,3))
        assert(workspace.Base.AssemblyLinearVelocity==v(4,0,0))
    "#).exec()?;
    // Reconnect to a pinned conveyor after both members inherited free motion.
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":12,"actions":[
            {"kind":"set","sequence":9,"id":"alternate","fields":{"Enabled":false}},
            {"kind":"set","sequence":10,"id":"Base","fields":{"Anchored":true}},
            {"kind":"set","sequence":11,"id":"Base","fields":{"AssemblyLinearVelocity":{"$vector3":[7,0,0]}}},
            {"kind":"set","sequence":12,"id":"w1","fields":{"Enabled":true}}
        ]
    }), None)?;
    lua.load(r#"
        for _,p in {workspace.Panel,workspace.Trim} do
            assert(p.AssemblyRootPart == workspace.Base)
            assert(p.AssemblyLinearVelocity == Vector3.new(7,0,0), tostring(p.AssemblyLinearVelocity))
            assert(p.AssemblyAngularVelocity == Vector3.new(0,2,0), tostring(p.AssemblyAngularVelocity))
        end
    "#).exec()?;
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":13,"actions":[
            {"kind":"set","sequence":13,"id":"Base","fields":{"AssemblyLinearVelocity":{"$vector3":[8,0,0]}}}
        ]
    }), None)?;
    lua.load(r#"
        assert(workspace.Trim.AssemblyLinearVelocity == Vector3.new(8,0,0))
        assert(workspace.Panel.AssemblyAngularVelocity == Vector3.new(0,2,0))
    "#).exec()?;
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":15,"actions":[
            {"kind":"set","sequence":14,"id":"w1","fields":{"Enabled":false}},
            {"kind":"set","sequence":15,"id":"Base","fields":{"AssemblyLinearVelocity":{"$vector3":[12,0,0]}}}
        ]
    }), None)?;
    lua.load(r#"
        assert(workspace.Trim.AssemblyRootPart ~= workspace.Base)
        assert(workspace.Trim.AssemblyLinearVelocity ~= workspace.Base.AssemblyLinearVelocity)
    "#).exec()
}

#[test]
fn scaled_received_mesh_defaults_match_local_meshes() -> mlua::Result<()> {
    let (lua, world) = received_free_assembly()?;
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":5,"actions":[
            {"kind":"create","sequence":2,"node":{"id":"model","name":"Rig","class_name":"Model",
                "parent":"ws","received_creation_complete":true,"properties":{"PrimaryPart":{"$ref":"Other"}}}},
            {"kind":"set","sequence":3,"id":"Other","fields":{"Parent":{"$ref":"model"}}},
            {"kind":"create","sequence":4,"node":{"id":"head","name":"Head","class_name":"SpecialMesh",
                "parent":"Other","received_creation_complete":true,"properties":{"Offset":{"$vector3":[1,0,0]}}}},
            {"kind":"create","sequence":5,"node":{"id":"file","name":"File","class_name":"SpecialMesh",
                "parent":"Other","received_creation_complete":true,"properties":{"MeshType":5}}}
        ]
    }), None)?;
    lua.load(r#"
        local m = workspace.Rig
        local head, file = m.Other.Head, m.Other.File
        assert(head.MeshType == Enum.MeshType.Head and file.Scale == Vector3.one)
        for _, scale in {2, .5, 1} do
            m:ScaleTo(scale)
            assert(head.Scale == Vector3.one and head.Offset == Vector3.xAxis * scale)
            assert(file.Scale == Vector3.one * scale, tostring(file.Scale))
        end
        file.MeshType = Enum.MeshType.Sphere
        file.Scale = Vector3.new(2, 3, 4)
        m:ScaleTo(2)
        assert(file.Scale == Vector3.new(2, 3, 4))
        file.MeshType = Enum.MeshType.FileMesh
        m:ScaleTo(1)
        assert(file.Scale == Vector3.new(1, 1.5, 2))
        assert(head.Offset == Vector3.xAxis)
    "#).exec()
}

#[test]
fn scaled_weld_spacing_survives_received_hinge_motion() -> mlua::Result<()> {
    let part = |name: &str, x: f64, anchored: bool| json!({
        "id":name,"name":name,"class_name":"Part","parent":"door","received_creation_complete":true,
        "properties":{"Anchored":anchored,"Size":{"$vector3":[1,2,1]},
            "CFrame":{"$cframe":{"position":[x,4,0],"rotation_id":2}}}
    });
    let snapshot = json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
        {"id":"door","class_name":"Model","name":"Door","parent":"ws","received_creation_complete":true,
            "properties":{"PrimaryPart":{"$ref":"Hinge"}}},
        part("Hinge",0.,true), part("Leaf",2.5,false),
        {"id":"link","class_name":"WeldConstraint","name":"Link","parent":"Leaf","received_creation_complete":true,
            "properties":{"Part0Internal":{"$ref":"Hinge"},"Part1Internal":{"$ref":"Leaf"},"Enabled":true,
                "CFrame0":{"$cframe":{"position":[2.5,0,0],"rotation_id":2}}}}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched)?;
    install_bindings(&lua, &world)?;
    for (seq, scale, rotation) in [(2, 2., 32), (3, 0.5, 2), (4, 1., 32)] {
        lua.load(format!("workspace.Door:ScaleTo({scale})")).exec()?;
        if seq == 2 {
            let frame = super::world::get_property(&world, "Leaf", "CFrame")?;
            assert_eq!(frame["$cframe"]["rotation_id"], 2);
            assert_eq!(frame["$cframe"]["position"][0], 5.);
        }
        super::world::apply_delta_with_lua(&lua, &world, &json!({
            "version":1,"delta":true,"sequence":seq,"actions":[
                {"kind":"set","sequence":seq,"id":"Hinge","fields":{
                    "CFrame":{"$cframe":{"position":[seq,4,0],"rotation_id":rotation}}}}
            ]
        }), None)?;
        lua.load(r#"
            local d=workspace.Door
            local expected=d.Hinge.CFrame*Vector3.new(2.5*d:GetScale(),0,0)
            assert((d.Leaf.Position-expected).Magnitude<.001,tostring(d.Leaf.Position).." vs "..tostring(expected))
        "#).exec()?;
    }
    Ok(())
}

/// The server opens weird strict dad's door by turning its anchored hinge and
/// replicates only the hinge. As on Roblox (checked on a server: setting an
/// anchored part's CFrame carries the parts welded to it, by a WeldConstraint
/// or a Weld), the leaf and its handle follow, rays and paths see the doorway
/// open, and a part with its own CFrame in the same receipt stays where the
/// server put it.
#[test]
fn welded_parts_follow_a_received_anchored_hinge_and_open_the_doorway() -> mlua::Result<()> {
    let part = |id: &str, size: [f64; 3], position: [f64; 3], anchored: bool| {
        json!({"id": id, "class_name": "Part", "name": id, "parent": "ws", "properties": {
            "Size": {"$vector3": size},
            "CFrame": {"$cframe": {"position": position, "rotation_id": 2}},
            "Anchored": anchored, "CanCollide": true
        }, "received_creation_complete": true})
    };
    let snapshot = json!({"version": 1, "sequence": 1, "services": {"Workspace": "ws"}, "nodes": [
        {"id": "game", "class_name": "DataModel", "name": "game", "parent": null},
        {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {}},
        part("Floor", [100.0, 1.0, 100.0], [0.0, -0.5, 0.0], true),
        // A wall along x at z = 0 with a doorway from x = 0 to 5.
        part("WallWest", [40.0, 10.0, 1.0], [-20.0, 5.0, 0.0], true),
        part("WallEast", [40.0, 10.0, 1.0], [25.0, 5.0, 0.0], true),
        part("Hinge", [0.2, 8.0, 0.2], [0.0, 4.0, 0.0], true),
        part("Leaf", [5.0, 8.0, 0.5], [2.5, 4.0, 0.0], false),
        part("Handle", [0.5, 1.0, 1.0], [4.5, 4.0, 0.5], false),
        part("Pinned", [0.5, 0.5, 0.5], [1.0, 7.5, 0.0], false),
        {"id": "wc", "class_name": "WeldConstraint", "name": "WeldConstraint", "parent": "Leaf", "properties": {
            "Part0Internal": {"$ref": "Hinge"}, "Part1Internal": {"$ref": "Leaf"}, "Enabled": true,
            "CFrame0": {"$cframe": {"position": [2.5, 0.0, 0.0], "rotation_id": 2}}
        }, "received_creation_complete": true},
        {"id": "weld", "class_name": "Weld", "name": "Weld", "parent": "Handle", "properties": {
            "Part0": {"$ref": "Leaf"}, "Part1": {"$ref": "Handle"}, "Enabled": true,
            "C0": {"$cframe": {"position": [2.0, 0.0, 0.5], "rotation_id": 2}},
            "C1": {"$cframe": {"position": [0.0, 0.0, 0.0], "rotation_id": 2}}
        }, "received_creation_complete": true},
        {"id": "pin", "class_name": "WeldConstraint", "name": "Pin", "parent": "Pinned", "properties": {
            "Part0Internal": {"$ref": "Hinge"}, "Part1Internal": {"$ref": "Pinned"}, "Enabled": true,
            "CFrame0": {"$cframe": {"position": [1.0, 3.5, 0.0], "rotation_id": 2}}
        }, "received_creation_complete": true}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched)?;
    install_bindings(&lua, &world)?;
    lua.load(
        r#"
        local p = game:GetService("PathfindingService"):CreatePath({ AgentCanJump = false, AgentRadius = 1 })
        p:ComputeAsync(Vector3.new(2.5, 3, -6), Vector3.new(2.5, 3, 6))
        local w = p:GetWaypoints()
        local len = 0 for i = 2, #w do len += (w[i].Position - w[i - 1].Position).Magnitude end
        assert(p.Status ~= Enum.PathStatus.Success or len > 30, "the closed door must not be walked through: " .. len)
        -- Warm the ray cache with the closed leaf: received poses re-pose it.
        local params = RaycastParams.new()
        params.FilterType = Enum.RaycastFilterType.Include
        params.FilterDescendantsInstances = { workspace.Leaf }
        assert(workspace:Raycast(Vector3.new(2.5, 4, -3), Vector3.new(0, 0, 6), params), "the closed leaf blocks the ray")
        "#,
    )
    .exec()?;
    // The server turns the hinge 90 degrees about Y (rotation id 32) and, in
    // the same receipt, moves Pinned itself.
    super::world::apply_delta_with_lua(
        &lua,
        &world,
        &json!({"version": 1, "delta": true, "sequence": 3, "actions": [
            {"kind": "set", "sequence": 2, "id": "Hinge", "fields": {"CFrame": {"$cframe": {"position": [0.0, 4.0, 0.0], "rotation_id": 32}}}},
            {"kind": "set", "sequence": 3, "id": "Pinned", "fields": {"CFrame": {"$cframe": {"position": [9.0, 9.0, 9.0], "rotation_id": 2}}}}
        ]}),
        None,
    )?;
    lua.load(
        r#"
        local leaf, handle = workspace.Leaf, workspace.Handle
        assert((leaf.Position - Vector3.new(0, 4, -2.5)).Magnitude < 1e-3, "leaf: " .. tostring(leaf.Position))
        assert((leaf.CFrame.RightVector - Vector3.new(0, 0, -1)).Magnitude < 1e-3, "leaf turned: " .. tostring(leaf.CFrame.RightVector))
        assert((handle.Position - Vector3.new(0.5, 4, -4.5)).Magnitude < 1e-3, "handle: " .. tostring(handle.Position))
        assert((workspace.Pinned.Position - Vector3.new(9, 9, 9)).Magnitude < 1e-3, "pinned: " .. tostring(workspace.Pinned.Position))
        -- A ray through the doorway's middle no longer meets the leaf.
        local params = RaycastParams.new()
        params.FilterType = Enum.RaycastFilterType.Include
        params.FilterDescendantsInstances = { leaf }
        assert(workspace:Raycast(Vector3.new(2.5, 4, -3), Vector3.new(0, 0, 6), params) == nil, "the open leaf still blocks the ray")
        local p = game:GetService("PathfindingService"):CreatePath({ AgentCanJump = false, AgentRadius = 1 })
        p:ComputeAsync(Vector3.new(2.5, 3, -6), Vector3.new(2.5, 3, 6))
        local w = p:GetWaypoints()
        local len = 0 for i = 2, #w do len += (w[i].Position - w[i - 1].Position).Magnitude end
        assert(p.Status == Enum.PathStatus.Success and len < 16, "through the open door: " .. tostring(p.Status) .. " " .. len)
        "#,
    )
    .exec()?;
    // Component receipts can move the hinge without resending its matrix.
    // A sibling with an explicit position must not be overwritten by the weld.
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":5,"actions":[
            {"kind":"set","sequence":4,"id":"Hinge","fields":{"Position":{"$vector3":[10,4,0]}}},
            {"kind":"set","sequence":5,"id":"Pinned","fields":{"Position":{"$vector3":[6,7,8]}}}
        ]
    }), None)?;
    lua.load(r#"
        local v=Vector3.new
        assert((workspace.Leaf.Position-v(10,4,-2.5)).Magnitude<.001,tostring(workspace.Leaf.Position))
        assert((workspace.Handle.Position-v(10.5,4,-4.5)).Magnitude<.001,tostring(workspace.Handle.Position))
        assert(workspace.Pinned.Position==v(6,7,8),tostring(workspace.Pinned.Position))
        local params = RaycastParams.new()
        params.FilterType = Enum.RaycastFilterType.Include
        params.FilterDescendantsInstances = { workspace.Leaf }
        local hit = workspace:Raycast(v(10, 20, -2.5), v(0, -30, 0), params)
        assert(hit and math.abs(hit.Position.Y - 8) < 1e-3, "the moved leaf is hit where it is now")
        assert(workspace:Raycast(v(0, 20, -2.5), v(0, -30, 0), params) == nil, "nothing left where the leaf was")
    "#).exec()?;
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":7,"actions":[
            {"kind":"set","sequence":6,"id":"Hinge","fields":{"Orientation":{"$vector3":[0,0,0]}}},
            {"kind":"set","sequence":7,"id":"Pinned","fields":{"Rotation":{"$vector3":[0,0,45]}}}
        ]
    }), None)?;
    lua.load(r#"
        local v=Vector3.new
        assert((workspace.Leaf.Position-v(12.5,4,0)).Magnitude<.001,tostring(workspace.Leaf.Position))
        assert((workspace.Handle.Position-v(14.5,4,.5)).Magnitude<.001,tostring(workspace.Handle.Position))
        assert(math.abs(workspace.Pinned.Rotation.Z-45)<.001,tostring(workspace.Pinned.Rotation))
    "#).exec()?;
    // An explicitly moved intermediate part still carries its own branch.
    for reverse in [false, true] {
        let seq = if reverse { 10 } else { 8 };
        let hinge = json!({"kind":"set","id":"Hinge","fields":{"Position":{"$vector3":[seq,4,0]}}});
        let leaf = json!({"kind":"set","id":"Leaf","fields":{
            "CFrame":{"$cframe":{"position":[seq,6,2],"rotation_id":32}}}});
        let mut actions = [hinge, leaf];
        if reverse { actions.reverse(); }
        actions[0]["sequence"] = json!(seq);
        actions[1]["sequence"] = json!(seq+1);
        super::world::apply_delta_with_lua(&lua, &world, &json!({
            "version":1,"delta":true,"sequence":seq+1,"actions":actions
        }), None)?;
        lua.load(format!(r#"
            local v=Vector3.new
            assert(workspace.Leaf.Position==v({seq},6,2),tostring(workspace.Leaf.Position))
            assert((workspace.Handle.Position-v({seq}+.5,6,0)).Magnitude<.001,tostring(workspace.Handle.Position))
            assert((workspace.Handle.CFrame.RightVector-v(0,0,-1)).Magnitude<.001)
        "#)).exec()?;
    }
    // A streamed part's own initial pose wins for this receipt only.
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":14,"actions":[
            {"kind":"create","sequence":12,"node":part("Latch",[1.,1.,1.],[7.,8.,9.],false)},
            {"kind":"create","sequence":13,"node":{
                "id":"latch_joint","class_name":"WeldConstraint","parent":"Latch","received_creation_complete":true,
                "properties":{"Enabled":true,"Part0Internal":{"$ref":"Hinge"},"Part1Internal":{"$ref":"Latch"},
                    "CFrame0":{"$cframe":{"position":[1,0,0],"rotation_id":2}}}
            }},
            {"kind":"set","sequence":14,"id":"Hinge","fields":{
                "CFrame":{"$cframe":{"position":[20,4,0],"rotation_id":2}}}}
        ]
    }), None)?;
    lua.load("assert(workspace.Latch.Position==Vector3.new(7,8,9),tostring(workspace.Latch.Position))").exec()?;
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":15,"actions":[
            {"kind":"set","sequence":15,"id":"Hinge","fields":{"Position":{"$vector3":[30,4,0]}}}
        ]
    }), None)?;
    lua.load("assert(workspace.Latch.Position==Vector3.new(31,4,0),tostring(workspace.Latch.Position))").exec()?;
    // A partial update must start from the last solved pose, not the
    // original position and orientation the part streamed in with.
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":16,"actions":[
            {"kind":"set","sequence":16,"id":"Hinge","fields":{
                "CFrame":{"$cframe":{"position":[30,4,0],"rotation_id":32}}}}
        ]
    }), None)?;
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":18,"actions":[
            {"kind":"set","sequence":17,"id":"Leaf","fields":{"Position":{"$vector3":[8,5,2]}}},
            {"kind":"set","sequence":18,"id":"Latch","fields":{"Orientation":{"$vector3":[0,0,45]}}}
        ]
    }), None)?;
    lua.load(r#"
        local v=Vector3.new
        local leaf,latch=workspace.Leaf,workspace.Latch
        assert((leaf.CFrame.RightVector-v(0,0,-1)).Magnitude<.001,tostring(leaf.CFrame))
        assert(leaf.CFrame.Position==v(8,5,2) and leaf.Position==leaf.CFrame.Position)
        assert((latch.Position-v(30,4,-1)).Magnitude<.001,tostring(latch.Position))
        assert((latch.CFrame.UpVector-v(-1,1,0).Unit).Magnitude<.001,tostring(latch.CFrame))
    "#).exec()?;
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":20,"actions":[
            {"kind":"set","sequence":19,"id":"Leaf","fields":{"Rotation":{"$vector3":[0,0,90]}}},
            {"kind":"set","sequence":20,"id":"Latch","fields":{
                "CFrame":{"$cframe":{"position":[1,2,3],"rotation_id":2}}}}
        ]
    }), None)?;
    lua.load(r#"
        local v=Vector3.new
        local leaf,latch=workspace.Leaf,workspace.Latch
        assert(leaf.Position==v(8,5,2) and (leaf.CFrame.RightVector-v(0,1,0)).Magnitude<.001)
        assert(latch.CFrame==CFrame.new(1,2,3) and latch.Orientation==v(0,0,0))
    "#).exec()?;
    // A physics frame supersedes a previously solved joint pose, including
    // when another part of the chain moves in the same receipt.
    let pv = |x| json!({"$cframe":{"position":[x,5,0],"rotation_id":2}});
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":21,"actions":[
            {"kind":"set","sequence":21,"id":"Leaf","fields":{"ReplicationPV":pv(40)}}
        ]
    }), None)?;
    lua.load("assert(workspace.Leaf.Position==Vector3.new(40,5,0),tostring(workspace.Leaf.Position))").exec()?;
    super::world::apply_delta_with_lua(&lua, &world, &json!({
        "version":1,"delta":true,"sequence":23,"actions":[
            {"kind":"set","sequence":22,"id":"Hinge","fields":{"ReplicationPV":pv(50)}},
            {"kind":"set_property","sequence":23,"id":"Leaf","key":"ReplicationPV","value":pv(60)}
        ]
    }), None)?;
    lua.load(r#"
        local v=Vector3.new
        assert(workspace.Leaf.Position==v(60,5,0),tostring(workspace.Leaf.Position))
        assert(workspace.Handle.Position==v(62,5,.5),tostring(workspace.Handle.Position))
        assert(workspace.Latch.Position==v(51,5,0),tostring(workspace.Latch.Position))
    "#).exec()?;
    Ok(())
}

/// A start beside a wall, closer to it than the agent's radius, with the
/// floor of the storey above 13 studs over it (a character standing against
/// a wall indoors). Roblox starts the path on the floor under the start, at
/// the start's own x and z, for every gap from 0.25 to 4 studs and a wall
/// turned 0 or 110 degrees (checked on a Roblox server, Dec 2026,
/// ~/luraph-agents/wsdfix-work/gt/snapwall.lua). Rove used to take the
/// storey above, 10 studs over the root, and route through the house.
#[test]
fn a_start_against_a_wall_stays_on_its_own_floor_like_roblox() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(
        r#"
        local pfs = game:GetService("PathfindingService")
        local function part(size, cf)
            local p = Instance.new("Part")
            p.Anchored = true
            p.Size = size
            p.CFrame = cf
            p.Parent = workspace
            return p
        end
        part(Vector3.new(80, 1, 80), CFrame.new(0, -0.5, 0)) -- ground floor, top at 0
        part(Vector3.new(80, 1, 80), CFrame.new(0, 12.5, 0)) -- the storey above, top at 13
        for _, rot in { 0, 110 } do
            for _, gap in { 0.25, 0.75, 1.25, 2.5, 4 } do
                local wcf = CFrame.new(0, 6, 0) * CFrame.Angles(0, math.rad(rot), 0)
                local wall = part(Vector3.new(9.5, 12, 2), wcf)
                local start = (wcf * CFrame.new(0, -3, 1 + gap)).Position -- a root 3 above the floor
                local goal = (wcf * CFrame.new(0, -6, 20)).Position + Vector3.new(0, 3, 0)
                for _, params in { { AgentRadius = 2, AgentHeight = 5, AgentCanJump = true }, {} } do
                    local path = pfs:CreatePath(params)
                    path:ComputeAsync(start, goal)
                    local w = path:GetWaypoints()
                    local what = string.format("rot %d gap %.2f radius %s", rot, gap, tostring(params.AgentRadius))
                    assert(path.Status == Enum.PathStatus.Success, what .. ": " .. tostring(path.Status))
                    local first = w[1].Position
                    assert(path:CheckOcclusionAsync(1) == -1, what .. ": false blockage by initial wall")
                    assert(math.abs(first.X - start.X) < 0.05 and math.abs(first.Z - start.Z) < 0.05 and math.abs(first.Y) < 0.05,
                        what .. ": first waypoint " .. tostring(first) .. ", start " .. tostring(start))
                    for i, p in w do
                        assert(math.abs(p.Position.Y) < 0.05, what .. ": waypoint " .. i .. " left the floor: " .. tostring(p.Position))
                    end
                end
                wall:Destroy()
            end
        end
        "#,
    )
    .exec()
}

/// Roblox (checked on a server): a box up to 1.0 stud tall is walked onto,
/// one 1.1 studs or taller needs a Jump waypoint, and without AgentCanJump
/// the path is NoPath.
#[test]
fn a_ledge_over_a_stud_needs_a_jump_like_roblox() -> mlua::Result<()> {
    let (lua, _world, _sched) = setup();
    lua.load(
        r#"
        local pfs = game:GetService("PathfindingService")
        local function part(size, cf)
            local p = Instance.new("Part")
            p.Anchored = true
            p.Size = size
            p.CFrame = cf
            p.Parent = workspace
            return p
        end
        part(Vector3.new(100, 1, 100), CFrame.new(0, -0.5, 0))
        for _, h in { 0.5, 1, 1.1, 1.5, 2, 2.5, 2.8, 4 } do
            local box = part(Vector3.new(12, h, 7), CFrame.new(0, h / 2, 0))
            for _, jump in { false, true } do
                local path = pfs:CreatePath({ AgentRadius = 2, AgentHeight = 5, AgentCanJump = jump })
                path:ComputeAsync(Vector3.new(0, 3, 15), Vector3.new(0, h + 0.15, 0))
                local jumps = 0
                for _, w in path:GetWaypoints() do
                    if w.Action == Enum.PathWaypointAction.Jump then jumps += 1 end
                end
                local what = string.format("h %.1f jump %s", h, tostring(jump))
                if h <= 1 then
                    assert(path.Status == Enum.PathStatus.Success and jumps == 0, what .. ": " .. tostring(path.Status) .. " jumps " .. jumps)
                elseif jump then
                    assert(path.Status == Enum.PathStatus.Success and jumps >= 1, what .. ": " .. tostring(path.Status) .. " jumps " .. jumps)
                else
                    assert(path.Status == Enum.PathStatus.NoPath, what .. ": " .. tostring(path.Status))
                end
            end
            box:Destroy()
        end
        "#,
    )
    .exec()
}

/// A received move of a part the client has written to (so it keeps local
/// data) re-poses it in the ray cache: the ray meets it where it is now.
#[test]
fn rays_follow_a_received_move_of_a_part_the_client_edited() -> mlua::Result<()> {
    let snapshot = json!({"version": 1, "sequence": 1, "services": {"Workspace": "ws"}, "nodes": [
        {"id": "game", "class_name": "DataModel", "name": "game", "parent": null},
        {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {}},
        {"id": "Box", "class_name": "Part", "name": "Box", "parent": "ws", "received_creation_complete": true,
            "properties": {"Size": {"$vector3": [2.0, 2.0, 2.0]}, "Anchored": true,
                "CFrame": {"$cframe": {"position": [0.0, 4.0, 0.0], "rotation_id": 2}}}}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched)?;
    install_bindings(&lua, &world)?;
    lua.load(r#"
        workspace.Box.CanQuery = true
        local hit = workspace:Raycast(Vector3.new(0, 20, 0), Vector3.new(0, -30, 0))
        assert(hit and hit.Instance == workspace.Box and math.abs(hit.Position.Y - 5) < 1e-4)
    "#).exec()?;
    for (sequence, x) in [(2, 10.0), (3, 20.0)] {
        super::world::apply_delta_with_lua(&lua, &world, &json!({
            "version": 1, "delta": true, "sequence": sequence, "actions": [
                {"kind": "set", "sequence": sequence, "id": "Box", "fields": {
                    "CFrame": {"$cframe": {"position": [x, 4.0, 0.0], "rotation_id": 2}},
                    "AssemblyLinearVelocity": {"$vector3": [1.0, 0.0, 0.0]}}}
            ]}), None)?;
        lua.load(format!(r#"
            local hit = workspace:Raycast(Vector3.new({x}, 20, 0), Vector3.new(0, -30, 0))
            assert(hit and hit.Instance == workspace.Box, "moved box at {x}")
            assert(workspace:Raycast(Vector3.new({x} - 10, 20, 0), Vector3.new(0, -30, 0)) == nil, "stale box before {x}")
        "#)).exec()?;
    }
    Ok(())
}
