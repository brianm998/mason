#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1416 exit test: the `xcode_cache` project setting (decision 1406). No Xcode runs here;
# the two-worktree build with a real Xcode is scripts/exit/s1416-real.sh.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1416.md
cargo test -q -p mason-daemon --lib xcodecache::
cargo test -q -p mason-daemon --test it xcodecache::
echo "OK s1416"
