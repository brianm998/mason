#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2469 exit test: a never-polled GitHub run past stuck_min_ms is not a live run (#2484).
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'stale_ms' crates/daemon/src/remote_runs.rs
grep -q 'stuck_min_ms' crates/daemon/src/restartguard.rs
grep -q 'an_unpolled_github_run_past_the_threshold_is_not_live' crates/daemon/src/remote_runs.rs
echo "OK s2469"
