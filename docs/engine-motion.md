# Local character motion and map memory

This work covers the in-VM WorldRoot solver, instance lifetime, and the storage used for local parts and clones. It builds on [the rigid-body and contact work](engine-physics.md). It does not change the renderer, UI, network sender or server authority. All comparisons below are from offline client Scripts, not a live server, and measure a single worker process.

## Behavior and bounds

- Normal locally driven Humanoids use the shared character controller against nearby scene colliders. Stairs, headroom, rotated wedges, slopes, rounded surfaces, trusses, turning and jump clearance have regression scenes. [Humanoid](https://create.roblox.com/docs/reference/engine/classes/Humanoid) rig height, slope settings and rotation flags feed the solver. Material and climb feedback follow the selected contact rather than a constant floor.
- Ground velocity includes linear motion and rotation around the assembly center, including [anchored parts with velocity](https://create.roblox.com/docs/reference/engine/classes/BasePart#Anchored). [GetRelativeVelocityAtFloor](https://create.roblox.com/docs/reference/engine/classes/Humanoid#GetRelativeVelocityAtFloor) uses current root motion minus the last sampled support velocity. Jumping keeps the horizontal component from takeoff until another contact replaces it. When a loose floor sleeps, automatic frames now sweep to the feet even if the root itself is non-collidable. Sleeping characters react to support changes.
- Loose assemblies continue to use the existing pair solver and box bounds. Their motion reaches a rider on the next integration step. High horizontal speeds subdivide up to 32 times, and a fast rise checks overhead clearance. This is bounded local simulation, not a general continuous collision guarantee. The normal walking adapter does not replace custom movers or the other specialized physics states.
- [Destroy](https://create.roblox.com/docs/reference/engine/classes/Instance#Destroy) keeps a parent lock on the retained instance. Removing an entire map no longer leaves a separate permanent set of old IDs. After 1,024 removals, the existing idle collector can finish the current cycle and a fresh one, no more than once per five seconds. It still obeys the existing spare-time checks and 2 ms slice cap. The map does not force a synchronous collection.
- Canonical local transforms and velocities stay numeric. A vector fits inline only if all three components survive a round trip through f32 unchanged. Other values keep full precision or their original encoding. Borrowed JSON views are lazy; exporting a snapshot does not populate all those views. Clones share immutable values, not references that require per-copy remapping. Weak lookup entries are pruned in batches. Creation records retain the pre-registration snapshot even if later edits detach it.
- A local pose transaction transfers its JSON fields to the journal instead of deep-cloning them. The world still receives one ordered revision per field, after validation. A short parent walk borrows IDs. Empty event deliveries skip the scheduler depth lookup. Direct part changes keep the usual Changed and property-specific events; attachments and joints retain their specialized handling.
- Internal worker frames can skip exporting the mutation log. Physics, actors and callbacks still see it during the frame. The runtime drops the rows at the reply boundary before expanding compact creations; it still processes jobs, services and other effects. Public poll(), raw calls, control calls and byte replies keep full mutation reporting and the existing truncation marker. This is not a script-controlled switch.

## Reproduction

Run from the checkout root with the locked Rust dependencies and Node.js installed. On the Linux build machine set `CMAKE=/usr/bin/cmake`. Build the two revisions in separate target directories so the workers are not overwritten. Neither a login nor a client session is needed.

```sh
cargo build --release --locked --offline --manifest-path terminal/Cargo.toml --features embedded-worker
node tests/offline-engine.cjs terminal/target/release/rove-terminal
```

The checker accepts scene names after the binary, for example `engine-support engine-platform engine-walk engine-crowd`. It requires matching work counters, completion after the script returns, no reported script errors or warnings, a clean exit and a worker report with no network use. Linux map stages also report RSS, peak RSS, anonymous memory and process CPU ticks. Run the candidate fixtures against both workers for performance comparisons; the movement regression scenes are correctness checks for the new worker only.

## Measurement method

The baseline is `c3159d1e`, prior local engine work, **not the production release**. The candidate is `a002d0a8`. Both binaries used the same Linux x86-64 host, release profile and embedded worker feature. No rendering, network, players or outside services were involved. Process CPU time is user plus system time, not frames per second. Memory is whole-process resident set size (RSS), not just the Luau heap. Results are workload-specific.

Each pair ran two fresh processes, sequentially, alternating baseline-first and candidate-first within each series. The numbers in each column are independent medians. Percentage changes use the median of paired candidate/baseline ratios, so they can differ from the ratio of the two columns. The raw paired data and worker hashes accompany the report. Treat small differences as noise on a shared machine.

For the three fixed-window scenes the offline harness was `experiments/luaur-worker-bench/run.py` from `e00c2fc6` (blob `43162242`). Each arm had a one-second warm-up, a five-second window, 50 ms samples, and the same client Script and work counters as its pair. Example with the harness and binaries outside the checkout:

```sh
python3 -B /path/to/run.py --baseline /path/to/baseline --candidate /path/to/candidate --mode client --warmup 1 --pairs 5 --duration 5 --sample-interval 0.05 --script rust-client/tests/fixtures/offline-engine-crowd.luau --marker ROVE_BENCH_WORK
```

The work-span markers are timed at the parent’s first receipt of output. Output batches can shift these times by roughly 250 ms, so they are not precise in-VM durations. CPU and RSS come from separate process samples.

For map stages, run `tests/offline-engine.cjs` against each worker separately. The parent samples the child on receipt of each stage message. A marker is separated from the next operation by idle frames. CPU ticks are divided by the measured Linux clock tick rate (100 Hz). Peak for these tests is the process high-water mark at the last sample. No script forces garbage collection.

## Results

Baseline → candidate. The first three rows use time-mean RSS and the sampled peak over the measurement window. The last three use RSS and process peak reported at the read or final settled marker. Each row measures a different workload.

| Scene | CPU seconds | RSS, MiB | Peak, MiB |
| --- | ---: | ---: | ---: |
| 96 walkers | 0.99 → 0.56 (-41.0%) | 38.5 → 38.0 (-1.5%) | 39.0 → 38.5 (-1.4%) |
| 320 moving and rotating parts | 0.76 → 0.63 (-17.1%) | 39.5 → 38.6 (-2.5%) | 40.1 → 39.2 (-2.6%) |
| 24,576 pose changes | 1.39 → 1.32 (-4.4%) | 55.4 → 45.8 (-17.3%) | 57.5 → 50.6 (-12.8%) |
| 12,288 parts kept alive | 1.05 → 0.80 (-23.8%) | 72.6 → 57.5 (-20.8%) | 74.1 → 57.5 (-22.4%) |
| Two 6,144-part clones, through readback | 0.87 → 0.45 (-48.3%) | 73.1 → 57.6 (-21.1%) | 93.2 → 72.4 (-22.3%) |
| Three map removals | 1.85 → 1.54 (-16.2%) | 65.0 → 44.3 (-31.6%) | 73.8 → 55.3 (-25.1%) |

- **Walking:** Five pairs. All 96 characters completed 180 frames with 576 checks per run.
- **Fleet:** Five pairs, 320 moving and rotating bodies and 1,920 checks per run.
- **Repositioning:** Ten pairs, 6,144 parts moved four times. Both workers fired 128 expected events and passed 24,576 checks. Nine pairs used less CPU on the candidate. In a previous version (`a5885051`, 15 pairs) the median CPU change was +1.5%; after the follow-up work it was −4.4%. The independent pair series both use the same starting baseline, not each other.
- **Resident map:** Three pairs, 12,288 parts kept reachable. The script read each part’s transform, size and anchoring before the final sample.
- **Cloning:** Five pairs. CPU from the template marker until both clones existed went from 0.61 to 0.20 s (67.7% less). The table includes the additional readback of both copies. All three trees stayed reachable. One source part changed between copies. The test checked the remapped reference in each copy.
- **Removal:** Three pairs. Three rounds each created 4,096 Parts and 4,096 IntValues. After each removal the scene waited 360 more Heartbeats, retaining one handle per round. Final RSS ranged from 64.8–65.1 MiB before and 43.8–44.7 MiB after.

## Verification

The library plus 42 integration targets passed: **2,360 passed, zero failed, 12 ignored**. One additional test requiring authorized live asset delivery was filtered out. The command below uses the same target list.

```sh
cargo test --locked --offline --jobs 2 --manifest-path rust-client/Cargo.toml --lib --test allocator_ownership --test physics_step_cost --no-fail-fast --test clone_large_world --test allocator_reclaim --test character_dynamics --test received_movement \
  --test model_move_to --test model_pivots --test grounded_runtime --test part_queries \
  --test engine_pose_runtime --test transform_notifications --test joint_poses --test attachment_transforms \
  --test humanoid_state_runtime --test humanoid_health_runtime --test animation_poses --test animation_curves \
  --test actor_received_overrides --test animation_assets --test attribute_runtime --test attributes_owned \
  --test bindable_runtime --test bulk_move --test camera_projection --test collection_runtime \
  --test hierarchy_runtime --test instance_destruction --test mass_runtime --test model_scaling \
  --test orbit_runtime --test part_color_runtime --test player_lifecycle --test point_velocity_runtime \
  --test portable_text --test property_alias_runtime --test property_runtime --test received_attributes_runtime \
  --test shared_received_world --test offline_roblox_api --test owned_part_runtime --test rust_host_smoke \
  -- --test-threads=1 --skip authorized_asset_delivery_decodes_a_real_clip
```

Three additional release worker integration tests passed, covering job completion after yielding, recovery from a script error, clean shutdown on closed input, and the RAM budget. They were selected by name for offline use:

```sh
cargo test --release --jobs 2 --locked --offline --manifest-path terminal/Cargo.toml --features embedded-worker --test worker -- dashboard_executes_persistent_yielding_luau_and_leaves_cleanly closing_terminal_input_stops_its_worker whole_process_ram_budget_grows_after_a_real_large_allocation --test-threads=1
```

The release worker passed all 17 offline scenes (5,594 counted frames in 16 scenes and 126 separate API checks). The new sleeping-support fixture caught a regression even after the explicit-step checks passed. On `452d0f82` the rider fell through a sleeping loose platform to Y=1203. On `a5885051` it stayed at Y=1205, jumped, landed back on the platform and dropped to Y=1203 only after removal. The test uses automatic Heartbeats and does not force a physics step.

The worker measurements are not a live Roblox comparison. The existing bounds on simulated bodies and contacts still apply. Some cases, such as thin obstacles at extreme speeds or very large stacks of moving platforms, remain approximations.
