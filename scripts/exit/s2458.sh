#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2458 exit test: a started full-CI run is bounded to its share of the gha pool (task 2499).
#  The dispatch's max_runners input is cut to gha_full_share percent of the pool, whatever the
#  schedule asked for, so a full run cannot hold most of the pool for hours.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || exit 0
out=$(cargo test -q -p mason-daemon --lib -- a_started_run_is_bounded_to_its_share_of_the_pool 2>&1) \
  || { echo "$out" >&2; echo "FAILED" >&2; exit 1; }
echo "$out" | grep -qE 'test result: ok\. [1-9]' || { echo "FAILED: ran no test" >&2; exit 1; }
echo "ok"
