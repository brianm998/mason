#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2891 exit test: a base-fix batch is judged on the merged head (decision 2644).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2891.md
cargo test -q -p mason-daemon --test it base_fix_landing
echo "OK s2891"
