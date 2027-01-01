<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4757: the landing exit tier plans the map's picks for 10 minutes

Amends decisions 2809 and 4218. The owner asked for this trade on 2027-01-01.

- The map's picks are planned for `LANDING_TARGET_S` = 600 s of wall time. The run's hard limit stays 20 min (1200 s, less the runner's 120 s margin).
- With `jobs` > 1 each job after the first counts for `LANDING_PACKING_PERCENT` = 75 % of the target, which leaves room for packing and slot waits. With four jobs the plan holds 600 × 3.25 = 1950 s of script time; before, it held 4 × 1080 = 4320 s.
- The batch's own new or edited scripts always run. Scripts that were red for a member run within the hard limit (`jobs × 1080` s). Both count against the target before any pick is added.
- The order of the picks does not change. What does not fit is owed to the post-land run, which still reverts or holds on a red, and to the nightly.
- The post-land run's budget (`postland_fit`) and `landing_speculation` do not change.

Why: a plan that ends at the limit is cut off by any script slower than its weight, any wait for a slot, or one long script started last. In the 72 hours to 2027-01-01 14:00, 34 of 87 landing runs of `exit-scripts-landing` were cut, and each cut costs a second pass of up to 20 minutes before the batch lands.

Given up: fewer scripts run before a landing, so a red in one that moved is found after it.

The figures 10 min and 75 % are choices, not measurements.
