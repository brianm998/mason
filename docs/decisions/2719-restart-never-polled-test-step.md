# 2719: the sweep restarts a test step whose GitHub run was never polled

Status: accepted (task #2971).

Four test steps waited 134-621 minutes for a health session to restart them. The daemon already
knows such a step is safe to restart (`running_of` drops the run, `live()` is None), so the sweep
does it once per retry window and records an automatic retry. A second time raises `stuck:host`
as before. Decision 1447 stands: this acts only where the guard's `live` and `waiting` are empty.
