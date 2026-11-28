#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1323 exit test: a batch narrows past a red full test only when every red job has an open
# ticket, and then runs the red tests too; otherwise it runs the whole suite.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-core --lib -- full_test::tests::
cargo test -q -p mason-daemon --test it -- \
  ci_schedule::a_batch_past_a_ticketed_red \
  ci_schedule::a_red_job_is_ticketed
echo "s1323 passed"
