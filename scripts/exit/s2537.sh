#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2537 exit test (task #2394): a stale index.lock does not fail later batches; a bad remote is refused.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2537.md
out=$(cargo test -p mason-daemon --test it integration_lock 2>&1) || { echo "$out"; exit 1; }
for t in a_stale_index_lock_in_the_integration_worktree_is_recreated_not_fatal \
  a_remote_that_looks_like_an_option_is_refused; do
  echo "$out" | grep -q "$t.*ok" || { echo "$t missing from the run"; exit 1; }
done
echo "OK s2537"
