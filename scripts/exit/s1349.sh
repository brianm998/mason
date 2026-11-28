#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The full CI run's matrices are capped by `[schedule.full-ci] max_runners` (#1280, decision 1339).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
bash scripts/check-workflows.sh
grep -q '^      max_runners:' .github/workflows/ci.yml || { echo "FAILED: no max_runners input" >&2; exit 1; }
grep -q 'max-parallel:' .github/workflows/ci.yml || { echo "FAILED: no max-parallel" >&2; exit 1; }
cargo test -q -p mason-daemon --bin mason-daemon -- max_runners the_dispatch_carries the_scheduled_full_test_is_shown
cargo test -q -p mason-conformance --test ci_gates
echo "s1349 ok"
