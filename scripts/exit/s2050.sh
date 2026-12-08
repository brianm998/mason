#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2050 exit test (#1705): a build goes red with release-fix on; the fix task it filed is landed
# by script; exactly one new build starts, with the same version and the next build number.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2050.md
out=$(cargo test -p mason-daemon --test it release_fix::exit_ -- --test-threads 1 --nocapture 2>&1) || { echo "$out"; exit 1; }
echo "$out" | grep -q 'release-fix builds: 2'
echo "OK s2050"
