-- Pure geometry for one captured pointer. Cursor rays and custom style
-- results are world-space; DragFrame and the constraint chain are relative.
local M = {}
local function plane(ray, point, normal)
    local denom = normal:Dot(ray.Direction)
    if math.abs(denom) < 1e-6 then return nil end
    local distance = normal:Dot(point - ray.Origin) / denom
    return if distance >= 0 then ray.Origin + ray.Direction * distance else nil
end
local function line(ray, point, axis)
    local dot = ray.Direction:Dot(axis)
    if math.abs(dot) >= 0.999999 then return nil end
    local v = ray.Origin - point
    return (v:Dot(axis) - dot * v:Dot(ray.Direction)) / (1 - dot * dot)
end
local function reference(s)
    return if s.dd.ReferenceInstance then s.dd:GetReferenceFrame() else s.pivot
end
function M.start(dd, ray, view, hit, switch)
    local s = { dd=dd, pivot=dd.Parent:GetPivot(), ray=ray, view=view, hit=hit, switch=switch }
    local ref = reference(s)
    s.axis = ref:VectorToWorldSpace(dd.Axis).Unit
    s.initial = ref:ToObjectSpace(s.pivot)
    dd.DragFrame = s.initial
    return s
end

function M.restart(s,ray,view,switch)
    local attached=s.dd.Parent:GetPivot()*s.pivot:ToObjectSpace(s.hit)
    -- Rebase against the current cursor, even when a constraint or custom
    -- response left the original grab point far from it.
    local projected=plane(ray,attached.Position,view.LookVector)
    local hit=if projected then CFrame.new(projected)*attached.Rotation else attached
    return M.start(s.dd,ray,view,hit,switch)
end

function M.propose(s, ray, view, switch, styleFn)
    local dd, p, axis = s.dd, s.pivot, s.axis
    local ref = reference(s)
    local mode = dd.DragStyle.Name
    local proposed
    if mode == "Scriptable" then
        if not styleFn then return nil end
        proposed = styleFn(ray)
        if proposed == nil then return nil end
        assert(typeof(proposed) == "CFrame", "drag style must return a CFrame or nil")
    elseif mode == "RotateAxis" then
        local a = plane(s.ray, p.Position, axis)
        local b = plane(ray, p.Position, axis)
        if not a or not b then return nil end
        a, b = a - p.Position, b - p.Position
        if a.Magnitude < 1e-6 or b.Magnitude < 1e-6 then return nil end
        local angle = math.atan2(axis:Dot(a:Cross(b)), a:Dot(b))
        if dd.MaxDragAngle > dd.MinDragAngle then
            angle = math.clamp(angle, math.rad(dd.MinDragAngle), math.rad(dd.MaxDragAngle))
        end
        proposed = CFrame.new(p.Position) * CFrame.fromAxisAngle(axis, angle) * p.Rotation
    elseif mode == "RotateTrackball" then
        local a = s.hit.Position - p.Position
        local b = plane(ray, s.hit.Position, s.view.LookVector)
        if not b or a.Magnitude < 1e-6 then return nil end
        b = b - p.Position
        local normal = a:Cross(b)
        if normal.Magnitude < 1e-6 then return nil end
        local angle = math.atan2(normal.Magnitude, a:Dot(b)) * dd.TrackballRollFactor
        proposed = CFrame.new(p.Position) * CFrame.fromAxisAngle(normal.Unit, angle) * p.Rotation
    elseif mode == "TranslateLine" or mode == "TranslateLineOrPlane" and not switch
        or mode == "TranslatePlaneOrLine" and switch then
        local a = line(s.ray, s.hit.Position, axis)
        local b = line(ray, s.hit.Position, axis)
        if not a or not b then return nil end
        proposed = p + axis * (b-a)
    else
        local normal = if mode == "TranslateViewPlane" or mode == "BestForDevice" then s.view.LookVector else axis
        local hit = plane(ray, s.hit.Position, normal)
        if not hit then return nil end
        proposed = p + (hit - s.hit.Position)
    end
    local frame = ref:ToObjectSpace(proposed)
    local lo, hi = dd.MinDragTranslation, dd.MaxDragTranslation
    local pos = frame.Position
    local function clamp(v, low, high)
        return if low < high then math.clamp(v, low, high) else v
    end
    return CFrame.new(clamp(pos.X, lo.X, hi.X), clamp(pos.Y, lo.Y, hi.Y), clamp(pos.Z, lo.Z, hi.Z)) * frame.Rotation
end

function M.apply(s, frame, dt)
    local dd = s.dd
    local target = dd.Parent
    if not target or not dd.Enabled or not dd.RunLocally then return end
    assert(typeof(frame) == "CFrame", "drag constraint must return a CFrame")
    for _, n in {frame:GetComponents()} do
        assert(math.abs(n) < math.huge, "drag result must be finite")
    end
    local desired = reference(s) * frame
    if not dt then dd.DragFrame = frame end
    if dd.ResponseStyle.Name == "Custom" then return end
    local part = if target:IsA("BasePart") then target else target.PrimaryPart
    if dd.ResponseStyle.Name == "Physical" and part and not part.Anchored then
        if not dt then return end
        local gain = math.clamp(dd.Responsiveness, 0, 200)
        local mass = math.max(part.AssemblyMass, 1e-5)
        local function limit(delta, cap)
            return if delta.Magnitude > cap then delta.Unit * cap else delta
        end
        local current = target:GetPivot()
        local velocity = (desired.Position-current.Position)*gain
        local spin, angle = (desired.Rotation * current.Rotation:Inverse()):ToAxisAngle()
        local v, w = part.AssemblyLinearVelocity, part.AssemblyAngularVelocity
        part.AssemblyLinearVelocity = v + limit(velocity-v, math.max(0,dd.MaxForce)*dt/mass)
        part.AssemblyAngularVelocity = w + limit(spin*angle*gain-w, math.max(0,dd.MaxTorque)*dt/mass)
    elseif not dt or target:GetPivot()~=desired then
        target:PivotTo(desired)
    end
end
function M.hold(s, dt)
    if s.dd.ResponseStyle.Name == "Physical" then M.apply(s, s.dd.DragFrame, dt) end
end
return M
