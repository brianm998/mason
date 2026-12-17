# 2888: Conflict text lives in a pure ConflictPlan in each monitor

Status: accepted (#2827)

The badge, chip and plan-note text is built in `ConflictPlan` (Swift MonitorCore, Compose core), not in the views, so it is tested from fixture views without rendering. Held-out tasks link through the plan note's `#N` text (linked text) rather than a separate list, because the note already names them and the daemon's `held_out` is only a count.
