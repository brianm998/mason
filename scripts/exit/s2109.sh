#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2109 exit test: back and forward keep each page's scroll position (#2084). The view tests
# host the main pane offscreen and read the NSScrollView offset after '<' and '>'. They need
# macOS and SwiftPM, so on other hosts the script only checks the test file is in place.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
test -f clients/swift/Tests/MonitorUITests/BackKeepsScrollTests.swift
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "s2109 OK (not macOS: view tests not run)"; exit 0
fi
(cd clients/swift && swift test --filter BackKeepsScrollTests)
echo "s2109 OK"
