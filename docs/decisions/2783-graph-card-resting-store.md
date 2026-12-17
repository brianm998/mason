# 2783: resting cells in a per-task observable store

Decision: build the by-task cells once per sidebar assignment and observe each task apart from
`sidebar`, rather than caching inside `restingCells`. Cards cull to the viewport with
`onGeometryChange(.scrollView)`, available on the package's macOS 14 / iOS 17 floor.
Consequence: `RestingStore` keeps an entry per task id seen (emptied, not removed, when a task
leaves the sidebar).
