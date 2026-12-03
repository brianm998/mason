# 1562: Same-run reds attach to one ticket

Extends 1503 (#1527). A red without signatures attaches to an open watch ticket of the same
run when the error line or normalised excerpt tail matches, and a long red waits for a newer
commit when a task naming the job landed after the red. Matching stays within one run, so a
recurrence in a later run still files. No gate or trust file is changed.
