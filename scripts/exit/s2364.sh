#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2364 exit test: the iPad root is a NavigationSplitView and the snapshots cover portrait sizes.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
grep -q NavigationSplitView "$root/clients/swift/Sources/MonitorUI/PadRoot.swift" || { echo "s2364 FAIL: no NavigationSplitView"; exit 1; }
grep -q '1024, height: 1366' "$root/clients/swift/Sources/MonitorUI/IPadSnapshot.swift" || { echo "s2364 FAIL: no 1024x1366"; exit 1; }
grep -q '820, height: 1180' "$root/clients/swift/Sources/MonitorUI/IPadSnapshot.swift" || { echo "s2364 FAIL: no 820x1180"; exit 1; }
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "s2364 OK (greps only; Swift tests need macOS and Swift)"; exit 0
fi
cd "$root/clients/swift"
swift test --filter 'PadLayoutTests|PadRootTests|IPadSnapshotTests'
echo "s2364 OK"
