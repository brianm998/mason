# 4648: a suite's machine problem is one problem that holds its tasks

## Context

A memory stop is class `Code` and is not retried, which is right for one task. On 2026-12-28
star's `test-desktop-interop` was stopped eight times in seven tasks that shared no code, and
each ended failed.

## Decision

- **Trigger.** A suite stopped the same way in a second task of the project that shares no
  changed file with the first: a memory limit stop, or an infrastructure no-result with the same
  `health::signature`. The same effective limit, command and build are required.
- **Confirmation.** The suite is run once at the second task's merge base. Only the same stop
  there opens a problem. A result there, green or red, means the stops were the tasks' own, and
  that base is not asked again.
- **One problem**, `limit:<project>:<suite>` or `noresult:<project>:<suite>`, with one urgent
  fix task. No card of its own: the fix task asks the owner if the fix needs them.
- **Holds.** The tasks that hit it, and those about to run the suite, wait in their test step.
  Those that had already failed are retried into the test step so that they wait too. The fix
  task is not held.
- **Release.** The fix task lands; the effective limit, command or build of the suite changes,
  or the suite is taken out; or the suite gives a result at the base (looked at when the base
  moved, or for a no-result also without that, at most hourly). The held tasks run the step
  again and have to pass.
- **Dismissal.** The owner cancels the fix task: the holds end and the tasks fail as before.
- **Maximum.** 24 hours. The tasks then fail with their reason. A problem that was dismissed or
  expired is not opened again for 48 hours from when it opened.

## Trade-offs

- The base run of a memory-hungry suite costs one more stop, once, so that one change's runaway
  in two tasks is not taken for the machine's.
- Unrelated means no shared changed file. Two tasks with the same mistake in different files are
  told apart only by the run at the base.
