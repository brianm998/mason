#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2536 exit test: a base that did not finish and a one-rerun flake of the change's own test are
# not closed as not-red (decision 2311).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2536.md
cargo test -q -p mason-testing an_own_test_that_passed_one_rerun_is_not_flaky
cargo test -q -p mason-daemon --test it flaky_not_green
echo "OK s2536"
