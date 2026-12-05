#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The full CI run's macOS legs are capped and left out when macOS runners are scarce (#1655, decision 1621).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
bash scripts/check-workflows.sh
# A remote run before this change lands carries the base branch's ci.yml (the trust overlay,
# as in s903 and s1110); the workflow text is checked only where it is this tree's own.
if [ -f .mason/run.json ] && ! grep -q 'max_macos_runners' .github/workflows/ci.yml; then
  echo "s1631: base branch ci.yml in this snapshot; workflow text not checked"
else
  grep -q '^      max_macos_runners:' .github/workflows/ci.yml || { echo "FAILED: no max_macos_runners input" >&2; exit 1; }
fi
cargo test -q -p mason-daemon --bin masond -- max_macos_runners a_waiting_macos_request
cargo test -q -p mason-daemon --test it -- a_full_run_goes_without_its_macos_legs a_full_run_keeps_its_macos_legs
cargo test -q -p mason-conformance --test ci_gates
echo "s1631 ok"
