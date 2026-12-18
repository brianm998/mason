#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 3217 exit test: the board band-label test draws with the same card size as its geometry.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
if [ -n "${MASON_SKIP_SWIFT:-}" ] || [ "$(uname)" != Darwin ] || ! command -v swift >/dev/null; then
  echo "s3217 skipped: needs macOS and Swift"; exit 0
fi
(cd clients/swift && swift test --scratch-path "${MASON_SWIFT_SCRATCH:-$HOME/.cache/mason-swift}/clients-swift" --filter 'TaskGraphBoardSnapshotTests/testBoardDrawsBandLabelsOutsideGroupLabelsAndAStrongBandRule')
echo "s3217 OK"
