#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2056 exit test: the Swift monitor has a Providers screen; the Swift client builds and its tests pass.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^Summary: ' docs/stages/s2056.md
test -f clients/swift/Sources/MonitorCore/Providers.swift
test -f clients/swift/Sources/MonitorUI/ProvidersPage.swift
grep -q 'feature.providers-page' clients/features.toml
if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  swift build --package-path clients/swift
  swift test --package-path clients/swift --filter 'ProvidersTests|ProvidersSnapshotTests|MonitorCoreTests'
fi
echo "OK s2056"
