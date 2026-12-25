#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2731: the census has a row for each base script that lacked one.
set -euo pipefail
cd "$(dirname "$0")/../.."
for n in s2651 s2699 s2700; do
  grep -q "^$n.sh	" docs/exit-scripts/census.tsv || { echo "FAIL no row for $n.sh"; exit 1; }
done
for n in s2561 s2621 s2633 s2665; do # converted by #3751
  grep -q "^$n.sh	" docs/exit-scripts/converted.tsv || { echo "FAIL $n.sh is not recorded"; exit 1; }
done
grep -q '^s2649\.sh	cargo test ' docs/exit-scripts/deleted-cargo-only.tsv
grep -q '^s2650\.sh	cargo test ' docs/exit-scripts/deleted-cargo-only.tsv
grep -q '^s2660\.sh	cargo test ' docs/exit-scripts/deleted-cargo-only.tsv
out=$(CENSUS_ROOT=$PWD bash scripts/check-exit-census.sh 2>&1) || { echo "$out"; exit 1; }
if echo "$out" | grep -q FAILED; then echo "$out"; exit 1; fi
echo "OK s2731"
