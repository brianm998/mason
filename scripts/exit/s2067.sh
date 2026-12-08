#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2067 exit test: the sidebar scroll-target tests pass (scrollTo without animation).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "s2067 skipped: needs macOS and Swift"; exit 0
fi
(cd clients/swift && swift test --filter 'LazySidebarTests|SidebarScrollAfterProjectChangeTests')
echo "s2067 OK"
