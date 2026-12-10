#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2272 exit test: the TestFlight workflow runs per MASON build.
set -euo pipefail
cd "$(dirname "$0")/../.."
bash scripts/tests/ios-testflight-workflow.sh
echo "OK s2272"
