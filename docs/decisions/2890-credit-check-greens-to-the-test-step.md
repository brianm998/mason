# 2890: an agent's check passes are credited to the test step on the same tree

Status: accepted (stage 2 of three; owner approval needed, testing audit 2026-12-14, item R3).
Extends decision 2864, which states the rule; this adds no second rule.

## Decision

- Stage 2 is live. After every suite an agent's `run_check` ran on GitHub or on a node from a
  snapshot (never a local run, never a diagnostic `suite:` run, never a run that was stopped,
  reused from an earlier call, or ended in its build), the check parses the run's whole log with
  the suite's own parser and records it exactly as the test step does (2864): passed names,
  red names, and, for a run of the whole suite that finished green, the complete-run total.
  The same exclusions apply (known-red names, credit-marked passes, an `exit-scripts` run with
  the cache variables set).
- A scoped check (`tests`, `packages`, `changed`) records only the tests it ran and no total.
- The test step looks up the credit on its first run too, not only on fail-first retries. When
  the credited names cover the suite's planned names and the recorded listing, the suite is not
  run and its build is not started; otherwise the credited names are left out of its shards.
- The key is (project, suite definition hash, tree, host kind): a check on a tree the base has
  since moved (`basefold`) credits nothing to the step's tree.

## Stage 3 uses that remain

Landing rungs, debt runs and the known-red ledger do not read the credit yet (audit item R3c).

## Not verified

The effect on real runs (the audit's 248 of 764) is not re-measured here: see
`docs/stages/s3137.md`.
