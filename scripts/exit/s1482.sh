#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1482 exit test (#1478): s759 filters MASON-EXIT-TIME lines before its exact comparison.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -qF "grep -v '^MASON-EXIT-TIME '" scripts/exit/s759.sh || { echo "FAILED: s759 keeps the MASON-EXIT-TIME lines" >&2; exit 1; }
out=$(MASON_EXIT_SHARD=3/6 bash scripts/exit/s759.sh 2>&1) || { echo "$out" >&2; echo "FAILED: s759" >&2; exit 1; }
echo "$out" | grep -qx "s759 OK" || { echo "$out" >&2; echo "FAILED: wanted s759 OK" >&2; exit 1; }
echo "s1482 OK"
