# 2991: place by expected finish

Decision: a node is chosen over GitHub when its expected finish (queue wait plus run time) is not
later than GitHub's, replacing the percentage threshold on finished waits. `slower_max_pct`
stays as the on/off switch. Re-placing on a changed estimate is a helper only for now (see
s3238 for what was not verified).
