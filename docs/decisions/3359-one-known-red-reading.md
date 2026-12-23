# 3359 — One reading of the known-red ledger for every judgment

Task #3566.

## Decision

Landing, debt and step judgments ask `knownred::known_at`, which joins the
quarantines and the base-red entries of a suite, its `~ledger` name included.

- A quarantine excuses by name.
- A base-red entry excuses a failure only when it reads as the recorded error
  (decisions 2939 and 2387 stand). One recorded with no error excuses by name. A
  different error is rerun and run at the base as before. Debt proofs have only
  test names, so there a base-red entry counts by name, and only with a fix task.
- A cut run is still not green. It is red for what it did not reach, and the known
  tests it named are reported excused.
- Only quarantines are skipped. Base-red entries are run, so they can be lifted.

## Why

Four readings of the ledger differed, and a batch could spend hours hunting the
cause of a test the ledger already held.

## Cost

A debt may be paid by a run red on a test that has a base-red entry under
`~ledger`, or one with a fix task and a different error. A step's command and the
landing re-test now excuse base-red entries that match, where they read
quarantines only.
