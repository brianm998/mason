#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 1413, with the machine's own sandbox-exec (macOS): the live network confinement
# test, then the exit test with the real sandbox around the scripted agent. Skipped where
# sandbox-exec is not installed.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
if ! command -v sandbox-exec >/dev/null 2>&1; then
  echo "SKIPPED s1413-real: sandbox-exec is not installed"
  exit 0
fi
cargo test -q -p mason-adapters --test sandbox sandbox_exec_really
MASON_S1413_REAL=1 bash scripts/exit/s1413.sh
echo "RESULT s1413-real: the network allowlist held under the real sandbox-exec $(date +%F)"
