#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1484 exit test: the owner's list of real checks passes the s299 gate again. Nothing real is run.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s1484.md
MASON_SKIP_SWIFT=1 MASON_SKIP_COMPOSE=1 bash scripts/exit/s299.sh
for n in s1411 s1413 s1416; do bash -n "scripts/exit/$n-real.sh"; done
echo "OK s1484"
