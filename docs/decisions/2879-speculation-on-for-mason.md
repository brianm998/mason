# Decision 2879: mason lands with `speculate = 2`

Status: accepted (task #3026; the config flip is a trust-file change and needs the owner's approval).

`.mason/landing.toml` now sets `speculate = 2`: while a batch verifies, the next one is stacked on
its merge result, inside a window that starts at 2, grows by one per landing and halves on a red
(decision 1446).

Prerequisite checked on 2026-12-17: of 168 round-1 mason batches in the last 3 days, 3 went red
(about 2%; 5 of 186 with every round), well under the 30% limit.

The window used to live only in memory, so a restart after a run of reds began again at 2. It is
now rebuilt from the stored batch outcomes (`Landing::seed_speculation`, `SpeculativeWindow::replay`)
and shown in the landing modes line ("stacking window 1 of 2").

Undo: delete the `speculate` line from `.mason/landing.toml`.
