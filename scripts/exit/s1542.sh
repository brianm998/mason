#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1542 exit test: a health session reads a task's open runs through task_state, no Bash (decision 1532).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1542.md
cargo test -q -p mason-adapter-api state_tools
cargo test -q -p mason-daemon --test it a_health_session_reads_state_through_the_contract
echo "OK s1542"
