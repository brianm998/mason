#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2181 exit test: the Swift task graph change is in place (swift test runs in the swift-clients suite).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2181.md
grep -q 'landedRect' clients/swift/Sources/MonitorCore/TaskGraphGeometry.swift
grep -q 'graph:landed' clients/swift/Sources/MonitorUI/TaskGraphPage.swift
grep -q 'landedCount' clients/swift/Sources/MasonProtocol/mason.pb.swift
echo "OK s2181"
