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
cargo build -q --workspace --bins
echo "== the fake CI job: red holds the task, green lets it land"
out=$(cargo test -q -p mason-daemon --test it batch_jobs:: 2>&1) || { tail -40 <<<"$out" >&2; exit 1; }
grep -q 'test result: ok. 3 passed' <<<"$out" || { tail -40 <<<"$out" >&2; exit 1; }
echo "== GitHub judges the named jobs"
out=$(cargo test -q -p mason-adapters --test github -- named_jobs a_run_not_started 2>&1) || { tail -40 <<<"$out" >&2; exit 1; }
echo "s1339 OK"
