#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2184 exit test: each task graph zone carries the state whose icon heads it.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2184.md
cargo test -q -p mason-core --lib task_graph::
echo "OK s2184"
