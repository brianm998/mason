#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1534 exit test: a node run never polled past the budget is silent (decision 1524).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1534.md
cargo test -q -p mason-daemon --lib node_run_never_polled_past_the_budget_is_silent
echo "OK s1534"
