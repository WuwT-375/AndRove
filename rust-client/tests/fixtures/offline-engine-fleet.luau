-- Equal-work engine benchmark: the automatic frame loop, no manual steps.
-- Check every body instead of using elapsed time as a proxy for movement.
local heartbeat = game:GetService("RunService").Heartbeat
-- Keep the fleet out of the running world until all its parts exist.
local scene = Instance.new("Folder")
local gravity = workspace.Gravity
workspace.Gravity = 0
local fleet = {}
for i = 1,320 do
    local p = Instance.new("Part")
    p.CanCollide = false
    p.CanTouch = true
    p.Size = Vector3.new(2,2,2)
    p.CFrame = CFrame.new(4000+6*((i-1)%20),1200,4000+6*math.floor((i-1)/20))
    p.Parent = scene
    p.AssemblyLinearVelocity = Vector3.new(3,0,0)
    p.AssemblyAngularVelocity = Vector3.new(0,0,0.25)
    fleet[i] = p
end

scene.Parent = workspace
local frames, checks, checksum, last = 0,0,0,0
for frame = 1,180 do
    heartbeat:Wait()
    frames += 1
    if frame % 30 == 0 then
        local dx = fleet[1].Position.X - 4000
        assert(dx > last, "fleet stalled")
        last = dx
        for i,p in fleet do
            local pos = p.Position
            local x = math.round((pos.X - 4000 - dx)/6)
            local z = math.round((pos.Z - 4000)/6)
            assert(z*20+x+1 == i and pos.Y == 1200,"grid "..i)
            if math.abs(pos.X-4000-dx-6*x) >= 0.002 then
                error(("spacing X %d: start=%f current=%f observed=%f"):format(
                    i,dx,fleet[1].Position.X-4000,pos.X-4000-6*x))
            end
            assert(math.abs(pos.Z-4000-6*z) < 0.002,"spacing Z "..i)
            assert((p.CFrame.Position-pos).Magnitude < 0.001,"frame "..i)
            assert(math.abs(p.AssemblyLinearVelocity.X-3) < 0.001,"speed "..i)
            assert(math.abs(p.AssemblyAngularVelocity.Z-0.25) < 0.001,"spin "..i)
            assert(#p:GetTouchingParts()==0,"touch "..i)
            checksum += z*20+x+1
            checks += 1
        end
        assert(fleet[1].Position.X - 4000 == dx, "physics advanced during sample")
    end
end
scene:Destroy()
workspace.Gravity = gravity
assert(frames == 180 and checks == 1920 and checksum == 308160)
print('ROVE_BENCH_WORK {"frames":'..frames..',"checks":'..checks..',"checksum":'..checksum..'}')
return frames, checks, checksum
