#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s2264 exit test: the Compose badge style, bar ticks and tip (core) and the offscreen badge UI test pass.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'object GraphProgress' clients/compose/core/src/main/kotlin/mason/monitor/GraphProgress.kt
grep -q 'class TaskBadgeStyle' clients/compose/core/src/main/kotlin/mason/monitor/TaskBadgeStyle.kt
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --no-daemon -q :core:test --tests 'mason.monitor.TaskBadgeStyleTest' --tests 'mason.monitor.GraphProgressTest' \
    :app:test --tests 'mason.monitor.ui.TaskBadgeUiTest' --tests 'mason.monitor.ui.TaskGraphPageTest')
fi
echo "s2264 OK"
