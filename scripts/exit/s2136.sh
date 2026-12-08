#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2136 exit test (task 2082): the wand's Review popup in the Swift monitor, driven against a fake
# daemon, and the feature in clients/features.toml with Compose as todo.
set -euo pipefail
cd "$(dirname "$0")/../.."
grep -q '^\[feature.review-popup\]' clients/features.toml
grep -A12 '^\[feature.review-popup\]' clients/features.toml | grep -q '^compose = "todo"'
# The Swift package's test bundles do not all build on Linux, so run it on macOS only.
if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  swift test --package-path clients/swift --filter 'ReviewPopupTests|ReviewPopupViewTests'
fi
echo "s2136 OK"
