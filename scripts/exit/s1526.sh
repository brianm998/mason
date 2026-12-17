#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1526 exit test: narrowing by star's per-test coverage map, and its fallbacks.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-testing --lib narrow:: -- --quiet
cargo test -p mason-definition --test testing_tables narrow_map -- --quiet
cargo test -p mason-daemon --lib narrow_map_tests -- --quiet
echo "s1526 passed"
