#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1772 exit test (decision 1762): a task's test step runs only the task's own exit scripts.
#  1. The real runner, told `MASON_EXIT_ONLY=scripts/exit/(none)` (what the daemon gives a test
#     step whose change has no exit script), runs nothing, prints `NONE` (not a PASS line) and exits 0, and
#     scripts/cargo-only.sh, given the same name, selects no script either.
#  2. Told two scripts, it runs those two and not the third.
#  3. The daemon's own tests: the command prefix (one list, an empty list is the name no file has),
#     and the test step end to end over a fixture runner: it is told its own script and no other,
#     a change with none is told `(none)` and its suite is not selected (#2374), a script that was red in an earlier step is
#     run again after the change stops editing it, and the run records no green of the suite.
# Outcomes only, no timing assertions.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
repo=$PWD
tmp=$(mktemp -d /tmp/mason-s1772.XXXXXX)
trap 'rm -rf "$tmp"' EXIT
fail() { echo "s1772 FAIL: $*" >&2; exit 1; }
cd "$tmp"
git init -q -b main .
mkdir -p scripts/exit
cp "$repo/scripts/run-changed-exit-scripts.sh" "$repo/scripts/cargo-only.sh" scripts/
for n in 1 2 3; do printf '#!/bin/sh\necho ran s%s >> "$RAN_LOG"\n' "$n" > "scripts/exit/s$n.sh"; done
export RAN_LOG=$tmp/ran.log
unset MASON_EXIT_SHARD MASON_RUN_BUDGET_S MASON_EXIT_CACHE

echo "== a test step with no script of its own: NONE, nothing run"
out=$(MASON_EXIT_ONLY='scripts/exit/(none)' bash scripts/run-changed-exit-scripts.sh) || fail "the runner is red with no script: $out"
[ "$(printf '%s\n' "$out" | grep -c '^NONE$')" = 1 ] || fail "no NONE line: $out"
printf '%s\n' "$out" | grep -q '^PASS' && fail "a PASS line with no script: $out"
[ ! -e "$RAN_LOG" ] || fail "a script ran: $(cat "$RAN_LOG")"

echo "== two scripts named: those two run, the third does not"
out=$(MASON_EXIT_ONLY='scripts/exit/s1.sh scripts/exit/s3.sh' bash scripts/run-changed-exit-scripts.sh) || fail "red: $out"
printf '%s\n' "$out" | grep -qx 'PASS s1' || fail "s1 did not run: $out"
printf '%s\n' "$out" | grep -qx 'PASS s3' || fail "s3 did not run: $out"
printf '%s\n' "$out" | grep -q 's2' && fail "s2 ran: $out"
[ "$(sort "$RAN_LOG" | tr '\n' ' ')" = "ran s1 ran s3 " ] || fail "ran: $(cat "$RAN_LOG")"

cd "$repo"
if [ -z "${MASON_TESTS_ALREADY_RAN:-}" ]; then
echo "== the daemon's tests"
out=$(cargo test -q -p mason-daemon --lib -- --exact suites::debts::debt_units_tests::a_test_steps_own_exit_list_replaces_a_list_the_command_has_and_none_is_not_empty 2>&1) || { echo "$out" >&2; fail "command prefix test"; }
echo "$out" | grep -q '1 passed' || fail "command prefix test did not run"
out=$(cargo test -q -p mason-daemon --test it test_step_own_exits 2>&1) || { echo "$out" >&2; fail "test_step_own_exits"; }
echo "$out" | grep -q '3 passed' || fail "test_step_own_exits did not run"
fi
echo "s1772 OK"
