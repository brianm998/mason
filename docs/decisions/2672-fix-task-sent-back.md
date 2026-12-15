# 2672: a failing base-fix task is sent back, not judged base-red

Decision: when the base-fix task of the current freeze is a batch member and the base reading is red, the task is parked (`SentBack`) with the red log tails; no new freeze is raised.

- The base is red until the fix lands, so a red there is the fix not working, not a base red to freeze again.
- A vacuous or unnamed red is never base-red evidence; every red suite must reproduce at the base.
- A batch failure's evidence is read from `t/batches/N/`; a `none` diagnosis row is not a look; a panicked batch's row is closed as failed.
- Other members keep today's handling.
