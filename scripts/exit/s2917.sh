#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2917 exit test: run_check answers a repeated call on the same tree and command from its last
# result unless `fresh: true`; the contract validates `fresh`; the daemon reuses a delivered run.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-adapter-api --lib -- --exact contract::tests::run_check_fresh_must_be_a_boolean_and_is_in_the_schema
cargo test -q -p mason-daemon --test it -- --exact check_reuse::a_repeated_call_is_answered_from_its_result check_reuse::without_reuse_a_repeated_call_runs_again check_reuse::a_released_run_is_not_reused check_reuse::a_red_result_is_repeated_as_red
echo "s2917 OK"
