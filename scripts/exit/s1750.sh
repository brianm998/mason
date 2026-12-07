#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1750 exit test: the exit-scripts follow-up runs only what is left, and a base run's checkout is
# kept while a live host uses it (decision 1740).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1750.md
cargo test -q -p mason-daemon --lib follow_up_1962
cargo test -q -p mason-daemon --lib live_host_tests
cargo test -q -p mason-daemon --test it exit_follow_up
echo "OK s1750"
