use super::*;
use crate::rust_host::{self, scheduler};
use std::time::Duration;

struct Fixture {
    lua: Lua,
    ctx: WorldRef,
    scheduler: scheduler::SchedulerRef,
}
impl Fixture {
    fn new() -> Self {
        let lua = Lua::new();
        let ctx=Rc::new(RefCell::new(world::World::from_snapshot(&json!({"version":1,"sequence":1,"display":{"size":[800,600]},
            "input_capabilities":{"MouseEnabled":true,"TouchEnabled":true},"local_player":"lp",
            "services":{"Workspace":"ws","Players":"ps","UserInputService":"uis"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
            {"id":"ps","class_name":"Players","name":"Players","parent":"game","properties":{}},
            {"id":"lp","class_name":"Player","name":"Me","parent":"ps","properties":{"UserId":1}},
            {"id":"uis","class_name":"UserInputService","name":"UserInputService","parent":"game","properties":{}}
        ]}),None).unwrap()));
        let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
        scheduler::install(&lua, &scheduler).unwrap();
        rust_host::install_bindings(&lua, &ctx).unwrap();
        lua.load(
            r#"
            local c=Instance.new("Camera",workspace)
            c.CFrame=CFrame.identity
            c.FieldOfView=90
            workspace.CurrentCamera=c
            model=Instance.new("Model",workspace)
            part=Instance.new("Part",model)
            part.Anchored=true
            part.Size=Vector3.new(4,4,4)
            part.CFrame=CFrame.new(0,0,-10)
            model.PrimaryPart=part
            dd=Instance.new("DragDetector",model)
            dd.RunLocally=true
            dd.ResponseStyle=Enum.DragDetectorResponseStyle.Geometric
            user=game.Players.LocalPlayer
            events=""
            dd.DragStart:Connect(function(p,r,v,h,t,vr,k)
                assert(p==user and t==part and typeof(r)=="Ray" and typeof(h)=="CFrame")
                assert(typeof(v)=="CFrame" and not vr and k==false)
                events..="s"
            end)
            dd.DragContinue:Connect(function(p,r,v,vr,k)
                assert(p==user and typeof(r)=="Ray" and typeof(v)=="CFrame")
                events..="c"
            end)
            dd.DragEnd:Connect(function(p) assert(user==p);events..="e" end)
        "#,
        )
        .exec()
        .unwrap();
        Self {
            lua,
            ctx,
            scheduler,
        }
    }
    fn send(&self, phase: &str, kind: &str, x: f64) {
        action(
            &self.lua,
            &self.ctx,
            &json!({"events":[{"phase":phase,"input_type":kind,"input_id":"pointer","position":[x,300,0]}]}),
        )
        .unwrap();
        let report = scheduler::step(
            &self.lua,
            &self.scheduler,
            Instant::now(),
            Duration::from_millis(100),
        );
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    fn run(&self, code: &str) {
        self.lua.load(code).exec().unwrap();
    }
}

#[test]
fn scriptable_drag_hit_permission_constraints_and_disconnect() {
    let f = Fixture::new();
    f.run(
        r#"
        dd.DragStyle=Enum.DragDetectorDragStyle.Scriptable
        dd.PermissionPolicy=Enum.DragDetectorPermissionPolicy.Scriptable
        allow=false
        dd:SetPermissionPolicyFunction(function(p,t) checked=p==user and t==part;return allow end)
        dd:SetDragStyleFunction(function(r)
            assert(typeof(r)=="Ray")
            if not hold then return CFrame.new(2,0,-10) end
        end)
        local low=dd:AddConstraintFunction(1,function(cf) return cf+CFrame.identity.RightVector end)
        high=dd:AddConstraintFunction(2,function(cf) return CFrame.new(cf.Position*2) end)
        assert(typeof(low)=="RBXScriptConnection" and high.Connected)
    "#,
    );
    f.send("begin", "MouseButton1", 400.);
    f.send("end", "MouseButton1", 400.);
    f.run("assert(checked and events=='');allow=true");
    f.send("begin", "MouseButton1", 400.);
    f.run("assert(events=='s',events)");
    f.send("change", "MouseMovement", 795.);
    f.run("assert(part.Position.X==5,tostring(part.Position));assert(dd.DragFrame.X==5);high:Disconnect();assert(not high.Connected)");
    f.send("change", "MouseMovement", 710.);
    f.run("assert(part.Position.X==3);hold=true;dd:RestartDrag()");
    f.send("change", "MouseMovement", 710.);
    f.send("end", "MouseButton1", 710.);
    f.run("assert(part.Position.X==3);assert(events=='sccce',events)");
}

#[test]
fn rebase_constrained_drag_and_measure_reach_from_the_character() {
    let f = Fixture::new();
    f.run(
        r#"
        character=Instance.new("Model",workspace)
        user.Character=character
        root=Instance.new("Part",character)
        root.Name="HumanoidRootPart";root.Anchored=true
        root.CFrame=CFrame.new(60,0,-5)
        dd.MaxActivationDistance=10
        dd.DragStyle=Enum.DragDetectorDragStyle.TranslateViewPlane
    "#,
    );
    f.send("begin", "MouseButton1", 400.);
    f.send("end", "MouseButton1", 400.);
    f.run("assert(events=='');dd.MaxActivationDistance=5;root.CFrame=CFrame.new(0,0,-5)");
    f.send("begin", "MouseButton1", 400.);
    f.run("assert(events=='s',events);dd.MinDragTranslation=Vector3.new(-1,0,0);dd.MaxDragTranslation=Vector3.new(1,0,0)");
    f.send("change", "MouseMovement", 650.);
    f.run("assert(part.Position.X==1);dd.MinDragTranslation=Vector3.zero;dd.MaxDragTranslation=Vector3.zero;dd:RestartDrag()");
    f.send("change", "MouseMovement", 650.);
    f.run("assert(math.abs(part.Position.X-1)<.001,tostring(part.Position))");
    f.send("end", "MouseButton1", 650.);
}

#[test]
fn drag_reference_follows_moving_attachment_and_holds_physical_target() {
    let f = Fixture::new();
    f.run(
        r#"
        local a=Instance.new("Part",workspace)
        a.CFrame=CFrame.new(20,10,-10);a.Anchored=true
        ref=Instance.new("Attachment",a); ref.CFrame=CFrame.Angles(0,math.pi/2,0)
        dd.ReferenceInstance=ref
        dd.DragStyle=Enum.DragDetectorDragStyle.Scriptable
        dd:SetDragStyleFunction(function() return ref.WorldCFrame*CFrame.new(1,0,0) end)
    "#,
    );
    f.send("begin", "MouseButton1", 400.);
    f.send("change", "MouseMovement", 500.);
    f.run(
        r#"
        assert((dd.DragFrame.Position-Vector3.xAxis).Magnitude<0.001)
        assert((part.Position-Vector3.new(20,10,-11)).Magnitude<0.001,tostring(part.Position))
        ref.Position=Vector3.new(2,0,0)
        part.Anchored=false;dd.ResponseStyle=Enum.DragDetectorResponseStyle.Physical
    "#,
    );
    let now = Instant::now();
    drag::hold(&f.lua, &f.ctx, now + Duration::from_millis(20)).unwrap();
    f.run("assert(part.AssemblyLinearVelocity.X>0)");
    f.send("end", "MouseButton1", 500.);
}

#[test]
fn touch_drag_updates_relative_frame_and_respects_custom_response() {
    let f = Fixture::new();
    f.run(
        r#"
        dd.DragStyle=Enum.DragDetectorDragStyle.TranslateViewPlane
        dd.ResponseStyle=Enum.DragDetectorResponseStyle.Custom
        dd.MinDragTranslation=Vector3.new(-1,0,0);dd.MaxDragTranslation=Vector3.new(1,0,0)
    "#,
    );
    f.send("begin", "Touch", 400.);
    f.send("change", "Touch", 550.);
    f.run("assert(dd.DragFrame.X==1,tostring(dd.DragFrame));assert(part.Position.X==0)");
    f.run("dd.Enabled=false");
    f.send("change", "Touch", 540.);
    f.send("end", "Touch", 540.);
    f.run("assert(events=='sce',events)");
}
