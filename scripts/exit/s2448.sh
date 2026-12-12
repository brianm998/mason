#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2448 exit test: the reaper frees a lease whose GitHub run is over after the grace, keeps a live
# one, counts one record once, and the status names stale holds. A fake GitHub client, no daemon.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib remote::tests:: -- \
  a_lease_whose_run_is_over a_record_held_by_a_lease a_status_names_a_stalled_hold \
  a_hold_whose_run_completed
cargo test -q -p mason-daemon --lib sched::tests::an_adopted_out_run
