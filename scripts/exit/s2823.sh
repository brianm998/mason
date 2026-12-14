#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2823 exit test: the phone shows one compact notification bar that opens the full list.
set -euo pipefail
cd "$(dirname "$0")/../.."

! grep -q 'BannersView(' clients/swift/Sources/MonitorUI/PhoneTabs.swift
grep -q 'PhoneNotificationBar(' clients/swift/Sources/MonitorUI/PhoneTabs.swift
grep -q '^\[feature.phone-notification-bar\]' clients/features.toml
if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  swift test --package-path clients/swift --filter 'PhoneNotificationBarTests|PhoneNotificationSummaryTests'
fi
echo "OK s2823"
