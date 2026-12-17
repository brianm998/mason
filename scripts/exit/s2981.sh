#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2981 exit test: the lint suite prints a marker before each of its seven checks and cargo's
# progress lines are on, and the daemon reads them (display only). Why a script: the lint
# command lives in .mason/mason.toml, and the cargo test reads that file too.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2981.md
for k in 1 2 3 4 5 6 7; do
    grep -q "lint step $k of 7: " .mason/mason.toml
done
grep -q 'CARGO_TERM_PROGRESS_WHEN=always' .mason/mason.toml
cargo test -q -p mason-daemon --lib batch_progress::
echo "OK s2981"
