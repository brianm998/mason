# 2893: landing batches, debt runs and ledger reruns read the per-test evidence

Status: accepted (stage 3 of three; owner approval needed: landing and suites verdict code,
testing audit 2026-12-14, item R3). Extends 2864 and 2890; adds no second rule.

## Decision

- Every suite run goes through one function (`run_suite_observed`), and it already recorded the
  passes of a daemon-run snapshot run (2864). It now also reads them when the caller sets
  `Who::credit`: `suites::run_over` (a landing batch's tiers and the rungs that rerun a suite
  whole on the batch tree), `suites::debts::pay_with` and `suites::ledger_run`.
- The key is the same: (project, suite definition hash, tree, host kind). A rung on another
  tree (bisect subset, fix) therefore credits only names green on that exact tree. A name seen
  red on the tree (the batch's earlier failure) is never credited, so it runs again.
- A known-red or quarantined name is taken out of the credit before use, so it runs whatever a
  row says and is never lifted by a credit. A ledger rerun (`<suite>~ledger`) uses the known-red
  names of the base suite.
- GitHub runs leave the credited names out of their shards (`MASON_SKIP_TESTS`). When every
  planned name is credited and a complete listing is recorded, the suite is not run: it ends
  `Reused`, as the "identical code never tests twice" check does, so the tier's normal green
  record is unchanged. A node run uses a credit only in that whole case.
- Each use writes `<suite>: N test(s) already green on this tree, not run again` to the suite's
  notes (the batch note, the debt verdict, the ledger report). Nothing lands on a filtered run
  alone: a credit stands for a daemon-run green of the identical tree only.

## Callers that read the store

The test step (2864, 2890), landing's `run_over`, `pay_with`, `ledger_run`.

## Callers that do not

`run_alone` / `rerun_failing` (named failing tests always run), a forced whole run
(`whole_every`, #2388: `Who::fresh`), the scheduled full test and the #2813 end-of-pause whole
test (`suites::run_whole`, `Who::credit` false), candidate suites and a suite with no shard
command.

## Not verified

No measurement of the avoided runner-hours was made; the audit's figure is the only number.
`pay_with` and `ledger_run` are not driven with a fake runner in a test: the shared lookup
(`plan_from`) is unit-tested, and the batch rerun is shown in `tests/it/evidence_landing.rs`
at the store/skip-list level, not through a live landing batch. Coordination with #2669, #2833
and #2875 is by the key only: an infrastructure red records no green, so it cannot be credited.
