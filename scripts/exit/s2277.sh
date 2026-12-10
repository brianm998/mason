#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Stage 2277 exit test: a `--bin` group has a run-time estimate (#2235).
# targettimes lives in the daemon library, so its tests run under --lib.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
out=$(cargo test -p mason-daemon --lib -- targettimes:: 2>&1) || { echo "$out"; exit 1; }
echo "$out" | grep -q 'targettimes::tests::a_bin_group_takes_the_binary_median ... ok' || { echo "$out"; echo "bin estimate test missing"; exit 1; }
