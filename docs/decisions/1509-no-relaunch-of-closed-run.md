# 1509: a closed run starts no session

Decision: the open-run check lives where sessions start (`get_lease` and the launch in `settle_all`),
so a later branch cannot miss it. A daemon-requested stop is not told apart from an outside signal;
instead any signaled exit on a closed run ends the thread, while on an open run it is retried as before.

Why not a stop flag per host: the run's open state is already the event log's truth, and a flag
would be a second source that a restart loses. Why not act on `ReleaseLeases`: the lease belongs to
a thread that may still run a process; releasing before the host is gone would break "no slot freed
while a process runs". The slot is freed when the thread notices, right after the host exits.
No limit or gate in `sched.rs` is changed.
