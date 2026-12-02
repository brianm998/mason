#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1555 exit test: a check held past the cache lifetime yields an interim answer, the next
# call attaches to the same run (one run of the suite) and gets the final result; a large
# context facing a long wait is continued fresh with a brief (decision 1545).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1555.md
cargo test -q -p mason-daemon --lib longwait::
echo "OK s1555"
