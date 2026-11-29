#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1414 exit test: every diagnosis names a cause from the fixed list, and `mason report` and the
# nightly review count them per cause.
set -euo pipefail
cd "$(dirname "$0")/../.."

run() {
    local what=$1; shift
    echo "== $what"
    out=$(cargo test -q "$@" 2>&1) || { echo "$out" >&2; echo "FAILED: $what" >&2; exit 1; }
    echo "$out" | grep -E '^test result' | tail -3
}

run "the contract requires a listed cause" -p mason-adapter-api --lib -- diagnos cause
run "the report counts per cause" -p mason-daemon --lib -- report::
run "the review facts" -p mason-daemon --lib -- review::
run "scripted diagnoses show up under their causes" -p mason-daemon --test it -- \
    diagnose_cause::a_recommended_retry_releases_the_retry_and_waits_for_the_loop
echo "s1414 OK"
