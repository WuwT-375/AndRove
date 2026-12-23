-- Far-away anchored scenery changes while eight NPCs share a local bridge.
-- The route stays clear until one of those parts actually enters the corridor.
local pfs = game:GetService("PathfindingService")
local beat = game:GetService("RunService").Heartbeat
local root = Instance.new("Folder")
local v = Vector3.new
local frames, checks = 0, 0
local function tick(n)
    for i=1,n do beat:Wait(); frames+=1 end
end
local function make(pos, size)
    local p = Instance.new("Part",root)
    p.Anchored = true
    p.Size = size
    p.Position = pos
    return p
end
local door
for i=1,4096 do
    door = make(v(8000+4*(i%64),800,4*math.floor(i/64)),v(4,8,4))
    if i%256==0 then tick(1) end
end
local origin = v(4000,800,0)
make(origin-v(0,1,0),v(80,2,16))
local home = door.Position
root.Parent = workspace
local paths, blocked, clear = {}, {}, {}
for i=1,8 do
    local p = pfs:CreatePath({AgentCanJump=false})
    p:ComputeAsync(origin-v(28,0,0),origin+v(28,0,0))
    assert(p.Status==Enum.PathStatus.Success)
    p.Blocked:Connect(function(n) assert(not blocked[i]); blocked[i]=n end)
    p.Unblocked:Connect(function(n) assert(not clear[i]); clear[i]=n end)
    checks += 1
    paths[i]=p
end
tick(24)
print("MAP_STAGE start 1")
for i=1,120 do
    door.Position = home+v(i%2,0,0)
    tick(1)
end
print("MAP_STAGE distant 1")
for i=1,8 do assert(not blocked[i] and not clear[i]); checks+=1 end
door.Position = origin+v(0,4,0)
tick(24)
for i,p in ipairs(paths) do
    assert(blocked[i] and p:CheckOcclusionAsync(1)==blocked[i] and not clear[i])
    checks+=1
end
door.Position = home
tick(24)
for i,p in ipairs(paths) do
    assert(clear[i]==blocked[i] and p:CheckOcclusionAsync(1)==-1)
    checks+=1
    p:Destroy()
end
print("MAP_STAGE cleared 1")
root:Destroy()
print('ROVE_BENCH_WORK {"frames":'..frames..',"checks":'..checks..'}')
return frames, checks
