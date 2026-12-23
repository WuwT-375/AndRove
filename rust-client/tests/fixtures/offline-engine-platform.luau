-- Normal Heartbeats: walk with a belt, jump off it and land after reversal.
local heartbeat=game:GetService("RunService").Heartbeat
local v,cf=Vector3.new,CFrame.new
local scene=Instance.new("Folder")
local belt=Instance.new("Part",scene)
belt.Size=v(128,2,16)
belt.CFrame=cf(4000,1199,4000)
belt.Material=Enum.Material.Brick
belt.Anchored=true
belt.AssemblyLinearVelocity=v(6,0,0)
local model=Instance.new("Model",scene)
local root=Instance.new("Part",model)
root.Name="HumanoidRootPart"
root.Size=v(2,2,1)
root.CFrame=cf(4000,1203,4000)
local h=Instance.new("Humanoid",model)
h.HipHeight=2
h.WalkSpeed=16
h.UseJumpPower=true
h.JumpPower=50
local frames,checks=0,0
local function tick(n)
    for _=1,n do heartbeat:Wait(); frames+=1 end
end
local function near(actual,expected,label)
    assert(math.abs(actual-expected)<0.03,label..": "..tostring(actual))
    checks+=1
end
scene.Parent=workspace
h:Move(Vector3.xAxis,false)
tick(15)
near(root.AssemblyLinearVelocity.X,22,"walking speed")
near(h:GetRelativeVelocityAtFloor().X,16,"walking relative speed")
h:Move(Vector3.zero,false)
local x=root.Position.X
tick(12)
assert(root.Position.X>x+0.4,"stopped following belt")
near(root.AssemblyLinearVelocity.X,6,"belt speed")
near(h:GetRelativeVelocityAtFloor().Magnitude,0,"standing relative speed")
h.Jump=true
tick(2)
belt.AssemblyLinearVelocity=v(-8,0,0)
tick(6)
assert(h.FloorMaterial==Enum.Material.Air and root.Position.Y>1204,"missed jump")
near(root.AssemblyLinearVelocity.X,6,"carried momentum")
near(h:GetRelativeVelocityAtFloor().X,0,"last contact")
tick(45)
assert(h.FloorMaterial==Enum.Material.Brick,"did not land")
near(root.AssemblyLinearVelocity.X,-8,"reversed belt")
near(h:GetRelativeVelocityAtFloor().Magnitude,0,"landed relative speed")
scene:Destroy()
assert(frames==80 and checks==8)
print('ROVE_BENCH_WORK {"frames":'..frames..',"checks":'..checks..'}')
return frames,checks
