# Point velocity queries

The Rust host now implements BasePart:GetVelocityAtPosition(position), including
inherited BasePart classes. It returns the current assembly's velocity at a
world-space point using `linear + angular × (point - centerOfMass)`. See the
[Roblox BasePart reference](https://create.roblox.com/docs/reference/engine/classes/BasePart#GetVelocityAtPosition).

Received parts use their assembly observations. Locally created rigid members
use the existing assembly-root selection and center-of-mass calculation. The
query reads current values each time, including shared received properties and
new observations delivered to Actor scripts. It does not author a movement
mutation or cache a second copy of the world.

If a snapshot omits CFrame, Position alone locates a part whose known local
center of mass is zero. An offset center (for example, a wedge's) still needs
rotation to locate it in world space unless a current assembly center is
available. When CFrame is absent, mass, inertia and impulse calculations can
combine Position with Orientation (YXZ) or Rotation (XYZ), in degrees.
Newer position or angle observations update only that component of a
previously received CFrame. A subsequent full frame supersedes both.
Local spinning assemblies reuse the root-selection traversal for
the center calculation, including when queried through a non-root part.

Missing linear or angular velocity remains an error. The center of mass is only
needed when angular velocity is nonzero. Input must be a finite Vector3, the
receiver must be a live BasePart, and results outside finite Vector3 range are
rejected. These rules preserve unknown received state instead of inventing a
stationary assembly.

Character physics feedback updates AssemblyLinearVelocity in the root and
existing Actor VMs without emitting BasePart property-change signals. Scripts
can query the value during simulation callbacks. This corrects the earlier
notification behavior to match the documented physics exception.

Coverage includes linear and rotational motion, all three cross-product axes,
local welded assemblies, unknown inputs, overflow, destroyed receivers, Actor
callbacks, shared received updates, and a 1,000-part lazy-storage check. Tests use
the official Luau VM on macOS. Fresh live-server verification, native Roblox
behavior comparison, Windows execution, and RSS measurements are separate work.
