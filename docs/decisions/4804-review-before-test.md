<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 4804: Every MASON task is reviewed, before its tests

None of the 440 mason tasks landed from 2026-12-24 to 2027-01-01 was read by a second model. The
trust review judges the gate on protected changes, not the code. The owner approved adding a review
step on 2027-01-01.

- Every task is reviewed: a step condition (`when`) is refused today, so the step cannot depend on the
  testing level.
- Review runs before test, so a review red does not cost a second test run.
- At most two rounds, by the `light` agent.
