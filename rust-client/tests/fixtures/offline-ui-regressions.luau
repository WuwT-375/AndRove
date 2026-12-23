-- Local UI only: exercise the actual client frame loop, no account or server.
local player = game:GetService("Players").LocalPlayer
local pg = assert(player:FindFirstChildOfClass("PlayerGui"), "local player has no PlayerGui")
local heartbeat = game:GetService("RunService").Heartbeat
local frames, checksum = 0, 0
local function frame()
    heartbeat:Wait()
    frames += 1
end
local screen = Instance.new("ScreenGui", pg)
screen.DisplayOrder = 50
screen.ZIndexBehavior = Enum.ZIndexBehavior.Sibling
local function control(class, parent, x, y, w, h)
    local obj = Instance.new(class)
    obj.Position = UDim2.fromOffset(x, y)
    obj.Size = UDim2.fromOffset(w, h)
    obj.Parent = parent
    return obj
end
local function top(x, y)
    return pg:GetGuiObjectsAtPosition(x, y)[1]
end

local panel = control("Frame", screen, 100, 100, 200, 100)
local button = control("TextButton", panel, 140, 40, 40, 20)
local icon = control("ImageLabel", button, 27, 8, 6, 4)
for i = 1, 24 do
    panel.Rotation = 15 * i
    icon.Rotation = -panel.Rotation
    frame()
    local angle = math.rad(panel.Rotation)
    local x = math.round(200 + 70 * math.cos(angle))
    local y = math.round(150 + 70 * math.sin(angle))
    assert(icon.AbsoluteRotation == 0, "counter-rotation")
    local hits = pg:GetGuiObjectsAtPosition(x, y)
    assert(hits[1] == icon and hits[2] == button and hits[3] == panel, "rotated button "..i)
    checksum += i
end
panel.Rotation = 0
icon.Visible = false
button.ZIndex = 500
local modal = control("TextButton", screen, 240, 140, 40, 20)
modal.ZIndex = 2
frame()
assert(top(260, 150) == modal, "sibling branch")
screen.ZIndexBehavior = Enum.ZIndexBehavior.Global
frame()
assert(top(260, 150) == button, "global stacking")
checksum += #pg:GetGuiObjectsAtPosition(260, 150)
panel:Destroy()
modal:Destroy()

screen.ZIndexBehavior = Enum.ZIndexBehavior.Sibling
local scroll = control("ScrollingFrame", screen, 0, 0, 100, 60)
scroll.CanvasSize = UDim2.fromOffset(100, 200)
local item = control("TextButton", scroll, 10, 80, 40, 20)
assert(top(20, 90) ~= item, "offscreen item")
scroll.CanvasPosition = Vector2.new(0, 50)
frame()
assert(top(20, 40) == item, "scrolled item")
checksum += #pg:GetGuiObjectsAtPosition(20, 40)
scroll:Destroy()

local group = control("CanvasGroup", screen, 100, 125, 100, 50)
group.Rotation = 45
local masked = control("TextButton", group, 80, 5, 40, 40)
frame()
assert(top(180, 180) == masked and top(191, 191) ~= masked, "rotated group mask")
checksum += #pg:GetGuiObjectsAtPosition(180, 180)
screen.Enabled = false
assert(top(180, 180) ~= masked, "disabled screen")
screen:Destroy()

local folder = Instance.new("Folder", pg)
local nested = Instance.new("ScreenGui", Instance.new("Folder", folder))
local ok = control("TextButton", nested, 45, 15, 60, 30)
frame()
assert(top(60, 25) == ok, "screen in nested folders")
folder.Parent = nil
assert(top(60, 25) ~= ok, "detached menu")
folder.Parent = pg
assert(top(60, 25) == ok, "reattached menu")
folder:Destroy()

-- A preview frame has a limited row budget; game queries return every match.
local stack = Instance.new("ScreenGui", pg)
local bottom, highest
for i = 1, 605 do
    local row = control("Frame", stack, 30, 30, 40, 40)
    if i == 1 then bottom = row end
    highest = row
end
frame()
local all = pg:GetGuiObjectsAtPosition(50, 50)
assert(#all == 605 and all[1] == highest and all[605] == bottom, "truncated hit list: "..#all)
checksum += #all
stack:Destroy()
assert(frames == 30 and checksum == 912, "workload changed")
print('ROVE_BENCH_WORK {"frames":'..frames..',"checksum":'..checksum..'}')
return checksum
