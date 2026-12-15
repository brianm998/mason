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
python3 -I - <<'PY' || fail "features.toml lacks [feature.task-graph-board] with swift done"
import sys, tomllib
t = tomllib.load(open("clients/features.toml", "rb"))
f = t["feature"]["task-graph-board"]
sys.exit(0 if f.get("swift") == "done" else 1)
PY
echo "ok s2912"
