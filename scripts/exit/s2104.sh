#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2104 exit test (#1701): the Release now dialog and the release-plan picker in both desktop
# monitors. The pure rules and the views are tested in Swift and Compose, and the feature parity
# check passes with the two new features.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2104.md
grep -q 'feature.release-now-dialog' clients/features.toml
grep -q 'feature.release-plan-picker' clients/features.toml
cargo run -q -p mason-conformance -- features clients/features.toml

if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "== (Swift tests skipped: needs macOS and Swift)"
else
  log=$(mktemp /tmp/mason-s2104.XXXXXX)
  trap 'rm -f "$log"' EXIT
  if ! (cd clients/swift && swift test --filter 'ReleaseDialogTests|ReleaseDialogPageTests' >"$log" 2>&1); then
    tail -30 "$log" >&2; echo "FAIL: swift test exited non-zero" >&2; exit 1
  fi
fi
if [ -n "${MASON_SKIP_COMPOSE:-}" ] || ! command -v gradle >/dev/null; then
  echo "== (Compose tests skipped: MASON_SKIP_COMPOSE is set or gradle is missing)"
else
  (cd clients/compose && gradle --console=plain :core:test --tests 'mason.monitor.ReleaseDialogTest' :app:test --tests 'mason.monitor.ui.ReleaseDialogUiTest')
fi
echo "OK s2104"
