#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1456 exit test (task 1385): against a bare git remote, three tasks in two batches are verified
# in one overlapping cycle, the second batch stacked on the first; a red first batch cancels and
# re-parents the second; a result for another base is not used.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-landing -- plan::tests::the_window plan::tests::the_batch_size plan::tests::a_result_counts
cargo test -q -p mason-daemon --test it -- landing::three_tasks_in_two_batches landing::second_batch_stacks_on_running_batch landing::red_first_batch_cancels landing::result_for_another_base
echo "s1456 passed"
