# 2921: a poll heartbeat does not make a test step live

Context: a step host that waits in `execute_on_node` answers every poll, so `alive_ms()` stayed
fresh with no job behind it and the silent pass never restarted the step (#3148).

Decision: the restart guard uses the last data change (`last_change_ms`), not the heartbeat.
Running node jobs, GitHub runs and waits still make a step live. This changes a guard, so it needs
the owner's approval.

Consequence: a step that only waits on a quiet host with no registered job or wait is restarted
once per attempt after `stuck_min` and `host_silent`. A wait that is not registered anywhere would
now be restarted too; the lease wait in `github_shards` was not confirmed to register.
