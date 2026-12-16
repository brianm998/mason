#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1362 exit test: a task's later test step carries the suites the change since the last green
# test step does not touch, and runs the ones it does plus the tests that failed since.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -rq 'since_keeps_green' crates/daemon/src/suites
grep -rq 'put_task_step_green' crates/daemon/src/suites
cargo test -p mason-daemon --lib since_the_last_green_step -- --quiet
cargo test -p mason-store --test store a_task_step_green -- --quiet
echo "s1362 passed"
