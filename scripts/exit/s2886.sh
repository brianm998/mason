#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Exit test for #2895: the sidebar scroll test reaches the end of the list by jumping to it.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "s2886 skipped: needs macOS and Swift (and is not run by the Rust job)"; exit 0
fi
cd clients/swift && swift test --filter MonitorUITests.SidebarScrollAfterProjectChangeTests
echo "s2886 OK"
