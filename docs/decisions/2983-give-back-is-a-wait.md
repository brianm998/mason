# 2983: a suite given back on a coordinator is a wait

Status: accepted. A step looping in the give-back round of `off_machine_until_placed` registers a
task-keyed pool wait, so the restart guard counts it as waiting. Under `coordinator_only`, a
shortfall of classes this Mac grants none of is never queued for locally. Chosen over a new wait
kind because the guard already reads `remote_runs` waits. Not decided: keeping finished shards
across a restart (left undone).
