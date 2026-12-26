#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1632 exit test: a cause diagnosis lists only its own project's red rows.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || { echo "s1632 OK"; exit 0; }
# Capture, then match: `| grep -q` closes the pipe at the first match while cargo still writes.
out=$(cargo test -q -p mason-store --test store persistent_reds_since_for 2>&1) && grep -q 'test result: ok. 1 passed' <<<"$out" \
  || { printf '%s\n' "$out" | tail -30 >&2; echo "FAILED: store query" >&2; exit 1; }
out=$(cargo test -q -p mason-daemon --lib red_rows_are_the_projects_own 2>&1) && grep -q 'test result: ok. 1 passed' <<<"$out" \
  || { printf '%s\n' "$out" | tail -30 >&2; echo "FAILED: diagcause rows" >&2; exit 1; }
echo "s1632 OK"
