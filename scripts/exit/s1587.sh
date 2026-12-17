#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1587 exit test (decision 1577): a finished test step's phases are stored per suite and `mason
# task show` prints one line per suite with its phases and runner counts.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-store --test store step_phases_are_read_back_in_order
cargo test -q -p mason-pipeline --bin mason one_line_per_suite_with_its_phases_and_runner_counts
cargo test -q -p mason-daemon --lib runner_counts_say_granted_of_wanted
cargo test -q -p mason-daemon --test it step_phases::
echo "s1587 passed"
