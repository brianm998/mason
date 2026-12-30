#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The iOS app's unit bundle (`make ios-test`; no UI test) on a simulator made for this run: the
# suite `ios-unit`, and the `ios_unit` check of scripts/ios-nightly.sh. Several runs may go at
# once: each has its own simulator, `mason-ios-unit-<pid>`, and its own copy of clients/swift with
# its own generated project and derived data under ~/.cache/mason-ios-unit. Both are removed when
# the run ends; what a killed run left is removed by the next one, and only when its pid is gone.
# No other simulator is touched and the Simulator app is never opened.
#
#   ios-unit.sh            run the tests
#   ios-unit.sh preflight  only say what this machine lacks
#
# A machine that lacks a tool gets a `...-MISSING` line and exit status 69. Nothing is installed.
set -uo pipefail
repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
prefix=mason-ios-unit
device="iPhone 17"
work="$HOME/.cache/mason-ios-unit"

missing() { echo "$1: $2"; exit 69; }
preflight() {
  local out
  command -v xcodegen >/dev/null 2>&1 ||
    missing IOS-XCODEGEN-MISSING "XcodeGen is not on PATH; the owner installs it (brew install xcodegen)"
  xcodebuild -version >/dev/null 2>&1 ||
    missing IOS-XCODE-MISSING "xcodebuild does not run; install Xcode and select it (xcode-select)"
  out=$(xcrun simctl list runtimes 2>/dev/null)
  printf '%s\n' "$out" | grep -v unavailable | grep '^iOS ' >/dev/null ||
    missing IOS-RUNTIME-MISSING "no iOS simulator runtime (Xcode, Settings, Components)"
  out=$(xcrun simctl list devicetypes 2>/dev/null)
  printf '%s\n' "$out" | grep "^$device (" >/dev/null ||
    missing IOS-DEVICETYPE-MISSING "this Xcode has no '$device' simulator device type"
}

# Is the run of process $1 over? Our own pid counts: nothing of ours exists when this is asked.
gone() { [ "$1" = "$$" ] || ! ps -p "$1" >/dev/null 2>&1; }
drop_sim() {
  xcrun simctl shutdown "$1" >/dev/null 2>&1
  xcrun simctl delete "$1" >/dev/null 2>&1
}
drop_leftovers() {
  local pid udid dir
  xcrun simctl list devices |
    sed -nE "s/^ +$prefix-([0-9]+) \(([0-9A-Fa-f-]{36})\).*/\1 \2/p" |
    while read -r pid udid; do
      if gone "$pid"; then drop_sim "$udid"; fi
    done
  for dir in "$work"/run.*; do
    pid=${dir##*/run.}
    case "$pid" in '' | *[!0-9]*) continue ;; esac
    if gone "$pid"; then rm -rf "$dir"; fi
  done
}

preflight
[ "${1:-}" != preflight ] || exit 0

udid=""
run="$work/run.$$"
cleanup() {
  [ -z "$udid" ] || drop_sim "$udid"
  rm -rf "$run"
}
trap cleanup EXIT
trap 'exit 143' HUP INT TERM

drop_leftovers
mkdir -p "$run/swift" || exit 1
rsync -a --exclude .build --exclude build --exclude build-release --exclude '*.xcodeproj' \
  "$repo/clients/swift/" "$run/swift/" || exit 1
# No runtime given: the newest one this Xcode has for the device type.
udid=$(xcrun simctl create "$prefix-$$" "$device") || {
  udid=""
  missing IOS-SIMULATOR-MISSING "simctl could not create a '$device' simulator"
}
# No parallel testing: xcodebuild would clone the simulator, outside this run's clean-up.

# MASON_IOS_TEST: `make ios-test` runs outside CI only for a caller that asks for it, because an
# Xcode with the expired test certificate hangs there. Not a setting: no default.
MASON_IOS_TEST=1 make -C "$run/swift" ios-test IOS_TEST_UDID="$udid" \
  IOS_SETTINGS="-parallel-testing-enabled NO"
