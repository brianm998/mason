# 2919: untested tasks batch with each other

Decision: a `Never` (untested) task batches only with other `Never` tasks, never with a tested
one. A batch of them runs lint, the build floor and the union's narrowed pick; their debts stay
open. Reason: 28 skipped tasks landed one batch each on 2026-12-17. A landing-only pause debt is
not untested, since the task's own test step runs.
