#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2159 exit test: the dropped-line check skips lines the base removed and restored (#2132).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2159.md
cargo test -q -p mason-daemon --test it dropped_stale_base
cargo test -q -p mason-landing --test audit lines_the_base_removed_before_the_last_merged_commit
echo "OK s2159"
