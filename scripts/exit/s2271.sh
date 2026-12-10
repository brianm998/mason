#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2271 exit test: release.yml takes version/build/dry_run, checks secrets first and uploads onto
# MASON's draft; the asset table, the version script and the monitor bundle script still agree.
set -euo pipefail
cd "$(dirname "$0")/../.."
python3 -I scripts/tests/release_workflow.py
bash scripts/tests/release-assets.sh
bash scripts/tests/release-version.sh
bash -n scripts/bundle-monitor.sh
grep -q '^Summary: ' docs/stages/s2271.md
echo "s2271: ok"
