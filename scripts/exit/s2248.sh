#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2248 exit test: MonitorCore declares ProviderLevel once.
set -euo pipefail
trap 'rc=$?; [ "$rc" -eq 0 ] || echo "FAILED (exit $rc) at line $LINENO: $BASH_COMMAND" >&2' ERR
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2248.md
n=$(cat clients/swift/Sources/MonitorCore/*.swift | grep -c 'public enum ProviderLevel')
[ "$n" -eq 1 ] || { echo "FAIL: $n ProviderLevel declarations" >&2; exit 1; }
if grep -q 'enum Tone' clients/swift/Sources/MonitorCore/Providers.swift; then
  echo "FAIL: Tone still declared in Providers.swift" >&2; exit 1
fi

if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "s2248: swift tests skipped: needs macOS and Swift"; exit 0
fi
log=$(mktemp /tmp/mason-s2248.XXXXXX)
trap 'rm -f "$log"' EXIT
if ! (cd clients/swift && swift test --filter 'ProviderLevelTests|ProvidersTests' >"$log" 2>&1); then
  tail -30 "$log" >&2; echo "FAIL: swift test exited non-zero" >&2; exit 1
fi
echo "s2248: all checks passed"
