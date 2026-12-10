#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2292 exit test (#2259): the Swift LLM Providers cards are dragged by a handle, with drop strips and a
# dotted placeholder, and their text wraps: the pure helpers' core tests and the offscreen renders pass.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q '^Summary: ' docs/stages/s2292.md
grep -q 'static func dropIndex(frames: \[CGRect\]' clients/swift/Sources/MonitorCore/Providers.swift
grep -q 'static func stripState(index: Int, from: Int, to: Int)' clients/swift/Sources/MonitorCore/Providers.swift
grep -q 'providers:handle:' clients/swift/Sources/MonitorUI/ProvidersPage.swift
grep -q 'providers:placeholder' clients/swift/Sources/MonitorUI/ProvidersPage.swift
grep -q 'providers:drag-hint' clients/swift/Sources/MonitorUI/ProvidersPage.swift
if grep -q -e 'onDrag' -e 'onDrop' -e 'drag-status' clients/swift/Sources/MonitorUI/ProvidersPage.swift; then
  echo "FAIL: the system drag or the inline drag status is still on the Providers page" >&2; exit 1
fi
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "== (Swift tests skipped: needs macOS and Swift)"
else
  log=$(mktemp /tmp/mason-s2292.XXXXXX); trap 'rm -f "$log"' EXIT
  (cd clients/swift && swift test --filter 'ProvidersTests|ProvidersSnapshotTests' >"$log" 2>&1) || { tail -40 "$log" >&2; echo "FAIL: swift test" >&2; exit 1; }
fi
echo "s2292 OK"
