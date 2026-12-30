#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s1600 exit test (#1570): the Compose Landing cards. The three-project fixture (busy with a
# batch, planned group and debt; mid with queued tasks; quiet idle) gives the card order
# busy, mid and a Waiting card of quiet only. Skipped when java or gradle is missing, or with
# MASON_SKIP_COMPOSE.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --console=plain :core:test --tests '*LandingCardsTest' :app:test --tests '*LandingItemsTest')
else
  echo "s1600: java or gradle missing, Compose tests skipped"
fi
echo "s1600 passed"
