#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2399 exit test: windows-e2e prints the HKCU Path and msi.log lines on a PATH mismatch and uploads msi.log; the assertion stays.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
python3 -I scripts/tests/release_workflow.py
