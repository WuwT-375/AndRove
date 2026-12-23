# editable animation curves

The Rust host implements FloatCurve, RotationCurve, Vector3Curve,
EulerRotationCurve, MarkerCurve, ValueCurve and CompositeValueCurve, with
mutable FloatCurveKey, RotationCurveKey and ValueCurveKey datatypes. The
official Luau VM runs the scripts; curve storage and sampling stay in Rust.

FloatCurve and RotationCurve support GetKeys, GetKeyAtIndex,
GetKeyIndicesAtTime, InsertKey, RemoveKeyAtIndex, SetKeys and GetValueAtTime.
Length reports the number of keys. Input and returned keys are independent
copies. SetKeys sorts keys by time and keeps the first input at each duplicate
time; InsertKey replaces an existing key at the same time. Invalid edits leave
the existing curve intact.

MarkerCurve stores chronological string markers. InsertMarkerAtTime returns
`{added, index}` and replaces the value at an existing float timestamp.
GetMarkers and GetMarkerAtIndex return independent tables with `Time` and
`Value` fields. RemoveMarkerAtIndex accepts an optional count and returns
the number removed. Marker text is limited to 64 printable characters.
Dictionary field casing and non-ASCII rules still need a Studio comparison.

ValueCurve shares the ordered key API and adds InsertKeyValue. ValueCurveKey.new
defaults to Constant. Numbers support scalar Hermite tangents, and CFrames,
vector types, Color3, Rect, NumberRange, UDim and UDim2 use tween interpolation
with a linear or Hermite parameter. Strings, booleans, EnumItems, BrickColor
and number/color sequences are held until the next key. Unsupported payloads
such as functions, buffers, arbitrary tables and Instances are rejected.
SetKeys rejects mixed types with 0; a mismatched InsertKey or InsertKeyValue
returns {false, -1}. Neither changes the original keys. ValueType uses Luau
type names and the pinned constructor's lowercase "nil" for empty curves;
the online description uses "Nil". Exact type spelling, sequence behavior,
and non-scalar cubic tangents still need a Studio comparison.

CompositeValueCurve supports ColorRGB, ColorHSV, NumberRange, Rect, UDim,
UDim2, Vector2 and Vector3. GetComponentCurves finds or creates each named
FloatCurve in the documented order. GetValueAtTime returns the actual
composite datatype, treating absent and empty channels as zero without
creating children.

Scalar samples support Constant, Linear and cubic Hermite segments. Cubic
tangents are slopes scaled by the segment duration; an unassigned tangent is
zero. Sampling outside the key range returns the nearest endpoint. Empty scalar
curves return nil. Rotation curves ignore translation, follow the shortest
rotation arc, and return identity when empty. Their cubic mode evaluates a
Hermite parameter before spherical interpolation.

Vector3Curve and EulerRotationCurve expose X(), Y() and Z(). Each finds the first
FloatCurve child with that axis name, or creates one. Sampling does not create
children. Vector samples and GetAnglesAtTime return tables whose missing channels
are nil. GetRotationAtTime treats missing angles as zero and composes radians
using RotationOrder; all six orders are implemented.

Cloning shares immutable key storage until an edit replaces it. Actor changes
carry a fingerprint of the curve they edited, so stale edits cannot overwrite a
newer root change. Clone creation records preserve the keys at clone time, and
Length notifications run after the new keys are committed. Peers read root
keys from the shared state, so root change records contain lengths, not another
copy of every key. Actor-to-root records still include the edited data.

Limits: 16,384 keys per curve, 8 MiB of accounted curve storage per world, and the
existing 1 MiB / 4,096-row mutation journal boundary. A ValueCurve key
payload has a 192 KiB accounted limit and uses the existing value codec limits.
Times and tangents must be finite and fit a float. Oversized or malformed
changes fail before replacing stored keys.

Received FloatCurve, RotationCurve, MarkerCurve and ValueCurve instances decode supported ValuesAndTimes
payloads. Imported CurveAnimation clips can drive AnimationTracks, including
marker signals from root and nested MarkerCurves. Negative-time keys remain
editable and can affect the initial pose, but playback starts at zero and
does not fire pre-roll markers. Nonnegative marker times are preserved
when reducing motion samples for the KeyframeSequence preview. A pose with
only stepped motion uses Constant easing. When a joint mixes stepped and
smooth axes, the preview uses spare frames to hold the pose immediately
before each jump, then samples smooth motion with the remaining budget.
If authored times fill the budget, mixed jumps may still interpolate early
in the preview. The original curves retain their per-axis interpolation. Missing or
malformed received key data stays unavailable. Native Studio checks, including nonzero
rotation tangents and duplicate-key edge cases, remain to be measured.

Run `examples/animation-curves-smoke.luau` with the normal offline snapshot to
exercise the packaged executable.

API references: [FloatCurve](https://create.roblox.com/docs/reference/engine/classes/FloatCurve),
[RotationCurve](https://create.roblox.com/docs/reference/engine/classes/RotationCurve),
[Vector3Curve](https://create.roblox.com/docs/reference/engine/classes/Vector3Curve),
[EulerRotationCurve](https://create.roblox.com/docs/reference/engine/classes/EulerRotationCurve),
[MarkerCurve](https://create.roblox.com/docs/reference/engine/classes/MarkerCurve),
[ValueCurve](https://create.roblox.com/docs/reference/engine/classes/ValueCurve),
[ValueCurveKey](https://create.roblox.com/docs/reference/engine/datatypes/ValueCurveKey),
[CompositeValueCurve](https://create.roblox.com/docs/reference/engine/classes/CompositeValueCurve),
[FloatCurveKey](https://create.roblox.com/docs/reference/engine/datatypes/FloatCurveKey).
