# 1329: a batch-CI red is reproduced in the task's next test step

Decision: when a landing batch sends a task back for `red in batch #N: <job>` and the red was
the CI's (job names, not suites), the jobs are kept in the task's directory
(`batch-ci-red.txt`). The task's next test step, after its suites are green, runs the project's
CI for the task's own commit and is red while any of those jobs is. The agent's `run_check` can
run a kept job by its name.

Why: some reds show only in the batch's CI (trd `media` has no ffmpeg on the test node, star's
CI-only jobs), so each try cost a whole landing: trd #1019 went through landing six times. The
owner approved this on 2026-11-27 (pipeline-health review, 11-21 to 11-27: 25 such send-backs for
mason, 22 for trd, 9 for star).

- `landing.rs` records the failed CI jobs on every task it parks for them (`park`,
  `settle_pin`); a send-back for anything else (a suite, a conflict) removes what an earlier one
  left.
- `suites.rs` (test step) runs them last, after the suites and gates, through
  `batch_jobs::prove`: push the commit as `mason/ci/<project>-t<task>-<ms>`, trigger the
  project's CI, poll `BuildSystemAdapter::job_verdict`, cancel what is left, delete the ref. The
  step's slots are given back first: nothing local runs while GitHub does.
  Red: the task goes to develop with the job's name. Green: the file is removed, so a later round
  that is red-free does not carry the job. No answer (no remote, outage, timeout): the step
  fails, as for any step that cannot reach what it needs.
- A test step with no suites (the project's one command) runs the jobs first, before the
  command, through the same `batch_jobs::gate`; a green proof is cleared even if the command
  then fails, so a fix for that failure is not re-proved. The suites path clears it last.
- `jobs.rs`: `run_check` with a kept job's name runs the same proof (credited to the step's
  deadline as GitHub time). Other names are unchanged (`tests`, unknown).
- `BuildSystemAdapter::job_verdict` is new. GitHub judges the named jobs of the runs of the commit
  on that branch (red at once, green when they passed or the runs are over). The default, for
  systems that cannot tell jobs apart, reads the run's verdict: red only when it lists a named job
  as failed.

Trust: `suites.rs` and `landing.rs` are protected; the owner's approval of 2026-11-27 covers this
change. No workflow file was changed.

Not done: GitHub cannot be asked for a single job without editing the workflow (protected), so the
whole workflow starts on the branch as it does for a landing and only the named jobs decide; the
run is cancelled once they have. Costly for a long workflow, but the agent no longer spends a
landing per try.
