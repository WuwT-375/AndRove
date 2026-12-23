-- One moving part, one permanent contact and a late sensor alternating
-- between two regions. All other passive sensors stay far from the action.
local model = Instance.new("Folder")
local run = game:GetService("RunService")
local v = Vector3.new
local gravity = workspace.Gravity
workspace.Gravity = 0
local function part(x)
    local p = Instance.new("Part")
    p.Size = v(2,2,2)
    p.CanCollide = false
    p.CFrame = CFrame.new(x,1600,0)
    p.Parent = model
    return p
end
local probe = part(0)
for i=1,2048 do part(1000+i*5) end
local always, far = part(1),part(-100)
probe.AssemblyLinearVelocity = v(.1,0,0)
local frames, contacts, checksum = 0,0,0
model.Parent = workspace
local previous = 0
for i=1,180 do
    local inside = (i-1)%30 < 15
    if (i-1)%15 == 0 then
        far.Position = v(inside and -1 or -100,1600,0)
    end
    run.Heartbeat:Wait()
    local hits = probe:GetTouchingParts()
    assert(#hits == (inside and 2 or 1) and table.find(hits,always),"permanent contact")
    assert((table.find(hits,far)~=nil)==inside,"last sensor")
    if i%15==0 then
        assert(probe.Position.X>previous,"missing motion")
        previous = probe.Position.X
    end
    contacts += #hits
    frames += 1
    checksum += i * #hits
end
model:Destroy()
workspace.Gravity = gravity
assert(frames==180 and contacts==270 and checksum==23760,"counts")
print('ROVE_BENCH_WORK {"frames":'..frames..',"contacts":'..contacts..',"checksum":'..checksum..'}')
return frames, contacts, checksum
