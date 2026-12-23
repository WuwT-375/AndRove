-- Run as an offline client Script. Use a remote corner of the test world
-- so the scene is independent of any default spawn pad or baseplate.
local heartbeat = game:GetService("RunService").Heartbeat
local scope = Instance.new("Folder", workspace)
local preview = Instance.new("WorldModel", scope)
local frames = 0
local function waitFrames(n)
    for _ = 1,n do
        heartbeat:Wait()
        frames += 1
    end
end
local function block(parent, y, anchored, width)
    local p = Instance.new("Part")
    p.Anchored = anchored
    p.Size = Vector3.new(width, 2, width)
    p.CFrame = CFrame.new(4000, y, 4000)
    p.Parent = parent
    return p
end
local function height(p, expected)
    assert(math.abs(p.Position.Y - expected) < 0.01, "expected "..expected.." got "..p.Position.Y)
    return math.floor(p.Position.Y + 0.5)
end

local floor = block(scope, 1000, true, 24)
local shelf = block(scope, 1010, true, 20)
shelf.CanTouch = false
local box = block(scope, 1018, false, 2)
local previewFloor = block(preview, 1014, true, 24)
local previewBox = block(preview, 1019, false, 2)
box.AssemblyLinearVelocity = Vector3.new(0,-1,0)
previewBox.AssemblyLinearVelocity = Vector3.new(0,-1,0)
waitFrames(40)
local checksum = height(box, 1012)
assert(#box:GetTouchingParts() == 0)
checksum += height(previewBox, 1019)
assert(#previewFloor:GetTouchingParts() == 0)
shelf.CanCollide = false
waitFrames(40)
checksum += height(box, 1002)
assert(box:GetTouchingParts()[1] == floor and floor:GetTouchingParts()[1] == box)
assert(#previewFloor:GetTouchingParts() == 0)

local sensor = block(scope, 1002, false, 2)
sensor.CanCollide = false
box.AssemblyLinearVelocity = Vector3.new(0,-1,0)
waitFrames(4)
assert(table.find(box:GetTouchingParts(), sensor))
checksum += height(sensor, 1002)
sensor:Destroy()
waitFrames(4)
assert(#box:GetTouchingParts() == 1)
floor.CFrame = floor.CFrame - Vector3.new(0,2,0)
waitFrames(40)
checksum += height(box, 1000)
height(previewBox, 1019)

-- Stack the next box after the first has gone to sleep, then remove its
-- support without issuing any command to the box on top.
local top = block(scope, 1009, false, 2)
top.AssemblyLinearVelocity = Vector3.new(0,-1,0)
waitFrames(44)
checksum += height(top, 1002)
assert(table.find(top:GetTouchingParts(), box))
assert(table.find(box:GetTouchingParts(), top))
box:Destroy()
waitFrames(40)
checksum += height(top, 1000)
assert(#top:GetTouchingParts() == 1 and top:GetTouchingParts()[1] == floor)

-- A fast trigger crosses the sleeping box between client frame samples.
local trigger = block(scope, 1000, false, 1)
trigger.CanCollide = false
trigger.CFrame = trigger.CFrame - Vector3.new(5,0,0)
local entered, exited = 0, 0
trigger.Touched:Connect(function(other)
    if other == top then entered += 1 end
end)
trigger.TouchEnded:Connect(function(other)
    if other == top then exited += 1 end
end)
trigger.AssemblyLinearVelocity = Vector3.new(600,0,0)
waitFrames(6)
assert(entered == 1 and exited == 1, "trigger events: "..entered.."/"..exited)
checksum += height(top, 1000)
assert(#top:GetTouchingParts() == 1)
scope:Destroy()
assert(frames == 218 and checksum == 8037)
print('ROVE_BENCH_WORK {"frames":'..frames..',"checksum":'..checksum..'}')
return checksum
