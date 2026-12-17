#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1527 exit test: an agent's exit-scripts check whose command carries MASON_EXIT_ONLY keeps its
# shards and splits by its grant; a check narrowed to named tests runs whole (#1542).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-daemon --lib a_prefixed_exit_command_keeps_its_shards -- --quiet
cargo test -p mason-daemon --lib a_prefixed_exit_check_splits_by_its_grant -- --quiet
echo "s1527 passed"
