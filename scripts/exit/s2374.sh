#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2374 exit test: docs/ios.md exists and names `mason lan doctor`, the app-store snapshot command
# exists, and the Release entitlements are production.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q 'mason lan doctor' docs/ios.md
grep -q -- '--appstore' clients/swift/Sources/MonitorTool/Tool.swift
grep -q 'production' clients/swift/ios/MasonIOS/MasonIOS-Release.entitlements
grep -q 'development' clients/swift/ios/MasonIOS/MasonIOS-Debug.entitlements
echo "s2374 ok"
