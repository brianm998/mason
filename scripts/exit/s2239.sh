#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2239 exit test: the fold re-check test passes in its own process while landing tests run beside it.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -p mason-daemon --test fold_recheck_beats --no-run
cargo test -p mason-daemon --test it --no-run
for i in 1 2 3; do
  cargo test -p mason-daemon --test it landing >/dev/null 2>&1 &
  pid=$!
  cargo test -p mason-daemon --test fold_recheck_beats
  wait "$pid" || true
done
echo "s2239 ok"
