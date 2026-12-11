#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2360 exit test: release.yml has no `| head` under pipefail and passes --data-dir to every masond start.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
python3 -I scripts/tests/release_workflow.py
