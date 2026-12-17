# 2864: per-test evidence of daemon-run snapshot runs

Status: accepted (stage 1 of three; owner approved, testing audit 2026-12-14, item R3).

Replaces two statements of decision 1680: that an agent's `run_check` greens are never reused,
and the bullet "No second cache".

## Decision

- A test that passed in a run the daemon itself ran from a snapshot of the tree (on GitHub or on
  a node) is evidence for that tree, per test, whatever started the run, an agent's `run_check`
  included. It is stored in `test_greens(project, def_hash, tree, host_kind, test, task, at_ms)`,
  kept 14 days. `def_hash` is the hash of the suite definition's own suite, never the narrowed or
  project-test-filled copy a step runs; `host_kind` is `github` or `node`.
- Every failed test of such a run, and every test that failed at any point of its output (a flaky
  one), is stored as a red for the tree (`test_reds`, any host). A red wins over every green of
  that test and tree, recorded before or after.
- Excluded, so never a green: anything from the agent's own worktree (no `ran_on`); a known-red or
  quarantined test; a pass the suite's `credit_regex` marks (`(cached)`, `(from cargo-workspace)`);
  a test that was red on that tree; and every test of an `exit-scripts` run whose env had
  `MASON_EXIT_CACHE` or `MASON_TASK_CACHE`. Narrowed and candidate runs record too: recording does
  not depend on `record_proof`'s early returns, and `record_proof` itself is unchanged.
- A run of the whole suite that finished clean and green also records how many tests it executed
  (`test_green_runs`, the shards' `credited test(s) not run` counts added back), a complete
  listing for the key.
- The submit gate's `greens.json` greens stay as they are and are the one case that skips a whole
  suite without a listing.

## Use in this stage

Only the test step's own retries and restarts, and any other earlier run of the same tree, in the
loop of `suites/run.rs`:

- A suite whose planned names (`selected_tests`, or the union of the recorded shard lists) are
  all credited, with a recorded listing for the key that is no longer than the credited set, is
  not run: `<suite>: every test already green on this tree (run <id>), not run again`.
- Otherwise a sharded GitHub run is given `skip` in `.mason/run.json`; `scripts/test-shard.py`
  leaves those tests out of every share and prints `test-shard: N credited test(s) not run`. The
  step says `<suite>: N test(s) already green on this tree, not run again`.
- Not applied: the whole-suite landing round (`sel.whole`), a candidate run, the last round before
  the task fails (it runs in one go for the base check), a suite with no shard command (only the
  whole-suite skip applies), and a node run (the daemon does not split it; only the whole-suite
  skip applies).

Stage 2 (credit the develop check's greens to the test step) and stage 3 (landing rungs, debts,
the ledger) use the same store and are decided separately; the end of a testing pause (#2813) is
not credited here.

## Not verified

The note's count is the credited set, taken before the run: where placement changes between the
lookup and the run, the run may skip fewer tests than the note says. No full daemon step ran against
a real runner; the daemon-side behaviour is tested at the seams (evidence recording, the skip
plumbing into `run.json`, `test-shard.py`).
