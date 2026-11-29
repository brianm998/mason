# 1380: a `command` schedule kind

Decision: `[schedule.<name>] kind = "command"` runs the project's own command on a timer, from a clean checkout of the base tip, and records how it ended. A failure is an alert, not a task.

- Why: some recurring jobs (a corpus drain, a nightly evaluation) are ordinary programs in the project's repository. They are neither a CI workflow (`ci`, 0170) nor a full test (`suites`, 0799); without this they run from launchd, outside MASON's queue, status and alerts.
- Keys: `command` (required, `sh -c`), `every` or `at` (exactly one), `when_quiet`, `if_changed` (globs: run only when a matching file changed on the base branch since the last successful run), `timeout` (default 1h), `needs` (resource classes, `"name"` or `"name=N"`), `env` (strings). Any other key, and the `ci`/`suites` keys, is refused when the project loads; the new keys are refused on the other kinds.
- Runs: fetch, read the base tip, skip on `if_changed`, wait for `needs` below every task in rank (no `needs`: no wait), run in a detached worktree at the tip, remove it. `MASON_PROJECT`, `MASON_SCHEDULE`, `MASON_BASE_SHA` and `MASON_LAST_SUCCESS_SHA` are set. A failed fetch records a note and does not count as a failure.
- Record: the row keeps the exit code (-1 when killed), duration, last 50 lines, the base commit of the last success and the count of failures in a row. The whole log is `schedules/<project>-<name>.log` in the data directory, overwritten per run. `mason schedule list` and `mason status` show them.
- Alert: one `schedule-failed:<project>/<name>` alert while the last run failed, however many runs in a row fail; the next success clears it.
- A skipped `if_changed` run still counts as having run, so the next one waits its interval. `mason schedule run <name> --force` runs now and ignores `if_changed` and `when_quiet`.
- The schedule thread does not take the paying lock: the command is not a test.
