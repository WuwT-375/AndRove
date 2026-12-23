-- Dive to a target, change speed, and return to the dock floor after draining.
local heart = game:GetService("RunService").Heartbeat
local t, v, cf = workspace.Terrain, Vector3.new, CFrame.new
local frames, checks = 0,0
local function tick(n)
    for _ = 1,n do heart:Wait(); frames += 1 end
end
local function check(ok, reason)
    assert(ok,reason)
    checks += 1
end
local surface = cf(5000,1184,5000)
local size = v(64,32,64)
t:FillBlock(surface,size,Enum.Material.Water)
local rig = Instance.new("Model")
local root = Instance.new("Part",rig)
root.Name = "HumanoidRootPart"
root.CanCollide = false
root.Size = v(2,2,1)
root.Position = v(5000,1190,5000)
local dock = Instance.new("Part",workspace)
dock.Anchored = true
dock.Size = v(64,2,64)
dock.Position = v(5000,1167,5000)
local h = Instance.new("Humanoid",rig)
h.WalkSpeed, h.HipHeight = 16,2
local finished, speeds, states = {},{},{}
h.MoveToFinished:Connect(function(ok) table.insert(finished,ok) end)
h.Swimming:Connect(function(speed) table.insert(speeds,speed) end)
h.StateChanged:Connect(function(_,new) table.insert(states,new.Name) end)
rig.Parent = workspace
tick(6)
check(h:GetState().Name=="Swimming","idle swimmer "..h:GetState().Name)
check(h.FloorMaterial==Enum.Material.Air,"water isn't a floor")
local goal = v(5000,1179,5000)
h:MoveTo(goal)
tick(6)
check(#finished==0 and root.Position.Y<1190 and root.Position.Y>1181,"premature arrival")
check(math.abs(root.AssemblyLinearVelocity.Y+14)<0.01,"dive speed")
tick(60)
check(#finished==1 and finished[1] and (root.Position-goal).Magnitude<1.51,"goal not reached")
check(root.AssemblyLinearVelocity.Magnitude<0.01,"residual motion")
h:Move(v(1,0,0),false)
tick(12)
check(root.Position.X>5001 and math.abs(speeds[#speeds]-14)<0.01,"forward stroke")
h.WalkSpeed = 8
tick(6)
check(math.abs(speeds[#speeds]-7)<0.01,"speed change")
h:Move(Vector3.zero)
tick(6)
check(speeds[#speeds]==0 and #states==1,"idle events")
t:FillBlock(surface,size,Enum.Material.Air)
tick(5)
check(h:GetState().Name=="Freefall","did not leave water")
tick(35)
check(h:GetState().Name=="Running" and math.abs(root.Position.Y-1171)<0.1,"did not land")
check(#finished==1 and states[1]=="Swimming" and states[2]=="Freefall","state events")
rig:Destroy()
dock:Destroy()
print('ROVE_BENCH_WORK {"frames":'..frames..',"checks":'..checks..'}')
