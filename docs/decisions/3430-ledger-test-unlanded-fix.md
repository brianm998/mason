# 3430 — A direct `ledger_run` test names a task that has not landed

A landed fix task with ledger entries owes a re-run, started by `after_landing` or the periodic
sweep. It uses the task's `ledger/wt` checkout. A test that lands the fix and then calls
`ledger_run` itself can have that checkout removed by the second run, and the first git command
there fails with "No such file or directory". This is read from the code; it was not reproduced.

The excused-test case needs only a task id that owns the entries, so it files a task and leaves it
unlanded. Its assertions are unchanged, and so is production code, where `ledger_run`'s only
callers are the re-run threads, one at a time per task.
