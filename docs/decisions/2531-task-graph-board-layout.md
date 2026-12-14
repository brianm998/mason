# 2531: the task graph's board layout

## Decision

Above `BOARD_MIN_TASKS` (20) shown cards the daemon uses a board layout; below it, or when a client asks for `timeline`, the old layout is unchanged. The client may ask with `Subscribe.graph_layout` (`auto`/empty, `timeline`, `board`) or `?layout=` on `/views/task_graph`.

Home's mini graph and the graph page use the same TASK_GRAPH view on one subscription, so the choice applies to both. Home never sends a choice, so with no page choice it is auto.

## Placement

Columns are the zones that have a card; a zone is as wide as the largest level count of any cluster in it, or the slots its pool needs (`ceil(count / 6)`). Clusters (components over blocker and hold edges) each get a strip of lanes; a task waiting on a same-zone task sits one slot further left per level; a strip is as high as its fullest (zone, level) cell. Strips run by highest priority, furthest-along zone, lowest id. Edgeless tasks wrap into at most six rows in a pool strip per project. `bands` is empty in board mode; `groups` carries the strips.

## Not decided

Pool strips use project-name order, as the core knows no other.
