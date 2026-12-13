#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2492 exit test: a source file most tests open is ambient and picks none of them.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2492.md
cargo test -q -p mason-daemon --lib a_source_file
echo "OK s2492"
