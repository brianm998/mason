#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2593 exit test: after a restart, held runner units are adopted within the cap, queued runs are
# counted apart, and a suite waits for the first node poll (decision 2368).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2593.md
cargo test -q -p mason-daemon --lib adopted_queued_runs_beyond_the_cap
cargo test -q -p mason-daemon --lib running_adopted_runs_over_the_cap
cargo test -q -p mason-daemon --lib a_landing_request_is_not_held_behind_adopted_queued_runs
cargo test -q -p mason-daemon --lib a_suite_waits_for_the_first_poll
echo "OK s2593"
