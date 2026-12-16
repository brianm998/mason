#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2911 exit test (#2709): the Compose New Project design mode: its core tests pass and
# clients/features.toml has [feature.new-project-design] with compose = "done".
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2911.md
grep -q 'Not verified' docs/stages/s2911.md
block=$(awk '/^\[feature\.new-project-design\]/{f=1;next} /^\[/{f=0} f' clients/features.toml)
echo "$block" | grep -q '^compose = "done"$'
echo "$block" | grep -q '^swift = "done"$'
echo "$block" | grep -q '^platform_reason = '
grep -q 'fun MonitorModel.approveNewProjectSpec' clients/compose/core/src/main/kotlin/mason/monitor/NewProject.kt
grep -q 'fun SpecificationSection' clients/compose/app/src/main/kotlin/mason/monitor/ui/NewProjectWindow.kt
# The core tests need gradle and a JVM.
if command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --console=plain :core:test --tests 'mason.monitor.NewProjectTest')
fi
echo "OK s2911"
