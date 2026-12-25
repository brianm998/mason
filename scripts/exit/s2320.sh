#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2320 exit test (#2287): the s06.sh runs no cargo test; the tests it moved to s2124 run in the cargo suite (s2124 is deleted).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
! grep -q 'cargo test' scripts/exit/s06.sh
grep -q '^s2124\.sh	cargo test ' docs/exit-scripts/deleted-cargo-only.tsv
grep -qF 's2124' scripts/exit/s1261.sh
echo "s2320 OK"
