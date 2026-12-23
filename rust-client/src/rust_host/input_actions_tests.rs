use crate::rust_host::{
    enums, input_actions, scheduler::{self, Scheduler}, signals, value_types,
    world::{self, World, WorldRef},
};
use mlua::Lua;
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

fn fixture() -> WorldRef {
    Rc::new(RefCell::new(
        World::from_snapshot(
            &json!({"version":1,"sequence":0,"services":{},"nodes":[
                {"id":"game","class_name":"DataModel","name":"game"},
                {"id":"ctx","class_name":"InputContext","name":"ctx","parent":"game","properties":{},"server_owned":true},
                {"id":"act","class_name":"InputAction","name":"act","parent":"ctx","properties":{},"server_owned":true},
                {"id":"bind","class_name":"InputBinding","name":"b","parent":"act","properties":{},"server_owned":true}
            ]}),
            None,
        )
        .unwrap(),
    ))
}

#[test]
fn context_priority_sinks_only_matching_keys_and_releases_on_disable() -> mlua::Result<()> {
    let ctx=fixture();
    let lua=Lua::new();
    crate::rust_host::install_bindings(&lua,&ctx)?;
    lua.load(r#"
        local function context(priority,sink)
            local c=Instance.new("InputContext",game)
            c.Priority,c.Sink=priority,sink
            local folder=Instance.new("Folder",c)
            local a=Instance.new("InputAction",folder)
            Instance.new("InputBinding",a).KeyCode=Enum.KeyCode.W
            local gyro=Instance.new("InputAction",folder)
            gyro.Type=Enum.InputActionType.Direction1D
            Instance.new("InputBinding",gyro).KeyCode=Enum.KeyCode.RollRate
            return c,a,gyro
        end
        low,walk,roll=context(10,false)
        menu,selectItem,selectRoll=context(50,true)
        peer,other,otherRoll=context(50,false)
        movement=Instance.new("InputAction",low)
        movement.Type=Enum.InputActionType.Direction2D
        local b=Instance.new("InputBinding",movement)
        b.Up,b.Right=Enum.KeyCode.W,Enum.KeyCode.D
    "#).exec()?;
    let w=input_actions::dispatch_key(&ctx,"W",true,false,&|k| k=="W");
    assert_eq!(w.len(),2,"{w:?}; {:?}",ctx.borrow().nodes.class_ids("InputAction").iter()
        .map(|id|world::input_context(&ctx,id).map(|c| (world::stored_property(&ctx,&c,"Priority"),
            world::stored_property(&ctx,&c,"Sink")))).collect::<Vec<_>>());
    input_actions::dispatch_key(&ctx,"D",true,false,&|k|matches!(k,"D"|"W"));
    ctx.borrow_mut().snapshot["client_api"]=json!({"sensors":{"RotationRate":[0,0,4]}});
    input_actions::motion::step(&lua,&ctx,|_|false)?;
    lua.load(r#"
        assert(other:GetState() and selectItem:GetState() and not walk:GetState())
        assert(otherRoll:GetState()==4 and selectRoll:GetState()==4 and roll:GetState()==0)
        assert(movement:GetState()==Vector2.new(1,0))
        menu.Enabled=false
        assert(not selectItem:GetState() and selectRoll:GetState()==0)
        assert(other:GetState())
        movement.Enabled=false
        assert(movement:GetState().Magnitude==0)
    "#).exec()?;
    input_actions::motion::step(&lua,&ctx,|_|false)?;
    input_actions::dispatch_key(&ctx,"W",false,false,&|_|false);
    input_actions::dispatch_key(&ctx,"W",true,false,&|k|k=="W");
    lua.load("assert(walk:GetState() and roll:GetState()==4 and not selectItem:GetState())").exec()
}

#[test]
fn motion_rates_gravity_and_linear_acceleration_use_normalized_samples() -> mlua::Result<()> {
    let ctx = fixture();
    let lua = Lua::new();
    crate::rust_host::install_bindings(&lua, &ctx)?;
    lua.load(r#"
        local function action(kind, key)
            local a = Instance.new("InputAction", game.ctx)
            a.Type = kind
            local b = Instance.new("InputBinding", a)
            if key then b.KeyCode = key end
            return a,b
        end
        local t = Enum.InputActionType
        local k = Enum.KeyCode
        spin,gyro = action(t.Direction3D,k.RotationRate)
        gyro.Vector3Scale = Vector3.new(-1,2,1)
        gyro.Scale = 0.5
        down = action(t.Direction3D,k.Gravity)
        flick = action(t.Direction3D,k.LinearAcceleration)
        twist = action(t.Direction1D,k.RollRate)
        aim,stick = action(t.Direction2D)
        stick.Left,stick.Up = k.YawRate,k.PitchRate
        stick.PrimaryModifier = k.ButtonL2
    "#).exec()?;
    ctx.borrow_mut().snapshot["client_api"] = json!({"sensors":{
        "Gravity":[0,-9.8,0], "LinearAcceleration":[1,0,-2], "RotationRate":[3,4,6]
    }});
    input_actions::motion::step(&lua, &ctx, |_| false)?;
    lua.load(r#"
        assert(spin:GetState()==Vector3.new(-1.5,4,3))
        assert(down:GetState()==Vector3.new(0,-9.8,0))
        assert(flick:GetState()==Vector3.new(1,0,-2))
        assert(twist:GetState()==6)
        assert(aim:GetState().Magnitude==0)
    "#).exec()?;
    input_actions::motion::step(&lua, &ctx, |k| k=="ButtonL2")?;
    lua.load(r#"
        assert((aim:GetState()-Vector2.new(-0.8,0.6)).Magnitude<1e-5)
        stick.ClampMagnitudeToOne=false
        stick.Vector2Scale=Vector2.new(1,-1)
    "#).exec()?;
    ctx.borrow_mut().snapshot["client_api"]["sensors"]["Gravity"] = json!([0,0,-9.8]);
    input_actions::motion::step(&lua, &ctx, |k| k=="ButtonL2")?;
    lua.load(r#"
        assert((aim:GetState()-Vector2.new(-6,-3)).Magnitude<1e-5)
        spin:Fire(spin:GetState())
    "#).exec()?;
    ctx.borrow_mut().snapshot["client_api"]["sensors"] = json!(null);
    input_actions::motion::step(&lua, &ctx, |_| false)?;
    lua.load(r#"
        assert(aim:GetState().Magnitude==0 and twist:GetState()==0)
        assert(down:GetState().Magnitude==0 and flick:GetState().Magnitude==0)
        assert(spin:GetState()==Vector3.new(-1.5,4,3))
    "#).exec()
}

#[test]
fn motion_action_neutral_is_binding_local() -> mlua::Result<()> {
    let ctx = fixture();
    let lua = Lua::new();
    crate::rust_host::install_bindings(&lua, &ctx)?;
    lua.load(r#"
        local function action(kind, key)
            local a = Instance.new("InputAction", game.ctx)
            a.Type = kind
            local b = Instance.new("InputBinding", a)
            if key then b.KeyCode = key end
            return a, b
        end
        roll, tilt = action(Enum.InputActionType.Direction1D, Enum.KeyCode.RollTilt)
        pair, composite = action(Enum.InputActionType.Direction2D)
        composite.Left = Enum.KeyCode.RollTilt
        composite.Down = Enum.KeyCode.PitchTilt
        composite.ClampMagnitudeToOne = false
        pose, orientation = action(Enum.InputActionType.CFrame, Enum.KeyCode.SpatialOrientation)
        pose:Fire(CFrame.new(1,2,3))
        assert(pose:GetState().X == 1)
        pose:Fire(nil)
        assert(pose:GetState().X == 0)
    "#).exec()?;
    ctx.borrow_mut().snapshot["client_api"] = json!({"sensors":{
        "GetDeviceGravity":{"position":[-1,0,0]},
        "GetDeviceRotation":{"rotation":{"$cframe":{
            "position":[0,0,0],"rotation":[0,0,1,0,1,0,-1,0,0]
        }}}
    }});
    let tick = || {
        let now = std::time::Instant::now();
        crate::rust_host::input::step(&lua, &ctx, now, now)
    };
    tick()?;
    lua.load(r#"
        assert(math.abs(roll:GetState()-math.pi/2)<1e-5)
        assert(pose:GetState().LookVector.X == -1)
        tilt:Recalibrate()
        orientation:Recalibrate()
    "#).exec()?;
    tick()?;
    lua.load(r#"
        assert(roll:GetState()==0)
        assert(math.abs(pair:GetState().X+math.pi/2)<1e-5)
        assert(pose:GetState().LookVector.Z == -1)
    "#).exec()?;
    ctx.borrow_mut().snapshot["client_api"]["sensors"]["GetDeviceGravity"]["position"] =
        json!([0,-1,1]);
    tick()?;
    lua.load(r#"
        assert(math.abs(roll:GetState()+math.pi/2)<1e-5)
        assert(math.abs(pair:GetState().Y+math.pi/4)<1e-5)
    "#).exec()?;
    ctx.borrow_mut().snapshot["client_api"]["sensors"] = json!({
        "GetDeviceGravity":{"position":[0,0,1]},
        "GetDeviceRotation":{"rotation":{"$cframe":{
            "position":[0,0,0],"rotation":[0,-1,0,1,0,0,0,0,1]
        }}}
    });
    tick()?;
    lua.load(r#"
        assert(pair:GetState().X == 0)
        assert(math.abs(pair:GetState().Y+math.pi/2)<1e-5)
        assert(math.abs(pose:GetState().LookVector.X-1)<1e-5)
        orientation:Recalibrate()
    "#).exec()?;
    tick()?;
    lua.load(r#"
        assert(pose:GetState().LookVector.Z == -1)
        assert(pose:GetState().RightVector.Y == 1)
    "#).exec()
}

#[test]
fn bool_action_state_fires_and_reports_typed_value() -> mlua::Result<()> {
    let lua = Lua::new();
    enums::install(&lua)?;
    value_types::install(&lua)?;
    let ctx = fixture();
    world::install(&lua, &ctx)?;
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched)?;
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched)?;
    signals::install(&lua, &ctx)?;
    input_actions::install(&lua, &ctx)?;
    lua.globals().set("act", world::instance(&lua, &ctx, "act")?)?;

    assert!(!lua.load("return act:GetState()").eval::<bool>()?);
    // Roblox (checked with oc-luau): BoolState is not scriptable, so a script's read
    // fails; the state itself is checked through GetState and the world below.
    let hidden = lua.load("return act.BoolState").eval::<bool>().unwrap_err().to_string();
    assert!(hidden.contains("BoolState is not a valid member of InputAction"), "{hidden}");
    lua.load(
            r#"
            act.Pressed:Connect(function() shared_seen = (shared_seen or 0) + 1 end)
        "#,
    )
    .exec()?;
    let state = lua
        .load(
            r#"
            shared_seen = 0
            act:Fire(true)
            return act:GetState(), act:GetState()
        "#,
        )
        .eval::<(bool, bool)>()?;
    assert_eq!(state, (true, true));
    // Signal callbacks run on the scheduler, so the count lands after a step.
    scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_millis(50));
    assert_eq!(lua.load("return shared_seen").eval::<i64>()?, 1);

    let released = lua
        .load("act:Fire(false); return act:GetState()")
        .eval::<bool>()?;
    assert!(!released);
    Ok(())
}

#[test]
fn key_dispatch_matches_keycode_bindings_and_is_idempotent() -> mlua::Result<()> {
    let lua = Lua::new();
    enums::install(&lua)?;
    value_types::install(&lua)?;
    let ctx = fixture();
    world::install(&lua, &ctx)?;
    let sched = Rc::new(RefCell::new(Scheduler::new()));
    scheduler::install(&lua, &sched)?;
    signals::install(&lua, &ctx)?;
    input_actions::install(&lua, &ctx)?;
    lua.globals().set(
        "key",
        crate::rust_host::enums::enum_item(&lua, "KeyCode", "E")?,
    )?;
    world::set_property(&lua, &ctx, "bind", "KeyCode", json!({"$enum":{"type":"KeyCode","name":"E","value":101}}))?;

    let none = |_: &str| false;
    let fired = input_actions::dispatch_key(&ctx, "E", true, false, &|k| k == "E");
    assert_eq!(fired, vec![("act".to_string(), json!(true))]);
    assert_eq!(
        world::get_property(&ctx, "act", "BoolState")?.as_bool(),
        Some(true)
    );
    // Repeat without `repeat` stays a no-op.
    assert!(input_actions::dispatch_key(&ctx, "E", true, false, &|k| k == "E").is_empty());
    assert!(!input_actions::dispatch_key(&ctx, "E", false, false, &none).is_empty());
    assert_eq!(
        world::get_property(&ctx, "act", "BoolState")?.as_bool(),
        Some(false)
    );
    Ok(())
}

#[test]
fn direction2d_composite_binding_sums_held_directions() -> mlua::Result<()> {
    // Roblox's PlayerModule MoveAction: Direction2D with a binding whose
    // Up/Down/Left/Right are W/S/A/D (content PlayerScripts.rbxp).
    let ctx = Rc::new(RefCell::new(
        World::from_snapshot(
            &json!({"version":1,"sequence":0,"services":{},"nodes":[
                {"id":"game","class_name":"DataModel","name":"game"},
                {"id":"ctx","class_name":"InputContext","name":"ctx","parent":"game","properties":{},"server_owned":true},
                {"id":"move","class_name":"InputAction","name":"MoveAction","parent":"ctx","properties":{
                    "Type":{"$enum":{"type":"InputActionType","name":"Direction2D","value":2}}},"server_owned":true},
                {"id":"wasd","class_name":"InputBinding","name":"KeyboardPrimaryBinding","parent":"move","properties":{
                    "Up":{"$enum":{"type":"KeyCode","name":"W","value":119}},
                    "Down":{"$enum":{"type":"KeyCode","name":"S","value":115}},
                    "Left":{"$enum":{"type":"KeyCode","name":"A","value":97}},
                    "Right":{"$enum":{"type":"KeyCode","name":"D","value":100}}},"server_owned":true}
            ]}),
            None,
        )
        .unwrap(),
    ));
    let lua = Lua::new();
    enums::install(&lua)?;
    value_types::install(&lua)?;
    world::install(&lua, &ctx)?;
    signals::install(&lua, &ctx)?;
    input_actions::install(&lua, &ctx)?;
    let fired = input_actions::dispatch_key(&ctx, "W", true, false, &|k| k == "W");
    assert_eq!(fired, vec![("move".to_string(), json!({"$vector2":[0.0, 1.0]}))]);
    let fired = input_actions::dispatch_key(&ctx, "D", true, false, &|k| k == "W" || k == "D");
    let diagonal = 1. / 2_f64.sqrt();
    assert_eq!(fired, vec![("move".to_string(), json!({"$vector2":[diagonal, diagonal]}))]);
    let fired = input_actions::dispatch_key(&ctx, "W", false, false, &|k| k == "D");
    assert_eq!(fired, vec![("move".to_string(), json!({"$vector2":[1.0, 0.0]}))]);
    let fired = input_actions::dispatch_key(&ctx, "D", false, false, &|_| false);
    assert_eq!(fired, vec![("move".to_string(), json!({"$vector2":[0.0, 0.0]}))]);
    // Unrelated keys leave it alone.
    assert!(input_actions::dispatch_key(&ctx, "E", true, false, &|k| k == "E").is_empty());
    Ok(())
}
