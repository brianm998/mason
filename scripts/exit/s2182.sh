#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2182 exit test: the scripted blame tests no longer share the process-wide script (decision 1957).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2182.md
cargo test -q -p mason-daemon --test it landing_blame_proof
echo "OK s2182"
