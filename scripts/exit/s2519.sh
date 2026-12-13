#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2519 exit test: the node-placed landing_node tests, whose timeout now prints the batch
# notes and the task's state.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
# (CI sets MASON_TESTS_ALREADY_RAN after `cargo test --workspace`.)
[ -n "${MASON_TESTS_ALREADY_RAN:-}" ] || cargo test -p mason-daemon --test landing_node
echo "s2519 OK"
