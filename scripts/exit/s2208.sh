#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2208 exit test: the idle-trim test waits for the develop step to park before the sweep runs.
set -euo pipefail
cd "$(dirname "$0")/../.."

run() {
    local what=$1; shift
    echo "== $what"
    out=$(cargo test -q "$@" 2>&1) || { echo "$out" >&2; echo "FAILED: $what" >&2; exit 1; }
    echo "$out" | grep -q 'test result: ok. [1-9]' || { echo "$out" >&2; echo "FAILED (no test ran): $what" >&2; exit 1; }
    echo "$out" | grep -E '^test result' | tail -1
}

grep -q '^Summary: ' docs/stages/s2208.md
run "idle build output reported and removed, sources kept" -p mason-daemon --test it a_waiting_developing_task_loses_idle_build_output_and_keeps_its_sources
echo "s2208 OK"
