# 4216. What a restart keeps of a landing batch's suite runs

A masond update or restart should cost a running batch no suite run it can
keep. The rules, for a batch in its first verification:

- A run of the same tree with the same selection and skip list is attached to.
- A stacked batch is reopened in place while the commit it was stacked on
  stands: the batch ahead verifies that same commit again, or it has landed in
  the base. Otherwise its tree is assembled again. The recorded base of a
  stacked batch is its parent's commit, so the resume record needs no new field.
- A narrowed suite whose run the restart stopped (its host died with no result)
  leaves out the test groups that finished green there, by the rule for a run
  cut off at its limit. A group that was running runs whole. The old run is
  used only if it had the same tree and selection and left out no test the
  current quarantines do not cover. What was kept is written beside the
  attempts, so a later restart finds the run of the rest again.
- A takeover not started with `--now` also waits, up to `takeover_wait_s`, for
  the running lint, build and suites of a first-verification batch the new
  daemon cannot reopen with them. It can make an update wait longer, never
  shorter. A batch that is only waiting for the batch ahead is not waited for.
- The takeover record gives each discarded run a reason: another tree, the
  command, a newer attempt, or a batch assembled again.

The alternative for the last but one rule, to abandon such a run and run it
again, was what cost about an hour per update while the landing line waited.
