#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1452 exit test: the paused-request wait test agrees with decision 1358.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-scheduler --lib -- ledger::tests explain::tests
cargo test -q -p mason-scheduler --test properties
echo "OK s1452"
