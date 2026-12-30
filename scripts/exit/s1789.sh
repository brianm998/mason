#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s1789 exit test: an extension notice's row has its action button for an owner and none for a
# read-only viewer, and pressing it sends the Raw POST, in each client's test harness.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q 'extension-notice-action' clients/features.toml
grep -q 'noticeActPath' clients/swift/Sources/MonitorCore/Notifications.swift
grep -q 'object NoticeAction' clients/compose/core/src/main/kotlin/mason/monitor/NoticeAction.kt
if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  swift test --package-path clients/swift --filter 'NoticeActionRowsTests|NoticeActionPressTests'
fi
if command -v java >/dev/null && command -v gradle >/dev/null && [ -z "${MASON_SKIP_COMPOSE:-}" ]; then
  (cd clients/compose && gradle --no-daemon -q :core:test --tests 'mason.monitor.NoticeActionTest' :app:test --tests 'mason.monitor.ui.NoticeActionRowTest')
fi
