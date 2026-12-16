#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2912 exit test (task #2756): the Swift monitor draws the board layout's groups, has the
# layout picker, and the feature table lists task-graph-board with swift "done".
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
page=clients/swift/Sources/MonitorUI/TaskGraphPage.swift
fail() { echo "FAIL: $*" >&2; exit 1; }
grep -q 'graph.groups' "$page" || fail "TaskGraphPage.swift does not draw groups"
grep -q 'graph:layout' "$page" || fail "TaskGraphPage.swift has no graph:layout control"
grep -q 'graph:group:' "$page" || fail "TaskGraphPage.swift has no graph:group identifiers"
awk '/^\[feature\.task-graph-board\]/{f=1;next} /^\[/{f=0} f&&/^swift = "done"/{ok=1} END{exit !ok}' clients/features.toml \
  || fail "features.toml lacks [feature.task-graph-board] with swift done"
echo "ok s2912"
