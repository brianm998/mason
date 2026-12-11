#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2333: the release CLI e2e jobs start masond with --data-dir and dump masond.log on failure.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
python3 -I scripts/tests/release_workflow.py
