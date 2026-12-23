use super::world::{
    children, emit, get_property, instance, instance_id, register_method, set_property, World,
    WorldRef,
};
use mlua::{Lua, MultiValue, Value};
use serde_json::{json, Value as Json};
use std::{cell::RefCell, rc::Rc};

fn fixture() -> WorldRef {
    let snapshot = json!({"version":1,"sequence":3,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{"Gravity":196.2},"server_owned":true},
        {"id":"p","class_name":"Part","name":"Part","parent":"ws","properties":{"Anchored":false},"server_owned":true}
    ]});
    Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()))
}

#[test]
fn constrained_writes_apply_limits_after_numeric_conversion() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        events = {}
        for _,class in {"IntConstrainedValue","DoubleConstrainedValue"} do
            local v = Instance.new(class)
            local values = {}
            events[class] = values
            v.Changed:Connect(function(n) table.insert(values,n) end)
            v.Value = 20
            assert(v.Value == v.MaxValue, class.." upper "..v.Value)
            v.Value = 30
            v.Value = -20
            assert(v.Value == 0, class.." lower")
            v.MinValue = -5
            v.MaxValue = 10
            v.Value = "3.75"
            assert(v.Value == (class=="IntConstrainedValue" and 4 or 3.75))
            v.MaxValue = 2
            assert(v.Value == 2)
            v.Value = -math.huge
            assert(v.Value == -5)
            v.MinValue = -1
            assert(v.Value == -1)
            local copy = v:Clone()
            copy.Value = 40
            assert(copy.Value == 2 and v.Value == -1)
        end
        local n = Instance.new("NumberValue")
        n.Value = 123.25
        assert(n.Value == 123.25)
    "#).exec()?;
    super::scheduler::step(&lua, &queue, std::time::Instant::now(), std::time::Duration::from_secs(1));
    lua.load(r#"
        assert(table.concat(events.IntConstrainedValue,",")=="10,0,4,2,-5,-1")
        assert(table.concat(events.DoubleConstrainedValue,",")=="1,0,3.75,2,-5,-1")
    "#).exec()
}

#[test]
fn humanoid_rig_connects_only_reachable_parts_and_reuses_joints() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local rig = Instance.new("Model", workspace)
        local h = Instance.new("Humanoid", rig)
        h.RigType = Enum.HumanoidRigType.R15
        h.AutomaticScalingEnabled = false
        assert(not pcall(function() h:BuildRigFromAttachments() end), "no root")
        local function add(class, name, parent)
            local obj = Instance.new(class)
            obj.Name, obj.Parent = name, parent
            return obj
        end
        local root = add("Part", "HumanoidRootPart", rig)
        root.Anchored, root.CFrame = true, CFrame.new(1,5,3) * CFrame.Angles(0,0.3,0)
        local torso = add("Part", "LowerTorso", rig)
        local leg = add("Part", "LeftUpperLeg", rig)
        local isolated = add("Part", "Unattached", rig)
        local a = add("Attachment", "RootRigAttachment", root)
        a.CFrame = CFrame.new(0,1,0) * CFrame.Angles(0.1,0,0)
        local b = add("Attachment", a.Name, torso)
        b.Position = Vector3.new(0,-1,0)
        local c = add("Attachment", "LeftHipRigAttachment", torso)
        c.Position = Vector3.new(-1,0,0)
        local d = add("Attachment", c.Name, leg)
        d.Position = Vector3.new(0,1,0)
        add("Attachment", "NotRigAttachmentExtra", root)
        add("Attachment", "NotRigAttachmentExtra", isolated)
        add("Attachment", "NoRigAttachment", isolated)
        add("Attachment", "NoRigAttachment", add("Part", "Other", rig))
        local colors = add("BodyColors","Body Colors", rig)
        colors.LeftLegColor3 = Color3.fromRGB(32,110,221)
        assert(select('#', h:BuildRigFromAttachments()) == 0)
        assert(torso.Root:IsA("AnimationConstraint") and torso.Root.IsKinematic)
        assert(torso.Root.Attachment0 == a and torso.Root.Attachment1 == b)
        assert(leg.LeftHip.Attachment0 == c and leg.LeftHip.Attachment1 == d)
        assert((a.WorldPosition-b.WorldPosition).Magnitude < 0.0001, "root connects")
        assert((c.WorldPosition-d.WorldPosition).Magnitude < 0.0001, "limb connects")
        assert(leg.Color == colors.LeftLegColor3 and torso.Color == colors.TorsoColor3)
        assert(not isolated:FindFirstChildWhichIsA("Constraint"), "unreachable")
        assert(leg.AssemblyRootPart == root, "assembly follows new links")
        local hip = leg.LeftHip
        h:BuildRigFromAttachments()
        assert(leg.LeftHip == hip and #leg:GetChildren() == 2, "no duplicate")
        d:Destroy()
        d = add("Attachment", c.Name, leg)
        h:BuildRigFromAttachments()
        assert(leg.LeftHip == hip and hip.Attachment1 == d)
    "#).exec()
}

#[test]
fn humanoid_rig_builds_legacy_motors_without_loops() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local rig = Instance.new("Model")
        local h = Instance.new("Humanoid", rig)
        h.RigType = Enum.HumanoidRigType.R6
        local root, body = Instance.new("Part", rig), Instance.new("Part", rig)
        root.Name, body.Name = "HumanoidRootPart", "Torso"
        local function pair(key)
            local first, second = Instance.new("Attachment", root), Instance.new("Attachment", body)
            first.Name, second.Name = key.."RigAttachment", key.."RigAttachment"
            return first, second
        end
        local first, second = pair("Root")
        local x,y = pair("Extra")
        first.Position = Vector3.new(1,2,3)
        second.CFrame = CFrame.Angles(0.1,0.3,0.5)
        h:BuildRigFromAttachments()
        local motor = body.Root
        assert(motor:IsA("Motor6D") and motor.Part0 == root and motor.Part1 == body)
        assert(motor.C0 == first.CFrame and motor.C1 == second.CFrame)
        assert(not body:FindFirstChild("Extra") and not root:FindFirstChildWhichIsA("Motor6D"))
        first.Position = Vector3.new(-4,1,0)
        h:BuildRigFromAttachments()
        assert(body.Root == motor and motor.C0 == first.CFrame)
    "#).exec()
}

#[test]
fn humanoid_rig_scales_from_baseline_and_aligns_scaled_sockets() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local rig = Instance.new("Model", workspace)
        local function add(class, name, parent)
            local obj = Instance.new(class)
            obj.Name, obj.Parent = name, parent
            return obj
        end
        local h = Instance.new("Humanoid", rig)
        h.RigType = Enum.HumanoidRigType.R15
        local root = add("Part", "HumanoidRootPart", rig)
        root.Anchored = true
        local torso, head = add("Part", "UpperTorso", rig), add("Part", "Head", rig)
        torso.Size, head.Size = Vector3.new(2,2,1), Vector3.new(2,1,1)
        local a = add("Attachment", "RootRigAttachment", root)
        local b = add("Attachment", a.Name, torso)
        b.Position = Vector3.new(0,-1,0)
        local x = add("Attachment", "NeckRigAttachment", torso)
        local y = add("Attachment", x.Name, head)
        x.Position, y.Position = Vector3.yAxis, -Vector3.yAxis * 0.5
        local hat = add("Attachment","HatAttachment",head)
        hat.Position = Vector3.yAxis
        local w = add("NumberValue","BodyWidthScale",h)
        local t = add("NumberValue","BodyHeightScale",h)
        local s = add("NumberValue","HeadScale",h)
        w.Value, t.Value, s.Value = 1.5, 2, 0.5
        h:BuildRigFromAttachments()
        assert(torso.Size == Vector3.new(3,4,1) and head.Size == Vector3.new(1,0.5,0.5), "scaled sizes")
        assert(torso.OriginalSize.Value == Vector3.new(2,2,1))
        assert(x.OriginalPosition.Value == Vector3.yAxis and x.Position == Vector3.yAxis*2)
        assert(hat.Position == Vector3.yAxis*0.5 and x.WorldPosition == y.WorldPosition)
        local neck = head.Neck
        h:BuildRigFromAttachments()
        assert(head.Neck == neck and torso.Size == Vector3.new(3,4,1), "rebuild")
        t.Value, w.Value, s.Value = 1, 1, 1
        h:BuildRigFromAttachments()
        assert(torso.Size == Vector3.new(2,2,1) and head.Size == Vector3.new(2,1,1), "restore")
        assert(hat.Position == Vector3.yAxis and x.WorldPosition == y.WorldPosition)
        local proportions = add("NumberValue","BodyProportionScale",h)
        proportions.Value = 1
        h:BuildRigFromAttachments()
        assert(torso.Size == Vector3.new(2,2,1), "classic unaffected")
        local body = add("NumberValue","BodyTypeScale",h)
        body.Value = 1
        h:BuildRigFromAttachments()
        assert(torso.Size.Y > 2 and torso.Size.X < 2 and (x.WorldPosition-y.WorldPosition).Magnitude < 0.0001)
        h.AutomaticScalingEnabled = false
        local size = torso.Size
        w.Value = 2
        h:BuildRigFromAttachments()
        assert(torso.Size == size, "scaling disabled")
    "#).exec()
}

#[test]
fn moving_rig_keeps_root_point_velocity_across_build_scale_and_reset() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        for _,movingBeforeBuild in {false,true} do
            local rig=Instance.new("Model",workspace)
            local h=Instance.new("Humanoid",rig)
            h.RigType=Enum.HumanoidRigType.R15
            local root=Instance.new("Part",rig)
            root.Name,root.RootPriority="HumanoidRootPart",127
            root.CFrame=CFrame.new(3,4,5)*CFrame.Angles(0,0,0.2)
            local torso=Instance.new("Part",rig)
            torso.Name="UpperTorso"
            local a,b=Instance.new("Attachment",root),Instance.new("Attachment",torso)
            a.Name,b.Name="RootRigAttachment","RootRigAttachment"
            b.Position=-Vector3.yAxis
            local height=Instance.new("NumberValue",h)
            height.Name,height.Value="BodyHeightScale",1
            if not movingBeforeBuild then h:BuildRigFromAttachments() end
            local spin=Vector3.new(0,0,3)
            root.AssemblyLinearVelocity=Vector3.new(4,5,6)
            root.AssemblyAngularVelocity=spin
            local point=root.Position
            local speed=root:GetVelocityAtPosition(point)
            local center=root.AssemblyCenterOfMass
            for _,factor in {2,2,0.5,1} do
                height.Value=factor
                h:BuildRigFromAttachments()
                assert(torso.AssemblyRootPart==root)
                if factor==2 then assert((root.AssemblyCenterOfMass-center).Magnitude>0.01) end
                for _,p in {root,torso} do
                    local drift=(p:GetVelocityAtPosition(point)-speed).Magnitude
                    assert(drift<0.001,p.Name.." drift "..drift.." initial "..tostring(movingBeforeBuild))
                    assert((p.AssemblyAngularVelocity-spin).Magnitude<0.001,"spin")
                end
            end
        end
    "#).exec()
}

#[test]
fn scaled_nested_attachment_chains_align_on_first_rebuild_and_reset() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local rig=Instance.new("Model",workspace)
        local h=Instance.new("Humanoid",rig)
        h.RigType=Enum.HumanoidRigType.R15
        local function add(parent,class,name,y)
            local obj=Instance.new(class,parent)
            obj.Name=name
            if y then obj.Position=Vector3.yAxis*y end
            return obj
        end
        local root=add(rig,"Part","HumanoidRootPart")
        root.Anchored=true
        local torso=add(rig,"Part","UpperTorso")
        local head=add(rig,"Part","Head")
        add(root,"Attachment","RootRigAttachment")
        add(torso,"Attachment","RootRigAttachment",-1)
        local base=add(torso,"Attachment","Plate")
        base.CFrame=CFrame.new(0,1,0)*CFrame.Angles(0,0,0.4)
        local a=add(base,"Attachment","NeckRigAttachment",0.25)
        local mount=add(head,"Attachment","Mount",-0.5)
        local b=add(mount,"Attachment",a.Name,-0.1)
        local height=add(h,"NumberValue","BodyHeightScale")
        local scale=add(h,"NumberValue","HeadScale")
        local joint
        for _,factor in {2,2,0.5,1} do
            height.Value,scale.Value=factor,1/factor
            h:BuildRigFromAttachments()
            assert(head:FindFirstChild("Neck"),"missing nested joint")
            assert(not joint or joint==head.Neck)
            joint=head.Neck
            assert(joint.Attachment0==a and joint.Attachment1==b)
            assert(base.Position.Y==factor and mount.Position.Y==-0.5/factor)
            assert((a.WorldPosition-b.WorldPosition).Magnitude<1e-4,"stale socket on scale "..factor)
            assert((a.WorldAxis-b.WorldAxis).Magnitude<1e-4,"socket rotation")
        end
    "#).exec()
}

#[test]
fn incoming_nested_rig_socket_connects_limb_and_descendants() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        for _,kind in {Enum.HumanoidRigType.R15,Enum.HumanoidRigType.R6} do
            local rig=Instance.new("Model",workspace)
            local h=Instance.new("Humanoid",rig)
            h.RigType,h.AutomaticScalingEnabled=kind,false
            local root=Instance.new("Part",rig)
            root.Name,root.Anchored="HumanoidRootPart",true
            root.CFrame=CFrame.new(3,4,5)*CFrame.Angles(0.25,0,0)
            local limb,tip=Instance.new("Part",rig),Instance.new("Part",rig)
            limb.Name,tip.Name="Arm","Hand"
            local a=Instance.new("Attachment",root)
            a.Name,a.Position="ArmRigAttachment",Vector3.xAxis
            local bone=Instance.new("Bone",limb)
            bone.CFrame=CFrame.new(0,2,0)*CFrame.Angles(0,0.5,0)
            bone.Transform=CFrame.new(0,0,1)
            local b=Instance.new("Attachment",bone)
            b.Name,b.Position=a.Name,Vector3.xAxis
            local c,d=Instance.new("Attachment",limb),Instance.new("Attachment",tip)
            c.Name,d.Name="WristRigAttachment","WristRigAttachment"
            c.Position=Vector3.new(0,-2,0)
            h:BuildRigFromAttachments()
            local arm=assert(limb:FindFirstChild("Arm"),"missing nested input "..kind.Name)
            local offset=bone.CFrame*b.CFrame
            if kind==Enum.HumanoidRigType.R15 then
                offset=bone.CFrame*bone.Transform*b.CFrame
                assert(arm.Attachment1==b and arm.Part1==limb)
            else
                assert(arm.Part1==limb and (arm.C1.Position-offset.Position).Magnitude<1e-5)
            end
            local goal=a.WorldCFrame*offset:Inverse()
            assert((limb.Position-goal.Position).Magnitude<1e-4)
            assert((tip.Position-(goal*c.CFrame).Position).Magnitude<1e-4)
            assert(tip.AssemblyRootPart==root)
            h:BuildRigFromAttachments()
            assert(limb.Arm==arm and #limb:GetChildren()==3)
        end
    "#).exec()
}

#[test]
fn rebuild_uses_live_bone_offsets_on_both_ends_of_animation_constraints() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local rig=Instance.new("Model",workspace)
        local h=Instance.new("Humanoid",rig)
        h.RigType,h.AutomaticScalingEnabled=Enum.HumanoidRigType.R15,false
        local root,head=Instance.new("Part",rig),Instance.new("Part",rig)
        root.Name,head.Name="HumanoidRootPart","Head"
        root.CFrame=CFrame.new(1,2,3)*CFrame.Angles(0,0.3,0)
        local base=Instance.new("Bone",root)
        base.CFrame=CFrame.new(0,2,0)
        base.Transform=CFrame.Angles(0,0,0.6)
        local tip=Instance.new("Bone",base)
        tip.CFrame=CFrame.new(0,1,0)
        tip.Transform=CFrame.new(0.25,0,0)
        local a,b=Instance.new("Attachment",tip),Instance.new("Bone",head)
        a.Name,b.Name="NeckRigAttachment","NeckRigAttachment"
        a.CFrame=CFrame.new(0,0.5,0)
        b.CFrame=CFrame.new(0,-0.5,0)
        b.Transform=CFrame.Angles(0.2,0,0)
        local function check()
            h:BuildRigFromAttachments()
            local target=tip.TransformedWorldCFrame*a.CFrame*head.Neck.Transform
            local actual=head.CFrame*b.CFrame*b.Transform
            assert((target.Position-actual.Position).Magnitude<1e-4,"animated socket position")
            assert((target.UpVector-actual.UpVector).Magnitude<1e-4,"animated socket rotation")
        end
        check()
        local neck=head.Neck
        neck.Transform=CFrame.Angles(0.4,0,0)
        base.Transform=CFrame.new(1,0,0)
        tip.Transform=CFrame.Angles(0,0.3,0)
        b.Transform=CFrame.new(0.2,0.1,0)
        check()
        assert(head.Neck==neck and b.CFrame==CFrame.new(0,-0.5,0))
    "#).exec()
}

#[test]
fn humanoid_rig_respects_opt_out_and_extended_skeletons() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local rig = Instance.new("Model", workspace)
        local h = Instance.new("Humanoid", rig)
        h.RigType, h.AutomaticScalingEnabled = Enum.HumanoidRigType.R15, false
        local root, head = Instance.new("Part", rig), Instance.new("Part", rig)
        root.Name, head.Name = "HumanoidRootPart", "Head"
        local a,b = Instance.new("Attachment", root), Instance.new("Attachment", head)
        a.Name, b.Name = "NeckRigAttachment", "NeckRigAttachment"
        local bone = Instance.new("Bone", root)
        bone.CFrame = CFrame.new(1,3,1)
        local socket = Instance.new("Attachment", bone)
        socket.Name, socket.Position = a.Name, Vector3.yAxis
        h:BuildRigFromAttachments()
        assert(head.Neck:IsA("AnimationConstraint") and head.Neck.Attachment0 == socket)
        assert(head.Position == Vector3.new(1,4,1))
        bone.Transform = CFrame.new(2,0,0)
        head.Neck:Destroy()
    "#).exec()?;
    let starter = super::world::ensure_client_service(&lua, &world, "StarterPlayer")?;
    let starter = instance_id(&starter).unwrap();
    set_property(&lua, &world, &starter, "AvatarJointUpgrade", json!({"$enum":{"type":"RolloutState","value":1}}))?;
    lua.load(r#"
        local rig = workspace.Model
        rig.Humanoid:BuildRigFromAttachments()
        local m = rig.Head.Neck
        assert(m:IsA("Motor6D") and m.C0.Position == Vector3.new(1,4,1))
    "#).exec()
}

#[test]
fn humanoid_rig_replace_relinks_neighbors_scales_and_rejects_invalid_swaps() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local rig = Instance.new("Model", workspace)
        local function add(class, name, parent)
            local obj = Instance.new(class)
            obj.Name, obj.Parent = name, parent
            return obj
        end
        local h = Instance.new("Humanoid", rig)
        local root = add("Part", "HumanoidRootPart", rig)
        local old = add("Part", "UpperTorso", rig)
        local head = add("Part", "Head", rig)
        add("Attachment","RootRigAttachment",root)
        add("Attachment","RootRigAttachment",old)
        add("Attachment","NeckRigAttachment",old)
        add("Attachment","NeckRigAttachment",head)
        local next = add("MeshPart", "UpperTorso")
        local a = add("Attachment","RootRigAttachment",next)
        local b = add("Attachment","NeckRigAttachment",next)
        next.Size, b.Position = Vector3.new(2,3,1), Vector3.yAxis
        local kind = Enum.BodyPartR15.UpperTorso
        h.RigType = Enum.HumanoidRigType.R6
        assert(not h:ReplaceBodyPartR15(kind,next))
        h.RigType = Enum.HumanoidRigType.R15
        add("NumberValue","BodyHeightScale",h).Value = 2
        h:BuildRigFromAttachments()
        local neck = head.Neck
        assert(not h:ReplaceBodyPartR15(Enum.BodyPartR15.Unknown,next))
        assert(not h:ReplaceBodyPartR15(Enum.BodyPartR15.Head,next))
        local missing = add("Part","LeftHand")
        assert(not h:ReplaceBodyPartR15(Enum.BodyPartR15.LeftHand,missing))
        assert(not pcall(function() h:ReplaceBodyPartR15(kind,rig) end))
        assert(not pcall(function() h:ReplaceBodyPartR15(Enum.Limb.Head,next) end))
        local bad = add("Vector3Value","OriginalSize",next)
        bad.Value = Vector3.new(-4,1,1)
        assert(not pcall(function() h:ReplaceBodyPartR15(kind,next) end), "reject invalid size")
        assert(next.Parent == nil and old.Parent == rig and head.Neck == neck, "no partial change")
        bad:Destroy()
        rig.PrimaryPart = old
        assert(h:ReplaceBodyPartR15(kind,next))
        assert(old.Parent == nil and rig.UpperTorso == next and rig.PrimaryPart == next)
        assert(h:GetBodyPartR15(next) == kind and h:GetBodyPartR15(old) == Enum.BodyPartR15.Unknown)
        assert(next.Size == Vector3.new(2,6,1) and next.Root.Attachment1 == a)
        assert(head.Neck == neck and head.Neck.Attachment0 == b and head.Position == Vector3.yAxis*2)
        assert(h:ReplaceBodyPartR15(kind,next), "already installed")
        local clone = next:Clone()
        assert(h:ReplaceBodyPartR15(kind,clone) and clone.Size == next.Size)
        assert(head.Neck.Attachment0.Parent == clone and clone.Root.Part0 == root)
    "#).exec()
}

#[test]
fn animated_torso_swap_keeps_pose_and_retargets_generated_neck() -> mlua::Result<()> {
    for (before, after) in [(1,1), (2,2), (1,2), (2,1)] {
        let lua = Lua::new();
        let world = fixture();
        super::install_bindings(&lua, &world)?;
        let starter = super::world::ensure_client_service(&lua, &world, "StarterPlayer")?;
        let id = instance_id(&starter).unwrap();
        let rollout = |v: i32| set_property(&lua, &world, &id, "AvatarJointUpgrade",
            json!({"$enum":{"type":"RolloutState","value":v}}));
        rollout(before)?;
        lua.load(r#"
            rig=Instance.new("Model",workspace)
            h=Instance.new("Humanoid",rig)
            h.RigType,h.AutomaticScalingEnabled=Enum.HumanoidRigType.R15,false
            function part(name,parent,...)
                local p=Instance.new("Part",parent)
                p.Name=name
                for _,socket in {...} do
                    Instance.new("Attachment",p).Name=socket.."RigAttachment"
                end
                return p
            end
            root=part("HumanoidRootPart",rig,"Root")
            torso=part("UpperTorso",rig,"Root","Neck")
            head=part("Head",rig,"Neck")
            h:BuildRigFromAttachments()
            torso.Root.Transform=CFrame.new(0,1,0)*CFrame.Angles(0,0.5,0)
            head.Neck.Transform=CFrame.new(0,2,0)
            h:BuildRigFromAttachments()
            pose,headPose=torso.CFrame,head.CFrame
            oldNeck=head.Neck
            root.AssemblyLinearVelocity=Vector3.new(5,-2,3)
            root.AssemblyAngularVelocity=Vector3.new(0,0,2)
            originVelocity=root:GetVelocityAtPosition(Vector3.zero)
        "#).exec()?;
        rollout(after)?;
        lua.globals().set("expected", if after==1 {"Motor6D"} else {"AnimationConstraint"})?;
        lua.load(r#"
            local next=part("UpperTorso",nil,"Root","Neck")
            next.Size=torso.Size*1.5
            local beforeCenter=root.AssemblyCenterOfMass
            assert(h:ReplaceBodyPartR15(Enum.BodyPartR15.UpperTorso,next))
            assert((root.AssemblyCenterOfMass-beforeCenter).Magnitude>0.01,"center unchanged")
            assert(next.Root.Transform==torso.Root.Transform,"torso transform lost")
            assert(next.CFrame==pose and head.CFrame==headPose,"pose changed")
            assert(head.Neck.ClassName==expected and head.Neck.Part0==next,"neck still points to old torso")
            assert(head.Neck.Transform==CFrame.new(0,2,0))
            assert(oldNeck==head.Neck or oldNeck.Parent==nil)
            assert(h.Health>0 and torso.Parent==nil and torso.Root.Parent==torso)
            for _,p in {root,next,head} do
                assert((p.AssemblyAngularVelocity-Vector3.new(0,0,2)).Magnitude<0.001,
                    p.Name.." spin "..tostring(p.AssemblyAngularVelocity))
                assert((p:GetVelocityAtPosition(Vector3.zero)-originVelocity).Magnitude<0.001,
                    p.Name.." drift "..tostring(p:GetVelocityAtPosition(Vector3.zero)))
            end
        "#).exec()?;
    }
    Ok(())
}

#[test]
fn humanoid_rig_binds_named_joint_once_and_replaces_a_root() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local m = Instance.new("Model", workspace)
        local h = Instance.new("Humanoid", m)
        h.RigType, h.AutomaticScalingEnabled = Enum.HumanoidRigType.R15, false
        local r, p = Instance.new("Part", m), Instance.new("Part", m)
        r.Name, p.Name = "HumanoidRootPart", "LowerTorso"
        r.CFrame = CFrame.new(3,4,5)
        local a,b = Instance.new("Attachment",r), Instance.new("Attachment",p)
        a.Name, b.Name = "RootRigAttachment", "RootRigAttachment"
        Instance.new("Folder",p).Name = "Root"
        h:BuildRigFromAttachments()
        local j = p:FindFirstChildOfClass("AnimationConstraint")
        assert(j and j.Part0 == r and j.Part1 == p)
        h:BuildRigFromAttachments()
        local n = r:Clone()
        n.CFrame = CFrame.identity
        assert(h:ReplaceBodyPartR15(Enum.BodyPartR15.RootPart,n))
        assert(h.RootPart == n and n.Position == Vector3.new(3,4,5))
        -- The deprecated Torso is RootPart (legacy camera scripts read it).
        assert(h.Torso == n, tostring(h.Torso))
        assert(j.Part0 == n and #p:GetChildren() == 3)
        assert(p:FindFirstChildOfClass("Folder").Name == "Root")
    "#).exec()
}

#[test]
fn animated_received_rig_tracks_socket_changes_on_shared_and_owned_nodes() -> mlua::Result<()> {
    use super::cframe::CFrameValue;
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};

    let rotation = [1., 0., 0., 0., 1., 0., 0., 0., 1.];
    let cf = |x: f64| json!({"$cframe":{"position":[x,0.,0.],"rotation":rotation}});
    let part = |name: &str, x: f64| json!({
        "id":name,"class_name":"MeshPart","name":name,"parent":"ws",
        "properties":{"CFrame":cf(x),"Size":{"$vector3":[1.,1.,1.]},
            "Anchored":x == 0.,"Massless":false,"RootPriority":0}
    });
    let snapshot = json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","properties":{}},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
        part("a",0.),part("b",2.),
        {"id":"u","class_name":"Attachment","name":"u","parent":"a","properties":{"CFrame":cf(1.)}},
        {"id":"v","class_name":"Attachment","name":"v","parent":"b","properties":{"CFrame":cf(-1.)}},
        {"id":"j","class_name":"AnimationConstraint","name":"j","parent":"b","properties":{
            "Enabled":true,"IsKinematic":true,"Transform":cf(0.),
            "Attachment0":{"$ref":"u"},"Attachment1":{"$ref":"v"}}}
    ]});
    let schema = Schema { version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
        events: vec![], strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0 };
    let store = WorldStore::from_snapshot(&snapshot).unwrap();
    let view = SharedWorldView::projected(store.view(), ProjectionContext::new(&schema, Default::default()).unwrap());
    for shared in [false, true] {
        let ctx = Rc::new(RefCell::new(World::from_snapshot(&snapshot, shared.then_some(&view)).unwrap()));
        let lua = Lua::new();
        super::install_bindings(&lua, &ctx)?;
        for i in 1..=6 {
            if i == 4 {
                super::world::set_engine_property(&ctx, "u", "CFrame", cf(3.), Some(2))?;
            }
            let target = CFrameValue::new([0., i as f64, 0.], rotation);
            super::movement::apply_animation_poses(&lua, &ctx, &[("j".into(), target)], &[])?;
            super::movement::flush_joint_poses(&lua, &ctx)?;
            let x = if i < 4 { 2. } else { 4. };
            assert_eq!(get_property(&ctx, "b", "Position")?, json!({"$vector3":[x,i as f64,0.]}),
                "shared={shared} frame={i}");
            assert!(ctx.borrow().effects.get("joint_pose_errors").is_none());
        }
    }
    Ok(())
}

#[test]
fn joint_pose_inputs_follow_new_offsets_endpoints_and_assembly_rank() -> mlua::Result<()> {
    for numeric in [false, true] {
        exercise_joint_input_edits(numeric)?;
    }
    Ok(())
}

fn exercise_joint_input_edits(numeric: bool) -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    let flush = || {
        let solve = || super::movement::flush_joint_poses(&lua, &world);
        if numeric { super::world::internal_frame(&world, solve) } else { solve() }
    };
    lua.load(r#"
        a,b = Instance.new("Part",workspace),Instance.new("Part",workspace)
        a.RootPriority = 10
        a.CFrame, b.CFrame = CFrame.identity, CFrame.new(2,0,0)
        x,y = Instance.new("Attachment",a),Instance.new("Attachment",b)
        x.Position, y.Position = Vector3.xAxis,-Vector3.xAxis
        joint = Instance.new("AnimationConstraint",b)
        joint.Attachment0,joint.Attachment1,joint.IsKinematic = x,y,true
        joint.Transform = CFrame.new(0,1,0)
    "#).exec()?;
    flush()?;
    lua.load(r#"
        assert(b.Position == Vector3.new(2,1,0))
        x.Position = Vector3.new(3,0,0)
        joint.Transform = CFrame.new(0,2,0)
    "#).exec()?;
    flush()?;
    lua.load(r#"
        assert(b.Position == Vector3.new(4,2,0), "moved attachment")
        local next = Instance.new("Attachment",a)
        next.Position = Vector3.new(5,0,0)
        joint.Attachment0 = next
        joint.Transform = CFrame.new(0,3,0)
    "#).exec()?;
    flush()?;
    lua.load(r#"
        assert(b.Position == Vector3.new(6,3,0), "rebound attachment")
        b.RootPriority = 80
        joint.Transform = CFrame.new(0,4,0)
    "#).exec()?;
    flush()?;
    lua.load(r#"
        assert(b.Position == Vector3.new(6,3,0) and a.Position == Vector3.new(0,-1,0), "priority")
        b.Massless = true
        joint.Transform = CFrame.new(0,5,0)
    "#).exec()?;
    flush()?;
    lua.load(r#"
        assert(a.Position == Vector3.new(0,-1,0) and b.Position == Vector3.new(6,4,0), "massless")
        b.Massless = false
        b.RootPriority = a.RootPriority
        b.Size = Vector3.new(8,8,8)
        joint.Transform = CFrame.new(0,6,0)
    "#).exec()?;
    flush()?;
    lua.load(r#"
        assert(b.Position == Vector3.new(6,4,0) and a.Position == Vector3.new(0,-2,0), "size")
        a.Size = b.Size
        a.Name = "HumanoidRootPart"
        joint.Transform = CFrame.new(0,7,0)
    "#).exec()?;
    flush()?;
    lua.load(r#"
        assert(a.Position == Vector3.new(0,-2,0) and b.Position == Vector3.new(6,5,0), "name")
        bone = Instance.new("Bone", a)
        bone.CFrame = CFrame.new(0,0,2)
        joint.Attachment0.Parent = bone
        joint.Transform = CFrame.new(0,8,0)
    "#).exec()?;
    flush()?;
    lua.load(r#"
        assert(b.Position == Vector3.new(6,6,2), "direct socket moved under bone")
        bone.Transform = CFrame.new(0,0,4)
        joint.Transform = CFrame.new(0,9,0)
    "#).exec()?;
    flush()?;
    lua.load(r#"
        assert(b.Position == Vector3.new(6,7,6), "live bone transform")
        bone.CFrame = CFrame.new(0,0,3)
        joint.Transform = CFrame.new(0,10,0)
    "#).exec()?;
    flush()?;
    lua.load(r#"
        assert(b.Position == Vector3.new(6,8,7), "bone offset")
        joint.Attachment0.Parent = a
        joint.Transform = CFrame.new(0,11,0)
    "#).exec()?;
    flush()?;
    lua.load("assert(b.Position == Vector3.new(6,9,0), 'direct socket restored')").exec()
}

#[test]
fn numeric_joint_tree_matches_full_solve_across_moving_roots_and_partial_targets() -> mlua::Result<()> {
    let run = |numeric| -> mlua::Result<Vec<Json>> {
        let lua = Lua::new();
        let w = fixture();
        super::install_bindings(&lua, &w)?;
        lua.load(r#"
            local function part(x)
                local p = Instance.new("Part",workspace)
                p.CFrame = CFrame.new(x,0,0)
                return p
            end
            local function motor(a,b)
                local j = Instance.new("Motor6D",a)
                j.Part0, j.Part1 = a,b
                j.C0 = CFrame.new(2,0,0)
                return j
            end
            a,b,c,d,e,f = part(0),part(2),part(4),part(-2),part(10),part(12)
            a.RootPriority,e.RootPriority = 5,5
            ab,bc,da,ef = motor(a,b),motor(b,c),motor(d,a),motor(e,f)
        "#).exec()?;
        let mut frames = Vec::new();
        for i in 1..=16 {
            lua.globals().set("i", i)?;
            lua.load(r#"
                a.CFrame = CFrame.new(i,2,3) * CFrame.Angles(0,0.01*i,0)
                if i == 5 then c.RootPriority = 7 end
                if i == 9 then da.Part1 = e end
                if i == 11 then bc.Enabled = false end
                if i == 13 then bc.Enabled = true end
                if i ~= 7 then ab.Transform = CFrame.new(i,0,0) end
                if i ~= 8 then bc.Transform = CFrame.Angles(i/10,0,0) end
                da.Transform = CFrame.new(0,i,0)
                ef.Transform = CFrame.new(0,0,i)
            "#).exec()?;
            let solve = || super::movement::flush_joint_poses(&lua, &w);
            if numeric { super::world::internal_frame(&w, solve)?; } else { solve()?; }
            assert!(!w.borrow().effects.contains_key("joint_pose_errors"));
            for name in ["a", "b", "c", "d", "e", "f"] {
                let id = instance_id(&lua.globals().get::<Value>(name)?).unwrap();
                frames.push(get_property(&w, &id, "CFrame")?);
            }
        }
        Ok(frames)
    };
    let full = run(false)?;
    let numeric = run(true)?;
    for (i, (actual, expected)) in numeric.iter().zip(&full).enumerate() {
        assert_eq!(actual, expected, "frame {}, part {}", i / 6 + 1, i % 6);
    }
    Ok(())
}

#[test]
fn humanoid_rig_applies_animation_constraint_targets_once_per_physics_batch() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        a,b,c = Instance.new("Part",workspace), Instance.new("Part",workspace), Instance.new("Part",workspace)
        a.Anchored = true
        a.CFrame,b.CFrame,c.CFrame = CFrame.new(1,0,0), CFrame.new(3,0,0), CFrame.new(5,0,0)
        local function joint(parent, child)
            local x,y = Instance.new("Attachment",parent),Instance.new("Attachment",child)
            x.Position, y.Position = Vector3.xAxis, -Vector3.xAxis
            local j = Instance.new("AnimationConstraint",child)
            j.Attachment0,j.Attachment1,j.IsKinematic = x,y,true
            return j
        end
        ab,bc = joint(a,b),joint(b,c)
        assert(ab.Active and bc.Active and c.AssemblyRootPart == a)
        bc.Transform = CFrame.new(0,9,0)
        bc.Transform = CFrame.new(0,1,0)
        ab.Transform = CFrame.new(0,2,0)
        assert(c.Position == Vector3.new(5,0,0), "deferred")
    "#).exec()?;
    super::movement::flush_joint_poses(&lua, &world)?;
    lua.load(r#"
        assert(b.Position == Vector3.new(3,2,0), "parent target")
        assert(c.Position == Vector3.new(5,3,0), "child target")
    "#).exec()?;
    let id = instance_id(&lua.globals().get::<Value>("ab")?).unwrap();
    let target = super::cframe::CFrameValue::new([0.0, -1.0, 0.0], [1.,0.,0.,0.,1.,0.,0.,0.,1.]);
    super::movement::apply_animation_poses(&lua, &world, &[(id, target)], &[])?;
    lua.load("assert(c.Position == Vector3.new(5,3,0), 'animator defers')").exec()?;
    super::movement::flush_joint_poses(&lua, &world)?;
    lua.load(r#"
        assert(b.Position == Vector3.new(3,-1,0) and c.Position == Vector3.new(5,0,0), "animation target")
        bc.IsKinematic = false
        bc.Transform = CFrame.new(0,15,0)
    "#).exec()?;
    super::movement::flush_joint_poses(&lua, &world)?;
    lua.load("assert(c.Position == Vector3.new(5,0,0), 'no snapping dynamic joints')").exec()
}

#[test]
fn animation_constraint_views_follow_live_attachments_and_reparenting() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local a, b = Instance.new("Part"), Instance.new("Part")
        local x, y = Instance.new("Attachment", a), Instance.new("Attachment", b)
        x.Position, y.Position = Vector3.new(1,2,3), Vector3.new(-3,4,1)
        local joint = Instance.new("AnimationConstraint", b)
        assert(joint.Part0 == nil and joint.C0 == CFrame.identity)
        joint.Attachment0, joint.Attachment1 = x, y
        assert(joint.Part0 == a and joint.Part1 == b, "parents")
        assert(joint.C0 == x.CFrame and joint.C1 == y.CFrame, "frames")
        x.CFrame = CFrame.Angles(0,1,2)
        y.Parent = a
        assert(joint.C0 == x.CFrame and joint.Part1 == a, "live update")
        local bone = Instance.new("Bone",b)
        x.Parent=bone
        assert(joint.Part0==b and joint.C0==x.CFrame)
        bone.Parent=a
        assert(joint.Part0==a)
        bone.Parent=nil
        assert(joint.Part0==nil)
        assert(not pcall(function() joint.C0 = CFrame.identity end), "C0 is read only")
        assert(not pcall(function() joint.Part1 = b end), "Part1 is read only")
        joint.Attachment0 = nil
        y:Destroy()
        assert(joint.Part0 == nil and joint.C0 == CFrame.identity, "unset")
        assert(joint.Part1 == nil and joint.C1 == CFrame.identity, "destroyed")
    "#).exec()
}

#[test]
fn drag_reference_uses_pivot_offsets_and_current_attachment_world_pose() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local p = Instance.new("Part", workspace)
        p.CFrame = CFrame.new(10,4,1)
        p.PivotOffset = CFrame.new(1,2,3)
        local d = Instance.new("DragDetector", p)
        assert(d:GetReferenceFrame() == p:GetPivot())
        local other = Instance.new("Part", workspace)
        other.CFrame = CFrame.new(-7, 6, 0)
        other.PivotOffset = CFrame.new(3,0,2)
        d.ReferenceInstance = other
        assert(d:GetReferenceFrame() == other:GetPivot())
        local socket = Instance.new("Attachment", other)
        socket.CFrame = CFrame.new(1,4,2)
        d.ReferenceInstance = socket
        assert(d:GetReferenceFrame() == socket.WorldCFrame)
        other.Position = Vector3.new(90, 2, 5)
        assert(d:GetReferenceFrame() == socket.WorldCFrame)
        d.ReferenceInstance = Instance.new("Folder")
        assert(d:GetReferenceFrame() == p:GetPivot())
        d.ReferenceInstance = nil
        local model = Instance.new("Model", workspace)
        other.Parent, model.PrimaryPart = model, other
        d.Parent = model
        assert(d:GetReferenceFrame() == model:GetPivot())
        local velocity = Instance.new("BodyVelocity", other)
        velocity.Velocity = Vector3.new(4, 6, 8)
        assert(velocity:GetLastForce() == Vector3.zero and velocity:lastForce() == Vector3.zero)
    "#).exec()
}

#[test]
fn deprecated_identity_methods_do_not_move_models() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r##"
        local m = Instance.new("Model", workspace)
        local p = Instance.new("Part", m)
        m.PrimaryPart = p
        assert(select("#", m:SetIdentityOrientation()) == 0)
        p.CFrame = CFrame.new(3,8,10) * CFrame.Angles(0, 0.5, 0)
        local current = p.CFrame
        assert(select("#", m:ResetOrientationToIdentity()) == 0)
        assert(p.CFrame == current)
    "##).exec()
}

#[test]
fn humanoid_statuses_use_real_shared_children_and_typed_events() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    let scheduler = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &scheduler)?;
    lua.load(r#"
        local h = Instance.new("Humanoid", workspace)
        assert(#h:GetStatuses() == 0 and not h:HasStatus())
        assert(not h:RemoveCustomStatus("Busy"))
        changes = {}
        h.StatusAdded:Connect(function(s) table.insert(changes, s) end)
        h.CustomStatusAdded:Connect(function(s) table.insert(changes, "+"..s) end)
        h.StatusRemoved:Connect(function(s) table.insert(changes, s) end)
        h.CustomStatusRemoved:Connect(function(s) table.insert(changes, "-"..s) end)
        assert(h:AddStatus() and h:HasStatus(Enum.Status.Poison))
        assert(not h:AddStatus(Enum.Status.Poison))
        assert(h:AddCustomStatus("Busy") and not h:AddCustomStatus("Busy"))
        assert(h:HasCustomStatus("Busy") and h:HasCustomStatus("Poison"))
        local folder = h:FindFirstChildOfClass("Status")
        assert(folder and folder.Name == "Status" and folder.Busy:IsA("BoolValue"))
        assert(#folder:GetChildren() == 2 and folder.Poison:IsA("BoolValue"))
        local list = h:GetStatuses()
        assert(#list == 2 and table.find(list, "Busy") and table.find(list, "Poison"))
        table.clear(list)
        assert(#h:GetStatuses() == 2)
        assert(not pcall(function() h:AddStatus(Enum.Material.Grass) end))
        assert(not pcall(function() Instance.new("Status") end))
        assert(h:RemoveStatus() and not h:RemoveStatus())
        assert(h:RemoveCustomStatus("Busy") and not h:HasCustomStatus("Busy"))
        assert(#h:GetStatuses() == 0)
        local direct = Instance.new("BoolValue", folder)
        direct.Name = "Ready"
        assert(h:HasCustomStatus("Ready") and not h:AddCustomStatus("Ready"))
        direct:Destroy()
        assert(not h:HasCustomStatus("Ready"))
    "#).exec()?;
    let report = super::scheduler::step(
        &lua, &scheduler, std::time::Instant::now(), std::time::Duration::from_secs(1),
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    lua.load(r#"
        assert(#changes == 4 and changes[1] == Enum.Status.Poison and changes[2] == "+Busy")
        assert(changes[3] == Enum.Status.Poison and changes[4] == "-Busy")
    "#).exec()
}

#[test]
fn audio_pins_are_directional_fresh_and_support_named_channels() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local function pins(class, inputs, outputs)
            local obj = Instance.new(class)
            local a, b = obj:GetInputPins(), obj:GetOutputPins()
            assert(table.concat(a, ",") == inputs, class .. " inputs")
            assert(table.concat(b, ",") == outputs, class .. " outputs")
            table.clear(a)
            b[1] = "NotAPin"
            assert(table.concat(obj:GetInputPins(), ",") == inputs)
            assert(table.concat(obj:GetOutputPins(), ",") == outputs)
            assert(#obj:GetConnectedWires("Input") == 0)
        end
        for _, name in {"DeviceInput", "Listener", "Player", "TextToSpeech"} do
            pins("Audio" .. name, "", "Output")
        end
        for _, name in {"Analyzer", "DeviceOutput", "Emitter", "Recorder", "SpeechToText"} do
            pins("Audio" .. name, "Input", "")
        end
        for _, name in {"Chorus","Distortion","Echo","Equalizer","Fader","Filter","Flanger",
                         "Gate","Limiter","PitchShifter","Reverb","Tremolo"} do
            pins("Audio" .. name, "Input", "Output")
        end
        pins("AudioCompressor", "Input,Sidechain", "Output")
        local channels = ",Left,Right,Center,SurroundLeft,SurroundRight,BackLeft,BackRight,Sub,TopLeft,TopRight,TopBackLeft,TopBackRight"
        pins("AudioChannelMixer", "Input" .. channels, "Output")
        pins("AudioChannelSplitter", "Input", "Output" .. channels)
    "#).exec()
}

#[test]
fn audio_wire_validation_cycle_recovery_and_endpoint_lifetime() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local a, b, c = Instance.new("AudioFader"), Instance.new("AudioFader"), Instance.new("AudioEcho")
        local function connect(source, target)
            local w = Instance.new("Wire")
            assert(not w.Connected and w.SourceName == "Output" and w.TargetName == "Input")
            w.SourceInstance = source
            assert(not w.Connected)
            w.TargetInstance = target
            return w
        end
        local first = connect(a, b)
        assert(first.Connected and not pcall(function() first.Connected = false end))
        local second, third = connect(b, c), connect(c, a)
        assert(first.Connected and second.Connected and not third.Connected)
        assert(#a:GetConnectedWires("Input") == 0)
        first.Name = "unrelated"
        assert(first.Connected and not third.Connected)
        first.SourceName = "Input"
        assert(not first.Connected and third.Connected)
        assert(a:GetConnectedWires("Input")[1] == third)
        local self = connect(a, a)
        assert(not self.Connected)
        second:Destroy()
        assert(not second.Connected and #c:GetConnectedWires("Input") == 0)
        first.SourceName = "Output"
        assert(first.Connected and third.Connected)
        local other = connect(a, Instance.new("AudioDeviceOutput"))
        local wires = a:GetConnectedWires("Output")
        assert(#wires == 2 and table.find(wires, first) and table.find(wires, other))
        table.clear(wires)
        assert(#a:GetConnectedWires("Output") == 2 and #a:GetConnectedWires("missing") == 0)
        local folder = Instance.new("Folder")
        a.Parent = folder
        folder:Destroy()
        assert(not first.Connected and not third.Connected and not other.Connected)
        assert(#b:GetConnectedWires("Input") == 0)
    "#).exec()
}

#[test]
fn audio_reverse_chain_only_walks_paths_for_a_possible_cycle() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    let visits = || super::audio_wiring::VISITS.with(std::cell::Cell::take);
    visits();
    lua.load(r#"
        effects, wires = {}, {}
        for i = 1, 256 do effects[i] = Instance.new("AudioFader") end
        for i = 255, 1, -1 do
            local wire = Instance.new("Wire")
            wire.SourceInstance = effects[i]
            wire.TargetInstance = effects[i + 1]
            wires[i] = wire
        end
        for i = 1, 255 do assert(wires[i].Connected) end
    "#).exec()?;
    assert_eq!(visits(), 0, "new sources have no incoming path");
    lua.load(r#"
        loop = Instance.new("Wire")
        loop.SourceInstance = effects[256]
        loop.TargetInstance = effects[1]
        assert(not loop.Connected and wires[128].Connected)
    "#).exec()?;
    assert_eq!(visits(), 256, "only the new edge needs a search");
    let builds = || super::audio_wiring::INDEX_BUILDS.with(std::cell::Cell::take);
    builds();
    lua.load(r#"
        local part = Instance.new("Part")
        for i=1,60 do
            part.CFrame = CFrame.new(0,i,0)
            part.Color = Color3.new(i/60,0,0)
            effects[1].Volume = i/60
            wires[128].Name = "route"..i
            wires[128]:SetAttribute("frame",i)
            assert(not loop.Connected and wires[128].Connected)
            assert(#effects[1]:GetConnectedWires("Output")==1)
            assert(effects[2]:GetConnectedWires("Input")[1]==wires[1])
        end
    "#).exec()?;
    assert_eq!(visits(), 0, "motion, visuals and effect levels do not change topology");
    assert_eq!(builds(), 2, "reuse one index per direction across all frames");
    lua.load(r#"
        wires[128]:Destroy()
        assert(loop.Connected and not wires[128].Connected)
        wires[1].Name = "unrelated"
        assert(loop.Connected)
    "#).exec()?;
    assert_eq!(visits(), 128, "the old cycle is broken halfway through");
    Ok(())
}

#[test]
fn video_wires_notify_surviving_peers_when_either_endpoint_is_destroyed() -> mlua::Result<()> {
    use std::time::{Duration, Instant};
    let lua = Lua::new();
    let world = fixture();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        events, toggles = {}, 0
        for _,removeSource in {true,false} do
            local player = Instance.new("VideoPlayer")
            local display = Instance.new("VideoDisplay")
            local wire = Instance.new("Wire")
            wire.SourceInstance,wire.TargetInstance = player,display
            assert(wire.Connected)
            local peer = if removeSource then display else player
            local removed = if removeSource then player else display
            local pin = if removeSource then "Input" else "Output"
            peer.WiringChanged:Connect(function(connected,name,w,other)
                assert(not connected and name==pin and w==wire and other==removed)
                table.insert(events,name)
            end)
            wire:GetPropertyChangedSignal("Connected"):Connect(function() toggles+=1 end)
            removed:Destroy()
            assert(not wire.Connected and #peer:GetConnectedWires(pin)==0)
        end
    "#).exec()?;
    let step = super::scheduler::step(&lua,&queue,Instant::now(),Duration::from_secs(1));
    assert!(step.errors.is_empty(),"{:?}",step.errors);
    lua.load(r#"
        assert(toggles==2 and table.concat(events,",")=="Input,Output",toggles..":"..#events)
    "#).exec()
}

#[test]
fn audio_wiring_events_keep_the_previous_pin_and_peer_on_disconnect() -> mlua::Result<()> {
    use std::time::{Duration, Instant};
    let lua = Lua::new();
    let world = fixture();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        src, dst, w = Instance.new("AudioChannelSplitter"), Instance.new("AudioCompressor"), Instance.new("Wire")
        left, right, toggles, changed = {}, {}, 0, 0
        src.WiringChanged:Connect(function(...) table.insert(left, {...}) end)
        dst.WiringChanged:Connect(function(...) table.insert(right, {...}) end)
        w:GetPropertyChangedSignal("Connected"):Connect(function() toggles += 1 end)
        w.Changed:Connect(function(key) if key == "Connected" then changed += 1 end end)
        w.TargetName, w.SourceName = "Sidechain", "Left"
        w.SourceInstance, w.TargetInstance = src, dst
        assert(w.Connected and dst:GetConnectedWires("Sidechain")[1] == w)
        assert(#dst:GetConnectedWires("Input") == 0 and #src:GetConnectedWires("Output") == 0)
        w.TargetName = "Sidechain"
        w.SourceName = "Right"
        w.TargetName = "NotAPin"
        assert(not w.Connected and #src:GetConnectedWires("Right") == 0)
        w.TargetName = "Input"
        assert(w.Connected)
        dst:Destroy()
        assert(not w.Connected)
    "#).exec()?;
    let step = super::scheduler::step(&lua, &queue, Instant::now(), Duration::from_secs(1));
    assert!(step.errors.is_empty(), "{:?}", step.errors);
    lua.load(r#"
        assert(toggles == 4 and changed == 4, tostring(toggles) .. ":" .. tostring(changed))
        assert(#left == 6, #left)
        for i, pin in {"Left", "Left", "Right", "Right", "Right", "Right"} do
            local e = left[i]
            assert(e[1] == (i % 2 == 1) and e[2] == pin and e[3] == w and e[4] == dst)
        end
    "#).exec()
}

#[test]
fn custom_events_replay_committed_host_changes_in_order() -> mlua::Result<()> {
    use std::time::{Duration, Instant};
    let lua = Lua::new();
    let world = fixture();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &world)?;
    let apply = |sequence: u64, actions: Json| super::world::apply_delta_with_lua(
        &lua, &world, &json!({"version":1,"delta":true,"sequence":sequence,"actions":actions}), None
    );
    apply(6, json!([
        {"sequence":4,"kind":"create","node":{"id":"a","name":"A","class_name":"CustomEvent","parent":"ws"}},
        {"sequence":5,"kind":"create","node":{"id":"b","name":"B","class_name":"CustomEvent","parent":"ws"}},
        {"sequence":6,"kind":"create","node":{"id":"r","name":"R","class_name":"CustomEventReceiver","parent":"ws","properties":{"Source":{"$ref":"a"}}}}
    ]))?;
    lua.load(r#"
        r,a,b=workspace.R,workspace.A,workspace.B
        log={}
        r.EventConnected:Connect(function(e) table.insert(log,"+"..e.Name) end)
        r.EventDisconnected:Connect(function(e) table.insert(log,"-"..e.Name) end)
        r.SourceValueChanged:Connect(function(v) table.insert(log,tostring(v)) end)
        a.ReceiverDisconnected:Connect(function(x) assert(x==r); removed=true end)
        b.ReceiverConnected:Connect(function(x) assert(x==r); added=true end)
    "#).exec()?;
    assert!(apply(8,json!([
        {"sequence":7,"kind":"set","id":"a","property":"PersistedCurrentValue","value":0.75},
        {"sequence":8,"kind":"create","node":{"name":"MissingId"}}
    ])).is_err());
    let changes = json!([
        {"sequence":7,"kind":"set","id":"a","fields":{"PersistedCurrentValue":0.25}},
        {"sequence":8,"kind":"set","id":"r","property":"Source","value":{"$ref":"b"}},
        {"sequence":9,"kind":"set","id":"a","property":"PersistedCurrentValue","value":0.75},
        {"sequence":10,"kind":"set","id":"b","property":"PersistedCurrentValue","value":0.5},
        {"sequence":11,"kind":"set","id":"b","property":"PersistedCurrentValue","value":0.5}
    ]);
    apply(11,changes.clone())?;
    apply(11,changes)?;
    let step=super::scheduler::step(&lua,&queue,Instant::now(),Duration::from_secs(1));
    assert!(step.errors.is_empty(),"{:?}",step.errors);
    lua.load(r#"
        assert(r:GetCurrentValue()==.5 and r.Source==b)
        assert(table.concat(log,",")=="0.25,-A,+B,0.5",table.concat(log,","))
        assert(removed and added)
    "#).exec()
}

#[test]
fn custom_event_late_source_and_subtree_disconnect() -> mlua::Result<()> {
    use std::time::{Duration, Instant};
    let lua = Lua::new();
    let world = fixture();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &world)?;
    let apply = |sequence: u64, actions: Json| super::world::apply_delta_with_lua(
        &lua, &world, &json!({"version":1,"delta":true,"sequence":sequence,"actions":actions}), None
    );
    let tick = || {
        let report=super::scheduler::step(&lua,&queue,Instant::now(),Duration::from_secs(1));
        assert!(report.errors.is_empty(),"{:?}",report.errors);
    };
    apply(4,json!([
        {"sequence":4,"kind":"create","node":{"id":"r","name":"R","class_name":"CustomEventReceiver","parent":"ws","properties":{"Source":{"$ref":"late"}}}}
    ]))?;
    lua.load(r#"
        r=workspace.R
        assert(r:GetCurrentValue()==0)
        log={}
        r.EventConnected:Connect(function(e) table.insert(log,e) end)
        r.EventDisconnected:Connect(function(e) table.insert(log,e) end)
        r.SourceValueChanged:Connect(function(n) table.insert(log,n) end)
    "#).exec()?;
    apply(7,json!([
        {"sequence":5,"kind":"create","node":{"id":"folder","name":"Folder","class_name":"Folder","parent":"ws"}},
        {"sequence":6,"kind":"create","node":{"id":"late","name":"Late","class_name":"CustomEvent","parent":"folder","properties":{"PersistedCurrentValue":0.25}}},
        {"sequence":7,"kind":"set","id":"late","property":"PersistedCurrentValue","value":0.75}
    ]))?;
    tick();
    lua.load(r#"
        event=workspace.Folder.Late
        assert(r:GetCurrentValue()==.75 and #log==2 and log[1]==event and log[2]==.75,#log)
        event.ReceiverConnected:Connect(function(x) attached=x end)
        event.ReceiverDisconnected:Connect(function(x) detached=x end)
    "#).exec()?;
    apply(8,json!([
        {"sequence":8,"kind":"create","node":{"id":"q","name":"Q","class_name":"CustomEventReceiver","parent":"ws","properties":{"Source":{"$ref":"late"}}}}
    ]))?;
    tick();
    lua.load("q=workspace.Q;assert(attached==q)").exec()?;
    apply(9,json!([{"sequence":9,"kind":"destroy","id":"q"}]))?;
    tick();
    lua.load("assert(detached==q)").exec()?;
    apply(10,json!([{"sequence":10,"kind":"destroy","id":"folder"}]))?;
    tick();
    lua.load("assert(#log==3 and log[3]==event and r:GetCurrentValue()==0)").exec()
}

#[test]
fn audio_batch_orders_disconnects_before_connections_without_retarget_toggles() -> mlua::Result<()> {
    use std::time::{Duration, Instant};
    let lua = Lua::new();
    let world = fixture();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua,&queue)?;
    super::install_bindings(&lua,&world)?;
    let apply = |sequence, actions:Json| super::world::apply_delta_with_lua(
        &lua,&world,&json!({"version":1,"delta":true,"sequence":sequence,"actions":actions}),None);
    let mut actions = Vec::new();
    for (id,class) in [("src","AudioPlayer"),("left","AudioFader"),("right","AudioFader")] {
        actions.push(json!({"sequence":4+actions.len(),"kind":"create","node":{
            "id":id,"name":id,"class_name":class,"parent":"ws"}}));
    }
    for id in ["a","b","c","d","e","f"] {
        actions.push(json!({"sequence":4+actions.len(),"kind":"create","node":{
            "id":id,"name":id,"class_name":"Wire","parent":"ws","properties":{
                "SourceInstance":{"$ref":"src"},"TargetInstance":{"$ref":"left"},
                "SourceName":if id=="b" {"None"} else {"Output"}
            }}}));
    }
    apply(12,Json::Array(actions))?;
    lua.load(r#"
        events,toggles={},{}
        workspace.src.WiringChanged:Connect(function(added,pin,wire,peer)
            table.insert(events,(if added then "+" else "-")..wire.Name..peer.Name)
        end)
        for _,id in {"a","b","c","d","e","f"} do
            workspace[id]:GetPropertyChangedSignal("Connected"):Connect(function()
                table.insert(toggles,id)
            end)
        end
    "#).exec()?;
    apply(15,json!([
        {"sequence":13,"kind":"set","id":"b","property":"SourceName","value":"Output"},
        {"sequence":14,"kind":"set","id":"c","property":"TargetInstance","value":{"$ref":"right"}},
        {"sequence":15,"kind":"set","id":"e","property":"SourceName","value":"None"}
    ]))?;
    let step = super::scheduler::step(&lua,&queue,Instant::now(),Duration::from_secs(1));
    assert!(step.errors.is_empty(),"{:?}",step.errors);
    lua.load(r#"
        assert(table.concat(events,",")=="-cleft,-eleft,+bleft,+cright",table.concat(events,","))
        assert(table.concat(toggles)=="eb",table.concat(toggles))
    "#).exec()
}

#[test]
fn actor_mixed_motion_reports_explicit_frames_and_their_pose_aliases() -> mlua::Result<()> {
    let root = fixture();
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua,&queue)?;
    super::install_bindings(&lua,&actor)?;
    let frame = |x| json!({"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}});
    root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"sequence":4,"kind":"set","id":"p","fields":{"CFrame":frame(0)}}
    ]}),None).unwrap();
    super::world::sync_actor_fork_with_lua(&lua,&actor,&root,&[])?;
    lua.load(r#"
        events = {}
        workspace.Part.Changed:Connect(function(key) table.insert(events,key) end)
    "#).exec()?;
    for (seq, silent, count, expected) in [
        (5,true,2,"CFrame,Position"),
        (7,true,1,"CFrame,Position"),
        (9,false,2,"CFrame,Position,CFrame,Position"),
        (11,false,1,"CFrame,Position,CFrame,Position"),
    ] {
        let mut rows = [
            json!({"sequence":seq,"kind":"set","id":"p","fields":{"CFrame":frame(seq)}}),
            json!({"sequence":seq+1,"kind":"set","id":"p","fields":{"CFrame":frame(seq+1)}}),
        ];
        if silent { rows[1]["_physics_fields"] = json!(["CFrame"]); }
        root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":seq+1,"actions":rows}),None).unwrap();
        super::world::sync_actor_fork_with_lua(&lua,&actor,&root,&rows[..count])?;
        let step = super::scheduler::step(&lua,&queue,std::time::Instant::now(),std::time::Duration::from_secs(1));
        assert!(step.errors.is_empty(),"{:?}",step.errors);
        assert_eq!(lua.load("return workspace.Part.Position.X").eval::<i32>()?, seq+1);
        let actual: String = lua.load("local s=table.concat(events,',') events={} return s").eval()?;
        assert_eq!(actual,expected,"seq={seq}");
    }
    Ok(())
}

#[test]
fn actor_snapshot_received_physics_is_silent_until_explicit_motion() -> mlua::Result<()> {
    let root = fixture();
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua,&queue)?;
    super::install_bindings(&lua,&actor)?;
    lua.load(r#"
        events = {}
        workspace.Part.Changed:Connect(function(key) table.insert(events,key) end)
        workspace.Part:GetPropertyChangedSignal("Position"):Connect(function() table.insert(events,"moved") end)
    "#).exec()?;
    let frame = |x| json!({"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}});
    let sync = |x:i32, expected:&str| -> mlua::Result<()> {
        super::world::sync_actor_fork_with_lua(&lua,&actor,&root,&[])?;
        let step = super::scheduler::step(&lua,&queue,std::time::Instant::now(),std::time::Duration::from_secs(1));
        assert!(step.errors.is_empty(),"{:?}",step.errors);
        assert_eq!(lua.load("return workspace.Part.Position.X").eval::<i32>()?, x);
        let actual: String = lua.load("table.sort(events) local s=table.concat(events,',') events={} return s").eval()?;
        assert_eq!(actual,expected,"x={x}");
        Ok(())
    };
    root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":5,"actions":[
        {"sequence":4,"kind":"set","id":"p","fields":{"CFrame":frame(5),"AssemblyLinearVelocity":{"$vector3":[2,0,0]}},
            "_physics_fields":["CFrame","AssemblyLinearVelocity"]},
        {"sequence":5,"kind":"set","id":"p","fields":{"Anchored":true}}
    ]}),None).unwrap();
    sync(5,"Anchored")?;
    root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":6,"actions":[
        {"sequence":6,"kind":"set","id":"p","fields":{"CFrame":frame(6),"AssemblyLinearVelocity":{"$vector3":[3,0,0]}},
            "_physics_fields":["AssemblyLinearVelocity"]}
    ]}),None).unwrap();
    sync(6,"CFrame,Position,moved")?;
    root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":7,"actions":[
        {"sequence":7,"kind":"set","id":"p","fields":{"CFrame":frame(7)},"_physics_fields":["CFrame"]}
    ]}),None).unwrap();
    sync(7,"")?;
    root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":8,"actions":[
        {"sequence":8,"kind":"set","id":"p","property":"CFrame","value":frame(8)}
    ]}),None).unwrap();
    sync(8,"CFrame,Position,moved")?;
    let mut pv = frame(9);
    pv["$cframe"]["decoded_velocities"] = json!([[7,0,0],[0,2,0]]);
    root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":9,"actions":[
        {"sequence":9,"kind":"set","id":"p","fields":{"ReplicationPV":pv,"Anchored":false}}
    ]}),None).unwrap();
    sync(9,"Anchored")?;
    lua.load("assert(workspace.Part.AssemblyLinearVelocity.X==7 and workspace.Part.RotVelocity.Y==2)").exec()?;
    root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":10,"actions":[
        {"sequence":10,"kind":"set","id":"p","fields":{"ReplicationPV":frame(10),"AssemblyLinearVelocity":{"$vector3":[11,0,0]}}}
    ]}),None).unwrap();
    sync(10,"AssemblyLinearVelocity")
}

#[test]
fn actor_snapshot_solver_motion_stays_silent_but_script_motion_notifies() -> mlua::Result<()> {
    let root = fixture();
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua,&queue)?;
    super::install_bindings(&lua,&actor)?;
    let sync = || -> mlua::Result<()> {
        super::world::sync_actor_fork_with_lua(&lua,&actor,&root,&[])?;
        let step = super::scheduler::step(&lua,&queue,std::time::Instant::now(),std::time::Duration::from_secs(1));
        assert!(step.errors.is_empty(),"{:?}",step.errors);
        Ok(())
    };
    sync()?;
    lua.load(r#"
        events = {}
        workspace.Part.Changed:Connect(function(key) table.insert(events,key) end)
        workspace.Part:GetPropertyChangedSignal("Position"):Connect(function() table.insert(events,"moved") end)
    "#).exec()?;
    let motion = |x| super::frame_phases::local_physics::publish_test_motion(&root, "p", x);
    motion(1.)?;
    sync()?;
    lua.load("assert(workspace.Part.Position.X==1 and #events==0,table.concat(events,','))").exec()?;
    {
        let mut world = root.borrow_mut();
        let data = world.nodes.pose_data_mut("p").unwrap();
        data.local_overrides.write_frame([2.,0.,0.],[1.,0.,0.,0.,1.,0.,0.,0.,1.]);
        data.local_revision += 1;
    }
    sync()?;
    lua.load("assert(table.find(events,'CFrame') and table.find(events,'moved'),table.concat(events,',')); events={}").exec()?;
    motion(3.)?;
    sync()?;
    lua.load("assert(workspace.Part.Position.X==3 and #events==0,table.concat(events,','))").exec()?;
    root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"sequence":4,"kind":"set","id":"p","fields":{"Anchored":true}}
    ]}),None).unwrap();
    motion(4.)?;
    sync()?;
    lua.load("assert(workspace.Part.Position.X==4 and table.concat(events,',')=='Anchored',table.concat(events,','))").exec()
}

#[test]
fn actor_touch_listeners_survive_a_batched_disable_and_reenable() -> mlua::Result<()> {
    let root = fixture();
    root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"sequence":4,"kind":"set","id":"p","fields":{"CanTouch":true}}
    ]}), None).unwrap();
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua,&queue)?;
    super::install_bindings(&lua,&actor)?;
    let connect = "connection=workspace.Part.Touched:Connect(function() end)";
    lua.load(connect).exec()?;
    let rows = [
        json!({"sequence":5,"kind":"set","id":"p","fields":{"CanTouch":false}}),
        json!({"sequence":6,"kind":"set","id":"p","fields":{"CanTouch":true}}),
    ];
    root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":6,"actions":rows}),None).unwrap();
    super::world::sync_actor_fork_with_lua(&lua,&actor,&root,&rows)?;
    // CanTouch only gates touches on Roblox; connections survive the toggle.
    lua.load("assert(workspace.Part.CanTouch and connection.Connected, 'listener dropped')").exec()?;
    lua.load(connect).exec()?;
    super::world::sync_actor_fork_with_lua(&lua,&actor,&root,&rows)?;
    lua.load("assert(connection.Connected, 'replay dropped listener')").exec()
}

#[test]
fn actor_touch_only_listeners_survive_can_touch_without_property_watchers() -> mlua::Result<()> {
    for journal in [false, true] {
        let root = fixture();
        root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":[
            {"sequence":4,"kind":"set","id":"p","fields":{"CanTouch":true}}
        ]}), None).unwrap();
        let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
        let lua = Lua::new();
        let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
        super::scheduler::install(&lua,&queue)?;
        super::install_bindings(&lua,&actor)?;
        for (sequence, name) in [(5,"Touched"), (7,"TouchEnded")] {
            lua.globals().set("event",name)?;
            lua.load(r#"
                local p=workspace.Part
                connection=p[event]:Connect(function() end)
                assert(connection.Connected and p:FindFirstChildOfClass("TouchTransmitter"))
            "#).exec()?;
            for (seq, enabled) in [(sequence,false),(sequence+1,true)] {
                let rows=[json!({"sequence":seq,"kind":"set","id":"p","fields":{"CanTouch":enabled}})];
                root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":seq,"actions":rows}),None).unwrap();
                super::world::sync_actor_fork_with_lua(&lua,&actor,&root,if journal { &rows } else { &[] })?;
                assert_eq!(lua.load("return workspace.Part.CanTouch").eval::<bool>()?,enabled);
                assert!(lua.load("return connection.Connected").eval::<bool>()?, "{name} journal={journal}");
                lua.load("assert(workspace.Part:FindFirstChildOfClass('TouchTransmitter'))").exec()?;
            }
        }
    }
    Ok(())
}

#[test]
fn actor_snapshot_enum_notifications_match_journal_updates() -> mlua::Result<()> {
    for journal in [false, true] {
        let root = fixture();
        root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":[
            {"sequence":4,"kind":"set","id":"p","fields":{"Material":256,"Shape":1}}
        ]}), None).unwrap();
        let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
        let lua = Lua::new();
        let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
        super::scheduler::install(&lua,&queue)?;
        super::install_bindings(&lua,&actor)?;
        lua.load(r#"
            events = {}
            for _, key in {"Material","Shape"} do
                workspace.Part:GetPropertyChangedSignal(key):Connect(function()
                    table.insert(events, key)
                end)
            end
        "#).exec()?;
        for (sequence, material, shape, expected) in [
            (5,json!({"$enum":{"type":"Material","value":256}}),json!({"$enum":{"type":"PartType","value":1}}),""),
            (6,json!(512),json!(0),"Material,Shape"),
            (7,json!({"$enum":{"type":"Material","value":512}}),json!({"$enum":{"type":"PartType","value":0}}),""),
        ] {
            let rows = [json!({"sequence":sequence,"kind":"set","id":"p","fields":{"Material":material,"Shape":shape}})];
            root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":sequence,"actions":rows}),None).unwrap();
            super::world::sync_actor_fork_with_lua(&lua,&actor,&root,if journal { &rows } else { &[] })?;
            let step = super::scheduler::step(&lua,&queue,std::time::Instant::now(),std::time::Duration::from_secs(1));
            assert!(step.errors.is_empty(),"{:?}",step.errors);
            let actual: String = lua.load("table.sort(events) local s=table.concat(events,',') events={} return s").eval()?;
            assert_eq!(actual,expected,"journal={journal} sequence={sequence}");
        }
        lua.load("workspace.Part.Material = Enum.Material.Wood; workspace.Part.Shape = Enum.PartType.Ball").exec()?;
        let step = super::scheduler::step(&lua,&queue,std::time::Instant::now(),std::time::Duration::from_secs(1));
        assert!(step.errors.is_empty(),"{:?}",step.errors);
        lua.load("assert(#events == 0, table.concat(events,','))").exec()?;
    }
    Ok(())
}

#[test]
fn actor_partial_property_journal_reports_final_value_and_touch_toggle() -> mlua::Result<()> {
    let root = fixture();
    root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":5,"actions":[
        {"sequence":4,"kind":"create","node":{"id":"score","class_name":"IntValue",
            "name":"Score","parent":"ws","properties":{"Value":1}}},
        {"sequence":5,"kind":"set","id":"p","fields":{"CanTouch":true}}
    ]}), None).unwrap();
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua,&queue)?;
    super::install_bindings(&lua,&actor)?;
    lua.load(r#"
        events, toggles = {}, 0
        workspace.Score.Changed:Connect(function(value) table.insert(events, value) end)
        workspace.Part:GetPropertyChangedSignal("CanTouch"):Connect(function() toggles += 1 end)
    "#).exec()?;
    let rows = [
        json!({"sequence":6,"kind":"set","id":"score","fields":{"Value":2}}),
        json!({"sequence":7,"kind":"set","id":"p","fields":{"CanTouch":false}}),
        json!({"sequence":8,"kind":"set","id":"score","fields":{"Value":3}}),
        json!({"sequence":9,"kind":"set","id":"score","fields":{"Value":1}}),
        json!({"sequence":10,"kind":"set","id":"p","fields":{"CanTouch":true}}),
    ];
    root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":10,"actions":rows}),None).unwrap();
    super::world::sync_actor_fork_with_lua(&lua,&actor,&root,&rows[..3])?;
    super::world::sync_actor_fork_with_lua(&lua,&actor,&root,&[])?;
    let step = super::scheduler::step(&lua,&queue,std::time::Instant::now(),std::time::Duration::from_secs(1));
    assert!(step.errors.is_empty(),"{:?}",step.errors);
    lua.load("assert(table.concat(events,',')=='2,3,1' and toggles==2,table.concat(events,',')..':'..toggles)").exec()
}

#[test]
fn actor_snapshot_properties_publish_final_values_and_skip_unchanged_keys() -> mlua::Result<()> {
    let root = fixture();
    root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"sequence":4,"kind":"create","node":{"id":"score","class_name":"IntValue",
            "name":"Score","parent":"ws","properties":{"Value":1}}}
    ]}), None).unwrap();
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua,&queue)?;
    super::install_bindings(&lua,&actor)?;
    lua.load(r#"
        part, score, events = workspace.Part, workspace.Score, {}
        function note(v) table.insert(events,tostring(v)) end
        all = part.Changed:Connect(note)
        part:GetPropertyChangedSignal("Anchored"):Connect(function() note(part.Anchored) end)
        score.Changed:Connect(function(value) assert(value==score.Value) note(value) end)
    "#).exec()?;
    let sync = |rows: &[Json]| -> mlua::Result<()> {
        super::world::sync_actor_fork_with_lua(&lua,&actor,&root,rows)?;
        let step = super::scheduler::step(&lua,&queue,std::time::Instant::now(),std::time::Duration::from_secs(1));
        assert!(step.errors.is_empty(),"{:?}",step.errors);
        Ok(())
    };
    root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":7,"actions":[
        {"sequence":5,"kind":"set","id":"p","fields":{"Name":"Block","Anchored":true}},
        {"sequence":6,"kind":"set","id":"score","fields":{"Value":2}},
        {"sequence":7,"kind":"set","id":"score","fields":{"Value":3}}
    ]}),None).unwrap();
    sync(&[])?;
    sync(&[])?;
    lua.load(r#"
        assert(table.concat(events,",")=="Anchored,true,Name,3",table.concat(events,","))
        all:Disconnect()
        events = {}
    "#).exec()?;
    root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":9,"actions":[
        {"sequence":8,"kind":"set","id":"p","fields":{"Anchored":false}},
        {"sequence":9,"kind":"set","id":"score","fields":{"Value":3}}
    ]}),None).unwrap();
    sync(&[])?;
    lua.load("assert(table.concat(events,',')=='false', table.concat(events,','))").exec()
}

#[test]
fn actor_overlapping_journals_publish_only_new_events() -> mlua::Result<()> {
    let root = fixture();
    root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":5,
        "services":{"CollectionService":"cs"},"actions":[
            {"kind":"create","sequence":4,"node":{"id":"cs","class_name":"CollectionService","parent":"game"}},
            {"kind":"create","sequence":5,"node":{"id":"folder","class_name":"Folder","parent":"ws"}}
        ]}),None).unwrap();
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua,&queue)?;
    super::install_bindings(&lua,&actor)?;
    lua.load(r#"
        local p = workspace.Part
        local cs = game:GetService("CollectionService")
        events = ""
        p.AttributeChanged:Connect(function() events ..= "A" end)
        p.AncestryChanged:Connect(function() events ..= "P" end)
        cs:GetInstanceAddedSignal("watch"):Connect(function() events ..= "+" end)
        cs:GetInstanceRemovedSignal("watch"):Connect(function() events ..= "-" end)
    "#).exec()?;
    let rows = [
        json!({"sequence":6,"kind":"set","id":"p","fields":{},"attribute_snapshot":{"attributes_known":true,"attributes":{"Score":1}}}),
        json!({"sequence":7,"kind":"set_tags","id":"p","tags":["watch"]}),
        json!({"sequence":8,"kind":"set","id":"p","fields":{"Parent":{"$ref":"folder"}}}),
        json!({"sequence":9,"kind":"set","id":"p","fields":{},"attribute_snapshot":{"attributes_known":true,"attributes":{"Score":2}}}),
        json!({"sequence":10,"kind":"set_tags","id":"p","tags":[]}),
        json!({"sequence":11,"kind":"set","id":"p","fields":{"Parent":{"$ref":"ws"}}}),
        json!({"sequence":12,"kind":"set_tags","id":"p","tags":["watch"]}),
    ];
    for (start,end,expected) in [(0,6,"A+PA-P"),(6,7,"A+PA-P+"),(7,7,"A+PA-P+")] {
        if start < end {
            root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":5+end,
                "actions":&rows[start..end]}),None).unwrap();
        }
        super::world::sync_actor_fork_with_lua(&lua,&actor,&root,&rows[..end])?;
        let step = super::scheduler::step(&lua,&queue,std::time::Instant::now(),std::time::Duration::from_secs(1));
        assert!(step.errors.is_empty(),"{:?}",step.errors);
        assert_eq!(lua.globals().get::<String>("events")?,expected,"start={start}");
    }
    Ok(())
}

#[test]
fn actor_snapshot_tags_follow_tree_membership_and_tag_edits() -> mlua::Result<()> {
    let root = fixture();
    root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":6,
        "services":{"CollectionService":"cs"},"actions":[
            {"kind":"create","sequence":4,"node":{"id":"cs","class_name":"CollectionService","parent":"game"}},
            {"kind":"create","sequence":5,"node":{"id":"folder","class_name":"Folder","parent":"ws"}},
            {"kind":"create","sequence":6,"node":{"id":"item","class_name":"Folder","name":"Item","parent":"folder"}}
        ]}),None).unwrap();
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua,&queue)?;
    super::install_bindings(&lua,&actor)?;
    lua.load(r#"
        cs = game:GetService("CollectionService")
        events = ""
        cs:GetInstanceAddedSignal("watch"):Connect(function(item)
            assert(cs:GetTagged("watch")[1] == item)
            events ..= "+"
        end)
        cs:GetInstanceRemovedSignal("watch"):Connect(function(item)
            assert(#cs:GetTagged("watch")==0 and item.Name=="Item")
            events ..= "-"
        end)
    "#).exec()?;
    for (row, expected) in [
        (json!({"kind":"set_tags","sequence":7,"id":"item","tags":["watch"]}), "+"),
        (json!({"kind":"set","sequence":8,"id":"folder","fields":{"Parent":null}}), "+-"),
        (json!({"kind":"set","sequence":9,"id":"folder","fields":{"Parent":{"$ref":"ws"}}}), "+-+"),
        (json!({"kind":"set_tags","sequence":10,"id":"item","tags":["other","watch"]}), "+-+"),
        (json!({"kind":"set_tags","sequence":11,"id":"item","tags":[]}), "+-+-"),
        (json!({"kind":"set_tags","sequence":12,"id":"item","tags":["watch"]}), "+-+-+"),
        (json!({"kind":"destroy","sequence":13,"id":"folder"}), "+-+-+-"),
    ] {
        root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":row["sequence"],
            "actions":[row]}),None).unwrap();
        let journal = if row["sequence"] == 12 { std::slice::from_ref(&row) } else { &[] };
        super::world::sync_actor_fork_with_lua(&lua,&actor,&root,journal)?;
        super::world::sync_actor_fork_with_lua(&lua,&actor,&root,&[])?;
        let step = super::scheduler::step(&lua,&queue,std::time::Instant::now(),std::time::Duration::from_secs(1));
        assert!(step.errors.is_empty(),"{:?}",step.errors);
        assert_eq!(lua.globals().get::<String>("events")?,expected,"{row}");
    }
    Ok(())
}

#[test]
fn actor_snapshot_attributes_notify_changed_keys_once_after_merge() -> mlua::Result<()> {
    let root = fixture();
    let update = |seq, values: Json| {
        let delta = json!({"version":1,"delta":true,"sequence":seq,"actions":[
            {"sequence":seq,"kind":"set","id":"p","fields":{},"attribute_snapshot":{
                "attributes_known":true,"attributes":values}}
        ]});
        root.borrow_mut().apply_delta(&delta,None).unwrap();
        delta
    };
    update(4,json!({"Gone":1,"Score":2,"Stable":true}));
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua,&queue)?;
    super::install_bindings(&lua,&actor)?;
    lua.load(r#"
        part = workspace.Part
        events = {}
        all = part.AttributeChanged:Connect(function(name) table.insert(events,name) end)
        part:GetAttributeChangedSignal("Score"):Connect(function()
            table.insert(events,"="..part:GetAttribute("Score"))
        end)
        part:GetAttributeChangedSignal("Stable"):Connect(function() error("unchanged") end)
    "#).exec()?;
    let sync = |rows: &[Json]| -> mlua::Result<()> {
        super::world::sync_actor_fork_with_lua(&lua,&actor,&root,rows)?;
        let step = super::scheduler::step(&lua,&queue,std::time::Instant::now(),std::time::Duration::from_secs(1));
        assert!(step.errors.is_empty(),"{:?}",step.errors);
        Ok(())
    };
    update(5,json!({"Added":true,"Score":3,"Stable":true}));
    sync(&[])?;
    sync(&[])?;
    lua.load(r#"
        assert(table.concat(events,",")=="Added,Gone,Score,=3",table.concat(events,","))
        all:Disconnect()
        events = {}
    "#).exec()?;
    update(6,json!({"Score":4,"Stable":true}));
    sync(&[])?;
    let delta = update(7,json!({"Score":5,"Stable":true}));
    sync(delta["actions"].as_array().unwrap())?;
    sync(&[])?;
    lua.load("assert(table.concat(events,',')=='=4,=5',table.concat(events,','))").exec()
}

#[test]
fn actor_snapshot_destruction_releases_listeners_and_allows_recreation() -> mlua::Result<()> {
    let root = fixture();
    let apply = |seq, action: Json| {
        root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":seq,
            "actions":[action]}), None).unwrap();
    };
    let create = |seq| json!({"sequence":seq,"kind":"create","node":{
        "id":"item","name":"Item","class_name":"Folder","parent":"ws"}});
    apply(4, create(4));
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &actor)?;
    let sync = || super::world::sync_actor_fork_with_lua(&lua, &actor, &root, &[]);
    let connect = || super::signals::connect_native(&lua,&actor,"item","Changed","test");
    sync()?;
    connect()?;
    lua.load(r#"
        local own = Instance.new("Folder")
        ownListener = own.Changed:Connect(function() end)
        destroyed = 0
        events = ""
        workspace.DescendantRemoving:Connect(function() events ..= "D" end)
        workspace.ChildRemoved:Connect(function() events ..= "C" end)
        workspace.DescendantAdded:Connect(function() events ..= "d" end)
        workspace.ChildAdded:Connect(function() events ..= "c" end)
        old = workspace.Item.Destroying:Connect(function() destroyed += 1 end)
    "#).exec()?;
    apply(5, json!({"sequence":5,"kind":"destroy","id":"item"}));
    sync()?;
    sync()?;
    let step = super::scheduler::step(&lua,&queue,std::time::Instant::now(),std::time::Duration::from_secs(1));
    assert!(step.errors.is_empty(),"{:?}",step.errors);
    lua.load("assert(not old.Connected and destroyed == 1 and ownListener.Connected)").exec()?;
    assert!(connect().is_err());
    apply(6, create(6));
    sync()?;
    connect()?;
    let step = super::scheduler::step(&lua,&queue,std::time::Instant::now(),std::time::Duration::from_secs(1));
    assert!(step.errors.is_empty(),"{:?}",step.errors);
    lua.load("assert(events == 'DCdc', events)").exec()?;
    lua.load("assert(not old.Connected and ownListener.Connected)").exec()
}

#[test]
fn actor_snapshot_moves_subtree_without_replaying_common_ancestor_events() -> mlua::Result<()> {
    let root = fixture();
    root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":7,"actions":[
        {"sequence":4,"kind":"create","node":{"id":"a","class_name":"Folder","name":"A","parent":"ws"}},
        {"sequence":5,"kind":"create","node":{"id":"b","class_name":"Folder","name":"B","parent":"ws"}},
        {"sequence":6,"kind":"create","node":{"id":"c","class_name":"Folder","name":"C","parent":"a"}},
        {"sequence":7,"kind":"create","node":{"id":"d","class_name":"Folder","name":"D","parent":"c"}}
    ]}), None).unwrap();
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &actor)?;
    lua.load(r#"
        local c = workspace.A.C
        events = ""
        workspace.DescendantAdded:Connect(function() error("already below workspace") end)
        workspace.A.DescendantRemoving:Connect(function(v) events ..= "-"..v.Name end)
        workspace.B.DescendantAdded:Connect(function(v) events ..= "+"..v.Name end)
        c.D.AncestryChanged:Connect(function(v,p) assert(v==c and p==workspace.B) events ..= "A" end)
        c:GetPropertyChangedSignal("Parent"):Connect(function() events ..= "P" end)
    "#).exec()?;
    root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":8,"actions":[
        {"sequence":8,"kind":"set","id":"c","fields":{"Parent":{"$ref":"b"}}}
    ]}), None).unwrap();
    for _ in 0..2 { super::world::sync_actor_fork_with_lua(&lua,&actor,&root,&[])?; }
    let step = super::scheduler::step(&lua,&queue,std::time::Instant::now(),std::time::Duration::from_secs(1));
    assert!(step.errors.is_empty(),"{:?}",step.errors);
    lua.load("assert(events == '-C-D+C+DAP', events)").exec()
}

#[test]
fn actor_audio_replacement_replays_wiring_once_with_or_without_journal() -> mlua::Result<()> {
    for replay in [true, false] {
        let root = fixture();
        let apply = |seq, actions: Json| {
            let delta = json!({"version":1,"delta":true,"sequence":seq,"actions":actions});
            root.borrow_mut().apply_delta(&delta, None).unwrap();
        };
        let sink = |seq, class| json!({"sequence":seq,"kind":"create","node":{
            "id":"sink","name":"Sink","class_name":class,"parent":"ws"}});
        apply(6, json!([
            {"sequence":4,"kind":"create","node":{"id":"src","name":"Source","class_name":"AudioPlayer","parent":"ws"}},
            sink(5,"AudioEmitter"),
            {"sequence":6,"kind":"create","node":{"id":"link","name":"Link","class_name":"Wire","parent":"ws",
                "properties":{"SourceInstance":{"$ref":"src"},"TargetInstance":{"$ref":"sink"}}}}
        ]));
        let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
        let lua = Lua::new();
        let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
        super::scheduler::install(&lua, &queue)?;
        super::install_bindings(&lua, &actor)?;
        lua.load(r#"
            assert(workspace.Link.Connected)
            stale = workspace.Sink.WiringChanged:Connect(function() error("old sink") end)
            workspace.Sink.Name = "ActorName"
            events, toggles = "", 0
            workspace.Source.WiringChanged:Connect(function(on)
                events ..= if on then "+" else "-"
            end)
            workspace.Link:GetPropertyChangedSignal("Connected"):Connect(function()
                toggles += 1
            end)
        "#).exec()?;
        for (seq,class) in [(7,"Folder"),(8,"AudioEmitter")] {
            let rows = [sink(seq,class)];
            apply(seq, json!(rows));
            super::world::sync_actor_fork_with_lua(&lua,&actor,&root,if replay { &rows } else { &[] })?;
            super::world::sync_actor_fork_with_lua(&lua,&actor,&root,&[])?;
            let step = super::scheduler::step(&lua,&queue,std::time::Instant::now(),std::time::Duration::from_secs(1));
            assert!(step.errors.is_empty(),"{:?}",step.errors);
            lua.load("assert(not stale.Connected, 'stale sink listener')").exec()?;
            lua.load("assert(workspace.Sink and not workspace:FindFirstChild('ActorName'))").exec()?;
        }
        lua.load("assert(events=='-+' and toggles==2, events..':'..toggles)").exec()?;
    }
    Ok(())
}

#[test]
fn recreated_nodes_accept_native_listeners_after_committed_destruction() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    let apply = |sequence, actions: Json| super::world::apply_delta_with_lua(
        &lua, &world, &json!({"version":1,"delta":true,"sequence":sequence,"actions":actions}), None);
    let create = |seq| json!({"sequence":seq,"kind":"create","node":{
        "id":"again","name":"Again","class_name":"Folder","parent":"ws"}});
    let destroy = |seq| json!({"sequence":seq,"kind":"destroy","id":"again"});
    let connect = || super::signals::connect_native(&lua, &world, "again", "Changed", "test");
    apply(4, json!([create(4)]))?;
    connect()?;
    apply(5, json!([destroy(5)]))?;
    assert!(connect().is_err());
    assert!(apply(7, json!([create(6),create(8)])).is_err());
    assert!(connect().is_err());
    apply(6, json!([create(6)]))?;
    connect()?;
    apply(8, json!([destroy(7),create(8)]))?;
    assert!(world.borrow().nodes.is_live("again"));
    assert!(!super::signals::has_instance_signals(&lua, &world, "again"));
    connect()?;
    Ok(())
}

#[test]
fn audio_reused_endpoint_id_disconnects_when_replaced_by_a_folder() -> mlua::Result<()> {
    use std::time::{Duration,Instant};
    let lua = Lua::new();
    let world = fixture();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua,&queue)?;
    super::install_bindings(&lua,&world)?;
    let apply = |sequence, actions:Json| super::world::apply_delta_with_lua(
        &lua,&world,&json!({"version":1,"delta":true,"sequence":sequence,"actions":actions}),None);
    apply(6,json!([
        {"sequence":4,"kind":"create","node":{"id":"s","name":"Source","class_name":"AudioPlayer","parent":"ws"}},
        {"sequence":5,"kind":"create","node":{"id":"t","name":"Sink","class_name":"AudioEmitter","parent":"ws"}},
        {"sequence":6,"kind":"create","node":{"id":"w","name":"Link","class_name":"Wire","parent":"ws",
            "properties":{"SourceInstance":{"$ref":"s"},"TargetInstance":{"$ref":"t"}}}}
    ]))?;
    lua.load(r#"
        src, wire, changes = workspace.Source, workspace.Link, {}
        assert(wire.Connected)
        oldSink = workspace.Sink.WiringChanged:Connect(function()
            error("replacement folder received WiringChanged")
        end)
        oldWire = wire:GetPropertyChangedSignal("Connected"):Connect(function()
            assert(wire:IsA("Wire"), "replacement folder received Connected")
        end)
        src.WiringChanged:Connect(function(on,pin,w)
            assert(pin=="Output" and w==wire)
            table.insert(changes,tostring(on))
        end)
    "#).exec()?;
    for (seq,id,class) in [(7,"t","Folder"),(8,"t","AudioEmitter"),(9,"w","Folder")] {
        apply(seq,json!([{"sequence":seq,"kind":"create","node":{
            "id":id,"name":"Replacement","class_name":class,"parent":"ws"}}]))?;
        assert_eq!(lua.load("return #src:GetConnectedWires('Output')").eval::<usize>()?,
            usize::from(seq==8),"after replacement {seq}");
        let step = super::scheduler::step(&lua,&queue,Instant::now(),Duration::from_secs(1));
        assert!(step.errors.is_empty(),"replacement {seq}: {:?}",step.errors);
        if seq == 7 {
            lua.load(r#"
                assert(not oldSink.Connected and oldWire.Connected)
                replacement = workspace.Replacement.Changed:Connect(function() end)
                assert(replacement.Connected)
            "#).exec()?;
        }
    }
    lua.load("assert(not replacement.Connected and not oldWire.Connected)").exec()?;
    lua.load("assert(table.concat(changes,',')=='false,true,false',table.concat(changes,','))").exec()
}

#[test]
fn audio_received_wires_resolve_late_endpoints_and_publish_after_commit() -> mlua::Result<()> {
    use std::time::{Duration, Instant};

    let lua = Lua::new();
    let world = fixture();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &world)?;
    let apply = |sequence: u64, actions: Json| super::world::apply_delta_with_lua(
        &lua, &world, &json!({"version":1,"delta":true,"sequence":sequence,"actions":actions}), None
    );
    apply(5, json!([
        {"sequence":4,"kind":"create","node":{"id":"mic","name":"Source","class_name":"AudioPlayer","parent":"ws"}},
        {"sequence":5,"kind":"create","node":{"id":"wire","name":"Route","class_name":"Wire","parent":"ws",
            "properties":{"SourceInstance":{"$ref":"mic"},"TargetInstance":{"$ref":"speaker"}}}}
    ]))?;
    lua.load(r#"
        source, route = workspace.Source, workspace.Route
        assert(not route.Connected and #source:GetConnectedWires("Output") == 0)
        transitions = {}
        source.WiringChanged:Connect(function(...) table.insert(transitions, {...}) end)
    "#).exec()?;
    apply(6, json!([
        {"sequence":6,"kind":"create","node":{"id":"speaker","name":"Speaker","class_name":"AudioEmitter","parent":"ws"}}
    ]))?;
    lua.load("speaker = workspace.Speaker; assert(route.Connected and speaker:GetConnectedWires('Input')[1] == route)").exec()?;
    assert!(apply(8, json!([
        {"sequence":7,"kind":"set","id":"wire","property":"SourceName","value":"NoOutput"},
        {"sequence":8,"kind":"create","node":{"name":"MissingId"}}
    ])).is_err());
    lua.load("assert(route.Connected)").exec()?;
    apply(7, json!([{"sequence":7,"kind":"set","id":"wire","fields":{"SourceName":"NoOutput"}}]))?;
    lua.load("assert(not route.Connected)").exec()?;
    apply(8, json!([{"sequence":8,"kind":"set","id":"wire","property":"SourceName","value":"Output"}]))?;
    lua.load("assert(route.Connected)").exec()?;
    apply(9, json!([{"sequence":9,"kind":"destroy","id":"wire"}]))?;
    let step = super::scheduler::step(&lua, &queue, Instant::now(), Duration::from_secs(1));
    assert!(step.errors.is_empty(), "{:?}", step.errors);
    lua.load(r#"
        assert(not route.Connected and #source:GetConnectedWires("Output") == 0)
        assert(#transitions == 4, #transitions)
        for i, e in transitions do
            assert(e[1] == (i % 2 == 1) and e[2] == "Output" and e[3] == route and e[4] == speaker)
        end
    "#).exec()
}

#[test]
fn audio_interaction_queries_are_symmetric_follow_groups_and_exclude_removed_nodes() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local emitter = Instance.new("AudioEmitter", workspace.Part)
        local listener = Instance.new("AudioListener", workspace.Part)
        local other = Instance.new("AudioListener", workspace.Part)
        other.AudioInteractionGroup = "Music"
        local first = emitter:GetInteractingListeners()
        assert(#first == 1 and first[1] == listener)
        assert(listener:GetInteractingEmitters()[1] == emitter and #other:GetInteractingEmitters() == 0)
        table.clear(first)
        assert(emitter:GetInteractingListeners()[1] == listener)
        emitter.AudioInteractionGroup = "Music"
        assert(emitter:GetInteractingListeners()[1] == other and #listener:GetInteractingEmitters() == 0)
        listener.AudioInteractionGroup = "Music"
        assert(#emitter:GetInteractingListeners() == 2)
        other:Destroy()
        assert(emitter:GetInteractingListeners()[1] == listener and #emitter:GetInteractingListeners() == 1)
        emitter:Destroy()
        assert(#listener:GetInteractingEmitters() == 0)
    "#).exec()
}

#[test]
fn particle_sequence_defaults_preserve_keypoints_and_instance_overrides() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local a, b = Instance.new("ParticleEmitter"), Instance.new("ParticleEmitter")
        for name, value in {
            AlphaErosion=0, BaseWarpStrength=1, DetailScrollSpeedX=0, DetailScrollSpeedY=0,
            DetailSize=1, DetailSquash=0, DetailWarpStrength=1, WarpScrollSpeedX=0,
            WarpScrollSpeedY=0, WarpSize=1, WarpSquash=0
        } do
            local sequence = a[name]
            assert(typeof(sequence)=="NumberSequence", name)
            local points=sequence.Keypoints
            assert(#points==2 and points[1].Time==0 and points[2].Time==1, name)
            for _, point in points do
                assert(point.Value==value and point.Envelope==0,name)
            end
            a[name]=NumberSequence.new(.25,.75)
            assert(a[name].Keypoints[2].Value==.75 and b[name].Keypoints[2].Value==value,name)
        end
        assert(a:Clone().WarpSize.Keypoints[1].Value==.25)
    "#).exec()
}

#[test]
fn audio_world_frames_follow_parent_and_explicit_position_sources() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r##"
        local part = Instance.new("Part", workspace)
        local offset = Instance.new("Attachment", part)
        local camera = Instance.new("Camera", workspace)
        offset.CFrame = CFrame.new(1, 2, 3) * CFrame.Angles(.2, 0, 0)
        camera.CFrame = CFrame.new(8, 3, 2) * CFrame.Angles(0, .5, 0)
        for class, mode in {AudioEmitter=Enum.EmitterPositionType, AudioListener=Enum.ListenerPositionType} do
            local node = Instance.new(class)
            assert(select("#", node:GetWorldCFrame()) == 1 and node:GetWorldCFrame() == nil)
            node.Parent = part
            assert(node:GetWorldCFrame() == part.CFrame)
            node.Parent = offset
            part.CFrame = CFrame.new(4, 5, 6) * CFrame.Angles(0, 0, .4)
            assert(node:GetWorldCFrame() == offset.WorldCFrame)
            node.PositionType = mode.Instance
            assert(node:GetWorldCFrame() == nil)
            node.PositionInstance = camera
            assert(node:GetWorldCFrame() == camera.CFrame)
            node.PositionInstance = part
            part.CFrame = CFrame.new(42, 0, 0)
            assert(node:GetWorldCFrame() == part.CFrame)
            node.PositionType = mode.Parent
            assert(node:GetWorldCFrame() == offset.WorldCFrame)
            node.Parent = workspace
            assert(node:GetWorldCFrame() == nil)
        end
    "##).exec()
}

#[test]
fn audio_distance_accepts_partial_attachment_positions_without_inventing_rotation() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    world.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"kind":"create","sequence":4,"node":{"id":"socket","class_name":"Attachment",
         "name":"Socket","parent":"p","properties":{"CFrame":{"$cframe":{"position":[0,0,-2]}}}}}
    ]}), None).unwrap();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local p = workspace.Part
        p.CFrame = CFrame.new(0,0,2)
        local socket = p.Socket
        local ear = Instance.new("Part",workspace)
        ear.CFrame = CFrame.new(0,0,-8)
        local e,l = Instance.new("AudioEmitter",socket),Instance.new("AudioListener",ear)
        assert(socket.WorldPosition == Vector3.zero)
        assert(e:GetWorldCFrame() == nil)
        assert(e:GetAudibilityFor(l) == 0.5, "distance only")
        local jaw = Instance.new("Bone",p)
        socket.Parent = jaw
        jaw.Transform = CFrame.new(0,0,-4)
        assert(l:GetAudibilityFor(e) == 1, "animated parent")
        e:SetAngleAttenuation({[0]=1,[180]=0})
        assert(e:GetAudibilityFor(l) == 0, "missing direction")
        socket.CFrame = CFrame.new(0,0,-2)
        assert(e:GetAudibilityFor(l) == 1, "restored direction")
    "#).exec()
}

#[test]
fn audio_tracks_animated_source_and_listener_through_nested_sockets() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local part=Instance.new("Part",workspace)
        part.CFrame=CFrame.identity
        local jaw=Instance.new("Bone",part)
        local mount=Instance.new("Attachment",jaw)
        local tip=Instance.new("Attachment",mount)
        local ear=Instance.new("Bone",part)
        ear.CFrame=CFrame.new(0,0,-8)
        local e=Instance.new("AudioEmitter",tip)
        local l=Instance.new("AudioListener",workspace)
        l.PositionType=Enum.ListenerPositionType.Instance
        l.PositionInstance=ear
        e:SetAngleAttenuation({[0]=1,[180]=0})
        local function check(want)
            local actual=e:GetAudibilityFor(l)
            assert(math.abs(actual-want)<.00001,tostring(actual).." vs "..want)
            assert(l:GetAudibilityFor(e)==actual)
        end
        check(.5)
        jaw.Transform=CFrame.new(0,0,-4)
        check(1)
        ear.Transform=CFrame.new(0,0,-4)
        check(.5)
        jaw.Transform=jaw.Transform*CFrame.Angles(0,math.pi/2,0)
        check(.25)
        assert(e:GetWorldCFrame()==jaw.TransformedWorldCFrame)
        assert(l:GetWorldCFrame()==ear.TransformedWorldCFrame)
        assert(tip.WorldCFrame==CFrame.identity)
        mount.Parent=part
        check(1/3)
        ear:Destroy()
        check(0)
    "#).exec()
}

#[test]
fn audio_audibility_combines_both_distance_and_angle_curves_in_world_space() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local a, b = Instance.new("Part", workspace), Instance.new("Part", workspace)
        local offset = Instance.new("Attachment", a)
        a.CFrame = CFrame.new(0, 0, 2)
        offset.CFrame = CFrame.new(0, 0, -2)
        b.CFrame = CFrame.new(0, 0, -8)
        local emitter, listener = Instance.new("AudioEmitter", offset), Instance.new("AudioListener", b)
        local function both(expected)
            local x, y = emitter:GetAudibilityFor(listener), listener:GetAudibilityFor(emitter)
            assert(x == y and math.abs(x - expected) < 0.00001, tostring(x) .. " vs " .. tostring(expected))
        end
        both(0.5)
        emitter:SetDistanceAttenuation({[2] = 1, [14] = 0})
        listener:SetDistanceAttenuation({[8] = 0.25})
        emitter:SetAngleAttenuation({[0] = 1, [180] = 0})
        listener:SetAngleAttenuation({[0] = 1, [180] = 0.5})
        both(0.0625)
        a.CFrame = CFrame.new(0, 0, 0)
        offset.CFrame = CFrame.Angles(0, math.pi/2, 0)
        both(0.03125)
        offset.CFrame = CFrame.Angles(0, math.pi, 0)
        both(0)
        offset.CFrame = CFrame.new()
        b.CFrame = CFrame.new(0, 0, -20)
        both(0)
        b.CFrame = CFrame.new(0, 0, -1)
        both(0.125)
        listener.AudioInteractionGroup = "Other"
        both(0)
        assert(not pcall(function() listener:GetAudibilityFor(b) end))
        assert(not pcall(function() emitter:GetAudibilityFor(emitter) end))
    "#).exec()
}

#[test]
fn audio_audibility_presets_respect_bounds_and_explicit_position_instances() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local a, b = Instance.new("Part", workspace), Instance.new("Part", workspace)
        a.CFrame, b.CFrame = CFrame.new(), CFrame.new(0, 0, -10)
        local e, l = Instance.new("AudioEmitter", workspace), Instance.new("AudioListener", workspace)
        e.PositionType = Enum.EmitterPositionType.Instance
        l.PositionType = Enum.ListenerPositionType.Instance
        e.PositionInstance = a
        assert(l:GetAudibilityFor(e) == 0)
        l.PositionInstance = b
        e:SetDistanceAttenuation({[1] = 0.125})
        e.DistanceAttenuationBounds = NumberRange.new(4, 16)
        local function volume(mode,expected)
            e.DistanceAttenuationMode = Enum.DistanceAttenuationMode[mode]
            assert(math.abs(l:GetAudibilityFor(e) - expected) < 0.00001, mode)
        end
        volume("Custom", 0.125)
        volume("Linear", 0.5)
        volume("LinearSquared", 0.25)
        volume("Inverse", 0.4)
        volume("InverseTapered", 0.25)
        b.CFrame = CFrame.new(0,0,-4)
        volume("Inverse", 1)
        b.CFrame = CFrame.new(0,0,-16)
        volume("Inverse", 0)
        b.CFrame = CFrame.new(0,0,-5)
        volume("InverseTapered", 0.8)
        b:Destroy()
        assert(e:GetAudibilityFor(l) == 0)
    "#).exec()
}

#[test]
fn sound_listener_round_trips_all_modes_and_rejects_invalid_targets_atomically() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local sound = game:GetService("SoundService")
        local mode = Enum.ListenerType
        local function check(kind, target)
            local k, t = sound:GetListener()
            assert(k == kind and t == target)
        end
        check(mode.Camera, nil)
        local cf = CFrame.new(7, -10, 5) * CFrame.Angles(1, 2, 3)
        sound:SetListener(mode.CFrame, cf)
        check(mode.CFrame, cf)
        assert(not pcall(function() sound:SetListener(mode.CFrame, workspace.Part) end))
        assert(not pcall(function() sound:SetListener(mode.ObjectCFrame, Instance.new("Folder")) end))
        assert(not pcall(function() sound:SetListener(mode.ObjectPosition) end))
        check(mode.CFrame, cf)
        for _, kind in {mode.ObjectPosition,mode.ObjectCFrame} do
            sound:SetListener(kind, workspace.Part)
            check(kind, workspace.Part)
        end
        sound:SetListener(mode.Camera)
        check(mode.Camera, nil)
        sound:SetListener(mode.Camera, nil)
        check(mode.Camera, nil)
    "#).exec()
}

#[test]
#[ignore = "manual late match and miss benchmark"]
fn measure_late_child_matches() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    let query = lua.load(r#"
        local root = Instance.new("Folder", workspace)
        for i=1,4095 do Instance.new("IntValue", root) end
        local last = Instance.new("Folder", root)
        last.Name = "Target"
        return function()
            assert(root:FindFirstChild("Target", true) == last)
            assert(root:FindFirstChild("Absent", true) == nil)
            assert(root:FindFirstChildWhichIsA("Folder", true) == last)
            assert(root:FindFirstChildWhichIsA("BasePart", true) == nil)
        end
    "#).eval::<mlua::Function>()?;
    query.call::<()>(())?;
    for _ in 0..3 {
        let start = std::time::Instant::now();
        for _ in 0..30 { query.call::<()>(())?; }
        eprintln!("full query late matches: {:?}", start.elapsed()/30);
    }
    Ok(())
}

#[test]
#[ignore = "manual early match benchmark"]
fn measure_early_child_matches() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    let query = lua.load(r#"
        local root = Instance.new("Folder", workspace)
        local first = Instance.new("IntValue", root)
        first.Name = "Target"
        for i=1,4095 do Instance.new("IntValue", root) end
        return function()
            assert(root:FindFirstChild("Target", true) == first)
            assert(root:FindFirstChildWhichIsA("ValueBase", true) == first)
            assert(root:FindFirstChildWhichIsA("ValueBase") == first)
            assert(root:FindFirstChildOfClass("IntValue") == first)
        end
    "#).eval::<mlua::Function>()?;
    query.call::<()>(())?;
    for _ in 0..3 {
        let start = std::time::Instant::now();
        for _ in 0..50 { query.call::<()>(())?; }
        eprintln!("full query early matches: {:?}", start.elapsed()/50);
    }
    Ok(())
}

#[test]
fn deep_ancestry_agrees_with_engine_membership_after_reparent() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local parent = workspace
        for i=1,300 do
            parent = Instance.new("Folder", parent)
            if i == 100 then middle = parent end
        end
        leaf = Instance.new("Part", parent)
        assert(leaf:IsDescendantOf(workspace) and workspace:IsAncestorOf(leaf))
        assert(leaf:FindFirstAncestorOfClass("Workspace") == workspace)
    "#).exec()?;
    let id = instance_id(&lua.globals().get::<Value>("leaf")?).unwrap();
    assert!(super::world::is_inside(&world, &id, "ws"));
    lua.load(r#"
        middle.Parent = nil
        middle.Name = "Detached"
        assert(not leaf:IsDescendantOf(workspace) and not workspace:IsAncestorOf(leaf))
        assert(leaf:FindFirstAncestor("Detached") == middle)
        assert(leaf:FindFirstAncestorOfClass("Workspace") == nil)
    "#).exec()?;
    assert!(!super::world::is_inside(&world, &id, "ws"));
    Ok(())
}

#[test]
fn cyclic_ancestry_does_not_report_self_or_expand_full_names() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.globals().set("part", instance(&lua, &world, "p")?)?;
    world.borrow_mut().nodes.get_mut("ws").unwrap().parent = Some("p".into());
    lua.load(r#"
        assert(not part:IsDescendantOf(part) and not part:IsAncestorOf(part))
        assert(part:FindFirstAncestor("Part") == nil)
        assert(part:FindFirstAncestor("missing") == nil)
        assert(not pcall(function() part:GetFullName() end))
    "#).exec()
}

#[test]
fn unicode_names_do_not_alias_non_utf8_bytes() -> mlua::Result<()> {
    let ctx = fixture();
    let lua = Lua::new();
    super::install_bindings(&lua, &ctx)?;
    lua.load(r#"
        local parent = workspace.Part
        local unicode, raw = utf8.char(0x10FFC8), string.char(200)
        local a, b = Instance.new("Folder", parent), Instance.new("Folder", parent)
        a.Name, b.Name = unicode, raw
        assert(a.Name == unicode and b.Name == raw, "name round trip")
        assert(parent[unicode] == a and parent[raw] == b, "index")
        assert(parent:FindFirstChild(unicode) == a and parent:FindFirstChild(raw) == b, "lookup")
        assert(parent:WaitForChild(raw) == b and parent:WaitForChild(unicode) == a, "wait")
        b.Parent = a
        b.Name = raw .. unicode .. string.char(255)
        assert(b:GetFullName() == "Workspace.Part." .. unicode .. "." .. raw .. unicode .. string.char(255))
        assert(b:Clone().Name == b.Name)
    "#).exec()
}

#[test]
fn renamed_children_keep_byte_names_in_cached_searches_and_waits() -> mlua::Result<()> {
    let ctx = fixture();
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched)?;
    super::install_bindings(&lua, &ctx)?;
    lua.load(r#"
        parent = workspace.Part
        item = Instance.new("Folder", parent)
        leaf = Instance.new("Folder", item)
        target = "Café" .. string.char(200, 255)
        assert(parent:FindFirstChild("Folder") == item)
        assert(not workspace:FindFirstChild(target, true))
        task.spawn(function() waited = parent:WaitForChild(target, 10) end)
    "#).exec()?;
    let pump = || {
        let report = super::scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_millis(100));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    };
    pump();
    lua.load(r#"
        item.Name = target
        assert(item.Name == target)
        assert(parent:FindFirstChild("Folder") == nil)
        assert(parent:FindFirstChild(target) == item)
        assert(workspace:FindFirstChild(target, true) == item)
        assert(leaf:FindFirstAncestor(target) == item)
        assert(parent[target] == item)
        assert(item:GetFullName() == "Workspace.Part." .. target)
        assert(parent:WaitForChild(target) == item)
    "#).exec()?;
    pump();
    lua.load("assert(waited == item)").exec()
}

#[test]
fn recursive_search_cache_separates_names_classes_and_roots() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local a, b = Instance.new("Folder", workspace), Instance.new("Folder", workspace)
        local group = Instance.new("Folder", a)
        local named = Instance.new("IntValue", group)
        named.Name = "BasePart"
        local part = Instance.new("Part", group)
        for i = 1, 3 do
            assert(a:FindFirstChild("BasePart", true) == named)
            assert(a:FindFirstChildWhichIsA("BasePart", true) == part)
            assert(a:FindFirstChild("BasePart") == nil)
            assert(b:FindFirstChildWhichIsA("BasePart", true) == nil)
            assert(b:FindFirstChild("BasePart", true) == nil)
        end
        group.Parent = b
        assert(b:FindFirstChild("BasePart") == nil)
        assert(b:FindFirstChildWhichIsA("BasePart", true) == part)
        assert(b:FindFirstChild("BasePart", true) == named)
        assert(a:FindFirstChild("BasePart", true) == nil)
        named.Name = "New"
        assert(b:FindFirstChild("BasePart", true) == nil)
        part:Destroy()
        assert(b:FindFirstChildWhichIsA("BasePart", true) == nil)
        for i = 1, 32 do assert(not b:FindFirstChild("missing"..i, true)) end
        assert(b:FindFirstChild("New", true) == named)
    "#).exec()
}

#[test]
fn child_search_keeps_breadth_first_order_through_mutations() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local root = Instance.new("Folder", workspace)
        local folder = Instance.new("Folder", root)
        local deep = Instance.new("IntValue", folder)
        local direct = Instance.new("IntValue", root)
        deep.Name, direct.Name = "Same", "Same"
        assert(root:FindFirstChild("Same", true) == direct)
        assert(root:FindFirstChildWhichIsA("ValueBase", true) == direct)
        assert(root:FindFirstChildOfClass("ValueBase") == nil)
        direct.Name = "Moved"
        assert(root:FindFirstChild("Same", true) == deep)
        assert(root:FindFirstChild("Same") == nil)
        direct.Parent = folder
        assert(root:FindFirstChildOfClass("IntValue", true) == nil)
        assert(root:FindFirstChildWhichIsA("ValueBase") == nil)
        assert(root:FindFirstChildWhichIsA("ValueBase", true) == deep)
        deep:Destroy()
        assert(root:FindFirstChild("Same", true) == nil)
        assert(root:FindFirstChildWhichIsA("ValueBase", true) == direct)
    "#).exec()
}

#[test]
#[ignore = "manual Luau child array benchmark"]
fn measure_full_child_array() -> mlua::Result<()> {
    measure_instance_array("GetChildren")
}

#[test]
#[ignore = "manual full Luau instance traversal benchmark"]
fn measure_full_descendant_array() -> mlua::Result<()> {
    measure_instance_array("GetDescendants")
}

fn measure_instance_array(method: &str) -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    let query = lua.load(r#"
        local root = Instance.new("Folder", workspace)
        for i=1,4096 do Instance.new("IntValue", root) end
        local keep = root:METHOD()
        return function()
            local result = root:METHOD()
            assert(#result == 4096 and result[4096] == keep[4096])
        end
    "#.replace("METHOD", method)).eval::<mlua::Function>()?;
    for _ in 0..3 {
        let start = std::time::Instant::now();
        for _ in 0..100 { query.call::<()>(())?; }
        eprintln!("full query {method}: {:?}", start.elapsed()/100);
    }
    Ok(())
}

#[test]
fn descendant_array_survives_reparenting_and_returns_fresh_tables() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local root = Instance.new("Folder", workspace)
        local a = Instance.new("Folder", root)
        local leaf = Instance.new("IntValue", a)
        local b = Instance.new("Folder", root)
        for _ = 1, 10 do
            local children = root:GetChildren()
            assert(#children == 2 and children[1] == a and children[2] == b)
        end
        local before = root:GetDescendants()
        local direct = root:GetChildren()
        assert(#direct == 2 and direct[1] == a and direct[2] == b)
        direct[1] = nil
        assert(root:GetChildren()[1] == a)
        assert(#before == 3 and before[1] == a and before[2] == b and before[3] == leaf)
        before[1] = nil
        leaf.Parent = b
        a:Destroy()
        assert(#root:GetChildren() == 1 and root:GetChildren()[1] == b)
        assert(b:GetChildren()[1] == leaf and direct[2] == b)
        local after = root:GetDescendants()
        assert(#after == 2 and after[1] == b and after[2] == leaf)
        assert(before[2] == b and before[3] == leaf)
    "#).exec()
}

#[test]
fn instance_query_descendants_compares_numbers_without_coercing_other_types() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local folder = Instance.new("Folder", workspace)
        local a, b, c = Instance.new("Part",folder), Instance.new("Part",folder), Instance.new("Part",folder)
        a.Transparency, b.Transparency, c.Transparency = 0.25, 0.5, 1
        a:SetAttribute("Score", -2)
        b:SetAttribute("Score", 4)
        c:SetAttribute("Score", "4")
        local function only(query, obj)
            local list = folder:QueryDescendants(query)
            assert(#list == 1 and list[1] == obj, query)
        end
        only("Part[Transparency >= 0.5][Transparency < 1]", b)
        only("BasePart[$Score <= -2]", a)
        only("Part[$Score>-1]", b)
        only("Part:not([$Score < 5])", c)
        only("Part[$Score = '4']", c)
        only("Part[Transparency > 5e-1]", c)
        assert(#folder:QueryDescendants("Part[Anchored>0]") == 0)
        for _, q in {"Part[$Score >= '4']", "Part[Transparency <]", "Part[$Score => 0]", "Part[Name < true]"} do
            assert(not pcall(function() folder:QueryDescendants(q) end), q)
        end
    "#).exec()
}

#[test]
fn instance_query_descendants_radius_uses_root_world_positions_and_current_model_pivots() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local folder = Instance.new("Folder", workspace)
        local hero = Instance.new("Model", folder)
        local root = Instance.new("Part", hero)
        root.Name, root.CFrame = "Root", CFrame.new(-5, 0, -4)
        hero.PrimaryPart = root
        local a, b = Instance.new("Part", folder), Instance.new("Part", folder)
        a:AddTag("Coin")
        b:AddTag("Coin")
        a.CFrame, b.CFrame = CFrame.new(-2,4,-4), CFrame.new(2,0,-4)
        local outside = Instance.new("Part", workspace)
        outside.Name, outside.CFrame = "Root", b.CFrame
        local query = "BasePart.Coin:in-radius(5, Model:has(> Part#Root), Part#Root)"
        local list = folder:QueryDescendants(query)
        assert(#list == 1 and list[1] == a)
        root.CFrame = b.CFrame
        list = folder:QueryDescendants(query)
        assert(#list == 1 and list[1] == b)
        assert(#folder:QueryDescendants("Part.Coin:in-radius(0, #Root)") == 1)
        assert(#folder:QueryDescendants("Part.Coin:in-radius(8, #Missing)") == 0)
        for _, q in {":in-radius(-1, Part)", ":in-radius(4)", ":in-radius(5,)", ":in-radius(hello, Part)"} do
            assert(not pcall(function() folder:QueryDescendants(q) end), q)
        end
    "#).exec()
}

#[test]
fn description_emotes_are_snapshots_and_changed_events_have_normalized_records() -> mlua::Result<()> {
    use std::time::{Duration, Instant};

    let lua = Lua::new();
    let world = fixture();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &world)?;
    lua.load(
        r#"
        desc = Instance.new("HumanoidDescription")
        changes, equipped = {}, {}
        desc.EmotesChanged:Connect(function(t) table.insert(changes, t) end)
        desc.EquippedEmotesChanged:Connect(function(t) table.insert(equipped, t) end)
        assert(next(desc:GetEmotes()) == nil and next(desc:GetEquippedEmotes()) == nil)
        desc:RemoveEmote("Absent")
        local source = {Salute = {3360689775}, Agree = {4849487550}}
        desc:SetEmotes(source)
        source.Salute[1] = 5
        desc:AddEmote("Salute", 4849495710)
        local emotes = desc:GetEmotes()
        assert(#emotes.Salute == 2 and emotes.Salute[1] == 3360689775 and emotes.Salute[2] == 4849495710)
        emotes.Salute[1] = 6
        desc:AddEmote("Agree", 4849487550)
        desc:SetEquippedEmotes({"Salute", "Agree"})
        local slots = desc:GetEquippedEmotes()
        assert(slots[1].Slot == 1 and slots[1].Name == "Salute")
        assert(slots[2].Slot == 2 and slots[2].Name == "Agree")
        slots[1].Name = "Other"
        assert(desc:GetEquippedEmotes()[1].Name == "Salute")
        desc:SetEquippedEmotes({{Name = "Agree", Slot = 4}})
        local copy = desc:Clone()
        desc:RemoveEmote("Salute")
        desc:RemoveEmote("Salute")
        assert(desc:GetEmotes().Salute == nil and desc:GetEmotes().Agree[1] == 4849487550)
        assert(copy:GetEmotes().Salute[1] == 3360689775)
        assert(copy:GetEquippedEmotes()[1].Slot == 4)
        desc:SetEquippedEmotes({})
        assert(next(desc:GetEquippedEmotes()) == nil)
    "#,
    )
    .exec()?;
    let step = super::scheduler::step(&lua, &queue, Instant::now(), Duration::from_secs(1));
    assert!(step.errors.is_empty(), "{:?}", step.errors);
    lua.load(
        r#"
        assert(#changes == 4 and #equipped == 3)
        assert(#changes[1].Salute == 1 and changes[1].Salute[1] == 3360689775)
        assert(#changes[2].Salute == 2 and changes[2].Salute[1] == 3360689775)
        assert(changes[3].Agree[1] == 4849487550 and changes[4].Salute == nil)
        changes[4].Agree[1] = 0
        assert(desc:GetEmotes().Agree[1] == 4849487550)
        assert(equipped[1][1].Name == "Salute" and equipped[1][2].Slot == 2)
        assert(equipped[2][1].Name == "Agree" and equipped[2][1].Slot == 4)
        assert(next(equipped[3]) == nil)
    "#,
    )
    .exec()
}

#[test]
fn description_bad_emote_lists_do_not_partially_replace_existing_entries() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    super::install_bindings(&lua, &world)?;
    lua.load(
        r#"
        local desc = Instance.new("HumanoidDescription")
        desc:SetEmotes({["$vector3"] = {1,2,3}})
        assert(desc:GetEmotes()["$vector3"][1] == 1)
        desc:AddEmote("Wave", 1234567890123)
        desc:SetEquippedEmotes({"Wave"})
        assert(not pcall(function() desc:AddEmote("Bad") end))
        assert(not pcall(function() desc:SetEmotes({Wave = {1}, Bad = "no"}) end))
        assert(not pcall(function() desc:SetEmotes({Bad = {[1] = 1, [3] = 3}}) end))
        assert(not pcall(function() desc:SetEquippedEmotes({{Name = "Wave"}}) end))
        assert(desc:GetEmotes().Wave[1] == 1234567890123)
        assert(desc:GetEquippedEmotes()[1].Name == "Wave")
        desc:SetEmotes({})
        assert(next(desc:GetEmotes()) == nil)
    "#,
    )
    .exec()
}

#[test]
fn instance_tostring_uses_current_name_independent_of_parent_identity() {
    let lua = Lua::new();
    let ctx = fixture();
    super::world::install(&lua, &ctx).unwrap();
    lua.load(r#"
        local part = workspace.Part
        assert(tostring(part) == 'Part')
        assert(workspace:GetFullName() == 'Workspace')
        assert(part:GetFullName() == 'Workspace.Part')
        part.Name = 'renamed'
        assert(tostring(part) == 'renamed')
        part.Parent = nil
        assert(tostring(part) == 'renamed')
        assert(part:GetFullName() == 'renamed')
        part:Destroy()
        assert(tostring(part) == 'renamed')
        local humanoid = Instance.new('Humanoid')
        humanoid.Parent = workspace
        local function capture() return humanoid end
        assert(tostring(capture()) == 'Humanoid')
        local folder = Instance.new('Folder')
        folder.Name = 'detached'
        humanoid.Parent = folder
        assert(humanoid:GetFullName() == 'detached.Humanoid')
    "#).exec().unwrap();
}

#[test]
fn player_character_default_is_nil_only_for_complete_received_creates() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;

    let snapshot = json!({"version":1,"sequence":1,"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"complete","class_name":"Player","name":"Complete","parent":"game",
            "received_creation_complete":true,"properties":{}},
        {"id":"explicit_nil","class_name":"Player","name":"ExplicitNil","parent":"game",
            "received_creation_complete":true,"properties":{"Character":null}},
        {"id":"explicit_ref","class_name":"Player","name":"ExplicitRef","parent":"game",
            "received_creation_complete":true,"properties":{"Character":{"$ref":"character"}}},
        {"id":"partial","class_name":"Player","name":"Partial","parent":"game",
            "received_creation_complete":false,"properties":{}},
        {"id":"character","class_name":"Model","name":"Character","parent":"game","properties":{}}
    ]});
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
    let projection = ProjectionContext::new(&schema, HashMap::new()).unwrap();
    let store = WorldStore::from_snapshot(&snapshot).unwrap();
    let view = SharedWorldView::projected(store.view(), projection);

    for shared in [false, true] {
        let world = Rc::new(RefCell::new(
            World::from_snapshot(&snapshot, shared.then_some(&view)).unwrap(),
        ));
        assert_eq!(
            get_property(&world, "complete", "Character").unwrap(),
            Json::Null
        );
        assert_eq!(
            get_property(&world, "explicit_nil", "Character").unwrap(),
            Json::Null
        );
        assert_eq!(
            get_property(&world, "explicit_ref", "Character").unwrap(),
            json!({"$ref":"character"})
        );
        assert!(get_property(&world, "partial", "Character").is_err());
    }
}

#[test]
fn received_complete_player_defaults_match_pinned_values_and_explicit_receipts() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;

    let snapshot = json!({"version":1,"sequence":1,"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"defaults","class_name":"Player","name":"Defaults","parent":"game",
            "received_creation_complete":true,"properties":{}},
        {"id":"explicit","class_name":"Player","name":"Explicit","parent":"game",
            "received_creation_complete":true,"properties":{
                "CameraMinZoomDistance":3.0,"DevEnableMouseLock":false,
                "CameraMode":{"$enum":{"type":"CameraMode","name":"LockFirstPerson","value":1}}}},
        {"id":"partial","class_name":"Player","name":"Partial","parent":"game",
            "received_creation_complete":false,"properties":{}}
    ]});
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
    let projection = ProjectionContext::new(&schema, HashMap::new()).unwrap();
    let store = WorldStore::from_snapshot(&snapshot).unwrap();
    let view = SharedWorldView::projected(store.view(), projection);
    let defaults = [
        ("CameraMinZoomDistance", json!(0.5)),
        ("CameraMaxZoomDistance", json!(400.0)),
        ("DevEnableMouseLock", json!(true)),
        (
            "CameraMode",
            json!({"$enum":{"type":"CameraMode","name":"Classic","value":0}}),
        ),
        (
            "DevCameraOcclusionMode",
            json!({"$enum":{"type":"DevCameraOcclusionMode","name":"Zoom","value":0}}),
        ),
        (
            "DevComputerCameraMode",
            json!({"$enum":{"type":"DevComputerCameraMovementMode","name":"UserChoice","value":0}}),
        ),
        (
            "DevTouchCameraMode",
            json!({"$enum":{"type":"DevTouchCameraMovementMode","name":"UserChoice","value":0}}),
        ),
        (
            "DevComputerMovementMode",
            json!({"$enum":{"type":"DevComputerMovementMode","name":"UserChoice","value":0}}),
        ),
        (
            "DevTouchMovementMode",
            json!({"$enum":{"type":"DevTouchMovementMode","name":"UserChoice","value":0}}),
        ),
    ];

    for shared in [false, true] {
        let world = Rc::new(RefCell::new(
            World::from_snapshot(&snapshot, shared.then_some(&view)).unwrap(),
        ));
        for (key, expected) in &defaults {
            assert_eq!(
                get_property(&world, "defaults", key).unwrap(),
                expected.clone(),
                "{key}, shared={shared}"
            );
        }
        assert_eq!(
            get_property(&world, "explicit", "CameraMinZoomDistance").unwrap(),
            json!(3.0)
        );
        assert_eq!(
            get_property(&world, "explicit", "DevEnableMouseLock").unwrap(),
            json!(false)
        );
        assert_eq!(
            get_property(&world, "explicit", "CameraMode").unwrap(),
            json!({"$enum":{"type":"CameraMode","name":"LockFirstPerson","value":1}})
        );
        for (key, _) in &defaults {
            assert!(
                get_property(&world, "partial", key).is_err(),
                "{key}, shared={shared}"
            );
        }
    }
}

#[test]
fn completed_received_models_get_private_initial_scale_one() -> mlua::Result<()> {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;

    let snapshot = json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
        {"id":"model","class_name":"Model","name":"Model","parent":"ws",
            "received_creation_complete":true,"properties":{}},
        {"id":"actor","class_name":"Actor","name":"Actor","parent":"ws",
            "received_creation_complete":true,"properties":{}},
        {"id":"explicit","class_name":"Model","name":"Explicit","parent":"ws",
            "received_creation_complete":true,"properties":{"Scale":2.5}},
        {"id":"partial","class_name":"Model","name":"Partial","parent":"ws",
            "received_creation_complete":false,"properties":{}},
        {"id":"part","class_name":"Part","name":"Part","parent":"model",
            "received_creation_complete":true,"properties":{
                "Size":{"$vector3":[2.0,3.0,4.0]},
                "CFrame":{"$cframe":{"position":[1,2,3],"rotation":[1,0,0,0,1,0,0,0,1]}}}}
    ]});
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
    let projection = ProjectionContext::new(&schema, HashMap::new()).unwrap();
    let store = WorldStore::from_snapshot(&snapshot).unwrap();
    let view = SharedWorldView::projected(store.view(), projection);

    for shared in [false, true] {
        let world = Rc::new(RefCell::new(
            World::from_snapshot(&snapshot, shared.then_some(&view)).unwrap(),
        ));
        let before_size = get_property(&world, "part", "Size").unwrap();
        let before_frame = get_property(&world, "part", "CFrame").unwrap();
        let lua = Lua::new();
        super::world::install(&lua, &world)?;
        super::movement::install(&lua, &world)?;
        lua.load(r#"
            assert(workspace.Model:GetScale() == 1)
            assert(workspace.Actor:GetScale() == 1)
            assert(workspace.Explicit:GetScale() == 2.5)
            assert(not pcall(function() return workspace.Model.Scale end))
            assert(not pcall(function() workspace.Model.Scale = 2 end))
            assert(not pcall(function() return workspace.Partial:GetScale() end))
        "#).exec()?;
        assert_eq!(get_property(&world, "part", "Size").unwrap(), before_size);
        assert_eq!(
            get_property(&world, "part", "CFrame").unwrap(),
            before_frame
        );
    }
    Ok(())
}

#[test]
fn received_character_reference_still_fires_character_added() -> mlua::Result<()> {
    use std::time::{Duration, Instant};

    let snapshot = json!({"version":1,"sequence":1,"services":{"Players":"players"},
    "nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{}},
        {"id":"player","class_name":"Player","name":"Tester","parent":"players",
            "received_creation_complete":true,"properties":{}}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let scheduler = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &scheduler)?;
    super::signals::install(&lua, &world)?;
    super::world::install(&lua, &world)?;
    lua.load(
        r#"
        local player = game:GetService("Players"):FindFirstChild("Tester")
        added = nil
        player.CharacterAdded:Connect(function(character) added = character end)
    "#,
    )
    .exec()?;

    let delta = json!({"version":1,"delta":true,"sequence":3,"actions":[
        {"sequence":2,"kind":"create","node":{"id":"character","class_name":"Model",
            "name":"Character","parent":"game","received_creation_complete":true,"properties":{}}},
        {"sequence":3,"kind":"set","id":"player","property":"Character","value":{"$ref":"character"}}
    ]});
    super::world::apply_delta_with_lua(&lua, &world, &delta, None)?;
    for _ in 0..3 {
        let report =
            super::scheduler::step(&lua, &scheduler, Instant::now(), Duration::from_millis(20));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    assert!(lua
        .load("return added == game:FindFirstChild('Character')")
        .eval::<bool>()?);
    Ok(())
}

fn transaction_state(world: &WorldRef) -> Json {
    let order = super::world::ordered_ids(world);
    let world = world.borrow();
    let nodes = world
        .nodes
        .iter()
        .map(|(id, node)| {
            (
                id.clone(),
                json!({
                    "id":node.id, "class":node.class_name, "name":node.name, "parent":node.parent,
                    "destroyed":node.destroyed, "server_owned":node.server_owned,
                    "properties":node.properties, "overrides":node.local_overrides,
                    "attributes":node.attributes, "attributes_known":node.attributes_known,
                    "revisions":node.revisions, "local_revision":node.local_revision,
                    "tags":node.collection_tags, "tags_known":node.collection_tags_known,
                }),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    json!({"nodes":nodes,"order":order,"services":world.services,
        "snapshot":world.snapshot.to_json(),"sequence":world.sequence,"effects":world.effects})
}

#[test]
fn property_names_survive_startup_and_queued_renames() -> mlua::Result<()> {
    for startup in [false, true] {
        let rows = [
            json!({"id":"plain","class_name":"Folder","parent":"p","properties":{"Name":"Plain"}}),
            json!({"id":"hex","class_name":"Folder","parent":"p","properties":{"Name":{"$bytes_hex":"50696e67"}}}),
            json!({"id":"explicit","class_name":"Folder","parent":"p","name":"Explicit","properties":{"Name":"Other"}}),
        ];
        let ctx = if startup {
            let mut nodes = vec![json!({"id":"game","class_name":"DataModel","name":"game"}),
                json!({"id":"ws","class_name":"Workspace","parent":"game"}),
                json!({"id":"p","class_name":"Part","parent":"ws"})];
            nodes.extend(rows);
            Rc::new(RefCell::new(World::from_snapshot(&json!({
                "version":1,"sequence":3,"services":{"Workspace":"ws"},"nodes":nodes
            }), None).unwrap()))
        } else {
            let ctx = fixture();
            ctx.borrow_mut().tolerate_unknown_sets = true;
            let mut actions = vec![json!({"sequence":4,"kind":"set","id":"hex","fields":{"Name":"Old"}})];
            actions.extend(rows.into_iter().enumerate().map(|(i, node)|
                json!({"sequence":5+i,"kind":"create","node":node})));
            ctx.borrow_mut().apply_delta(&json!({
                "version":1,"delta":true,"sequence":7,"actions":actions
            }), None).unwrap();
            ctx
        };
        let lua = Lua::new();
        super::world::install(&lua, &ctx)?;
        lua.load(r#"
            local p = workspace.Part
            for _, name in {"Plain", "Ping", "Explicit"} do
                local child = p:FindFirstChild(name)
                assert(child and child.Name == name, name)
            end
            assert(not p:FindFirstChild("Old") and not p:FindFirstChild("Other"))
        "#).exec()?;
    }
    Ok(())
}

#[test]
fn streamed_omitted_names_match_constructor_lookups() -> mlua::Result<()> {
    let ctx = fixture();
    let lua = Lua::new();
    super::world::install(&lua, &ctx)?;
    super::world::apply_delta_with_lua(&lua, &ctx, &json!({
        "version":1,"delta":true,"sequence":7,"actions":[
            {"kind":"create","sequence":4,"node":{"id":"blur","class_name":"BlurEffect","parent":"p"}},
            {"kind":"create","sequence":5,"node":{"id":"event","class_name":"BindableEvent","parent":"p"}},
            {"kind":"create","sequence":6,"node":{"id":"value","class_name":"StringValue","parent":"p"}},
            {"kind":"create","sequence":7,"node":{"id":"explicit","class_name":"BlurEffect","name":"BlurEffect","parent":"p"}}
        ]
    }), None)?;
    lua.load(r#"
        local parent = workspace.Part
        for name, class in pairs({Blur="BlurEffect", Event="BindableEvent", Value="StringValue"}) do
            local item = parent:FindFirstChild(name)
            assert(item and item.ClassName == class and item.Name == name, name)
        end
        assert(parent.BlurEffect ~= parent.Blur)
    "#).exec()
}

#[test]
fn early_parent_notifies_waiters_and_hierarchy_together() -> mlua::Result<()> {
    use std::time::{Duration, Instant};
    for (same_batch, normalized) in [(false, false), (true, false), (false, true), (true, true)] {
        let ctx = fixture();
        ctx.borrow_mut().tolerate_unknown_sets = true;
        let lua = Lua::new();
        let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
        super::scheduler::install(&lua, &sched)?;
        super::world::install(&lua, &ctx)?;
        lua.load(r#"
            child, descendant, woke = 0, 0, 0
            workspace.Part.ChildAdded:Connect(function(item)
                assert(item.Name == "Late")
                child += 1
            end)
            workspace.Part.DescendantAdded:Connect(function(item)
                assert(item == workspace.Part.Late)
                descendant += 1
            end)
            task.spawn(function()
                assert(workspace.Part:WaitForChild("Late") == workspace.Part.Late)
                woke += 1
            end)
        "#).exec()?;
        let step = || {
            let report = super::scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
            assert!(report.errors.is_empty(), "{:?}", report.errors);
        };
        step();
        let early = json!({"kind":"set","sequence":4,"id":"late","fields":{"Name":"Late","Parent":{"$ref":"p"}}});
        let mut create = json!({"kind":"create","sequence":5,"node":{"id":"late","class_name":"Folder"}});
        if normalized {
            create["node"]["name"] = json!("Folder");
            create["node"]["_default_name"] = json!(true);
        }
        let actions = if same_batch { vec![early, create] } else {
            super::world::apply_delta_with_lua(&lua, &ctx, &json!({
                "version":1,"delta":true,"sequence":4,"actions":[early]
            }), None)?;
            step();
            assert_eq!(lua.load("return child + descendant + woke").eval::<i32>()?, 0);
            vec![create]
        };
        super::world::apply_delta_with_lua(&lua, &ctx, &json!({
            "version":1,"delta":true,"sequence":5,"actions":actions
        }), None)?;
        step();
        assert_eq!(lua.load("return child, descendant, woke").eval::<(i32,i32,i32)>()?, (1,1,1));
    }
    Ok(())
}

#[test]
fn early_attributes_are_visible_to_child_added_without_claiming_a_complete_map() -> mlua::Result<()> {
    use std::time::{Duration, Instant};
    let ctx = fixture();
    ctx.borrow_mut().tolerate_unknown_sets = true;
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched)?;
    super::world::install(&lua, &ctx)?;
    lua.load(r#"
        workspace.Part.ChildAdded:Connect(function(item)
            observed = item:GetAttribute("Score")
            assert(not pcall(function() return item:GetAttributes() end))
        end)
    "#).exec()?;
    let apply = |sequence, actions| super::world::apply_delta_with_lua(&lua, &ctx,
        &json!({"version":1,"delta":true,"sequence":sequence,"actions":actions}), None);
    apply(5, json!([
        {"kind":"attribute","sequence":4,"id":"late","attribute_update":{"name":"Score","known":true,"value":7}},
        {"kind":"attribute","sequence":5,"id":"late","attribute_update":{"name":"Gone","known":true,"value":2}}
    ]))?;
    assert!(apply(7, json!([
        {"kind":"create","sequence":6,"node":{"id":"late","class_name":"Folder","parent":"p"}},
        {"kind":"invalid","sequence":7}
    ])).is_err());
    apply(8, json!([
        {"kind":"attribute","sequence":6,"id":"late","attribute_update":{"name":"Gone","known":true,"value":null}},
        {"kind":"attribute","sequence":7,"id":"late","attribute_update":{"name":"Other","known":true,"value":9}},
        {"kind":"create","sequence":8,"node":{"id":"late","class_name":"Folder","parent":"p"}}
    ]))?;
    let step = super::scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert!(step.errors.is_empty(), "{:?}", step.errors);
    assert_eq!(lua.globals().get::<Option<i32>>("observed")?, Some(7));
    let world = ctx.borrow();
    assert_eq!(world.nodes.attribute("late", "Gone"), Some(Json::Null));
    assert_eq!(world.nodes.attribute("late", "Other"), Some(json!(9)));
    Ok(())
}

#[test]
fn early_attribute_cancellation_removal_and_snapshot_precedence() {
    let ctx = fixture();
    let mut world = ctx.borrow_mut();
    world.tolerate_unknown_sets = true;
    let actions = ["unknown", "removed", "complete", "partial"].iter().enumerate()
        .map(|(index, id)| json!({"kind":"attribute","sequence":index + 4,"id":id,
            "attribute_update":{"name":"Score","known":true,"value":7}}))
        .collect::<Vec<_>>();
    world.apply_delta(&json!({"version":1,"delta":true,"sequence":7,"actions":actions}), None).unwrap();
    world.apply_delta(&json!({"version":1,"delta":true,"sequence":9,"actions":[
        {"kind":"attribute","sequence":8,"id":"unknown","attribute_update":{"name":"Score","known":false}},
        {"kind":"remove","sequence":9,"ids":["removed"]}
    ]}), None).unwrap();
    world.apply_delta(&json!({"version":1,"delta":true,"sequence":13,"actions":[
        {"kind":"create","sequence":10,"node":{"id":"unknown","class_name":"Folder"}},
        {"kind":"create","sequence":11,"node":{"id":"removed","class_name":"Folder"}},
        {"kind":"create","sequence":12,"node":{"id":"complete","class_name":"Folder","attributes_known":true,"attributes":{}}},
        {"kind":"create","sequence":13,"node":{"id":"partial","class_name":"Folder","attributes_known":false,"attributes":{"Score":42}}}
    ]}), None).unwrap();
    for id in ["unknown", "removed", "complete"] {
        assert_eq!(world.nodes.attribute(id, "Score"), None, "{id}");
    }
    assert_eq!(world.nodes.attribute("partial", "Score"), Some(json!(42)));
}

#[test]
fn early_properties_are_visible_at_creation_and_never_overwrite_newer_values() {
    let ctx = fixture();
    let mut w = ctx.borrow_mut();
    w.tolerate_unknown_sets = true;
    w.apply_delta(&json!({"version":1,"delta":true,"sequence":5,"actions":[
        {"sequence":4,"kind":"set","id":"late","fields":{"Name":"early","Transparency":0.2,"Anchored":true}},
        {"sequence":5,"kind":"set_property","id":"late","property":"CanCollide","value":false}
    ]}), None).unwrap();
    w.apply_delta(&json!({"version":1,"delta":true,"sequence":8,"actions":[
        {"sequence":6,"kind":"set","id":"late","key":"CastShadow","value":false},
        {"sequence":7,"kind":"create","node":{"id":"late","class_name":"Part","parent":"ws","properties":{"Transparency":0.8}}},
        {"sequence":8,"kind":"set","id":"late","fields":{"Anchored":false}}
    ]}), None).unwrap();
    for sequence in [8, 9] {
        let part = &w.nodes["late"];
        assert_eq!(part.name, "early");
        assert_eq!(part.properties.get("CanCollide"), Some(&json!(false)));
        assert_eq!(part.properties.get("CastShadow"), Some(&json!(false)));
        assert_eq!(part.properties.get("Transparency"), Some(&json!(0.8)));
        assert_eq!(part.properties.get("Anchored"), Some(&json!(false)));
        w.apply_delta(&json!({"version":1,"delta":true,"sequence":sequence,"actions":[]}), None).unwrap();
    }
}

#[test]
fn failed_creation_preserves_prior_writes_for_a_valid_retry() {
    let ctx = fixture();
    let mut w = ctx.borrow_mut();
    w.tolerate_unknown_sets = true;
    w.apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"sequence":4,"kind":"set","id":"late","fields":{"Parent":{"$ref":"ws"},"Name":"queued"}}
    ]}), None).unwrap();
    let mut retry = json!({"version":1,"delta":true,"sequence":5,"actions":[
        {"sequence":5,"kind":"create","node":{"id":"late","class_name":"Folder"}}
    ],"services":{"Workspace":"missing"}});
    assert!(w.apply_delta(&retry, None).is_err());
    assert!(!w.nodes.contains_key("late"));
    retry.as_object_mut().unwrap().remove("services");
    w.apply_delta(&retry, None).unwrap();
    assert_eq!(w.nodes["late"].name, "queued");
    assert_eq!(w.nodes["late"].parent.as_deref(), Some("ws"));
}

#[test]
fn rejected_and_removed_early_properties_do_not_leak_into_later_creations() {
    let ctx = fixture();
    let mut w = ctx.borrow_mut();
    w.tolerate_unknown_sets = true;
    assert!(w.apply_delta(&json!({"version":1,"delta":true,"sequence":5,"actions":[
        {"sequence":4,"kind":"set","id":"late","fields":{"Name":"invalid"}},
        {"sequence":5,"kind":"invalid"}
    ]}), None).is_err());
    w.apply_delta(&json!({"version":1,"delta":true,"sequence":7,"actions":[
        {"sequence":4,"kind":"set","id":"gone","fields":{"Name":"old"}},
        {"sequence":5,"kind":"remove","ids":["gone"]},
        {"sequence":6,"kind":"create","node":{"id":"gone","class_name":"Folder"}},
        {"sequence":7,"kind":"create","node":{"id":"late","class_name":"Folder"}}
    ]}), None).unwrap();
    w.apply_delta(&json!({"version":1,"delta":true,"sequence":8,"actions":[]}), None).unwrap();
    assert_eq!(w.nodes["late"].name, "Folder");
    assert_eq!(w.nodes["gone"].name, "Folder");
}

#[test]
fn failed_receipt_restores_repeated_edits_creates_and_reparented_destroy_subtrees() {
    let world = fixture();
    world.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":5,"actions":[
        {"kind":"create","sequence":4,"node":{"id":"folder","class_name":"Folder","parent":"ws"}},
        {"kind":"create","sequence":5,"node":{"id":"child","class_name":"Part","parent":"p"}}
    ]}), None).unwrap();
    world
        .borrow_mut()
        .nodes
        .get_mut("p")
        .unwrap()
        .local_overrides
        .insert("Name".into(), json!("local name"));
    let before = transaction_state(&world);
    let error = world.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":14,"actions":[
        {"kind":"set","sequence":6,"id":"p","fields":{"Parent":{"$ref":"folder"},"Name":"renamed"}},
        {"kind":"attribute","sequence":7,"id":"p","attribute_update":{"name":"score","known":true,"value":42}},
        {"kind":"set_tags","sequence":8,"id":"p","tags":["changed"]},
        {"kind":"destroy","sequence":9,"id":"folder"},
        {"kind":"create","sequence":10,"node":{"id":"p","class_name":"Folder","parent":"ws"}},
        {"kind":"create","sequence":11,"node":{"id":"new","class_name":"Folder","parent":"p"}},
        {"kind":"set","sequence":12,"id":"new","property":"Name","value":"changed twice"},
        {"kind":"create","sequence":13,"node":{"id":"new","class_name":"Part","parent":"ws"}},
        {"kind":"unsupported","sequence":14}
    ]}), None).unwrap_err();
    assert!(error.contains("unsupported"));
    assert_eq!(transaction_state(&world), before);
}

#[test]
fn late_service_failure_restores_metadata_service_parent_and_graph() {
    let world = fixture();
    world
        .borrow_mut()
        .apply_delta(
            &json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"kind":"create","sequence":4,"node":{"id":"ws2","class_name":"Workspace","parent":null}}
    ],"chat_enabled":false}),
            None,
        )
        .unwrap();
    let before = transaction_state(&world);
    let error = world
        .borrow_mut()
        .apply_delta(
            &json!({"version":1,"delta":true,"sequence":5,
                "chat_enabled":true,"new_metadata":"must disappear",
                "services":{"Workspace":"ws2","ZMissingService":"missing"},
                "actions":[{"kind":"set","sequence":5,"id":"p","property":"Name","value":"changed"}]
            }),
            None,
        )
        .unwrap_err();
    assert!(error.contains("service reference"));
    assert_eq!(transaction_state(&world), before);
}

#[test]
fn successful_small_receipt_preserves_untouched_node_allocations_and_local_effects() {
    let world = fixture();
    let untouched_name = world.borrow().nodes["ws"].name.as_ptr();
    world
        .borrow_mut()
        .effects
        .insert("pending".into(), json!(["keep"]));
    world
        .borrow_mut()
        .apply_delta(
            &json!({"version":1,"delta":true,"sequence":4,"actions":[
                {"kind":"set","sequence":4,"id":"p","fields":{"Name":"updated","Anchored":true}}
            ]}),
            None,
        )
        .unwrap();
    let state = world.borrow();
    assert_eq!(
        state.nodes["ws"].name.as_ptr(),
        untouched_name,
        "a small receipt must not copy unrelated node payloads"
    );
    assert_eq!(state.nodes["p"].name, "updated");
    assert_eq!(state.nodes["p"].properties["Anchored"], json!(true));
    assert_eq!(state.nodes["p"].revisions["Anchored"], json!(4));
    assert_eq!(state.effects["pending"], json!(["keep"]));
    assert_eq!(state.sequence, 4);
}

#[test]
fn cached_children_remain_ordered_independent_and_fresh_after_mutation_and_fork() {
    let world = fixture();
    let mut first = children(&world, "ws");
    first.clear();
    assert_eq!(children(&world, "ws"), vec!["p"]);
    world.borrow_mut().nodes.get_mut("p").unwrap().parent = Some("game".into());
    assert!(children(&world, "ws").is_empty());
    assert_eq!(children(&world, "game"), vec!["ws", "p"]);
    for node in world.borrow_mut().nodes.values_mut() {
        if node.id == "p" {
            node.parent = Some("ws".into());
        }
    }
    assert_eq!(children(&world, "game"), vec!["ws"]);
    assert_eq!(children(&world, "ws"), vec!["p"]);
    let fork = Rc::new(RefCell::new(world.borrow().fork_for_vm()));
    fork.borrow_mut().nodes.get_mut("p").unwrap().destroyed = true;
    assert!(children(&fork, "ws").is_empty());
    assert_eq!(children(&world, "ws"), vec!["p"]);
    let before = transaction_state(&world);
    assert!(world
        .borrow_mut()
        .apply_delta(
            &json!({"version":1,"delta":true,"sequence":5,"actions":[
                {"kind":"destroy","sequence":4,"id":"p"},
                {"kind":"set","sequence":5,"id":"missing","property":"Name","value":"invalid"}
            ]}),
            None
        )
        .is_err());
    assert_eq!(transaction_state(&world), before);
    assert_eq!(children(&world, "ws"), vec!["p"]);
}

#[test]
fn authored_create_reparent_and_destroy_invalidate_sibling_cache() {
    let world = fixture();
    let lua = Lua::new();
    super::signals::install(&lua, &world).unwrap();
    super::world::install(&lua, &world).unwrap();
    lua.load(
        r#"
        assert(#workspace:GetChildren() == 1)
        local folder = Instance.new('Folder', workspace)
        local children = workspace:GetChildren()
        assert(#children == 2 and children[1].Name == 'Part' and children[2] == folder)
        folder.Parent = game
        assert(#workspace:GetChildren() == 1)
        folder.Parent = workspace
        assert(#workspace:GetChildren() == 2)
        folder:Destroy()
        assert(#workspace:GetChildren() == 1)
    "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn local_constructors_and_service_bootstrap_preserve_existing_snapshot_ids() {
    let snapshot = json!({"version":1,"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"local:1","class_name":"Folder","name":"KeepMe","parent":"game",
         "server_owned":false,"properties":{"Archivable":true}}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    super::world::install(&lua, &world).unwrap();
    super::services::install(&lua, &world).unwrap();
    lua.load(
        r#"
        local original = game:FindFirstChild('KeepMe')
        local created = Instance.new('Folder', game)
        local cloned = original:Clone()
        local settings = UserSettings()
        assert(original.Name == 'KeepMe' and original.Parent == game)
        assert(original ~= created and original ~= cloned)
        assert(settings:IsA('UserSettings'))
    "#,
    )
    .exec()
    .unwrap();
    assert_eq!(world.borrow().nodes["local:1"].class_name, "Folder");
    assert_eq!(world.borrow().nodes["local:1"].name, "KeepMe");
}

#[test]
fn registered_service_roots_are_parented_to_game_on_snapshot_and_delta() {
    let snapshot = json!({"version":1,"sequence":3,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":null,"properties":{}},
        {"id":"ws2","class_name":"Workspace","name":"Workspace2","parent":null,"properties":{}}
    ]});
    let mut world = World::from_snapshot(&snapshot, None).unwrap();
    assert_eq!(world.nodes["ws"].parent.as_deref(), Some("game"));

    world
        .apply_delta(
            &json!({"version":1,"delta":true,"sequence":4,"actions":[],"services":{"Workspace":"ws2"}}),
            None,
        )
        .unwrap();
    assert_eq!(world.services["Workspace"], "ws2");
    assert_eq!(world.nodes["ws2"].parent.as_deref(), Some("game"));
}

#[test]
fn reads_received_property_and_reports_missing_without_fabricating_values() {
    let world = fixture();
    assert_eq!(get_property(&world, "p", "Anchored").unwrap(), json!(false));
    assert!(get_property(&world, "p", "Color")
        .unwrap_err()
        .to_string()
        .contains("unavailable in snapshot"));
}

#[test]
fn writes_are_local_overrides_with_expected_mutation_shape() {
    let world = fixture();
    let lua = Lua::new();
    super::signals::install(&lua, &world).unwrap();
    set_property(&lua, &world, "p", "Anchored", json!(true)).unwrap();
    assert_eq!(get_property(&world, "p", "Anchored").unwrap(), json!(true));
    assert_eq!(
        world.borrow().effects["mutations"][0],
        json!({"kind":"set","id":"p","property":"Anchored","value":true})
    );
    assert!(world.borrow().nodes["p"].server_owned);
}

#[test]
fn instance_handles_are_identity_cached_and_hierarchy_is_indexed() {
    let lua = Lua::new();
    let world = fixture();
    let first = instance(&lua, &world, "p").unwrap();
    let second = instance(&lua, &world, "p").unwrap();
    assert_eq!(instance_id(&first), Some("p".into()));
    assert_eq!(instance_id(&second), Some("p".into()));
    let Value::UserData(a) = first else {
        panic!("expected instance userdata")
    };
    let Value::UserData(b) = second else {
        panic!("expected instance userdata")
    };
    assert!(a.to_pointer() == b.to_pointer());
    assert_eq!(children(&world, "ws"), vec!["p"]);
}

#[test]
fn attribute_knowledge_and_deltas_preserve_server_record_ownership() {
    let snapshot = json!({"version":1,"sequence":4,"nodes":[
        {"id":"x","class_name":"Folder","name":"x","parent":null,"attributes_known":true,"attributes":{"tag":"ok"},"properties":{},"server_owned":true}
    ]});
    let mut world = World::from_snapshot(&snapshot, None).unwrap();
    world
        .apply_delta(
            &json!({"version":1,"delta":true,"sequence":5,"actions":[
                {"kind":"set","sequence":5,"id":"x","property":"Name","value":"renamed"}
            ]}),
            None,
        )
        .unwrap();
    assert_eq!(world.nodes["x"].name, "renamed");
    assert!(world.nodes["x"].server_owned);
    assert_eq!(world.nodes["x"].attributes["tag"], json!("ok"));
}

#[test]
fn effect_emitter_appends_without_replacing_prior_entries() {
    let world = fixture();
    emit(&world, "events", json!({"kind":"one"}));
    emit(&world, "events", json!({"kind":"two"}));
    assert_eq!(
        world.borrow().effects["events"].as_array().unwrap().len(),
        2
    );
}

#[test]
fn root_globals_follow_replacement_removal_and_restore_after_property_updates() {
    let world = fixture();
    let lua = Lua::new();
    super::world::install(&lua, &world).unwrap();
    lua.load("original=game; old_workspace=workspace; game=nil; workspace=nil")
        .exec()
        .unwrap();
    super::world::apply_delta_with_lua(
        &lua,
        &world,
        &json!({"version":1,"delta":true,"sequence":4,
        "actions":[{"kind":"set","sequence":4,"id":"p","fields":{"Anchored":true}}]}),
        None,
    )
    .unwrap();
    assert!(lua
        .load("return game==original and workspace==old_workspace")
        .eval::<bool>()
        .unwrap());
    // A repeated ID can replace the root without changing the world size.
    super::world::apply_delta_with_lua(&lua,&world,&json!({"version":1,"delta":true,"sequence":5,
        "actions":[{"kind":"create","sequence":5,"node":{"id":"game","class_name":"Folder","name":"replaced"}}]}),None).unwrap();
    assert!(lua.load("return game==nil").eval::<bool>().unwrap());
    super::world::apply_delta_with_lua(&lua,&world,&json!({"version":1,"delta":true,"sequence":6,
        "actions":[{"kind":"create","sequence":6,"node":{"id":"game","class_name":"DataModel","name":"returned"}}]}),None).unwrap();
    assert_eq!(
        lua.load("return game.Name").eval::<String>().unwrap(),
        "returned"
    );
    // Mutations through the raw world API invalidate the cached sequence too.
    world
        .borrow_mut()
        .apply_delta(
            &json!({"version":1,"delta":true,"sequence":7,
        "actions":[{"kind":"create","sequence":7,"node":{"id":"game","class_name":"Folder"}}]}),
            None,
        )
        .unwrap();
    super::world::apply_delta_with_lua(
        &lua,
        &world,
        &json!({"version":1,"delta":true,"sequence":8,
        "actions":[{"kind":"set","sequence":8,"id":"p","fields":{"Anchored":false}}]}),
        None,
    )
    .unwrap();
    assert!(lua.load("return game==nil").eval::<bool>().unwrap());
}

#[test]
fn local_player_notifications_follow_visible_player_and_service_handoff() -> mlua::Result<()> {
    let root = Rc::new(RefCell::new(World::from_snapshot(&json!({
        "version":1,"sequence":0,"services":{"Players":"early"},
        "nodes":[{"id":"game","class_name":"DataModel","name":"game"},
            {"id":"early","class_name":"Players","name":"Players","parent":"game"},
            {"id":"late","class_name":"Players","name":"Received","parent":"game"},
            {"id":"leaving","class_name":"Player","name":"Leaving","parent":"early"}]
    }),None).unwrap()));
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let setup = |ctx: &WorldRef| -> mlua::Result<_> {
        let lua = Lua::new();
        let q = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
        super::scheduler::install(&lua, &q)?;
        super::install_bindings(&lua, ctx)?;
        lua.load(r#"
            early = game:GetService("Players")
            late = game:FindFirstChild("Received")
            changes, added = {}, 0
            removed = 0
            early.PlayerRemoving:Connect(function() removed += 1 end)
            for _,p in {early,late} do
                changes[p] = ""
                p:GetPropertyChangedSignal("LocalPlayer"):Connect(function()
                    changes[p] ..= if p.LocalPlayer then "P" else "-"
                end)
            end
            late.PlayerAdded:Connect(function(p) if p == late.LocalPlayer then added += 1 end end)
        "#).exec()?;
        Ok((lua,q))
    };
    let (lua, q) = setup(&root)?;
    let (peer, pq) = setup(&actor)?;
    let player = json!({"id":"user","class_name":"Player","name":"Test","parent":"late"});
    for delta in [
        json!({"version":1,"delta":true,"sequence":2,"local_player":"user","services":{"Players":"late"},
            "actions":[{"kind":"set","sequence":1,"id":"leaving","fields":{"Parent":null}},
                       {"kind":"create","sequence":2,"node":player}]}),
        json!({"version":1,"delta":true,"sequence":3,
            "actions":[{"kind":"remove","sequence":3,"id":"user"}]}),
        json!({"version":1,"delta":true,"sequence":4,"local_player":null,"actions":[]}),
        json!({"version":1,"delta":true,"sequence":5,"local_player":"user",
            "actions":[{"kind":"create","sequence":5,"node":player}]}),
    ] {
        super::world::apply_delta_with_lua(&lua,&root,&delta,None)?;
        super::world::sync_actor_fork_with_lua(&peer,&actor,&root,delta["actions"].as_array().unwrap())?;
        for (vm,queue) in [(&lua,&q),(&peer,&pq)] {
            let report = super::scheduler::step(vm,queue,std::time::Instant::now(),std::time::Duration::from_millis(100));
            assert!(report.errors.is_empty(), "{:?}",report.errors);
            let expected = match delta["sequence"].as_u64().unwrap() {
                2 => ("P","P",1), 3 | 4 => ("P-","P-",1), _ => ("P-P","P-P",2),
            };
            assert_eq!(vm.globals().get::<i32>("removed")?, 1);
            assert_eq!(vm.load("return changes[early],changes[late],added").eval::<(String,String,i32)>()?,
                (expected.0.into(), expected.1.into(), expected.2));
        }
    }
    Ok(())
}

#[test]
fn early_replicated_first_listeners_survive_received_service_handoff() -> mlua::Result<()> {
    for mapped in [false,true] {
        check_replicated_first_handoff(mapped)?;
    }
    Ok(())
}

fn check_replicated_first_handoff(mapped: bool) -> mlua::Result<()> {
    let root = fixture();
    let setup = |ctx: &WorldRef| -> mlua::Result<_> {
        let lua = Lua::new();
        let q = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
        super::scheduler::install(&lua, &q)?;
        super::install_bindings(&lua, ctx)?;
        let early = super::world::ensure_client_service(&lua, ctx, "ReplicatedFirst")?;
        let id = instance_id(&early).unwrap();
        lua.globals().set("first", super::signals::signal(&lua, ctx, &id, "FinishedReplicating")?)?;
        lua.globals().set("gone", super::signals::signal(&lua, ctx, &id, "DefaultLoadingGuiRemoved")?)?;
        lua.load(r#"
            earlyCount, removed, lateCount, resumed = 0, 0, 0, 0
            task.spawn(function() first:Wait(); resumed += 1 end)
            first:Connect(function() earlyCount += 1 end)
            gone:Connect(function() removed += 1 end)
        "#).exec()?;
        super::scheduler::step(&lua,&q,std::time::Instant::now(),std::time::Duration::from_millis(100));
        Ok((lua,q))
    };
    let (lua, q) = setup(&root)?;
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let (peer, pq) = setup(&actor)?;
    let create = json!({"kind":"create","sequence":4,"node":{
        "id":"received","class_name":"ReplicatedFirst","name":"ReplicatedFirst",
        "parent":"game","server_owned":true}});
    let mut delta = json!({"version":1,"delta":true,"sequence":4,"actions":[create]});
    if mapped {
        delta["services"] = json!({"ReplicatedFirst":"received"});
    }
    super::world::apply_delta_with_lua(&lua,&root,&delta,None)?;
    super::world::sync_actor_fork_with_lua(&peer,&actor,&root,&[create])?;
    for (vm,ctx) in [(&lua,&root),(&peer,&actor)] {
        let received = vm.load("return game:GetService('ReplicatedFirst')").eval::<Value>()?;
        assert_eq!(instance_id(&received).as_deref(),Some("received"));
        vm.globals().set("late",super::signals::signal(vm,ctx,"received","FinishedReplicating")?)?;
        vm.load("late:Connect(function() lateCount += 1 end)").exec()?;
    }
    for sequence in [5,6] {
        super::world::apply_delta_with_lua(&lua,&root,&json!({"version":1,"delta":true,
            "sequence":sequence,"actions":[],"replicated_first_complete":true}),None)?;
        super::world::sync_actor_fork_with_lua(&peer,&actor,&root,&[])?;
        lua.load("game:GetService('ReplicatedFirst'):RemoveDefaultLoadingScreen()").exec()?;
        for (vm,ctx,queue) in [(&lua,&root,&q),(&peer,&actor,&pq)] {
            super::services::tick(vm,ctx)?;
            super::scheduler::step(vm,queue,std::time::Instant::now(),std::time::Duration::from_millis(100));
            assert_eq!(vm.load("return earlyCount,lateCount,removed,resumed").eval::<(i32,i32,i32,i32)>()?,(1,1,1,1));
        }
    }
    Ok(())
}

#[test]
fn actor_sees_session_defaults_appear_and_disappear_with_player_binding() -> mlua::Result<()> {
    let snapshot = json!({"version":1,"sequence":0,
        "session_player":{"user":7,"properties":{"CharacterAppearanceId":83,"AccountAge":0}},
        "nodes":[{"id":"game","class_name":"DataModel","name":"game"},
            {"id":"p","class_name":"Player","name":"Tester","parent":"game",
             "received_creation_complete":true,"properties":{"UserId":7}}]});
    let root = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::world::install(&lua, &actor)?;
    super::signals::install(&lua, &actor)?;
    super::services::install(&lua, &actor)?;
    lua.load(r#"
        events = ""
        local player = game.Tester
        player.Changed:Connect(function(key)
            if key == "CharacterAppearanceId" then events ..= player.CharacterAppearanceId .. ";" end
            if key == "AccountAge" then events ..= "age;" end
        end)
    "#).exec()?;
    for (seq, id, expected) in [(1, Some("p"), "83;"), (2, Some("p"), "83;"), (3, None, "83;7;")] {
        root.borrow_mut().snapshot["local_player"] = json!(id);
        super::world::sync_actor_fork_with_lua(&lua, &actor, &root, &[])?;
        super::scheduler::step(&lua, &queue, std::time::Instant::now(), std::time::Duration::from_millis(100));
        assert_eq!(lua.globals().get::<String>("events")?, expected, "step {seq}");
    }
    Ok(())
}

#[test]
fn replicated_first_load_and_dismissal_reach_each_vm_once() -> mlua::Result<()> {
    let snapshot = json!({"version":1,"sequence":0,"initial_replication_complete":false,
        "services":{"ReplicatedFirst":"rf"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"rf","parent":"game","class_name":"ReplicatedFirst","name":"ReplicatedFirst"}
        ]});
    let root = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let setup = |ctx: &WorldRef| -> mlua::Result<_> {
        let lua = Lua::new();
        let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
        super::scheduler::install(&lua, &queue)?;
        super::world::install(&lua, ctx)?;
        super::signals::install(&lua, ctx)?;
        super::services::install(&lua, ctx)?;
        for key in ["FinishedReplicating","RemoveDefaultLoadingGuiSignal","DefaultLoadingGuiRemoved"] {
            lua.globals().set(key, super::signals::signal(&lua, ctx, "rf", key)?)?;
        }
        lua.load(r#"
            events = ""
            FinishedReplicating:Connect(function() events ..= "F" end)
            RemoveDefaultLoadingGuiSignal:Connect(function() events ..= "R" end)
            DefaultLoadingGuiRemoved:Connect(function() events ..= "D" end)
            game.Loaded:Connect(function() events ..= "L" end)
        "#).exec()?;
        Ok((lua, queue))
    };
    let (lua, queue) = setup(&root)?;
    let (peer, peer_queue) = setup(&actor)?;
    for seq in 1..=6 {
        let revision = root.borrow().actor_runnable_revision;
        let delta = json!({"version":1,"sequence":seq,"delta":true,"actions":[],
            "replicated_first_complete":seq != 2 && seq != 5,
            "initial_replication_complete":seq >= 3 && seq != 5});
        super::world::apply_delta_with_lua(&lua,&root,&delta,None)?;
        assert_eq!(root.borrow().actor_runnable_revision != revision, matches!(seq, 1 | 3));
        super::world::sync_actor_fork_with_lua(&peer,&actor,&root,&[])?;
        if seq <= 2 {
            peer.load("game:GetService('ReplicatedFirst'):RemoveDefaultLoadingScreen()").exec()?;
        }
        for (vm,ctx,q) in [(&lua,&root,&queue),(&peer,&actor,&peer_queue)] {
            super::services::tick(vm,ctx)?;
            super::scheduler::step(vm, q, std::time::Instant::now(), std::time::Duration::from_millis(100));
            assert_eq!(vm.globals().get::<String>("events")?, if seq < 3 { "FRD" } else { "FRDL" });
            assert!(super::lifecycle::replicated_first_ready(&ctx.borrow()));
            assert_eq!(vm.load("return game:IsLoaded()").eval::<bool>()?, seq >= 3);
        }
    }
    let late = Rc::new(RefCell::new(root.borrow().fork_for_actor("late")));
    let (vm, q) = setup(&late)?;
    vm.load("game:GetService('ReplicatedFirst'):RemoveDefaultLoadingScreen()").exec()?;
    super::services::tick(&vm, &late)?;
    super::scheduler::step(&vm, &q, std::time::Instant::now(), std::time::Duration::from_millis(100));
    assert_eq!(vm.globals().get::<String>("events")?, "");
    Ok(())
}

#[test]
fn loaded_resumes_waiters_registered_before_the_received_datamodel() -> mlua::Result<()> {
    use std::time::{Duration, Instant};
    for same_batch in [false, true] {
        let world = Rc::new(RefCell::new(World::from_snapshot(
            &json!({"version":1,"sequence":0,"initial_replication_complete":false,"nodes":[]}),
            None,
        ).unwrap()));
        let lua = Lua::new();
        let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
        super::scheduler::install(&lua, &sched)?;
        super::world::install(&lua, &world)?;
        lua.load(r#"
            early, late, resumed = 0, 0, 0
            game.Loaded:Connect(function() early += 1 end)
            task.spawn(function() game.Loaded:Wait(); resumed += 1 end)
        "#).exec()?;
        let step = || {
            let report = super::scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
            assert!(report.errors.is_empty(), "{:?}", report.errors);
        };
        step();
        super::world::apply_delta_with_lua(&lua, &world, &json!({
            "version":1,"delta":true,"sequence":1,"initial_replication_complete":same_batch,
            "actions":[{"kind":"create","sequence":1,"node":{"id":"real","class_name":"DataModel","name":"received"}}]
        }), None)?;
        step();
        lua.load("assert(game.Name == 'received'); game.Loaded:Connect(function() late += 1 end)").exec()?;
        if !same_batch {
            lua.load("assert(early == 0 and resumed == 0)").exec()?;
        }
        for sequence in [2, 3] {
            super::world::apply_delta_with_lua(&lua, &world, &json!({
                "version":1,"delta":true,"sequence":sequence,"initial_replication_complete":true,"actions":[]
            }), None)?;
            step();
        }
        assert_eq!(lua.load("return early, resumed, late").eval::<(i32,i32,i32)>()?,
                   (1, 1, i32::from(!same_batch)));
    }
    Ok(())
}

#[test]
fn service_adoption_notifies_parent_and_ancestry_once_in_each_vm() -> mlua::Result<()> {
    let root = Rc::new(RefCell::new(World::from_snapshot(&json!({
        "version":1,"sequence":0,"services":{"RunService":"run"},"nodes":[
            {"id":"run","name":"RunService","class_name":"RunService","server_owned":false}
        ]
    }), None).unwrap()));
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let journal_actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("journal")));
    let setup = |ctx: &WorldRef| -> mlua::Result<_> {
        let lua = Lua::new();
        let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
        super::scheduler::install(&lua, &queue)?;
        super::world::install(&lua, ctx)?;
        super::signals::install(&lua, ctx)?;
        lua.load(r#"
            local service = game:GetService("RunService")
            events = ""
            game.ChildRemoved:Connect(function(child)
                if child == service then events ..= "R" end
            end)
            service.AncestryChanged:Connect(function(child, parent)
                assert(child == service and parent == game)
                events ..= "A"
            end)
            service:GetPropertyChangedSignal("Parent"):Connect(function()
                assert(service.Parent == game)
                events ..= "P"
            end)
        "#).exec()?;
        Ok((lua, queue))
    };
    let (lua, queue) = setup(&root)?;
    let (peer, peer_queue) = setup(&actor)?;
    let (journal_vm, journal_queue) = setup(&journal_actor)?;
    let mut delta = json!({"version":1,"sequence":1,"delta":true,"actions":[
        {"kind":"create","sequence":1,"node":{"id":"real","name":"received","class_name":"DataModel"}}
    ],"services":{"Workspace":"missing"}});
    assert!(super::world::apply_delta_with_lua(&lua, &root, &delta, None).is_err());
    delta.as_object_mut().unwrap().remove("services");
    super::world::apply_delta_with_lua(&lua, &root, &delta, None)?;
    let journal = [json!({"kind":"set","id":"run","fields":{"Parent":{"$ref":"real"}}})];
    for pass in 0..2 {
        super::world::sync_actor_fork_with_lua(&peer, &actor, &root, &[])?;
        super::world::sync_actor_fork_with_lua(&journal_vm, &journal_actor, &root,
            if pass == 0 { &journal } else { &[] })?;
        for (vm, q) in [(&lua,&queue),(&peer,&peer_queue),(&journal_vm,&journal_queue)] {
            let report = super::scheduler::step(vm, q, std::time::Instant::now(), std::time::Duration::from_millis(100));
            assert!(report.errors.is_empty(), "{:?}", report.errors);
            assert_eq!(vm.globals().get::<String>("events")?, "RAP");
        }
    }
    let replacement = json!({"version":1,"delta":true,"sequence":3,"actions":[
        {"kind":"destroy","sequence":2,"id":"real"},
        {"kind":"create","sequence":3,"node":{"id":"next","name":"next","class_name":"DataModel"}}
    ]});
    super::world::apply_delta_with_lua(&lua, &root, &replacement, None)?;
    super::world::sync_actor_fork_with_lua(&peer, &actor, &root, &[])?;
    super::world::sync_actor_fork_with_lua(&journal_vm, &journal_actor, &root,
        replacement["actions"].as_array().unwrap())?;
    for (vm, q) in [(&lua,&queue),(&peer,&peer_queue),(&journal_vm,&journal_queue)] {
        let report = super::scheduler::step(vm, q, std::time::Instant::now(), std::time::Duration::from_millis(100));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(vm.globals().get::<String>("events")?, "RAPAP");
    }
    let removal = json!({"version":1,"delta":true,"sequence":4,
        "actions":[{"kind":"destroy","sequence":4,"id":"next"}]});
    super::world::apply_delta_with_lua(&lua, &root, &removal, None)?;
    super::world::sync_actor_fork_with_lua(&peer, &actor, &root, &[])?;
    super::world::sync_actor_fork_with_lua(&journal_vm, &journal_actor, &root,
        removal["actions"].as_array().unwrap())?;
    for (vm, q) in [(&lua,&queue),(&peer,&peer_queue),(&journal_vm,&journal_queue)] {
        let report = super::scheduler::step(vm, q, std::time::Instant::now(), std::time::Duration::from_millis(100));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(vm.globals().get::<String>("events")?, "RAPAPAP");
    }
    Ok(())
}

#[test]
fn early_engine_services_follow_received_game_without_losing_listeners() -> mlua::Result<()> {
    let ctx = Rc::new(RefCell::new(World::from_snapshot(
        &json!({"version":1,"sequence":0,"nodes":[]}), None,
    ).unwrap()));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::world::install(&lua, &ctx)?;
    super::signals::install(&lua, &ctx)?;
    super::services::install(&lua, &ctx)?;
    lua.load(r#"
        early = game:GetService("RunService")
        assert(early.Parent == game)
        ticks = 0
        early.Heartbeat:Connect(function() ticks += 1 end)
    "#).exec()?;
    super::world::apply_delta_with_lua(&lua, &ctx, &json!({
        "version":1,"delta":true,"sequence":2,"actions":[
            {"kind":"create","sequence":1,"node":{"id":"real","class_name":"DataModel","name":"received"}},
            {"kind":"create","sequence":2,"node":{"id":"light","class_name":"Lighting",
                "name":"Lighting","parent":"real","server_owned":true}}
        ]
    }), None)?;
    lua.load(r#"
        assert(game.Name == "received" and early.Parent == game)
        assert(game:GetService("RunService") == early and game:FindService("RunService") == early)
        assert(game:GetService("Lighting") == game:FindService("Lighting"))
        assert(game:GetService("Lighting").Parent == game)
        assert(game:GetService("TweenService").Parent == game)
    "#).exec()?;
    let run = ctx.borrow().services["RunService"].clone();
    super::signals::fire(&lua, &ctx, &run, "Heartbeat", mlua::MultiValue::new())?;
    super::scheduler::step(&lua, &queue, std::time::Instant::now(), std::time::Duration::from_millis(100));
    assert_eq!(lua.globals().get::<i32>("ticks")?, 1);
    lua.load(r#"
        moved = 0
        early.AncestryChanged:Connect(function(child, parent)
            assert(child == early and parent == game)
            moved += 1
        end)
    "#).exec()?;
    let mut removal = json!({"version":1,"delta":true,"sequence":3,
        "actions":[{"kind":"destroy","sequence":3,"id":"real"}],
        "services":{"Workspace":"missing"}});
    assert!(super::world::apply_delta_with_lua(&lua, &ctx, &removal, None).is_err());
    lua.load("assert(early.Parent == game and game.Name == 'received')").exec()?;
    removal.as_object_mut().unwrap().remove("services");
    super::world::apply_delta_with_lua(&lua, &ctx, &removal, None)?;
    lua.load("assert(early.Parent == game and game:GetService('RunService') == early)").exec()?;
    assert!(!ctx.borrow().nodes.is_live("light"));
    super::signals::fire(&lua, &ctx, &run, "Heartbeat", mlua::MultiValue::new())?;
    super::scheduler::step(&lua, &queue, std::time::Instant::now(), std::time::Duration::from_millis(100));
    assert_eq!(lua.globals().get::<i32>("ticks")?, 2);
    assert_eq!(lua.globals().get::<i32>("moved")?, 1);
    Ok(())
}

#[test]
fn actor_globals_follow_root_replacements_before_and_after_loading() -> mlua::Result<()> {
    let root = Rc::new(RefCell::new(World::from_snapshot(&json!({
        "version":1,"sequence":0,"initial_replication_complete":false,
        "services":{"Workspace":"one"},"nodes":[
            {"id":"__world_snapshot_datamodel__","class_name":"DataModel","name":"fallback"},
            {"id":"one","class_name":"Workspace","name":"one"},
            {"id":"two","class_name":"Workspace","name":"two"}
        ]
    }), None).unwrap()));
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("worker")));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::world::install(&lua, &actor)?;
    lua.load("assert(game.Name=='fallback' and workspace.Name=='one')").exec()?;
    for (sequence, actions, ws, game) in [
        (1, json!([{"kind":"create","sequence":1,"node":{
            "id":"real","class_name":"DataModel","name":"received"}}]), "one", "received"),
        (2, json!([]), "one", "received"),
        (3, json!([]), "two", "received"),
        (4, json!([{"kind":"destroy","sequence":4,"id":"real"}]), "one", "fallback"),
    ] {
        let delta = json!({"version":1,"delta":true,"sequence":sequence,"actions":actions,
            "initial_replication_complete":sequence >= 2,"services":{"Workspace":ws}});
        root.borrow_mut().apply_delta(&delta, None).unwrap();
        super::world::sync_actor_fork_with_lua(&lua, &actor, &root, &[])?;
        if sequence == 3 {
            lua.load("assert(workspace.Parent == game)").exec()?;
        }
        assert_eq!(lua.load("return game.Name, workspace.Name").eval::<(String,String)>()?,
            (game.into(), ws.into()), "sequence {sequence}");
    }
    Ok(())
}

#[test]
fn loaded_is_fired_on_the_same_preferred_datamodel_exposed_as_game() {
    use std::time::{Duration, Instant};
    let world = Rc::new(RefCell::new(
        World::from_snapshot(
            &json!({"version":1,"sequence":0,"nodes":[
                {"id":"__world_snapshot_datamodel__","class_name":"DataModel","name":"fallback"}
            ]}),
            None,
        )
        .unwrap(),
    ));
    world.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":1,"actions":[
        {"kind":"create","sequence":1,"node":{"id":"real","class_name":"DataModel","name":"received"}}
    ]}),None).unwrap();
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::world::install(&lua, &world).unwrap();
    lua.load(
        "assert(game.Name=='received'); loaded=0; game.Loaded:Connect(function() loaded+=1 end)",
    )
    .exec()
    .unwrap();
    super::world::apply_delta_with_lua(
        &lua,
        &world,
        &json!({"version":1,"delta":true,"sequence":2,
        "initial_replication_complete":true,"actions":[]}),
        None,
    )
    .unwrap();
    let step = super::scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert!(step.errors.is_empty(), "{:?}", step.errors);
    assert_eq!(lua.globals().get::<i64>("loaded").unwrap(), 1);
    super::world::apply_delta_with_lua(
        &lua,
        &world,
        &json!({"version":1,"delta":true,"sequence":3,
        "actions":[{"kind":"destroy","sequence":3,"id":"real"}]}),
        None,
    )
    .unwrap();
    assert_eq!(
        lua.load("return game.Name").eval::<String>().unwrap(),
        "fallback"
    );
}

#[test]
fn registered_methods_strip_only_the_receiver() {
    fn echo(_lua: &Lua, _ctx: &WorldRef, _id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
        Ok(args)
    }

    let lua = Lua::new();
    let world = fixture();
    register_method(&world, "Part", "Echo", echo);
    super::world::install(&lua, &world).unwrap();
    lua.globals()
        .set("part", instance(&lua, &world, "p").unwrap())
        .unwrap();

    let returned: Value = lua.load("return part:Echo(part)").eval().unwrap();
    assert!(matches!(returned, Value::UserData(_)));

    let error = lua
        .load("return part.Echo('payload')")
        .eval::<Value>()
        .unwrap_err();
    assert!(error.to_string().contains("Expected ':' not '.' calling member function Echo"));
}

#[test]
fn actor_world_sync_preserves_actor_local_nodes_and_overrides() {
    let root = fixture();
    let actor = Rc::new(RefCell::new(root.borrow().fork_for_actor("abc")));
    let lua = Lua::new();
    super::signals::install(&lua, &actor).unwrap();
    super::world::install(&lua, &actor).unwrap();
    let local = super::world::create_instance(&lua, &actor, "Folder", Some("ws")).unwrap();
    let actor_id = instance_id(&local).unwrap();
    assert!(actor_id.starts_with("local:actor:616263:"));
    actor
        .borrow_mut()
        .nodes
        .get_mut("p")
        .unwrap()
        .local_overrides
        .insert("Anchored".into(), json!(true));

    {
        let mut root = root.borrow_mut();
        root.nodes
            .get_mut("p")
            .unwrap()
            .revisions
            .insert("Anchored".into(), 8);
        root.sequence = 8;
    }
    actor.borrow_mut().sync_actor_fork(&root.borrow());

    assert!(actor.borrow().nodes.contains_key(&actor_id));
    assert_eq!(
        actor.borrow().nodes["p"].local_overrides["Anchored"],
        json!(true)
    );
    assert_eq!(actor.borrow().nodes["p"].revisions["Anchored"], json!(8));
    assert_eq!(actor.borrow().sequence, 8);
    assert_eq!(actor.borrow().nodes[&actor_id].class_name, "Folder");
    assert_eq!(actor.borrow().nodes[&actor_id].name, "Folder");
    assert_eq!(
        actor.borrow().nodes[&actor_id].parent.as_deref(),
        Some("ws")
    );
    assert!(super::world::ordered_ids(&actor).contains(&actor_id));
}

#[test]
fn actor_sync_keeps_untouched_received_records_lazy() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;
    let mut nodes = vec![json!({"id":"ws","class_name":"Workspace","name":"Workspace"})];
    for i in 0..1000 {
        nodes.push(json!({"id":format!("p{i}"),"class_name":"Part","name":"Part","parent":"ws","properties":{"Anchored":false}}));
    }
    let store =
        WorldStore::from_snapshot(&json!({"version":1,"sequence":0,"nodes":nodes})).unwrap();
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
    let view = SharedWorldView::projected(
        store.view(),
        ProjectionContext::new(&schema, HashMap::new()).unwrap(),
    );
    let root =
        World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[]}), Some(&view)).unwrap();
    let mut actor = root.fork_for_actor("worker");
    // Runtime setup may materialize service headers; none of the parts should
    // need a wrapper until a script actually reads or writes one.
    let baseline = root.nodes.materialized_count();
    for i in 0..1000 {
        assert!(root.nodes.peek(&format!("p{i}")).is_none());
    }
    actor.sync_actor_fork(&root);
    assert_eq!(actor.nodes.materialized_count(), baseline);
    assert!(actor.nodes.peek("p999").is_none());
    assert_eq!(actor.nodes.materialized_count(), baseline);
    actor
        .nodes
        .get_mut("p0")
        .unwrap()
        .local_overrides
        .insert("Anchored".into(), json!(true));
    actor.sync_actor_fork(&root);
    assert_eq!(actor.nodes.materialized_count(), baseline + 1);
    assert_eq!(actor.nodes["p0"].local_overrides["Anchored"], json!(true));
    assert_eq!(root.nodes.materialized_count(), baseline);
}

#[test]
fn instance_query_descendants_matches_snapshot_classes_names_properties_and_relations() {
    let snapshot = json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
        {"id":"actor","class_name":"Actor","name":"Actor","parent":"ws","properties":{}},
        {"id":"part","class_name":"Part","name":"Probe","parent":"actor","properties":{"Anchored":false},"collection_tags":["probe"]},
        {"id":"other","class_name":"Part","name":"Other","parent":"ws","properties":{"Anchored":true}}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    super::world::install(&lua, &world).unwrap();
    let result: bool = lua
        .load(
            r#"
        local direct = workspace:QueryDescendants("> Actor > Part#Probe[Anchored=false]")
        assert(#direct == 1 and direct[1].Name == "Probe")
        local has = workspace:QueryDescendants("Actor:has(Part)")
        assert(#has == 1 and has[1].ClassName == "Actor")
        local not_other = workspace:QueryDescendants("Part:not(#Other)")
        assert(#not_other == 1 and not_other[1].Name == "Probe")
        return true
    "#,
        )
        .eval()
        .unwrap();
    assert!(result);
}

#[test]
fn thread_identity_capabilities_gate_data_cost_player_creation_and_player_writes() {
    use std::time::{Duration, Instant};
    let snapshot = json!({"version":1,"sequence":0,"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","properties":{}}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let scheduler = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &scheduler).unwrap();
    super::world::install(&lua, &world).unwrap();
    let script = lua.load(r#"
        setthreadidentity(0)
        local ok, message = pcall(function() return game.DataCost end)
        assert(not ok and string.find(tostring(message), 'lacking capability LocalUser', 1, true))

        -- Roblox (checked): a secured method can be indexed (always the same
        -- function) but calling it without the capability fails, whatever self is.
        setthreadidentity(2)
        local getDebugId = game.GetDebugId
        assert(type(getDebugId) == 'function' and game.GetDebugId == getDebugId)
        ok, message = pcall(getDebugId, game)
        assert(not ok and tostring(message) == "The current thread cannot call 'GetDebugId' (lacking capability Plugin)")
        ok, message = pcall(game.getDebugId)
        assert(not ok and tostring(message) == "The current thread cannot call 'GetDebugId' (lacking capability Plugin)")

        setthreadidentity(6)
        ok, message = pcall(Instance.new, 'Player')
        assert(not ok and string.find(tostring(message), 'lacking capability WritePlayer', 1, true))

        setthreadidentity(8)
        local player = Instance.new('Player')
        assert(player:IsA('Player') and player.ClassName == 'Player')
        assert(player.UserId == 0 and player.GameplayPaused == false and player.Parent == nil)

        setthreadidentity(2)
        ok, message = pcall(function() player.GameplayPaused = true end)
        assert(not ok and string.find(tostring(message), 'lacking capability RobloxScript', 1, true))
        assert(player.GameplayPaused == false)

        setthreadidentity(8)
        task.spawn(function()
            child_identity = getthreadidentity()
            child_player_class = Instance.new('Player').ClassName
        end)
    "#).into_function().unwrap();
    let root = super::scheduler::enqueue_with_policy(
        &lua,
        script,
        MultiValue::new(),
        super::scheduler::TaskPolicy::default(),
    )
    .unwrap();
    for _ in 0..8 {
        let report =
            super::scheduler::step(&lua, &scheduler, Instant::now(), Duration::from_millis(20));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    assert!(matches!(
        super::scheduler::take_outcome(&scheduler, &root),
        Some(super::scheduler::TaskOutcome::Completed(_))
    ));
    assert_eq!(lua.globals().get::<i64>("child_identity").unwrap(), 8);
    assert_eq!(
        lua.globals().get::<String>("child_player_class").unwrap(),
        "Player"
    );
}

#[test]
fn property_default_methods_reset_only_known_writable_values_and_get_actor_walks_ancestors() {
    let snapshot = json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
        {"id":"actor","class_name":"Actor","name":"Actor","parent":"ws","properties":{}},
        {"id":"part","class_name":"Part","name":"Part","parent":"actor","properties":{"Anchored":false}}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    super::signals::install(&lua, &world).unwrap();
    super::world::install(&lua, &world).unwrap();
    let result: bool = lua
        .load(
            r#"
        local p=workspace:FindFirstChild("Actor"):FindFirstChild("Part")
        assert(p:GetActor().Name=="Actor")
        assert(not p:IsPropertyModified("Anchored"))
        p.Anchored=true
        assert(p:IsPropertyModified("Anchored"))
        p:ResetPropertyToDefault("Anchored")
        assert(p.Anchored==false and not p:IsPropertyModified("Anchored"))
        p.Name="Changed"
        assert(p:IsPropertyModified("Name"))
        p:ResetPropertyToDefault("Name")
        assert(p.Name=="Part" and not p:IsPropertyModified("Name"))
        return true
    "#,
        )
        .eval()
        .unwrap();
    assert!(result);
}

#[test]
fn client_property_origin_reports_received_local_and_unknown_snapshot_state() {
    let world = fixture();
    let lua = Lua::new();
    super::signals::install(&lua, &world).unwrap();
    super::world::install(&lua, &world).unwrap();
    lua.globals()
        .set("part", instance(&lua, &world, "p").unwrap())
        .unwrap();
    let origins: (String, String, String) = lua
        .load(
            r#"
        local received=client.propertyOrigin(part,"Anchored")
        part.Anchored=true
        return received,client.propertyOrigin(part,"Anchored"),client.propertyOrigin(part,"Color")
    "#,
        )
        .eval()
        .unwrap();
    assert_eq!(
        origins,
        ("received".into(), "local".into(), "unavailable".into())
    );
}

#[test]
fn engine_global_singletons_are_stable_local_nodes_without_create_mutations() {
    let world = fixture();
    let lua = Lua::new();
    super::world::install(&lua, &world).unwrap();
    let mutation_count = world
        .borrow()
        .effects
        .get("mutations")
        .and_then(Json::as_array)
        .map_or(0, Vec::len);
    let settings = super::world::ensure_engine_global_node(&lua, &world, "GlobalSettings").unwrap();
    let settings_id = instance_id(&settings).unwrap();
    let again = super::world::ensure_engine_global_node(&lua, &world, "GlobalSettings").unwrap();
    assert_eq!(instance_id(&again).as_deref(), Some(settings_id.as_str()));
    let plugin = super::world::ensure_engine_global_node(&lua, &world, "PluginManager").unwrap();
    lua.globals().set("settings", settings).unwrap();
    lua.globals().set("plugin", plugin).unwrap();
    let ancestry: bool = lua.load("return settings:IsA('GenericSettings') and settings:IsA('ServiceProvider') and plugin:IsA('Instance')").eval().unwrap();
    assert!(ancestry);
    assert_eq!(
        world
            .borrow()
            .effects
            .get("mutations")
            .and_then(Json::as_array)
            .map_or(0, Vec::len),
        mutation_count
    );
    assert!(!world.borrow().services.contains_key("PluginManager"));

    world
        .borrow_mut()
        .nodes
        .get_mut(&settings_id)
        .unwrap()
        .destroyed = true;
    let recreated =
        super::world::ensure_engine_global_node(&lua, &world, "GlobalSettings").unwrap();
    assert_eq!(
        instance_id(&recreated).as_deref(),
        Some(settings_id.as_str())
    );
    assert!(!world.borrow().nodes[&settings_id].destroyed);
    assert_eq!(
        world
            .borrow()
            .effects
            .get("mutations")
            .and_then(Json::as_array)
            .map_or(0, Vec::len),
        mutation_count
    );
}

#[test]
fn instance_handle_constructor_null_get_identity_and_lazy_service_lookup() {
    let world = fixture();
    let lua = Lua::new();
    super::world::install(&lua, &world).unwrap();
    lua.globals()
        .set("part", instance(&lua, &world, "p").unwrap())
        .unwrap();
    let encoded_null = super::values::to_json(
        &lua,
        &super::world::value_from_json(&lua, &world, &json!({"$instance_handle":null})).unwrap(),
    )
    .unwrap();
    assert_eq!(encoded_null, json!({"$instance_handle":null}));
    let result: bool = lua
        .load(
            r#"
        local first=InstanceHandle.new(part)
        local second=InstanceHandle.new(part)
        assert(first==second and first:Get()==part)
        local null=InstanceHandle.new()
        assert(null:Get()==nil and tostring(null)=="nil")
        assert(null==InstanceHandle.new(nil))
        assert(first.Get(null)==nil and null.Get(first)==part)
        assert(first.Wait(null,0.01)==nil and null.Wait(first,0.01)==part)
        assert(not pcall(function() first:Wait(0) end))
        assert(not pcall(function() null:Wait(-1) end))
        assert(game:GetService("UserInputService")==game:FindService("UserInputService"))
        assert(game:service("CoreGui")==game:GetService("CoreGui"))
        local panel=Instance.new("ScreenGui")
        panel.Parent=game:service("CoreGui")
        assert(panel.Parent==game:GetService("CoreGui"))
        panel:Destroy()
        assert(game:FindService("PathfindingService")==nil)
        local path=game:GetService("PathfindingService")
        assert(path==game:GetService("PathfindingService"))
        assert(not pcall(function() workspace:GetService("RunService") end))
        assert(not pcall(function() workspace:service("RunService") end))
        assert(not pcall(function() game:service("NotARealService") end))
        assert(not pcall(function() game:GetService("NotARealService") end))
        return true
    "#,
        )
        .eval()
        .unwrap();
    assert!(result);
}

#[test]
fn instance_handle_wait_resolves_after_received_node_delta() {
    use std::time::{Duration, Instant};
    let world = fixture();
    let lua = Lua::new();
    let scheduler = Rc::new(RefCell::new(super::scheduler::Scheduler::default()));
    super::scheduler::install(&lua, &scheduler).unwrap();
    super::world::install(&lua, &world).unwrap();
    let handle =
        super::world::value_from_json(&lua, &world, &json!({"$instance_handle":"future-node"}))
            .unwrap();
    let function: mlua::Function = lua
        .load("return function(handle) local node=handle:Wait(); return node and node.Name end")
        .eval()
        .unwrap();
    let thread = super::scheduler::enqueue_with_policy(
        &lua,
        function,
        mlua::MultiValue::from_vec(vec![handle]),
        super::scheduler::TaskPolicy::default(),
    )
    .unwrap();
    let report = super::scheduler::step(&lua, &scheduler, Instant::now(), Duration::from_secs(1));
    assert!(
        report.errors.is_empty(),
        "initial Wait step errors: {:?}",
        report.errors
    );
    assert!(super::scheduler::is_parked(&scheduler, &thread));

    world.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":[{
        "sequence":4,"kind":"create","node":{"id":"future-node","class_name":"Folder","name":"Arrived","parent":"ws","properties":{}}
    }]}), None).unwrap();
    super::world::resolve_instance_handle_waiters(&lua, &world).unwrap();
    let report = super::scheduler::step(&lua, &scheduler, Instant::now(), Duration::from_secs(1));
    assert!(
        report.errors.is_empty(),
        "resolved Wait step errors: {:?}",
        report.errors
    );
    match super::scheduler::take_outcome(&scheduler, &thread).unwrap() {
        super::scheduler::TaskOutcome::Completed(values) => assert_eq!(
            values.front(),
            Some(&Value::String(lua.create_string("Arrived").unwrap()))
        ),
        other => panic!("expected resolved handle result, got {other:?}"),
    }
}

#[test]
fn instance_handle_wait_is_scoped_to_its_world() {
    use std::time::{Duration, Instant};
    let first_world = fixture();
    let second_world = fixture();
    let lua = Lua::new();
    let scheduler = Rc::new(RefCell::new(super::scheduler::Scheduler::default()));
    super::scheduler::install(&lua, &scheduler).unwrap();
    super::world::install(&lua, &first_world).unwrap();
    let handle =
        super::world::value_from_json(&lua, &first_world, &json!({"$instance_handle":"same-id"}))
            .unwrap();
    let function: mlua::Function = lua
        .load("return function(handle) return handle:Wait() end")
        .eval()
        .unwrap();
    let thread = super::scheduler::enqueue_with_policy(
        &lua,
        function,
        MultiValue::from_vec(vec![handle]),
        super::scheduler::TaskPolicy::default(),
    )
    .unwrap();
    let report = super::scheduler::step(&lua, &scheduler, Instant::now(), Duration::from_secs(1));
    assert!(
        report.errors.is_empty(),
        "initial Wait step errors: {:?}",
        report.errors
    );
    assert!(super::scheduler::is_parked(&scheduler, &thread));

    second_world.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":[{
        "sequence":4,"kind":"create","node":{"id":"same-id","class_name":"Folder","name":"Wrong world","parent":"ws","properties":{}}
    }]}), None).unwrap();
    super::world::resolve_instance_handle_waiters(&lua, &second_world).unwrap();
    assert!(super::scheduler::is_parked(&scheduler, &thread));

    first_world.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":[{
        "sequence":4,"kind":"create","node":{"id":"same-id","class_name":"Folder","name":"Right world","parent":"ws","properties":{}}
    }]}), None).unwrap();
    super::world::resolve_instance_handle_waiters(&lua, &first_world).unwrap();
    let report = super::scheduler::step(&lua, &scheduler, Instant::now(), Duration::from_secs(1));
    assert!(
        report.errors.is_empty(),
        "resolved Wait step errors: {:?}",
        report.errors
    );
    match super::scheduler::take_outcome(&scheduler, &thread).unwrap() {
        super::scheduler::TaskOutcome::Completed(values) => {
            let Value::UserData(node) = values.front().unwrap() else {
                panic!("expected resolved instance")
            };
            assert_eq!(
                instance_id(&Value::UserData(node.clone())).as_deref(),
                Some("same-id")
            );
            assert_eq!(first_world.borrow().nodes["same-id"].name, "Right world");
        }
        other => panic!("expected resolved handle result, got {other:?}"),
    }
}

#[test]
fn user_settings_service_provider_returns_user_game_settings() {
    let world = fixture();
    let lua = Lua::new();
    super::world::install(&lua, &world).unwrap();
    super::services::install(&lua, &world).unwrap();
    let result: bool = lua
        .load(
            r#"
        local settings=UserSettings()
        local first=settings:GetService("UserGameSettings")
        local second=settings:FindService("UserGameSettings")
        assert(first==second and first.ClassName=="UserGameSettings")
        assert(settings.Archivable==true and first.Archivable==true)
        first.Archivable=false
        assert(second.Archivable==false and settings.Archivable==true)
        assert(settings:FindService("MissingSettingsService")==nil)
        assert(not pcall(function() settings:GetService("MissingSettingsService") end))
        return true
    "#,
        )
        .eval()
        .unwrap();
    assert!(result);
}

#[test]
fn clear_all_children_destroys_subtrees_but_keeps_the_container_usable() {
    use std::time::{Duration, Instant};
    let world = fixture();
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::signals::install(&lua, &world).unwrap();
    super::world::install(&lua, &world).unwrap();
    lua.load(r#"
        container=Instance.new('Folder',workspace)
        first=Instance.new('Folder',container); first.Name='first'
        nested=Instance.new('Part',first); nested.Name='nested'
        second=Instance.new('Part',container); second.Name='second'
        destroyed=0; removed={}; added=0
        container.Destroying:Connect(function() error('container destroyed') end)
        keep=container.ChildAdded:Connect(function() added+=1 end)
        workspace.DescendantRemoving:Connect(function(item) table.insert(removed,item.Name) end)
        for _,item in ipairs({first,nested,second}) do item.Destroying:Connect(function() destroyed+=1 end) end
        container:ClearAllChildren()
    "#).exec().unwrap();
    let report = super::scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    // Roblox (checked) clears the last child first.
    lua.load("assert(destroyed==3 and table.concat(removed,',')=='second,first,nested'); assert(container.Parent==workspace and #container:GetChildren()==0 and keep.Connected); for _,item in ipairs({first,nested,second}) do assert(item.Parent==nil and not pcall(function() item.Parent=container end) and pcall(function() item.Parent=nil end)) end; container:ClearAllChildren(); fresh=Instance.new('Part',container)").exec().unwrap();
    assert!(
        super::scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100))
            .errors
            .is_empty()
    );
    lua.load("assert(added==1 and #container:GetChildren()==1)")
        .exec()
        .unwrap();
}

#[test]
fn cancelled_child_waits_release_capacity_and_never_resume_when_the_child_arrives() {
    use std::time::{Duration, Instant};
    let world = fixture();
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::world::install(&lua, &world).unwrap();
    lua.load("resumed=0; function start() thread=task.spawn(function() workspace:WaitForChild('future'); resumed+=1 end) end; function stop() task.cancel(thread) end").exec().unwrap();
    let start: mlua::Function = lua.globals().get("start").unwrap();
    let stop: mlua::Function = lua.globals().get("stop").unwrap();
    for _ in 0..2050 {
        start.call::<()>(()).unwrap();
        let report =
            super::scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        stop.call::<()>(()).unwrap();
    }
    start.call::<()>(()).unwrap();
    super::scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    super::world::apply_delta_with_lua(&lua,&world,&json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"kind":"create","sequence":4,"node":{"id":"future","class_name":"Folder","name":"future","parent":"ws"}}
    ]}),None).unwrap();
    let report = super::scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(lua.globals().get::<i64>("resumed").unwrap(), 1);
}

#[test]
fn wait_for_child_case_aliases_work_through_namecall_and_indexed_calls() {
    use std::time::{Duration, Instant};

    let world = fixture();
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::signals::install(&lua, &world).unwrap();
    super::closures::install(&lua).unwrap();
    super::world::install(&lua, &world).unwrap();

    lua.load(r#"
        local previous
        previous = hookmetamethod(workspace, "__namecall", function(self, ...)
            if getnamecallmethod() == "waitForChild" then namecall_alias_seen = true end
            return previous(self, ...)
        end)
        task.spawn(function()
            namecall_child = workspace:waitForChild("future-namecall")
        end)
        task.spawn(function()
            local wait_for_child = workspace.waitForChild
            indexed_child = wait_for_child(workspace, "future-indexed")
        end)
        task.spawn(function()
            uppercase_child = workspace:WaitForChild("future-uppercase")
        end)
    "#).exec().unwrap();

    let waiting = super::scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert!(waiting.errors.is_empty(), "{:?}", waiting.errors);
    assert_eq!(super::scheduler::snapshot(&sched).waiting, 3);

    lua.load(r#"
        for _, name in ipairs({"future-namecall", "future-indexed", "future-uppercase"}) do
            local child = Instance.new("Folder", workspace)
            child.Name = name
        end
    "#).exec().unwrap();
    let resumed = super::scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert!(resumed.errors.is_empty(), "{:?}", resumed.errors);
    let result: bool = lua.load(r#"
        return namecall_alias_seen
            and namecall_child.Name == "future-namecall"
            and indexed_child.Name == "future-indexed"
            and uppercase_child.Name == "future-uppercase"
    "#).eval().unwrap();
    assert!(result);
}

#[test]
fn cancelled_instance_handle_timeout_cannot_restart_its_coroutine() {
    use std::time::{Duration, Instant};
    let world = fixture();
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::world::install(&lua, &world).unwrap();
    let handle =
        super::world::value_from_json(&lua, &world, &json!({"$instance_handle":"future"})).unwrap();
    lua.globals().set("handle", handle).unwrap();
    lua.load("resumed=false; thread=task.spawn(function() handle:Wait(0.01); resumed=true end)")
        .exec()
        .unwrap();
    super::scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    lua.load("task.cancel(thread)").exec().unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let report = super::scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(!lua.globals().get::<bool>("resumed").unwrap());
}

#[test]
fn frame_releases_cancelled_child_wait_timer_without_world_changes() {
    use std::time::{Duration, Instant};
    let world = fixture();
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::world::install(&lua, &world).unwrap();
    lua.load("resumed=false; thread=task.spawn(function() workspace:WaitForChild('future',60); resumed=true end)")
        .exec().unwrap();
    let report = super::scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    lua.load("task.cancel(thread)").exec().unwrap();
    assert_eq!(super::scheduler::snapshot(&sched).active_tasks, 1);
    let report = super::frame_phases::step(
        &lua,
        &world,
        &sched,
        Instant::now(),
        1.0 / 60.0,
        Duration::from_millis(100),
    )
    .unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(super::scheduler::snapshot(&sched).active_tasks, 0);
    assert!(!lua.globals().get::<bool>("resumed").unwrap());
}

#[test]
fn local_part_mass_defaults_are_typed_modifiable_and_resettable() {
    let world = fixture();
    let lua = Lua::new();
    super::enums::install(&lua).unwrap();
    super::signals::install(&lua, &world).unwrap();
    super::world::install(&lua, &world).unwrap();
    let result: bool = lua
        .load(
            r#"
        local part=Instance.new("Part")
        assert(typeof(part.Shape)=="EnumItem" and part.Shape==Enum.PartType.Block)
        assert(typeof(part.Material)=="EnumItem" and part.Material==Enum.Material.Plastic)
        assert(not part:IsPropertyModified("Shape"))
        assert(not part:IsPropertyModified("Material"))

        part.Shape=Enum.PartType.Ball
        part.Material=Enum.Material.Metal
        assert(part:IsPropertyModified("Shape"))
        assert(part:IsPropertyModified("Material"))
        part:ResetPropertyToDefault("Shape")
        part:ResetPropertyToDefault("Material")
        assert(part.Shape==Enum.PartType.Block and not part:IsPropertyModified("Shape"))
        assert(part.Material==Enum.Material.Plastic and not part:IsPropertyModified("Material"))
        return true
    "#,
        )
        .eval()
        .unwrap();
    assert!(result);

    // This is received state, so an omitted wire value stays unavailable.
    assert!(get_property(&world, "p", "Shape")
        .unwrap_err()
        .to_string()
        .contains("unavailable in snapshot"));
    assert!(get_property(&world, "p", "Material")
        .unwrap_err()
        .to_string()
        .contains("unavailable in snapshot"));
}

#[test]
fn input_binding_client_defaults_resolve_without_replicated_values() {
    let lua = Lua::new();
    let world = fixture();
    super::world::install(&lua, &world).unwrap();
    let binding = crate::rust_host::world::create_instance(&lua, &world, "InputBinding", None).unwrap();
    let id = crate::rust_host::world::instance_id(&binding).unwrap();
    let scale = crate::rust_host::world::get_property(&world, &id, "Vector2Scale").unwrap();
    assert_eq!(scale["$vector2"][0], 1.0);
    let threshold = crate::rust_host::world::get_property(&world, &id, "PressedThreshold").unwrap();
    assert_eq!(threshold.as_f64(), Some(0.5));
}

#[test]
fn wire_enum_integers_decode_to_enum_items() {
    let snapshot = json!({"version":1,"sequence":1,"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"b","class_name":"InputBinding","name":"B","parent":"game","server_owned":true,
         "properties":{"KeyCode":1005}}
    ],"class_property_types":{"InputBinding":{"KeyCode":18}}});
    let world: WorldRef = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let value = get_property(&world, "b", "KeyCode").unwrap();
    assert_eq!(value.get("$enum").and_then(|v| v.get("type")).and_then(Json::as_str), Some("KeyCode"));
    assert_eq!(value.get("$enum").and_then(|v| v.get("name")).and_then(Json::as_str), Some("ButtonL1"));
}

#[test]
fn untimed_wait_for_child_warns_once_after_five_seconds() {
    use std::time::{Duration, Instant};
    let world = fixture();
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::integrity::install(&lua).unwrap();
    super::source_helpers::install(&lua, &world).unwrap();
    super::world::install(&lua, &world).unwrap();
    lua.load(r#"
        done = {}
        task.spawn(function() done.late = workspace:WaitForChild("Late") ~= nil end)
        task.spawn(function() done.timed = workspace:WaitForChild("Timed", 60) end)
        task.spawn(function() done.part = workspace.Part:WaitForChild("Inner") ~= nil end)
    "#).exec().unwrap();
    let warnings = |lua: &Lua| -> Vec<String> {
        super::source_helpers::drain_console(lua)
            .into_iter()
            .filter(|(kind, _)| kind == "warn")
            .map(|(_, text)| text)
            .collect()
    };
    super::scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    super::world::resolve_instance_handle_waiters(&lua, &world).unwrap();
    assert!(warnings(&lua).is_empty());

    // The Inner child arrives before the deadline and never warns.
    super::world::apply_delta_with_lua(&lua, &world, &json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"kind":"create","sequence":4,"node":{"id":"inner","class_name":"Folder","name":"Inner","parent":"p"}}
    ]}), None).unwrap();
    super::scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert_eq!(lua.load("return done.part").eval::<bool>().unwrap(), true);

    super::world::age_instance_waits(&lua, Duration::from_secs(6));
    super::world::resolve_instance_handle_waiters(&lua, &world).unwrap();
    assert_eq!(
        warnings(&lua),
        [r#"Infinite yield possible on 'Workspace:WaitForChild("Late")'"#]
    );
    // Once per wait, and the wait keeps waiting.
    super::world::age_instance_waits(&lua, Duration::from_secs(60));
    super::world::resolve_instance_handle_waiters(&lua, &world).unwrap();
    assert!(warnings(&lua).is_empty());

    super::world::apply_delta_with_lua(&lua, &world, &json!({"version":1,"delta":true,"sequence":5,"actions":[
        {"kind":"create","sequence":5,"node":{"id":"late","class_name":"Folder","name":"Late","parent":"ws"}}
    ]}), None).unwrap();
    super::scheduler::step(&lua, &sched, Instant::now(), Duration::from_millis(100));
    assert_eq!(lua.load("return done.late").eval::<bool>().unwrap(), true);
}

#[test]
fn class_chain_cache_preserves_schema_hierarchy_static_slices_and_unknown_fallbacks() {
    let first_part = super::world::class_chain("Part");
    let second_part = super::world::class_chain("Part");
    assert_eq!(
        first_part.as_ptr(),
        second_part.as_ptr(),
        "known schema classes must borrow cached static slices without reallocating"
    );
    let part_names: Vec<&str> = first_part.iter().map(String::as_str).collect();
    assert_eq!(part_names.first().copied(), Some("Part"));
    assert_eq!(part_names.last().copied(), Some("Object"));
    assert!(part_names.contains(&"FormFactorPart"));
    assert!(part_names.contains(&"BasePart"));
    assert!(part_names.contains(&"PVInstance"));
    assert!(part_names.contains(&"Instance"));

    for class in [
        "MeshPart",
        "WedgePart",
        "TextButton",
        "Model",
        "Workspace",
        "DataModel",
        "Player",
        "Humanoid",
        "Camera",
        "Attachment",
        "GlobalSettings",
        "PluginManager",
        "Instance",
        "Object",
        "",
    ] {
        let a = super::world::class_chain(class);
        let b = super::world::class_chain(class);
        assert_eq!(a.as_ptr(), b.as_ptr(), "static cache miss for {class:?}");
        assert_eq!(a.first().map(String::as_str), Some(class));
        assert!(
            a.iter().any(|c| c == "Instance"),
            "missing Instance ancestor for {class:?}"
        );
    }

    let instance_raw = super::world::class_chain("Instance");
    let instance_chain: Vec<&str> = instance_raw.iter().map(String::as_str).collect();
    assert_eq!(instance_chain, vec!["Instance", "Object"]);

    let settings_raw = super::world::class_chain("GlobalSettings");
    let settings_chain: Vec<&str> = settings_raw.iter().map(String::as_str).collect();
    assert_eq!(
        settings_chain,
        vec![
            "GlobalSettings",
            "GenericSettings",
            "ServiceProvider",
            "Instance",
            "Object"
        ]
    );

    let custom = super::world::class_chain("CustomSyntheticClass");
    let custom_slice: Vec<&str> = custom.iter().map(String::as_str).collect();
    assert_eq!(custom_slice, vec!["CustomSyntheticClass", "Instance"]);
    let custom_owned: Vec<String> = custom.into_iter().collect();
    assert_eq!(
        custom_owned,
        vec!["CustomSyntheticClass".to_owned(), "Instance".to_owned()]
    );
}

#[test]
fn method_and_hook_dispatch_borrows_keys_and_preserves_hierarchy_precedence() {
    use super::world::{
        register_getter, register_keyed_getter, register_keyed_setter, register_method_closure,
        register_setter,
    };

    let snapshot = json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
        {"id":"model","class_name":"Model","name":"Rig","parent":"ws","properties":{}},
        {"id":"part","class_name":"Part","name":"Block","parent":"model","properties":{"Anchored":false}},
        {"id":"folder","class_name":"Folder","name":"Bag","parent":"ws","properties":{}}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));

    register_method_closure(&world, "Instance", "Tier", |lua, _, _, _| {
        Ok(MultiValue::from_vec(vec![Value::String(
            lua.create_string("Instance")?,
        )]))
    });
    register_method_closure(&world, "PVInstance", "Tier", |lua, _, _, _| {
        Ok(MultiValue::from_vec(vec![Value::String(
            lua.create_string("PVInstance")?,
        )]))
    });
    register_method_closure(&world, "BasePart", "Tier", |lua, _, _, _| {
        Ok(MultiValue::from_vec(vec![Value::String(
            lua.create_string("BasePart")?,
        )]))
    });
    register_method_closure(&world, "BasePart", "BaseOnly", |_, _, id, mut args| {
        let n = match args.pop_front() {
            Some(Value::Integer(i)) => i,
            Some(Value::Number(f)) => f as i64,
            _ => 0,
        };
        Ok(MultiValue::from_vec(vec![Value::Integer(
            n + id.len() as i64,
        )]))
    });

    // Borrowed (&str, &str) lookup must resolve directly without allocating MethodKey.
    assert!(world.borrow().methods.get(&("BasePart", "BaseOnly")).is_some());
    assert!(world.borrow().methods.get(&("Part", "BaseOnly")).is_none());

    // Exercise 1, 2, and 3+ hook list variants with fallthrough order.
    fn miss_getter(_: &Lua, _: &WorldRef, _: &str) -> mlua::Result<Option<Value>> {
        Ok(None)
    }
    fn part_only_getter(_: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<Value>> {
        Ok((ctx.borrow().nodes.class_name(id) == Some("Part")).then_some(Value::Integer(77)))
    }
    fn fallback_getter(_: &Lua, _: &WorldRef, _: &str) -> mlua::Result<Option<Value>> {
        Ok(Some(Value::Integer(11)))
    }
    register_getter(&world, "SyntheticScore", miss_getter);
    register_getter(&world, "SyntheticScore", part_only_getter);
    register_getter(&world, "SyntheticScore", fallback_getter);

    fn keyed_miss(_: &Lua, _: &WorldRef, _: &str, _: &str) -> mlua::Result<Option<Value>> {
        Ok(None)
    }
    fn keyed_hit(lua: &Lua, _: &WorldRef, id: &str, key: &str) -> mlua::Result<Option<Value>> {
        Ok(Some(Value::String(
            lua.create_string(format!("{id}:{key}"))?,
        )))
    }
    register_keyed_getter(&world, "KeyedProbe", keyed_miss);
    register_keyed_getter(&world, "KeyedProbe", keyed_hit);

    fn setter_miss(_: &Lua, _: &WorldRef, _: &str, _: Value) -> mlua::Result<bool> {
        Ok(false)
    }
    fn setter_part_only(lua: &Lua, ctx: &WorldRef, id: &str, v: Value) -> mlua::Result<bool> {
        if ctx.borrow().nodes.class_name(id) != Some("Part") {
            return Ok(false);
        }
        let json = super::values::to_json(lua, &v)?;
        super::world::set_engine_property(ctx, id, "HookStored", json, None)?;
        Ok(true)
    }
    register_setter(&world, "HookProp", setter_miss);
    register_setter(&world, "HookProp", setter_part_only);
    register_setter(&world, "HookProp", setter_miss);

    fn keyed_setter_hit(
        lua: &Lua,
        ctx: &WorldRef,
        id: &str,
        key: &str,
        v: Value,
    ) -> mlua::Result<bool> {
        let json = super::values::to_json(lua, &v)?;
        super::world::set_engine_property(ctx, id, key, json, None)?;
        Ok(true)
    }
    register_keyed_setter(&world, "KeyedWrite", keyed_setter_hit);

    let lua = Lua::new();
    super::signals::install(&lua, &world).unwrap();
    super::world::install(&lua, &world).unwrap();
    lua.load(
        r#"
        local model = workspace.Rig
        local part = model.Block
        local folder = workspace.Bag
        assert(part:Tier() == "BasePart")
        assert(model:Tier() == "PVInstance")
        assert(folder:Tier() == "Instance")
        assert(part:BaseOnly(10) == 14)
        assert(not pcall(function() return part.BaseOnly(folder, 10) end))
        assert(game.workspace == workspace)
        assert(part:IsA("BasePart") and model:IsA("PVInstance") and not folder:IsA("PVInstance"))
        assert(workspace:FindFirstChildWhichIsA("BasePart", true) == part)
        assert(part:FindFirstAncestorWhichIsA("Model") == model)
        assert(part.SyntheticScore == 77 and folder.SyntheticScore == 11)
        assert(part.KeyedProbe == "part:KeyedProbe")
        part.HookProp = 123
        part.KeyedWrite = "ok"
    "#,
    )
    .exec()
    .unwrap();
    assert_eq!(
        get_property(&world, "part", "HookStored").unwrap().as_f64(),
        Some(123.0)
    );
    assert_eq!(get_property(&world, "part", "KeyedWrite").unwrap(), json!("ok"));
}

#[test]
fn node_data_compacts_to_none_on_clear_and_shrinks_when_local_revision_is_active() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;

    // 1. Received node with attributes and tags drops Box<NodeData> back to None once cleared.
    let snapshot = json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
        {"id":"fresh","class_name":"Folder","name":"Fresh","parent":"ws",
         "attributes":{},"attributes_known":true,"collection_tags":[],"collection_tags_known":true},
        {"id":"item","class_name":"Folder","name":"Item","parent":"ws",
         "attributes":{"temp":1},"attributes_known":true,
         "collection_tags":["alpha","beta"],"collection_tags_known":true}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    assert!(world.borrow().nodes["item"].data.is_some());

    world
        .borrow_mut()
        .apply_delta(
            &json!({"version":1,"delta":true,"sequence":3,"actions":[
                {"kind":"attribute","sequence":2,"id":"item","attribute_update":{"name":"temp","known":false}},
                {"kind":"set_tags","sequence":3,"id":"item","tags":[]}
            ]}),
            None,
        )
        .unwrap();
    assert!(
        world.borrow().nodes["item"].data.is_none(),
        "clearing the last attribute and tags at local_revision == 0 must free Box<NodeData>"
    );

    // 2. Engine override on a projected node frees Box<NodeData> back to None when superseded.
    let mut store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
        {"id":"player","class_name":"Player","name":"Local","parent":"game","properties":{}},
        {"id":"part","class_name":"Part","name":"Part","parent":"ws","properties":{"Anchored":false}}
    ]}))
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
    let projection = ProjectionContext::new(&schema, HashMap::new()).unwrap();
    let view = SharedWorldView::projected(store.view(), projection.clone());
    let projected_world = Rc::new(RefCell::new(
        World::from_snapshot(
            &json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[]}),
            Some(&view),
        )
        .unwrap(),
    ));
    assert!(projected_world.borrow().nodes.peek("ws").is_none());
    assert!(projected_world.borrow().nodes.peek("player").is_none());
    assert!(projected_world.borrow().nodes.peek("part").is_none());

    // A delta with local_player + services retention must NOT materialize Player or Workspace stubs.
    let metadata_delta = json!({"version":1,"delta":true,"sequence":2,"local_player":"player","actions":[]});
    store.apply_delta(&metadata_delta).unwrap();
    let view2 = SharedWorldView::projected(store.view(), projection.clone());
    projected_world
        .borrow_mut()
        .apply_delta(&metadata_delta, Some(&view2))
        .unwrap();
    assert!(
        projected_world.borrow().nodes.peek("player").is_none(),
        "local_player validation must not materialize a live Player stub"
    );
    assert!(
        projected_world.borrow().nodes.peek("ws").is_none(),
        "services.retain must not materialize live service stubs"
    );

    super::world::set_engine_property(&projected_world, "part", "Anchored", json!(true), None)
        .unwrap();
    assert!(projected_world.borrow().nodes["part"].data.is_some());
    assert_eq!(projected_world.borrow().nodes["part"].local_revision, 0);

    let set_delta = json!({"version":1,"delta":true,"sequence":3,"actions":[
        {"kind":"set","sequence":3,"id":"part","fields":{"Anchored":true}}
    ]});
    store.apply_delta(&set_delta).unwrap();
    let view3 = SharedWorldView::projected(store.view(), projection);
    projected_world
        .borrow_mut()
        .apply_delta(&set_delta, Some(&view3))
        .unwrap();
    assert!(
        projected_world.borrow().nodes["part"].data.is_none(),
        "superseding the only local_revision == 0 override on a projected node must drop Box<NodeData>"
    );
    assert_eq!(
        super::world::get_property_revision(&projected_world, "part", "Anchored"),
        Some(3)
    );

    // 3. Script SetAttribute(nil) and RemoveTag preserve local_revision > 0 while shrinking inner buffers,
    //    and no-op SetAttribute(nil) on an empty node does not allocate Box<NodeData>.
    let lua = Lua::new();
    super::signals::install(&lua, &world).unwrap();
    super::world::install(&lua, &world).unwrap();
    super::services::install(&lua, &world).unwrap();

    assert_noop_set_attribute_nil_keeps_data_none(&lua, &world, "fresh");

    lua.load(
        r#"
        local fresh = workspace.Fresh
        for i = 1, 40 do
            fresh:SetAttribute("attr_" .. i, i)
            fresh:AddTag("tag_" .. i)
        end
        for i = 1, 40 do
            fresh:SetAttribute("attr_" .. i, nil)
            fresh:RemoveTag("tag_" .. i)
        end
    "#,
    )
    .exec()
    .unwrap();
    {
        let guard = world.borrow();
        let node = &guard.nodes["fresh"];
        assert!(
            node.local_revision > 0,
            "local_revision must stay positive for Actor journal fencing"
        );
        let data = node.data.as_ref().expect("NodeData retains local_revision");
        assert!(data.attributes.is_empty());
        assert!(data.collection_tags.is_empty());
        assert_eq!(data.collection_tags.capacity(), 0);
    }
}

fn assert_noop_set_attribute_nil_keeps_data_none(lua: &Lua, world: &WorldRef, id: &str) {
    assert!(world.borrow().nodes[id].data.is_none());
    lua.load("workspace.Fresh:SetAttribute('still_absent', nil)")
        .exec()
        .unwrap();
    assert!(
        world.borrow().nodes[id].data.is_none(),
        "no-op SetAttribute(nil) when attributes_known == true must not allocate Box<NodeData>"
    );
}

#[test]
fn projected_scale_keeps_untouched_descendants_cold_and_parts_in_overlays() -> mlua::Result<()> {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let mut nodes = vec![
        json!({"id":"game","class_name":"DataModel","name":"game"}),
        json!({"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"}),
        json!({"id":"rig","class_name":"Model","name":"Rig","parent":"ws",
            "properties":{"Scale":1,"PrimaryPart":{"$ref":"p0"}}}),
    ];
    for i in 0..64 {
        nodes.push(json!({"id":format!("f{i}"),"class_name":"Folder","parent":"rig","name":"Folder"}));
        nodes.push(json!({"id":format!("p{i}"),"class_name":"Part","name":format!("P{i}"),"parent":"rig",
            "properties":{"Size":{"$vector3":[2,2,2]},"Anchored":true,
                "CFrame":{"$cframe":{"position":[i,0,0],"rotation_id":2}},
                "PivotOffset":{"$cframe":{"position":[0,0,0],"rotation_id":2}}}}));
    }
    let store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":nodes})).unwrap();
    let schema = Schema { version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![], events: vec![],
        strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0 };
    let view = SharedWorldView::projected(store.view(), ProjectionContext::new(&schema, Default::default()).unwrap());
    let world = Rc::new(RefCell::new(World::from_snapshot(
        &json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[]}), Some(&view)).unwrap()));
    let lua = Lua::new();
    super::install_bindings(&lua, &world)?;
    let actor = Rc::new(RefCell::new(world.borrow().fork_for_actor("worker")));
    let actor_lua = Lua::new();
    super::install_bindings(&actor_lua, &actor)?;
    for (lua, world) in [(&lua, &world), (&actor_lua, &actor)] {
        for scale in [2, 1] {
            lua.load(format!("workspace.Rig:ScaleTo({scale})")).exec()?;
            let w = world.borrow();
            let cold = (0..64).filter(|i| !w.nodes.is_materialized(&format!("f{i}"))).count();
            let overlays = (0..64).filter(|i| w.nodes.has_overlay(&format!("p{i}"))).count();
            assert_eq!((cold, overlays), (64, 64));
            drop(w);
            assert_eq!(lua.load("return workspace.Rig.P63.Position.X").eval::<i32>()?, 63 * scale);
        }
    }
    // Root and worker have independently edited the rig. Reject the worker's
    // stale command without expanding the shared records on either side.
    actor.borrow_mut().effects.clear();
    actor_lua.load("workspace.Rig:ScaleTo(3)").exec()?;
    lua.load("workspace.Rig.P1.Size = Vector3.new(9, 8, 7)").exec()?;
    let journal = actor.borrow().effects["mutations"].as_array().unwrap().clone();
    let report = super::actor_shadow::merge_actor_journal(&lua, &world, &actor, "worker", &journal)?;
    assert_eq!(report.conflicts, ["model_scale:stale_target"]);
    let root = world.borrow();
    let worker = actor.borrow();
    assert_eq!(worker.scale_state.baseline("rig"), root.scale_state.baseline("rig"));
    for i in 0..64 {
        assert!(!root.nodes.is_materialized(&format!("f{i}")));
        assert!(worker.nodes.same_entry(&format!("p{i}"), &root.nodes));
        if i >= 2 { assert!(root.nodes.has_overlay(&format!("p{i}")), "expanded on rejection: {i}"); }
    }
    drop(worker);
    drop(root);
    actor_lua.load("assert(workspace.Rig:GetScale() == 1 and workspace.Rig.P1.Size.X == 9)").exec()?;
    actor.borrow_mut().effects.clear();
    actor_lua.load("workspace.Rig:ScaleTo(2); workspace.Rig:ScaleTo(4)").exec()?;
    lua.load("Instance.new('Folder', workspace).Name = 'Unrelated'").exec()?;
    let journal = actor.borrow().effects["mutations"].as_array().unwrap().clone();
    let report = super::actor_shadow::merge_actor_journal(&lua, &world, &actor, "worker", &journal)?;
    assert_eq!(report.applied, 2, "{:?}", report.conflicts);
    for vm in [&lua, &actor_lua] {
        vm.load("assert(workspace.Rig.P1.Size.X == 36 and workspace.Rig.P63.Position.X == 252)").exec()?;
    }
    let root = world.borrow();
    let worker = actor.borrow();
    for i in 2..64 {
        let id = format!("p{i}");
        assert!(root.nodes.has_overlay(&id), "expanded {id}");
        assert!(worker.nodes.same_entry(&id, &root.nodes), "copied {id}");
    }
    Ok(())
}

#[test]
fn property_reads_on_projected_records_do_not_expand_wrappers() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let mut nodes = vec![
        json!({"id":"game","class_name":"DataModel","name":"game"}),
        json!({"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"}),
    ];
    for index in 0..200 {
        nodes.push(json!({"id":format!("p{index}"),"class_name":"Part","name":format!("P{index}"),"parent":"ws",
            "properties":{"Anchored":true,"Transparency":0.25,"Size":{"$vector3":[2,index,4]}}}));
    }
    let store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":nodes})).unwrap();
    let schema = Schema { version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![], events: vec![],
        strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0 };
    let view = SharedWorldView::projected(store.view(), ProjectionContext::new(&schema, Default::default()).unwrap());
    let world = Rc::new(RefCell::new(
        World::from_snapshot(&json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[]}), Some(&view)).unwrap(),
    ));
    let lua = Lua::new();
    super::enums::install(&lua).unwrap();
    super::signals::install(&lua, &world).unwrap();
    super::world::install(&lua, &world).unwrap();
    let before = world.borrow().nodes.materialized_count();
    let (sum, names, anchored): (f64, i64, bool) = lua.load(r#"
        local sum, names, anchored = 0, 0, true
        for _, part in workspace:GetChildren() do
            sum += part.Size.Y + part.Transparency
            names += #part.Name
            anchored = anchored and part.Anchored and part:IsA("BasePart") and part.Parent == workspace
        end
        return sum, names, anchored
    "#).eval().unwrap();
    assert_eq!(sum, (0..200).sum::<i32>() as f64 + 200.0 * 0.25);
    assert_eq!(names, (0..200).map(|i| format!("P{i}").len() as i64).sum::<i64>());
    assert!(anchored);
    let after = world.borrow().nodes.materialized_count();
    assert!(after <= before + 1, "property reads materialized {before} -> {after}");
    // A write still materializes exactly that node.
    lua.load("workspace.P7.Transparency = 0.5; assert(workspace.P7.Transparency == 0.5)").exec().unwrap();
    assert!(world.borrow().nodes.peek("p7").is_some());
}

#[test]
fn writes_on_received_records_keep_the_shared_record_plus_an_overlay() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let mut nodes = vec![
        json!({"id":"game","class_name":"DataModel","name":"game"}),
        json!({"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"}),
    ];
    for index in 0..50 {
        nodes.push(json!({"id":format!("p{index}"),"class_name":"Part","name":format!("P{index}"),"parent":"ws",
            "properties":{"Anchored":true,"Transparency":0.25}}));
    }
    let store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":nodes})).unwrap();
    let schema = Schema { version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![], events: vec![],
        strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0 };
    let view = SharedWorldView::projected(store.view(), ProjectionContext::new(&schema, Default::default()).unwrap());
    let world = Rc::new(RefCell::new(
        World::from_snapshot(&json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[]}), Some(&view)).unwrap(),
    ));
    let lua = Lua::new();
    super::enums::install(&lua).unwrap();
    super::signals::install(&lua, &world).unwrap();
    super::world::install(&lua, &world).unwrap();
    super::numeric::install(&lua).unwrap();
    super::cframe::install(&lua).unwrap();
    super::movement::install(&lua, &world).unwrap();
    let materialized = world.borrow().nodes.materialized_count();
    assert!(!world.borrow().nodes.is_materialized("p3"), "parts start as shared records");
    // Write, read back, and write from a read: every part stays an overlay.
    let (sum, ok): (f64, i64) = lua.load(r#"
        local parts = workspace:GetChildren()
        for _, p in parts do p.Transparency = 0.5 end
        local sum, ok = 0, 0
        for _, p in parts do sum += p.Transparency end
        for _, p in parts do p.Transparency = p.Transparency + 0.25 end
        for _, p in parts do if p.Transparency == 0.75 and p.Anchored and p.Name ~= "" then ok += 1 end end
        return sum, ok
    "#).eval().unwrap();
    assert_eq!((sum, ok), (25.0, 50));
    {
        let w = world.borrow();
        assert_eq!(w.nodes.overlay_count(), 50);
        assert_eq!(w.nodes.materialized_count(), materialized + 50, "an overlay counts as local state");
        assert!(w.nodes.local_revision("p3").unwrap() > 0);
    }
    // Overlay reads give exactly what the expanded node gives.
    let probe = |w: &World| {
        (
            super::world::get_property_from_world(w, "p3", "Transparency").unwrap(),
            super::world::get_property_from_world(w, "p3", "Anchored").unwrap(),
            w.nodes.has_tag("p3", "probe"),
            w.nodes.attribute("p3", "Team"),
            w.nodes.local_revision("p3"),
            w.nodes.parent("p3"),
        )
    };
    let overlay = probe(&world.borrow());
    // A copy (as an Actor fork makes) writes its own overlay only.
    let mut copy = world.borrow().nodes.clone();
    copy.data_mut("p3").unwrap().local_overrides.insert("Transparency".into(), json!(1));
    assert_eq!(world.borrow().nodes.with_node("p3", |n| n.local_overrides["Transparency"].clone()), Some(json!(0.75)));
    drop(copy);
    // `peek` expands the overlay, keeping its data.
    assert_eq!(world.borrow().nodes.peek("p3").unwrap().local_overrides["Transparency"], json!(0.75));
    assert_eq!(world.borrow().nodes.overlay_count(), 49);
    assert_eq!(probe(&world.borrow()), overlay);
    // Moving parts (the CFrame pose path) keeps overlays too, and reads see
    // the move through every alias.
    let before = world.borrow().nodes.overlay_count();
    let moved: bool = lua.load(r#"
        local p = workspace.P5
        p.CFrame = CFrame.new(1, 2, 3)
        p.Position = Vector3.new(4, 5, 6)
        workspace.P6.CFrame = CFrame.new(7, 8, 9) * CFrame.Angles(0, math.rad(90), 0)
        local o = workspace.P6.Orientation
        return p.Position == Vector3.new(4, 5, 6) and p.CFrame.Position == Vector3.new(4, 5, 6)
            and workspace.P6.Position == Vector3.new(7, 8, 9) and math.abs(o.Y - 90) < 1e-4
    "#).eval().unwrap();
    assert!(moved);
    assert_eq!(world.borrow().nodes.overlay_count(), before, "moves must not expand overlays");
    // Header writes still expand the wrapper.
    lua.load(r#"workspace.P4.Name = "Renamed"; assert(workspace:FindFirstChild("Renamed"))"#).exec().unwrap();
    assert_eq!(world.borrow().nodes.overlay_count(), before - 1);
    assert_eq!(world.borrow().nodes.peek("p4").unwrap().local_overrides["Transparency"], json!(0.75));
}

#[test]
fn compact_create_rows_round_trip_constructor_defaults() {
    use super::property_map::PropertyMap;
    // Real catalog defaults for Part, with a changed, removed and added key.
    let mut full = PropertyMap::with_defaults(
        super::world::constructor_defaults_for_test("Part").expect("Part constructor defaults"),
    )
    .to_map();
    assert!(full.len() > 20, "Part should have many defaults");
    let removed = full.keys().next().unwrap().clone();
    full.remove(&removed);
    full.insert("Transparency".into(), json!(0.75));
    full.insert("LocalOnlyKey".into(), json!("x"));
    let map = PropertyMap::from_full(full.clone(), super::world::constructor_defaults_for_test("Part"));
    assert!(map.own().len() <= 2, "only changed values are stored: {:?}", map.own().keys().collect::<Vec<_>>());

    let mut row = json!({"kind":"create","node":{"id":"x","class_name":"Part","name":"Part"}});
    super::world::write_row_properties(row["node"].as_object_mut().unwrap(), &map);
    assert!(row["node"]["properties"].as_object().unwrap().len() <= 2);
    let node = row["node"].as_object().unwrap().clone();
    let rebuilt = super::world::create_row_properties(&node, "Part", node["properties"].as_object().unwrap());
    assert_eq!(rebuilt.to_map(), full);
    super::world::expand_create_row(&mut row);
    assert_eq!(row["node"]["properties"], Json::Object(full));
    assert!(row["node"].get("_constructor_defaults").is_none() && row["node"].get("_hidden_defaults").is_none());
}

#[test]
#[cfg(target_pointer_width = "64")]
fn node_data_fits_the_128_byte_allocation_class() {
    // Written received parts and local instances box one NodeData each; keep
    // it out of the 160-byte class (the maps' boxed-slice headers make room).
    assert!(std::mem::size_of::<super::world::NodeData>() <= 128, "{}", std::mem::size_of::<super::world::NodeData>());
}

#[test]
fn full_host_packed_part_reads_bypass_json_across_direct_and_deferred_hooks() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{
        schema::{ClassDesc, PropertyDesc, Schema},
        world::WorldStore,
    };

    let nodes = vec![
        json!({"id":"game","class_name":"DataModel","name":"game"}),
        json!({"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"}),
        json!({
            "id":"p_cf",
            "class_name":"MeshPart",
            "name":"Mesh0",
            "parent":"ws",
            "properties":{
                "Anchored": true,
                "CanCollide": false,
                "Transparency": 0.375,
                "Reflectance": 2,
                "MeshId": "rbxassetid://987654321",
                "size": {"$vector3":[4.0, 2.5, 8.0]},
                "Color": {"$color3":[0.25, 0.5, 0.75]},
                "CFrame": {"$cframe":{"position":[12.5, -4.0, 33.25],"rotation":[1.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,1.0]}}
            }
        }),
        json!({
            "id":"p_pv",
            "class_name":"Part",
            "name":"PartPV",
            "parent":"ws",
            "properties":{
                "CFrame": {"position":[1.0, 2.0, 3.0],"rotation_id":2},
                "ReplicationPV": {"$cframe":{"position":[20.0, 30.0, 40.0],"rotation":[0.0,0.0,1.0,0.0,1.0,0.0,-1.0,0.0,0.0]}}
            },
            "property_revisions":{"CFrame":1,"ReplicationPV":3}
        }),
        json!({
            "id":"p_pos",
            "class_name":"Part",
            "name":"PartPos",
            "parent":"ws",
            "properties":{
                "Position": {"$vector3":[-7.0, 14.0, -21.0]}
            }
        }),
        json!({
            "id":"att",
            "class_name":"Attachment",
            "name":"Att",
            "parent":"p_cf",
            "properties":{
                "CFrame": {"$cframe":{"position":[1.0, 2.0, 3.0],"rotation":[1.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,1.0]}}
            }
        }),
    ];
    let store = WorldStore::from_snapshot(&json!({"version":1,"sequence":4,"nodes":nodes})).unwrap();
    let schema = Schema {
        version: 3,
        flags: 0,
        enums: vec![],
        classes: vec![ClassDesc {
            id: 0,
            name: "MeshPart".into(),
            properties: vec![0],
            events: vec![],
            isr_properties: vec![],
            unknown_u16: 0,
        }],
        properties: vec![PropertyDesc {
            id: 0,
            class: 0,
            name: "size".into(),
            type_id: 22,
            enum_id: None,
            lr_type: None,
        }],
        events: vec![],
        strings: vec![String::new()],
        names: vec![],
        lr_types: vec![],
        parent_property_id: 1,
        decoded_bytes: 0,
    };
    let view = SharedWorldView::projected(
        store.view(),
        ProjectionContext::new(&schema, Default::default()).unwrap(),
    );
    let world = Rc::new(RefCell::new(
        World::from_snapshot(
            &json!({"version":1,"sequence":4,"services":{"Workspace":"ws"},"nodes":[]}),
            Some(&view),
        )
        .unwrap(),
    ));
    let lua = Lua::new();
    super::enums::install(&lua).unwrap();
    super::signals::install(&lua, &world).unwrap();
    super::world::install(&lua, &world).unwrap();
    super::numeric::install(&lua).unwrap();
    super::cframe::install(&lua).unwrap();
    super::movement::install(&lua, &world).unwrap();
    super::input::install(&lua, &world).unwrap();

    // Also install an unscoped keyed getter on Transparency that returns None,
    // exercising the DeferredHooks -> try_luau_property_from_stub fast path.
    fn passthrough_getter(
        _lua: &Lua,
        _ctx: &WorldRef,
        _id: &str,
        _key: &str,
    ) -> mlua::Result<Option<Value>> {
        Ok(None)
    }
    super::world::register_keyed_getter(&world, "Transparency", passthrough_getter);

    let before = world.borrow().nodes.materialized_count();
    lua.load(
        r#"
        local m = workspace.Mesh0
        assert(m.Anchored == true and m.CanCollide == false)
        assert(m.Transparency == 0.375 and m.Reflectance == 2)
        assert(m.MeshId == "rbxassetid://987654321")
        assert(m.Size == Vector3.new(4, 2.5, 8))
        assert(m.Color == Color3.new(0.25, 0.5, 0.75))
        assert(m.Position == Vector3.new(12.5, -4, 33.25))
        assert(m.CFrame.Position == Vector3.new(12.5, -4, 33.25))

        local pv = workspace.PartPV
        assert(pv.Position == Vector3.new(20, 30, 40))
        assert(pv.CFrame.Position == Vector3.new(20, 30, 40))
        assert(pv.CFrame.LookVector:FuzzyEq(Vector3.new(-1, 0, 0)))

        local pos = workspace.PartPos
        assert(pos.Position == Vector3.new(-7, 14, -21))

        -- Attachment class-scoped hook still computes WorldPosition properly.
        assert(m.Att.Position == Vector3.new(1, 2, 3))
        assert(m.Att.WorldPosition == Vector3.new(13.5, -2, 36.25))
    "#,
    )
    .exec()
    .unwrap();
    let after = world.borrow().nodes.materialized_count();
    assert_eq!(
        after, before,
        "packed part & attachment reads must keep stubs unmaterialized ({before} -> {after})"
    );
}

// Roblox creates these on the client the first time a script asks for them,
// even when the server never replicated them. LocalScripts commonly start with
// `local MarketplaceService = game:GetService("MarketplaceService")`.
#[test]
fn get_service_creates_common_client_services_on_demand() {
    let world = fixture();
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::signals::install(&lua, &world).unwrap();
    super::world::install(&lua, &world).unwrap();
    lua.load(r#"
        for _, name in {
            "MarketplaceService", "BadgeService", "GroupService", "SocialService", "PolicyService",
            "AvatarEditorService", "ExperienceNotificationService", "CaptureService", "HapticService",
            "GamepadService", "ProximityPromptService", "TextChatService", "Chat", "TeleportService",
            "VoiceChatService", "DataStoreService", "MemoryStoreService", "MessagingService",
            "AnalyticsService", "InsertService", "AssetService", "GeometryService", "ScriptContext",
            "StarterPlayer", "StarterGui", "StarterPack",
        } do
            assert(game:FindService(name) == nil or game:FindService(name).ClassName == name, name)
            local s = game:GetService(name)
            -- Roblox (checked) names a few services differently from their class.
            local expected_name = ({TeleportService = "Teleport Service", ScriptContext = "Script Context"})[name] or name
            assert(s ~= nil and s.ClassName == name and s.Name == expected_name, name .. " class")
            assert(s.Parent == game, name .. " parent")
            assert(game:GetService(name) == s, name .. " is one stable service")
            assert(game:FindService(name) == s, name .. " is findable once created")
        end
        -- Internal and Studio-only services stay unavailable to game scripts.
        assert(not pcall(function() return game:GetService("StudioService") end))
        assert(not pcall(function() return game:GetService("NotAService") end))
    "#).exec().unwrap();
}

// A real running client holds a NetworkClient (its own connection peer) under
// the DataModel, with a ClientReplicator child; the server never replicates it
// (NotReplicated), so detection scripts use its presence as a fingerprint. Rove
// must expose it the same way: found by a child walk with no prior GetService,
// by GetService/FindService, and carrying the ClientReplicator child.
#[test]
fn network_client_and_client_replicator_match_a_real_client() {
    let world = fixture();
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::signals::install(&lua, &world).unwrap();
    super::world::install(&lua, &world).unwrap();
    lua.load(r#"
        -- Present from a bare child walk, with no GetService call first.
        local nc = game:FindFirstChildOfClass("NetworkClient")
        assert(nc ~= nil, "NetworkClient missing from DataModel children")
        assert(nc.ClassName == "NetworkClient", "NetworkClient class")
        assert(nc.Parent == game, "NetworkClient parent is the DataModel")
        assert(nc:IsA("NetworkPeer") and nc:IsA("Instance"), "NetworkClient inheritance")

        -- GetService / FindService resolve to that same single instance.
        assert(game:GetService("NetworkClient") == nc, "GetService is the same NetworkClient")
        assert(game:FindService("NetworkClient") == nc, "FindService is the same NetworkClient")
        assert(game:GetService("NetworkClient") == nc, "NetworkClient is one stable service")

        -- The ClientReplicator child (a NetworkReplicator) is reachable.
        local rep = nc:FindFirstChildOfClass("ClientReplicator")
        assert(rep ~= nil, "ClientReplicator missing under NetworkClient")
        assert(rep.ClassName == "ClientReplicator", "ClientReplicator class")
        assert(rep.Parent == nc, "ClientReplicator parent is the NetworkClient")
        assert(rep:IsA("NetworkReplicator") and rep:IsA("Instance"), "ClientReplicator inheritance")
    "#).exec().unwrap();
}

// A real 0.751 client holds these engine services under the DataModel before
// a game's scripts ask for them (listed on the real client in Work at a Pizza
// Place): FindService finds them and a child walk counts them, with no
// GetService first. Each is the one service GetService later hands out.
#[test]
fn engine_services_exist_before_any_script_asks_for_them() {
    let world = fixture();
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::signals::install(&lua, &world).unwrap();
    super::world::install(&lua, &world).unwrap();
    let names = lua.create_sequence_from(super::world::REAL_CLIENT_SERVICES.iter().copied()).unwrap();
    lua.globals().set("NAMES", names).unwrap();
    lua.load(r#"
        local classes = {}
        for _, c in game:GetChildren() do classes[c.ClassName] = (classes[c.ClassName] or 0) + 1 end
        for _, n in NAMES do
            local found = game:FindService(n)
            assert(found ~= nil, n .. " is missing before GetService")
            assert(found.ClassName == n and found.Parent == game, n)
            assert(classes[n] == 1, n .. " is listed once among the DataModel's children")
            assert(game:GetService(n) == found, n .. " GetService gives the same service")
        end
        assert(game:FindService("ScriptContext").Name == "Script Context")
        local listed = {}
        for _, c in game:GetChildren() do table.insert(listed, c.ClassName) end
        local at = {}
        for i, c in listed do at[c] = at[c] or i end
        assert(at.Stats < at.Selection and at.Selection < at.ScriptContext and at.ScriptContext < at.Visit,
            "listed in the real client's order")
    "#).exec().unwrap();
}

// A real 0.751 client lists the DataModel's children in its engine's order,
// Workspace first, Run Service second (read on a real 0.751 client in Work at
// a Pizza Place, 23 Dec 2026): it makes its services at start and binds the
// replicated ones into them. Rove receives the server's services first and
// makes its own after, so without ranking, ReplicatedFirst or Lighting came
// first and Workspace tenth. Every listing must agree: GetChildren, the first
// level of GetDescendants, FindFirstChildOfClass/FindFirstChild first matches
// and getinstances, also for services that arrive or are made later.
#[test]
fn datamodel_children_come_in_the_real_client_order() {
    let snapshot = json!({"version":1,"sequence":3,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        // Received in the order a live session gets them, Workspace well after
        // services the real client lists later.
        {"id":"rf","class_name":"ReplicatedFirst","name":"ReplicatedFirst","parent":"game","properties":{},"server_owned":true},
        {"id":"light","class_name":"Lighting","name":"Lighting","parent":"game","properties":{},"server_owned":true},
        {"id":"snd","class_name":"SoundService","name":"SoundService","parent":"game","properties":{},"server_owned":true},
        {"id":"tp","class_name":"TeleportService","name":"Teleport Service","parent":"game","properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"p","class_name":"Part","name":"Part","parent":"ws","properties":{},"server_owned":true}
    ]});
    let world: WorldRef = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &world).unwrap();
    let order = lua.create_sequence_from(super::world::REAL_CLIENT_DATAMODEL_ORDER.iter().copied()).unwrap();
    lua.globals().set("ORDER", order).unwrap();
    let check = r#"
        local rank = {}
        for i, c in ORDER do rank[c] = i end
        local kids = game:GetChildren()
        assert(kids[1] == workspace, "first child is " .. kids[1].ClassName)
        assert(kids[2].ClassName == "RunService", "second child is " .. kids[2].ClassName)
        local last, unranked = 0, false
        for i, c in kids do
            local r = rank[c.ClassName]
            if r then
                assert(not unranked, c.ClassName .. " after a child the real client does not list")
                assert(r > last, c.ClassName .. " out of the real client's order at " .. i)
                last = r
            else
                unranked = true
            end
        end
        -- GetDescendants walks the same first level.
        local d, at = game:GetDescendants(), 1
        for _, c in kids do
            while d[at] ~= c do at += 1; assert(d[at] ~= nil, c.ClassName .. " missing from GetDescendants") end
        end
        assert(d[1] == workspace, "GetDescendants starts with Workspace")
        -- First matches and getinstances agree with that order.
        assert(game:FindFirstChildOfClass("Workspace") == workspace)
        assert(game:FindFirstChildWhichIsA("Instance") == workspace)
        local seen = {}
        for _, x in getinstances() do if x.Parent == game then table.insert(seen, x) end end
        assert(#seen == #kids, "getinstances lists each DataModel child once")
        for i, c in kids do assert(seen[i] == c, "getinstances order at " .. i) end
        return kids
    "#;
    lua.load(check).exec().unwrap();
    lua.load(r#"
        local kids = game:GetChildren()
        local function index(class)
            for i, c in kids do if c.ClassName == class then return i end end
        end
        assert(index("Stats") < index("SoundService") and index("SoundService") < index("ReplicatedFirst")
            and index("ReplicatedFirst") < index("TeleportService") and index("TeleportService") < index("Lighting")
            and index("Lighting") < index("Visit"), "received services sit among the engine's own")
    "#).exec().unwrap();

    // A service made on demand later takes its place, not the end.
    lua.load(r#"
        local ad = game:GetService("AdService")
        local kids = game:GetChildren()
        local at = table.find(kids, ad)
        assert(kids[at - 1].ClassName == "PermissionsService", "AdService follows " .. kids[at - 1].ClassName)
    "#).exec().unwrap();
    lua.load(check).exec().unwrap();

    // So does one the server sends later; a child the table does not name
    // stays after every ranked one.
    super::world::apply_delta_with_lua(&lua, &world, &json!({"version":1,"delta":true,"sequence":5,"actions":[
        {"sequence":4,"kind":"create","node":{"id":"rs","name":"ReplicatedStorage","class_name":"ReplicatedStorage","parent":"game","properties":{}}},
        {"sequence":5,"kind":"create","node":{"id":"odd","name":"Odd","class_name":"Folder","parent":"game","properties":{}}}
    ]}), None).unwrap();
    lua.load(check).exec().unwrap();
    lua.load(r#"
        local kids = game:GetChildren()
        local rs = game:FindFirstChild("ReplicatedStorage")
        local at = table.find(kids, rs)
        -- AdService is the nearest service before it that this world holds.
        assert(kids[at - 1].ClassName == "AdService", "ReplicatedStorage follows " .. kids[at - 1].ClassName)
        assert(kids[#kids].Name == "Odd", "an unlisted child goes last")
        assert(workspace.Part.Parent == workspace, "other parents keep their children")
    "#).exec().unwrap();
}

// Objects a script creates with Instance.new start with Roblox's defaults
// (measured on a Roblox server, see docs/property-defaults.md) instead of
// "property unavailable" errors.
#[test]
fn instance_new_objects_answer_roblox_defaults() {
    let world = fixture();
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &world).unwrap();
    lua.load(r#"
        local label = Instance.new("TextLabel")
        -- Roblox (checked with oc-luau) stores this default as 27, 42, 53 times the
        -- float 1/255, a hair above Color3.fromRGB(27, 42, 53).
        assert(string.format("%.17g", label.TextColor3.R) == "0.10588236153125763", "TextColor3")
        assert(label.TextColor3 ~= Color3.fromRGB(27, 42, 53), "TextColor3 bits")
        assert(label.BackgroundColor3 == Color3.fromRGB(163, 162, 165), "BackgroundColor3")
        assert(label.Font == Enum.Font.Legacy and label.FontSize == Enum.FontSize.Size8, "Font")
        assert(label.TextXAlignment == Enum.TextXAlignment.Center, "TextXAlignment")
        assert(label.TextYAlignment == Enum.TextYAlignment.Center, "TextYAlignment")
        assert(label.TextStrokeColor3 == Color3.new(0, 0, 0), "TextStrokeColor3")
        assert(label.FontFace.Weight == Enum.FontWeight.Regular, "FontFace")

        local emitter = Instance.new("ParticleEmitter")
        assert(emitter.Color.Keypoints[1].Value == Color3.new(1, 1, 1), "ParticleEmitter.Color")
        assert(emitter.Size.Keypoints[1].Value == 1, "ParticleEmitter.Size")
        assert(emitter.Lifetime.Min == 5 and emitter.Lifetime.Max == 10, "ParticleEmitter.Lifetime")
        assert(typeof(emitter.Shape) == "EnumItem", "ParticleEmitter.Shape")

        local highlight = Instance.new("Highlight")
        assert(highlight.FillColor == Color3.new(1, 0, 0), "Highlight.FillColor")
        assert(highlight.OutlineColor == Color3.new(1, 1, 1), "Highlight.OutlineColor")
        assert(highlight.DepthMode == Enum.HighlightDepthMode.AlwaysOnTop, "Highlight.DepthMode")

        assert(Instance.new("UICorner").CornerRadius == UDim.new(0, 8), "UICorner.CornerRadius")
        assert(typeof(Instance.new("Beam").Transparency) == "NumberSequence", "Beam.Transparency")
        assert(typeof(Instance.new("Trail").Color) == "ColorSequence", "Trail.Color")

        -- A value the script sets still wins over the default.
        label.TextColor3 = Color3.new(0, 1, 0)
        assert(label.TextColor3 == Color3.new(0, 1, 0), "set value wins")
    "#).exec().unwrap();
}

// Read on a real 0.751 client in Work at a Pizza Place (23 Dec 2026): Terrain's
// Size and ExtentsSize are its fixed 2044 x 252 x 2044 box, its physical
// properties read as the custom Plastic ones the place sends in the legacy
// five-component form (AcousticAbsorption 1), and GetService hands out
// the engine services the client holds that Rove did not know.
#[test]
fn terrain_extents_and_engine_services_answer_like_a_real_client() -> mlua::Result<()> {
    let snapshot = json!({"version":1,"sequence":3,"services":{"Workspace":"ws"},"job_id":"job",
        "initial_replication_complete":true,"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true,
            "received_creation_complete":true},
        {"id":"t","class_name":"Terrain","name":"Terrain","parent":"ws","properties":{
            "CustomPhysicalProperties":{"$physical_properties":[0.7,0.3,0.5,1,1]}},"server_owned":true,
            "received_creation_complete":true}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local t = workspace.Terrain
        assert(t.Size == Vector3.new(2044, 252, 2044), tostring(t.Size))
        assert(t.ExtentsSize == Vector3.new(2044, 252, 2044), tostring(t.ExtentsSize))
        assert(t.ExtentsCFrame == CFrame.identity)
        local expected = "0.699999988, 0.300000012, 0.5, 1, 1, 1"
        assert(typeof(t.CustomPhysicalProperties) == "PhysicalProperties", typeof(t.CustomPhysicalProperties))
        assert(tostring(t.CustomPhysicalProperties) == expected, tostring(t.CustomPhysicalProperties))
        assert(tostring(t.CurrentPhysicalProperties) == expected, tostring(t.CurrentPhysicalProperties))
        assert(t.Elasticity > 0.29 and t.Elasticity < 0.31 and t.Friction == 0.5)
        -- Terrain's mass is still its 2044 x 252 x 2044 box of density 0.7.
        assert(math.abs(t:GetMass() - 736987904) < 64, tostring(t:GetMass()))
        for _, name in {"AvatarCreationService", "FeatureRestrictionManager", "GenerationService",
                "ScriptProfilerService", "HeapProfilerService", "ModerationService"} do
            local service = game:GetService(name)
            assert(service ~= nil and service.ClassName == name and service.Name == name, name)
            assert(service.Parent == game and game:FindService(name) == service, name)
            assert(game:GetService(name) == service, name .. " is one service")
            assert(service.Archivable == true and typeof(service.Capabilities) == "SecurityCapabilities", name)
        end
    "#).exec()
}

// Effect scripts call these constantly; a headless client draws nothing, but
// the calls must succeed (and reject bad arguments as Roblox does).
#[test]
fn effect_methods_exist_and_check_their_arguments() {
    let world = fixture();
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &world).unwrap();
    lua.load(r#"
        local emitter = Instance.new("ParticleEmitter", workspace)
        emitter:Emit()
        emitter:Emit(25)
        emitter:FastForward(10)
        emitter:Clear()
        assert(not pcall(function() emitter:Emit("lots") end), "Emit wants a number")
        assert(pcall(function() emitter:Clear(1) end), "extra arguments are ignored (checked)")

        local beam = Instance.new("Beam", workspace)
        beam:SetTextureOffset(0.5)
        beam:SetTextureOffset()
        Instance.new("Trail", workspace):Clear()

        local part = Instance.new("Part")
        assert(part.BrickColor == BrickColor.new("Medium stone grey"), "BrickColor default")
    "#).exec().unwrap();
}

#[test]
fn humanoid_reports_accessories_and_body_parts() {
    let world = fixture();
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &world).unwrap();
    lua.load(r#"
        local character = Instance.new("Model", workspace)
        local humanoid = Instance.new("Humanoid", character)
        local head = Instance.new("Part", character); head.Name = "Head"
        local upper = Instance.new("Part", character); upper.Name = "LeftUpperArm"
        local root = Instance.new("Part", character); root.Name = "HumanoidRootPart"
        local stray = Instance.new("Part", workspace); stray.Name = "Head"
        local hat = Instance.new("Accessory", character)
        Instance.new("Folder", character)

        local worn = humanoid:GetAccessories()
        assert(#worn == 1 and worn[1] == hat, "GetAccessories")

        assert(humanoid:GetLimb(head) == Enum.Limb.Head, "GetLimb Head")
        assert(humanoid:GetLimb(upper) == Enum.Limb.LeftArm, "GetLimb R15 arm")
        assert(humanoid:GetLimb(stray) == Enum.Limb.Unknown, "part outside the character")
        assert(humanoid:GetBodyPartR15(upper) == Enum.BodyPartR15.LeftUpperArm, "GetBodyPartR15")
        assert(humanoid:GetBodyPartR15(root) == Enum.BodyPartR15.RootPart, "RootPart")
        assert(not pcall(function() humanoid:GetLimb(nil) end), "argument required")

        humanoid:RemoveAccessories()
        assert(#humanoid:GetAccessories() == 0 and hat.Parent == nil, "RemoveAccessories")
    "#).exec().unwrap();
}

// Every event in Roblox's API can be connected to, and tools raise
// Equipped/Unequipped when they move into or out of a character.
#[test]
fn api_events_connect() {
    let world = fixture();
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &world).unwrap();
    lua.load(r#"
        Instance.new("ProximityPrompt").PromptShown:Connect(function() end)
        Instance.new("Frame").MouseWheelForward:Connect(function() end)
        workspace.CurrentCamera.InterpolationFinished:Connect(function() end)
        assert(not pcall(function() return Instance.new("Frame").NotARealEvent:Connect(function() end) end))

    "#).exec().unwrap();
}

// Headless answers for prompts, tools, the camera and input devices: calls
// succeed with what a client with no screen or gamepad would report.
#[test]
fn headless_methods_for_prompts_tools_camera_and_input() {
    let snapshot = json!({"version":1,"sequence":1,"services":{"Players":"players","Workspace":"ws"},
    "nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
        {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{}},
        {"id":"player","class_name":"Player","name":"Tester","parent":"players",
            "received_creation_complete":true,"properties":{"UserId":77}}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &world).unwrap();
    lua.load(r#"
        local mps = game:GetService("MarketplaceService")
        local player = game:GetService("Players"):FindFirstChild("Tester")
        results = {}
        mps.PromptGamePassPurchaseFinished:Connect(function(p, id, bought) results.pass = {p, id, bought} end)
        mps.PromptProductPurchaseFinished:Connect(function(user, id, bought) results.product = {user, id, bought} end)
        mps:PromptGamePassPurchase(player, 123)
        mps:PromptProductPurchase(player, 456)
        mps:PromptPurchase(player, 789)
        assert(not pcall(function() mps:PromptGamePassPurchase(nil, 1) end), "needs a player")

        local tool = Instance.new("Tool")
        activated = 0
        tool.Activated:Connect(function() activated += 1 end)
        tool:Activate()

        local camera = Instance.new("Camera")
        assert(typeof(camera:GetRenderCFrame()) == "CFrame", "GetRenderCFrame")
        assert(camera:GetRoll() == 0)
        camera:SetRoll(0.5)
        assert(camera:GetRoll() == 0.5, "SetRoll")
        assert(#camera:GetPartsObscuringTarget({Vector3.zero}, {}) == 0)

        local uis = game:GetService("UserInputService")
        assert(#uis:GetConnectedGamepads() == 0)
        assert(uis:GetGamepadConnected(Enum.UserInputType.Gamepad1) == false)
        assert(uis:GetStringForKeyCode(Enum.KeyCode.Q) == "Q")
        assert(uis:GetStringForKeyCode(Enum.KeyCode.Seven) == "7")
        assert(uis:GetStringForKeyCode(Enum.KeyCode.LeftShift) == "")
    "#).exec().unwrap();
    super::scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_millis(50));
    lua.load(r#"
        assert(results.pass and results.pass[2] == 123 and results.pass[3] == false, "game pass prompt finished")
        assert(results.product and results.product[1] == 77 and results.product[3] == false, "product prompt finished with UserId")
        assert(activated == 0, "unequipped Tool:Activate must not fire Activated")
    "#).exec().unwrap();
}

// Server-only methods fail on the client with Roblox's own message.
#[test]
fn server_only_methods_fail_with_robloxs_client_message() {
    let world = fixture();
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &world).unwrap();
    lua.load(r#"
        local function message(f)
            local ok, err = pcall(f)
            assert(not ok, "expected an error")
            return tostring(err)
        end
        local part = Instance.new("Part", workspace)
        assert(message(function() return part:GetNetworkOwner() end):find("Network Ownership API can only be called from the Server.", 1, true))
        assert(message(function() part:SetNetworkOwner(nil) end):find("Network Ownership API", 1, true))
        local remote = Instance.new("RemoteEvent")
        assert(message(function() remote:FireAllClients() end):find("FireAllClients can only be called from the server", 1, true))
        local http = game:GetService("HttpService")
        assert(message(function() return http:GetAsync("https://example.com") end):find("Http requests can only be executed by game server", 1, true))
        local stores = game:GetService("DataStoreService")
        assert(message(function() return stores:GetDataStore("x") end):find("DataStore can't be accessed from client", 1, true))
        local memory = game:GetService("MemoryStoreService")
        assert(message(function() return memory:GetSortedMap("x") end):find("MemoryStoreService must be called from a Server.", 1, true))
        -- Methods Rove implements are left alone.
        assert(typeof(http:GenerateGUID(false)) == "string")
    "#).exec().unwrap();
}

// Client APIs answered by Roblox's web services. The network is replaced by
// canned replies; scripts wait for the answer the way they do on Roblox.
#[test]
fn web_backed_methods_answer_from_roblox_and_cache() {
    use super::web_lookup::{set_fetch, Fetch, Request};
    use std::sync::{Arc, Mutex};
    struct Canned(Mutex<Vec<String>>);
    impl Fetch for Canned {
        fn fetch(&self, request: &Request) -> Result<serde_json::Value, String> {
            let url = request.url().to_owned();
            self.0.lock().unwrap().push(url.clone());
            Ok(match url.as_str() {
                "https://groups.roblox.com/v2/users/77/groups/roles" => json!({"data": [
                    {"group": {"id": 123, "name": "Builders"}, "role": {"rank": 254, "name": "Admin"}, "isPrimaryGroup": true}
                ]}),
                "https://inventory.roblox.com/v1/users/77/items/GamePass/555" => json!({"data": [{"id": 555}]}),
                "https://inventory.roblox.com/v1/users/77/items/GamePass/556" => json!({"data": []}),
                "https://inventory.roblox.com/v1/users/77/items/GamePass/557" => json!({"data":[{"id":555}]}),
                "https://inventory.roblox.com/v1/users/77/items/GamePass/558" => json!({"data":[{"id":558,"userId":78}]}),
                "https://inventory.roblox.com/v1/users/77/items/GamePass/559" => json!({"data":[],"nextPageCursor":"more"}),
                "https://users.roblox.com/v1/users/1" => json!({"id": 1, "name": "Roblox"}),
                "https://users.roblox.com/v1/users/404" => return Err("HTTP 404 (Not Found)".into()),
                "https://badges.roblox.com/v1/users/77/badges/awarded-dates?badgeIds=42" => json!({"data": [{"badgeId": 42}]}),
                "https://economy.roblox.com/v2/assets/1818/details" => json!({"Name": "Classic Sword", "AssetId": 1818, "PriceInRobux": 0, "Owned":true}),
                "https://economy.roblox.com/v2/assets/1819/details" => json!({"Name": "Wrong", "AssetId": 1818}),
                "https://apis.roblox.com/game-passes/v1/game-passes/1818/product-info" =>
                    json!({"TargetId":1819, "ProductId":1818, "Name":"Wrong pass"}),
                other => return Err(format!("unexpected request {other}")),
            })
        }
    }
    let snapshot = json!({"version":1,"sequence":1,"services":{"Players":"players"},
    "nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{}},
        {"id":"player","class_name":"Player","name":"Tester","parent":"players",
            "received_creation_complete":true,"properties":{"UserId":77}}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &world).unwrap();
    let canned = Arc::new(Canned(Mutex::new(Vec::new())));
    set_fetch(&lua, canned.clone());
    let script: mlua::Function = lua.load(r#"
        return function()
            local players = game:GetService("Players")
            local p = players:FindFirstChild("Tester")
            results = {}
            results.inGroup = p:IsInGroup(123)
            results.rank = p:GetRankInGroup(123)
            results.role = p:GetRoleInGroup(123)
            results.notIn = p:IsInGroup(999)
            local m = game:GetService("MarketplaceService")
            results.asset = m:GetProductInfo(1818)
            results.owned = m:UserOwnsGamePassAsync(77,555)
            results.detail = m:GetPassOwnershipAsync(p,555)
            results.absent = m:GetPassOwnershipAsync(p,556)
            for i=557,559 do
                assert(not pcall(m.UserOwnsGamePassAsync,m,77,i))
            end
            results.asset.Name = "changed"
            results.fresh = m:GetProductInfoAsync(1818,Enum.InfoType.Asset)
            results.wrong = pcall(m.GetProductInfoAsync,m,1819)
            results.pass = pcall(m.GetProductInfo,m,1818,Enum.InfoType.GamePass)
            results.name = players:GetNameFromUserIdAsync(1)
            local ok, e = pcall(function() return players:GetNameFromUserIdAsync(404) end)
            results.failed = not ok and tostring(e)
            results.done = true
        end
    "#).eval().unwrap();
    super::scheduler::enqueue(&lua, script, MultiValue::new()).unwrap();
    for _ in 0..400 {
        super::scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_millis(20));
        if lua.load("return results and results.done").eval::<bool>().unwrap_or(false) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    lua.load(r#"
        assert(results.done, "the script finished")
        assert(results.inGroup == true and results.rank == 254 and results.role == "Admin", "group membership")
        assert(results.notIn == false, "not in another group")
        assert(results.fresh.Name=="Classic Sword" and results.fresh.PriceInRobux==0)
        assert(results.fresh.Owned==nil and results.fresh.Creator==nil)
        assert(results.owned and results.detail.IsOwned and results.absent.IsOwned==false)
        assert(results.wrong==false and results.pass==false)
        assert(results.name == "Roblox", "GetNameFromUserIdAsync")
        assert(results.failed and results.failed:find("404"), "a missing user fails: " .. tostring(results.failed))
    "#).exec().unwrap();
    let urls = canned.0.lock().unwrap().clone();
    let roles = urls.iter().filter(|u| u.ends_with("/groups/roles")).count();
    assert_eq!(urls.iter().filter(|u| u.ends_with("/1818/details")).count(), 1);
    assert_eq!(urls.iter().filter(|u| u.ends_with("/GamePass/555")).count(), 1);
    assert_eq!(roles, 1, "the user's groups are fetched once and reused: {urls:?}");
}


#[test]
fn lower_case_reads_find_upper_case_members_like_roblox() {
    // Roblox (checked): reads fall back to an upper-case first letter for
    // members, not for writes or children; aliases are distinct functions.
    let snapshot = json!({"version":1,"sequence":0,"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","properties":{}}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    super::world::install(&lua, &world).unwrap();
    lua.load(r#"
        local tb = Instance.new("TextBox")
        tb.Text = "hi"
        assert(tb.text == "hi" and tb.textSize == tb.TextSize)
        assert(not pcall(function() tb.text = "x" end) and tb.Text == "hi")
        assert(not pcall(function() return tb.tEXT end))
        local f = Instance.new("Folder") f.Name = "Thing" f.Parent = tb
        assert(not pcall(function() return tb.thing end))
        local g = Instance.new("Folder") g.Name = "text" g.Parent = tb
        assert(tb.text == g)
        assert(tb.clone ~= tb.Clone and tb.clone == tb.clone)
    "#).exec().unwrap();
}

#[test]
fn script_member_errors_match_roblox() {
    // Roblox (all checked on a server): namecall finds methods only, methods
    // and events cannot be assigned, read-only properties name themselves,
    // services keep their Parent and long names are cut.
    let lua = Lua::new();
    let ctx = fixture();
    super::world::install(&lua, &ctx).unwrap();
    lua.load(r#"
        local function err(f) local ok, e = pcall(f) assert(not ok) return e end
        local part = workspace.Part
        assert(err(function() return part:Name() end) == 'Name is not a valid member of Part "Workspace.Part"')
        assert(err(function() return workspace:Part() end) == 'Part is not a valid member of Workspace "Workspace"')
        assert(err(function() part.Destroy = 1 end) == 'Destroy is not a valid member of Part "Workspace.Part"')
        assert(err(function() part.Mass = 1 end) == 'Unable to assign property Mass. Property is read only')
        assert(err(function() part.ClassName = 'x' end) == 'Unable to assign property ClassName. Property is read only')
        assert(err(function() part.Parent = part end) == 'Attempt to set Workspace.Part as its own parent')
        assert(err(function() workspace:Destroy() end) == 'The Parent property of Workspace is locked')
        assert(err(function() workspace:Clone() end) == 'Workspace cannot be cloned')
        assert(string.find(err(function() return game[nil] end), 'invalid argument #2 (string expected, got nil)', 1, true))
        part.Name = string.rep('x', 150)
        assert(#part.Name == 100)
        assert(err(function() part.Name = string.rep('x', 200000) end)
            == 'Unable to assign property Name. Provided string length (200000) is greater than or equal to max length (200000)')
    "#).exec().unwrap();
}

#[test]
fn service_provider_members_exist_only_on_the_data_model() {
    // Roblox (checked): workspace.GetService is "GetService is not a valid
    // member of Workspace "Workspace"" (also FindService and service, and
    // through namecall); the DataModel keeps them.
    let lua = Lua::new();
    let ctx = fixture();
    super::world::install(&lua, &ctx).unwrap();
    lua.load(r#"
        local function err(f) local ok, e = pcall(f) assert(not ok) return e end
        assert(err(function() return workspace.GetService end) == 'GetService is not a valid member of Workspace "Workspace"')
        assert(err(function() return workspace:GetService("Workspace") end) == 'GetService is not a valid member of Workspace "Workspace"')
        assert(err(function() return workspace.FindService end) == 'FindService is not a valid member of Workspace "Workspace"')
        assert(err(function() return workspace.service end) == 'service is not a valid member of Workspace "Workspace"')
        assert(err(function() return workspace.Part.GetService end) == 'GetService is not a valid member of Part "Workspace.Part"')
        assert(type(game.GetService) == "function" and type(game.FindService) == "function")
        assert(type(workspace.FindFirstChild) == "function")
    "#).exec().unwrap();
}

#[test]
fn service_names_are_read_as_reflection_strings() {
    // Roblox (checked on a server): GetService/FindService/service read the
    // name as a reflection string. Any table is "{}", numbers are "%.20g"
    // text, a known reflection name that is no service gives nil, an
    // unknown one fails; Instances and functions read as known names
    // ("Instance", "function") and give nil.
    let lua = Lua::new();
    let ctx = fixture();
    super::world::install(&lua, &ctx).unwrap();
    lua.load(r#"
        local function err(f) local ok, e = pcall(f) assert(not ok, "expected an error") return e end
        for _, m in {"GetService", "FindService", "service"} do
            assert(err(function() return game[m](game, {}) end) == "'{}' is not a valid Service name")
            assert(err(function() return game[m](game, {a = 1}) end) == "'{}' is not a valid Service name")
            assert(err(function() return game[m](game, true) end) == "'true' is not a valid Service name")
            assert(err(function() return game[m](game, 0.1) end) == "'0.10000000000000000555' is not a valid Service name")
            assert(err(function() return game[m](game, 0/0) end) == "'NAN' is not a valid Service name")
            assert(err(function() return game[m](game, "a\0b") end) == "'a' is not a valid Service name")
            assert(err(function() return game[m](game, "PLAYERS") end) == "'PLAYERS' is not a valid Service name")
            assert(err(function() return game[m](game) end) == "Argument 1 missing or nil")
            assert(game[m](game, "Part") == nil and game[m](game, "Position") == nil)
            assert(game[m](game, "Plastic") == nil and game[m](game, "int") == nil)
            assert(game[m](game, workspace) == nil and game[m](game, print) == nil)
        end
        -- A real 0.751 client (read at identity 8, 23 Dec 2026): services it
        -- does not make give nil (LoginService, read by Pet Simulator 99;
        -- AccountService and TaskScheduler, which a server refuses), Studio
        -- services it does not know fail by name, and the settings classes
        -- are refused under the DataModel.
        assert(game:GetService("LoginService") == nil)
        assert(game:GetService("AccountService") == nil and game:GetService("TaskScheduler") == nil)
        assert(err(function() return game:GetService("StudioService") end) == "'StudioService' is not a valid Service name")
        assert(err(function() return game:FindService("StudioService") end) == "'StudioService' is not a valid Service name")
        assert(err(function() return game:GetService("LuaSettings") end) == "Invalid parent for Service. LuaSettings cannot be parented to " .. game.Name .. " .")
    "#).exec().unwrap();
}

/// Clones of one source share the values they got from it; every clone still
/// reads, writes and remaps references exactly as an independent copy.
#[test]
fn clones_share_source_values_and_stay_independent() {
    let snapshot = json!({"version":1,"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
        {"id":"m","class_name":"Model","name":"Template","parent":"ws","properties":{}},
        {"id":"p","class_name":"Part","name":"Body","parent":"m","properties":{
            "Transparency":0.25,"Reflectance":0.5,"Anchored":true,"Size":{"$vector3":[3,4,5]}}},
        {"id":"v","class_name":"ObjectValue","name":"Link","parent":"m","properties":{"Value":{"$ref":"p"}}}
    ],"services":{"Workspace":"ws"}});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    super::world::install(&lua, &world).unwrap();
    super::services::install(&lua, &world).unwrap();
    lua.load(
        r#"
        local template = workspace.Template
        local a, b, c = template:Clone(), template:Clone(), template:Clone()
        for _, m in {a, b, c} do
            m.Parent = workspace
            assert(m.Body.Transparency == 0.25 and m.Body.Reflectance == 0.5 and m.Body.Anchored == true)
            assert(m.Body.Size.X == 3 and m.Body.Size.Y == 4 and m.Body.Size.Z == 5)
            assert(m.Link.Value == m.Body, "reference remapped to the clone's own part")
        end
        a.Body.Transparency = 0.75
        template.Body.Reflectance = 0
        assert(a.Body.Transparency == 0.75 and b.Body.Transparency == 0.25 and c.Body.Transparency == 0.25)
        assert(template.Body.Reflectance == 0 and a.Body.Reflectance == 0.5 and b.Body.Reflectance == 0.5)
        local d = template:Clone()
        assert(d.Body.Reflectance == 0 and d.Body.Transparency == 0.25)
    "#,
    )
    .exec()
    .unwrap();
    let w = world.borrow();
    let parts: Vec<_> = w
        .nodes
        .iter()
        .filter(|(id, n)| n.name == "Body" && id.as_str() != "p")
        .map(|(_, n)| n.data.as_ref().unwrap().properties.clone())
        .collect();
    assert_eq!(parts.len(), 4);
    // The three clones made before the template changed share one map; the
    // one made after holds the template's new values.
    let sharing = parts.iter().filter(|p| parts.iter().filter(|q| p.shares_with(q)).count() >= 3).count();
    assert_eq!(sharing, 3);
}

#[test]
fn attributes_are_no_children_a_script_can_find() {
    // Roblox (checked with oc-luau on a live server): an attribute is never a
    // `$Attribute<name>` child. FindFirstChild (also recursive) and
    // WaitForChild find nothing, indexing errors as for any missing member,
    // and GetAttribute ignores a real value object of that name. Crossroads'
    // BrickBattle.Attributes module tells its own NumberValue/Vector3Value
    // children from plain attributes this way: a StringValue "holder" for the
    // character's string attribute ToolAnimation made it error ("Unexpected
    // attribute instance value: StringValue") on every simulation step.
    let lua = Lua::new();
    let world = fixture();
    super::signals::install(&lua, &world).unwrap();
    super::world::install(&lua, &world).unwrap();
    super::numeric::install(&lua).unwrap();
    lua.load(
        r#"
        local part = Instance.new("Part")
        part.Parent = workspace
        part:SetAttribute("S", "toolnone")
        part:SetAttribute("N", 5)
        part:SetAttribute("B", true)
        part:SetAttribute("V", Vector3.new(1, 2, 3))
        part:SetAttribute("V2", Vector2.new(1, 2))
        part:SetAttribute("C", Color3.new(1, 0, 0))
        for _, n in {"S", "N", "B", "V", "V2", "C"} do
            assert(part:FindFirstChild("$Attribute" .. n) == nil, n)
            local ok, err = pcall(function() return part["$Attribute" .. n] end)
            assert(not ok and string.find(err, "$Attribute" .. n .. " is not a valid member of Part", 1, true), tostring(err))
        end
        assert(workspace:FindFirstChild("$AttributeS", true) == nil)
        assert(#part:GetChildren() == 0 and #part:GetDescendants() == 0)

        -- A value object the game made is an ordinary child, and GetAttribute
        -- does not read it.
        local nv = Instance.new("NumberValue")
        nv.Name = "$AttributeT"
        nv.Value = 3
        nv.Parent = part
        assert(part:FindFirstChild("$AttributeT") == nv and part["$AttributeT"] == nv)
        assert(part:GetAttribute("T") == nil)

        -- BrickBattle.Attributes.getAttribute, as Crossroads runs it.
        local function getAttribute(instance, name)
            local holder = instance:FindFirstChild("$Attribute" .. name)
            if holder ~= nil then
                if holder:IsA("Vector3Value") then return holder.Value
                elseif holder:IsA("NumberValue") then return holder.Value
                else error("Unexpected attribute instance value: " .. holder.ClassName) end
            end
            return instance:GetAttribute(name)
        end
        assert(getAttribute(part, "S") == "toolnone")
        assert(getAttribute(part, "T") == 3)
        part:SetAttribute("S", nil)
        assert(getAttribute(part, "S") == nil)
    "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn expanded_received_wrappers_compact_back_to_records_with_the_same_reads() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;

    let mut nodes = vec![
        json!({"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}}),
        json!({"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}}),
    ];
    for i in 0..6 {
        let mut node = json!({"id":format!("p{i}"),"class_name":"Part","name":format!("P{i}"),"parent":"ws",
            "received_creation_complete":true,
            "properties":{"Size":{"$vector3":[1.0,2.0,i as f64]},"Transparency":0.25}});
        // Received attributes and tags are kept as the node's own data.
        if i == 1 || i == 2 {
            node["attributes"] = json!({"Hp":i});
            node["collection_tags"] = json!(["Tagged"]);
        }
        nodes.push(node);
    }
    let snapshot = json!({"version":1,"sequence":1,"nodes":nodes});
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
    let projection = ProjectionContext::new(&schema, HashMap::new()).unwrap();
    let store = WorldStore::from_snapshot(&snapshot).unwrap();
    let view = SharedWorldView::projected(store.view(), projection);
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, Some(&view)).unwrap()));
    let ids: Vec<String> = (0..6).map(|i| format!("p{i}")).collect();
    let reads = |world: &Rc<RefCell<World>>| {
        ids.iter()
            .map(|id| {
                let w = world.borrow();
                (
                    ["Size", "Transparency", "Name"]
                        .map(|key| get_property(world, id, key).ok()),
                    w.nodes.parent(id),
                    w.nodes.attribute(id, "Hp"),
                    w.nodes.has_tag(id, "Tagged"),
                    w.nodes.with_node(id, |n| (n.destroyed, n.local_revision)),
                )
            })
            .collect::<Vec<_>>()
    };
    {
        let mut w = world.borrow_mut();
        // Reads expand records into cached wrappers.
        for id in &ids {
            assert!(w.nodes.get(id).is_some());
            assert!(w.nodes.peek(id).is_some());
        }
        // p1 keeps a local value, p2 a local header (a new name), p3 is
        // destroyed (Parent nil) and p4 detached by a script.
        w.nodes.data_mut("p1").unwrap().local_overrides.insert("Transparency".into(), json!(0.75));
        w.nodes.get_mut("p2").unwrap().name = "Renamed".into();
        {
            let node = w.nodes.get_mut("p3").unwrap();
            node.destroyed = true;
            node.parent = None;
            node.local_overrides.insert("Parent".into(), Json::Null);
        }
        {
            let node = w.nodes.get_mut("p4").unwrap();
            node.parent = None;
            node.local_overrides.insert("Parent".into(), Json::Null);
        }
        for id in &ids {
            assert!(w.nodes.get(id).is_some());
        }
    }
    // Only the parts are of interest: compact the services' wrappers first.
    world.borrow_mut().nodes.compact_wrappers(usize::MAX);
    for id in &ids {
        assert!(world.borrow().nodes.get(id).is_some());
    }
    let before = reads(&world);
    let compacted = world.borrow_mut().nodes.compact_wrappers(usize::MAX);
    // p0 and p5 become records, p1 a record plus its local data (value,
    // attributes, tags), p3 and p4 records marked destroyed or detached;
    // p2 (its own name) stays.
    assert_eq!(compacted, 5);
    {
        let w = world.borrow();
        for id in ["p0", "p3", "p4", "p5"] {
            assert!(!w.nodes.is_materialized(id), "{id}");
        }
        assert_eq!(w.nodes.overlay_count(), 1);
        assert!(w.nodes.is_materialized("p1") && w.nodes.is_materialized("p2"));
    }
    assert_eq!(reads(&world), before);
    assert_eq!(get_property(&world, "p1", "Transparency").unwrap(), json!(0.75));
    assert_eq!(get_property(&world, "p2", "Name").unwrap(), json!("Renamed"));
    // Nothing is left to compact; a wrapper read again is rebuilt and can go again.
    assert_eq!(world.borrow_mut().nodes.compact_wrappers(usize::MAX), 0);
    assert!(world.borrow().nodes.get("p0").is_some());
    assert_eq!(world.borrow_mut().nodes.compact_wrappers(usize::MAX), 1);
    assert_eq!(reads(&world), before);
    // An entry shared with a fork (an Actor's world) stays: compacting it
    // would copy it rather than free it.
    assert!(world.borrow().nodes.get("p0").is_some());
    let fork = world.borrow().fork_for_vm();
    assert_eq!(world.borrow_mut().nodes.compact_wrappers(usize::MAX), 0);
    drop(fork);
    assert_eq!(world.borrow_mut().nodes.compact_wrappers(usize::MAX), 1);
    assert_eq!(reads(&world), before);
}

#[test]
fn terrain_is_always_anchored_as_on_roblox() {
    // Servers send Terrain without Anchored; Roblox reads true and ignores a write.
    let snapshot = json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
        {"id":"terrain","class_name":"Terrain","name":"Terrain","parent":"ws","properties":{}},
        {"id":"part","class_name":"Part","name":"Part","parent":"ws","properties":{"Anchored":false}}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    super::signals::install(&lua, &world).unwrap();
    super::world::install(&lua, &world).unwrap();
    let result: bool = lua
        .load(
            r#"
        local t=workspace:FindFirstChild("Terrain")
        assert(t.Anchored==true, "received Terrain reads anchored")
        local ok=pcall(function() t.Anchored=false end)
        assert(ok and t.Anchored==true, "a write is ignored")
        assert(workspace:FindFirstChild("Part").Anchored==false, "other parts keep their value")
        return true
    "#,
        )
        .eval()
        .unwrap();
    assert!(result);
}

#[test]
fn assembly_reports_follow_queued_anchoring_and_motion_order() -> mlua::Result<()> {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let schema = Schema { version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
        events: vec![], strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0 };
    let projection = ProjectionContext::new(&schema, Default::default()).unwrap();
    for shared in [false,true] {
        for input in ["Anchored","Massless","RootPriority","CFrame","ReplicationPV"] {
            for report_first in [false,true] {
                let ctx = fixture();
                ctx.borrow_mut().tolerate_unknown_sets = true;
                let lua = Lua::new();
                super::install_bindings(&lua,&ctx)?;
                let frame = json!({"$cframe":{"position":[3,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}});
                let pose = matches!(input,"CFrame" | "ReplicationPV");
                let mut queued = match input {
                    "Anchored" | "Massless" => json!({(input):false}),
                    "RootPriority" => json!({"RootPriority":10}),
                    _ => json!({(input):frame}),
                };
                let mut created = json!({"AssemblyMass":17,"AssemblyCenterOfMass":{"$vector3":[9,0,0]}});
                if report_first { std::mem::swap(&mut queued,&mut created); }
                // Keep the fallback geometry older than either packet so
                // only the field under test can invalidate the report.
                let mut revisions = json!({"Shape":1});
                if !pose {
                    created["CFrame"] = frame;
                    created["Mass"] = json!(8);
                    revisions["CFrame"] = json!(1);
                    revisions["Mass"] = json!(2);
                    if input != "Anchored" {
                        created["Anchored"] = json!(false);
                        revisions["Anchored"] = json!(1);
                    }
                }
                created["Shape"] = json!(1);
                let node = json!({"id":"late","name":"Late","class_name":"Part","parent":"ws",
                    "property_revisions":revisions,
                    "properties":created});
                let store = WorldStore::from_snapshot(&json!({"version":1,"sequence":5,"nodes":[
                    {"id":"ws","class_name":"Workspace","properties":{}},node]})).unwrap();
                let view = SharedWorldView::projected(store.view(),projection.clone());
                ctx.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":5,"actions":[
                    {"sequence":4,"kind":"set","id":"late","fields":queued},
                    {"sequence":5,"kind":"create","node":node}
                ]}),shared.then_some(&view)).unwrap();
                lua.globals().set("mass",if report_first && !pose { 8 } else { 17 })?;
                lua.globals().set("center",if report_first { 3 } else { 9 })?;
                lua.load(r#"
                    local p = workspace.Late
                    assert(p.AssemblyMass == mass, tostring(p.AssemblyMass))
                    assert(p.AssemblyCenterOfMass.X == center, tostring(p.AssemblyCenterOfMass))
                "#).exec()?;
            }
        }
    }
    Ok(())
}

#[test]
fn created_mass_reports_supersede_queued_geometry_until_next_shape_edit() -> mlua::Result<()> {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let schema = Schema { version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
        events: vec![], strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0 };
    let projection = ProjectionContext::new(&schema, Default::default()).unwrap();
    for (shared,early_mass,stale_report) in [
        (false,false,false), (true,false,false), (false,true,false), (true,true,false),
        (false,false,true), (true,false,true),
    ] {
        let ctx = fixture();
        ctx.borrow_mut().tolerate_unknown_sets = true;
        let lua = Lua::new();
        super::install_bindings(&lua,&ctx)?;
        let mut queued = json!({"Size":{"$vector3":[2,2,2]},"shape":1});
        let mut created = json!({"Mass":17});
        if early_mass { std::mem::swap(&mut queued, &mut created); }
        created["CustomPhysicalProperties"] = json!({"$physical_properties":[1,0.3,0.5,1,1]});
        let mut node = json!({"id":"late","name":"Late","class_name":"Part","parent":"ws",
            "properties":created});
        if stale_report { node["property_revisions"] = json!({"Mass":3}); }
        let store = WorldStore::from_snapshot(&json!({"version":1,"sequence":5,"nodes":[
            {"id":"ws","class_name":"Workspace","properties":{}},node]})).unwrap();
        let view = SharedWorldView::projected(store.view(),projection.clone());
        ctx.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":5,"actions":[
            {"sequence":4,"kind":"set","id":"late","fields":queued},
            {"sequence":5,"kind":"create","node":node}
        ]}),shared.then_some(&view)).unwrap();
        lua.globals().set("expected",if early_mass || stale_report { 8 } else { 17 })?;
        lua.load(r#"
            local p = workspace.Late
            assert(p:GetMass() == expected and p.Mass == expected, tostring(p.Mass))
            p.Shape = Enum.PartType.Ball
            assert(math.abs(p:GetMass() - 4*math.pi/3) < 0.00001, tostring(p.Mass))
        "#).exec()?;
    }
    Ok(())
}

#[test]
fn from_existing_copies_only_the_source_without_archivable_writes() -> mlua::Result<()> {
    let ctx = fixture();
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua,&ctx)?;
    lua.load(r#"
        source = Instance.new("ObjectValue")
        source.Name = "Template"
        source.Archivable = false
        source:SetAttribute("Score", 42)
        source:AddTag("Tagged")
        source.Value = Instance.new("Folder",source)
        for i=1,64 do Instance.new("Folder",source.Value) end
        changes=0
        source:GetPropertyChangedSignal("Archivable"):Connect(function() changes+=1 end)
        assert(source:Clone() == nil)
    "#).exec()?;
    let before = ctx.borrow().nodes.len();
    lua.load(r#"
        local copy = Instance.fromExisting(source)
        assert(changes == 0 and not source.Archivable, "source modified")
        assert(copy ~= source and copy.Parent == nil and copy.Name == source.Name)
        assert(not copy.Archivable and #copy:GetChildren() == 0)
        assert(copy.Value == source.Value and #source.Value:GetChildren() == 64)
        assert(copy:GetAttribute("Score") == 42 and copy:HasTag("Tagged"))
        assert(not pcall(Instance.fromExisting,Vector3.zero))
    "#).exec()?;
    assert_eq!(ctx.borrow().nodes.len(),before+1);
    Ok(())
}

#[test]
fn projected_clone_remaps_queued_references_and_preserves_local_edits() -> mlua::Result<()> {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let schema = Schema { version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
        events: vec![], strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0 };
    let projection = ProjectionContext::new(&schema, Default::default()).unwrap();
    let ctx = fixture();
    ctx.borrow_mut().tolerate_unknown_sets = true;
    let lua = Lua::new();
    super::install_bindings(&lua,&ctx)?;
    let parent = json!({"id":"folder","name":"Container","class_name":"Folder","parent":"ws"});
    let link = json!({"id":"link","name":"Link","class_name":"ObjectValue","parent":"folder"});
    let mut streamed = link.clone();
    streamed["attributes_known"] = json!(true);
    streamed["attributes"] = json!({"Score":7,"Offset":{"$vector3":[1,2,3]}});
    streamed["collection_tags_known"] = json!(true);
    streamed["collection_tags"] = json!(["Tracked"]);
    let store = WorldStore::from_snapshot(&json!({"version":1,"sequence":6,"nodes":[parent,streamed]})).unwrap();
    let view = SharedWorldView::projected(store.view(),projection);
    ctx.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":6,"actions":[
        {"sequence":4,"kind":"set","id":"link","fields":{"Value":{"$ref":"folder"}}},
        {"sequence":5,"kind":"create","node":parent},
        {"sequence":6,"kind":"create","node":link}
    ]}),Some(&view)).unwrap();
    lua.load(r#"
        local src = workspace.Container
        assert(src.Link.Value == src)
        local first = src:Clone()
        assert(first.Link.Value == first, "queued reference not remapped")
        assert(first.Link:GetAttribute("Score") == 7 and first.Link:HasTag("Tracked"))
        assert(first.Link:GetAttribute("Offset") == Vector3.new(1,2,3))
        src.Link:SetAttribute("Score", 9)
        src.Link:SetAttribute("Offset", nil)
        src.Link:RemoveTag("Tracked")
        src.Link:AddTag("Updated")
        src.Link.Value = workspace.Part
        local second = src:Clone()
        assert(second.Link.Value == workspace.Part, "local override lost")
        assert(second.Link:GetAttribute("Score") == 9 and second.Link:GetAttribute("Offset") == nil)
        assert(second.Link:HasTag("Updated") and not second.Link:HasTag("Tracked"))
        assert(first.Link:GetAttribute("Score") == 7 and first.Link:HasTag("Tracked"))
        assert(not first.Link:HasTag("Updated"))
        assert(first.Link.Value == first, "earlier clone changed")
        src.Link.Value = nil
        assert(src:Clone().Link.Value == nil, "cleared reference restored")
    "#).exec()
}

#[test]
fn projected_creation_uses_queued_frame_until_replaced_by_server_motion() -> mlua::Result<()> {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let schema = Schema { version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
        events: vec![], strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0 };
    let projection = ProjectionContext::new(&schema, Default::default()).unwrap();
    let frame = |x: f64| json!({"$cframe":{"position":[x,2.,3.],
        "rotation":[1.,0.,0.,0.,1.,0.,0.,0.,1.]}});
    for (key,shape_key,create_block) in [
        ("ReplicationPV","Shape",false), ("CFrame","shape",false),
        ("ReplicationPV","Shape",true), ("CFrame","shape",true),
    ] {
        let alternate = if shape_key == "Shape" { "shape" } else { "Shape" };
        let ctx = fixture();
        ctx.borrow_mut().sequence = 2;
        ctx.borrow_mut().tolerate_unknown_sets = true;
        let lua = Lua::new();
        super::install_bindings(&lua,&ctx)?;
        for (seq,x) in [(5,4.),(6,12.)] {
            let mut fields = json!({"Anchored":true,
                "CanQuery":true,"CanCollide":true,"Material":256});
            if seq == 6 { fields["ReplicationPV"] = frame(x); }
            if seq == 6 || create_block { fields[alternate] = json!(1); }
            let node = json!({"id":"late","name":"Late","class_name":"Part","parent":"ws","properties":fields});
            let store = WorldStore::from_snapshot(&json!({"version":1,"sequence":seq,"nodes":[
                {"id":"ws","class_name":"Workspace","properties":{}},node]})).unwrap();
            let view = SharedWorldView::projected(store.view(),projection.clone());
            let actions = if seq == 5 {
                json!([{"sequence":3,"kind":"set","id":"late","property":alternate,"value":1},
                    {"sequence":4,"kind":"set","id":"late","property":key,"value":frame(x),
                    "fields":{"Size":{"$vector3":[2.,2.,2.]},(shape_key):0}},
                    {"sequence":5,"kind":"create","node":node}])
            } else {
                json!([{"sequence":6,"kind":"set","id":"late","fields":fields}])
            };
            ctx.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":seq,
                "actions":actions}),Some(&view)).unwrap();
            lua.globals().set("expected",x)?;
            lua.globals().set("block",create_block || seq == 6)?;
            lua.load(r#"
                local p = workspace.Late
                assert(p.CFrame.Position.X == expected)
                assert(p.Position == p.CFrame.Position, tostring(p.Position))
                assert(p.Orientation == Vector3.zero and p.Rotation == Vector3.zero)
                local origin = Vector3.new(expected,10,3)
                local hit = workspace:Raycast(origin,Vector3.new(0,-20,0))
                assert(hit and hit.Instance == p, "missed queued part at "..expected)
                assert(math.abs(hit.Position.Y-3)<0.001, tostring(hit.Position))
                local nearby = workspace:GetPartBoundsInBox(p.CFrame,Vector3.one)
                assert(table.find(nearby,p), "bounds missing queued part")
                local camera = Instance.new("Camera")
                camera.CFrame = CFrame.new(origin)
                local hidden = camera:GetPartsObscuringTarget({Vector3.new(expected,-5,3)})
                assert(table.find(hidden,p), "camera missed queued part")
                local corner = origin + Vector3.new(0.8,0,0.8)
                local down = Vector3.new(0,-20,0)
                assert(p.Shape == (block and Enum.PartType.Block or Enum.PartType.Ball), tostring(p.Shape))
                assert((workspace:Raycast(corner,down) ~= nil) == block, "ray shape at "..expected)
                camera.CFrame = CFrame.new(corner)
                local blockers = camera:GetPartsObscuringTarget({corner+down})
                assert((table.find(blockers,p) ~= nil) == block, "camera shape at "..expected)
                camera:Destroy()
                local copy = p:Clone()
                local nested = copy:Clone()
                for _,part in {copy,nested} do
                    assert(part.Size == p.Size, "clone size "..tostring(part.Size))
                    assert(part.CFrame == p.CFrame, "clone frame "..tostring(part.CFrame))
                    assert(part.Shape == p.Shape, "clone shape "..tostring(part.Shape))
                    part:Destroy()
                end
                if expected==12 then
                    assert(not workspace:Raycast(Vector3.new(4,10,3),Vector3.new(0,-20,0)))
                end
            "#).exec()?;
            if seq == 6 {
                let w = ctx.borrow();
                assert!(w.nodes["late"].properties.local("CFrame").is_none());
                assert!(w.nodes["late"].properties.local(shape_key).is_none());
                assert!(w.nodes["late"].revisions.get(shape_key).is_none());
                assert!(w.nodes["late"].revisions.get("CFrame").is_none());
            }
        }
    }
    Ok(())
}

#[test]
fn queued_position_only_packet_preserves_previous_velocity_samples() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let schema = Schema { version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
        events: vec![], strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0 };
    let frame = |x| json!({"$cframe":{"position":[x,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}});
    let mut first = frame(4);
    first["$cframe"]["decoded_velocities"] = json!([[4,0,0],[0,9,0]]);
    let actions = [
        json!({"sequence":4,"kind":"set","id":"late","fields":{"ReplicationPV":first}}),
        json!({"sequence":5,"kind":"set","id":"late","fields":{"AssemblyLinearVelocity":{"$vector3":[8,0,0]}}}),
        json!({"sequence":6,"kind":"set_property","id":"late","key":"ReplicationPV","value":frame(12)}),
        json!({"sequence":7,"kind":"create","node":{"id":"late","class_name":"Part","parent":"ws","properties":{}}}),
    ];
    let store = WorldStore::from_snapshot(&json!({"version":1,"sequence":7,"nodes":[
        {"id":"ws","class_name":"Workspace","properties":{}},actions[3]["node"]]})).unwrap();
    let view = SharedWorldView::projected(store.view(),ProjectionContext::new(&schema,Default::default()).unwrap());
    for (split, shared) in (0..=3).flat_map(|split| [false,true].map(|shared| (split, shared))) {
        let ctx = fixture();
        let mut w = ctx.borrow_mut();
        w.tolerate_unknown_sets = true;
        for batch in [&actions[..split],&actions[split..]] {
            if let Some(last) = batch.last() {
                let projected = (shared && last["sequence"] == 7).then_some(&view);
                w.apply_delta(&json!({"version":1,"delta":true,"sequence":last["sequence"],"actions":batch}),projected).unwrap();
            }
        }
        let read = |key| super::world::get_property_from_world(&w,"late",key).unwrap();
        assert_eq!(read("Position")["$vector3"][0].as_f64(),Some(12.));
        assert_eq!(read("AssemblyLinearVelocity")["$vector3"][0].as_f64(),Some(8.));
        for key in ["AssemblyAngularVelocity","RotVelocity"] {
            assert_eq!(read(key)["$vector3"][1].as_f64(),Some(9.),"{key} split={split}");
        }
    }
}

#[test]
fn queued_motion_fills_only_gaps_in_newer_creation_fields() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let schema = Schema { version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
        events: vec![], strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0 };
    let projection = ProjectionContext::new(&schema, Default::default()).unwrap();
    let frame = |x: f64| json!({"$cframe":{"position":[x,0.,0.],
        "rotation":[1.,0.,0.,0.,1.,0.,0.,0.,1.]}});
    let mut pv = frame(4.);
    pv["$cframe"]["decoded_velocities"] = json!([[4.,0.,0.],[0.,9.,0.]]);
    let explicit = json!({"CFrame":frame(8.),"AssemblyLinearVelocity":{"$vector3":[8.,0.,0.]}});
    for (split,shared) in [(false,false),(true,false),(false,true),(true,true)] {
        for early_pose in [true,false] {
            let ctx = fixture();
            let mut w = ctx.borrow_mut();
            w.tolerate_unknown_sets = true;
            let motion = json!({"ReplicationPV":pv});
            let (early,late) = if early_pose { (&motion,&explicit) } else { (&explicit,&motion) };
            let mut actions = vec![json!({"sequence":4,"kind":"set","id":"late","fields":early})];
            if split {
                w.apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":actions}),None).unwrap();
                actions.clear();
            }
            let node = json!({"id":"late","class_name":"Part","parent":"ws","properties":late});
            actions.push(json!({"sequence":5,"kind":"create","node":node}));
            let store = WorldStore::from_snapshot(&json!({"version":1,"sequence":5,"nodes":[
                {"id":"ws","class_name":"Workspace","properties":{}},node]})).unwrap();
            let view = SharedWorldView::projected(store.view(),projection.clone());
            w.apply_delta(&json!({"version":1,"delta":true,"sequence":5,"actions":actions}),
                shared.then_some(&view)).unwrap();
            let read = |key| super::world::get_property_from_world(&w,"late",key).unwrap();
            let expected = if early_pose { 8. } else { 4. };
            assert_eq!(read("CFrame")["$cframe"]["position"][0],expected);
            assert_eq!(read("Position")["$vector3"][0],expected);
            assert_eq!(read("AssemblyLinearVelocity")["$vector3"][0],expected);
            assert_eq!(read("AssemblyAngularVelocity")["$vector3"][1],9.);
        }
    }
}

#[test]
fn standalone_motion_on_arrival_respects_independent_revisions() {
    let frame = |x: f64| json!({"$cframe":{"position":[x,0.,0.],
        "rotation":[1.,0.,0.,0.,1.,0.,0.,0.,1.]}});
    let mut pv = frame(12.);
    pv["$cframe"]["decoded_velocities"] = json!([[3.,4.,5.],[1.,2.,3.]]);
    for (explicit, expected) in [(None,12.),(Some(1),12.),(Some(2),8.),(Some(3),8.)] {
        let mut node = json!({"id":"body","class_name":"Part","name":"Body",
            "properties":{"ReplicationPV":pv,"AssemblyLinearVelocity":{"$vector3":[7.,0.,0.]}},
            "property_revisions":{"ReplicationPV":2,"AssemblyLinearVelocity":3}});
        if let Some(rev) = explicit {
            node["properties"]["CFrame"] = frame(8.);
            node["property_revisions"]["CFrame"] = json!(rev);
        }
        let snapshot = World::from_snapshot(&json!({"version":1,"sequence":4,"nodes":[node]}),None).unwrap();
        let created = fixture();
        created.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":[
            {"kind":"create","sequence":4,"node":node}
        ]}),None).unwrap();
        for w in [&snapshot, &*created.borrow()] {
            let read = |key| super::world::get_property_from_world(w,"body",key).unwrap();
            assert_eq!(read("CFrame")["$cframe"]["position"][0],expected);
            assert_eq!(read("Position")["$vector3"][0],expected);
            assert_eq!(read("AssemblyLinearVelocity")["$vector3"][0],7.);
            assert_eq!(read("AssemblyAngularVelocity")["$vector3"][1],2.);
            assert_eq!(w.nodes["body"].revisions.get("CFrame"), Some(&explicit.unwrap_or(0).max(2)));
        }
    }
}

#[test]
fn actor_snapshot_does_not_restore_solver_fields_after_server_takeover() -> mlua::Result<()> {
    for full in [false, true] {
        for local_edit in [false, true] {
            let root = fixture();
            super::frame_phases::local_physics::publish_test_motion(&root, "p", 5.)?;
            let mut actor = root.borrow().fork_for_actor("worker");
            actor.sync_actor_fork(&root.borrow());
            if local_edit {
                let data = actor.nodes.data_mut("p").unwrap();
                data.local_overrides.insert("Transparency".into(), json!(0.25));
                data.local_revision += 1;
            }
            root.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":[
                {"kind":"set","sequence":4,"id":"p","fields":{"ReplicationPV":{"$cframe":{
                    "position":[42.0,5.0,54.0],"rotation":[1.,0.,0.,0.,1.,0.,0.,0.,1.],
                    "decoded_velocities":[[7.,0.,0.],[0.,2.,0.]]}}}}
            ]}), None).unwrap();
            if full { actor.sync_actor_fork_full(&root.borrow()); }
            else { actor.sync_actor_fork(&root.borrow()); }
            let fields = &actor.nodes.get("p").unwrap().local_overrides;
            for key in ["CFrame","AssemblyLinearVelocity","AssemblyAngularVelocity"] {
                assert!(!fields.contains_key(key), "stale {key}: full={full} local={local_edit}");
            }
            assert_eq!(fields.contains_key("Transparency"), local_edit);
            let frame = super::world::get_property_from_world(&actor,"p","CFrame")?;
            assert_eq!(frame["$cframe"]["position"][0], 42.);
            for (key, axis, value) in [("Position",0,42.),("AssemblyLinearVelocity",0,7.),
                ("Velocity",0,7.),("AssemblyAngularVelocity",1,2.),("RotVelocity",1,2.)] {
                let v = super::world::get_property_from_world(&actor,"p",key)?;
                assert_eq!(v["$vector3"][axis], value, "{key}");
            }
        }
    }
    Ok(())
}

#[test]
fn a_received_replication_pv_supersedes_a_local_pose_and_velocity() {
    // A server NPC moves by instance state replication (ReplicationPV). A local
    // pose written in between (in-VM physics stepping the part) must not hide
    // the poses received after it.
    let world = fixture();
    for (key, value) in [
        ("CFrame", json!({"$cframe":{"position":[5.0,25.0,5.0],"rotation":[1.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,1.0]}})),
        ("Position", json!({"$vector3":[5.0,25.0,5.0]})),
        ("AssemblyLinearVelocity", json!({"$vector3":[16.0,-21.0,-6.0]})),
    ] {
        super::world::set_engine_property(&world, "p", key, value, None).unwrap();
    }
    world.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":4,"actions":[
        {"kind":"set","sequence":4,"id":"p","fields":{"ReplicationPV":{"$cframe":{"position":[-147.0,5.0,54.0],
            "rotation":[1.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,1.0]}}}}
    ]}), None).unwrap();
    let w = world.borrow();
    let overrides = &w.nodes.get("p").unwrap().local_overrides;
    for key in ["CFrame", "Position", "AssemblyLinearVelocity"] {
        assert!(!overrides.contains_key(key), "{key} still overrides the received pose");
    }
}

#[test]
fn a_stray_replication_pv_never_replaces_the_clients_own_poses() {
    // Its own character and parts its peer owns are simulated here: a received
    // ReplicationPV for one (none should come) keeps the local pose.
    let snapshot = json!({"version":1,"sequence":3,"services":{"Workspace":"ws"},"local_player":"me","nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{},"server_owned":true},
        {"id":"me","class_name":"Player","name":"Me","parent":"players","properties":{"Character":{"$ref":"char"}},"server_owned":true},
        {"id":"char","class_name":"Model","name":"Me","parent":"ws","properties":{},"server_owned":true},
        {"id":"root","class_name":"Part","name":"HumanoidRootPart","parent":"char","properties":{"NetworkOwnerV3":5},"server_owned":true},
        {"id":"crate","class_name":"Part","name":"Crate","parent":"ws","properties":{"NetworkOwnerV3":5},"server_owned":true},
        {"id":"npc","class_name":"Part","name":"Npc","parent":"ws","properties":{"NetworkOwnerV3":2},"server_owned":true}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let local = json!({"$cframe":{"position":[1.0,2.0,3.0],"rotation":[1.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,1.0]}});
    for id in ["root", "crate", "npc"] {
        super::world::set_engine_property(&world, id, "CFrame", local.clone(), None).unwrap();
    }
    let pv = json!({"$cframe":{"position":[9.0,9.0,9.0],"rotation":[1.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,1.0]}});
    world.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":6,"actions":[
        {"kind":"set","sequence":4,"id":"root","fields":{"ReplicationPV":pv}},
        {"kind":"set","sequence":5,"id":"crate","fields":{"ReplicationPV":pv}},
        {"kind":"set","sequence":6,"id":"npc","fields":{"ReplicationPV":pv}}
    ]}), None).unwrap();
    let w = world.borrow();
    let has = |id: &str| w.nodes.get(id).unwrap().local_overrides.contains_key("CFrame");
    assert!(has("root"), "the own character's pose was replaced");
    assert!(has("crate"), "a part this client owns lost its pose");
    assert!(!has("npc"), "a server part kept a stale local pose");
}

#[test]
fn live_client_datamodel_is_named_ugc_and_offline_snapshots_keep_game() {
    // A live session never receives the DataModel (services name it only as
    // their parent), so the host's root stands in for `game`. A real client
    // names it "Ugc" (MacSploit captures, 5 and 9 Dec 2026); a Roblox server
    // and offline snapshots without a DataModel say "Game".
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;

    let received = json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[
        {"id":"ws","class_name":"Workspace","name":"Workspace","properties":{}}
    ]});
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
    let projection = ProjectionContext::new(&schema, HashMap::new()).unwrap();
    let store = WorldStore::from_snapshot(&received).unwrap();
    let view = SharedWorldView::projected(store.view(), projection);

    for (shared, name) in [(true, "Ugc"), (false, "Game")] {
        let world = Rc::new(RefCell::new(
            World::from_snapshot(&received, shared.then_some(&view)).unwrap(),
        ));
        let lua = Lua::new();
        super::world::install(&lua, &world).unwrap();
        lua.globals().set("expected", name).unwrap();
        lua.load(
            r#"
            assert(game.Name == expected, game.Name)
            assert(tostring(game) == expected, tostring(game))
            assert(game:GetFullName() == expected, game:GetFullName())
            assert(workspace:GetFullName() == 'Workspace', workspace:GetFullName())
            local ok, err = pcall(function() return game.Nope end)
            assert(not ok)
            assert(string.find(tostring(err), 'Nope is not a valid member of DataModel "' .. expected .. '"', 1, true), tostring(err))
            "#,
        )
        .exec()
        .unwrap_or_else(|e| panic!("shared={shared}: {e}"));
    }
}

#[test]
fn base_part_size_clamps_each_axis_to_the_minimum() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        for _, class in {"Part", "WedgePart", "MeshPart", "TrussPart"} do
            local p = Instance.new(class)
            p.Size = Vector3.zero
            assert(p.Size == Vector3.one * 0.001, class .. " zero " .. tostring(p.Size))
            p.Size = Vector3.new(-5, 2, 0.0001)
            assert(p.Size == Vector3.new(0.001, 2, 0.001), class .. " negative " .. tostring(p.Size))
        end
        local p = Instance.new("Part")
        p.Size = Vector3.new(3, 4, 5)
        assert(p.Size == Vector3.new(3, 4, 5), "unchanged")
        -- Only parts clamp: other Vector3 Size properties keep the value.
        local s = Instance.new("PhysicsActivitySensor")
        s.Size = Vector3.zero
        assert(s.Size == Vector3.zero, "sensor " .. tostring(s.Size))
    "#).exec()
}

#[test]
fn received_parts_answer_assembly_velocity_without_an_explicit_value() -> mlua::Result<()> {
    // Live servers send BaseParts without AssemblyLinearVelocity/AssemblyAngularVelocity
    // (they carry the legacy Velocity/RotVelocity, or nothing for a resting part).
    let snapshot = json!({"version":1,"sequence":3,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{"Gravity":196.2},"server_owned":true},
        {"id":"a","class_name":"Part","name":"Anchored","parent":"ws","properties":{"Anchored":true},"server_owned":true},
        {"id":"m","class_name":"Part","name":"Moving","parent":"ws","properties":{"Anchored":false,"Velocity":{"$vector3":[1,2,3]},"RotVelocity":{"$vector3":[0,4,0]}},"server_owned":true},
        {"id":"s","class_name":"SpawnLocation","name":"Spawn","parent":"ws","properties":{"Anchored":true},"server_owned":true}
    ]});
    let world: WorldRef = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local zero = Vector3.zero
        for _, name in {"Anchored", "Spawn"} do
            local p = workspace[name]
            for _, k in {"AssemblyLinearVelocity", "AssemblyAngularVelocity", "Velocity", "RotVelocity"} do
                local ok, v = pcall(function() return p[k] end)
                assert(ok and v == zero, name .. "." .. k .. " " .. tostring(v))
            end
        end
        local m = workspace.Moving
        assert(m.AssemblyLinearVelocity == Vector3.new(1, 2, 3), "linear " .. tostring(m.AssemblyLinearVelocity))
        assert(m.AssemblyAngularVelocity == Vector3.new(0, 4, 0), "angular")
        assert(m.Velocity == Vector3.new(1, 2, 3) and m.RotVelocity == Vector3.new(0, 4, 0), "legacy")
        assert(typeof(workspace.Anchored:GetVelocityAtPosition(Vector3.zero)) == "Vector3", "velocity at position")
    "#).exec()
}

#[test]
fn received_ancestor_removal_reports_tagged_descendants_removed() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    world.borrow_mut().apply_delta(&json!({"version":1,"delta":true,"sequence":6,
        "services":{"CollectionService":"cs"},"actions":[
            {"kind":"create","sequence":4,"node":{"id":"cs","class_name":"CollectionService","parent":"game"}},
            {"kind":"create","sequence":5,"node":{"id":"owner","class_name":"Folder","name":"Owner","parent":"ws"}},
            {"kind":"create","sequence":6,"node":{"id":"bag","class_name":"Folder","name":"Bag","parent":"owner"}}
        ]}), None).unwrap();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &world)?;
    super::world::apply_delta_with_lua(&lua, &world, &json!({"version":1,"delta":true,"sequence":8,"actions":[
        {"kind":"create","sequence":7,"node":{"id":"gun","class_name":"Folder","name":"Pistol","parent":"bag"}},
        {"kind":"set_tags","sequence":8,"id":"gun","tags":["Inv"]}
    ]}), None).unwrap();
    lua.load(r#"
        local cs = game:GetService("CollectionService")
        removed = 0
        cs:GetInstanceRemovedSignal("Inv"):Connect(function() removed += 1 end)
        assert(#cs:GetTagged("Inv") == 1)
    "#).exec()?;
    for (sequence, action) in [
        (9, json!({"kind":"set","sequence":9,"id":"owner","fields":{"Parent":null}})),
        (10, json!({"kind":"remove","sequence":10,"ids":["owner"]})),
    ] {
        super::world::apply_delta_with_lua(&lua, &world, &json!({"version":1,"delta":true,"sequence":sequence,
            "actions":[action]}), None).unwrap();
        super::scheduler::step(&lua, &queue, std::time::Instant::now(), std::time::Duration::from_secs(1));
        let (removed, tagged): (i64, i64) = lua.load(
            "return removed, #game:GetService('CollectionService'):GetTagged('Inv')").eval()?;
        eprintln!("after seq {sequence}: removed={removed} tagged={tagged}");
        assert_eq!((removed, tagged), (1, 0), "seq {sequence}");
    }
    Ok(())
}

/// Servers don't send Archivable for services or engine-made instances;
/// every Instance reads true unless set otherwise (game.Lighting.Archivable
/// raised "unavailable in snapshot", which any script could notice).
#[test]
fn received_services_and_parts_without_archivable_read_true() -> mlua::Result<()> {
    let snapshot = json!({"version":1,"sequence":3,"services":{"Workspace":"ws","Lighting":"light"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"light","class_name":"Lighting","name":"Lighting","parent":"game","properties":{},"server_owned":true},
        {"id":"p","class_name":"Part","name":"Part","parent":"ws","properties":{"Anchored":true},"server_owned":true,
            "received_creation_complete":true}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        assert(game.Archivable == true and workspace.Archivable == true)
        assert(game:GetService("Lighting").Archivable == true)
        assert(workspace.Part.Archivable == true)
        workspace.Part.Archivable = false
        assert(workspace.Part.Archivable == false)
    "#).exec()
}

/// Members every client answers that servers never send: Terrain's
/// inherited BasePart values, DataModel's deprecated accessors and enums.
#[test]
fn terrain_and_datamodel_answer_their_unsent_members() -> mlua::Result<()> {
    let snapshot = json!({"version":1,"sequence":3,"services":{"Workspace":"ws","Lighting":"light"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"light","class_name":"Lighting","name":"Lighting","parent":"game","properties":{},"server_owned":true},
        {"id":"t","class_name":"Terrain","name":"Terrain","parent":"ws","properties":{},"server_owned":true,
            "received_creation_complete":true}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local t = workspace.Terrain
        assert(t.BrickColor == BrickColor.new("Medium stone grey") and t.Color == t.BrickColor.Color)
        assert(t.Elasticity > 0.29 and t.Elasticity < 0.31 and t.Friction == 0.5)
        assert(t.CanCollide == true and t.Locked == true and t.BottomSurface == Enum.SurfaceType.Inlet)
        assert(t.ExtentsCFrame == CFrame.identity and t.ResizeIncrement == 1)
        assert(typeof(t.ResizeableFaces) == "Faces" and not t.ResizeableFaces.Top)
        assert(game:GetService("Debris").MaxItems == 1000)
        assert(game:GetService("PathfindingService").EmptyCutoff == 0)
        assert(game:GetService("TestService").Is30FpsThrottleEnabled == true)
        assert(game:GetService("GuiService").CoreGuiNavigationEnabled == true)
        assert(game:GetService("GuiService").TouchControlsEnabled == true)
        assert(game:GetService("JointsService").Archivable == false)
        assert(typeof(workspace.Capabilities) == "SecurityCapabilities")
        local tcs = game:GetService("TextChatService")
        assert(tcs.ChatTranslationEnabled == true and tcs.ChatVersion == Enum.ChatVersion.TextChatService)
        assert(t.LocalTransparencyModifier == 0 and t.Orientation == Vector3.zero and t.MaterialVariant == "")
        assert(game.lighting == game:GetService("Lighting"))
        assert(game.Genre == Enum.Genre.All, tostring(game.Genre))
        assert(game.MatchmakingType == Enum.MatchmakingType.Default, tostring(game.MatchmakingType))
        assert(workspace.InterpolationThrottling == Enum.InterpolationThrottlingMode.Default)
    "#).exec()
}

/// Received parts answer their derived physical members like a real client
/// (read on a real 0.751 client, 23 Dec 2026, Work at a Pizza Place): anchored
/// parts outside Workspace report their own AssemblyMass, Extents are the part's
/// own CFrame and Size, SpecificGravity follows the effective density, a long
/// TrussPart only resizes along its axis, formFactor mirrors FormFactor, a
/// replicated mesh's (NotReplicated) CollisionFidelity is Default while its
/// RenderFidelity arrives as RenderFidelityReplicate, constraints outside a
/// WorldRoot read 0, and a wrap's world origins follow its part.
#[test]
fn received_parts_answer_their_derived_physical_members() -> mlua::Result<()> {
    let material = |v: i64| json!({"$enum":{"type":"Material","value":v}});
    let cf = |p: [f64; 3]| json!({"$cframe":{"position":p,"rotation":[1,0,0,0,1,0,0,0,1]}});
    let part = |id: &str, class: &str, parent: &str, size: [f64; 3], mat: i64, custom: Json, anchored: bool, extra: Json| {
        let mut props = json!({"Size":{"$vector3":size},"Material":material(mat),"CustomPhysicalProperties":custom,
            "Anchored":anchored,"Massless":false,"CFrame":cf([10.,2.,-5.]),
            "Shape":{"$enum":{"type":"PartType","value":1}},"formFactorRaw":2});
        for (k, v) in extra.as_object().unwrap() { props[k] = v.clone(); }
        json!({"id":id,"class_name":class,"name":id,"parent":parent,"properties":props,"server_owned":true,
            "received_creation_complete":true})
    };
    let snapshot = json!({"version":1,"sequence":3,"initial_replication_complete":true,
        "services":{"Workspace":"ws","ReplicatedStorage":"rs","MaterialService":"mats"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"mats","class_name":"MaterialService","name":"MaterialService","parent":"game","properties":{},"server_owned":true,
            "received_creation_complete":true},
        {"id":"rs","class_name":"ReplicatedStorage","name":"ReplicatedStorage","parent":"game","properties":{},"server_owned":true},
        part("p","Part","rs",[1.,1.,1.],256,Json::Null,true,json!({})),
        part("spawn","SpawnLocation","ws",[6.,0.4,6.],256,Json::Null,true,json!({})),
        part("truss","TrussPart","rs",[2.,10.1,2.],1040,Json::Null,true,json!({})),
        part("seat","VehicleSeat","rs",[3.6,1.,2.],1312,json!({"$physical_properties":[0.35,0.35,0.05,1,1]}),false,json!({})),
        part("mesh","MeshPart","rs",[0.5,1.,0.5],256,Json::Null,false,json!({"RenderFidelityReplicate":1,
            "InitialSize":{"$vector3":[1,2,1]},"UnscaledVolume":2})),
        {"id":"a0","class_name":"Attachment","name":"A0","parent":"p","properties":{},"server_owned":true},
        {"id":"a1","class_name":"Attachment","name":"A1","parent":"truss","properties":{},"server_owned":true},
        {"id":"slide","class_name":"PrismaticConstraint","name":"Slide","parent":"rs","properties":{
            "Attachment0":{"$ref":"a0"},"Attachment1":{"$ref":"a1"}},"server_owned":true},
        {"id":"wrap","class_name":"WrapTarget","name":"Wrap","parent":"mesh","properties":{
            "CageOrigin":cf([0.,0.5,0.]),"ImportOrigin":cf([0.,-2.,0.])},"server_owned":true}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local rs = game:GetService("ReplicatedStorage")
        local p, truss, seat, mesh = rs.p, rs.truss, rs.seat, rs.mesh
        local spawn = workspace.spawn
        local function near(a, b) return math.abs(a - b) < 1e-4 end
        assert(near(p.AssemblyMass, 0.7) and p.AssemblyMass == p.Mass, tostring(p.AssemblyMass))
        assert(near(truss.AssemblyMass, 317.14), tostring(truss.AssemblyMass))
        assert(spawn.AssemblyMass == math.huge, tostring(spawn.AssemblyMass))
        for _, part in {p, truss, seat, mesh, spawn} do
            assert(part.ExtentsCFrame == part.CFrame, part.Name .. " " .. tostring(part.ExtentsCFrame))
            assert(part.ExtentsSize == part.Size, part.Name .. " " .. tostring(part.ExtentsSize))
        end
        assert(near(p.SpecificGravity, 0.7) and near(truss.SpecificGravity, 7.85), tostring(truss.SpecificGravity))
        assert(near(seat.SpecificGravity, 0.35), tostring(seat.SpecificGravity))
        assert(truss.ResizeableFaces.Top and truss.ResizeableFaces.Bottom and not truss.ResizeableFaces.Left
            and not truss.ResizeableFaces.Front, tostring(truss.ResizeableFaces))
        assert(p.ResizeableFaces.Left and p.ResizeableFaces.Front)
        local fresh = Instance.new("TrussPart")
        assert(fresh.ResizeableFaces.Left and fresh.ResizeableFaces.Top and fresh.ResizeableFaces.Front)
        assert(spawn.formFactor == Enum.FormFactor.Plate and spawn.formFactor == spawn.FormFactor, tostring(spawn.formFactor))
        assert(mesh.CollisionFidelity == Enum.CollisionFidelity.Default, tostring(mesh.CollisionFidelity))
        assert(Instance.new("MeshPart").CollisionFidelity == Enum.CollisionFidelity.Box)
        mesh.CollisionFidelity = Enum.CollisionFidelity.Hull
        assert(mesh.CollisionFidelity == Enum.CollisionFidelity.Hull, tostring(mesh.CollisionFidelity))
        assert(mesh.RenderFidelity == Enum.RenderFidelity.Precise, tostring(mesh.RenderFidelity))
        assert(rs.Slide.CurrentPosition == 0, tostring(rs.Slide.CurrentPosition))
        local wrap = mesh.Wrap
        assert(wrap.CageOriginWorld == mesh.CFrame * wrap.CageOrigin, tostring(wrap.CageOriginWorld))
        -- ImportOrigin is relative to the cage origin, not the part.
        assert(wrap.ImportOriginWorld.Position == Vector3.new(10, 0.5, -5), tostring(wrap.ImportOriginWorld))
    "#).exec()
}

/// Received services and objects read Capabilities as a SecurityCapabilities
/// value whether the server sent the bare mask 0 or nothing, and JointsService
/// reads Archivable false although the server replicates it true (read on a
/// real 0.751 client, 23 Dec 2026).
#[test]
fn received_capabilities_and_joints_service_read_like_a_real_client() -> mlua::Result<()> {
    let snapshot = json!({"version":1,"sequence":3,
        "services":{"Workspace":"ws","StarterGui":"sg","AssetService":"as","JointsService":"js","Teams":"teams"},
        "nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{"Capabilities":0},
            "server_owned":true,"received_creation_complete":true},
        {"id":"sg","class_name":"StarterGui","name":"StarterGui","parent":"game","properties":{"Capabilities":0},
            "server_owned":true,"received_creation_complete":true},
        {"id":"as","class_name":"AssetService","name":"AssetService","parent":"game","properties":{},
            "server_owned":true,"received_creation_complete":true},
        {"id":"teams","class_name":"Teams","name":"Teams","parent":"game","properties":{"Capabilities":2},
            "server_owned":true,"received_creation_complete":true},
        {"id":"js","class_name":"JointsService","name":"JointsService","parent":"game",
            "properties":{"Archivable":true,"Capabilities":0},"server_owned":true,"received_creation_complete":true},
        {"id":"p","class_name":"Part","name":"P","parent":"ws","properties":{"Capabilities":0},
            "server_owned":true,"received_creation_complete":true},
        {"id":"f","class_name":"Folder","name":"F","parent":"ws","properties":{},
            "server_owned":true,"received_creation_complete":true}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local empty = SecurityCapabilities.new()
        local list = {workspace, game:GetService("StarterGui"), game:GetService("AssetService"),
            game:GetService("JointsService"), workspace.P, workspace.F}
        for _ = 1, 2 do -- the second pass takes the cached member path
            for _, inst in list do
                local caps = inst.Capabilities
                assert(typeof(caps) == "SecurityCapabilities", inst.Name .. " " .. typeof(caps))
                assert(caps == empty, inst.Name)
                assert(tostring(caps) == tostring(empty))
            end
        end
        -- A non-empty mask keeps its bits: bit 1 is the item whose Value is 1.
        local one
        for _, item in Enum.SecurityCapability:GetEnumItems() do
            if item.Value == 1 then one = item end
        end
        local teams = game:GetService("Teams").Capabilities
        assert(typeof(teams) == "SecurityCapabilities" and teams == SecurityCapabilities.new(one))
        local js = game:GetService("JointsService")
        assert(js.Archivable == false and js.archivable == false)
        assert(js.Archivable == false)
        js.Archivable = true
        assert(js.Archivable == true)
    "#).exec()
}

/// Humanoid.LeftLeg/RightLeg name the rig's legs: the upper legs of an R15
/// character (read on a real 0.751 client, 23 Dec 2026) and "Left Leg"/
/// "Right Leg" of an R6 one. RootPart falls back to the rig's torso without
/// a HumanoidRootPart. The client's CurrentCamera near plane sits 0.1 studs
/// ahead of the lens, other cameras' 0.5, and screen rays start on it.
#[test]
fn humanoid_legs_and_client_camera_near_plane_match_a_real_client() -> mlua::Result<()> {
    let r15 = json!({"$enum":{"type":"HumanoidRigType","value":1}});
    let r6 = json!({"$enum":{"type":"HumanoidRigType","value":0}});
    let part = |id: &str, name: &str, parent: &str| json!({"id":id,"class_name":"MeshPart","name":name,
        "parent":parent,"properties":{},"server_owned":true});
    let snapshot = json!({"version":1,"sequence":3,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"a","class_name":"Model","name":"A","parent":"ws","properties":{},"server_owned":true},
        {"id":"ah","class_name":"Humanoid","name":"Humanoid","parent":"a","properties":{"RigType":r15},"server_owned":true},
        {"id":"aroot","class_name":"Part","name":"HumanoidRootPart","parent":"a","properties":{},"server_owned":true},
        part("all", "LeftUpperLeg", "a"), part("arl", "RightUpperLeg", "a"), part("allow", "LeftLowerLeg", "a"),
        {"id":"b","class_name":"Model","name":"B","parent":"ws","properties":{},"server_owned":true},
        {"id":"bh","class_name":"Humanoid","name":"Humanoid","parent":"b","properties":{"RigType":r6},"server_owned":true},
        {"id":"bll","class_name":"Part","name":"Left Leg","parent":"b","properties":{},"server_owned":true},
        {"id":"brl","class_name":"Part","name":"Right Leg","parent":"b","properties":{},"server_owned":true},
        part("bfake", "LeftUpperLeg", "b"),
        {"id":"m","class_name":"Model","name":"Mannequin","parent":"ws","properties":{},"server_owned":true},
        {"id":"mh","class_name":"Humanoid","name":"Humanoid","parent":"m","properties":{"RigType":r15},"server_owned":true},
        part("mlt", "LowerTorso", "m"), part("mut", "UpperTorso", "m"), part("mtorso", "Torso", "m"),
        {"id":"r6","class_name":"Model","name":"R6","parent":"ws","properties":{},"server_owned":true},
        {"id":"r6h","class_name":"Humanoid","name":"Humanoid","parent":"r6","properties":{"RigType":r6},"server_owned":true},
        part("r6t", "Torso", "r6"), part("r6ut", "UpperTorso", "r6"),
        {"id":"cam","class_name":"Camera","name":"Camera","parent":"ws","properties":{
            "CFrame":{"$cframe":{"position":[0,5,0],"rotation":[1,0,0,0,1,0,0,0,1]}}},"server_owned":true,
            "received_creation_complete":true}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local a, b = workspace.A.Humanoid, workspace.B.Humanoid
        assert(a.LeftLeg == workspace.A.LeftUpperLeg, tostring(a.LeftLeg))
        assert(a.RightLeg == workspace.A.RightUpperLeg, tostring(a.RightLeg))
        assert(a.Torso == workspace.A.HumanoidRootPart and a.RootPart == a.Torso)
        assert(b.LeftLeg == workspace.B["Left Leg"] and b.RightLeg == workspace.B["Right Leg"])
        -- Without a HumanoidRootPart the root is the rig's torso: UpperTorso
        -- on R15 (a real client's Brookhaven mannequin), Torso on R6.
        local m, r6 = workspace.Mannequin, workspace.R6
        assert(m.Humanoid.RootPart == m.UpperTorso, tostring(m.Humanoid.RootPart))
        assert(m.Humanoid.Torso == m.UpperTorso)
        assert(r6.Humanoid.RootPart == r6.Torso and r6.Humanoid.Torso == r6.Torso)
        local hrp = Instance.new("Part")
        hrp.Name = "HumanoidRootPart"
        hrp.Parent = m
        assert(m.Humanoid.RootPart == hrp)
        hrp:Destroy()
        m.UpperTorso:Destroy()
        assert(m.Humanoid.RootPart == nil, tostring(m.Humanoid.RootPart))
        assert(Instance.new("Humanoid").RootPart == nil)
        assert(Instance.new("Humanoid").LeftLeg == nil)
        workspace.A.RightUpperLeg:Destroy()
        assert(a.RightLeg == nil)
        a.RightLeg = workspace.A.LeftLowerLeg
        assert(a.RightLeg == workspace.A.LeftLowerLeg)

        local near = -0.10000000149011612
        local cam = workspace.Camera
        workspace.CurrentCamera = cam
        assert(cam.NearPlaneZ == near, tostring(cam.NearPlaneZ))
        assert(not pcall(function() cam.NearPlaneZ = -1 end))
        local size = cam.ViewportSize
        local ray = cam:ViewportPointToRay(size.X / 2, size.Y / 2)
        assert((ray.Origin - Vector3.new(0, 5, -0.1)).Magnitude < 1e-5, tostring(ray.Origin))
        assert((ray.Direction - Vector3.new(0, 0, -1)).Magnitude < 1e-5, tostring(ray.Direction))

        -- Only the camera the client renders with has the renderer's near
        -- plane: a spare camera and a ViewportFrame's camera keep -0.5.
        local spare = Instance.new("Camera")
        assert(spare.NearPlaneZ == -0.5, tostring(spare.NearPlaneZ))
        local frame = Instance.new("ViewportFrame")
        local thumb = Instance.new("Camera", frame)
        frame.CurrentCamera = thumb
        assert(thumb.NearPlaneZ == -0.5, tostring(thumb.NearPlaneZ))
        assert(thumb.CameraSubject == nil and spare.CameraSubject == nil)
        spare.Parent = workspace
        spare.CFrame = CFrame.new(0, 5, 0)
        local far = spare:ViewportPointToRay(spare.ViewportSize.X / 2, spare.ViewportSize.Y / 2)
        assert((far.Origin - Vector3.new(0, 5, -0.5)).Magnitude < 1e-5, tostring(far.Origin))
        workspace.CurrentCamera = spare
        assert(spare.NearPlaneZ == near and cam.NearPlaneZ == -0.5)
    "#).exec()
}

// Every script-readable member of the engine services a real client holds
// from the start (world::REAL_CLIENT_SERVICES), against what a real 0.751
// client answered for each (read on a real 0.751 client, 23 Dec 2026; the
// lines are tests/fixtures/real-client/engine-services-0751.list, in the
// dump's encoding). Stats' numbers are live measurements on a real client
// (frame and step times, kbps, primitive and draw-call counts), so only their
// type and range are checked; every other value must match exactly.
#[test]
fn engine_services_answer_their_members_like_a_real_client() {
    let world = fixture();
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &world).unwrap();
    let expected = include_str!("../../../tests/fixtures/real-client/engine-services-0751.list");
    lua.globals().set("EXPECTED", expected).unwrap();
    let names = lua.create_sequence_from(super::world::REAL_CLIENT_SERVICES.iter().copied()).unwrap();
    lua.globals().set("NAMES", names).unwrap();
    let report: String = lua.load(r##"
        -- The dump's own formatter (pv.luau fmt()).
        local function fmt(v)
            local t = typeof(v)
            if t == "number" then
                if v ~= v then return "nan" end
                return string.format("%.5g", v)
            elseif t == "Instance" then return "I:" .. v.ClassName
            elseif t == "string" then return "s:" .. (#v > 40 and (v:sub(1, 40) .. "~" .. #v) or v)
            else return t .. ":" .. tostring(v):sub(1, 60) end
        end
        local covered, bad = {}, {}
        for line in EXPECTED:gmatch("[^\n]+") do
            if line:sub(1, 1) ~= "#" then
                local class, prop, want = line:match("^([%w_]+)%.([%w_]+)=(.*)$")
                assert(class, "bad fixture line " .. line)
                covered[class] = true
                local service = game:FindService(class)
                if service == nil then
                    table.insert(bad, class .. " missing")
                else
                    local ok, v = pcall(function() return service[prop] end)
                    local got = ok and fmt(v) or "ERR"
                    if class == "Stats" and tonumber(want) ~= nil then
                        -- A live measurement: a finite, non-negative number.
                        if not (ok and type(v) == "number" and v == v and v >= 0 and v < math.huge) then
                            table.insert(bad, line .. "  ROVE=" .. got)
                        end
                    elseif got ~= want then
                        table.insert(bad, line .. "  ROVE=" .. got)
                    end
                end
            end
        end
        -- The millisecond readings are the second ones times 1000.
        local stats = game:FindService("Stats")
        for _, k in {"HeartbeatTime", "PhysicsStepTime"} do
            if math.abs(stats[k .. "Ms"] - stats[k] * 1000) > 1e-3 then
                table.insert(bad, "Stats." .. k .. "Ms is not Stats." .. k .. " * 1000")
            end
        end
        for _, n in NAMES do
            if not covered[n] then table.insert(bad, n .. " has no real-client lines") end
        end
        return table.concat(bad, "\n")
    "##).eval().unwrap();
    assert!(report.is_empty(), "engine service members differ from a real 0.751 client:\n{report}");
}

/// Brookhaven's server sends Terrain.Anchored false and leaves Decoration and
/// TopSurface out (they hold their defaults); a real 0.751 client reads
/// Anchored true, Decoration false and TopSurface Studs there, and the values
/// Work at a Pizza Place sends (Decoration true, TopSurface Smooth) as sent
/// (read on a real 0.751 client, 23 Dec 2026).
#[test]
fn terrain_reads_anchored_and_its_unsent_surface_defaults_like_a_real_client() -> mlua::Result<()> {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let smooth = json!({"$enum":{"type":"SurfaceType","value":0}});
    for (projected, sent) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut props = json!({"Anchored":false});
        if sent {
            props["Decoration"] = json!(true);
            props["TopSurface"] = smooth.clone();
        }
        let nodes = json!([
            {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
            {"id":"t","class_name":"Terrain","name":"Terrain","parent":"ws","properties":props,"server_owned":true,
                "received_creation_complete":true}
        ]);
        let world = if projected {
            let store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":nodes})).unwrap();
            let schema = Schema { version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
                events: vec![], strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0,
                decoded_bytes: 0 };
            let view = SharedWorldView::projected(store.view(), ProjectionContext::new(&schema, Default::default()).unwrap());
            World::from_snapshot(&json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[]}), Some(&view)).unwrap()
        } else {
            World::from_snapshot(&json!({"version":1,"sequence":3,"services":{"Workspace":"ws"},"nodes":nodes}), None).unwrap()
        };
        let world = Rc::new(RefCell::new(world));
        let lua = Lua::new();
        let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
        super::scheduler::install(&lua, &queue)?;
        super::install_bindings(&lua, &world)?;
        lua.globals().set("sent", sent)?;
        lua.load(r#"
            local t = workspace.Terrain
            for _ = 1, 2 do
                assert(t.Anchored == true, "Anchored")
                assert(t.Decoration == sent, "Decoration")
                assert(t.TopSurface == (sent and Enum.SurfaceType.Smooth or Enum.SurfaceType.Studs), tostring(t.TopSurface))
                assert(t.BottomSurface == Enum.SurfaceType.Inlet)
            end
        "#).exec().map_err(|e| mlua::Error::RuntimeError(format!("projected={projected} sent={sent}: {e}")))?;
        // Joints and Constraint.Active read Anchored the same way.
        assert_eq!(super::joint_graph::property_in_world(&world.borrow(), "t", "Anchored")?, json!(true),
            "joint graph Anchored, projected={projected} sent={sent}");
    }
    Ok(())
}

/// An AlignOrientation keeps LookAtPosition, like PrimaryAxis and
/// SecondaryAxis, in its goal CFrame: it is CFrame.Position. Neither member
/// replicates (read on a real 0.751 client, 23 Dec 2026: Brookhaven's
/// ChinookRescue AlignOrientation reads LookAtPosition -315.4, 61.63, 58.64,
/// its CFrame's position).
#[test]
fn align_orientation_look_at_position_is_its_goal_cframe_position() -> mlua::Result<()> {
    let snapshot = json!({"version":1,"sequence":3,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"ao","class_name":"AlignOrientation","name":"AlignOrientation","parent":"ws","properties":{
            "CFrame":{"$cframe":{"position":[-315.4,61.63,58.64],"rotation":[0,0,-1,0,1,0,1,0,0]}}},
            "server_owned":true,"received_creation_complete":true}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local ao = workspace.AlignOrientation
        assert((ao.LookAtPosition - Vector3.new(-315.4, 61.63, 58.64)).Magnitude < 1e-4, tostring(ao.LookAtPosition))
        assert((ao.PrimaryAxis - Vector3.new(0, 0, 1)).Magnitude < 1e-6, tostring(ao.PrimaryAxis))
        local changed = {}
        ao.Changed:Connect(function(name) changed[name] = true end)
        ao.LookAtPosition = Vector3.new(1, 2, 3)
        assert(ao.CFrame.Position == Vector3.new(1, 2, 3), tostring(ao.CFrame))
        assert((ao.PrimaryAxis - Vector3.new(0, 0, 1)).Magnitude < 1e-6, "rotation kept")
        _G.changed = changed
        local fresh = Instance.new("AlignOrientation")
        assert(fresh.LookAtPosition == Vector3.zero and fresh.CFrame == CFrame.identity)
    "#).exec()?;
    super::scheduler::step(&lua, &queue, std::time::Instant::now(), std::time::Duration::from_secs(1));
    lua.load(r#"
        local ao, changed = workspace.AlignOrientation, _G.changed
        assert(changed.CFrame and changed.LookAtPosition and not changed.PrimaryAxis)
        ao.CFrame = CFrame.new(4, 5, 6)
        assert(ao.LookAtPosition == Vector3.new(4, 5, 6))
    "#).exec()
}

/// A mechanical constraint is Active only while it has something to simulate
/// (read on a real 0.751 client, 23 Dec 2026): Brookhaven's enabled hinges,
/// prismatics, springs, cylindricals, AlignOrientation and LinearVelocity on
/// anchored props and the NeckBallSocket across a kinematic Neck
/// AnimationConstraint read false, while the welds and rigid constraints
/// beside them read true.
#[test]
fn constraints_on_anchored_or_rigidly_joined_parts_are_inactive() -> mlua::Result<()> {
    let lua = Lua::new();
    let world = fixture();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local function part(anchored)
            local p = Instance.new("Part")
            p.Anchored = anchored
            p.Parent = workspace
            return p, Instance.new("Attachment", p)
        end
        local a, a0 = part(true)
        local b, b1 = part(true)
        local hinge = Instance.new("HingeConstraint")
        hinge.Attachment0, hinge.Attachment1 = a0, b1
        hinge.Parent = a
        assert(hinge.Enabled and not hinge.Active, "both parts anchored")
        local seen = 0
        hinge:GetPropertyChangedSignal("Active"):Connect(function() seen += 1 end)
        b.Anchored = false
        assert(hinge.Active, "one part moves")
        _G.seen = function() return seen end

        -- A weld makes the two parts one assembly: a constraint between them
        -- has nothing to do. The weld itself stays active.
        local weld = Instance.new("WeldConstraint")
        weld.Part0, weld.Part1 = a, b
        weld.Parent = a
        assert(weld.Active and not hinge.Active, "same assembly")
        weld:Destroy()
        assert(hinge.Active)

        -- Single-attachment movers act on their own part only.
        local c, c0 = part(true)
        local align = Instance.new("AlignOrientation")
        align.Mode = Enum.OrientationAlignmentMode.OneAttachment
        align.Attachment0 = c0
        align.Parent = c
        local velocity = Instance.new("LinearVelocity")
        velocity.Attachment0 = c0
        velocity.Parent = c
        assert(not align.Active and not velocity.Active, "anchored mover")
        c.Anchored = false
        assert(align.Active and velocity.Active, "free mover")

        -- Welded to an anchored part, a part is anchored too.
        local d, d0 = part(false)
        local root = part(true)
        local spring = Instance.new("SpringConstraint")
        spring.Attachment0, spring.Attachment1 = d0, a0
        spring.Parent = d
        assert(spring.Active)
        local w = Instance.new("Weld")
        w.Part0, w.Part1 = root, d
        w.Parent = root
        assert(w.Active and not spring.Active, "both assemblies anchored")
    "#).exec()?;
    super::scheduler::step(&lua, &queue, std::time::Instant::now(), std::time::Duration::from_secs(1));
    lua.load(r#"assert(_G.seen() >= 1, "Active changed " .. _G.seen())"#).exec()
}

// game:FindService / game:GetService / game:FindService for every service
// class (engine_classes.rs SERVICE_CLASSES) against a real 0.751 client in Work
// at a Pizza Place (read with an executor at identity 8, 23 Dec 2026; fixture
// service-lookup-0751.list). The executor hides the engine's locked services
// the way the engine does for a game script, so the lookups run as a
// LocalScript would (identity 2, no Plugin capability), in a world holding the
// services a live session's server replicates, the hidden ones included
// (RobloxReplicatedStorage, CSGDictionaryService, PlaceSettings...).
#[test]
fn service_lookups_answer_like_a_real_client() {
    let mut nodes = vec![json!({"id":"game","class_name":"DataModel","name":"Game","parent":null,"properties":{},"server_owned":true})];
    let mut services = serde_json::Map::new();
    for class in [
        "Workspace", "Players", "Lighting", "ReplicatedFirst", "ReplicatedStorage", "StarterGui",
        "StarterPack", "StarterPlayer", "SoundService", "Chat", "LocalizationService", "Teams",
        "TestService", "TextChatService", "MaterialService", "JointsService", "InsertService",
        "ProximityPromptService", "VoiceChatService", "AdService", "AssetService",
        "AvatarCreationService", "AvatarEditorService", "BadgeService", "CaptureService",
        "CollectionService", "CommerceService", "ContentProvider", "ContextActionService", "Debris",
        "FeatureRestrictionManager", "FriendService", "GamepadService", "GenerationService",
        "GuiService", "HeapProfilerService", "HttpService", "MarketplaceService",
        "ModerationService", "PathfindingService", "PhysicsService", "PointsService",
        "RecommendationService", "ScriptProfilerService", "SocialService", "TextService",
        "TweenService", "VRService", "VideoService",
        // Replicated, but hidden from game scripts on a real client.
        "AvatarChatService", "AvatarSettings", "CSGDictionaryService", "EditableService",
        "ExperienceAuthService", "LodDataService", "PlaceSettings", "PlatformLibraries",
        "PlayerHydrationService", "RobloxReplicatedStorage", "RobloxServerStorage",
        "RuntimeContentService", "SafetyService", "SlimAnimationReplicationService",
        "SlimReplicationService",
    ] {
        let id = format!("svc-{class}");
        let name = super::world::service_default_name(class);
        nodes.push(json!({"id":id,"class_name":class,"name":name,"parent":"game","properties":{},"server_owned":true}));
        services.insert(class.to_owned(), json!(id));
    }
    let snapshot = json!({"version":1,"sequence":3,"services":services,"nodes":nodes});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &world).unwrap();
    let expected = include_str!("../../../tests/fixtures/real-client/service-lookup-0751.list");
    lua.globals().set("EXPECTED", expected).unwrap();
    let names = lua.create_sequence_from(crate::engine_classes::service_classes().iter().copied()).unwrap();
    lua.globals().set("NAMES", names).unwrap();
    let scenario = lua.load(r##"
        setthreadidentity(2)
        -- The dump's own formatter (svc-real.luau). The real client's DataModel
        -- is named "Ugc"; the table is compared with this world's name for it.
        local dm = tostring(game)
        local function outcome(n)
            local okf0, f0 = pcall(function() return game:FindService(n) end) if not okf0 then f0 = "E:" .. tostring(f0) end
            local ok, v = pcall(function() return game:GetService(n) end)
            local r
            if not ok then r = "E:" .. tostring(v)
            elseif v == nil then r = "nil"
            else r = "I:" .. v.ClassName .. ":" .. v.Name .. ":" .. tostring(v.Parent) end
            local okf1, f1 = pcall(function() return game:FindService(n) end) if not okf1 then f1 = "E:" .. tostring(f1) end
            return (type(f0) == "string" and f0 or (f0 and "pre" or "nopre")) .. "|" .. r .. "|"
                .. (type(f1) == "string" and f1 or (f1 and "post" or "nopost"))
        end
        local want, bad = {}, {}
        for line in EXPECTED:gmatch("[^\n]+") do
            if line:sub(1, 1) ~= "#" then
                local name, value = line:match("^([%w_]+)=(.*)$")
                assert(name, "bad fixture line " .. line)
                want[name] = (value:gsub(":Ugc|", ":" .. dm .. "|"):gsub(" Ugc %.", " " .. dm .. " ."))
            end
        end
        for _, n in NAMES do
            local got = outcome(n)
            if want[n] == nil then
                table.insert(bad, n .. " has no real-client line")
            elseif got ~= want[n] then
                table.insert(bad, n .. "  REAL=" .. want[n] .. "  ROVE=" .. got)
            end
            if got:find("unavailable in snapshot", 1, true) then
                table.insert(bad, n .. " gave Rove's invented error")
            end
        end
        -- game.<Name> on a service a game script may not see is nil, with the
        -- engine's warning, as for game.CoreGui.
        if game.CoreGui ~= nil or game.RobloxReplicatedStorage ~= nil then
            table.insert(bad, "a hidden service is reachable by game.<Name>")
        end
        REPORT = table.concat(bad, "\n")
    "##).into_function().unwrap();
    super::scheduler::enqueue(&lua, scenario, mlua::MultiValue::new()).unwrap();
    for _ in 0..3 {
        let step = super::scheduler::step(&lua, &sched, std::time::Instant::now(), std::time::Duration::from_millis(60));
        assert!(step.errors.is_empty(), "{:?}", step.errors);
    }
    let report: String = lua.globals().get("REPORT").expect("the lookups finished");
    assert!(report.is_empty(), "service lookups differ from a real 0.751 client:\n{report}");
}

/// The nodes a server sent for the deprecated-alias checks below, as read on
/// a real 0.751 client in Work at a Pizza Place (23 Dec 2026).
fn alias_nodes() -> Vec<Json> {
    let c3 = |r: f64, g: f64, b: f64| json!({"$color3":[r / 255., g / 255., b / 255.]});
    let node = |id: &str, class: &str, properties: Json| json!({"id":id,"class_name":class,"name":id,
        "parent":"ws","properties":properties,"server_owned":true,"received_creation_complete":true});
    vec![
        json!({"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true}),
        json!({"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true}),
        node("Label", "TextLabel", json!({"BackgroundColor3":c3(255.,255.,255.),"BackgroundTransparency":1,
            "BorderColor3":c3(0.,0.,0.),"TextColor3":c3(85.,85.,85.),"TextSize":24,"Text":"Welcome to my house!",
            "AutoLocalize":false,
            "FontFace":{"$font":{"family":"rbxasset://fonts/families/ComicNeueAngular.json","weight":400,"style":0}}})),
        node("Scroll", "ScrollingFrame", json!({"BackgroundTransparency":1,"BorderColor3":c3(0.,0.,0.)})),
        node("Fire", "Fire", json!({"size_xml":12})),
        node("Part", "Part", json!({})),
        node("Weld", "Weld", json!({"Part0":{"$ref":"Part"},"Part1":{"$ref":"Part"}})),
        node("Motor6D", "Motor6D", json!({"Part1":{"$ref":"Part"}})),
        node("Spawn", "SpawnLocation", json!({"formFactorRaw":{"$enum":{"type":"FormFactor","value":2}}})),
        node("Wedge", "WedgePart", json!({"formFactorRaw":{"$enum":{"type":"FormFactor","value":3}}})),
        node("Box", "SelectionBox", json!({"Color3":c3(255.,255.,255.)})),
        node("Emitter", "ParticleEmitter", json!({"SpreadAngle":{"$vector2":[20,20]}})),
        node("Ranged", "DoubleConstrainedValue", json!({"value":0.5})),
        node("Sparkles", "Sparkles", json!({"SparkleColor":c3(9.,137.,207.)})),
    ]
}

const ALIAS_CHECKS: &str = r#"
    local function c3(c) return string.format("%d,%d,%d", math.round(c.R*255), math.round(c.G*255), math.round(c.B*255)) end
    local bad = {}
    local function check(instance, key, want)
        local ok, got = pcall(function() return instance[key] end)
        if not ok or got ~= want then
            table.insert(bad, `{instance.ClassName}.{key}: {tostring(got)} (want {tostring(want)})`)
        end
    end
    local label, scroll = workspace.Label, workspace.Scroll
    check(label, "Transparency", 1)
    check(label, "BackgroundColor", BrickColor.new("Institutional white"))
    check(label, "TextColor", BrickColor.new("Dark grey metallic"))
    check(label, "Font", Enum.Font.Cartoon)
    check(label, "FontSize", Enum.FontSize.Size24)
    check(label, "Localize", false)
    check(label, "LocalizedText", "Welcome to my house!")
    check(scroll, "Transparency", 1)
    check(scroll, "BorderColor", BrickColor.new("Really black"))
    check(workspace.Fire, "size", 12)
    check(workspace.Weld, "part1", workspace.Part)
    check(workspace.Motor6D, "part1", workspace.Part)
    check(workspace.Spawn, "formFactor", Enum.FormFactor.Plate)
    check(workspace.Wedge, "formFactor", Enum.FormFactor.Custom)
    check(workspace.Box, "Color", BrickColor.new("Institutional white"))
    check(workspace.Emitter, "VelocitySpread", 20)
    check(workspace.Ranged, "ConstrainedValue", 0.5)
    local tint = c3(workspace.Sparkles.Color)
    if tint ~= "16,1397,207" then table.insert(bad, "Sparkles.Color: " .. tint) end
    return table.concat(bad, "\n")
"#;

/// A deprecated alias reads its current twin, or the value Roblox computes
/// from it, on a received instance whether or not it has been materialized
/// (read on a real 0.751 client, 23 Dec 2026). Before, the alias answered its
/// Instance.new default (Transparency 0, part1 nil, formFactor Brick).
#[test]
fn deprecated_aliases_follow_their_received_twin() {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    let snapshot = json!({"version":1,"sequence":3,"services":{"Workspace":"ws"},"nodes":alias_nodes()});
    let held = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":alias_nodes()})).unwrap();
    let schema = Schema {
        version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![], events: vec![],
        strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0, decoded_bytes: 0,
    };
    let projection = ProjectionContext::new(&schema, std::collections::HashMap::new()).unwrap();
    let view = SharedWorldView::projected(store.view(), projection);
    let stubs = Rc::new(RefCell::new(World::from_snapshot(
        &json!({"version":1,"sequence":1,"nodes":[]}), Some(&view)).unwrap()));
    for (label, world) in [("held", held), ("stub", stubs)] {
        let lua = Lua::new();
        let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
        super::scheduler::install(&lua, &queue).unwrap();
        super::install_bindings(&lua, &world).unwrap();
        let report: String = lua.load(ALIAS_CHECKS).eval().unwrap();
        assert!(report.is_empty(), "{label}: aliases differ from a real 0.751 client:\n{report}");
    }
}

/// On an instance a script makes, an alias follows what the script set on
/// either name, as on a real client.
#[test]
fn deprecated_aliases_follow_their_twin_on_new_instances() -> mlua::Result<()> {
    let snapshot = json!({"version":1,"sequence":3,"services":{"Workspace":"ws"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true}
    ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &queue)?;
    super::install_bindings(&lua, &world)?;
    lua.load(r#"
        local frame = Instance.new("Frame")
        assert(frame.Transparency == 0 and frame.Localize == true)
        frame.BackgroundTransparency = 0.5
        assert(frame.Transparency == 0.5, tostring(frame.Transparency))
        frame.Transparency = 1
        assert(frame.BackgroundTransparency == 1)
        frame.Localize = false
        assert(frame.AutoLocalize == false)
        local part = Instance.new("Part")
        local weld = Instance.new("Weld")
        assert(weld.part1 == nil)
        weld.Part1 = part
        assert(weld.part1 == part)
        local fire = Instance.new("Fire")
        fire.Size = 12
        assert(fire.size == 12)
        fire.size = 3
        assert(fire.Size == 3)
        local truss = Instance.new("Part")
        truss.FormFactor = Enum.FormFactor.Plate
        assert(truss.formFactor == Enum.FormFactor.Plate)
        local ranged = Instance.new("DoubleConstrainedValue")
        ranged.Value = 0.5
        assert(ranged.ConstrainedValue == 0.5)
        local emitter = Instance.new("ParticleEmitter")
        assert(emitter.VelocitySpread == 0)
        emitter.SpreadAngle = Vector2.new(20, 30)
        assert(emitter.VelocitySpread == 20)
        emitter.VelocitySpread = 7
        assert(emitter.SpreadAngle == Vector2.new(7, 7))
        local sparkles = Instance.new("Sparkles")
        assert(math.abs(sparkles.Color.R - 1) < 1e-5 and math.abs(sparkles.Color.G - 1) < 1e-5)
        sparkles.Color = Color3.new(1, 0.5, 1)
        assert(math.abs(sparkles.SparkleColor.G - 0.049) < 1e-3, tostring(sparkles.SparkleColor))
        local label = Instance.new("TextLabel")
        label.Text = "hi"
        assert(label.LocalizedText == "hi")
        label.TextColor3 = Color3.fromRGB(85, 85, 85)
        assert(label.TextColor == BrickColor.new("Dark grey metallic"))
        local hud = game:GetService("GuiService"):FindFirstChild("ScreenshotHud")
        assert(hud.OverlayFont == Enum.Font.SourceSans, tostring(hud.OverlayFont))
    "#).exec()
}

// The children a real client's engine makes under its own services and the
// default Name of a server-made TouchTransmitter (read on a real 0.751 client
// in Work at a Pizza Place, 23 Dec 2026): ControllerService.Instance is a
// HumanoidController, MemStorageService.MemStorageConnection, and Stats holds
// ChangeHistory and Network.ServerStatsItem with "Data Ping"
// (RunningAverageItemInt), "Received Stream Data".AvgInstancesPerItem
// (RunningAverageItemDouble) and InPhysicsDetails.CFrameOnly
// (TotalCountTimeIntervalItem). The server leaves out a TouchTransmitter's
// Name, which a real client reads as "TouchInterest".
#[test]
fn engine_made_children_have_real_client_names_and_classes() {
    let snapshot = json!({"version":1,"sequence":0,"services":{"ReplicatedStorage":"rs"},
        "nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"rs","class_name":"ReplicatedStorage","name":"ReplicatedStorage","parent":"game","properties":{}},
            {"id":"handle","class_name":"Part","name":"Handle","parent":"rs","properties":{}},
            {"id":"touch","class_name":"TouchTransmitter","parent":"handle","properties":{}}
        ]});
    let world = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    let sched = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
    super::scheduler::install(&lua, &sched).unwrap();
    super::install_bindings(&lua, &world).unwrap();
    lua.load(r#"
        local function child(parent, name, class)
            local c = parent:FindFirstChild(name)
            assert(c, parent:GetFullName() .. " has no " .. name)
            assert(c.ClassName == class, c:GetFullName() .. " is " .. c.ClassName)
            assert(c.Parent == parent and c.Archivable)
            return c
        end
        local controller = game:GetService("ControllerService")
        assert(#controller:GetChildren() == 1)
        child(controller, "Instance", "HumanoidController")
        local mem = game:GetService("MemStorageService")
        assert(#mem:GetChildren() == 1)
        assert(child(mem, "MemStorageConnection", "MemStorageConnection"):GetFullName()
            == "MemStorageService.MemStorageConnection")
        local stats = game:GetService("Stats")
        assert(#stats:GetChildren() == 2)
        child(stats, "ChangeHistory", "StatsItem")
        local server = child(child(stats, "Network", "StatsItem"), "ServerStatsItem", "StatsItem")
        local ping = child(server, "Data Ping", "RunningAverageItemInt")
        assert(ping:IsA("StatsItem") and stats.Network.ServerStatsItem["Data Ping"] == ping)
        child(child(server, "Received Stream Data", "StatsItem"), "AvgInstancesPerItem", "RunningAverageItemDouble")
        local cframes = child(child(server, "InPhysicsDetails", "StatsItem"), "CFrameOnly", "TotalCountTimeIntervalItem")
        assert(cframes:GetFullName() == "Stats.Network.ServerStatsItem.InPhysicsDetails.CFrameOnly")
        -- Engine classes stay engine-made; a script's own instance keeps its class's default Name.
        for _, class in {"StatsItem", "RunningAverageItemInt", "MemStorageConnection", "TouchTransmitter"} do
            assert(not pcall(Instance.new, class), class)
        end
        assert(Instance.new("HumanoidController").Name == "Instance")
        assert(game:GetService("Stats") == stats and game:GetService("ControllerService") == controller)
        local touch = game:GetService("ReplicatedStorage").Handle:FindFirstChildOfClass("TouchTransmitter")
        assert(touch.Name == "TouchInterest", touch.Name)
        assert(game:GetService("ReplicatedStorage").Handle.TouchInterest == touch)
    "#).exec().unwrap();
}

/// The whole-instance dump (~/rove-gt/wd.luau) reads every script-readable
/// Terrain member in API order; Rove's dump of Work at a Pizza Place read
/// Anchored false there although a real 0.751 client reads true (23 Dec
/// 2026) and a lone read already did. Every read of the dump must agree.
#[test]
fn terrain_anchored_stays_true_through_a_whole_member_dump() -> mlua::Result<()> {
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    for projected in [false, true] {
        let props = json!({"Anchored":false,"Decoration":true,"TopSurface":{"$enum":{"type":"SurfaceType","value":0}},
            "WaterColor":{"$color3":[0.004,0.008,0.05]},"WaterReflectance":0.85,"WaterTransparency":0.01,"WaterWaveSize":0.15,
            "Locked":true,"CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}});
        let nodes = json!([
            {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
            {"id":"t","class_name":"Terrain","name":"Terrain","parent":"ws","properties":props,"server_owned":true,
                "received_creation_complete":true},
            {"id":"p","class_name":"Part","name":"Part","parent":"ws","properties":{"Anchored":false},"server_owned":true,
                "received_creation_complete":true},
            {"id":"w","class_name":"Weld","name":"Weld","parent":"p","properties":{"Part0":{"$ref":"t"},"Part1":{"$ref":"p"}},
                "server_owned":true,"received_creation_complete":true}
        ]);
        let world = if projected {
            let store = WorldStore::from_snapshot(&json!({"version":1,"sequence":1,"nodes":nodes})).unwrap();
            let schema = Schema { version: 3, flags: 0, enums: vec![], classes: vec![], properties: vec![],
                events: vec![], strings: vec![], names: vec![], lr_types: vec![], parent_property_id: 0,
                decoded_bytes: 0 };
            let view = SharedWorldView::projected(store.view(), ProjectionContext::new(&schema, Default::default()).unwrap());
            World::from_snapshot(&json!({"version":1,"sequence":1,"services":{"Workspace":"ws"},"nodes":[]}), Some(&view)).unwrap()
        } else {
            World::from_snapshot(&json!({"version":1,"sequence":3,"services":{"Workspace":"ws"},"nodes":nodes}), None).unwrap()
        };
        let world = Rc::new(RefCell::new(world));
        let lua = Lua::new();
        let queue = Rc::new(RefCell::new(super::scheduler::Scheduler::new()));
        super::scheduler::install(&lua, &queue)?;
        super::install_bindings(&lua, &world)?;
        lua.load(r#"
            local API = {"Anchored","Archivable","AssemblyAngularVelocity","AssemblyCenterOfMass","AssemblyLinearVelocity","AssemblyMass","AssemblyRootPart","AudioCanCollide","BackParamA","BackParamB","BackSurface","BackSurfaceInput","BottomParamA","BottomParamB","BottomSurface","BottomSurfaceInput","BrickColor","CFrame","CanCollide","CanQuery","CanTouch","Capabilities","CastShadow","CenterOfMass","ClassName","CollisionGroup","CollisionGroupId","Color","CurrentPhysicalProperties","CustomPhysicalProperties","Decoration","Elasticity","EnableFluidForces","ExtentsCFrame","ExtentsSize","Friction","FrontParamA","FrontParamB","FrontSurface","FrontSurfaceInput","GrassLength","IsSmooth","LeftParamA","LeftParamB","LeftSurface","LeftSurfaceInput","LocalTransparencyModifier","Locked","Mass","Massless","Material","MaterialVariant","MaxExtents","Name","Orientation","Parent","PivotOffset","Position","ReceiveAge","Reflectance","ResizeIncrement","ResizeableFaces","RightParamA","RightParamB","RightSurface","RightSurfaceInput","RootPriority","RotVelocity","Rotation","Sandboxed","Size","SpecificGravity","TopParamA","TopParamB","TopSurface","TopSurfaceInput","Transparency","Velocity","WaterColor","WaterReflectance","WaterTransparency","WaterWaveSize","WaterWaveSpeed","archivable","brickColor","className"}
            local function dump(inst, props)
                local seen = {}
                for _, p in props do
                    local ok, v = pcall(function() return inst[p] end)
                    seen[p] = ok and tostring(v) or "ERR"
                end
                return seen
            end
            local t
            for _, d in game:GetDescendants() do if d.ClassName == "Terrain" then t = d break end end
            assert(t == workspace.Terrain)
            -- Parts and joints first, as the dump reads Part and Weld before Terrain.
            dump(workspace.Part, {"Anchored","AssemblyRootPart","AssemblyMass","Massless","CFrame"})
            dump(workspace.Part.Weld, {"Active","Enabled","Part0","Part1"})
            for round = 1, 3 do
                local seen = dump(t, API)
                assert(seen.Anchored == "true", "round " .. round .. " Anchored " .. seen.Anchored)
                assert(t.Anchored == true, "round " .. round .. " direct Anchored")
            end
            t.Anchored = false
            assert(t.Anchored == true, "a script write")
            assert(dump(t, API).Anchored == "true")
        "#).exec().map_err(|e| mlua::Error::RuntimeError(format!("projected={projected}: {e}")))?;
    }
    Ok(())
}
