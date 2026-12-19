# 2948: Reconcile every runner hold

Status: accepted

Decision: cut completed runs' holds to 0, drop the adopted floor of 1, release run-less holders past the orphan window, and alert on a two-pass broker/reconcile mismatch.
Evidence: 18/20 units in use with reconcile "held 6" and 17 jobs running; finished adopted runs kept a unit until the reaper marked them.
