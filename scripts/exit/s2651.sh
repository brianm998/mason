#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s2651 exit test: every command the Compose monitor sends records a pending command (task #2581).
set -euo pipefail
cd "$(dirname "$0")/.."/..
grep -q 'fun describeRaw' clients/compose/core/src/main/kotlin/mason/monitor/PendingCommands.kt
grep -q 'NamedPill(model, "provider"' clients/compose/app/src/main/kotlin/mason/monitor/ui/ProvidersPage.kt
grep -A4 'feature.control-pending' clients/features.toml | grep -q 'compose = "done"'
# The enumeration test fails when a command-sending method has no pending state; needs gradle and a JVM.
if command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --console=plain :core:test --tests 'mason.monitor.PendingNamedTest')
fi
