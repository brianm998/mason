#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1333 exit test: every queue orders pipeline work by priority, then by when the task first
# started (#1273). Two tasks of equal priority, the younger one further along: the older one gets
# the slot first; raised to high, the younger one goes first. Also the rank rules, the runner
# queue, and `started_at` through send-backs and revival. No timing assertions.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1333.md
cargo test -q -p mason-daemon --test it -- the_older_task_is_first_among_equals_and_a_raised_younger_task_goes_ahead
cargo test -q -p mason-scheduler --lib -- rank::tests
cargo test -q -p mason-scheduler --test runner_order
cargo test -q -p mason-engine --test started_at
echo "OK s1333"
