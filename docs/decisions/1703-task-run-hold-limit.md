# 1703: a task's `mason run` is bounded

Decision: a task's `--exclusive` is not honoured (it runs with its `--needs`, at least
`compile=1`); its `mason run` ranks behind test steps and landings; and a task run that has held
`compile` or `test-suite` units longer than `[order] task_run_hold_max_s` (default 1800, 0: off)
while a test step, check or landing has waited 5 minutes for them is stopped.

Why: one task's single-process command held every `compile` unit for 35+ minutes, twice in a day,
while tests waited. This changes budgets (leases and limits in `crates/daemon/src/sched.rs`), a
protected file, and needs the owner's approval. A person's `--exclusive`, other origins, the
`exclusive_origins` setting and the self-update build's lease are unchanged.
