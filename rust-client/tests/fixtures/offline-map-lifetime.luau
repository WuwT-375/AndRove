-- Repeat the same map lifecycle with one retained handle per round.
-- No forced GC or physics overrides. The worker samples memory at each stage.
local heartbeat = game:GetService("RunService").Heartbeat
local frames, created, rounds = 0,0,3
local keep = {}
local function waitFrames(n)
    for _=1,n do heartbeat:Wait(); frames+=1 end
end
local function mark(stage,i)
    print("MAP_STAGE "..stage.." "..i)
end
local function loadMap(round)
    local map = Instance.new("Folder")
    map.Name = "Map"..round
    for i=1,4096 do
        local p=Instance.new("Part")
        p.Anchored=true
        p.CFrame=CFrame.new((i%64)*5,700,math.floor(i/64)*5)
        p.Parent=map
        local v=Instance.new("IntValue",p)
        v.Value=i
        created+=2
        if i==1 then keep[round]=p end
        if i%512==0 then waitFrames(1) end
    end
    map.Parent=workspace
    assert(#map:GetDescendants()==8192)
    waitFrames(30)
    mark("loaded",round)
    waitFrames(30)
    map:Destroy()
end
waitFrames(30)
mark("start",0)
waitFrames(30)
for i=1,rounds do
    loadMap(i)
    waitFrames(30)
    mark("destroyed",i)
    waitFrames(360)
    for _,p in keep do
        assert(p.Parent==nil and p.Position.Y==700 and #p:GetChildren()==0)
        assert(not pcall(function() p.Parent=workspace end))
    end
    assert(not workspace:FindFirstChild("Map"..i))
    mark("settled",i)
    if i < rounds then waitFrames(30) end
end
assert(frames==1494 and created==24576)
print('ROVE_BENCH_WORK {"frames":'..frames..',"created":'..created..',"rounds":'..rounds..'}')
return frames,created
