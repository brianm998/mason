# 0241: a red the base has too is not the task's

Stage s246. Status: accepted by the owner.

## Context
The base is consulted only for named tests that still fail after a rerun. On 2026-11-12 to 13 the Compose suite counted 0 tests whatever the change; 13 send-backs and 7 failed tasks named it, each after three develop rounds.

## Decision
- On a suite build that fails, a run that proves nothing, or a red run that names no failing test, the same suite is built and run at the merge base, once per (base commit, suite), cached in `baselines` with the facts the comparison needs.
- The base is red the same way when: its build failed with the same normalised first error; or its run was vacuous too; or its red run's normalised first error line is the same. Normalising strips paths, line and column numbers, hex ids and digits.
- Then the task is neither sent back nor charged a round. It waits in its test step, class `base-red`, text "`<suite>` is red on <base> too: <first error>". One urgent task, titled "`<suite>` is red on <base>: <first error>", is filed unless an open task or tracker issue already covers the same suite and normalised error.
- Every poll the base branch is fetched; when it has moved, the suite is checked once at the new tip (cached). When that is green the step runs again with the new base folded in.
- The wait is written to `base_red`, so a restarted daemon resumes it.

## Amendment (s4866, task 4870)
- The check covers every red of these three kinds. It had run only when some suite of the step had a `build` command, so a project whose suites build and run in one command was never compared with its base.
- A step that holds one lease for all its suites gives it back before the base runs and takes it again when it goes on. The base run of a suite holds what the step held for it.
- The wait also ends when the project's current definition no longer lists the suite for the step: the task is pinned to that definition and the step runs again.
- A task whose own valid definition no longer lists the suite does not wait for a red the base has too: the suite is recorded as excused and the step goes on. No fix task is filed. Approval of the `.mason/**` change still decides whether it lands.
- The task filed to fix a red (the fix of that suite's open incident) never waits for it: it is sent back as before.
- A red in a suite that the current definition has changed since the task was pinned is first rerun under that definition (decision 0206), and only then compared with the base.

## Not done
Named failures that all fail at the base keep their existing excuse (the step passes). The comparison is by first error line only: two different breakages with the same first line are treated as one, and a breakage whose first line varies is never matched (the task is then sent back as before).
