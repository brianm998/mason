#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2656 exit test (#2638): delete batch 1 removed nothing, so no census row is marked delete.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
if cut -f8 docs/config/census.tsv | grep -qx delete; then
    echo "FAILED: a census row is marked delete" >&2
    exit 1
fi
echo "s2656 ok"
