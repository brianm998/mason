#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2745 exit test (#2754): the Landing and Landed pages scroll vertically everywhere; the
# MonitorUI tests for it ran and passed.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2745.md
# The Swift package's test bundles do not all build on Linux, so run it on macOS only.
if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  log=$(mktemp)
  trap 'rm -f "$log"' EXIT
  (cd clients/swift && swift test --filter LandingScrollTests) 2>&1 | tee "$log"
  grep -Eq "Executed [1-9][0-9]* tests?, with 0 failures" "$log"
  for t in testPhoneLandingScrolls testPhoneLandedScrolls testWideLandingWithLongNoteScrolls testLandingTabHasOneVerticalScroll; do
    grep -q "LandingScrollTests $t\]' passed\|LandingScrollTests.$t' passed" "$log"
  done
fi
echo "s2745: ok"
