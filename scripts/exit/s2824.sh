#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2824 (task 2818): a forming landing batch shows its merge and conflict-resolution
# progress and resolves independent conflicts in parallel. Fixture repos and a scripted agent
# only; no real model. A fake-host batch of conflicting tasks lands them all and its record lists
# one resolver run per conflict with the outcome.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
echo "== 1. parallel resolution, redo in series, audit refusal, progress words, run records"
cargo test -q -p mason-landing --test parallel_resolve
echo "== 2. the daemon keeps and shows them"
cargo test -q -p mason-daemon --test it forming_progress
echo "== 3. the landing file sets the bound"
grep -q '^parallel *= 4' .mason/landing.toml
echo "s2824 OK"
