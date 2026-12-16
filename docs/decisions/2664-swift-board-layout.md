# 2664: the Swift monitor sends the layout choice only from the graph page

Decision: `Subscribe.graph_layout` carries the `taskGraph.layout` preference while the Graph page is shown, and is empty (auto) elsewhere.

- Home's mini graph reads the same `TaskGraphView` as the page, so it cannot have its own layout; sending auto off the page keeps it small-graph friendly.
- The page's picker re-sends the subscription when changed.
- Group label, separator and gutter rects mirror the band ones; the daemon alone decides slots and lanes.
