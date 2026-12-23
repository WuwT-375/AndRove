-- Equal work for static two-pontoon craft. Verify both sides before and
-- after breaking their welds, including a ballast change on the right side.
local t, v, cf = workspace.Terrain, Vector3.new, CFrame.new
local heart = game:GetService("RunService").Heartbeat
local frames, checks = 0, 0
local function tick(n)
    for _ = 1,n do heart:Wait(); frames += 1 end
end
local pond, size = cf(5000,1184,5000), v(112,32,112)
local group = Instance.new("Folder")
t:FillBlock(pond,size,Enum.Material.Water)
local function pontoon(x,z)
    local p = Instance.new("Part",group)
    p.Size = v(2,2,2)
    p.Position = v(x,1200,z)
    p.CustomPhysicalProperties = PhysicalProperties.new(.5,0,0)
    return p
end
local boats = {}
for i=0,63 do
    local x,z = 4958+12*(i%8),4958+12*math.floor(i/8)
    local a,b = pontoon(x-3,z),pontoon(x+3,z)
    a.RootPriority = 100
    local w = Instance.new("WeldConstraint",a)
    w.Part0, w.Part1 = a,b
    boats[i+1] = {a,b,w}
end
group.Parent = workspace
local function balanced()
    for _,row in ipairs(boats) do
        for i=1,2 do
            local p = row[i]
            assert(math.abs(p.Position.Y-1200)<.01 and p.AssemblyLinearVelocity.Magnitude<.01,"not balanced")
            checks += 1
        end
    end
end
tick(24)
balanced()
print("MAP_STAGE start 1")
tick(150)
print("MAP_STAGE idle 1")
balanced()
for _,row in ipairs(boats) do
    row[2].CustomPhysicalProperties = PhysicalProperties.new(2,0,0)
end
tick(4)
for _,row in ipairs(boats) do
    assert(row[2].Position.Y < row[1].Position.Y-.02, "no roll")
    checks += 1
    row[3]:Destroy()
end
tick(16)
for _,row in ipairs(boats) do
    assert(row[2].Position.Y < row[1].Position.Y-1, "did not split")
    checks += 1
end
print("MAP_STAGE cleared 1")
group:Destroy()
t:FillBlock(pond,size,Enum.Material.Air)
print('ROVE_BENCH_WORK {"frames":'..frames..',"checks":'..checks..'}')
