#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The full CI run's macOS legs are capped and left out when macOS runners are scarce (#1655, decision 1621).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
bash scripts/check-workflows.sh
grep -q '^      max_macos_runners:' .github/workflows/ci.yml || { echo "FAILED: no max_macos_runners input" >&2; exit 1; }
cargo test -q -p mason-daemon --bin masond -- max_macos_runners a_waiting_macos_request
cargo test -q -p mason-daemon --test it -- a_full_run_goes_without_its_macos_legs a_full_run_keeps_its_macos_legs
cargo test -q -p mason-conformance --test ci_gates
echo "s1631 ok"
