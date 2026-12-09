# 1914: the task graph view

The daemon sends one ready-to-draw `TASK_GRAPH` view, so the Swift and Compose monitors only draw
it. The layout is a pure function (`mason_core::task_graph::layout`); the daemon
(`task_graph_view.rs`) only gathers facts.

- `ViewKind` 12 was already `DOWNLOADS`, so `TASK_GRAPH` is **13** (and `View.task_graph` is 13).
- Who is shown: the live states, plus landed and failed tasks of the last 24 h (at most 100, the
  newest), plus any landed, failed or canceled task that still blocks a shown one. Proposed and
  deferred tasks are left out. Tasks in the sidebar's Needs attention section sit in the
  Stopped zone whatever their state.
- Slots left to right: Queued (the task admitted last on the far left), Exploring, Developing,
  Testing, Review (earliest entry furthest right), Landing (running batch furthest right), Landed
  and Stopped (newest first). Slots are unique and the zones tile them.
- Lane 0 holds tasks with no blocker link; each connected group sits on one lane from 1 up, packed
  first-fit by slot span with one empty slot between groups sharing a lane.
- Status: problem for failed or needing attention, for a task named by a current `stuck` health
  finding of warning or severe level (a note, "holders are progressing", does not count), and for a
  task with a failed or canceled blocker; waiting for queued and waiting, held or paused tasks;
  running otherwise; done for landed and canceled.
- The health loop keeps the stuck tasks in `Daemon::health_stuck` on every tick, so a view never
  judges.
