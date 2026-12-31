#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s1605 exit test (#1572): the Compose batch view, batch history and debt page. LandingPagesTest
# holds the fixtures shared with the Swift detail pages: history paging, debt row text, the split
# tree and action visibility. Skipped when java or gradle is missing, or with MASON_SKIP_COMPOSE.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --console=plain :core:test --tests '*LandingPagesTest' --tests '*LandingCardsTest')
else
  echo "s1605: java or gradle missing, Compose tests skipped"
fi
echo "s1605 passed"
