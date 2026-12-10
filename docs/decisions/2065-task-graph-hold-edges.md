# 2065: The task graph draws a file hold as an edge of its own kind

Status: accepted (task #2253)

A queued task held back by the file hold (s398) waits for another task as surely as one blocked with `--after`, so the task graph draws an edge for it. `GraphEdge.kind` says which kind of link an edge is: empty for a blocker, `"hold"` for a file hold. An empty default keeps old clients drawing every edge as before, and a hold edge then looks like a blocker, which is acceptable until the clients style it.

A hold edge never joins cards into a group and never moves a lane: a hold lapses by itself within `hold_back_secs`, and cards must not jump when it does. Only blockers form groups.

The daemon asks `file_hold` once per queued card, in the same call that writes the status text, and draws the edge only when the status text is the file-hold sentence. So the arrow and the words agree, and the git and plan reads behind `file_hold` are not repeated. The task waited for is added to the card's `needs`.

Core stays pure: the daemon gathers the hold, `task_graph::layout` only places it.
