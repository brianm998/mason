#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1467 exit test: landings have a typical time, and a landing without one is not stuck at
# 30 min (decision 1457).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1467.md
if [ -n "${MASON_TESTS_ALREADY_RAN:-}" ]; then
  echo "OK s1467 (the cargo suite ran these tests)"
  exit 0
fi
# run PACKAGE FILTER: the one named test must have run and passed.
run() {
  out=$(cargo test -q -p "$1" --lib "$2" 2>&1) || { tail -40 <<<"$out" >&2; exit 1; }
  grep -q 'test result: ok. 1 passed' <<<"$out" || { tail -40 <<<"$out" >&2; exit 1; }
}
echo "== landed tasks feed the judge: 40 min is quiet, 4 h is stuck"
run mason-daemon landed_tasks_give_the_judge_a_typical_landing_time
run mason-daemon a_last_land_run_ends_when_its_task_landed
echo "== without history a landing has the long-landing floor"
run mason-core a_landing_without_history_gets_the_long_landing_floor
echo "OK s1467"
