#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2290 exit test: the task graph draws a file hold as an edge of kind "hold" and lists the
# task waited for under `needs` (decision 2065).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2290.md
grep -q 'string kind = 4;' schemas/mason.proto
cargo test -q -p mason-core --lib task_graph::
cargo test -q -p mason-daemon --test it task_graph_hold::
echo "OK s2290"
