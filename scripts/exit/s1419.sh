#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1419 exit test: the deps schedule's rules, and a real daemon filing one grouped update task.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -p mason-core --lib deps:: -- --quiet
cargo test -p mason-daemon --lib a_deps_schedule -- --quiet
cargo test -p mason-daemon --test it deps_schedule:: -- --quiet
echo "s1419 passed"
