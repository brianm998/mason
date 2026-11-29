#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# s1452 exit test: the paused-request wait test agrees with decision 1358.
set -euo pipefail
cd "$(dirname "$0")/../.."

grep -q '^Summary: ' docs/stages/s1452.md
cargo test -q -p mason-scheduler --lib -- ledger::tests explain::tests
cargo test -q -p mason-scheduler --test properties
echo "OK s1452"
