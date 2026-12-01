#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1420 exit test (#1392): a scripted task with two develop attempts, one passing, lands the
# passing one; without the option each round is one session. Also the trigger, the choice and
# the record. Outcomes only, no timing assertions.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1420.md
cargo test -q -p mason-daemon --lib attempts::
cargo test -q -p mason-daemon --test it attempts::
echo "OK s1420"
