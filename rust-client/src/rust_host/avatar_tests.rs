use super::*;
use crate::rust_host::{self, scheduler};
use serde_json::json;
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};
fn setup() -> (Lua, WorldRef, scheduler::SchedulerRef) {
    let ctx=Rc::new(RefCell::new(world::World::from_snapshot(&json!({"version":1,"sequence":1,"services":{"Workspace":"ws","Players":"p"},"nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}},
        {"id":"p","class_name":"Players","name":"Players","parent":"game","properties":{}}
    ]}),None).unwrap()));
    let lua = Lua::new();
    let scheduler = Rc::new(RefCell::new(scheduler::Scheduler::new()));
    scheduler::install(&lua, &scheduler).unwrap();
    rust_host::install_bindings(&lua, &ctx).unwrap();
    lua.load("d=Instance.new('HumanoidDescription'); players=game:GetService('Players')")
        .exec()
        .unwrap();
    (lua, ctx, scheduler)
}

#[test]
fn starter_layered_clothing_preserves_loaded_mode_and_validates_changes() {
    let (lua, ctx, _) = setup();
    let starter: Value = lua.load(r#"
        starter=game:GetService("StarterPlayer")
        modes=Enum.LoadCharacterLayeredClothing
        assert(starter:GetLoadCharacterLayeredClothing()==modes.Default)
        return starter
    "#).eval().unwrap();
    let id = world::instance_id(&starter).unwrap();
    let stored = json!({"$enum":{"type":LAYERED_MODE,"name":"Disabled"}});
    world::set_engine_property(&ctx, &id, LAYERED_MODE, stored, None).unwrap();
    lua.load("assert(starter:GetLoadCharacterLayeredClothing()==modes.Disabled)").exec().unwrap();
    world::set_engine_property(&ctx, &id, LAYERED_MODE, json!(2), None).unwrap();
    lua.load(r##"
        assert(starter:GetLoadCharacterLayeredClothing()==modes.Enabled)
        assert(select("#",starter:SetLoadCharacterLayeredClothing(modes.Disabled))==0)
        assert(starter:GetLoadCharacterLayeredClothing()==modes.Disabled)
        for _,bad in {true, 42, "Unknown", Enum.Material.Plastic} do
            assert(not pcall(function() starter:SetLoadCharacterLayeredClothing(bad) end))
        end
        assert(not pcall(function() starter:SetLoadCharacterLayeredClothing() end))
        assert(starter:GetLoadCharacterLayeredClothing()==modes.Disabled)
        starter:SetLoadCharacterLayeredClothing("Default")
        assert(starter:GetLoadCharacterLayeredClothing()==modes.Default)
        starter:SetLoadCharacterLayeredClothing(2)
        assert(starter:GetLoadCharacterLayeredClothing()==modes.Enabled)
    "##).exec().unwrap();
}

#[test]
fn catalog_clothing_is_typed_and_bad_download_preserves_current_appearance() {
    use crate::animation_assets::{AnimationBackend, AssetError};
    use std::sync::Arc;
    struct Fixture;
    impl AnimationBackend for Fixture {
        fn load(&self, _: &str) -> Result<serde_json::Value, AssetError> {
            Err(AssetError::LocalUnavailable)
        }
        fn content_bytes(&self, uri: &str) -> Result<Vec<u8>, AssetError> {
            if uri == "rbxassetid://456" {
                return Ok(br#"<roblox version="4"><Item class="Accessory" referent="RBX0"><Properties><string name="Name">Hat</string></Properties><Item class="Part" referent="RBX1"><Properties><string name="Name">Handle</string></Properties></Item></Item></roblox>"#.to_vec())
            }
            if uri != "rbxassetid://123" {
                return Err(AssetError::LocalUnavailable);
            }
            Ok(br#"<roblox version="4"><Item class="Shirt" referent="RBX0"><Properties><string name="Name">Shirt</string><Content name="ShirtTemplate"><url>rbxassetid://234</url></Content></Properties><Item class="Script" referent="RBX1"><Properties><string name="Name">Ignored</string></Properties></Item></Item></roblox>"#.to_vec())
        }
    }
    let (lua, _ctx, s) = setup();
    lua.set_app_data(Arc::new(Fixture) as Arc<dyn AnimationBackend>);
    lua.load(r#"
        task.spawn(function()
            d.Shirt=123
            d.HatAccessory="456"
            local hat=Instance.new("AccessoryDescription",d)
            hat.AssetId=456
            hat.AccessoryType=Enum.AccessoryType.Hat
            rig=players:CreateHumanoidModelFromDescriptionAsync(d,Enum.HumanoidRigType.R6)
            assert(rig.Shirt.ShirtTemplate=="rbxassetid://234",rig.Shirt.ShirtTemplate)
            assert(not rig:FindFirstChild("Ignored",true))
            local h=rig.Humanoid
            assert(#h:GetAccessories()==1)
            assert(h.HumanoidDescription:FindFirstChildOfClass("AccessoryDescription"):GetAppliedInstance()==rig.Hat)
            assert(not h.HumanoidDescription:FindFirstChild("StagedAppearance"))
            d.Shirt=451
            assert(not pcall(h.ApplyDescriptionAsync,h,d))
            assert(rig.Shirt.ShirtTemplate=="rbxassetid://234" and h:GetAppliedDescription().Shirt==123)
            local layered=Instance.new("HumanoidDescription")
            local rigid=Instance.new("AccessoryDescription",layered)
            rigid.AccessoryType=Enum.AccessoryType.Hat
            rigid.AssetId=456
            layered:SetAccessories({{AssetId=456,AccessoryType=Enum.AccessoryType.Jacket,
                IsLayered=true,Order=4,Puffiness=.5}},false)
            local model=players:CreateHumanoidModelFromDescriptionAsync(layered,Enum.HumanoidRigType.R15)
            local avatar=model.Humanoid
            assert(#avatar:GetAccessories()==2)
            avatar:ApplyAvatarRulesAsync({AvatarAccessoryRules={HeadAccessoryOverride=0},
                AvatarClothingRules={JacketAccessoryOverride=456}})
            assert(#avatar:GetAccessories()==1)
            local layer=avatar:GetAppliedDescription():GetAccessories(false)[1]
            assert(layer.Order==4 and layer.Puffiness==.5 and layer.AccessoryType==Enum.AccessoryType.Jacket)
            avatar:ApplyAvatarRulesAsync({AvatarClothingRules={JacketAccessoryOverride=0,ShirtAccessoryOverride=456}})
            local items=avatar:GetAppliedDescription():GetAccessories(false)
            assert(#items==1 and items[1].AccessoryType==Enum.AccessoryType.Shirt and items[1].AssetId==456)
            assert(avatar:GetAccessories()[1].AccessoryType==Enum.AccessoryType.Shirt)
            assert(not pcall(avatar.ApplyAvatarRulesAsync,avatar,{AvatarClothingRules={ShirtAccessoryOverride=451}}))
            assert(avatar:GetAccessories()[1].AccessoryType==Enum.AccessoryType.Shirt)
            avatar:ApplyAvatarRulesAsync({AvatarClothingRules={ShirtAccessoryOverride=0}})
            assert(#avatar:GetAccessories()==0 and #avatar:GetAppliedDescription():GetAccessories(false)==0)
            done=true
        end)
    "#).exec().unwrap();
    for i in 0..100 {
        let report = scheduler::step(
            &lua,
            &s,
            Instant::now() + Duration::from_millis(i * 20),
            Duration::from_millis(100),
        );
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        if lua.globals().get::<bool>("done").unwrap() {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("avatar load never completed")
}

#[test]
fn scale_values_resize_existing_r15_without_explicit_rebuild() {
    let (lua, _ctx, _queue) = setup();
    lua.load(r#"
        d.BodyTypeScale=0
        d.ProportionScale=0
        local rig=players:CreateHumanoidModelFromDescriptionAsync(d,Enum.HumanoidRigType.R15)
        local h=rig.Humanoid
        local torso,head=rig.UpperTorso,rig.Head
        local neck=head.Neck
        local size=torso.Size
        local headSize=head.Size
        local color=Color3.new(0.25,0.5,0.75)
        head.Color=color
        local standing=h.HipHeight
        assert(standing>0)
        h.BodyHeightScale.Value=2
        assert(math.abs(h.HipHeight-standing*2)<0.0001,"standing height "..h.HipHeight)
        h.HipHeight+=0.25
        assert(torso.Size.Y==size.Y*2,"height "..torso.Size.Y)
        h.BodyWidthScale.Value=1.5
        h.BodyDepthScale.Value=0.5
        h.HeadScale.Value=1.25
        assert(torso.Size==size*Vector3.new(1.5,2,0.5) and head.Size==headSize*1.25)
        assert(head.Neck==neck and head.Color==color)
        assert((neck.Attachment0.WorldPosition-neck.Attachment1.WorldPosition).Magnitude<0.001)
        h.AutomaticScalingEnabled=false
        h.BodyHeightScale.Value=1
        assert(torso.Size.Y==size.Y*2)
        assert(math.abs(h.HipHeight-standing*2-0.25)<0.0001)
        h.AutomaticScalingEnabled=true
        assert(math.abs(h.HipHeight-standing-0.25)<0.0001)
        assert(torso.Size.Y==size.Y)
        h.BodyWidthScale.Value=1
        h.BodyDepthScale.Value=1
        h.HeadScale.Value=1
        assert(torso.Size==size and head.Size==headSize)
        h.BodyTypeScale.Value=1
        local normal=torso.Size
        h.BodyProportionScale.Value=1
        assert(normal~=size and torso.Size~=normal)
        h.BodyTypeScale.Value=0
        assert(torso.Size==size)
        assert(math.abs(h.HipHeight-standing-0.25)<0.0001)
        rig.LeftFoot.LeftAnkle:Destroy()
        local before=rig.LeftHand.Size
        rig.LeftHand.LeftWrist:Destroy()
        h.BodyHeightScale.Value=1.5
        assert(math.abs(h.HipHeight-standing-0.25)<0.0001)
        assert(not rig.LeftHand:FindFirstChild("LeftWrist") and rig.LeftHand.Size==before)
    "#).exec().unwrap();
}

#[test]
fn appearance_replacement_preserves_animated_neck_for_both_rigs() {
    let (lua, _ctx, _queue) = setup();
    lua.load(r#"
        for _,kind in {Enum.HumanoidRigType.R6, Enum.HumanoidRigType.R15} do
            local desc=Instance.new("HumanoidDescription")
            local rig=players:CreateHumanoidModelFromDescriptionAsync(desc,kind)
            rig.Parent=workspace
            local h,head=rig.Humanoid,rig.Head
            local pose=CFrame.new(0.25,0,0)*CFrame.Angles(0,0.4,0)
            head.Neck.Transform=pose
            local torsoName=if kind==Enum.HumanoidRigType.R6 then "Torso" else "UpperTorso"
            local jointName=if torsoName=="Torso" then "RootJoint" else "Waist"
            local torso=rig[torsoName]
            local tilt=CFrame.Angles(0.25,0,0)
            torso[jointName].Transform=tilt
            h:BuildRigFromAttachments()
            local target=head.CFrame
            local root=rig.HumanoidRootPart
            root.AssemblyLinearVelocity=Vector3.new(7,2,1)
            root.AssemblyAngularVelocity=Vector3.new(0,1,0)
            local velocity=root:GetVelocityAtPosition(Vector3.zero)
            local custom=Instance.new("BodyPartDescription",desc)
            custom.BodyPart=Enum.BodyPart.Head
            local replacement=Instance.new("Part")
            replacement.Name="Head"
            replacement.Size=head.Size
            custom.Instance=replacement
            local body=Instance.new("BodyPartDescription",desc)
            body.BodyPart=Enum.BodyPart.Torso
            local pack=Instance.new("Folder")
            for _,name in {"Torso","LowerTorso","UpperTorso"} do
                if rig:FindFirstChild(name) then
                    local part=Instance.new("Part",pack)
                    part.Name,part.Size=name,rig[name].Size
                end
            end
            body.Instance=pack
            h:ApplyDescriptionAsync(desc)
            assert(rig[torsoName]~=torso and rig[torsoName][jointName].Transform==tilt)
            assert(rig.Head~=head and h.Health>0)
            assert(rig.Head.Neck.Transform==pose,"lost neck pose "..kind.Name)
            assert(rig.Head.CFrame==target,"head moved "..kind.Name)
            local function moving()
                for _,p in {root,rig.Head,rig[torsoName]} do
                    assert((p.AssemblyAngularVelocity-Vector3.yAxis).Magnitude<0.001,
                        p.Name.." spin "..tostring(p.AssemblyAngularVelocity))
                    assert((p:GetVelocityAtPosition(Vector3.zero)-velocity).Magnitude<0.001,
                        p.Name.." drift "..tostring(p:GetVelocityAtPosition(Vector3.zero)))
                end
            end
            moving()
            custom:Destroy()
            body:Destroy()
            h:ApplyDescriptionResetAsync(desc)
            assert(rig[torsoName][jointName].Transform==tilt)
            assert(rig.Head.Neck.Transform==pose and rig.Head.CFrame==target,"reset "..kind.Name)
            moving()
        end
    "#).exec().unwrap();
}

#[test]
fn custom_heads_select_rig_variant_and_failed_replacements_preserve_appearance() {
    let (lua, _ctx, _) = setup();
    lua.load(r#"
        local rig=players:CreateHumanoidModelFromDescriptionAsync(d,Enum.HumanoidRigType.R15)
        local h=rig.Humanoid
        local pack=Instance.new("Folder")
        local fallback=Instance.new("Folder",pack)
        fallback.Name="R6"
        Instance.new("Part",fallback).Name="Head"
        local folder=Instance.new("Folder",pack)
        folder.Name="R15ArtistIntent"
        local head=Instance.new("Part",folder)
        head.Name="Head"
        Instance.new("StringValue",head).Name="MyHead"
        local desc=Instance.new("BodyPartDescription",d)
        desc.BodyPart=Enum.BodyPart.Head
        desc.Color=Color3.new(1,0.5,0.25)
        desc.Instance=pack
        rig.Parent=workspace
        h:ApplyDescriptionAsync(d)
        assert(h.Health>0,"appearance replacement is not neck removal")
        local installed=rig.Head
        assert(installed.MyHead and installed~=head and installed.Color==desc.Color)
        assert(head.Parent==folder)
        head.Archivable=false
        d.TorsoColor=Color3.new(0,1,0)
        assert(not pcall(h.ApplyDescriptionAsync,h,d))
        assert(rig.Head==installed and rig.UpperTorso.Color~=d.TorsoColor)
        head.Archivable=true
        local bad=Instance.new("AccessoryDescription",d)
        bad.Instance=Instance.new("Accessory")
        assert(not pcall(h.ApplyDescriptionResetAsync,h,d))
        assert(rig.Head==installed and rig.UpperTorso.Color~=d.TorsoColor)
        bad:Destroy()
        desc:Destroy()
        h:ApplyDescriptionResetAsync(d)
        assert(not installed.Parent and rig.Head.Mesh.MeshType==Enum.MeshType.Head)
        assert(rig.UpperTorso.Color==d.TorsoColor)
    "#).exec().unwrap();
}

#[test]
fn emote_starts_only_after_asset_completion_and_unknown_names_fail() {
    let (lua, ctx, s) = setup();
    lua.load(
        r#"
        d:SetEmotes({Hello={1234},Broken={555},Alternate={555,1234},Removed={1234}})
        rig=players:CreateHumanoidModelFromDescriptionAsync(d,Enum.HumanoidRigType.R6)
        rig.Parent=workspace
        h=rig.Humanoid
        assert(not pcall(h.PlayEmoteAsync,h,"missing"))
        task.spawn(function() started=h:PlayEmoteAsync("Hello") end)
        task.spawn(function() failed=h:PlayEmoteAsync("Broken") end)
        task.spawn(function() fallback=h:PlayEmoteAsync("Alternate") end)
        task.spawn(function() removed=h:PlayEmoteAsync("Removed") end)
        h:FindFirstChildOfClass("HumanoidDescription"):RemoveEmote("Removed")
    "#,
    )
    .exec()
    .unwrap();
    let pump = |offset| {
        let report = scheduler::step(
            &lua,
            &s,
            Instant::now() + Duration::from_millis(offset),
            Duration::from_millis(100),
        );
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    };
    pump(0);
    lua.load("assert(started==nil and failed==nil and fallback==nil and removed==nil)")
        .exec()
        .unwrap();
    playback::complete_animation_requests(&lua,&json!([
        {"reference":"rbxassetid://1234","clip":{"version":1,"kind":"KeyframeSequence","length":1.0,"looped":false,"priority":1000,"keyframes":[{"time":0.0,"name":"Start","markers":[],"poses":[]},{"time":1.0,"name":"End","markers":[],"poses":[]}]}},
        {"reference":"rbxassetid://555","error":"animation_download_failed"}
    ])).unwrap();
    pump(100);
    lua.load(
        r#"
        assert(started==true and failed==false,tostring(started).." "..tostring(failed))
        assert(fallback==true and removed==false,tostring(fallback)..":"..tostring(removed))
        for _,track in h:GetPlayingAnimationTracks() do
            if track.Animation.Name=="Alternate" then
                assert(track.Animation.AnimationId=="rbxassetid://1234")
                track:Stop(0)
            end
        end
        local tracks=h:GetPlayingAnimationTracks()
        assert(#tracks==1 and tracks[1].Animation.Name=="Hello")
        assert(tracks[1].Priority==Enum.AnimationPriority.Action)
        assert(h.Animator:GetTrackByAnimationId("rbxassetid://555")==nil)
        for i=1,20 do assert(h:PlayEmoteAsync("Hello")) end
        local repeated=h:GetPlayingAnimationTracks()
        assert(#repeated==1 and repeated[1]==tracks[1])
        assert(repeated[1].Animation.AnimationId=="rbxassetid://1234")
        managed=repeated[1].Animation
        rig:Destroy()
    "#,
    )
    .exec()
    .unwrap();
    let animation=world::instance_id(&lua.globals().get::<Value>("managed").unwrap()).unwrap();
    playback::step(&lua,&ctx,0.05).unwrap();
    assert!(!ctx.borrow().nodes.is_live(&animation));
}

#[test]
fn moving_character_keeps_point_velocity_when_equipping_accessories() {
    let (lua, _ctx, _queue) = setup();
    lua.load(r#"
        local rig=players:CreateHumanoidModelFromDescriptionAsync(d,Enum.HumanoidRigType.R15)
        rig.Parent=workspace
        local h,root=rig.Humanoid,rig.HumanoidRootPart
        local hat=Instance.new("Accessory")
        local handle=Instance.new("Part",hat)
        handle.Name="Handle"
        handle.Size=Vector3.new(2,2,2)
        handle.Massless=false
        local pin=Instance.new("Attachment",handle)
        pin.Name="HatAttachment"
        pin.Position=Vector3.new(-2,0,0)
        root.AssemblyLinearVelocity=Vector3.new(6,2,1)
        root.AssemblyAngularVelocity=Vector3.new(0,0,2)
        local point=root.Position
        local v=root:GetVelocityAtPosition(point)
        local function check(p,stage)
            assert((p.AssemblyAngularVelocity-Vector3.new(0,0,2)).Magnitude<0.001,
                stage.." spin "..tostring(p.AssemblyAngularVelocity))
            assert((p:GetVelocityAtPosition(point)-v).Magnitude<0.001,
                stage.." drift "..tostring(p:GetVelocityAtPosition(point)))
        end
        local center=root.AssemblyCenterOfMass
        h:AddAccessory(hat)
        assert((root.AssemblyCenterOfMass-center).Magnitude>0.01)
        check(root,"equip")
        check(handle,"handle")
        h:RemoveAccessories()
        check(root,"remove")
        handle.AssemblyLinearVelocity=Vector3.new(-10,0,0)
        h:AddAccessory(hat)
        check(root,"reequip")
        check(handle,"reattached")
        h:RemoveAccessories()
        local desc=Instance.new("AccessoryDescription",d)
        desc.Instance=hat
        desc.AccessoryType=Enum.AccessoryType.Hat
        local second=desc:Clone()
        second.Instance=hat:Clone()
        second.Instance.Handle.HatAttachment.Position=Vector3.new(0,0,3)
        second.Parent=d
        h:ApplyDescriptionAsync(d)
        check(root,"appearance")
        assert(#h:GetAccessories()==2)
        for _,item in h:GetAccessories() do check(item.Handle,"clone") end
        desc:Destroy()
        second:Destroy()
        h:ApplyDescriptionResetAsync(d)
        check(root,"reset")
    "#).exec().unwrap();
}

#[test]
fn attached_local_accessories_are_cloned_and_removed() {
    let (lua, _ctx, _) = setup();
    lua.load(
        r#"
        local hat=Instance.new("Accessory");hat.Name="Cap"
        local handle=Instance.new("Part",hat); handle.Name="Handle"
        Instance.new("Attachment",handle).Name="HatAttachment"
        local a=Instance.new("AccessoryDescription",d)
        a.Instance=hat
        a.AccessoryType=Enum.AccessoryType.Hat
        local rig=players:CreateHumanoidModelFromDescriptionAsync(d,Enum.HumanoidRigType.R15)
        local h=rig.Humanoid
        local hats=h:GetAccessories()
        assert(#hats==1 and hats[1]~=hat and not hat.Parent)
        assert(hats[1].Handle:FindFirstChild("AccessoryWeld"))
        assert(not pcall(a.GetAppliedInstance,a))
        local applied=h.HumanoidDescription:FindFirstChildOfClass("AccessoryDescription")
        assert(applied:GetAppliedInstance()==hats[1])
        local clone=rig:Clone()
        local ref=clone.Humanoid.HumanoidDescription:FindFirstChildOfClass("AccessoryDescription")
        assert(ref:GetAppliedInstance()==clone.Cap and clone.Cap~=hats[1])
        local extra=hat:Clone();extra.Name="Extra";h:AddAccessory(extra)
        a:Destroy()
        h:ApplyDescriptionAsync(d)
        assert(not pcall(applied.GetAppliedInstance,applied))
        assert(#h:GetAccessories()==1 and h:GetAccessories()[1]==extra)
        h:ApplyDescriptionResetAsync(d)
        assert(#h:GetAccessories()==0)
        local saved=h:GetAppliedDescription()
        d.HeightScale=-1
        assert(not pcall(h.ApplyDescriptionAsync,h,d))
        assert(h:GetAppliedDescription().HeightScale==saved.HeightScale)
    "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn both_rigs_build_apply_and_reset_from_independent_descriptions() {
    let (lua, _ctx, s) = setup();
    lua.load(r#"
        d.HeadColor=Color3.fromRGB(200,12,30)
        d.HeightScale=1.25
        d.BodyTypeScale=0
        d:SetEmotes({Hello={1234}})
        r6=players:CreateHumanoidModelFromDescriptionAsync(d,Enum.HumanoidRigType.R6)
        assert(not r6.Parent and r6:FindFirstChild("Left Arm") and r6.Humanoid.RootPart==r6.HumanoidRootPart)
        assert(r6.Head.Color==d.HeadColor and r6.Torso:FindFirstChildOfClass("Motor6D"))
        r=players:CreateHumanoidModelFromDescription(d,Enum.HumanoidRigType.R15)
        assert(r.LeftHand and r.RightFoot and r.LowerTorso)
        local h=r.Humanoid
        assert(h.RigType==Enum.HumanoidRigType.R15 and h.BodyHeightScale.Value==1.25)
        local prev=h:GetAppliedDescription()
        assert(prev~=d and prev:GetEmotes().Hello[1]==1234)
        d.HeadColor=Color3.new(1,1,0)
        assert(prev.HeadColor~=d.HeadColor)
        h.ApplyDescriptionFinished:Connect(function(a) assert(a==d); fired=true end)
        h:ApplyDescriptionAsync(d)
        assert(h:GetAppliedDescription().HeadColor==d.HeadColor and r.Head.Color==d.HeadColor)
        local size=r.LeftUpperLeg.Size
        r.Head.Color=Color3.new()
        Instance.new("Shirt",r)
        h:ApplyDescriptionResetAsync(d)
        assert(r.Head.Color==d.HeadColor and not r:FindFirstChildOfClass("Shirt"))
        assert(r.LeftUpperLeg.Size==size)
    "#).exec().unwrap();
    let report = scheduler::step(&lua, &s, Instant::now(), Duration::from_millis(100));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    lua.load("assert(fired)").exec().unwrap();
}
