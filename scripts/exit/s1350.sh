#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1350 exit test: the one-pass selector prints exactly what the stored one-grep-per-script-per-path
# selector (fixtures/s1350/old-select.sh) prints, over 10 recorded change lists (2026-11-27, owner
# approved).
set -euo pipefail
cd "$(dirname "$0")/../.."
fx=scripts/exit/fixtures/s1350
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cp "$fx/old-select.sh" scripts/.s1350-old-select.sh
trap 'rm -rf "$tmp"; rm -f scripts/.s1350-old-select.sh .mason/changed-files.txt' EXIT
mkdir -p .mason
for i in 1 2 3 4 5 6 7 8 9 10; do
  cp "$fx/$i.list" .mason/changed-files.txt
  bash scripts/.s1350-old-select.sh > "$tmp/old" || true
  bash scripts/select-exit-scripts.sh > "$tmp/new" || true
  cmp -s "$tmp/old" "$tmp/new" || { echo "FAILED: list $i differs" >&2; diff "$tmp/old" "$tmp/new" >&2; exit 1; }
done
echo "s1350 OK"
