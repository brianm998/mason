# 1332: a repeated red gets a fresh-eyes diagnosis note

Decision: when a develop step circles (s511) or the test step is red on the same non-empty failing set twice, one read-only session in `repeat` mode writes a note for the next develop round, shown once like `mason task retry --message`. Why: the task otherwise goes round until `max_rounds` and fails before any diagnosis runs.

- It reuses the `submit_diagnosis` tool with a `repeat` object (`note`, `check_at_fault`, `check_why`) instead of a second tool, and `diagnose::prompt` / `session_spec`, so the contract and the session path stay one.
- Deep tier by default (`diagnose_repeat_model`, `diagnose_repeat_effort` override). For Claude the built-in failure diagnosis is Opus and the deep tier is Sonnet, so by default this session is lighter than a failure diagnosis; the task asked for the deep tier and an override is one key.
- Budget: one session per distinct failing set per task, rows counted with failure diagnoses against `MAX_PER_TASK`. A session without a note is recorded (verdict `none`, status `noted`) and counts, so it is not retried every round. A session that could not start records nothing.
- The row is stored with `failed_at` 0 and status `noted`, so no card, auto-apply or "applied recently" logic sees it.
- Circling restarts the round through `retry_task` with `restart` (as health's `restart_round`), `auto: true` so the note is not kept as an owner decision. The restart is skipped when the task moved on or the red changed while the session ran.
- The owner is told (through the recovery hand-off) only when the note says the check itself is at fault. `attention.rs` is untouched.
- The `check_runs` table of s511 had no writer outside tests; full develop `run_check` runs are now recorded in `jobs.rs`, so circling can fire in production.
