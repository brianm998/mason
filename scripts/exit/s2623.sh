#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2623 exit test (#2406): a future-stamped event raises the clock alert and new events carry real
# time; a ready build the restart cut off is posted once; a failing webhook is retried, then given up.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

grep -q '^Summary: ' docs/stages/s2623.md
test -f docs/decisions/2398-clock-and-announce.md
cargo test -q -p mason-daemon --lib clock::
cargo test -q -p mason-daemon --test it clock_and_announce::exit_ -- --test-threads 1
echo "OK s2623"
