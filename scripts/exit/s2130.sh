#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2130 exit test (D5): the downloads line, sparkline and tracking text on the Releases card in both
# monitors, and the feature parity check with release-downloads-card done.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2130.md
grep -q 'DownloadsSummary' clients/swift/Sources/MasonProtocol/mason.pb.swift
cargo run -q -p mason-conformance -- features clients/features.toml

if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "== (Swift tests skipped: needs macOS and Swift)"
else
  log=$(mktemp /tmp/mason-s2130.XXXXXX)
  trap 'rm -f "$log"' EXIT
  if ! (cd clients/swift && swift test --filter 'ReleaseDownloadsTests|ReleasesPageTests' >"$log" 2>&1); then
    tail -30 "$log" >&2; echo "FAIL: swift test exited non-zero" >&2; exit 1
  fi
fi
if [ -n "${MASON_SKIP_COMPOSE:-}" ] || ! command -v gradle >/dev/null; then
  echo "== (Compose tests skipped: MASON_SKIP_COMPOSE is set or gradle is missing)"
else
  (cd clients/compose && gradle --console=plain :core:test --tests 'mason.monitor.ReleaseDownloadsTest' :app:test --tests 'mason.monitor.ui.ReleasesPageTest')
fi
echo "OK s2130"
