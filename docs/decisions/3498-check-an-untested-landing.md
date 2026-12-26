# 3498: a landing that skipped its tests has them run on the new tip

Task 3567. On 2026-12-21 a test went red on develop when its task landed untested; two batches
spent about 4 h each on it before the ledger held it.

## Decision

- When a batch lands a task with an open debt that is not MASON's own (skip, Land now, testing
  pause), one targeted run is queued for the new tip. A solo (land-alone) batch is left to its
  post-land run, which already runs what it owes.
- What runs: the suites those debts skip, picked by the impact map for the landed diff and
  narrowed to it (`dev_command`), plus one exit-script runner over the change's own scripts and
  the coverage map's picks within the landing budget. Each suite is held to 20 min.
- It runs at the batch's landing rank, ahead of debt work.
- A test is ledgered (`base`, `first_base` = the new tip) only when it fails twice on the tip and
  does not fail on the parent tip. A parent run that could not tell ledgers only a test that is
  surely absent there (no such script file, no `fn` of that Rust test name).
- The fix task is titled `<test> fails on <sha>`, or an open task that already names the test is
  joined. Nothing is held or reverted.
- What passed is taken off the debts' owed lines. A debt with no owed test or script left, that
  owed tests, is paid (the rule `settle_by_tests` already uses).

## Why not

- `settle_by_run` for the results: it pays whole suites, and this run is narrowed.
- A store table for the queue: a file in the landing directory survives a restart without a
  migration.
- The post-land tier: it runs whole suites, holds admissions and reverts, none of which a skip
  the owner chose should cause.
