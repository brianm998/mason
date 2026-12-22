# 3327 — Bind a base-red freeze to the tested revision

A batch can finish probing its assembled base after another batch has fixed it.
Compare that base with the same local ref assembly uses before raising an alert or
writing any red evidence. Record a stale finding in the batch note and log when
the ref moved or cannot be read. This covers changes to the failing script, test
and dependencies without guessing which paths matter. A current reading supplies
the commit for the trailer, fix and partial baseline. No extra probe is scheduled.
The comparison observes the locally available ref and cannot detect a remote move
that has yet to reach this clone.

Keep the raw baseline for diagnostics. Only a failure that ran can sustain a
base-red hold on a picked suite or block a lift. Preserve the tip evidence
requirement for lifting and the queue's conservative fallback for an unknown
pick or unexplained freeze. A skipped-only list explains a reported red without
identifying a failed test. This decision does not change runner budgets or make
a skipped script count as a passing test.
