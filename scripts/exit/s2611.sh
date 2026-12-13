#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2611 (task 2606): make ios-test picks the simulator by UDID, not the name iPhone 16.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
m=clients/swift/Makefile
! grep -q "name=iPhone 16" $m || { echo "Makefile still names iPhone 16" >&2; exit 1; }
grep -q "^IOS_TEST_UDID ?=.*xcrun simctl list devices available" $m || { echo "no UDID lookup" >&2; exit 1; }
grep -q "^IOS_TEST_DEST ?=" $m || { echo "IOS_TEST_DEST not overridable" >&2; exit 1; }
g=$(grep -n 'n "$(IOS_TEST_UDID)"' $m | head -1 | cut -d: -f1)
x=$(grep -n 'xcodegen generate' $m | awk -F: -v g="$g" '$1>g{print $1; exit}')
[ -n "$g" ] && [ -n "$x" ] || { echo "empty-UDID guard missing before xcodegen" >&2; exit 1; }
grep -q "make ios-test" .github/workflows/ios.yml || { echo "ios.yml does not run make ios-test" >&2; exit 1; }
echo "s2611 ok"
