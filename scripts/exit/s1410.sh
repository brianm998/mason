#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1410 exit test: a change's new tests run several times before they land (decision 1400).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1410.md
if [ -z "${MASON_TESTS_ALREADY_RAN:-}" ]; then
  cargo test -q -p mason-testing --lib gates::
  cargo test -q -p mason-definition --test testing_tables repeat_new
  cargo test -q -p mason-daemon --test it -- testing::a_flaky_new_test testing::a_stable_new_test testing::a_bulk_change
fi
echo "OK s1410"
