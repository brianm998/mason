#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1812 exit test: a host only waiting for a GitHub pool unit is not a silent host (decision 1802).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1812.md
cargo test -q -p mason-core --lib health::
echo "OK s1812"
