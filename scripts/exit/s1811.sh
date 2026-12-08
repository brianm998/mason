#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1811 exit test: the coverage map is made only for the self project (decision 1801).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1811.md
cargo test -q -p mason-daemon --lib covmap::
echo "OK s1811"
