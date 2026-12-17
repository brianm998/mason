#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# Run the scratch-project scenario against a real masond and a loopback node.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --test it basecheck_coordinator::command_base_check_runs_on_the_node_with_a_zero_local_limit
