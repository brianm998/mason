#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1744 exit test: two red "· shard N:" jobs give one filing naming both (decision 1734).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1744.md
cargo test -q -p mason-core two_red_dot_shards_give_one_filing
echo "OK s1744"
