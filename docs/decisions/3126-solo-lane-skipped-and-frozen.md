# 3126: skipped tasks and unheld tasks under a freeze land in the solo lane

Decision: with `verify = "after"`, a task whose whole test step was skipped lands alone, whatever the
base moved in, and the solo lane runs during a freeze for the fix task and for any task the freeze does
not hold. The post-land run owes and pays the skipped suites, and a red there is reverted or fixed as for
any solo landing.

Why: a skipped task has no test result to go stale, so the base-moved checks only delayed it; the batch
path cost 6.9 h for 219 tasks against 0.7 h for the solo lane, and the owner force-merged by hand what
the lane does. A freeze already says which tasks it holds; the rest need not wait for the fix.

Not decided here: partly tested tasks (`tests:list` debts) stay in batches.
