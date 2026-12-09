# 1956: Swift graph arrows point at the needed task

Decision: an edge starts at the waiting task and the head sits at the blocker. The daemon's
`GraphEdge.from` is the blocker, so the geometry swaps its ends; the curve of an arc is unchanged.
Band labels use a fixed 56 pt left gutter, added only when the view has bands; nothing is laid out
in the client. Landed tasks are reached through the trailing cell, not drawn.
