#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Exit test for task 1724: the admit panic test passes or fails visibly within its bound.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
f=crates/daemon/tests/it/panics.rs
body=$(sed -n '/fn a_panic_inside_admit_does_not_stop_admission/,/^}/p' "$f")
grep -q wait_landed <<< "$body"
grep -q mason_within <<< "$body"
if grep -q 'wait_task(' <<< "$body"; then echo "FAILED: the test still uses wait_task" >&2; exit 1; fi
# macOS runners ship no timeout(1): run unbounded there (the runner enforces its own limit).
t=""; if command -v timeout >/dev/null; then t="timeout 1500"; elif command -v gtimeout >/dev/null; then t="gtimeout 1500"; fi
rc=0
out=$($t cargo test -p mason-daemon --test it panics::a_panic_inside_admit_does_not_stop_admission 2>&1) || rc=$?
if [ "$rc" = 124 ]; then echo "FAILED: timed out" >&2; exit 1; fi
if [ "$rc" != 0 ]; then
  grep -qE 'did not answer|never landed' <<< "$out" || { echo "$out" | tail -30 >&2; exit 1; }
fi
echo "s1687 OK"
