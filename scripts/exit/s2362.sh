#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2362 exit test: release.yml passes the static pipefail / --data-dir checks (decision 2137).
set -euo pipefail
cd "$(dirname "$0")/../.."

python3 -I scripts/tests/release_workflow.py
echo "OK s2362"
