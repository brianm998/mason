#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2162 exit test (#1979): the Downloads page (D6) in both monitors. Swift and Compose implement the
# same rules against one hand-written vector file, and the features gate accepts the page as done.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2162.md
for f in tracked-hidden-other one-day no-repo page-rules; do
  test -s "schemas/golden/downloads/$f.json" || { echo "FAIL: schemas/golden/downloads/$f.json is missing or empty" >&2; exit 1; }
done
for f in clients/swift/Tests/MonitorCoreTests/DownloadsPageTests.swift clients/swift/Tests/MonitorUITests/DownloadsPageTests.swift \
         clients/compose/core/src/test/kotlin/mason/monitor/DownloadsPageTest.kt clients/compose/app/src/test/kotlin/mason/monitor/ui/DownloadsPageTest.kt; do
  grep -q 'page-rules\|golden/downloads' "$f" || { echo "FAIL: $f does not read the shared vectors or goldens" >&2; exit 1; }
done

# The features gate reports every feature; this stage answers only for its own, so a problem the
# base has with another feature (a page one client has and the other has not yet) is not ours.
feat=$(mktemp /tmp/mason-s2162-features.XXXXXX)
if ! cargo run -q -p mason-conformance -- features clients/features.toml >"$feat" 2>&1; then
  if grep -q 'release-downloads-page' "$feat"; then
    cat "$feat" >&2; rm -f "$feat"; echo "FAIL: the features gate rejects release-downloads-page" >&2; exit 1
  fi
  echo "== (features gate reports other features only: $(grep -c 'feature\.' "$feat") problem line(s), none for release-downloads-page)"
fi
rm -f "$feat"

if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "== (Swift tests skipped: needs macOS and Swift)"
else
  log=$(mktemp /tmp/mason-s2162.XXXXXX)
  trap 'rm -f "$log"' EXIT
  if ! (cd clients/swift && swift test --filter 'DownloadsPageTests|ReleaseDownloadsTests|ReleasesPageTests' >"$log" 2>&1); then
    tail -30 "$log" >&2; echo "FAIL: swift test exited non-zero" >&2; exit 1
  fi
fi
if [ -n "${MASON_SKIP_COMPOSE:-}" ]; then
  echo "== (Compose tests skipped: MASON_SKIP_COMPOSE is set)"
else
  command -v gradle >/dev/null || { echo "FAIL: gradle is missing, so the Compose Downloads tests cannot run" >&2; exit 1; }
  (cd clients/compose && gradle --console=plain :core:test --tests 'mason.monitor.DownloadsPageTest' \
    :app:test --tests 'mason.monitor.ui.DownloadsPageTest' --tests 'mason.monitor.ui.ReleasesPageTest')
fi
echo "OK s2162"
