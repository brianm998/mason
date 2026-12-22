# 3344 — A red that was already there before the task landed settles its debt

A debt stays open only while its task could be the cause of a red. After
`suite_proof`, `batch_whole_proof` and `red_excuse`, `suite_settled` now tries
`red_before_landing`: every failing test of the suite's latest red at a base
holding the task's commit must (a) have been recorded red (`test_reds`) on a
tree of the base from before the task's entry, and (b) not be touched by the
task's diff (`task_touched`). Run notes (` (over 900 s)`) are stripped before
names are compared; a script that never ran is no red; a red that names no
test never settles. A red not excused keeps #3126's wait for its fix task.

The "before" trees are the trees of the first 400 commits behind the task's
entry on the base, not every tree outside the set that holds the task: a red
on a task branch's own test round is not history of the base.

`record_ci_greens` keeps the failing names of a CI run that was red on a
mapped suite under the key `ci:<suite>` in `test_reds`, on the run commit's
tree, so nightly and develop runs feed the rule without a repay run. A job
whose log names nothing is kept as an unnamed entry that no earlier red
matches. Such a run is never recorded as green.
