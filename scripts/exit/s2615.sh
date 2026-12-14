#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2615 exit test: a run waiting for a node holds no declared slot; a missing toolchain alerts (decision 2390).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2615.md
out=$(cargo test -p mason-daemon --lib -- a_holder_that_waits_for_a_node the_missing_toolchain_alert 2>&1) || { echo "$out"; exit 1; }
for t in a_holder_that_waits_for_a_node_reads_as_running_nothing the_missing_toolchain_alert_names_the_suite_the_need_and_the_nodes; do
  echo "$out" | grep -q "$t ... ok" || { echo "missing or red: $t"; exit 1; }
done
echo "OK s2615"
