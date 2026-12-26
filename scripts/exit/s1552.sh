#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage s1552 exit test: the base-red fix task names the failing test, its panic and the log.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || exit 0
# Capture, then match: `| grep -q` closes the pipe at the first match while cargo still writes.
out=$(cargo test -q -p mason-daemon --lib base_fix_body 2>&1) && grep -q 'test result: ok' <<<"$out" \
  || { printf '%s\n' "$out" | tail -30 >&2; echo "FAILED: base_fix_body" >&2; exit 1; }
out=$(cargo test -q -p mason-daemon --lib an_open_task_naming 2>&1) && grep -q 'test result: ok' <<<"$out" \
  || { printf '%s\n' "$out" | tail -30 >&2; echo "FAILED: covering" >&2; exit 1; }
