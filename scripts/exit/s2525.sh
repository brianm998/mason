#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2525: ios.yml builds Release; both iOS workflows select the same Xcode and runner.
set -euo pipefail
cd "$(dirname "$0")/../.."
w=.github/workflows
grep -q 'ios-release' $w/ios.yml
grep -q -- '-configuration Release' clients/swift/Makefile
grep -q 'ios-setup' $w/ios.yml
grep -q 'ios-setup' $w/ios-testflight.yml
a=$(grep -m1 'runs-on:' $w/ios.yml); b=$(grep -m1 'runs-on:' $w/ios-testflight.yml)
test "$a" = "$b" || { echo "runner differs: $a / $b" >&2; exit 1; }
grep -q 'XCODE_VERSION: "27.2"' .github/actions/ios-setup/action.yml
# `!` alone is ignored by `set -e` except on the last command, so say so.
if grep -q 'xcode-select' $w/ios.yml $w/ios-testflight.yml; then echo "an iOS workflow selects Xcode itself" >&2; exit 1; fi
echo ok
