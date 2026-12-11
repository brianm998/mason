#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2393 exit test: release.yml's dpkg and Windows PATH checks are the fixed forms (decision 2168).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2393.md
python3 -I scripts/tests/release_workflow.py
echo "OK s2393"
