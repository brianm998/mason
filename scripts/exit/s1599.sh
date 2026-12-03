#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1599 exit test: the Landing cards' layout code (order, Waiting set, width clamp, split
# branches, planned groups) passes its unit tests, including the three-project fixture.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "s1599 skipped: needs macOS and Swift"; exit 0
fi
log=$(mktemp /tmp/mason-s1599.XXXXXX)
trap 'rm -f "$log"' EXIT
if ! (cd clients/swift && swift test --filter 'LandingCardsTests|LandingItemsTests' >"$log" 2>&1); then
  tail -30 "$log" >&2; echo "FAIL: swift test exited non-zero" >&2; exit 1
fi
grep -q 'testFixtureOrderAndWaiting' "$log"
grep -q 'testIdleProjectsGoToWaitingByNameAndGetNoCard' "$log"
echo "s1599 OK"
