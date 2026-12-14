#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# #2729: docs/exit-scripts/census.tsv has a row under its own name for every scripts/exit/s<digits>*.sh,
# no row without a script, and every class is one of the six. One test line per script, so a
# base-red excusal of one script's row never covers a script a task adds. Reads files only.
# Run from the repo root (or, for the exit test, from the copy of it).
set -u
cd "${CENSUS_ROOT:-$(git rev-parse --show-toplevel)}"
census=docs/exit-scripts/census.tsv
fix='python3 -I docs/exit-scripts/exit-census.py --out docs/exit-scripts/census.tsv'
ls scripts/exit | grep -E '^s[0-9][^/]*\.sh$' > "${TMPDIR:-/tmp}/census-scripts.$$" || true
trap 'rm -f "${TMPDIR:-/tmp}/census-scripts.$$"' EXIT
tail -n +2 "$census" | awk -F'\t' -v scripts="${TMPDIR:-/tmp}/census-scripts.$$" -v fix="$fix" '
  BEGIN {
    n = split("text-lint cargo-manifest cargo+text e2e wrapper dead", c, " ")
    for (i = 1; i <= n; i++) ok[c[i]] = 1
    while ((getline s < scripts) > 0) { have[s] = 1; order[++m] = s }
  }
  $1 != "" { row[$1] = 1; cls[$1] = $2; rowlist[++r] = $1 }
  END {
    for (i = 1; i <= m; i++) {
      s = order[i]
      if (s in row) printf "test exit_census_row::%s ... ok\n", s
      else {
        printf "test exit_census_row::%s ... FAILED\n", s
        printf "  no row for %s in docs/exit-scripts/census.tsv; run: %s\n", s, fix > "/dev/stderr"
        bad = 1
      }
    }
    for (i = 1; i <= r; i++) {
      s = rowlist[i]
      if (!(s in have)) {
        printf "test exit_census_row::%s ... FAILED\n", s
        printf "  row for %s has no script in scripts/exit; run: %s\n", s, fix > "/dev/stderr"
        bad = 1
      }
      if (!(cls[s] in ok)) {
        printf "test exit_census_row::%s ... FAILED\n", s
        printf "  %s has class \"%s\", not one of the six; run: %s\n", s, cls[s], fix > "/dev/stderr"
        bad = 1
      }
    }
    exit bad
  }'
exit $?
