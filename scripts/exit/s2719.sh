#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2719 exit test: the TestFlight workflow has no push trigger.
set -euo pipefail
cd "$(dirname "$0")/../.."
bash scripts/tests/ios-testflight-workflow.sh
! grep -q 'github.event_name' .github/workflows/ios-testflight.yml
echo "s2719: ok"
