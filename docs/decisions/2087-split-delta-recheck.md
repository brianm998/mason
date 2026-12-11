# 2087: after a split, the next round re-checks only what removing the parked tasks changes

Status: proposed (task 2262). It changes what a landing round verifies, so it waits for the owner.

- When a round follows a bisect that parked tasks, and the red round vouches for everything else,
  that round runs a smaller re-check: each batch-tier suite's pick over the files that differ
  between the remaining union and the red round's union, plus the red tests on the remaining
  union. Before, it ran the batch tier's whole narrowed pick again. Reason: batch #1387 spent a
  35-minute run proving again results it already had.
- Why it proves the same. Let U be the red round's union and R the remaining union. Under the
  conditions below, every test in U's pick other than the red ones passed on U. R is U without the
  parked tasks, on the same base and with the same remaining heads, so R and U differ only in the
  files `git diff R U` lists. A test that reads none of those files answers on R as it did on U.
  The re-check runs every test that may read one of them. The pick is the same coverage pick a
  narrowed batch makes, with each file compared to its text in U. A file the map cannot place runs
  its target or package whole, and an unknown path runs the whole suite. The red tests also run on
  R. So the re-check covers every test whose answer could differ.
- Conditions, all required. Otherwise the round runs the whole pick, and the batch note says
  "the re-check after the split ran the whole pick: <why>":
  1. The base tip is the red round's.
  2. The remaining tasks and their heads are the ones the red round tested.
  3. The red round finished. No suite ran out of time: a new `OverRun::timed_out` set records a
     timeout even when the suite named failing tests, because `unfinished` holds only suites that
     named none. The build floor was not red, and CI reported no real failure.
  4. The red round's only reds were the failing tests the bisect ran alone (`can_run_alone`). The
     parking came from the `Bisect` rung with those tests. The impact-blame, mapped-CI and judge
     paths keep the whole pick.
  5. No red suite stops at its first failing test binary. A `cargo test` or `cargo nextest`
     command without `--no-fail-fast` stops there, so the red round did not run the rest of its
     tests. MASON's own project test has `--no-fail-fast`.
  6. Every batch-tier suite selected now also ran in the red round, and each has a pick (or
     nothing to run). A suite that cannot narrow, for example a path that reaches every target,
     sends the round back to the whole pick.
- The task asks that "the bisect showed them green on the remaining set" (part of condition 4).
  This is not required from the bisect. The re-check runs the red tests on the remaining union
  itself, before anything else. Reason: a halving search often never runs exactly the remaining
  set, so requiring that would almost never narrow (three tasks with the middle one at fault, as
  in #1387). Running those tests again is cheap and proves the same thing.
- The re-check does not add the smoke set. Reason: the smoke set ran on U and passed. A smoke test
  whose answer could change on R reads a file that differs, and the coverage pick already covers
  those files. If the pick is empty, only the red tests run, as the task asks.
- The result is kept under a `split-delta|...` filter in `batch_runs`. A round's `full|...` key
  and a rerun's `rerun|...` key never read it. Reason: it is not a whole verification.
- The lint tier, the clients tier, the other local suites and CI run as in any round. In
  particular, CI jobs that are not local suites get their one verification through CI, as s213
  requires.
- What a split leaves for the next round is held only in memory. A batch reopened after a
  restart runs the whole pick.
