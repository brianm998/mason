#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1716 exit test: a waiting runner request reserves its units only for pool_reserve_max_s, and the
# daemon's broker lets a small step pass a stuck big one after that.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-scheduler --test pool_reserve --quiet
cargo test -p mason-daemon --test it pool_reserve --quiet
echo "s1716 passed"
