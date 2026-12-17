# 2851: the sweep restarts a silent test step

The same facts the health sessions quoted before each of their 21 restarts (open past
`stuck_min`, host silent, no open run, no wait) are computed by `restartguard::facts_at`, so the
daemon acts on them itself, once per attempt, with the reason recorded by `record_auto_retry`.
Waits (capacity, runner, heat shed, paused provider, approval) are excluded by the guard.
