#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2105 exit test (#1702): the release build page in both monitors. The pure rules and the page
# are tested against the golden release views (running, ready draft, public with superseded
# drafts, failed before upload, failed after upload): only the safe buttons are shown.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2105.md
for g in running ready-draft public-superseded failed-before-upload failed-after-upload; do
  test -f "schemas/golden/releases/$g.json"
done
# No Publish control: publishing is the owner's step on GitHub.
if grep -n 'Button("Publish\|Text("Publish\|label = "Publish' clients/swift/Sources/MonitorUI/ReleaseBuildPage.swift \
    clients/compose/app/src/main/kotlin/mason/monitor/ui/ReleaseBuildPage.kt; then
  echo "FAIL: the release page has a Publish control" >&2; exit 1
fi

if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "== (Swift tests skipped: needs macOS and Swift)"
else
  log=$(mktemp /tmp/mason-s2105.XXXXXX)
  trap 'rm -f "$log"' EXIT
  if ! (cd clients/swift && swift test --filter 'ReleaseBuildTests|ReleaseBuildPageTests' >"$log" 2>&1); then
    tail -30 "$log" >&2; echo "FAIL: swift test exited non-zero" >&2; exit 1
  fi
fi
if [ -n "${MASON_SKIP_COMPOSE:-}" ] || ! command -v gradle >/dev/null; then
  echo "== (Compose tests skipped: MASON_SKIP_COMPOSE is set or gradle is missing)"
else
  (cd clients/compose && gradle --console=plain :core:test --tests 'mason.monitor.ReleaseBuildTest' :app:test --tests 'mason.monitor.ui.ReleaseBuildPageTest')
fi
echo "OK s2105"
