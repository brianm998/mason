#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: alone
# s3141 exit test (#2835): task-card text uses the theme's styles in every client. Greps the client UI
# sources for literal font sizes outside the theme files (fails on any hit, shell only), then runs the
# Swift and Compose guard tests (the cargo suite cannot drive them; skipped by MASON_SKIP_SWIFT / MASON_SKIP_COMPOSE).
set -euo pipefail
cd "$(dirname "$0")/../.."

hits=$(
  { grep -rnE '\.system\(size:[[:space:]]*[0-9]' clients/swift/Sources/MonitorUI clients/swift/Sources/MonitorPhone --include='*.swift' \
      | grep -v '/Theme\.swift:' || true
    grep -rnE '(^|[^[:alnum:]_.)])[0-9]+(\.[0-9]+)?f?\.sp\b|fontSize[[:space:]]*=[[:space:]]*[0-9]' \
      clients/compose/app/src/main clients/compose/android/src/main --include='*.kt' \
      | grep -v '/Theme\.kt:' || true
  }
)
if [ -n "$hits" ]; then
  echo "FAIL: literal font sizes outside the theme (use theme.body()/small()/...):" >&2
  echo "$hits" >&2
  exit 1
fi

if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "== (Swift guard test skipped: MASON_SKIP_SWIFT is set, or no macOS/swift)"
else
  (cd clients/swift && swift test --filter 'FontSizeGuardTests')
fi
if [ -n "${MASON_SKIP_COMPOSE:-}" ] || ! command -v gradle >/dev/null; then
  echo "== (Compose guard tests skipped: MASON_SKIP_COMPOSE is set or gradle is missing)"
else
  (cd clients/compose && gradle --console=plain :app:test --tests 'mason.monitor.ui.FontSizeGuardTest')
  # The Android module needs an SDK, and is in the build only with this property (settings.gradle.kts).
  if [ -n "${ANDROID_HOME:-}${ANDROID_SDK_ROOT:-}" ]; then
    (cd clients/compose && gradle --console=plain -Pmason.android=true :android:testDebugUnitTest --tests 'mason.android.FontSizeGuardTest' --tests 'mason.android.PhoneGraphTextTest')
  fi
fi
echo "s3141 OK"
