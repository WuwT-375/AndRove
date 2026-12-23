-- Many independent moving bodies. A small downward force keeps them
-- active after landing. Verify pose and contact for every box, not just one.
local step = game:GetService("RunService").Heartbeat
local scene = Instance.new("Folder", workspace)
local floor = Instance.new("Part", scene)
floor.Anchored = true
floor.Size = Vector3.new(100,2,100)
floor.CFrame = CFrame.new(4000,1000,4000)
local boxes = {}
for i = 0,95 do
    local p = Instance.new("Part")
    p.Size = Vector3.new(2,2,2)
    p.CFrame = CFrame.new(3978 + 4*(i%12), 1012 + i%4, 3986 + 4*math.floor(i/12))
    p.Parent = scene
    local force = Instance.new("BodyForce", p)
    force.Force = Vector3.new(0,-1,0)
    table.insert(boxes, p)
end
local frames, contacts, checksum = 0,0,0
for frame = 1,300 do
    step:Wait()
    frames += 1
    if frame >= 90 and frame % 30 == 0 then
        for _,p in ipairs(boxes) do
            local touching = p:GetTouchingParts()
            assert(#touching == 1 and touching[1] == floor)
            assert(math.abs(p.Position.Y - 1002) < 0.01)
            contacts += 1
            checksum += math.floor(p.Position.Y + 0.5)
        end
    end
end
assert(frames == 300 and contacts == 768 and checksum == 769536)
scene:Destroy()
print('ROVE_BENCH_WORK {"frames":'..frames..',"contacts":'..contacts..',"checksum":'..checksum..'}')
