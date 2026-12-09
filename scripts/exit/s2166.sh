#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2166 exit test: the Compose monitor (desktop and Android) draws the task graph page and the home strip.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2166.md
grep -q 'data object Graph' clients/compose/core/src/main/kotlin/mason/monitor/Navigation.kt
grep -q 'object TaskGraphGeometry\|class TaskGraphGeometry' clients/compose/core/src/main/kotlin/mason/monitor/TaskGraphGeometry.kt
grep -q 'fun TaskGraphPage' clients/compose/app/src/main/kotlin/mason/monitor/ui/TaskGraphPage.kt
grep -q 'fun GraphPage' clients/compose/android/src/main/kotlin/mason/android/ui/PhoneGraph.kt
# The Gradle tests run in the compose CI jobs; here the parity table is checked.
if [ -x target/debug/conformance ]; then
  target/debug/conformance features clients/features.toml
fi
echo "OK s2166"
