# 3340: triage a red before finding the cause

Status: waits for the owner's approval (verdict logic in `crates/daemon/src/landing.rs`, a
protected file).

Measured over 7 days, 105 of 206 red-test rows passed on rerun and 47 were red at the base; only
13 of 48 red batches had a real red, yet each held the queue in "finding the cause".

**Decision.** After a red verify run the failing tests are rerun alone once and the known-red
ledger is read, before the batch is called red. A test in the ledger is not the batch's. A test
that passes alone is flaky when the rerun of its binary (or of the whole suite) is green too; it
is recorded and gets one shared fix task. Only a red that remains enters `FindingCause`, and the
ladder does not repeat `rerun-failed`. The batch note shows the outcome.

**Kept.** Decision 2625's rule: nothing lands on a filtered run alone. The first version of this
change landed on the pass alone, and the test of that rule caught it.

**Alternatives not taken.** A second base run per test: the verify run already makes one.
Clearing on the pass alone: quicker, but a test that fails only beside its neighbours would land.

Rule #2262 too: a suite that stops at its first failing binary vouches for none of the rest, so a
red known at the base does not clear its batch.
