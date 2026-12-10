#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1717 exit test: a free account held and an api account free; under fiscal restraint (once `spending`) the task waits,
# after the runtime switch to speed it lands on the api account.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || { echo "s1717 OK"; exit 0; }
cargo test -q -p mason-daemon --lib proxy:: 2>&1 | grep -q 'test result: ok' \
  || { echo "FAILED: policy unit tests" >&2; exit 1; }
cargo test -q -p mason-daemon --test it llm_policy:: 2>&1 | grep -q 'test result: ok. 3 passed' \
  || { echo "FAILED: fiscal restraint waits, speed lands on the api account" >&2; exit 1; }
echo "s1717 OK"
