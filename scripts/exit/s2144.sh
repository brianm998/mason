#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s2144 exit test: the Compose monitor has the Intake page, the parity gate passes with `intake`
# done in swift and compose, and the Compose core tests (IntakeTest) pass.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -E 'sectionNames' -A2 clients/compose/core/src/main/kotlin/mason/monitor/Navigation.kt | grep -q '"intake"'
cargo build -q -p mason-conformance --bins
target/debug/conformance features clients/features.toml
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --no-daemon -q :core:test --tests 'mason.monitor.IntakeTest')
fi
echo "s2144 ok"
