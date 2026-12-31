<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 4569: Green runs also prove a red-fix close, and three more filers count as red filers

Extends decision 4072 (task #4304). This changes when MASON closes a task by itself.

- The scheduled CI run (per-job and per-cause tasks) and the exit-script coverage job write the
  line `MASON filed this task for a red.` Their tasks now get the 2 h window and can close with
  no card. Tasks already open are known by those filers' last lines, as a whole line.
- The coverage job's "fail on `<sha>`" and "Also failing in the coverage run at `<sha>`" count as
  commits the red was seen at.
- A second proof, beside `fixed_by` and a merged duplicate: every test the body names has a
  recorded green on the base at a commit after all the commits the red was seen at, and no
  recorded run had it red at that commit or later. The names are the "- `name`" lines outside
  quoted logs and job lists, and the "Failing:" lines.
- No green proof, so the owner is asked as before: a title with "flaky"; a job whose log names no
  test (the per-job scheduled task); a CI-watch body with no "Failing:" line; a red with no known
  commit; a test with no record.
- The owner's own tasks still ask, with 24 hours.
- Trade-off: a close cannot be revived, and the recorded runs are develop rounds of any suite. A
  test that is red only on a platform those rounds do not run would be closed, and filed again by
  whichever filer sees it next.
- Not included: the full-test schedule's "Filed by the schedule `<name>`." tasks.
