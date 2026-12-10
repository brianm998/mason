#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2246 exit test: graph nodes and landing items carry the sidebar row (decision 2021).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2246.md
cargo test -q -p mason-daemon --test it graph_nodes_and_landing_items_carry_the_sidebar_row
echo "OK s2246"
