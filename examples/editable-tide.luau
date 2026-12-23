-- Tide: a finite, offline LocalScript example. One texture feeds a GUI
-- preview and a rippling mesh. All art comes from the drawing calls below.
local assets = game:GetService("AssetService")
local pg = assert(game:GetService("Players").LocalPlayer:FindFirstChildOfClass("PlayerGui"))
local heartbeat = game:GetService("RunService").Heartbeat
local v, p, rgb = Vector2.new, Vector3.new, Color3.fromRGB
local K, linear = Enum.MeshAttribute, Enum.KeyInterpolationMode.Linear
local mode = Enum.ImageCombineType.Overwrite

local size = v(160, 96)
local paint = assert(assets:CreateEditableImage({Size = size}))
local mesh = assert(assets:CreateEditableMesh())
local vertices, coords, faces = {}, {}, {}
local strips = 12
for i = 0, strips do
    local t = i / strips
    table.insert(vertices, p(t * 5 - 2.5, -1.5, 0))
    table.insert(vertices, p(t * 5 - 2.5,  1.5, 0))
    table.insert(coords, v(t, 1))
    table.insert(coords, v(t, 0))
end
local ids = mesh:BatchAdd(K.Vertex, vertices)
local uv = mesh:BatchAdd(K.UV, coords)
for j = 1, strips * 2, 2 do
    local face = mesh:AddFace(ids[j], ids[j+2], ids[j+3], ids[j+1])
    mesh:SetFaceUVs(face, {uv[j], uv[j+2], uv[j+3], uv[j+1]})
    table.insert(faces, face)
end

-- Animate the light, the path of the sun and two horizon events separately.
local glow = Instance.new("ValueCurve")
glow:SetKeys({
    ValueCurveKey.new(0, rgb(250, 103, 108), linear),
    ValueCurveKey.new(30, rgb(255, 228, 153), linear),
    ValueCurveKey.new(60, rgb(255, 145, 79)),
})
local path = Instance.new("CompositeValueCurve")
path.CurveType = Enum.CompositeValueCurveType.Vector2
local xy = path:GetComponentCurves()
xy[1]:SetKeys({FloatCurveKey.new(0, 29, linear), FloatCurveKey.new(60, 125)})
xy[2]:SetKeys({FloatCurveKey.new(0, 48), FloatCurveKey.new(30, 21), FloatCurveKey.new(60, 42)})
local tide = Instance.new("MarkerCurve")
tide:InsertMarkerAtTime(0, "First light")
tide:InsertMarkerAtTime(30, "High tide")
tide:InsertMarkerAtTime(50, "Afterglow")
local events, index = tide:GetMarkers(), 1

local screen = Instance.new("ScreenGui", pg)
screen.Name = "TidePreview"
local icon = Instance.new("ImageLabel", screen)
icon.Position = UDim2.fromOffset(24, 24)
icon.Size = UDim2.fromOffset(320, 192)
icon.BackgroundTransparency = 1
icon.ResampleMode = Enum.ResamplerMode.Pixelated
icon.ImageContent = Content.fromObject(paint)
local caption = Instance.new("TextLabel", screen)
caption.Size = UDim2.fromOffset(320, 32)
caption.Position = UDim2.fromOffset(24, 216)
caption.BackgroundColor3 = rgb(18, 26, 51)
caption.BorderSizePixel = 0
caption.TextColor3 = rgb(255, 228, 153)
caption.TextSize = 16
local panel = assets:CreateMeshPartAsync(Content.fromObject(mesh), {
    CollisionFidelity = Enum.CollisionFidelity.Box,
})
panel.Name = "TidePanel"
panel.Anchored, panel.CanCollide = true, false
panel.TextureContent, panel.Color = icon.ImageContent, Color3.new(1, 1, 1)
panel.CFrame = CFrame.new(0, 4, 0)
panel.Parent = workspace

local function paintFrame(frame)
    local sun = path:GetValueAtTime(frame)
    local light = glow:GetValueAtTime(frame)
    for y = 0, 55 do
        local color = rgb(28, 34, 85):Lerp(rgb(247, 113, 112), (y / 55) ^ 1.4)
        paint:DrawRectangle(v(0, y), v(160, 1), color, 0, mode)
    end
    for i = 1, 21 do
        local at = v(i * 47 % 156 + 2, 2 + i * i * 19 % 33)
        paint:DrawCircle(at, 1, rgb(204, 217, 245), .35, Enum.ImageCombineType.BlendSourceOver)
    end
    paint:DrawCircle(sun, 21, light, .72, Enum.ImageCombineType.BlendSourceOver)
    paint:DrawCircle(sun, 15, light, 0, mode)
    for y = 56, 95 do
        local t = (y - 56) / 39
        local sea = rgb(69, 117, 151):Lerp(rgb(15, 30, 69), t)
        paint:DrawRectangle(v(0, y), v(160, 1), sea, 0, mode)
        local x = sun.X + math.sin(y * 5 + frame * .22) * (1 + 5 * t)
        local span = (12 + 6 * math.cos(y * 9 + frame * .14)) * (1 - t * .45)
        if y % 3 ~= 0 then
            paint:DrawLine(v(x - span, y), v(x + span, y), light, t * .85, Enum.ImageCombineType.BlendSourceOver)
        end
    end
    for j = 1, #vertices, 2 do
        local x = vertices[j].X
        local z = math.sin(x * 1.6 + frame * .14) * .19
        vertices[j], vertices[j+1] = p(x, -1.5, z), p(x, 1.5, z)
    end
    mesh:BatchSetValues(ids, vertices)
    if events[index] and frame >= events[index].Time then
        caption.Text = events[index].Value
        index += 1
    end
end

local frames, checksum = 0, 0
for frame = 0, 60 do
    paintFrame(frame)
    heartbeat:Wait()
    assert(icon.IsLoaded and panel.TextureContent.Object == paint)
    frames += 1
    checksum += #faces + frame
end
assert(caption.Text == "Afterglow" and #mesh:GetFaces() == 12)
assert(buffer.readu8(paint:ReadPixelsBuffer(v(125,42), v(1,1)), 0) == 255)
glow:Destroy()
path:Destroy()
tide:Destroy()
-- Leave the last image on screen. The panel and icon retain their Content.
print('ROVE_BENCH_WORK {"frames":'..frames..',"checksum":'..checksum..'}')
return frames, checksum
