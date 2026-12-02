#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1470 exit test (decision 1460): a landing batch whose CI gets no runner re-dispatches it once.
#  1. The pure rule: only a run with every job queued has no runner.
#  2. A daemon with a scripted CI that never gives its first run a runner: the batch lands after
#     one cancel and one new trigger, and its note says why; a second such stall gets no third
#     dispatch; running jobs are not cancelled.
#  3. The GitHub adapter leaves the cancelled run of the same commit out of the verdict.
#  4. A cargo-only exit script past the extras' budget is left to the exit scripts.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1470.md
echo "== 1. the rule"
cargo test -q -p mason-core --lib -- ci_stuck::
echo "== 2. the re-dispatch"
cargo test -q -p mason-daemon --test it -- ci_stuck::
echo "== 3. the disowned run"
cargo test -q -p mason-adapters --test github -- disowned
echo "== 4. the cargo-only extras stay within their time"
cargo test -q -p mason-daemon --test exit_runner_budget -- a_script_past_the_extras_budget
echo "OK s1470"
