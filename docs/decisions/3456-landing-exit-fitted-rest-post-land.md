# 3456: the landing exit tier is always fitted; what it leaves is owed to the post-land run

Task #3553. Amends decisions 2200 and 2809. It changes a gate (what a landing runs, and when a
landing exit run may pass), so it needs the owner's approval.

- The exit tier is narrowed at every testing level that runs it (`full` too) and after a change to
  the suite's definition. It runs the batch's own new or edited scripts (always), then scripts that
  ran and failed for a member, then the coverage map's picks, as far as `LANDING_BUDGET_S` goes by
  weight; highest failure count first. An exit suite that is not the exit runner cannot be fitted
  and is selected as before.
- The reds of 2200 are kept (the task text lists only own scripts and picks; dropping them would
  have weakened the gate). A "not run: out of time" name is no longer counted as a red.
- What the map selects and does not fit, or with no fresh map (or a selection of "every script")
  every other script, is owed to the post-land run.
- A landing exit run in which nothing ran and failed, and each of the batch's own scripts ran, no
  longer holds the batch: the cut scripts are owed. An own script that was cut still holds it.
- Owed scripts are one list per project (`<data>/l/<project>-exit-owed.txt`, oldest first), not a
  debt per task. It is a file, not a table, so there is no store migration.
- After a verified batch lands, a post-land run of the owed scripts alone runs on the new base, under
  the suite's own limit. What runs to an end leaves the list; what is cut stays. A script that ran
  and failed, again on a rerun alone, goes the post-land red way (bisect, revert or fix task, hold).
  A green lifts no hold and pays no debt.
- Scripts cut in a `verify = "after"` post-land run are added to the same list.

Not done: the post-land limit is not raised, so one run takes only as many as fit in 20 minutes.
The list drains slowly; the nightly full run still runs every script and does not clear the list.
