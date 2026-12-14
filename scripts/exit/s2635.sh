#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2635 exit test: an explore session's contract answers git_read from origin/develop (decision 2410).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2635.md
cargo test -q -p mason-daemon --test it git_read_tool::
cargo test -q -p mason-daemon --lib gitread::
echo "OK s2635"
