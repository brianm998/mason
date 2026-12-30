#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s2145 exit test (task 2083): the wand's Review popup in the Compose monitor, against a fake
# daemon, and the feature marked done for Compose in clients/features.toml.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -A12 '^\[feature.review-popup\]' clients/features.toml | grep -q '^compose = "done"'
grep -q 'sessions/review/draft' clients/compose/core/src/main/kotlin/mason/monitor/Model.kt
grep -q 'review:start' clients/compose/app/src/main/kotlin/mason/monitor/ui/TopBar.kt
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --no-daemon -q :core:test --tests 'mason.monitor.ReviewPopupTest' :app:test --tests 'mason.monitor.ui.ReviewPopupUiTest')
fi
echo "s2145 OK"
