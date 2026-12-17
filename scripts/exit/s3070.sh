#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s3070 exit test (task #2757): the Compose monitor draws the board layout's groups, has the
# layout picker, and the feature table marks task-graph-board compose "done".
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
page=clients/compose/app/src/main/kotlin/mason/monitor/ui/TaskGraphPage.kt
fail() { echo "FAIL: $*" >&2; exit 1; }
grep -q 'graph.groups' "$page" || fail "TaskGraphPage.kt does not draw groups"
grep -q 'graph:layout' "$page" || fail "TaskGraphPage.kt has no graph:layout control"
grep -q 'graph:group:' "$page" || fail "TaskGraphPage.kt has no graph:group identifiers"
awk '/^\[feature\.task-graph-board\]/{f=1;next} /^\[/{f=0} f&&/^compose = "done"/{ok=1} END{exit !ok}' clients/features.toml \
  || fail "features.toml lacks [feature.task-graph-board] with compose done"
echo "ok s3070"
