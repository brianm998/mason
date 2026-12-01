#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1385 exit test: a red batch of four lands its passing half while the culprit's half is searched.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-landing plan::tests::the_half_that_passed -- --quiet
cargo test -p mason-daemon --test it the_half_that_passed_lands_early -- --quiet
cargo test -p mason-daemon --test it a_red_that_needs_tasks_from_both_halves -- --quiet
cargo test -p mason-daemon --test it a_joint_red_from_before_an_early_landing -- --quiet
echo "s1385 passed"
