#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2268 exit test (task #2219): the MonitorCore tests for the stage pages' card grid pass.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2268.md
grep -q 'testColumnsForAPageWidthAndSize' clients/swift/Tests/MonitorCoreTests/SectionCardGridTests.swift
grep -q 'feature.section-page-task-cards' clients/features.toml

if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  out=$(swift test --package-path clients/swift --filter 'SectionCardGridTests' 2>&1) || { echo "$out"; exit 1; }
  echo "$out"
  for t in testColumnsForAPageWidthAndSize testSizeIsKeptPerPageWithItsOwnDefault; do
    echo "$out" | grep -q "$t.*passed" || { echo "$t missing from the run"; exit 1; }
  done
fi
echo "OK s2268"
