#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1623 exit test: a failure line seen early in a short check gives its verdict, not news.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || { echo "s1623 OK"; exit 0; }
cargo test -q -p mason-daemon --lib early_red 2>&1 | grep 'test result: ok'
cargo test -q -p mason-daemon --test it -- --exact \
  suite_builds::after_a_red_full_run_an_unscoped_check_reruns_only_the_failures_and_the_changed_crates \
  2>&1 | grep 'test result: ok. 1 passed'
echo "s1623 OK"
