# 3309: a node run killed early with no failing test is no result

Decision: treat SIGKILL/SIGTERM (or a node-reported stop) before the limit, with no failing test
in the log, like the #2028 cut-off: run once more, never charge the task. Tests still running do
not count as a result, since the kill cut them. Crash signals and exit codes stay red.
