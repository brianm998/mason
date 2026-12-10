#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2237 exit test (#2207): a fake 4-shard GitHub run counts nothing, then a partial count, then the full one.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2237.md
test -f docs/decisions/2012-github-shard-counts.md
out=$(cargo test -q -p mason-daemon --lib shard_count 2>&1) || { echo "$out"; exit 1; }
echo "$out" | grep -q 'test result: ok. 5 passed'
echo "OK s2237"
