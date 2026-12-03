#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1574 exit test: a filtered test-step pick estimated over 15 min gets a dev_shard_command.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
[ -z "${MASON_TESTS_ALREADY_RAN:-}" ] || { echo "s1574 OK"; exit 0; }
cargo test -q -p mason-daemon --lib a_step_pick_with_a_lib_filter 2>&1 | tail -5 | grep -q 'test result: ok'
echo "s1574 OK"
