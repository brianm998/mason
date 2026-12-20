#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2754 exit test: ios-setup pins Xcode 27.2 and the
# TestFlight workflow fails when the iPhoneOS SDK is below 27 (decision 2529).
set -euo pipefail
cd "$(dirname "$0")/../.."
a=.github/actions/ios-setup/action.yml
f=.github/workflows/ios-testflight.yml
grep -q 'XCODE_VERSION: "27.2"' "$a"
grep -q 'Xcode_${XCODE_VERSION}.app' "$a"
grep -q 'show-sdk-version' "$a"
grep -q 'ITMS-90725' "$f"
grep -q '::error::built with the iPhoneOS' "$f"
echo "s2754: ok"
