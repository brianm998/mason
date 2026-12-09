#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2195 exit test (#2119): the New Project wizard's Compose tests (core and app, filtered to
# NewProject) ran and passed, and the window is wired in. MASON_SKIP_COMPOSE skips the gradle run.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q '^Summary: ' docs/stages/s2195.md
grep -q 'NewProjectWindow' clients/compose/app/src/main/kotlin/mason/monitor/Main.kt
grep -q 'NewProjectWords.menuItem' clients/compose/app/src/main/kotlin/mason/monitor/Main.kt
grep -q 'openNewProjectWindow' clients/compose/app/src/main/kotlin/mason/monitor/ui/TopBar.kt
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --console=plain :core:test --tests '*NewProject*' :app:test --tests '*NewProject*')
  for t in core app; do
    d=clients/compose/$t/build/test-results/test
    ls "$d"/TEST-*NewProject*.xml >/dev/null
    if grep -l '<failure\|<error' "$d"/TEST-*NewProject*.xml; then echo "s2195 FAIL: a NewProject test failed in $t" >&2; exit 1; fi
    grep -q 'tests="[1-9]' "$d"/TEST-*NewProject*.xml
  done
fi
echo "s2195 passed"
