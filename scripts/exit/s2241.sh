#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s2241 exit test: the Compose LLM Providers page words and its core tests.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'PageLink("LLM Providers"' clients/compose/core/src/main/kotlin/mason/monitor/SidebarLayout.kt
grep -q 'Text("LLM Providers"' clients/compose/app/src/main/kotlin/mason/monitor/ui/ProvidersPage.kt
grep -q 'Top priority' clients/compose/core/src/main/kotlin/mason/monitor/ProviderUsage.kt
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --no-daemon -q :core:test --tests 'mason.monitor.ProviderUsageTest' --tests 'mason.monitor.ProvidersTest')
fi
