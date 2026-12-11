#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2436 exit test (#2483): ReleasesView carries the project's downloads when it names a GitHub repo
# and has no release setup, and none without a repo; both monitors show the line; features gate.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2436.md
grep -q 'DownloadsSummary downloads = 5;' schemas/mason.proto
cargo run -q -p mason-conformance -- features clients/features.toml
# A daemon over a fixture project that names a GitHub repo (fixture releases, no trains).
cargo test -q -p mason-daemon --test it releases_view_without_setup_carries_project_downloads

if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "== (Swift tests skipped: needs macOS and Swift)"
else
  log=$(mktemp /tmp/mason-s2436.XXXXXX)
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
echo "OK s2436"
