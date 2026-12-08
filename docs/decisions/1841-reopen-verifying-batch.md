# 1841: a restart reopens a first-verification batch

Status: accepted (#2033).

A restart used to abandon every unfinished batch. A batch in its first verification is now reopened under its own id when its tasks are back at the same heads, in the same worktree, so the runs it has out are attached to again and its own green result is reused.

Why only that case: the runs of a first verification are named by batch id and round, and the tree is checked against the integration head that was verified. Later tiers, rounds and promotion carry state (merged commits, CI runs, landed tasks) that is not kept, so they stay abandoned until it is.

Rule for reuse: a green is reused only for the same batch id over the same tree after a restart. Another batch or tree never lands on an earlier green; `verify_kept` is unchanged.

Not verified: reopening of a later tier, and a restart while promoting (#2014).
