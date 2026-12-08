#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2125 exit test: every test s153.sh names exists exactly once in its test binary.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
fail=0
while read -r pkg file name; do
  n=$(cargo test -q -p "$pkg" --test "$file" -- --list 2>/dev/null | grep -c -E "(^|::)${name}: test\$" || true)
  if [ "$n" != 1 ]; then echo "FAILED: $pkg $file $name listed $n times" >&2; fail=1; fi
done < <(
  { grep -E '^t mason-' scripts/exit/s153.sh | awk '{print $2, $3, $4}'
    awk '/^for n in/{f=1; sub(/^for n in/,"")} f{end=($0 ~ /; do/); gsub(/[;\\]/," "); for(i=1;i<=NF;i++) if($i ~ /^[a-z_]+$/ && $i!="do") print "mason-adapters github", $i} end{f=0}' scripts/exit/s153.sh
  })
[ "$fail" = 0 ] || exit 1
echo "s2125 OK"
