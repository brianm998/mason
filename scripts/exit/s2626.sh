#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2626 exit test: the config census is complete and its script checks itself (decision 2401).
set -euo pipefail
cd "$(dirname "$0")/../.."

python3 -I docs/config/config-census.py --self-test
python3 -I docs/config/config-census.py --check
grep -q '^Summary: ' docs/stages/s2626.md
cargo test -q -p mason-daemon --test it config_census
echo "OK s2626"
