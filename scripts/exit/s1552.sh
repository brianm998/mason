#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage s1552 exit test: the base-red fix task names the failing test, its panic and the log.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || exit 0
cargo test -q -p mason-daemon --lib base_fix_body 2>&1 | grep -q 'test result: ok' || { echo "FAILED: base_fix_body" >&2; exit 1; }
cargo test -q -p mason-daemon --lib an_open_task_naming 2>&1 | grep -q 'test result: ok' || { echo "FAILED: covering" >&2; exit 1; }
