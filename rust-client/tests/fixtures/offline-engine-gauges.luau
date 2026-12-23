-- Four readers share each level gauge: the water changes once every 24 frames.
local heart = game:GetService("RunService").Heartbeat
local t, v, cf = workspace.Terrain, Vector3.new, CFrame.new
local gauges = {}
local group = Instance.new("Folder",workspace)
for i=0,63 do
    local p = Instance.new("Part",group)
    p.Anchored = true
    p.Size = v(2,2,2)
    p.Position = v(4964+10*(i%8),1190,4964+10*math.floor(i/8))
    gauges[i+1] = Instance.new("BuoyancySensor",p)
end
local frames,checks = 0,0
local function fill(wet)
    t:FillBlock(cf(5000,1184,5000),v(96,32,96),wet and Enum.Material.Water or Enum.Material.Air)
end
local function read(wet)
    for _,g in ipairs(gauges) do
        for reader=1,4 do
            assert(g.FullySubmerged==wet and g.TouchingSurface==wet,"stale water level")
            checks += 2
        end
    end
    heart:Wait()
    frames += 1
end
fill(true)
for _=1,8 do read(true) end
print("MAP_STAGE start 1")
for phase=1,6 do
    local wet = phase%2==0
    fill(wet)
    for _=1,24 do read(wet) end
end
print("MAP_STAGE reads 1")
fill(false)
for _=1,8 do read(false) end
group:Destroy()
print("MAP_STAGE cleared 1")
print('ROVE_BENCH_WORK {"frames":'..frames..',"checks":'..checks..'}')
