#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s2775 exit test: a DNS failure inside a FAIL block is not filed as a known red.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s2775.md
cargo test -q -p mason-daemon --lib net::tests::a_script_block_naming_dns
echo "OK s2775"
