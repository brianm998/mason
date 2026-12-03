#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s698 exit test: a fixture history (no network) where `lint` and `test` are both red and a
# ticket citing the run names only `CI/lint` files `test` once; two shards red on the same
# script (s638) are filed once together; a failure an open task names is attached; a repeat
# of a landed task's failure is filed with that task named.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-core ci_watch::tests::a_task_closed_citing_the_run_is_recorded_not_refiled
cargo test -q -p mason-core ci_watch::tests::shards_of_one_job_fold_into_one_ticket
cargo test -q -p mason-core ci_watch::tests::a_red_an_open_task_covers_files_nothing
cargo test -q -p mason-core ci_watch::tests::a_job_still_red_after_the_ticket_landed_is_filed_again
cargo test -q -p mason-core ci_watch::tests::one_swift_error_has_one_signature_whatever_the_checkout
cargo test -q -p mason-core ci_watch
echo "s698: ok"
