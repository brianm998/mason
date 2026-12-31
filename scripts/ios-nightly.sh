#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The nightly checks of the iOS app on the Mac masond runs on (suite `ios-macos`, decision 2670):
# the simulator build, the unit bundle (no UI test) and the Release build, all unsigned. The tests
# are scripts/ios-unit.sh, as in the suite `ios-unit`: a simulator of their own, deleted after, and
# the Simulator app is never opened, so nothing shows on the screen.
# Prints one `test <name> ... ok|FAILED` line per check; every check runs even when one fails.
set -uo pipefail
scripts=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
cd "$scripts/../clients/swift"
cleanup() { rm -rf ios/build ios/build-release; }
trap cleanup EXIT
trap 'exit 143' TERM INT
rc=0
check() {
  local name=$1; shift
  if "$@"; then echo "test $name ... ok"; else echo "test $name ... FAILED"; rc=1; fi
}
check ios_build make ios
check ios_unit bash "$scripts/ios-unit.sh"
check ios_release make ios-release
exit "$rc"
