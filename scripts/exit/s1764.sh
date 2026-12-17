#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1764 exit test: release classification and platform tests pass.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-releases
echo "OK s1764"
