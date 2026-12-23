-- Local character regression scene, driven by normal client Heartbeats.
local heartbeat=game:GetService("RunService").Heartbeat
local v, cf=Vector3.new,CFrame.new
local scene=Instance.new("Folder")
local origin=cf(3000,1200,3000)
local function block(x,y,z,sx,sy,sz,kind)
    local p=Instance.new(kind or "Part",scene)
    p.Size=v(sx,sy,sz)
    p.CFrame=origin*cf(x,y,z)
    p.Anchored=true
    return p
end
local function actor(z)
    local model=Instance.new("Model",scene)
    local root=Instance.new("Part",model)
    root.Name="HumanoidRootPart"
    root.Size=v(2,2,1)
    root.CFrame=origin*cf(0,3,z)
    local h=Instance.new("Humanoid",model)
    h.HipHeight=2
    h.WalkSpeed=16
    return h,root
end
block(0,-1,0,200,2,120)
local stair=block(20,0.75,-30,32,1.5,8)
stair.Material=Enum.Material.Brick
block(20,0.75,-15,32,1.5,8)
local roof=block(12,5.5,-15,32,0.2,8)
local ramp=block(22,10,0,8,20,40,"WedgePart")
ramp.CFrame=ramp.CFrame*CFrame.Angles(0,math.pi/2,0)
ramp.Material=Enum.Material.Slate
block(5,20,15,2,40,2,"TrussPart")
block(5,5,30,0.1,10,8)
local a,pa=actor(-30)
local b,pb=actor(-15)
local c,pc=actor(0)
local d,pd=actor(15)
local e,pe=actor(30)
local speeds={}
d.Climbing:Connect(function(s) table.insert(speeds,s) end)
e.WalkSpeed=200
scene.Parent=workspace
for _,h in {a,b,c,d,e} do h:Move(Vector3.xAxis,false) end
local frames,checks=0,0
local function tick(n)
    for _=1,n do heartbeat:Wait(); frames+=1 end
end
local function check(value, label, observed)
    assert(value,label..": "..tostring(observed))
    checks+=1
end
local function rel(part) return part.Position-origin.Position end
tick(45)
check(rel(pa).X>9 and math.abs(rel(pa).Y-4.5)<0.05,"stair",rel(pa))
check(a.FloorMaterial==Enum.Material.Brick,"step surface",a.FloorMaterial)
check(rel(pb).X<=4.01 and math.abs(rel(pb).Y-3)<0.05,"headroom",rel(pb))
check(rel(pc).X>9 and math.abs(rel(pc).Y-3-0.5*(rel(pc).X-2))<0.6,"ramp",rel(pc))
check(c.FloorMaterial==Enum.Material.Slate,"ramp surface",c.FloorMaterial)
check(d:GetState()==Enum.HumanoidStateType.Climbing and rel(pd).Y>7,"climb",rel(pd))
check(math.abs(rel(pe).X-4.2)<0.02,"thin wall",rel(pe))
check(pa.CFrame.LookVector.X>0.98,"turn",pa.CFrame.LookVector)
roof:Destroy()
d:Move(Vector3.zero,false)
a.Jump=true
tick(8)
check(a.FloorMaterial==Enum.Material.Air and rel(pa).Y>5,"takeoff",rel(pa))
local y=rel(pd).Y
tick(10)
check(math.abs(rel(pd).Y-y)<0.02,"hang",rel(pd))
check(#speeds==2 and math.abs(speeds[1]-11.2)<0.01 and speeds[2]==0,"speeds",table.concat(speeds,","))
check(rel(pb).X>6 and math.abs(rel(pb).Y-4.5)<0.05,"clearance",rel(pb))
d:Move(Vector3.xAxis,false)
d.Jump=true
tick(4)
check(d:GetState()~=Enum.HumanoidStateType.Climbing and rel(pd).Y>y+1,"release",rel(pd))
tick(30)
check(a.FloorMaterial==Enum.Material.Brick and math.abs(rel(pa).Y-4.5)<0.05,"land",rel(pa))
scene:Destroy()
assert(frames==97 and checks==14)
print('ROVE_BENCH_WORK {"frames":'..frames..',"checks":'..checks..'}')
return frames,checks
