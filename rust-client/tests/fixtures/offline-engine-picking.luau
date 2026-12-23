-- Repeated obstacle checks like a third-person camera. Check misses, filter
-- changes, nearest hits, material and movement in the very same frame.
local heart = game:GetService("RunService").Heartbeat
local v = Vector3.new
local root = Instance.new("Folder", workspace)
local function wall(y)
    local part = Instance.new("Part", root)
    part.Anchored = true
    part.Size = v(32, 2, 32)
    part.Position = v(4000, y, 4000)
    part.Material = Enum.Material.Wood
    return part
end
local low, high = wall(900), wall(912)
local skip, none = {high}, {}
local down = v(0, -40, 0)
local rays = {}
for i = 1, 64 do
    local x = if i % 4 == 0 then 64 else i % 21 - 10
    rays[i] = Ray.new(v(4000 + x, 920, 4000), down)
end
local checks, hits = 0, 0
local function sample(frame)
    local y = 912 + frame % 3
    high.Position = v(4000, y, 4000)
    for i = 1, 256 do
        local ray = rays[(i - 1) % 64 + 1]
        local ignore = i % 4 == 1
        local part, point, normal, material = workspace:FindPartOnRayWithIgnoreList(ray, if ignore then skip else none)
        if i % 4 == 0 then
            assert(not part and point == ray.Origin + down and normal == Vector3.zero and material == Enum.Material.Air)
        else
            assert(part == (if ignore then low else high))
            assert(point.Y == (if ignore then 901 else y + 1) and normal == Vector3.yAxis and material == Enum.Material.Wood)
            hits += 1
        end
        checks += 1
    end
    heart:Wait()
end
for i = 1, 8 do sample(i) end
print("MAP_STAGE start 1")
for i = 9, 168 do sample(i) end
print("MAP_STAGE picked 1")
root:Destroy()
heart:Wait()
print("MAP_STAGE cleared 1")
print('ROVE_BENCH_WORK {"frames":168,"checks":' .. checks .. ',"hits":' .. hits .. '}')
