#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2756 exit test: the board layout of the task graph (decision 2531).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2756.md
grep -q '^message GraphGroup' schemas/mason.proto
sed -n '/^message TaskGraphView/,/^}/p' schemas/mason.proto | grep -q 'string layout ='
cargo test -q -p mason-core task_graph::
echo "OK s2756"
