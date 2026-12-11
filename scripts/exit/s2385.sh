#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2385 exit test: an over-long filter list folds to module prefixes (decision 2160).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2385.md
cargo test -q -p mason-daemon --lib -- affected::tests::a_long_pick_folds affected::tests::a_pick_of_nearly_everything
echo "OK s2385"
