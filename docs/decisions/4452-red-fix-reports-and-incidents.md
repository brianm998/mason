# 4452: Red fixes' reports and the weekly limit; what joins an incident

Task 4755, asked for by the owner on 2026-12-29.

## The weekly limit

- A proposal filed by a step of a red-fix task is not held by `[self] per_week`, and does not count
  towards it. Neither does the two-hour strong session of an incident.
- A red-fix task is the fix of a kept incident or of a known-red ledger entry. Only those records
  decide; nothing the report says does.
- These reports have their own limit, 20 a week for each project (`RED_FIX_REPORTS_PER_WEEK`).
  Past it they are held like any other agent's.
- `max_open`, `max_steps`, the rollback cooldown, the duplicate check, the per-task and per-day
  caps, the `[proposals]` disposition and the approval of outside work are unchanged. So is
  `per_week` itself.
- What is exempt is kept per project in the store's `meta` table (`weekly-exempt:<project>`), for
  a week. Sessions started before this change were not recorded and still count until they age out.
- Such a report that names a test of another task's open incident is added to that incident's fix
  task, quoted, and files nothing. A report that descends from outside text is never added to a
  running task. One task adds at most its per-task proposal cap to a fix task.

## What joins an incident

- A red seen at a commit that the closing commit of its matching incident descends from files
  nothing.
- Compile errors are compared without `error:` and without the file the CI watch puts in front,
  and every error line is compared, not only the first. The price: the same message in two
  different files now reads as one break. Joining never excuses a red.
- A base check takes a non-compile error only from a line that names the red's own tests, or from
  a red script's own part of a runner's output: two causes in one run stay two fix tasks and two
  known-red causes.
- A fix in its test step that has not failed there is not stuck.
