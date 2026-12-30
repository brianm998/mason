#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s2325 exit test: the Compose monitor's owner-action task page (checklist, Done, Get help) has its
# core logic and tests; the OwnerAction tests run and pass (when java / gradle are installed;
# MASON_SKIP_COMPOSE skips the run).
set -euo pipefail
cd "$(dirname "$0")/../.."
test -f clients/compose/core/src/main/kotlin/mason/monitor/OwnerAction.kt
test -f clients/compose/app/src/main/kotlin/mason/monitor/ui/OwnerActionChecklist.kt
grep -q 'OwnerActionChecklist' clients/compose/app/src/main/kotlin/mason/monitor/ui/Pages.kt
grep -q 'fun ownerAction' clients/compose/core/src/test/kotlin/mason/monitor/OwnerActionTest.kt
grep -A6 'feature.owner-action-checklist' clients/features.toml | grep -q '^compose = "done"'
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  rm -rf clients/compose/core/build/test-results/test
  (cd clients/compose && gradle --console=plain :core:test --tests '*OwnerAction*')
  n=$(cat clients/compose/core/build/test-results/test/TEST-mason.monitor.OwnerActionTest.xml 2>/dev/null | grep -c '<testcase' || true)
  [ "${n:-0}" -ge 1 ] || { echo "no OwnerAction test ran" >&2; exit 1; }
fi
echo "s2325 OK"
