# 1339: the full CI run is capped by max_runners

Decision: `[schedule.full-ci] max_runners` (default 6) goes to the workflow as an input and sets `max-parallel` on each matrix of the full run.

- GitHub's `max-parallel` is per matrix job, so the cap is per matrix (3 matrices), not for the whole run. A true global cap would need a single combined matrix; not done.
- Pull requests and pushes have no input, so their matrices are uncapped (256).
- A schedule's own `inputs.max_runners` wins over the key.
- Owner approved the change to the protected workflow on 2026-11-27.
