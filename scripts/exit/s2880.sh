#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2880 exit test (#2926): a panic in a guarded body leaves nothing set.
#  1. No bare thread spawn in crates/daemon/src outside scripts/exit/s2880-spawns.allow.
#  2. The panic-injection tests, by name: wait helpers, acquire_at, the hosted-check collector,
#     the update threads, the thermal sampler's stale reading, the forced-whole claim and row,
#     and the disk and worktree measurers.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

python3 -I scripts/exit/s2880-spawns.py

cargo test -q -p mason-daemon --lib panic_guard_tests
cargo test -q -p mason-daemon --lib stale_tests
cargo test -q -p mason-daemon --test it panic_guards::
echo "s2880: ok"
