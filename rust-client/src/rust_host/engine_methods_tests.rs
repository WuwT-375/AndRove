use crate::rust_host::editable_tests::setup;
use crate::rust_host::scheduler;
#[path = "api_contracts_tests.rs"]
mod contracts;
use mlua::Result;
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

fn scheduler_for(lua: &mlua::Lua) -> Result<scheduler::SchedulerRef> {
    let s = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(lua, &s)?;
    Ok(s)
}
fn tick(lua: &mlua::Lua, s: &scheduler::SchedulerRef) {
    let report = scheduler::step(lua, s, Instant::now(), Duration::from_millis(60));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

#[test]
fn vehicle_controls_stay_suspended_until_neutral_after_chat_or_focus_loss() -> Result<()> {
    use crate::rust_host::input;
    use serde_json::json;
    let (lua,ctx)=setup()?;
    let _sched=scheduler_for(&lua)?;
    input::update_capabilities(&lua,&json!({"GamepadEnabled":true}))?;
    lua.load(r#"
        seat=Instance.new("VehicleSeat",workspace)
        local model=Instance.new("Model",workspace)
        local h=Instance.new("Humanoid",model)
        Instance.new("Part",model).Name="HumanoidRootPart"
        local player=game:GetService("Players").LocalPlayer
        player.Character=model
        box=Instance.new("TextBox",player.PlayerGui)
        seat:Sit(h)
        function axes(t,s)
            assert(seat.ThrottleFloat==t and seat.SteerFloat==s,
                tostring(seat.ThrottleFloat)..","..tostring(seat.SteerFloat))
        end
    "#).exec()?;
    let stick=|x:f64| input::action(&lua,&ctx,&json!([{
        "input_type":"Gamepad1","key_code":"Thumbstick1","phase":"change","position":[x,0,0]
    }]));
    let pedal=|phase:&str,z:f64| input::action(&lua,&ctx,&json!([{
        "input_type":"Gamepad1","key_code":"ButtonR2","phase":phase,"position":[0,0,z]
    }]));
    stick(0.75)?;
    pedal("begin",0.5)?;
    lua.load("axes(1,.75); box:CaptureFocus(); axes(0,0); box:ReleaseFocus()").exec()?;
    pedal("change",0.6)?;
    stick(0.625)?;
    lua.load(r#"
        axes(0,0)
        local u=game:GetService("UserInputService")
        assert(u:IsGamepadButtonDown("Gamepad1","ButtonR2"))
        for _,input in u:GetGamepadState("Gamepad1") do
            if input.KeyCode==Enum.KeyCode.Thumbstick1 then assert(input.Position.X==.625) end
        end
    "#).exec()?;
    stick(0.125)?;
    stick(-0.5)?;
    lua.load("axes(0,-.5)").exec()?;
    pedal("end",0.)?;
    pedal("begin",0.3)?;
    lua.load("axes(1,-.5)").exec()?;
    input::action(&lua,&ctx,&json!([{"input_type":"Focus","phase":"end"}]))?;
    stick(0.5)?;
    lua.load("axes(0,0)").exec()?;
    input::action(&lua,&ctx,&json!([{"input_type":"Focus","phase":"begin"}]))?;
    stick(0.75)?;
    lua.load("axes(0,0)").exec()?;
    stick(0.)?;
    stick(0.5)?;
    lua.load("axes(0,.5)").exec()
}

#[test]
fn vehicle_gamepad_priority_deadzone_and_reconnect() -> Result<()> {
    use crate::rust_host::input;
    use serde_json::json;
    let (lua, ctx) = setup()?;
    let _sched = scheduler_for(&lua)?;
    let gamepads = |enabled: bool| input::update_capabilities(&lua, &json!({"GamepadEnabled":enabled}));
    gamepads(true)?;
    lua.load(r#"
        seat=Instance.new("VehicleSeat",workspace)
        local model=Instance.new("Model",workspace)
        local h=Instance.new("Humanoid",model)
        Instance.new("Part",model).Name="HumanoidRootPart"
        game:GetService("Players").LocalPlayer.Character=model
        seat:Sit(h)
        function axes(x,y)
            assert(math.abs(seat.SteerFloat-x)<.00001 and math.abs(seat.ThrottleFloat-y)<.00001,
                tostring(seat.SteerFloat)..","..tostring(seat.ThrottleFloat))
        end
    "#).exec()?;
    let stick = |device: &str,x: f64,y: f64| input::action(&lua,&ctx,&json!([{
        "input_type":device,"key_code":"Thumbstick1","phase":"change","position":[x,y,0]
    }]));
    stick("Gamepad4",0.15,0.15)?;
    lua.load("axes(.15,.15)").exec()?;
    stick("Gamepad4",0.,0.2)?;
    lua.load("axes(0,0)").exec()?;
    stick("Gamepad4",0.5,0.75)?;
    stick("Gamepad8",-1.,-1.)?;
    lua.load("axes(.5,.75)").exec()?;
    input::update_capabilities(&lua,&json!({"KeyboardEnabled":true}))?;
    let key = |name:&str,phase:&str| input::action(&lua,&ctx,&json!([{
        "input_type":"Keyboard","key_code":name,"phase":phase
    }]));
    key("W","begin")?;
    key("Up","begin")?;
    key("S","begin")?;
    lua.load("axes(.5,0)").exec()?;
    key("W","end")?;
    key("A","begin")?;
    key("D","begin")?;
    stick("Gamepad4",-0.25,-0.5)?;
    lua.load("axes(0,0)").exec()?;
    key("S","end")?;
    key("A","end")?;
    lua.load("axes(1,1)").exec()?;
    key("D","end")?;
    key("Up","end")?;
    lua.load("axes(-.25,-.5)").exec()?;
    input::action(&lua,&ctx,&json!([{"input_type":"Gamepad2","key_code":"ButtonX","phase":"begin"}]))?;
    lua.load("axes(0,0)").exec()?;
    stick("Gamepad2",-0.5,0.25)?;
    stick("Gamepad4",1.,1.)?;
    lua.load("axes(-.5,.25)").exec()?;
    let pedal = |slot: &str, key: &str, phase: &str| input::action(&lua,&ctx,&json!([{
        "input_type":slot,"key_code":key,"phase":phase
    }]));
    pedal("Gamepad4","ButtonL2","begin")?;
    lua.load("axes(-.5,.25)").exec()?;
    pedal("Gamepad2","ButtonR2","begin")?;
    lua.load("axes(-.5,1)").exec()?;
    let device = |slot: &str, phase: &str| input::action(&lua, &ctx, &json!([{
        "input_type":slot,"phase":phase
    }]));
    device("Gamepad2","disconnect")?;
    lua.load("axes(1,0)").exec()?;
    device("Gamepad1","connect")?;
    lua.load("axes(0,0)").exec()?;
    device("Gamepad1","disconnect")?;
    lua.load("axes(1,0)").exec()?;
    pedal("Gamepad4","ButtonL2","end")?;
    lua.load("axes(1,1)").exec()?;
    gamepads(false)?;
    lua.load("axes(0,0)").exec()?;
    gamepads(true)?;
    stick("Gamepad8",0.,-0.75)?;
    lua.load("axes(0,-.75)").exec()?;
    input::action(&lua,&ctx,&json!([{"input_type":"Gamepad8","key_code":"ButtonR2","phase":"begin"}]))?;
    lua.load("axes(0,.25)").exec()?;
    input::action(&lua,&ctx,&json!([{"input_type":"Focus","phase":"end"}]))?;
    lua.load("axes(0,0)").exec()
}

#[test]
fn vehicle_triggers_drive_sleeping_wheels_and_cancel_on_disconnect() -> Result<()> {
    use crate::rust_host::{frame_phases::local_physics::step_auto, input};
    use serde_json::json;
    let (lua, ctx) = setup()?;
    let _sched = scheduler_for(&lua)?;
    input::update_capabilities(&lua, &json!({"GamepadEnabled":true}))?;
    lua.load(r#"
        workspace.Gravity=0
        seat=Instance.new("VehicleSeat",workspace)
        seat.Anchored=true
        seat.MaxSpeed,seat.Torque,seat.TurnSpeed=20,100000,2
        wheel=Instance.new("Part",workspace)
        wheel.Size=Vector3.new(1,4,4)
        wheel.Position=Vector3.new(3,0,0)
        wheel.CanCollide=false
        local axle=Instance.new("Rotate",seat)
        axle.Part0,axle.Part1=seat,wheel
        axle.C1=CFrame.Angles(0,math.pi/2,0)
        axle.C0=CFrame.new(3,0,0)*axle.C1
        local model=Instance.new("Model",workspace)
        local h=Instance.new("Humanoid",model)
        Instance.new("Part",model).Name="HumanoidRootPart"
        game:GetService("Players").LocalPlayer.Character=model
        seat:Sit(h)
        function speed(expected)
            local actual=wheel.AssemblyAngularVelocity.X
            assert(math.abs(actual-expected)<.001,tostring(actual).." expected "..expected)
        end
    "#).exec()?;
    let frame = || step_auto(&lua, &ctx, 1./60.);
    let pad = |key, phase, pos: [f64;3]| input::action(&lua,&ctx,&json!([{
        "input_type":"Gamepad1","key_code":key,"phase":phase,"position":pos
    }]));
    for _ in 0..4 { frame()?; }
    lua.load("speed(0)").exec()?;
    pad("ButtonR2","begin",[0.,0.,0.3])?;
    frame()?;
    lua.load("assert(seat.ThrottleFloat==1,'accelerator'); speed(-10)").exec()?;
    pad("Thumbstick1","change",[0.5,-0.25,0.])?;
    frame()?;
    lua.load("assert(seat.ThrottleFloat==.75); speed(-6)").exec()?;
    pad("ButtonL2","begin",[0.,0.,1.])?;
    frame()?;
    lua.load("assert(seat.ThrottleFloat==-.25); speed(4)").exec()?;
    pad("ButtonR2","end",[0.;3])?;
    frame()?;
    lua.load("speed(10)").exec()?;
    input::update_capabilities(&lua, &json!({"GamepadEnabled":false}))?;
    frame()?;
    lua.load("assert(seat.ThrottleFloat==0 and seat.SteerFloat==0)").exec()
}

#[test]
fn default_controller_and_local_vehicle_input_follow_occupancy() -> Result<()> {
    let (lua, ctx) = setup()?;
    let _sched = scheduler_for(&lua)?;
    use crate::rust_host::input;
    use serde_json::json;
    input::update_capabilities(&lua,&json!({"GamepadEnabled":true,"KeyboardEnabled":true}))?;
    lua.load(r#"
        local service=game:GetService("ControllerService")
        local controller=service:FindFirstChildOfClass("HumanoidController")
        assert(controller and controller.Parent==service)
        assert(game:GetService("ControllerService")==service and #service:GetChildren()==1)
        controller:BindButton(Enum.Button.Jump,"jump")
        seat=Instance.new("VehicleSeat",workspace)
        local model=Instance.new("Model",workspace)
        h=Instance.new("Humanoid",model)
        Instance.new("Part",model).Name="HumanoidRootPart"
        player=game:GetService("Players").LocalPlayer
        player.Character=model
        local vim=game:GetService("VirtualInputManager")
        function key(k,d) vim:SendKeyEvent(d,Enum.KeyCode[k],false,nil) end
        key("W",true)
        assert(seat.Throttle==0)
        seat:Sit(h)
        assert(seat.Throttle==1 and seat.Occupant==h,"held throttle")
        key("Left",true)
        assert(seat.Steer==-1)
        key("S",true)
        assert(seat.Throttle==0)
        key("S",false)
        seat.SteerFloat=.5
        key("Left",false)
        assert(seat.SteerFloat==.5)
        h.Sit=false
        assert(seat.Throttle==0 and seat.SteerFloat==.5)
        key("W",false)
        seat:Sit(h)
    "#).exec()?;
    input::action(&lua,&ctx,&json!([{"input_type":"Keyboard","key_code":"W","phase":"begin","processed":true}]))?;
    lua.load("assert(seat.Throttle==0); key('W',false)").exec()?;
    input::action(&lua,&ctx,&json!([{"input_type":"Gamepad1","key_code":"Thumbstick1","phase":"change","position":[0.25,-0.75,0]}]))?;
    lua.load("assert(seat.SteerFloat==.25 and seat.ThrottleFloat==-.75)").exec()?;
    input::update_capabilities(&lua,&json!({"GamepadEnabled":false}))?;
    lua.load(r#"
        assert(seat.SteerFloat==0 and seat.ThrottleFloat==0)
        local box=Instance.new("TextBox",player.PlayerGui)
        key("W",true)
        box:CaptureFocus()
        assert(seat.Throttle==0,"typing should cancel driving")
        key("W",false)
        box:ReleaseFocus()
        key("Up",true)
        assert(seat.Throttle==1)
        player.Character=nil
        assert(seat.Throttle==0)
    "#).exec()
}

#[test]
fn skateboard_generated_mount_retires_with_rider_or_board() -> Result<()> {
    for change in [
        "rider.Health=0",
        "motor.Enabled=false",
        "motor:Destroy()",
        "model.Parent=nil",
        "board.Parent=nil",
        "player.Character=Instance.new('Model',workspace)",
        "rider:Destroy()",
        "root:Destroy()",
    ] {
        let (lua, _w) = setup()?;
        let sched = scheduler_for(&lua)?;
        lua.load(r#"
            board=Instance.new("SkateboardPlatform",workspace)
            board.Anchored=true
            board.Size=Vector3.new(4,1,8)
            board.Position=Vector3.new(0,50,0)
            player=game:GetService("Players").LocalPlayer
            function mount()
                model=Instance.new("Model",workspace)
                rider=Instance.new("Humanoid",model)
                rider.EvaluateStateMachine=false
                rider.BreakJointsOnDeath=false
                root=Instance.new("Part",model)
                root.Name="HumanoidRootPart"
                root.Size=Vector3.new(2,2,2)
                root.Position=Vector3.new(0,51.5,0)
                player.Character=model
                workspace:StepPhysics(1/60)
                assert(board.ControllingHumanoid==rider,"mount failed")
            end
            mount()
            motor=board:FindFirstChildOfClass("Motor6D")
            ctrl=board.Controller
            leaves=0
            board.Unequipped:Connect(function() leaves+=1 end)
        "#).exec()?;
        lua.load(change).exec()?;
        lua.load(r#"
            workspace:StepPhysics(1/60)
            workspace:StepPhysics(1/60)
            assert(motor.Parent==nil,"stale motor")
            assert(ctrl.Parent==nil and board.Controller==nil,"stale controller")
            assert(board.ControllingHumanoid==nil,"stale rider")
        "#).set_name(change).exec()?;
        tick(&lua, &sched);
        if change != "rider:Destroy()" {
            lua.load("assert(leaves==1,leaves)").set_name(change).exec()?;
        }
        lua.load("model:Destroy(); board.Parent=workspace; mount()").set_name(change).exec()?;
    }
    Ok(())
}

#[test]
fn skateboard_contact_mount_and_escape_require_new_contact_to_remount() -> Result<()> {
    let (lua, _w) = setup()?;
    let sched = scheduler_for(&lua)?;
    lua.load(r#"
        local board=Instance.new("SkateboardPlatform",workspace)
        board.Anchored=true
        board.Size=Vector3.new(4,1,8)
        board.CFrame=CFrame.new(0,50,0)*CFrame.Angles(0,math.pi/2,0)
        local model=Instance.new("Model",workspace)
        local rider=Instance.new("Humanoid",model)
        rider.EvaluateStateMachine=false
        local root=Instance.new("Part",model)
        root.Name="HumanoidRootPart"
        root.Size=Vector3.new(2,2,2)
        root.Position=Vector3.new(3,51.5,0)
        game:GetService("Players").LocalPlayer.Character=model
        local function step() workspace:StepPhysics(1/60) end
        mounts,leaves=0,0
        board.Equipped:Connect(function() mounts+=1 end)
        board.Unequipped:Connect(function() leaves+=1 end)
        step()
        assert(board.ControllingHumanoid==rider,"did not mount")
        local motor=board:FindFirstChildOfClass("Motor6D")
        assert(motor and motor.Part1==root)
        step()
        assert((root.Position-Vector3.new(3,51.5,0)).Magnitude<.01,"mount moved rider")
        local vim=game:GetService("VirtualInputManager")
        vim:SendKeyEvent(true,Enum.KeyCode.Escape,false,nil)
        vim:SendKeyEvent(false,Enum.KeyCode.Escape,false,nil)
        for i=1,4 do step() end
        assert(motor.Parent==nil and board.Controller==nil,"remounted without leaving")
        root.Position=Vector3.new(10,51.5,0)
        step()
        root.Position=Vector3.new(0,51.5,0)
        step()
        assert(board.ControllingHumanoid==rider,"no remount")
    "#).exec()?;
    tick(&lua, &sched);
    lua.load("assert(mounts==2 and leaves==1)").exec()
}

#[test]
fn skateboard_auto_wakes_from_rest_tracks_keys_and_releases_pinned_rider() -> Result<()> {
    use crate::rust_host::frame_phases::local_physics::step_auto;
    let (lua, world) = setup()?;
    let _sched = scheduler_for(&lua)?;
    lua.load(r#"
        local floor=Instance.new("Part",workspace)
        floor.Anchored=true
        floor.Size=Vector3.new(100,2,100)
        floor.Position=Vector3.new(0,48,0)
        board=Instance.new("SkateboardPlatform",workspace)
        board.Size=Vector3.new(2,2,4)
        board.Position=Vector3.new(0,50,0)
        board.Anchored=true
        local model=Instance.new("Model",workspace)
        rider=Instance.new("Humanoid",model)
        rider.EvaluateStateMachine=false
        local root=Instance.new("Part",model)
        root.Name="HumanoidRootPart"
        root.Position=board.Position
        root.CanCollide=false
        game:GetService("Players").LocalPlayer.Character=model
        motor=Instance.new("Motor6D",board)
        motor.Part0,motor.Part1=board,root
        local vim=game:GetService("VirtualInputManager")
        function push(down)
            vim:SendKeyEvent(down,Enum.KeyCode.W,false,nil)
        end
    "#).exec()?;
    let frame = || step_auto(&lua, &world, 1./60.);
    frame()?;
    lua.load("assert(board.ControllingHumanoid==rider,'idle mount'); ctrl=board.Controller").exec()?;
    frame()?;
    frame()?;
    lua.load("push(true)").exec()?;
    frame()?;
    lua.load("assert(ctrl.Throttle==1,'idle key'); board.Anchored=false").exec()?;
    for _ in 0..8 { frame()?; }
    lua.load("assert(board.Position.Z<0,'no drive'); push(false)").exec()?;
    for _ in 0..12 { frame()?; }
    lua.load("assert(ctrl.Throttle==0 and math.abs(board.AssemblyLinearVelocity.Z)<.001,'no brake')").exec()?;
    for _ in 0..4 { frame()?; }
    let before = crate::rust_host::frame_phases::local_physics::simulation_runs(&lua);
    for _ in 0..10 { frame()?; }
    assert_eq!(crate::rust_host::frame_phases::local_physics::simulation_runs(&lua), before);
    use crate::rust_host::input;
    use serde_json::json;
    input::update_capabilities(&lua, &json!({"GamepadEnabled":true}))?;
    let stick = |x: f64, y: f64| input::action(&lua, &world, &json!([{
        "input_type":"Gamepad1","key_code":"Thumbstick1","phase":"change","position":[x,y,0]
    }]));
    stick(0.1, 0.1)?;
    frame()?;
    lua.load("assert(ctrl.Throttle==0 and ctrl.Steer==0)").exec()?;
    stick(-0.25, 0.5)?;
    frame()?;
    lua.load(r#"
        assert(ctrl.Throttle==.5 and ctrl.Steer==-.25)
        assert(board.AssemblyLinearVelocity.Z<0, "stick did not wake board")
        push(true)
    "#).exec()?;
    frame()?;
    lua.load("assert(ctrl.Throttle==1 and ctrl.Steer==-.25); push(false)").exec()?;
    frame()?;
    lua.load("assert(ctrl.Throttle==.5)").exec()?;
    input::action(&lua,&world,&json!([{"input_type":"Focus","phase":"end"}]))?;
    frame()?;
    lua.load("assert(ctrl.Throttle==0 and ctrl.Steer==0)").exec()?;
    input::action(&lua,&world,&json!([{"input_type":"Focus","phase":"begin"}]))?;
    stick(0., -0.75)?;
    frame()?;
    lua.load("assert(ctrl.Throttle==-.75)").exec()?;
    input::update_capabilities(&lua, &json!({"GamepadEnabled":false}))?;
    for _ in 0..12 { frame()?; }
    lua.load("assert(ctrl.Throttle==0 and ctrl.Steer==0)").exec()?;
    lua.load("push(true)").exec()?;
    frame()?;
    lua.load("assert(board.AssemblyLinearVelocity.Z<0,'sleeping board did not wake'); board.Anchored=true").exec()?;
    frame()?;
    lua.load("motor.Enabled=false").exec()?;
    frame()?;
    lua.load("assert(ctrl.Parent==nil and board.ControllingHumanoid==nil,'pinned release')").exec()
}

#[test]
fn skateboard_ground_drive_brakes_and_leaves_the_floor() -> Result<()> {
    let (lua, _w) = setup()?;
    let sched = scheduler_for(&lua)?;
    lua.load(r#"
        local floor=Instance.new("Part",workspace)
        floor.Anchored=true
        floor.Size=Vector3.new(100,2,100)
        floor.Position=Vector3.new(0,48,0)
        local board=Instance.new("SkateboardPlatform",workspace)
        board.Size=Vector3.new(2,2,4)
        board.Position=Vector3.new(0,50,0)
        board.CustomPhysicalProperties=PhysicalProperties.new(1,.5,0,1,100)
        local model=Instance.new("Model",workspace)
        local h=Instance.new("Humanoid",model)
        h.EvaluateStateMachine=false
        local root=Instance.new("Part",model)
        root.Name="HumanoidRootPart"
        root.Position=board.Position
        root.CanCollide=false
        local motor=Instance.new("Motor6D",board)
        motor.Part0,motor.Part1=board,root
        local function step() workspace:StepPhysics(1/60) end
        states={}
        board.MoveStateChanged:Connect(function(new,old)
            table.insert(states,old.Name..">"..new.Name)
        end)
        for i=1,10 do board.Throttle=1 step() end
        assert(board.Throttle==0)
        local speed=-board.AssemblyLinearVelocity.Z
        assert(speed>1 and board.Position.Z<0,tostring(board.AssemblyLinearVelocity))
        board.StickyWheels=false
        board.Throttle=0
        step()
        local coast=-board.AssemblyLinearVelocity.Z
        assert(coast>0 and coast<speed,coast)
        board.StickyWheels=true
        for i=1,10 do step() end
        assert(math.abs(board.AssemblyLinearVelocity.Z)<.001,"brake")
        floor:Destroy()
        board.Throttle=1
        board.Steer=1
        step()
        assert(board.AssemblyLinearVelocity.Y<0 and math.abs(board.AssemblyLinearVelocity.Z)<.001)
        assert(board.Steer==0 and math.abs(board.AssemblyAngularVelocity.Y)<.001)
    "#).exec()?;
    tick(&lua, &sched);
    lua.load(r#"
        local actual=table.concat(states,",")
        assert(actual=="Stopped>Pushing,Pushing>Coasting,Coasting>Stopping,Stopping>Stopped,Stopped>AirFree",actual)
    "#).exec()
}

#[test]
fn skateboard_pushes_back_on_a_free_platform() -> Result<()> {
    let (lua, _w) = setup()?;
    lua.load(r#"
        local function part(class,y,size)
            local p=Instance.new(class,workspace)
            p.Size=size
            p.Position=Vector3.new(0,y,0)
            p.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
            return p
        end
        local floor=part("Part",46,Vector3.new(100,2,100))
        floor.Anchored=true
        local platform=part("Part",48,Vector3.new(12,2,12))
        local board=part("SkateboardPlatform",50,Vector3.new(2,2,4))
        local model=Instance.new("Model",workspace)
        local h=Instance.new("Humanoid",model)
        h.EvaluateStateMachine=false
        local root=Instance.new("Part",model)
        root.Name="HumanoidRootPart"
        root.Position=board.Position
        root.CanCollide=false
        local motor=Instance.new("Motor6D",board)
        motor.Part0,motor.Part1=board,root
        board.Throttle,board.Steer=1,1
        workspace:StepPhysics(1/60)
        local a,b=board.AssemblyLinearVelocity,platform.AssemblyLinearVelocity
        assert(a.Z<0 and b.Z>0, tostring(a).." vs "..tostring(b))
        local momentum=a*board.AssemblyMass+b*platform.AssemblyMass
        assert(math.abs(momentum.Z)<.001,tostring(momentum))
        assert(board.AssemblyAngularVelocity.Y<0 and platform.AssemblyAngularVelocity.Y>0)
    "#).exec()
}

#[test]
fn skateboard_tracks_turntable_spin_and_releases_in_air() -> Result<()> {
    let (lua, _w) = setup()?;
    lua.load(r#"
        local floor=Instance.new("Part",workspace)
        floor.Anchored=true
        floor.Size=Vector3.new(100,2,100)
        floor.Position=Vector3.new(0,48,0)
        local board=Instance.new("SkateboardPlatform",workspace)
        board.Size=Vector3.new(2,2,4)
        board.Position=Vector3.new(0,50,0)
        local model=Instance.new("Model",workspace)
        local h=Instance.new("Humanoid",model)
        h.EvaluateStateMachine=false
        local root=Instance.new("Part",model)
        root.Name="HumanoidRootPart"
        root.Position=board.Position
        root.CanCollide=false
        local motor=Instance.new("Motor6D",board)
        motor.Part0,motor.Part1=board,root
        for _,spin in {.5,-.5,0,.5} do
            floor.AssemblyAngularVelocity=Vector3.yAxis*spin
            for _=1,10 do workspace:StepPhysics(1/60) end
            local yaw=board.AssemblyAngularVelocity.Y
            assert(math.abs(yaw-spin)<.001, tostring(yaw).." expected "..spin)
            assert(board.AssemblyLinearVelocity.Magnitude<.001)
        end
        floor.Parent=nil
        workspace:StepPhysics(1/60)
        assert(board.AssemblyLinearVelocity.Y<0)
        assert(math.abs(board.AssemblyAngularVelocity.Y-.5)<.001)
        floor.Parent=workspace
        -- Move the center of mass without moving the board's root.
        local ballast=Instance.new("Part",workspace)
        ballast.CanCollide=false
        ballast.Size=Vector3.new(2,2,4)
        ballast.CFrame=board.CFrame*CFrame.new(2,0,0)
        board.RootPriority=127
        local weld=Instance.new("WeldConstraint",board)
        weld.Part0,weld.Part1=board,ballast
        for _=1,15 do workspace:StepPhysics(1/60) end
        local center=board.AssemblyCenterOfMass
        assert((center-board.Position).Magnitude>.25)
        local expected=floor:GetVelocityAtPosition(center)
        assert((board.AssemblyLinearVelocity-expected).Magnitude<.002,
            tostring(board.AssemblyLinearVelocity).." expected "..tostring(expected))
        -- An asymmetric body can tumble in free flight. Its angular
        -- momentum, not each component of angular velocity, is invariant.
        local function momentum()
            return board:AngularAccelerationToTorque(board.AssemblyAngularVelocity)
        end
        assert(math.abs(board.AssemblyAngularVelocity.Y-.5)<.001)
        local initial=momentum()
        floor:Destroy()
        workspace:StepPhysics(1/60)
        assert(board.AssemblyLinearVelocity.Y<0)
        assert((momentum()-initial).Magnitude<initial.Magnitude*.001,
            tostring(momentum()).." before "..tostring(initial))
    "#).exec()
}

#[test]
fn filtered_skateboard_drive_follows_the_mounted_rigid_assembly() -> Result<()> {
    let (lua, _w) = setup()?;
    lua.load(r#"
        local floor = Instance.new("Part", workspace)
        floor.Anchored = true
        floor.Size = Vector3.new(100,2,100)
        floor.Position = Vector3.new(0,48,0)
        local board = Instance.new("SkateboardPlatform", workspace)
        board.Size = Vector3.new(2,2,4)
        board.Position = Vector3.new(0,50,0)
        local model = Instance.new("Model", workspace)
        local h = Instance.new("Humanoid", model)
        h.EvaluateStateMachine = false
        local root = Instance.new("Part", model)
        root.Name = "HumanoidRootPart"
        root.Position = board.Position
        root.CanCollide = false
        local motor = Instance.new("Motor6D", board)
        motor.Part0, motor.Part1 = board, root
        local limb = Instance.new("Part", model)
        limb.Position = root.Position
        limb.CanCollide, limb.Massless = false, true
        local weld = Instance.new("WeldConstraint", root)
        weld.Part0, weld.Part1 = root, limb
        board.Throttle, board.Steer = 1, 1
        workspace:StepPhysics(1/15, {floor})
        assert(not board.Controller and board.Throttle == 1 and board.Steer == 1)
        workspace:StepPhysics(1/15, {limb})
        assert(board.Controller and board.ControllingHumanoid == h, "missing rider")
        assert(board.AssemblyLinearVelocity.Z < -1 and board.AssemblyAngularVelocity.Y < 0)
        assert(board.Throttle == 0 and board.Steer == 0)
        weld.Enabled = false
        board.Throttle = -1
        workspace:StepPhysics(1/15, {limb})
        assert(board.Throttle == -1)
    "#).exec()
}

#[test]
fn skateboard_steering_reverses_when_backing_up() -> Result<()> {
    let (lua, _w) = setup()?;
    lua.load(r#"
        local floor=Instance.new("Part",workspace)
        floor.Anchored=true
        floor.Size=Vector3.new(100,2,100)
        floor.Position=Vector3.new(0,48,0)
        for _,direction in {1,-1} do
            local board=Instance.new("SkateboardPlatform",workspace)
            board.Size=Vector3.new(2,2,4)
            board.Position=Vector3.new(direction*10,50,0)
            local model=Instance.new("Model",workspace)
            local h=Instance.new("Humanoid",model)
            h.EvaluateStateMachine=false
            local root=Instance.new("Part",model)
            root.Name="HumanoidRootPart"
            root.Position=board.Position
            root.CanCollide=false
            local motor=Instance.new("Motor6D",board)
            motor.Part0,motor.Part1=board,root
            board.Throttle,board.Steer=direction,1
            workspace:StepPhysics(1/15)
            assert(-direction*board.AssemblyLinearVelocity.Z>1)
            assert(-direction*board.AssemblyAngularVelocity.Y>0)
            assert(board.Throttle==0 and board.Steer==0)
        end
    "#).exec()
}

#[test]
fn skateboard_axes_follow_local_input_and_release() -> Result<()> {
    let (lua, _w) = setup()?;
    let sched = scheduler_for(&lua)?;
    lua.load(r#"
        local model=Instance.new("Model",workspace)
        local h=Instance.new("Humanoid",model)
        local root=Instance.new("Part",model)
        root.Name="HumanoidRootPart"
        game:GetService("Players").LocalPlayer.Character=model
        local board=Instance.new("SkateboardPlatform",workspace)
        board.Anchored=true
        local motor=Instance.new("Motor6D",board)
        motor.Part0,motor.Part1=board,root
        local function step() workspace:StepPhysics(1/60) end
        step()
        local c=board.Controller
        axes={}
        local vim=game:GetService("VirtualInputManager")
        vim:SendKeyEvent(true,Enum.KeyCode.Escape,false,nil)
        vim:SendKeyEvent(false,Enum.KeyCode.Escape,false,nil)
        step()
        assert(motor.Parent==board and c==board.Controller,"removed scripted joint")
        c.AxisChanged:Connect(function(k) table.insert(axes,k) end)
        local function key(name,pressed)
            vim:SendKeyEvent(pressed,Enum.KeyCode[name],false,nil)
            step()
        end
        key("W",true)
        key("A",true)
        step()
        assert(c.Throttle==1 and c.Steer==-1)
        key("S",true)
        assert(c.Throttle==0)
        key("W",false)
        assert(c.Throttle==-1)
        key("S",false)
        key("A",false)
        assert(c.Throttle==0 and c.Steer==0)
        motor:Destroy()
        step()
        assert(board.Controller==nil and c.Parent==nil)
    "#).exec()?;
    tick(&lua, &sched);
    lua.load(r#"
        assert(table.concat(axes)=="ThrottleSteerThrottleThrottleThrottleSteer",table.concat(axes))
    "#).exec()
}

#[test]
fn skateboard_rider_and_controller_transitions() -> Result<()> {
    let (lua, _w) = setup()?;
    let sched = scheduler_for(&lua)?;
    lua.load(r#"
        local board=Instance.new("SkateboardPlatform",workspace)
        local function character(name)
            local model=Instance.new("Model",workspace)
            local h=Instance.new("Humanoid",model)
            h.Name=name
            local root=Instance.new("Part",model)
            root.Name="HumanoidRootPart"
            return h,root
        end
        local a,p=character("A")
        local b,q=character("B")
        board.Anchored=true
        local motor=Instance.new("Motor6D",board)
        local function step() workspace:StepPhysics(1/60) end
        events,legacy={},{}
        local controllers={}
        board.Equipped:Connect(function(h,ctrl)
            assert(ctrl==controllers[h.Name])
            table.insert(events,"+"..h.Name)
        end)
        board.Unequipped:Connect(function(h) table.insert(events,"-"..h.Name) end)
        board.equipped:Connect(function(h,ctrl)
            assert(ctrl==controllers[h.Name])
            table.insert(legacy,"+"..h.Name)
        end)
        board.unequipped:Connect(function(h) table.insert(legacy,"-"..h.Name) end)
        assert(not pcall(function() board.ControllingHumanoid=a end))
        motor.Part0,motor.Part1=board,p
        step()
        local c=board.Controller
        controllers.A=c
        assert(c:IsA("SkateboardController") and board.ControllingHumanoid==a and not a.Sit)
        assert(not pcall(function() c.Steer=1 end))
        step()
        assert(board.Controller==c)
        motor.Part0,motor.Part1=q,board
        step()
        assert(c.Parent==nil and board.ControllingHumanoid==b)
        controllers.B=board.Controller
        motor.Enabled=false
        step()
        assert(board.Controller==nil and board.ControllingHumanoid==nil)
        motor:Destroy()
        step()
    "#).exec()?;
    tick(&lua, &sched);
    lua.load(r#"
        for _,list in {events,legacy} do
            assert(table.concat(list)=="+A-A+B-B",table.concat(list))
        end
    "#).exec()
}

#[test]
fn vehicle_seat_tracks_legacy_hinges_across_rigid_chassis_only() -> Result<()> {
    let (lua, _w) = setup()?;
    let sched = scheduler_for(&lua)?;
    lua.load(r#"
        seat=Instance.new("VehicleSeat",workspace)
        local function link(kind,a,b)
            local j=Instance.new(kind,workspace)
            j.Part0,j.Part1=a,b
            return j
        end
        hub=Instance.new("Part",workspace)
        wheel=Instance.new("Part",workspace)
        local other=Instance.new("Part",workspace)
        weld=link("WeldConstraint",seat,hub)
        axle=link("Rotate",wheel,hub)
        link("Rotate",wheel,other)
        link("Rotate",seat,hub)
        local modern=Instance.new("HingeConstraint",workspace)
        modern.Attachment0=Instance.new("Attachment",seat)
        modern.Attachment1=Instance.new("Attachment",other)
        assert(seat.AreHingesDetected==1,seat.AreHingesDetected)
        assert(not pcall(function() seat.AreHingesDetected=5 end))
        changes=0
        seat.Changed:Connect(function(k) if k=="AreHingesDetected" then changes+=1 end end)
        axle.Enabled=false
        assert(seat.AreHingesDetected==0)
    "#).exec()?;
    tick(&lua,&sched);
    lua.load(r#"
        assert(changes==1,changes)
        signalsSeen=0
        seat:GetPropertyChangedSignal("AreHingesDetected"):Connect(function() signalsSeen+=1 end)
        weld.Enabled=false
        assert(seat.AreHingesDetected==1)
        axle.Enabled=true
        assert(seat.AreHingesDetected==1)
        hub.Parent=Instance.new("WorldModel",workspace)
        assert(seat.AreHingesDetected==0)
    "#).exec()?;
    tick(&lua,&sched);
    lua.load("assert(signalsSeen==2 and changes==3,signalsSeen..':'..changes)").exec()
}

#[test]
fn rig_loads_reverse_order_at_limit_and_rejects_cycles_atomically() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local model=Instance.new("Model")
        local parts={}
        for i=1,1026 do
            local p=Instance.new("Part",model)
            p.Name=tostring(i)
            parts[i]=p
        end
        local function motor(i)
            local j=Instance.new("Motor6D",model)
            j.Name="Neck"
            j.Part0,j.Part1=parts[i],parts[i+1]
            return j
        end
        for i=1024,2,-1 do motor(i) end
        local first=motor(1)
        local rig=Instance.new("AnimationRigData")
        assert(rig:LoadFromModel(model))
        local names,parents=rig:GetNames(),rig:GetParents()
        assert(#names==1024)
        for i=1,1024 do
            assert(names[i]==tostring(i+1) and parents[i]==i-1)
        end
        parts[2].Name="Changed"
        first.Part0=parts[1025]
        assert(not rig:LoadFromModel(model))
        first.Part0=parts[1]
        local extra=motor(1025)
        assert(not rig:LoadFromModel(model))
        assert(rig:GetNames()[1]=="2" and #rig:GetParents()==1024)
        extra:Destroy()
        assert(rig:LoadFromModel(model) and rig:GetNames()[1]=="Changed")
    "#).exec()
}

#[test]
fn authored_rigs_resolve_explicit_joint_mappings_before_names() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local model=Instance.new("Model")
        local base=Instance.new("Part",model)
        local hand=Instance.new("Part",model)
        hand.Name="Palm"
        local wrist=Instance.new("Motor6D",model)
        wrist.Name="Neck"
        wrist.Part0,wrist.Part1=base,hand
        local thumb=Instance.new("Bone",hand)
        thumb.Name="Custom Thumb"
        local d=Instance.new("HumanoidRigDescription",model)
        local f=Instance.new("DigitsRigDescription",model)
        d:SetJoint(Enum.RigLabel.LeftWrist,wrist)
        f:SetJoint(Enum.RigLabel.Thumb1,thumb)
        local rig=Instance.new("AnimationRigData")
        local function check(source,a,b)
            assert(rig:LoadFromModel(source))
            local labels=rig:GetLabels()
            assert(#labels==2 and labels[1]==a and labels[2]==b)
            assert(table.concat(rig:GetNames(),",")=="Palm,Custom Thumb")
        end
        check(model,Enum.RigLabel.LeftWrist,Enum.RigLabel.Thumb1)
        local copy=model:Clone()
        d:SetJoint(Enum.RigLabel.LeftWrist,nil)
        f:SetJoint(Enum.RigLabel.Thumb1,nil)
        assert(rig:GetLabels()[1]==Enum.RigLabel.LeftWrist)
        check(model,Enum.RigLabel.Neck,Enum.RigLabel.Invalid)
        check(copy,Enum.RigLabel.LeftWrist,Enum.RigLabel.Thumb1)
        assert(not pcall(d.GetJoint,d,{Name="Name",Value=2}))
        assert(not pcall(d.GetJoint,d,Enum.RigLabel.Thumb1))
        assert(not pcall(f.SetJoint,f,Enum.RigLabel.LeftWrist,thumb))
        wrist:Destroy()
        assert(not pcall(d.SetJoint,d,Enum.RigLabel.Neck,wrist))
    "#).exec()
}

#[test]
fn mixed_rig_preserves_socket_offsets_and_bone_hierarchy() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local model=Instance.new("Model")
        local root=Instance.new("Part",model)
        local hand=Instance.new("Part",model)
        hand.Name="Hand"
        local finger=Instance.new("Bone",hand)
        finger.Name="Index1"
        finger.CFrame=CFrame.new(1,0,0)
        finger.Transform=CFrame.Angles(0,.25,0)
        local joint=Instance.new("AnimationConstraint",hand)
        joint.Name="Left Wrist"
        local spine=Instance.new("Bone",root)
        spine.Name="Spine"
        spine.CFrame=CFrame.new(0,2,0)
        spine.Transform=CFrame.new(0,1,0)
        local outer=Instance.new("Attachment",spine)
        outer.CFrame=CFrame.new(0,0,3)
        local socket=Instance.new("Attachment",outer)
        socket.CFrame=CFrame.new(0,4,0)
        local inner=Instance.new("Attachment",hand)
        inner.CFrame=CFrame.new(0,0,1)
        joint.Attachment0,joint.Attachment1=socket,inner
        joint.Transform=CFrame.new(2,0,0)
        local rig=Instance.new("AnimationRigData")
        assert(rig:LoadFromModel(model))
        assert(table.concat(rig:GetNames(),",")=="Spine,Hand,Index1")
        assert(table.concat(rig:GetParents(),",")=="0,1,2")
        local pre,post,t=rig:GetPreTransforms(),rig:GetPostTransforms(),rig:GetTransforms()
        assert(pre[1]==spine.CFrame and pre[2]==outer.CFrame*socket.CFrame and pre[3]==finger.CFrame)
        assert(post[1]==CFrame.identity and post[2]==inner.CFrame:Inverse())
        assert(t[1]==spine.Transform and t[2]==joint.Transform and t[3]==finger.Transform)
        assert(rig:GetLabels()[2]==Enum.RigLabel.LeftWrist)
        for _,name in {"GetEnumItems","FromName","FromValue","Custom joint"} do
            joint.Name=name
            assert(rig:LoadFromModel(model))
            assert(rig:GetLabels()[2]==Enum.RigLabel.Invalid,name)
        end
        joint.Name="Left Wrist"
        assert(rig:LoadFromModel(model) and rig:GetLabels()[2]==Enum.RigLabel.LeftWrist)
        local conflict=Instance.new("Motor6D",model)
        conflict.Part0,conflict.Part1=root,hand
        assert(not rig:LoadFromModel(model))
        assert(#rig:GetNames()==3)
        conflict:Destroy()
        joint:Destroy()
        hand:Destroy()
        assert(rig:LoadFromModel(model) and rig:GetNames()[1]=="Spine")
        spine.Parent=model
        local chest=Instance.new("Bone",spine)
        chest.Name="Chest"
        assert(rig:LoadFromModel(model))
        assert(table.concat(rig:GetNames(),",")=="Spine,Chest")
        assert(table.concat(rig:GetParents(),",")=="0,1")
    "#).exec()
}

#[test]
fn animation_pin_events_only_fire_for_changed_lists() -> Result<()> {
    let (lua, _world) = setup()?;
    let s = scheduler_for(&lua)?;
    lua.load(r#"
        local t=Enum.AnimationNodeType
        pinNode=Instance.new("AnimationNodeDefinition")
        pinNode.NodeType=t.GraphOutput
        changes=0
        pinNode.InputPinsChanged:Connect(function() changes+=1 end)
        pinNode.NodeType=t.SpeedNode
        pinNode.NodeType=t.AddNode
        pinNode.NodeType=t.AddNode
        pinNode:AddInputPin("Extra")
        pinNode.NodeType=t.OverNode
    "#).exec()?;
    tick(&lua,&s);
    lua.load("assert(changes==3,tostring(changes))").exec()
}

#[test]
fn animation_pins_reject_malformed_edits_atomically() -> Result<()> {
    let (lua, _world) = setup()?;
    let s = scheduler_for(&lua)?;
    lua.load(r#"
        local n=Instance.new("AnimationNodeDefinition")
        n.NodeType=Enum.AnimationNodeType.SequenceNode
        n:SetOrderedInputPinNames({"Walk","Run"})
        changes=0
        n.InputPinsChanged:Connect(function() changes+=1 end)
        for _,list in { {Bad="Run"}, {[0]="Walk"}, {"Idle",[8]="Run"},
            {"Idle",1}, {"Idle","Idle"}, setmetatable({[8]="Run"},{__len=function() return 0 end}) } do
            assert(not pcall(n.SetOrderedInputPinNames,n,list))
        end
        assert(not pcall(n.AddInputPin,n,nil))
        assert(not pcall(n.RemoveInputPin,n,nil))
        -- String parameters accept numeric arguments through reflection.
        n:RemoveInputPin(42)
        assert(table.concat(n:GetOrderedInputPinNames(),",")=="Walk,Run")
    "#).exec()?;
    tick(&lua,&s);
    lua.load("assert(changes==0)").exec()
}

#[test]
fn animation_pins_reset_on_each_type_change() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local n=Instance.new("AnimationNodeDefinition")
        local t=Enum.AnimationNodeType
        n.NodeType=t.Blend1DNode
        n:AddInputPin("Walk")
        local copy=n:Clone()
        n.NodeType=t.ClipNode
        n.NodeType=t.Blend1DNode
        assert(#n:GetOrderedInputPinNames()==0)
        assert(copy:GetOrderedInputPinNames()[1]=="Walk")
        copy.NodeType=t.Blend1DNode
        assert(copy:GetOrderedInputPinNames()[1]=="Walk")
        for kind,pins in {OverNode="Base,Over",SubtractNode="A,B",CompositeNode="Base",
            OneShotNode="Base,OneShot",AddNode="Base,Additive",SpeedNode="Pose",
            MaskNode="Pose",GraphOutput="Pose"} do
            n.NodeType=t[kind]
            assert(table.concat(n:GetOrderedInputPinNames(),",")==pins,kind)
        end
    "#).exec()
}

#[test]
fn authors_rigs_and_orders_pins() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(
        r#"
        local d=Instance.new("HumanoidRigDescription")
        local j=Instance.new("Motor6D")
        local n=Enum.RigLabel.Neck
        d:SetJoint(n,j)
        assert(d:GetJoint(n)==j and d.Neck==j and #d:GetR15JointLabels()==15)
        d:SetTposeAdjustment(n,CFrame.new(1,2,3))
        assert(d.NeckTposeAdjustment==CFrame.new(1,2,3))
        local fingers=Instance.new("DigitsRigDescription")
        fingers:SetJoint(Enum.RigLabel.Thumb1,j)
        assert(fingers.Thumb1==j)
        local node=Instance.new("AnimationNodeDefinition")
        node.NodeType=Enum.AnimationNodeType.Blend1DNode
        node:AddInputPin("a")
        node:AddInputPin("b")
        assert(not pcall(node.AddInputPin,node,"a"))
        node:SetOrderedInputPinNames({"b","a"})
        node:RemoveInputPin("b")
        assert(table.concat(node:GetOrderedInputPinNames(),",")=="a")
        local other=node:Clone()
        assert(other:GetOrderedInputPinNames()[1]=="a")
        other.NodeType=Enum.AnimationNodeType.GraphOutput
        assert(other:GetOrderedInputPinNames()[1]=="Pose")
        assert(node:GetOrderedInputPinNames()[1]=="a")
        local m=Instance.new("Model")
        local a,b=Instance.new("Part",m),Instance.new("Part",m)
        b.Name="Head"
        j.Name,j.Part0,j.Part1,j.Parent="Neck",a,b,m
        local rig=Instance.new("AnimationRigData")
        assert(rig:LoadFromModel(m) and rig:GetNames()[1]=="Head")
        local copy=rig:Clone()
        assert(copy:GetNames()[1]=="Head","clone lost joint names")
        b.Name="Renamed"
        j.C0=CFrame.new(1,2,3)
        assert(rig:LoadFromModel(m))
        assert(copy:GetNames()[1]=="Head" and rig:GetNames()[1]=="Renamed")
        assert(copy:GetPreTransforms()[1]==CFrame.identity)
        assert(rig:GetPreTransforms()[1]==j.C0)
        copy:GetNames()[1]="Modified"
        rig:Destroy()
        assert(copy:GetNames()[1]=="Head")
    "#,
    )
    .exec()
}

#[test]
fn inspect_rig_checks_plugin_context_and_returns_independent_joint_rows() -> Result<()> {
    let (lua, w) = setup()?;
    let sched = scheduler_for(&lua)?;
    lua.load(r#"
        rig=Instance.new("AnimationRigData")
        local ok,msg=pcall(rig.Inspect,rig)
        assert(not ok and string.find(tostring(msg),"PluginOrOpenCloud"))
    "#).exec()?;
    w.borrow_mut().snapshot["client_api"]=serde_json::json!({"pluginTest":true});
    let scenario=lua.load(r#"
        assert(#rig:Inspect()==0)
        local m=Instance.new("Model")
        local a,b,c=Instance.new("Part",m),Instance.new("Part",m),Instance.new("Part",m)
        b.Name,c.Name="Torso","Head"
        local neck=Instance.new("Motor6D",m)
        neck.Name,neck.Part0,neck.Part1="Neck",b,c
        neck.C0,neck.C1,neck.Transform=CFrame.new(1,2,3),CFrame.new(0,1,0),CFrame.Angles(0,.5,0)
        local root=Instance.new("Motor6D",m)
        root.Part0,root.Part1=a,b
        assert(rig:LoadFromModel(m))
        local copy=rig:Clone()
        setthreadidentity(5)
        local rows=rig:Inspect()
        assert(#rows==2 and rows[1].Parent==0 and rows[1].Name=="Torso")
        assert(rows[2].Parent==1 and rows[2].Name=="Head" and rows[2].Label==Enum.RigLabel.Neck)
        assert(rows[2].PreTransform==neck.C0 and rows[2].PostTransform==neck.C1:Inverse())
        assert(rows[2].Transform==neck.Transform)
        rows[2].Name="Edited"
        assert(rig:Inspect()[2].Name=="Head" and copy:Inspect()[2].Name=="Head")
        local inspect=rig.Inspect
        setthreadidentity(2)
        assert(not pcall(inspect,rig))
        inspected=true
    "#).into_function()?;
    scheduler::enqueue(&lua,scenario,mlua::MultiValue::new())?;
    tick(&lua,&sched);
    lua.load("assert(inspected)").exec()
}

#[test]
fn state_is_private_and_copies_arrays() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(
        r#"
        local a,b=Instance.new("DataStoreSetOptions"), Instance.new("DataStoreIncrementOptions")
        local t={id=1,ok=true}
        a:SetMetadata(t)
        b:SetMetadata({id=5})
        a:GetMetadata().id=7
        t.id=8
        assert(a:GetMetadata().id==1 and b:GetMetadata().id==5)
        assert(not pcall(a.SetMetadata,a,{a=function() end}))
        Instance.new("DataStoreOptions"):SetExperimentalFeatures({v2=true})
        local input=Instance.new("AudioDeviceInput")
        input:SetUserIdAccessList({1,4,4})
        local copy=input:GetUserIdAccessList()
        assert(#copy==2 and copy[2]==4)
        table.clear(copy)
        assert(#input:GetUserIdAccessList()==2)
        local w=Instance.new("WireframeHandleAdornment")
        local v=Vector3.one
        w:AddLine(v,v*2)
        w:AddLines({v,v*3})
        w:AddPath({v,v*3,v*4},true)
        w:AddText(v,"ok")
        w:AddText(v,string.char(255,255))
        assert(not pcall(w.AddLines,w,{v}))
        w:Clear()
        w:Destroy()
        assert(not pcall(w.AddText,w,v,"gone"))
        local f=Instance.new("GeneratedFolder")
        f:SetPrimaryPart(Instance.new("Part",f))
        assert(not pcall(f.SetPrimaryPart,f,Instance.new("Part")))
    "#,
    )
    .exec()
}

#[test]
fn query_layer_and_route_video() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local pg=game.Players.LocalPlayer.PlayerGui
        for _,class in {"ScreenGui","SurfaceGui","BillboardGui","AdGui"} do
            local l=Instance.new(class,pg)
            if class=="BillboardGui" then l.Size=UDim2.fromOffset(300,300) end
            local box=Instance.new("Frame",l)
            box.Size=UDim2.fromOffset(200,200)
            assert(l:GetGuiObjectsAtPosition(50,100)[1]==box,class)
            box.Visible=false
            assert(#l:GetGuiObjectsAtPosition(50,100)==0)
        end
        local a,b,w=Instance.new("VideoPlayer"),Instance.new("VideoDisplay"),Instance.new("Wire")
        w.SourceInstance=a
        w.TargetInstance=b
        assert(w.Connected and a:GetConnectedWires("Output")[1]==w and b:GetConnectedWires("Input")[1]==w)
        w.SourceInstance=Instance.new("AudioWindSynthesizer")
        assert(not w.Connected)
        w.TargetInstance=Instance.new("AudioAnalyzer")
        assert(w.Connected and w.SourceInstance:GetOutputPins()[1]=="Output")
        assert(w.SourceInstance:GetConnectedWires("Output")[1]==w)
    "#).exec()
}

#[test]
fn script_built_seat_weld_tracks_its_endpoints_and_parent() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local seat=Instance.new("Seat",workspace)
        local second=Instance.new("VehicleSeat",workspace)
        local m=Instance.new("Model",workspace)
        local h=Instance.new("Humanoid",m)
        local root=Instance.new("Part",m)
        root.Name="HumanoidRootPart"
        local weld=Instance.new("Weld",seat)
        weld.Name="SeatWeld"
        weld.Part0=seat
        assert(not seat.Occupant)
        weld.Part1=root
        assert(seat.Occupant==h and h.SeatPart==seat and h.Sit, "late endpoint")
        weld.Name="Other"
        assert(not seat.Occupant and not h.SeatPart and not h.Sit)
        weld.Name="SeatWeld"
        assert(seat.Occupant==h)
        weld.Parent=second
        assert(not seat.Occupant and not second.Occupant and not h.SeatPart)
        weld.Part0=second
        assert(second.Occupant==h and h.SeatPart==second)
        weld:Destroy()
        assert(not h.Sit and not second.Occupant and not h.SeatPart)
    "#).exec()
}

#[test]
fn reassigned_sit_weld_survives_the_previous_rider_standing() -> Result<()> {
    let (lua, _world) = setup()?;
    let s = scheduler_for(&lua)?;
    lua.load(r#"
        local function rider()
            local m=Instance.new("Model",workspace)
            local h=Instance.new("Humanoid",m)
            local root=Instance.new("Part",m)
            root.Name="HumanoidRootPart"
            return h,root
        end
        seat=Instance.new("Seat",workspace)
        old=rider()
        new,root=rider()
        events={}
        old.Seated:Connect(function(active) table.insert(events,tostring(active)) end)
        seat:Sit(old)
        seat.SeatWeld.Part1=root
        old.Jump=true
    "#).exec()?;
    tick(&lua, &s);
    lua.load(r#"
        assert(table.concat(events,",")=="true,false",table.concat(events,","))
        assert(seat.SeatWeld.Part1==root and seat.Occupant==new and new.SeatPart==seat)
        assert(not old.Sit and not old.SeatPart)
        new.Jump=true
        assert(not seat:FindFirstChild("SeatWeld") and not new.SeatPart and not seat.Occupant)
    "#).exec()
}

#[test]
fn destroying_local_rider_removes_generated_weld() -> Result<()> {
    let (lua, _world) = setup()?;
    let s = scheduler_for(&lua)?;
    lua.load(r#"
        seat=Instance.new("Seat",workspace)
        local m=Instance.new("Model",workspace)
        local h=Instance.new("Humanoid",m)
        Instance.new("Part",m).Name="HumanoidRootPart"
        seat:Sit(h)
        assert(seat.Occupant==h)
        h:Destroy()
        assert(not seat.Occupant)
    "#).exec()?;
    tick(&lua, &s);
    lua.load("assert(not seat:FindFirstChild('SeatWeld'))").exec()
}

#[test]
fn disabled_seated_state_blocks_both_sit_and_weld_transitions() -> Result<()> {
    let (lua, _world) = setup()?;
    let s = scheduler_for(&lua)?;
    lua.load(r#"
        local seat=Instance.new("Seat",workspace)
        local m=Instance.new("Model",workspace)
        local h=Instance.new("Humanoid",m)
        Instance.new("Part",m).Name="HumanoidRootPart"
        h:SetStateEnabled(Enum.HumanoidStateType.Seated,false)
        count=0
        h.Seated:Connect(function() count+=1 end)
        h.Sit=true
        assert(h:GetState()==Enum.HumanoidStateType.Running)
        h.Sit=false
        seat:Sit(h)
        assert(h.Sit and h.SeatPart==seat and seat.Occupant==h)
        assert(h:GetState()==Enum.HumanoidStateType.Running)
        seat.SeatWeld:Destroy()
        assert(not h.Sit and not h.SeatPart)
    "#).exec()?;
    tick(&lua, &s);
    lua.load("assert(count==0,count)").exec()
}

#[test]
fn script_weld_releases_current_rider_on_jump_stand_and_disable() -> Result<()> {
    for release in ["h.Sit=false", "h.Jump=true", "seat.Disabled=true"] {
        let (lua, _world) = setup()?;
        let s = scheduler_for(&lua)?;
        lua.load(r#"
            seat=Instance.new("VehicleSeat",workspace)
            local m=Instance.new("Model",workspace)
            h=Instance.new("Humanoid",m)
            local root=Instance.new("Part",m)
            root.Name="HumanoidRootPart"
            local other=Instance.new("Weld",seat)
            other.Name="SeatWeld"
            other.Part0=seat
            spare=other
            link=Instance.new("Weld",seat)
            link.Name="SeatWeld"
            link.Part0,link.Part1=root,seat
            assert(h.Sit and seat.Occupant==h)
        "#).exec()?;
        lua.load(release).exec()?;
        tick(&lua, &s);
        lua.load(r#"
            assert(not h.Sit and not h.SeatPart and not seat.Occupant, "still occupied")
            assert(not link.Parent and spare.Parent==seat, "wrong weld removed")
        "#).exec()?;
    }
    Ok(())
}

#[test]
fn local_seat_state_and_events_follow_sit_jump_and_weld_release() -> Result<()> {
    for release in ["h.Sit=false", "h.Jump=true", "seat.SeatWeld:Destroy()", "seat.Disabled=true"] {
        let (lua, _world) = setup()?;
        let s = scheduler_for(&lua)?;
        lua.load(r#"
            seat=Instance.new("Seat",workspace)
            local m=Instance.new("Model",workspace)
            h=Instance.new("Humanoid",m)
            Instance.new("Part",m).Name="HumanoidRootPart"
            events={}
            h.StateChanged:Connect(function(old,new)
                table.insert(events,old.Name..">"..new.Name)
            end)
            h.Seated:Connect(function(active,part)
                table.insert(events,active and part.Name or "off")
            end)
            seat:Sit(h)
            assert(h:GetState()==Enum.HumanoidStateType.Seated,h:GetState().Name)
        "#).exec()?;
        lua.load(release).exec()?;
        tick(&lua, &s);
        tick(&lua, &s);
        lua.load(r#"
            assert(not seat.Occupant and not h.SeatPart and not h.Sit)
            assert(h:GetState()==Enum.HumanoidStateType.Running,h:GetState().Name)
        "#).exec()?;
        assert_eq!(lua.load("return table.concat(events,',')").eval::<String>()?,
            "Running>Seated,Seat,Seated>Running,off", "{release}");
    }
    Ok(())
}

#[test]
fn local_seating_creates_a_real_weld() -> Result<()> {
    let (lua, _world) = setup()?;
    let s = scheduler_for(&lua)?;
    lua.load(
        r#"
        seated={}
        for _,class in {"Seat","VehicleSeat"} do
            local seat=Instance.new(class,workspace)
            local m=Instance.new("Model",workspace)
            local h=Instance.new("Humanoid",m)
            local root=Instance.new("Part",m)
            root.Name="HumanoidRootPart"
            seat:Sit(h)
            assert(seat.Occupant==h and h.SeatPart==seat and h.Sit)
            assert(seat.SeatWeld.Part1==root)
            seat.SeatWeld:Destroy()
            table.insert(seated,{h,seat})
        end
    "#,
    )
    .exec()?;
    tick(&lua, &s);
    lua.load(
        r#"
        for _,pair in seated do
            local h,seat=unpack(pair)
            assert(not h.Sit and seat.Occupant==nil and h.SeatPart==nil)
        end
    "#,
    )
    .exec()
}

#[test]
fn new_tween_shares_the_playback_clock() -> Result<()> {
    let (lua, world) = setup()?;
    let s = scheduler_for(&lua)?;
    lua.load(
        r#"
        tw=Instance.new("Tween")
        events={}
        tw.Completed:Connect(function(state) table.insert(events,state) end)
        tw:Play()
        assert(tw.PlaybackState==Enum.PlaybackState.Playing)
        tw:Pause()
        assert(tw.PlaybackState==Enum.PlaybackState.Paused)
        tw:Cancel()
        assert(tw.PlaybackState==Enum.PlaybackState.Cancelled)
    "#,
    )
    .exec()?;
    tick(&lua, &s);
    lua.load("assert(events[1]==Enum.PlaybackState.Cancelled); tw:Play()")
        .exec()?;
    super::super::playback::step(&lua, &world, 1.1)?;
    tick(&lua, &s);
    lua.load(
        "assert(tw.PlaybackState==Enum.PlaybackState.Completed and events[2]==tw.PlaybackState)",
    )
    .exec()
}

#[test]
fn control_frames_are_atomic_and_signals_fire_once() -> Result<()> {
    let (lua, _world) = setup()?;
    let s = scheduler_for(&lua)?;
    lua.load(r#"
        local c=Instance.new("ControlState")
        c:AddBoolField("a")
        c:AddIntField("b",0,-3,3)
        c:AddNumberField("c")
        c:AddVector2Field("d")
        c:AddVector3Field("e")
        c:AddUnitVector3Field("f")
        c:AddCFrameField("g")
        c:AddInstanceField("h")
        assert(c:GetReplicationWeight()>0)
        assert(c:HasField("b") and not c:HasField("z"))
        local ref=Enum.StateReferenceFrame
        assert(not pcall(c.AddBoolField,c,"a"))
        count=0
        c.OnStateChanged:Connect(function() count+=1 end)
        c:UpdateFields({a=true,b=9,c=-1,d=Vector2.new(0,5),e=Vector3.one,f=Vector3.new(9,0,0),h=workspace})
        assert(c:GetState(ref.PreviousState).a==false)
        local changed=c:GetChangedState()
        assert(changed.a and changed.b==3 and changed.c==nil and changed.d==Vector2.yAxis and changed.f==Vector3.xAxis and changed.h==workspace)
        assert(not pcall(c.UpdateFields,c,{a=false,b="bad"}))
        assert(c:GetState().a==true)
        c:SetField("b",-2)
        assert(c:GetChangedState(ref.LastObservedState).b==-2)
        c:SetField("b",-2)
        c:GetState().a=false
        assert(c:GetState().a)
    "#).exec()?;
    tick(&lua, &s);
    lua.load("assert(count==2,tostring(count))").exec()
}

#[test]
fn controller_chat_and_vr_round_trips() -> Result<()> {
    let (lua, _world) = setup()?;
    let s = scheduler_for(&lua)?;
    lua.load(
        r#"
        local vr=game:GetService("VRService")
        local left=Enum.VRTouchpad.Left
        vr.TouchpadModeChanged:Connect(function(a,b) mode=b end)
        vr.NavigationRequested:Connect(function(a,b) target=a end)
        vr:SetTouchpadMode(left,Enum.VRTouchpadMode.ABXY)
        vr:RequestNavigation(CFrame.new(1,2,3),Enum.UserCFrame.Head)
        assert(vr:GetTouchpadMode(left)==Enum.VRTouchpadMode.ABXY)
        local chat=game:GetService("Chat")
        local k=Enum.ChatCallbackType.OnClientSendingMessage
        chat:RegisterChatCallback(k,function(a,b) return b,a end)
        local a,b=chat:InvokeChatCallback(k,2,3)
        assert(a==3 and b==2)
        for _,name in {"HumanoidController","SkateboardController","VehicleController"} do
            local c=Instance.new(name)
            c:BindButton(Enum.Button.Jump,"jump")
            assert(not c:GetButton(Enum.Button.Jump))
            c:UnbindButton(Enum.Button.Jump)
        end
    "#,
    )
    .exec()?;
    tick(&lua, &s);
    lua.load("assert(target==CFrame.new(1,2,3) and mode==Enum.VRTouchpadMode.ABXY)")
        .exec()
}

#[test]
fn reflection_lists_declared_and_inherited_signatures() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local r=game:GetService("ReflectionService")
        local function find(list,name)
            for _,m in list do if m.Name==name then return m end end
        end
        assert(r:GetEventsOfClass("MissingClass")==nil)
        local touch=find(r:GetEventsOfClass("Part"),"Touched")
        assert(touch.Owner=="BasePart" and touch.Parameters[1].Type.InstanceType=="BasePart")
        assert(not find(r:GetEventsOfClass("Part",{ExcludeInherited=true}),"Touched"))
        local f=find(r:GetMethodsOfClass("Part"),"FindFirstChild")
        assert(f.Owner=="Instance" and f.Parameters[2].DefaultValue==false and f.ReturnType.InstanceType=="Instance")
        assert(f.Permits.Call and not f.CanYield)
        assert(find(r:GetMethodsOfClass("Player"),"RequestStreamAroundAsync").CanYield)
        assert(not pcall(r.GetMethodsOfClass,r,"Part",{Security=42}))
    "#).exec()
}

#[test]
fn registry_runs_real_callbacks_and_reports_checks() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local ts=game:GetService("TestService")
        assert(ts.Enabled)
        local s=ts:RegisterSuite("Math",{Tags={"quick"},TimeoutSec=1})
        assert(ts:RegisterSuite("Math")==s and typeof(s)=="Object")
        local case=s:RegisterTest("sum",function(t,ctx) t:Check(1+1,2) end)
        assert(case.TimeoutSec==1 and case:GetTestTags()[1]=="quick")
        s:RegisterTest("err",function(t) t:Require(3,4,"bad"); error("not reached") end)
        ts:RegisterTest("omit",function(t,c) c:Skip("no fixture") end)
        ts:RegisterTest("panic",function(t) error("intentional") end)
        assert(#ts:ListTests()==4 and not pcall(s.RegisterTest,s,"sum",function() end))
        local r=ts:RunTestsAsync({IncludeTags={"quick"}})
        assert(r.Total==2 and r.Status==Enum.TestRunStatus.Fail and r.Passed==1 and r.Failed==1)
        local bad=r:GetTests()[2]
        assert(bad.FailedChecks==1 and bad:GetFailures()[1]:GetActual()==3 and bad.UncaughtError=="")
        local all=ts:RunTestsAsync()
        assert(all.Skipped==1 and all.Failed==2 and all:GetTests()[4].UncaughtError:find("intentional"))
        assert(not pcall(ts.RunTestsAsync,ts,{IncludeTags={}}))
        assert(ts:RunTestsAsync({TestId=case.TestId}).Passed==1)
        ts:ResetTestRegistry()
        assert(#ts:ListTests()==0 and not pcall(s.RegisterTest,s,"stale",function() end))
        ts:Check(false,"first")
        ts:Warn(false,"warning")
        assert(ts.TestCount==1 and ts.ErrorCount==1 and ts.WarnCount==1)
        ts:Require(true,"must pass")
        assert(ts.TestCount==2 and ts.ErrorCount==1)
        local ok,msg=pcall(ts.Require,ts,false,"failed requirement")
        assert(not ok and tostring(msg):find("failed requirement",1,true))
        ok,msg=pcall(ts.Fail,ts,"explicit failure")
        assert(not ok and tostring(msg):find("explicit failure",1,true))
        assert(ts.TestCount==3 and ts.ErrorCount==3 and ts.WarnCount==1)
    "#).exec()
}

#[test]
fn test_runner_stale_context_neither_retains_failures_nor_skips_reruns() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local ts = game:GetService("TestService")
        weakActual = setmetatable({}, {__mode="v"})
        ts:RegisterTest("rerun", function(t, ctx)
            if priorContext then
                local ok, err = pcall(function() priorContext:Skip("wrong run") end)
                assert(not ok and tostring(err):find("Not running",1,true))
                ctx:Skip("current run")
            end
            priorContext = ctx
            local actual = {payload=string.rep("x",65536)}
            weakActual[1] = actual
            t:Check(actual,false)
        end)
        firstRun = ts:RunTestsAsync()
        weakRun = setmetatable({firstRun,firstRun:GetTests()[1],firstRun:GetTests()[1]:GetFailures()[1]}, {__mode="v"})
        assert(firstRun.Failed == 1)
    "#).exec()?;
    lua.gc_collect()?;
    lua.load(r#"
        assert(weakActual[1] and firstRun:GetTests()[1]:GetFailures()[1]:GetActual() == weakActual[1])
        firstRun = nil
        local nextRun = game:GetService("TestService"):RunTestsAsync()
        assert(nextRun.Skipped == 1 and nextRun:GetTests()[1].SkipReason == "current run")
    "#).exec()?;
    // Run, result and failure userdata each release their user tables
    // during finalization, so nested objects may need separate cycles.
    for _ in 0..8 { lua.gc_collect()?; }
    lua.load(r#"
        assert(next(weakRun) == nil, "discarded test objects are still reachable")
        assert(weakActual[1] == nil, "discarded failure retained actual value")
        assert(not pcall(function() priorContext:Skip() end))
    "#).exec()
}

#[test]
fn test_runner_results_release_callbacks_after_registry_reset() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local ts = game:GetService("TestService")
        local fixture = {payload=string.rep("x",65536)}
        weakFixture = setmetatable({fixture},{__mode="v"})
        savedCase = ts:RegisterTest("fixture",function(t,ctx)
            savedContext = ctx
            t:Check(#fixture.payload,65536)
        end,{Tags={"snapshot"}})
        savedRun = ts:RunTestsAsync()
        assert(savedRun.Passed == 1)
        ts:ResetTestRegistry()
    "#).exec()?;
    lua.gc_collect()?;
    lua.gc_collect()?;
    lua.load(r#"
        assert(weakFixture[1] == nil,"result retained callback fixture")
        assert(savedCase:GetTestTags()[1] == "snapshot")
        assert(not pcall(function() savedContext:Skip("late") end))
        assert(not pcall(function() savedCase:Check(1,1) end))
        local result = savedRun:GetTests()[1]
        local tags = result:GetTestTags()
        tags[1] = "changed"
        assert(result:GetTestTags()[1] == "snapshot")
        assert(result.PassedChecks == 1 and result.TestName == "fixture")
    "#).exec()
}

#[test]
fn test_runner_timeout_control_applies_to_new_registrations() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local ts = game:GetService("TestService")
        local function noop() end
        ts:SetTestControl("Runner","TimeoutSec",2)
        local suite = ts:RegisterSuite("group",{Tags={"slow"}})
        assert(suite.TimeoutSec == 2)
        assert(ts:RegisterTest("plain",noop).TimeoutSec == 2)
        ts:SetTestControl("Runner","TimeoutSec",0)
        assert(ts:RegisterSuite("group",{Tags={"slow"}}) == suite)
        assert(ts:RegisterTest("unlimited",noop).TimeoutSec == 0)
        assert(suite:RegisterTest("inherited",noop).TimeoutSec == 2)
        assert(suite:RegisterTest("explicit",noop,{TimeoutSec=1}).TimeoutSec == 1)
        ts:ResetTestControl("Runner","TimeoutSec")
        assert(ts:RegisterTest("reset",noop).TimeoutSec == 30)
        assert(ts:RunTestsAsync().Passed == 5)
    "#).exec()
}

#[test]
fn test_runner_isolates_errors_when_message_conversion_fails() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local ts = game:GetService("TestService")
        local broken = setmetatable({}, {__tostring=function() error("conversion failed") end})
        ts:RegisterTest("throws",function() error(broken,0) end)
        ts:RegisterTest("check",function(t) t:Check(1,2,broken) end)
        ts:RegisterTest("skip",function(_,ctx) ctx:Skip(broken) end)
        ts:RegisterTest("long",function() error(string.rep("x",5000),0) end)
        ts:RegisterTest("after",function(t) t:Check(true,true) end)
        local run = ts:RunTestsAsync()
        assert(run.Total == 5 and run.Failed == 3 and run.Skipped == 1 and run.Passed == 1)
        local results = run:GetTests()
        assert(results[1].UncaughtError == "<unprintable table>")
        assert(results[2].UncaughtError == "" and results[2].FailedChecks == 1)
        local failure = results[2]:GetFailures()[1]
        assert(failure.Message == "<unprintable table>" and failure:GetActual() == 1)
        assert(results[3].SkipReason == "<unprintable table>")
        assert(#results[4].UncaughtError == 4096)
        assert(results[5].PassedChecks == 1)
        assert(ts:RunTestsAsync({TestName="after"}).Passed == 1)
    "#).exec()
}

#[test]
fn test_runner_distinguishes_cancelled_cases_and_keeps_running() -> Result<()> {
    let (lua, _world) = setup()?;
    let s = scheduler_for(&lua)?;
    lua.load(r#"
        local ts = game:GetService("TestService")
        ts:RegisterTest("cancel", function()
            local worker = coroutine.running()
            task.defer(function() task.cancel(worker) end)
            task.wait(50)
            resumed = true
        end,{TimeoutSec=10})
        ts:RegisterTest("after", function(t) t:Check(1,1) end)
        task.spawn(function() run = ts:RunTestsAsync() end)
    "#).exec()?;
    for _ in 0..12 {
        let report = scheduler::step(&lua, &s, Instant::now()+Duration::from_millis(25), Duration::from_millis(60));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    lua.load(r#"
        assert(run, "cancelled worker stalled the suite")
        assert(run.Total == 2 and run.Cancelled == 1 and run.Passed == 1)
        assert(run.Failed == 0 and run.TimedOut == 0 and run.Unsupported == 0)
        assert(run.Status == Enum.TestRunStatus.Fail and not resumed)
        assert(run:GetTests()[1].Status == Enum.TestCaseStatus.Cancelled)
        assert(run:GetTests()[1].UncaughtError == "")
        local empty = game:GetService("TestService")
        local none = empty:RunTestsAsync({TestName="absent"})
        assert(none.Cancelled == 0 and none.Unsupported == 0 and none.Total == 0)
    "#).exec()
}

#[test]
fn test_runner_allows_yielding_and_stops_waiters() -> Result<()> {
    let (lua, _world) = setup()?;
    let s = scheduler_for(&lua)?;
    lua.load(
        r#"
        local ts=game:GetService("TestService")
        local function run()
            ts:RegisterTest("yield",function(t)
                task.wait()
                t:Check(1,1)
                assert(not pcall(ts.ResetTestRegistry,ts))
            end)
            ts:RegisterTest("wait",function() task.wait(50); stuck=true end,{TimeoutSec=0.000001})
            asyncResult=ts:RunTestsAsync()
        end
        task.spawn(run)
    "#,
    )
    .exec()?;
    for _ in 0..12 {
        let report = scheduler::step(
            &lua,
            &s,
            Instant::now() + Duration::from_millis(25),
            Duration::from_millis(80),
        );
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        if lua
            .globals()
            .get::<Option<mlua::AnyUserData>>("asyncResult")?
            .is_some()
        {
            break;
        }
    }
    lua.load(
        r#"
        assert(asyncResult and asyncResult.Passed==1 and asyncResult.Failed==0 and asyncResult.TimedOut==1)
        assert(asyncResult:GetTests()[2].Status==Enum.TestCaseStatus.TimedOut and not stuck)
    "#,
    )
    .exec()
}

#[test]
fn presence_fills_only_missing_names_from_matching_host_profiles() -> Result<()> {
    use serde_json::json;
    let (lua, w) = setup()?;
    super::world::set_engine_property(&w, "player", "UserId", json!(10), None)?;
    let game = w.borrow().nodes.first_live_id_of_class("DataModel").unwrap();
    super::world::set_engine_property(&w, &game, "GameId", json!(12), None)?;
    w.borrow_mut().snapshot["client_api"] = json!({
        "friendsOnline":{"10":{"userPresences":[
            {"userId":21,"userPresenceType":4,"universeId":12},
            {"userId":22,"userPresenceType":2,"universeId":12,"Username":"Current"},
            {"userId":23,"userPresenceType":2,"universeId":12,"displayName":"Fresh"},
            {"userId":24,"userPresenceType":2,"universeId":12,"UserName":"Fallback","DisplayName":""},
            {"userId":25,"userPresenceType":2,"universeId":12,"username":"Inline","display_name":"Only"}
        ]}},
        "userInfo":{"22":{"Id":22,"Username":"Previous","DisplayName":"Host"},
            "23":{"Username":"Profile","DisplayName":"Old"},
            "24":{"Id":99,"Username":"Wrong","DisplayName":"Wrong"}}
    });
    lua.load(r#"
        local p=game.Players.LocalPlayer
        for _,rows in {p:GetFriendsOnlineAsync(4),p:GetFriendsInUniverseAsync()} do
            assert(#rows==4)
            assert(rows[1].VisitorId==22 and rows[1].UserName=="Current" and rows[1].DisplayName=="Host")
            assert(rows[2].UserName=="Profile" and rows[2].DisplayName=="Fresh")
            assert(rows[3].UserName=="Fallback" and rows[3].DisplayName=="Fallback")
            assert(rows[4].UserName=="Inline" and rows[4].DisplayName=="Only")
        end
    "#).exec()
}

#[test]
fn friend_history_projects_public_ids_and_distinguishes_server_from_universe() -> Result<()> {
    use serde_json::json;
    let (lua, w) = setup()?;
    super::world::set_engine_property(&w, "player", "UserId", json!(10), None)?;
    let game = w.borrow().nodes.first_live_id_of_class("DataModel").unwrap();
    super::world::set_engine_property(&w, &game, "GameId", json!(12), None)?;
    w.borrow_mut().snapshot["client_api"] = json!({
        "friendsOnline":{"10":[{"VisitorId":9,"GameId":"server-instance"},
            {"VisitorId":11,"GameId":12},{"VisitorId":12,"UniverseId":"12","GameId":"server-instance"}]},
        "friendsWhoPlayed":{"10":[10,-1,0,{},{"VisitorId":18,"UserId":19},
            {"UserId":20,"IsOnline":false,"Extra":true},20,{"Id":21},22,9007199254740992_i64]}
    });
    lua.load(r#"
        p=game.Players.LocalPlayer
        local history=p:GetFriendsWhoPlayedAsync()
        assert(table.concat(history,",")=="20,21,22")
        history[1]=99
        assert(p:GetFriendsWhoPlayedAsync()[1]==20)
        local here=p:GetFriendsInUniverseAsync()
        assert(#here==1 and here[1].VisitorId==12)
    "#).exec()?;
    w.borrow_mut().snapshot["client_api"] = json!({
        "friendsInUniverse":{"10":[{"VisitorId":9,"GameId":"server-instance"}]},
        "friendsWhoPlayed":{"10":[]}
    });
    lua.load(r#"
        assert(p:GetFriendsInUniverseAsync()[1].VisitorId==9)
        assert(#p:GetFriendsWhoPlayedAsync()==0)
    "#).exec()
}

#[test]
fn badge_queries_match_numeric_local_ids_and_reject_cross_user_awards() -> Result<()> {
    use serde_json::json;
    let (lua, w) = setup()?;
    super::world::set_engine_property(&w, "player", "UserId", json!(10.0), None)?;
    w.borrow_mut().snapshot["client_api"] = json!({"badges":{"10":{
        "1":{"userId":10,"badgeId":1,"awardedDate":123},
        "2":{"UserId":11,"BadgeId":2,"AwardedDate":124},
        "3":{"userId":11,"UserId":10,"badgeId":3,"awardedDate":125},
        "4":true
    }}});
    let check = lua.load(r#"
        local b=game:GetService("BadgeService")
        b:SetAttribute("Badge_10_2",true)
        assert(b:UserHasBadgeAsync(10,1),"numeric local id")
        assert(not b:UserHasBadgeAsync(10,2),"wrong owner")
        assert(not b:UserHasBadgeAsync(10,3),"conflicting owner")
        assert(table.concat(b:CheckUserBadgesAsync(10,{4,2,1,3,4}),",")=="4,1")
        local rows=b:GetUserBadgesAsync(10,{2,1,3})
        assert(#rows==1 and rows[1].BadgeId==1 and rows[1].AwardedDate.UnixTimestamp==123)
    "#).into_function()?;
    check.call::<()>(())?;
    super::world::set_engine_property(&w, "player", "UserId", json!(10), None)?;
    check.call::<()>(())
}

#[test]
fn badge_queries_share_host_awards_and_preserve_milliseconds() -> Result<()> {
    use serde_json::json;
    let (lua, w) = setup()?;
    super::world::set_engine_property(&w, "player", "UserId", json!(10), None)?;
    w.borrow_mut().snapshot["client_api"] = json!({"badges":{"10":{
        "2":{"badgeId":2,"awardedDate":"2020-01-01T00:00:00.125Z","Other":1},
        "3":{"BadgeId":3,"AwardedDate":1700000000.25},
        "4":{"BadgeId":5,"AwardedDate":123},
        "5":true, "6":false, "7":-1, "8":"invalid", "9":0
    }}});
    lua.load(r#"
        local b=game:GetService("BadgeService")
        assert(b:UserHasBadgeAsync(10,2) and b:UserHasBadgeAsync(10,3))
        assert(not b:UserHasBadgeAsync(10,4) and not b:UserHasBadgeAsync(11,2))
        assert(table.concat(b:CheckUserBadgesAsync(10,{3,2,2,4,5,6,7,8,9}),",")=="3,2,5,9")
        local rows=b:GetUserBadgesAsync(10,{2,3,2,4,6,7,8,9})
        assert(#rows==3 and rows[1].BadgeId==2 and rows[1].Other==nil)
        assert(rows[1].AwardedDate.UnixTimestampMillis==1577836800125)
        assert(rows[2].AwardedDate.UnixTimestampMillis==1700000000250)
        assert(rows[3].AwardedDate.UnixTimestamp==0)
        assert(not pcall(b.GetUserBadgesAsync,b,10,{5}))
    "#).exec()
}

#[test]
fn session_results_follow_the_current_world() -> Result<()> {
    use serde_json::json;
    let (lua, w) = setup()?;
    super::world::set_engine_property(&w, "player", "UserId", json!(10), None)?;
    w.borrow_mut().snapshot["client_api"] = json!({"canChat":{"10":true},"region":{"10":"fr"},
        "joinData":{"10":{"LaunchData":"hello","TeleportData":"redacted"}},"badges":{"10":{"22":1700000000}},
        "partyId":{"10":"team"},"friendsOnline":{"10":[{"VisitorId":21}]}});
    lua.load(r#"
        p=game.Players.LocalPlayer
        assert(p:GetData()==p:GetData() and p:GetData():GetPlayer()==p)
        local data=p:GetJoinData()
        assert(data.LaunchData=="hello" and data.TeleportData==nil)
        assert(game:GetService("LocalizationService"):GetCountryRegionForPlayerAsync(p)=="FR")
        chat=game:GetService("TextChatService")
        assert(chat:CanUserChatAsync(10) and not chat:CanUsersChatAsync(10,10))
        assert(#chat:CanUsersDirectChatAsync(10,{999})==0)
        assert(game:GetService("SocialService"):GetPlayersByPartyId("team")[1]==p)
        assert(#p:GetFriendsOnlineAsync(0)==0 and p:GetFriendsOnlineAsync()[1].VisitorId==21)
        badges=game:GetService("BadgeService")
        local awards=badges:GetUserBadgesAsync(10,{22,22,23})
        assert(#awards==1 and awards[1].BadgeId==22 and awards[1].AwardedDate.UnixTimestamp==1700000000)
        assert(badges:CheckUserBadgesAsync(10,{22})[1]==22)
        assert(not pcall(badges.CheckUserBadgesAsync,badges,11,{22}))
        assert(not pcall(badges.GetUserBadgesAsync,badges,11,{22}))
        assert(not pcall(badges.CheckUserBadgesAsync,badges,10,table.create(11,22)))
        assert(#badges:GetUserBadgesAsync(10,table.create(100,22))==1)
        assert(not pcall(badges.GetUserBadgesAsync,badges,10,table.create(101,22)))
        assert(not pcall(badges.AwardBadgeAsync,badges,10,23))
        assert(not pcall(p.IsVerified,p))
        assert(game:GetService("PlayerViewService"):GetDeviceCameraCFrame()==CFrame.identity)
        assert(game:GetService("TextService"):GetTextSizeOffsetAsync(16,Font.new("rbxasset://fonts/families/Arial.json"))==0)
    "#).exec()?;
    w.borrow_mut().snapshot["client_api"] = json!({});
    lua.load(
        r#"
        assert(not chat:CanUserChatAsync(10))
        assert(#p:GetFriendsOnlineAsync()==0)
        assert(#badges:CheckUserBadgesAsync(10,{22})==0)
        assert(#game:GetService("SocialService"):GetPlayersByPartyId("team")==0)
    "#,
    )
    .exec()
}

#[test]
fn local_interactions_do_not_imply_consent_or_purchases() -> Result<()> {
    use serde_json::json;
    let (lua, w) = setup()?;
    let s = scheduler_for(&lua)?;
    super::world::set_engine_property(&w, "player", "UserId", json!(11), None)?;
    w.borrow_mut().snapshot["client_api"] = json!({"productScore":{"2":50},"subscription":{"11":{"plan":{"IsSubscribed":false,"IsRenewing":false}}}});
    lua.load(r#"
        local p=game.Players.LocalPlayer
        local gui=game:GetService("GuiService")
        local id=gui:SendNotification({Title="Test",Text="One"})
        assert(gui:DismissNotification(id) and not gui:DismissNotification(id))
        local ads=game:GetService("AdService")
        local reward=ads:CreateAdRewardFromDevProductId(200)
        assert(typeof(reward)=="AdReward" and reward.DeveloperProductId==200)
        assert(not ads:GetCampaignEligibilityAsync("event").IsEligible)
        assert(ads:GetAdAvailabilityNowAsync(Enum.AdFormat.RewardedVideo).AdAvailabilityResult==Enum.AdAvailabilityResult.DeviceIneligible)
        local a=game:GetService("AvatarEditorService")
        a.PromptAllowInventoryReadAccessCompleted:Connect(function(result) permission=result end)
        a:PromptAllowInventoryReadAccess()
        local m=game:GetService("MarketplaceService")
        m.PromptBulkPurchaseFinished:Connect(function(p,status,result) purchase=status end)
        m:PromptBulkPurchase(p,{{Id="100",Type="Asset"}},{})
        local ranked=m:RankProductsAsync({{Id=1},{Id=2},{Id=3}})
        assert(ranked[1].Id==2 and ranked[2].Id==1 and ranked[3].Id==3)
        assert(m:GetUserSubscriptionStatusAsync(p,"plan").IsSubscribed==false)
        local log=game:GetService("AnalyticsService")
        log:LogCustomEvent(p,"picked",2,{kind="fruit"})
        log:LogProgressionStartEvent(p,"intro",1)
        assert(not pcall(log.LogProgressionStartEvent,log,p,"intro",0))
    "#).exec()?;
    tick(&lua, &s);
    lua.load("assert(permission==Enum.AvatarPromptResult.PermissionDenied and purchase==Enum.MarketplaceBulkPurchasePromptStatus.Aborted)").exec()?;
    let w = w.borrow();
    let events = w.effects.get("client_analytics").unwrap();
    assert_eq!(events[0]["fields"]["kind"], "fruit");
    assert_eq!(events.as_array().unwrap().len(), 2);
    assert!(w
        .effects
        .get("remote_server_events")
        .is_none_or(|events| events.as_array().unwrap().is_empty()));
    Ok(())
}

#[test]
fn custom_event_retargets_and_dispatches_to_current_receivers() -> Result<()> {
    let (lua, _world) = setup()?;
    let sched = scheduler_for(&lua)?;
    lua.load(
        r#"
        a,b=Instance.new("CustomEvent"),Instance.new("CustomEvent")
        r,q=Instance.new("CustomEventReceiver"),Instance.new("CustomEventReceiver")
        assert(r:GetCurrentValue()==0)
        log={}
        local function watch(signal,expected,label)
            signal:Connect(function(arg)
                assert(arg==expected,label)
                log[label]=(log[label] or 0)+1
            end)
        end
        watch(b.ReceiverConnected,q,"added")
        watch(a.ReceiverDisconnected,r,"removed")
        watch(r.EventConnected,a,"source")
        watch(r.EventDisconnected,a,"detached")
        watch(r.SourceValueChanged,.75,"value")
        r.Source=a
        r.Source=a
        local list=a:GetAttachedReceivers()
        assert(#list==1 and list[1]==r)
        table.clear(list)
        assert(#a:GetAttachedReceivers()==1)
        a:SetValue(.75)
        assert(r:GetCurrentValue()==.75)
        r.Source=nil
        assert(#a:GetAttachedReceivers()==0 and r:GetCurrentValue()==0)
        a:SetValue(.25)
        local copy=a:Clone()
        q.Source=copy
        assert(q:GetCurrentValue()==.25)
        q.Source=b
        b:SetValue(.5)
        assert(q:GetCurrentValue()==.5 and #a:GetAttachedReceivers()==0)
        assert(not pcall(a.SetValue,a,{}))
    "#,
    ).exec()?;
    tick(&lua, &sched);
    lua.load(r#"
        for _,key in {"added","removed","source","detached","value"} do
            assert(log[key]==1,key)
        end
        b:Destroy()
        assert(q:GetCurrentValue()==0 and not q.Source)
        local group=Instance.new("Folder")
        local t=Instance.new("CustomEvent",group)
        local first=Instance.new("CustomEventReceiver",group)
        local second=Instance.new("CustomEventReceiver",group)
        first.Source=t
        second.Source=t
        local cloned=group:Clone()
        local other=cloned:FindFirstChildOfClass("CustomEvent")
        assert(#other:GetAttachedReceivers()==2)
        assert(#t:GetAttachedReceivers()==2)
        deliveries=0
        for _,receiver in other:GetAttachedReceivers() do
            receiver.SourceValueChanged:Connect(function(value)
                assert(value==.125)
                deliveries+=1
            end)
        end
        other:SetValue(.125)
        assert(first:GetCurrentValue()==0)
        first:Destroy()
        assert(#t:GetAttachedReceivers()==1 and t:GetAttachedReceivers()[1]==second)
    "#).exec()?;
    tick(&lua,&sched);
    lua.load("assert(deliveries==2)").exec()
}

#[test]
fn geometry_operations_suspend_independently_and_keep_call_time_inputs() -> Result<()> {
    let (lua, _world) = setup()?;
    let sched = scheduler_for(&lua)?;
    lua.load(
        r#"
        local g=game:GetService("GeometryService")
        local a=Instance.new("Part")
        a.Size=p(2,2,2)
        local b=a:Clone()
        b.Position=p(1,0,0)
        results={}
        for method,args in {
            UnionAsync={a,{b}}, IntersectAsync={a,{b}}, SubtractAsync={a,{b}},
            BakeToMeshAsync={a}, SweepPartAsync={a,{CFrame.identity,CFrame.new(4,0,0)}},
            FragmentAsync={a,{{p(-.5,0,0)},p(.5,0,0)}}
        } do
            task.spawn(function()
                results[method]=g[method](g,table.unpack(args))
            end)
            assert(results[method]==nil,method)
        end
        a:Destroy()
        b:Destroy()
    "#,
    ).exec()?;
    tick(&lua, &sched);
    tick(&lua, &sched);
    lua.load(
        r#"
        assert(results.UnionAsync[1].Size.X==3)
        assert(results.IntersectAsync[1].Position.X==.5)
        assert(results.SubtractAsync[1].Position.X==-.5)
        assert(results.BakeToMeshAsync.Size.X==2)
        assert(results.SweepPartAsync.Size.X==6)
        assert(#results.FragmentAsync==2)
        for i,row in results.FragmentAsync do
            assert(row.Index==i and row.Instance.CollisionFidelity==Enum.CollisionFidelity.Hull)
        end
    "#,
    ).exec()
}

#[test]
fn split_apart_yields_and_returns_independent_meshes() -> Result<()> {
    let (lua, _world) = setup()?;
    let sched = scheduler_for(&lua)?;
    lua.load(
        r#"
        local g=game:GetService("GeometryService")
        local part=Instance.new("Part")
        part.Size=p(3,2,1)
        local mesh=g:BakeToMeshAsync(part)
        task.spawn(function()
            split=g:SplitApartAsync({mesh},{CollisionFidelity=Enum.CollisionFidelity.Hull})
        end)
        assert(split==nil)
        mesh:Destroy()
    "#,
    ).exec()?;
    tick(&lua, &sched);
    tick(&lua, &sched);
    lua.load(
        r#"
        assert(#split==1 and split[1].Size==p(3,2,1))
        assert(split[1].CollisionFidelity==Enum.CollisionFidelity.Hull)
    "#,
    ).exec()
}

#[test]
fn workspace_joint_selection_is_atomic_scoped_and_plugin_only() -> Result<()> {
    let (lua, _world) = setup()?;
    let sched = scheduler_for(&lua)?;
    let scenario = lua.load(r#"
        setthreadidentity(5)
        local function pair(parent, x)
            local a,b=Instance.new("Part",parent),Instance.new("Part",parent)
            a.Size,b.Size=p(2,2,2),p(2,2,2)
            a.Position,b.Position=p(x,0,0),p(x+2,0,0)
            a.RightSurface=Enum.SurfaceType.Weld
            return a,b
        end
        local model=Instance.new("Model",workspace)
        local folder=Instance.new("Folder",model)
        local a,b=pair(folder,0)
        local c,d=pair(workspace,10)
        local e,f=pair(Instance.new("WorldModel",model),20)
        workspace:MakeJoints({})
        assert(#a:GetJoints()==0)
        assert(not pcall(function() workspace:MakeJoints({model,42}) end))
        assert(#a:GetJoints()==0)
        workspace:MakeJoints({model,a,folder,model,e})
        assert(#a:GetJoints()==1 and #b:GetJoints()==1)
        assert(#c:GetJoints()==0 and #e:GetJoints()==0)
        workspace:MakeJoints({c})
        assert(#d:GetJoints()==1)
        assert(not pcall(function() workspace:BreakJoints({b,false}) end))
        assert(#a:GetJoints()==1)
        workspace:BreakJoints({model})
        assert(#a:GetJoints()==0 and #d:GetJoints()==1)
        local target=c
        setthreadidentity(2)
        for _,name in {"MakeJoints","BreakJoints"} do
            local ok,msg=pcall(function() workspace[name](workspace,{target}) end)
            assert(not ok and string.find(tostring(msg),"Plugin"),tostring(msg))
        end
        assert(#target:GetJoints()==1)
        checkedSelection=true
    "#).into_function()?;
    scheduler::enqueue(&lua, scenario, mlua::MultiValue::new())?;
    tick(&lua, &sched);
    lua.load("assert(checkedSelection)").exec()
}

#[test]
fn outsider_operations_stay_in_workspace_and_keep_attachment_constraints() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local function block(parent,x)
            local part=Instance.new("Part",parent)
            part.Size=p(2,2,2)
            part.Position=p(x,0,0)
            return part
        end
        local function weld(a,b)
            local j=Instance.new("WeldConstraint",a)
            j.Part0,j.Part1=a,b
            return j
        end
        local wm=Instance.new("WorldModel",workspace)
        local inner,peer=block(wm,0),block(wm,2)
        local outside=block(workspace,2)
        local nested=weld(inner,peer)
        workspace:JoinToOutsiders({inner},Enum.JointCreationMode.All)
        assert(not inner:FindFirstChildOfClass("Weld"),"cross-world weld")
        workspace:UnjoinFromOutsiders({inner})
        assert(nested.Parent==inner,"removed nested weld")
        local a,b=block(workspace,0),block(workspace,-2)
        local keep=weld(a,b)
        local spring=Instance.new("SpringConstraint",a)
        spring.Attachment0=Instance.new("Attachment",a)
        spring.Attachment1=Instance.new("Attachment",outside)
        local mask=Instance.new("NoCollisionConstraint",a)
        mask.Part0,mask.Part1=a,outside
        local items={a,b,inner}
        workspace:JoinToOutsiders(items,Enum.JointCreationMode.All)
        workspace:JoinToOutsiders(items,Enum.JointCreationMode.All)
        local joint=a:FindFirstChildOfClass("Weld")
        assert(joint and joint.Part1==outside)
        assert(not inner:FindFirstChildOfClass("Weld"))
        workspace:UnjoinFromOutsiders(items)
        assert(not joint.Parent and not a:FindFirstChildOfClass("Weld"))
        assert(keep.Parent==a and spring.Parent==a and mask.Parent==a and nested.Parent==inner)
    "#).exec()
}

#[test]
fn split_constraint_recommendations_agree_across_both_attachments() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local geo=game:GetService("GeometryService")
        local src,left,right=Instance.new("Part"),Instance.new("Part"),Instance.new("Part")
        src.Size=p(8,2,2)
        left.Size,right.Size=p(4,2,2),p(4,2,2)
        src.CFrame=CFrame.new(12,3,0)*CFrame.Angles(0,0,math.pi/2)
        left.CFrame,right.CFrame=src.CFrame*CFrame.new(-2,0,0),src.CFrame*CFrame.new(2,0,0)
        local a,b=Instance.new("Attachment",src),Instance.new("Attachment",src)
        a.Position,b.Position=p(-3,1,0),p(3,1,0)
        local rope=Instance.new("RopeConstraint",src)
        rope.Attachment0,rope.Attachment1=b,a
        local force=Instance.new("VectorForce",src)
        force.Attachment0=a
        local function check(parts,expectedRight,expectedParent)
            local rows=geo:CalculateConstraintsToPreserve(src,parts)
            assert(#rows==3)
            local seen={}
            for _,row in rows do
                local expected=if row.Attachment==a then left else expectedRight
                assert(row.AttachmentParent==expected)
                if row.Constraint==rope then
                    assert(row.ConstraintParent==expectedParent,"conflicting rope parents")
                    seen[row.Attachment]=true
                else
                    assert(row.Constraint==force and row.ConstraintParent==left)
                end
            end
            assert(seen[a] and seen[b])
            assert(rope.Parent==src and a.Parent==src and b.Parent==src)
        end
        check({left,right},right,right)
        check({left},nil,nil)
        rope.Attachment0,rope.Attachment1=a,b
        check({right,left},right,left)
        check({left},nil,nil)
    "#).exec()
}

#[test]
fn preservation_tracks_detached_endpoints_without_activating_them() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local geo=game:GetService("GeometryService")
        local src,peer,left,right=Instance.new("Part"),Instance.new("Part"),Instance.new("Part"),Instance.new("Part")
        for _,part in {src,peer,left,right} do part.Size=p(2,2,2) end
        peer.Position,left.Position,right.Position=p(4,0,0),p(-2,0,0),p(2,0,0)
        local weld=Instance.new("WeldConstraint",src)
        weld.Part0,weld.Part1,weld.Enabled=peer,src,false
        local mask=Instance.new("NoCollisionConstraint",src)
        mask.Part0,mask.Part1=src,peer
        local opts={weldConstraintPreserve=Enum.WeldConstraintPreserve.Touching}
        local function check(expected)
            local rows=geo:CalculateConstraintsToPreserve(src,{peer,left,right},opts)
            assert(#rows==2,#rows)
            local w,n=rows[1],rows[2]
            if n.WeldConstraint then w,n=n,w end
            assert(w.WeldConstraint==weld and w.WeldConstraintPart0==peer)
            assert(w.WeldConstraintPart1==expected and w.WeldConstraintParent==expected)
            assert(n.NoCollisionConstraint==mask and n.NoCollisionConstraintPart0==expected)
            assert(n.NoCollisionConstraintPart1==peer and n.NoCollisionConstraintParent==expected)
            assert(not weld.Enabled and weld.Part1==src and mask.Part0==src)
        end
        check(right)
        peer.Position=p(-4,0,0)
        check(left)
        src.Parent,peer.Parent=workspace,workspace
        check(left)
        weld.Part1=nil
        local rows=geo:CalculateConstraintsToPreserve(src,{left},opts)
        assert(#rows==1 and rows[1].NoCollisionConstraint==mask)
        mask:Destroy()
        assert(#geo:CalculateConstraintsToPreserve(src,{left},opts)==0)
    "#).exec()
}

#[test]
fn outsider_welds_and_preservation_check_occupied_shapes() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local function ball(pos, parent)
            local part=Instance.new("Part",parent)
            part.Anchored=true
            part.Shape=Enum.PartType.Ball
            part.Size=p(2,2,2)
            part.Position=pos
            return part
        end
        local a=ball(p(0,0,0),workspace)
        local miss=ball(p(1.6,1.6,0),workspace)
        local b=ball(p(2,0,0),workspace)
        workspace:JoinToOutsiders({a},Enum.JointCreationMode.All)
        assert(#a:GetJoints()==1 and #miss:GetJoints()==0)
        workspace:UnjoinFromOutsiders({a})
        local weld=Instance.new("WeldConstraint",a)
        weld.Part0,weld.Part1=b,a
        local geo=game:GetService("GeometryService")
        local opts={weldConstraintPreserve=Enum.WeldConstraintPreserve.Touching,tolerance=.005}
        local function choose(parts)
            local row=geo:CalculateConstraintsToPreserve(b,parts,opts)[1]
            assert(row.WeldConstraint==weld and row.WeldConstraintPart1==a)
            assert(weld.Part0==b and weld.Part1==a)
            return row.WeldConstraintPart0
        end
        assert(choose({miss})==nil)
        local far=ball(p(2.004,0,0))
        assert(choose({far})==far)
        opts.tolerance=.001
        assert(choose({far})==nil)
        -- A closer point to the center need not touch a long part.
        a.Shape=Enum.PartType.Block
        a.Size=p(12,1,1)
        far.Position=p(6.5,0,0)
        miss.Position=p(0,2,0)
        assert(choose({miss,far})==far)
        opts.weldConstraintPreserve=Enum.WeldConstraintPreserve.None
        assert(choose({far})==nil)
    "#).exec()
}

#[test]
fn drag_constraints_and_fluid_are_spatial() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(r#"
        local a,b,c=Instance.new("Part",workspace),Instance.new("Part",workspace),Instance.new("Part",workspace)
        a.Anchored,b.Anchored,c.Anchored=true,true,true
        a.Size,b.Size,c.Size=p(2,2,2),p(2,2,2),p(2,2,2)
        a.Position,b.Position,c.Position=p(0,0,0),p(2,0,0),p(4,0,0)
        workspace:JoinToOutsiders({a,b},Enum.JointCreationMode.All)
        assert(#a:GetJoints()==0 and #b:GetJoints()==1)
        workspace:UnjoinFromOutsiders({a,b})
        assert(#b:GetJoints()==0)
        local att=Instance.new("Attachment",a)
        att.Position=p(1,0,0)
        local geo=game:GetService("GeometryService")
        local opts={dropAttachmentsWithoutConstraints=false}
        assert(geo:CalculateConstraintsToPreserve(a,{b},opts)[1].AttachmentParent==b)
        assert(geo:CalculateConstraintsToPreserve(a,{c},opts)[1].AttachmentParent==nil)
        assert(att.Parent==a)
        local d=Instance.new("Dragger")
        d:MouseDown(a,Vector3.zero,{a,b})
        d:MouseMove(Ray.new(p(0,2,10),p(0,0,-1)))
        assert(a.Position==p(0,2,0) and b.Position==p(2,2,0))
        d:AxisRotate(Enum.Axis.Y)
        d:MouseUp()
        assert((b.Position-a.Position-p(0,0,-2)).Magnitude<0.001)
        local f=Instance.new("FluidForceSensor",c)
        local force,torque,center=f:EvaluateAsync(p(10,0,0),Vector3.zero,CFrame.identity)
        assert(force.X<0 and math.abs(force.Y)<0.0001 and torque.Magnitude<0.001)
        assert(center.X>0 and center.Y==0)
    "#).exec()
}

#[test]
fn generator_caches_by_parameters_and_keeps_last_good_result() -> Result<()> {
    let (lua, _world) = setup()?;
    lua.load(
        r#"
        local m=Instance.new("ProceduralModel")
        assert(not pcall(m.WaitForGenerationAsync,m))
        m.Parent=workspace
        assert(m:ForceGeneration())
        local script=Instance.new("ModuleScript",workspace)
        local count=0
        function require(id)
            assert(script==id)
            return {Attributes={Factor=1}, OnGenerate=function(params,folder)
                count+=1
                params:Pause()
                assert(params.Attributes.Factor>0,"invalid factor")
                local part=Instance.new("Part",folder)
                part.Size=params.Size*params.Attributes.Factor
                folder:SetPrimaryPart(part)
            end}
        end
        m.Generator=script
        assert(m:ForceGeneration(),m.GenerationError)
        assert(m:WaitForGenerationAsync() and count==1 and m.PrimaryPart.Size==m.Size)
        local old=m.PrimaryPart
        m:SetAttribute("Factor",-1)
        assert(not m:ForceGeneration() and m.PrimaryPart==old and #m.GenerationError>0)
        m:SetAttribute("Factor",2)
        assert(m:ForceGeneration() and old.Parent==nil and m.PrimaryPart.Size==m.Size*2)
        assert(m.GenerationError=="")
    "#,
    )
    .exec()
}

#[test]
fn catalog_pages_filter_copy_and_guard_inventory() -> Result<()> {
    let (lua, w) = setup()?;
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({
        "audioCatalog":[{"Title":"Violin","Duration":4},{"Title":"Cello","Duration":8},{"Title":"Bass","Duration":2},{"Title":"Piano","Duration":1}],
        "items":{"2":{"Id":2,"Name":"Jacket"}},
        "bundles":{"3":{"Id":3},"5":{"Id":5}},
        "bundlesByAsset":{"2":[3,{"Id":10},{"Id":11},{"Id":12},{"Id":13},{"Id":14},{"Id":15},{"Id":16},{"Id":17},{"Id":18},5]},
        "freeModels":[{"Name":"Airplane","Id":44}],
        "allies":{"456":[{"Id":789}]}
    });
    lua.load(
        r#"
        local p=Instance.new("AudioSearchParams")
        p.MaxPageSize=1
        p.MaxDuration=5
        p.SearchKeyword="i"
        p.SortType=Enum.AudioSortType.ShortestToLongest
        local data=assets:SearchAudioAsync(p)
        assert(typeof(data)=="Instance" and data:IsA("AudioPages") and not data.IsFinished)
        assert(data:GetCurrentPage()[1].Title=="Piano")
        data:GetCurrentPage()[1].Title="wrong"
        assert(data:GetCurrentPage()[1].Title=="Piano")
        data:AdvanceToNextPageAsync()
        assert(data.IsFinished and data:GetCurrentPage()[1].Title=="Violin")
        local a=game:GetService("AvatarEditorService")
        assert(a:GetBatchItemDetailsAsync({2},Enum.AvatarItemType.Asset)[1].Name=="Jacket")
        assert(not pcall(a.GetBundlesByAssetIdAsync,a,2,1))
        local page=a:GetBundlesByAssetIdAsync(2,10)
        assert(not page.IsFinished and #page:GetCurrentPage()==10 and page:GetCurrentPage()[1].Id==3)
        page:AdvanceToNextPageAsync()
        assert(page.IsFinished and page:GetCurrentPage()[1].Id==5)
        assert(not pcall(a.GetInventoryAsync,a,{Enum.AvatarAssetType.Hat}))
        assert(not pcall(a.GetHeadShapesAsync,a))
        assert(game:GetService("GroupService"):GetAlliesAsync(456):GetCurrentPage()[1].Id==789)
        assert(game:GetService("InsertService"):GetFreeModelsAsync("plane",0)[1].Results[1].Id==44)
    "#,
    )
    .exec()?;
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({
        "inventoryAccess":true,"inventory":[{"AssetType":"Hat","Id":123},{"AssetType":"Shirt","Id":124}],
        "outfits":[{"Source":"Created","Type":"Avatar","Id":1},{"Source":"Purchased","Type":"Shoes","Id":3}]
    });
    lua.load(
        r#"
        local a=game:GetService("AvatarEditorService")
        earlyPage=a:GetInventoryAsync({Enum.AvatarAssetType.Hat})
        local items=earlyPage:GetCurrentPage()
        assert(#items==1 and items[1].Id==123)
        local outfits=a:GetOutfitsAsync(Enum.OutfitSource.Purchased):GetCurrentPage()
        assert(#outfits==1 and outfits[1].Id==3)
    "#,
    )
    .exec()?;
    super::world::set_engine_property(&w, "player", "UserId", serde_json::json!(10), None)?;
    lua.load("assert(not pcall(earlyPage.GetCurrentPage,earlyPage))").exec()
}

#[test]
fn appearance_lookup_builds_a_rig_and_preserves_multiple_roles() -> Result<()> {
    let (lua, w) = setup()?;
    super::world::set_engine_property(&w, "player", "UserId", serde_json::json!(10), None)?;
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({
        "groupRoles":{"10":{"data":[
            {"group":{"id":77},"roles":[{"name":"Artist","rank":5,"id":12},{"name":"Builder","rank":10,"id":3},{"name":"Private","rank":99,"id":9,"isPublic":false}],"role":{"name":"Artist","rank":5,"id":12}},
            {"group":{"id":78},"roles":[{"name":"Hidden","rank":90,"id":31,"isPublic":false}]},
            {"group":{"id":79},"roles":[]}
        ]}},
        "appearance":{"10":{"bodyColor3s":{"headColor3":"ff0000"},"scales":{"height":0.96},"assets":[],"playerAvatarType":"R6"}},
        "outfitAvatar":{"8":{"assets":[{"id":222,"assetType":{"id":11}}],"scales":{"width":0.8}}}
    });
    lua.load(r#"
        local g=game:GetService("GroupService")
        local roles=g:GetRolesInGroupAsync(10,77)
        assert(roles.IsMember and #roles.Roles==2 and roles.Roles[1].Name=="Artist")
        assert(roles.Roles[2].Name=="Builder" and roles.Roles[2].Rank==10)
        local p=game.Players.LocalPlayer
        for _,id in {78,79} do
            roles=g:GetRolesInGroupAsync(10,id)
            assert(roles.IsMember and #roles.Roles==0 and p:IsInGroupAsync(id))
            assert(p:GetRoleInGroup(id)=="Member")
        end
        assert(p:GetRoleInGroup(77)=="Artist" and p:GetRankInGroup(77)==5)
        assert(not p:IsInGroupAsync(99))
        assert(not g:GetRolesInGroupAsync(10,99).IsMember)
        local players=game:GetService("Players")
        assert(players:GetCharacterAppearanceInfoAsync(10).bodyColor3s.headColor3==Color3.new(1,0,0))
        local d=players:GetHumanoidDescriptionFromOutfitIdAsync(8)
        assert(d.Shirt==222 and math.abs(d.WidthScale-0.8)<0.001)
        local rig=players:CreateHumanoidModelFromUserIdAsync(10)
        assert(rig.Humanoid.RigType==Enum.HumanoidRigType.R6 and rig.Head.Color==Color3.new(1,0,0))
    "#).exec()
}

#[test]
fn layers_blend_with_color_coverage_and_opaque_contents_are_snapshots() -> Result<()> {
    let (lua, w) = setup()?;
    lua.load("assert(not pcall(assets.GetComposedDecalLayers,assets,Instance.new('Decal')))").exec()?;
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({"pluginTest":true});
    lua.load(r#"
        local function image(r,g,b,a)
            local x=assets:CreateEditableImage({Size=v(1,1)})
            x:WritePixelsBuffer(v(0,0),v(1,1),buffer.fromstring(string.char(r,g,b,a)))
            return Content.fromObject(x)
        end
        local red,blue=image(255,0,0,255),image(0,0,255,128)
        local first={ColorMap=red,MetalnessMap=red}
        local d=assets:CreateDecalAsync(first)
        assert(d.ColorMapContent==red and d.MetalnessMapContent==red)
        assert(assets:CreateTextureAsync({NormalMap=blue}):IsA("Texture"))
        assert(not pcall(assets.CreateDecalAsync,assets,{ColorMap=Content.fromAssetId(2)}))
        assert(#assets:GetComposedDecalLayers(d)==0)
        assert(not pcall(assets.GetComposedDecalLayers,assets,nil))
        assert(not pcall(assets.GetComposedDecalLayers,assets,Instance.new("Part")))
        assets:ComposeDecalAsync(d,{first,{ColorMap=blue,MetalnessMap=image(0,255,0,0),UVScale=v(2,1)}})
        local function bytes(x)
            return buffer.tostring(x:ReadPixelsBuffer(v(0,0),v(1,1)))
        end
        assert(d.ColorMapContent==Content.none and d.MetalnessMapContent==Content.none)
        local rows=assets:GetComposedDecalLayers(d)
        assert(#rows==2 and rows[1].ColorMap==red and rows[2].ColorMap==blue)
        assert(rows[1].UVScale==nil and rows[1].NormalMap==nil)
        assert(rows[2].UVScale==v(2,1) and rows[2].UVOffset==v(0,0))
        assert(bytes(rows[2].MetalnessMap.Object)==string.char(0,255,0,0))
        local other=Instance.new("Decal")
        assets:ComposeDecalAsync(other,rows)
        rows[1].ColorMap=nil
        assert(not pcall(assets.ComposeDecalAsync,assets,d,{first,{}}))
        assert(not pcall(assets.ComposeDecalAsync,assets,d,table.create(9,first)))
        assert(assets:GetComposedDecalLayers(d)[1].ColorMap==red)
        local clone=d:Clone()
        assert(#assets:GetComposedDecalLayers(clone)==2)
        clone.Texture="rbxassetid://42"
        assert(#assets:GetComposedDecalLayers(clone)==0 and #assets:GetComposedDecalLayers(d)==2)
        local status,saved=assets:CreateDataModelContentAsync(red)
        assert(status==Enum.CreateContentResult.Success and saved.SourceType==Enum.ContentSourceType.Opaque)
        assert(saved.Object==nil and saved.Uri==nil)
        red.Object:Destroy()
        local copy=assets:CreateEditableImageAsync(saved)
        assert(bytes(copy)==string.char(255,0,0,255))
        d.ColorMapContent=saved
        assert(d.ColorMapContent==saved)
        assert(#assets:GetComposedDecalLayers(d)==0)
        local code=assets:CreateAssetAsync(copy,Enum.AssetType.Image)
        assert(code==Enum.CreateAssetResult.PermissionDenied)
    "#).exec()
}

#[test]
fn appearance_model_clones_worn_assets_without_gear_or_character_rig() -> Result<()> {
    let (lua, w) = setup()?;
    lua.load(r#"
        shirt=Instance.new("Shirt")
        hat=Instance.new("Accessory")
        hat.Name="Cap"
        Instance.new("Part",hat).Name="Handle"
        tool=Instance.new("Tool")
    "#).exec()?;
    let node = |name: &str| {
        super::world::instance_id(&lua.globals().get::<mlua::Value>(name).unwrap()).unwrap()
    };
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({
        "appearance":{
            "10":{"assets":[{"id":2,"assetType":{"id":11}},{"id":3,"assetType":{"id":19}},
                            {"id":4,"assetType":{"name":"Gear"}},{"id":5,"assetType":{"id":8}},
                            {"id":6,"assetType":{"id":8}}]},
            "11":{"assets":[]},
            "12":{"assets":[{"id":2},{"id":99}]},
            "13":{"userId":15,"assets":[]}
        },
        "modelAssets":{"2":{"$ref":node("shirt")},"6":{"$ref":node("tool")}},
        "assetVersions":{"5":123},"modelVersions":{"123":{"$ref":node("hat")}}
    });
    lua.load(r#"
        local p=game.Players
        local m=p:GetCharacterAppearanceAsync(10)
        assert(m:IsA("Model") and not m.Parent and #m:GetChildren()==2)
        local worn=m:FindFirstChildOfClass("Shirt")
        assert(worn and worn~=shirt and m.Cap.Handle~=hat.Handle and not m:FindFirstChildOfClass("Tool"))
        m.Cap.Handle.Name="Changed"
        m:Destroy()
        assert(p:GetCharacterAppearanceAsync(User.fromId(10)).Cap.Handle.Name=="Handle")
        assert(#p:GetCharacterAppearanceAsync(11):GetChildren()==0)
        for _,id in {0,12,13} do assert(not pcall(p.GetCharacterAppearanceAsync,p,id)) end
        Instance.new("ModuleScript",hat)
        assert(not pcall(p.GetCharacterAppearanceAsync,p,10))
        assert(not shirt.Parent and not hat.Parent and not tool.Parent)
    "#).exec()
}

#[test]
fn latest_asset_templates_use_version_ids_and_preserve_explicit_denials() -> Result<()> {
    let (lua, w) = setup()?;
    lua.load(r#"
        source=Instance.new("Folder")
        source.Name="Versioned"
        Instance.new("Part",source).Name="Piece"
        direct=Instance.new("Part")
        direct.Name="Direct"
    "#).exec()?;
    let node = |name: &str| {
        super::world::instance_id(&lua.globals().get::<mlua::Value>(name).unwrap()).unwrap()
    };
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({
        "assetVersions":{
            "30":{"AssetId":30,"AssetVersionId":123,"VersionNumber":5},
            "31":123,"32":123,"33":123,"34":{"AssetId":35,"AssetVersionId":123},
            "36":{"VersionNumber":123}
        },
        "modelAssets":{"32":{"$ref":node("direct")},"33":false},
        "modelVersions":{"123":{"$ref":node("source")},"5":{"$ref":node("direct")}}
    });
    lua.load(r#"
        local insert=game:GetService("InsertService")
        local a=assets:LoadAssetAsync(30)
        assert(a.Parent==nil and a.Versioned.Piece~=source.Piece)
        a.Versioned.Piece.Name="Changed"
        assert(insert:LoadAsset(31).Versioned.Piece.Name=="Piece")
        assert(insert:loadAsset(31).Versioned.Piece.Name=="Piece")
        assert(assets:LoadAssetAsync(32).Direct.Name=="Direct")
        for _,bad in {33,34,36,123} do
            assert(not pcall(assets.LoadAssetAsync,assets,bad))
        end
        assert(not pcall(insert.LoadAssetVersion,insert,30))
        source.Archivable=false
        assert(not pcall(insert.LoadAsset,insert,30))
        source.Archivable=true
        Instance.new("ModuleScript",source.Piece)
        assert(not pcall(assets.LoadAssetAsync,assets,30))
        assert(not pcall(insert.LoadAssetVersion,insert,123))
        assert(source.Parent==nil)
    "#).exec()
}

#[test]
fn editable_mesh_uri_copies_host_geometry_without_exposing_the_template() -> Result<()> {
    let (lua, w) = setup()?;
    lua.load(r#"
        geometry=assets:CreateEditableMesh()
        vertex=geometry:AddVertex(p(0,0,0))
        geometry:AddTriangle(vertex,geometry:AddVertex(p(3,0,0)),geometry:AddVertex(p(0,4,0)))
        original=assets:CreateMeshPartAsync(Content.fromObject(geometry))
    "#).exec()?;
    let node = super::world::instance_id(&lua.globals().get::<mlua::Value>("original")?).unwrap();
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({
        "meshParts":{"41":{"$ref":node},"42":false},
        "assetVersionHistory":{"40":{"2":555},"42":{"2":555}},
        "modelVersions":{"555":{"$ref":node}}
    });
    lua.load(r#"
        local pin=Content.fromUri("rbxassetid://40?version=2")
        local a=assets:CreateEditableMeshAsync(pin)
        assert(a.FixedSize and #a:GetFaces()==1)
        a:SetPosition(vertex,p(5,0,0))
        local b=assets:CreateEditableMeshAsync(Content.fromAssetId(41),{FixedSize=false})
        assert(not b.FixedSize and b:GetPosition(vertex)==Vector3.zero)
        local part=assets:CreateMeshPartAsync(pin,{CollisionFidelity=Enum.CollisionFidelity.Box})
        assert(part.CollisionFidelity==Enum.CollisionFidelity.Box and part.Size==original.Size)
        assert(part.MeshContent.Object~=geometry and #part.MeshContent.Object:GetFaces()==1)
        part.MeshContent.Object:SetPosition(vertex,p(1,2,3))
        assert(geometry:GetPosition(vertex)==Vector3.zero)
        for _,uri in {"rbxassetid://42?version=2","rbxassetid://40?version=3","rbxassetid://555"} do
            assert(not pcall(assets.CreateEditableMeshAsync,assets,Content.fromUri(uri)))
        end
    "#).exec()
}

#[test]
fn pinned_mesh_survives_latest_version_changes_without_substituting_other_assets() -> Result<()> {
    let (lua, w) = setup()?;
    lua.load(r#"
        local mesh=assets:CreateEditableMesh()
        mesh:AddTriangle(mesh:AddVertex(p(0,0,0)),mesh:AddVertex(p(3,0,0)),mesh:AddVertex(p(0,4,0)))
        old=assets:CreateMeshPartAsync(Content.fromObject(mesh))
        new=old:Clone()
        new.Size=p(7,8,9)
        function loadMesh(uri)
            return game:GetService("InsertService"):CreateMeshPartAsync(uri,Enum.CollisionFidelity.Box,Enum.RenderFidelity.Performance)
        end
    "#).exec()?;
    let old = super::world::instance_id(&lua.globals().get::<mlua::Value>("old")?).unwrap();
    let new = super::world::instance_id(&lua.globals().get::<mlua::Value>("new")?).unwrap();
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({
        "assetVersions":{"30":{"AssetVersionId":123,"VersionNumber":5}},
        "modelVersions":{"123":{"$ref":old},"124":{"$ref":new}}
    });
    lua.load(r#"
        pin=assets:GetLatestVersionUriAsync(Content.fromAssetId(30)).Uri
        assert(loadMesh(pin).Size==old.Size)
    "#).exec()?;
    {
        let mut state = w.borrow_mut();
        let api = &mut state.snapshot["client_api"];
        api["assetVersions"]["30"] = serde_json::json!({"AssetVersionId":124,"VersionNumber":6});
        api["meshParts"] = serde_json::json!({"30":{"$ref":new},"31":false});
        api["assetVersionHistory"] = serde_json::json!({
            "30":{"5":{"AssetId":30,"VersionNumber":5,"AssetVersionId":123},
                  "4":{"AssetId":31,"AssetVersionId":123},"3":{"VersionNumber":5,"AssetVersionId":123}},
            "31":{"5":123},"32":{"5":123}
        });
    }
    lua.load(r#"
        assert(old.Size~=new.Size and loadMesh("rbxassetid://30").Size==new.Size)
        assert(loadMesh(pin).Size==old.Size)
        assert(loadMesh("rbxassetid://32?version=5").Size==old.Size)
        assert(loadMesh("https://www.roblox.com/asset/?id=30&version=5").Size==old.Size)
        for _,bad in {"30?version=4","30?version=3","30?version=123","31?version=5","33?version=5"} do
            assert(not pcall(loadMesh,"rbxassetid://"..bad))
        end
    "#).exec()
}

#[test]
fn explicit_asset_pins_round_trip_without_relabeling_older_versions() -> Result<()> {
    let (lua, w) = setup()?;
    lua.load(r#"
        local mesh=assets:CreateEditableMesh()
        mesh:AddTriangle(mesh:AddVertex(p(0,0,0)),mesh:AddVertex(p(2,0,0)),mesh:AddVertex(p(0,3,0)))
        template=assets:CreateMeshPartAsync(Content.fromObject(mesh))
    "#).exec()?;
    let node = super::world::instance_id(&lua.globals().get::<mlua::Value>("template")?).unwrap();
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({
        "latestVersionUri":{
            "30":"rbxassetid://30?version=5",
            "31":"https://www.roblox.com/asset/?id=31&version=5",
            "32":"rbxassetid://31?version=5",
            "33":"rbxassetid://33",
            "34":"rbxassetid://34?version=0",
            "35":"rbxassetid://35?version=5"
        },
        "assetVersions":{
            "31":123,"35":{"AssetVersionId":123,"VersionNumber":4},
            "36":{"AssetVersionId":123,"assetVersionId":124},
            "37":{"VersionNumber":4,"versionNumber":5}
        },
        "meshParts":{"30":{"$ref":node}},
        "modelVersions":{"123":{"$ref":node}}
    });
    lua.load(r#"
        local insert=game:GetService("InsertService")
        local function pin(n) return assets:GetLatestVersionUriAsync(Content.fromAssetId(n)) end
        for _,n in {30,31} do
            local part=assets:CreateEditableMeshAsync(pin(n))
            assert(#part:GetFaces()==1)
        end
        for _,n in {32,33,34,37} do assert(not pcall(pin,n),tostring(n)) end
        assert(not pcall(assets.CreateEditableMeshAsync,assets,pin(35)))
        assert(not pcall(insert.GetLatestAssetVersionAsync,insert,36))
    "#).exec()
}

#[test]
fn animated_image_player_uses_live_clip_durations_and_frame_boundaries() -> Result<()> {
    let (lua, w) = setup()?;
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({"animatedImages":{"42":{
        "Frames":["A","B"],"Clips":{"Walk":[{"FrameName":"A","Duration":0.25},{"FrameName":"B","Duration":0.5}]}
    }}});
    lua.load(r#"
        image=Content.fromAssetId(42)
        p=Instance.new("AnimationPlayer", workspace)
        p.AnimationContent=image
        p:SetParameter("Clip","Walk")
        p:Play()
    "#).exec()?;
    let id=super::world::instance_id(&lua.globals().get::<mlua::Value>("p")?).unwrap();
    let frame=|| super::world::stored_property(&w,&id,"CurrentFrame").and_then(|v| v.as_u64());
    crate::rust_host::playback::step(&lua,&w,0.25)?;
    assert_eq!(frame(),Some(2));
    assert!(w.borrow().effects.get("animation_requests").is_none());
    crate::rust_host::playback::step(&lua,&w,0.5)?;
    assert_eq!(frame(),Some(1));
    lua.load(r#"
        assert(p.TimePosition==0)
        local provider=game:GetService("AnimationClipProvider")
        provider:AddAnimatedImageClipAsync(image,"Walk",{{FrameName="B",Duration=.125}})
        p.Loop=false
    "#).exec()?;
    crate::rust_host::playback::step(&lua,&w,0.25)?;
    lua.load("assert(p.TimePosition==.125 and not p.IsPlaying); p:Play()").exec()?;
    crate::rust_host::playback::step(&lua,&w,0.0625)?;
    lua.load("assert(p.TimePosition==.0625 and p.IsPlaying); p.AnimationContent=Content.fromAssetId(43)").exec()?;
    w.borrow_mut().snapshot["client_api"]["animatedImages"]["43"] = serde_json::json!({
        "Frames":["A"],"Clips":{"Walk":[{"FrameName":"missing","Duration":1}]}
    });
    crate::rust_host::playback::step(&lua,&w,0.25)?;
    assert_eq!(frame(),Some(0));
    assert!(w.borrow().effects.get("animation_requests").is_none());
    lua.load("assert(not p.IsPlaying)").exec()
}

#[test]
fn animated_image_clips_are_session_local_timed_and_observable() -> Result<()> {
    let (lua, w) = setup()?;
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({"animatedImages":{"42":{
        "Frames":["A","B"],"Clips":{"Idle":[{"FrameName":"A","Duration":1}]}
    }}});
    lua.load(r#"
        provider=game:GetService("AnimationClipProvider")
        image=Content.fromAssetId(42)
        events={}
    "#).exec()?;
    let sched=scheduler_for(&lua)?;
    lua.load(r#"
        provider:GetAnimatedImageClipsChangedSignal(image):Connect(function(names)
            table.insert(events,table.concat(names,","))
        end)
        provider:GetAnimatedImageClipsChangedSignal(Content.fromAssetId(43)):Connect(function()
            error("wrong image")
        end)
        local input={{FrameName="B",Duration=.25},{FrameName="A",Duration=.5}}
        task.spawn(function()
            provider:AddAnimatedImageClipAsync(image,"Walk",input)
            done=true
        end)
        assert(not done)
        input[1].FrameName="A"
    "#).exec()?;
    tick(&lua,&sched);
    tick(&lua,&sched);
    lua.load("assert(done and table.concat(events,';')=='Idle;Idle,Walk',table.concat(events,';'))").exec()?;
    lua.load(r#"
        local f=provider:GetAnimatedImageClipFramesAsync(image,"Walk")
        assert(f[1].FrameName=="B" and f[2].Duration==.5)
        f[1].Duration=10
        local function at(t) return provider:GetAnimatedImageFrameIndexAtTimeAsync(image,"Walk",t) end
        assert(at(0)==1 and at(.249)==1 and at(.25)==2 and at(.74)==2)
        assert(table.concat(provider:GetAnimatedImageClipsAsync(image),",")=="Idle,Walk")
        for _,bad in {{{FrameName="X",Duration=1}},{{FrameName="A",Duration=0}}, {}} do
            assert(not pcall(provider.AddAnimatedImageClipAsync,provider,image,"Walk",bad))
        end
        assert(at(.25)==2)
        provider:AddAnimatedImageClipAsync(image,"Walk",{{FrameName="B",Duration=1}})
        assert(at(.25)==1)
        assert(not pcall(provider.GetAnimatedImageClipsAsync,provider,Content.fromAssetId(43)))
    "#).exec()?;
    tick(&lua,&sched);
    lua.load("assert(#events==3 and events[3]=='Idle,Walk')").exec()
}

#[test]
fn text_document_reads_only_admitted_text_and_captures_the_requested_asset() -> Result<()> {
    let (lua, w) = setup()?;
    let sched = scheduler_for(&lua)?;
    lua.load(r#"
        doc=Instance.new("TextDocument")
        assert(not pcall(doc.ReadAsync,workspace))
        assert(not pcall(doc.ReadAsync,doc))
        doc.TextContent=Content.fromUri("https://example.invalid/?id=42")
        assert(not pcall(doc.ReadAsync,doc))
        doc.TextContent=Content.fromAssetId(42)
        task.spawn(function() result=doc:ReadAsync() end)
        doc.TextContent=Content.fromAssetId(43)
        assert(result==nil)
    "#).exec()?;
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({
        "textDocuments":{"42":"Hello 🌍\nline two","43":"","44":42}
    });
    tick(&lua,&sched);
    lua.load(r#"
        assert(result=="Hello 🌍\nline two", tostring(result))
        task.spawn(function() empty=doc:ReadAsync() end)
        for _, id in {44,45} do
            local other=Instance.new("TextDocument")
            other.TextContent=Content.fromAssetId(id)
            task.spawn(function()
                assert(not pcall(other.ReadAsync,other))
                rejected=(rejected or 0)+1
            end)
        end
    "#).exec()?;
    tick(&lua,&sched);
    lua.load("assert(empty=='' and rejected==2)").exec()
}

#[test]
fn asset_requests_suspend_before_host_reads_and_capture_map_inputs() -> Result<()> {
    let (lua, w) = setup()?;
    let sched = scheduler_for(&lua)?;
    lua.load(r#"
        local s=game:GetService("InsertService")
        source=Instance.new("Part")
        source.Name="Template"
        original=Content.fromObject(assets:CreateEditableImage({Size=v(1,1)}))
        local maps={ColorMap=original}
        results={}
        local calls={
            function() return s:GetLatestAssetVersionAsync(30) end,
            function() return assets:GetLatestVersionUriAsync(Content.fromAssetId(30)) end,
            function() return assets:LoadAssetAsync(30) end,
            function() return s:LoadAsset(30) end,
            function() return s:loadAsset(30) end,
            function() return s:LoadAssetVersion(123) end,
            function() return assets:CreateDecalAsync(maps) end,
            function() return assets:CreateTextureAsync(maps) end,
            function() return s:GetBaseSets() end,
            function() return s:GetBaseCategories() end,
            function() return s:GetUserSets(1) end,
            function() return s:GetUserCategories(1) end,
            function() return s:GetCollection(1) end,
            function() return pcall(s.CreateMeshPartAsync,s,"rbxassetid://30",Enum.CollisionFidelity.Box,Enum.RenderFidelity.Performance) end
        }
        for i,call in calls do
            task.spawn(function() results[i]=call() end)
        end
        table.clear(maps)
        task.spawn(function()
            assert(not pcall(s.LoadAsset,assets,30))
            assert(not pcall(s.LoadAsset,s,-1))
            checked=true
        end)
        assert(checked and not next(results))
    "#).exec()?;
    let id = super::world::instance_id(&lua.globals().get::<mlua::Value>("source")?).unwrap();
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({
        "assetVersions":{"30":{"AssetVersionId":123,"VersionNumber":5}},
        "modelVersions":{"123":{"$ref":id}},
        "baseSets":[{"AssetSetId":7}]
    });
    tick(&lua, &sched);
    lua.load(r#"
        assert(results[1]==123 and results[2].Uri=="rbxassetid://30?version=5")
        local seen={[source]=true}
        for i=3,6 do
            local copy=results[i].Template
            assert(not seen[copy])
            seen[copy]=true
        end
        assert(results[7].ColorMapContent==original and results[8].ColorMapContent==original)
        assert(results[9][1].AssetSetId=="7" and results[10][1].CategoryId=="7")
        for i=11,13 do assert(#results[i]==0) end
        assert(results[14]==false)
    "#).exec()
}

#[test]
fn versioned_asset_templates_are_cloned_and_can_create_mesh_parts() -> Result<()> {
    let (lua, w) = setup()?;
    lua.load(
        r#"
        local mesh=assets:CreateEditableMesh()
        mesh:AddTriangle(mesh:AddVertex(p(0,0,0)),mesh:AddVertex(p(3,0,0)),mesh:AddVertex(p(0,4,0)))
        template=assets:CreateMeshPartAsync(Content.fromObject(mesh))
        template.Name="Template"
    "#,
    )
    .exec()?;
    let id = super::world::instance_id(&lua.globals().get::<mlua::Value>("template")?).unwrap();
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({
        "assetVersions":{"30":{"AssetVersionId":123,"VersionNumber":5},"31":123},
        "latestVersionUri":{"30":"rbxassetid://30?version=5"},
        "meshParts":{"30":{"$ref":id}},
        "modelAssets":{"30":{"$ref":id}},"modelVersions":{"123":{"$ref":id}}
    });
    lua.load(r#"
        local insert=game:GetService("InsertService")
        assert(insert:GetLatestAssetVersionAsync(30)==123)
        local uri=assets:GetLatestVersionUriAsync(Content.fromAssetId(30))
        assert(uri.Uri=="rbxassetid://30?version=5")
        local a=assets:LoadAssetAsync(30)
        local b=insert:LoadAssetVersion(123)
        assert(a.Template~=template and b.Template~=a.Template and template.Parent==nil)
        local c=insert:CreateMeshPartAsync("rbxassetid://30",Enum.CollisionFidelity.Box,Enum.RenderFidelity.Performance)
        assert(c.Size==template.Size and c.CollisionFidelity==Enum.CollisionFidelity.Box)
        local function mesh(uri)
            return insert:CreateMeshPartAsync(uri,Enum.CollisionFidelity.Box,Enum.RenderFidelity.Performance)
        end
        assert(mesh(uri.Uri).Size==template.Size)
        assert(mesh("rbxassetid://31").Size==template.Size)
        assert(not pcall(mesh,"rbxassetid://30?version=123"))
        assert(not pcall(mesh,"rbxassetid://31?version=5"))
        assert(not pcall(insert.LoadAsset,insert,123))
    "#).exec()
}

#[test]
fn avatar_collider_tracks_received_tools_without_echoing_server_changes() -> Result<()> {
    use serde_json::json;
    use super::world;
    let (lua,ctx)=setup()?;
    let sched=scheduler_for(&lua)?;
    lua.load(r#"
        function rig(mode)
            local m=game.Players:CreateHumanoidModelFromDescriptionAsync(Instance.new("HumanoidDescription"),Enum.HumanoidRigType.R15)
            m.Parent=workspace
            m.Humanoid:ApplyAvatarRulesAsync({AvatarCollisionRules={CollisionMode="SingleCollider",TouchAndQueryDetectionMode=mode}})
            return m
        end
        a,b=rig("UseCollider"),rig("UseParts")
    "#).exec()?;
    let id=|name:&str| world::instance_id(&lua.globals().get(name).unwrap()).unwrap();
    let apply=|seq:u64,actions| world::apply_delta_with_lua(&lua,&ctx,&json!({
        "version":1,"sequence":seq,"delta":true,"actions":actions
    }),None);
    let mutations=||ctx.borrow().effects["mutations"].as_array().unwrap().len();
    let initial=mutations();
    apply(3,json!([
        {"sequence":2,"kind":"create","node":{"id":"tool","name":"Gear","class_name":"Tool","parent":id("a")}},
        {"sequence":3,"kind":"create","node":{"id":"handle","name":"Handle","class_name":"Part","parent":"tool",
            "properties":{"CanCollide":true,"CanTouch":true,"CanQuery":true}}}
    ]))?;
    lua.load(r#"
        handle=a.Gear.Handle
        assert(not handle.CanCollide and not handle.CanTouch and not handle.CanQuery,"received equip")
        count=0
        handle:GetPropertyChangedSignal("CanTouch"):Connect(function() count+=1 end)
    "#).exec()?;
    apply(4,json!([{"sequence":4,"kind":"set","id":"handle","fields":{"CanTouch":true,"CanCollide":false}}]))?;
    tick(&lua,&sched);
    lua.load("assert(not handle.CanTouch and count==0,'masked update')").exec()?;
    apply(5,json!([{"sequence":5,"kind":"set","id":"tool","property":"Parent","value":{"$ref":id("b")}}]))?;
    tick(&lua,&sched);
    lua.load("assert(handle.CanTouch and handle.CanQuery and not handle.CanCollide and count==1,'transfer')").exec()?;
    apply(7,json!([
        {"sequence":6,"kind":"set","id":"handle","fields":{"CanTouch":false}},
        {"sequence":7,"kind":"set","id":"tool","fields":{"Parent":{"$ref":"ws"}}}
    ]))?;
    tick(&lua,&sched);
    lua.load("assert(not handle.CanTouch and not handle.CanCollide and handle.CanQuery and count==2,'restore')").exec()?;
    assert_eq!(mutations(),initial);
    lua.load("a.Humanoid.Health=0; assert(a.Head.CanCollide)").exec()?;
    let head=world::instance_id(&lua.load("return a.Head").eval()?).unwrap();
    apply(9,json!([
        {"sequence":8,"kind":"set","id":"tool","fields":{"Parent":{"$ref":id("a")}}},
        {"sequence":9,"kind":"set","id":head,"fields":{"CanTouch":true}}
    ]))?;
    lua.load("assert(a.Head.CanCollide and not a.Head.CanTouch and not handle.CanQuery,'preserve death collision')").exec()?;
    assert!(apply(11,json!([
        {"sequence":10,"kind":"set","id":"handle","fields":{"CanCollide":true}},
        {"sequence":11,"kind":"create","node":{"name":"missing id"}}
    ])).is_err());
    apply(10,json!([{"sequence":10,"kind":"remove","id":world::instance_id(&lua.load("return a.CollisionPart").eval()?).unwrap()}]))?;
    lua.load("assert(not a.Humanoid.UsesAvatarCollider and not handle.CanCollide and handle.CanQuery)").exec()?;
    Ok(())
}

#[test]
fn avatar_collider_tracks_equipment_across_rigs_and_restores_detached_parts() -> Result<()> {
    let (lua, _w) = setup()?;
    lua.load(r#"
        local function rig(mode)
            local m=game.Players:CreateHumanoidModelFromDescriptionAsync(Instance.new("HumanoidDescription"),Enum.HumanoidRigType.R15)
            m.Parent=workspace
            m.Humanoid:ApplyAvatarRulesAsync({AvatarCollisionRules={CollisionMode="SingleCollider",TouchAndQueryDetectionMode=mode}})
            return m
        end
        local a,b=rig("UseCollider"),rig("UseParts")
        local tool=Instance.new("Tool")
        local p=Instance.new("Part",tool)
        p.Name="Handle"
        p.CanTouch=false
        tool.Parent=a
        assert(not p.CanCollide and not p.CanTouch and not p.CanQuery,"equip")
        local extra=Instance.new("Part",tool)
        assert(not extra.CanCollide and not extra.CanTouch and not extra.CanQuery,"late part")
        tool.Parent=b
        assert(not p.CanCollide and p.CanTouch and p.CanQuery,"transfer")
        a.Humanoid:ApplyAvatarRulesAsync({})
        assert(not p.CanCollide and p.CanTouch,"old owner")
        tool.Parent=nil
        assert(p.CanCollide and not p.CanTouch and p.CanQuery,"unequip")
        assert(extra.CanCollide and extra.CanTouch and extra.CanQuery)
        p.CanTouch=true
        b.Humanoid:ApplyAvatarRulesAsync({})
        assert(p.CanTouch,"stale restore")
        local c=rig("UseCollider")
        tool.Parent=c
        c.CollisionPart:Destroy()
        assert(not c.Humanoid.UsesAvatarCollider and c.Head.CanCollide)
        assert(p.CanCollide and p.CanTouch and p.CanQuery)
        local d=rig("UseCollider")
        tool.Parent=d
        d.CollisionPart.Parent=workspace
        assert(not d.Humanoid.UsesAvatarCollider and p.CanCollide and p.CanTouch,"detach collider")
        local e=rig("UseParts")
        tool.Parent=e
        local h=e.Humanoid
        h.Parent=nil
        assert(not h.UsesAvatarCollider and p.CanCollide,"detach humanoid")
    "#).exec()
}

#[test]
fn single_collider_separates_physics_from_avatar_queries() -> Result<()> {
    let (lua, _w) = setup()?;
    let sched = scheduler_for(&lua)?;
    lua.load(r#"
        local rig=game.Players:CreateHumanoidModelFromDescriptionAsync(Instance.new("HumanoidDescription"),Enum.HumanoidRigType.R15)
        rig.Parent=workspace
        local h=rig.Humanoid
        local tool=Instance.new("Tool",rig)
        local handle=Instance.new("Part",tool)
        handle.Name="Handle"
        handle.CanTouch=false
        local param=RaycastParams.new()
        param.FilterType=Enum.RaycastFilterType.Include
        local function ray(p,physical)
            param.FilterDescendantsInstances={p}
            param.RespectCanCollide=physical
            return workspace:Raycast(p.Position+Vector3.new(0,0,10),Vector3.new(0,0,-20),param)
        end
        h:ApplyAvatarRulesAsync({AvatarCollisionRules={CollisionMode="SingleCollider"}})
        local box=rig.CollisionPart
        assert(box.CanCollide and not box.CanQuery and not box.CanTouch)
        assert(math.abs(box.Position.Y+box.Size.Y/2-rig.Head.Position.Y-rig.Head.Size.Y/2)<.01)
        assert(not handle.CanCollide)
        assert(not ray(box,false) and ray(box,true).Instance==box)
        assert(ray(rig.Head,false).Instance==rig.Head and not ray(rig.Head,true))
        local rules=Instance.new("AvatarRules")
        local c=Instance.new("AvatarCollisionRules",rules)
        c.CollisionMode=Enum.AvatarSettingsCollisionMode.SingleCollider
        c.TouchAndQueryDetectionMode=Enum.AvatarSettingsTouchAndQueryDetectionMode.UseCollider
        h:ApplyAvatarRulesAsync(rules)
        box=rig.CollisionPart
        assert(box.CanTouch and ray(box,false).Instance==box)
        assert(not rig.Head.CanTouch and not ray(rig.Head,false) and not ray(handle,false))
        local trigger=Instance.new("Part",workspace)
        trigger.Size=Vector3.new(8,8,8)
        trigger.CFrame=box.CFrame
        trigger.CanCollide=false
        trigger.Anchored=true
        hits=0
        trigger.Touched:Connect(function(part)
            if part:IsDescendantOf(rig) then
                assert(part==box,part.Name)
                hits+=1
            end
        end)
        workspace:StepPhysics(.01)
        cleanup=function()
        h:ApplyAvatarRulesAsync({})
        assert(handle.CanCollide and not handle.CanTouch and handle.CanQuery)
        assert(rig.Head.CanTouch and rig.Head.CanQuery and box.Parent==nil)
        end
    "#).exec()?;
    tick(&lua,&sched);
    lua.load("assert(hits==1,tostring(hits)); cleanup()").exec()
}

#[test]
fn avatar_neck_tracks_socket_containers_and_ignores_unrelated_folders() -> Result<()> {
    let (lua, _ctx) = setup()?;
    lua.load(r#"
        for _, action in {"detach", "destroy", "move", "socket", "optional"} do
            local m = game.Players:CreateHumanoidModelFromDescriptionAsync(
                Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R15)
            m.Parent = workspace
            local h, neck = m.Humanoid, m:FindFirstChild("Neck", true)
            h.BreakJointsOnDeath = false
            h.RequiresNeck = action ~= "optional"
            local container = Instance.new("Folder", m.Head)
            local inner = Instance.new("Folder", container)
            neck.Attachment1.Parent = inner
            local unrelated = Instance.new("Folder", m.Head)
            Instance.new("Attachment", unrelated).Name = neck.Attachment1.Name
            unrelated:Destroy()
            local second = Instance.new("Folder", m.Head)
            container.Parent = second
            assert(h.Health > 0, "same head or unrelated attachment")
            if action == "destroy" then container:Destroy()
            elseif action == "move" then container.Parent = m.UpperTorso
            elseif action == "socket" then neck.Attachment1:Destroy()
            else container.Parent = nil end
            assert((h.Health > 0) == (action == "optional"), action)
        end
    "#).exec()
}

#[test]
fn avatar_requires_neck_follows_deep_sockets_and_shadowed_joints() -> Result<()> {
    let (lua, _ctx) = setup()?;
    lua.load(r#"
        local function rig()
            local m = game.Players:CreateHumanoidModelFromDescriptionAsync(
                Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R15)
            m.Parent = workspace
            m.Humanoid.BreakJointsOnDeath = false
            return m.Humanoid, m:FindFirstChild("Neck", true)
        end
        local h, neck = rig()
        local parent = h.Parent.Head
        for i = 1,270 do parent = Instance.new("Attachment", parent) end
        neck.Attachment1.Parent = parent
        assert(h.Health > 0, "connected deep socket")
        neck.Attachment1.Parent = nil
        assert(h.Health == 0, "detached deep socket")
        local other, link = rig()
        local holder = Instance.new("Folder", other.Parent.Head)
        link.Parent = holder
        assert(other.Health > 0, "joint still inside character")
        holder.Parent = nil
        assert(other.Health == 0, "joint left with its folder")
        local shadowed, joint = rig()
        local folder = Instance.new("Folder", shadowed.Parent)
        local decoy = Instance.new("StringValue", joint.Parent)
        decoy.Name = "Neck"
        joint.Parent = folder
        assert(shadowed.Health > 0, "joint moved within character")
        joint.Attachment1.Parent = nil
        assert(shadowed.Health == 0, "hidden joint lost its socket")
        local optional, loose = rig()
        optional.RequiresNeck = false
        local group = Instance.new("Model", optional.Parent)
        loose.Parent = group
        group.Parent = nil
        assert(optional.Health > 0, "optional joint removed with model")
    "#).exec()
}

#[test]
fn avatar_requires_neck_observes_transient_disconnects_and_opt_out() -> Result<()> {
    let (lua, _ctx) = setup()?;
    lua.load(r#"
        local function rig(kind)
            local m=game.Players:CreateHumanoidModelFromDescriptionAsync(Instance.new("HumanoidDescription"),kind)
            m.Parent=workspace
            local h=m.Humanoid
            h.BreakJointsOnDeath=false
            local j=m:FindFirstChild("Neck",true)
            assert(j and j:IsA(kind==Enum.HumanoidRigType.R6 and "Motor6D" or "AnimationConstraint") and h.Health>0,"neck fixture")
            return h,j
        end
        local r6,r15=Enum.HumanoidRigType.R6,Enum.HumanoidRigType.R15
        local h,j=rig(r6)
        local head=j.Part1
        j.Part1=head
        j.Parent=j.Part0
        assert(h.Health>0,"connected")
        j.Part1=nil
        j.Part1=head
        assert(h.Health==0,"transient disconnect")
        local k,w=rig(r6)
        k.RequiresNeck=false
        w.Enabled=false
        w:Destroy()
        assert(k.Health>0,"opt out")
        local a,b=rig(r6)
        b:Destroy()
        assert(a.Health==0,"destroy")
        local c,d=rig(r15)
        d.Enabled=false
        assert(c.Health==0,"disabled motor")
        local g,t=rig(r15)
        g.BreakJointsOnDeath=true
        local spring=Instance.new("SpringConstraint",g.Parent.Head)
        spring.Attachment0=t.Attachment0
        spring.Attachment1=t.Attachment1
        t.Attachment0=nil
        assert(g.Health==0,"attachment disconnected")
        assert(not g.Parent:FindFirstChildWhichIsA("AnimationConstraint",true) and spring.Parent,"upgraded joints")
        local e,f=rig(r6)
        e.BreakJointsOnDeath=true
        f.Parent=nil
        assert(e.Health==0 and not e.Parent:FindFirstChildWhichIsA("Motor6D",true),"detach")
        local i,joint=rig(r6)
        joint.Parent=i.Parent.Torso
        i.Parent.Head:Destroy()
        assert(i.Health==0,"destroy endpoint outside joint subtree")
        local n,neck=rig(r15)
        neck.Attachment0:Destroy()
        assert(n.Health==0,"destroy socket")
        local m,link=rig(r15)
        local unrelated=Instance.new("Attachment",m.Parent.Head)
        unrelated:Destroy()
        assert(m.Health>0,"unrelated attachment")
        link.Attachment1.Parent=workspace
        assert(m.Health==0,"detach socket")
        local nested,socket=rig(r15)
        local outer=Instance.new("Attachment",nested.Parent.Head)
        local inner=Instance.new("Attachment",outer)
        socket.Attachment1.Parent=inner
        assert(nested.Health>0,"socket remains on head")
        inner:Destroy()
        assert(nested.Health==0,"nested socket removed")
        local p,q=rig(r15)
        local replacement=p.Parent.Head:Clone()
        assert(p:ReplaceBodyPartR15(Enum.BodyPartR15.Head,replacement))
        assert(p.Health>0,"atomic head swap")
        replacement.Parent=nil
        assert(p.Health==0,"detach replacement")
    "#).exec()
}

#[test]
fn local_seated_death_releases_rider_without_reviving_or_breaking_opt_out_rig() -> Result<()> {
    let (lua, _world) = setup()?;
    let s = scheduler_for(&lua)?;
    lua.load(r#"
        local function rider()
            local m=Instance.new("Model",workspace)
            local h=Instance.new("Humanoid",m)
            local root=Instance.new("Part",m)
            root.Name="HumanoidRootPart"
            local motor=Instance.new("Motor6D",root)
            motor.Part0=root
            motor.Part1=Instance.new("Part",m)
            return h,motor
        end
        events={}
        for _,breakRig in {true,false} do
            local seat=Instance.new("Seat",workspace)
            local h,motor=rider()
            h.BreakJointsOnDeath=breakRig
            seat:Sit(h)
            h.Seated:Connect(function(active) table.insert(events,tostring(active)) end)
            h.Died:Connect(function() table.insert(events,"dead") end)
            h.Health=0
            assert(h:GetState()==Enum.HumanoidStateType.Dead)
            assert(not h.Sit and not h.SeatPart and not seat.Occupant,"still seated: "..tostring(breakRig))
            assert((motor.Parent==nil)==breakRig)
            local nextRider=rider()
            seat:Sit(nextRider)
            assert(seat.Occupant==nextRider and nextRider.SeatPart==seat)
        end
    "#).exec()?;
    tick(&lua, &s);
    assert_eq!(lua.load("return table.concat(events,',')").eval::<String>()?, "false,dead,false,dead");
    Ok(())
}

#[test]
fn received_seated_death_does_not_echo_local_weld_destruction() -> Result<()> {
    let (lua, ctx) = setup()?;
    let s = scheduler_for(&lua)?;
    lua.load(r#"
        seat=Instance.new("Seat",workspace)
        local rig=Instance.new("Model",workspace)
        h=Instance.new("Humanoid",rig)
        Instance.new("Part",rig).Name="HumanoidRootPart"
        h.BreakJointsOnDeath=false
        seat:Sit(h)
        assert(h.SeatPart==seat)
    "#).exec()?;
    let id=super::world::instance_id(&lua.globals().get("h")?).unwrap();
    let mutations=||ctx.borrow().effects["mutations"].as_array().unwrap().len();
    let before=mutations();
    super::world::apply_delta_with_lua(&lua,&ctx,&serde_json::json!({
        "version":1,"sequence":2,"delta":true,"actions":[
            {"sequence":2,"kind":"set","id":id,"fields":{"Health":0}}
        ]
    }),None)?;
    lua.load(r#"
        assert(not h.Sit and not h.SeatPart and not seat.Occupant)
        assert(not seat:FindFirstChild("SeatWeld") and h:GetState()==Enum.HumanoidStateType.Dead)
    "#).exec()?;
    tick(&lua, &s);
    assert_eq!(mutations(),before);
    Ok(())
}

#[test]
fn avatar_death_breaks_only_character_joints_when_enabled() -> Result<()> {
    let (lua, ctx) = setup()?;
    lua.load(r#"
        function deathRig()
            local model=Instance.new("Model",workspace)
            local h=Instance.new("Humanoid",model)
            local a,b=Instance.new("Part",model),Instance.new("Part",model)
            local motor=Instance.new("Motor6D",a)
            motor.Part0=a
            motor.Part1=b
            return h,motor
        end
        local h,j=deathRig()
        local k,w=deathRig()
        local stray=Instance.new("Humanoid",workspace)
        stray.Health=0
        assert(j.Parent and w.Parent,"workspace is not a character")
        h:TakeDamage(100)
        assert(j.Parent==nil and w.Parent~=nil,"break only dead character")
        assert(h:GetState()==Enum.HumanoidStateType.Dead,"dead state")
        k.BreakJointsOnDeath=false
        k.Health=0
        assert(w.Parent and k:GetState()==Enum.HumanoidStateType.Dead,"opt out")
        local m,p=deathRig()
        m:SetStateEnabled(Enum.HumanoidStateType.Dead,false)
        m.Health=0
        assert(p.Parent and m:GetState()~=Enum.HumanoidStateType.Dead,"disabled")
        local n,q=deathRig()
        n.EvaluateStateMachine=false
        n.Health=0
        assert(q.Parent,"manual state machine")
        received,joint=deathRig()
    "#).exec()?;
    let id=super::world::instance_id(&lua.globals().get("received")?).unwrap();
    let mutations=||ctx.borrow().effects["mutations"].as_array().unwrap().len();
    let before=mutations();
    super::world::apply_delta_with_lua(&lua,&ctx,&serde_json::json!({
        "version":1,"sequence":2,"delta":true,"actions":[
            {"sequence":2,"kind":"set","id":id,"fields":{"Health":0}}
        ]
    }),None)?;
    lua.load("assert(joint.Parent==nil and received:GetState()==Enum.HumanoidStateType.Dead)").exec()?;
    assert_eq!(mutations(),before);
    Ok(())
}

#[test]
fn avatar_death_collision_respects_rig_rules_and_manual_state_machines() -> Result<()> {
    let (lua, _w) = setup()?;
    let sched = scheduler_for(&lua)?;
    lua.load(r#"
        local function rig(kind)
            local model=game.Players:CreateHumanoidModelFromDescriptionAsync(Instance.new("HumanoidDescription"),kind)
            model.Parent=workspace
            return model,model.Humanoid
        end
        local r,h=rig(Enum.HumanoidRigType.R15)
        assert(h:GetCanCollideOnDeath(r.Head,true) and not h:GetCanCollideOnDeath(r.Head,false))
        assert(not pcall(h.GetCanCollideOnDeath,h,nil,true))
        assert(not pcall(h.GetCanCollideOnDeath,h,h,true))
        h:ApplyAvatarRulesAsync({AvatarCollisionRules={CollisionMode="SingleCollider"}})
        assert(h:GetCanCollideOnDeath(r.LeftHand,false))
        assert(not h:GetCanCollideOnDeath(r.HumanoidRootPart,true))
        assert(not h:GetCanCollideOnDeath(r.CollisionPart,false))
        local other=Instance.new("Part",r)
        assert(not h:GetCanCollideOnDeath(other,false))
        other.Parent=Instance.new("Accessory",r)
        other.Name="Head"
        assert(not h:GetCanCollideOnDeath(other,false))
        events={}
        r.LeftHand:GetPropertyChangedSignal("CanCollide"):Connect(function()
            table.insert(events,"hand")
        end)
        h.Died:Connect(function()
            assert(r.LeftHand.CanCollide and r.Head.CanCollide and not r.HumanoidRootPart.CanCollide)
            table.insert(events,"died")
        end)
        h.Health=0
        h.Health=0
        assert(r.Head.CanCollide and r.LeftHand.CanCollide and not r.HumanoidRootPart.CanCollide)
        assert(h:GetCanCollideOnDeath(r.Head,false))
        local b,k=rig(Enum.HumanoidRigType.R15)
        k:ApplyAvatarRulesAsync({AvatarCollisionRules={BodyPartsCollidableOnDeath=false}})
        assert(not k:GetCanCollideOnDeath(b.Head,true))
        assert(k:GetCanCollideOnDeath(r.Head,true))
        b.Head.CanCollide=true
        k:TakeDamage(200)
        assert(not b.Head.CanCollide)
        local c,m=rig(Enum.HumanoidRigType.R15)
        m:ApplyAvatarRulesAsync({AvatarCollisionRules={CollisionMode="SingleCollider"}})
        m.EvaluateStateMachine=false
        m.Health=0
        assert(not c.Head.CanCollide and m:GetCanCollideOnDeath(c.Head,false))
        local old,o=rig(Enum.HumanoidRigType.R6)
        assert(o:GetCanCollideOnDeath(old.HumanoidRootPart,true) and not o:GetCanCollideOnDeath(old.Head,false))
    "#).exec()?;
    tick(&lua,&sched);
    lua.load("assert(table.concat(events,',')=='hand,died',table.concat(events,','))").exec()
}

#[test]
fn avatar_rules_apply_atomically_and_makeup_tracks_the_rendered_decal() -> Result<()> {
    let (lua, _w) = setup()?;
    lua.load(r#"
        local a=game:GetService("AvatarEditorService")
        local rules=a:GetAvatarRulesAsync()
        assert(#rules.BodyColorsPalette>30 and #rules.WearableAssetTypes>20)
        local d=Instance.new("HumanoidDescription")
        d.HeightScale=2
        local fixed=a:ConformToAvatarRulesAsync(d)
        assert(fixed~=d and fixed.HeightScale<1.1 and d.HeightScale==2)
        local clothed=a:CheckApplyDefaultClothingAsync(d)
        assert(clothed.Shirt~=0 and clothed.Pants~=0 and d.Shirt==0)
        assert(a:CheckApplyDefaultClothingAsync(clothed)==nil)
        local makeup=Instance.new("MakeupDescription",fixed)
        local ink=assets:CreateEditableImage({Size=v(1,1)})
        local decal=assets:CreateDecalAsync({ColorMap=Content.fromObject(ink)})
        makeup.Instance=decal
        makeup.Order=1
        local top=makeup:Clone()
        top.Order,top.Parent=2,fixed
        local rig=game:GetService("Players"):CreateHumanoidModelFromDescriptionAsync(fixed,Enum.HumanoidRigType.R15)
        local h=rig.Humanoid
        local n=0
        for _,desc in h.HumanoidDescription:GetChildren() do
            if desc:IsA("MakeupDescription") then
                assert(desc:GetAppliedInstance()==rig.Head.Makeup)
                n+=1
            end
        end
        assert(n==2 and rig.Head.Makeup~=decal)
        local before=rig.Head.CanCollide
        h:ApplyAvatarRulesAsync({AvatarRules={AvatarCollisionRules={CollisionMode="SingleCollider",SingleColliderSize=p(1,2,3)}}})
        local collider=rig.CollisionPart
        assert(h.UsesAvatarCollider and collider.Size==p(1,2,3) and not rig.Head.CanCollide)
        local ok,reason=pcall(h.ApplyAvatarRulesAsync,h,{AvatarCollisionRules={Typos=true,CollisionMode="bad"}})
        assert(not ok and reason:find("Typos") and reason:find("CollisionMode"))
        assert(rig.CollisionPart==collider)
        h:ApplyAvatarRulesAsync(nil)
        assert(not h.UsesAvatarCollider and collider.Parent==nil and rig.Head.CanCollide==before)
    "#).exec()
}

#[test]
fn native_asset_jobs_capture_options_and_commit_after_resume() -> Result<()> {
    let (lua, _w) = setup()?;
    let sched = scheduler_for(&lua)?;
    lua.load(r#"
        local mesh=assets:CreateEditableMesh()
        mesh:AddTriangle(mesh:AddVertex(p(0,0,0)),mesh:AddVertex(p(1,0,0)),mesh:AddVertex(p(0,1,0)))
        local src=Content.fromObject(mesh)
        local opts={FixedSize=false,CollisionFidelity=Enum.CollisionFidelity.Box}
        pixel=Content.fromObject(assets:CreateEditableImage({Size=v(1,1)}))
        local maps={ColorMap=pixel}
        local layers={maps}
        decal=Instance.new("Decal")
        local deform=Instance.new("WrapDeformer")
        assert(deform.CreateEditableMeshAsync~=assets.CreateEditableMeshAsync)
        assert(not pcall(deform.CreateEditableMeshAsync,assets))
        assert(not pcall(assets.CreateEditableMeshAsync,deform,src))
        task.spawn(function() copy=assets:CreateEditableMeshAsync(src,opts) end)
        task.spawn(function() part=assets:CreateMeshPartAsync(src,opts) end)
        task.spawn(function() surface=assets:CreateSurfaceAppearanceAsync(maps) end)
        task.spawn(function() image=assets:CreateEditableImageAsync(pixel) end)
        task.spawn(function() status,saved=assets:CreateDataModelContentAsync(pixel) end)
        task.spawn(function() composed=select('#',assets:ComposeDecalAsync(decal,layers)) end)
        assert(not (copy or part or surface or image or status or composed or decal.ColorMapContent.Object))
        table.clear(opts)
        table.clear(maps)
        table.clear(layers)
    "#).exec()?;
    tick(&lua, &sched);
    lua.load(r#"
        assert(not copy.FixedSize and part.CollisionFidelity==Enum.CollisionFidelity.Box)
        assert(surface.ColorMapContent==pixel and image~=pixel.Object and image.Size==v(1,1))
        assert(status==Enum.CreateContentResult.Success and saved.SourceType==Enum.ContentSourceType.Opaque)
        assert(composed==0 and decal.ColorMapContent==Content.none)
    "#).exec()
}

#[test]
fn wrap_field_moves_positions_and_uv_transfer_round_trips() -> Result<()> {
    let (lua, _w) = setup()?;
    let sched = scheduler_for(&lua)?;
    lua.load(r#"
        task.spawn(function()
        local function quad(z,flip)
            local m=assets:CreateEditableMesh()
            local a,b,c,d=m:AddVertex(p(-1,-1,z)),m:AddVertex(p(1,-1,z)),m:AddVertex(p(1,1,z)),m:AddVertex(p(-1,1,z))
            local f=m:AddFace(a,b,c,d)
            local lo,hi=0,1
            if flip then lo,hi=1,0 end
            m:SetFaceUVs(f,{m:AddUV(v(lo,1)),m:AddUV(v(hi,1)),m:AddUV(v(hi,0)),m:AddUV(v(lo,0))})
            return m,a
        end
        local parent,key=quad(0,false)
        local part=assets:CreateMeshPartAsync(Content.fromObject(parent))
        part.Anchored=true
        part.Parent=workspace
        local surface=Instance.new("SurfaceAppearance",part)
        surface.SurfaceSlot=3
        assert(part:GetSurfaceSlotsAsync()[1]==3)
        local target=Instance.new("WrapTarget",part)
        local cage=quad(0,true)
        target.CageMeshContent=Content.fromObject(cage)
        local deform=Instance.new("WrapDeformer",part)
        local moved=quad(1,true)
        deform:SetCageMeshContent(Content.fromObject(moved),CFrame.new(0,0,1))
        local frame=CFrame.Angles(.1,.2,.3)
        local result=deform:GetDeformedCFrameAsync(frame)
        assert(result.Position==p(0,0,2) and result.LookVector==frame.LookVector)
        local mesh=deform:CreateEditableMeshAsync()
        assert(mesh.FixedSize and mesh:GetPosition(key)==p(-1,-1,2) and parent:GetPosition(key).Z==0)
        local decal=Instance.new("Decal",part)
        local transfer=Instance.new("WrapTextureTransfer",decal)
        local image=assets:CreateEditableImage({Size=v(2,2)})
        local data=buffer.create(16)
        for i,c in {0xff0000ff,0xff00ff00,0xffff0000,0xffffffff} do buffer.writeu32(data,4*i-4,c) end
        image:WritePixelsBuffer(v(0,0),v(2,2),data)
        local function bytes(im) return buffer.tostring(im:ReadPixelsBuffer(v(0,0),v(2,2))) end
        assert(not pcall(target.CreateTextureInCageSpaceAsync,target,image,{Unknown=true}))
        local mirrored=target:CreateTextureInCageSpaceAsync(image)
        assert(bytes(image)~=bytes(mirrored))
        local restored=target:CreateTextureInTargetSpaceAsync(mirrored,transfer)
        assert(bytes(restored)==bytes(image))
        local cfg={Position=p(0,0,0),Size=p(2,2,2),Up=p(0,1,0),Direction=p(0,0,1)}
        local brush={Decal=image,FadeAngle=90,BlendIntensity=1,ColorBlendType=Enum.ImageCombineType.Overwrite}
        assert(not pcall(restored.DrawImageProjected,restored,transfer,cfg,brush))
        transfer:PrepareProjectionMeshDataAsync()
        restored:DrawImageProjected(transfer,cfg,brush)
        assert(bytes(restored)==bytes(mirrored))
        cage:SetPosition(key,p(-2,-1,0))
        assert(not pcall(restored.DrawImageProjected,restored,transfer,cfg,brush))
        finishedWrap=true
        end)
    "#).exec()?;
    // Mesh part creation followed by six independent mesh/wrap waits.
    for _ in 0..7 {
        lua.load("assert(not finishedWrap)").exec()?;
        tick(&lua, &sched);
    }
    lua.load("assert(finishedWrap)").exec()
}

#[test]
fn received_waveforms_keep_authored_tangents_and_explicit_clears() -> Result<()> {
    use crate::rust_host::{world,values};
    use serde_json::json;
    let (lua,ctx)=setup()?;
    let mut bytes=vec![2,0,0,0,2,0,0,0];
    for (mode,flags,value) in [(2,2,0.25f32),(1,1,0.75)] {
        bytes.extend([mode,flags]);
        for v in [value,2.,2.] { bytes.extend(v.to_le_bytes()); }
    }
    for word in [1u32,2,0,240000] { bytes.extend(word.to_le_bytes()); }
    world::apply_delta_with_lua(&lua,&ctx,&json!({"version":1,"delta":true,"sequence":2,"actions":[
        {"kind":"create","sequence":2,"node":{"id":"buzz","class_name":"HapticEffect","name":"Buzz",
        "parent":"ws","properties":{"Archivable":true,"WaveformData":{"$bytes_hex":values::hex_encode(&bytes)}},
        "attributes":{},"attributes_known":true,"collection_tags":[],"collection_tags_known":true}}
    ]}),None)?;
    lua.load(r#"
        local effect=workspace.Buzz
        local keys=effect:GetWaveformKeys()
        assert(#keys==2 and keys[2].Time==100 and keys[2].Value==.75)
        assert(keys[1].LeftTangent==nil and keys[1].RightTangent==2)
        assert(keys[2].LeftTangent==2 and keys[2].RightTangent==nil)
        keys[1].Value=0
        assert(effect:GetWaveformKeys()[1].Value==.25)
        effect:SetWaveformKeys({})
        assert(#effect:GetWaveformKeys()==0 and #effect:Clone():GetWaveformKeys()==0)
    "#).exec()
}

#[test]
fn haptic_waveforms_round_trip_without_sharing_mutable_keys() -> Result<()> {
    let (lua, _w) = setup()?;
    lua.load(r#"
        local group=Instance.new("Folder")
        local effect=Instance.new("HapticEffect",group)
        effect.Type=Enum.HapticEffectType.Custom
        assert(#effect:GetWaveformKeys()==0)
        local a=FloatCurveKey.new(0,0.5)
        a.LeftTangent,a.RightTangent=-2,3
        local b=FloatCurveKey.new(100,1,Enum.KeyInterpolationMode.Linear)
        effect:SetWaveformKeys({a,b})
        a.Value=0
        local keys=effect:GetWaveformKeys()
        assert(#keys==2 and typeof(keys[1])=="FloatCurveKey")
        assert(keys[1].Value==0.5 and keys[1].LeftTangent==-2 and keys[1].RightTangent==3)
        assert(keys[2].Time==100 and keys[2].Interpolation==Enum.KeyInterpolationMode.Linear)
        keys[1].Value=1
        keys[2]=nil
        assert(not pcall(effect.SetWaveformKeys,effect,{b,a}))
        local copy=group:Clone().HapticEffect
        effect:SetWaveformKeys({})
        assert(#effect:GetWaveformKeys()==0)
        local saved=copy:GetWaveformKeys()
        assert(#saved==2 and saved[1].Value==0.5 and saved[1].RightTangent==3)
        saved[1].Value=0.25
        copy:SetWaveformKeys(saved)
        assert(copy:GetWaveformKeys()[1].Value==0.25 and #effect:GetWaveformKeys()==0)
    "#).exec()
}

#[test]
fn video_frame_uses_host_media_and_tracks_playback_events() -> Result<()> {
    let (lua, w) = setup()?;
    let s = scheduler_for(&lua)?;
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({
        "video":{"rbxassetid://33":{"Width":2,"Height":1,"TimeLength":1},
                 "rbxassetid://34":{"Width":0,"Height":1,"TimeLength":1}}
    });
    lua.load(r#"
        f=Instance.new("VideoFrame",workspace)
        events={}
        for _,name in {"Loaded","Played","Paused","DidLoop","Ended"} do
            f[name]:Connect(function(uri) table.insert(events,name..":"..uri) end)
        end
        f.Video="rbxassetid://33"
        local result
        game:GetService("ContentProvider"):PreloadAsync({f},function(_,s) result=s end)
        assert(result==Enum.AssetFetchStatus.Success)
        assert(f.IsLoaded and f.Resolution==Vector2.new(2,1) and f.TimeLength==1)
        f:Play()
        f:Play()
    "#).exec()?;
    let advance = |dt| -> Result<()> {
        super::super::playback::step(&lua, &w, dt)?;
        tick(&lua, &s);
        Ok(())
    };
    advance(0.25)?;
    lua.load("assert(f.TimePosition==.25); f:Pause()").exec()?;
    advance(0.5)?;
    lua.load("assert(f.TimePosition==.25); f.Looped=true; f.Playing=true").exec()?;
    advance(1.0)?;
    lua.load("assert(f.TimePosition==.25 and f.Playing); f.Looped=false").exec()?;
    advance(0.75)?;
    lua.load(r#"
        assert(not f.Playing and f.TimePosition==1)
        assert(#events==6,table.concat(events,","))
        for i,name in {"Loaded","Played","Paused","Played","DidLoop","Ended"} do
            assert(events[i]==name..":rbxassetid://33",table.concat(events,","))
        end
        f:Play()
        assert(f.TimePosition==0)
        f.VideoContent=Content.fromAssetId(34)
        assert(not f.IsLoaded and f.TimeLength==0 and f.Resolution==Vector2.zero)
    "#).exec()?;
    advance(0.5)?;
    lua.load("assert(f.TimePosition==0 and #events==7)").exec()?;
    w.borrow_mut().snapshot.patch_client_data(serde_json::Map::from_iter([
        ("video".into(), serde_json::json!({
            "rbxassetid://34":{"Width":4,"Height":2,"TimeLength":2}
        }))
    ]));
    super::super::client_data::refresh_video_frames(&lua, &w).unwrap();
    advance(0.25)?;
    lua.load(r#"
        assert(events[8]=="Loaded:rbxassetid://34" and events[9]=="Played:rbxassetid://34")
        assert(f.TimePosition==.25 and f.Resolution==Vector2.new(4,2))
        f:Destroy()
    "#).exec()?;
    advance(0.5)
}

#[test]
fn video_sampler_supports_full_editable_image_size_and_rejects_bad_pixels() -> Result<()> {
    let (lua, w) = setup()?;
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({"video":{
        "rbxassetid://33":{"Width":1024,"Height":1024,"TimeLength":3,"Frames":[
            {"Time":0,"Pixels":{"$buffer_hex":"123456FF".repeat(1024*1024)}},
            {"Time":1,"Pixels":{"$buffer_hex":"00"}},
            {"Time":2,"Pixels":{"$buffer_hex":"ZZ".repeat(4*1024*1024)}}
        ]}
    }});
    lua.load(r#"
        local s=game:GetService("VideoService"):CreateVideoSamplerAsync(Content.fromAssetId(33))
        local rows=s:GetSamplesAtTimesAsync({0,1,2,.5})
        assert(rows[1].Image.SourceType==Enum.ContentSourceType.Opaque)
        assert(rows[1].Image==rows[4].Image and rows[2]==nil and rows[3]==nil)
        local img=assets:CreateEditableImageAsync(rows[1].Image)
        local pixel=img:ReadPixelsBuffer(v(1023,1023),v(1,1))
        assert(buffer.readu32(pixel,0)==0xFF563412)
        img:Destroy()
        retained=rows[1].Image
    "#).exec()?;
    lua.gc_collect()?;
    assert_eq!(w.borrow().assets.texture_bytes(), 4*1024*1024);
    lua.load("retained=nil").exec()?;
    lua.gc_collect()?;
    assert_eq!(w.borrow().assets.texture_bytes(), 0);
    Ok(())
}

#[test]
fn video_sampler_decodes_only_requested_host_frames() -> Result<()> {
    let (lua, w) = setup()?;
    let frames: Vec<_> = (0..8).map(|i| serde_json::json!({
        "Time":i, "Pixels":{"$buffer_hex":format!("{i:02X}0000FF").repeat(128*128)}
    })).collect();
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({"video":{
        "rbxassetid://33":{"Width":128,"Height":128,"TimeLength":8,"Frames":frames}
    }});
    lua.load(r#"
        vs=game:GetService("VideoService")
        content=Content.fromAssetId(33)
        local p=Instance.new("VideoPlayer",workspace)
        p.VideoContent=content
        assert(p:LoadAsync()==Enum.AssetFetchStatus.Success)
        p:Destroy()
    "#).exec()?;
    lua.gc_collect()?;
    let before = lua.used_memory();
    lua.load("sampler=vs:CreateVideoSamplerAsync(content)").exec()?;
    lua.gc_collect()?;
    let extra = lua.used_memory().saturating_sub(before);
    eprintln!("Lua heap for video sampler: {extra} bytes");
    assert!(extra < 128*128*4);
    lua.load(r#"
        local rows=sampler:GetSamplesAtTimesAsync({6.5,0,6.75,8,-1,9})
        assert(rows[1].Time==6 and rows[2].Time==0 and rows[4].Time==7)
        assert(rows[1].Image==rows[3].Image and not rows[5] and not rows[6])
        for _,i in {1,2,4} do
            local image=assets:CreateEditableImageAsync(rows[i].Image)
            assert(buffer.readu8(image:ReadPixelsBuffer(v(0,0),v(1,1)),0)==rows[i].Time)
            image:Destroy()
        end
    "#).exec()?;
    w.borrow_mut().snapshot["client_api"]["video"]["rbxassetid://33"]["TimeLength"] = serde_json::json!(9);
    lua.load(r#"
        assert(not pcall(sampler.GetSamplesAtTimesAsync,sampler,{1}))
        assert(vs:CreateVideoSamplerAsync(content).TimeLength==9)
    "#).exec()
}

#[test]
fn video_players_do_not_retain_frame_buffers_for_timeline_playback() -> Result<()> {
    let (lua, w) = setup()?;
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({"video":{
        "rbxassetid://33":{"Width":256,"Height":256,"TimeLength":2,
            "Frames":[{"Time":0,"Pixels":{"$buffer_hex":"FF0000FF".repeat(256*256)}}]},
        "rbxassetid://34":{"Width":0,"Height":1,"TimeLength":2},
        "rbxassetid://35":{"Width":1,"Height":1,"TimeLength":"bad"}
    }});
    lua.load(r#"
        players={}
        for i=1,8 do
            local p=Instance.new("VideoPlayer",workspace)
            p.VideoContent=Content.fromAssetId(33)
            players[i]=p
        end
        players[1]:Play()
    "#).exec()?;
    lua.gc_collect()?;
    let before = lua.used_memory();
    lua.load("for i=2,8 do players[i]:Play() end").exec()?;
    lua.gc_collect()?;
    let extra = lua.used_memory().saturating_sub(before);
    eprintln!("Lua heap for 7 additional video players: {extra} bytes");
    assert!(extra < 256 * 1024, "retained at least one full frame");
    super::super::playback::step(&lua, &w, 0.25)?;
    lua.load(r#"
        for _,p in players do
            assert(p.IsPlaying and p.IsLoaded and p.TimePosition==.25)
            assert(p.Resolution==Vector2.new(256,256) and p.TimeLength==2)
        end
        for _,id in {34,35} do
            local p=players[1]
            p.VideoContent=Content.fromAssetId(id)
            assert(p:LoadAsync()==Enum.AssetFetchStatus.Failure)
            assert(not p.IsPlaying and not p.IsLoaded and p.TimeLength==0)
        end
    "#).exec()
}

#[test]
fn unrelated_media_updates_preserve_loaded_players_and_video_status() -> Result<()> {
    use serde_json::json;
    let (lua, w) = setup()?;
    let mut data = json!({
        "video":{"rbxassetid://33":{"Width":2,"Height":1,"TimeLength":2}},
        "speech":{"voice":{"Test":{"Samples":[0,1,0,-1],"Rate":4}}}
    });
    w.borrow_mut().snapshot["client_api"] = data.clone();
    lua.load(r#"
        player=Instance.new("VideoPlayer",workspace)
        player.VideoContent=Content.fromAssetId(33)
        speech=Instance.new("AudioTextToSpeech",workspace)
        speech.VoiceId,speech.Text="voice","Test"
        cp=game:GetService("ContentProvider")
        cp:Preload(player)
        uri=player.VideoContent.Uri
        assert(cp:GetAssetFetchStatus(uri)==Enum.AssetFetchStatus.Success)
        player:Play()
        speech:Play()
    "#).exec()?;
    for topic in ["speech", "video"] {
        super::super::playback::step(&lua, &w, 0.25)?;
        data[topic]["other"] = json!({});
        w.borrow_mut().snapshot.patch_client_data(serde_json::Map::from_iter([
            (topic.into(), data[topic].clone())
        ]));
        lua.load(r#"
            local t=player.TimePosition
            assert(t>0 and t==speech.TimePosition)
            assert(player:LoadAsync()==Enum.AssetFetchStatus.Success)
            assert(player.TimePosition==t and player.IsPlaying,"video restarted")
            assert(speech:LoadAsync()==Enum.AssetFetchStatus.Success)
            assert(speech.TimePosition==t and speech.IsPlaying,"speech restarted")
            assert(cp:GetAssetFetchStatus(uri)==Enum.AssetFetchStatus.Success)
        "#).exec()?;
    }
    data["video"]["rbxassetid://33"]["Width"] = json!(8);
    data["speech"]["voice"]["Test"]["Rate"] = json!(8);
    w.borrow_mut().snapshot.patch_client_data(data.as_object().unwrap().clone());
    lua.load(r#"
        assert(cp:GetAssetFetchStatus(uri)==Enum.AssetFetchStatus.None)
        assert(player:LoadAsync()==Enum.AssetFetchStatus.Success and player.Resolution.X==8)
        assert(speech:LoadAsync()==Enum.AssetFetchStatus.Success and speech.TimeLength==.5)
    "#).exec()
}

#[test]
fn media_timelines_sample_pause_and_signal_completion() -> Result<()> {
    let (lua, w) = setup()?;
    let s = scheduler_for(&lua)?;
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({
        "video":{"rbxassetid://33":{"Width":1,"Height":1,"TimeLength":1,"Frames":[
            {"Time":0,"Pixels":{"$buffer_hex":"FF0000FF"}},{"Time":0.5,"Pixels":{"$buffer_hex":"00FF00FF"}}]}},
        "speech":{"voice":{"Test":{"Samples":[0,1,0,-1],"Rate":4}}}
    });
    lua.load(r#"
        player=Instance.new("VideoPlayer",workspace)
        player.VideoContent=Content.fromAssetId(33)
        assert(player:LoadAsync()==Enum.AssetFetchStatus.Success)
        assert(player.IsLoaded and player.TimeLength==1 and player.Resolution==v(1,1))
        local sampler=game:GetService("VideoService"):CreateVideoSamplerAsync(player.VideoContent)
        local frames=sampler:GetSamplesAtTimesAsync({.75,-1,.2,1.2})
        assert(frames[1].Time==.5 and not frames[2] and frames[3].Time==0 and not frames[4])
        assert(frames[1].Image.SourceType==Enum.ContentSourceType.Opaque)
        local image=assets:CreateEditableImageAsync(frames[1].Image)
        assert(buffer.readu8(image:ReadPixelsBuffer(v(0,0),v(1,1)),1)==255)
        speech=Instance.new("AudioTextToSpeech",workspace)
        speech.VoiceId,speech.Text="voice","Test"
        assert(speech:LoadAsync()==Enum.AssetFetchStatus.Success)
        assert(speech:GetWaveformAsync(NumberRange.new(0,1),4)[4]==-1)
        player:Play()
        speech:Play()
        ended=0
        speech.Ended:Connect(function() ended+=1 end)
        haptic=Instance.new("HapticEffect",workspace)
        haptic.Type=Enum.HapticEffectType.Custom
        haptic:SetWaveformKeys({FloatCurveKey.new(0,0),FloatCurveKey.new(100,1),FloatCurveKey.new(200,0)})
        assert(not pcall(haptic.SetWaveformKeys,haptic,{FloatCurveKey.new(0,2)}))
        haptic.Ended:Connect(function() ended+=1 end)
        haptic:Play()
    "#).exec()?;
    super::super::playback::step(&lua, &w, 0.25)?;
    tick(&lua, &s);
    lua.load("assert(ended==1 and player.TimePosition==.25);player:Pause()")
        .exec()?;
    super::super::playback::step(&lua, &w, 0.8)?;
    tick(&lua, &s);
    lua.load(
        r#"
        assert(ended==2 and not speech.IsPlaying and player.TimePosition==.25)
        speech:Play()
        speech:Pause()
        assert(not speech.IsPlaying)
        haptic:Play()
        haptic:Stop()
        speech:Unload()
        player:Unload()
        assert(not player.IsLoaded and not speech.IsLoaded and player.TimePosition==0)
        speech.Text="Unknown"
        assert(speech:LoadAsync()==Enum.AssetFetchStatus.Failure)
    "#,
    )
    .exec()
}

#[test]
fn released_keyboard_inputs_do_not_accumulate_or_invalidate_saved_events() -> Result<()> {
    use crate::rust_host::input;
    use serde_json::json;
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    input::update_capabilities(&lua,&json!({"KeyboardEnabled":true}))?;
    lua.load(r#"
        local u=game:GetService("UserInputService")
        holder=Instance.new("ObjectValue",workspace)
        u.InputEnded:Connect(function(i)
            if i.KeyCode==Enum.KeyCode.E then saved=i end
            if i.KeyCode==Enum.KeyCode.Q then holder.Value=i end
        end)
    "#).exec()?;
    let count = || w.borrow().nodes.live_class_ids("InputObject").len();
    let initial=count();
    let key = |name:&str,phase:&str| input::action(&lua,&w,&json!([{
        "input_type":"Keyboard","key_code":name,"phase":phase
    }]));
    key("W","begin")?;
    for i in 0..192 {
        let name=match i {0=>"E",1=>"Q",_=>"A"};
        key(name,"begin")?;
        key(name,"end")?;
        if i%64==63 {
            tick(&lua,&s);
            lua.gc_collect()?;
            lua.gc_collect()?;
        }
    }
    key("S","begin")?;
    lua.load(r#"
        assert(saved.KeyCode==Enum.KeyCode.E and holder.Value.KeyCode==Enum.KeyCode.Q)
        assert(#game:GetService("UserInputService"):GetKeysPressed()==2)
    "#).exec()?;
    assert!(count()<=initial+4,"{} retained input objects",count()-initial);
    Ok(())
}

#[test]
fn offline_touch_bursts_release_unreferenced_input_objects() -> Result<()> {
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    lua.load(r#"
        layer=Instance.new("ScreenGui",game.Players.LocalPlayer.PlayerGui)
        layer.IgnoreGuiInset=true
        local button=Instance.new("TextButton",layer)
        button.Size=UDim2.fromOffset(160,140)
        holder=Instance.new("ObjectValue",layer)
        local n=0
        button.InputBegan:Connect(function(i)
            n+=1
            if n==1 then saved=i elseif n==2 then holder.Value=i end
        end)
    "#).exec()?;
    let root = super::world::instance_id(&lua.globals().get::<mlua::Value>("layer")?).unwrap();
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({"virtualInputRoot":{"$ref":root}});
    w.borrow_mut().snapshot["offline_sandbox"] = serde_json::json!(true);
    let count = || w.borrow().nodes.live_class_ids("InputObject").len();
    let initial = count();
    lua.load(r#"
        local adapter=game:GetService("UserInputService"):CreateVirtualInput()
        local S=Enum.UserInputState
        function tap(x)
            adapter:SendTouch(1,S.Begin,v(x,40))
            adapter:SendTouch(1,S.End,v(x,40))
        end
    "#).exec()?;
    for _ in 0..3 {
        lua.load("for x=1,64 do tap(x) end").exec()?;
        tick(&lua,&s);
        lua.gc_collect()?;
        lua.gc_collect()?;
    }
    lua.load("tap(90)").exec()?;
    tick(&lua,&s);
    lua.load("assert(saved.Position.X==1 and holder.Value.Position.X==2)").exec()?;
    assert!(count()<=initial+3,"{} input objects after GC",count()-initial);
    Ok(())
}

#[test]
fn offline_virtual_touch_tracks_independent_contacts_and_cancellation() -> Result<()> {
    let (lua,w) = setup()?;
    let s = scheduler_for(&lua)?;
    lua.load(r#"
        layer=Instance.new("ScreenGui",game.Players.LocalPlayer.PlayerGui)
        layer.IgnoreGuiInset=true
        button=Instance.new("TextButton",layer)
        button.Size=UDim2.fromOffset(160,140)
        touches,ended,clicks={},{},0
        button.InputBegan:Connect(function(i) table.insert(touches,i) end)
        button.InputChanged:Connect(function(i) moved=i end)
        button.InputEnded:Connect(function(i) table.insert(ended,i) end)
        button.Activated:Connect(function(i,n) clicked=i; clicks+=n end)
    "#).exec()?;
    let root = super::world::instance_id(&lua.globals().get::<mlua::Value>("layer")?).unwrap();
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({"virtualInputRoot":{"$ref":root}});
    w.borrow_mut().snapshot["offline_sandbox"] = serde_json::json!(true);
    lua.load(r#"
        input=game:GetService("UserInputService"):CreateVirtualInput()
        S=Enum.UserInputState
        pos=v(50,80)
        input:SendTouch(4,S.Begin,pos)
        input:SendTouch(9,S.Begin,pos)
        assert(not pcall(input.SendTouch,input,4,S.Begin,pos))
        assert(not pcall(input.SendTouch,input,9,S.None,pos))
    "#).exec()?;
    tick(&lua,&s);
    lua.load(r#"
        assert(#touches==2 and touches[1]~=touches[2])
        assert(touches[1]:IsA("InputObject") and touches[1].UserInputType==Enum.UserInputType.Touch)
        input:SendTouch(4,S.Change,v(60,75))
        input:SendTouch(9,S.Cancel,pos)
    "#).exec()?;
    tick(&lua,&s);
    lua.load(r#"
        assert(moved==touches[1] and moved.Delta==p(10,-5,0) and moved.Position==p(60,75,0))
        assert(ended[1]==touches[2] and ended[1].UserInputState==S.Cancel and clicks==0)
        input:SendTouch(4,S.End,pos)
        input:SendTouch(9,S.Begin,pos)
        input:SendTouch(9,S.End,v(200,200))
    "#).exec()?;
    tick(&lua,&s);
    lua.load("assert(#ended==3 and clicks==1 and clicked==touches[1])").exec()?;
    w.borrow_mut().snapshot["offline_sandbox"] = serde_json::json!(false);
    lua.load("assert(not pcall(input.SendTouch,input,4,S.Begin,pos))").exec()
}

#[test]
fn drag_style_constraints_sensor_payloads_and_local_button_input() -> Result<()> {
    use crate::rust_host::input;
    use serde_json::json;
    let (lua, w) = setup()?;
    let s = scheduler_for(&lua)?;
    w.borrow_mut().snapshot["client_api"] =
        json!({"sensors":{"GetDeviceGravity":{"position":[0,-1,0]}}});
    lua.load(r#"
        u=game:GetService("UserInputService")
        local g=u:GetDeviceGravity()
        assert(g==u:GetDeviceGravity() and g.Position==p(0,-1,0))
        local gyro,cf=u:GetDeviceRotation()
        assert(gyro.UserInputType==Enum.UserInputType.Gyro and cf==CFrame.identity)
        assert(u:GetDeviceAcceleration().Position==Vector3.zero)
        assert(u:CreateVirtualInput()==nil)
        local actions=game:GetService("ContextActionService")
        assert(not pcall(actions.BindActivate,actions,Enum.UserInputType.MouseMovement,Enum.KeyCode.Q))
        actions:BindActivate(Enum.UserInputType.Keyboard,Enum.KeyCode.E,Enum.KeyCode.Q)
        actions:UnbindActivate(Enum.UserInputType.Keyboard,Enum.KeyCode.Q)
        layer=Instance.new("ScreenGui",game.Players.LocalPlayer.PlayerGui)
        layer.IgnoreGuiInset=true
        button=Instance.new("TextButton",layer)
        button.Size=UDim2.fromOffset(160,140)
        detector=Instance.new("UIDragDetector",button)
        detector.DragStyle=Enum.UIDragDetectorDragStyle.Scriptable
        detector:SetDragStyleFunction(function(p) return UDim2.fromOffset(p.X,p.Y),5 end)
        detector:AddConstraintFunction(5,function(p,r) return p+UDim2.fromOffset(1,0),r*2 end)
        connection=detector:AddConstraintFunction(1,function(p,r) return p+UDim2.fromOffset(2,0),r+1 end)
        clicks=0
        button.MouseButton1Click:Connect(function() clicks+=1 end)
    "#).exec()?;
    let layer = super::world::instance_id(&lua.globals().get::<mlua::Value>("layer")?).unwrap();
    w.borrow_mut().snapshot["client_api"]["virtualInputRoot"] = json!({"$ref":layer});
    lua.load("assert(u:CreateVirtualInput()==nil)").exec()?;
    w.borrow_mut().snapshot["offline_sandbox"] = json!(true);
    input::update_capabilities(&lua, &json!({"MouseEnabled":true,"KeyboardEnabled":true}))?;
    lua.load(
        r#"
        localInput=u:CreateVirtualInput()
        localInput:SendMouseButton(v(50,80),Enum.UserInputType.MouseButton1,true,1)
        localInput:SendMouseButton(v(50,80),Enum.UserInputType.MouseButton1,false,1)
    "#,
    )
    .exec()?;
    tick(&lua, &s);
    w.borrow_mut().snapshot["offline_sandbox"] = json!(false);
    lua.load("assert(not pcall(localInput.SendMousePosition,localInput,v(50,80)))").exec()?;
    input::action(
        &lua,
        &w,
        &json!([
            {"input_type":"MouseButton1","phase":"begin","position":[50,80,0]},
            {"input_type":"MouseMovement","phase":"change","position":[70,90,0]}
        ]),
    )?;
    lua.load(r#"
        assert(clicks==1)
        assert(button.Position==UDim2.fromOffset(73,90) and button.Rotation==11,tostring(button.Position))
        connection:Disconnect()
    "#).exec()?;
    input::action(
        &lua,
        &w,
        &json!([
            {"input_type":"MouseMovement","phase":"change","position":[72,95,0]},
            {"input_type":"MouseButton1","phase":"end","position":[72,95,0]}
        ]),
    )?;
    lua.load("assert(button.Position==UDim2.fromOffset(73,95) and button.Rotation==10)")
        .exec()
}

#[test]
fn capture_permissions_callbacks_and_preview_pixels() -> Result<()> {
    let (lua, w) = setup()?;
    let s = scheduler_for(&lua)?;
    lua.load(r#"
        local gui=game.Players.LocalPlayer.PlayerGui.Main
        gui.IgnoreGuiInset=true
        local layer=Instance.new("Frame",gui)
        layer.Position=UDim2.fromOffset(50,100)
        layer.Size=UDim2.fromOffset(100,100)
        layer.BackgroundColor3=Color3.new(1,0,0)
        local c=game:GetService("CaptureService")
        assert(not c:PromptCaptureGalleryPermissionAsync(Enum.CaptureGalleryPermission.ReadAndUpload))
        assert(c:ReadCapturesFromGalleryAsync()==Enum.ReadCapturesFromGalleryResult.NeedPermission)
        c:TakeScreenshotCaptureAsync(function(code,shot)
            assert(code==Enum.ScreenshotCaptureResult.Success)
            saved=shot
        end,{UICaptureMode=Enum.UICaptureMode.All})
    "#).exec()?;
    tick(&lua, &s);
    lua.load(
        r#"
        local c=game:GetService("CaptureService")
        assert(saved and saved:IsA("ScreenshotCapture"))
        local image=assets:CreateEditableImageAsync(Content.fromObject(saved))
        assert(image.Size==v(800,600))
        local bytes=image:ReadPixelsBuffer(v(100,130),v(1,1))
        assert(buffer.tostring(bytes)==string.char(255,0,0,255))
        assert(c:UploadCaptureAsync(saved)==Enum.UploadCaptureResult.NeedPermission)
        c:PromptSaveCapturesToGallery({saved},function(rows) rejected=not rows[saved] end)
    "#,
    )
    .exec()?;
    tick(&lua, &s);
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({"localGalleryAccess":true});
    lua.load(r#"
        assert(rejected)
        local c=game:GetService("CaptureService")
        c:PromptSaveCapturesToGallery({saved},function(rows) accepted=rows[saved] end)
        local status,pages=c:ReadCapturesFromGalleryAsync({Enum.CaptureType.Screenshot})
        assert(status==Enum.ReadCapturesFromGalleryResult.Success and pages:GetCurrentPage()[1]==saved)
        assert(c:StartUploadCaptureAsync(saved)==Enum.UploadCaptureResult.IneligibleCapture)
        assert(c:StartVideoCaptureAsync(function(status,video)
            assert(status==Enum.VideoCaptureResult.Success);movie=video
        end)==Enum.VideoCaptureStartedResult.Success)
        assert(c:StartVideoCaptureAsync(function()end)==Enum.VideoCaptureStartedResult.CapturingAlready)
    "#).exec()?;
    super::super::playback::step(&lua, &w, 0.5)?;
    lua.load("game:GetService('CaptureService'):StopVideoCapture()")
        .exec()?;
    tick(&lua, &s);
    lua.load(r#"
        assert(accepted and movie:IsA("VideoCapture") and movie.TimeLength==.5)
        local sampler=game:GetService("VideoService"):CreateVideoSamplerAsync(Content.fromObject(movie))
        local shot=sampler:GetSamplesAtTimesAsync({.5})[1]
        assert(shot.Time==.5 and assets:CreateEditableImageAsync(shot.Image).Size.X==160)
        screen=Instance.new("VideoFrame",game.Players.LocalPlayer.PlayerGui.Main)
        screen.Size=UDim2.fromOffset(160,120)
        screen.VideoContent=Content.fromObject(movie)
        assert(screen.IsLoaded and screen.TimeLength==.5)
        screen:Play()
    "#).exec()?;
    let preview = || -> Result<Option<String>> {
        let frame = super::super::gui::render_view(&w, false)?;
        let video = frame["gui"].as_array().unwrap().iter()
            .find(|g| g["class"] == "VideoFrame").unwrap();
        let key = video["localImage"].as_str();
        if let Some(key) = key {
            assert!(frame["localImages"][key].as_str().unwrap().starts_with("iVBORw0KGgo"));
        }
        Ok(key.map(str::to_owned))
    };
    let first = preview()?.expect("first recorded sample");
    super::super::playback::step(&lua, &w, 0.5)?;
    let last = preview()?.expect("last recorded sample");
    assert_ne!(first, last);
    lua.load(r#"
        local sampler=game:GetService("VideoService"):CreateVideoSamplerAsync(Content.fromObject(movie))
        retained=sampler:GetSamplesAtTimesAsync({.5})[1].Image
        local t=game:GetService("TestService")
        for i=1,8 do assert(t:CaptureScreenshotAsync()) end
        assert(assets:CreateEditableImageAsync(retained).Size.X==160)
        assert(not pcall(assets.CreateEditableImageAsync,assets,Content.fromObject(saved)))
        assert(not pcall(game:GetService("VideoService").CreateVideoSamplerAsync,game:GetService("VideoService"),Content.fromObject(movie)))
        assert(not screen.IsLoaded and screen.TimeLength==0)
    "#).exec()?;
    assert!(preview()?.is_none());
    Ok(())
}

#[test]
fn restricted_providers_deny_unprivileged_calls_and_match_generation_context() -> Result<()> {
    let (lua, w) = setup()?;
    lua.load(
        r#"
        local s=game:GetService("ScriptContext")
        local ok,reason=pcall(s.EnableCoverage,s,workspace)
        assert(not ok and string.find(tostring(reason),"PluginOrOpenCloud"),tostring(reason))
        assert(not pcall(s.GetCoverageStats,s))
        local c=game:GetService("ContentProvider")
        ok,reason=pcall(c.RegisterDefaultSessionKey,c,"")
        assert(not ok and string.find(tostring(reason),"AssetManagement"))
        gen=Instance.new("TextGenerator")
        gen.SystemPrompt="identify colors"
        assert(not pcall(gen.GenerateTextAsync,gen,{}))
        assert(not pcall(gen.GenerateTextAsync,gen,{UserPrompt=false}))
        assert(not pcall(gen.GenerateTextAsync,gen,{MaxTokens=0}))
        assert(not pcall(gen.GenerateTextAsync,gen,{JsonSchema="not JSON"}))
    "#,
    )
    .exec()?;
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({"textGenerations":[
        {"SystemPrompt":"identify colors","UserPrompt":"sky","MaxTokens":10,
          "Result":{"GeneratedText":"blue","ContextToken":"step2","Model":"test"}},
        {"SystemPrompt":"identify colors","UserPrompt":"grass","ContextToken":"step2",
          "Result":{"GeneratedText":"green","ContextToken":"step3","Model":"test"}}
    ]});
    lua.load(r#"
        local r=gen:GenerateTextAsync({UserPrompt="sky",MaxTokens=9.6})
        assert(r.GeneratedText=="blue" and r.Model=="test" and r.ContextToken=="step2")
        assert(not pcall(gen.GenerateTextAsync,gen,{UserPrompt="grass"}))
        assert(gen:GenerateTextAsync({UserPrompt="grass",ContextToken=r.ContextToken}).GeneratedText=="green")
        gen.SystemPrompt=""
        assert(not pcall(gen.GenerateTextAsync,gen,{UserPrompt="sky",MaxTokens=10}))
    "#).exec()
}

#[test]
fn coverage_only_tracks_authored_modules_below_selected_roots() -> Result<()> {
    let (lua, w) = setup()?;
    w.borrow_mut().snapshot["client_api"] = serde_json::json!({"pluginTest":true});
    let s = scheduler_for(&lua)?;
    lua.load(
        r#"
        local scope=Instance.new("Folder")
        local sc=game:GetService("ScriptContext")
        sc:EnableCoverage(scope)
        sc:EnableCoverage(scope)
        assert(#sc:GetCoverageStats()==0)
        local m=Instance.new("ModuleScript",scope)
        local outside=Instance.new("ModuleScript")
        local src="local function twice(n)\n return n*2\nend\nreturn twice"
        client.registerScriptSource(m,src)
        client.registerScriptSource(outside,src)
        task.spawn(function()
            local fn=require(m)
            assert(fn(2)==4 and fn(5)==10 and require(outside)(1)==2)
            local rows=sc:GetCoverageStats()
            assert(#rows==1 and rows[1].Script==m)
            local lines,funcs=rows[1].GetHits()
            assert(lines[2]==2 and #funcs==1 and funcs[1].Name=="twice" and funcs[1].Hits==2)
            fn(11)
            assert(rows[1].GetHits()[2]==3)
            m:Destroy()
            assert(#sc:GetCoverageStats()==0)
            checkedCoverage=true
        end)
    "#,
    )
    .exec()?;
    for _ in 0..4 {
        tick(&lua, &s);
    }
    lua.load("assert(checkedCoverage)").exec()
}
