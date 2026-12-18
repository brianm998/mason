# 2913: the coverage maps' runs are recorded roots and hold real units

Summary: the reconcile names the coverage maps' run records and each map run holds the units it uses.

Decision: the reconcile names the runs in `covmap/remote` and `exitcov/remote`; each map run
pushes under a grant sized to the runners it uses, and each exit-script shard run keeps a hold
file so a restart adopts it at its true size.

Why: a run no record names is cancelled after the grace, and a grant with no units hides what the
maps cost the runner pool. The alternative, exempting map runs by name, would leave their units
uncounted.

Not verified: behaviour against live GitHub (see docs/stages/s3160.md).
