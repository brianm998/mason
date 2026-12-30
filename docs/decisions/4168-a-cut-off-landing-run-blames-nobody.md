<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4168: a landing run cut off twice with no failing test blames nobody

Status: accepted. Replaces part 3 of decision 0695 and the "lone member is parked" rule, and
narrows decision 4052's cap.

Batch #2594 (2026-12-27) was cut off at its limit with no failing test. It ran again, the rerun
counted against `on_red.cause_cap`, so it could not finish, and both tasks went back.

Decision:

- A run cut off with no failing test is not finished, not red. It runs again once, only what did
  not finish (decision 2463), before any other rung and whether or not the ladder names
  `rerun-failed`. The cause cap's time does not pass while it does.
- What the rerun can leave out is only what the log holds. `scripts/test-shard.py` prints an
  executable's lines when it ends, so a killed `it` program leaves none of its results and runs
  again whole.
- Cut off again with no test running at both kills: nobody goes back, lands or is divided, for
  one member or several. Each task waits in landing under a hold MASON sets (the hold of task
  4179), with a `timeout` alert. Only `mason task hold <id> --off` lifts it; the task then needs
  a complete green run of its own. There is no third run without the owner.
- The same test running at both kills is searched for as before, under the cap from that moment.
  A lone task goes back only after the base was read (decision 4052). An exit script that never
  started is not a test that was running.
- A failing test is a red as before, cut off or not.

The trade-off: a suite that has grown past its limit holds each batch's tasks after two full
runs, one batch after another, until the owner acts.

## Later: the cap does not judge the rerun

Batch #2769 (2026-12-29) went red on lint first, which started the cap's clock. A later round was
cut off, its rerun was green, and the cap, long run out, sent the lone task back anyway.

- The cap is not asked about the rerun of a cut-off run. Green, the batch goes on as a green one.
  Cut off again, the rules above apply, however long ago the first red was. Another red is
  searched under the cap as before.
- Where a suite was cut off beside others that failed, and the rerun sees those pass while it is
  cut off again, only the cut-off run is left and the rules above apply to it.
