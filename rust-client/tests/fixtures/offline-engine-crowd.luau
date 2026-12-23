-- Equal workload for local walking, pose feedback and frame scheduling.
-- All characters start together on a flat isolated floor. No manual steps.
local heartbeat = game:GetService("RunService").Heartbeat
local scene = Instance.new("Folder")
local v = Vector3.new
local floor = Instance.new("Part", scene)
floor.Size = v(640,2,720)
floor.CFrame = CFrame.new(4000,1199,4000)
floor.Anchored = true
local walkers = {}
local roots = {}
for i=1,96 do
    local rig = Instance.new("Model",scene)
    local root = Instance.new("Part",rig)
    root.Name = "HumanoidRootPart"
    root.Size = v(2,2,1)
    root.CFrame = CFrame.new(4000,1203,4000+(i-48)*6)
    local h = Instance.new("Humanoid",rig)
    h.HipHeight = 2
    h.WalkSpeed = 16
    h.AutoRotate = false
    walkers[i] = h
    roots[i] = root
end
scene.Parent = workspace
for _,h in walkers do
    h:Move(v(1,0,0),false)
end
local frames, checks, checksum, last = 0,0,0,0
for frame=1,180 do
    heartbeat:Wait()
    frames += 1
    if frame % 30==0 then
        local dx = roots[1].Position.X - 4000
        assert(dx > last, "walk stalled")
        last = dx
        for i,root in roots do
            local pos = root.Position
            assert(math.abs(pos.X-4000-dx) < 0.01, "stride "..i)
            assert(pos.Y == 1203 and pos.Z == 4000+(i-48)*6, "height or drift "..i)
            assert(math.abs(root.AssemblyLinearVelocity.X-16) < 0.001, "speed "..i)
            assert(walkers[i]:GetState()==Enum.HumanoidStateType.Running, "state "..i)
            assert(root.CFrame.LookVector.Z < -0.99, "rotation "..i)
            checks += 1
            checksum += i
        end
    end
end
scene:Destroy()
assert(frames==180 and checks==576 and checksum==27936)
print('ROVE_BENCH_WORK {"frames":'..frames..',"checks":'..checks..',"checksum":'..checksum..'}')
return frames,checks,checksum
