#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2379 exit test: the known-red filer's storm brake. A fixture base check with 20 failures and
# one over-limit script files one task for the 20, one normal-priority slow task for the script,
# and nothing for a failure with no kept output.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'storm_task' crates/daemon/src/basecheck.rs
grep -q 'filer_storm_limit' crates/daemon/src/config.rs
if [ -z "${MASON_TESTS_ALREADY_RAN:-}" ]; then
  cargo test -q -p mason-daemon --test it filer_storm
fi
echo "s2379: ok"
