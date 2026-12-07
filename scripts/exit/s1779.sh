#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1779 exit test: the live-tokens test is stable when repeated (decision 1769).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1779.md
for _ in 1 2 3 4 5; do
    cargo test -q -p mason-daemon --test it live_tokens::a_running_steps_cell_gains_tokens_before_it_ends
done
echo "OK s1779"
