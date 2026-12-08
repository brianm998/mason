#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1713 exit test: a task's `mason run` holds no more than it asked for, ranks after test steps,
# and is stopped when it holds units while tests wait (task 1955).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1713.md
cargo test -q -p mason-daemon --test origin_rank
cargo test -q -p mason-daemon --test it task_run_hold
cargo test -q -p mason-pipeline task_exclusive_line
echo "OK s1713"
