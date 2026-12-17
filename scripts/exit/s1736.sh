#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1736 exit test: a landing under a base freeze is not stuck (decision 1726).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-core health
echo "OK s1736"
