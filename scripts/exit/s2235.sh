#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2235 exit test (task 2188): the Swift/iOS top bar draws one card per LLM account.
#  1. The bar uses TopBarProviders; the old usage-text helpers are gone from the Swift client.
#  2. On a Mac with Swift: the MonitorCore tests of the level -> symbol/glyph/colour mapping.
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2235.md
grep -q 'TopBarProviders(model: model)' clients/swift/Sources/MonitorUI/TopBar.swift
grep -q 'topbar-provider:' clients/swift/Sources/MonitorUI/TopBar.swift
if grep -q 'topBarUsageLines\|topBarUsageSplit' clients/swift/Sources/MonitorUI/TopBar.swift; then
  echo "FAIL: the old usage-text helpers are still in TopBar.swift" >&2; exit 1
fi
grep -q 'testUnknownOrEmptyLevelWordIsUnknown' clients/swift/Tests/MonitorCoreTests/ProviderLevelTests.swift

if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "s2235: swift tests skipped: needs macOS and Swift"; exit 0
fi
log=$(mktemp /tmp/mason-s2235.XXXXXX)
trap 'rm -f "$log"' EXIT
if ! (cd clients/swift && swift test --filter ProviderLevelTests >"$log" 2>&1); then
  tail -30 "$log" >&2; echo "FAIL: swift test exited non-zero" >&2; exit 1
fi
echo "s2235: all checks passed"
