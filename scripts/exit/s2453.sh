#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2453 exit test: tasks that change the same behaviour are formed into separate batches.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2453.md
cargo test -q -p mason-landing --lib plan::tests::tasks_whose_merge_needed_a_resolution_never_share_a_batch
cargo test -q -p mason-landing --lib plan::tests::tasks_adding_tests_of_one_name_overlap_even_in_other_files
cargo test -q -p mason-landing --lib plan::tests::unrelated_tasks_still_batch_together
echo "OK s2453"
