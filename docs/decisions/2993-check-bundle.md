# 2993: quick checks of a task share one runner

Decision: a task's quick checks (estimated 300 s or less) are planned into one bundle per task, run
in one job, with each check's exit recorded under its own suite name.

Why: the median hosted job ran 2.4 min, mostly checkout and cache restore paid once per check.

Consequence: this change adds the pure planner and result parsing only; wiring it into the hosted
dispatch is a follow-up. No protected file is touched.
