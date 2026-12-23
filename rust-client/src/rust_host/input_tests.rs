use crate::rust_host::{
    enums, input,
    scheduler::{self, Scheduler, SchedulerRef},
    signals, value_types,
    world::{self, World, WorldRef},
};
use mlua::{Lua, Value};
use serde_json::json;
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

fn fixture() -> WorldRef {
    let snapshot = json!({"version":1,"sequence":0,"input_capabilities":{"KeyboardEnabled":true,"MouseEnabled":true},
        "services":{"UserInputService":"uis","ContextActionService":"cas","VirtualInputManager":"vim","PlayerScripts":"ps","VRService":"vr"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
            {"id":"uis","class_name":"UserInputService","name":"UserInputService","parent":"game","properties":{},"server_owned":true},
            {"id":"cas","class_name":"ContextActionService","name":"ContextActionService","parent":"game","properties":{},"server_owned":true},
            {"id":"vim","class_name":"VirtualInputManager","name":"VirtualInputManager","parent":"game","properties":{},"server_owned":true},
            {"id":"vr","class_name":"VRService","name":"VRService","parent":"game","properties":{},"server_owned":true},
            {"id":"ps","class_name":"PlayerScripts","name":"PlayerScripts","parent":"game","properties":{},"server_owned":true}
    ]});
    Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()))
}

fn install(lua: &Lua, ctx: &WorldRef) -> mlua::Result<SchedulerRef> {
    enums::install(lua)?;
    value_types::install(lua)?;
    super::super::world::install(lua, ctx)?;
    let scheduler = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(lua, &scheduler)?;
    signals::install(lua, ctx)?;
    input::install(lua, ctx)?;
    Ok(scheduler)
}

#[test]
fn touch_samples_keep_each_fingers_position_through_focus_cancellation() -> mlua::Result<()> {
    let lua=Lua::new();
    let ctx=fixture();
    let sched=install(&lua,&ctx)?;
    input::update_capabilities(&lua,&json!({"TouchEnabled":true}))?;
    lua.globals().set("uis",world::instance(&lua,&ctx,"uis")?)?;
    lua.load(r#"
        started,ended={},{}
        uis.TouchStarted:Connect(function(i) table.insert(started,i) end)
        uis.TouchEnded:Connect(function(i) ended[i]=i.Position end)
    "#).exec()?;
    let send=|events| {
        input::action(&lua,&ctx,&events)?;
        let step=scheduler::step(&lua,&sched,Instant::now(),Duration::from_millis(100));
        assert!(step.errors.is_empty(),"{:?}",step.errors);
        Ok::<_,mlua::Error>(())
    };
    send(json!([
        {"input_type":"Touch","phase":"begin","input_id":"a","position":[10,40,0]},
        {"input_type":"Touch","phase":"begin","input_id":"b","position":[80,20,0]}
    ]))?;
    lua.load("v=vector.create; started[1].Position=v(999,999,0)").exec()?;
    send(json!([
        {"input_type":"Touch","phase":"change","input_id":"b","position":[90,30,0],"delta":[3,2,0]},
        {"input_type":"Touch","phase":"change","input_id":"a","position":[16,32,0]}
    ]))?;
    lua.load(r#"
        assert(started[1].Delta==v(6,-8,0),"missing inferred movement")
        assert(started[2].Delta==v(3,2,0),"explicit delta lost")
    "#).exec()?;
    send(json!([{"input_type":"Focus","phase":"end"}]))?;
    lua.load(r#"
        assert(ended[started[1]]==v(16,32,0) and ended[started[2]]==v(90,30,0))
        for _,i in started do
            assert(i.UserInputState==Enum.UserInputState.Cancel and i.Delta==v(0,0,0))
        end
    "#).exec()
}

#[test]
fn mouse_samples_preserve_screen_and_viewport_positions_across_focus_loss() -> mlua::Result<()> {
    let lua=Lua::new();
    let ctx=fixture();
    let sched=Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua,&sched)?;
    crate::rust_host::install_bindings(&lua,&ctx)?;
    input::update_capabilities(&lua,&json!({"MouseEnabled":true}))?;
    lua.globals().set("uis",world::instance(&lua,&ctx,"uis")?)?;
    lua.load(r#"
        v=vector.create
        uis.InputBegan:Connect(function(i) pressed=i; start=i.Position end)
        uis.InputChanged:Connect(function(i) moved=i.Position end)
        uis.InputEnded:Connect(function(i) ended=i end)
    "#).exec()?;
    let send=|events| {
        input::action(&lua,&ctx,&events)?;
        let step=scheduler::step(&lua,&sched,Instant::now(),Duration::from_millis(100));
        assert!(step.errors.is_empty(),"{:?}",step.errors);
        Ok::<_,mlua::Error>(())
    };
    send(json!([
        {"input_type":"MouseMovement","phase":"change","mouse_location":[50,80]},
        {"input_type":"MouseButton1","phase":"begin"}
    ]))?;
    lua.load("assert(moved==v(50,80,0) and start==moved,'missing click position')").exec()?;
    send(json!([
        {"input_type":"MouseMovement","phase":"change","mouse_location":[62,96],"position":[62,60,0]},
        {"input_type":"MouseMovement","phase":"change","position":[70,65,0]},
        {"input_type":"MouseWheel","phase":"change","delta":[0,0,-1]}
    ]))?;
    lua.load(r#"
        assert(moved==v(70,65,-1),'wheel lost viewport position or scroll')
        assert(uis:GetMouseLocation()==Vector2.new(70,101),'lost screen inset')
    "#).exec()?;
    send(json!([{"input_type":"Focus","phase":"end"}]))?;
    lua.load(r#"
        assert(ended==pressed and ended.UserInputState==Enum.UserInputState.Cancel)
        assert(ended.Position==v(70,65,0),'cancel lost pointer or inherited scroll')
    "#).exec()
}

#[test]
fn mouse_playback_restores_initial_inset_and_defaults_old_tapes_to_zero() -> mlua::Result<()> {
    let lua=Lua::new();
    let ctx=fixture();
    let sched=install(&lua,&ctx)?;
    input::update_capabilities(&lua,&json!({"MouseEnabled":true}))?;
    lua.globals().set("vim",world::instance(&lua,&ctx,"vim")?)?;
    lua.globals().set("uis",world::instance(&lua,&ctx,"uis")?)?;
    input::action(&lua,&ctx,&json!([{
        "input_type":"MouseMovement","phase":"change","mouse_location":[80,96],"position":[80,60,0]
    }]))?;
    lua.load("vim:StartRecording()").exec()?;
    input::action(&lua,&ctx,&json!([
        {"input_type":"MouseButton1","phase":"begin"},
        {"input_type":"MouseButton1","phase":"end"}
    ]))?;
    lua.load("vim:StopRecording()").exec()?;
    let mut tape=input::recording_document(&lua)?;
    input::action(&lua,&ctx,&json!([{
        "input_type":"MouseMovement","phase":"change","mouse_location":[2,2],"position":[2,2,0]
    }]))?;
    scheduler::step(&lua,&sched,Instant::now(),Duration::from_millis(100));
    lua.load("uis.InputEnded:Connect(function(i) released=i.Position end)").exec()?;
    for y in [60,96] {
        lua.globals().set("tape",tape.to_string())?;
        lua.load("released=nil; vim:StartPlayingJSON(tape)").exec()?;
        let start=input::state(&lua)?.borrow().playback_started_at.unwrap();
        input::step(&lua,&ctx,start+Duration::from_secs(2),start)?;
        scheduler::step(&lua,&sched,Instant::now(),Duration::from_millis(100));
        lua.load(format!("assert(released==vector.create(80,{y},0),tostring(released))")).exec()?;
        tape.as_object_mut().unwrap().remove("initialMouseInset");
    }
    Ok(())
}

#[test]
fn mouse_delta_accumulates_only_mouse_motion_and_expires_between_frames() -> mlua::Result<()> {
    let lua=Lua::new();
    let ctx=fixture();
    let sched=Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua,&sched)?;
    crate::rust_host::install_bindings(&lua,&ctx)?;
    input::update_capabilities(&lua,&json!({"MouseEnabled":true,"TouchEnabled":true}))?;
    lua.globals().set("uis",world::instance(&lua,&ctx,"uis")?)?;
    lua.load(r#"
        uis.MouseBehavior=Enum.MouseBehavior.LockCenter
        uis.MouseDeltaSensitivity=0.5
        function expect(x,y)
            local d=uis:GetMouseDelta()
            assert(d.X==x and d.Y==y,tostring(d))
        end
    "#).exec()?;
    let motion=|x:i32,y:i32| input::action(&lua,&ctx,&json!([{
        "input_type":"MouseMovement","phase":"change","delta":[x,y,0]
    }]));
    motion(6,-8)?;
    motion(2,2)?;
    lua.load("expect(4,-3)").exec()?;
    input::action(&lua,&ctx,&json!([
        {"input_type":"Touch","input_id":"a","phase":"begin","position":[10,10,0]},
        {"input_type":"Touch","input_id":"a","phase":"change","position":[12,14,0],"delta":[2,4,0]},
        {"input_type":"MouseWheel","phase":"change","delta":[0,0,1]}
    ]))?;
    let now=Instant::now();
    input::step(&lua,&ctx,now,now)?;
    lua.load("expect(4,-3); expect(4,-3)").exec()?;
    motion(-4,0)?;
    input::step(&lua,&ctx,now+Duration::from_millis(16),now)?;
    lua.load("expect(-2,0)").exec()?;
    input::step(&lua,&ctx,now+Duration::from_millis(32),now)?;
    lua.load("expect(0,0)").exec()?;
    motion(6,4)?;
    input::action(&lua,&ctx,&json!([{"input_type":"Focus","phase":"end"}]))?;
    lua.load("expect(0,0)").exec()
}

#[test]
fn held_inputs_notify_changed_fields_and_keep_script_metadata() -> mlua::Result<()> {
    let lua=Lua::new();
    let ctx=fixture();
    let sched=install(&lua,&ctx)?;
    input::update_capabilities(&lua,&json!({"GamepadEnabled":true}))?;
    lua.globals().set("uis",world::instance(&lua,&ctx,"uis")?)?;
    let send=|phase:&str,z:f64| {
        input::action(&lua,&ctx,&json!([{"phase":phase,"input_type":"Gamepad1",
            "key_code":"ButtonR2","position":[0,0,z]}]))?;
        let report=scheduler::step(&lua,&sched,Instant::now(),Duration::from_millis(100));
        assert!(report.errors.is_empty(),"{:?}",report.errors);
        Ok::<_,mlua::Error>(())
    };
    send("begin",0.25)?;
    lua.load(r#"
        trigger=uis:GetGamepadState("Gamepad1")[1]
        trigger:SetAttribute("Gesture",7)
        changes,states={},{}
        trigger.Changed:Connect(function(k) changes[k]=(changes[k] or 0)+1 end)
        trigger:GetPropertyChangedSignal("UserInputState"):Connect(function()
            table.insert(states,trigger.UserInputState.Name)
            pressed=uis:IsGamepadButtonDown("Gamepad1",Enum.KeyCode.ButtonR2)
        end)
    "#).exec()?;
    send("change",0.5)?;
    lua.load(r#"
        assert(states[1]=="Change" and pressed,"missing trigger change")
        assert(trigger:GetAttribute("Gesture")==7)
    "#).exec()?;
    send("change",0.75)?;
    send("end",0.)?;
    lua.load(r#"
        assert(#states==2 and states[2]=="End" and not pressed)
        assert(changes.Position==3 and changes.Delta==1 and changes.UserInputState==2)
        assert(not changes.KeyCode and not changes.UserInputType)
        assert(trigger:GetAttribute("Gesture")==7)
    "#).exec()
}

#[test]
fn gamepad_deltas_follow_delivered_samples_per_control_and_slot() -> mlua::Result<()> {
    let lua=Lua::new();
    let ctx=fixture();
    let _scheduler=install(&lua,&ctx)?;
    input::update_capabilities(&lua,&json!({"GamepadEnabled":true}))?;
    lua.globals().set("uis",world::instance(&lua,&ctx,"uis")?)?;
    input::action(&lua,&ctx,&json!([
        {"phase":"change","input_type":"Gamepad1","key_code":"Thumbstick1","position":[0.25,-0.5,0]},
        {"phase":"change","input_type":"Gamepad2","key_code":"Thumbstick1","position":[1,0,0]},
        {"phase":"begin","input_type":"Gamepad1","key_code":"ButtonR2","position":[0,0,0.5]}
    ]))?;
    lua.load(r#"
        v=vector.create
        local all=uis:GetGamepadState("Gamepad1")
        trigger,stick=all[1],all[2]
        other=uis:GetGamepadState("Gamepad2")[1]
        assert(stick.Delta==v(.25,-.5,0) and trigger.Delta==v(0,0,.5))
        assert(other.Delta==v(1,0,0))
    "#).exec()?;
    input::action(&lua,&ctx,&json!([
        {"phase":"change","input_type":"Gamepad1","key_code":"Thumbstick1","position":[-0.5,0.25,0]},
        {"phase":"change","input_type":"Gamepad1","key_code":"ButtonR2","position":[0,0,0.75],"delta":[0,0,0.125]}
    ]))?;
    lua.load(r#"
        assert(stick.Delta==v(-.75,.75,0) and trigger.Delta==v(0,0,.125))
        assert(other.Delta==v(1,0,0))
    "#).exec()?;
    input::action(&lua,&ctx,&json!([{"phase":"disconnect","input_type":"Gamepad1"}]))?;
    lua.load(r#"
        assert(stick.Position==v(0,0,0) and stick.Delta==v(.5,-.25,0))
        assert(trigger.Position==v(0,0,0) and trigger.Delta==v(0,0,-.75))
        assert(other.Position==v(1,0,0))
    "#).exec()?;
    input::action(&lua,&ctx,&json!([
        {"phase":"change","input_type":"Gamepad1","key_code":"Thumbstick1","position":[0.5,0,0]}
    ]))?;
    lua.load("assert(uis:GetGamepadState('Gamepad1')[1].Delta==v(.5,0,0))").exec()
}

#[test]
fn reconnecting_idle_pads_releases_only_disconnected_samples() -> mlua::Result<()> {
    let lua=Lua::new();
    let ctx=fixture();
    let _scheduler=install(&lua,&ctx)?;
    input::update_capabilities(&lua,&json!({"GamepadEnabled":true}))?;
    lua.globals().set("uis",world::instance(&lua,&ctx,"uis")?)?;
    let data=json!({"gamepadKeys":{"Gamepad1":["ButtonA"],"Gamepad2":["ButtonB","Thumbstick1"]}});
    ctx.borrow_mut().snapshot.patch_client_data(data.as_object().unwrap().clone());
    let device=|pad:&str,phase:&str| input::action(&lua,&ctx,&json!([{"phase":phase,"input_type":pad}]));
    let count=||ctx.borrow().nodes.live_class_ids("InputObject").len();
    let initial=count();
    for keep_first in [true,false] {
        if keep_first {
            device("Gamepad1","connect")?;
            lua.load("first=uis:GetGamepadState('Gamepad1')[1]").exec()?;
        } else {
            device("Gamepad1","disconnect")?;
        }
        for _ in 0..40 {
            device("Gamepad2","connect")?;
            lua.load(r#"
                local samples=uis:GetGamepadState("Gamepad2")
                assert(#samples==2 and samples[1]~=saved)
                saved=saved or samples[1]
            "#).exec()?;
            device("Gamepad2","disconnect")?;
        }
        lua.gc_collect()?;
        lua.gc_collect()?;
        device("Gamepad2","connect")?;
        lua.load(r#"
            assert(#uis:GetGamepadState("Gamepad2")==2)
            assert(saved.KeyCode==Enum.KeyCode.ButtonB and first.KeyCode==Enum.KeyCode.ButtonA)
            if uis:GetGamepadConnected("Gamepad1") then assert(uis:GetGamepadState("Gamepad1")[1]==first) end
        "#).exec()?;
        assert!(count()<=initial+4,"{} retained samples",count()-initial);
        device("Gamepad2","disconnect")?;
    }
    Ok(())
}

#[test]
fn gamepad_declared_keys_expose_idle_state_without_synthesizing_presses() -> mlua::Result<()> {
    let lua=Lua::new();
    let ctx=fixture();
    let _scheduler=install(&lua,&ctx)?;
    input::update_capabilities(&lua,&json!({"GamepadEnabled":true}))?;
    lua.globals().set("uis",world::instance(&lua,&ctx,"uis")?)?;
    let patch=|keys| {
        let data=json!({"gamepadKeys":{"Gamepad2":keys}});
        ctx.borrow_mut().snapshot.patch_client_data(data.as_object().unwrap().clone());
    };
    patch(json!(["Thumbstick1","ButtonA","ButtonA","Space","UnknownKey"]));
    lua.load(r#"
        pad,a=Enum.UserInputType.Gamepad2,Enum.KeyCode.ButtonA
        assert(not uis:GamepadSupports(pad,a))
    "#).exec()?;
    input::action(&lua,&ctx,&json!([{"phase":"connect","input_type":"Gamepad2"}]))?;
    lua.load(r#"
        local codes=uis:GetSupportedGamepadKeyCodes(pad)
        assert(#codes==2 and codes[1]==a and codes[2]==Enum.KeyCode.Thumbstick1)
        assert(uis:GamepadSupports(pad,a) and not uis:GamepadSupports(pad,Enum.KeyCode.Space))
        assert(not uis:IsGamepadButtonDown(pad,a))
        local all=uis:GetGamepadState(pad)
        button,stick=all[1],all[2]
        assert(#all==2 and button.KeyCode==a and button.UserInputType==pad)
        assert(button.UserInputState==Enum.UserInputState.None)
        assert(stick.Position==vector.create(0,0,0) and stick.Delta==vector.create(0,0,0))
        assert(uis:GetGamepadState(pad)[1]==button)
    "#).exec()?;
    input::action(&lua,&ctx,&json!([{"phase":"begin","input_type":"Gamepad2","key_code":"ButtonA"}]))?;
    patch(json!(["ButtonB"]));
    lua.load(r#"
        assert(button.UserInputState==Enum.UserInputState.Begin)
        assert(uis:IsGamepadButtonDown(pad,a) and uis:GamepadSupports(pad,a))
        assert(not uis:GamepadSupports(pad,Enum.KeyCode.Thumbstick1))
        local all=uis:GetGamepadState(pad)
        assert(#all==2 and all[1]==button and all[2].KeyCode==Enum.KeyCode.ButtonB)
    "#).exec()?;
    input::action(&lua,&ctx,&json!([
        {"phase":"disconnect","input_type":"Gamepad2"},
        {"phase":"connect","input_type":"Gamepad2"}
    ]))?;
    lua.load("assert(not uis:GamepadSupports(pad,a) and #uis:GetGamepadState(pad)==1)").exec()
}

#[test]
fn gamepad_haptics_follow_connected_slots_and_emit_final_levels() -> mlua::Result<()> {
    let lua=Lua::new();
    let ctx=fixture();
    let _scheduler=install(&lua,&ctx)?;
    input::update_capabilities(&lua,&json!({"GamepadEnabled":true}))?;
    let patch=|devices| {
        let data=json!({"haptics":devices});
        ctx.borrow_mut().snapshot.patch_client_data(data.as_object().unwrap().clone());
        input::refresh_haptics(&lua,&ctx);
    };
    patch(json!({"Gamepad1":["Large","Small"],"Gamepad3":["LeftTrigger"]}));
    lua.load(r#"
        h=game:GetService("HapticService")
        a,b=Enum.UserInputType.Gamepad1,Enum.UserInputType.Gamepad3
        l=Enum.VibrationMotor.Large
        assert(not h:IsVibrationSupported(a))
    "#).exec()?;
    input::action(&lua,&ctx,&json!([
        {"phase":"connect","input_type":"Gamepad1"},
        {"phase":"connect","input_type":"Gamepad3"}
    ]))?;
    lua.load(r#"
        assert(h:IsVibrationSupported(a) and h:IsMotorSupported(a,l))
        assert(not h:IsMotorSupported(b,l) and not h:IsVibrationSupported("Keyboard"))
        h:SetMotor(a,l,.25)
        h:SetMotor("Gamepad1","Large",.75)
        h:SetMotor(b,l,1)
        h:SetMotor(b,"LeftTrigger",.5)
        assert(h:GetMotor(a,l)==.75 and h:GetMotor(b,l)==0)
        assert(not pcall(h.SetMotor,h,a,l,0/0))
    "#).exec()?;
    let take=|| ctx.borrow_mut().take_all_effects().remove("haptic_motors");
    assert_eq!(take(),Some(json!({"Gamepad1":{"Large":0.75},"Gamepad3":{"LeftTrigger":0.5}})));
    patch(json!({"Gamepad1":["Small"],"Gamepad3":["LeftTrigger"]}));
    assert_eq!(take(),Some(json!({"Gamepad1":{"Large":0.0}})));
    input::action(&lua,&ctx,&json!([{"phase":"disconnect","input_type":"Gamepad3"}]))?;
    assert_eq!(take(),Some(json!({"Gamepad3":{"LeftTrigger":0.0}})));
    lua.load("assert(not h:IsVibrationSupported(b)); h:SetMotor(a,'Small',1)").exec()?;
    input::action(&lua,&ctx,&json!([{"phase":"end","input_type":"Focus"}]))?;
    assert_eq!(take(),Some(json!({"Gamepad1":{"Small":0.0}})));
    lua.load("h:SetMotor(a,'Small',1); assert(h:GetMotor(a,'Small')==0)").exec()?;
    assert_eq!(take(),None);
    Ok(())
}

#[test]
fn gamepad_disconnect_cancels_only_one_slot_and_roundtrips_recording() -> mlua::Result<()> {
    let lua=Lua::new();
    let ctx=fixture();
    let scheduler=install(&lua,&ctx)?;
    input::update_capabilities(&lua,&json!({"GamepadEnabled":true}))?;
    lua.globals().set("vim",world::instance(&lua,&ctx,"vim")?)?;
    lua.globals().set("uis",world::instance(&lua,&ctx,"uis")?)?;
    lua.load(r#"
        p,q=Enum.UserInputType.Gamepad3,Enum.UserInputType.Gamepad6
        key=Enum.KeyCode.ButtonA
        connected,ended,removed=0,0,0
        uis.GamepadConnected:Connect(function(which)
            if which==p then connected+=1 end
        end)
        uis.InputEnded:Connect(function(obj)
            if obj.UserInputType==p and obj.UserInputState==Enum.UserInputState.Cancel then ended+=1 end
        end)
        uis.GamepadDisconnected:Connect(function(which)
            if which==p then removed+=1 end
        end)
    "#).exec()?;
    input::action(&lua,&ctx,&json!([{"phase":"begin","input_type":"Gamepad6","key_code":"ButtonA"}]))?;
    lua.load("vim:StartRecording()").exec()?;
    input::action(&lua,&ctx,&json!([
        {"phase":"connect","input_type":"Gamepad3"},
        {"phase":"connect","input_type":"Gamepad3"},
        {"phase":"begin","input_type":"Gamepad3","key_code":"ButtonA"},
        {"phase":"change","input_type":"Gamepad3","key_code":"Thumbstick1","position":[0.5,0,0]},
        {"phase":"disconnect","input_type":"Gamepad3"},
        {"phase":"disconnect","input_type":"Gamepad3"}
    ]))?;
    lua.load("vim:StopRecording()").exec()?;
    scheduler::step(&lua,&scheduler,Instant::now(),Duration::from_millis(100));
    lua.load(r#"
        function verify(n)
            assert(not uis:GetGamepadConnected(p) and #uis:GetGamepadState(p)==0)
            assert(uis:IsGamepadButtonDown(q,key) and #uis:GetConnectedGamepads()==1)
            assert(connected==n and removed==n and ended==2*n,connected..":"..removed..":"..ended)
        end
        verify(1)
    "#).exec()?;
    let mut tape=input::recording_document(&lua)?;
    assert_eq!(tape["events"].as_array().unwrap().len(),6);
    assert!(tape["events"][0]["args"][0].is_array());
    for n in 2..=3 {
        lua.globals().set("tape",tape.to_string())?;
        lua.load("vim:StartPlayingJSON(tape)").exec()?;
        let start=input::state(&lua)?.borrow().playback_started_at.unwrap();
        input::step(&lua,&ctx,start+Duration::from_secs(2),start)?;
        scheduler::step(&lua,&scheduler,Instant::now(),Duration::from_millis(100));
        lua.load(format!("verify({n})")).exec()?;
        if n==2 {
            for e in tape["events"].as_array_mut().unwrap() {
                e["args"][0]=e["args"][0][0].clone();
            }
        }
    }
    Ok(())
}

#[test]
fn controller_service_keeps_snapshot_controller_or_fills_empty_service() -> mlua::Result<()> {
    for supplied in [false,true] {
        let lua = Lua::new();
        let mut snapshot = json!({"version":1,"sequence":0,"services":{"ControllerService":"service"},
            "nodes":[
                {"id":"game","class_name":"DataModel","name":"game"},
                {"id":"service","class_name":"ControllerService","name":"ControllerService","parent":"game"}
            ]});
        if supplied {
            snapshot["nodes"].as_array_mut().unwrap().push(json!({
                "id":"controller","class_name":"HumanoidController","name":"Existing","parent":"service"
            }));
        }
        let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot,None).unwrap()));
        crate::rust_host::install_bindings(&lua,&ctx)?;
        let name: String = lua.load(r#"
            local s=game:GetService("ControllerService")
            assert(#s:GetChildren()==1)
            return s:FindFirstChildOfClass("HumanoidController").Name
        "#).eval()?;
        // A real client names its own controller "Instance" (read on a real
        // 0.751 client, 23 Dec 2026).
        assert_eq!(name,if supplied { "Existing" } else { "Instance" });
    }
    Ok(())
}

#[test]
fn controller_buttons_merge_devices_and_keep_dismount_separate() -> mlua::Result<()> {
    let lua = Lua::new();
    let ctx = fixture();
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched)?;
    crate::rust_host::install_bindings(&lua, &ctx)?;
    input::update_capabilities(&lua, &json!({"GamepadEnabled":true}))?;
    lua.load(r#"
        jump,leave=Enum.Button.Jump,Enum.Button.Dismount
        c=Instance.new("HumanoidController")
        c:bindButton(leave,"Exit")
        c:BindButton(jump,"Jump")
        c:BindButton(jump,"Hop")
        assert(not pcall(function() c:BindButton(jump,string.rep("x",1025)) end))
        changes={}
        c.ButtonChanged:Connect(function(button) table.insert(changes,button.Name) end)
        other=Instance.new("VehicleController")
        other:BindButton(jump,"Jump")
        other:UnbindButton(jump)
        other.ButtonChanged:Connect(function() table.insert(changes,"unexpected") end)
    "#).exec()?;
    let key = |device, code, phase| input::action(&lua, &ctx, &json!([{
        "input_type":device,"key_code":code,"phase":phase
    }]));
    key("Keyboard","Backspace","begin")?;
    lua.load("assert(c:getButton(leave) and not c:GetButton(jump))").exec()?;
    key("Keyboard","Space","begin")?;
    key("Gamepad1","ButtonA","begin")?;
    key("Gamepad5","ButtonA","begin")?;
    key("Keyboard","Space","end")?;
    key("Gamepad1","ButtonA","end")?;
    lua.load("assert(c:GetButton(jump) and c:GetButton(leave) and not other:GetButton(jump))").exec()?;
    key("Keyboard","Backspace","end")?;
    input::action(&lua,&ctx,&json!([{"phase":"end","input_type":"Focus"}]))?;
    scheduler::step(&lua,&sched,Instant::now(),Duration::from_millis(100));
    lua.load(r#"
        assert(not c:GetButton(jump) and not c:GetButton(leave))
        assert(table.concat(changes,",")=="Dismount,Jump,Dismount,Jump",table.concat(changes,","))
        c:Destroy()
    "#).exec()?;
    assert!(input::state(&lua)?.borrow().controller_buttons.is_empty());
    Ok(())
}

#[test]
fn device_disable_is_selective_and_focus_loss_releases_remaining_controls() -> mlua::Result<()> {
    let lua=Lua::new();
    let ctx=fixture();
    let sched=Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua,&sched)?;
    crate::rust_host::install_bindings(&lua,&ctx)?;
    input::update_capabilities(&lua,&json!({"GamepadEnabled":true,"TouchEnabled":true}))?;
    lua.load(r#"
        uis=game:GetService("UserInputService")
        local function bind(kind,key)
            local a=Instance.new("InputAction",game)
            a.Type=kind
            Instance.new("InputBinding",a).KeyCode=key
            return a
        end
        local t,k=Enum.InputActionType,Enum.KeyCode
        walk=bind(t.Bool,k.W)
        click=bind(t.Bool,k.MouseLeftButton)
        jump=bind(t.Bool,k.ButtonA)
        aim=bind(t.Direction2D,k.Thumbstick1)
        finger=bind(t.ViewportPosition,k.TouchPosition)
        cancels=0
        uis.InputEnded:Connect(function(obj)
            if obj.UserInputState==Enum.UserInputState.Cancel then cancels+=1 end
        end)
    "#).exec()?;
    input::action(&lua,&ctx,&json!([
        {"phase":"begin","input_type":"Keyboard","key_code":"W"},
        {"phase":"begin","input_type":"MouseButton1","input_id":"mouse:1"},
        {"phase":"begin","input_type":"Gamepad1","key_code":"ButtonA"},
        {"phase":"change","input_type":"Gamepad1","key_code":"Thumbstick1","position":[1,0,0]},
        {"phase":"begin","input_type":"Touch","input_id":"touch:1","position":[20,10,0]}
    ]))?;
    lua.load("assert(walk:GetState() and click:GetState() and jump:GetState() and aim:GetState().X==1)").exec()?;
    input::update_capabilities(&lua,&json!({"KeyboardEnabled":false}))?;
    lua.load("assert(not walk:GetState() and click:GetState() and jump:GetState() and finger:GetState().X==20)").exec()?;
    input::update_capabilities(&lua,&json!({"MouseEnabled":false}))?;
    lua.load("assert(not click:GetState() and jump:GetState())").exec()?;
    input::action(&lua,&ctx,&json!([{"phase":"end","input_type":"Focus"}]))?;
    scheduler::step(&lua,&sched,Instant::now(),Duration::from_millis(100));
    lua.load(r#"
        assert(not jump:GetState() and aim:GetState().Magnitude==0 and finger:GetState().Magnitude==0)
        assert(uis:GetGamepadConnected(Enum.UserInputType.Gamepad1))
        assert(cancels==5,tostring(cancels))
    "#).exec()?;
    input::update_capabilities(&lua,&json!({"KeyboardEnabled":true}))?;
    input::action(&lua,&ctx,&json!([
        {"phase":"begin","input_type":"Focus"},
        {"phase":"end","input_type":"Keyboard","key_code":"W"},
        {"phase":"end","input_type":"Touch","input_id":"touch:1"},
        {"phase":"begin","input_type":"Keyboard","key_code":"W"}
    ]))?;
    assert!(input::action(&lua,&ctx,&json!([
        {"phase":"end","input_type":"Keyboard","key_code":"A"}
    ])).is_err());
    lua.load("assert(walk:GetState())").exec()
}

#[test]
fn touch_gestures_distinguish_taps_swipes_holds_and_cancel() -> mlua::Result<()> {
    let lua=Lua::new();
    let ctx=fixture();
    let sched=Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua,&sched)?;
    crate::rust_host::install_bindings(&lua,&ctx)?;
    input::update_capabilities(&lua,&json!({"TouchEnabled":true}))?;
    lua.load(r#"
        data={}
        for _,name in {"TouchTap","TouchTapInWorld","TouchDrag","TouchSwipe","TouchLongPress"} do
            data[name]={}
            game:GetService("UserInputService")[name]:Connect(function(...)
                table.insert(data[name],{...})
            end)
        end
    "#).exec()?;
    let touch=|id:&str,phase:&str,x:i32,processed:bool|input::action(&lua,&ctx,&json!([{
        "input_type":"Touch","phase":phase,"input_id":id,"position":[x,40,0],"processed":processed
    }]));
    for processed in [false,true] {
        touch("a","begin",20,processed)?;
        touch("a","end",21,false)?;
    }
    touch("a","begin",20,false)?;
    touch("a","change",80,false)?;
    touch("a","end",90,false)?;
    for (id,x) in [("a",120),("b",100)] {touch(id,"begin",x,false)?;}
    for (id,x) in [("a",40),("b",20)] {touch(id,"change",x,false)?;}
    for (id,x) in [("a",40),("b",20)] {touch(id,"end",x,false)?;}
    touch("a","begin",20,false)?;
    touch("a","cancel",20,false)?;
    touch("a","begin",35,false)?;
    let now=Instant::now();
    input::step(&lua,&ctx,now+Duration::from_secs(1),now)?;
    input::step(&lua,&ctx,now+Duration::from_secs(2),now)?;
    touch("a","end",35,false)?;
    scheduler::step(&lua,&sched,Instant::now(),Duration::from_millis(100));
    lua.load(r#"
        assert(#data.TouchTap==2 and data.TouchTap[2][2])
        assert(#data.TouchTapInWorld==1 and data.TouchTapInWorld[1][1]==Vector2.new(21,40))
        assert(#data.TouchDrag==1 and data.TouchDrag[1][1]==Enum.SwipeDirection.Right)
        assert(#data.TouchSwipe==2 and data.TouchSwipe[2][2]==2)
        assert(data.TouchSwipe[2][1]==Enum.SwipeDirection.Left)
        assert(#data.TouchLongPress==2 and data.TouchLongPress[1][2]==Enum.UserInputState.Begin)
        assert(data.TouchLongPress[2][2]==Enum.UserInputState.End)
    "#).exec()
}

#[test]
fn touch_rotation_wraps_and_pan_rebases_when_contacts_change() -> mlua::Result<()> {
    let lua=Lua::new();
    let ctx=fixture();
    let sched=Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua,&sched)?;
    crate::rust_host::install_bindings(&lua,&ctx)?;
    input::update_capabilities(&lua,&json!({"TouchEnabled":true}))?;
    let now=Instant::now();
    input::step(&lua,&ctx,now,now)?;
    input::step(&lua,&ctx,now+Duration::from_millis(20),now)?;
    lua.load(r#"
        local uis=game:GetService("UserInputService")
        turns,pans={},{}
        uis.TouchRotate:Connect(function(points,angle,rate,phase,processed)
            table.insert(turns,{#points,angle,rate,phase,processed})
        end)
        uis.TouchPan:Connect(function(points,offset,rate,phase,processed)
            table.insert(pans,{#points,offset,rate,phase,processed})
        end)
    "#).exec()?;
    input::action(&lua,&ctx,&json!([
        {"phase":"begin","input_type":"Touch","input_id":"a","position":[90,100,0]},
        {"phase":"change","input_type":"Touch","input_id":"a","position":[100,100,0]},
        {"phase":"begin","input_type":"Touch","input_id":"b","position":[90,110,0],"processed":true},
        {"phase":"change","input_type":"Touch","input_id":"b","position":[90,90,0]},
        {"phase":"end","input_type":"Touch","input_id":"b"},
        {"phase":"change","input_type":"Touch","input_id":"a","position":[102,100,0]},
        {"phase":"cancel","input_type":"Touch","input_id":"a"},
        {"phase":"begin","input_type":"Touch","input_id":"c","position":[0,0,0]},
        {"phase":"change","input_type":"Touch","input_id":"c","position":[0,1,0]},
        {"phase":"end","input_type":"Touch","input_id":"c"}
    ]))?;
    scheduler::step(&lua,&sched,Instant::now(),Duration::from_millis(100));
    lua.load(r#"
        local s=Enum.UserInputState
        assert(#turns==3 and turns[1][4]==s.Begin and turns[1][2]==0)
        assert(turns[2][1]==2 and turns[2][2]==90 and turns[2][3]==4500 and turns[2][5])
        assert(turns[3][4]==s.End and turns[3][2]==90)
        assert(#pans==6 and pans[1][4]==s.Begin and pans[1][3]==Vector2.new(500,0))
        assert(pans[2][1]==2 and pans[2][2]==Vector2.new(10,-10) and pans[2][5])
        assert(pans[3][1]==1 and pans[3][2]==Vector2.new(12,-10))
        assert(pans[4][4]==s.Cancel and pans[4][3].Magnitude==0)
        assert(pans[5][2]==Vector2.new(0,1) and not pans[5][5])
        assert(pans[6][4]==s.End)
    "#).exec()
}

#[test]
fn pinch_reports_distance_ratio_velocity_and_device_cancellation() -> mlua::Result<()> {
    let lua=Lua::new();
    let ctx=fixture();
    let sched=Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua,&sched)?;
    crate::rust_host::install_bindings(&lua,&ctx)?;
    input::update_capabilities(&lua,&json!({"TouchEnabled":true}))?;
    let now=Instant::now();
    input::step(&lua,&ctx,now,now)?;
    input::step(&lua,&ctx,now+Duration::from_millis(20),now)?;
    lua.load(r#"
        zoom=Instance.new("InputAction",game)
        zoom.Type=Enum.InputActionType.Direction1D
        Instance.new("InputBinding",zoom).KeyCode=Enum.KeyCode.TouchPinch
        samples={}
        game:GetService("UserInputService").TouchPinch:Connect(function(points,scale,speed,state,processed)
            table.insert(samples,{points,scale,speed,state,processed})
        end)
    "#).exec()?;
    input::action(&lua,&ctx,&json!([
        {"phase":"begin","input_type":"Touch","input_id":"a","position":[0,0,0]},
        {"phase":"begin","input_type":"Touch","input_id":"b","position":[10,0,0],"processed":true},
        {"phase":"change","input_type":"Touch","input_id":"b","position":[15,0,0]}
    ]))?;
    lua.load("assert(zoom:GetState()==250)").exec()?;
    input::update_capabilities(&lua,&json!({"TouchEnabled":false}))?;
    scheduler::step(&lua,&sched,Instant::now(),Duration::from_millis(100));
    lua.load(r#"
        assert(zoom:GetState()==0)
        assert(#samples==3 and samples[1][4]==Enum.UserInputState.Begin)
        assert(samples[2][1][2]==Vector2.new(15,0) and samples[2][2]==1.5)
        assert(samples[2][3]==250 and samples[2][5])
        assert(samples[3][4]==Enum.UserInputState.Cancel)
    "#).exec()
}

#[test]
fn pointer_actions_keep_touch_slots_and_reset_only_frame_deltas() -> mlua::Result<()> {
    let lua=Lua::new();
    let ctx=fixture();
    crate::rust_host::install_bindings(&lua,&ctx)?;
    input::update_capabilities(&lua,&json!({"TouchEnabled":true}))?;
    lua.load(r#"
        local c=Instance.new("InputContext",game)
        local function bind(kind,key,index)
            local a=Instance.new("InputAction",c)
            a.Type=kind
            local b=Instance.new("InputBinding",a)
            b.KeyCode=key
            if index then b.PointerIndex=index end
            return a,b
        end
        local t,k=Enum.InputActionType,Enum.KeyCode
        click=bind(t.Bool,k.MouseLeftButton)
        cursor=bind(t.ViewportPosition,k.MousePosition)
        move,b=bind(t.Direction2D,k.MouseDelta)
        b.Vector2Scale=Vector2.new(2,-1)
        wheel=bind(t.Direction1D,k.MouseWheel)
        first=bind(t.ViewportPosition,k.TouchPosition)
        second=bind(t.ViewportPosition,k.TouchPosition,1)
        drag=bind(t.Direction2D,k.TouchDelta,1)
    "#).exec()?;
    input::action(&lua,&ctx,&json!([
        {"phase":"begin","input_type":"MouseButton1"},
        {"phase":"change","input_type":"MouseMovement","mouse_location":[10,20],"delta":[2,3,0]},
        {"phase":"change","input_type":"MouseMovement","mouse_location":[15,22],"delta":[5,2,0]},
        {"phase":"change","input_type":"MouseWheel","position":[15,22,-1]},
        {"phase":"begin","input_type":"Touch","input_id":"a","position":[10,30,0]},
        {"phase":"begin","input_type":"Touch","input_id":"b","position":[12,42,0]}
    ]))?;
    lua.load(r#"
        assert(click:GetState() and cursor:GetState()==Vector2.new(15,22))
        assert(move:GetState()==Vector2.new(840,-300) and wheel:GetState()==-1)
        assert(first:GetState()==Vector2.new(10,30) and second:GetState()==Vector2.new(12,42))
    "#).exec()?;
    input::action(&lua,&ctx,&json!([
        {"phase":"end","input_type":"MouseButton1"},
        {"phase":"cancel","input_type":"Touch","input_id":"a"},
        {"phase":"change","input_type":"Touch","input_id":"b","position":[16,49,0]}
    ]))?;
    lua.load(r#"
        assert(not click:GetState() and first:GetState().Magnitude==0)
        assert(drag:GetState()==Vector2.new(240,420))
        wheel:Fire(5)
    "#).exec()?;
    let now=Instant::now();
    input::step(&lua,&ctx,now,now)?;
    lua.load("assert(move:GetState()==Vector2.new(840,-300) and drag:GetState()==Vector2.new(240,420))").exec()?;
    input::step(&lua,&ctx,now+Duration::from_millis(20),now)?;
    lua.load(r#"
        assert(move:GetState().Magnitude==0 and drag:GetState().Magnitude==0)
        assert(cursor:GetState()==Vector2.new(15,22) and wheel:GetState()==5)
        assert(second:GetState()==Vector2.new(16,49))
    "#).exec()
}

#[test]
fn trigger_pressure_latches_per_binding_and_releases_on_disconnect() -> mlua::Result<()> {
    let lua = Lua::new();
    let ctx = fixture();
    crate::rust_host::install_bindings(&lua,&ctx)?;
    input::update_capabilities(&lua,&json!({"GamepadEnabled":true}))?;
    lua.load(r#"
        local c=Instance.new("InputContext",game)
        local function bind(kind)
            local a=Instance.new("InputAction",c)
            a.Type=kind
            local b=Instance.new("InputBinding",a)
            b.KeyCode=Enum.KeyCode.ButtonR2
            b.PressedThreshold=0.75
            b.ReleasedThreshold=0.25
            return a
        end
        gas=bind(Enum.InputActionType.Direction1D)
        hard=bind(Enum.InputActionType.Bool)
        Instance.new("InputBinding",hard).KeyCode=Enum.KeyCode.ButtonA
    "#).exec()?;
    let event=|key:&str,phase:&str,z:f64|input::action(&lua,&ctx,&json!([{
        "input_type":"Gamepad1","key_code":key,"phase":phase,"position":[0,0,z]
    }]));
    event("ButtonA","begin",1.)?;
    event("ButtonR2","begin",0.5)?;
    lua.load("assert(hard:GetState() and gas:GetState()==0.5)").exec()?;
    event("ButtonA","end",0.)?;
    lua.load("assert(not hard:GetState())").exec()?;
    for (z,pressed) in [(0.75,false),(0.8,true),(0.5,true),(0.25,true),(0.2,false),(1.,true)] {
        event("ButtonR2","change",z)?;
        let (hard,gas)=lua.load("return hard:GetState(),gas:GetState()").eval::<(bool,f64)>()?;
        assert_eq!(hard,pressed,"at pressure {z}");
        assert!((gas-z).abs()<1e-6);
    }
    input::update_capabilities(&lua,&json!({"GamepadEnabled":false}))?;
    lua.load("assert(not hard:GetState() and gas:GetState()==0)").exec()?;
    assert!(ctx.borrow().pressed_triggers.is_empty());
    Ok(())
}

#[test]
fn directional_actions_follow_held_keys_modifiers_and_thumbstick_disconnect() -> mlua::Result<()> {
    let lua = Lua::new();
    let ctx = fixture();
    crate::rust_host::install_bindings(&lua,&ctx)?;
    lua.load(r#"
        local c=Instance.new("InputContext",game)
        local function bind(kind)
            local a=Instance.new("InputAction",c)
            a.Type=kind
            return a,Instance.new("InputBinding",a)
        end
        local t,k=Enum.InputActionType,Enum.KeyCode
        fly,b=bind(t.Direction3D)
        b.Up,b.Forward,b.Backward=k.E,k.W,k.S
        b.ClampMagnitudeToOne=false
        b.Vector3Scale=Vector3.new(1,2,3)
        throttle,b=bind(t.Direction1D)
        b.Up,b.Down,b.Scale=k.W,k.S,2
        boost,b=bind(t.Bool)
        b.KeyCode,b.PrimaryModifier,b.SecondaryModifier=k.E,k.W,k.S
        Instance.new("InputBinding",boost).KeyCode=k.F
        aim,b=bind(t.Direction2D)
        b.KeyCode=k.Thumbstick1
        b.Deadzone=NumberRange.new(0.25,1)
        b.ResponseCurve=2
    "#).exec()?;
    let key=|code:&str,phase:&str|input::action(&lua,&ctx,&json!([{
        "input_type":"Keyboard","key_code":code,"phase":phase
    }]));
    key("E","begin")?;
    key("W","begin")?;
    lua.load("assert(not boost:GetState() and throttle:GetState()==2 and fly:GetState()==Vector3.new(0,2,-3))").exec()?;
    key("S","begin")?;
    lua.load("assert(not boost:GetState())").exec()?;
    key("E","end")?;
    key("E","begin")?;
    lua.load("assert(boost:GetState() and throttle:GetState()==0 and fly:GetState().Z==0)").exec()?;
    key("F","begin")?;
    key("W","end")?;
    lua.load("assert(boost:GetState() and throttle:GetState()==-2 and fly:GetState().Z==3)").exec()?;
    key("F","end")?;
    lua.load("assert(not boost:GetState())").exec()?;
    input::update_capabilities(&lua,&json!({"GamepadEnabled":true}))?;
    let stick=|pad:&str,x:f64|input::action(&lua,&ctx,&json!([{
        "input_type":pad,"key_code":"Thumbstick1","phase":"change","position":[x,0,0]
    }]));
    stick("Gamepad1",0.2)?;
    lua.load("assert(aim:GetState().Magnitude==0)").exec()?;
    stick("Gamepad1",0.625)?;
    lua.load("assert(aim:GetState().X==0.25)").exec()?;
    stick("Gamepad2",-1.)?;
    lua.load("assert(aim:GetState().X==-1)").exec()?;
    stick("Gamepad2",0.)?;
    lua.load("assert(aim:GetState().X==0.25)").exec()?;
    input::update_capabilities(&lua,&json!({"GamepadEnabled":false}))?;
    lua.load("assert(aim:GetState().Magnitude==0 and throttle:GetState()==-2)").exec()
}

#[test]
fn gamepad_navigation_permissions_are_local_and_do_not_connect_devices() -> mlua::Result<()> {
    for _ in 0..2 {
        let lua = Lua::new();
        let ctx = fixture();
        let _ = install(&lua, &ctx)?;
        lua.globals().set("uis", world::instance(&lua, &ctx, "uis")?)?;
        lua.load(r#"
            local p1, p8 = Enum.UserInputType.Gamepad1, Enum.UserInputType.Gamepad8
            -- Every slot starts as a navigation gamepad (GetNavigationGamepads is
            -- Gamepad1..Gamepad8 with none connected; read on a real 0.751 client, 23 Dec 2026).
            assert(uis:IsNavigationGamepad(p8) and #uis:GetNavigationGamepads() == 8)
            for i = 1, 8 do
                local pad = Enum.UserInputType["Gamepad" .. i]
                assert(select('#', uis:SetNavigationGamepad(pad, true)) == 0)
                assert(uis:IsNavigationGamepad(pad))
                local codes = uis:GetSupportedGamepadKeyCodes(pad)
                assert(#codes == 0)
                codes[1] = Enum.KeyCode.ButtonA
                assert(#uis:GetSupportedGamepadKeyCodes(pad) == 0)
            end
            uis:SetNavigationGamepad(p1, false)
            assert(not uis:IsNavigationGamepad(p1) and uis:IsNavigationGamepad(p8))
            assert(not uis.GamepadEnabled and not uis:GetGamepadConnected(p8))
            assert(#uis:GetNavigationGamepads() == 7 and #uis:GetConnectedGamepads() == 0)
            assert(not pcall(function() uis:SetNavigationGamepad(p8, nil) end))
            assert(not pcall(function() uis:GetSupportedGamepadKeyCodes() end))
            assert(not pcall(function() uis:IsNavigationGamepad(Enum.KeyCode.A) end))
            assert(uis:IsNavigationGamepad(p8))
        "#).exec()?;
    }
    Ok(())
}

#[test]
fn gamepad_state_is_per_device_and_disconnect_cancels_held_buttons() -> mlua::Result<()> {
    let lua = Lua::new();
    let ctx = fixture();
    let sched = install(&lua, &ctx)?;
    lua.globals().set("uis",world::instance(&lua,&ctx,"uis")?)?;
    let event = |device:&str, code:&str, phase:&str| input::action(&lua,&ctx,&json!([{
        "phase":phase,"input_type":device,"key_code":code
    }]));
    lua.load(r#"
        p1,p2 = Enum.UserInputType.Gamepad1,Enum.UserInputType.Gamepad2
        a,x = Enum.KeyCode.ButtonA,Enum.KeyCode.ButtonX
        connected,disconnected,cancelled = 0,0,0
        uis.GamepadConnected:Connect(function() connected+=1 end)
        uis.GamepadDisconnected:Connect(function() disconnected+=1 end)
        uis.InputEnded:Connect(function(input)
            if input.UserInputState == Enum.UserInputState.Cancel then cancelled+=1 end
        end)
        uis:SetNavigationGamepad(p1,true)
        uis:SetNavigationGamepad(p2,false)
    "#).exec()?;
    assert!(event("Gamepad1","ButtonA","begin").is_err());
    input::update_capabilities(&lua,&json!({"GamepadEnabled":true}))?;
    assert!(event("Gamepad0","ButtonA","begin").is_err());
    assert!(event("Gamepad1","Space","begin").is_err());
    event("Gamepad2","ButtonA","begin")?;
    event("Gamepad1","ButtonX","begin")?;
    event("Gamepad1","ButtonA","begin")?;
    event("Gamepad2","ButtonA","end")?;
    lua.load(r#"
        local all = uis:GetConnectedGamepads()
        assert(#all==2 and all[1]==p1 and all[2]==p2)
        assert(#uis:GetNavigationGamepads()==7 and uis:GetNavigationGamepads()[1]==p1 and not uis:IsNavigationGamepad(p2))
        assert(uis:IsGamepadButtonDown(p1,a) and uis:IsGamepadButtonDown(p1,x))
        assert(not uis:IsGamepadButtonDown(p2,a) and uis:GamepadSupports(p2,a))
        assert(not uis:GamepadSupports(p2,x) and not uis:IsKeyDown(a))
        assert(#uis:GetKeysPressed()==0 and #uis:GetGamepadState(p1)==2)
        local obj=uis:GetGamepadState(p2)[1]
        assert(obj.UserInputType==p2 and obj.KeyCode==a and obj.UserInputState==Enum.UserInputState.End)
    "#).exec()?;
    input::update_capabilities(&lua,&json!({"GamepadEnabled":false}))?;
    let report = scheduler::step(&lua,&sched,Instant::now(),Duration::from_millis(100));
    assert!(report.errors.is_empty(),"{:?}",report.errors);
    lua.load(r#"
        assert(not uis.GamepadEnabled and #uis:GetConnectedGamepads()==0, "connected slots")
        assert(#uis:GetGamepadState(p1)==0 and not uis:IsGamepadButtonDown(p1,a))
        assert(uis.PreferredInput==Enum.PreferredInput.KeyboardAndMouse)
        assert(connected==2 and disconnected==2 and cancelled==2, connected..":"..disconnected..":"..cancelled)
    "#).exec()?;
    input::update_capabilities(&lua,&json!({"GamepadEnabled":true}))?;
    event("Gamepad1","ButtonA","begin")?;
    event("Gamepad1","ButtonA","end")
}

#[test]
fn device_capability_properties_have_headless_defaults_and_host_updates() -> mlua::Result<()> {
    let lua = Lua::new();
    let ctx = fixture();
    let _ = install(&lua, &ctx)?;
    lua.globals()
        .set("uis", world::instance(&lua, &ctx, "uis")?)?;

    assert!(lua
        .load(
            r#"
            return uis.KeyboardEnabled == true
                and uis.MouseEnabled == true
                and uis.TouchEnabled == false
                and uis.GamepadEnabled == false
                and uis.AccelerometerEnabled == false
                and uis.GyroscopeEnabled == false
                and uis.VREnabled == false
        "#
        )
        .eval::<bool>()?);

    input::update_capabilities(&lua, &json!({"TouchEnabled":true,"GyroscopeEnabled":false}))?;
    assert!(lua
        .load("return uis.TouchEnabled == true and uis.GyroscopeEnabled == false")
        .eval::<bool>()?);
    Ok(())
}

#[test]
fn vr_service_uses_local_capability_without_filling_unknown_properties() -> mlua::Result<()> {
    let lua = Lua::new();
    let ctx = fixture();
    let _ = install(&lua, &ctx)?;
    lua.globals()
        .set("vr", world::instance(&lua, &ctx, "vr")?)?;

    // A headless runtime reports that VR is not active; this says nothing
    // about whether the host computer has a headset attached.
    assert!(!lua.load("return vr.VREnabled").eval::<bool>()?);

    input::update_capabilities(&lua, &json!({"VREnabled":true}))?;
    assert!(lua.load("return vr.VREnabled").eval::<bool>()?);

    // Only the local VREnabled capability is modeled. An omitted hidden
    // property remains unknown in this partial snapshot.
    let error = lua
        .load("return vr.VRDeviceAvailable")
        .eval::<Value>()
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("property 'VRDeviceAvailable' unavailable in snapshot"),
        "{error}"
    );
    Ok(())
}

#[test]
fn modifier_queries_follow_both_sides_and_pointer_events() -> mlua::Result<()> {
    let lua = Lua::new();
    let ctx = fixture();
    let scheduler = install(&lua, &ctx)?;
    lua.globals()
        .set("uis", world::instance(&lua, &ctx, "uis")?)?;
    let events = |events| -> mlua::Result<()> {
        input::action(&lua, &ctx, &json!({"events":events}))?;
        let result = scheduler::step(&lua, &scheduler, Instant::now(), Duration::from_millis(50));
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        Ok(())
    };
    let key =
        |phase: &str, key: &str| json!({"phase":phase,"input_type":"Keyboard","key_code":key});
    events(json!([
        key("begin","LeftShift"), key("begin","RightShift"),
        key("begin","RightControl"), key("begin","LeftAlt"), key("begin","LeftMeta"),
        {"phase":"begin","input_type":"MouseButton1","position":[20,17,0]}
    ]))?;
    lua.load(
        r#"
        click=uis:GetMouseButtonsPressed()[1]
        function down(mod) return click:IsModifierKeyDown(mod) end
        assert(down(Enum.ModifierKey.Shift) and down(Enum.ModifierKey.Ctrl))
        assert(down(Enum.ModifierKey.Meta) and down(Enum.ModifierKey.Alt))
        assert(not pcall(down, Enum.KeyCode.A) and not pcall(down))
    "#,
    )
    .exec()?;
    events(json!([
        key("end", "LeftShift"),
        key("end", "RightControl"),
        key("end", "LeftMeta")
    ]))?;
    lua.load(
        r#"
        assert(down(Enum.ModifierKey.Shift) and not down(Enum.ModifierKey.Ctrl))
        assert(not down(Enum.ModifierKey.Meta) and down(Enum.ModifierKey.Alt))
    "#,
    )
    .exec()?;
    events(json!([key("end", "RightShift"), key("end", "LeftAlt")]))?;
    lua.load("assert(not down(Enum.ModifierKey.Shift) and not down(Enum.ModifierKey.Alt))")
        .exec()
}

#[test]
fn synthetic_keyboard_events_keep_typed_objects_and_ordered_callbacks() -> mlua::Result<()> {
    let lua = Lua::new();
    let ctx = fixture();
    let scheduler = install(&lua, &ctx)?;
    let uis = super::super::world::instance(&lua, &ctx, "uis")?;
    lua.globals().set("uis", uis)?;
    lua.load(r#"
        order = {}
        uis.LastInputTypeChanged:Connect(function(value) table.insert(order, "last:" .. value.Name) end)
        uis.InputBegan:Connect(function(input, processed)
            table.insert(order, "begin:" .. input.KeyCode.Name .. ":" .. tostring(processed))
            saved = input
        end)
        uis.InputEnded:Connect(function(input, processed)
            table.insert(order, "end:" .. input.UserInputState.Name .. ":" .. tostring(processed))
        end)
    "#).exec()?;
    input::action(
        &lua,
        &ctx,
        &json!({"events":[{"phase":"begin","input_type":"Keyboard","key_code":"W","processed":false}]}),
    )?;
    let started = scheduler::step(&lua, &scheduler, Instant::now(), Duration::from_millis(50));
    assert!(started.errors.is_empty(), "{:?}", started.errors);
    assert!(lua.load("uis:IsKeyDown(Enum.KeyCode.W) and #uis:GetKeysPressed() == 1 and saved.KeyCode == Enum.KeyCode.W").eval::<bool>()?);
    input::action(
        &lua,
        &ctx,
        &json!({"events":[{"phase":"end","input_type":"Keyboard","key_code":"W","processed":true}]}),
    )?;
    let ended = scheduler::step(&lua, &scheduler, Instant::now(), Duration::from_millis(50));
    assert!(ended.errors.is_empty(), "{:?}", ended.errors);
    assert!(!lua.load("uis:IsKeyDown(Enum.KeyCode.W)").eval::<bool>()?);
    let order: mlua::Table = lua.globals().get("order")?;
    assert_eq!(order.get::<String>(1)?, "last:Keyboard");
    assert_eq!(order.get::<String>(2)?, "begin:W:false");
    assert_eq!(order.get::<String>(3)?, "end:End:true");
    assert!(matches!(
        lua.globals().get::<Value>("saved")?,
        Value::UserData(_)
    ));
    Ok(())
}

#[test]
fn input_action_rejects_bad_phases_and_malformed_vectors() -> mlua::Result<()> {
    let lua = Lua::new();
    let ctx = fixture();
    let _ = install(&lua, &ctx)?;
    assert!(input::action(
        &lua,
        &ctx,
        &json!({"events":[{"phase":"begin","input_type":"MouseWheel","position":[0,0,1]}]})
    )
    .is_err());
    assert!(input::action(
        &lua,
        &ctx,
        &json!({"events":[{"phase":"change","input_type":"MouseMovement","position":[0,0]}]})
    )
    .is_err());
    Ok(())
}

#[test]
fn context_actions_are_priority_ordered_and_sink_lower_bindings() -> mlua::Result<()> {
    let lua = Lua::new();
    let ctx = fixture();
    let scheduler = install(&lua, &ctx)?;
    let cas = world::instance(&lua, &ctx, "cas")?;
    lua.globals().set("cas", cas)?;
    lua.load(r#"
        order = {}
        cas:BindAction("low", function(name, state, input) table.insert(order, "low") end, false, Enum.KeyCode.W)
        cas:BindActionAtPriority("high", function(name, state, input)
            table.insert(order, name .. ":" .. state.Name .. ":" .. input.KeyCode.Name)
            return Enum.ContextActionResult.Sink
        end, false, 3000, Enum.KeyCode.W)
    "#).exec()?;
    input::action(
        &lua,
        &ctx,
        &json!({"events":[{"phase":"begin","input_type":"Keyboard","key_code":"W","processed":false}]}),
    )?;
    let report = scheduler::step(&lua, &scheduler, Instant::now(), Duration::from_millis(50));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let order: mlua::Table = lua.globals().get("order")?;
    assert_eq!(order.get::<String>(1)?, "high:Begin:W");
    assert_eq!(order.raw_len(), 1);
    Ok(())
}

#[test]
fn virtual_input_manager_sends_only_local_vm_events() -> mlua::Result<()> {
    let lua = Lua::new();
    let ctx = fixture();
    let scheduler = install(&lua, &ctx)?;
    let uis = world::instance(&lua, &ctx, "uis")?;
    lua.globals().set("uis", uis)?;
    let vim = world::instance(&lua, &ctx, "vim")?;
    lua.globals().set("vim", vim)?;
    lua.load("vim:SendKeyEvent(true, Enum.KeyCode.W, false, nil)")
        .exec()?;
    assert!(lua.load("uis:IsKeyDown(Enum.KeyCode.W)").eval::<bool>()?);
    lua.load("vim:SendKeyEvent(false, Enum.KeyCode.W, false, nil)")
        .exec()?;
    assert!(!lua.load("uis:IsKeyDown(Enum.KeyCode.W)").eval::<bool>()?);
    let report = scheduler::step(&lua, &scheduler, Instant::now(), Duration::from_millis(50));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    Ok(())
}

#[test]
fn movement_mode_first_registration_resets_defaults_and_clear_keeps_empty() -> mlua::Result<()> {
    let lua = Lua::new();
    let ctx = fixture();
    let _ = install(&lua, &ctx)?;
    let ps = world::instance(&lua, &ctx, "ps")?;
    lua.globals().set("ps", ps)?;
    lua.load(
        r#"
        ps:RegisterTouchMovementMode(Enum.TouchMovementMode.ClickToMove)
        modes = ps:GetRegisteredTouchMovementModes()
        ps:ClearTouchMovementModes()
        cleared = ps:GetRegisteredTouchMovementModes()
    "#,
    )
    .exec()?;
    let modes: mlua::Table = lua.globals().get("modes")?;
    assert_eq!(modes.raw_len(), 1);
    assert!(lua
        .load("modes[1] == Enum.TouchMovementMode.ClickToMove")
        .eval::<bool>()?);
    let cleared: mlua::Table = lua.globals().get("cleared")?;
    assert_eq!(cleared.raw_len(), 0);
    Ok(())
}

#[test]
fn virtual_input_recording_replays_on_timestamps_and_releases_owned_keys() -> mlua::Result<()> {
    let lua = Lua::new();
    let ctx = fixture();
    let scheduler = install(&lua, &ctx)?;
    let vim = world::instance(&lua, &ctx, "vim")?;
    let uis = world::instance(&lua, &ctx, "uis")?;
    lua.globals().set("vim", vim)?;
    lua.globals().set("uis", uis)?;
    lua.load(
        r#"
        completed = false
        vim.PlaybackCompleted:Connect(function(state)
            completed = state == "playback-state"
        end)
    "#,
    )
    .exec()?;

    let tape = json!({
        "format":"rove.virtual-input", "version":1, "duration":1.0,
        "additionalLuaState":"playback-state", "initialMousePosition":[0,0],
        "events":[
            {"time":0.25,"method":"SendKeyEvent","args":[true,{"$enum":{"type":"KeyCode","name":"W","value":17}},false]},
            {"time":0.75,"method":"SendKeyEvent","args":[false,{"$enum":{"type":"KeyCode","name":"W","value":17}},false]}
        ]
    });
    lua.globals().set("tape", tape.to_string())?;
    lua.load("vim:StartPlayingJSON(tape)").exec()?;
    let start = input::state(&lua)?.borrow().playback_started_at.unwrap();
    let vm_started = start;

    input::step(&lua, &ctx, start + Duration::from_millis(200), vm_started)?;
    assert!(!lua.load("uis:IsKeyDown(Enum.KeyCode.W)").eval::<bool>()?);
    input::step(&lua, &ctx, start + Duration::from_millis(300), vm_started)?;
    assert!(lua.load("uis:IsKeyDown(Enum.KeyCode.W)").eval::<bool>()?);
    input::step(&lua, &ctx, start + Duration::from_millis(800), vm_started)?;
    assert!(!lua.load("uis:IsKeyDown(Enum.KeyCode.W)").eval::<bool>()?);
    input::step(&lua, &ctx, start + Duration::from_millis(1100), vm_started)?;
    let report = scheduler::step(
        &lua,
        &scheduler,
        start + Duration::from_millis(1100),
        Duration::from_millis(50),
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(lua.load("completed").eval::<bool>()?);
    Ok(())
}

#[test]
fn playback_releases_only_its_own_sticks_and_button_presses() -> mlua::Result<()> {
    let lua = Lua::new();
    let ctx = fixture();
    let _scheduler = install(&lua, &ctx)?;
    input::update_capabilities(&lua, &json!({"GamepadEnabled":true}))?;
    lua.globals().set("vim", world::instance(&lua,&ctx,"vim")?)?;
    lua.globals().set("uis", world::instance(&lua,&ctx,"uis")?)?;
    let stick = json!({"phase":"change","input_type":"Gamepad3","key_code":"Thumbstick1","position":[0.75,0.,0.]});
    let button = json!({"phase":"begin","input_type":"Gamepad3","key_code":"ButtonA"});
    let start = |events: serde_json::Value| -> mlua::Result<Instant> {
        let tape = json!({"format":"rove.virtual-input","version":1,"duration":1.0,"additionalLuaState":"",
            "events":[{"time":0.0,"method":"__host","args":[events]}]});
        lua.globals().set("tape", tape.to_string())?;
        lua.load("vim:StartPlayingJSON(tape)").exec()?;
        Ok(input::state(&lua)?.borrow().playback_started_at.unwrap())
    };
    let now = start(json!([stick,button]))?;
    input::step(&lua,&ctx,now,now)?;
    lua.load(r#"
        p=Enum.UserInputType.Gamepad3
        a=Enum.KeyCode.ButtonA
        assert(uis:IsGamepadButtonDown(p,a))
    "#).exec()?;
    input::action(&lua,&ctx,&json!([
        {"phase":"end","input_type":"Gamepad3","key_code":"ButtonA"},button,
        {"phase":"change","input_type":"Gamepad3","key_code":"Thumbstick2","position":[0.,1.,0.]}
    ]))?;
    lua.load("vim:StopPlaying()").exec()?;
    let data = input::state(&lua)?;
    assert_eq!(data.borrow().gamepads[&2].sticks, [[0.,0.],[0.,1.]]);
    lua.load("assert(uis:IsGamepadButtonDown(p,a))").exec()?;
    let now = start(json!([stick]))?;
    input::step(&lua,&ctx,now,now)?;
    input::action(&lua,&ctx,&json!([stick]))?;
    input::step(&lua,&ctx,now+Duration::from_secs(2),now)?;
    assert_eq!(data.borrow().gamepads[&2].sticks[0], [0.75,0.]);
    let now = start(json!([{"phase":"begin","input_type":"Keyboard","key_code":"W"},button]))?;
    assert!(input::step(&lua,&ctx,now,now).is_err());
    lua.load("assert(not uis:IsKeyDown(Enum.KeyCode.W) and uis:IsGamepadButtonDown(p,a))").exec()
}

#[test]
fn virtual_input_playback_cancel_releases_only_its_held_key() -> mlua::Result<()> {
    let lua = Lua::new();
    let ctx = fixture();
    let _scheduler = install(&lua, &ctx)?;
    let vim = world::instance(&lua, &ctx, "vim")?;
    let uis = world::instance(&lua, &ctx, "uis")?;
    lua.globals().set("vim", vim)?;
    lua.globals().set("uis", uis)?;
    lua.load("vim:SendKeyEvent(true, Enum.KeyCode.A, false, game)")
        .exec()?;
    let tape = json!({
        "format":"rove.virtual-input", "version":1, "duration":2.0,
        "additionalLuaState":"", "events":[
            {"time":0.0,"method":"SendKeyEvent","args":[true,{"$enum":{"type":"KeyCode","name":"W","value":17}},false]}
        ]
    });
    lua.globals().set("tape", tape.to_string())?;
    lua.load("vim:StartPlayingJSON(tape)").exec()?;
    let start = input::state(&lua)?.borrow().playback_started_at.unwrap();
    input::step(&lua, &ctx, start + Duration::from_millis(1), start)?;
    assert!(lua.load("uis:IsKeyDown(Enum.KeyCode.W)").eval::<bool>()?);
    lua.load("vim:StopPlaying()").exec()?;
    assert!(!lua.load("uis:IsKeyDown(Enum.KeyCode.W)").eval::<bool>()?);
    assert!(lua.load("uis:IsKeyDown(Enum.KeyCode.A)").eval::<bool>()?);
    assert!(input::state(&lua)?.borrow().playback_started_at.is_none());
    Ok(())
}

#[test]
fn window_focus_and_executor_input_helpers_drive_local_vm_state() -> mlua::Result<()> {
    let lua = Lua::new();
    let ctx = fixture();
    crate::rust_host::closures::install(&lua)?;
    crate::rust_host::numeric::install(&lua)?;
    let scheduler = install(&lua, &ctx)?;
    let uis = world::instance(&lua, &ctx, "uis")?;
    lua.globals().set("uis", uis)?;
    lua.load(
        r#"
        focus_events = {}
        wheel_steps = {}
        uis.WindowFocused:Connect(function() table.insert(focus_events, "focused") end)
        uis.WindowFocusReleased:Connect(function() table.insert(focus_events, "released") end)
        uis.InputChanged:Connect(function(input)
            if input.UserInputType == Enum.UserInputType.MouseWheel then
                table.insert(wheel_steps, input.Position.Z)
            end
        end)
        assert(isrbxactive() and isgameactive() and iswindowactive())
        assert(isexecutorclosure(isrbxactive) and isexecutorclosure(keypress) and isexecutorclosure(mouse1click))
    "#,
    )
    .exec()?;

    // Starting focused must allow an immediate focus release without a prior begin.
    input::action(
        &lua,
        &ctx,
        &json!({"events":[{"phase":"end","input_type":"Focus"}]}),
    )?;
    assert!(!lua.load("isrbxactive() or isgameactive() or iswindowactive()").eval::<bool>()?);

    input::action(
        &lua,
        &ctx,
        &json!({"events":[{"phase":"begin","input_type":"Focus"}]}),
    )?;
    assert!(lua.load("isrbxactive() and isgameactive() and iswindowactive()").eval::<bool>()?);

    lua.load(
        r#"
        keypress(0x57) -- VK_W
        assert(iskeydown(0x57) and iskeydown(Enum.KeyCode.W) and uis:IsKeyDown(Enum.KeyCode.W))
        keypress(0x57) -- idempotent while held
        keyrelease(Enum.KeyCode.W)
        assert(not iskeydown(0x57) and not uis:IsKeyDown(Enum.KeyCode.W))

        mousemoveabs(120, 240)
        mousemoverel(-20, 10)
        local loc = uis:GetMouseLocation()
        assert(loc.X == 100 and loc.Y == 250)

        mouse1press()
        assert(uis:IsMouseButtonPressed(Enum.UserInputType.MouseButton1))
        mouse1release()
        assert(not uis:IsMouseButtonPressed(Enum.UserInputType.MouseButton1))
        mouse1click()
        mouse2click()
        mousescroll(120)

        assert(not pcall(keypress, 999999))
        assert(not pcall(mousemoveabs, 0/0, 0))
    "#,
    )
    .exec()?;

    let first_step = scheduler::step(&lua, &scheduler, Instant::now(), Duration::from_millis(50));
    assert!(first_step.errors.is_empty(), "{:?}", first_step.errors);

    lua.load("mousescroll(-120)").exec()?;
    let report = scheduler::step(&lua, &scheduler, Instant::now(), Duration::from_millis(50));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(lua
        .load("return focus_events[1] == 'released' and focus_events[2] == 'focused' and wheel_steps[1] == 1 and wheel_steps[2] == -1")
        .eval::<bool>()?);
    Ok(())
}

#[test]
fn mouse_hit_and_origin_face_along_the_mouse_ray() {
    // Roblox docs (Mouse.Hit): the orientation follows Mouse.UnitRay; facing +X the
    // right vector is +Z and the back column is -X, as CFrame.lookAt gives.
    let frame = super::mouse_look_frame([1., 2., 3.], [2., 0., 0.]);
    assert_eq!(frame["$cframe"]["position"], json!([1., 2., 3.]));
    assert_eq!(frame["$cframe"]["rotation"], json!([0., 0., -1., 0., 1., 0., 1., 0., 0.]));
    let forward = super::mouse_look_frame([0.; 3], [0., 0., -1.]);
    assert_eq!(forward["$cframe"]["rotation"], json!([1., 0., 0., 0., 1., 0., 0., 0., 1.]));
    // Straight down has no right vector from the up axis; it stays orthonormal.
    let down = super::mouse_look_frame([0.; 3], [0., -1., 0.]);
    let r: Vec<f64> = down["$cframe"]["rotation"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert_eq!([r[2], r[5], r[8]], [0., 1., 0.]);
    assert_eq!(super::MOUSE_RAY_LENGTH, 1000.);
}
