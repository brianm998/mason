#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1598 exit test: a start after a reboot records one downtime entry naming its length.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || exit 0
cargo test -q -p mason-daemon --lib downtime 2>&1 | tail -5 | grep -q 'test result: ok'
cargo test -q -p mason-daemon --test it downtime 2>&1 | tail -5 | grep -q 'test result: ok'
