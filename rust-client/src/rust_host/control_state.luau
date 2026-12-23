local fire, _, _, state = ...
local M={}
local function finite(x)
    return type(x)=="number" and math.abs(x)<math.huge
end
local function schema(o)
    local data=state(o)
    if not data.fields then
        data.fields={}
        data.count=0
        data.bits=0
        data.current={}
        data.previous={}
        data.observed={}
    end
    return data
end
local function validate(f,v)
    local t=f.kind
    if t=="Instance" then
        assert(v==nil or typeof(v)=="Instance","Expected an Instance")
    elseif t=="int" or t=="number" then
        assert(finite(v),"Expected a finite number")
        v=math.clamp(if t=="int" then math.round(v) else v,f.lo,f.hi)
    elseif t=="Vector3" or t=="Vector2" then
        assert(typeof(v)==t and finite(v.Magnitude),"Expected a finite "..t)
        if v.Magnitude>0 and (f.unit or v.Magnitude>f.hi) then v=v.Unit*f.hi end
    else
        assert(typeof(v)==t,"Expected "..t)
        if t=="CFrame" then
            for _,x in {v:GetComponents()} do assert(finite(x),"Expected finite CFrame") end
        end
    end
    return v
end
local function add(o,name,f,value,bits)
    local data=schema(o)
    assert(#name>0 and #name<=128 and not data.fields[name],"Invalid or duplicate field")
    assert(data.count<256,"ControlState has too many fields")
    value=validate(f,value)
    data.fields[name]=f
    data.current[name],data.previous[name],data.observed[name]=value,value,value
    data.count+=1
    data.bits+=bits
end
function M.AddBoolField(o,name,v) add(o,name,{kind="boolean"},v or false,1) end
function M.AddCFrameField(o,name,v) add(o,name,{kind="CFrame"},v or CFrame.identity,144) end
function M.AddInstanceField(o,name) add(o,name,{kind="Instance"},nil,64) end
local function numeric(o,name,kind,v,lo,hi)
    assert(finite(lo) and finite(hi) and lo<=hi and finite(hi-lo),"Invalid range")
    if kind=="int" then assert(lo%1==0 and hi%1==0,"Expected integral bounds") end
    local bits=if kind=="int" then math.max(1,math.ceil(math.log(hi-lo+1,2))) else 32
    add(o,name,{kind=kind,lo=lo,hi=hi},v or 0,bits)
end
function M.AddIntField(o,name,v,lo,hi) numeric(o,name,"int",v,lo or 0,hi or 255) end
function M.AddNumberField(o,name,v,lo,hi) numeric(o,name,"number",v,lo or 0,hi or 1) end
function M.AddUnitVector3Field(o,name,v)
    add(o,name,{kind="Vector3",unit=true,hi=1},v or Vector3.zero,32)
end
function M.AddVector2Field(o,name,v,max)
    assert(max==nil or (finite(max) and max>0),"Invalid max magnitude")
    add(o,name,{kind="Vector2",hi=max or 1},v or Vector2.zero,64)
end
function M.AddVector3Field(o,name,v,max)
    assert(max==nil or (finite(max) and max>0),"Invalid max magnitude")
    add(o,name,{kind="Vector3",hi=max or 100},v or Vector3.zero,96)
end
function M.HasField(o,k) return schema(o).fields[k]~=nil end
function M.GetReplicationWeight(o)
    -- Estimated payload bytes, excluding the packet envelope.
    return math.ceil(schema(o).bits/8)
end
local function view(data,ref)
    if ref==Enum.StateReferenceFrame.PreviousState then return data.previous end
    if ref==Enum.StateReferenceFrame.LastObservedState then return data.observed end
    return data.current
end
function M.GetState(o,ref)
    local data=schema(o)
    local result=table.clone(view(data,ref))
    if not ref or ref==Enum.StateReferenceFrame.CurrentState then data.observed=table.clone(result) end
    return result
end
function M.GetChangedState(o,prev,after)
    local data=schema(o)
    local a,b=view(data,prev or Enum.StateReferenceFrame.PreviousState),view(data,after)
    local changed={}
    for k in data.fields do if a[k]~=b[k] then changed[k]=b[k] end end
    return changed
end
local function commit(o,data,nextState)
    data.previous,data.current=data.current,nextState
    fire(o,"OnStateChanged")
end
function M.SetField(o,k,v)
    local data=schema(o)
    local value=validate(assert(data.fields[k],"Unknown field"),v)
    if value==data.current[k] then return end
    local nextState=table.clone(data.current)
    nextState[k]=value
    commit(o,data,nextState)
end
function M.UpdateFields(o,values)
    local data=schema(o)
    local nextState
    for k,v in next,values do
        local value=validate(assert(data.fields[k],"Unknown field"),v)
        if value~=data.current[k] then
            nextState=nextState or table.clone(data.current)
            nextState[k]=value
        end
    end
    if nextState then commit(o,data,nextState) end
end

function M.RegisterChatCallback(o,kind,f)
    assert(type(f)=="function","Expected chat callback")
    state(o)[kind.Name]=f
end
function M.InvokeChatCallback(o,kind,...)
    local f=state(o)[kind.Name]
    if f then return f(...) end
end
function M.GetTouchpadMode(o,pad)
    return state(o)[pad.Name] or Enum.VRTouchpadMode.Touch
end
function M.SetTouchpadMode(o,pad,mode)
    if M.GetTouchpadMode(o,pad)~=mode then
        state(o)[pad.Name]=mode
        fire(o,"TouchpadModeChanged",pad,mode)
    end
end
function M.RequestNavigation(o,cf,source)
    fire(o,"NavigationRequested",cf,source)
end
return M
