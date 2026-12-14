#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2750 exit test (#2744): a diagnosis option "wait for #B, then retry" holds the retry until B
# lands. A real masond with a scratch project: a failed task answers the compound option, stays
# failed across several wait passes while B is open, is retried from explore with the option's
# note when B lands, and a canceled B ends the wait without the retry. Plus the store migration
# test and the unit test of the held action.
set -euo pipefail
cd "$(dirname "$0")/../.."

run() {
    local what=$1; shift
    echo "== $what"
    out=$(cargo test -q "$@" 2>&1) || { echo "$out" >&2; echo "FAILED: $what" >&2; exit 1; }
    echo "$out" | grep -E '^test result' | tail -3
}

run "the held action" -p mason-daemon --lib -- the_retry_after_a_wait_is_held
run "the migration keeps old rows" -p mason-store --test diagnosis_wait_then
run "a real daemon: held, then retried, or ended" -p mason-daemon --test it -- wait_then_retry::
echo "s2750 OK"
