-- A scenery script revisits an entire map in batches. The first pose in
-- each batch is written twice: the second write must not re-fire changes.
local heartbeat = game:GetService("RunService").Heartbeat
local frames = 0
local function step()
    heartbeat:Wait()
    frames += 1
end
local scene=Instance.new("Folder")
local parts={}
for i=1,6144 do
    local p=Instance.new("Part")
    p.Anchored=true
    p.Size=Vector3.new(4,1,5)
    p.CFrame=CFrame.new(3000+6*(i%96),700,6*math.floor(i/96))
    p.Parent=scene
    parts[i]=p
    if i%384==0 then step() end
end
scene.Parent=workspace
local events, checks, checksum=0,0,0
for i=1,#parts,192 do
    parts[i]:GetPropertyChangedSignal("CFrame"):Connect(function() events+=1 end)
end
for pass=1,4 do
    local height = 700 + pass*2
    for i,p in parts do
        local x,z=3000+6*(i%96),6*math.floor(i/96)
        local pose=CFrame.new(x,height,z)
        p.CFrame=pose
        if i%192==1 then p.CFrame=pose end
        assert(p.Position==Vector3.new(x,height,z) and p.CFrame==pose,"wrong transform "..i)
        checks+=1
        checksum+=i
        if i%192==0 then step() end
    end
end
for _=1,12 do step() end
assert(frames==156)
assert(events==128, "wrong event count: "..events)
assert(checks==24576 and checksum==75509760)
assert(#scene:GetChildren()==6144)
scene:Destroy()
print('ROVE_BENCH_WORK {"frames":'..frames..',"events":'..events..',"checks":'..checks..',"checksum":'..checksum..'}')
return events, checks, checksum
