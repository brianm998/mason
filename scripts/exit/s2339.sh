#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2339 exit test: release.yml updates apt only through scripts/package/apt-update.sh.
set -euo pipefail
cd "$(dirname "$0")/../.."
python3 -I scripts/tests/release_workflow.py
bash -n scripts/package/apt-update.sh
grep -q '^Summary: ' docs/stages/s2339.md
echo "s2339: ok"
