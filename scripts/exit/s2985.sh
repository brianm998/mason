#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2985 exit test: the MonitorCore testing pause tests and the offscreen dialog/banner snapshot pass.
# A cargo test cannot build the Swift monitor, so this one runs swift test.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "s2985 skipped: needs macOS and Swift"; exit 0
fi
log=$(mktemp /tmp/mason-s2985.XXXXXX)
trap 'rm -f "$log"' EXIT
if ! (cd clients/swift && swift test --filter TestingPause >"$log" 2>&1); then
  tail -30 "$log" >&2; echo "FAIL: swift test exited non-zero" >&2; exit 1
fi
grep -q "TestingPauseTests" "$log"
grep "MasonMonitorPackageTests.xctest" "$log" | grep -q "with 0 failures"
echo "s2985 OK"
