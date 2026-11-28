#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Records measured exit-script run times (#1277). Reads runner output on stdin, takes each
# `MASON-EXIT-TIME sNNN <seconds>` line (and a script's own `sNNN: <seconds> s` line from
# scripts/run-exit-scripts.sh), and updates the weights file given as $1 (same format as
# scripts/exit/weights.txt: `sNNN seconds`). A script's new time replaces its old weight;
# a time of 0 is kept as 1. The file is written sorted by name, atomically.
set -uo pipefail
file=${1:?usage: record-exit-weights.sh WEIGHTS_FILE < runner-output}
tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
{ [ -f "$file" ] && cat "$file"; cat; } | awk '
  /^MASON-EXIT-TIME s[0-9]+ [0-9]+$/ { t = $3 + 0; if (t < 1) t = 1; w[$2] = t; next }
  /^s[0-9]+: [0-9]+ s$/ { n = $1; sub(/:$/, "", n); t = $2 + 0; if (t < 1) t = 1; w[n] = t; next }
  /^s[0-9]+ [0-9]+$/ { if (!($1 in w)) w[$1] = $2 + 0 }
  END { for (k in w) print k, w[k] }' | sort > "$tmp"
# Later input wins over the old file: the old file's lines were read first and only fill gaps.
mv "$tmp" "$file"
