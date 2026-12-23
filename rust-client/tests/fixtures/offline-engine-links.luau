-- Two island docks connected by a one-way ferry and a passenger lift.
-- The game handles the crossing. The engine supplies the route and reports
-- when it changes, even if the script never calls CheckOcclusionAsync.
local heart = game:GetService("RunService").Heartbeat
local pfs = game:GetService("PathfindingService")
local t = workspace.Terrain
local v, cf = Vector3.new, CFrame.new
local root = Instance.new("Folder", workspace)
local origin = v(5000,1200,5000)
local frames, checks = 0, 0
local function tick()
    for i = 1, 18 do heart:Wait(); frames += 1 end
end
local function check(ok, msg)
    assert(ok, msg)
    checks += 1
end
local function deck(pos, size)
    local p = Instance.new("Part",root)
    p.Anchored = true
    p.Size = size
    p.Position = pos
    return p
end
local function stop(p)
    local a = Instance.new("Attachment",p)
    a.Position = Vector3.yAxis
    return a
end
local function link(name,a,b)
    local l = Instance.new("PathfindingLink",root)
    l.Label, l.Attachment0, l.Attachment1 = name,a,b
    return l
end
local west = stop(deck(origin+v(-32,-1,0),v(20,2,16)))
local east = stop(deck(origin+v(32,-1,0),v(20,2,16)))
local penthouse = stop(deck(origin+v(32,23,0),v(20,2,16)))
local ferry = link("BoardFerry",west,east)
local lift = link("CallLift",east,penthouse)
ferry.IsBidirectional = false
local path = pfs:CreatePath({AgentCanJump=false, WaypointSpacing=1})
local a,b = west.WorldPosition,penthouse.WorldPosition
path:ComputeAsync(b,a)
check(path.Status == Enum.PathStatus.NoPath,"one-way crossing")
path:ComputeAsync(a,b)
check(path.Status == Enum.PathStatus.Success,"missing ferry to lift route")
local points = path:GetWaypoints()
check(#points == 3, "transfer got extra steps")
local passenger = deck(a+v(0,1,0),v(1,2,1))
passenger.CanCollide = false
for i, name in ipairs({"BoardFerry","CallLift"}) do
    local p = points[i]
    check(p.Action == Enum.PathWaypointAction.Custom and p.Label == name, "boarding action")
    check(passenger.Position == p.Position+Vector3.yAxis, "wrong dock")
    passenger.Position = points[i+1].Position+Vector3.yAxis
end
check(passenger.Position == b+Vector3.yAxis, "missed arrival")
local hits, clears = {}, {}
path.Blocked:Connect(function(idx) table.insert(hits,idx) end)
path.Unblocked:Connect(function(idx) table.insert(clears,idx) end)
tick()
check(#hits==0 and #clears==0, "unexpected blockage")
lift.Attachment1 = nil
tick()
check(#hits==1 and hits[1]==3, "broken lift did not block waypoint 3")
lift.Attachment1 = penthouse
tick()
check(#clears==1 and clears[1]==3, "lift did not reopen")
ferry.Parent = nil
tick()
check(#hits==2 and hits[2]==2, "closed ferry did not block waypoint 2")
ferry.Parent = root
tick()
check(#clears==2 and clears[2]==2, "ferry did not reopen")

-- Reuse the path across a solid causeway. A break in its center must
-- trigger one event, and refilling it must undo that same blockage.
local bridge = cf(origin + v(0,-2,40))
t:FillBlock(bridge,v(64,4,16),Enum.Material.Grass)
path:ComputeAsync(origin+v(-24,0,40),origin+v(24,0,40))
check(path.Status == Enum.PathStatus.Success, "terrain causeway missing")
t:FillBlock(bridge,v(16,4,16),Enum.Material.Air)
tick()
check(#hits==3 and hits[3]>2 and #clears==2,"gap missed")
t:FillBlock(bridge,v(16,4,16),Enum.Material.Grass)
tick()
check(#clears==3 and clears[3]==hits[3], "causeway unavailable after repair")
path:Destroy()
root:Destroy()
t:FillBlock(bridge,v(64,4,16),Enum.Material.Air)
check(frames == 126, "missed frames")
print('ROVE_BENCH_WORK {"frames":'..frames..',"checks":'..checks..'}')
return frames, checks
