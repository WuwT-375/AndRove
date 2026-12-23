-- A crowded pond. Observe settling, an idle period and simultaneous drainage.
local heart = game:GetService("RunService").Heartbeat
local t, v, cf = workspace.Terrain, Vector3.new, CFrame.new
local frames, checks = 0,0
local function tick(n)
    for _ = 1,n do heart:Wait(); frames+=1 end
end
local pond, size = cf(5000,1184,5000), v(96,32,96)
local group = Instance.new("Folder")
local crowd, buoys = {},{}
t:FillBlock(pond,size,Enum.Material.Water)
for i=0,63 do
    local x = 4964+10*(i%8)
    local z = 4964+10*math.floor(i/8)
    local rig = Instance.new("Model",group)
    local root = Instance.new("Part",rig)
    root.Name = "HumanoidRootPart"
    root.CanCollide = false
    root.Size = v(2,2,1)
    root.Position = v(x,1190,z)
    local h = Instance.new("Humanoid",rig)
    h.HipHeight = 2
    crowd[i+1] = h
    local buoy = Instance.new("Part",group)
    buoy.Size = v(2,2,2)
    buoy.Position = v(x+4,1200,z)
    buoy.CustomPhysicalProperties = PhysicalProperties.new(.5,0,0)
    buoys[i+1] = buoy
end
group.Parent = workspace
local function verify()
    for i,h in ipairs(crowd) do
        assert(h:GetState().Name=="Swimming" and math.abs(h.Parent.HumanoidRootPart.Position.Y-1190)<.01)
        assert(math.abs(buoys[i].Position.Y-1200)<.01)
        checks += 2
    end
end
tick(24)
verify()
print("MAP_STAGE start 1")
tick(150)
print("MAP_STAGE idle 1")
verify()
t:FillBlock(pond,size,Enum.Material.Air)
tick(20)
for i,h in ipairs(crowd) do
    assert(h:GetState().Name=="Freefall" and h.Parent.HumanoidRootPart.Position.Y<1185)
    assert(buoys[i].Position.Y<1195)
    checks += 2
end
print("MAP_STAGE cleared 1")
group:Destroy()
print('ROVE_BENCH_WORK {"frames":'..frames..',"checks":'..checks..'}')
