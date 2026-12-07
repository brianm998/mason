#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1793 exit test: under coordinator_only with no node a command schedule waits for a node and
# leaves no marker; with runs_here = true it runs here.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1793.md
grep -q 'runs_here' docs/nodes.md
if [ -z "${MASON_TESTS_ALREADY_RAN:-}" ]; then
  cargo test -q -p mason-daemon --lib -- schedule_place
  cargo test -q -p mason-daemon --test it -- coordinator_schedules::
fi
echo "OK s1793"
