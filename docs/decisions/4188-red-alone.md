<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4188: a red counts only when the test also fails alone

Task #4448, approved by the owner on 2026-12-28.

## Rule

Before a named red at a commit files a fix task, enters the known-red ledger or sets a hold,
each test is run alone at that commit, up to three times, stopping at the first pass, with
`MASON_RUN_ALONE=1`. Each run is limited to 10 minutes; the runs wait at most 30 minutes for a
test slot, taken at a landing's rank. A run that already holds its `test-suite` slot runs them
in it.

- Passes once: flaky at the base (a `flaky` row, task 0, with the commit). Nothing is filed,
  entered or held, and a full test whose only reds are such tests is green.
- Fails every time, or cannot be told: judged as before.
- For the automatic quarantine each commit counts as one task, in the same 7 days with the same
  threshold of three.

## Trade-offs

- More than 20 named reds in one run are a break, not a busy machine, and are not run alone
  (the number `massflake` already uses).
- Exit scripts, builds, lint and reds that name no test are not run alone.
- A real break that only shows with other tests running passes alone. It is recorded and, seen
  at three commits, quarantined with a `flaky:` task, so it is not lost.
