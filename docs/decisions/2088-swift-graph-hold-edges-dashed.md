# 2088: Swift task graph draws file-hold edges dashed

## Context
The daemon's task graph sends file-hold edges (`GraphEdge.kind == "hold"`, #2253) next to blocker edges (empty kind). A hold is a wait that lapses by itself within the project's hold time, not a dependency, but the Swift monitor drew both alike.

## Decision
- The kind travels with the geometry: `GraphEdgePath.kind` and `GraphStripSegment.kind` in MonitorCore, so the view does no lookups of its own and the kind is testable without drawing.
- A hold is dashed (5/3 pt on the page, 2/2 pt on the Home strip) in the same colour, width and arrowhead as a blocker. Only the dash differs, so the graph's colour meanings (status tones) are not overloaded, and a hold still reads as "this waits on that".
- The strip keeps hold segments, dashed, rather than leaving them out: its segments are long enough for a short dash to read.
- Unknown kinds draw as a blocker (solid), the earlier behaviour.

## Consequences
The Compose clients do the same in their own task. No features.toml entry: the task-graph feature is unchanged in what it offers.
