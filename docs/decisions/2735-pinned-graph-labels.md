# Decision 2735: pin the task graph's labels outside the scrolled canvas

The labels are drawn in overlay layers that follow the scroll offset on their free axis only,
instead of being kept in the canvas and counter-offset, or moved into sticky headers. The canvas'
geometry stays as it was, so cards, edges and scroll anchors do not change. `TaskGraphCanvas` keeps a
`labels` switch (default on) so it can still be drawn alone. Offset reading in Swift uses a
preference key because the deployment target predates `onScrollGeometryChange`.
