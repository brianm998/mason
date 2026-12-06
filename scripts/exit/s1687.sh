#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Exit test for task 1724: the admit panic test passes or fails visibly within its bound.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
f=crates/daemon/tests/it/panics.rs
body=$(sed -n '/fn a_panic_inside_admit_does_not_stop_admission/,/^}/p' "$f")
echo "$body" | grep -q wait_landed
echo "$body" | grep -q mason_within
! echo "$body" | grep -q 'wait_task('
rc=0
out=$(timeout 1500 cargo test -p mason-daemon --test it panics::a_panic_inside_admit_does_not_stop_admission 2>&1) || rc=$?
if [ "$rc" = 124 ]; then echo "FAILED: timed out" >&2; exit 1; fi
if [ "$rc" != 0 ]; then
  echo "$out" | grep -qE 'did not answer|never landed' || { echo "$out" | tail -30 >&2; exit 1; }
fi
echo "s1687 OK"
