#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s2747 exit test: Compose clients show dates and times in the device's zone, not UTC.
set -euo pipefail
cd "$(dirname "$0")/../.."

if grep -rnE 'ZoneOffset\.UTC|[ ]UTC"' clients/compose/*/src/main --include=*.kt | grep -v '/generated/'; then
    echo "FAIL s2747: UTC used for display in clients/compose main sources"
    exit 1
fi
if [ -n "${MASON_SKIP_COMPOSE:-}" ] || ! command -v gradle >/dev/null; then
    echo "== (Compose test skipped: MASON_SKIP_COMPOSE is set or gradle is missing)"
    exit 0
fi
(cd clients/compose && gradle --console=plain :core:test --tests 'mason.monitor.ReleaseDownloadsTest' --tests 'mason.monitor.DownloadsPageTest' --tests 'mason.monitor.ProviderUsageTest')
echo "s2747 passed"
