#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2910 exit test: the landing resolver merges a task's added `mod` line with a generated module list.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q -p mason-landing --lib resolve::
cargo test -q -p mason-landing --test resolve resolve_known_takes_the_generated_list
grep -q 'generated_lists.*crates/daemon/src/lib.rs.*crates/daemon/tests/it/main.rs' .mason/landing.toml
echo "s2910 passed"
