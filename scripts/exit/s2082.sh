#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2082 exit test (#1691): the Releases block in the sidebar and the Releases page in both
# monitors. The pure rules and the page are tested against #1690's golden views, and the feature
# parity check passes with the two new features.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2082.md
grep -q 'feature.releases-page' clients/features.toml
grep -q 'feature.releases-sidebar-page' clients/features.toml
grep -q 'ReleasesView' clients/swift/Sources/MasonProtocol/mason.pb.swift
cargo run -q -p mason-conformance -- features clients/features.toml

if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "== (Swift tests skipped: needs macOS and Swift)"
else
  log=$(mktemp /tmp/mason-s2082.XXXXXX)
  trap 'rm -f "$log"' EXIT
  if ! (cd clients/swift && swift test --filter 'ReleasesTests|ReleasesPageTests' >"$log" 2>&1); then
    tail -30 "$log" >&2; echo "FAIL: swift test exited non-zero" >&2; exit 1
  fi
fi
if [ -n "${MASON_SKIP_COMPOSE:-}" ] || ! command -v gradle >/dev/null; then
  echo "== (Compose tests skipped: MASON_SKIP_COMPOSE is set or gradle is missing)"
else
  (cd clients/compose && gradle --console=plain :core:test --tests 'mason.monitor.ReleasesCardsTest' :app:test --tests 'mason.monitor.ui.ReleasesPageTest')
fi
echo "OK s2082"
