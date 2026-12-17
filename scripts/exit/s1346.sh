#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1346 exit test: two send-backs for one reason, or four in all, trigger the diagnosis note.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-daemon --lib roundbudget
echo "OK s1346"
