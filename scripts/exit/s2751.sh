#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2751: the TestFlight crash-report tool's tests pass, and its offline mode writes the index.
set -euo pipefail
cd "$(dirname "$0")/../.."
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "SKIP s2751 (no swift)"; exit 0
fi
log=$(mktemp)
out=$(mktemp -d)
trap 'rm -rf "$log" "$out"' EXIT
if ! (cd clients/swift && swift test --filter 'AscCrashesTests' >"$log" 2>&1); then
  tail -30 "$log" >&2; echo "FAIL: swift test exited non-zero" >&2; exit 1
fi
(cd clients/swift && swift run asc-crashes --offline Tests/AscCrashesTests/Fixtures --out "$out" >"$log" 2>&1) \
  || { tail -30 "$log" >&2; echo "FAIL: asc-crashes offline run" >&2; exit 1; }
idx="$out/index.md"
test -f "$idx" || { echo "FAIL: no index.md" >&2; exit 1; }
grep -q '3 report(s), newest first' "$idx" || { echo "FAIL: report count" >&2; exit 1; }
first=$(grep -n 'c-111' "$idx" | head -1 | cut -d: -f1)
last=$(grep -n 'c-333' "$idx" | head -1 | cut -d: -f1)
[ -n "$first" ] && [ -n "$last" ] && [ "$first" -lt "$last" ] || { echo "FAIL: order" >&2; exit 1; }
grep -q 'No crash log came' "$idx" || { echo "FAIL: missing-log note" >&2; exit 1; }
grep -q 'ios-dsyms-7' "$idx" || { echo "FAIL: symbolication note" >&2; exit 1; }
echo "OK s2751"
