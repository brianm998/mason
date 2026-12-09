# 1941: the Compose task graph mirrors the Swift one

- Slot, lane, status, edge shape and zones come from `TASK_GRAPH`; `TaskGraphGeometry.kt` only turns
  them into dp points, with the same numbers as the Swift geometry (decision 1936). No difference.
- Draw order is zone headings, one `Canvas` with every edge, then opaque cards.
- The home strip is a composable of its own that reads only `model.taskGraph`.
- The page's remembered scroll position is the sideways one, since that is the axis the graph scrolls on.
- Android shares the core geometry but draws with its own Material colours; `:android` cannot see `:app`.
