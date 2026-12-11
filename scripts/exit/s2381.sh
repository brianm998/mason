#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2381 exit test: the gap function holds back-to-back takeovers (#2360).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2381.md
cargo test -q -p mason-daemon --lib update::tests::the_five_recorded_pairs_now_take_over_once
cargo test -q -p mason-daemon --lib update::tests::an_urgent_update_inside_the_floor_waits
cargo test -q -p mason-daemon --lib update::tests::an_idle_update_inside_the_floor_waits
cargo test -q -p mason-daemon --lib update::tests::a_failed_previous_takeover_does_not_hold_the_next
echo "OK s2381"
