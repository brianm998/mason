# 3472: every landing batch runs a minimum of tests

**Context.** Of 572 tasks landed in the 7 days to 2026-12-22, 286 skipped their own test step and
386 skipped that or their landing tests. #3514, a fix for a flaky test, landed with every test
skipped and made that test fail each time. In a project with a batch tier, as MASON's own, a batch
whose tasks were all skipped ran lint and nothing else: the build floor, the fast tier and the
new-tests check were only reached with no batch tier or on Land now.

**Decision.** The minimum is lint, the build floor, the regression set and the own tests: the test
functions and exit scripts a task added or edited, read from its diff with `covtext::compare` as
test selection reads them.

- It applies to skipped, immune, paused and Land now batches. A batch whose suites run covers its
  members' own tests through selection, and gets the regression suite beside them.
- The regression suite runs first in a batch, so a later Land now keeps its green. Land now does
  not stop it.
- Land now does not end the minimum's waits for a slot or runner: lint, the floor, the regression
  set and the own tests. Force, a split or a dropped batch do, and the owner's bypass ends those of
  the regression set and own tests. What is stopped without a result is owed.
- Each task's changed tests are read from its own diff (its head against the merge base), and run
  one command per task (one per exit script), so a red names its task. That task
  goes back at once, before any ladder rung. Known-red names are excused.
- The own tests of one batch fit 10 minutes by recorded medians (`test_times`, the exit weights),
  quickest first. An untimed cargo test counts 10 s, an untimed script 60 s. The rest, and a run
  that times out, are owed as `suite:NAME` debts paid after the merge.
- Testing level `none` keeps lint and build only.
- The owner may pass the own tests and the regression set with
  `land-now --skip-own-tests-and-regression --reason R`, recorded as a `minimum_bypass`
  intervention bound to that Land now mark. Lint and the build floor still run. Force is
  unchanged and still skips everything.

**This amends** decision 2756 (only immune batches ran the regression set) and s943 (Land now did
not run the new tests).

**Rejected.** One run for all members' own tests (cannot say whose test failed). Blaming by the
files that add a test (two tasks editing one file are both blamed).
