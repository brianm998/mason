#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1367 exit test: the scheduler tests follow the one rank order of s1333.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-scheduler --lib -- ledger::tests explain::tests rank::tests
cargo test -q -p mason-scheduler --test properties
echo "OK s1367"
