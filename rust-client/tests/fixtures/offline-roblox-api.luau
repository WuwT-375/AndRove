-- Ordinary client-side Roblox APIs. No external data or assets required.
local checks, checksum = 0, 0
local function check(value, label)
    assert(value, label)
    checks += 1
end

local dark = Color3.fromHex("181820")
local light = Color3.fromHex("fafafa")
local accent = Color3.fromHex("26b0ff")
check(dark:GetLuminance() < 0.02, "dark theme")
check(dark:GetContrastRatio(light) > 15, "contrast ratio")
check(dark:GetContrastingColor(accent, light, dark) == light, "light label")
check(light:GetContrastingColor() == Color3.new(), "black label")
check(Vector3.new(120, 1, 3):isClose(Vector3.new(120.001, 1, 3)), "vector tolerance")
checksum += math.floor(Color3.new():GetContrastRatio(Color3.new(1,1,1)))

local runService = game:GetService("RunService")
local heartbeat = runService.Heartbeat
local desc = Instance.new("HumanoidDescription")
local edits, equipped = {}, nil
desc.EmotesChanged:Connect(function(snapshot) table.insert(edits, snapshot) end)
desc.EquippedEmotesChanged:Connect(function(slots) equipped = slots end)
desc:AddEmote("Salute", 3360689775)
desc:AddEmote("Salute", 4849495710)
desc:SetEquippedEmotes({"Salute"})
local clone = desc:Clone()
desc:RemoveEmote("Salute")
desc:RemoveEmote("Missing")
heartbeat:Wait()
check(#edits == 3 and edits[1].Salute[1] == 3360689775, "emote change snapshots")
check(#edits[2].Salute == 2 and not edits[3].Salute, "remove entire group")
check(equipped[1].Name == "Salute" and equipped[1].Slot == 1, "equipped event")
check(#clone:GetEmotes().Salute == 2 and not desc:GetEmotes().Salute, "independent copy")
check(clone:GetEquippedEmotes()[1].Name == "Salute", "equipped snapshot")
checksum += #edits + equipped[1].Slot
clone:Destroy()
desc:Destroy()

local t, m = workspace.Terrain, Enum.Material
local vi = Vector3int16.new
local origin = vi(1000,1000,1000)
local corner = t:CellCornerToWorld(1000,1000,1000)
check(typeof(t.MaxExtents) == "Region3int16" and t.IsSmooth, "smooth extents")
check(corner == Vector3.new(4000,4000,4000), "cell corner")
local region = Region3.new(corner, corner + Vector3.new(12,4,4))
local cells = Region3int16.new(origin, vi(1003,1001,1001))
local before = t:CopyRegion(cells)
local rockTint = t:GetMaterialColor(m.Rock)
t:SetMaterialSlot(39, m.Rock, "", accent)
t:SetMaterialColor(m.Rock, light)
local mat, variant, tint = t:GetMaterialSlot(39)
check(mat == m.Rock and variant == "" and tint == accent, "custom slot")
check(t:GetMaterialColor(m.Rock) == light, "independent default slot")
t:WriteVoxelChannels(region, 4, {
    SolidMaterialIndex = {{{39}},{{0}},{{0}}},
    SolidOccupancy = {{{0.5}},{{0}},{{0}}},
    LiquidOccupancy = {{{0.25}},{{0}},{{1}}},
})
local saved = t:CopyRegion(cells)
check(saved.SizeInCells == Vector3.new(3,1,1), "region dimensions")
t:FillRegion(region, 4, m.Sand)
t:PasteRegion(saved, origin, false)
local a = t:ReadVoxelChannels(region, 4, {"SolidMaterialIndex","SolidOccupancy","LiquidOccupancy"})
check(a.Size == saved.SizeInCells and not a.SolidMaterial, "only requested channels")
check(a.SolidMaterialIndex[1][1][1] == 39 and a.SolidMaterialIndex[2][1][1] == 6, "paste preserves nonempty")
check(math.abs(a.SolidOccupancy[1][1][1]-0.5)<0.005, "solid channel")
check(math.abs(a.LiquidOccupancy[1][1][1]-0.25)<0.005, "mixed liquid channel")
t:PasteRegion(saved, origin, true)
t:ReplaceMaterial(region,4,m.Grass,m.Mud)
local legacy = t:ReadVoxels(region,4)
check(legacy[1][1][1] == m.Grass and legacy[2][1][1] == m.Air and legacy[3][1][1] == m.Water, "legacy material view")
local hit = workspace:Raycast(corner+Vector3.new(10,9,2), Vector3.new(0,-11,0))
check(hit and hit.Instance == t and hit.Material == m.Water, "water surface")
checksum += a.SolidMaterialIndex[1][1][1] + saved.SizeInCells.X
t:PasteRegion(before, origin, true)
t:SetMaterialColor(m.Rock, rockTint)
t:ResetMaterialSlot(39)
check(t:GetMaterialSlot(39) == nil, "reset slot")
before:Destroy()
saved:Destroy()

local rig = Instance.new("Model", workspace)
local animator = Instance.new("Animator", Instance.new("AnimationController", rig))
local graph = Instance.new("AnimationGraphDefinition")
graph.Loop = true
graph.Priority = Enum.AnimationPriority.Action2
graph:SetAttribute("Speed", 8)
local provider = game:GetService("AnimationClipProvider")
local content = game:GetService("ContentProvider")
check(content:GetAssetFetchStatus("rbxassetid://12345") == Enum.AssetFetchStatus.None, "unrequested asset")
check(typeof(content:GetAssetFetchStatusChangedSignal("rbxassetid://12345")) == "RBXScriptSignal", "fetch signal")
local anim = Instance.new("Animation")
anim.AnimationId = provider:RegisterAnimationClip(graph)
check(content:GetAssetFetchStatus(anim.AnimationId) == Enum.AssetFetchStatus.Success, "registered animation")
local editable = provider:GetAnimationClipAsync(anim.AnimationId)
check(editable:GetAttribute("Speed") == 8, "graph snapshot")
editable:SetAttribute("Speed", 18)
local first = animator:LoadAnimation(anim)
local second = animator:LoadAnimation(anim)
check(first.Looped and second.Priority == Enum.AnimationPriority.Action2, "graph playback defaults")
check(first:GetParameterDefaults().Speed == 8, "graph defaults")
first:SetParameter("Speed", 12)
check(first:GetParameter("Speed") == 12 and second:GetParameter("Speed") == nil, "track isolation")
first:Play(0,0.1,0.5)
first:AdjustSpeed()
first:AdjustWeight()
check(first.Speed == 1 and first.WeightTarget == 1, "playback defaults")
check(animator:GetPlayingAnimationTracks()[1]:GetParameter("Speed") == 12, "track lookup")
checksum += first:GetParameter("Speed") + first:GetParameterDefaults().Speed
first:Stop(0)
rig:Destroy()
editable:Destroy()
graph:Destroy()
anim:Destroy()

local mixer = Instance.new("AudioChannelMixer")
local splitter = Instance.new("AudioChannelSplitter")
local route = Instance.new("Wire")
check(#mixer:GetInputPins() == 13 and #splitter:GetOutputPins() == 13, "speaker pins")
local connections = {}
mixer.WiringChanged:Connect(function(...) table.insert(connections, {...}) end)
route.SourceName, route.TargetName = "Left", "TopRight"
route.SourceInstance, route.TargetInstance = splitter, mixer
check(route.Connected and mixer:GetConnectedWires("TopRight")[1] == route, "channel route")
local feedback = Instance.new("Wire")
feedback.SourceInstance, feedback.TargetInstance = mixer, splitter
check(not feedback.Connected and route.Connected, "feedback rejected")
feedback:Destroy()
route.SourceName = "invalid"
check(not route.Connected and #mixer:GetConnectedWires("TopRight") == 0, "invalid channel")
heartbeat:Wait()
check(#connections == 2 and connections[1][1] and not connections[2][1], "wiring transitions")
check(connections[2][2] == "TopRight" and connections[2][3] == route and connections[2][4] == splitter, "previous connection")
checksum += #mixer:GetInputPins() + #connections
route:Destroy()
mixer:Destroy()
splitter:Destroy()

local emitterPart = Instance.new("Part", workspace)
local listenerPart = Instance.new("Part", workspace)
emitterPart.Anchored, listenerPart.Anchored = true, true
emitterPart.CFrame, listenerPart.CFrame = CFrame.new(), CFrame.new(0, 0, -8)
local emitter = Instance.new("AudioEmitter", emitterPart)
local listener = Instance.new("AudioListener", listenerPart)
emitter.AudioInteractionGroup, listener.AudioInteractionGroup = "LocalSound", "LocalSound"
check(listener:GetInteractingEmitters()[1] == emitter, "listener group")
check(emitter:GetInteractingListeners()[1] == listener, "emitter group")
check(listener:GetAudibilityFor(emitter) == 0.5, "default rolloff")
listener:SetAngleAttenuation({[0] = 1, [180] = 0.5})
check(emitter:GetAudibilityFor(listener) == 0.25, "listener angle")
emitter.DistanceAttenuationBounds = NumberRange.new(4, 20)
emitter.DistanceAttenuationMode = Enum.DistanceAttenuationMode.Linear
check(listener:GetAudibilityFor(emitter) == 0.375, "linear rolloff")
checksum += listener:GetAudibilityFor(emitter) * 8
emitterPart:Destroy()
listenerPart:Destroy()

local sound = game:GetService("SoundService")
local frame = CFrame.new(2, 4, 8)
sound:SetListener(Enum.ListenerType.CFrame, frame)
local kind, value = sound:GetListener()
check(kind == Enum.ListenerType.CFrame and value == frame, "listener frame")
sound:SetListener(Enum.ListenerType.Camera)
kind, value = sound:GetListener()
check(kind == Enum.ListenerType.Camera and value == nil, "listener reset")

local cs = game:GetService("CollectionService")
local scope = Instance.new("Folder", workspace)
local beacon = Instance.new("Part", scope)
beacon.Name, beacon.Anchored = "Beacon", true
beacon.CFrame = CFrame.new(-5, 0, 0)
local coin = Instance.new("Part")
coin.Anchored = true
coin.CFrame = CFrame.new(-2, 4, 0)
coin:SetAttribute("Points", 3)
coin:AddTag("Pickup")
local nearby = cs:CreateCollection("BasePart.Pickup[$Points>=3]:in-radius(5, #Beacon)", scope)
local joins, leaves, attrs, beats = 0, 0, 0, 0
function nearby.OnAdded(item)
    joins += 1
    item.Transparency = 0.25
end
function nearby.OnRemoved(item) leaves += 1 end
function nearby.OnAttributeChanged.Points(item) attrs += 1 end
function nearby.OnHeartbeat(item, dt) beats += 1 end
check(runService == game:GetService("RunService"), "stable heartbeat source")
coin.Parent = scope
check(nearby:GetCount() == 1 and joins == 1 and coin.Transparency == 0.25, "collection join")
check(cs:GetCollections(coin)[1] == nearby, "reverse membership")
check(scope:QueryDescendants(nearby.Query)[1] == coin, "radius selector")
coin:SetAttribute("Points", 4)
heartbeat:Wait()
heartbeat:Wait()
check(attrs == 1 and beats > 0, "collection callbacks")
coin.Position = Vector3.new(20,0,0)
check(leaves == 1 and nearby:GetCount() == 0, "moving out of range")
coin.Position = Vector3.new(-5,0,1)
nearby.Enabled = false
check(leaves == 2 and #cs:GetCollections(coin) == 0, "collection disabled")
nearby.Enabled = true
nearby:ForEach(function(item) item:RemoveTag("Pickup") end)
check(joins == 3 and leaves == 3 and nearby:GetCount() == 0, "snapshot iteration")
checksum += joins + leaves + attrs
nearby:Destroy()
scope:Destroy()

local gui = game:GetService("GuiService")
local insets = Enum.ScreenInsets
local topLeft, bottomRight = gui:GetGuiInset()
local core = gui:GetInsetArea(insets.CoreUISafeInsets)
local fullScreen = gui:GetInsetArea(insets.None)
check(typeof(core) == "Rect" and core.Min == Vector2.zero, "core inset")
check(fullScreen.Min == -topLeft and core.Max == fullScreen.Max - bottomRight, "full inset")
local originalSetting = gui:GetGameplayPausedNotificationEnabled()
gui:SetGameplayPausedNotificationEnabled(not originalSetting)
check(gui:GetGameplayPausedNotificationEnabled() ~= originalSetting, "pause notification")
gui:SetGameplayPausedNotificationEnabled(originalSetting)

local path = game:GetService("PathfindingService"):CreatePath()
check(#path:GetPointCoordinates() == 0, "path before ComputeAsync")
local players = game:GetService("Players")
check(players:playerFromCharacter(nil) == players:GetPlayerFromCharacter(nil), "legacy character lookup")

local editor = game:GetService("AvatarEditorService")
check(editor:GetAccessoryType(Enum.AvatarAssetType.ShirtAccessory) == Enum.AccessoryType.Shirt, "layered shirt")
check(editor:GetAccessoryType(Enum.AvatarAssetType.Shirt) == Enum.AccessoryType.Unknown, "classic shirt")

local strings = Instance.new("LocalizationTable")
local tr = strings:GetTranslator("fr-fr")
strings:SetContents('[{"key":"play","source":"Play","values":{"fr-FR":"Jouer"}}]')
check(tr:FormatByKey("play") == "Jouer", "translator refresh")
strings:SetEntryValue("play", "", "", "FR-fr", "Rejouer")
check(#strings:GetEntries() == 1 and tr:FormatByKey("play") == "Rejouer", "update by key")
local copy = Instance.new("LocalizationTable")
copy:SetContents(strings:GetContents())
check(copy:GetString("fr-FR","play") == "Rejouer", "locale round trip")
copy:RemoveEntryValue("play", "", "", "Fr-fr")
check(next(copy:GetEntries()[1].Values) == nil, "translation removal")
checksum += #tr:FormatByKey("play")
copy:Destroy()
strings:Destroy()

local pg = players.LocalPlayer:FindFirstChildOfClass("PlayerGui")
local menu = Instance.new("ScreenGui", pg)
local focusA = Instance.new("TextButton", menu)
local focusB = Instance.new("ImageButton", menu)
focusA.Size, focusB.Size = UDim2.fromOffset(80,30), UDim2.fromOffset(80,30)
focusA.SelectionOrder, focusB.SelectionOrder = 5, 2
focusB.Position = UDim2.fromOffset(100, 0)
local events = {}
focusB.SelectionGained:Connect(function() table.insert(events, "in") end)
focusB.SelectionLost:Connect(function() table.insert(events, "out") end)
gui:Select(menu)
check(gui.SelectedObject == focusB, "focus by selection order")
check(select("#", gui:AddSelectionParent("Main",menu)) == 0, "selection parent")
check(select("#", gui:AddSelectionTuple("Buttons",focusA,focusB)) == 0, "selection tuple")
check(not pcall(function() gui:AddSelectionTuple("Buttons",focusA,workspace) end), "tuple rejects non-UI instances")
gui.GuiNavigationEnabled = false
check(not gui.GuiNavigationEnabled and gui.SelectedObject == focusB, "navigation preference keeps focus")
gui.GuiNavigationEnabled = true
gui:RemoveSelectionGroup("Buttons")
check(select("#", gui:RemoveSelectionGroup("Main")) == 0 and gui.SelectedObject == focusB, "remove navigation groups")
gui:Select(menu)
focusB.Visible = false
gui:Select(menu)
check(gui.SelectedObject == focusA, "skip hidden controls")
game:GetService("RunService").Heartbeat:Wait()
check(table.concat(events, ",") == "in,out", "selection event order")
gui.SelectedObject = nil
menu:Destroy()

local hm = Instance.new("Humanoid", workspace)
local hlog = {}
hm.StatusAdded:Connect(function(s) table.insert(hlog, s) end)
hm.CustomStatusRemoved:Connect(function(s) table.insert(hlog, s) end)
check(hm:AddStatus() and hm:HasStatus(Enum.Status.Poison), "default status")
check(hm:AddCustomStatus("Busy") and not hm:AddCustomStatus("Busy"), "custom status duplicate")
check(hm:HasCustomStatus("Busy") and #hm:GetStatuses() == 2, "status list")
check(hm:RemoveCustomStatus("Busy") and hm:RemoveStatus() and #hm:GetStatuses() == 0, "clear statuses")
heartbeat:Wait()
check(#hlog == 2 and hlog[1] == Enum.Status.Poison and hlog[2] == "Busy", "typed status events")
hm:Destroy()
local legacy = Instance.new("Model", workspace)
legacy:SetIdentityOrientation()
legacy:PivotTo(CFrame.new(2,3,4)*CFrame.Angles(0.25, 0.5, 0))
local rotated = legacy:GetPivot()
legacy:ResetOrientationToIdentity()
check(legacy:GetPivot() == rotated, "legacy orientation no-op")
legacy:Destroy()
check(t:AutowedgeCell(0,0,0) == true and select("#", t:AutowedgeCells(cells)) == 0, "legacy terrain")

local moving = Instance.new("Part", workspace)
moving.Anchored = true
moving.CFrame = CFrame.new(0, 30, 0)
moving.PivotOffset = CFrame.new(1, 2, 3)
local detector = Instance.new("DragDetector", moving)
check(detector:GetReferenceFrame() == moving:GetPivot(), "drag pivot offset")
local socket = Instance.new("Attachment", moving)
socket.CFrame = CFrame.new(0, -3, 1)
detector.ReferenceInstance = socket
check(detector:GetReferenceFrame() == socket.WorldCFrame, "drag attachment")
local velocity = Instance.new("BodyVelocity", moving)
check(velocity:GetLastForce() == Vector3.zero and velocity:lastForce() == Vector3.zero, "legacy force")
moving:Destroy()
local panel = Instance.new("Frame")
panel.Position, panel.Rotation = UDim2.new(0.25,4,0.5,8), 19
local tile = Instance.new("Frame", panel)
tile.Position, tile.Rotation = UDim2.fromOffset(40, 20), 38
local drag = Instance.new("UIDragDetector", tile)
check(drag:GetReferencePosition() == panel.Position and drag:GetReferenceRotation() == 19, "drag parent")
drag.ReferenceUIInstance = tile
check(drag:GetReferencePosition() == tile.Position and drag:GetReferenceRotation() == 38, "drag local properties")
panel:Destroy()

local meshSource = Instance.new("MeshPart")
meshSource.TextureID = "rbxassetid://564"
local meshTarget = Instance.new("MeshPart")
meshTarget.Size = Vector3.new(4,6,8)
meshTarget.Position = Vector3.new(1,3,5)
meshTarget:ApplyMesh(meshSource)
check(meshTarget.TextureID == meshSource.TextureID and meshTarget.TextureContent.Uri == meshSource.TextureID, "mesh texture aliases")
check(meshTarget.Size == Vector3.new(4,6,8) and meshTarget.Position == Vector3.new(1,3,5), "apply mesh preserves transform")
meshSource:Destroy()
check(not pcall(function() meshTarget:ApplyMesh(workspace) end) and meshTarget.TextureID == "rbxassetid://564", "mesh validation")
meshTarget:Destroy()

do
    local uis = game:GetService("UserInputService")
    local p1, p8 = Enum.UserInputType.Gamepad1, Enum.UserInputType.Gamepad8
    uis:SetNavigationGamepad(p1, false)
    uis:SetNavigationGamepad(p8, true)
    check(not uis:IsNavigationGamepad(p1) and uis:IsNavigationGamepad(p8), "gamepad navigation settings")
    check(#uis:GetNavigationGamepads() == 0 and #uis:GetSupportedGamepadKeyCodes(p8) == 0, "disconnected gamepads")
    uis:SetNavigationGamepad(p8, false)
    check(not uis:IsNavigationGamepad(p8), "gamepad navigation disabled")
end

do
    local character = Instance.new("Model",workspace)
    local function add(class,name,parent)
        local obj = Instance.new(class)
        obj.Name, obj.Parent = name, parent
        return obj
    end
    local h = Instance.new("Humanoid",character)
    h.RigType = Enum.HumanoidRigType.R15
    local base = add("Part","HumanoidRootPart",character)
    base.Anchored = true
    base.Position = Vector3.new(1000,5000,3000)
    local top = add("Part","UpperTorso",character)
    top.Size = Vector3.new(2,2,1)
    local a,b = add("Attachment","RootRigAttachment",base), add("Attachment","RootRigAttachment",top)
    b.Position = Vector3.new(0,-1,0)
    local stretch = add("NumberValue","BodyHeightScale",h)
    stretch.Value = 1.5
    local colors = add("BodyColors","Body Colors",character)
    colors.TorsoColor3 = Color3.fromRGB(192,124,81)
    h:BuildRigFromAttachments()
    local link = top.Root
    check(link:IsA("AnimationConstraint") and link.IsKinematic, "R15 rig joint")
    check(link.Part0 == base and link.Part1 == top and link.C1 == b.CFrame, "live compatibility aliases")
    check(top.Size.Y == 3 and top.Color == colors.TorsoColor3, "rig scale and color")
    check(a.WorldPosition == b.WorldPosition, "rig sockets align")
    h:BuildRigFromAttachments()
    check(top.Size.Y == 3 and top.Root == link, "repeat build")
    local newPart = top:Clone()
    check(not h:ReplaceBodyPartR15(Enum.BodyPartR15.Head,newPart) and newPart.Parent == nil, "invalid replacement")
    check(h:ReplaceBodyPartR15(Enum.BodyPartR15.UpperTorso,newPart), "limb swap")
    check(top.Parent == nil and newPart.Root.Part1 == newPart and newPart.Root.Part0 == base, "joint remap")
    stretch.Value = 1
    h:BuildRigFromAttachments()
    check(newPart.Size.Y == 2 and newPart.OriginalSize.Value.Y == 2, "baseline retained by clone")
    local oldPose = newPart.CFrame
    newPart.Root.Transform = CFrame.new(1,0,0)
    newPart.Root.Transform = CFrame.new(2,0,0)
    check(newPart.CFrame == oldPose, "deferred joint pose")
    runService.Heartbeat:Wait()
    check(newPart.CFrame == oldPose + Vector3.new(2,0,0), "joint pose after simulation")
    local controller = Instance.new("Animator", h)
    local clip = Instance.new("KeyframeSequence")
    for _, time in {0,2} do
        local k = Instance.new("Keyframe",clip)
        k.Time = time
        local rootPose = add("Pose",base.Name,k)
        local topPose = add("Pose",newPart.Name,rootPose)
        topPose.CFrame = CFrame.new(0,time,0)
        topPose.EasingStyle = Enum.PoseEasingStyle.Linear
    end
    local preview = Instance.new("Animation")
    preview.AnimationId = provider:RegisterActiveAnimationClip(clip)
    local track = controller:LoadAnimation(preview)
    track:Play(0,1,0)
    track.TimePosition = 1
    runService.Heartbeat:Wait()
    check(newPart.Root.Transform == CFrame.new(0,1,0), "animation drives constraint")
    check(newPart.CFrame == oldPose + Vector3.yAxis, "animated limb follows joint")
    track:Stop(0)
    runService.Heartbeat:Wait()
    check(newPart.CFrame == oldPose, "release animation pose")
    -- Same body-part animation path, with a deeper rig socket on an extended skeleton.
    local bone = add("Bone","Spine",base)
    bone.CFrame = CFrame.new(1,0,0)
    local deep = add("Attachment","RootRigAttachment",bone)
    deep.Position = Vector3.yAxis
    h:BuildRigFromAttachments()
    local boneRest = newPart.CFrame
    check(newPart.Root.Attachment0 == deep and boneRest == oldPose + Vector3.new(1,1,0), "nested rig attachment")
    track:Play(0,1,0)
    track.TimePosition = 1
    runService.Heartbeat:Wait()
    check(newPart.CFrame == boneRest + Vector3.yAxis, "extended skeleton animation")
    track:Stop(0)
    runService.Heartbeat:Wait()
    check(newPart.CFrame == boneRest, "extended skeleton release")
    bone.Transform = CFrame.new(0,2,0)
    runService.Heartbeat:Wait()
    check(newPart.CFrame == boneRest + Vector3.yAxis * 2, "animated bone carries connected part")
    deep.Position = Vector3.zero
    runService.Heartbeat:Wait()
    check(newPart.CFrame == boneRest + Vector3.yAxis, "socket offset follows current pose")
    local joint = newPart.Root
    local socket = joint.Attachment1
    socket.Position += Vector3.zAxis
    runService.Heartbeat:Wait()
    check(newPart.CFrame == boneRest + Vector3.yAxis - Vector3.zAxis, "child socket pose is inverted")
    joint.Attachment0 = a
    runService.Heartbeat:Wait()
    newPart.Position += Vector3.xAxis * 3
    local held = newPart.CFrame
    bone.Transform = CFrame.identity
    deep.Position = Vector3.yAxis
    runService.Heartbeat:Wait()
    check(newPart.CFrame == held, "disconnected bone and socket no longer drive a limb")
    a.Position = Vector3.yAxis
    runService.Heartbeat:Wait()
    check(newPart.CFrame == oldPose + Vector3.yAxis - Vector3.zAxis, "replacement socket drives limb")
    joint.Enabled = false
    joint.Transform = CFrame.new(0,2,0)
    runService.Heartbeat:Wait()
    local released = newPart.Position - (oldPose.Position + Vector3.yAxis - Vector3.zAxis)
    check(released.X == 0 and released.Z == 0 and released.Y <= 0 and newPart.AssemblyLinearVelocity.Y < 0,
        "disabled constraint releases the limb to gravity instead of driving it upward")
    joint.Enabled = true
    runService.Heartbeat:Wait()
    check(newPart.CFrame == oldPose + Vector3.yAxis * 3 - Vector3.zAxis, "re-enabled constraint catches up")
    joint.IsKinematic = false
    joint.Transform = CFrame.new(0,3,0)
    runService.Heartbeat:Wait()
    local rise = newPart.Position.Y - (oldPose.Position.Y + 3)
    check(rise >= 0 and rise < 1 and newPart.AssemblyLinearVelocity.Y > 0,
        "force-based joint accelerates toward its target without snapping")
    joint.IsKinematic = true
    runService.Heartbeat:Wait()
    check(newPart.CFrame == oldPose + Vector3.yAxis * 4 - Vector3.zAxis, "returning to kinematic mode applies latest target")
    joint.Attachment0 = nil
    joint.Transform = CFrame.new(0,4,0)
    runService.Heartbeat:Wait()
    joint.Attachment0 = a
    runService.Heartbeat:Wait()
    check(newPart.CFrame == oldPose + Vector3.yAxis * 5 - Vector3.zAxis, "late endpoint uses stored target")
    local head = add("Part","Head",character)
    local tool = add("Tool","Decoy",character)
    local toolPart = add("Part","Handle",tool)
    add("Attachment","BadgeAttachment",toolPart)
    local other = add("Accessory","Other",character)
    local otherPart = add("Part","Handle",other)
    add("Attachment","BadgeAttachment",otherPart)
    local rigDecoy = add("Attachment","DecoyRigAttachment",toolPart)
    add("Attachment",rigDecoy.Name,base)
    h:BuildRigFromAttachments()
    check(toolPart:FindFirstChild("Decoy") == nil and otherPart:FindFirstChild("AccessoryWeld") == nil, "gear cannot become a body part")
    local hat = add("Accessory","Badge",nil)
    local handle = add("Part","Handle",hat)
    handle.Massless = true
    local pin = add("Attachment","BadgeAttachment",handle)
    pin.Position = Vector3.xAxis
    h:AddAccessory(hat)
    check(hat.Parent == character and handle:FindFirstChild("AccessoryWeld") == nil, "missing named accessory socket")
    local matching = add("Attachment","BadgeAttachment",newPart)
    matching.Position = Vector3.yAxis * 0.25
    h:BuildRigFromAttachments()
    local weld = handle:FindFirstChild("AccessoryWeld")
    check(weld and weld.Part0 == handle and weld.Part1 == newPart, "rig rebuild connects accessory")
    check(pin.WorldCFrame == matching.WorldCFrame, "aligned accessory")
    h:BuildRigFromAttachments()
    check(handle.AccessoryWeld == weld and #handle:GetChildren() == 2, "no duplicate weld")
    local replacement = newPart:Clone()
    check(h:ReplaceBodyPartR15(Enum.BodyPartR15.UpperTorso,replacement), "swap accessorized body part")
    check(handle.AccessoryWeld.Part1 == replacement and pin.WorldCFrame == replacement.BadgeAttachment.WorldCFrame, "accessory follows replacement")
    check(otherPart.AccessoryWeld.Part1 == replacement, "shared socket joins both handles to the body")
    replacement.BadgeAttachment:Destroy()
    h:BuildRigFromAttachments()
    check(handle.AccessoryWeld.Part1 == nil and otherPart.AccessoryWeld.Part1 == nil, "retired socket releases standard welds")
    local second = add("Attachment","OtherAttachment",handle)
    local anchor = add("Attachment","OtherAttachment",head)
    anchor.CFrame = CFrame.new(0,0.5,0) * CFrame.Angles(0,math.pi/2,0)
    h:AddAccessory(hat)
    check(handle.AccessoryWeld.Part1 == head and (second.WorldPosition-anchor.WorldPosition).Magnitude < 1e-5, "match later handle socket")
    newPart:Destroy()
    preview:Destroy()
    clip:Destroy()
    top:Destroy()
    character:Destroy()
end

print('ROVE_BENCH_WORK {"checks":'..checks..',"checksum":'..checksum..'}')
return checksum, checks
