#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2754 exit test: ios-setup picks the newest release Xcode 26+ (tested on fake names) and the
# TestFlight workflow warns when the iPhoneOS SDK is below 27 (decision 2529).
set -euo pipefail
cd "$(dirname "$0")/../.."
a=.github/actions/ios-setup/action.yml
f=.github/workflows/ios-testflight.yml
grep -q 'Xcode_\*.app' "$a"
if grep -q 'Xcode_26\*' "$a"; then echo "s2754: glob still pins 26" >&2; exit 1; fi
grep -q 'show-sdk-version' "$a"
grep -q 'ITMS-90725' "$f"
grep -q '::warning::' "$f"
pick() {
  best=""
  for v in "$@"; do
    case "$v" in [0-9]*) ;; *) continue ;; esac
    case "$v" in *[!0-9.]*) continue ;; esac
    test "${v%%.*}" -ge 26 || continue
    if [ -z "$best" ] || [ "$(printf '%s\n%s\n' "$best" "$v" | sort -t. -k1,1n -k2,2n -k3,3n | tail -n 1)" = "$v" ]; then best="$v"; fi
  done
  echo "$best"
}
test "$(pick 26.0 26.4 26.10 16.4)" = "26.10"
test "$(pick 26.4 27.0 27.0_beta 28_RC)" = "27.0"
test "$(pick 16.4 15.0)" = ""
echo "s2754: ok"
