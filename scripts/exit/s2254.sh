#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2254 exit test: the routing picker's MonitorCore tests pass (macOS only).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q 'routingBody' clients/swift/Sources/MonitorCore/Providers.swift
grep -q '^\[feature.llm-routing\]' clients/features.toml
if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  swift test --package-path clients/swift --filter 'ProvidersTests/testRouting'
fi
echo "OK s2254"
