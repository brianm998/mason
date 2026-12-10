#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2261 exit test: the MonitorCore tests for the task health badge style and the bar's ticks and tip pass.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "s2261 skipped: needs macOS and Swift"; exit 0
fi
log=$(mktemp /tmp/mason-s2261.XXXXXX)
trap 'rm -f "$log"' EXIT
if ! (cd clients/swift && swift test --filter 'TaskBadgeStyleTests|GraphProgressBarTests|GraphHoverPanelTests' >"$log" 2>&1); then
  tail -30 "$log" >&2; echo "FAIL: swift test exited non-zero" >&2; exit 1
fi
grep "MasonMonitorPackageTests.xctest" "$log" | grep -q "with 0 failures"
echo "s2261 OK"
