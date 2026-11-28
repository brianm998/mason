#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1346 exit test: two send-backs for one reason, or four in all, trigger the diagnosis note.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1346.md
cargo test -q -p mason-daemon --lib roundbudget
echo "OK s1346"
