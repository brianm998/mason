#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2172 exit test (#1980): per-asset download counts and the Day / Week / Month chart on the release
# page (D7) in both monitors, from D4's build-assets golden, and the features gate accepts it.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2172.md
test -s schemas/golden/downloads/build-assets.json || { echo "FAIL: build-assets.json is missing or empty" >&2; exit 1; }
for f in clients/swift/Tests/MonitorCoreTests/ReleaseBuildTests.swift clients/swift/Tests/MonitorUITests/ReleaseBuildPageTests.swift \
         clients/compose/core/src/test/kotlin/mason/monitor/ReleaseBuildTest.kt clients/compose/app/src/test/kotlin/mason/monitor/ui/ReleaseBuildPageTest.kt; do
  grep -q 'golden/downloads/build-assets' "$f" || { echo "FAIL: $f does not read the D4 golden" >&2; exit 1; }
done

# The gate reports every feature; this stage answers only for its own.
feat=$(mktemp /tmp/mason-s2172-features.XXXXXX)
if ! cargo run -q -p mason-conformance -- features clients/features.toml >"$feat" 2>&1; then
  if grep -q 'release-downloads-build' "$feat"; then
    cat "$feat" >&2; rm -f "$feat"; echo "FAIL: the features gate rejects release-downloads-build" >&2; exit 1
  fi
  echo "== (features gate reports other features only, none for release-downloads-build)"
fi
rm -f "$feat"
cargo test -q -p mason-conformance

if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "== (Swift tests skipped: needs macOS and Swift)"
else
  log=$(mktemp /tmp/mason-s2172.XXXXXX)
  trap 'rm -f "$log"' EXIT
  if ! (cd clients/swift && swift test --filter 'ReleaseBuildTests|ReleaseBuildPageTests|ReleaseDownloadsTests|DownloadsPageTests' >"$log" 2>&1); then
    tail -30 "$log" >&2; echo "FAIL: swift test exited non-zero" >&2; exit 1
  fi
fi
if [ -n "${MASON_SKIP_COMPOSE:-}" ]; then
  echo "== (Compose tests skipped: MASON_SKIP_COMPOSE is set)"
else
  command -v gradle >/dev/null || { echo "FAIL: gradle is missing, so the Compose release page tests cannot run" >&2; exit 1; }
  (cd clients/compose && gradle --console=plain :core:test --tests 'mason.monitor.ReleaseBuildTest' --tests 'mason.monitor.DownloadsPageTest' \
    :app:test --tests 'mason.monitor.ui.ReleaseBuildPageTest' --tests 'mason.monitor.ui.DownloadsPageTest')
fi
echo "OK s2172"
