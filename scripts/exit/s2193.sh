#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s2193 exit test (task 2148): the progress bar on each Compose task graph card.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'object GraphProgress' clients/compose/core/src/main/kotlin/mason/monitor/GraphProgress.kt
grep -q 'GraphProgressBar' clients/compose/app/src/main/kotlin/mason/monitor/ui/TaskGraphPage.kt
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --no-daemon -q :core:test --tests 'mason.monitor.GraphProgressTest' :app:test --tests 'mason.monitor.ui.TaskGraphPageTest')
fi
echo "s2193 OK"
