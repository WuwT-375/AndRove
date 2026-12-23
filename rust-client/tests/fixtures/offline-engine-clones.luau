-- Clone a live map twice. All sources and both copies remain reachable
-- while measuring. The first template change must not alter the first copy.
local heartbeat=game:GetService("RunService").Heartbeat
local frames, checks, checksum=0,0,0
local function wait(n)
    for _=1,n do heartbeat:Wait();frames+=1 end
end
local function mark(stage)
    print("MAP_STAGE "..stage.." 1")
end
local scene=Instance.new("Folder")
for i=1,6144 do
    local p=Instance.new("Part")
    p.Name="P"..i
    p.Anchored=true
    p.Size=Vector3.new(3,2,3)
    p.CFrame=CFrame.new(3500+5*(i%96),800,6*math.floor(i/96))
    p.Parent=scene
    if i%384==0 then wait(1) end
end
local ref=Instance.new("ObjectValue", scene)
ref.Name="Target"
ref.Value=scene.P1
wait(60)
mark("template")
wait(30)
local a=scene:Clone()
wait(60)
mark("copy")
wait(30)
scene.P1.Transparency=0.5
local b=scene:Clone()
wait(60)
mark("copies")
wait(30)
for _,copy in {a,b} do
    assert(copy.Parent==nil and copy.Target.Value==copy.P1 and copy.P1~=scene.P1)
    assert(copy.P1.Transparency==(if copy==a then 0 else 0.5))
    for _,p in copy:GetChildren() do
        if p:IsA("Part") then
            local i=tonumber(string.sub(p.Name,2))
            assert(p.Anchored and p.Size==Vector3.new(3,2,3) and p.CanCollide)
            assert(p.Position==Vector3.new(3500+5*(i%96),800,6*math.floor(i/96)))
            checks+=1
            checksum+=i
            if checks%384==0 then wait(1) end
        end
    end
end
wait(24)
mark("read")
assert(frames==342 and checks==12288 and checksum==37754880)
print('ROVE_BENCH_WORK {"frames":'..frames..',"checks":'..checks..',"checksum":'..checksum..'}')
return checks,checksum
