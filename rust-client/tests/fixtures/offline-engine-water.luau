-- A flooded dock, a buoy, a weight and a water-level switch.
local heart = game:GetService("RunService").Heartbeat
local terrain = workspace.Terrain
local v, cf = Vector3.new, CFrame.new
local frames, checks = 0, 0
local function tick(n)
    for _ = 1,n do heart:Wait(); frames += 1 end
end
local function check(condition, label)
    assert(condition, label)
    checks += 1
end
local pond, size = cf(5000,1184,5000), v(32,32,32)
terrain:FillBlock(pond, size, Enum.Material.Water)
local dock = Instance.new("Folder", workspace)
local function body(x, density)
    local p = Instance.new("Part", dock)
    p.Size = v(2,2,2)
    p.CFrame = cf(5000+x,1190,5000)
    p.CustomPhysicalProperties = PhysicalProperties.new(density,0,0)
    p.AssemblyLinearVelocity = v(0,-1,0)
    return p, Instance.new("BuoyancySensor",p)
end
local buoy, gauge = body(-6,0.5)
local weight, deep = body(6,4)
local marker, switch = body(0,1)
marker.Anchored = true
local changes = 0
switch.OnSensorOutputChanged:Connect(function()
    changes += 1
end)
check(gauge.FullySubmerged and deep.FullySubmerged, "missing water above both parts")
check(switch.TouchingSurface and switch.FullySubmerged, "anchored gauge dry")
tick(150)
check(math.abs(buoy.Position.Y-1200)<0.15, "buoy at "..buoy.Position.Y)
check(gauge.TouchingSurface and not gauge.FullySubmerged, "wrong water line")
check(weight.Position.Y < 1166 and not deep.TouchingSurface, "weight did not sink")
check(marker.Position.Y == 1190 and switch.FullySubmerged, "anchored marker moved")
local before = changes
terrain:FillBlock(pond, size, Enum.Material.Air)
check(not switch.TouchingSurface and not switch.FullySubmerged, "stale water state")
tick(30)
check(changes > before, "no water sensor event")
check(buoy.Position.Y < 1190 and not gauge.TouchingSurface, "floating after drain")
dock:Destroy()
check(frames == 180, "missing frames")
print('ROVE_BENCH_WORK {"frames":'..frames..',"checks":'..checks..'}')
