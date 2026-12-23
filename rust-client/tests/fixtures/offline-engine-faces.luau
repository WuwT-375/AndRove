-- Fixed-work avatar idle animation scene. Generated locally, no assets required.
local service = game:GetService("AnimationClipProvider")
local run = game:GetService("RunService")
local names = {
    "JawDrop", "JawLeft", "JawRight", "LeftEyeClosed", "RightEyeClosed", "EyesLookDown",
    "EyesLookLeft", "EyesLookRight", "EyesLookUp", "LeftBrowLowerer", "RightBrowLowerer",
    "LeftCheekPuff", "RightCheekPuff", "LeftDimpler", "RightDimpler", "MouthLeft",
    "MouthRight", "LeftLipCornerPuller", "RightLipCornerPuller", "LeftLipStretcher",
    "RightLipStretcher", "LeftUpperLipRaiser", "RightUpperLipRaiser", "TongueOut",
    "TongueUp", "TongueDown", "Pucker", "LeftCheekRaiser", "RightCheekRaiser",
    "LeftInnerBrowRaiser", "RightInnerBrowRaiser", "ChinRaiser",
}
local clip = Instance.new("KeyframeSequence")
clip.Loop = true
for _, t in {0, 2} do
    local frame = Instance.new("Keyframe", clip)
    frame.Time = t
    local head = Instance.new("Pose", frame)
    head.Name = "Head"
    local controls = Instance.new("Folder", head)
    controls.Name = "FaceControls"
    for n, property in names do
        local channel = Instance.new("NumberPose", controls)
        channel.Name = property
        channel.Value = if n == 1 or n % 8 == 0 then t/2 else 0
    end
end
local asset = Instance.new("Animation")
asset.AnimationId = service:RegisterActiveAnimationClip(clip)
local tracks, faces, models = {}, {}, {}
for i=1,12 do
    local model = Instance.new("Model", workspace)
    local head = Instance.new("Part", model)
    head.Name = "Head"
    head.Anchored = true
    head.Position = Vector3.new(5*i, 0, 0)
    faces[i] = Instance.new("FaceControls", head)
    local animator = Instance.new("Animator", Instance.new("AnimationController", model))
    local track = animator:LoadAnimation(asset)
    track:Play(0,1,0)
    models[i], tracks[i] = model, track
end
local checks = 0
for i=1,320 do
    local p = (i % 8) / 8
    for n,track in tracks do
        track.TimePosition = p * 2
        if i % 40 == 0 then faces[n].JawLeft = 1 end
    end
    run.Heartbeat:Wait()
    for _,face in faces do
        assert(face.JawDrop == p and face.JawLeft == 0 and face.EyesLookRight == p)
        checks += 1
    end
    if i == 20 then print("MAP_STAGE start 1") end
end
print("MAP_STAGE animated 1")
for _, track in tracks do track:Stop(0) end
run.Heartbeat:Wait()
for i, model in models do
    assert(faces[i].JawDrop == 0 and faces[i].JawLeft == 0)
    model:Destroy()
end
asset:Destroy()
clip:Destroy()
print("MAP_STAGE cleared 1")
print('ROVE_BENCH_WORK {"frames":321,"checks":' .. checks .. '}')
