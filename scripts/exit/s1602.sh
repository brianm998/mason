#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1602 exit test: an old red full test with an unticketed job and commits since makes a batch
# wait for a newer full test and request one; a young one keeps the whole suite without asking.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-core --lib -- full_test::tests::an_old_red_with_an_unticketed_job
cargo test -q -p mason-daemon --test it -- \
  ci_schedule::a_batch_past_an_old_unticketed_red \
  ci_schedule::a_batch_past_an_unticketed_red
echo "s1602 passed"
