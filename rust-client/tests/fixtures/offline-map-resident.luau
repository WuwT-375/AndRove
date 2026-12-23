-- Keep every part alive. Measure held memory both before and after
-- scripts have read all transforms. No forced GC or manual physics step.
local heartbeat=game:GetService("RunService").Heartbeat
local frames,checks,checksum=0,0,0
local function wait(n)
    for _=1,n do heartbeat:Wait(); frames+=1 end
end
local function mark(stage)
    print("MAP_STAGE "..stage.." 1")
end
local scene=Instance.new("Folder")
local parts={}
wait(20)
mark("start")
wait(10)
for i=1,12288 do
    local p=Instance.new("Part")
    p.Anchored=true
    p.Size=Vector3.new(3,2,1)
    p.CFrame=CFrame.new(2500+5*(i%128),700,5*math.floor(i/128))*CFrame.Angles(0,(i%32)/32,0)
    p.Parent=scene
    parts[i]=p
    if i%384==0 then wait(1) end
end
scene.Parent=workspace
wait(75)
mark("loaded")
wait(10)
for i,p in parts do
    local pos=p.Position
    assert(pos.X==2500+5*(i%128) and pos.Z==5*math.floor(i/128) and pos.Y==700)
    local cf=p.CFrame
    assert(cf.Position==pos and math.abs(cf.LookVector.Z+math.cos((i%32)/32))<0.0005)
    assert(p.Size==Vector3.new(3,2,1) and p.Anchored)
    checks+=1
    checksum+=i
    if i%512==0 then wait(1) end
end
wait(75)
mark("read")
wait(15)
assert(#scene:GetChildren()==12288 and #parts==12288)
assert(checks==12288 and checksum==75503616 and frames==261)
scene:Destroy()
print('ROVE_BENCH_WORK {"frames":'..frames..',"checks":'..checks..',"checksum":'..checksum..'}')
return checks,checksum
