#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2324 exit test: the Swift monitor builds without concurrency warnings at
# MainThreadWatchdog.swift and Notifications.swift.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)/clients/swift"
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null 2>&1; then
  echo "s2324 SKIP: swift is not available here"
  exit 0
fi
log=$(mktemp)
trap 'rm -f "$log"' EXIT
swift build >"$log" 2>&1 || { cat "$log"; exit 1; }
if grep -E 'warning:' "$log" | grep -E '(MainThreadWatchdog|Notifications)\.swift'; then
  echo "s2324 FAIL: warnings at the files above"
  exit 1
fi
echo "s2324 OK"
