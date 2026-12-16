#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s452 exit test: the seven exit scripts that were still red on CI (s09, s19, s40, s54, s130,
# s393, s396) all pass, run the way run-exit-scripts.sh runs them.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
if [ -z "${MASON_TEST_CONFIG:-}" ]; then
  cpu=$(mktemp); echo 0 > "$cpu"; printf 'cpu_file=%s\n' "$cpu" > "$cpu.cfg"; export MASON_TEST_CONFIG="$cpu.cfg"
  trap 'rm -f "$cpu" "$cpu.cfg"' EXIT
fi
for s in s09 s19 s40 s54 s130 s393 s396; do
  echo "== scripts/exit/$s.sh"
  bash "scripts/exit/$s.sh" || { echo "FAILED: scripts/exit/$s.sh" >&2; exit 1; }
done
echo "s452 OK"
