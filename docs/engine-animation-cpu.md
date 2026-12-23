# Per-frame animation CPU

The engine tracks which world writes only move poses or velocity, rather
than treating every animation update as a possible size, hierarchy, joint
reference, or collision group change.

- Rig solving walks the active component, chooses its current root, then
  carries a solved transform down the tree. It keeps consistent breadth-first
  member ordering, applies writes atomically and preserves observed offsets on
  branches without a new target.
- Socket frames, attachment IDs and root scores are cached per VM/world,
  with at most 2,048 sockets, 1,024 joint IDs and 1,024 scores. Cache keys and
  retained references are capped at 128 bytes. Larger rigs are still solved.
  Reparenting, general edits, mixed writes and loss of change history force
  the corresponding reads to be repeated.
- Common transforms stay numeric until a caller needs JSON. A changed face
  control is still reconciled with script writes, including on track stop.
  Ray queries can update an existing part's pose and extents without
  rebuilding its unchanged collision data.

## Reproduce the comparison

Build the Linux workers in separate checkouts. Use e845518a as the earlier
checkout and 98775409 for the updated engine. Run the tests from the later
checkout that includes the benchmark scripts. Use a different CPU number
if necessary, or omit taskset on a machine where pinning isn't available.

```sh
CMAKE=/usr/bin/cmake cargo build --release --locked --offline --manifest-path terminal/Cargo.toml --features embedded-worker
node tests/offline-engine.cjs terminal/target/release/rove-terminal
taskset -c 3 node tests/compare-engine.cjs engine-rigs /path/to/before /path/to/after 6
taskset -c 3 node tests/compare-engine.cjs engine-faces /path/to/before /path/to/after 6
taskset -c 3 node tests/compare-engine.cjs engine-gauges /path/to/before /path/to/after 12
```

Substitute the actual binary paths when using a shared Cargo target. No
network or account is needed. The comparison starts each worker fresh,
alternates which binary runs first and checks the binary and fixture hashes
and the work counts. Each script asserts the results as it proceeds.
The 12 rigs have 120 animated joints, 3,840 end-position checks and 320 ray
hits. The 12 faces each have 32 channels, with changing, idle and externally
overwritten values, 3,840 checks and final checks after stopping.

## Paired release results

Linux process CPU seconds and worker memory in MiB. Each column is the
median for that build. The animation window spans the 300 frames after
warm-up. The gauge window spans 144 frames of reads and edits.

| Scene | Pairs | Stage CPU s | CPU change | Elapsed s | Peak MiB | Anonymous MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Rigs | 6 | 2.115 → 1.625 | -23.2% | 5.004 → 5.007 | 41.65 → 41.93 | 11.83 → 11.79 |
| Faces | 6 | 0.825 → 0.545 | -33.9% | 5.008 → 5.006 | 37.67 → 38.04 | 8.38 → 8.43 |
| Water gauges | 12 | 0.380 → 0.380 | 0.0% | 2.501 → 2.501 | 36.96 → 37.17 | 7.94 → 7.95 |

CPU is user plus system time from the worker's process counters divided by
CLK_TCK (100 here). Peak is VmHWM at the last sample, anonymous memory is
RssAnon at the end of the timed stage. Sub-MiB differences include allocator
and mapping noise. The gauge pairs were collected as 4 then 8 pairs. Their
first four pairs were 0.365 → 0.385 seconds; small timings varied substantially.

As a separate cross-check, Linux perf stat measured each whole worker,
including start and exit. Across three additional pairs the median retired
user instruction count fell 47.4% for rigs and 35.5% for faces. In four
gauge pairs it changed by +0.12%, while task clock increased 8.9%. CPU
frequency and other activity on the machine affect task time. These
measurements describe these scenes only, not a forecast for an entire game.
