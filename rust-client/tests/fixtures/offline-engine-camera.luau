-- Moving perspective camera. Reproject samples from both kinds of picking ray.
local heart = game:GetService("RunService").Heartbeat
local previous = workspace.CurrentCamera
local camera = Instance.new("Camera", workspace)
workspace.CurrentCamera = camera
local frames, checks = 0, 0
local function sample(i)
    camera.CFrame = CFrame.new(i % 32, i % 5, 10) * CFrame.Angles(0.125, (i % 64) / 32, 0)
    camera.FieldOfView = 60 + (i % 30)
    local size = camera.ViewportSize
    for j = 0, 255 do
        local x = (j % 16 + 0.5) * size.X / 16
        local y = (math.floor(j / 16) + 0.5) * size.Y / 16
        local viewport = (i + j) % 2 == 0
        local ray = if viewport then camera:ViewportPointToRay(x, y, 1) else camera:ScreenPointToRay(x, y)
        local point = ray.Origin + ray.Direction * 32
        local pixel = if viewport then camera:WorldToViewportPoint(point) else camera:WorldToScreenPoint(point)
        assert(math.abs(pixel.X - x) < 0.003 and math.abs(pixel.Y - y) < 0.003 and pixel.Z > 0, "bad projection")
        checks += 1
    end
    heart:Wait()
    frames += 1
end
for i = 1, 8 do sample(i) end
print("MAP_STAGE start 1")
for i = 9, 168 do sample(i) end
print("MAP_STAGE projected 1")
workspace.CurrentCamera = previous
camera:Destroy()
heart:Wait()
print("MAP_STAGE cleared 1")
print('ROVE_BENCH_WORK {"frames":' .. frames .. ',"checks":' .. checks .. '}')
