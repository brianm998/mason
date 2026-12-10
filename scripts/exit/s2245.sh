#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2245 exit test: a hold whose record does not exist yet (a run being pushed) is listed and kept.
set -euo pipefail
cd "$(dirname "$0")/../.."

run() {
    local what=$1; shift
    echo "== $what"
    out=$(cargo test -q "$@" 2>&1) || { echo "$out" >&2; echo "FAILED: $what" >&2; exit 1; }
    echo "$out" | grep -q 'test result: ok. [1-9]' || { echo "$out" >&2; echo "FAILED (no test ran): $what" >&2; exit 1; }
    echo "$out" | grep -E '^test result' | tail -1
}

grep -q '^Summary: ' docs/stages/s2245.md
run "recordless hold kept by the readers" -p mason-daemon --lib a_hold_with_no_record_yet_is_a_run_being_pushed
run "reaper keeps young recordless hold" -p mason-daemon --lib reaping_keeps_a_young_recordless_hold
run "step message cleared" -p mason-daemon --lib the_step_message_goes_when_its_github_run_ends
echo "s2245 OK"
