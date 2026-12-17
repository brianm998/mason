# 2823: the Compose monitor sends the layout choice only from the graph page

Decision: as in decision 2664 for Swift, `Subscribe.graph_layout` carries the `taskGraph.layout` preference while the Graph page is shown and is empty (auto) elsewhere; the picker re-sends the subscription.

- Home's mini graph reads the same `TaskGraphView`, so it can have no layout of its own and never shows the picker.
- The group gutter exists only for a board view (groups, no bands); the timeline geometry is unchanged.
- The daemon alone decides slots and lanes.
