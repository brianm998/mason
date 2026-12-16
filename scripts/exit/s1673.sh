#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mason: cargo-only
# s1673 exit test: known resolvers merge two branches that add migrations and `pub mod` lines,
# keeping both sides (decision 1663).
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo test -q -p mason-landing --test resolve
cargo test -q -p mason-landing --lib resolve::
echo "OK s1673"
