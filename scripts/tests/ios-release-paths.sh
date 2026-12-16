#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Tests scripts/ios-release-paths.sh on a release-path list and a source-only list.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
got=$(printf '%s\n' clients/swift/Sources/MonitorUI/Sidebar.swift clients/swift/Package.resolved | bash scripts/ios-release-paths.sh)
[ "$got" = true ] || { echo "release list gave $got" >&2; exit 1; }
got=$(printf '%s\n' clients/swift/Sources/MonitorUI/Sidebar.swift README.md | bash scripts/ios-release-paths.sh)
[ "$got" = false ] || { echo "source list gave $got" >&2; exit 1; }
got=$(printf '' | bash scripts/ios-release-paths.sh)
[ "$got" = false ] || { echo "empty list gave $got" >&2; exit 1; }
echo "ios-release-paths OK"
