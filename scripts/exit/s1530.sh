#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1530 exit test: restart_round starts from the step the task is stuck in (decision 1520).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1530.md
cargo test -q -p mason-daemon --lib restart_round_starts_from_the_step_the_task_is_stuck_in
echo "OK s1530"
