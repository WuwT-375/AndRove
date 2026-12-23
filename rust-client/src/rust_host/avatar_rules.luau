local _,set,owned,state,_,read=...
local bindCollision=select(12,...)
local M={}
-- Offline defaults for https://avatar.roblox.com/v1/avatar-rules . The
-- host can supply a fresher rule set without changing program code.
local function palette(ids)
    local out={}
    for i,id in ids do
        local b=BrickColor.new(id)
        out[i]={BrickColorId=id,Name=b.Name,HexColor="#"..b.Color:ToHex()}
    end
    return out
end
function M.GetAvatarRulesAsync()
    local live=read("avatarRules")
    if live then return live end
    local wear={}
    for _,id in {2,8,11,12,19,27,28,29,30,31,41,42,43,44,45,46,47,48,50,51,52,53,54,55,61,64,65,66,67,68,69,70,71,72,76,77,78,79,88,89,90,97} do
        local kind=Enum.AssetType:FromValue(id)
        local max=if id==8 then 3 elseif id==61 then 0 elseif id>=88 and id<=90 then 6 else 1
        if kind then table.insert(wear,{Name=kind.Name,Id=id,MaxNumber=max}) end
    end
    return {PlayerAvatarTypes={"R6","R15"},Scales={
        Height={Min=0.9,Max=1.05,Increment=0.01},Width={Min=0.7,Max=1,Increment=0.01},
        Head={Min=0.95,Max=1,Increment=0.01},Proportion={Min=0,Max=1,Increment=0.01},BodyType={Min=0,Max=1,Increment=0.01}
    },WearableAssetTypes=wear,ProportionsAndBodyTypeEnabledForUser=true,
        MinimumDeltaEBodyColorDifference=11.4,EmotesEnabledForUser=true,BundlesEnabledForUser=true,
        BodyColorsPalette=palette({361,192,217,153,359,352,5,101,1007,1014,38,18,125,1030,133,106,105,1017,24,334,226,141,1021,28,37,310,317,119,1011,1012,1010,23,305,102,45,107,1018,1027,1019,1013,11,1024,104,1023,321,1015,1031,1006,1026,21,1004,1032,1016,330,9,1025,364,351,1008,29,1022,151,135,1020,1028,1009,1029,1003,26,199,194,1002,208,1,1001}),
        BasicBodyColorsPalette=palette({364,217,359,18,125,361,192,351,352,5,153,1007,101,1025,330,135,305,11,1026,321,107,310,317,29,105,24,334,199,1002,1001}),
        DefaultClothingAssetLists={DefaultShirtAssetIds={855776103,855760101,855766176,855777286,855768342,855779323,855773575,855778084},
            DefaultPantAssetIds={855783877,855780360,855781078,855782781,855781508,855785499,855782253,855784936}}}
end
local function description(d)
    assert(typeof(d)=="Instance" and d:IsA("HumanoidDescription"),"Expected a HumanoidDescription")
    return d
end

-- CIE Lab, using the sRGB D65 white point. Comparing byte distances here
-- incorrectly treats dark and light shades of the same color as equivalent.
local function lab(c)
    local function channel(x)
        return if x<=0.04045 then x/12.92 else ((x+0.055)/1.055)^2.4
    end
    local function f(x) return if x>0.008856 then x^(1/3) else x*7.787+16/116 end
    local r,g,b=channel(c.R),channel(c.G),channel(c.B)
    local x=f((0.4124564*r+0.3575761*g+0.1804375*b)/0.95047)
    local y=f(0.2126729*r+0.7151522*g+0.072175*b)
    local z=f((0.0193339*r+0.119192*g+0.9503041*b)/1.08883)
    return Vector3.new(116*y-16,500*(x-y),200*(y-z))
end
function M.CheckApplyDefaultClothingAsync(_,d)
    description(d)
    local shirt,pants=d.Shirt~=0,d.Pants~=0
    for _,item in d:GetAccessories(true) do
        local kind=item.AccessoryType.Name
        if kind=="Shirt" or kind=="Sweater" or kind=="Jacket" or kind=="TShirt" then shirt=true end
        if kind=="Pants" or kind=="Shorts" or kind=="DressSkirt" then pants=true end
    end
    if shirt and pants then return nil end
    local rules=M.GetAvatarRulesAsync()
    local min=rules.MinimumDeltaEBodyColorDifference or 11.4
    local top,bottom=lab(d.TorsoColor),lab(d.LeftLegColor)
    if (top-lab(d.LeftArmColor)).Magnitude>=min and (top-lab(d.RightArmColor)).Magnitude>=min then shirt=true end
    if (top-bottom).Magnitude>=min and (top-lab(d.RightLegColor)).Magnitude>=min then pants=true end
    if shirt and pants then return nil end
    local copy=assert(d:Clone(),"Description is not archivable")
    local list=rules.DefaultClothingAssetLists or {}
    if not shirt and list.DefaultShirtAssetIds then copy.Shirt=list.DefaultShirtAssetIds[1] or d.Shirt end
    if not pants and list.DefaultPantAssetIds then copy.Pants=list.DefaultPantAssetIds[1] or d.Pants end
    return copy
end
function M.ConformToAvatarRulesAsync(_,d)
    local copy=assert(description(d):Clone(),"Description is not archivable")
    local rules=M.GetAvatarRulesAsync()
    for _,key in {"Height","Width","Head","Proportion","BodyType","Depth"} do
        local cfg=rules.Scales and rules.Scales[key]
        if cfg then
            local val=copy[key.."Scale"]
            if cfg.Increment and cfg.Increment>0 then val=math.round(val/cfg.Increment)*cfg.Increment end
            copy[key.."Scale"]=math.clamp(val,cfg.Min,cfg.Max)
        end
    end
    local head=read("dynamicHeads",d.Head,d.Face)
    if type(head)=="table" and type(head.Id)=="number" and head.Id>0 and head.Id<2^53 and head.Id%1==0 then
        copy.Head=head.Id
        copy.Face=0
    end
    local limits,kept={},{}
    for _,row in rules.WearableAssetTypes or {} do
        local key=string.gsub(row.Name,"Accessory$","")
        limits[key]=row.MaxNumber
    end
    local items=d:GetAccessories(true)
    for _,entry in items do
        local key=entry.AccessoryType.Name
        if limits[key]==nil or limits[key]>0 then
            table.insert(kept,entry)
            if limits[key] then limits[key]-=1 end
        end
    end
    if #kept<#items then copy:SetAccessories(kept,true) end
    return copy
end

local body={"Head","LeftArm","RightArm","LeftLeg","RightLeg","Torso"}
local categories={
    AvatarBodyRules={"BuildMode","ScaleMode","CustomBuildBodyType","CustomBuildHead","CustomBuildHeight","CustomBuildProportions","CustomBuildWidth","CustomWorldHeight","AvatarType"},
    AvatarCollisionRules={"CollisionMode","SingleColliderSize","BodyPartsCollidableOnDeath","TouchAndQueryDetectionMode","HitboxSize"},
    AvatarAccessoryRules={"AccessoryMode","LimitBounds","LimitMethod","EnableEmissives","EnableSound","EnableVFX"},
    AvatarClothingRules={"ClothingMode","LimitBounds","ClassicPantsOverride","ClassicShirtOverride","ClassicTShirtOverride"},
    AvatarAnimationRules={"AnimationPacksMode"},
}
for _,key in body do table.insert(categories.AvatarBodyRules,key.."Override") end
for _,key in {"Walk","Run","Idle","IdleAlt","Swim","SwimIdle","Jump","Fall","Climb","Mood"} do
    table.insert(categories.AvatarAnimationRules,key.."AnimationOverride")
end
for _,key in {"Back","Face","Front","Hair","Head","Neck","Shoulder","Waist"} do
    table.insert(categories.AvatarAccessoryRules,key.."AccessoryOverride")
end
local layers={"TShirt","Shirt","Pants","Shorts","DressSkirt","LeftShoe","RightShoe","Sweater","Jacket"}
for _,key in layers do
    table.insert(categories.AvatarClothingRules,key.."AccessoryOverride")
end

local function applyLayers(d,clothes)
    local overrides={}
    for _,name in layers do
        local value=clothes[name.."AccessoryOverride"]
        if value and value>=0 then overrides[name]=value end
    end
    if not next(overrides) then return false end
    local kept,order={},0
    for _,entry in d:GetAccessories(false) do
        local name=entry.AccessoryType.Name
        local value=overrides[name]
        if value~=0 then
            if value then
                -- Replace the first layer in place, preserving order and puffiness.
                entry.AssetId=value
                overrides[name]=0
            end
            table.insert(kept,entry)
            order=math.max(order,entry.Order or 0)
        end
    end
    for _,name in layers do
        local value=overrides[name]
        if value and value>0 then
            order+=1
            table.insert(kept,{AssetId=value,AccessoryType=Enum.AccessoryType[name],IsLayered=true,Order=order})
        end
    end
    -- Child descriptions also contribute items when the rig is rebuilt.
    for _,child in d:GetChildren() do
        if child:IsA("AccessoryDescription") and overrides[child.AccessoryType.Name]~=nil then
            child:Destroy()
        end
    end
    d:SetAccessories(kept,false)
    return true
end
local function rulesTable(config)
    if config==nil then config=read("experienceAvatarRules") or {} end
    local rows,errors={},{}
    if typeof(config)=="Instance" then
        assert(config:IsA("AvatarRules"),"Expected AvatarRules")
        local list={}
        for _,node in config:GetChildren() do
            local name=node.ClassName
            assert(categories[name] and not list[name],"Unexpected category "..name)
            local values={}
            for _,k in categories[name] do
                local ok,value=pcall(function() return node[k] end)
                if ok then values[k]=value end
            end
            list[name]=values
        end
        config=list
    elseif type(config)=="table" and config.AvatarRules then
        for name in config do assert(name=="AvatarRules","Invalid root "..tostring(name)) end
        config=config.AvatarRules
    end
    assert(type(config)=="table","Expected AvatarRules")
    -- Validate against disposable rule nodes, never the running character.
    for class,values in config do
        if not categories[class] or type(values)~="table" then
            table.insert(errors,tostring(class))
            continue
        end
        local checker=Instance.new(class)
        local row={}
        for k,v in values do
            local ok=pcall(function()
                assert(table.find(categories[class],k))
                local default=checker[k]
                if typeof(default)=="EnumItem" then
                    if type(v)=="number" then v=default.EnumType:FromValue(v)
                    elseif type(v)=="string" then v=default.EnumType:FromName(v) end
                    assert(v and v.EnumType==default.EnumType)
                else assert(typeof(v)==typeof(default)) end
                if k=="SingleColliderSize" or k=="HitboxSize" then assert(v.X>0 and v.Y>0 and v.Z>0) end
                checker[k]=v
                row[k]=checker[k]
            end)
            if not ok then table.insert(errors,class.."."..tostring(k)) end
        end
        checker:Destroy()
        rows[class]=row
    end
    if #errors>0 then error("Invalid avatar rules: "..table.concat(errors,", "),3) end
    return rows
end

local function collision(h,model,rule)
    local cache=state(h)
    local single=rule.CollisionMode==Enum.AvatarSettingsCollisionMode.SingleCollider
    local root=model:FindFirstChild("HumanoidRootPart")
    if single then assert(root and root:IsA("BasePart"),"Character has no root") end
    if cache.collider then
        bindCollision(cache.rig,h,nil)
        if cache.collider.Parent==cache.rig then cache.collider:Destroy() end
        cache.collider,cache.rig=nil,nil
    end
    if single then
        local detect=rule.TouchAndQueryDetectionMode==Enum.AvatarSettingsTouchAndQueryDetectionMode.UseCollider
        local part=Instance.new("Part")
        part.Name="CollisionPart"
        part.Size=rule.SingleColliderSize or Vector3.new(2,3,1)
        part.Transparency=1
        part.Massless=true
        part.CanTouch=detect
        part.CanQuery=detect
        set(part,"__AvatarCollider",true)
        local top,bottom=-math.huge,math.huge
        for _,bodyPart in model:GetChildren() do
            if bodyPart:IsA("BasePart") and h:GetBodyPartR15(bodyPart)~=Enum.BodyPartR15.Unknown then
                local cf=root.CFrame:ToObjectSpace(bodyPart.CFrame)
                local size=bodyPart.Size
                local half=(math.abs(cf.RightVector.Y)*size.X+math.abs(cf.UpVector.Y)*size.Y+math.abs(cf.LookVector.Y)*size.Z)/2
                top=math.max(top,cf.Position.Y+half)
                bottom=math.min(bottom,cf.Position.Y-half)
            end
        end
        local half=part.Size.Y/2
        part.CFrame=root.CFrame*CFrame.new(0,math.max(top-half,bottom+half),0)
        local weld=Instance.new("WeldConstraint",part)
        weld.Part0,weld.Part1=root,part
        part.Parent=model
        bindCollision(model,h,part,detect)
        cache.collider,cache.rig=part,model
    end
    set(h,"BodyPartsCollidableOnDeath",rule.BodyPartsCollidableOnDeath~=false)
    set(h,"UsesAvatarCollider",single)
end
function M.ApplyAvatarRulesAsync(h,config)
    assert(typeof(h)=="Instance" and h:IsA("Humanoid"),"Expected Humanoid")
    local rows=rulesTable(config)
    local model=h.Parent
    assert(model and model:IsA("Model"),"Expected a character")
    if h.RigType==Enum.HumanoidRigType.R6 then return end
    local d=h:GetAppliedDescription()
    local dirty=false
    local function change(k,v)
        if v and v>=0 and d[k]~=v then d[k]=v; dirty=true end
    end
    local bodyRules=rows.AvatarBodyRules or {}
    for _,slot in body do change(slot,bodyRules[slot.."Override"]) end
    if bodyRules.BuildMode==Enum.AvatarSettingsBuildMode.CustomBuild then
        for _,key in {"BodyType","Head","Width","Height","Proportion"} do
            local bound=bodyRules["CustomBuild"..(if key=="Proportion" then "Proportions" else key)]
            if bound then change(key.."Scale",math.clamp(d[key.."Scale"],bound.Min,bound.Max)) end
        end
    end
    local clothes=rows.AvatarClothingRules or {}
    if applyLayers(d,clothes) then dirty=true end
    change("Pants",clothes.ClassicPantsOverride)
    change("Shirt",clothes.ClassicShirtOverride)
    change("GraphicTShirt",clothes.ClassicTShirtOverride)
    for _,slot in {"Walk","Run","Idle","Climb","Fall","Jump","Swim","Mood"} do
        change(slot.."Animation",(rows.AvatarAnimationRules or {})[slot.."AnimationOverride"])
    end
    local slots={Head="Hat",Shoulder="Shoulders"}
    local replaced={}
    for _,slot in {"Back","Face","Front","Hair","Head","Neck","Shoulder","Waist"} do
        local value=(rows.AvatarAccessoryRules or {})[slot.."AccessoryOverride"]
        if value and value>=0 then
            replaced[if slot=="Head" then "Hat" else slot]=true
            d[(slots[slot] or slot).."Accessory"]=if value==0 then "" else tostring(value)
            dirty=true
        end
    end
    if next(replaced) then
        for _,child in d:GetChildren() do
            if child:IsA("AccessoryDescription") and replaced[child.AccessoryType.Name] then
                child:Destroy()
            end
        end
    end
    if dirty then
        local ok,problem=pcall(h.ApplyDescriptionAsync,h,d)
        d:Destroy()
        if not ok then error(problem,2) end
    else d:Destroy() end
    collision(h,model,rows.AvatarCollisionRules or {})
end
M.GetAvatarRules=M.GetAvatarRulesAsync
M.ConformToAvatarRules=M.ConformToAvatarRulesAsync
M.CheckApplyDefaultClothing=M.CheckApplyDefaultClothingAsync
return M
