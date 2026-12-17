#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2139 exit test: the task graph layout (core) and the TASK_GRAPH view over the socket.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-core --lib task_graph::
cargo test -q -p mason-daemon --test it task_graph::
echo "OK s2139"
