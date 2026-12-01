# 1452: fail-first rounds in two phases (#1386)

## Context

A red test round ran its whole pick before it reported, and held its slot for all of it. A package-narrowed suite that had been red ran whole in every later round until the step went green (#1289, decision 1352).

## Decision

1. Run likely failures first as a separate invocation. End the round on their red. Otherwise run the pick unchanged.
2. The first phase can only add an earlier red. It never makes a suite green: after a green, flaky or excused first phase the whole pick still runs.
3. History tests run only inside the round's picked targets. A target's module filter is not applied to them, so the first phase can run a test of a picked target that the pick's filter would leave out, and its red (red again on a rerun, and green at the base) counts.
4. The task's own reds run by name over the whole workspace. Because of that, a package-narrowed suite that was red may now run the narrowed pick instead of the whole suite. **This narrows what decision 1352 ran in red rounds and needs the owner's approval.** The tests that were red still run, and the landing batch and scheduled full test are unchanged.
5. The last red round has no first phase and runs as before, so the base check that excuses tests on that round (s282) always sees a complete run.
6. No new suite key: it would change parsing in `crates/testing`.

## Consequences

- A test that was red only because of an interaction with tests outside the narrowed pick is found at landing, not in the task's round.
- A round that ends in the first phase records only that phase's failing tests. A test that fails at the base and was not reached that round is not counted as failing in every round.
- Green rounds with risk history pay for one more invocation.
- Stopping inside the first phase would need the daemon to kill the run at the first `FAILED` line. Not done.
