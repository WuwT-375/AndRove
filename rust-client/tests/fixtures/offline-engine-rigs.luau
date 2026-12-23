-- Twelve independent rigs, moving skeletal meshes, one ray per frame.
-- Sample positions are binary fractions. Check both motion and ray hits.
local service = game:GetService("AnimationClipProvider")
local run = game:GetService("RunService")
local clip = Instance.new("KeyframeSequence")
clip.Loop = true
for _, t in {0, 2} do
    local key = Instance.new("Keyframe", clip)
    key.Time = t
    local parent = Instance.new("Pose", key)
    parent.Name = "Root"
    for j=1,10 do
        local child = Instance.new("Pose", parent)
        child.Name = "Bone" .. j
        child.CFrame = CFrame.new(0, t, 0)
        child.EasingStyle = Enum.PoseEasingStyle.Linear
        child.EasingDirection = Enum.PoseEasingDirection.In
        parent = child
    end
end
local animation = Instance.new("Animation")
animation.AnimationId = service:RegisterActiveAnimationClip(clip)
local tracks, models, ends = {}, {}, {}
for i=1,12 do
    local model = Instance.new("Model", workspace)
    local root = Instance.new("Part", model)
    root.Name = "Root"
    root.Anchored = true
    root.CFrame = CFrame.new(0,0,5*i)
    local parent = root
    for j=1,10 do
        local child = Instance.new("MeshPart", model)
        child.Name = "Bone" .. j
        child.Size = Vector3.one
        child.CFrame = CFrame.new(2*j,0,5*i)
        local u = Instance.new("Attachment", parent)
        local v = Instance.new("Attachment", child)
        u.Position, v.Position = Vector3.xAxis, -Vector3.xAxis
        local link = Instance.new("AnimationConstraint", child)
        link.Attachment0, link.Attachment1, link.IsKinematic = u, v, true
        parent = child
    end
    local animator = Instance.new("Animator", Instance.new("AnimationController",model))
    local track = animator:LoadAnimation(animation)
    track:Play(0,1,0)
    tracks[i], models[i], ends[i] = track, model, parent
end
local checks, hits, checksum = 0,0,0
for i=1,320 do
    local p = (i % 8) / 4
    for _, track in tracks do track.TimePosition = p end
    run.Heartbeat:Wait()
    for k, part in ends do
        assert(part.Position == Vector3.new(20,p*10,k*5), tostring(part.Position) .. " at " .. i)
        checks += 1
        checksum += part.Position.Y * 2
    end
    local index = i%12+1
    local hit = workspace:Raycast(Vector3.new(20,30,index*5), Vector3.new(0,-50,0))
    assert(hit and hit.Instance == ends[index] and math.abs(hit.Position.Y - p*10 - .5) < 1e-4)
    hits += 1
    if i == 20 then print("MAP_STAGE start 1") end
end
print("MAP_STAGE animated 1")
for _, track in tracks do track:Stop(0) end
run.Heartbeat:Wait()
for _, model in models do model:Destroy() end
clip:Destroy()
animation:Destroy()
print("MAP_STAGE cleared 1")
print('ROVE_BENCH_WORK {"frames":321,"checks":' .. checks .. ',"hits":' .. hits .. ',"checksum":' .. checksum .. '}')
