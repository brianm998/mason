#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2357 exit test: Home shows the mini task graph (xs cards), not the strip (decision 2132).
set -euo pipefail
cd "$(dirname "$0")/../.."
pages=clients/swift/Sources/MonitorUI/Pages.swift
page=clients/swift/Sources/MonitorUI/TaskGraphPage.swift
if grep -Eq 'TaskGraphStripView|TaskGraphStripContent' "$pages"; then echo "FAIL: Pages.swift still uses the strip"; exit 1; fi
grep -q 'TaskGraphMiniView' "$pages"
grep -q 'TaskGraphMini.size' "$page"
grep -q 'GraphScroller(' "$page"
grep -q 'static let size: TaskCardSize = .xs' clients/swift/Sources/MonitorCore/TaskGraphGeometry.swift
echo "OK s2357"
