-- Мир примера: остров с морем и лесом, посёлок и несколько скоплений частей. Работает и в одиночной игре, и на сервере
local Storage = game:GetService("ReplicatedStorage")
local Ground = workspace.Terrain
local Players = game:GetService("Players")

Ground:Generate(Vector3.new(0, 0, 0), Vector3.new(2048, 150, 2048), 320, 0)
local Level = math.max(math.round((Ground:GetHeight(0, 0) or 0) / 4) * 4, 12) -- Высота площади

local function Make(Class: string, Parent: Instance, Fields: {[string]: any})
    local New = Instance.new(Class)
    for Name, Value in Fields do (New :: any)[Name] = Value end
    New.Parent = Parent
    return New
end

-- Площадь посреди острова
Ground:FillCylinder(CFrame.new(0, Level + 60, 0), 120, 110, Enum.Material.Air)
Ground:FillCylinder(CFrame.new(0, Level - 10, 0), 20, 110, Enum.Material.Grass)
Ground:FillCylinder(CFrame.new(0, Level - 4, 0), 8, 34, Enum.Material.Cobblestone)
Ground:FillBall(Vector3.new(70, Level - 2, 40), 22, Enum.Material.Air) -- Пруд
Ground:FillCylinder(CFrame.new(70, Level - 12, 40), 18, 24, Enum.Material.Water)
Make("SpawnLocation", workspace, {Name = "Spawn", Size = Vector3.new(14, 1, 14), Position = Vector3.new(0, Level + .5, 30), Material = "Marble", Color = Color3.fromRGB(235, 240, 245)})

-- Дома
local function House(Place: CFrame, Tint: Color3)
    local Home = Make("Model", workspace, {Name = "Дом"})
    local function Block(X, Y, Z, Sx, Sy, Sz, Material, Color, Class)
        return Make(Class or "Part", Home, {Anchored = true, Size = Vector3.new(Sx, Sy, Sz), CFrame = Place * CFrame.new(X, Y, Z), Material = Material, Color = Color})
    end
    local White = Color3.fromRGB(240, 236, 226)
    Block(0, .5, 0, 22, 1, 18, "WoodPlanks", Color3.fromRGB(150, 110, 70))
    Block(-10.5, 6, 0, 1, 10, 18, "Brick", Tint); Block(10.5, 6, 0, 1, 10, 18, "Brick", Tint); Block(0, 6, 8.5, 20, 10, 1, "Brick", Tint)
    Block(-6.5, 6, -8.5, 7, 10, 1, "Brick", Tint); Block(6.5, 6, -8.5, 7, 10, 1, "Brick", Tint); Block(0, 9.5, -8.5, 6, 3, 1, "Brick", White)
    for _, X in {-6.5, 6.5} do Block(X, 6, -9.02, 3.4, 4, .1, "Glass", Color3.fromRGB(150, 210, 240)).Transparency = .35 end
    Block(0, 14, -4.75, 24, 6, 9.5, "Slate", Color3.fromRGB(70, 80, 100), "WedgePart")
    Make("WedgePart", Home, {Anchored = true, Size = Vector3.new(24, 6, 9.5), CFrame = Place * CFrame.new(0, 14, 4.75) * CFrame.Angles(0, math.pi, 0), Material = "Slate", Color = Color3.fromRGB(70, 80, 100)})
    local Lamp = Block(0, 10.4, 0, 1.4, .6, 1.4, "Neon", Color3.fromRGB(255, 225, 160))
    Make("PointLight", Lamp, {Color = Color3.fromRGB(255, 210, 140), Range = 26, Brightness = 1.6})
    return Home
end
House(CFrame.new(-52, Level, -10) * CFrame.Angles(0, -math.pi / 2, 0), Color3.fromRGB(178, 90, 70))
House(CFrame.new(-34, Level, -56) * CFrame.Angles(0, math.pi * .8, 0), Color3.fromRGB(196, 160, 110))
House(CFrame.new(30, Level, -62) * CFrame.Angles(0, math.pi * 1.1, 0), Color3.fromRGB(120, 140, 170))

-- Щит с картинкой
local Board = Make("Part", workspace, {Name = "Щит", Anchored = true, Size = Vector3.new(14, 14, 1), Position = Vector3.new(0, Level + 9, -34), Material = "Metal", Color = Color3.fromRGB(60, 70, 85)})
Make("Decal", Board, {Texture = "Logo.png", Face = "Back"})
Make("Part", workspace, {Anchored = true, Size = Vector3.new(1.4, 4, 1.4), Position = Vector3.new(0, Level + 1, -34), Material = "Metal", Color = Color3.fromRGB(60, 70, 85)})

-- Лес из моделей
local Forest = Make("Folder", workspace, {Name = "Лес"})
local Dice = Random.new(5)
for _ = 1, 700 do
    local X, Z = Dice:NextNumber(-800, 800), Dice:NextNumber(-800, 800)
    local Y = Ground:GetHeight(X, Z)
    if Y and Y > 6 and Y < 95 and X * X + Z * Z > 125 * 125 then
        local S = Dice:NextNumber(.75, 1.5)
        Make("MeshPart", Forest, {Name = "Ель", MeshId = "Tree.glb", Anchored = true, Size = Vector3.new(11, 20, 11) * S, CFrame = CFrame.new(X, Y + 9.4 * S, Z) * CFrame.Angles(0, Dice:NextNumber(0, 6), 0)})
    end
end

-- Скопление: гора незакреплённых кубов рядом с площадью
local Pile = Make("Folder", workspace, {Name = "Гора"})
local Tints = {Color3.fromRGB(230, 80, 70), Color3.fromRGB(250, 190, 60), Color3.fromRGB(90, 190, 110), Color3.fromRGB(80, 150, 230)}
for I = 0, 499 do
    Make("Part", Pile, {Size = Vector3.one * 2, Position = Vector3.new(40 + I % 8 * 2.05, Level + 1 + I // 64 * 2.02, -20 + I // 8 % 8 * 2.05), Material = "Wood", Color = Tints[I % 4 + 1]})
end

-- Плот на пруду
local Raft = Make("Model", workspace, {Name = "Плот"})
local Base = Make("Part", Raft, {Size = Vector3.new(10, 1.2, 8), Position = Vector3.new(70, Level + 1, 40), Material = "WoodPlanks", Color = Color3.fromRGB(170, 120, 70)})
local Mast = Make("Part", Raft, {Size = Vector3.new(.8, 9, .8), Position = Vector3.new(70, Level + 6, 40), Material = "Wood", Color = Color3.fromRGB(120, 80, 50)})
Make("WeldConstraint", Base, {Part0 = Base, Part1 = Mast})

-- Просьбы игроков. Сервер сам проверяет, что можно
local Ask = Make("RemoteEvent", Storage, {Name = "Ask"})
local Last: {[Player]: number} = {}
Ask.OnServerEvent:Connect(function(Player: Player, What: string)
    local Body = Player.Character and Player.Character:FindFirstChild("HumanoidRootPart")
    if not Body or os.clock() - (Last[Player] or -9) < .4 then return end
    Last[Player] = os.clock()
    if What == "Boom" then
        workspace:Explode(Body.Position + Body.CFrame.LookVector * 26 - Vector3.new(0, 3, 0), 11, 90)
    elseif What == "Swarm" then -- Рой: 300 кубов летят вплотную друг к другу
        local From = Body.CFrame * CFrame.new(0, 14, -12)
        for I = 0, 299 do
            local Cube = Make("Part", workspace, {Name = "Рой", Size = Vector3.one * 1.5, CFrame = From * CFrame.new(I % 7 * 1.5 - 4.5, I // 49 * 1.5, -(I // 7 % 7) * 1.5), Material = "SmoothPlastic", Color = Color3.fromHSV(I / 300, .7, 1), AssemblyLinearVelocity = From.LookVector * 150})
            task.delay(12, Cube.Destroy, Cube)
        end
    end
end)
Players.PlayerRemoving:Connect(function(Player) Last[Player] = nil end)
print("Мир готов: частей", #workspace:GetDescendants())
