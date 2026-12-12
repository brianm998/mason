#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s2397 exit test: overloaded:load needs a symptom besides the load reading (decision 2172).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-core health
cargo test -q -p mason-daemon --lib load_reading
echo "s2397: ok"
