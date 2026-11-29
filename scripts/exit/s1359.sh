#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1359 exit test (#1357): the exit-runner budget test strips MASON-EXIT-TIME lines before exact comparisons.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'MASON-EXIT-TIME ' crates/daemon/tests/exit_runner_budget.rs
grep -q 'verdicts(&out)' crates/daemon/tests/exit_runner_budget.rs
if [ -z "${MASON_TESTS_ALREADY_RAN:-}" ]; then
  cargo test -q -p mason-daemon --test exit_runner_budget
fi
echo "s1359 OK"
