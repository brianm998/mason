#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2176 exit test (#2139): the Swift Landed page exists and is wired in.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q '^Summary: ' docs/stages/s2176.md
grep -q 'case landed' clients/swift/Sources/MonitorCore/Navigation.swift
grep -q 'mason://landed' clients/swift/Sources/MonitorCore/Navigation.swift
grep -q 'struct LandedPage' clients/swift/Sources/MonitorUI/LandedPage.swift
grep -q 'feature.landed-page' clients/features.toml
test -s clients/swift/Tests/MonitorUITests/LandedPageTests.swift
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "== (Swift tests skipped: needs macOS and Swift)"
else
  log=$(mktemp /tmp/mason-s2176.XXXXXX); trap 'rm -f "$log"' EXIT
  (cd clients/swift && swift test --filter 'LandedPageTests|testLandedPageUrl' >"$log" 2>&1) || { tail -30 "$log" >&2; echo "FAIL: swift test" >&2; exit 1; }
fi
