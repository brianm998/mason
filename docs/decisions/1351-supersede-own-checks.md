# 1351: a new check cancels the task's older one of the same suite

Decision: a `run_check` call supersedes the same task's earlier call that is still queued or running: its queued waits end, it starts no more suites, and its live runs of a suite the new call is about to run (a different tree or command) are cancelled so their units are freed. Replies state the runner minutes used this round, per suite.

- Owner approved on 2026-11-27 (pipeline-health review).
- A run with the same key (tree and command) is attached to, not cancelled.
- Runner time is wall time, an approximation of what GitHub bills.
