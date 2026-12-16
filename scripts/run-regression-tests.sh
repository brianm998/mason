#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The `regression` suite (decision 2756): runs each line of .mason/regression-tests.txt as
# `<cargo test command> <line>` and prints cargo's own `test NAME ... ok` lines, which the suite's
# regex parser reads. A line whose cargo call fails without any failed test (a build error, a
# filter that is not a package) prints `test regression_line_N ... FAILED` and the end of its
# output, so a red is never silent. Exits 1 when any line failed.
#
#   run-regression-tests.sh CARGO TEST COMMAND...   (the project's `test` command, as {project_test})
set -u
file=".mason/regression-tests.txt"
if [ ! -f "$file" ]; then
  echo "test regression_file ... FAILED"
  echo "no $file in $(pwd)"
  exit 1
fi
rc=0
n=0
while IFS= read -r raw || [ -n "$raw" ]; do
  line="${raw%%#*}"
  line="$(printf '%s' "$line" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')"
  [ -z "$line" ] && continue
  n=$((n + 1))
  out="$(eval "$* $line" 2>&1)"
  st=$?
  printf '%s\n' "$out"
  if [ "$st" -ne 0 ]; then
    rc=1
    if ! printf '%s\n' "$out" | grep -q ' \.\.\. FAILED'; then
      echo "test regression_line_$n ... FAILED"
      echo "line $n (cargo test $line) exited $st:"
      printf '%s\n' "$out" | tail -n 30
    fi
  fi
done < "$file"
exit "$rc"
