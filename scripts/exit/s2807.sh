#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2807 exit test: the phone's LLM Providers page fits the screen's width (offscreen, no window).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

if [ "$(uname)" = Darwin ] && command -v swift >/dev/null && [ -z "${MASON_SKIP_SWIFT:-}" ]; then
  swift test --package-path clients/swift --filter 'ProvidersPhoneFitTests'
else
  echo "swift not run here" >&2
fi
bash scripts/check-spdx.sh
echo "s2807 ok"
