#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1596 exit test (decision 1586): an unscoped run_check starts exit-scripts before the cargo
# suite has ended and reports both; a deferred script cargo does not answer runs after it and no
# green is carried; a cancel stops both.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --lib the_unanswered_scripts_of_a_log_follow_the_rule_of_settle_deferred
cargo test -q -p mason-daemon --test it run_check_beside::
echo "s1596 passed"
