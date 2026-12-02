#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1559 exit test: a landing's CI progress time is not counted by stuck:long (decision 1549).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1559.md
cargo test -q -p mason-core a_landings_ci_progress_is_not_counted_by_stuck_long
cargo test -q -p mason-daemon --lib only_polls_that_saw_a_completion_count_as_progress
cargo test -q -p mason-daemon --lib only_a_ci_started_in_this_landing_state_counts
echo "OK s1559"
