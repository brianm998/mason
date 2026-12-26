#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1635 exit test: two fake accounts, the first held; tasks land on the second; after the
# release the next task goes to the first.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || { echo "s1635 OK"; exit 0; }
# Capture, then match: `| grep -q` closes the pipe at the first match while cargo still writes.
out=$(cargo test -q -p mason-daemon --lib proxy:: 2>&1) && grep -q 'test result: ok' <<<"$out" \
  || { printf '%s\n' "$out" | tail -30 >&2; echo "FAILED: selection unit tests" >&2; exit 1; }
out=$(cargo test -q -p mason-daemon --test it proxy:: -- --skip expired_hold_proxy:: 2>&1) && grep -q 'test result: ok. 3 passed' <<<"$out" \
  || { printf '%s\n' "$out" | tail -30 >&2; echo "FAILED: held first account / release / pin" >&2; exit 1; }
echo "s1635 OK"
