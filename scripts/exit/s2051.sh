#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2051 exit test (#1706): two fake builds (one failing) against a local webhook receiver; the
# good one is published; the receiver counts exactly two posts (one ready, one public).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2051.md
grep -q 'never a literal' docs/decisions/1826-announcements.md
cargo test -q -p mason-daemon --test it announce::exit_ -- --test-threads 1
echo "OK s2051"
