-- A sleeping loose part stays solid beneath a non-colliding character root.
local heartbeat=game:GetService("RunService").Heartbeat
local v,cf=Vector3.new,CFrame.new
local scene=Instance.new("Folder")
local function part(y,sy)
    local p=Instance.new("Part",scene)
    p.Size=v(40,sy,32)
    p.CFrame=cf(5000,y,5000)
    return p
end
local ground=part(1199,2)
ground.Anchored=true
ground.Material=Enum.Material.Brick
local platform=part(1201,2)
platform.Material=Enum.Material.Slate
platform.AssemblyLinearVelocity=v(0,-1,0)
local model=Instance.new("Model",scene)
local root=Instance.new("Part",model)
root.Name="HumanoidRootPart"
root.Size=v(2,2,1)
root.CFrame=cf(5000,1205,5000)
root.CanCollide=false
local h=Instance.new("Humanoid",model)
h.HipHeight=2
h.UseJumpPower=true
h.JumpPower=50
local frames,checks=0,0
local function tick(n)
    for _=1,n do heartbeat:Wait();frames+=1 end
end
local function support(y,material)
    assert(math.abs(root.Position.Y-y)<0.05,tostring(root.Position))
    assert(h.FloorMaterial==material,tostring(h.FloorMaterial))
    checks+=1
end
scene.Parent=workspace
h:Move(Vector3.xAxis,false)
tick(6)
h:Move(Vector3.zero,false)
tick(24)
support(1205,Enum.Material.Slate)
h.Jump=true
tick(6)
assert(root.Position.Y>1207 and h.FloorMaterial==Enum.Material.Air,"jump")
tick(60)
support(1205,Enum.Material.Slate)
platform:Destroy()
tick(30)
support(1203,Enum.Material.Brick)
scene:Destroy()
assert(frames==126 and checks==3)
print('ROVE_BENCH_WORK {"frames":'..frames..',"checks":'..checks..'}')
return frames,checks
