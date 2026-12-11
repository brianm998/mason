#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2348 (task 2310): iOS snapshots offscreen, `snapshot --phone`, an iOS unit-test bundle in CI.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
c=clients/swift
! grep -q "NSHostingView" $c/Sources/MonitorUI/PhoneSnapshot.swift || { echo "PhoneSnapshot still uses NSHostingView" >&2; exit 1; }
grep -q "ImageRenderer" $c/Sources/MonitorUI/PhoneSnapshot.swift || { echo "PhoneSnapshot has no ImageRenderer" >&2; exit 1; }
grep -q -- '"--phone"' $c/Sources/MonitorTool/Tool.swift || { echo "no --phone in Tool.swift" >&2; exit 1; }
grep -q "type: bundle.unit-test" $c/ios/project.yml || { echo "project.yml has no unit-test target" >&2; exit 1; }
! grep -q "bundle.ui-testing" $c/ios/project.yml || { echo "project.yml has a UI-test target" >&2; exit 1; }
grep -q "make ios-test" .github/workflows/ios.yml || { echo "ios.yml does not run make ios-test" >&2; exit 1; }
grep -q "^ios-test:" $c/Makefile || { echo "no ios-test target" >&2; exit 1; }
echo "s2348 ok"
