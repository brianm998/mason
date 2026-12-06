#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1677 exit test: the test step's impact budget. The selector runs on fixed durations and a
# failed-last-run set and must pick and defer the expected lists (the `budget_*` unit tests).
set -uo pipefail
cd "$(dirname "$0")/../.."
out=$(mktemp /tmp/s1677.XXXXXX)
trap 'rm -f "$out"' EXIT
if ! cargo test -q -p mason-daemon --lib affected::tests::budget_ >"$out" 2>&1; then
  tail -40 "$out"
  echo "s1677: RED"
  exit 1
fi
grep -q "4 passed" "$out" || { cat "$out"; echo "s1677: expected 4 budget tests"; exit 1; }
echo "s1677: green"
