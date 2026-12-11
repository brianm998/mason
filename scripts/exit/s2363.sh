#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2363 exit test: the iPhone root is a TabView over per-tab stacks with a page-to-tab mapping,
# and PhoneSidebarScreen is no longer the root.
set -euo pipefail
cd "$(dirname "$0")/../.."
ui=clients/swift/Sources/MonitorUI
core=clients/swift/Sources/MonitorCore
grep -q 'TabView' $ui/PhoneTabs.swift
grep -q 'PhoneTabNav' $core/PhoneTabs.swift
grep -q 'static func owning' $core/PhoneTabs.swift
grep -q 'PhoneTabRoot' $ui/Phone.swift
if grep -rq 'PhoneSidebarScreen' $ui; then echo "PhoneSidebarScreen still exists" >&2; exit 1; fi
if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  swift test --package-path clients/swift --filter 'PhoneTabsTests|PhoneNavTests'
fi
