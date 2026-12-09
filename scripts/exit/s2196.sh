#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2196 exit test: the graph card progress bar files exist and its tests are wired.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2196.md
grep -q 'GraphProgressBar' clients/swift/Sources/MonitorUI/TaskGraphPage.swift
test -f clients/swift/Tests/MonitorCoreTests/GraphProgressBarTests.swift
test -f clients/swift/Tests/MonitorUITests/GraphCardBarTests.swift
echo "OK s2196"
