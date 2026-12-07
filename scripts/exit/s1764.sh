#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1764 exit test: release classification and platform tests pass.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1764.md
cargo test -q -p mason-releases
echo "OK s1764"
