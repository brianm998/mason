#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1411, end to end: real git, a real daemon and its landing, a scripted view of the base's CI.
# A batch that breaks a test lands, the base goes red, and the daemon reverts it and re-queues
# its tasks; a dry run, a base red before the batch and an owner-held change revert nothing.
# It uses no real service; `cargo test --workspace` runs the same tests.
set -euo pipefail
cd "$(dirname "$0")/../.."

for t in \
  the_batch_that_turned_the_base_red_is_reverted_and_its_tasks_go_back \
  a_dry_run_logs_the_revert_it_would_make_and_changes_nothing \
  a_base_that_was_red_before_the_batch_leaves_it_alone \
  a_change_the_owner_was_asked_about_is_not_reverted; do
  cargo test -q -p mason-daemon --test it "ci_watch::$t" -- --exact
done
echo "OK s1411-real"
echo "RESULT s1411-real: the base-red revert tests passed $(date +%F)"
