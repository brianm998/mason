#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2045 exit test: a promoting batch shows its fold, the commits it chases and its runs.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2045.md
cargo test -q -p mason-daemon --lib batch_progress::
cargo test -q -p mason-daemon --lib views::
echo "OK s2045"
