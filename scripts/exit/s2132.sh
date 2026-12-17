#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2132 exit test: with pool_reserve_max_s low and the fake GitHub pool kept full by 1-unit
# requests, a 4-unit request is granted (it reserves again after its lapse).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-scheduler --test pool_reserve --quiet
cargo test -p mason-daemon --test it pool_reserve --quiet
echo "s2132 passed"
