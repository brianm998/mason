#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1336 exit test (#1281): exit scripts marked `# mason: cargo-only` are answered from the cargo
# suite's run. The mark holds on every script that has it, a marked script the cargo run passed
# prints `PASS sNNN (from cargo-workspace)` without running, one that is not listed or has other
# logic runs whole, and the daemon passes the results on (unit tests in suites/).
set -euo pipefail
cd "$(dirname "$0")/../.."
bash scripts/check-exit-guards.sh
test -n "$(grep -lxF '# mason: cargo-only' scripts/exit/s81.sh)"
bash scripts/cargo-only.sh valid scripts/exit/s81.sh
if [ -z "${MASON_TESTS_ALREADY_RAN:-}" ]; then
  cargo test -q -p mason-daemon --test exit_runner_budget
  cargo test -q -p mason-daemon --lib suites::debts::debt_units_tests::
fi
echo "s1336: cargo-only scripts are answered from the cargo run"
