# 2297: s75 fails fast with the reason

A failed or cancelled task that a script waits for another state on will not reach it, so waiting out the timeout only hides the reason. s75 now fails at once and prints `task show` for each task. The expected outcome (landed) is unchanged. The root cause of the step-1 failure is to be recorded from that output.
