#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Check local-time rendering in the shared Swift client.
set -euo pipefail
cd "$(dirname "$0")/../.."

if grep -REn --include='*.swift' --exclude='mason.pb.swift' \
    ' UTC"|(utcDate|utcTime)[[:space:]]*\(' clients/swift/Sources; then
    echo "s2746: found a hard-coded UTC display or obsolete date helper" >&2
    exit 1
else
    status=$?
    if [ "$status" -ne 1 ]; then exit "$status"; fi
fi

if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
    swift test --package-path clients/swift --filter 'ReleaseDownloadsTests|DownloadsPageTests|ProvidersTests|ReleasesPageTests'
else
    echo "s2746: Swift tests skipped (requires macOS and Swift with MASON_SKIP_SWIFT unset)"
fi
