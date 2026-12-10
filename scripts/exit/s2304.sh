#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2304 exit test (#2260): the Compose LLM Providers cards are dragged by a handle, with drop strips and
# a dotted placeholder, and their text wraps: the pure helpers' core tests and the headless UI tests pass.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
page=clients/compose/app/src/main/kotlin/mason/monitor/ui/ProvidersPage.kt
core=clients/compose/core/src/main/kotlin/mason/monitor/ProviderUsage.kt
grep -q '^Summary: ' docs/stages/s2304.md
grep -q 'fun dropIndex(bounds: List<CardBounds>, point: CardPoint, from: Int)' "$core"
grep -q 'fun stripState(index: Int, from: Int, to: Int)' "$core"
for tag in 'providers:handle:' 'providers:strip:' 'providers:placeholder' 'providers:drag-hint'; do
  grep -q "$tag" "$page" || { echo "FAIL: no $tag on the Providers page" >&2; exit 1; }
done
if grep -q -e 'drag-status' -e 'TextOverflow.Ellipsis' -e 'maxLines = 1' "$page"; then
  echo "FAIL: the inline drag status or a truncated text is still on the Providers page" >&2; exit 1
fi
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --console=plain :core:test --tests '*ProviderDropTest' --tests '*ProviderUsageTest' \
    :app:test --tests '*ProvidersDropTest' --tests '*ProvidersDropRowTest' --tests '*ProvidersDragUiTest')
else
  echo "== (Compose tests skipped: needs java and gradle)"
fi
echo "s2304 OK"
