#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1577 exit test: narrowing the daemon `it` target by per-test function coverage, and its fallbacks.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-daemon --lib affected:: -- --quiet
cargo test -p mason-daemon --lib covmap:: -- --quiet
echo "s1577 passed"
