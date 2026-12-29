#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The nightly checks of the iOS app on the Mac masond runs on (suite `ios-macos`, decision 2670):
# the simulator build, the unit bundle (no UI test) and the Release build, all unsigned. The tests
# run on a simulator made for this run and deleted after it, so no other job's simulator is used;
# the Simulator app is never opened, so nothing shows on the screen.
# Prints one `test <name> ... ok|FAILED` line per check; every check runs even when one fails.
set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../clients/swift"
sim=mason-ios-nightly
drop_sims() {
  # By name: also removes one left by a run that was killed.
  xcrun simctl list devices | sed -nE "s/^ +$sim \(([0-9A-Fa-f-]{36})\).*/\1/p" | while read -r u; do
    xcrun simctl shutdown "$u" >/dev/null 2>&1
    xcrun simctl delete "$u"
  done
}
cleanup() { drop_sims; rm -rf ios/build ios/build-release; }
trap cleanup EXIT
trap 'exit 143' TERM INT
rc=0
check() {
  local name=$1; shift
  if "$@"; then echo "test $name ... ok"; else echo "test $name ... FAILED"; rc=1; fi
}
unit() {
  local udid
  drop_sims
  # No runtime given: the newest one this Xcode has for the device type.
  udid=$(xcrun simctl create "$sim" "iPhone 17") || return 1
  # MASON_IOS_TEST: `make ios-test` runs outside CI only for a caller that asks for it, because an
  # Xcode with the expired test certificate hangs there. Not a setting: no default.
  MASON_IOS_TEST=1 make ios-test IOS_TEST_UDID="$udid"
}
check ios_build make ios
check ios_unit unit
check ios_release make ios-release
exit "$rc"
