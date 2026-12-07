#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1754 exit test: an owner note is kept with kind and author (decision 1744).
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1754.md
cargo test -q -p mason-daemon --lib ownernotes
echo "OK s1754"
