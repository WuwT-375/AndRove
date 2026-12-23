-- Larger companion to offline-local-physics-workload.luau. Same 1,200
-- automatic physics frames, but 8,192 scenery parts and 16,384 value objects.
-- Ordinary client Script: no network, forced GC, FPS or physics overrides.
local heartbeat = game:GetService("RunService").Heartbeat
local scene = Instance.new("Folder")
scene.Name = "LargePhysicsWorkload"
scene.Parent = workspace
local sceneryCount, valueCount = 0, 0
for group = 1, 1024 do
    local folder = Instance.new("Folder")
    folder.Parent = scene
    for index = 1, 8 do
        local scenery = Instance.new("Part")
        scenery.Anchored = true
        scenery.CanCollide = true
        scenery.CanTouch = true
        scenery.Size = Vector3.new(2, 2, 2)
        scenery.CFrame = CFrame.new(group * 8, 700, index * 8)
        scenery.Parent = folder
        Instance.new("StringValue").Parent = scenery
        Instance.new("NumberValue").Parent = scenery
        sceneryCount += 1
        valueCount += 2
    end
end
assert(#scene:GetDescendants() == 25600)
assert(sceneryCount == 8192 and valueCount == 16384)
local floor = Instance.new("Part")
floor.Anchored = true
floor.CanCollide = true
floor.Size = Vector3.new(30, 2, 30)
floor.Parent = scene
local body = Instance.new("Part")
body.Anchored = false
body.CanCollide = true
body.Size = Vector3.new(2, 2, 2)
body.Parent = scene
local force = Instance.new("BodyForce")
force.Force = Vector3.new(0, -1, 0)
force.Parent = body
local checksum, frames = 0, 0
for phase = 1, 6 do
    local height = 1000 + phase * 3
    floor.CFrame = CFrame.new(4000, height, 4000)
    body.CFrame = CFrame.new(4000, height + 12, 4000)
    body.AssemblyLinearVelocity = Vector3.zero
    for frame = 1, 200 do
        heartbeat:Wait()
        frames += 1
    end
    local p = body.Position
    assert(math.abs(p.X - 4000) < 0.001 and math.abs(p.Z - 4000) < 0.001)
    assert(math.abs(p.Y - (height + 2)) < 0.001, "floor/pose mismatch: " .. tostring(p.Y))
    checksum += math.floor(p.Y + 0.5)
end
force:Destroy()
body.Anchored = true
body.CanTouch = false
assert(frames == 1200 and checksum == 6075)
assert(#scene:GetDescendants() == 25602)
print('ROVE_BENCH_WORK {"frames":' .. frames .. ',"checksum":' .. checksum .. ',"scenery":' .. sceneryCount .. ',"values":' .. valueCount .. '}')
