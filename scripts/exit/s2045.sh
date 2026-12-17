#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2045 exit test: a promoting batch shows its fold, the commits it chases and its runs.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --lib batch_progress::
cargo test -q -p mason-daemon --lib views::
echo "OK s2045"
