#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# #2729: docs/exit-scripts/census.tsv has a row under its own name for every scripts/exit/s<digits>*.sh,
# no row without a script, and every class is one of the six. One test line per script, so a
# base-red excusal of one script's row never covers a script a task adds. Reads files only.
# #3791: a script whose class is not e2e fails too, unless docs/exit-scripts/not-e2e-allowed.txt
# names it (*-real.sh and *-manual.sh are exempt). That list may only shrink: an entry whose script
# is gone or is now e2e fails.
# Run from the repo root (or, for the exit test, from the copy of it).
set -u
cd "${CENSUS_ROOT:-$(git rev-parse --show-toplevel)}"
census=docs/exit-scripts/census.tsv
fix='python3 -I docs/exit-scripts/exit-census.py --out docs/exit-scripts/census.tsv'
ls scripts/exit | grep -E '^s[0-9][^/]*\.sh$' > "${TMPDIR:-/tmp}/census-scripts.$$" || true
trap 'rm -f "${TMPDIR:-/tmp}/census-scripts.$$"' EXIT
allowed=docs/exit-scripts/not-e2e-allowed.txt
tail -n +2 "$census" | awk -F'\t' -v scripts="${TMPDIR:-/tmp}/census-scripts.$$" -v fix="$fix" -v allowed="$allowed" '
  function fail(s, msg) { why[s] = why[s] "  " msg "\n" }
  function line(s) {
    if (s in why) {
      printf "test exit_census_row::%s ... FAILED\n", s
      printf "%s", why[s] > "/dev/stderr"
      bad = 1
    } else printf "test exit_census_row::%s ... ok\n", s
  }
  BEGIN {
    n = split("text-lint cargo-manifest cargo+text e2e wrapper dead", c, " ")
    for (i = 1; i <= n; i++) ok[c[i]] = 1
    while ((getline s < scripts) > 0) { have[s] = 1; order[++m] = s }
    while ((getline s < allowed) > 0) if (s != "" && s !~ /^#/) { may[s] = 1; maylist[++a] = s }
  }
  $1 != "" { row[$1] = 1; cls[$1] = $2; rowlist[++r] = $1 }
  END {
    for (i = 1; i <= m; i++) {
      s = order[i]
      if (!(s in row)) fail(s, "no row for " s " in docs/exit-scripts/census.tsv; run: " fix)
      else if (s !~ /-(real|manual)\.sh$/ && (cls[s] in ok) && cls[s] != "e2e" && !(s in may))
        fail(s, s " has class \"" cls[s] "\", not e2e: move the test into the crate, or make the check a row of docs/exit-scripts/lint.toml")
    }
    for (i = 1; i <= r; i++) {
      s = rowlist[i]
      if (!(s in have)) fail(s, "row for " s " has no script in scripts/exit; run: " fix)
      if (!(cls[s] in ok)) fail(s, s " has class \"" cls[s] "\", not one of the six; run: " fix)
    }
    for (i = 1; i <= a; i++) {
      s = maylist[i]
      if (!(s in have)) fail(s, s " is listed in " allowed " but has no script; remove the entry (the list may only shrink)")
      else if (cls[s] == "e2e") fail(s, s " is listed in " allowed " but is now e2e; remove the entry (the list may only shrink)")
    }
    # One line per name, whatever it failed on.
    for (i = 1; i <= m; i++) { done[order[i]] = 1; line(order[i]) }
    for (i = 1; i <= r; i++) if (!(rowlist[i] in done)) { done[rowlist[i]] = 1; line(rowlist[i]) }
    for (i = 1; i <= a; i++) if (!(maylist[i] in done)) { done[maylist[i]] = 1; line(maylist[i]) }
    exit bad
  }'
exit $?
