-- Move a cosmetic prop every frame while a box rests on a real floor.
-- Unanchored sensors away from the box stay passive, except one that
-- periodically enters and leaves the contact area.
local step = game:GetService("RunService").Heartbeat
local scene = Instance.new("Folder", workspace)
local function block(x, y, z, anchored)
    local p = Instance.new("Part")
    p.Size = Vector3.new(2,2,2)
    p.Anchored = anchored
    p.CFrame = CFrame.new(x,y,z)
    p.Parent = scene
    return p
end
for i = 1,2048 do
    block(i*6, 700, 20, true)
end
for i = 1,512 do
    block(i*6, 750, 20, false).CanCollide = false
end
local floor = block(4000,1000,4000,true)
floor.Size = Vector3.new(24,2,24)
local box = block(4000,1012,4000,false)
local prop = block(4000,1006,4000,true)
prop.CanCollide, prop.CanTouch = false, false
local sensor = block(4020,1002,4000,false)
sensor.CanCollide = false
local force = Instance.new("BodyForce", box)
force.Force = Vector3.new(0,-1,0)
local frames, touches, checksum = 0,0,0
for frame = 1,360 do
    prop.CFrame = CFrame.new(4000,1002 + frame % 7,4000)
    local inside = frame % 40 < 20
    if frame % 20 == 0 then
        sensor.CFrame = CFrame.new(inside and 4000 or 4020,1002,4000)
    end
    step:Wait()
    frames += 1
    if frame > 60 then
        local parts = box:GetTouchingParts()
        assert(math.abs(box.Position.Y - 1002) < 0.01)
        assert(table.find(parts,floor) and not table.find(parts,prop))
        assert((table.find(parts,sensor) ~= nil) == inside)
        if inside then touches += 1 end
        checksum += math.floor(box.Position.Y + 0.5)
    end
end
assert(frames == 360 and touches == 141 and checksum == 300600)
scene:Destroy()
print('ROVE_BENCH_WORK {"frames":'..frames..',"checksum":'..checksum..',"touches":'..touches..'}')
