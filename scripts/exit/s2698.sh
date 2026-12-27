#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2698 exit test: the exit-census check fails a script without a row, a row without a script and a bad class.
set -euo pipefail
cd "$(dirname "$0")/../.."
src=$PWD
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
mkdir -p "$t/scripts" "$t/docs"
cp -R scripts/exit "$t/scripts/exit"
cp -R docs/exit-scripts "$t/docs/exit-scripts"
cp scripts/check-exit-census.sh "$t/scripts/"
git -C "$t" init -q
cd "$t"
run() { CENSUS_ROOT=$t bash scripts/check-exit-census.sh 2>&1; }
cols='-\t-\tn\tn\t-\tx'
# (a) clean copy
out=$(run) && rc=0 || rc=$?
[ "$rc" = 0 ] && ! printf '%s\n' "$out" | grep -q FAILED
# (b) script without a row
printf '#!/usr/bin/env bash\n' > scripts/exit/s99999.sh
out=$(run) && rc=0 || rc=$?
[ "$rc" = 1 ]
printf '%s\n' "$out" | grep -qF 'test exit_census_row::s99999.sh ... FAILED'
printf '%s\n' "$out" | grep -qF 'python3 -I docs/exit-scripts/exit-census.py --out docs/exit-scripts/census.tsv'
# (c) with a row (e2e: any other class must be in not-e2e-allowed.txt, #3791)
printf 's99999.sh\te2e\t%b\n' "$cols" >> docs/exit-scripts/census.tsv
out=$(run) && rc=0 || rc=$?
[ "$rc" = 0 ] && ! printf '%s\n' "$out" | grep -q FAILED
# (d) row without a script
printf 's99998.sh\tdead\t%b\n' "$cols" >> docs/exit-scripts/census.tsv
out=$(run) && rc=0 || rc=$?
[ "$rc" = 1 ]
printf '%s\n' "$out" | grep -qF 'test exit_census_row::s99998.sh ... FAILED'
# (e) bad class
grep -v '^s99998.sh' docs/exit-scripts/census.tsv > census.new
awk -F'\t' -v OFS='\t' '$1=="s99999.sh"{$2="bogus"}1' census.new > docs/exit-scripts/census.tsv
out=$(run) && rc=0 || rc=$?
[ "$rc" = 1 ]
printf '%s\n' "$out" | grep -qF 'test exit_census_row::s99999.sh ... FAILED'
cd "$src"
echo "OK s2698"
