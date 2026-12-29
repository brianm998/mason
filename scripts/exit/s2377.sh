#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2377 exit test: test-level narrowing reports (#2353). The replay over a fixture repository with
# two merged tasks and a small coverage map lists the pick of each (by changed function) and one
# miss (a red test outside the pick) and fills the rollup (tasks, picks_total, p50/p90, picks per
# reason, misses); `check --explain --json` carries each picked test's reasons. The tests build
# the fixture and call the real selector; `mason narrowing replay` itself is built and asked for
# its help so the command is listed.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
cargo test -q -p mason-daemon --lib narrowing::tests 2>&1 | tee /tmp/s2377.$$ | tail -5
grep -qE "test result: ok\. [1-9][0-9]* passed" /tmp/s2377.$$ || { echo "narrowing tests did not all pass" >&2; rm -f /tmp/s2377.$$; exit 1; }
rm -f /tmp/s2377.$$
cargo test -q -p mason-pipeline the_test_level_pick_reaches_both_the_words_and_the_json
cargo test -q -p mason-pipeline windows_are_read_in_days_hours_and_minutes
cargo build -q -p mason-pipeline --bins
. scripts/lib/e2e.sh
e2e_root s2377
out=$(target/debug/mason --help 2>&1 || true)
echo "$out" | grep -q "mason narrowing replay" || { echo "usage missing: $out" >&2; exit 1; }
echo "s2377 OK"
