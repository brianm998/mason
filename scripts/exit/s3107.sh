#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s3107 exit test: the four folded daemon test targets run inside `it`, and the standalone list holds.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --test it -- --exact standalone_targets::the_standalone_daemon_test_targets_are_the_documented_ones
cargo test -q -p mason-daemon --test it -- --exact landing_fast_tier::an_immune_batch_runs_no_test_tier_and_lands_what_the_fast_tier_would_have_parked
cargo test -q -p mason-daemon --test it -- --exact origin_rank::exclusive_settings_parse
cargo test -q -p mason-daemon --test it -- --exact bundle_relaunch::without_a_bundle_nothing_moves_and_no_finding_is_raised
cargo test -q -p mason-daemon --test it -- --exact stable_bundle::two_takeovers_run_masond_from_the_same_stable_bundle_path
echo "OK s3107"
