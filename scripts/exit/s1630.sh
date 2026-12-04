#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1630 exit test: a fresh holder grant makes a long wait a note (decision 1620).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1630.md
cargo test -q -p mason-core health
echo "OK s1630"
