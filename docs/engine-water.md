# Water, swimming and welded hulls

Rove now uses the sparse terrain grid for local water physics. The same
grid feeds automatic frames, explicit physics steps and scripts reading a
water sensor. No separate fluid simulation or per-voxel water map runs.

## Try a buoy

In a clean offline Workspace, make a pool whose surface is at Y=40.
The 2-stud cube should end up half under the surface.

```luau
local terrain = workspace.Terrain
local pond = CFrame.new(0,24,0)
local size = Vector3.new(32,32,32)
terrain:FillBlock(pond, size, Enum.Material.Water)

local buoy = Instance.new("Part", workspace)
buoy.Size = Vector3.new(2,2,2)
buoy.Position = Vector3.new(0,30,0)
buoy.CustomPhysicalProperties = PhysicalProperties.new(0.5,0,0)
local gauge = Instance.new("BuoyancySensor", buoy)
assert(gauge.FullySubmerged)
local heartbeat = game:GetService("RunService").Heartbeat
for _ = 1, 210 do heartbeat:Wait() end
assert(math.abs(buoy.Position.Y-40) < 0.01)
assert(gauge.TouchingSurface and not gauge.FullySubmerged)

terrain:FillBlock(pond, size, Enum.Material.Air)
assert(not gauge.TouchingSurface)
buoy:Destroy()
```

For a normal client Script the automatic solver advances with Heartbeat.
`StepPhysics` also handles water where the caller has that capability; a
part selection activates its entire welded assembly. It does not change
the parent world of that assembly.

An anchored part works as a level switch. Parent a
[BuoyancySensor](https://create.roblox.com/docs/reference/engine/classes/BuoyancySensor)
directly to it. TouchingSurface includes face contact and immersion. Rove
requires the whole rotated part's world-aligned bounding box **and four
studs of water directly above it** for FullySubmerged. A sensor on a
detached or unrelated parent reads dry in automatic mode.

With [OnRead](https://create.roblox.com/docs/reference/engine/classes/SensorBase),
reading either output samples both. A changed pair is published before
listeners run; changed properties have individual signals, plus one
OnSensorOutputChanged per changed sample. A listener alone does not poll
the terrain. Manual mode keeps script-assigned booleans. The deprecated
Sense method refreshes an automatic sample; it does not overwrite manual
values. Repeated reads share one memo per VM, keyed by sensor, world and
mutation epoch.

## Swimming

For a local NPC, put its HumanoidRootPart in deep water. This example uses
the pool above **before** clearing it and spawns the swimmer away from the
buoy. It tests an all-vertical destination: matching X and Z is not enough.

```luau
local rig = Instance.new("Model")
local root = Instance.new("Part", rig)
root.Name = "HumanoidRootPart"
root.Size = Vector3.new(2,2,1)
root.Position = Vector3.new(8,30,0)
root.CanCollide = false
local h = Instance.new("Humanoid", rig)
h.HipHeight = 2
h.WalkSpeed = 16
rig.Parent = workspace
for _ = 1,6 do heartbeat:Wait() end
assert(h:GetState() == Enum.HumanoidStateType.Swimming)
local goal = Vector3.new(8,20,0)
h:MoveTo(goal)
for _ = 1,60 do heartbeat:Wait() end
assert((root.Position-goal).Magnitude < 1.51)
h:Move(Vector3.new(0,1,0), false)
for _ = 1,15 do heartbeat:Wait() end
assert(root.Position.Y > 22)
rig:Destroy()
```

[Humanoid.Swimming](https://create.roblox.com/docs/reference/engine/classes/Humanoid#Swimming)
reports changes of swim speed. A full stroke targets 87.5% of WalkSpeed.
`Move` combines vertical, forward and sideways input with a single speed
limit. `MoveTo` uses all three coordinates underwater. FloorMaterial is
Air when swimming. Disabling Swimming or draining the pool allows gravity
to take over. The local thresholds are estimates: 50% root immersion to
enter Swimming, 25% to remain swimming and 75% to enter while jumping.

## What the solver models

- Water has [unit density](https://create.roblox.com/docs/physics/units).
  The solver uses the volume rules from part mass calculations, including
  known mesh volume. It clips the part's world-aligned bounds to estimate
  the fraction submerged, not an exact submerged mesh. Per-member lift
  acts at the combined center of displacement. Drag damps translation and
  rotation; the change in immersed volume with depth stabilizes thin hulls.
- The [terrain channels](https://create.roblox.com/docs/reference/engine/classes/Terrain#WriteVoxelChannels)
  are treated as slabs, solid below liquid. Water itself is not solid. The
  grid keeps two counters instead of a second set of voxels. Bodies with
  more than 512 candidate cells use 8 by 8 sample columns, with exact depth
  clipping for up to eight vertical cells or eight depth samples for deeper
  bodies. This bound applies to the solver, not to sensor coverage queries.
- Welded non-character solids use per-piece boxes and one assembly response.
  A gap stays open, noncolliding pieces apply no collision impulse, and solid
  hits report the touched member. The dynamic solver uses one representative
  penetration per pair per substep. It is not a full multi-contact or
  continuous rotating mesh solver. Humanoids retain their controller shape.
- A balanced buoy, a balanced welded raft or an idle swimmer can sleep.
  Edits to terrain, member properties, joints or movement wake the relevant
  bodies. A topology revision conservatively rechecks sleeping weld groups.
  Automatic immersion discovery targets local objects, not passive server
  snapshots. This is an offline approximation for locally populated sparse
  terrain, not measured equivalence to a connected Roblox client.

## Reproduce offline

From the checkout root with the prerequisites installed:

```sh
CMAKE=/usr/bin/cmake cargo test --locked --offline --manifest-path rust-client/Cargo.toml --lib local_physics -- --test-threads=1
CMAKE=/usr/bin/cmake cargo build --release --locked --offline --manifest-path terminal/Cargo.toml --features embedded-worker
node tests/offline-engine.cjs terminal/target/release/rove-terminal engine-water engine-swim engine-pool engine-rafts engine-gauges
```

Use the actual worker path if you set CARGO_TARGET_DIR. Omit the scene
names to run every offline scene. Each run checks completion, worker and
script identity, expected work and a clean offline exit.

| Scene | Frames | Checks | What it covers |
| --- | ---: | ---: | --- |
| engine-water | 180 | 10 | Floating, sinking, an anchored gauge and drainage |
| engine-swim | 136 | 12 | Vertical goal, speed events and landing after drainage |
| engine-pool | 194 | 384 | 64 swimmers, 64 buoys, sleep and wake |
| engine-rafts | 194 | 384 | 64 balanced welded pairs, ballast, weld release |
| engine-gauges | 160 | 81,920 | 64 sensors, four readers and repeated refills |

## Release measurements

These Linux medians compare paired runs with the same scripts and work
counts, swapping execution order every pair. Each starts a fresh offline
worker. The after-build is b62e6c72. Each water baseline is the earlier
working feature, **not** the original client without water. The original
worker cannot complete the water scenes. The dry comparison uses the
pre-water worker and the existing loose-boxes fixture with timing markers.

| Scene (timed stage) | Before | Pairs | CPU seconds, before → after | CPU change | Peak MiB, before → after |
| --- | --- | ---: | ---: | ---: | ---: |
| engine-rafts (idle) | 9bbc5bb3 | 6 | 0.540 → 0.080 | -85.2% | 38.37 → 37.89 |
| engine-pool (idle) | ef285dcc | 6 | 0.455 → 0.075 | -83.5% | 38.59 → 38.12 |
| engine-gauges (reads) | 83887597 | 6 | 0.910 → 0.385 | -57.7% | 36.76 → 36.98 |
| loose-boxes (dry) | ba024bac | 5 | 0.630 → 0.600 | -4.8% | 38.33 → 38.11 |

CPU is process user + system time between the stage markers, at 100
ticks per second. The idle windows last 150 frames (about 2.5 seconds);
the gauge window includes 144 frames of reads and terrain edits. The dry
window covers 300 frames with 96 driven boxes and 768 verified contacts.
Peak memory is the worker's VmHWM sampled at the final marker. Small
memory differences can include allocator and OS noise. These are scene
measurements, not estimates for a full game or for device battery life.

Dry-map safeguard: an earlier build (f3521144) ran the same timed box
scene in 0.660 CPU s versus the original 0.630 s. The revised build skips
hull preparation for loose objects and reuses unchanged CanCollide,
CanTouch and default-surface flags. This keeps the moving-part record at
24 bytes on the tested 64-bit target. The follow-up median was 0.600 s;
one of five pairs still favored the baseline.
