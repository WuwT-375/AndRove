-- These helpers are private to the engine; never take a property name
-- from a caller for an engine write.
local fire, set, owned, internal = ...
local M = {}
local function is(obj,class)
    return typeof(obj)=="Instance" and obj:IsA(class)
end
function M.PGSIsEnabled() return true end

-- Directly constructed tweens have no goals. Use the same time source and
-- completion rules as TweenService even when no target is assigned.
local function tween(obj)
    local state=internal(obj)
    if not state.playback then
        local t=game:GetService("TweenService"):Create(obj.Instance,obj.TweenInfo,{})
        state.playback=t
        local done=t.Completed:Connect(function(status)
            if t.PlaybackState==status then set(obj,"PlaybackState",status) end
            fire(obj,"Completed",status)
        end)
        obj.Destroying:Connect(function() done:Disconnect(); t:Cancel() end)
    end
    return state.playback
end
for _,name in {"Play","Pause","Cancel"} do
    M[name]=function(obj)
        local t=tween(obj)
        t[name](t)
        set(obj,"PlaybackState",t.PlaybackState)
    end
end

function M.Sit(seat,h)
    assert(is(h,"Humanoid"),"Sit expects a Humanoid")
    if not owned(seat) or not owned(h) then
        error("Only the server may assign an occupant to a replicated seat",2)
    end
    if seat.Disabled or seat.Occupant or h.SeatPart or h.Health<=0 then return end
    local root=h.RootPart or (h.Parent and (h.Parent:FindFirstChild("HumanoidRootPart") or h.Parent:FindFirstChild("Torso")))
    if not is(root,"BasePart") then return end
    local weld=Instance.new("Weld")
    weld.Name="SeatWeld"
    weld.C0=CFrame.new(0,seat.Size.Y/2,0)
    weld.C1=CFrame.new(0,-root.Size.Y/2,0)
    weld.Part0,weld.Part1=seat,root
    weld.Parent=seat
    -- Parenting the weld synchronizes both references and emits Seated.
    local listeners={}
    local function disconnect()
        if not table.isfrozen(listeners) then
            table.freeze(listeners)
            for _,c in listeners do c:Disconnect() end
        end
    end
    local function originalWeld()
        return weld.Parent==seat and weld.Name=="SeatWeld" and weld.Part0==seat and weld.Part1==root
    end
    local function stillAssigned()
        return originalWeld() and seat.Occupant==h
    end
    table.insert(listeners,weld.Destroying:Connect(disconnect))
    table.insert(listeners,weld.Changed:Connect(function(key)
        if (key=="Parent" or key=="Name" or key=="Part0" or key=="Part1") and not stillAssigned() then disconnect() end
    end))
    table.insert(listeners,h.Destroying:Connect(function()
        if table.isfrozen(listeners) then return end
        disconnect()
        if originalWeld() and not seat.Occupant then weld:Destroy() end
    end))
end

local function label(d,l)
    assert(typeof(l)=="EnumItem" and l.EnumType==Enum.RigLabel and l~=Enum.RigLabel.Invalid
        and (l.Value>=30)==d:IsA("DigitsRigDescription"),"Invalid rig label")
    return l.Name
end
function M.GetR15JointLabels(d)
    local out=d:GetR15JointNames()
    for i,n in out do out[i]=Enum.RigLabel[n] end
    return out
end
function M.SetJoint(d,l,j)
    assert(j==nil or is(j,"Motor6D") or is(j,"Bone") or is(j,"AnimationConstraint"),"Expected a rig joint")
    if j then owned(j) end -- validate lifetime and world; replicated joints are valid too
    d[label(d,l)]=j
end
function M.GetJoint(d,l) return d[label(d,l)] end
function M.SetTposeAdjustment(d,l,cf) d[label(d,l).."TposeAdjustment"]=cf end

-- Fold static attachments into the socket offset. Stop at a parent bone
-- on the driving side so its animated transform is applied only once.
local function socket(a,driven,allowModel)
    local offset=CFrame.identity
    while a and is(a,"Attachment") do
        if is(a,"Bone") then
            if not driven then return a,offset end
            offset=a.CFrame*a.Transform*offset
        else
            offset=a.CFrame*offset
        end
        a=a.Parent
    end
    if a and (is(a,"BasePart") or (allowModel and is(a,"Model"))) then return a,offset end
end

function M.LoadFromModel(rig,model)
    assert(is(model,"Model"),"Expected Model")
    owned(model)
    local joints,parents,names,pre,post,transforms,labels={},{},{},{},{},{},{}
    local incoming={}
    local mapped
    for _,j in model:GetDescendants() do
        local a,b,c0,c1
        if is(j,"HumanoidRigDescription") or is(j,"DigitsRigDescription") then
            local digits=is(j,"DigitsRigDescription")
            mapped=mapped or {}
            for _,item in Enum.RigLabel:GetEnumItems() do
                if item~=Enum.RigLabel.Invalid and (item.Value>=30)==digits then
                    local joint=j[item.Name]
                    if joint and not mapped[joint] then mapped[joint]=item end
                end
            end
        elseif is(j,"Motor6D") then
            a,b,c0,c1=j.Part0,j.Part1,j.C0,j.C1
        elseif is(j,"Bone") then
            a,c0=socket(j.Parent,false,true)
            if a then
                b,c0,c1=j,c0*j.CFrame,CFrame.identity
            end
        elseif is(j,"AnimationConstraint") then
            a,c0=socket(j.Attachment0,false)
            b,c1=socket(j.Attachment1,true)
        end
        if a and b and (a==model or a:IsDescendantOf(model)) and b:IsDescendantOf(model) then
            if incoming[b] or #joints>=1024 then return false end
            local edge={joint=j,parent=a,child=b,pre=c0,post=c1:Inverse()}
            incoming[b]=edge
            table.insert(joints,edge)
        end
    end
    if #joints==0 then return false end
    local index={}
    local function visit(j)
        if not j then return 0 end
        if index[j] then return index[j] end
        index[j]=-1
        local p=visit(incoming[j.parent])
        if p<0 then return -1 end
        local i=#names+1
        names[i],parents[i],pre[i],post[i],transforms[i]=j.child.Name,p,j.pre,j.post,j.joint.Transform
        -- Indexing the enum directly can return a method instead of a label.
        local labelName=j.joint.Name:gsub(" ","")
        labels[i]=(mapped and mapped[j.joint]) or Enum.RigLabel:FromName(labelName) or Enum.RigLabel.Invalid
        index[j]=i
        return i
    end
    for _,j in joints do if visit(j)<0 then return false end end
    internal(rig).rig={GetNames=names,GetParents=parents,GetPreTransforms=pre,GetPostTransforms=post,GetTransforms=transforms,GetLabels=labels}
    return true
end
for _,name in {"GetNames","GetParents","GetPreTransforms","GetPostTransforms","GetTransforms","GetLabels"} do
    M[name]=function(d) local rig=internal(d).rig; return if rig then table.clone(rig[name]) else {} end
end

local defaults={
    GraphOutput={"Pose"},SpeedNode={"Pose"},MaskNode={"Pose"},
    OverNode={"Base","Over"},AddNode={"Base","Additive"},SubtractNode={"A","B"},
    OneShotNode={"Base","OneShot"},CompositeNode={"Base"},
}
function M.resetPins(node,previous)
    local s=internal(node)
    local old=if s.pins then s.pins.names else (previous and defaults[previous.Name]) or {}
    local kind=node.NodeType
    local names=defaults[kind.Name] or {}
    s.pins={kind=kind,names=names}
    if #old==#names then
        local same=true
        for i,name in names do
            if old[i]~=name then same=false; break end
        end
        if same then return end
    end
    fire(node,"InputPinsChanged")
end
local function pins(node)
    local s=internal(node)
    local kind=node.NodeType
    -- Clones share authored snapshots. Replace the entire snapshot on edit
    -- so a node type change cannot reset another node's ordered inputs.
    if not s.pins or s.pins.kind~=kind then
        s.pins={kind=kind,names=defaults[kind.Name] or {}}
    end
    return s.pins.names
end
function M.GetOrderedInputPinNames(node) return table.clone(pins(node)) end
function M.SetOrderedInputPinNames(node,list)
    assert(type(list)=="table","Expected an array of input pins")
    local count=0
    for key in next,list do
        assert(type(key)=="number" and key>=1 and key<=256 and key%1==0,"Invalid pin index")
        count+=1
    end
    local old=pins(node)
    local nextPins,seen={},{}
    local changed=count~=#old
    for i=1,count do
        local name=rawget(list,i)
        assert(type(name)=="string" and #name>0 and #name<=128 and not seen[name],"Invalid or duplicate pin name")
        nextPins[i],seen[name]=name,true
        changed=changed or old[i]~=name
    end
    if changed then
        internal(node).pins={kind=node.NodeType,names=nextPins}
        fire(node,"InputPinsChanged")
    end
end
function M.AddInputPin(node,pin)
    assert(type(pin)=="string","Expected a pin name")
    local list=M.GetOrderedInputPinNames(node)
    table.insert(list,pin)
    M.SetOrderedInputPinNames(node,list)
end
function M.RemoveInputPin(node,pin)
    assert(type(pin)=="string","Expected a pin name")
    local list=M.GetOrderedInputPinNames(node)
    local at=table.find(list,pin)
    if at then table.remove(list,at); M.SetOrderedInputPinNames(node,list) end
end

local function dictionary(input)
    local data,bytes={},0
    for k,v in next,input do
        assert(type(k)=="string" and #k>0 and (type(v)=="number" or type(v)=="boolean" or type(v)=="string"),"Invalid metadata entry")
        if type(v)=="number" then assert(math.abs(v)<math.huge,"Expected finite metadata number") end
        bytes+=#k+#tostring(v)
        assert(bytes<=16384,"Metadata too large")
        data[k]=v
    end
    return data
end
function M.GetMetadata(o) return table.clone(internal(o).metadata or {}) end
function M.SetMetadata(o,data) internal(o).metadata=dictionary(data) end
function M.SetExperimentalFeatures(o,data)
    local flags=dictionary(data)
    for _,flag in flags do assert(type(flag)=="boolean","Expected boolean feature flag") end
    internal(o).features=flags
end
function M.SetUserIdAccessList(o,list)
    local out,seen={},{}
    assert(#list<=1000,"Access list too large")
    for i=1,#list do
        local id=rawget(list,i)
        assert(type(id)=="number" and id%1==0 and math.abs(id)<2^53,"Invalid user id")
        if not seen[id] then table.insert(out,id); seen[id]=true end
    end
    internal(o).ids=out
end
function M.GetUserIdAccessList(o) return table.clone(internal(o).ids or {}) end

function M.SetPrimaryPart(folder,p)
    assert(p==nil or (is(p,"BasePart") and p:IsDescendantOf(folder)),"Expected a part in the generated folder")
    internal(folder).primary=p
end
return M
