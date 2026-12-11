#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2352 exit test: every release.yml job that runs a scripts/ path checks the repository out.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2352.md
python3 -I scripts/tests/release_workflow.py
echo "OK s2352"
