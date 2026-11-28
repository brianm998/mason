#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1335 exit test (#1277): exit-scripts shards are balanced on the selected scripts, with measured weights.
#   (a) 12 selected scripts with known weights split over 4 shards within one script's weight;
#   (b) every selected script is on exactly one shard;
#   (c) scripts/record-exit-weights.sh updates the weights, and the plan then follows them.
# Outcomes only, no timing assertions.
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
cd "$repo"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
fail() { echo "s1335 FAIL: $*" >&2; exit 1; }

mkdir -p "$tmp/exit"
w=(900 700 650 500 400 300 250 200 120 100 60 30)
sel=""; : > "$tmp/weights.txt"; : > "$tmp/measured.txt"
for i in 0 1 2 3 4 5 6 7 8 9 10 11; do
  n=$((100 + i)); : > "$tmp/exit/s$n.sh"
  echo "s$n ${w[$i]}" >> "$tmp/weights.txt"
  sel="$sel $tmp/exit/s$n.sh"
done

plan() { # plan SHARD: the paths of a shard
  MASON_EXIT_PLAN=1 MASON_EXIT_DIR="$tmp/exit" MASON_EXIT_WEIGHTS="$tmp/weights.txt" \
    MASON_EXIT_MEASURED="$tmp/measured.txt" MASON_EXIT_SELECTED="$sel" MASON_EXIT_SHARD="$1/4" \
    bash scripts/run-exit-scripts.sh
}
weight_of() { # the measured weight if any, else the listed one
  cat "$tmp/weights.txt" "$tmp/measured.txt" 2>/dev/null | awk -v n="$(basename "$1" .sh)" '$1 == n { v = $2 } END { print v }'
}
totals() {
  all=""; min=; max=
  for k in 1 2 3 4; do
    t=0
    for s in $(plan $k); do t=$((t + $(weight_of "$s"))); all="$all $s"; done
    [ -n "$min" ] && [ "$t" -ge "$min" ] || min=$t
    [ -n "$max" ] && [ "$t" -le "$max" ] || max=$t
  done
}
totals
[ $((max - min)) -le 900 ] || fail "shard totals differ by $((max - min)), more than the heaviest script"
[ "$max" -le 1100 ] || fail "heaviest shard $max s; expected at most 1100"
[ "$(printf '%s\n' $all | sort | uniq -d | wc -l)" -eq 0 ] || fail "a script is on two shards"
[ "$(printf '%s\n' $all | sort -u | wc -l)" -eq 12 ] || fail "a selected script is on no shard"

# (c) recorded times replace weights; the plan follows them.
printf 'MASON-EXIT-TIME s100 5\nPASS s100\nMASON-EXIT-TIME s999 77\n' | bash scripts/record-exit-weights.sh "$tmp/measured.txt"
grep -qx 's100 5' "$tmp/measured.txt" || fail "s100 time not recorded"
grep -qx 's999 77' "$tmp/measured.txt" || fail "s999 time not recorded"
printf 'MASON-EXIT-TIME s100 9\n' | bash scripts/record-exit-weights.sh "$tmp/measured.txt"
grep -qx 's100 9' "$tmp/measured.txt" || fail "s100 time not updated"
grep -qx 's999 77' "$tmp/measured.txt" || fail "an earlier record was lost"
# s100 now weighs 9, not 900: the spread is bounded by the new heaviest script (700).
totals
[ $((max - min)) -le 700 ] || fail "plan did not follow the measured weight (spread $((max - min)))"
[ "$max" -lt 1100 ] || fail "heaviest shard still $max s"
echo "s1335 OK"
