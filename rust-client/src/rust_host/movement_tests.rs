use super::{apply_engine_owned_parts, apply_engine_poses, install};
use crate::rust_host::{
    cframe, enums, numeric, signals,
    world::{self, World, WorldRef},
};
use mlua::Lua;
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

#[path = "movement_shared_tests.rs"]
mod shared_tests;

fn fixture() -> WorldRef {
    let snapshot = json!({"version":1,"sequence":10,"local_player":"player",
    "services":{"Workspace":"ws","Players":"players"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{"Gravity":196.2}},
        {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{}},
        {"id":"player","class_name":"Player","name":"LocalPlayer","parent":"players","properties":{"Character":{"$ref":"char"}}},
        {"id":"char","class_name":"Model","name":"Character","parent":"ws","properties":{"PrimaryPart":{"$ref":"root"}}},
        {"id":"hum","class_name":"Humanoid","name":"Humanoid","parent":"char","properties":{"Health":100,"MaxHealth":100}},
        {"id":"root","class_name":"Part","name":"HumanoidRootPart","parent":"char","property_revisions":{"CFrame":10,"Anchored":10,"NetworkOwnerV3":10},"properties":{"Anchored":false,"NetworkOwnerV3":7,"PivotOffset":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}},"CFrame":{"$cframe":{"position":[0,3,0],"rotation":[1,0,0,0,1,0,0,0,1]}},"Position":{"$vector3":[0,3,0]},"AssemblyLinearVelocity":{"$vector3":[0,0,0]},"AssemblyAngularVelocity":{"$vector3":[0,0,0]}}},
        {"id":"part","class_name":"Part","name":"OtherPart","parent":"char","properties":{"Anchored":false,"CFrame":{"$cframe":{"position":[2,3,0],"rotation":[1,0,0,0,1,0,0,0,1]}},"Position":{"$vector3":[2,3,0]}}},
        {"id":"loose","class_name":"Part","name":"Loose","parent":"ws","property_revisions":{"CFrame":11,"Anchored":10,"NetworkOwnerV3":10},"properties":{"Anchored":false,"NetworkOwnerV3":7,"CFrame":{"$cframe":{"position":[30,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}},"Position":{"$vector3":[30,0,0]}}}
    ]});
    Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()))
}

fn runtime() -> (Lua, WorldRef) {
    let lua = Lua::new();
    let world = fixture();
    // Signal handlers run as scheduler threads.
    let sched = std::rc::Rc::new(std::cell::RefCell::new(super::super::scheduler::Scheduler::new()));
    super::super::scheduler::install(&lua, &sched).unwrap();
    signals::install(&lua, &world).unwrap();
    world::install(&lua, &world).unwrap();
    numeric::install(&lua).unwrap();
    enums::install(&lua).unwrap();
    cframe::install(&lua).unwrap();
    install(&lua, &world).unwrap();
    (lua, world)
}

#[test]
fn orientation_prediction_rebases_welded_attachment_and_switches_reference() {
    let (lua, world) = runtime();
    crate::rust_host::geometry::install(&lua, &world).unwrap();
    lua.load(r#"
        local char=game:GetService("Players").LocalPlayer.Character
        char.HumanoidRootPart:Destroy()
        local root=Instance.new("Part",char)
        root.Name="HumanoidRootPart"
        char.PrimaryPart=root
        local side=Instance.new("Part",workspace)
        side.CFrame=CFrame.new(4,0,0)*CFrame.Angles(0,math.pi/2,0)
        local weld=Instance.new("WeldConstraint",root)
        weld.Part0,weld.Part1=root,side
        hold=Instance.new("AlignOrientation",side)
        hold.Attachment0=Instance.new("Attachment",side)
        hold.Attachment0.Position=Vector3.yAxis
        hold.Mode=Enum.OrientationAlignmentMode.OneAttachment
        hold.MaxTorque=75
        hold.MaxAngularVelocity=3
        hold.Responsiveness=20
        local support=Instance.new("Part",workspace)
        support.Anchored=true
        support.AssemblyAngularVelocity=Vector3.yAxis*2
        hold.Attachment1=Instance.new("Attachment",support)
    "#).exec().unwrap();
    for (edit, rate) in [("",0.),("hold.Mode=Enum.OrientationAlignmentMode.TwoAttachment",2.)] {
        lua.load(edit).exec().unwrap();
        super::refresh_movers(&lua,&world).unwrap();
        let w=world.borrow();
        let last=w.effects["movement_intents"].as_array().unwrap().last().unwrap();
        let row=&last["motor_group"][0];
        assert_eq!(row["offset"],json!([4.,1.,0.]));
        assert!((row["attachment"][2].as_f64().unwrap()-1.).abs()<1e-6);
        assert_eq!(row["support"],json!([0.,rate,0.]));
        assert_eq!(row["gain"],10.);
        assert_eq!(row["speed_cap"],3.);
        assert_eq!(row["torque"],75.);
        assert!(row.get("reaction").is_none());
    }
    lua.load("hold.Attachment1.Parent.Anchored=false; hold.ReactionTorqueEnabled=true").exec().unwrap();
    super::refresh_movers(&lua,&world).unwrap();
    let w=world.borrow();
    let last=w.effects["movement_intents"].as_array().unwrap().last().unwrap();
    let reaction=&last["motor_group"][0]["reaction"];
    assert!(reaction[0].is_string(),"{last}");
    assert!(reaction[1][1][1].as_f64().unwrap()>0.);
}

#[test]
fn legacy_motor_intents_rebase_welded_gyro_and_keep_speed_limits() {
    let (lua, world) = runtime();
    crate::rust_host::geometry::install(&lua, &world).unwrap();
    lua.load(r#"
        local char=game:GetService("Players").LocalPlayer.Character
        char.HumanoidRootPart:Destroy()
        local root=Instance.new("Part",char)
        root.Name="HumanoidRootPart"
        char.PrimaryPart=root
        local side=Instance.new("Part",workspace)
        side.CFrame=CFrame.Angles(0,math.pi/2,0)
        local weld=Instance.new("WeldConstraint",root)
        weld.Part0,weld.Part1=root,side
        local gyro=Instance.new("BodyGyro",side)
        gyro.CFrame=side.CFrame
        gyro.P,gyro.D=800,40
        gyro.MaxTorque=Vector3.new(0,math.huge,0)
        local speed=Instance.new("BodyAngularVelocity",root)
        speed.P=1000
        speed.AngularVelocity=Vector3.yAxis*10
        speed.MaxTorque=Vector3.yAxis*60
    "#).exec().unwrap();
    super::refresh_movers(&lua,&world).unwrap();
    let w=world.borrow();
    let last=w.effects["movement_intents"].as_array().unwrap().last().unwrap();
    let rows=last["motor_group"].as_array().unwrap();
    assert_eq!(rows.len(),2);
    assert_eq!(rows[0]["speed"],json!([0.,10.,0.]));
    assert_eq!(rows[0]["limits"],json!([0.,60.,0.]));
    assert_eq!(rows[1]["limits"],json!([0.,null,0.]));
    assert_eq!(rows[1]["damping"],40.);
    for i in 0..9 {
        let expected=if i%4==0 { 1. } else { 0. };
        assert!((rows[1]["rotation"][i].as_f64().unwrap()-expected).abs()<1e-6);
    }
}

#[test]
fn competing_motor_intents_preserve_independent_caps_and_release() {
    let (lua, world) = runtime();
    crate::rust_host::geometry::install(&lua, &world).unwrap();
    lua.load(r#"
        local char=game:GetService("Players").LocalPlayer.Character
        char.HumanoidRootPart:Destroy()
        local root=Instance.new("Part",char)
        root.Name="HumanoidRootPart"
        char.PrimaryPart=root
        local function drive(speed,cap)
            local motor=Instance.new("AngularVelocity",root)
            motor.Attachment0=Instance.new("Attachment",root)
            motor.RelativeTo=Enum.ActuatorRelativeTo.World
            motor.AngularVelocity=Vector3.yAxis*speed
            motor.MaxTorque=cap
            return motor
        end
        first=drive(12,60)
        second=drive(-12,20)
    "#).exec().unwrap();
    for edit in ["","second.Enabled=false"] {
        lua.load(edit).exec().unwrap();
        super::refresh_movers(&lua,&world).unwrap();
        let w=world.borrow();
        let last=w.effects["movement_intents"].as_array().unwrap().last().unwrap();
        if edit.is_empty() {
            let rows=last["motor_group"].as_array().unwrap();
            assert_eq!(rows.len(),2);
            assert!(rows.contains(&json!([[0.,12.,0.],60.])));
            assert!(rows.contains(&json!([[0.,-12.,0.],20.])));
        } else {
            assert!(last["motor_group"].is_null());
            assert_eq!(last["motor_spin"],json!([0.,12.,0.]));
        }
    }
}

#[test]
fn free_reaction_spin_shares_momentum_and_preserves_torque_budget() {
    let (lua, world) = runtime();
    crate::rust_host::geometry::install(&lua, &world).unwrap();
    lua.load(r#"
        local char=game:GetService("Players").LocalPlayer.Character
        char.HumanoidRootPart:Destroy()
        root=Instance.new("Part",char)
        root.Name="HumanoidRootPart"
        char.PrimaryPart=root
        root.Size=Vector3.one*2
        other=Instance.new("Part",workspace)
        other.Size=root.Size
        other.Position=Vector3.xAxis*10
        motor=Instance.new("AngularVelocity",root)
        motor.Attachment0=Instance.new("Attachment",root)
        motor.Attachment1=Instance.new("Attachment",other)
        motor.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
        motor.ReactionTorqueEnabled=true
        motor.AngularVelocity=Vector3.yAxis*6
        motor.MaxTorque=math.huge
    "#).exec().unwrap();
    for (edit, speed) in [("",3.), ("other.AssemblyAngularVelocity=Vector3.yAxis*2",4.),
        ("root.AssemblyAngularVelocity=-Vector3.yAxis*2",3.),
        ("other.Size=Vector3.new(2,4,2); motor.MaxTorque=root.AssemblyMass",14./3.),
        ("other.Anchored=true",8.), ("other.Anchored=false; motor.ReactionTorqueEnabled=false",8.)] {
        lua.load(edit).exec().unwrap();
        super::refresh_movers(&lua, &world).unwrap();
        let w=world.borrow();
        let last=w.effects["movement_intents"].as_array().unwrap().last().unwrap();
        assert!((last["motor_spin"][1].as_f64().unwrap()-speed).abs()<1e-5,"{edit}: {last}");
        if edit.starts_with("other.Size") {
            let row=&last["motor_group"][0];
            assert_eq!(row["relative"],json!([0.,6.,0.]));
            assert_eq!(row["initial"],json!([0.,-2.,0.]));
            let torque=row["torque"].as_f64().unwrap();
            assert!((last["motor_cost"][1][1].as_f64().unwrap()/torque-2./3.).abs()<1e-5);
            assert!((row["reaction"][1][1][1].as_f64().unwrap()/torque-4./3.).abs()<1e-5);
        }
    }
}

#[test]
fn reaction_spin_follows_fixed_support_and_weld_release() {
    let (lua, world) = runtime();
    crate::rust_host::geometry::install(&lua, &world).unwrap();
    lua.load(r#"
        local root=game:GetService("Players").LocalPlayer.Character.HumanoidRootPart
        support=Instance.new("Part",workspace)
        support.Anchored=true
        local wall=Instance.new("Part",workspace)
        wall.Anchored=true
        pin=Instance.new("WeldConstraint",wall)
        pin.Enabled=false
        pin.Part0,pin.Part1=wall,support
        motor=Instance.new("AngularVelocity",root)
        motor.Attachment0=Instance.new("Attachment",root)
        motor.Attachment1=Instance.new("Attachment",support)
        motor.Attachment1.CFrame=CFrame.fromMatrix(Vector3.zero,Vector3.yAxis,-Vector3.xAxis)
        motor.RelativeTo=Enum.ActuatorRelativeTo.Attachment1
        motor.ReactionTorqueEnabled=true
        motor.AngularVelocity=Vector3.xAxis*6
        motor.MaxTorque=math.huge
    "#).exec().unwrap();
    for (edit, speed) in [("",6.), ("support.AssemblyAngularVelocity=Vector3.yAxis*2",8.),
        ("support.AssemblyAngularVelocity=Vector3.zero; support.Anchored=false",0.),
        ("pin.Enabled=true",6.), ("pin:Destroy()",0.), ("motor.ReactionTorqueEnabled=false",6.)] {
        lua.load(edit).exec().unwrap();
        super::refresh_movers(&lua, &world).unwrap();
        let w=world.borrow();
        let last=w.effects["movement_intents"].as_array().unwrap().last().unwrap();
        assert_eq!(last["motor_spin"],json!([0.,speed,0.]),"{edit}: {last}");
    }
}

#[test]
fn finite_motor_cost_tracks_welded_mass_and_torque() {
    let (lua, world) = runtime();
    crate::rust_host::geometry::install(&lua, &world).unwrap();
    lua.load(r#"
        local char=game:GetService("Players").LocalPlayer.Character
        char.HumanoidRootPart:Destroy()
        local root=Instance.new("Part",char)
        root.Name="HumanoidRootPart"
        char.PrimaryPart=root
        root.Size=Vector3.one*2
        root.CFrame=CFrame.Angles(0,math.pi/2,0)
        local mass=root.AssemblyMass
        motor=Instance.new("AngularVelocity",root)
        motor.Attachment0=Instance.new("Attachment",root)
        motor.RelativeTo=Enum.ActuatorRelativeTo.World
        motor.AngularVelocity=Vector3.yAxis*6
        motor.MaxTorque=mass
        local side=Instance.new("Part",workspace)
        side.Size=root.Size
        side.CFrame=root.CFrame*CFrame.new(4,0,0)
        weld=Instance.new("WeldConstraint",root)
        weld.Part0,weld.Part1=root,side
    "#).exec().unwrap();
    for (edit, x, y) in [("",4./3.,28./3.),("motor.MaxTorque*=2",2./3.,14./3.),
        ("weld:Destroy()",1./3.,1./3.)] {
        lua.load(edit).exec().unwrap();
        super::refresh_movers(&lua, &world).unwrap();
        let w=world.borrow();
        let last=w.effects["movement_intents"].as_array().unwrap().last().unwrap();
        assert_eq!(last["motor_spin"],json!([0.,6.,0.]));
        let cost=&last["motor_cost"];
        assert!((cost[0][0].as_f64().unwrap()-x).abs()<1e-5,"{edit}: {cost}");
        assert!((cost[1][1].as_f64().unwrap()-y).abs()<1e-5,"{edit}: {cost}");
    }
}

#[test]
fn local_motor_spin_rebases_welded_mount_into_root_frame() {
    let (lua, world) = runtime();
    crate::rust_host::geometry::install(&lua, &world).unwrap();
    lua.load(r#"
        local char=game:GetService("Players").LocalPlayer.Character
        char.HumanoidRootPart:Destroy()
        local root=Instance.new("Part",char)
        root.Name="HumanoidRootPart"
        char.PrimaryPart=root
        root.CFrame=CFrame.Angles(0,math.pi/2,0)
        local side=Instance.new("Part",workspace)
        side.CFrame=root.CFrame*CFrame.new(3,0,0)*CFrame.Angles(0,math.pi/2,0)
        local weld=Instance.new("WeldConstraint",root)
        weld.Part0,weld.Part1=root,side
        local motor=Instance.new("AngularVelocity",side)
        motor.Attachment0=Instance.new("Attachment",side)
        motor.Attachment0.CFrame=CFrame.Angles(0,0,math.pi/2)
        motor.RelativeTo=Enum.ActuatorRelativeTo.Attachment0
        motor.AngularVelocity=Vector3.yAxis*6
        motor.MaxTorque=12
    "#).exec().unwrap();
    super::refresh_movers(&lua,&world).unwrap();
    let w=world.borrow();
    let last=w.effects["movement_intents"].as_array().unwrap().last().unwrap();
    let row=&last["motor_group"][0];
    assert!((row["local_spin"][2].as_f64().unwrap()-6.).abs()<1e-5,"{last}");
    assert!((last["motor_spin"][0].as_f64().unwrap()-6.).abs()<1e-5);
    assert_eq!(row["torque"],12.);
}

#[test]
fn motor_spin_intent_resolves_attachment_and_torque_limit() {
    let (lua, world) = runtime();
    lua.load(r#"
        local root=game:GetService("Players").LocalPlayer.Character.HumanoidRootPart
        motor=Instance.new("AngularVelocity",root)
        motor.Attachment0=Instance.new("Attachment",root)
        motor.Attachment0.CFrame=CFrame.fromMatrix(Vector3.zero,Vector3.yAxis,-Vector3.xAxis)
        motor.RelativeTo=Enum.ActuatorRelativeTo.Attachment0
        motor.AngularVelocity=Vector3.xAxis*6
        motor.MaxTorque=math.huge
    "#).exec().unwrap();
    for (edit, expected) in [("",json!([0.,6.,0.])),
        ("motor.RelativeTo=Enum.ActuatorRelativeTo.World",json!([6.,0.,0.])),
        ("motor.MaxTorque=5",json!([0.,0.,0.])), ("motor.Enabled=false",json!(null))] {
        lua.load(edit).exec().unwrap();
        super::refresh_movers(&lua, &world).unwrap();
        let w = world.borrow();
        let last = w.effects["movement_intents"].as_array().unwrap().last().unwrap();
        assert_eq!(last["motor_spin"],expected,"{edit}");
    }
}

#[test]
fn tilt_only_motor_is_forwarded_without_claiming_yaw() {
    let (lua, world) = runtime();
    crate::rust_host::geometry::install(&lua, &world).unwrap();
    lua.load(r#"
        local char=game:GetService("Players").LocalPlayer.Character
        char.HumanoidRootPart:Destroy()
        local root=Instance.new("Part",char)
        root.Name="HumanoidRootPart"
        char.PrimaryPart=root
        motor=Instance.new("BodyAngularVelocity",root)
        motor.AngularVelocity=Vector3.zAxis*3
        motor.MaxTorque=Vector3.zAxis*60
        gyro=Instance.new("BodyGyro",root)
        gyro.MaxTorque=Vector3.xAxis*80
    "#).exec().unwrap();
    for (edit,locked,count) in [("",false,2),("gyro.MaxTorque=Vector3.yAxis*30",true,2),
        ("gyro:Destroy()",false,1),("motor:Destroy()",false,0)] {
        lua.load(edit).exec().unwrap();
        super::refresh_movers(&lua,&world).unwrap();
        let w=world.borrow();
        let last=w.effects["movement_intents"].as_array().unwrap().last().unwrap();
        assert_eq!(last["yaw_driven"],locked,"{edit}: {last}");
        assert_eq!(last["motor_group"].as_array().map_or(0,Vec::len),count,"{edit}: {last}");
    }
}

#[test]
fn yaw_drive_prediction_respects_free_twist_and_disabled_motors() {
    let (lua, world) = runtime();
    lua.load(r#"
        local root=game:GetService("Players").LocalPlayer.Character.HumanoidRootPart
        hold=Instance.new("AlignOrientation",root)
        hold.Mode=Enum.OrientationAlignmentMode.OneAttachment
        hold.Attachment0=Instance.new("Attachment",root)
        hold.Attachment0.CFrame=CFrame.fromMatrix(Vector3.zero,Vector3.yAxis,-Vector3.xAxis)
        hold.CFrame=hold.Attachment0.CFrame
    "#).exec().unwrap();
    for (edit, expected) in [("", true), ("hold.AlignType=Enum.AlignType.PrimaryAxisParallel",false),
        ("hold.Attachment0.CFrame=CFrame.identity",true), ("hold.Enabled=false",false),
        ("gyro=Instance.new('BodyGyro',hold.Parent); gyro.MaxTorque=Vector3.yAxis*100",true),
        ("gyro.MaxTorque=Vector3.xAxis*100",false)] {
        lua.load(edit).exec().unwrap();
        super::refresh_movers(&lua, &world).unwrap();
        let w = world.borrow();
        let last = w.effects["movement_intents"].as_array().unwrap().last().unwrap();
        assert_eq!(last["yaw_driven"],expected,"{edit}");
    }
}

#[test]
fn counter_torque_prediction_tracks_reference_and_enabled_state() {
    let (lua, world) = runtime();
    crate::rust_host::geometry::install(&lua, &world).unwrap();
    lua.load(r#"
        local char = game:GetService("Players").LocalPlayer.Character
        char.HumanoidRootPart:Destroy()
        local root = Instance.new("Part",char)
        root.Name = "HumanoidRootPart"
        char.PrimaryPart = root
        local push = Instance.new("BodyThrust",root)
        push.Location = Vector3.xAxis
        push.Force = Vector3.yAxis*root.AssemblyMass*100
        t = Instance.new("Torque",root)
        t.Attachment0 = Instance.new("Attachment",root)
        t.Attachment1 = Instance.new("Attachment",workspace.Loose)
        t.RelativeTo = Enum.ActuatorRelativeTo.Attachment1
        t.Torque = -Vector3.zAxis*push.Force.Y
    "#).exec().unwrap();
    for (edit, expected) in [("",100.), ("t.Enabled=false",0.), ("t.Enabled=true",100.),
        ("t.Attachment1.CFrame=CFrame.Angles(0,math.pi,0)",0.),
        ("t.RelativeTo=Enum.ActuatorRelativeTo.World",100.)] {
        lua.load(edit).exec().unwrap();
        super::refresh_movers(&lua, &world).unwrap();
        let w = world.borrow();
        let last = w.effects.get("movement_intents").and_then(|v| v.as_array()?.last()).expect("missing lift");
        assert!((last["vertical_accel"].as_f64().unwrap()-expected).abs()<1e-4,"{edit}: {last}");
    }
}

#[test]
fn attachment_lift_tracks_welded_center_of_mass() {
    let (lua, world) = runtime();
    crate::rust_host::geometry::install(&lua, &world).unwrap();
    lua.load(r#"
        local char = game:GetService("Players").LocalPlayer.Character
        char.HumanoidRootPart:Destroy()
        local root = Instance.new("Part",char)
        root.Name = "HumanoidRootPart"
        char.PrimaryPart = root
        local side = Instance.new("Part",workspace)
        side.CFrame = root.CFrame + Vector3.xAxis*4
        local weld = Instance.new("WeldConstraint",root)
        weld.Part0,weld.Part1 = root,side
        lift = Instance.new("VectorForce",side)
        socket = Instance.new("Attachment",side)
        socket.Position = Vector3.new(-2,3,0)
        lift.Attachment0 = socket
        lift.Force = Vector3.yAxis*root.AssemblyMass*100
        thrust = Instance.new("BodyThrust")
        thrust.Location = Vector3.new(2,-1,0)
        thrust.Force = Vector3.yAxis*root.AssemblyMass*50
        target = root
    "#).exec().unwrap();
    for (edit, expected) in [("",100.), ("socket.Position=Vector3.zero",0.),
        ("thrust.Parent=target",50.), ("socket.Position=-Vector3.xAxis*2",150.),
        ("thrust.Location=Vector3.zero",100.),
        ("socket.Position=-Vector3.xAxis",150.),
        ("socket.Position=Vector3.new(-1,0,1)",0.),
        ("thrust.Location=Vector3.new(0,0,-2)",150.),
        ("lift.Force+=Vector3.xAxis*30; thrust.Force-=Vector3.xAxis*30",0.),
        ("lift.Force+=Vector3.zAxis*30; thrust.Force-=Vector3.zAxis*30",150.),
        ("thrust.Force+=Vector3.zAxis",0.)] {
        lua.load(edit).exec().unwrap();
        super::refresh_movers(&lua, &world).unwrap();
        let w = world.borrow();
        let last = w.effects.get("movement_intents").and_then(|v| v.as_array()?.last()).expect("missing lift");
        assert!((last["vertical_accel"].as_f64().unwrap()-expected).abs()<1e-4,"{edit}: {last}");
    }
}

#[test]
fn internal_velocity_reference_does_not_mask_drive_or_disable_lift() {
    let (lua, world) = runtime();
    crate::rust_host::geometry::install(&lua, &world).unwrap();
    lua.load(r#"
        local char = game:GetService("Players").LocalPlayer.Character
        char.HumanoidRootPart:Destroy()
        local root = Instance.new("Part",char)
        root.Name = "HumanoidRootPart"
        char.PrimaryPart = root
        local reference = Instance.new("Part",workspace)
        reference.Massless = true
        local a = Instance.new("Attachment",root)
        local b = Instance.new("Attachment",reference)
        local older = Instance.new("LinearVelocity",root)
        older.ForceLimitsEnabled = false
        older.VectorVelocity = Vector3.xAxis*4
        older.Attachment0 = a
        drive = Instance.new("LinearVelocity",root)
        drive.ForceLimitsEnabled = false
        drive.RelativeTo = Enum.ActuatorRelativeTo.Attachment1
        drive.VectorVelocity = Vector3.xAxis*9
        drive.Attachment0,drive.Attachment1 = a,b
        local lift = Instance.new("VectorForce",root)
        lift.ApplyAtCenterOfMass = true
        lift.RelativeTo = Enum.ActuatorRelativeTo.Attachment1
        lift.Attachment0,lift.Attachment1 = a,b
        lift.Force = Vector3.yAxis*root.AssemblyMass*100
        weld = Instance.new("WeldConstraint",root)
        weld.Part0,weld.Part1 = root,reference
    "#).exec().unwrap();
    for (edit, speed) in [("",4.), ("weld.Enabled=false",9.), ("weld.Enabled=true",4.),
        ("drive.RelativeTo=Enum.ActuatorRelativeTo.World",9.)] {
        lua.load(edit).exec().unwrap();
        super::refresh_movers(&lua, &world).unwrap();
        let w = world.borrow();
        let last = w.effects["movement_intents"].as_array().unwrap().last().unwrap();
        assert_eq!(last["velocity"],json!([speed,0.,0.]),"{edit}");
        assert!((last["vertical_accel"].as_f64().unwrap()-100.).abs()<1e-4,"{edit}: {last}");
    }
}

#[test]
fn velocity_prediction_uses_rigid_connections_not_character_parentage() {
    let (lua, world) = runtime();
    crate::rust_host::geometry::install(&lua, &world).unwrap();
    lua.load(r#"
        local char = game:GetService("Players").LocalPlayer.Character
        char.HumanoidRootPart:Destroy()
        local root = Instance.new("Part",char)
        root.Name = "HumanoidRootPart"
        char.PrimaryPart = root
        local part = Instance.new("Part",workspace)
        local drive = Instance.new("BodyVelocity",part)
        drive.MaxForce = Vector3.xAxis * 100
        drive.Velocity = Vector3.xAxis * 4
        local lift = Instance.new("LinearVelocity",workspace)
        lift.Attachment0 = Instance.new("Attachment",part)
        lift.ForceLimitsEnabled = false
        lift.VelocityConstraintMode = Enum.VelocityConstraintMode.Line
        lift.LineDirection = Vector3.yAxis
        lift.LineVelocity = 9
        weld = Instance.new("WeldConstraint",root)
        weld.Part0,weld.Part1 = root,part
        member = part
    "#).exec().unwrap();
    for (edit, expected) in [("",json!([4.,9.,0.])),
        ("member.Parent=weld.Parent.Parent; weld.Enabled=false",json!(null)),
        ("weld.Enabled=true",json!([4.,9.,0.])), ("weld:Destroy()",json!(null))] {
        lua.load(edit).exec().unwrap();
        super::refresh_movers(&lua, &world).unwrap();
        let w = world.borrow();
        let last = w.effects.get("movement_intents").and_then(|v| v.as_array()?.last()).expect("missing velocity");
        assert_eq!(last["velocity"],expected,"{edit}");
    }
}

#[test]
fn welded_lift_tracks_member_rotation_mass_and_disconnect() {
    let (lua, world) = runtime();
    crate::rust_host::geometry::install(&lua, &world).unwrap();
    lua.load(r#"
        local char = game:GetService("Players").LocalPlayer.Character
        char.HumanoidRootPart:Destroy()
        local root = Instance.new("Part",char)
        root.Name = "HumanoidRootPart"
        char.PrimaryPart = root
        root.Size = Vector3.new(2,2,1)
        member = Instance.new("Part", workspace)
        member.Size = root.Size
        member.CFrame = CFrame.Angles(0,0,math.pi/2)
        local base = root.AssemblyMass * 100
        local lift = Instance.new("VectorForce", workspace)
        lift.ApplyAtCenterOfMass = true
        lift.Attachment0 = Instance.new("Attachment",member)
        lift.Force = Vector3.xAxis * base
        local extra = Instance.new("BodyForce",member)
        extra.Force = Vector3.yAxis * base
        weld = Instance.new("WeldConstraint",root)
        weld.Part0,weld.Part1 = root, member
    "#).exec().unwrap();
    for (edit, expected) in [("",100.), ("member.Massless=true",200.),
        ("weld.Enabled=false",0.), ("weld.Enabled=true",200.), ("weld:Destroy()",0.)] {
        lua.load(edit).exec().unwrap();
        super::refresh_movers(&lua, &world).unwrap();
        let w = world.borrow();
        let last = w.effects["movement_intents"].as_array().unwrap().last().expect("missing lift");
        assert!((last["vertical_accel"].as_f64().unwrap()-expected).abs()<1e-4, "{edit}: {last}");
    }
}

#[test]
fn vertical_force_intents_follow_attachment_edits_and_removal() {
    let (lua, world) = runtime();
    crate::rust_host::geometry::install(&lua, &world).unwrap();
    lua.load(r#"
        local char = game:GetService("Players").LocalPlayer.Character
        char.HumanoidRootPart:Destroy()
        local root = Instance.new("Part",char)
        root.Name = "HumanoidRootPart"
        char.PrimaryPart = root
        root.Size = Vector3.new(2,2,1)
        local weight = root.AssemblyMass * 100
        local legacy = Instance.new("BodyForce")
        legacy.Force = Vector3.yAxis * weight
        legacy.Parent = root
        lift = Instance.new("VectorForce")
        lift.ApplyAtCenterOfMass = true
        lift.Attachment0 = Instance.new("Attachment",root)
        lift.Attachment0.CFrame = CFrame.Angles(0,0,math.pi/2)
        lift.Force = Vector3.xAxis * (weight/2)
        lift.Parent = root
    "#).exec().unwrap();
    for (edit, expected) in [("",150.), ("lift.Attachment0.CFrame=CFrame.identity",100.),
        ("lift.Parent.BodyForce:Destroy()",0.)] {
        lua.load(edit).exec().unwrap();
        super::refresh_movers(&lua, &world).unwrap();
        let w = world.borrow();
        let last = w.effects["movement_intents"].as_array().unwrap().last().unwrap();
        assert!(last["velocity"].is_null());
        assert!((last["vertical_accel"].as_f64().unwrap()-expected).abs()<1e-4, "{last}");
    }
}

#[test]
fn humanoid_move_and_move_to_preserve_local_intent_shapes() {
    let (lua, world) = runtime();
    let mutation_cursor = world.borrow().effects["mutations"]
        .as_array()
        .unwrap()
        .len();
    lua.load("local p=game:GetService('Players'):FindFirstChild('LocalPlayer'); local h=p.Character:FindFirstChildOfClass('Humanoid'); h:Move(Vector3.new(1,0,0)); h:MoveTo(Vector3.new(4,0,2))").exec().unwrap();
    let mut intents = world.borrow().effects["movement_intents"]
        .as_array()
        .unwrap()
        .clone();
    // Each Move carries the Humanoid's facing settings for the predictor.
    let facing = intents[0].as_object_mut().unwrap().remove("facing").unwrap();
    assert_eq!(facing["humanoid_id"], "hum");
    assert_eq!(facing["auto_rotate"], true);
    assert!(facing["camera"].is_null());
    assert_eq!(
        intents[0],
        json!({"kind":"Move","instance_id":"hum","vector":[1.,0.,0.],"relative_to_camera":false,"sequence":1,"mutation_cursor":mutation_cursor})
    );
    assert_eq!(
        intents[1],
        json!({"kind":"MoveTo","instance_id":"hum","vector":[4.,0.,2.],"sequence":2,"mutation_cursor":mutation_cursor+2})
    );
}

#[test]
fn move_to_full_queue_keeps_first_rotation_and_sends_latest_pose() {
    let (lua, world) = runtime();
    world.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":12,"actions":[
        {"kind":"set","sequence":12,"id":"loose","fields":{
            "CFrame":{"$cframe":{"position":[7,2,-3]}}
        }}
    ]}), None).unwrap();
    lua.load(r#"
        h=workspace.Character.Humanoid
        h:MoveTo(Vector3.new(7,4,-3), workspace.Loose)
        workspace.Loose.CFrame=CFrame.new(8,2,-3)*CFrame.Angles(math.pi/2,0,0)
    "#).exec().unwrap();
    super::limit_actor_intents(&lua, 0);
    super::flush_move_to_target(&lua, &world).unwrap();
    lua.load("assert((h.WalkToPoint-Vector3.new(0,0,-2)).Magnitude < 1e-5)").exec().unwrap();
    let queue = world.borrow_mut().effects.remove("movement_intents").unwrap();
    assert!(queue.as_array().unwrap().iter().all(|row| row["kind"] != "MoveToTarget"));
    super::limit_actor_intents(&lua, 256);
    lua.load("workspace.Loose.CFrame=CFrame.new(10,2,-3)").exec().unwrap();
    super::flush_move_to_target(&lua, &world).unwrap();
    let updates = world.borrow_mut().effects.remove("movement_intents").unwrap();
    let row = updates.as_array().unwrap().iter().find(|row| row["kind"]=="MoveToTarget").unwrap();
    assert_eq!(row["cframe"]["$cframe"]["position"], json!([10.,2.,-3.]));
    assert!((row["bound_offset"][2].as_f64().unwrap()+2.).abs()<1e-5);
    super::flush_move_to_target(&lua, &world).unwrap();
    assert!(!world.borrow().effects.contains_key("movement_intents"));
}

#[test]
fn move_to_rejects_degenerate_bases_until_a_valid_rotation_arrives() {
    let (lua, world) = runtime();
    for (sequence, rotation) in [
        (12, [0; 9]),
        (13, [1,0,0, 0,2,0, 0,0,1]),
        (14, [1,0,0, 0,0,-1, 0,1,0]),
    ] {
        world.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":sequence,"actions":[
            {"kind":"set","sequence":sequence,"id":"loose","fields":{
                "CFrame":{"$cframe":{"position":[7,2,-3],"rotation":rotation}}
            }}
        ]}), None).unwrap();
        if sequence == 12 {
            lua.load("workspace.Character.Humanoid:MoveTo(Vector3.new(7,4,-3), workspace.Loose)").exec().unwrap();
            let commands = world.borrow_mut().effects.remove("movement_intents").unwrap();
            assert_eq!(commands[0]["vector"], json!([0.,2.,0.]));
            assert_eq!(commands[0]["pending_rotation"], true);
        }
        super::flush_move_to_target(&lua, &world).unwrap();
        let point = world::get_property(&world, "hum", "WalkToPoint").unwrap();
        let expected = if sequence == 14 { [0.,0.,-2.] } else { [0.,2.,0.] };
        assert_eq!(point["$vector3"], json!(expected));
    }
}

#[test]
fn move_to_center_tracks_split_positions_without_a_rotation() {
    let (lua, world) = runtime();
    let update = |sequence: u64, fields: serde_json::Value| {
        world.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":sequence,
            "actions":[{"kind":"set","sequence":sequence,"id":"loose","fields":fields}]
        }), None).unwrap();
    };
    update(12, json!({"CFrame":{"$cframe":{"position":[1,2,3]}}}));
    update(13, json!({"Position":{"$vector3":[7,2,-3]}}));
    lua.load("workspace.Character.Humanoid:MoveTo(workspace.Loose.Position, workspace.Loose)").exec().unwrap();
    super::flush_move_to_target(&lua,&world).unwrap();
    let queue = world.borrow_mut().effects.remove("movement_intents").unwrap();
    assert_eq!(queue[0]["vector"],json!([0.,0.,0.]));
    assert_eq!(queue[1]["use_received"],false);
    assert_eq!(queue[1]["cframe"]["$cframe"]["position"],json!([7.,2.,-3.]));
    update(14, json!({"Position":{"$vector3":[9,2,-3]}}));
    super::flush_move_to_target(&lua,&world).unwrap();
    super::flush_move_to_target(&lua,&world).unwrap();
    let queue = world.borrow_mut().effects.remove("movement_intents").unwrap();
    assert_eq!(queue.as_array().unwrap().len(),1);
    assert_eq!(queue[0]["cframe"]["$cframe"]["position"],json!([9.,2.,-3.]));
    update(15, json!({"CFrame":{"$cframe":{"position":[1,2,3],"rotation":[0,0,0,0,0,0,0,0,0]}}}));
    update(16, json!({"Position":{"$vector3":[10,2,-3]}}));
    super::flush_move_to_target(&lua,&world).unwrap();
    let queue = world.borrow_mut().effects.remove("movement_intents").unwrap();
    assert_eq!(queue[0]["use_received"],false);
    assert!(queue[0]["cframe"].is_null());
}

#[test]
fn move_to_binds_split_target_rotation_once() {
    let (lua, world) = runtime();
    let update = |sequence: u64, fields: serde_json::Value| {
        world.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":sequence,
            "actions":[{"kind":"set","sequence":sequence,"id":"loose","fields":fields}]
        }), None).unwrap();
    };
    update(12, json!({"CFrame":{"$cframe":{"position":[1,2,3]}}}));
    update(13, json!({"Position":{"$vector3":[7,2,-3]}}));
    lua.load("h=workspace.Character.Humanoid; h:MoveTo(Vector3.new(7,4,-3), workspace.Loose)").exec().unwrap();
    super::flush_move_to_target(&lua,&world).unwrap();
    let queue = world.borrow_mut().effects.remove("movement_intents").unwrap();
    assert_eq!(queue[0]["vector"],json!([0.,2.,0.]));
    assert_eq!(queue[0]["pending_rotation"],true);
    assert_eq!(queue[1]["use_received"],false);
    assert!(queue[1]["cframe"].is_null());
    update(14, json!({"Orientation":{"$vector3":[90,0,0]}}));
    super::flush_move_to_target(&lua,&world).unwrap();
    lua.load("assert(h.WalkToPoint == Vector3.new(0,0,-2))").exec().unwrap();
    let updates = world.borrow_mut().effects.remove("movement_intents").unwrap();
    let sample = updates.as_array().unwrap().last().unwrap();
    assert_eq!(sample["use_received"], false);
    assert_eq!(sample["bound_offset"], json!([0.,0.,-2.]));
    assert_eq!(sample["cframe"]["$cframe"]["position"], json!([7.,2.,-3.]));
    update(15, json!({"Rotation":{"$vector3":[0,90,0]}}));
    super::flush_move_to_target(&lua,&world).unwrap();
    update(16, json!({"CFrame":{"$cframe":{"position":[7,2,-3],"rotation_id":2}}}));
    super::flush_move_to_target(&lua,&world).unwrap();
    let updates = world.borrow_mut().effects.remove("movement_intents").unwrap();
    assert_eq!(updates[0]["use_received"], false);
    assert_eq!(updates[1]["use_received"], true);
    update(17, json!({"Rotation":{"$vector3":[0,90,0]}}));
    lua.load(r#"
        assert(h.WalkToPoint == Vector3.new(0,0,-2))
        h:MoveTo(Vector3.new(9,2,-3), workspace.Loose)
        assert(h.WalkToPoint == Vector3.new(0,0,2))
    "#).exec().unwrap();
}

#[test]
fn move_to_streaming_part_keeps_displacement_until_rotation_arrives() {
    let (lua, world) = runtime();
    world.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":12,"actions":[
        {"kind":"set","sequence":12,"id":"loose","fields":{
            "CFrame":{"$cframe":{"position":[7,2,-3]}}
        }}
    ]}), None).unwrap();
    lua.load(r#"
        local h=game:GetService("Players"):FindFirstChild("LocalPlayer").Character.Humanoid
        h:MoveTo(Vector3.new(7,4,-3), workspace.Loose)
        assert(h.WalkToPoint == Vector3.new(0,2,0))
    "#).exec().unwrap();
    let commands = world.borrow_mut().effects.remove("movement_intents").unwrap();
    assert_eq!(commands[0]["vector"], json!([0.,2.,0.]));
    assert_eq!(commands[0]["pending_rotation"], true);
    for (sequence, selector) in [(13, 3), (14, 2)] {
        world.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":sequence,"actions":[
            {"kind":"set","sequence":sequence,"id":"loose","fields":{
                "CFrame":{"$cframe":{"position":[8,2,-3],"rotation_id":selector}}
            }}
        ]}), None).unwrap();
        super::flush_move_to_target(&lua, &world).unwrap();
        lua.load("assert(workspace.Character.Humanoid.WalkToPoint == Vector3.new(0,0,-2))").exec().unwrap();
    }
}

#[test]
fn move_to_streaming_part_center_queues_zero_offset() {
    let (lua, world) = runtime();
    for (sequence, position) in [(12, [7.,2.,-3.]), (13, [7.1,2.2,-3.3])] {
        world.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":sequence,"actions":[
            {"kind":"set","sequence":sequence,"id":"loose","fields":{
                "CFrame":{"$cframe":{"position":position}}
            }}
        ]}), None).unwrap();
        lua.load(r#"
            local h=game:GetService("Players"):FindFirstChild("LocalPlayer").Character.Humanoid
            local part=workspace.Loose
            h:MoveTo(part.Position, part)
            assert(h.WalkToPart == part and h.WalkToPoint == Vector3.zero, tostring(h.WalkToPoint))
        "#).exec().unwrap();
        let commands = world.borrow_mut().effects.remove("movement_intents").unwrap();
        assert_eq!(commands[0]["part_id"], "loose");
        assert_eq!(commands[0]["vector"], json!([0.,0.,0.]));
    }
}

#[test]
fn move_to_part_validates_before_mutating_properties_or_queue() {
    let (lua, world) = runtime();
    lua.load(r#"
        h=game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid
        -- Roblox keeps the world location relative to the part: WalkToPoint is in part space.
        rel=workspace.Loose.CFrame:PointToObjectSpace(Vector3.new(4,0,2))
        h:MoveTo(Vector3.new(4,0,2),workspace.Loose)
        assert(h.WalkToPart==workspace.Loose and (h.WalkToPoint-rel).Magnitude<1e-6)
        local dead=Instance.new('Part');dead:Destroy()
        for _,target in {workspace,dead,{},false,12} do
            assert(not pcall(function() h:MoveTo(Vector3.new(100,0,0),target) end))
        end
        assert(h.WalkToPart==workspace.Loose and (h.WalkToPoint-rel).Magnitude<1e-6)
    "#).exec().unwrap();
    let vector = world.borrow().effects["movement_intents"][0]["vector"].clone();
    let rel: Vec<f64> = lua.load("return {rel.X, rel.Y, rel.Z}").eval::<Vec<f64>>().unwrap();
    for (got, want) in vector.as_array().unwrap().iter().zip(&rel) {
        assert!((got.as_f64().unwrap() - want).abs() < 1e-6, "{vector} vs {rel:?}");
    }
    assert_eq!(world.borrow().effects["movement_intents"].as_array().unwrap().len(), 1);
    assert_eq!(world.borrow().effects["movement_intents"][0]["part_id"], "loose");
    super::limit_actor_intents(&lua, 0);
    lua.load("assert(not pcall(function() h:MoveTo(Vector3.new(5,0,0),nil) end));assert(h.WalkToPart==workspace.Loose and (h.WalkToPoint-rel).Magnitude<1e-6)").exec().unwrap();
    super::limit_actor_intents(&lua, 256);
    lua.load("h:MoveTo(Vector3.new(5,0,0),nil);assert(h.WalkToPart==nil and h.WalkToPoint==Vector3.new(5,0,0))").exec().unwrap();
    assert_eq!(world.borrow().effects["movement_intents"].as_array().unwrap().len(), 2);
}

#[test]
fn move_to_a_rotated_part_walks_to_the_world_location() {
    let (lua, world) = runtime();
    lua.load(r#"
        h=game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid
        workspace.Loose.CFrame=CFrame.new(60,12,58)*CFrame.Angles(0,math.rad(90),0)
        h:MoveTo(Vector3.new(63,12,58),workspace.Loose)
        local back=workspace.Loose.CFrame:PointToWorldSpace(h.WalkToPoint)
        assert((back-Vector3.new(63,12,58)).Magnitude<1e-4, tostring(back))
        assert((h.WalkToPoint-Vector3.new(0,0,3)).Magnitude<1e-4, tostring(h.WalkToPoint))
    "#).exec().unwrap();
    assert_eq!(world.borrow().effects["movement_intents"].as_array().unwrap().len(), 1);
}

#[test]
fn walk_target_setters_validate_and_preflight_only_changed_local_character_values() {
    let (lua, world) = runtime();
    lua.load("h=game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid;h:MoveTo(workspace.Loose.CFrame:PointToWorldSpace(Vector3.new(4,0,2)),workspace.Loose)").exec().unwrap();
    super::limit_actor_intents(&lua, 1);
    lua.load(r#"
        -- MoveTo stored the part-space point; writing the same values back changes nothing
        assert((h.WalkToPoint-Vector3.new(4,0,2)).Magnitude<1e-6)
        h.WalkToPoint=h.WalkToPoint;h.WalkToPart=workspace.Loose
        assert(not pcall(function() h.WalkToPoint=Vector3.new(0/0,0,0) end))
        assert(not pcall(function() h.WalkToPoint=nil end))
        assert(not pcall(function() h.WalkToPart=workspace end))
        assert((h.WalkToPoint-Vector3.new(4,0,2)).Magnitude<1e-6 and h.WalkToPart==workspace.Loose)
        local npc=Instance.new('Humanoid',workspace)
        npc.WalkToPoint=Vector3.new(20,0,0);npc.WalkToPart=workspace.Loose
    "#).exec().unwrap();
    assert_eq!(world.borrow().effects["movement_intents"].as_array().unwrap().len(), 1);
    // A full queue makes room for the write (Roblox never fails it): the
    // older row gives way.
    lua.load("h.WalkToPoint=Vector3.new(5,0,0)").exec().unwrap();
    assert_eq!(world.borrow().effects["movement_intents"].as_array().unwrap().len(), 1);
    assert_eq!(world.borrow().effects["movement_intents"][0]["kind"], "CancelMoveTo");
    world.borrow_mut().effects.remove("movement_intents");
    super::limit_actor_intents(&lua, 256);
    lua.load("h.WalkToPoint=Vector3.new(6,0,0);h.WalkToPart=nil").exec().unwrap();
    let w = world.borrow();
    let commands = w.effects["movement_intents"].as_array().unwrap();
    assert_eq!(commands.len(), 2);
    for (row, key) in commands.iter().zip(["WalkToPoint", "WalkToPart"]) {
        assert_eq!(row["kind"], "CancelMoveTo");
        assert_eq!(row["property"], key);
        assert_eq!(row["player_id"], "player");
        assert_eq!(row["character_id"], "char");
    }
}

#[test]
fn root_cframe_and_part_pivot_preflight_before_local_pose_changes() {
    let (lua, world) = runtime();
    lua.load(r#"
        c=game:GetService('Players'):FindFirstChild('LocalPlayer').Character
        r=c.HumanoidRootPart
        old=r.CFrame
        local weld=Instance.new('WeldConstraint',c);weld.Part0=r;weld.Part1=c.OtherPart
        other=c.OtherPart.CFrame
    "#).exec().unwrap();
    super::limit_actor_intents(&lua, 0);
    lua.load(r#"
        assert(not pcall(function() r.CFrame=CFrame.new(20,30,40) end))
        assert(not pcall(function() r:PivotTo(CFrame.new(20,30,40)) end))
        assert(r.CFrame==old and c.OtherPart.CFrame==other)
        workspace.Loose.CFrame=CFrame.new(30,40,50)
    "#).exec().unwrap();
    assert!(world.borrow().effects.get("movement_intents").is_none_or(|v| v.as_array().unwrap().is_empty()));
    super::limit_actor_intents(&lua, 256);
    lua.load(r#"
        -- Roblox (checked) takes a NaN/infinite CFrame without error; the
        -- root stays put here.
        assert(pcall(function() r.CFrame=CFrame.new(math.huge,0,0) end))
        assert(not pcall(function() r.CFrame=CFrame.new(1e10,0,0) end))
        -- Roblox accepts a zero or mirrored rotation (checked on a live server);
        -- they're covered in model_pivots and the teleport tests.
        assert(r.CFrame==old and c.OtherPart.CFrame==other)
        r.CFrame=CFrame.new(10,3,0)
        assert(c.OtherPart.Position==Vector3.new(12,3,0))
    "#).exec().unwrap();
    let w = world.borrow();
    let commands = w.effects["movement_intents"].as_array().unwrap();
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0]["kind"], "PivotTo");
    assert_eq!(commands[0]["instance_id"], "char");
    assert_eq!(commands[0]["root_id"], "root");
}

#[test]
fn bulk_root_preflight_rejects_the_entire_batch_and_unrelated_moves_need_no_capacity() {
    let (lua, world) = runtime();
    lua.load(r#"
        c=game:GetService('Players'):FindFirstChild('LocalPlayer').Character
        r=c.HumanoidRootPart;p=c.OtherPart;loose=workspace.Loose
        old=r.CFrame;other=p.CFrame;outside=loose.CFrame
        local w=Instance.new('WeldConstraint',c);w.Part0=r;w.Part1=p
    "#).exec().unwrap();
    super::limit_actor_intents(&lua, 0);
    lua.load(r#"
        assert(not pcall(function()
            workspace:BulkMoveTo({loose,p},{CFrame.new(99,0,0),CFrame.new(20,3,0)})
        end))
        assert(r.CFrame==old and p.CFrame==other and loose.CFrame==outside)
        workspace:BulkMoveTo({loose},{CFrame.new(40,0,0)})
        assert(loose.Position==Vector3.new(40,0,0))
    "#).exec().unwrap();
    assert!(world.borrow().effects.get("movement_intents").is_none_or(|v| v.as_array().unwrap().is_empty()));
    super::limit_actor_intents(&lua, 256);
    lua.load(r#"
        assert(not pcall(function()
            workspace:BulkMoveTo({loose,r},{CFrame.new(99,0,0),CFrame.new(1e10,0,0)})
        end))
        assert(r.CFrame==old and p.CFrame==other and loose.Position==Vector3.new(40,0,0))
        workspace:BulkMoveTo({r},{CFrame.new(10,3,0)})
    "#).exec().unwrap();
    assert_eq!(world.borrow().effects["movement_intents"].as_array().unwrap().len(), 1);
    super::limit_actor_intents(&lua, 1);
    lua.load("workspace:BulkMoveTo({r,loose},{r.CFrame,CFrame.new(50,0,0)});assert(loose.Position==Vector3.new(50,0,0))").exec().unwrap();
    assert_eq!(world.borrow().effects["movement_intents"].as_array().unwrap().len(), 1);
}

#[test]
fn full_move_queue_makes_room_for_the_newest_move() {
    // Roblox never fails Humanoid:Move over a send queue: the newer Move
    // replaces the older row, and MoveDirection follows it.
    let (lua, world) = runtime();
    lua.load("h=game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid;h:Move(Vector3.new(0.5,0,0));assert(h.MoveDirection==Vector3.new(1,0,0))").exec().unwrap();
    super::limit_actor_intents(&lua, 1);
    lua.load("h:Move(Vector3.new(-1,0,0));assert(h.MoveDirection==Vector3.new(-1,0,0));assert(not pcall(function()h.MoveDirection=Vector3.zero end))").exec().unwrap();
    let rows = world.borrow().effects["movement_intents"].as_array().unwrap().clone();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["vector"], json!([-1.0, 0.0, 0.0]));
}

#[test]
fn move_to_target_reports_rotation_only_changes_once_per_walk() {
    let (lua, world) = runtime();
    lua.load(r#"
        h=game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid
        t=Instance.new('Part',workspace)
        t.CFrame=CFrame.new(2,3,4)
        h:MoveTo(Vector3.zero,t)
    "#).exec().unwrap();
    let flush = || {
        super::flush_move_to_target(&lua, &world).unwrap();
        world.borrow_mut().effects.remove("movement_intents")
    };
    let first = flush().unwrap();
    assert_eq!(first[1]["kind"], "MoveToTarget");
    assert!(flush().is_none());
    lua.load("t.CFrame=t.CFrame*CFrame.Angles(0,1,0)").exec().unwrap();
    let rotated = flush().unwrap();
    assert_eq!(rotated[0]["cframe"]["$cframe"]["position"], json!([2.,3.,4.]));
    assert_ne!(rotated[0]["cframe"], first[1]["cframe"]);
    assert!(flush().is_none());
    lua.load("h:MoveTo(Vector3.zero,t)").exec().unwrap();
    let restarted = flush().unwrap();
    assert_eq!(restarted[1]["cframe"], rotated[0]["cframe"]);
    assert_ne!(restarted[1]["request_sequence"], rotated[0]["request_sequence"]);
}

#[test]
fn target_observation_waits_for_queue_capacity_and_coalesces_pending_edits() {
    let (lua, world)=runtime();
    lua.load("h=game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid;t=workspace.Loose;h:MoveTo(Vector3.zero,t);t.Position=Vector3.new(40,0,0)").exec().unwrap();
    super::limit_actor_intents(&lua,1);
    super::flush_move_to_target(&lua,&world).unwrap();
    assert_eq!(world.borrow().effects["movement_intents"].as_array().unwrap().len(),1);
    lua.load("t.Position=Vector3.new(50,0,0)").exec().unwrap();
    world.borrow_mut().effects.remove("movement_intents");
    super::flush_move_to_target(&lua,&world).unwrap();
    let commands=world.borrow_mut().effects.remove("movement_intents").unwrap();
    assert_eq!(commands.as_array().unwrap().len(),1);
    assert_eq!(commands[0]["cframe"]["$cframe"]["position"],json!([50.,0.,0.]));
    assert_eq!(commands[0]["request_sequence"],1);
    super::flush_move_to_target(&lua,&world).unwrap();
    assert!(!world.borrow().effects.contains_key("movement_intents"));
    world.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":12,"actions":[
        {"kind":"set","sequence":12,"id":"loose","fields":{"CFrame":{"$cframe":{"position":[30,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}}}
    ]}),None).unwrap();
    lua.load("t.Position=Vector3.new(50,0,0)").exec().unwrap();
    super::flush_move_to_target(&lua,&world).unwrap();
    let refreshed=world.borrow_mut().effects.remove("movement_intents").unwrap();
    assert_eq!(refreshed[0]["received_sequence"],12);
    assert_eq!(refreshed[0]["pose_revision"],12);
    assert_eq!(refreshed[0]["cframe"]["$cframe"]["position"],json!([50.,0.,0.]));
    lua.load("h:Move(Vector3.zero);t.Position=Vector3.new(60,0,0)").exec().unwrap();
    world.borrow_mut().effects.remove("movement_intents");
    super::flush_move_to_target(&lua,&world).unwrap();
    let still_walking = world.borrow_mut().effects.remove("movement_intents").unwrap();
    assert_eq!(still_walking[0]["cframe"]["$cframe"]["position"], json!([60.,0.,0.]));
    assert_eq!(still_walking[0]["request_sequence"], 1);
    lua.load("h:Move(Vector3.new(1,0,0));t.Position=Vector3.new(70,0,0)").exec().unwrap();
    world.borrow_mut().effects.remove("movement_intents");
    super::flush_move_to_target(&lua,&world).unwrap();
    assert!(!world.borrow().effects.contains_key("movement_intents"));
}

#[test]
fn root_alias_queue_failure_preserves_the_part_and_incident_joint_offsets() {
    let (lua, world) = runtime();
    lua.load(r#"
        c=game:GetService('Players'):FindFirstChild('LocalPlayer').Character
        r=c.HumanoidRootPart;p=c.OtherPart
        joint=Instance.new('Motor6D',c);joint.C0=CFrame.new(2,0,0);joint.Part0=r;joint.Part1=p
        old=r.CFrame;other=p.CFrame;offset=joint.C0
    "#).exec().unwrap();
    super::limit_actor_intents(&lua, 0);
    lua.load(r#"
        for _,key in {'Position','Orientation','Rotation'} do
            assert(not pcall(function()r[key]=Vector3.new(20,30,40)end))
            assert(r.CFrame==old and p.CFrame==other and joint.C0==offset)
        end
    "#).exec().unwrap();
    assert!(world.borrow().effects.get("movement_intents").is_none_or(|v| v.as_array().unwrap().is_empty()));
    super::limit_actor_intents(&lua, 256);
    lua.load("r.Position=Vector3.new(10,3,0);assert(p.CFrame==other);assert(((r.CFrame*joint.C0).Position-(p.CFrame*joint.C1).Position).Magnitude<1e-5)").exec().unwrap();
    assert_eq!(world.borrow().effects["movement_intents"].as_array().unwrap().len(), 1);
    super::limit_actor_intents(&lua, 1);
    lua.load("r.Position=r.Position;p.Position=Vector3.new(4,3,0);assert(r.Position==Vector3.new(10,3,0))").exec().unwrap();
    assert_eq!(world.borrow().effects["movement_intents"].as_array().unwrap().len(), 1);
}

#[test]
fn humanoid_state_methods_use_feedback_and_queue_local_state_intents() {
    let (lua, world) = runtime();
    world::set_engine_property(&world, "hum", "__HumanoidStateFeedback", json!(5), None).unwrap();
    lua.load("local h=game:GetService('Players'):FindFirstChild('LocalPlayer').Character:FindFirstChildOfClass('Humanoid'); local state=h:GetState(); assert(state.Name=='Freefall' and state.Value==5); assert(h:GetStateEnabled(Enum.HumanoidStateType.Jumping)); h:ChangeState(Enum.HumanoidStateType.Jumping); h:SetStateEnabled(Enum.HumanoidStateType.Swimming,false); assert(not h:GetStateEnabled(Enum.HumanoidStateType.Swimming))").exec().unwrap();
    let intents = world.borrow().effects["movement_intents"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(intents[0]["kind"], json!("ChangeState"));
    assert_eq!(intents[0]["state_value"], json!(3));
    assert_eq!(intents[1]["kind"], json!("SetStateEnabled"));
    assert_eq!(intents[1]["enabled"], json!(false));
}

#[test]
fn translate_by_and_pivot_to_write_local_descendant_transforms() {
    let (lua, world) = runtime();
    let bootstrap_mutations = world.borrow().effects["mutations"]
        .as_array()
        .unwrap()
        .len();
    lua.load("local m=game:GetService('Players'):FindFirstChild('LocalPlayer').Character; m:TranslateBy(Vector3.new(5,0,-1)); m:PivotTo(CFrame.new(20,0,0))").exec().unwrap();
    let root = world::get_property(&world, "root", "CFrame").unwrap();
    assert_eq!(root["$cframe"]["position"], json!([20., 0., 0.]));
    let part = world::get_property(&world, "part", "CFrame").unwrap();
    assert_eq!(part["$cframe"]["position"], json!([22., 0., 0.]));
    assert_eq!(
        world.borrow().effects["mutations"]
            .as_array()
            .unwrap()
            .len(),
        // 16 pose writes for TranslateBy + PivotTo, plus 4 pivot-fallback
        // property reads recorded by the streaming-model pivot path.
        bootstrap_mutations + 20
    );
}

#[test]
fn gravity_and_anchored_are_local_property_mutations() {
    let (lua, world) = runtime();
    let bootstrap_mutations = world.borrow().effects["mutations"]
        .as_array()
        .unwrap()
        .len();
    lua.load("workspace.Gravity=80; game:GetService('Players'):FindFirstChild('LocalPlayer').Character:FindFirstChild('HumanoidRootPart').Anchored=true").exec().unwrap();
    assert_eq!(
        world::get_property(&world, "ws", "Gravity").unwrap(),
        json!(80.0)
    );
    assert_eq!(
        world::get_property(&world, "root", "Anchored").unwrap(),
        json!(true)
    );
    assert_eq!(
        world.borrow().effects["mutations"]
            .as_array()
            .unwrap()
            .len(),
        bootstrap_mutations + 2
    );
}

#[test]
fn engine_pose_requires_current_character_and_all_writes_validate_before_commit() {
    let world = fixture();
    let frame = json!({"$cframe":{"position":[8.,9.,10.],"rotation":[1.,0.,0.,0.,1.,0.,0.,0.,1.]}});
    let stale = json!({"character_id":"other","root_id":"root","frames":[{"id":"root","cframe":frame.clone()}]});
    assert_eq!(
        apply_engine_poses(&world, &stale).unwrap(),
        json!({"status":"stale_character","frames_applied":0})
    );
    // A part removed since the frame was made (respawn/death races) makes the
    // batch stale instead of ending the session; nothing is committed.
    let missing = json!({"character_id":"char","root_id":"root","frames":[{"id":"root","cframe":frame.clone()},{"id":"missing","cframe":frame.clone()}]});
    assert_eq!(
        apply_engine_poses(&world, &missing).unwrap(),
        json!({"status":"stale_character","frames_applied":0})
    );
    let gone_root = json!({"character_id":"char","root_id":"missing","frames":[{"id":"missing","cframe":frame.clone()}]});
    assert_eq!(
        apply_engine_poses(&world, &gone_root).unwrap(),
        json!({"status":"stale_character","frames_applied":0})
    );
    let malformed = json!({"character_id":"char","root_id":"root","frames":[{"id":"root","cframe":frame.clone()},{"id":"root","cframe":frame.clone()}]});
    assert!(apply_engine_poses(&world, &malformed).is_err());
    assert_eq!(
        world::get_property(&world, "root", "CFrame").unwrap()["$cframe"]["position"],
        json!([0, 3, 0])
    );
}

#[test]
fn owned_part_feedback_rejects_stale_property_revisions() {
    let world = fixture();
    let batch = json!({"scope":7,"source_revision":10,"frames":[{"id":"loose","cframe":{"$cframe":{"position":[8.,9.,10.],"rotation":[1.,0.,0.,0.,1.,0.,0.,0.,1.]}},"linear_velocity":[0.,0.,0.],"angular_velocity":[0.,0.,0.]}]});
    assert_eq!(
        apply_engine_owned_parts(&world, &batch, 7).unwrap(),
        json!({"status":"stale_authority","frames_applied":0})
    );
    assert_eq!(
        world::get_property(&world, "loose", "CFrame").unwrap()["$cframe"]["position"],
        json!([30, 0, 0])
    );
}

#[test]
fn gravity_validation_and_queue_limit_do_not_partially_write_workspace() {
    let (lua, world) = runtime();
    let before = world::get_property(&world, "ws", "Gravity").unwrap();
    // Roblox (checked with oc-luau): a non-numeric string writes 0 with a warning rather
    // than failing, so only out-of-range numbers are checked here.
    lua.load("for _,v in {math.huge,0/0,-1,1000001} do assert(not pcall(function() workspace.Gravity=v end)) end").exec().unwrap();
    assert_eq!(world::get_property(&world, "ws", "Gravity").unwrap(), before);
    super::limit_actor_intents(&lua, 0);
    assert!(!lua.load("return pcall(function() workspace.Gravity=0 end)").eval::<bool>().unwrap());
    assert_eq!(world::get_property(&world, "ws", "Gravity").unwrap(), before);
    assert!(world.borrow().effects.get("movement_intents").is_none());
    super::limit_actor_intents(&lua, 1);
    lua.load("workspace.Gravity=0").exec().unwrap();
    assert_eq!(world.borrow().effects["movement_intents"][0]["kind"], "Gravity");
    assert_eq!(world.borrow().effects["movement_intents"][0]["received_sequence"], 10);
}

#[test]
fn walk_speed_validation_and_queue_capacity_precede_property_mutation() {
    let (lua, world) = runtime();
    let before = world::get_property(&world, "hum", "WalkSpeed").ok();
    // Roblox (checked with oc-luau): a non-numeric string writes 0 with a warning rather
    // than failing, so only out-of-range numbers are checked here.
    lua.load("h=game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid; for _,v in {math.huge,0/0,-1,10001} do assert(not pcall(function() h.WalkSpeed=v end)) end").exec().unwrap();
    assert_eq!(world::get_property(&world, "hum", "WalkSpeed").ok(), before);
    super::limit_actor_intents(&lua, 0);
    assert!(!lua.load("return pcall(function() h.WalkSpeed=24 end)").eval::<bool>().unwrap());
    assert_eq!(world::get_property(&world, "hum", "WalkSpeed").ok(), before);
    assert!(world.borrow().effects.get("movement_intents").is_none());
    super::limit_actor_intents(&lua, 1);
    lua.load("h.WalkSpeed=24").exec().unwrap();
    assert_eq!(world.borrow().effects["movement_intents"][0]["value"], 24.);
    assert_eq!(world.borrow().effects["movement_intents"][0]["received_sequence"], 10);
    world.borrow_mut().effects.remove("movement_intents");
    lua.load("h.Parent=workspace;h.WalkSpeed=12").exec().unwrap();
    assert!(world.borrow().effects.get("movement_intents").is_none());
    assert_eq!(world::get_property(&world, "hum", "WalkSpeed").unwrap(), 12.);
}

#[test]
fn root_velocity_write_is_typed_and_a_full_queue_makes_room() {
    let (lua,world)=runtime();
    // A full queue: the write still succeeds (Roblox never fails it) and the
    // oldest row gives way.
    world.borrow_mut().effects.insert("movement_intents".into(),json!((0..256).map(|_|json!({})).collect::<Vec<_>>()));
    let ok:bool=lua.load("return pcall(function() game:GetService('Players'):FindFirstChild('LocalPlayer').Character.HumanoidRootPart.AssemblyLinearVelocity=Vector3.new(3,4,5) end)").eval().unwrap();
    assert!(ok);
    {
        let w=world.borrow();let rows=w.effects["movement_intents"].as_array().unwrap();
        assert_eq!(rows.len(),256);assert_eq!(rows[255]["kind"],"AssemblyLinearVelocity");
    }
    world.borrow_mut().effects.remove("movement_intents");
    lua.load("game:GetService('Players'):FindFirstChild('LocalPlayer').Character.HumanoidRootPart.AssemblyLinearVelocity=Vector3.new(3,4,5)").exec().unwrap();
    let w=world.borrow();let rows=w.effects["movement_intents"].as_array().unwrap();
    assert_eq!(rows.len(),1);assert_eq!(rows[0]["root_id"],"root");assert_eq!(rows[0]["vector"],json!([3.,4.,5.]));
}
#[test]
fn noncharacter_velocity_edits_do_not_queue_character_movement() {
    let (lua,world)=runtime();
    lua.load("workspace.Loose.AssemblyLinearVelocity=Vector3.new(3,4,5)").exec().unwrap();
    assert!(world.borrow().effects.get("movement_intents").is_none());
    assert_eq!(world::get_property(&world,"loose","AssemblyLinearVelocity").unwrap(),json!({"$vector3":[3.,4.,5.]}));
}

#[test]
fn actor_intent_allowance_rejects_jump_before_property_mutation() {
    let (lua,world)=runtime();
    let before=world::get_property(&world,"hum","Jump").ok();
    super::limit_actor_intents(&lua,0);
    let success:bool=lua.load("return pcall(function() game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid.Jump=true end)").eval().unwrap();
    assert!(!success);assert_eq!(world::get_property(&world,"hum","Jump").ok(),before);
    assert!(world.borrow().effects.get("movement_intents").is_none());
    super::limit_actor_intents(&lua,1);
    lua.load("game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid.Jump=true").exec().unwrap();
    assert_eq!(world.borrow().effects["movement_intents"].as_array().unwrap().len(),1);
}

#[test]
fn tool_lifecycle_signals_local_mouse_cas_and_grip_basis_sync() {
    let (lua, _world) = runtime();
    // Roblox runs event handlers deferred, at the next resumption point, so
    // the script yields once (settle) before checking what its handlers saw.
    let script: mlua::Function = lua.load(
        r#"
        return function()
        local function settle() task.wait() end
        local cas = game:GetService("ContextActionService")
        local lp = game:GetService("Players").LocalPlayer
        local char = lp.Character
        local hum = char.Humanoid

        local tool = Instance.new("Tool")
        tool.Name = "Broadsword"
        -- Default Tool properties
        assert(tool.Enabled == true)
        assert(tool.CanBeDropped == true)
        assert(tool.RequiresHandle == true)
        assert(tool.ManualActivationOnly == false)
        assert(tool.ToolTip == "")
        assert(tool.Grip == CFrame.identity)
        assert(tool.GripPos == Vector3.new(0, 0, 0))
        assert(tool.GripRight == Vector3.new(1, 0, 0))
        assert(tool.GripUp == Vector3.new(0, 1, 0))
        assert(tool.GripForward == Vector3.new(0, 0, -1))

        -- Grip <-> GripPos / GripRight / GripUp / GripForward bidirectional sync
        local rotated = CFrame.new(1.5, -0.5, 2.0) * CFrame.Angles(0, math.pi / 2, 0)
        tool.Grip = rotated
        assert((tool.GripPos - Vector3.new(1.5, -0.5, 2.0)).Magnitude < 1e-5)
        assert((tool.GripRight - rotated.RightVector).Magnitude < 1e-5)
        assert((tool.GripUp - rotated.UpVector).Magnitude < 1e-5)
        assert((tool.GripForward - rotated.LookVector).Magnitude < 1e-5)

        tool.GripPos = Vector3.new(3, 4, 5)
        assert((tool.Grip.Position - Vector3.new(3, 4, 5)).Magnitude < 1e-5)
        tool.GripForward = Vector3.new(1, 0, 0)
        assert((tool.Grip.LookVector - Vector3.new(1, 0, 0)).Magnitude < 1e-5)
        assert((tool.GripRight:Cross(tool.GripUp) + tool.GripForward).Magnitude < 1e-5)

        tool.GripUp = Vector3.new(0, 0, 1)
        assert((tool.Grip.UpVector - Vector3.new(0, 0, 1)).Magnitude < 1e-5)
        tool.GripRight = Vector3.new(0, 1, 0)
        assert((tool.Grip.RightVector - Vector3.new(0, 1, 0)).Magnitude < 1e-5)

        tool.ToolTip = "Slash!"
        assert(tool.ToolTip == "Slash!")

        -- Activate / Deactivate & Enabled gating
        local activated, deactivated = 0, 0
        tool.Activated:Connect(function() activated += 1 end)
        tool.Deactivated:Connect(function() deactivated += 1 end)

        tool:Activate()
        tool:Deactivate()
        settle()
        assert(activated == 0 and deactivated == 0)
        tool.RequiresHandle = false
        tool.Parent = char
        tool:Activate()
        settle()
        assert(activated == 1)
        tool.Enabled = false
        tool:Activate()
        settle()
        assert(activated == 1) -- suppressed while disabled
        tool:Deactivate()
        settle()
        assert(deactivated == 0)
        tool.Enabled = true
        tool:Deactivate()
        tool:Activate()
        settle()
        assert(activated == 2 and deactivated == 1)
        tool.Parent = nil
        settle()

        -- Equipping & Unequipping via EquipTool, UnequipTools, and direct Parent assignment
        local equippedCount, unequippedCount = 0, 0
        local lastMouse = "unset"
        local casEquipped, casUnequipped = {}, {}

        tool.Equipped:Connect(function(mouse)
            equippedCount += 1
            lastMouse = mouse
        end)
        tool.Unequipped:Connect(function()
            unequippedCount += 1
        end)
        cas.LocalToolEquipped:Connect(function(t)
            table.insert(casEquipped, t)
        end)
        cas.LocalToolUnequipped:Connect(function(t)
            table.insert(casUnequipped, t)
        end)

        tool.RequiresHandle = true
        local dummy = Instance.new("Folder",tool)
        dummy.Name = "Handle"
        hum:EquipTool(tool)
        tool:Activate()
        tool.Parent = nil
        settle()
        assert(equippedCount == 0 and unequippedCount == 0)
        assert(#casEquipped == 0 and #casUnequipped == 0 and activated == 2)
        dummy:Destroy()
        local handle = Instance.new("Part",tool)
        handle.Name = "Handle"
        hum:EquipTool(tool)
        assert(tool.Parent == char)
        settle()
        assert(equippedCount == 1 and unequippedCount == 0)
        assert(typeof(lastMouse) == "Instance" and lastMouse.ClassName == "PlayerMouse")
        assert(#casEquipped == 1 and casEquipped[1] == tool and #casUnequipped == 0)
        handle.Name = "Pending"
        tool:Activate()
        settle()
        assert(activated == 2)
        handle.Name = "Handle"
        tool:Activate()
        settle()
        assert(activated == 3)

        hum:UnequipTools()
        assert(tool.Parent == char)
        settle()
        assert(unequippedCount == 0 and #casUnequipped == 0)
        local bag = Instance.new("Backpack", lp)
        hum:UnequipTools()
        assert(tool.Parent == bag)
        settle()
        assert(equippedCount == 1 and unequippedCount == 1)
        assert(#casUnequipped == 1 and casUnequipped[1] == tool)

        -- Direct Parent into NPC character passes nil mouse and does NOT fire LocalToolEquipped
        local npc = Instance.new("Model", workspace)
        local npcHum = Instance.new("Humanoid", npc)
        tool.Parent = npc
        settle()
        assert(equippedCount == 2 and lastMouse == nil)
        assert(#casEquipped == 1)
        npcHum:UnequipTools()
        settle()
        assert(tool.Parent == npc and unequippedCount == 1 and #casUnequipped == 1)
        tool.Parent = nil
        settle()
        assert(unequippedCount == 2 and #casUnequipped == 1)

        -- Direct Parent into LocalPlayer.Character fires both Equipped(mouse) and LocalToolEquipped
        tool.Parent = char
        settle()
        assert(equippedCount == 3 and typeof(lastMouse) == "Instance")
        assert(#casEquipped == 2)
        tool.Parent = workspace
        settle()
        assert(unequippedCount == 3 and #casUnequipped == 2)
        done = true
        end
        "#,
    )
    .eval()
    .unwrap();
    let sched = lua.app_data_ref::<super::super::scheduler::SchedulerRef>().unwrap().clone();
    super::super::scheduler::enqueue(&lua, script, mlua::MultiValue::new()).unwrap();
    for _ in 0..200 {
        let report = super::super::scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_millis(50));
        if lua.globals().get::<bool>("done").unwrap_or(false) {
            break;
        }
        if let Some(error) = report.errors.first() {
            panic!("tool lifecycle script failed: {error}");
        }
    }
    assert!(lua.globals().get::<bool>("done").unwrap_or(false), "tool lifecycle script finished");
}

#[test]
fn attribute_capacity_and_unknown_removals_are_transactional() {
    let (lua, ctx) = runtime();
    lua.load("target = Instance.new('Folder', workspace)").exec().unwrap();
    let id = ctx.borrow().first_child_of_class("ws", "Folder").unwrap();
    let limit = crate::engine_attributes::MAX_ATTRIBUTES;
    {
        let mut w = ctx.borrow_mut();
        let node = w.nodes.get_mut(&id).unwrap();
        node.attributes_known = false;
        for i in 0..limit-1 {
            node.attributes.insert(format!("Key{i}"), json!(i));
        }
    }
    lua.load("target:SetAttribute('Missing', nil)").exec().unwrap();
    let revision = ctx.borrow().nodes[&id].local_revision;
    lua.load(r#"
        target:SetAttribute("Missing", nil)
        assert(not pcall(function() target:SetAttribute("Overflow", 1) end))
        assert(not pcall(function() target:SetAttribute("Overflow", nil) end))
    "#).exec().unwrap();
    {
        let mut w = ctx.borrow_mut();
        let node = w.nodes.get_mut(&id).unwrap();
        assert_eq!(node.local_revision, revision);
        assert_eq!(node.attributes.len(), limit);
        assert_eq!(node.attributes.get("Missing"), Some(&serde_json::Value::Null));
        assert!(node.attributes.get("Overflow").is_none());
        node.attributes_known = true;
    }
    lua.load(r#"
        target:SetAttribute("Key0", 42)
        target:SetAttribute("Overflow", nil)
        target:SetAttribute("Missing", nil)
        target:SetAttribute("Overflow", 9)
        assert(target:GetAttribute("Overflow") == 9 and target:GetAttribute("Key0") == 42)
    "#).exec().unwrap();
    assert_eq!(ctx.borrow().nodes[&id].attributes.len(), limit);
}

#[test]
fn attribute_writes_preserve_unrelated_storage_and_notify_visible_changes() {
    let (lua, ctx) = runtime();
    lua.load(r#"
        target = Instance.new("Folder", workspace)
        target:SetAttribute("Payload", string.rep("a", 8192))
        target:SetAttribute("Counter", 0)
    "#).exec().unwrap();
    let id = ctx.borrow().first_child_of_class("ws", "Folder").unwrap();
    let payload = || ctx.borrow().nodes[&id].attributes.get("Payload").unwrap().as_str().unwrap().as_ptr();
    let before = payload();
    lua.load("target:SetAttribute('Counter', 1)").exec().unwrap();
    assert_eq!(payload(), before, "unrelated payload copied");
    {
        let mut w = ctx.borrow_mut();
        let node = w.nodes.get_mut(&id).unwrap();
        node.attributes.insert("Pose".into(), json!({"$cframe":{"position":[8,0,0],"rotation_id":2}}));
        node.attributes.insert("Offset".into(), json!({"$vector3":[8.00000001,0,0]}));
    }
    lua.load(r#"
        names, poses = {}, 0
        target.AttributeChanged:Connect(function(key) table.insert(names,key) end)
        target:GetAttributeChangedSignal("Pose"):Connect(function() poses+=1 end)
        target:SetAttribute("Pose", CFrame.new(8,0,0))
        target:SetAttribute("Offset", Vector3.new(8,0,0))
        target:SetAttribute("Pose", CFrame.new(9,0,0))
        target:SetAttribute("Offset", nil)
        target:SetAttribute("Offset", nil)
        target:SetAttribute("Counter", 1.00000001)
    "#).exec().unwrap();
    let sched = lua.app_data_ref::<super::super::scheduler::SchedulerRef>().unwrap().clone();
    let report = super::super::scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_secs(1));
    assert!(report.errors.is_empty(), "{report:?}");
    lua.load(r#"
        assert(table.concat(names,",") == "Pose,Offset,Counter", table.concat(names,","))
        assert(poses == 1 and target:GetAttribute("Offset") == nil)
        assert(target:GetAttribute("Pose") == CFrame.new(9,0,0))
    "#).exec().unwrap();
}

#[test]
fn value_objects_notify_only_for_luau_visible_changes() {
    let (lua, ctx) = runtime();
    lua.load(r#"
        cf = Instance.new("CFrameValue", workspace)
        vec = Instance.new("Vector3Value", workspace)
        num = Instance.new("NumberValue", workspace)
    "#).exec().unwrap();
    for (class, raw) in [
        ("CFrameValue", json!({"$cframe":{"position":[8,0,0],"rotation_id":2}})),
        ("Vector3Value", json!({"$vector3":[8.00000001,0,0]})),
        ("NumberValue", json!(8.00000001)),
    ] {
        let id = ctx.borrow().first_child_of_class("ws", class).unwrap();
        world::set_engine_property(&ctx, &id, "Value", raw, None).unwrap();
    }
    lua.load(r#"
        changes, props = {}, {}
        for _, obj in {cf, vec, num} do
            local key = obj.ClassName
            changes[key], props[key] = {}, 0
            obj.Changed:Connect(function(v) table.insert(changes[key], v) end)
            obj:GetPropertyChangedSignal("Value"):Connect(function() props[key]+=1 end)
        end
        cf.Value = CFrame.new(8,0,0)
        vec.Value = Vector3.new(8,0,0)
        num.Value = 8
        cf.Value = CFrame.new(9,0,0)
        vec.Value = Vector3.new(9,0,0)
    "#).exec().unwrap();
    let sched = lua.app_data_ref::<super::super::scheduler::SchedulerRef>().unwrap().clone();
    let report = super::super::scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_secs(1));
    assert!(report.errors.is_empty(), "{report:?}");
    lua.load(r#"
        for key, expected in {CFrameValue=CFrame.new(9,0,0), Vector3Value=Vector3.new(9,0,0), NumberValue=8} do
            assert(#changes[key] == 1 and props[key] == 1, key..":"..#changes[key]..":"..props[key])
            assert(changes[key][1] == expected, key)
        end
    "#).exec().unwrap();
}

#[test]
fn attachment_signals_compare_visible_frames_not_storage() {
    let (lua, ctx) = runtime();
    lua.load(r#"
        body = Instance.new("Part", workspace)
        tip = Instance.new("Bone", body)
    "#).exec().unwrap();
    let id = ctx.borrow().first_child_named("ws", "Part").unwrap();
    let tip = ctx.borrow().first_child_named(&id, "Bone").unwrap();
    for key in ["CFrame", "Transform"] {
        world::set_engine_property(&ctx, &tip, key,
            json!({"$cframe":{"position":[0,1.000000001,0],"rotation_id":2}}), None).unwrap();
    }
    lua.load(r#"
        counts = {CFrame=0, Transform=0, WorldPosition=0, TransformedWorldCFrame=0}
        for k in counts do
            tip:GetPropertyChangedSignal(k):Connect(function() counts[k]+=1 end)
        end
        tip.CFrame = CFrame.new(0,1,0)
        tip.Transform = CFrame.new(0,1,0)
        body.CFrame = CFrame.new(3,0,0)
    "#).exec().unwrap();
    for _ in 0..10 {
        super::refresh_attachments(&lua).unwrap();
    }
    let sched = lua.app_data_ref::<super::super::scheduler::SchedulerRef>().unwrap().clone();
    let pump = || {
        let report = super::super::scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_secs(1));
        assert!(report.errors.is_empty(), "{report:?}");
    };
    pump();
    lua.load(r#"
        assert(counts.CFrame == 0 and counts.Transform == 0, counts.CFrame..":"..counts.Transform)
        assert(counts.WorldPosition == 1 and counts.TransformedWorldCFrame == 1)
        tip.CFrame = CFrame.new(0,2,0)
        tip.Transform = CFrame.new(0,3,0)
    "#).exec().unwrap();
    pump();
    lua.load(r#"
        assert(counts.CFrame == 1 and counts.Transform == 1)
        assert(counts.WorldPosition == 2 and counts.TransformedWorldCFrame == 3)
    "#).exec().unwrap();
}

#[test]
fn attachment_constraints_follow_edits_and_keep_world_order() {
    let (lua, _world) = runtime();
    lua.load(r#"
        local a = Instance.new("Attachment", workspace)
        local b = Instance.new("Bone", workspace)
        assert(#a:GetConstraints() == 0)
        local first = Instance.new("RopeConstraint", workspace)
        local second = Instance.new("RigidConstraint", workspace)
        first.Attachment0, first.Attachment1 = a, a
        second.Attachment1 = a
        first.Enabled = false
        local list = a:GetConstraints()
        assert(#list == 2 and list[1] == first and list[2] == second)
        list[1] = nil
        assert(a:GetConstraints()[1] == first)
        first.Attachment0 = b
        assert(#a:GetConstraints() == 2 and b:GetConstraints()[1] == first)
        first.Attachment1 = nil
        assert(#a:GetConstraints() == 1 and a:GetConstraints()[1] == second)
        local force = Instance.new("VectorForce")
        force.Attachment0 = b
        assert(b:GetConstraints()[2] == force)
        first:Destroy()
        assert(#b:GetConstraints() == 1 and b:GetConstraints()[1] == force)
        second:Destroy()
        assert(#a:GetConstraints() == 0)
    "#).exec().unwrap();
}

#[test]
fn accessory_weld_follows_deep_attachment_chains_on_both_sides() {
    let (lua, _world) = runtime();
    lua.load(r#"
        local char = game:GetService("Players").LocalPlayer.Character
        local head = Instance.new("Part", char)
        head.Name = "Head"
        head.CFrame = CFrame.new(4,5,6)
        local hat = Instance.new("Accessory")
        local handle = Instance.new("Part", hat)
        handle.Name = "Handle"
        local function socket(parent, prefix, delta)
            for i = 1, 270 do
                parent = Instance.new("Attachment", parent)
                parent.Name = prefix..i
                parent.Position = delta
            end
            parent.Name = "CrownPin"
            return parent
        end
        local target = socket(head, "head", Vector3.yAxis/128)
        local pin = socket(handle, "hat", Vector3.xAxis/128)
        char.Humanoid:AddAccessory(hat)
        local weld = assert(handle:FindFirstChild("AccessoryWeld"), "deep weld missing")
        assert(weld.Part0 == handle and weld.Part1 == head)
        assert(weld.C0.Position == Vector3.xAxis*(270/128))
        assert(weld.C1.Position == Vector3.yAxis*(270/128))
        assert((pin.WorldPosition-target.WorldPosition).Magnitude < 1e-4)
    "#).exec().unwrap();
}

#[test]
fn accessory_weld_resolves_nested_bone_and_handle_offsets() {
    let (lua, _world) = runtime();
    lua.load(r#"
        local char=game:GetService("Players").LocalPlayer.Character
        local hum=char.Humanoid
        local head=Instance.new("Part",char)
        head.Name="Head"
        head.CFrame=CFrame.new(4,5,6)*CFrame.Angles(0,0.4,0)
        local skull=Instance.new("Bone",head)
        skull.Name="Skull"
        skull.CFrame=CFrame.new(0,1,0)*CFrame.Angles(0,0,0.5)
        local top=Instance.new("Bone",skull)
        top.Name="Top"
        top.CFrame=CFrame.new(0.5,0,0)
        local socket=Instance.new("Attachment",top)
        socket.Name="CrownSocket"
        socket.Position=Vector3.yAxis
        local hat=Instance.new("Accessory")
        local handle=Instance.new("Part",hat)
        handle.Name="Handle"
        local base=Instance.new("Bone",handle)
        base.Name="HatBase"
        base.CFrame=CFrame.new(0,-0.25,0)*CFrame.Angles(0.1,0,0)
        local pin=Instance.new("Attachment",base)
        pin.Name=socket.Name
        pin.Position=Vector3.xAxis
        hum:AddAccessory(hat)
        local weld=assert(handle:FindFirstChild("AccessoryWeld"),"nested socket missed")
        local function check()
            assert(weld.Part0==handle and weld.Part1==head)
            assert((weld.C0.Position-(base.CFrame*pin.CFrame).Position).Magnitude<1e-5)
            assert((weld.C1.Position-(skull.CFrame*top.CFrame*socket.CFrame).Position).Magnitude<1e-5)
            assert((pin.WorldPosition-socket.WorldPosition).Magnitude<1e-4)
            assert((pin.WorldAxis-socket.WorldAxis).Magnitude<1e-4)
        end
        check()
        skull.Position=Vector3.new(1,2,3)
        hum:AddAccessory(hat)
        assert(handle.AccessoryWeld==weld)
        check()
        local other=Instance.new("Part",char)
        local direct=Instance.new("Attachment",other)
        direct.Name=socket.Name
        hum:AddAccessory(hat)
        assert(weld.Part1==other,"direct socket should win")
        direct:Destroy()
        hum:AddAccessory(hat)
        check()
        socket:Destroy()
        hum:AddAccessory(hat)
        assert(weld.Part1==nil)
    "#).exec().unwrap();
}

#[test]
fn humanoid_accessories_add_get_remove_and_weld_attachment_or_head_fallback() {
    let (lua, _world) = runtime();
    lua.load(
        r#"
        local char = game:GetService("Players").LocalPlayer.Character
        local hum = char.Humanoid
        local head = Instance.new("Part", char)
        head.Name = "Head"
        head.Size = Vector3.new(2, 1, 1)
        head.CFrame = CFrame.new(0, 4.5, 0)
        local headHatAtt = Instance.new("Attachment", head)
        headHatAtt.Name = "HatAttachment"
        headHatAtt.CFrame = CFrame.new(0, 0.6, 0)

        assert(#hum:GetAccessories() == 0)

        -- 1) Accessory with matching Attachment ("HatAttachment")
        local crown = Instance.new("Accessory")
        crown.Name = "Crown"
        local handle = Instance.new("Part", crown)
        handle.Name = "Handle"
        handle.Size = Vector3.new(1, 1, 1)
        local hatAtt = Instance.new("Attachment", handle)
        hatAtt.Name = "HatAttachment"
        hatAtt.CFrame = CFrame.new(0, -0.25, 0)

        hum:AddAccessory(crown)
        assert(crown.Parent == char)
        local weld = handle:FindFirstChild("AccessoryWeld")
        assert(weld ~= nil and weld:IsA("Weld"))
        assert(weld.Part0 == handle and weld.Part1 == head)
        assert((weld.C0.Position - Vector3.new(0, -0.25, 0)).Magnitude < 1e-5)
        assert((weld.C1.Position - Vector3.new(0, 0.6, 0)).Magnitude < 1e-5)
        -- Aligned world CFrame: head (0, 4.5, 0) * C1 (0, 0.6, 0) * C0^-1 (0, +0.25, 0) = (0, 5.35, 0)
        assert((handle.Position - Vector3.new(0, 5.35, 0)).Magnitude < 1e-4)
        assert(table.find(handle:GetConnectedParts(), head) ~= nil)

        -- 2) Legacy Hat without Attachment falls back to Head
        local cap = Instance.new("Hat")
        cap.Name = "Cap"
        local capHandle = Instance.new("Part", cap)
        capHandle.Name = "Handle"
        capHandle.Size = Vector3.new(1, 1, 1)

        hum:AddAccessory(cap)
        assert(cap.Parent == char)
        local capWeld = capHandle:FindFirstChild("AccessoryWeld")
        assert(capWeld ~= nil and capWeld.Part0 == capHandle and capWeld.Part1 == head)

        local list = hum:GetAccessories()
        assert(#list == 2 and list[1] == crown and list[2] == cap)

        -- Reject non-Accoutrement arguments
        assert(not pcall(function() hum:AddAccessory(Instance.new("Part")) end))

        -- RemoveAccessories sets Parent = nil without destroying so accessories can be re-added
        hum:RemoveAccessories()
        assert(#hum:GetAccessories() == 0)
        assert(crown.Parent == nil and cap.Parent == nil)

        hum:AddAccessory(crown)
        assert(#hum:GetAccessories() == 1 and crown.Parent == char)
        "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn basepart_and_model_joints_can_collide_with_and_resize_preserve_fixed_opposite_face() {
    let (lua, world) = runtime();
    world::set_engine_property(
        &world,
        "ws",
        "CollisionGroups",
        json!("Default^0^1\\Ghost^1^2"),
        None,
    )
    .unwrap();
    lua.load(
        r#"
        -- 1) BasePart:Resize across all 6 faces (including rotated part & min-size < 0.05 guard)
        local p = Instance.new("Part", workspace)
        p.Anchored = true
        p.Size = Vector3.new(4, 2, 6)
        p.CFrame = CFrame.new(10, 5, -4) * CFrame.Angles(0, math.rad(90), 0)

        local function faceWorldCenter(part, localDir)
            local half = Vector3.new(
                localDir.X * part.Size.X * 0.5,
                localDir.Y * part.Size.Y * 0.5,
                localDir.Z * part.Size.Z * 0.5
            )
            return part.CFrame:PointToWorldSpace(half)
        end

        local cases = {
            { face = Enum.NormalId.Right,  opp = Vector3.new(-1, 0, 0), axis = "X", delta = 2.5 },
            { face = Enum.NormalId.Left,   opp = Vector3.new( 1, 0, 0), axis = "X", delta = -1.5 },
            { face = Enum.NormalId.Top,    opp = Vector3.new( 0,-1, 0), axis = "Y", delta = 3.0 },
            { face = Enum.NormalId.Bottom, opp = Vector3.new( 0, 1, 0), axis = "Y", delta = -4.95 }, -- 5.0 -> 0.05
            { face = Enum.NormalId.Back,   opp = Vector3.new( 0, 0,-1), axis = "Z", delta = 1.0 },
            { face = Enum.NormalId.Front,  opp = Vector3.new( 0, 0, 1), axis = "Z", delta = -2.0 },
        }
        for _, c in ipairs(cases) do
            local fixedBefore = faceWorldCenter(p, c.opp)
            local prevSize = p.Size[c.axis]
            assert(p:Resize(c.face, c.delta) == true)
            assert(math.abs(p.Size[c.axis] - (prevSize + c.delta)) < 1e-4)
            local fixedAfter = faceWorldCenter(p, c.opp)
            assert((fixedAfter - fixedBefore).Magnitude < 1e-4)
        end

        -- Shrinking below 0.05 returns false without mutating Size or CFrame
        local snapSize = p.Size
        local snapCF = p.CFrame
        assert(p:Resize(Enum.NormalId.Bottom, -0.01) == false)
        assert(p.Size == snapSize and p.CFrame == snapCF)

        -- 2) GetJoints, BreakJoints, and CanCollideWith
        local m = Instance.new("Model", workspace)
        local a = Instance.new("Part", m)
        local b = Instance.new("Part", m)
        local c = Instance.new("Part", m)
        local w = Instance.new("Weld", a); w.Part0 = a; w.Part1 = b
        local m6d = Instance.new("Motor6D", b); m6d.Part0 = b; m6d.Part1 = c
        local wc = Instance.new("WeldConstraint", m); wc.Part0 = a; wc.Part1 = c
        local ncc = Instance.new("NoCollisionConstraint", m); ncc.Part0 = a; ncc.Part1 = b

        assert(#a:GetJoints() == 3)
        assert(a:CanCollideWith(b) == false)
        assert(a:CanCollideWith(c) == true)
        c.CollisionGroup = "Ghost"
        assert(a:CanCollideWith(c) == false)
        c.CollisionGroup = "Default"
        c.CanCollide = false
        assert(a:CanCollideWith(c) == false)
        c.CanCollide = true
        assert(a:CanCollideWith(c) == true)

        a:BreakJoints()
        assert(w.Parent == nil and wc.Parent == nil)
        assert(m6d.Parent == b) -- b-c Motor6D untouched by a:BreakJoints()
        assert(ncc.Parent == m) -- NoCollisionConstraint preserved

        m:BreakJoints()
        assert(m6d.Parent == nil)
        assert(#b:GetConnectedParts(true) == 1)
        "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn local_humanoid_facing_writes_reach_the_predictor() {
    let (lua, world) = runtime();
    lua.load("local h=game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid; h.AutoRotate=false; h.PlatformStand=true; h.AutoRotate=true; h.PlatformStand=false; local o=Instance.new('Humanoid'); o.AutoRotate=false").exec().unwrap();
    let intents = world.borrow().effects["movement_intents"].as_array().unwrap().clone();
    let facing: Vec<_> = intents.iter().filter(|i| i["kind"] == "Facing").collect();
    // Only the local character's Humanoid is forwarded; the stored value still updates.
    assert_eq!(facing.len(), 4);
    for intent in &facing {
        assert_eq!(intent["instance_id"], "hum");
        assert_eq!(intent["player_id"], "player");
        assert_eq!(intent["character_id"], "char");
    }
    let flags: Vec<_> = facing.iter().map(|i| (i["facing"]["auto_rotate"].as_bool().unwrap(),
        i["facing"]["platform_stand"].as_bool().unwrap())).collect();
    assert_eq!(flags, [(false, false), (false, true), (true, true), (true, false)]);
    let stored: bool = lua.load("return game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid.AutoRotate").eval().unwrap();
    assert!(stored);
}

#[test]
fn delayed_physics_feedback_does_not_revive_the_local_character() {
    let (lua, ctx) = runtime();
    super::super::humanoid_health::install(&ctx);
    lua.load(r#"
        h=game:GetService("Players"):FindFirstChild("LocalPlayer").Character:FindFirstChildOfClass("Humanoid")
        h:ChangeState(Enum.HumanoidStateType.Dead)
        assert(h.Health==0 and h:GetState()==Enum.HumanoidStateType.Dead)
    "#).exec().unwrap();
    let before=ctx.borrow().effects["remote_server_events"].clone();
    for feedback in [
        json!({"humanoid_id":"hum","state":{"name":"Running","value":8},"running_speed":12.0}),
        json!({"humanoid_id":"hum","running_speed":22.0}),
    ] {
        super::apply_physics_feedback(&lua,&ctx,&feedback).unwrap();
    }
    lua.load("assert(h:GetState()==Enum.HumanoidStateType.Dead)").exec().unwrap();
    assert_eq!(ctx.borrow().effects["remote_server_events"],before);
    assert!(world::stored_property(&ctx,"hum","__HumanoidRunningFeedback").is_none());
}

#[test]
fn physics_feedback_replicates_state_and_move_direction_and_takeoff_clears_jump() {
    let (lua, world) = runtime();
    lua.load("local h=game:GetService('Players'):FindFirstChild('LocalPlayer').Character:FindFirstChildOfClass('Humanoid'); h.Jump=true").exec().unwrap();
    let feedback = |state: i32, name: &str, sequence: u64| json!({"humanoid_id":"hum","state":{"name":name,"value":state},
        "running_speed":16.0,"move_input":[0.0,0.0,-1.0],"move_sequence":sequence});
    super::apply_physics_feedback(&lua, &world, &feedback(8, "Running", 1)).unwrap();
    super::apply_physics_feedback(&lua, &world, &feedback(3, "Jumping", 2)).unwrap();
    // Roblox clears Jump when the humanoid takes off.
    assert_eq!(world::get_property(&world, "hum", "Jump").unwrap(), json!(false));
    let rows: Vec<serde_json::Value> = world.borrow().effects["remote_server_events"].as_array().unwrap()
        .iter().filter(|r| r.get("property").is_some()).cloned().collect();
    let value = |p: &str| rows.iter().rev().find(|r| r["property"] == p).map(|r| r["value"].clone());
    assert_eq!(value("NetworkHumanoidState"), Some(json!(3)));
    assert_eq!(value("JumpReplicate"), Some(json!(false)));
    assert_eq!(value("MoveDirectionInternal"), Some(json!({"$vector3":[0.0,0.0,-1.0]})));
}

#[test]
fn move_to_reports_its_walking_direction_through_the_per_frame_zero_move() {
    // Roblox: Humanoid.MoveDirection is the MoveTo direction while the MoveTo
    // walks; the default ControlModule's Move(zero) each frame neither cancels
    // the MoveTo nor resets MoveDirection (live NDS 2 Dec 2026: Rove's stayed
    // zero while its MoveTo walked 19 studs, and MoveDirectionInternal zero was
    // what the server relayed).
    let (lua, world) = runtime();
    lua.load("local h=game:GetService('Players'):FindFirstChild('LocalPlayer').Character:FindFirstChildOfClass('Humanoid')
        h:MoveTo(Vector3.new(0, 0, -50)) h:Move(Vector3.zero) h:Move(Vector3.zero)").exec().unwrap();
    let cursor = world.borrow().effects["movement_intents"].as_array().unwrap().last().unwrap()["sequence"].as_u64().unwrap();
    let feedback = |input: [f64; 3], sequence: u64| json!({"humanoid_id":"hum","running_speed":16.0,
        "move_input":input,"move_sequence":sequence});
    // The simulation consumed the MoveTo (and one Move(zero)) and walks it.
    super::apply_physics_feedback(&lua, &world, &feedback([0.0, 0.0, -1.0], cursor - 1)).unwrap();
    let direction = || world::get_property(&world, "hum", "MoveDirection").unwrap();
    assert_eq!(direction(), json!({"$vector3":[0.0,0.0,-1.0]}));
    // Another frame's Move(zero) leaves it walking.
    lua.load("game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid:Move(Vector3.zero)").exec().unwrap();
    assert_eq!(direction(), json!({"$vector3":[0.0,0.0,-1.0]}));
    let sent: Vec<serde_json::Value> = world.borrow().effects["remote_server_events"].as_array().unwrap()
        .iter().filter(|r| r["property"] == "MoveDirectionInternal").cloned().collect();
    assert_eq!(sent.last().unwrap()["value"], json!({"$vector3":[0.0,0.0,-1.0]}));
    // Arrival: the simulation stops and MoveToFinished fires; zero again.
    let mut done = feedback([0.0, 0.0, 0.0], cursor + 1);
    done["move_to_finished"] = json!([{"sequence": cursor - 2, "reached": true}]);
    super::apply_physics_feedback(&lua, &world, &done).unwrap();
    assert_eq!(direction(), json!({"$vector3":[0.0,0.0,0.0]}));
    // Without an active MoveTo a zero Move is the input again.
    lua.load("local h=game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid
        h:Move(Vector3.new(1,0,0)) assert(h.MoveDirection == Vector3.new(1,0,0))
        h:Move(Vector3.zero) assert(h.MoveDirection == Vector3.zero)").exec().unwrap();
}

#[test]
fn local_walk_target_inside_a_preview_is_unavailable_until_it_returns() {
    let (lua, world) = runtime();
    lua.load("h=game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid
        t=workspace.Loose; h:MoveTo(Vector3.zero,t)
        t.Parent=Instance.new('WorldModel',workspace)
        t.Position=Vector3.new(37,0,0)").exec().unwrap();
    super::flush_move_to_target(&lua, &world).unwrap();
    let first = world.borrow_mut().effects.remove("movement_intents").unwrap();
    assert_eq!(first[1]["kind"], "MoveToTarget");
    assert!(first[1]["cframe"].is_null());
    lua.load("t.Parent=workspace").exec().unwrap();
    super::flush_move_to_target(&lua, &world).unwrap();
    let resumed = world.borrow_mut().effects.remove("movement_intents").unwrap();
    assert_eq!(resumed[0]["cframe"]["$cframe"]["position"], json!([37.,0.,0.]));
}

#[test]
fn delayed_arrival_does_not_end_a_newer_walk() {
    let (lua, world) = runtime();
    lua.load("h=game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid
        h:MoveTo(Vector3.new(0,0,-5))
        h:MoveTo(Vector3.new(50,0,0))").exec().unwrap();
    let arrival = json!({"humanoid_id":"hum","move_input":[0.,0.,0.],"move_sequence":1,
        "move_to_finished":[{"sequence":1,"reached":true}]});
    super::apply_physics_feedback(&lua, &world, &arrival).unwrap();
    let walking = json!({"humanoid_id":"hum","move_input":[1.,0.,0.],"move_sequence":2});
    super::apply_physics_feedback(&lua, &world, &walking).unwrap();
    lua.load("h:Move(Vector3.zero); assert(h.MoveDirection == Vector3.xAxis)").exec().unwrap();
    let done = json!({"humanoid_id":"hum","move_input":[0.,0.,0.],"move_sequence":3,
        "move_to_finished":[{"sequence":2,"reached":true}]});
    super::apply_physics_feedback(&lua, &world, &done).unwrap();
    assert!(!super::humanoid_move_observation::walking_to(&world, "hum"));
}

#[test]
fn pivot_cancels_a_moving_part_watch_but_a_new_walk_survives() {
    let (lua, world) = runtime();
    lua.load("h=game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid
        t=workspace.Loose; h:MoveTo(Vector3.zero, t)
        h.Parent:PivotTo(CFrame.new(5,3,0))
        t.Position=Vector3.new(36,0,0)").exec().unwrap();
    let commands = world.borrow_mut().effects.remove("movement_intents").unwrap();
    assert!(commands.as_array().unwrap().iter().any(|c| c["kind"] == "PivotTo"));
    super::flush_move_to_target(&lua, &world).unwrap();
    assert!(!world.borrow().effects.contains_key("movement_intents"));
    assert!(!super::humanoid_move_observation::walking_to(&world, "hum"));
    lua.load("h:MoveTo(Vector3.zero, t); t.Position=Vector3.new(40,0,0)").exec().unwrap();
    super::flush_move_to_target(&lua, &world).unwrap();
    assert_eq!(world.borrow().effects["movement_intents"][1]["kind"], "MoveToTarget");
}

#[test]
fn real_move_input_ends_a_move_to_for_move_direction() {
    let (lua, _world) = runtime();
    lua.load("local h=game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid
        h:MoveTo(Vector3.new(0, 0, -50))
        h:Move(Vector3.new(0, 0, 1)) assert(h.MoveDirection == Vector3.new(0, 0, 1))
        h:Move(Vector3.zero) assert(h.MoveDirection == Vector3.zero)").exec().unwrap();
}

#[test]
fn physics_feedback_publishes_floor_material_only_on_change() {
    let (lua, world) = runtime();
    let sched = Rc::new(RefCell::new(super::super::scheduler::Scheduler::new()));
    super::super::scheduler::install(&lua, &sched).unwrap();
    lua.load(r#"
        h = game:GetService("Players").LocalPlayer.Character.Humanoid
        changes = 0
        h:GetPropertyChangedSignal("FloorMaterial"):Connect(function() changes += 1 end)
    "#).exec().unwrap();
    for (material, name, count) in [(848,"Brick",1),(848,"Brick",1),(1792,"Air",2),(896,"Rock",3)] {
        let frame = json!({"humanoid_id":"hum","floor_material":material});
        super::apply_physics_feedback(&lua,&world,&frame).unwrap();
        super::super::scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
        let observed: (String,i32) = lua.load("return h.FloorMaterial.Name, changes").eval().unwrap();
        assert_eq!(observed,(name.to_owned(),count));
    }
    let bad = json!({"humanoid_id":"hum","floor_material":-1,"running_speed":11});
    assert!(super::apply_physics_feedback(&lua,&world,&bad).is_err());
    assert!(world::stored_property(&world,"hum","__HumanoidRunningFeedback").is_none());
}

#[test]
fn physics_feedback_swimming_and_climbing_speeds_follow_root_motion() {
    let lua = Lua::new();
    let world = fixture();
    let sched = Rc::new(RefCell::new(super::super::scheduler::Scheduler::new()));
    super::super::scheduler::install(&lua, &sched).unwrap();
    signals::install(&lua, &world).unwrap();
    world::install(&lua, &world).unwrap();
    numeric::install(&lua).unwrap();
    enums::install(&lua).unwrap();
    cframe::install(&lua).unwrap();
    install(&lua, &world).unwrap();
    lua.load(r#"
        seen = {}
        local h = game:GetService("Players").LocalPlayer.Character.Humanoid
        h.Swimming:Connect(function(v) table.insert(seen, "swim:" .. v) end)
        h.Climbing:Connect(function(v) table.insert(seen, "climb:" .. v) end)
        h.Running:Connect(function(v) table.insert(seen, "run:" .. v) end)
    "#).exec().unwrap();
    let send = |state, name: &str, x: f64, y: f64| {
        let frame = json!({"humanoid_id":"hum", "state":{"name":name,"value":state},
            "running_speed":x,"motion":{"root_id":"root","linear_velocity":[x,y,0.]}});
        super::apply_physics_feedback(&lua,&world,&frame).unwrap();
        super::super::scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
    };
    send(4,"Swimming",3.,4.);
    send(4,"Swimming",0.,5.);
    send(4,"Swimming",0.,5.0005);
    send(4,"Swimming",0.,0.);
    send(12,"Climbing",3.,-2.);
    send(12,"Climbing",0.,-2.);
    send(12,"Climbing",0.,0.);
    send(4,"Swimming",0.,0.);
    send(8,"Running",0.,0.);
    let events: String = lua.load("return table.concat(seen, ',')").eval().unwrap();
    assert_eq!(events,"swim:5,swim:0,climb:-2,climb:0,swim:0,run:0");
    lua.load("seen = {}").exec().unwrap();
    let mut batch = json!({"humanoid_id":"hum","state":{"name":"Running","value":8},
        "state_transitions":[[1,4,7.5],[2,12,-3.],[3,8]],"running_speed":0.,
        "motion":{"root_id":"root","linear_velocity":[0.,0.,0.]}});
    for _ in 0..2 {
        super::apply_physics_feedback(&lua,&world,&batch).unwrap();
    }
    batch["state_transitions"] = json!([[4,4,-2.]]);
    assert!(super::apply_physics_feedback(&lua,&world,&batch).is_err());
    super::super::scheduler::step(&lua,&sched,std::time::Instant::now(),std::time::Duration::from_secs(1));
    let events: String = lua.load("return table.concat(seen, ',')").eval().unwrap();
    assert_eq!(events,"swim:7.5,climb:-3,run:0");
}

#[test]
fn physics_feedback_applies_every_state_transition_in_order_once() {
    let lua = Lua::new();
    let world = fixture();
    let sched = std::rc::Rc::new(std::cell::RefCell::new(super::super::scheduler::Scheduler::new()));
    super::super::scheduler::install(&lua, &sched).unwrap();
    signals::install(&lua, &world).unwrap();
    world::install(&lua, &world).unwrap();
    numeric::install(&lua).unwrap();
    enums::install(&lua).unwrap();
    cframe::install(&lua).unwrap();
    install(&lua, &world).unwrap();
    let pump = || { super::super::scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_secs(1)); };
    lua.load("_G.seen = {}; local h=game:GetService('Players'):FindFirstChild('LocalPlayer').Character:FindFirstChildOfClass('Humanoid'); \
        h.StateChanged:Connect(function(o, n) table.insert(_G.seen, o.Name .. '>' .. n.Name) end)").exec().unwrap();
    let feedback = |state: i32, name: &str, rows: serde_json::Value| json!({"humanoid_id":"hum","state":{"name":name,"value":state},
        "state_transitions":rows});
    super::apply_physics_feedback(&lua, &world, &feedback(8, "Running", json!([]))).unwrap();
    pump();
    // One coalesced feedback frame passed through Jumping, Freefall, Landed and Running.
    super::apply_physics_feedback(&lua, &world, &feedback(8, "Running", json!([[1,3],[2,5],[3,7],[4,8]]))).unwrap();
    // The next frame repeats the recent log: nothing fires twice.
    super::apply_physics_feedback(&lua, &world, &feedback(8, "Running", json!([[1,3],[2,5],[3,7],[4,8]]))).unwrap();
    pump();
    let seen: Vec<String> = lua.load("return _G.seen").eval::<mlua::Table>().unwrap().sequence_values::<String>().map(|v| v.unwrap()).collect();
    let tail: Vec<&str> = seen.iter().map(String::as_str).skip_while(|s| *s != "Running>Jumping").collect();
    assert_eq!(tail, ["Running>Jumping", "Jumping>Freefall", "Freefall>Landed", "Landed>Running"]);
    let states: Vec<serde_json::Value> = world.borrow().effects["remote_server_events"].as_array().unwrap()
        .iter().filter(|r| r["property"] == "NetworkHumanoidState").map(|r| r["value"].clone()).collect();
    assert_eq!(&states[states.len() - 4..], &[json!(3), json!(5), json!(7), json!(8)]);
}

#[test]
fn a_seated_frame_from_before_the_seat_weld_left_does_not_sit_the_humanoid_again() {
    // A game ejects the player by destroying its SeatWeld: Sit is false and
    // SeatPart nil, but a simulation frame made before the removal reached it
    // still says Seated. The Humanoid stays standing (live WSD gate, 6 Dec
    // 2026: Rove briefly sat again with Seated(true, nil)).
    let lua = Lua::new();
    let world = fixture();
    let sched = std::rc::Rc::new(std::cell::RefCell::new(super::super::scheduler::Scheduler::new()));
    super::super::scheduler::install(&lua, &sched).unwrap();
    signals::install(&lua, &world).unwrap();
    world::install(&lua, &world).unwrap();
    numeric::install(&lua).unwrap();
    enums::install(&lua).unwrap();
    cframe::install(&lua).unwrap();
    install(&lua, &world).unwrap();
    let feedback = |state: i32, name: &str, rows: serde_json::Value| json!({"humanoid_id":"hum","state":{"name":name,"value":state},
        "state_transitions":rows});
    super::apply_physics_feedback(&lua, &world, &feedback(8, "Running", json!([]))).unwrap();
    super::apply_physics_feedback(&lua, &world, &feedback(13, "Seated", json!([[1,13]]))).unwrap();
    let state: String = lua.load("return game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid:GetState().Name").eval().unwrap();
    assert_eq!(state, "Running");
    // Sitting (a script's Sit = true) still sits.
    lua.load("game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid.Sit = true").exec().unwrap();
    super::apply_physics_feedback(&lua, &world, &feedback(13, "Seated", json!([[1,13],[2,13]]))).unwrap();
    let state: String = lua.load("return game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid:GetState().Name").eval().unwrap();
    assert_eq!(state, "Seated");
    // A sitting Humanoid does not climb (a table edge read as a ladder).
    super::apply_physics_feedback(&lua, &world, &feedback(12, "Climbing", json!([[1,13],[2,13],[3,12]]))).unwrap();
    let state: String = lua.load("return game:GetService('Players'):FindFirstChild('LocalPlayer').Character.Humanoid:GetState().Name").eval().unwrap();
    assert_eq!(state, "Seated");
}
