#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2633 exit test: the TestFlight doc explains the export failure (decision 2408).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2633.md
grep -q '^## Export fails' docs/ios-testflight.md
grep -q 'Cloud signing permission error' docs/ios-testflight.md
grep -q 'No profiles for' docs/ios-testflight.md
echo "OK s2633"
