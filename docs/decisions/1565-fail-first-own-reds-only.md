# 1565: fail-first runs only for the task's own reds

Decision: drop the history-picked fail-first phase; keep the phase for the task's own reds.

Why: 35 runs in 7 days, none ended a round, 8.0 min each before the main run, which reruns
the same tests. History picks the slowest flaky tests. The main run still runs every test,
so verdicts are unchanged. Trust: suites.rs is in PROTECTED and needs owner approval.
