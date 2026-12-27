# 3780: A red with a lost part of the run is never excused

Status: proposed (task 3979; waits for the owner's approval, as it makes a verdict stricter).

## Decision

A run that ended by itself but has any of these is not closed as flaky, base-red or quarantined:

- a test executable that ended with a status other than 0 or 101,
- a libtest section (a header followed by `running N tests`) with no `test result:` line,
- a test starved of a test world.

A requested name that a rerun gives no result for stays failing, when the rerun named at least one requested test, starved a test, or did not end clean. A rerun that ends clean and names none of them reports no names for passes (a summary line only), and is taken as before. A suite without a `rerun` template asks for no names.

## Why

In #3516 and #3542 a binary was killed at its limit, an unrelated flaky test passed its rerun, and the suite closed as "passed only on a rerun".

## Consequences

- A clean rerun that runs only other tests, naming none that was asked for, still counts them as passed. Requiring a line for each would turn every pass of a summary-only rerun into a red, and the landing search would blame tasks for it.
- A `harness = false` executable that fails with a status other than 101 cannot be excused.
- A starved test beside a flaky one now makes the suite red instead of flaky.
- A landing tier with such a red has no failing names to rerun alone.
- A run cut off whole keeps its own rules (s702, 2437), including the excuse of a timeout whose running tests are all known red.
