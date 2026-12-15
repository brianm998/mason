#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2829 exit test: Land now on a queued task lands it beside a verifying batch without its
# suites (they are owed as debts) and the response says what will happen.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2829.md
cargo test -q -p mason-daemon --test it land_now_outcomes::
echo "OK s2829"
