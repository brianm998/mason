#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s2251 exit test: the Compose routing mode names, help and body exist; the Compose core tests run where Gradle is set up.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'object ProviderRouting' clients/compose/core/src/main/kotlin/mason/monitor/ProviderUsage.kt
grep -q 'providers:routing-pick' clients/compose/app/src/main/kotlin/mason/monitor/ui/ProvidersPage.kt
if command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ] && [ -x clients/compose/gradlew ]; then
  (cd clients/compose && ./gradlew --offline -q :core:test --tests 'mason.monitor.ProviderRoutingTest')
fi
echo "OK s2251"
