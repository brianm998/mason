#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1609 exit test: the batch view, history and debt page rules pass their unit tests with
# the fixtures: a batch that split twice, 120 batches across pages, a debt in each state, and a
# waived debt dropped.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "s1609 skipped: needs macOS and Swift"; exit 0
fi
log=$(mktemp /tmp/mason-s1609.XXXXXX)
trap 'rm -f "$log"' EXIT
if ! (cd clients/swift && swift test --filter 'LandingPagesTests' >"$log" 2>&1); then
  tail -30 "$log" >&2; echo "FAIL: swift test exited non-zero" >&2; exit 1
fi
grep -q 'testSplitTreeNestsHalvesUnderTheirParent' "$log"
grep -q 'testHistoryPagesLoadAll120WithoutRepeats' "$log"
grep -q 'testDebtRowsShowStateAndServicing' "$log"
grep -q 'testWaiveNeedsAReasonAndAWaivedDebtIsDropped' "$log"
echo "s1609 OK"
