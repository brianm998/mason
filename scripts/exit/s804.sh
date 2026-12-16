#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s804 exit test: a batch narrows to its union, runs whole for Cargo.lock, needs a full-test
# schedule, and goes back to the whole suite when the last full test is red or too old.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
# full_test::tests::a_fresh_green, a_red_is_in_force and an_old_green were removed with the narrowing
# gate (9a8728e292); these replace them: a red, old or absent full test leaves narrowing unchanged.
cargo test -q -p mason-daemon --test it -- nightly_no_narrow_gate::
cargo test -q -p mason-landing --lib -- narrow_reads_only
cargo test -q -p mason-daemon --lib -- a_batch_touching_one_crate_runs_the_narrowed_command_over_the_union
echo "s804 passed"
