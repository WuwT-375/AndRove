-- Local avatar assembly. This module is only built on the first method read.
return function(fetch, finished, copyDescription, animationReady, setMesh, accessoryOwner, emoteTrack, replaceParts, rebuildAppearance)
local M = {}
local V, CF = Vector3.new, CFrame.new
local function assertInstance(obj, class)
    if typeof(obj) ~= "Instance" or not obj:IsA(class) then error("Expected a "..class, 3) end
end
local function validateVerification(v)
    if v ~= nil and (typeof(v) ~= "EnumItem" or v.EnumType ~= Enum.AssetTypeVerification) then
        error("Expected AssetTypeVerification", 3)
    end
end
local function create(class, name, parent)
    local obj = Instance.new(class)
    obj.Name, obj.Parent = name, parent
    return obj
end
local function attachment(parent, name, offset)
    local obj = create("Attachment",name,parent)
    obj.CFrame = CF(offset)
    return obj
end
local regions = {"Head","Torso","LeftArm","RightArm","LeftLeg","RightLeg"}
local scaleNames = {
    {"HeightScale","BodyHeightScale"}, {"WidthScale","BodyWidthScale"},
    {"DepthScale","BodyDepthScale"}, {"HeadScale","HeadScale"},
    {"BodyTypeScale","BodyTypeScale"}, {"ProportionScale","BodyProportionScale"}
}
local r6 = {
    {"Torso","Torso",V(2,2,1),"HumanoidRootPart","RootJoint",V(0,0,0),V(0,0,0)},
    {"Head","Head",V(2,1,1),"Torso","Neck",V(0,1,0),V(0,-0.5,0)}
}
local r15 = {
    {"LowerTorso","Torso",V(2,0.4,1),"HumanoidRootPart","Root",V(0,-0.8,0),V(0,0,0)},
    {"UpperTorso","Torso",V(2,1.6,1),"LowerTorso","Waist",V(0,0.2,0),V(0,-0.8,0)},
    {"Head","Head",V(2,1,1),"UpperTorso","Neck",V(0,0.8,0),V(0,-0.5,0)}
}
for _, side in {"Left","Right"} do
    local d = if side=="Left" then -1 else 1
    local arm, leg = side.."Arm", side.."Leg"
    table.insert(r6,{side.." Arm",arm,V(1,2,1),"Torso",side.." Shoulder",V(d,0.5,0),V(-d*0.5,0.5,0)})
    table.insert(r6,{side.." Leg",leg,V(1,2,1),"Torso",side.." Hip",V(d*0.5,-1,0),V(0,1,0)})
    table.insert(r15,{side.."UpperArm",arm,V(1,1,1),"UpperTorso",side.."Shoulder",V(d,0.35,0),V(-d*0.5,0.05,0)})
    table.insert(r15,{side.."LowerArm",arm,V(1,0.7,1),side.."UpperArm",side.."Elbow",V(0,-0.5,0),V(0,0.35,0)})
    table.insert(r15,{side.."Hand",arm,V(1,0.3,1),side.."LowerArm",side.."Wrist",V(0,-0.35,0),V(0,0.15,0)})
    table.insert(r15,{side.."UpperLeg",leg,V(1,0.9,1),"LowerTorso",side.."Hip",V(d*0.5,-0.2,0),V(0,0.45,0)})
    table.insert(r15,{side.."LowerLeg",leg,V(1,0.8,1),side.."UpperLeg",side.."Knee",V(0,-0.45,0),V(0,0.4,0)})
    table.insert(r15,{side.."Foot",leg,V(1,0.3,1),side.."LowerLeg",side.."Ankle",V(0,-0.4,0),V(0,0.15,0)})
end
local sockets = {
    {"Head","Hat",V(0,0.5,0)}, {"Head","Hair",V(0,0.5,0)},
    {"Head","FaceCenter",V(0,0,0)}, {"Head","FaceFront",V(0,0,-0.5)},
    {"UpperTorso","BodyFront",V(0,0,-0.5)}, {"UpperTorso","BodyBack",V(0,0,0.5)},
    {"UpperTorso","Neck",V(0,0.8,0)}, {"UpperTorso","LeftCollar",V(-1,0.8,0)},
    {"UpperTorso","RightCollar",V(1,0.8,0)}, {"LowerTorso","WaistFront",V(0,0,-0.5)},
    {"LowerTorso","WaistCenter",V(0,0,0)}, {"LowerTorso","WaistBack",V(0,0,0.5)},
    {"LeftHand","LeftGrip",V(0,0,0)}, {"RightHand","RightGrip",V(0,0,0)},
    {"LeftUpperArm","LeftShoulder",V(0,0.5,0)}, {"RightUpperArm","RightShoulder",V(0,0.5,0)}
}
local legacy = {UpperTorso="Torso",LowerTorso="Torso",LeftHand="Left Arm",RightHand="Right Arm",
    LeftUpperArm="Left Arm",RightUpperArm="Right Arm"}
local clothes = {Shirt={"Shirt","ShirtTemplate"},Pants={"Pants","PantsTemplate"},GraphicTShirt={"ShirtGraphic","Graphic"},Face={"Decal","Texture"}}
local function collect(d)
    local ids,seen = {},{}
    local function add(id)
        if id==0 then return end
        assert(id>0 and id<2^53 and id%1==0,"Invalid avatar asset id")
        if not seen[id] then table.insert(ids,id);seen[id]=true end
    end
    for key in clothes do add(d[key]) end
    local accessories=d:GetAccessories(true)
    local localBodies,makeup={},{}
    for _,child in d:GetChildren() do
        if child:IsA("AccessoryDescription") then
            local item=child.Instance
            if item then assertInstance(item,"Accessory") end
            -- Web descriptions expose rigid items in both legacy slots
            -- and child descriptions. Match each slot at most once.
            local entry
            if not item and child.AssetId~=0 then
                for _,candidate in accessories do
                    if not candidate.Settings and candidate.AssetId==child.AssetId and candidate.AccessoryType==child.AccessoryType then
                        entry=candidate
                        break
                    end
                end
            end
            if not entry then
                entry={AssetId=child.AssetId,AccessoryType=child.AccessoryType,Instance=item}
                table.insert(accessories,entry)
            end
            entry.Settings=child
        elseif child:IsA("MakeupDescription") then
            if child.Instance then assertInstance(child.Instance,"Decal") else add(child.AssetId) end
            table.insert(makeup,child)
        elseif child:IsA("BodyPartDescription") then
            local key=child.BodyPart.Name
            local source=child.Instance
            if source then
                assert(source:IsA("Model") or source:IsA("Folder") or source:IsA("BasePart"),"Invalid "..key.." source")
                localBodies[key]=source
            elseif d[key]==0 and child.AssetId~=0 then d[key]=child.AssetId end
            if d[key.."Color"]==Color3.new() then d[key.."Color"]=child.Color end
        end
    end
    for _,key in regions do if not localBodies[key] then add(d[key]) end end
    assert(#accessories<=64,"Too many accessories")
    for _,item in accessories do
        if not item.Instance then add(item.AssetId) end
    end
    local out={}
    if #ids>0 then
        assert(coroutine.isyieldable() and task,"Avatar assets require a yieldable thread")
        local poll=fetch(ids)
        local received=0
        while received<#ids do
            local id,nodes=poll()
            if id then out[id]=nodes;received+=1 else task.wait() end
        end
    end
    return out,accessories,localBodies,makeup
end
local function find(nodes,class,name)
    if nodes then
        for _,node in nodes do
            if (not class or node.class==class) and (not name or node.name==name) then return node end
            local found=find(node.children,class,name)
            if found then return found end
        end
    end
end
local function visual(node,parent)
    local obj=create(if node.class=="Hat" then "Accessory" else node.class,node.name,parent)
    for key,value in node.properties do
        if key=="MeshId" and obj:IsA("MeshPart") then setMesh(obj,value)
        else obj[key]=value end
    end
    if obj:IsA("BasePart") then obj.CanCollide=false;obj.Massless=true end
    for _,child in node.children do visual(child,obj) end
    return obj
end
local function prepare(d,rig)
    for _,s in scaleNames do
        local v=d[s[1]]
        assert(v>=0 and v<=100 and (s[1]=="BodyTypeScale" or s[1]=="ProportionScale" or v>0),"Invalid avatar scale "..s[1])
    end
    local assets,accessories,localBodies,makeup=collect(d)
    local plan={d=d,rig=rig,items={},body={},clothes={},accessories={}}
    for slot,names in clothes do
        if d[slot]~=0 then
            local node=find(assets[d[slot]],names[1])
            assert(node and node.properties[names[2]],"Asset is not a valid "..slot)
            plan.clothes[slot]=node.properties[names[2]]
        end
    end
    for _,item in accessories do
        if not item.Instance then
            local asset=assets[item.AssetId]
            item.node=find(asset,"Accessory") or find(asset,"Hat")
            assert(item.node and find(item.node.children,nil,"Handle"),"Invalid accessory asset")
        end
    end
    local spec=if rig==Enum.HumanoidRigType.R15 then r15 else r6
    for _,definition in spec do
        local name,slot=definition[1],definition[2]
        local source=localBodies[slot]
        if source then
            if source:IsA("Model") or source:IsA("Folder") then
                local folder=if spec==r15 then source:FindFirstChild("R15ArtistIntent") or source:FindFirstChild("R15") else source:FindFirstChild("R6")
                source=(folder or source):FindFirstChild(name,true)
            end
            assert(source and source:IsA("BasePart") and source.Archivable,"Invalid body part "..name)
            plan.body[name]=source
        elseif d[slot]~=0 then
            local roots=assets[d[slot]]
            local preferred=find(roots,"Folder",if spec==r15 then "R15ArtistIntent" else "R6")
            local rows=if preferred then preferred.children else roots
            local part=find(rows,"MeshPart",name) or find(rows,"Part",name)
            if not part and name=="Head" then part=find(rows,"SpecialMesh") or find(rows,"MeshPart") end
            if part then plan.body[name]=part
            elseif spec==r6 then
                local cm=find(rows,"CharacterMesh")
                assert(cm,"Asset has no matching "..name)
                table.insert(plan.items,cm)
            else error("Asset has no matching "..name) end
        end
    end
    -- Keep uncommitted appearance instances under the private snapshot.
    -- Destroying it on failure also removes every staged clone.
    if #accessories>0 or next(plan.body) or #plan.items>0 or #makeup>0 then
        plan.stage=create("Folder","StagedAppearance",d)
    end
    if #makeup>0 then
        table.sort(makeup,function(a,b) return a.Order<b.Order end)
        local layers={}
        for _,item in makeup do
            local source=item.Instance
            if not source then
                local node=find(assets[item.AssetId],"Decal")
                assert(node,"Invalid makeup source")
                source=visual(node,plan.stage)
            end
            if #makeup==1 then
                plan.makeup=assert(source:Clone(),"Expected an archivable makeup decal")
                plan.makeup.Parent=plan.stage
            else
                local layer={}
                for _,key in {"ColorMap","NormalMap","RoughnessMap","MetalnessMap"} do
                    local value=source[key.."Content"]
                    if key=="ColorMap" and value==Content.none then value=source.TextureContent end
                    if value~=Content.none then layer[key]=value end
                end
                table.insert(layers,layer)
            end
        end
        if not plan.makeup then
            plan.makeup=Instance.new("Decal",plan.stage)
            game:GetService("AssetService"):ComposeDecalAsync(plan.makeup,layers)
        end
        plan.makeup.Name="Makeup"
        accessoryOwner(plan.makeup,d,true)
    end
    for _,item in accessories do
        local accessory=if item.Instance then item.Instance:Clone() else visual(item.node,plan.stage)
        assert(accessory,"Accessory is not cloneable")
        if item.Instance then accessory.Parent=plan.stage end
        if item.AccessoryType and item.AccessoryType.Name~="Unknown" then accessory.AccessoryType=item.AccessoryType end
        local handle=accessory:FindFirstChild("Handle")
        assert(handle and handle:IsA("BasePart"),"Invalid accessory Handle")
        if item.Settings then
            local settings=item.Settings
            handle.Size=handle.Size*settings.Scale
            local att=handle:FindFirstChildWhichIsA("Attachment")
            if att then
                local r=settings.Rotation
                att.CFrame=att.CFrame * CF(settings.Position) * CFrame.Angles(math.rad(r.X),math.rad(r.Y),math.rad(r.Z))
            end
        end
        accessoryOwner(accessory,item.Settings or d,true)
        table.insert(plan.accessories,accessory)
    end
    return plan
end
local function bodyPart(model,def,source)
    local name=def[1]
    local part
    if typeof(source)=="Instance" then
        part=source:Clone()
        assert(part and part:IsA("BasePart"),"Invalid body part")
        for _,child in part:GetChildren() do
            if child:IsA("JointInstance") or child:IsA("Constraint") then child:Destroy() end
        end
    elseif source and source.class~="SpecialMesh" then
        part=visual(source,model)
        part.Massless=false
    else
        part=create("Part",name,model)
        part.Size=def[3]
        if source then visual(source,part)
        elseif name=="Head" then
            local mesh=create("SpecialMesh","Mesh",part)
            mesh.MeshType=Enum.MeshType.Head
            mesh.Scale=V(1.25,1.25,1.25)
        end
    end
    part.Name=name
    part.Anchored=false
    part.CanCollide=name=="Head" or def[2]=="Torso"
    if part.Parent~=model then part.Parent=model end
    return part
end
local function preflight(model,h,plan,previous)
    local root=model:FindFirstChild("HumanoidRootPart")
    assert(not root or root:IsA("BasePart"),"Invalid HumanoidRootPart")
    local spec=if plan.rig==Enum.HumanoidRigType.R15 then r15 else r6
    if spec==r15 then
        for _,s in scaleNames do
            local v=h:FindFirstChild(s[2])
            assert(not v or v:IsA("NumberValue"),"Invalid "..s[2])
        end
    end
    local customized={}
    if previous then
        for _,child in previous:GetChildren() do
            if child:IsA("BodyPartDescription") and child.Instance then customized[child.BodyPart.Name]=true end
        end
    end
    for _,def in spec do
        local name,slot=def[1],def[2]
        local existing=model:FindFirstChild(name)
        assert(not existing or existing:IsA("BasePart"),"Invalid body part "..name)
        local source=plan.body[name]
        if source or (existing and previous and (customized[slot] or previous[slot]~=0) and plan.d[slot]==0) then
            if not plan.stage then plan.stage=create("Folder","StagedAppearance",plan.d) end
            plan.body[name]=bodyPart(plan.stage,def,source)
        end
    end
    for i,item in plan.items do plan.items[i]=visual(item,plan.stage) end
end
local function rigParts(model,h,plan,creating,reset)
    local spec=if h.RigType==Enum.HumanoidRigType.R15 then r15 else r6
    local root=model:FindFirstChild("HumanoidRootPart")
    if not root then
        root=create("Part","HumanoidRootPart",model)
        root.Size=V(2,2,1)
        root.Transparency=1
        root.CanCollide=false
        root.RootPriority=127
        if creating then root.CFrame=CF(0,3,0) end
    end
    if creating or not model.PrimaryPart then
        model.PrimaryPart=root
    end
    local edited=creating
    -- Capture before destroying any parent: a torso and its head can both
    -- be replaced in one appearance update.
    local poses
    if not creating then
        for _,def in spec do
            local replacement=plan.body[def[1]]
            if not replacement then continue end
            local old=model:FindFirstChild(def[1])
            if not old then continue end
            local parent=model:FindFirstChild(def[4])
            if not parent then continue end
            for _,joint in old:GetChildren() do
                if joint.Name==def[5] and (joint:IsA("Motor6D") or joint:IsA("AnimationConstraint"))
                    and joint.Part0==parent and joint.Part1==old then
                    poses=poses or {}
                    poses[replacement]={def[5],joint.Transform}
                    break
                end
            end
        end
    end
    for _,def in spec do
        local name,slot=def[1],def[2]
        local part=model:FindFirstChild(name)
        local replacement=plan.body[name]
        if replacement then
            local primary=part and model.PrimaryPart==part
            if part then part:Destroy() end
            part=replacement
            part.Parent=model
            if primary then model.PrimaryPart=part end
            edited=true
        elseif not part then
            part=bodyPart(model,def,nil)
            edited=true
        end
        part.Color=plan.d[slot.."Color"]
    end
    if edited or reset then
        for _,def in spec do
            local child,parent=model[def[1]],model[def[4]]
            local socket=def[5].."RigAttachment"
            if not parent:FindFirstChild(socket) then attachment(parent,socket,def[6]) end
            if not child:FindFirstChild(socket) then attachment(child,socket,def[7]) end
        end
        for _,specification in sockets do
            local target=specification[1]
            local part=model[if spec==r6 then legacy[target] or target else target]
            local name=specification[2].."Attachment"
            if not part:FindFirstChild(name) then attachment(part,name,specification[3]) end
        end
    end
    if spec==r15 then
        for _,s in scaleNames do
            local v=h:FindFirstChild(s[2]) or create("NumberValue",s[2],h)
            v.Value=plan.d[s[1]]
        end
    end
    if poses then rebuildAppearance(h,poses) else h:BuildRigFromAttachments() end
    if spec==r15 and h.AutomaticScalingEnabled then
        local legLength=model.LeftUpperLeg.Size.Y+model.LeftLowerLeg.Size.Y+model.LeftFoot.Size.Y
        h.HipHeight=legLength
    elseif creating then h.HipHeight=0 end
end
local function apply(h,plan,creating,reset)
    local d,model=plan.d,h.Parent
    assertInstance(model,"Model")
    assert(h.RigType==plan.rig,"Humanoid rig changed during appearance load")
    local previous=h:FindFirstChildOfClass("HumanoidDescription")
    preflight(model,h,plan,previous)
    local colors=model:FindFirstChildOfClass("BodyColors") or create("BodyColors","Body Colors",model)
    for _,slot in regions do colors[slot.."Color3"]=d[slot.."Color"] end
    if reset or previous then
        for _,child in model:GetChildren() do
            if child:IsA("CharacterMesh") then child:Destroy() end
        end
    end
    for _,item in plan.items do item.Parent=model end
    rigParts(model,h,plan,creating,reset)
    if previous then
        for _,item in model.Head:GetChildren() do
            if item:IsA("Decal") and accessoryOwner(item,previous,false) then item:Destroy() end
        end
    end
    if plan.makeup then plan.makeup.Parent=model.Head end
    for slot,names in clothes do
        local parent=if slot=="Face" then model.Head else model
        local existing=if slot=="Face" then parent:FindFirstChild("face") else parent:FindFirstChildOfClass(names[1])
        local texture=plan.clothes[slot]
        if texture then
            local item=existing or create(names[1],if slot=="Face" then "face" else names[1],parent)
            item[names[2]]=texture
        elseif existing and (reset or not previous or previous[slot]~=0) then existing:Destroy() end
    end
    -- A normal change owns only the items from the last appearance.
    -- A reset also removes independently added accessories.
    for _,old in h:GetAccessories() do
        if previous and accessoryOwner(old,previous,false) then
            old:Destroy()
        elseif reset or not previous then
            old.Parent=nil
        end
    end
    for _,item in plan.accessories do h:AddAccessory(item) end
    if plan.stage then plan.stage:Destroy() end
    if previous then previous:Destroy() end
    d.Name="HumanoidDescription"
    d.Archivable=true
    d.Parent=h
    if not h:FindFirstChildOfClass("Animator") then create("Animator","Animator",h) end
    return model
end
local function build(players,d,rig,verify)
    assertInstance(players,"Players")
    assertInstance(d,"HumanoidDescription")
    if rig~=Enum.HumanoidRigType.R6 and rig~=Enum.HumanoidRigType.R15 then error("Expected HumanoidRigType",2) end
    validateVerification(verify)
    local snapshot=copyDescription(d)
    local ok,plan=pcall(prepare,snapshot,rig)
    if not ok then snapshot:Destroy();error(plan,2) end
    local model=Instance.new("Model")
    local h=create("Humanoid","Humanoid",model)
    h.RigType=rig
    local success,problem=pcall(replaceParts,apply,h,plan,true,true)
    if not success then model:Destroy();snapshot:Destroy();error(problem,2) end
    return model
end
M.CreateHumanoidModelFromDescriptionAsync=build
M.CreateHumanoidModelFromDescription=build
local function change(reset)
    return function(h,d,verify)
        assertInstance(h,"Humanoid")
        assertInstance(h.Parent,"Model")
        assertInstance(d,"HumanoidDescription")
        validateVerification(verify)
        local snapshot=copyDescription(d)
        local ok,plan=pcall(prepare,snapshot,h.RigType)
        if not ok then snapshot:Destroy();error(plan,2) end
        local success,problem=pcall(replaceParts,apply,h,plan,false,reset)
        if not success then snapshot:Destroy();error(problem,2) end
        finished(h,d)
    end
end
M.ApplyDescriptionAsync=change(false)
M.ApplyDescription=M.ApplyDescriptionAsync
M.ApplyDescriptionResetAsync=change(true)
M.ApplyDescriptionReset=M.ApplyDescriptionResetAsync

local function emote(h,name,owner)
    assertInstance(h,"Humanoid")
    assert(type(name)=="string","Expected emote name")
    local description=h:FindFirstChildOfClass("HumanoidDescription")
    local ids=description and description:GetEmotes()[name]
    if not ids or not ids[1] then error("Emote "..name.." was not found in HumanoidDescription",2) end
    assert(h:IsDescendantOf(game),"Humanoid is not in the DataModel")
    local elapsed=0
    local tried=if #ids>1 then {} else nil
    for _,id in ipairs(ids) do
        if tried then
            if tried[id] then continue end
            tried[id]=true
        end
        local uri="rbxassetid://"..tostring(id)
        local ready=animationReady(uri)
        while ready==nil and task and coroutine.isyieldable() and elapsed<30 do
            elapsed+=task.wait(0.05)
            if owner and owner.Character~=h.Parent then return false end
            if description.Parent~=h or not h:IsDescendantOf(game) then return false end
            ready=animationReady(uri)
        end
        if description.Parent~=h or not h:IsDescendantOf(game) then return false end
        if ready==nil then return false end
        if ready then
            -- A yield can change the emote library without replacing the description.
            local current=description:GetEmotes()[name]
            if not current or not table.find(current,id) then return false end
            local track=emoteTrack(h,name,uri)
            track.Priority=Enum.AnimationPriority.Action
            track:Play()
            return track.IsPlaying
        end
        if elapsed>=30 then return false end
    end
    return false
end
function M.PlayEmoteAsync(h,name)
    return emote(h,name,nil)
end
M.PlayEmote=M.PlayEmoteAsync

-- Chat should not hold up SendAsync while the clip is downloading.
function M.chatEmote(player,h,query)
    local description=h:FindFirstChildOfClass("HumanoidDescription")
    if not description then return end
    local names=description:GetEmotes()
    local name=names[query] and query
    if not name then
        local lower=string.lower(query)
        for candidate in pairs(names) do
            if string.lower(candidate)==lower then
                if name then return end
                name=candidate
            end
        end
    end
    if not name then return end
    task.defer(function()
        if not h.Parent or player.Character~=h.Parent or not h:IsDescendantOf(game) then return end
        if description.Parent~=h or not description:GetEmotes()[name] then return end
        emote(h,name,player)
    end)
end
return M
end
