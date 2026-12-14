# 2402: enforce the task budget in the token sink

Decision: a running session is stopped when the task's recorded use plus its live figures reach a
`[task_budget]` limit, and every side session of a task is checked before it starts and counted.

Why: the start-of-session check (task 2171) lets one session, or an uncounted refine, spend past
the limit. The stop uses `Daemon::stop_hosts`; a per-run handle can replace it later.

Costs: a session resumed under one run key may be counted twice (recorded plus live) and stop a
little early. A budget change: waits for the owner (docs/self-hosting.md).
