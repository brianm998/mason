#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2649 exit test: a decision card says who acts (task 2511). A real masond with the scripted
# agent: a diagnosis whose recommended option has open_session and no steps is refused and
# resubmitted with a hand step; the served option carries who "owner"; answering it with
# steps_run applies the retry, so the task leaves Failed. Plus the unit tests of the rules.
set -euo pipefail
cd "$(dirname "$0")/../.."

run() {
    local what=$1; shift
    echo "== $what"
    out=$(cargo test -q "$@" 2>&1) || { echo "$out" >&2; echo "FAILED: $what" >&2; exit 1; }
    echo "$out" | grep -E '^test result' | tail -3
}

run "the contract and card rules" -p mason-adapter-api --lib -- who_is_derived open_session_option an_owner_option the_label_says a_task_less
run "the card, the prompts, triage and the clock" -p mason-daemon --lib -- the_card_says_who every_prompt_says an_option_the_owner the_clock_never
run "a real daemon: refused, resubmitted, served as owner, answered" -p mason-daemon --test it -- card_who::
echo "s2649 OK"
