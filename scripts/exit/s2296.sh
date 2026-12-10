#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2296 exit test (task 2272, decision 2071): a challenger session tries to disprove a cause
# card's recommendation. The daemon tests script a cause session and a challenger with the fake
# agent:
#   active_refuted_reasks_once_and_posts_the_second_answer_with_the_challenge
#       (active mode, a refuting challenger: the cause session is asked twice, the second time
#        with the challenger's checks; the posted card is the second answer and its evidence
#        starts with the challenge)
#   shadow_stores_the_challenge_beside_the_card_and_changes_nothing
#   a_challenger_without_an_answer_leaves_the_card_as_it_was
#   off_runs_no_challenger
# and the unit tests of the mode, the re-ask rule, the card line, the budget count, the report,
# the submit_challenge contract and the CLI's report line.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --test it challenge::
cargo test -q -p mason-daemon --lib challenge::
cargo test -q -p mason-adapter-api submit_challenge
cargo test -q -p mason-pipeline --bin mason challenge_tests
echo "s2296 OK"
