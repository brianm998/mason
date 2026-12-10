# 2021: graph nodes and landing items carry a TaskRow

Context: task cards share one look; larger sizes need the data the sidebar row has.

Decision: add `TaskRow row` to `GraphNode` and `TaskLanding`, filled by `row()` with `body` cleared.

Why: one source for card data; the body is only for sidebar search and would bloat these views.

Consequence: the graph and landing views grow by one row per task.
