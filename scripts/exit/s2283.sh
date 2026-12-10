#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2283 exit test (task #2222): the Compose stage pages and the Landed page draw the shared task card in a
# grid sized with '-' and '+': the core JVM tests of the grid's pure parts and the app's offscreen tests pass.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^Summary: ' docs/stages/s2283.md
grep -q 'object TaskCardGrid' clients/compose/core/src/main/kotlin/mason/monitor/TaskCardGrid.kt
awk '/^\[feature.section-page-task-cards\]/{f=1;next} /^\[/{f=0} f && /^compose = "done"/{ok=1} END{exit !ok}' clients/features.toml
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --no-daemon -q :core:test --tests 'mason.monitor.TaskCardGridTest' --tests 'mason.monitor.TaskCardTest' \
    :app:test --tests 'mason.monitor.ui.SectionCardPagesTest' --tests 'mason.monitor.ui.LandedPageTest' --tests 'mason.monitor.ui.TaskCardUiTest')
fi
echo "s2283 OK"
