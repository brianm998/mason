# 2688: progress inside each landing step is display only

Status: the owner approved protected-file changes for this task in advance on 2026-12-13
(`crates/daemon/src/landing.rs`, `crates/landing/**`). No verdict, gate, order or slot logic changed.

**Decision.**

1. *One note per batch, written by landing, read by the views.* Landing says what a step is doing through
   `Landing::note`; the views show it only while the batch is in that step. The note lives in memory
   (`batch_progress::StepNote`): a restart loses a line, never a fact the store holds.
2. *Counts that landing already has are shown, not recomputed.* Merging uses the resolver's
   existing progress callback; the split search counts its own recorded runs; K is
   `plan::bisect_bound(n)` (the most runs `bisect` makes over `n` tasks for one culprit) and
   is raised when a search that needs several tasks runs past it, so "k of ~K" never shows k past K.
3. *`split_round` means a split started.* The verification round is `verify_round`, and `round_limit` is
   `max_fold + n + 3`.
4. *The waiting reason is per suite.* A suite queued for a node or a runner carries it; the step names how many.

Not verified here: behaviour on a live daemon; only `run_check` ran the tests.
