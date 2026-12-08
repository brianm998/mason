#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1802 exit test: a build that exits 75 is retried on the backoff, a real failure waits an hour.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1802.md
cargo test -q -p mason-daemon --lib environmental_failure_retries_on_backoff
cargo test -q -p mason-daemon --lib a_build_exiting_75_is_a_try_later_failure
echo "OK s1802"
