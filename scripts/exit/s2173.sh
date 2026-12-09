#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2173 exit test: the TASK_GRAPH view sends each card's blockers and a summary.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-daemon --lib task_graph_view::
cargo test -q -p mason-daemon --test it -- task_graph::
echo "s2173 OK"
