#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2882 exit test: world() reads the published world, not the writer queue.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-store --lib published_world_tests
cargo test -p mason-store --test store published_world_includes
