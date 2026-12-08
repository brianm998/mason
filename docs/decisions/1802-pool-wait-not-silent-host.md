# 1802: a host only waiting for a pool unit is not a silent host

Decision: the stuck:host judge skips a task whose remote requests are all waiting for a pool unit (`pool_only_wait`). It does not reuse `pool_wait`, which is also true when one run is granted and another waits, a case that must still be reported.

Why: eight health false alarms in a day for test steps queued for the runner pool.

Not verified: behaviour against a live pool.
