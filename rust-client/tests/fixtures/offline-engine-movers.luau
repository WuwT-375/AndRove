-- Automatic motion through the runtime's normal frame loop. No manual
-- stepping: a missed wake or missing solver shows up in the next sample.
local heartbeat = game:GetService("RunService").Heartbeat
local scene = Instance.new("Folder", workspace)
local oldGravity = workspace.Gravity
workspace.Gravity = 0
local v = Vector3.new
local function body(x, z)
    local p = Instance.new("Part")
    p.Size = v(2,2,2)
    p.CustomPhysicalProperties = PhysicalProperties.new(1,0,0)
    p.CanCollide = false
    p.CanTouch = false
    p.Position = v(x,600,z)
    p.Parent = scene
    return p, Instance.new("Attachment", p)
end

local runner, foot = body(0,0)
runner.AssemblyLinearVelocity = v(0,3,0)
local motor = Instance.new("LinearVelocity",runner)
motor.Attachment0 = foot
motor.VelocityConstraintMode = Enum.VelocityConstraintMode.Plane
motor.PrimaryTangentAxis = v(1,0,0)
motor.SecondaryTangentAxis = v(0,0,1)
motor.PlaneVelocity = Vector2.new(5,7)
motor.ForceLimitsEnabled = false

local rotor, arm = body(0,20)
arm.Position = v(0,1,0)
local fan = Instance.new("VectorForce",rotor)
fan.Attachment0 = arm
fan.RelativeTo = Enum.ActuatorRelativeTo.Attachment0
fan.Force = v(8,0,0)

local left, l = body(0,40)
local right, r = body(40,40)
local magnet = Instance.new("LineForce",left)
magnet.Attachment0, magnet.Attachment1 = l,r
magnet.Magnitude = 8
magnet.ReactionForceEnabled = true

local load, hook = body(0,60)
local base, reel = body(12,60)
base.Anchored = true
local rope = Instance.new("RopeConstraint",base)
rope.Attachment0, rope.Attachment1 = hook,reel
rope.Length = 16
rope.WinchEnabled = true
rope.WinchTarget = 5
rope.WinchSpeed = 3
rope.WinchForce = 10000

local anchor, pivot = body(0,80)
anchor.Anchored = true
local bob, endPoint = body(3,80)
endPoint.Position = v(-.5,0,0)
endPoint = Instance.new("Attachment",endPoint)
endPoint.Position = v(-.5,0,0)
local joint = Instance.new("BallSocketConstraint",anchor)
joint.Attachment0, joint.Attachment1 = pivot,endPoint
bob.AssemblyAngularVelocity = v(2,0,0)

local frames, checks, checksum = 0,0,0
local function check(pass, reason, weight)
    assert(pass,reason)
    checks += 1
    checksum += weight
end
for frame=1,60 do
    heartbeat:Wait()
    frames += 1
    if frame == 30 then
        motor.PlaneVelocity = Vector2.new(-5,-7)
        fan.ApplyAtCenterOfMass = true
    end
    if frame % 5 == 0 then
        local sign = frame <= 30 and 1 or -1
        check((runner.AssemblyLinearVelocity - v(5*sign,3,7*sign)).Magnitude < .001, "drive", 1)
        check(rotor.AssemblyAngularVelocity.Z < 0, "rotor", 2)
        check(left.AssemblyLinearVelocity.X > 0 and right.AssemblyLinearVelocity.X < 0, "line force", 4)
        check((left.AssemblyLinearVelocity + right.AssemblyLinearVelocity).Magnitude < .001, "reaction", 8)
        check(rope.CurrentDistance < 12 and math.abs(rope.CurrentDistance - (base.Position-load.Position).Magnitude) < .001, "winch", 16)
        check((pivot.WorldPosition-endPoint.WorldPosition).Magnitude < .001, "pin", 32)
        check(math.abs(bob.AssemblyAngularVelocity.X-2) < .001, "spin", 64)
    end
end
scene:Destroy()
workspace.Gravity = oldGravity
print('ROVE_BENCH_WORK {"frames":'..frames..',"checks":'..checks..',"checksum":'..checksum..'}')
return checksum, checks
