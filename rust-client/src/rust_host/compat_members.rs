//! Roblox members Rove was missing, found by probing every class against
//! Roblox's API dump in live games and ranking by use in real game scripts.
//! Behaviour that composes existing APIs (GuiObject tweens, Team:GetPlayers)
//! is written in Luau over those APIs; client-side constants are defaults.
use super::world::{self, WorldRef};
use mlua::{Function, Lua, MultiValue, Table, Value};
use serde_json::{json, Value as Json};

const COMPAT_KEY: &str = "__rove_compat_members";

const COMPAT_LUAU: &str = r#"
local M = {}
local active = setmetatable({}, { __mode = "k" })

-- GuiObject:TweenPosition/TweenSize/TweenSizeAndPosition (Roblox defaults:
-- Out, Quad, 1 s, no override). Returns whether the tween will play; a
-- running tween blocks a new one unless override is true. The callback gets
-- Enum.TweenStatus.Completed or Canceled.
local function guiTween(obj, goal, direction, style, time, override, callback)
    local running = active[obj]
    if running then
        if not override then
            return false
        end
        running:Cancel()
    end
    -- Like Roblox, the enum arguments may also be item names or values.
    local function item(enum, value, default)
        if value == nil then
            return default
        end
        if typeof(value) == "EnumItem" then
            return value
        end
        for _, candidate in enum:GetEnumItems() do
            if candidate.Name == value or candidate.Value == value then
                return candidate
            end
        end
        error("Unable to cast value to " .. tostring(enum), 0)
    end
    local info = TweenInfo.new(
        tonumber(time) or 1,
        item(Enum.EasingStyle, style, Enum.EasingStyle.Quad),
        item(Enum.EasingDirection, direction, Enum.EasingDirection.Out)
    )
    local tween = game:GetService("TweenService"):Create(obj, info, goal)
    active[obj] = tween
    tween.Completed:Connect(function(state)
        if active[obj] == tween then
            active[obj] = nil
        end
        if callback then
            task.spawn(callback, state == Enum.PlaybackState.Completed and Enum.TweenStatus.Completed or Enum.TweenStatus.Canceled)
        end
    end)
    tween:Play()
    return true
end

function M.TweenPosition(obj, position, direction, style, time, override, callback)
    return guiTween(obj, { Position = position }, direction, style, time, override, callback)
end
function M.TweenSize(obj, size, direction, style, time, override, callback)
    return guiTween(obj, { Size = size }, direction, style, time, override, callback)
end
function M.TweenSizeAndPosition(obj, size, position, direction, style, time, override, callback)
    return guiTween(obj, { Size = size, Position = position }, direction, style, time, override, callback)
end

function M.TeamGetPlayers(team)
    local out = {}
    local ok, players = pcall(game.FindService, game, "Players")
    if not ok or not players then
        return out
    end
    for _, player in players:GetPlayers() do
        if player.Team == team then
            table.insert(out, player)
        end
    end
    return out
end

function M.Remove(inst)
    inst.Parent = nil
end

-- No VR headset: head tracking is off and the user CFrame is identity.
function M.GetUserCFrame()
    return CFrame.identity
end
function M.GetUserCFrameEnabled()
    return false
end
function M.Nothing() end

-- Player:GetCameraState(): the camera the player's input is relative to.
function M.GetCameraState(player)
    local camera = workspace.CurrentCamera
    if not camera then
        return { CFrame = CFrame.identity, Focus = CFrame.identity, FieldOfView = 70, ViewportSize = Vector2.new(1920, 1080) }
    end
    return {
        CFrame = camera.CFrame,
        Focus = camera.Focus,
        FieldOfView = camera.FieldOfView,
        ViewportSize = camera.ViewportSize,
    }
end

-- Path2D, following Roblox's implementation (RobloxPlayer, Path2D methods).
-- Control points live here, keyed by instance id: Roblox keeps them off the
-- property list, reachable only through these methods.
local paths = {}
M.paths = paths
local MAX_POINTS = 100 -- Path2D:GetMaxControlPoints()

local empty = table.freeze({})
local function points(id)
    return paths[id] or empty
end

local function checkPoint(point)
    if typeof(point) ~= "Path2DControlPoint" then
        error("Variant cast failed", 0)
    end
    return point
end

local function checkIndex(method, index, last)
    index = tonumber(index) or 0
    index = index >= 0 and math.floor(index) or math.ceil(index)
    if index < 1 or index > last then
        error(string.format("Path2D:%s() at index %d access out of bounds", method, index), 0)
    end
    return index
end

-- The parent a Path2D draws in: a GuiBase2d, else "invalid parent".
local function drawingParent(path)
    local parent = path.Parent
    if parent == nil or not parent:IsA("GuiBase2d") then
        error("Attempting to use Path2D with invalid parent", 0)
    end
    return parent
end

function M.Path2DSetControlPoints(id, list)
    if type(list) ~= "table" then
        error("Unable to cast " .. typeof(list) .. " to Array", 0)
    end
    local copy = {}
    for i, point in ipairs(list) do
        if i > MAX_POINTS then
            break
        end
        copy[i] = checkPoint(point)
    end
    paths[id] = if #copy > 0 then copy else nil
    if #list > MAX_POINTS then
        error(string.format("Path2D:SetControlPoints() only supports %d control points.", MAX_POINTS), 0)
    end
end
function M.Path2DGetControlPoint(id, index)
    local list = points(id)
    return list[checkIndex("GetControlPoint", index, #list)]
end
function M.Path2DInsertControlPoint(path, id, index, point)
    local list = points(id)
    index = checkIndex("InsertControlPoint", index, #list + 1)
    if #list >= MAX_POINTS then
        error(string.format("Path2D:InsertControlPoint() only supports %d control points.", MAX_POINTS), 0)
    end
    checkPoint(point)
    drawingParent(path)
    if list == empty then
        list = {}
        paths[id] = list
    end
    table.insert(list, index, point)
end
function M.Path2DRemoveControlPoint(id, index)
    local list = points(id)
    table.remove(list, checkIndex("RemoveControlPoint", index, #list))
    if #list == 0 then paths[id] = nil end
end
function M.Path2DUpdateControlPoint(path, id, index, point)
    local list = points(id)
    index = checkIndex("UpdateControlPoint", index, #list)
    checkPoint(point)
    drawingParent(path)
    list[index] = point
end

-- Geometry. Points resolve against the parent's absolute rectangle
-- (position + scale * size + offset; tangents relative). Between two points
-- a segment is a cubic Bezier when the first point's RightTangent and the
-- second's LeftTangent are both non-zero, a quadratic one (the non-zero
-- handle as control point) when one is, else a line. A closed path with at
-- least three points adds the segment back to the first point. Segments are
-- kept as polynomials p(t) = c0 + c1 t + c2 t^2 + c3 t^3.
local function parentRect(path)
    local parent = drawingParent(path)
    local ok, position, size = pcall(function()
        return parent.AbsolutePosition, parent.AbsoluteSize
    end)
    if not ok or typeof(position) ~= "Vector2" or typeof(size) ~= "Vector2" then
        return 0, 0, 0, 0
    end
    return position.X, position.Y, size.X, size.Y
end

-- All geometry is float32 like Roblox's (checked value for value against a
-- live Roblox server: GetLength, positions, tangents and the arc-length
-- variants all match to the bit). f32() rounds after every operation.
local function f32(x)
    return (string.unpack("<f", string.pack("<f", x)))
end
local function v2add(a, b) return { f32(a[1] + b[1]), f32(a[2] + b[2]) } end
local function v2sub(a, b) return { f32(a[1] - b[1]), f32(a[2] - b[2]) } end
local function v2mul(a, k) return { f32(a[1] * k), f32(a[2] * k) } end
local function v2len(a) return f32(math.sqrt(f32(f32(a[1] * a[1]) + f32(a[2] * a[2])))) end
local ZERO = { 0, 0 }

local function resolve(udim, w, h)
    return { f32(f32(udim.X.Scale * w) + udim.X.Offset), f32(f32(udim.Y.Scale * h) + udim.Y.Offset) }
end

local function buildSegments(path, id)
    local px, py, w, h = parentRect(path)
    px, py, w, h = f32(px), f32(py), f32(w), f32(h)
    local list = points(id)
    local abs = {}
    for i, point in ipairs(list) do
        local pos = resolve(point.Position, w, h)
        abs[i] = {
            p = { f32(px + pos[1]), f32(py + pos[2]) },
            l = resolve(point.LeftTangent, w, h),
            r = resolve(point.RightTangent, w, h),
        }
    end
    if path.Closed and #abs >= 3 then
        abs[#abs + 1] = abs[1]
    end
    local segs = {}
    for i = 1, #abs - 1 do
        local a, b = abs[i], abs[i + 1]
        local p0, p3, out, inn = a.p, b.p, a.r, b.l
        local hasOut = out[1] ~= 0 or out[2] ~= 0
        local hasIn = inn[1] ~= 0 or inn[2] ~= 0
        local seg
        if hasOut and hasIn then
            local x1, x2 = v2add(p0, out), v2add(p3, inn)
            seg = {
                curve = true, kind = 2, p0 = p0,
                A = v2mul(v2sub(x1, p0), 3),
                B = v2add(v2mul(v2add(p0, x2), 3), v2mul(x1, -6)),
                C = v2sub(v2add(v2mul(v2sub(x1, x2), 3), p3), p0),
            }
        elseif hasOut then
            local c = v2add(out, p0)
            local d = v2sub(c, p0)
            seg = { curve = true, kind = 1, p0 = p0, A = v2add(d, d), B = v2add(v2sub(p0, v2add(c, c)), p3), C = ZERO }
        elseif hasIn then
            local c = v2add(inn, p3)
            local d = v2sub(c, p0)
            seg = { curve = true, kind = 1, p0 = p0, A = v2add(d, d), B = v2add(p3, v2sub(p0, v2add(c, c))), C = ZERO }
        else
            seg = { curve = false, kind = 0, p0 = p0, A = p3 }
        end
        segs[i] = seg
    end
    return segs, list
end

-- P(t) - p0 = ((C t + B) t + A) t
local function evalRel(seg, t)
    return v2mul(v2add(seg.A, v2mul(v2add(v2mul(seg.C, t), seg.B), t)), t)
end
local function evaluate(seg, t)
    local v = seg.curve and v2add(seg.A, v2mul(v2add(v2mul(seg.C, t), seg.B), t)) or v2sub(seg.A, seg.p0)
    return v2add(seg.p0, v2mul(v, t))
end
-- P'(t) = A + (2B + 3C t) t
local function derivative(seg, t)
    if seg.curve then
        return v2add(seg.A, v2mul(v2add(v2add(seg.B, seg.B), v2mul(seg.C, f32(t * 3))), t))
    end
    return v2sub(seg.A, seg.p0)
end

-- Arc length: split an interval while its two half chords exceed its chord
-- by more than 1e-5 (points relative to the segment start).
local function adaptive(seg, t0, t1, st, en, chord, depth)
    local tm = f32(f32(t0 + t1) * 0.5)
    local m = evalRel(seg, tm)
    local left, right = v2len(v2sub(m, st)), v2len(v2sub(en, m))
    local sum = f32(left + right)
    -- The tolerance is a double literal: the comparison is in double.
    if depth < 40 and chord + 0.00001 < sum then
        return f32(adaptive(seg, t0, tm, st, m, left, depth + 1) + adaptive(seg, tm, t1, m, en, right, depth + 1))
    end
    return sum
end

local function segmentLength(seg)
    if not seg.curve then
        return v2len(v2sub(seg.A, seg.p0))
    end
    local e = evalRel(seg, 1)
    return adaptive(seg, 0, 1, ZERO, e, v2len(e), 0)
end

local function locate(segs, t)
    local n = #segs
    local scaled = f32(t * n)
    local index = math.floor(math.clamp(scaled, 0, n - 1))
    return segs[index + 1], f32(scaled - index)
end

-- t along the arc length -> (segment, local parameter): the remaining
-- length is turned into a parameter with 32 RK4 steps of dt/ds = 1/|P'(t)|.
local SIXTH = f32(1 / 6)
local function arcLocate(segs, t)
    local total = 0
    for _, seg in ipairs(segs) do
        total = f32(total + segmentLength(seg))
    end
    local target = f32(total * t)
    for _, seg in ipairs(segs) do
        local length = segmentLength(seg)
        if target <= length then
            if not seg.curve then
                return seg, length ~= 0 and f32(target / length) or 0
            end
            local h = f32(target * 0.03125)
            local B2, C3 = v2add(seg.B, seg.B), v2mul(seg.C, 3)
            local function rate(u)
                return f32(h / v2len(v2add(seg.A, v2mul(v2add(B2, v2mul(C3, u)), u))))
            end
            local u = 0
            for _ = 1, 32 do
                local k1 = rate(u)
                local k2 = rate(f32(u + f32(k1 * 0.5)))
                local k3 = rate(f32(u + f32(k2 * 0.5)))
                local k4 = rate(f32(u + k3))
                u = f32(u + f32(f32(f32(k1 + f32(f32(k2 + k3) + f32(k2 + k3))) + k4) * SIXTH))
            end
            return seg, u
        end
        target = f32(target - length)
    end
    return segs[1], 0
end

local function clampT(t)
    t = f32(tonumber(t) or 0)
    if not (t >= 0) then
        return 0
    end
    return math.min(t, 1)
end

-- An absolute point as Roblox returns it: scale within the parent's
-- rectangle, or whole-pixel offsets when that rectangle has no area.
local function toUDim2(path, p)
    local px, py, w, h = parentRect(path)
    px, py, w, h = f32(px), f32(py), f32(w), f32(h)
    local area = math.abs(f32(w * h))
    if area == 0 or area <= f32(f32(area + 1) * 0.00001) then
        local x, y = p[1], p[2]
        local ix = x >= 0 and math.floor(x) or math.ceil(x)
        local iy = y >= 0 and math.floor(y) or math.ceil(y)
        return UDim2.fromOffset(ix, iy)
    end
    return UDim2.fromScale(f32(f32(p[1] - px) / w), f32(f32(p[2] - py) / h))
end

local function querySegments(path, id, method)
    if #points(id) <= 1 then
        error("Path2D:" .. method .. "() attempting to query with zero segments", 0)
    end
    return (buildSegments(path, id))
end

function M.Path2DGetSegmentCount(path, id)
    return #(buildSegments(path, id))
end

function M.Path2DGetLength(path, id)
    local total = 0
    for _, seg in ipairs((buildSegments(path, id))) do
        total = f32(total + segmentLength(seg))
    end
    return total
end

function M.Path2DGetPositionOnCurve(path, id, t)
    local seg, u = locate(querySegments(path, id, "GetPositionOnCurve"), clampT(t))
    return toUDim2(path, evaluate(seg, u))
end

function M.Path2DGetPositionOnCurveArcLength(path, id, t)
    local seg, u = arcLocate(querySegments(path, id, "GetPositionOnCurveArcLength"), clampT(t))
    return toUDim2(path, evaluate(seg, u))
end

function M.Path2DGetTangentOnCurve(path, id, t)
    local seg, u = locate(querySegments(path, id, "GetTangentOnCurve"), clampT(t))
    local d = derivative(seg, u)
    return Vector2.new(d[1], d[2])
end

function M.Path2DGetTangentOnCurveArcLength(path, id, t)
    local seg, u = arcLocate(querySegments(path, id, "GetTangentOnCurveArcLength"), clampT(t))
    local d = derivative(seg, u)
    return Vector2.new(d[1], d[2])
end

-- A segment's extents as Roblox computes them (RobloxPlayer sub_103ACE4D0):
-- the curve is turned back into Bezier control points, its end points
-- bound it, and the extremes inside come from the Bernstein form.
local function extend(seg, minX, minY, maxX, maxY)
    local function add(x, y)
        minX, minY = math.min(minX, x), math.min(minY, y)
        maxX, maxY = math.max(maxX, x), math.max(maxY, y)
    end
    local p0 = seg.p0
    if seg.kind == 0 then
        add(p0[1], p0[2])
        add(seg.A[1], seg.A[2])
    elseif seg.kind == 1 then
        local c = v2add(p0, v2mul(seg.A, 0.5))
        local p3 = v2add(seg.B, v2sub(v2add(c, c), p0))
        add(p0[1], p0[2])
        add(p3[1], p3[2])
        local outside = false
        for axis = 1, 2 do
            local lo, hi = math.min(p0[axis], p3[axis]), math.max(p0[axis], p3[axis])
            if c[axis] < lo or c[axis] > hi then
                outside = true
            end
        end
        if outside then
            local e = {}
            for axis = 1, 2 do
                local a, b, q = p0[axis], c[axis], p3[axis]
                local t = f32(f32(a - b) / f32(f32(a - f32(b + b)) + q))
                if not (t >= 0) then t = 0 end
                if t > 1 then t = 1 end
                local u = f32(1 - t)
                e[axis] = f32(f32(q * f32(t * t)) + f32(u * f32(f32(a * u) + f32(b * f32(t + t)))))
            end
            add(e[1], e[2])
        end
    else
        local third = f32(1 / 3)
        local x1 = v2add(p0, v2mul(seg.A, third))
        local x1x2 = v2add(x1, x1)
        local x2 = v2add(v2sub(x1x2, p0), v2mul(seg.B, third))
        local p3 = v2add(seg.C, v2add(p0, v2mul(v2sub(x2, x1), 3)))
        add(p0[1], p0[2])
        add(p3[1], p3[2])
        for axis = 1, 2 do
            local a0, b1, b2, a3 = p0[axis], x1[axis], x2[axis], p3[axis]
            local k1, k2 = f32(b1 * 3), f32(b2 * 3)
            local qa = f32(f32(f32(k1 - a0) - k2) + a3)
            local qb = f32(f32(a0 - x1x2[axis]) + b2)
            local disc = f32(f32(qb * qb) - f32(f32(b1 - a0) * qa))
            if disc >= 0 and qa ~= 0 then
                local r = f32(math.sqrt(math.abs(disc)))
                for _, t in { f32(f32(-qb - r) / qa), f32(f32(r - qb) / qa) } do
                    if not (t >= 0) then t = 0 end
                    if t > 1 then t = 1 end
                    local u = f32(1 - t)
                    local v = f32(f32(f32(u * f32(u * u)) * a0)
                        + f32(t * f32(f32(f32(u * u) * k1) + f32(t * f32(f32(t * a3) + f32(u * k2))))))
                    if axis == 1 then
                        minX, maxX = math.min(minX, v), math.max(maxX, v)
                    else
                        minY, maxY = math.min(minY, v), math.max(maxY, v)
                    end
                end
            end
        end
    end
    return minX, minY, maxX, maxY
end

function M.Path2DGetBoundingRect(path, id)
    local minX, minY, maxX, maxY = math.huge, math.huge, -math.huge, -math.huge
    local segs = buildSegments(path, id)
    for _, seg in ipairs(segs) do
        minX, minY, maxX, maxY = extend(seg, minX, minY, maxX, maxY)
    end
    if #segs == 0 then
        minX, minY, maxX, maxY = 0, 0, 0, 0
    end
    local thickness = path.Thickness
    local pad = thickness ~= 0 and f32((thickness + 1) * 0.5) or 0
    return Rect.new(f32(minX - pad), f32(minY - pad), f32(maxX + pad), f32(maxY + pad))
end

-- Client answers a headless client still gives (checked on a Roblox server):
-- Camera:GetPanSpeed()/GetTiltSpeed() are 0, the inspect menu starts enabled,
-- the emotes menu closed, the audio listener is the camera, and with no tool
-- equipped the tool icon is "".
local inspectMenuEnabled = true
function M.ZeroSpeed() return 0 end
function M.GetInspectMenuEnabled() return inspectMenuEnabled end
function M.SetInspectMenuEnabled(_, enabled)
    if enabled == nil then
        error("Argument 1 missing or nil", 0)
    end
    inspectMenuEnabled = enabled and true or false
end
function M.GetCurrentLocalToolIcon()
    local player = game:GetService("Players").LocalPlayer
    local character = player and player.Character
    local tool = character and character:FindFirstChildOfClass("Tool")
    return tool and tool.TextureId or ""
end

function M.NumPlayers(players)
    return #players:GetPlayers()
end

return M
"#;

fn compat(lua: &Lua) -> mlua::Result<Table> {
    if let Ok(table) = lua.named_registry_value::<Table>(COMPAT_KEY) {
        return Ok(table);
    }
    let table: Table = lua.load(COMPAT_LUAU).set_name("=[C]").call(())?;
    lua.set_named_registry_value(COMPAT_KEY, table.clone())?;
    Ok(table)
}

fn call(lua: &Lua, ctx: &WorldRef, id: &str, name: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let f: Function = compat(lua)?.get(name)?;
    let mut all = MultiValue::new();
    all.push_back(world::instance(lua, ctx, id)?);
    all.extend(args);
    f.call(all)
}

/// Path2D methods get the instance and its id (control points are stored by id).
fn call_path(lua: &Lua, ctx: &WorldRef, id: &str, name: &str, with_instance: bool, args: MultiValue) -> mlua::Result<MultiValue> {
    let f: Function = compat(lua)?.get(name)?;
    let mut all = MultiValue::new();
    if with_instance {
        all.push_back(world::instance(lua, ctx, id)?);
    }
    all.push_back(Value::String(lua.create_string(id)?));
    all.extend(args);
    f.call(all)
}

macro_rules! path_method {
    ($fn_name:ident, $name:literal, $with_instance:expr) => {
        fn $fn_name(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
            call_path(lua, ctx, id, $name, $with_instance, args)
        }
    };
}
#[cfg(test)]
#[test]
fn path2d_tree_clones_keep_independent_lists_and_release_them() -> mlua::Result<()> {
    let (lua, _ctx, _sched) = super::pathfinding_tests::setup();
    lua.load(r#"
        frame = Instance.new("Frame")
        original = Instance.new("Path2D", frame)
        point = Path2DControlPoint.new(UDim2.fromOffset(2,4))
        original:InsertControlPoint(1, point)
        original:InsertControlPoint(2, Path2DControlPoint.new(UDim2.fromOffset(5,8)))
        copy = frame:Clone()
        assert(#copy.Path2D:GetControlPoints() == 2)
        assert(copy.Path2D:GetLength() == 5)
        original:RemoveControlPoint(2)
        assert(copy.Path2D:GetLength() == 5)
        copy.Path2D:UpdateControlPoint(1, Path2DControlPoint.new(UDim2.fromOffset(9,9)))
        assert(original:GetControlPoint(1).Position == point.Position)
        frame:Destroy()
        assert(#copy.Path2D:GetControlPoints() == 2)
    "#).exec()?;
    let paths = path_lists(&lua)?.unwrap();
    let count = || paths.clone().pairs::<String, Table>().count();
    assert_eq!(count(), 1);
    lua.load("copy.Path2D:SetControlPoints({})").exec()?;
    assert_eq!(count(), 0);
    lua.load("copy.Path2D:InsertControlPoint(1, point); copy.Path2D:RemoveControlPoint(1)").exec()?;
    assert_eq!(count(), 0);
    lua.load("copy.Path2D:SetControlPoints({point}); copy:Destroy()").exec()?;
    assert_eq!(count(), 0);
    Ok(())
}

fn path_lists(lua: &Lua) -> mlua::Result<Option<Table>> {
    lua.named_registry_value::<Option<Table>>(COMPAT_KEY)?
        .map(|module| module.raw_get("paths")).transpose()
}

fn copy_points(lua: &Lua, list: Table) -> mlua::Result<Table> {
    let len = list.raw_len();
    let copy = lua.create_table_with_capacity(len, 0)?;
    for i in 1..=len {
        copy.raw_set(i, list.raw_get::<Value>(i)?)?;
    }
    Ok(copy)
}

pub(super) fn clone_paths(lua: &Lua, pairs: &[(&str, &str)]) -> mlua::Result<()> {
    if pairs.is_empty() { return Ok(()); }
    let Some(paths) = path_lists(lua)? else { return Ok(()) };
    for &(source, target) in pairs {
        if let Some(list) = paths.raw_get_existing_str::<Option<Table>>(source.as_bytes())? {
            paths.raw_set(target, copy_points(lua, list)?)?;
        }
    }
    Ok(())
}

pub(super) fn forget_path(lua: &Lua, id: &str) -> mlua::Result<()> {
    if let Some(paths) = path_lists(lua)? {
        if paths.raw_get_existing_str::<Option<Table>>(id.as_bytes())?.is_some() {
            paths.raw_set(id, Value::Nil)?;
        }
    }
    Ok(())
}

fn path_get_control_points(lua: &Lua, _: &WorldRef, id: &str, _: MultiValue) -> mlua::Result<MultiValue> {
    let list = match path_lists(lua)? {
        Some(paths) => paths.raw_get_existing_str::<Option<Table>>(id.as_bytes())?,
        None => None,
    };
    let copy = match list {
        Some(list) => copy_points(lua, list)?,
        None => lua.create_table()?,
    };
    Ok(MultiValue::from_vec(vec![Value::Table(copy)]))
}

fn path_get_max_control_points(_: &Lua, _: &WorldRef, _: &str, _: MultiValue) -> mlua::Result<MultiValue> {
    Ok(MultiValue::from_vec(vec![Value::Integer(100)]))
}

fn path_get_length(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let parent = ctx.borrow().nodes.live_parent(id);
    if !parent.is_some_and(|p| world::is_a(ctx, &p, "GuiBase2d")) {
        return Err(mlua::Error::RuntimeError("Attempting to use Path2D with invalid parent".into()));
    }
    call_path(lua, ctx, id, "Path2DGetLength", true, args)
}
path_method!(path_set_control_points, "Path2DSetControlPoints", false);
path_method!(path_get_control_point, "Path2DGetControlPoint", false);
path_method!(path_insert_control_point, "Path2DInsertControlPoint", true);
path_method!(path_remove_control_point, "Path2DRemoveControlPoint", false);
path_method!(path_update_control_point, "Path2DUpdateControlPoint", true);
path_method!(path_get_segment_count, "Path2DGetSegmentCount", true);
path_method!(path_get_position_on_curve, "Path2DGetPositionOnCurve", true);
path_method!(path_get_position_on_curve_arc, "Path2DGetPositionOnCurveArcLength", true);
path_method!(path_get_tangent_on_curve, "Path2DGetTangentOnCurve", true);
path_method!(path_get_tangent_on_curve_arc, "Path2DGetTangentOnCurveArcLength", true);
path_method!(path_get_bounding_rect, "Path2DGetBoundingRect", true);

macro_rules! compat_method {
    ($fn_name:ident, $name:literal) => {
        fn $fn_name(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
            call(lua, ctx, id, $name, args)
        }
    };
}
compat_method!(tween_position, "TweenPosition");
compat_method!(tween_size, "TweenSize");
compat_method!(tween_size_and_position, "TweenSizeAndPosition");
compat_method!(team_get_players, "TeamGetPlayers");
compat_method!(remove, "Remove");
compat_method!(get_user_cframe, "GetUserCFrame");
compat_method!(get_user_cframe_enabled, "GetUserCFrameEnabled");
compat_method!(nothing, "Nothing");
fn relative_velocity_at_floor(lua: &Lua, ctx: &WorldRef, id: &str, _: MultiValue) -> mlua::Result<MultiValue> {
    if let Some([x, y, z]) = super::frame_phases::local_physics::relative_velocity(lua, ctx, id) {
        let v = mlua::Vector::new(x as f32, y as f32, z as f32);
        return Ok(MultiValue::from_vec(vec![Value::Vector(v)]));
    }
    let [x, y, z] = super::frame_phases::local_physics::unsampled_relative_velocity(ctx, id)?;
    Ok(MultiValue::from_vec(vec![Value::Vector(mlua::Vector::new(
        x as f32, y as f32, z as f32,
    ))]))
}
compat_method!(get_camera_state, "GetCameraState");
compat_method!(zero_speed, "ZeroSpeed");
compat_method!(get_inspect_menu_enabled, "GetInspectMenuEnabled");
compat_method!(set_inspect_menu_enabled, "SetInspectMenuEnabled");
compat_method!(get_current_local_tool_icon, "GetCurrentLocalToolIcon");

fn num_players(lua: &Lua, ctx: &WorldRef, id: &str) -> mlua::Result<Option<Value>> {
    if ctx.borrow().nodes.class_name(id) != Some("Players") {
        return Ok(None);
    }
    Ok(call(lua, ctx, id, "NumPlayers", MultiValue::new())?.into_iter().next())
}

/// Resident memory of this client in MB (Stats:GetTotalMemoryUsageMb()).
pub(super) fn resident_mb() -> f64 {
    rove_client_core::memory::current_process_rss_bytes()
        .map_or(0., |bytes| bytes as f64 / 1048576.)
}
fn stats_total_memory(_: &Lua, _: &WorldRef, _: &str, _: MultiValue) -> mlua::Result<MultiValue> {
    Ok(MultiValue::from_vec(vec![Value::Number(resident_mb())]))
}
/// Report attributable storage only. Untagged process pages are not evidence
/// of allocations in any specific subsystem.
/// The tag is a reflection enum cast (checked on a server): an item, its value (2.5
/// truncates) or its exact name; nil is "Argument 1 missing or nil", anything else
/// "Unable to cast <type> to DeveloperMemoryTag".
fn stats_memory_for_tag(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let value = super::enums::cast_enum_arg(lua, "DeveloperMemoryTag", args.front(), 1)?;
    let bytes = match super::enums::catalog_name("DeveloperMemoryTag", value.into()) {
        Some("LuaHeap") => lua.used_memory().saturating_add(super::actors::memory_used(lua)),
        Some("Instances") => ctx.borrow().nodes.record_bytes(),
        Some("Script") => world::script_storage_bytes(lua, &ctx.borrow().script_catalog),
        Some("Signals") => super::signals::storage_bytes(lua),
        Some("TerrainVoxels") => super::geometry::terrain_voxels::storage_bytes(ctx),
        Some("Navigation") => super::pathfinding::storage_bytes(lua, ctx),
        Some("Animation") => super::playback::animation_bytes(lua),
        Some("Sounds") => super::playback::sound_bytes(lua),
        Some("GraphicsTexture") => ctx.borrow().assets.texture_bytes(),
        Some("GraphicsMeshParts") => ctx.borrow().assets.mesh_bytes(),
        Some("GeometryCSG") => ctx.borrow().assets.csg_bytes(),
        Some("HttpCache") => super::web_lookup::cache_bytes(lua),
        Some("BaseParts") => super::frame_phases::local_physics::storage_bytes(lua, ctx).0,
        Some("PhysicsCollision") => super::frame_phases::local_physics::storage_bytes(lua, ctx).1,
        _ => 0,
    };
    let mb = bytes as f64 / 1048576.;
    Ok(MultiValue::from_vec(vec![Value::Number(mb)]))
}

pub(super) fn install(ctx: &WorldRef) {
    for (class, key) in [
        ("Player", "LocaleId"),
        ("LocalizationService", "RobloxLocaleId"),
        ("LocalizationService", "SystemLocaleId"),
    ] {
        world::register_class_keyed_getter(ctx, class, key, super::services::locale_property);
    }
    for (class, key) in [
        ("CoreGui", "Version"),
        ("ContentProvider", "BaseUrl"),
        ("Selection", "SelectionThickness"),
    ] {
        world::register_class_keyed_getter(ctx, class, key, client_setting);
    }
    for class in ["GuiObject"] {
        world::register_method(ctx, class, "TweenPosition", tween_position);
        world::register_method(ctx, class, "TweenSize", tween_size);
        world::register_method(ctx, class, "TweenSizeAndPosition", tween_size_and_position);
    }
    world::register_method(ctx, "Team", "GetPlayers", team_get_players);
    world::register_method(ctx, "Instance", "Remove", remove);
    world::register_getter(ctx, "NumPlayers", num_players);
    for class in ["UserInputService", "VRService"] {
        world::register_method(ctx, class, "GetUserCFrame", get_user_cframe);
        world::register_method(ctx, class, "GetUserCFrameEnabled", get_user_cframe_enabled);
        world::register_method(ctx, class, "RecenterUserHeadCFrame", nothing);
    }
    world::register_method(ctx, "Humanoid", "GetAppliedDescription", applied_description);
    world::register_method(ctx, "TextChannel", "DisplaySystemMessage", display_system_message);
    world::register_method(ctx, "UserSettings", "IsUserFeatureEnabled", user_feature_enabled);
    // RobloxScript-secured (method_security): a game script still gets
    // "lacking capability RobloxScript"; at identity 8 a real 0.751 macOS
    // client answers Enum.Platform.OSX (read on a real 0.751 client, 23 Dec 2026).
    world::register_method(ctx, "UserInputService", "GetPlatform", uis_platform);
    // Read security 3 (RobloxScript) in the 751 API dump; the generic read
    // check refuses a game script. A real 0.751 client answers these at
    // identity 8 (read on a real 0.751 client, 23 Dec 2026).
    world::register_class_keyed_getter(ctx, "RunService", "ClientGitHash", client_identity_string);
    world::register_class_keyed_getter(ctx, "Player", "PlatformName", client_identity_string);
    // Older analytics calls only send telemetry; a headless client has none
    // to send, so they do nothing instead of erroring in game scripts.
    for name in ["FireLogEvent", "FireCustomEvent", "FireEvent", "FireInGameEconomyEvent", "FirePlayerProgressionEvent"] {
        world::register_method(ctx, "AnalyticsService", name, analytics_noop);
    }
    world::register_method(ctx, "Humanoid", "GetRelativeVelocityAtFloor", relative_velocity_at_floor);
    world::register_method(ctx, "Player", "GetCameraState", get_camera_state);
    world::register_method(ctx, "Camera", "GetPanSpeed", zero_speed);
    world::register_method(ctx, "Camera", "GetTiltSpeed", zero_speed);
    world::register_method(ctx, "GuiService", "GetInspectMenuEnabled", get_inspect_menu_enabled);
    world::register_method(ctx, "GuiService", "SetInspectMenuEnabled", set_inspect_menu_enabled);
    world::register_method(ctx, "ContextActionService", "GetCurrentLocalToolIcon", get_current_local_tool_icon);
    world::register_method(ctx, "Stats", "GetTotalMemoryUsageMb", stats_total_memory);
    world::register_method(ctx, "Stats", "GetMemoryUsageMbForTag", stats_memory_for_tag);
    for (name, method) in [
        ("GetControlPoints", path_get_control_points as world::Method),
        ("SetControlPoints", path_set_control_points),
        ("GetControlPoint", path_get_control_point),
        ("InsertControlPoint", path_insert_control_point),
        ("RemoveControlPoint", path_remove_control_point),
        ("UpdateControlPoint", path_update_control_point),
        ("GetMaxControlPoints", path_get_max_control_points),
        ("GetSegmentCount", path_get_segment_count),
        ("GetPositionOnCurve", path_get_position_on_curve),
        ("GetPositionOnCurveArcLength", path_get_position_on_curve_arc),
        ("GetTangentOnCurve", path_get_tangent_on_curve),
        ("GetTangentOnCurveArcLength", path_get_tangent_on_curve_arc),
        ("GetLength", path_get_length),
        ("GetBoundingRect", path_get_bounding_rect),
    ] {
        world::register_method(ctx, "Path2D", name, method);
    }
}

// Public client metadata only. Reading BaseUrl never changes asset routing.
// For signal comparisons only: null represents unavailable metadata, so
// its first arrival and its removal both count as changes.
pub(super) fn observed_client_setting(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> Option<Json> {
    match client_setting(lua, ctx, id, key).ok()? {
        Some(Value::Integer(v)) => Some(json!(v)),
        Some(Value::Number(v)) => Some(json!(v)),
        Some(Value::String(v)) => Some(json!(v.to_str().ok()?.as_ref())),
        None => {
            let class = ctx.borrow().nodes.class_name(id)?.to_owned();
            Some(world::stored_property(ctx, id, key)
                .or_else(|| client_default(&class, key)).unwrap_or(Json::Null))
        }
        _ => None,
    }
}

fn client_setting(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<Option<Value>> {
    if world::stored_property(ctx, id, key).is_some() {
        return Ok(None);
    }
    let Some(raw) = super::client_data::keyed_record(lua, ctx, "clientSettings", key) else {
        // Absent metadata uses the client's configured public web root.
        // Explicit invalid overrides still fail validation below.
        if key == "BaseUrl" {
            return Ok(Some(Value::String(lua.create_string(crate::PUBLIC_WEB_ROOT)?)));
        }
        return Ok(None);
    };
    Ok(match key {
        "Version" => raw.as_i64().filter(|v| (0..=i32::MAX as i64).contains(v)).map(Value::Integer),
        "SelectionThickness" => raw.as_f64().filter(|v| *v >= 0. && *v <= f32::MAX as f64)
            .map(|v| Value::Number(v as f32 as f64)),
        "BaseUrl" => match raw.as_str() {
            Some(url) if url.len() <= 2048 && url.starts_with("https://")
                && !url.chars().any(|c| c.is_control() || c.is_whitespace())
                && !url.contains(['@', '?', '#', '\\'])
                && url::Url::parse(url).is_ok_and(|v| v.domain().is_some_and(|domain|
                    domain == "roblox.com" || domain.ends_with(".roblox.com"))) =>
                Some(Value::String(lua.create_string(url)?)),
            _ => None,
        },
        _ => None,
    })
}

/// A Color3 of 0-255 components as Roblox stores it: each one the float n/255.
fn rgb255(r: u8, g: u8, b: u8) -> Json {
    let c = |n: u8| (n as f32 / 255.0) as f64;
    json!({"$color3":[c(r), c(g), c(b)]})
}

/// Client-side defaults used when a property has not been supplied.
pub(super) fn client_default(class: &str, key: &str) -> Option<Json> {
    Some(match (class, key) {
        ("NavigationPathFollower", "AutoGenerateNavigation") => Json::Bool(true),
        ("NavigationPathFollower", "Status") =>
            json!({"$enum":{"type":"NavigationPathFollowerStatus","name":"Ready","value":0}}),
        ("WrapLayer", "RotateScaleDeformationMap" | "ScaleOnlyDeformationMap") =>
            json!({"$content":{"source_type":0}}),
        ("Selection", "SelectionThickness") => json!(0.02_f32 as f64),
        // No Studio insert location, per-player override, or custom replication
        // rate in an unconfigured world. Explicit properties take precedence.
        ("Workspace", "InsertPoint") => json!({"$vector3":[0,0,0]}),
        ("Workspace", "ExplorerIconContent") => json!({"$content":{"source_type":0}}),
        ("Workspace", "AuthorityMode") =>
            json!({"$enum":{"type":"AuthorityMode","name":"Automatic","value":1}}),
        ("Workspace", "NextGenerationPhysicsSolver") =>
            json!({"$enum":{"type":"RolloutState","name":"Default","value":0}}),
        ("Workspace", "PredictiveStreamingMode" | "StreamOutBehavior") =>
            json!({"$enum":{"type":key,"name":"Default","value":0}}),
        ("Workspace", "ReplicationFrequency" | "ReplicationThroughput") =>
            json!({"$enum":{"type":"ReplicationMode","name":"Automatic","value":0}}),
        ("Player", "FrustumStreaming") =>
            json!({"$enum":{"type":"FrustumStreamingMode","name":"Default","value":0}}),
        // No device assessment is available for a newly constructed player.
        // Leave it pending; never infer a verdict from other player fields.
        ("Player", "DeviceTrustLevel") =>
            json!({"$enum":{"type":"PlayerDeviceTrustLevel","name":"Pending","value":0}}),
        (_, "Sandboxed") => json!(false),
        ("Workspace", "LevelOfDetail" | "ModelStreamingMode" | "PrimaryPart" | "Archivable" | "archivable") =>
            world::instance_new_default("Model", key)?,
        ("DataModel", "PrivateServerId" | "VIPServerId") => json!(""),
        ("DataModel", "PrivateServerOwnerId" | "VIPServerOwnerId") => json!(0),
        ("DataModel", "MatchmakingType") => json!({"$enum":{"type":"MatchmakingType","name":"Default","value":1}}),
        ("DataModel", "GearGenreSetting") => json!({"$enum":{"type":"GearGenreSetting","name":"AllGenres","value":0}}),
        // The overlay font of the screenshot HUD the client makes (read on a
        // real 0.751 client, 23 Dec 2026); the class has no constructor record.
        ("ScreenshotHud", "OverlayFont") => json!({"$enum":{"type":"Font","name":"SourceSans","value":3}}),
        // The same HUD closes after a capture and hides both GUIs while it
        // takes one (read on a real 0.751 client, 23 Dec 2026, in Work at a
        // Pizza Place and Brookhaven alike).
        ("ScreenshotHud", "CloseWhenScreenshotTaken" | "HideCoreGuiForCaptures" | "HidePlayerGuiForCaptures") =>
            json!(true),
        ("PlayerListConfiguration", "Open") => json!(true),
        ("CapturesViewConfiguration" | "SelfViewConfiguration", "Open") => json!(false),
        ("CapturesViewConfiguration" | "SelfViewConfiguration" | "PlayerListConfiguration", "Enabled") => json!(true),
        ("Workspace", "FilteringEnabled") => json!(true),
        // Serialized class defaults from the Roblox 741 reflection database.
        // These are read fallbacks, not evidence of received streaming state.
        ("Workspace", "StreamingEnabled" | "StreamingAdaptiveRadius") => json!(false),
        ("Workspace", "StreamingMinRadius") => json!(64),
        ("Workspace", "StreamingTargetRadius") => json!(1024),
        ("Workspace", "StreamingIntegrityMode") => json!({"$enum":{"type":"StreamingIntegrityMode","value":0}}),
        ("Workspace", "ClientAnimatorThrottling") => json!({"$enum":{"type":"ClientAnimatorThrottlingMode","value":0}}),
        ("Workspace", "LuauTypeCheckMode") => json!({"$enum":{"type":"LuauTypeCheckMode","value":0}}),
        ("Workspace", "Retargeting") => json!({"$enum":{"type":"AnimatorRetargetingMode","value":0}}),
        ("AvatarCollisionRules", "HitAndTouchDetectionMode") => json!({"$enum":{"type":"AvatarSettingsHitAndTouchDetectionMode","value":0}}),
        ("Players", "Archivable" | "archivable" | "BanningEnabled") => json!(true),
        ("Players", "UseStrafingAnimations") => json!(false),
        // Place settings read before Workspace's own properties arrive get
        // Roblox's defaults (a Roblox server: Gravity 196.2; sUNC's game reads it).
        ("Workspace", "Gravity") => json!(196.1999969482422),
        ("Workspace", "AirDensity") => json!(0.0012000000569969416),
        ("Workspace", "AirTurbulenceIntensity") => json!(0.0),
        ("Workspace", "FallHeightEnabled") => json!(true),
        ("Workspace", "FallenPartsDestroyHeight") => json!(-500.0),
        ("Workspace", "GlobalWind") => json!({"$vector3":[0,0,0]}),
        ("Players", "BubbleChat") => json!(false),
        ("Players", "ClassicChat") => json!(true),
        ("Player", "AutoJumpEnabled" | "CanLoadCharacterAppearance") => json!(true),
        ("Player", "GameplayPaused" | "HasRobloxSubscription") => json!(false),
        ("Player", "HealthDisplayDistance" | "NameDisplayDistance") => json!(100),
        ("Player", "FollowUserId") => json!(0),
        ("Player", "PartyId") => json!(""),
        ("Player", "RespawnLocation") => Json::Null,
        ("UserInputService", "MouseIcon") => json!(""),
        ("UserInputService", "ModalEnabled" | "OnScreenKeyboardVisible") => json!(false),
        ("UserInputService", "OnScreenKeyboardPosition" | "OnScreenKeyboardSize") => json!({"$vector2":[0,0]}),
        ("UserInputService", "UserHeadCFrame") => json!({"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}),
        ("PlayerGui", "SelectionImageObject") => Json::Null,
        // A desktop window is landscape (inferred; not measurable on a server,
        // which has no PlayerGui).
        ("PlayerGui", "CurrentScreenOrientation") => json!({"$enum":{"type":"ScreenOrientation","name":"LandscapeLeft","value":0}}),
        ("LocalizationService", "RobloxLocaleId" | "SystemLocaleId") => json!("en-us"),
        // Measured on a Roblox server (no VR device): input is the head, follow cam on.
        ("VRService", "GuiInputUserCFrame") => json!({"$enum":{"type":"UserCFrame","name":"Head","value":0}}),
        ("VRService", "ThirdPersonFollowCamEnabled") => json!(true),
        ("Tool", "TextureId") => json!(""),
        ("Script" | "LocalScript", "RunContext") => json!({"$enum":{"type":"RunContext","name":"Legacy","value":0}}),
        ("LocalizationService", "ForcePlayModeGameLocaleId" | "ForcePlayModeRobloxLocaleId") => json!(""),
        // Terrain is Plastic (rbx_reflection_database 741) and Medium stone
        // grey; it holds no local transparency or rotation of its own.
        ("Terrain", "Color") => json!({"$color3":[0.6392157077789307, 0.6352941393852234, 0.6470588445663452]}),
        ("Terrain", "BrickColor" | "brickColor") => json!({"$brickcolor":194}),
        // Read on a real 0.751 client (Work at a Pizza Place, 23 Dec 2026),
        // where the reflection database's Elasticity and Friction are swapped.
        ("Terrain", "Elasticity") => json!(0.3_f32 as f64),
        ("Terrain", "Friction") => json!(0.5_f32 as f64),
        ("Terrain", "CanCollide" | "Locked") => json!(true),
        ("Terrain", "BottomSurface") => json!({"$enum":{"type":"SurfaceType","name":"Inlet","value":4}}),
        // Like a new Part's, Terrain's top surface is Studs until a place saves
        // another: Brookhaven's server sends none and reads Studs on a real
        // 0.751 client (23 Dec 2026); Work at a Pizza Place sends Smooth.
        ("Terrain", "TopSurface") => json!({"$enum":{"type":"SurfaceType","name":"Studs","value":3}}),
        ("Terrain", "ExtentsCFrame") => json!({"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}),
        ("Terrain", "ResizeIncrement") => json!(1),
        ("Terrain", "ResizeableFaces") => json!({"$faces":0}),
        // Also read on the real client.
        ("Debris", "MaxItems") => json!(1000),
        ("GuiService", "CoreGuiNavigationEnabled") => json!(true),
        ("Humanoid", "UsesAvatarCollider") => json!(false),
        ("PathfindingService", "EmptyCutoff") => json!(0),
        ("TestService", "Is30FpsThrottleEnabled") => json!(true),
        ("Terrain", "SpecificGravity") => json!(0.7_f32 as f64),
        ("Terrain", "MaterialVariant") => json!(""),
        ("Terrain", "LocalTransparencyModifier" | "ReceiveAge") => json!(0),
        ("Terrain", "Orientation" | "Rotation") => json!({"$vector3":[0, 0, 0]}),
        ("Workspace", "InterpolationThrottling") =>
            json!({"$enum":{"type":"InterpolationThrottlingMode","name":"Default","value":0}}),
        ("TeleportService", "CustomizedTeleportUI") => json!(false),
        ("Player", "DataReady") => json!(false),
        ("Player", "DataComplexity") => json!(0),
        ("ChatInputBarConfiguration", "IsFocused") => json!(false),
        ("ChatInputBarConfiguration", "TextBox") => Json::Null,
        // TextChatService's configurations: the server leaves out what still
        // holds the class default, and the API dump has no default for a
        // Color3 or Font, so these read black and SourceSans without a table.
        // Colors and font families read on a real 0.751 client (Work at a
        // Pizza Place, 23 Dec 2026); the weights (Medium for GothamSSm, Bold
        // for BuilderSans) are the class defaults Studio saves
        // (rbx_reflection_database, roblox-670), which the read cut off.
        ("ChatWindowConfiguration" | "ChatInputBarConfiguration" | "ChannelTabsConfiguration",
            "BackgroundColor3") => rgb255(25, 27, 29),
        ("ChatWindowConfiguration" | "ChatInputBarConfiguration", "TextColor3")
        | ("ChannelTabsConfiguration", "SelectedTabTextColor3") => rgb255(255, 255, 255),
        ("ChatWindowConfiguration" | "ChatInputBarConfiguration" | "BubbleChatConfiguration", "FontFace") =>
            json!({"$font":{"family":"rbxasset://fonts/families/GothamSSm.json","weight":500,"style":0}}),
        ("ChatInputBarConfiguration", "PlaceholderColor3") => rgb255(178, 178, 178),
        ("ChannelTabsConfiguration", "TextColor3") => rgb255(175, 175, 175),
        ("ChannelTabsConfiguration", "HoverBackgroundColor3") => rgb255(125, 125, 125),
        ("ChannelTabsConfiguration", "FontFace") =>
            json!({"$font":{"family":"rbxasset://fonts/families/BuilderSans.json","weight":700,"style":0}}),
        ("BubbleChatConfiguration", "BackgroundColor3") => rgb255(250, 250, 250),
        ("BubbleChatConfiguration", "TextColor3") => rgb255(57, 59, 61),
        // Written by the chat UI as it lays out (AbsoluteSizeWrite); Rove draws
        // no chat window, so they hold the zero they start with.
        ("ChatWindowConfiguration" | "ChatInputBarConfiguration" | "ChannelTabsConfiguration",
            "AbsoluteSize" | "AbsolutePosition") => json!({"$vector2":[0, 0]}),
        ("Lighting", "ShadowColor") => json!({"$color3":[178.0 / 255.0, 178.0 / 255.0, 184.0 / 255.0]}),
        _ => return None,
    })
}

/// `Humanoid:GetAppliedDescription()`: a copy of the HumanoidDescription the
/// character wears (the engine keeps it as a child of the Humanoid), or a
/// default one. Each call returns a new copy, as on Roblox. Emote menus read
/// its emote list.
fn applied_description(lua: &Lua, ctx: &WorldRef, id: &str, _args: MultiValue) -> mlua::Result<MultiValue> {
    let humanoid = world::instance(lua, ctx, id)?;
    let copy: Value = lua
        .load("local h = ... local d = h:FindFirstChildOfClass('HumanoidDescription') return d and d:Clone() or Instance.new('HumanoidDescription')").set_name("=[C]")
        .call(humanoid)?;
    Ok(MultiValue::from_vec(vec![copy]))
}

/// `TextChannel:DisplaySystemMessage(text)`: a system line in the local chat
/// window. A headless client has no window, so the line goes to the client's
/// output instead of failing the game's chat script.
fn display_system_message(lua: &Lua, _ctx: &WorldRef, _id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let text = match args.into_iter().next() {
        Some(Value::String(s)) => s.to_string_lossy().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Integer(n)) => n.to_string(),
        _ => return Err(mlua::Error::RuntimeError("Argument 1 missing or nil".into())),
    };
    let print: mlua::Function = lua.globals().get("print")?;
    print.call::<()>(format!("[system message] {text}"))?;
    Ok(MultiValue::new())
}

/// The user feature flags a real 0.751 client answers, with its values
/// (read on a real 0.751 client, 23 Dec 2026: every flag the 751
/// PlayerScripts read, plus a few others probed). Sorted by name.
const USER_FEATURES: &[(&str, bool)] = &[
    ("UserAllowAbilityControls", true),
    ("UserAllowAbilityControlsBonus", true),
    ("UserCameraToggleDontSetMouseBehaviorOrRotationTypeEveryFrame", true),
    ("UserClickToMoveSupportAgentCanClimb2", true),
    ("UserCurrentCameraUpdate2", true),
    ("UserDynamicThumbstickSafeAreaUpdate", true),
    ("UserExcludeNonCollidableForPathfinding", true),
    ("UserFixCameraFPError", true),
    ("UserFixLoadAnimationError", true),
    ("UserFixOrbitalCameraAzimuth", true),
    ("UserFixStuckShiftLock", true),
    ("UserFixVRCameraGamepadReset", true),
    ("UserFixVRImmersionAutoRotate", false),
    ("UserFlagEnableNewVRSystem", true),
    ("UserNoCameraClickToMove", true),
    ("UserPSFixCameraControllerReset", true),
    ("UserPSSinkUnknownTouchEvents", false),
    ("UserPSTextboxResetCameraInput", true),
    ("UserPlayerConnectionMemoryLeak", true),
    ("UserPlayerScriptsSupportMicroGamepad", true),
    ("UserPlayerScriptsSupportTVRemoteKeycodes", true),
    ("UserPointerActionsInPlayerScripts", true),
    ("UserRaycastUpdateAPI2", true),
    ("UserResetTouchStateOnMenuOpen", true),
    ("UserVRAvatarGestures", true),
    ("UserVRRecenterOnExternalTeleport", true),
];

pub(crate) fn user_feature(name: &str) -> Option<bool> {
    USER_FEATURES
        .binary_search_by(|(flag, _)| flag.cmp(&name))
        .ok()
        .map(|index| USER_FEATURES[index].1)
}

/// `UserSettings():IsUserFeatureEnabled(name)`: the flag's value, and for a
/// name the client has no flag for "Flag <name> does not exist" (read on a
/// real 0.751 client, 23 Dec 2026).
fn user_feature_enabled(_lua: &Lua, _ctx: &WorldRef, _id: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    match args.into_iter().next() {
        Some(Value::String(name)) => {
            let name = name.to_string_lossy();
            match user_feature(&name) {
                Some(value) => Ok(MultiValue::from_vec(vec![Value::Boolean(value)])),
                None => Err(mlua::Error::RuntimeError(format!("Flag {name} does not exist"))),
            }
        }
        _ => Err(mlua::Error::RuntimeError("Argument 1 missing or nil".into())),
    }
}

/// The git hash of the real 0.751.0.7511587 client build.
pub(crate) const CLIENT_GIT_HASH: &str = "b255d6d43711c7d38147611b1b20f03862d82c28";

fn client_identity_string(lua: &Lua, _ctx: &WorldRef, _id: &str, key: &str) -> mlua::Result<Option<Value>> {
    let text = match key {
        "ClientGitHash" => CLIENT_GIT_HASH,
        // Player.PlatformName reads "" on a real 0.751 desktop client.
        _ => "",
    };
    Ok(Some(Value::String(lua.create_string(text)?)))
}

fn uis_platform(lua: &Lua, _ctx: &WorldRef, _id: &str, _args: MultiValue) -> mlua::Result<MultiValue> {
    let item = super::enums::enum_item(lua, "Platform", "OSX")?;
    Ok(MultiValue::from_vec(vec![Value::UserData(item)]))
}

fn analytics_noop(_lua: &Lua, _ctx: &WorldRef, _id: &str, _args: MultiValue) -> mlua::Result<MultiValue> {
    Ok(MultiValue::new())
}
