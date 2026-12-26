#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1670 exit test (task 1713): failed tasks get themselves moving.
#  1. A repair that ends with no commit starts one second-stage session that commits and retries.
#  2. A red base files one task and the failed task waits for it, with no owner command.
#  3. A second failure with the same signature starts no second stage.
#  4. A card about release records is not refused by topic; a real publish question still is.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || { echo "OK s1670"; exit 0; }
# Capture, then match: `| grep -q` closes the pipe at the first match while cargo still writes.
out=$(cargo test -q -p mason-daemon --lib -- triageguard second_stage 2>&1) && grep -q 'test result: ok' <<<"$out" \
  || { printf '%s\n' "$out" | tail -30 >&2; echo "FAILED: unit tests" >&2; exit 1; }
out=$(cargo test -q -p mason-daemon --test it second_stage 2>&1) && grep -q 'test result: ok' <<<"$out" \
  || { printf '%s\n' "$out" | tail -30 >&2; echo "FAILED: second_stage integration tests" >&2; exit 1; }
echo "OK s1670"
