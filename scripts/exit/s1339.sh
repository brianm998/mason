#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1339 exit test: a fake CI with a job that is red, then green, holds the task out of
# landing until the job passes, and the GitHub adapter judges named jobs alone.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
if [ -n "${MASON_TESTS_ALREADY_RAN:-}" ]; then
  echo "s1339 OK (the cargo suite ran these tests)"
  exit 0
fi
echo "== the fake CI job: red holds the task, green lets it land"
names=(
  batch_jobs::a_job_that_is_red_then_fixed_is_red_then_green_on_the_same_branch
  batch_jobs::a_task_sent_back_for_a_ci_job_is_held_out_of_landing_while_the_job_is_red
  batch_jobs::a_green_job_is_proved_once_and_the_task_lands
)
out=$(cargo test -q -p mason-daemon --test it -- --exact "${names[@]}" 2>&1) \
  && grep -q 'test result: ok. 3 passed; 0 failed' <<<"$out" \
  || { tail -40 <<<"$out" >&2; echo "FAILED: the fake CI job" >&2; exit 1; }
echo "== GitHub judges the named jobs"
names=(
  named_jobs_are_judged_alone_and_only_on_the_branch_they_ran_on
  a_run_not_started_has_no_verdict_for_its_jobs
)
out=$(cargo test -q -p mason-adapters --test github -- --exact "${names[@]}" 2>&1) \
  && grep -q 'test result: ok. 2 passed; 0 failed' <<<"$out" \
  || { tail -40 <<<"$out" >&2; echo "FAILED: GitHub judges the named jobs" >&2; exit 1; }
echo "s1339 OK"
