#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1811 exit test: the coverage map is made only for the self project (decision 1801).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --lib covmap::
echo "OK s1811"
