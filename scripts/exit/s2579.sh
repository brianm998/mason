#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2579 exit test: a red nightly holds admission of new self-tasks (decision 2354).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2579.md
cargo test -q -p mason-daemon --lib nightly_hold_tests
cargo test -q -p mason-daemon --test it nightly_red_hold
echo "OK s2579"
