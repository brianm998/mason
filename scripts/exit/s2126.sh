#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2126 exit test: the codec round-trip test counts every EventKind variant (decision 1901).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "s2126 skipped: needs macOS and Swift"; exit 0
fi

grep -q '^Summary: ' docs/stages/s2126.md
cargo test -q -p mason-store every_event_kind_round_trips
echo "OK s2126"
