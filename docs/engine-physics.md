# Local engine: rigid bodies, movers and contacts

This change is in the in-VM WorldRoot stepper. It covers both automatic frames and explicit `WorldModel:StepPhysics(dt, parts?)`. It does not change the UI, renderer, network sender or server authority. Testing used the offline runtime; no claim of live-server equivalence.

## Behavior

- [LinearVelocity](https://create.roblox.com/docs/reference/engine/classes/LinearVelocity) now solves line, plane and vector targets in their own axes, with per-axis or magnitude limits. [AngularVelocity](https://create.roblox.com/docs/reference/engine/classes/AngularVelocity) uses torque-limited angular impulse. A moving reference can transfer a reaction; anchored or filtered references are read-only.
- [VectorForce](https://create.roblox.com/docs/reference/engine/classes/VectorForce), [Torque](https://create.roblox.com/docs/reference/engine/classes/Torque) and BodyThrust use assembly-relative lever arms and inertia. Angular impulses and the BasePart torque conversions share a shape-aware tensor.
- [LineForce](https://create.roblox.com/docs/reference/engine/classes/LineForce) follows the attachment pair with optional inverse-square falloff, cap, center-of-mass application and reaction. [RopeConstraint](https://create.roblox.com/docs/reference/engine/classes/RopeConstraint) has a bounded winch in addition to its maximum length. [BallSocketConstraint](https://create.roblox.com/docs/reference/engine/classes/BallSocketConstraint) keeps pivots together, leaves free rotation alone and supports swing, twist, restitution and friction.
- Forces and joints use the composed rest pose through nested [attachments](https://create.roblox.com/docs/reference/engine/classes/Attachment) and bones, including intermediary folders. Parent the chain to a physical part; a camera or model pivot is not a weld. The public animated bone transform is not baked into physics.
- A moving endpoint wakes its connected, unanchored joint chain. Extra socket passes only correct linked pivots; they do not reapply motor budgets or friction. Replacing a world in the same VM clears old contacts and intent cursors.

These are bounded local approximations: the existing 512-assembly limit, 4,096 active-touch limit, 1/60 s target substep, axis-aligned collision bounds and 2 s explicit-step time cap remain. The solver does not guarantee convergence in arbitrary closed or heavily loaded chains. A script asking for an unsupported shape is not a test of exact Roblox geometry.

## Performance changes

- One in-place transform and two velocities per member. Derive Position, Orientation and Rotation from the local frame unless an independent received value requires a stored override. Preserve pose revisions and update Actor reads.
- Keep computed mass until a part, material or hierarchy change invalidates it. Share a compact member index between mechanical joints and scenes with multiple relative drives.
- Scan disjoint contact runs conservatively. Preserve pair order and expand bounds when a collision shifts a later body. The tests compare the blocked and exhaustive paths, including welded sensors.
- Store scene slots in four bytes. On the measured 64-bit target the moving-part cache entry fits in 24 bytes, including its optional sensor row index. Allocate passive bounds on first use, at most one row per part per cached scene. Passive sensors keep 8-byte references in scan order, in groups of 32. Recompute group bounds only after an edit or membership change; the sweep and overlap passes share the snapshot. Nested steps retain the outer frame’s sensor view by copy-on-write. These are structure sizes, not process memory savings.

## Whole-worker measurements

Local Linux release builds. This compares the starting gameplay engine (`58af4984`) with the final engine code (`121453ce`). The baseline for the stepper comparison adds only the same test source. The deployed release is not the baseline.

| Worker scene | Equal work | Pairs / window | CPU seconds | CPU change | Mean RSS MiB | RSS change |
|---|---|---:|---:|---:|---:|---:|
| 320 moving + spinning parts | 180 frames; 1,920 checks | 5 × 5 s | 1.39 → 0.75 | −46.04% | 39.77 → 39.68 | −0.08% |
| 96 boxes on a floor | 300 frames; 768 contact samples | 3 × 7 s | 1.22 → 0.77 | −36.89% | 37.77 → 37.72 | −0.32% |
| Moving scenery + 512 passive sensors | 360 frames; 141 overlaps | 7 × 8 s | 0.58 → 0.51 | −10.34% | 46.56 → 46.77 | +0.14% |
| 2,048 distant sensors + two nearby | 180 frames; 270 overlaps | 5 × 5 s | 0.48 → 0.32 | −33.33% | 44.41 → 44.32 | +0.25% |

All 20 pairs used less CPU on the candidate. Both workers used the same fixture as a client Script with no network. Each trial used a fresh worker. Let the worker warm up for one second, then submit the job and measure a fixed window including the time after the scene finishes. Alternate order (AB/BA), never overlap. Require clean exit, no errors or warnings, and the same positive counters and checksum. Linux process user + system CPU comes from /proc, RSS is time-weighted at approximately 50 ms intervals. Absolute values are separate medians. Percentage changes use the median of each pair’s candidate / baseline ratio, so they may not match the rounded absolute columns.

These are paced workloads, not higher FPS. The fleet’s observed work span stayed near 3 s; the box scene took about 5 s and scenery about 6 s. Do not generalize the CPU gains to largely static maps. Sub-percent RSS changes across a few runs are not reliable evidence of a process-wide RAM reduction.

The passive-cache change was tested separately. An earlier three-pair moving-scenery check on `84a9b38c` was noisy, with a median paired CPU increase of 9.30% (separate medians of 0.52 and 0.53 CPU s). That prompted a cache for stationary sensors. With it, all seven moving-scenery pairs used less CPU than the starting build, with a small +0.14% paired shift in mean RSS. Against `84a9b38c` alone, the cache cut CPU in the new passive-sensor fixture by 31.25% over five pairs (0.46 → 0.31 CPU s; 44.41 → 44.18 MiB). These comparisons have different baselines; do not add the percentages.

## Isolated physics measurements

This earlier component measurement compares `58af4984` with `84a9b38c`, before the passive-run cache. Use the worker table above for the final build. Seven pairs per scene, 42 release processes. CPU and new allocation requests are per batch of **eight** steps. Values are independent medians (before → after); reductions are relative to the baseline median. This is a component test, not a whole-session forecast.

| Scene | CPU ms | CPU reduction | Allocation requests | Requested bytes saved | RSS MiB |
|---|---:|---:|---:|---:|---:|
| 320 moving sensors | 36.282 → 9.074 | 75.0% | 259,536 → 51,920 | 74.5% | 30.94 → 30.70 |
| 160 movers + 8,192 fixed triggers | 45.598 → 7.091 | 84.4% | 126,310 → 26,317 | 73.3% | 51.02 → 50.93 |
| 384 collidable boxes | 31.861 → 10.356 | 67.5% | 311,341 → 62,169 | 73.7% | 31.38 → 30.89 |

The idle shortcut was also measured separately around the targeted change (`027119bf` → `bec53f91`). In a **debug** build after one warm-up, seven runs of 300,000 calls each gave median thread CPU of 1,040 → 492 ns per call. The hook checks that no simulation was started. This is not a measure of idle CPU for the entire process.

## Correctness and coverage

2,314 tests passed, 0 failed, 12 ignored, 1 deliberately filtered (the authorized external animation asset) across the library and 42 selected integration-test targets on Linux. A platform-specific target may contain zero tests. The suite used one test thread, with the original 5 µs idle limit intact. The exact Cargo invocation and counts per target are in measurements.json.

The final offline worker passed nine independent client-Script scenarios, with 2,858 counted frames across eight of them and 126 API checks in the ninth. The mixed mover fixture includes a two-level socket, a winch, a relative force, a reversing plane drive and an equal-and-opposite line force. The larger scenery check spans 1,200 frames, 8,192 static parts and 16,384 value objects. These functional runs are separate from timing.

No live-game or production change was made. The patch starts at `58af4984` on the earlier gameplay branch; it depends on prior scene, contact and pose changes. It is not a patch for a bare release checkout.

## Reproduction

Linux x86-64, Rust 1.92, `CMAKE=/usr/bin/cmake`. Run from the repository root. Cargo dependencies must already be cached for `--offline`. No accounts, external assets, or running games are required.

```sh
CMAKE=/usr/bin/cmake cargo test --locked --offline --manifest-path rust-client/Cargo.toml --lib -- --test-threads=1 local_physics::
CMAKE=/usr/bin/cmake cargo test --locked --offline --manifest-path rust-client/Cargo.toml --test physics_step_cost --test actor_received_overrides --test offline_roblox_api -- --test-threads=1
CMAKE=/usr/bin/cmake cargo test --locked --offline --manifest-path rust-client/Cargo.toml --lib -- --ignored --nocapture --test-threads=1 measure_warm_idle_physics
ROVE_STEPPER_BENCH=1 ROVE_STEPPER_SCENE=boxes CMAKE=/usr/bin/cmake cargo test --release --locked --offline --manifest-path rust-client/Cargo.toml --test physics_step_cost -- --test-threads=1 --nocapture
```

For the stepper A/B, apply only `rust-client/tests/physics_step_cost.rs` to the starting tree. Use separate Cargo targets, identical options and identical test sources. The other scene names are `sensors` and `triggers`. Each fresh process runs one warm-up batch and nine measured batches of eight 1/60 s steps, checking movement, spacing and absence of spurious contacts. Each measurement includes Luau dispatch and the result checks in the script, not world load. In each process CPU and RSS are medians; allocation data is from the median wall-time batch. Alternate baseline-first and candidate-first over seven pairs per scene and take each column's median across processes.

The test binary counts Rust allocator requests and requested bytes (including resized blocks) with relaxed atomics. That is allocation traffic, not peak heap or RAM. Linux process CPU uses `CLOCK_PROCESS_CPUTIME_ID`. RSS is sampled between batches from `/proc/self/status`. The release session worker is a separate binary and does not contain the test allocator.

For the worker measurements build `terminal/Cargo.toml` with `--release --locked --offline --features embedded-worker` on both versions, using different `CARGO_TARGET_DIR` values. The ordinary Luau scenes in `rust-client/tests/fixtures/offline-*.luau` print a final work record; require equal work and a clean offline exit. Do not compare time to finish with CPU usage: automatic frames are paced.

The accompanying offline package includes two Node.js helpers. Run `node /path/to/check-engine.cjs /path/to/rove-terminal` from the candidate checkout to replay the nine scenes; to replay just one, add e.g. `engine-movers`. Run `node /path/to/compare-steps.cjs BASE_TEST_EXE CANDIDATE_TEST_EXE 7` for the isolated release comparison. The latter takes the test executables from `cargo test --no-run`, not the worker. Neither command joins a game.
