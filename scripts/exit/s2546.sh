#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2546 exit test: a landing batch is ranked first for a node's units (#2521). A fake node of
# two units is held by two checks, a test step waits for it, and a landing batch's suite waits
# for a full GitHub pool: the sweep re-opens the suite for the node's unit at the batch's rank,
# and when a check frees its unit the suite is granted it (it ran on the node: the lease names
# the node and holds no runner unit), not the test step. A suite no node covers stays on GitHub.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
out=$(mktemp /tmp/s2546.XXXXXX)
trap 'rm -f "$out"' EXIT
if ! cargo test -q -p mason-daemon --test it landing_node_rank:: >"$out" 2>&1; then
  tail -40 "$out" >&2
  echo "FAILED: the landing node-rank tests are red" >&2
  exit 1
fi
grep -E '^test result: ok\. [1-9]' "$out" || { cat "$out" >&2; echo "FAILED: no test ran" >&2; exit 1; }
echo "s2546: the freed node unit went to the landing suite"
