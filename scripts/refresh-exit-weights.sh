#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Writes scripts/exit/weights.measured.txt from CI shard logs: reads files (or stdin) holding the
# runner's `sNN: N s` lines (or `MASON-EXIT-TIME sNN N`) and keeps EVERY script it saw, with its
# longest time (at least 1 s), heaviest first. The plan (scripts/run-exit-scripts.sh) reads that
# file over scripts/exit/weights.txt, so every script weighs what it measured, not the default 60 s.
# weights.txt is not touched. Rerun it after a nightly (#2898).
# Usage: gh run view <id> --log | bash scripts/refresh-exit-weights.sh
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
out=${MASON_EXIT_MEASURED:-scripts/exit/weights.measured.txt}
cat "$@" | grep -oE '(^|[^A-Za-z0-9_])(s[0-9]+: [0-9]+ s$|MASON-EXIT-TIME s[0-9]+ [0-9]+$)' \
  | sed -E 's/^[^sM]//; s/^MASON-EXIT-TIME //; s/: / /; s/ s$//' \
  | awk '{ t = $2 + 0; if (t < 1) t = 1; if (!($1 in m) || t > m[$1]) m[$1] = t }
         END { for (k in m) print k, m[k] }' \
  | sort -k2,2nr -k1,1 > "$out.new"
mv "$out.new" "$out"
echo "wrote $out"
