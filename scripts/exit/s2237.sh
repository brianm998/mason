#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2237 exit test (#2207): a fake 4-shard GitHub run counts nothing, then a partial count, then the full one.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

test -f docs/decisions/2012-github-shard-counts.md
out=$(cargo test -q -p mason-daemon --lib shard_count:: 2>&1) || { echo "$out"; exit 1; }
# `shard_count::`, not `shard_count`: an answer from the suite's log counts every passing name
# that holds the filter, and an `it` test is named the_shard_count_...
echo "$out" | grep -q 'test result: ok. 5 passed' || { echo "FAIL s2237: wanted 5 passed, got: $out" >&2; exit 1; }
echo "OK s2237"
