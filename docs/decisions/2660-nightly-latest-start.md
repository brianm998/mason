<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2660: The nightly full test has a latest start, sized shards and a card when it is cut off

Status: accepted (waits for the owner: it edits `.github/workflows/ci.yml`, `scripts/run-exit-scripts.sh`
and `scripts/exit/**`, all protected, and changes when the backstop that debts rely on starts)

Of 14 full tests since 2026-12-01, 7 were cut off, 3 cancelled, 3 red and 1 green; none has run
since 12-11 because the runner-share deferral repeats on every tick. Three changes make the
nightly a backstop that reaches a verdict.

**Latest start.** A `kind = "ci"` schedule takes `max_defer` (a duration of at least a minute).
Once a due, non-forced full test has been deferred for that long since it fell due (its latest
`at` time, or last run plus period), it starts although task requests wait or the pool is above
the full-CI share. `max_runners` is still capped to the pool's full-CI share, and the schedule's
status says "started after N h of deferral". Unset, the deferral is unchanged. A schedule with
only `when_quiet` has no due time and is never forced. The owner sets `max_defer = "4h"` and
applies it with `mason project reload`.

**Shards from weights.** `MASON_EXIT_SHARDS_FOR=<seconds>` prints the number of shards that keeps
each under that weight (sum / target rounded up, raised until the heaviest-first plan fits; 10 to 40).
`ci.yml` has an `exit-plan` job (target 4200 s) feeding the `exit-scripts` matrix. The runner
prints `MASON-EXIT-TIME sNNN <s>` per script and a `MASON-EXIT-PLAN` line first, so a job GitHub
cuts off still says which scripts never ran. `scripts/refresh-exit-weights.sh` now keeps every
script and writes `scripts/exit/weights.measured.txt` (the plan already reads it); `weights.txt` is
not touched.

**Same tree, cut-off card.** `decide` skips a tip whose diff to the last counted full test is
empty (a merge commit): `selects([])` read an empty list as "select". A cut-off run (no verdict)
files no ticket; its row keeps "cut off: ..." with the exit scripts that never ran, one needs_you
card is raised, and a second cut-off in a row raises a failed alert. Reds file tickets through the
one `file_groups` path every trigger (nightly, quiet, testing-pause) goes through.

Not verified: the `ci.yml` change (it can run only on GitHub); the measured weights file was not
generated (no nightly log was reachable).
