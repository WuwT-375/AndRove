# NPC navigation: links, local terrain and route changes

Rove's local planner builds a route. Game code controls the NPC, including
travel on a ferry, lift, zipline or other custom link. This is an offline
implementation, not a recording of Roblox's navigation mesh.

## Use a link

Create two attachments on walkable decks in Workspace, then create a
[PathfindingLink](https://create.roblox.com/docs/reference/engine/classes/PathfindingLink)
between them. Direction is from Attachment0 to Attachment1. Turning
IsBidirectional off removes the reverse crossing. The **departure** waypoint
has the [Custom action](https://create.roblox.com/docs/reference/engine/enums/PathWaypointAction)
and link label. Its next waypoint is the landing, which can itself be a
departure for another link. Do not walk or interpolate across a Custom edge.

```luau
local service = game:GetService("PathfindingService")
local link = Instance.new("PathfindingLink")
link.Attachment0 = workspace.WestDock.Board
link.Attachment1 = workspace.EastDock.Exit
link.Label = "Ferry"
link.IsBidirectional = false
link.Parent = workspace

local path = service:CreatePath({
    AgentCanJump = false,
    Costs = { Ferry = 2, Water = 20 },
})
path:ComputeAsync(link.Attachment0.WorldPosition, link.Attachment1.WorldPosition)
if path.Status == Enum.PathStatus.Success then
    local points = path:GetWaypoints()
    for i, point in ipairs(points) do
        if point.Action == Enum.PathWaypointAction.Custom then
            print(point.Label, point.Position, points[i+1].Position)
        end
    end
end
```

A [link's cost](https://create.roblox.com/docs/characters/pathfinding#pathfinding-links)
weights that crossing; `math.huge` excludes it. Local floor, clearance and
modifier checks still apply at both ends. The planner compares available
links against walking, jumping, dropping and climbing; it does not invent a
link where there isn't one. Automatic jumps carry the
[Jump label](https://create.roblox.com/docs/reference/engine/datatypes/PathWaypoint),
and truss climbs use Walk with the Climb label.

## Watch a route

[Path.Blocked and Path.Unblocked](https://create.roblox.com/docs/reference/engine/classes/Path)
receive 1-based waypoint indices. Subscribe, then compare each index with
the NPC's progress. Events may refer to a point behind the agent. An event
does not recompute the route or move the character. Recomputing the same
path resets its previous blockage history. Disconnect listeners when the
NPC stops using the path.

Rove samples subscribed routes after physics, about once per 0.1 simulation
seconds, with up to two rechecks per admitted frame. The world change log
skips unchanged scenes. Old batches finish before new ones start. Changes
that come and go within a sample window can be missed. A continuous wall
counts as one blocked stretch; separate stretches can have independent
events. A broken crossing blocks its landing index. `CheckOcclusionAsync(i)`
checks the remaining waypoints and outgoing edges from i, returning the
first hit or -1. An index beyond the last waypoint of a successful path is
an error. Rechecking an unchanged stretch does not re-fire its notification.

## Bounds and representation

- The existing grid search is still bounded: 16,384 expanded nodes, four
  floor layers per grid column and at most 4,096 waypoints. An oversized
  route fails rather than returning success halfway through a crossing.
- Up to 512 local link candidates are considered in stable ID order.
  Both attachments must be live and under the same Workspace, outside
  WorldModels. A stop projects vertically onto a nearby standable surface
  (at most 2.5 studs above or the agent height clamped to 4–12 studs below).
  Floating anchors far from a floor and coincident stops are ignored.
  Near transfers try at most 16 other local stops per distinct position.
- Link and modifier labels are bounded to 128 UTF-8 bytes. Traversal
  validation compares the projected stops, direction and label. Replacing a
  link with an equivalent one leaves the route usable.
- Script edits share the local terrain grid. An occupied cell is represented
  as a full 4-stud cube, not a smoothed surface or a swimming simulation.
  Adjacent cells merge only across complete matching faces of one material.
  The terrain regression reconstructs all 19,968 occupied cells from eight
  boxes, including a tunnel and two materials.

## Reproduce offline

Run from the checkout root with the normal build prerequisites installed:

```sh
CMAKE=/usr/bin/cmake cargo test --locked --offline --manifest-path rust-client/Cargo.toml --lib pathfinding -- --test-threads=1
CMAKE=/usr/bin/cmake cargo build --release --locked --offline --manifest-path terminal/Cargo.toml --features embedded-worker
node tests/offline-engine.cjs terminal/target/release/rove-terminal engine-links engine-nav-load
```

If using a shared target directory, substitute the actual worker path.
The [ferry fixture](../rust-client/tests/fixtures/offline-engine-links.luau)
handles a transfer, breaks and restores both links, then carves and repairs
a terrain causeway (126 frames, 17 checks). The
[load fixture](../rust-client/tests/fixtures/offline-engine-nav-load.luau)
keeps eight subscribed paths and 4,096 distant parts, moves one part
for 120 frames, brings it into the route, then removes it (208 frames,
32 checks). The runner checks that the worker did not use the network,
completed the script and exited cleanly.

## Release measurements

Linux offline worker, 4,096 scenery parts (one moves), eight subscribed NPC routes.
All runs include link support, edited terrain and automatic path events.
The worker before these features fails the ferry scene, so it is not a
like-for-like performance baseline.

In an isolated comparison of the bounds filter (four alternating pairs),
median CPU time while scenery moved outside the route went from
1.005 s to 0.080 s. Reusing the raycast bounds skips full geometry reads
for parts outside the query, with the normal fallback for unknown bounds.

The following medians compare six alternating pairs of the initial navigation
build (78a25226) and the finished code (13329c14). The order swaps each pair.
Each run starts a fresh worker and verifies all 32 checks and 208 frames.

| Metric | Initial navigation | Finished | Change |
| --- | ---: | ---: | ---: |
| Process CPU, 120 distant-motion frames (s) | 1.030 | 0.085 | -91.7% |
| Process CPU through final sample (s) | 1.675 | 0.370 | -77.9% |
| Resident memory after distant motion (MiB) | 45.83 | 43.14 | -5.9% |
| Peak RSS through final sample (MiB) | 48.50 | 45.82 | -5.5% |

CPU is worker user + system time from Linux process ticks (100 per second).
RSS and the high-water mark are sampled from the worker, not the Rust build
or the test runner. The measurements describe this fixture only, not a
percentage for a whole game, physics generally or a production deployment.
