#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2049 exit test: a base-CI freeze with a proposed fix task, during a drain, shows the page
# note, the fix-task line and both hold reasons.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
out=$(cargo test -q -p mason-daemon --test it -- --exact \
  landing_freeze_card::a_base_ci_freeze_with_a_proposed_fix_during_a_drain_shows_every_reason 2>&1) \
  || { echo "$out" | tail -40 >&2; echo "FAILED" >&2; exit 1; }
echo "$out" | grep -q 'test result: ok. 1 passed' || { echo "$out" | tail -40 >&2; echo FAILED >&2; exit 1; }
echo "s2049 OK"
