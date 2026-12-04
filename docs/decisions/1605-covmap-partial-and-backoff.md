# 1605: the coverage map keeps partial work and backs off after failures

Decision: the per-test coverage job runs tests in parallel, stops at its own deadline (85 min of
the unchanged 2 h limit) and returns a partial map whose unfinished modules are `pending` and so
run whole in selection. The daemon carries unchanged modules over from the older map, runs one
job at a time, waits 1 h doubling to 24 h after a failure, and raises an alert after three in a
row.

Why: a serial per-test loop over 900+ tests never finished in 2 h and kept nothing, and the daemon
restarted it at once every pass.

Not done: raising the limit (rejected by the task); splitting over several runs. Reuse assumes a
module's covered files and its own text are all that change what it ran. Not verified: a real
GitHub run, and its duration. Trust: no protected path other than the new exit script
`scripts/exit/s1615.sh`.
