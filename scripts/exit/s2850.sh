#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2850 exit test: the task-bound owner-steps hook is set last, so an accepted card
# with a node step pushes the task branch.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "s2850 skipped: needs macOS and Swift (and is not run by the Rust job)"; exit 0
fi
cargo test -q -p mason-daemon --test it a_node_step_without_dir_and_expect
cargo test -q -p mason-adapter-api a_node_step_needs_dir_and_expect
echo "s2850 OK"
