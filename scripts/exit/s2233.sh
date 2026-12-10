#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2233 exit test: the running MASON.app claims the mason:// scheme (decision 2008).
#  1. bundle-monitor.sh still declares the `mason` URL scheme in the built Info.plist.
#  2. The launch path calls the claim, and test-built bundles are unregistered afterwards.
#  3. On a Mac with Swift, the URLSchemeClaim tests pass (they never touch Launch Services).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q 'CFBundleURLSchemes</key><array><string>mason</string></array>' scripts/bundle-monitor.sh \
  || { echo "FAIL: bundle-monitor.sh no longer declares the mason scheme" >&2; exit 1; }
grep -q 'URLSchemeClaim.atLaunch' clients/swift/Sources/MasonMonitor/App.swift \
  || { echo "FAIL: App.swift does not claim the scheme at launch" >&2; exit 1; }
for f in s12 s96 s224; do
  grep -q 'scripts/tests/lsunregister.sh' "scripts/exit/$f.sh" \
    || { echo "FAIL: $f.sh does not unregister the bundle it builds" >&2; exit 1; }
done
grep -q testURLSchemeClaimLaunchUnderXCTestNeverTouchesLaunchServices clients/swift/Tests/MonitorCoreTests/URLSchemeClaimTests.swift
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "s2233: swift tests skipped: needs macOS and Swift"; exit 0
fi
log=$(mktemp /tmp/mason-s2233.XXXXXX)
trap 'rm -f "$log"' EXIT
if ! (cd clients/swift && swift test --filter URLSchemeClaimTests >"$log" 2>&1); then
  tail -30 "$log" >&2; echo "FAIL: swift test exited non-zero" >&2; exit 1
fi
grep -E "Executed .* tests" "$log" | tail -1
echo "s2233: all checks passed"
