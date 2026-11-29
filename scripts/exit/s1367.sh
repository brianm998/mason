#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1367 exit test: the scheduler tests follow the one rank order of s1333.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1367.md
cargo test -q -p mason-scheduler --lib -- ledger::tests explain::tests rank::tests
cargo test -q -p mason-scheduler --test properties
echo "OK s1367"
