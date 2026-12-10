#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2236 exit test: the Compose top bar shows one card per LLM account (#2189). The Compose core
# maps each card level to its colour, icon and glyph; the features list names the card design.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2236.md
grep -q 'string level_text = 42;' schemas/mason.proto
grep -q 'over one small card per account' clients/features.toml
grep -q 'topbar-provider:' clients/compose/core/src/main/kotlin/mason/monitor/ProviderLevel.kt
grep -q 'topbar-providers' clients/compose/app/src/main/kotlin/mason/monitor/ui/TopBar.kt
cargo run -q -p mason-conformance -- features clients/features.toml

if [ -n "${MASON_SKIP_COMPOSE:-}" ] || ! command -v gradle >/dev/null; then
  echo "== (Compose test skipped: MASON_SKIP_COMPOSE is set or gradle is missing)"
else
  (cd clients/compose && gradle --console=plain :core:test --tests 'mason.monitor.ProviderLevelTest')
fi
echo "OK s2236"
