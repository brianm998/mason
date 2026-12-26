#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2952 exit test (task 2954): `mason express` exists and its tests pass. A cargo test cannot
# see the built CLI's help, so this checks that and runs the express tests by name.
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"
cargo build -q -p mason-pipeline --bins
bin=$PWD/target/debug/mason
"$bin" --help | grep -q 'mason express on' || { echo "mason --help does not list express" >&2; exit 1; }
if [ -z "${MASON_TESTS_ALREADY_RAN:-}" ]; then
cargo test -q -p mason-daemon --test it -- --exact \
  express_mode::a_task_reaching_landing_while_express_is_on_is_fast_tracked_until_it_is_off \
  express_mode::express_ends_by_itself_when_landing_is_empty_and_runs_the_one_full_test \
  express_mode::express_status_reports_the_set_the_start_and_the_count
fi
echo "s2952 ok"
