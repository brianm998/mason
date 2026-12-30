#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s3110 exit test: the Express dialog tests of both desktop monitors (a cargo test cannot build the clients).
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'ExpressDialog' clients/swift/Sources/MonitorCore/Express.swift
grep -q 'ExpressDialog' clients/compose/core/src/main/kotlin/mason/monitor/Express.kt
if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  swift test --package-path clients/swift --filter Express
fi
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --no-daemon -q :core:test --tests 'mason.monitor.ExpressTest' :app:test --tests 'mason.monitor.ui.ExpressUiTest')
fi
