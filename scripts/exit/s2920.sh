#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2920 exit test: a failing base-fix task goes back with the red log (#2920).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2920.md
cargo test -q -p mason-daemon --test it -- landing_fix_task_sent_back::
cargo test -q -p mason-daemon --lib -- recovery::tests::a_none_cause_diagnosis_row_is_not_a_look_at_the_failure diagnose::tests::a_batch_failure_quotes_that_batchs_red_log_and_keeps_a_copy
echo "OK s2920"
