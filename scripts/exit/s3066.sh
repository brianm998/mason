#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s3066 exit test: no production timer reaches a test world without a stated reason (#2890).
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it -- --exact test_timers::every_daemon_timer_field_is_classified
cargo test -q -p mason-daemon --test it -- --exact test_timers::a_test_world_keeps_no_production_timer_without_a_reason
cargo test -q -p mason-daemon --test it -- --exact test_timers::landing_windows_over_five_seconds_are_listed_with_a_reason
echo "s3066 passed"
