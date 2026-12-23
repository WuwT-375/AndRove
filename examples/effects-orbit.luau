-- Perihelion. A finite LocalScript example with no downloaded assets.
-- Select the script camera to see the full composition.
local pg = assert(game:GetService("Players").LocalPlayer:FindFirstChildOfClass("PlayerGui"))
local assets = game:GetService("AssetService")
local beat = game:GetService("RunService").Heartbeat
local camera = workspace.CurrentCamera
camera.CameraType = Enum.CameraType.Scriptable
camera.CFrame = CFrame.new(0, 0, 10)
camera.FieldOfView = 45
game:GetService("Lighting").ClockTime = 0
local v, p, rgb = Vector2.new, Vector3.new, Color3.fromRGB
local sin, cos, tau = math.sin, math.cos, 2 * math.pi
local amber, coral = rgb(255, 202, 110), rgb(255, 92, 92)
local teal, mist = rgb(77, 212, 237), rgb(173, 252, 238)

-- A painted planet and one soft stamp shared by stars and moving lights.
local function byte(channel)
    return math.floor(math.clamp(channel, 0, 1)*255 + .5)
end
local function texture(n, shade)
    local image = assert(assets:CreateEditableImage({Size=v(n,n)}))
    local pixels = buffer.create(n*n*4)
    for i = 0, n*n-1 do
        local x, y = (i%n + .5) * 2/n - 1, (math.floor(i/n) + .5) * 2/n - 1
        local c, a = shade(x, y, x*x + y*y)
        buffer.writeu8(pixels, i*4,   byte(c.R))
        buffer.writeu8(pixels, i*4+1, byte(c.G))
        buffer.writeu8(pixels, i*4+2, byte(c.B))
        buffer.writeu8(pixels, i*4+3, byte(a))
    end
    image:WritePixelsBuffer(v(0,0), v(n,n), pixels)
    return Content.fromObject(image)
end
local white = Color3.new(1,1,1)
local stamp = texture(48, function(x, y, r)
    return white, (1-r) * (math.exp(-7*r) + .9*math.exp(-84*math.abs(x*y) - 3*r))
end)
local night, ocean = rgb(10,13,39), rgb(28,40,91)
local planet = texture(256, function(x, y, r)
    local d = math.sqrt(r) / .68
    if d >= 1 then
        local glow = .2*math.exp((1-d)*9)+.74*math.exp((1-d)*47)
        return coral:Lerp(teal, .5 + .45*x), glow*math.clamp(8*(1-r), 0, 1)
    end
    local z = math.sqrt(1-d*d)
    local tilt = y + x*.28 - .14*z
    local band = sin(61*tilt + 3*sin(13*tilt) + .5*sin(11*x-7*y))
    local light = math.clamp((-x-y*.83-.29*z)*1.16+.15*band,0,1)
    local c = night:Lerp(ocean, .38 + .31*band + .28*z)
    c = c:Lerp(coral, light*.88):Lerp(amber, light^3 * .94)
    return c:Lerp(mist, d^26 * (.6+.4*x)), 1
end)

local hub = Instance.new("Part", workspace)
hub.Name = "Perihelion"
hub.Anchored = true
hub.CanCollide = false
hub.Transparency = 1
hub.CFrame = CFrame.new()
local function pin(at)
    local a = Instance.new("Attachment", hub)
    a.Position = at
    return a
end
local function light(anchor, image, color, span, blend)
    local e = Instance.new("ParticleEmitter", anchor)
    e.Enabled = false
    e.TextureContent = image
    e.TimeScale = 0
    e.LockedToPart = false
    e.Speed = NumberRange.new(0)
    e.Lifetime = NumberRange.new(10)
    e.Size = NumberSequence.new(span)
    e.Color = ColorSequence.new(color)
    e.Transparency = NumberSequence.new(0)
    e.LightEmission = blend
    e.LightInfluence = 0
    return e
end
local origin = pin(p(0,0,0))
local core = light(origin, planet, white, 4.65, 0)
core:Emit(1)

-- The two halves of each ellipse use cubic Bezier handles at the endpoints.
local function track(tilt, major, minor, color, accent)
    local a = p(cos(tilt),sin(tilt),0) * major
    local b = p(-sin(tilt),cos(tilt),0) * minor
    local left, right = pin(-a), pin(a)
    local rot = CFrame.Angles(0,0,tilt+math.pi/2)
    left.CFrame = CFrame.new(-a)*rot
    right.CFrame = CFrame.new(a)*rot
    for side = -1, 1, 2 do
        local arc = Instance.new("Beam", hub)
        arc.Attachment0, arc.Attachment1 = left, right
        arc.FaceCamera = true
        arc.Segments = 54
        arc.Width0, arc.Width1 = .019, .019
        arc.CurveSize0 = side*minor*4/3
        arc.CurveSize1 = -arc.CurveSize0
        arc.Transparency = NumberSequence.new(side==1 and .72 or .36)
        arc.Color = ColorSequence.new(color,accent)
        arc.LightEmission = 1
    end
    return function(angle)
        return a*cos(angle)+b*sin(angle)
    end
end
local first = track(.39, 3.82, 1.23, teal, mist)
local second = track(-.57, 3.25, 2.15, coral, amber)
local function comet(where, tint, phase)
    local dot, top, bottom = pin(where(phase)), pin(where(phase)), pin(where(phase))
    local fire = light(dot, stamp, tint, .64, 1)
    fire.LockedToPart = true
    fire:Emit(1)
    local fog = light(dot, stamp, tint, 1.55, 1)
    fog.Transparency = NumberSequence.new(.69)
    fog.LockedToPart = true
    fog:Emit(1)
    local path = Instance.new("Trail", hub)
    path.Attachment0, path.Attachment1 = top, bottom
    path.FaceCamera = true
    path.Color = ColorSequence.new(white, tint)
    path.LightEmission = 1
    path.Lifetime, path.MaxLength, path.MinLength = 1.2, 2.5, .012
    path.Transparency = NumberSequence.new(0,1)
    path.WidthScale = NumberSequence.new(1,0)
    return function(t)
        local pos = where(phase+t)
        dot.Position = pos
        top.Position, bottom.Position = pos+p(0,.045,0), pos-p(0,.045,0)
    end
end
local blue, gold = comet(first,mist,.4), comet(second,amber,3)

-- Stars are GUI particles: explicitly place each point so that the
-- composition remains the same after resizing the preview or rerunning.
local sky = Instance.new("ScreenGui", pg)
sky.Name = "NightSky"
sky.IgnoreGuiInset = true
local box = Instance.new("Frame", sky)
box.Size = UDim2.fromScale(1,1)
box.BackgroundTransparency = 1
box.ClipsDescendants = true
local checksum = 0
for layer = 1, 3 do
    local star = Instance.new("ParticleEmitter2D", box)
    star.Enabled = false
    star.TextureContent = stamp
    star.TimeScale = 0
    star.EmissionMode = Enum.ParticleEmitter2DEmissionMode.Point
    star.Speed = NumberRange.new(0)
    star.Size = NumberSequence.new(({3,6,12})[layer])
    star.Color = ColorSequence.new(({mist,white,amber})[layer])
    star.Transparency = NumberSequence.new(.5 - .13*layer)
    for j = 1, ({142,47,13})[layer] do
        local i = j + layer*177
        local x,y = (i*.754877666)%1-.5, (i*.569840296)%1-.5
        if x*x*16/9+y*y>.1 then
            star.EmissionOffset = v(x,y)
            star:Emit(1)
            checksum += 1
        end
    end
end
local frames = 0
for k = 1, 90 do
    blue(-2.9*k/90)
    gold(2.62*k/90)
    beat:Wait()
    frames += 1
    checksum += k
end
print('ROVE_BENCH_WORK {"frames":'..frames..',"checksum":'..checksum..'}')
return frames, checksum
