#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2240 exit test (#2190): the Swift LLM Providers page core: drag label, usage lines, rename.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q '^Summary: ' docs/stages/s2240.md
grep -q 'dragLabel' clients/swift/Sources/MonitorCore/Providers.swift
grep -q 'LLM Providers' clients/swift/Sources/MonitorCore/SidebarLayout.swift
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "== (Swift tests skipped: needs macOS and Swift)"
else
  log=$(mktemp /tmp/mason-s2240.XXXXXX); trap 'rm -f "$log"' EXIT
  (cd clients/swift && swift test --filter 'ProvidersTests|testHomeAndSearchAreNotInTheScrollingEntries' >"$log" 2>&1) || { tail -30 "$log" >&2; echo "FAIL: swift test" >&2; exit 1; }
fi
