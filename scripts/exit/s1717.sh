#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1717 exit test: a free account held and an api account free; under fiscal restraint (once `spending`) the task waits,
# after the runtime switch to speed it lands on the api account.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || { echo "s1717 OK"; exit 0; }
# Capture, then match: `| grep -q` closes the pipe at the first match while cargo still writes.
out=$(cargo test -q -p mason-daemon --lib proxy:: 2>&1) && grep -q 'test result: ok\. [1-9][0-9]* passed' <<<"$out" \
  || { printf '%s\n' "$out" | tail -30 >&2; echo "FAILED: policy unit tests" >&2; exit 1; }
names=(
  llm_policy::fiscal_restraint_waits_and_a_runtime_switch_to_speed_lands_on_the_api_account
  llm_policy::a_project_override_beats_the_daemon_policy
  llm_policy::a_project_that_still_says_spending_waits_under_fiscal_restraint_and_a_set_writes_the_new_name
)
out=$(cargo test -q -p mason-daemon --test it -- --exact "${names[@]}" 2>&1) \
  && grep -q 'test result: ok. 3 passed; 0 failed' <<<"$out" \
  || { tail -40 <<<"$out" >&2; echo "FAILED: fiscal restraint waits, speed lands on the api account" >&2; exit 1; }
echo "s1717 OK"
