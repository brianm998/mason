#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1612 exit test: a failing test that prints a fake FAILED line files exactly one fix task,
# naming only the real test.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || exit 0
cargo test -q -p mason-daemon --test it known_red_output 2>&1 | tail -5 | grep -q 'test result: ok'
