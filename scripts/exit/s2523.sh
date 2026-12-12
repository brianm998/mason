#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2523 exit test: node env passes the Android SDK and names withheld variables (decision 2298).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2523.md
out=$(cargo test -p mason-daemon --lib -- withheld_env_lines node_cannot_run_reason_carries job_env 2>&1) || { echo "$out"; exit 1; }
for t in withheld_env_lines_name_the_variable node_cannot_run_reason_carries_the_withheld_variable_line; do
  echo "$out" | grep -q "$t ... ok" || { echo "missing or red: $t"; exit 1; }
done
echo "OK s2523"
