use super::*;
use crate::rust_host::{actor_shadow, scheduler};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

struct Vm {
    lua: Lua,
    world: WorldRef,
    scheduler: scheduler::SchedulerRef,
}
impl Vm {
    fn new(world: world::World) -> Self {
        let lua = Lua::new();
        let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
        scheduler::install(&lua, &scheduler).unwrap();
        let world = Rc::new(RefCell::new(world));
        crate::rust_host::install_bindings(&lua, &world).unwrap();
        Self {
            lua,
            world,
            scheduler,
        }
    }
    fn run(&self, source: &str) {
        self.lua.load(source).exec().unwrap();
    }
    fn drain(&self) {
        scheduler::step(
            &self.lua,
            &self.scheduler,
            Instant::now(),
            Duration::from_millis(30),
        );
        assert!(scheduler::drain_errors(&self.scheduler).is_empty());
    }
    fn journal(&self) -> Vec<Json> {
        self.world
            .borrow()
            .effects
            .get("mutations")
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default()
    }
    fn sync(&self, root: &Vm, journal: &[Json]) {
        world::sync_actor_fork_with_lua(&self.lua, &self.world, &root.world, journal).unwrap();
        self.drain();
    }
    fn resize(&self, sequence: u64) {
        world::apply_delta_with_lua(&self.lua,&self.world,&json!({"version":1,"delta":true,"sequence":sequence,"display":{"size":[1000,500]},"actions":[]}),None).unwrap();
        self.drain();
    }
}
fn setup() -> (Vm, Vm) {
    let root=Vm::new(world::World::from_snapshot(&json!({"version":1,"sequence":1,"display":{"size":[800,600]},"services":{"Workspace":"ws"},"nodes":[{"id":"ws","class_name":"Workspace","name":"Workspace","parent":null,"properties":{}}]}),None).unwrap());
    root.run("c=Instance.new('Camera',workspace);c.Name='TestCamera';c.CFrame=CFrame.new();c.FieldOfView=90;workspace.CurrentCamera=c;other=Instance.new('Camera',workspace);other.Name='Other'");
    let actor = Vm::new(root.world.borrow().fork_for_actor("worker"));
    actor.run("c=workspace.CurrentCamera");
    root.world.borrow_mut().effects.clear();
    actor.world.borrow_mut().effects.clear();
    (root, actor)
}

#[test]
fn zoom_to_extents_fits_rotated_boxes_and_respects_the_near_plane() {
    let (root, _) = setup();
    root.run(r#"
        local function fit(box,size)
            local look=c.CFrame.LookVector
            assert(select('#',c:ZoomToExtents(box,size))==0)
            assert((look-c.CFrame.LookVector).Magnitude<1e-5)
            local center=c:WorldToViewportPoint(box.Position)
            assert(math.abs(center.X-400)<0.001 and math.abs(center.Y-300)<0.001)
            for x=-1,1,2 do for y=-1,1,2 do for z=-1,1,2 do
                local p,visible=c:WorldToViewportPoint(box*(Vector3.new(x,y,z)*size*0.5))
                assert(visible and p.Z>=-c.NearPlaneZ-0.0001,tostring(p))
            end end end
        end
        fit(CFrame.new(1,2,3),Vector3.new(16,2,4))
        assert(math.abs(c.CFrame.Z-11)<0.001)
        c.CFrame=CFrame.Angles(.3,-.2,.5)
        c.FieldOfView=42
        local box=CFrame.new(-22,9,13)*CFrame.Angles(.8,.7,-.9)
        fit(box,Vector3.new(6,19,8))
        c.ProjectionType=Enum.ProjectionType.Orthographic
        c.OrthographicMode=Enum.OrthographicMode.Horizontal
        c.OrthographicSize=1
        fit(box,Vector3.new(6,19,8))
        c.CFrame=CFrame.new()
        fit(CFrame.new(),Vector3.new(8,3,10))
        assert(math.abs(c.OrthographicSize-8)<0.001)
        local before=c.CFrame
        assert(not pcall(c.ZoomToExtents,c,box,Vector3.new(math.huge,1,1)))
        assert(c.CFrame==before)
    "#);
}

#[test]
fn stretched_lenses_preserve_pinned_spans_and_invert_screen_rays() {
    let (root, _) = setup();
    root.run(r#"
        local function close(x,y) assert(math.abs(x-y)<.001,tostring(x).." vs "..tostring(y)) end
        c.ViewStretch=2
        c.FieldOfViewMode=Enum.FieldOfViewMode.Diagonal
        local ray=c:ViewportPointToRay(800,0)
        close(math.abs(ray.Direction.X/ray.Direction.Y),2/3)
        close(-ray.Direction.Z,3/math.sqrt(34))
        local p=c:WorldToViewportPoint(ray.Origin+ray.Direction*10)
        close(p.X,800)
        close(p.Y,0)
        c.ProjectionType=Enum.ProjectionType.Orthographic
        c.OrthographicSize=20
        for mode,expected in {Vertical={60,30},Horizontal={40,80},MaxAxis={40,80},
                Diagonal={math.sqrt(5200),math.sqrt(1300)}} do
            c.OrthographicMode=Enum.OrthographicMode[mode]
            local point=c:WorldToViewportPoint(Vector3.new(1,1,-2))
            close(point.X-400,expected[1])
            close(300-point.Y,expected[2])
            local r=c:ViewportPointToRay(point.X,point.Y)
            close(r.Origin.X,1)
            close(r.Origin.Y,1)
        end
        c.OrthographicMode=Enum.OrthographicMode.Vertical
        c:ZoomToExtents(CFrame.new(),Vector3.new(8,1,2))
        close(c.OrthographicSize,12)
        c.ViewStretch=1
        close(c:WorldToViewportPoint(Vector3.new(1,0,0)).X,450)
    "#);
}

#[test]
fn orthographic_points_and_parallel_rays_follow_the_selected_axis() {
    let (root, _) = setup();
    root.run(r#"
        local function close(a,b) assert((a-b).Magnitude<0.001,tostring(a).." vs "..tostring(b)) end
        c.ProjectionType=Enum.ProjectionType.Orthographic
        c.OrthographicSize=20
        for name,span in {Vertical=600,Horizontal=800,MaxAxis=800,Diagonal=1000} do
            c.OrthographicMode=Enum.OrthographicMode[name]
            local p,visible=c:WorldToViewportPoint(Vector3.new(2,1,-5))
            assert(visible)
            close(p,Vector3.new(400+span/10,300-span/20,5))
            close(c:WorldToViewportPoint(Vector3.new(2,1,-50)),p+Vector3.new(0,0,45))
            local ray=c:ViewportPointToRay(p.X,p.Y)
            close(ray.Direction,c.CFrame.LookVector)
            close(ray.Origin,Vector3.new(2,1,c.NearPlaneZ))
            close(c:ViewportPointToRay(0,0).Direction,ray.Direction)
        end
        c.OrthographicMode=Enum.OrthographicMode.Vertical
        c.OrthographicSize=10
        c.CFrame=CFrame.new(3,5,7)*CFrame.Angles(.2,.7,-.45)
        local target=c.CFrame*Vector3.new(1,2,-8)
        local screen=c:WorldToScreenPoint(target)
        local ray=c:ScreenPointToRay(screen.X,screen.Y)
        close(ray.Origin+ray.Direction*(8+c.NearPlaneZ),target)
        close(c:WorldToViewportPoint(target),Vector3.new(460,180,8))
        assert(not select(2,c:WorldToViewportPoint(c.CFrame*Vector3.new(0,0,1))))
        assert(not select(2,c:WorldToViewportPoint(c.CFrame*Vector3.new(0,6,-100))))
        c.ProjectionType=Enum.ProjectionType.Perspective
        close(c:WorldToViewportPoint(target),Vector3.new(437.5,225,8))
    "#);
}

#[test]
fn camera_subject_waits_for_the_local_rig_and_preserves_explicit_targets() {
    let root = Vm::new(world::World::from_snapshot(&json!({"version":1,"sequence":1,
        "services":{"Workspace":"ws","Players":"players"},"local_player":"p","nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"players","class_name":"Players","name":"Players","parent":"game"},
            {"id":"p","class_name":"Player","name":"Tester","parent":"players"},
            {"id":"remote","class_name":"Model","name":"Other","parent":"ws"},
            {"id":"npc","class_name":"Humanoid","name":"Humanoid","parent":"remote"},
            {"id":"rig","class_name":"Model","name":"Tester","parent":"ws"}
        ]}), None).unwrap());
    root.run(r#"
        local p=game.Players.LocalPlayer
        local c=workspace.CurrentCamera
        assert(p.Character==workspace.Tester)
        assert(c.CameraSubject==nil,"borrowed another character")
        local h=Instance.new("Humanoid",p.Character)
        h.Name="Controller"
        assert(c.CameraSubject==h)
        p.Character=nil
        assert(c.CameraSubject==nil,"reattached to cleared character")
        p.Character=workspace.Tester
        assert(c.CameraSubject==h)
        c.CameraSubject=workspace.Other.Humanoid
        assert(c.CameraSubject==workspace.Other.Humanoid)
        workspace.Other:Destroy()
        assert(c.CameraSubject==h,"kept destroyed subject")
        h:Destroy()
        assert(c.CameraSubject==nil)
    "#);
}

#[test]
fn client_camera_is_created_once_and_shared_with_actor() {
    let root = Vm::new(world::World::from_snapshot(&json!({"version":1,"sequence":1,
        "services":{"Workspace":"ws"},"nodes":[{"id":"ws","class_name":"Workspace",
        "name":"Workspace","parent":null,"properties":{}}]}), None).unwrap());
    root.run("c=workspace.CurrentCamera;assert(c:IsA('Camera'));assert(c.Parent==workspace);assert(typeof(c.ViewportSize)=='Vector2');assert(typeof(c.CFrame)=='CFrame')");
    refresh(&root.lua, &root.world).unwrap();
    root.run("assert(workspace.CurrentCamera==c);local n=0;for _,v in workspace:GetChildren() do if v:IsA('Camera') then n+=1 end end;assert(n==1)");
    let actor = Vm::new(root.world.borrow().fork_for_actor("camera-reader"));
    assert_eq!(current(&actor.world), current(&root.world));
    actor.run("assert(workspace.CurrentCamera:IsA('Camera'))");
}

#[test]
fn client_camera_bootstrap_preserves_explicit_reference() {
    let root = Vm::new(world::World::from_snapshot(&json!({"version":1,"sequence":1,
        "services":{"Workspace":"ws"},"nodes":[{"id":"ws","class_name":"Workspace",
        "name":"Workspace","parent":null,"properties":{"CurrentCamera":{"$ref":"later"}}}]}), None).unwrap());
    assert_eq!(current(&root.world).as_deref(), Some("later"));
    assert!(!root.world.borrow().nodes.values().any(|node| node.class_name == "Camera"));
}

#[test]
fn client_camera_is_initialized_when_workspace_arrives_later() {
    let root = Vm::new(world::World::from_snapshot(&json!({"version":1,"sequence":1,
        "services":{},"nodes":[]}), None).unwrap());
    world::apply_delta_with_lua(&root.lua, &root.world, &json!({"version":1,"delta":true,
        "sequence":2,"services":{"Workspace":"ws"},"actions":[{"kind":"create","sequence":2,
        "node":{"id":"ws","class_name":"Workspace","name":"Workspace","parent":null,"properties":{}}}]}), None).unwrap();
    root.run("assert(workspace.CurrentCamera:IsA('Camera'));assert(workspace.CurrentCamera.Parent==workspace)");
}

#[test]
fn actor_camera_lens_and_pose_use_atomic_revision_fenced_batches() {
    let (root, actor) = setup();
    actor.run("c.CoordinateFrame=CFrame.new(3,4,5);c.DiagonalFieldOfView=90;c.FieldOfViewMode=Enum.FieldOfViewMode.Diagonal");
    let journal = actor.journal();
    assert_eq!(journal.len(), 3);
    assert!(journal.iter().all(|row| row["kind"] == "pose_batch"));
    let report =
        actor_shadow::merge_actor_journal(&root.lua, &root.world, &actor.world, "worker", &journal)
            .unwrap();
    assert_eq!(report.applied, 3);
    assert!(report.conflicts.is_empty());
    root.run("assert(c.CFrame==CFrame.new(3,4,5) and c.CoordinateFrame==c.CFrame);assert(math.abs(c.DiagonalFieldOfView-90)<.0001);assert(c.FieldOfViewMode==Enum.FieldOfViewMode.Diagonal)");
}

#[test]
fn stale_actor_lens_batch_cannot_partially_overwrite_root_angles() {
    let (root, actor) = setup();
    actor.run("c.DiagonalFieldOfView=90");
    root.run("c.FieldOfView=75;diagonal=c.DiagonalFieldOfView;maximum=c.MaxAxisFieldOfView");
    let report = actor_shadow::merge_actor_journal(
        &root.lua,
        &root.world,
        &actor.world,
        "worker",
        &actor.journal(),
    )
    .unwrap();
    assert_eq!(report.applied, 0);
    assert_eq!(report.conflicts.len(), 1);
    root.run("assert(c.FieldOfView==75 and c.DiagonalFieldOfView==diagonal and c.MaxAxisFieldOfView==maximum)");
}

#[test]
fn actor_receives_viewport_and_derived_lens_events_once() {
    let (root, actor) = setup();
    actor.run("seen=0;diagonal=0;c:GetPropertyChangedSignal('ViewportSize'):Connect(function() seen+=1;assert(c.ViewportSize==Vector2.new(1000,500)) end);c:GetPropertyChangedSignal('DiagonalFieldOfView'):Connect(function() diagonal+=1 end)");
    root.resize(2);
    actor.sync(&root, &[]);
    actor.run("assert(seen==1 and diagonal==1)");
    actor.sync(&root, &[]);
    actor.run("assert(seen==1 and diagonal==1)");
}

#[test]
fn actor_local_camera_refresh_does_not_duplicate_resize_events() {
    let (root, actor) = setup();
    actor.run("c=Instance.new('Camera',workspace);c.CFrame=CFrame.new();c.FieldOfView=90;workspace.CurrentCamera=c;seen=0;diagonal=0;c:GetPropertyChangedSignal('ViewportSize'):Connect(function() seen+=1 end);c:GetPropertyChangedSignal('DiagonalFieldOfView'):Connect(function() diagonal+=1 end)");
    root.resize(2);
    actor.sync(&root, &[]);
    actor.run("assert(workspace.CurrentCamera==c);assert(c.ViewportSize==Vector2.new(1000,500));assert(seen==1 and diagonal==1)");
}

#[test]
fn switching_root_camera_notifies_a_peer_that_watched_the_inactive_camera() {
    let (root, actor) = setup();
    actor.run("other=workspace.Other;seen=0;other:GetPropertyChangedSignal('ViewportSize'):Connect(function() seen+=1;assert(other.ViewportSize==Vector2.new(800,600)) end)");
    root.run("workspace.CurrentCamera=other");
    actor.sync(&root, &root.journal());
    actor.run("assert(workspace.CurrentCamera==other and seen==1)");
}

#[test]
fn destroyed_cameras_are_removed_from_retained_surfaces() {
    let (root, _) = setup();
    let camera = current(&root.world).unwrap();
    let before = root.world.borrow().camera_state.surfaces.len();
    assert!(root.world.borrow().camera_state.surfaces.contains_key(&camera));
    root.run("c:Destroy()");
    refresh(&root.lua, &root.world).unwrap();
    assert!(!root.world.borrow().camera_state.surfaces.contains_key(&camera));
    assert_eq!(root.world.borrow().camera_state.surfaces.len(), before - 1);
}

#[test]
fn surface_sync_prefers_adopted_root_state_and_keeps_only_its_own_local_namespace() {
    let old = Surface {
        size: [800., 600.],
        ..Surface::default()
    };
    let next = Surface {
        size: [1000., 500.],
        ..Surface::default()
    };
    let mut actor = CameraState {
        surfaces: HashMap::from([
            ("local:actor:77:1".into(), old),
            ("local:actor:77:2".into(), old),
            ("local:actor:7730:1".into(), old),
        ]),
        ..Default::default()
    };
    let root = CameraState {
        surfaces: HashMap::from([("local:actor:77:1".into(), next)]),
        ..Default::default()
    };
    actor.sync_from_root(&root, "local:actor:77");
    assert_eq!(actor.surfaces["local:actor:77:1"], next);
    assert_eq!(actor.surfaces["local:actor:77:2"], old);
    assert!(!actor.surfaces.contains_key("local:actor:7730:1"));
}

#[test]
fn camera_properties_provide_non_intrusive_fallbacks_and_validate_writes() {
    let vm = Vm::new(
        world::World::from_snapshot(
            &json!({
                "version": 1,
                "sequence": 1,
                "services": {"Workspace": "ws"},
                "nodes": [
                    {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": null, "properties": {"CurrentCamera": {"$ref": "cam"}}},
                    {"id": "cam", "class_name": "Camera", "name": "Camera", "parent": "ws", "properties": {
                        "CFrame": {"$cframe": {"position": [0, 5, 10], "rotation": [1, 0, 0, 0, 1, 0, 0, 0, 1]}},
                        "FieldOfView": 70.0
                    }}
                ]
            }),
            None,
        )
        .unwrap(),
    );
    vm.world.borrow_mut().effects.clear();
    vm.run(
        r#"
        local c = workspace.CurrentCamera
        assert(c.Focus == CFrame.new(0, 0, -20))
        assert(c.focus == CFrame.new(0, 0, -20))
        assert(c.CameraType == Enum.CameraType.Custom)
        assert(c.HeadScale == 1.0)
        assert(c.HeadLocked == true)
        assert(c.VRTiltAndRollEnabled == false)
    "#,
    );
    assert!(
        vm.journal().is_empty(),
        "fallback reads must not mutate or journal Camera properties"
    );

    vm.run(
        r#"
        local c = workspace.CurrentCamera
        local focus_changes = 0
        local type_changes = 0
        c:GetPropertyChangedSignal("Focus"):Connect(function() focus_changes += 1 end)
        c:GetPropertyChangedSignal("CameraType"):Connect(function() type_changes += 1 end)

        c.Focus = CFrame.new(3, 4, -8)
        c.CameraType = Enum.CameraType.Scriptable
        c.HeadScale = 2.25
        c.HeadLocked = false
        c.VRTiltAndRollEnabled = true

        assert(c.Focus == CFrame.new(3, 4, -8))
        assert(c.focus == CFrame.new(3, 4, -8))
        assert(c.CameraType == Enum.CameraType.Scriptable)
        assert(c.HeadScale == 2.25)
        assert(c.HeadLocked == false)
        assert(c.VRTiltAndRollEnabled == true)

        assert(not pcall(function() c.HeadScale = 0 end))
        assert(not pcall(function() c.HeadScale = -1 end))
        assert(not pcall(function() c.HeadScale = 0/0 end))
        assert(c.HeadScale == 2.25)
        assert(not pcall(function() c.CameraType = Enum.FieldOfViewMode.Vertical end))
        assert(not pcall(function() c.CameraType = 99 end))
        assert(c.CameraType == Enum.CameraType.Scriptable)
        assert(not pcall(function() c.Focus = Vector3.zero end))
        -- Roblox (checked with oc-luau): bool properties take any value by truthiness.
        c.HeadLocked = 1
        assert(c.HeadLocked == true)
        c.VRTiltAndRollEnabled = nil
        assert(c.VRTiltAndRollEnabled == false)

        -- Roblox (checked with oc-luau): a new Camera is Fixed, focused at (0, 0, -5);
        -- only the client's own camera starts in Custom.
        local fresh = Instance.new("Camera")
        assert(fresh.CameraType == Enum.CameraType.Fixed)
        assert(fresh.Focus == CFrame.new(0, 0, -5))
        assert(fresh.HeadScale == 1.0)
        assert(fresh.HeadLocked == true)
        assert(fresh.VRTiltAndRollEnabled == false)
    "#,
    );
    vm.drain();
    vm.run("assert(true)");
}

#[test]
fn deep_camera_and_obstacles_respect_world_and_ignored_ancestors() {
    let mut nodes = vec![
        json!({"id":"ws","class_name":"Workspace","name":"Workspace"}),
        json!({"id":"scene","class_name":"WorldModel","name":"Scene","parent":"ws"}),
    ];
    for i in 0..4100 {
        let parent = if i == 0 { "scene".to_owned() } else { format!("n{}", i - 1) };
        nodes.push(json!({"id":format!("n{i}"),"class_name":"Folder","name":"Layer","parent":parent}));
    }
    let vm = Vm::new(world::World::from_snapshot(&json!({
        "version":1,"sequence":1,"nodes":nodes,"services":{"Workspace":"ws"}
    }), None).unwrap());
    for (name, id) in [("deep", "n4099"), ("top", "n0"), ("scene", "scene")] {
        vm.lua.globals().set(name, world::instance(&vm.lua, &vm.world, id).unwrap()).unwrap();
    }
    vm.run(r#"
        local cam = Instance.new("Camera", deep)
        cam.CFrame = CFrame.new(0, 0, 20)
        cam.Focus = CFrame.identity
        local function wall(parent, z)
            local p = Instance.new("Part", parent)
            p.Size = Vector3.new(8, 8, 2)
            p.CFrame = CFrame.new(0, 0, z)
            return p
        end
        local outside = wall(workspace, 4)
        local inside = wall(deep, 10)
        local points = {Vector3.zero}
        for _, parent in {deep, scene} do
            cam.Parent = parent
            local hits = cam:GetPartsObscuringTarget(points, {})
            assert(#hits == 1 and hits[1] == inside, "wrong camera world")
            assert(cam:GetLargestCutoffDistance({}) > 0)
            for _, ignored in {top, scene, workspace} do
                assert(#cam:GetPartsObscuringTarget(points, {ignored}) == 0)
                assert(cam:GetLargestCutoffDistance({ignored}) == 0)
            end
        end
    "#);
}

#[test]
fn get_parts_obscuring_target_handles_multipoint_ancestors_rotated_obb_and_shapes() {
    let vm = Vm::new(
        world::World::from_snapshot(
            &json!({
                "version": 1,
                "sequence": 1,
                "services": {"Workspace": "ws"},
                "nodes": [
                    {"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": null, "properties": {}},
                    {"id": "terrain", "class_name": "Terrain", "name": "Terrain", "parent": "ws", "properties": {}}
                ]
            }),
            None,
        )
        .unwrap(),
    );
    vm.run(
        r#"
        local cam = workspace.CurrentCamera
        cam.CFrame = CFrame.new(0, 5, 20)

        -- Shared wall hit by two castPoints (must be deduplicated) and non-collidable/transparent (still obscures!).
        local wall = Instance.new("Part", workspace)
        wall.Name = "SharedGhostWall"
        wall.Size = Vector3.new(20, 20, 2)
        wall.CFrame = CFrame.new(0, 5, 10)
        wall.CanCollide = false
        wall.Transparency = 1

        -- Rotated 45-degree thin OBB wall: world AABB covers (-6..6, 5, -1..1),
        -- but at x = 4, y = 5, the rotated slab sits around z = +4, while at x = 4, z = -4 it misses!
        -- Specifically, place a thin plank rotated 45 deg around Z at z = 0:
        -- Plank size (14, 0.4, 2) at (0, 5, 0) rotated 45 deg around Z spans AABB x in [-5.1, 5.1], y in [-0.1, 10.1].
        -- Ray through (0, 5, -10) hits center (0, 5, 0); ray through (-4, 9, -10) passes through AABB corner but misses OBB!
        local obb = Instance.new("Part", workspace)
        obb.Name = "RotatedPlank"
        obb.Size = Vector3.new(14, 0.4, 2)
        obb.CFrame = CFrame.new(0, 5, 0) * CFrame.Angles(0, 0, math.rad(45))

        -- Sphere at (-15, 5, 0) radius 3: ray to (-15, 5, -10) hits, ray to (-12.2, 7.8, -10) hits AABB corner but misses sphere!
        local ball = Instance.new("Part", workspace)
        ball.Name = "SphereWall"
        ball.Shape = Enum.PartType.Ball
        ball.Size = Vector3.new(6, 6, 6)
        ball.CFrame = CFrame.new(-15, 5, 0)

        -- Part behind target (z = -25) and part behind camera (z = 35) must NOT be returned.
        local behind_target = Instance.new("Part", workspace)
        behind_target.Name = "BehindTarget"
        behind_target.Size = Vector3.new(20, 20, 2)
        behind_target.CFrame = CFrame.new(0, 5, -25)

        local behind_cam = Instance.new("Part", workspace)
        behind_cam.Name = "BehindCamera"
        behind_cam.Size = Vector3.new(20, 20, 2)
        behind_cam.CFrame = CFrame.new(0, 5, 35)

        -- Model with nested Folder -> Part in path: ignoring the Model must ignore all descendants!
        local rig = Instance.new("Model", workspace)
        rig.Name = "IgnoredRig"
        local sub = Instance.new("Folder", rig)
        local rig_part = Instance.new("Part", sub)
        rig_part.Name = "RigTorso"
        rig_part.Size = Vector3.new(8, 8, 2)
        rig_part.CFrame = CFrame.new(0, 5, 15)

        -- 1. Check rotated OBB corner miss (ignoring wall & rig):
        -- Line from (0, 5, 20) to (-8, 13, -20) crosses z = 0 at (-4, 9, 0), inside AABB [-5.1..5.1, -0.1..10.1] but far off the y-5 == x diagonal!
        local miss_obb = cam:GetPartsObscuringTarget({Vector3.new(-8, 13, -20)}, {wall, rig})
        assert(#miss_obb == 0, "AABB corner miss should not hit rotated OBB")

        -- 2. Check sphere AABB corner miss:
        -- Line from (0, 5, 20) to (-25.6, 10.6, -20) crosses z = 0 at (-12.8, 7.8, 0): dx=2.2, dy=2.8 -> r^2 = 12.68 > 9 (outside r=3 sphere, inside 6x6x6 AABB)!
        local miss_ball = cam:GetPartsObscuringTarget({Vector3.new(-25.6, 10.6, -20)}, {wall, rig})
        assert(#miss_ball == 0, "AABB corner miss should not hit sphere")

        -- 3. Multi-point cast hitting wall twice, obb once, ball once, while ignoring ancestor Model `rig`:
        local hits = cam:GetPartsObscuringTarget({
            Vector3.new(0, 5, -10),
            Vector3.new(2, 5, -10),
            Vector3.new(-30, 5, -20), -- crosses z = 0 at (-15, 5, 0) -> center of ball!
        }, {rig})

        local seen = {}
        for i, inst in ipairs(hits) do
            assert(not seen[inst.Name], "duplicate hit returned: " .. inst.Name)
            seen[inst.Name] = i
        end
        assert(#hits == 3, "expected exactly 3 deduplicated obscuring parts, got " .. tostring(#hits))
        assert(seen["SharedGhostWall"] ~= nil)
        assert(seen["RotatedPlank"] ~= nil)
        assert(seen["SphereWall"] ~= nil)
        assert(seen["RigTorso"] == nil)
        assert(seen["Terrain"] == nil)
        assert(seen["BehindTarget"] == nil)
        assert(seen["BehindCamera"] == nil)

        -- Validation checks: empty table -> {}, > 1024 points -> error, invalid types -> error
        assert(#cam:GetPartsObscuringTarget({}) == 0)
        assert(not pcall(function() cam:GetPartsObscuringTarget("bad") end))
        assert(not pcall(function() cam:GetPartsObscuringTarget({Vector3.new(0/0, 0, 0)}) end))
        local huge = table.create(1025, Vector3.zero)
        assert(not pcall(function() cam:GetPartsObscuringTarget(huge) end))
    "#,
    );
}

#[test]
fn wallcheck_and_cutoff_preserve_zero_projected_stub_materialization() {
    use crate::{
        engine_world_projection::ProjectionContext,
        engine_world_view::SharedWorldView,
    };
    use rove_client_core::{schema::Schema, world::WorldStore};

    let s = 0.7071067811865476_f64;
    let mut nodes = vec![
        json!({"id": "game", "class_name": "DataModel", "name": "game", "parent": null}),
        json!({"id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {"CurrentCamera": {"$ref": "cam"}}}),
        json!({"id": "terrain", "class_name": "Terrain", "name": "Terrain", "parent": "ws", "properties": {}, "received_creation_complete": true}),
        json!({"id": "cam", "class_name": "Camera", "name": "Camera", "parent": "ws", "properties": {
            "CFrame": {"$cframe": {"position": [0.0, 5.0, 20.0], "rotation": [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]}},
            "Focus": {"$cframe": {"position": [0.0, 5.0, 0.0], "rotation": [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]}},
            "FieldOfView": 70.0
        }}),
        json!({"id": "char_model", "class_name": "Model", "name": "LocalRig", "parent": "ws", "properties": {}}),
        json!({"id": "char_part", "class_name": "Part", "name": "HumanoidRootPart", "parent": "char_model", "properties": {
            "Size": {"$vector3": [2.0, 2.0, 1.0]},
            "CFrame": {"$cframe": {"position": [0.0, 5.0, 2.0], "rotation_id": 2}},
            "CanCollide": true,
            "Transparency": 0.0
        }, "received_creation_complete": true}),
        json!({"id": "glass_wall", "class_name": "Part", "name": "Glass", "parent": "ws", "properties": {
            "Size": {"$vector3": [16.0, 16.0, 1.0]},
            "CFrame": {"$cframe": {"position": [0.0, 5.0, 6.0], "rotation_id": 2}},
            "CanCollide": true,
            "Transparency": 0.95
        }, "received_creation_complete": true}),
        json!({"id": "ghost_wall", "class_name": "Part", "name": "Ghost", "parent": "ws", "properties": {
            "Size": {"$vector3": [16.0, 16.0, 1.0]},
            "CFrame": {"$cframe": {"position": [0.0, 5.0, 8.0], "rotation_id": 2}},
            "CanCollide": false,
            "Transparency": 0.0
        }, "received_creation_complete": true}),
        json!({"id": "solid_obb", "class_name": "Part", "name": "SolidObb", "parent": "ws", "properties": {
            "Size": {"$vector3": [16.0, 16.0, 2.0]},
            "CFrame": {"$cframe": {"position": [0.0, 5.0, 12.0], "rotation": [s, -s, 0.0, s, s, 0.0, 0.0, 0.0, 1.0]}},
            "CanCollide": true,
            "Transparency": 0.2
        }, "received_creation_complete": true}),
        json!({"id": "wedge_hit", "class_name": "WedgePart", "name": "Ramp", "parent": "ws", "properties": {
            "Size": {"$vector3": [10.0, 10.0, 4.0]},
            "CFrame": {"$cframe": {"position": [0.0, 2.0, 16.0], "rotation_id": 2}},
            "CanCollide": true,
            "Transparency": 0.0
        }, "received_creation_complete": true}),
    ];
    for idx in 0..200 {
        nodes.push(json!({
            "id": format!("far_{idx}"),
            "class_name": "Part",
            "name": "Scenery",
            "parent": "ws",
            "properties": {
                "Size": {"$vector3": [4.0, 4.0, 4.0]},
                "CFrame": {"$cframe": {"position": [500.0 + idx as f64 * 10.0, 5.0, 0.0], "rotation_id": 2}},
                "CanCollide": true,
                "Transparency": 0.0
            },
            "received_creation_complete": true
        }));
    }

    let store = WorldStore::from_snapshot(&json!({
        "version": 1,
        "sequence": 1,
        "nodes": nodes
    }))
    .unwrap();
    let schema = Schema {
        version: 3,
        flags: 0,
        enums: vec![],
        classes: vec![],
        properties: vec![],
        events: vec![],
        strings: vec![],
        names: vec![],
        lr_types: vec![],
        parent_property_id: 0,
        decoded_bytes: 0,
    };
    let mut roots = HashMap::new();
    roots.insert("ws".into(), ("Workspace".into(), "game".into()));
    let projection = ProjectionContext::new(&schema, roots).unwrap();
    let view = SharedWorldView::projected(store.view(), projection);
    let snapshot = json!({"version": 1, "sequence": 1, "services": {"Workspace": "ws"}, "nodes": []});
    let vm = Vm::new(world::World::from_snapshot(&snapshot, Some(&view)).unwrap());

    // Only the client's own objects (game and its local services) exist up
    // front; no record from the snapshot is materialized yet.
    let materialized: Vec<String> = {
        let w = vm.world.borrow();
        w.nodes
            .ids()
            .filter(|id| w.nodes.is_materialized(id) && *id != "game" && !id.starts_with("local:"))
            .map(str::to_owned)
            .collect()
    };
    assert!(
        materialized.is_empty(),
        "all projected snapshot records must start as unmaterialized stubs: {materialized:?}"
    );

    vm.run(
        r#"
        local cam = workspace.CurrentCamera
        local rig = workspace:FindFirstChild("LocalRig")
        local hits = cam:GetPartsObscuringTarget({Vector3.new(0, 5, 0), Vector3.new(0, 3, 0)}, {rig})
        local names = {}
        for _, h in ipairs(hits) do
            names[h.Name] = true
        end
        assert(names["Glass"] and names["Ghost"] and names["SolidObb"] and names["Ramp"])
        assert(not names["HumanoidRootPart"] and not names["Scenery"] and not names["Terrain"])

        -- Popper cutoff from Focus (0, 5, 0) to Camera (0, 5, 20), fullDist = 20:
        -- Ignores LocalRig, Glass (Transparency == 0.95), Ghost (CanCollide == false).
        -- Hits SolidObb front face at z = 11 (hitDist = 11) -> cutoff = 20 - 11 = 9!
        local cutoff = cam:GetLargestCutoffDistance({rig})
        assert(math.abs(cutoff - 9.0) < 1e-4, "expected cutoff 9.0, got " .. tostring(cutoff))

        -- Ignoring SolidObb & Ramp as well leaves path completely clear -> 0.0!
        local clear = cam:GetLargestCutoffDistance({
            rig,
            workspace:FindFirstChild("SolidObb"),
            workspace:FindFirstChild("Ramp"),
        })
        assert(clear == 0.0)
    "#,
    );

    let materialized: Vec<String> = {
        let w = vm.world.borrow();
        w.nodes
            .ids()
            .filter(|id| w.nodes.is_materialized(id) && *id != "game" && !id.starts_with("local:"))
            .map(str::to_owned)
            .collect()
    };
    assert!(
        materialized.is_empty(),
        "GetPartsObscuringTarget and GetLargestCutoffDistance must materialize zero ProjectedNode stubs: {materialized:?}"
    );
}

#[test]
fn render_cframe_pan_tilt_and_zoom_update_camera_pose_accurately() {
    let (root, _) = setup();
    root.run(
        r#"
        c.Focus = CFrame.new(0, 0, 0)
        c.CFrame = CFrame.new(0, 0, 10)
        assert(c:GetRenderCFrame() == c.CFrame)

        -- PanUnits(2) rotates 90 degrees around world Y about Focus: (0, 0, 10) -> (10, 0, 0), facing (-1, 0, 0)
        c:PanUnits(2)
        assert((c.CFrame.Position - Vector3.new(10, 0, 0)).Magnitude < 1e-4)
        assert((c.CFrame.LookVector - Vector3.new(-1, 0, 0)).Magnitude < 1e-4)
        assert(c.CoordinateFrame == c.CFrame)
        assert(c:GetRenderCFrame() == c.CFrame)

        -- Return back to (0, 0, 10) via PanUnits(-2)
        c:PanUnits(-2)
        assert((c.CFrame.Position - Vector3.new(0, 0, 10)).Magnitude < 1e-4)

        -- TiltUnits(3) pitches +30 degrees about Focus at radius 10 -> y = 5, z = 10*cos(30deg)
        c:TiltUnits(3)
        assert(math.abs(c.CFrame.Position.Y - 5.0) < 1e-4)
        assert(math.abs(c.CFrame.Position.Z - 10.0 * math.cos(math.rad(30))) < 1e-4)
        assert(math.abs((c.CFrame.Position - c.Focus.Position).Magnitude - 10.0) < 1e-4)

        -- Extreme TiltUnits clamps strictly at +80 deg and -80 deg without flipping
        c:TiltUnits(50)
        local up_elev = math.deg(math.atan2(c.CFrame.Position.Y, math.sqrt(c.CFrame.Position.X ^ 2 + c.CFrame.Position.Z ^ 2)))
        assert(math.abs(up_elev - 80.0) < 1e-3, "expected +80 deg clamp, got " .. tostring(up_elev))

        c:TiltUnits(-100)
        local down_elev = math.deg(math.atan2(c.CFrame.Position.Y, math.sqrt(c.CFrame.Position.X ^ 2 + c.CFrame.Position.Z ^ 2)))
        assert(math.abs(down_elev + 80.0) < 1e-3, "expected -80 deg clamp, got " .. tostring(down_elev))

        -- Zoom clamps to 0.5..=400 along (CFrame.Position - Focus.Position).Unit and returns true
        c.CFrame = CFrame.new(0, 0, 10)
        assert(c:Zoom(25) == true)
        assert((c.CFrame.Position - Vector3.new(0, 0, 25)).Magnitude < 1e-4)
        assert(c:Zoom(0.01) == true)
        assert((c.CFrame.Position - Vector3.new(0, 0, 0.5)).Magnitude < 1e-4)
        assert(c:Zoom(9999) == true)
        assert((c.CFrame.Position - Vector3.new(0, 0, 400)).Magnitude < 1e-3)
    "#,
    );
}

#[test]
fn interpolate_updates_pose_and_fires_interpolation_finished_sync_and_delayed() {
    let (root, _) = setup();
    root.run(
        r#"
        finished = 0
        c.InterpolationFinished:Connect(function()
            finished += 1
        end)

        -- Immediate fire when duration <= 0
        local target_pos = CFrame.new(4, 8, 12)
        local target_focus = CFrame.new(1, 2, 3)
        c:Interpolate(target_pos, target_focus, 0)
        assert(c.CFrame == target_pos and c.CoordinateFrame == target_pos)
        assert(c.Focus == target_focus)
    "#,
    );
    root.drain();
    root.run(
        r#"
        assert(finished == 1)

        c.CameraType=Enum.CameraType.Scriptable
        c:Interpolate(CFrame.new(10, 10, 10), CFrame.new(3, 4, 5), 1)
        assert(c.CFrame == CFrame.new(4, 8, 12))
        assert(c.Focus == CFrame.new(1, 2, 3))
        assert(finished == 1, "InterpolationFinished should wait for duration > 0")
    "#,
    );
    let advance = |dt| {
        super::super::playback::step(&root.lua, &root.world, dt).unwrap();
        root.drain();
    };
    advance(0.5);
    let actor = Vm::new(root.world.borrow().fork_for_actor("midway"));
    super::super::playback::step(&actor.lua, &actor.world, 1.).unwrap();
    actor.run("assert(workspace.CurrentCamera.CFrame.Position==Vector3.new(7,9,11))");
    root.run(r#"
        assert(c.CFrame.Position==Vector3.new(7,9,11) and c.Focus.Position==Vector3.new(2,3,4))
        assert(c.CFrame.LookVector:Dot((c.Focus.Position-c.CFrame.Position).Unit)>.99999)
        assert(finished==1)
        c:Interpolate(CFrame.new(21,25,31), CFrame.new(2,3,4), 2)
    "#);
    advance(1.);
    root.run("assert(finished==1 and c.CFrame.Position==Vector3.new(14,17,21))");
    advance(1.5);
    root.run("assert(c.CFrame.Position==Vector3.new(21,25,31) and c.Focus==CFrame.new(2,3,4))");
    advance(2.);
    root.run("assert(finished == 2)");
    root.run(r#"
        c:Interpolate(CFrame.new(1,2,3),CFrame.new(),1)
        c:Interpolate(CFrame.new(),CFrame.new(),0)
        other.InterpolationFinished:Connect(function() finished+=100 end)
        other:Interpolate(CFrame.new(4,5,6),CFrame.new(),1)
        other:Destroy()
    "#);
    advance(2.);
    root.run("assert(finished==3 and c.CFrame==CFrame.new())");
}

#[test]
fn part_render_cframe_is_its_cframe() {
    // Roblox (checked on a server): BasePart:GetRenderCFrame() equals part.CFrame, in or
    // out of the Workspace, and ignores extra arguments.
    let (root, _) = setup();
    root.run(
        r#"
        local p = Instance.new("Part")
        p.CFrame = CFrame.new(1, 2, 3) * CFrame.Angles(0, 1, 0)
        assert(p:GetRenderCFrame() == p.CFrame)
        p.Parent = workspace
        assert(p:GetRenderCFrame(5) == p.CFrame)
        assert(Instance.new("MeshPart"):GetRenderCFrame() == CFrame.new())
        assert(not pcall(function() return p.GetRenderCFrame(workspace) end))
        "#,
    );
}

#[test]
fn camera_takes_a_received_parts_cframe_in_its_wire_form() {
    // weird strict dad's CCTV does `workspace.CurrentCamera.CFrame = cam.CFrame`
    // with a received MeshPart's CFrame, which carries a rotation id or a packed
    // quaternion instead of nine numbers; Roblox takes it like any CFrame.
    let vm = Vm::new(
        world::World::from_snapshot(
            &json!({"version":1,"sequence":1,"display":{"size":[800,600]},"services":{"Workspace":"ws"},"nodes":[
                {"id":"ws","class_name":"Workspace","name":"Workspace","parent":null,"properties":{}},
                {"id":"axis","class_name":"Part","name":"Axis","parent":"ws","properties":{
                    "CFrame":{"$cframe":{"position":[1.0,2.0,3.0],"rotation_id":3}}},"received_creation_complete":true},
                {"id":"quat","class_name":"MeshPart","name":"Quat","parent":"ws","properties":{
                    "CFrame":{"$cframe":{"position":[-97.0,13.0,33.5],"rotation_id":0,"packed_rotation":"0000000000c0"}}},"received_creation_complete":true}
            ]}),
            None,
        )
        .unwrap(),
    );
    vm.run(
        r#"
        local c = Instance.new("Camera", workspace)
        workspace.CurrentCamera = c
        c.CameraType = Enum.CameraType.Scriptable
        for _, name in {"Axis", "Quat"} do
            local cf = workspace[name].CFrame
            c.CFrame = cf
            local got = c.CFrame
            assert((got.Position - cf.Position).Magnitude < 1e-4, name .. " position " .. tostring(got))
            for _, axis in {"LookVector", "UpVector", "RightVector"} do
                assert((got[axis] - cf[axis]).Magnitude < 1e-4, name .. " " .. axis .. " " .. tostring(got))
            end
            assert((c.CoordinateFrame.Position - cf.Position).Magnitude < 1e-4, name .. " CoordinateFrame")
        end
        "#,
    );
}

/// The Workspace and the place's saved Camera as a server replicates them,
/// with the Camera received first and a part after it.
fn received_place_nodes(with_camera: bool) -> Json {
    let mut nodes = vec![
        json!({"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true}),
        json!({"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true}),
    ];
    if with_camera {
        nodes.push(json!({"id":"srvcam","class_name":"Camera","name":"Camera","parent":"ws","server_owned":true,
            "received_creation_complete":true,"properties":{"FieldOfView":70,
            "CFrame":{"$cframe":{"position":[0,20,20],"rotation":[1,0,0,0,1,0,0,0,1]}}}}));
    }
    nodes.push(json!({"id":"floor","class_name":"Part","name":"Floor","parent":"ws","server_owned":true,
        "received_creation_complete":true,"properties":{"Anchored":true}}));
    Json::Array(nodes)
}

const ONE_CAMERA_LIKE_A_REAL_CLIENT: &str = r#"
    local cams, first = {}, nil
    for i, d in workspace:GetDescendants() do
        if i == 1 then first = d end
        if d:IsA("Camera") then table.insert(cams, d) end
    end
    local cc = workspace.CurrentCamera
    assert(#cams == 1, "cameras in workspace: " .. #cams)
    assert(cams[1] == cc, "the Workspace camera is not CurrentCamera")
    assert(workspace:FindFirstChild("Camera") == cc and workspace:FindFirstChildOfClass("Camera") == cc)
    assert(first == cc, "CurrentCamera is not the first descendant of workspace")
    assert(cc:GetFullName() == "Workspace.Camera")
    assert(cc.NearPlaneZ == -0.10000000149011612, tostring(cc.NearPlaneZ))
    assert(cc.CameraType == Enum.CameraType.Custom or cc.CameraType == Enum.CameraType.Scriptable, tostring(cc.CameraType))
"#;

/// A real 0.751 client renders with the Camera the place saved in its
/// Workspace: workspace has one Camera, "Workspace.Camera", the first
/// descendant of workspace and CurrentCamera, with NearPlaneZ -0.1 (read on
/// a real 0.751 client, 23 Dec 2026, Work at a Pizza Place). Rove used to keep
/// the received one and make a second camera of its own.
#[test]
fn received_workspace_camera_is_the_current_camera() {
    let root = Vm::new(world::World::from_snapshot(&json!({"version":1,"sequence":3,
        "services":{"Workspace":"ws"},"nodes":received_place_nodes(true)}), None).unwrap());
    root.run(ONE_CAMERA_LIKE_A_REAL_CLIENT);
    root.run(r#"
        local cc = workspace.CurrentCamera
        assert(cc.CameraType == Enum.CameraType.Custom)
        assert(cc.ViewportSize.X > 1, tostring(cc.ViewportSize))
    "#);
    assert_eq!(current(&root.world).as_deref(), Some("srvcam"));
    // The per-frame check keeps it, and an Actor sees the same camera.
    ensure_current_camera(&root.lua, &root.world).unwrap();
    root.run(ONE_CAMERA_LIKE_A_REAL_CLIENT);
    let actor = Vm::new(root.world.borrow().fork_for_actor("camera-reader"));
    assert_eq!(current(&actor.world).as_deref(), Some("srvcam"));
    actor.run("assert(workspace.CurrentCamera == workspace.Camera)");
}

/// The client may make its own camera before the place's Camera arrives in a
/// later receipt. It then adopts the received one, as a real client ends up
/// with only that camera (read on a real 0.751 client, 23 Dec 2026), keeping
/// what scripts set on the camera they had; CurrentCamera fires Changed and
/// the client's own camera is destroyed.
#[test]
fn client_camera_merges_into_a_workspace_camera_received_later() {
    let nodes = received_place_nodes(true);
    let early = Json::Array(nodes.as_array().unwrap().iter().filter(|n| n["id"] != "srvcam").cloned().collect());
    let root = Vm::new(world::World::from_snapshot(&json!({"version":1,"sequence":3,
        "services":{"Workspace":"ws"},"nodes":early}), None).unwrap());
    root.run(r#"
        own = workspace.CurrentCamera
        assert(own and own.Parent == workspace)
        own.CameraType = Enum.CameraType.Scriptable
        own.CFrame = CFrame.new(1, 2, 3)
        changes, removed = 0, 0
        workspace:GetPropertyChangedSignal("CurrentCamera"):Connect(function() changes += 1 end)
        own.Destroying:Connect(function() removed += 1 end)
    "#);
    let mut camera = nodes[2].clone();
    camera["parent"] = json!("ws");
    world::apply_delta_with_lua(&root.lua, &root.world, &json!({"version":1,"delta":true,"sequence":4,
        "actions":[{"kind":"create","sequence":4,"node":camera}]}), None).unwrap();
    root.drain();
    root.run(r#"
        local cc = workspace.CurrentCamera
        assert(cc ~= own and cc == workspace.Camera, "did not adopt the received camera")
        assert(own.Parent == nil and removed == 1, "client camera not destroyed")
        assert(changes == 1, "CurrentCamera Changed fired " .. changes)
        assert(cc.CameraType == Enum.CameraType.Scriptable, tostring(cc.CameraType))
        assert((cc.CFrame.Position - Vector3.new(1, 2, 3)).Magnitude < 1e-4, tostring(cc.CFrame))
    "#);
    root.run(r#"
        local cams = 0
        for _, d in workspace:GetDescendants() do if d:IsA("Camera") then cams += 1 end end
        assert(cams == 1, cams)
    "#);
}

/// Without a Workspace Camera from the server the client keeps its own; one
/// arriving after the join is just another Camera, and a script that
/// destroys the adopted camera gets a fresh one a frame later (see
/// current_camera_is_replaced_a_frame_after_nil_or_destroy).
#[test]
fn client_camera_stays_without_a_received_camera_and_after_the_join() {
    let root = Vm::new(world::World::from_snapshot(&json!({"version":1,"sequence":3,
        "services":{"Workspace":"ws"},"nodes":received_place_nodes(false)}), None).unwrap());
    root.run("own = workspace.CurrentCamera; assert(own.Parent == workspace and own.CameraType == Enum.CameraType.Custom)");
    let camera = received_place_nodes(true)[2].clone();
    root.world.borrow_mut().snapshot["initial_replication_complete"] = json!(true);
    world::apply_delta_with_lua(&root.lua, &root.world, &json!({"version":1,"delta":true,"sequence":5,
        "actions":[{"kind":"create","sequence":5,"node":camera}]}), None).unwrap();
    root.drain();
    root.run("assert(workspace.CurrentCamera == own and own.Parent == workspace)");

    let adopted = Vm::new(world::World::from_snapshot(&json!({"version":1,"sequence":3,
        "services":{"Workspace":"ws"},"nodes":received_place_nodes(true)}), None).unwrap());
    adopted.run("first = workspace.CurrentCamera; first:Destroy()");
    ensure_current_camera(&adopted.lua, &adopted.world).unwrap();
    adopted.run(r#"
        local cc = workspace.CurrentCamera
        assert(cc ~= first and cc.Parent == workspace and cc.CameraType == Enum.CameraType.Custom)
    "#);
}

/// The same with the received world behind a projected view, as a live
/// session holds it.
#[test]
fn projected_workspace_camera_is_the_current_camera() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":received_place_nodes(true)})).unwrap();
    let schema = Schema { version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
        events: vec![], strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0,
        decoded_bytes: 0 };
    let view = SharedWorldView::projected(store.view(), ProjectionContext::new(&schema, Default::default()).unwrap());
    let root = Vm::new(world::World::from_snapshot(&json!({"version":1,"sequence":1,
        "services":{"Workspace":"ws"},"nodes":[]}), Some(&view)).unwrap());
    root.run(ONE_CAMERA_LIKE_A_REAL_CLIENT);
    ensure_current_camera(&root.lua, &root.world).unwrap();
    root.run(ONE_CAMERA_LIKE_A_REAL_CLIENT);
    assert_eq!(current(&root.world).as_deref(), Some("srvcam"));
}
