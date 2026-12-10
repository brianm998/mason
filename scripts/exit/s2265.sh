#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2265 exit test: the shared task card (six sizes XS-XXL) in the Swift monitor: its pure parts
# (sizes, content, which lines fit, size preferences) pass their MonitorCore tests.
# Needs macOS and Swift; skipped elsewhere, and when MASON_SKIP_SWIFT is set.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
grep -q '^\[feature.task-card-sizes\]' clients/features.toml
grep -q 'enum TaskCardSize' clients/swift/Sources/MonitorCore/TaskCard.swift
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "s2265: swift tests skipped: needs macOS and Swift"; exit 0
fi
log=$(mktemp /tmp/mason-s2265.XXXXXX)
trap 'rm -f "$log"' EXIT
if ! (cd clients/swift && swift test --filter 'TaskCardTests|TaskGraphScaleTests' >"$log" 2>&1); then
  tail -30 "$log" >&2; echo "FAIL: swift test exited non-zero" >&2; exit 1
fi
echo "s2265: all checks passed"
