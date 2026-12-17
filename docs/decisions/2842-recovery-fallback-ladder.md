# 2842: a fallback ladder when a recovery session gives no verdict

Owner decision (2026-12-15): an error must never stop the pipeline. A session that ends with no
verdict is not a hand-off yet.

- Rung 1: a `crash`, `host_*` or `deadline` end runs the session once more at the deep tier. The
  attempt is a `fallback` recovery row (`fallback:tier`), not a diagnosis row, so it spends no
  per-failure or per-task budget.
- Rung 2: the task is retried from develop, with the brief and the failing log tails as the note
  (`fallback:develop`, at most twice per task).
- Rung 3: the owner gets the hand-off.
- When `NO_VERDICT_STREAK` trips, recovery pauses for 30 minutes: new sessions are refused, and
  the task gets a "no session started" row that `retry_no_session` picks up. The existing
  `diagnosis-no-verdict` alert is the one alert.
- `[health] handoff_ttl_h` (default 2, 0 = off): a hand-off with no word after that long runs the
  ladder again and is named in the health finding `failures:handed-off`.
- `[landing] fix_task_rounds` (default 3): a failed base-fix task goes back to develop with the red
  logs; after that a fresh task with the accumulated body, logs and the last attempt's diff is
  filed and the post-land freeze points at it. CI freezes keep their own watch.
- Slot waits (`acquire_llm`, challenge, refine) end when the task closes or after 30 minutes.
- Early diagnosis exits write "no session started: <why>"; a panic hands off; a recommended option
  that fails to apply calls triage like the other card paths.

Trust: this is pipeline policy the owner approved. It changes no gate, limit or verdict logic; the
`landing.rs` and `triage.rs` files are not edited (the base-fix pass runs from the auto-retry tick).
