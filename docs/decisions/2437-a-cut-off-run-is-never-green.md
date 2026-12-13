<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2437: a run that was cut off is never green

Status: accepted.

Landing batch #1512 (32 tasks) ran its narrowed cargo-workspace pick (26 test groups) on one
GitHub runner. GitHub stopped the run step at its 3600 s limit with the daemon's `it` binary
(1,630 tests) still running, so most of the selected test binaries never ran. 31 tasks landed on
that run, largely untested.

Sequence, from `b1512-r1-0-u-cargo-workspace.{remote,log,attempts}` and the batch's stored run:

1. The `.remote` record says `timed_out=1`, `code=-1`, `signal=9`, no `ran_ms`; the log ends
   "the run was cancelled after its limit of 3600 s on the runner: GitHub stopped the run step at
   58 min". The run was known to be cut off: `remote_ran` set `Ran.timed_out`.
2. `judge_ran_with` gave `Verdict::Red { failures: [exit_census::the_census_lists_every_script_once_with_a_valid_class], why: "it ran out of time" }`.
   The one failure it named had run before the cut, in the `it` binary.
3. That test was on the known-red ledger (task #2635), so the red path of `suites::run_suite`
   called `classify`, which looked only at the named failures and the ledger and returned
   `RedClass::Baseline`; that became `SuiteOutcome::Excused`, a "done" outcome.
4. The batch saw a suite that was done and excused, so the batch was green. The landing timeout
   path ("timed out in ...: rerunning it whole once", `TIMED_OUT_ONCE`) is entered only for a
   suite that reports a `Product` red with no failing test named; it was never reached. The
   stored run reads "cargo-workspace: excused, also failing at the merge base (8bb3749a19): ..."
   next to "ran on GitHub ... run 49120430017".

Decision:

- Whether the run finished is an input of the decision. `mason_testing::verdict::Inputs` has a
  `finished` field; `suites::run_finished` is false for a run that timed out (our limit or the
  runner's; a bounded split's cut wave included, since `execute_sharded` returns that wave's
  `Finished` with `timed_out` at once), was stalled, or whose `StepFacts` say `cut`.
- `classify` on a run that did not finish never returns `Baseline`, `Quarantined` or `Flaky`.
  Failures that would have been excused are listed as `excused` (or `flaky`) of a `Product` whose
  `tests` hold only what is not excused. A cut-off run with only excused failures is therefore a
  `Product` red with no failing test named and feedback "is red (it ran out of time)": the shape
  the landing timeout path already handles (rerun whole once, then held; only a test still
  running at both kills is searched), and for a task's check or test step the existing "ran out
  of time" red, not green. No new path.
- Recording known red from a cut-off run is unchanged: tests that really failed still go on the
  ledger. They are not the reason the run passes.
- A new failure in a cut-off run is still the product's and still named.
- A run that finished is judged as before: failures that are only base-red or quarantined are
  excused.
