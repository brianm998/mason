#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2490 exit test: deny.toml ignores exactly RUSTSEC-2026-0620 (decision 2265).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2490.md
ids=$(grep -o 'id = "RUSTSEC-[0-9-]*"' deny.toml | sort -u)
test "$ids" = 'id = "RUSTSEC-2026-0620"'
echo "OK s2490"
