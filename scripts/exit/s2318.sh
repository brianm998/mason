#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2318 exit test: the Swift monitor's owner-action task page (checklist, Done, Get help) has its
# MonitorCore logic and tests; the OwnerAction tests run and pass.
set -euo pipefail
cd "$(dirname "$0")/../.."
test -f clients/swift/Sources/MonitorCore/OwnerAction.swift
test -f clients/swift/Sources/MonitorUI/OwnerActionChecklist.swift
grep -q 'OwnerActionChecklist' clients/swift/Sources/MonitorUI/Pages.swift
grep -q 'feature.owner-action-checklist' clients/features.toml
grep -q 'func testOwnerAction' clients/swift/Tests/MonitorCoreTests/OwnerActionTests.swift
if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  out=$(swift test --package-path clients/swift --filter OwnerAction 2>&1) || { echo "$out"; exit 1; }
  echo "$out"
  echo "$out" | grep -Eq 'Executed [1-9][0-9]* tests?, with 0 failures' || { echo "no OwnerAction test ran" >&2; exit 1; }
fi
