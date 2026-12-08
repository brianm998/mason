#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2074 exit test: the Compose monitor has a Providers screen; the Compose client builds and its tests pass.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^Summary: ' docs/stages/s2074.md
test -f clients/compose/core/src/main/kotlin/mason/monitor/Providers.kt
test -f clients/compose/app/src/main/kotlin/mason/monitor/ui/ProvidersPage.kt
grep -q 'feature.providers-page' clients/features.toml
if [ -n "${MASON_SKIP_COMPOSE:-}" ] || ! command -v gradle >/dev/null; then
  echo "== (Compose build skipped: MASON_SKIP_COMPOSE is set or gradle is missing)"
else
  (cd clients/compose && gradle --console=plain build -x :desktop:proguardReleaseJars \
    :core:test --tests 'mason.monitor.ProvidersTest' :app:test --tests 'mason.monitor.ui.ProvidersDropTest')
fi
echo "OK s2074"
