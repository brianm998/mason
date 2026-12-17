# 2892: the exit-script map refresh resumes after a restart

Decision: shard runs are detached on a daemon stop, and the plan and finished shard maps are kept
under `exitcov/plan/`, so the next pass attaches to live runs and starts only what is left.
Why: restarts every ~2.4 h never let a 6-wave refresh finish, and finished runs were swept
uncollected. A plan is kept (not recomputed) because a stored partial map changes the shard split.
