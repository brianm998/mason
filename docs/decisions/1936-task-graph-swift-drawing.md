# 1936: the Swift task graph is drawn from the daemon's layout, cards opaque, edges in one layer

- Slot, lane, status, edge shape and zones come from `TASK_GRAPH` (1914); the client maps them to
  points only (`TaskGraphGeometry`), never reorders or re-lays out.
- Draw order is zone headings and separators, one `Canvas` with every edge, then the cards with an
  opaque status-coloured fill, so an edge can never show above a card.
- Colours come from existing theme colours (running `ok`, waiting `slow`, problem `attention`,
  done `muted`), so no token changes.
- The Home strip is a view of its own that reads only `model.taskGraph` (decision 0530), so graph
  updates do not redraw Home.
- The existing `task-graph-page` entry of `clients/features.toml` is used for the full page instead of
  a second `task-graph` entry; the strip gets `task-graph-home-strip`.
