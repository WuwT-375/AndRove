-- Локальный скрипт: кнопки и изменения мира, которые видит только этот игрок
local Player = game:GetService("Players").LocalPlayer
local Tweens = game:GetService("TweenService")
local Ask = game:GetService("ReplicatedStorage"):WaitForChild("Ask")

local Screen = Instance.new("ScreenGui")
Screen.Name = "Панель"
Screen.Parent = Player:WaitForChild("PlayerGui")

local List = Instance.new("Frame")
List.AnchorPoint, List.Position, List.Size, List.BackgroundTransparency = Vector2.new(1, 0), UDim2.new(1, -14, 0, 14), UDim2.fromOffset(190, 190), 1
List.Parent = Screen
local Layout = Instance.new("UIListLayout")
Layout.Padding = UDim.new(0, 8)
Layout.Parent = List

local function Button(Text: string, Color: Color3, Do: (TextButton) -> ())
    local New = Instance.new("TextButton")
    New.Size, New.Text, New.TextSize, New.BackgroundColor3, New.TextColor3 = UDim2.new(1, 0, 0, 40), Text, 17, Color, Color3.new(1, 1, 1)
    local Corner = Instance.new("UICorner")
    Corner.CornerRadius = UDim.new(0, 10)
    Corner.Parent = New
    New.Parent = List
    New.Activated:Connect(function() Do(New) end)
    return New
end

Button("Взрыв", Color3.fromRGB(214, 84, 66), function() Ask:FireServer("Boom") end)
Button("Рой кубов", Color3.fromRGB(66, 128, 214), function() Ask:FireServer("Swarm") end)

local Mine = false
Button("Только у меня", Color3.fromRGB(110, 90, 190), function(Self) -- Сервер и другие игроки этих перемен не увидят
    Mine = not Mine
    Self.Text = Mine and "Вернуть" or "Только у меня"
    for _, Cube in workspace:WaitForChild("Гора"):GetChildren() do
        Cube.LocalTransparencyModifier = Mine and .6 or 0
    end
    workspace.Terrain:FillBall(Vector3.new(0, workspace.Spawn.Position.Y + 34, 0), 9, Mine and Enum.Material.Ice or Enum.Material.Air)
    Tweens:Create(game.Lighting, {Time = 2}, {ClockTime = Mine and 18.2 or 14}):Play()
end)

-- Скопление: вихрь из 600 частей. Он только для красоты, поэтому живёт у игрока и не занимает сеть
local Storm = Instance.new("Folder")
Storm.Name = "Вихрь"
local Vortex, Places = {}, {}
for I = 1, 600 do
    local Cube = Instance.new("Part")
    Cube.Anchored, Cube.CanCollide, Cube.Size = true, false, Vector3.one * (1 + I % 4 * .4)
    Cube.Material, Cube.Color = I % 6 == 0 and Enum.Material.Neon or Enum.Material.Ice, Color3.fromHSV(.5 + I % 20 / 120, .55, 1)
    Cube.Parent = Storm
    Vortex[I] = Cube
end
Storm.Parent = workspace
local Floor = workspace:WaitForChild("Spawn").Position.Y
game:GetService("RunService").Heartbeat:Connect(function()
    local Time = workspace.DistributedGameTime
    for I = 1, #Vortex do
        local High = I / #Vortex
        local Turn = Time * (2.4 - High * 1.2) + I * 2.4
        local Wide = 5 + High * High * 34
        Places[I] = CFrame.new(-90 + math.cos(Turn) * Wide, Floor + 4 + High * 70, 70 + math.sin(Turn) * Wide) * CFrame.Angles(Turn, Turn * .7, 0)
    end
    workspace:BulkMoveTo(Vortex, Places)
end)

-- Полоса здоровья
local Bar = Instance.new("Frame")
Bar.AnchorPoint, Bar.Position, Bar.Size, Bar.BackgroundColor3, Bar.BackgroundTransparency = Vector2.new(.5, 0), UDim2.new(.5, 0, 0, 14), UDim2.fromOffset(240, 14), Color3.new(0, 0, 0), .5
Bar.Parent = Screen
local Fill = Instance.new("Frame")
Fill.Size, Fill.BackgroundColor3 = UDim2.fromScale(1, 1), Color3.fromRGB(90, 200, 110)
Fill.Parent = Bar
for _, Box in {Bar, Fill} do local C = Instance.new("UICorner"); C.CornerRadius = UDim.new(1, 0); C.Parent = Box end

local function Follow(Character: Model)
    local Human = Character:WaitForChild("Humanoid")
    local function Show() Fill.Size = UDim2.fromScale(math.clamp(Human.Health / Human.MaxHealth, 0, 1), 1) end
    Human:GetPropertyChangedSignal("Health"):Connect(Show)
    Show()
end
Player.CharacterAdded:Connect(Follow)
if Player.Character then Follow(Player.Character) end
