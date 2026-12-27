#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2073 exit test (#1700): plan members are landed on a scratch project with the fake provider;
# landing some only moves the progress, a cancelled member raises one card, and exactly one build
# starts, when the last member lands (or when the owner answers build).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

test -f docs/decisions/1848-release-plans.md
names=(
  release_plans::exit_progress_without_a_build
  release_plans::exit_last_member_starts_one_build
  release_plans::exit_ask_waits_for_the_answer
  release_plans::exit_cancelled_member_raises_one_card
  release_plans::exit_a_deferred_member_raises_a_card_too
  release_plans::exit_build_without_it
  release_plans::exit_drop_answer_then_the_rest_builds
  release_plans::exit_a_refused_start_is_a_card_not_a_silent_build
  release_plans::exit_one_open_plan_per_train
  release_plans::exit_add_and_drop_change_the_members
  release_plans::exit_every_plan_command_is_the_owners_alone
)
out=$(cargo test -q -p mason-daemon --test it -- --exact "${names[@]}" --test-threads 1 2>&1) \
  && grep -q 'test result: ok. 11 passed; 0 failed' <<<"$out" \
  || { tail -40 <<<"$out" >&2; echo "FAILED: s2073 release plans" >&2; exit 1; }
echo "OK s2073"
