#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2297 exit test: agents' failed tool calls are recorded and grouped (task 2273).
#  1. The stream parsers record a failed Bash call and a failed MCP call (claude and codex) with
#     the program, exit code and error line; an Edit refusal is still only a denial.
#  2. The signature drops numbers and paths; three tasks make a finding, two do not; normal work
#     (a failing test, grep's no-match, a red run_check) is left out; the rate is tasks per day.
#  3. In a daemon: three tasks' tool-errors.jsonl with the same `gh auth` failure and a fourth
#     task's test failure; the introspection cycle files one tool_error proposal that names the
#     signature and the three tasks, and none for the test failure.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

run() {
  local what=$1; shift
  echo "== $what"
  # Where `cargo test --workspace` has just run, it ran every one of these.
  [ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || return 0
  out=$(cargo test -q "$@" 2>&1) || { echo "$out" >&2; echo "FAILED: $what" >&2; exit 1; }
  echo "$out" | grep -E '^test result' | tail -3
  echo "$out" | grep -qE 'test result: ok\. [1-9]' || { echo "FAILED: $what ran no test" >&2; exit 1; }
}

run "the parsers record failed calls" -p mason-adapters --lib -- \
  a_failed_bash_call_is_a_tool_error a_failed_mcp_call_is_a_tool_error \
  failed_codex_calls_are_tool_errors a_refused_write_is_reported an_ordinary_tool_error_is_not \
  tool_error::tests
run "signature, threshold, exclusions, rate" -p mason-core --lib -- \
  a_tool_error_signature_drops a_tool_error_in_three_tasks normal_work_is_left_out \
  the_tool_error_rate_is_tasks_per_day
run "the record file" -p mason-daemon --lib -- toolerrors::tests
run "three tasks make one proposal, a test failure none" -p mason-daemon --test it -- tool_errors::
