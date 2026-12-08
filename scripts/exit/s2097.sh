#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2097 exit test: node steps need dir and expect; the task branch is pushed.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2097.md
cargo test -q -p mason-adapter-api a_node_step_needs_dir_and_expect
cargo test -q -p mason-daemon --test it a_node_step_without_dir_and_expect
echo "OK s2097"
