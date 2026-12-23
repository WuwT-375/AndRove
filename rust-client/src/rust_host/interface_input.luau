local fire,set,owned,state,object,read,_,_,_,callbacks,_,newTouch=...
local M={}
local bindings,pressed={},{}
local function code(k)
    assert(typeof(k)=="EnumItem" and k.EnumType==Enum.KeyCode,"Expected KeyCode")
    return k.Name
end
local function device(t)
    assert(t==Enum.UserInputType.Keyboard or t.Name:match("^Gamepad[1-8]$"),"Invalid activation device")
    return t.Name
end
function M.BindActivate(_,t,...)
    local name,keys=device(t),{}
    for _,k in {...} do keys[code(k)]=true end
    assert(next(keys),"Expected a KeyCode")
    bindings[name]=bindings[name] or {}
    for k in keys do bindings[name][k]=true end
end
function M.UnbindActivate(_,t,k)
    local name=device(t)
    if not k or k==Enum.KeyCode.None then bindings[name]=nil
    elseif bindings[name] then bindings[name][code(k)]=nil end
end
function M.activate(kind,key,phase,ready)
    local tag=kind.."/"..key
    if phase~="Begin" then
        local active=pressed[tag]
        pressed[tag]=nil
        if active and active.Parent then active:Deactivate() end
        return
    end
    if not ready or not bindings[kind] or not bindings[kind][key] or pressed[tag] then return end
    local player=game:GetService("Players").LocalPlayer
    local avatar=player and player.Character
    local tool=avatar and avatar:FindFirstChildOfClass("Tool")
    if tool and owned(tool) and tool.Enabled and not tool.ManualActivationOnly then
        pressed[tag]=tool
        tool:Activate()
    end
end
local function hits(pos)
    local player=game:GetService("Players").LocalPlayer
    local root=player and player:FindFirstChildOfClass("PlayerGui")
    if not root then return {} end
    return root:GetGuiObjectsAtPosition(pos.X,pos.Y)
end
local function pick(pos)
    for _,item in hits(pos) do
        local detector=item:FindFirstChildOfClass("UIDragDetector")
        if detector and detector.Enabled then return detector,item end
        if item.Active then break end
    end
end
local drag
local function axis(u,n)
    return u.Offset+u.Scale*n
end
local function convert(delta,extent,scaled)
    if scaled then return UDim2.fromScale(delta.X/math.max(extent.X,1),delta.Y/math.max(extent.Y,1)) end
    return UDim2.fromOffset(delta.X,delta.Y)
end
local function angle(p)
    return math.deg(math.atan2(p.Y,p.X))
end
local function move(s,pos)
    local d,item=s.detector,s.item
    local style,response=d.DragStyle.Name,d.ResponseStyle.Name
    local relative=d.DragRelativity==Enum.UIDragDetectorDragRelativity.Relative
    local parent=item.Parent
    if not parent then return end
    local frame=parent
    if d.DragSpace==Enum.UIDragDetectorDragSpace.Reference and d.ReferenceUIInstance then frame=d.ReferenceUIInstance
    elseif d.DragSpace==Enum.UIDragDetectorDragSpace.LayerCollector then frame=item:FindFirstAncestorWhichIsA("LayerCollector") or parent end
    local extent=frame.AbsoluteSize
    local scaled=response=="Scale" or response=="CustomScale"
    local delta=pos-s.start
    local rotation=0
    if style=="TranslateLine" then
        local dir=d.DragAxis
        delta=if dir.Magnitude>0 then dir.Unit*dir.Unit:Dot(delta) else Vector2.zero
    elseif style=="Rotate" then
        local center=item.AbsolutePosition+item.AbsoluteSize/2
        rotation=(angle(pos-center)-angle(s.start-center)+180)%360-180
        delta=Vector2.zero
    end
    local proposed=convert(delta,extent,scaled)
    if not relative then proposed+=s.position;rotation+=s.rotation end
    if style=="Scriptable" then
        proposed,rotation=callbacks(d,true,pos)
        if not proposed then return end
    end
    local rel,space
    proposed,rotation,rel,space=callbacks(d,false,proposed,rotation)
    assert(typeof(proposed)=="UDim2" and type(rotation)=="number" and math.abs(rotation)<math.huge,"Invalid drag response")
    if rel then relative=rel==Enum.UIDragDetectorDragRelativity.Relative end
    if relative then proposed+=s.position;rotation+=s.rotation end
    if d.MaxDragAngle>d.MinDragAngle then rotation=math.clamp(rotation,d.MinDragAngle,d.MaxDragAngle) end
    local lo,hi=d.MinDragTranslation,d.MaxDragTranslation
    local base=parent.AbsoluteSize
    local function clamp(val,a,b,n)
        local low,high=axis(a,n),axis(b,n)
        if high<=low then return val end
        return UDim.new(val.Scale,math.clamp(axis(val,n),low,high)-val.Scale*n)
    end
    if lo~=hi then
        proposed=UDim2.new(clamp(proposed.X,lo.X,hi.X,base.X),clamp(proposed.Y,lo.Y,hi.Y,base.Y))
    end
    d.DragUDim2,d.DragRotation=proposed-s.position,rotation-s.rotation
    if response=="Offset" or response=="Scale" then item.Position,item.Rotation=proposed,rotation end
end

function M.pointer(kind,phase,id,x,y)
    local pos=if x and y then Vector2.new(x,y) else (drag and drag.last or Vector2.zero)
    if not drag then
        if phase~="Begin" or (kind~="Touch" and kind~="MouseButton1") then return end
        local d,item=pick(pos)
        if d then
            drag={detector=d,item=item,kind=kind,id=id,start=pos,last=pos,position=item.Position,rotation=item.Rotation}
            fire(d,"DragStart",pos)
        end
        return
    end
    local d=drag.detector
    if d.Parent~=drag.item or not d.Enabled then drag=nil;return end
    if kind~="Focus" then
        if drag.kind=="Touch" and (kind~="Touch" or id~=drag.id) then return end
        if drag.kind=="MouseButton1" and kind~="MouseButton1" and kind~="MouseMovement" then return end
    end
    if phase=="End" or phase=="Cancel" then
        drag=nil
        fire(d,"DragEnd",pos)
    elseif phase=="Change" then
        drag.last=pos
        move(drag,pos)
        fire(d,"DragContinue",pos)
    end
end

-- VirtualInput is optional. The fixture-only adapter is restricted to a
-- locally authored ScreenGui, never CoreGui, the OS, or a network session.
function M.CreateVirtualInput()
    local target=read("virtualInputRoot")
    if typeof(target)~="Instance" or not target:IsA("ScreenGui") or not owned(target) then return nil end
    local data={ClassName="VirtualInput"}
    local result,pos,down=nil,Vector2.zero,{}
    local function check(self)
        assert(self==result and read("virtualInputRoot")==target and owned(target)
            and target.Enabled and target:IsDescendantOf(game:GetService("Players").LocalPlayer.PlayerGui),"Target unavailable")
    end
    local function hit(at)
        assert(typeof(at)=="Vector2","Expected Vector2")
        for _,item in target:GetGuiObjectsAtPosition(at.X,at.Y) do
            if owned(item) and item:IsDescendantOf(target) and item.Interactable then return item end
        end
    end
    function data.IsA(self,class) return self==result and (class=="Object" or class=="VirtualInput") end
    function data.SendMousePosition(self,at)
        check(self)
        local item=hit(at)
        pos=at
        if item then fire(item,"MouseMoved",at.X,at.Y) end
    end
    function data.SendMouseDelta(self,delta) data.SendMousePosition(self,pos+delta) end
    local touches,active={},0
    function data.SendTouch(self,id,phase,at)
        check(self)
        assert(type(id)=="number" and id%1==0 and id>=-2147483648 and id<=2147483647,"Expected touch id")
        local states=Enum.UserInputState
        assert(phase==states.Begin or phase==states.Change or phase==states.End or phase==states.Cancel,"Invalid touch state")
        assert(typeof(at)=="Vector2" and math.abs(at.X)<math.huge and math.abs(at.Y)<math.huge,"Expected finite Vector2")
        local touch=touches[id]
        if phase==states.Begin then
            assert(not touch and active<32,"Duplicate touch or too many touches")
            local item=hit(at)
            touch={item=item,last=at}
            if item then
                local input=newTouch()
                set(input,"UserInputType",Enum.UserInputType.Touch)
                set(input,"KeyCode",Enum.KeyCode.None)
                touch.input=input
            end
            touches[id]=touch
            active+=1
        else
            assert(touch,"Touch has not begun")
        end
        local finish=phase==states.End or phase==states.Cancel
        if finish then touches[id]=nil; active-=1 end
        local item,input=touch.item,touch.input
        if not item or not owned(item) or not item:IsDescendantOf(target) then return end
        local delta=at-touch.last
        touch.last=at
        set(input,"Position",Vector3.new(at.X,at.Y,0))
        set(input,"Delta",Vector3.new(delta.X,delta.Y,0))
        set(input,"UserInputState",phase)
        fire(item,if finish then "InputEnded" elseif phase==states.Begin then "InputBegan" else "InputChanged",input)
        if phase==states.End and item:IsA("GuiButton") and item.Active and hit(at)==item then
            fire(item,"Activated",input,1)
        end
    end
    function data.SendMouseButton(self,at,button,isDown,count)
        check(self)
        assert(button==Enum.UserInputType.MouseButton1 or button==Enum.UserInputType.MouseButton2,"Expected mouse button")
        local name=button.Name
        local item=hit(at)
        pos=at
        if isDown then down[name]=item end
        if item and item:IsA("GuiButton") then
            fire(item,name..(if isDown then "Down" else "Up"),at.X,at.Y)
            if not isDown and down[name]==item and item.Active then
                fire(item,name.."Click")
                if name=="MouseButton1" then fire(item,"Activated",nil,count or 1) end
            end
        end
        if not isDown then down[name]=nil end
    end
    function data.SendPointerAction(self,at,action)
        check(self)
        local item=hit(at)
        if item and item:IsA("ScrollingFrame") and action.Wheel then item.CanvasPosition-=action.Wheel end
    end
    function data.SendTextInput(self,text)
        check(self)
        local box=game:GetService("UserInputService"):GetFocusedTextBox()
        assert(box and owned(box) and box:IsDescendantOf(target) and box.TextEditable,"Expected an editable local TextBox")
        box.Text..=text
    end
    function data.SendKey(self,isDown,k,repeated)
        check(self)
        code(k)
        local item=game:GetService("GuiService").SelectedObject
        if not item or not owned(item) or not item:IsDescendantOf(target) then return end
        if k==Enum.KeyCode.Return or k==Enum.KeyCode.Space then
            if isDown then down[k]=item
            elseif down[k]==item and item:IsA("GuiButton") and item.Active then
                down[k]=nil
                fire(item,"Activated",nil,1)
            end
        end
    end
    result=object(data)
    return result
end
return M
