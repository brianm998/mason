#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2237 exit test (#2207): a fake 4-shard GitHub run counts nothing, then a partial count, then the full one.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

test -f docs/decisions/2012-github-shard-counts.md
names=(
  shard_count::tests::two_of_four_shards_say_so
  shard_count::tests::finished_shard_logs_sum_and_are_read_once
  shard_count::tests::a_low_quota_skips_the_fetch_and_catches_up_later
  shard_count::tests::a_four_shard_run_reads_zero_then_partial_then_full
  shard_count::tests::a_shard_whose_log_cannot_be_read_is_not_asked_again
)
out=$(cargo test -q -p mason-daemon --lib -- --exact "${names[@]}" 2>&1) \
  && grep -q 'test result: ok. 5 passed; 0 failed' <<<"$out" \
  || { tail -40 <<<"$out" >&2; echo "FAILED: s2237 shard counts" >&2; exit 1; }
echo "OK s2237"
