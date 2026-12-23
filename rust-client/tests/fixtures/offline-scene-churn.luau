-- A mostly static map with a moving body and short-lived score indicators.
-- Count actual frames and contacts; absolute timings are machine dependent.
local heartbeat = game:GetService("RunService").Heartbeat
local scene = Instance.new("Folder", workspace)
local function block(x, y, z, anchored)
    local p = Instance.new("Part")
    p.Anchored = anchored
    p.Size = Vector3.new(2,2,2)
    p.CFrame = CFrame.new(x, y, z)
    p.Parent = scene
    return p
end
for i = 1,2048 do
    block(i*6, 700, 50, true)
end
local floor = block(4000,1000,4000,true)
floor.Size = Vector3.new(30,2,30)
local box = block(4000,1010,4000,false)
local force = Instance.new("BodyForce", box)
force.Force = Vector3.new(0,-1,0)
local frames, checksum, touches = 0, 0, 0
for frame = 1,360 do
    local score = Instance.new("IntValue", scene)
    score.Value = frame
    heartbeat:Wait()
    frames += 1
    checksum += score.Value
    score:Destroy()
    if frame > 60 then
        assert(math.abs(box.Position.Y - 1002) < 0.01)
        assert(box:GetTouchingParts()[1] == floor)
        touches += 1
    end
end
assert(checksum == 64980 and touches == 300)
scene:Destroy()
print('ROVE_BENCH_WORK {"frames":'..frames..',"checksum":'..checksum..',"touches":'..touches..'}')
